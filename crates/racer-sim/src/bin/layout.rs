//! Host tools for layouts. DESIGN §9.
//!
//! ```text
//! layout export --seed S [--index I] [--branch B] [--name NAME]
//! layout prove <code|file> [--name NAME]
//! layout show <code|file>
//! layout check [--verify] <code|file>...
//! layout survey [--seeds N]
//! layout bundled
//! ```
//!
//! - `export` forks generated track `(S, I, B)` (run seed in decimal or
//!   `0x` hex) into a layout and prints it as a layout file: its draft code
//!   (`RD…`) and its `origin` line (the provenance, kept beside the code).
//! - `prove` proves a layout under the custom-race rules, prints the gate
//!   report and the wall time, and on success the proven file: the share
//!   code (`RL…`) and the origin it came with. Exit status 1 if it fails.
//! - `show` prints the layout's summary and the ASCII strip (`viz.rs`).
//! - `check` decodes each argument, lists its problems and its proof's
//!   standing; with `--verify`, proves each proven one again and requires
//!   the same timers and stamp. A proof that re-proves to something else
//!   says whether only its stamp is stale or bad (the same timers: prove
//!   again to restamp) or its timers moved (both are shown). Exit status 1
//!   if any is unreadable, has a problem, carries a bad stamp (edited or
//!   damaged since it was proven), or (with `--verify`) fails its proof. A
//!   stale stamp alone passes without `--verify`: after an epoch bump every
//!   course reads stale, and only proving again can say if its timers moved.
//! - `survey` forks every track of N run seeds (the batch's schedule) and
//!   reports code sizes, and how many prove under the custom rules, how
//!   long proving takes and why the rest fail: the numbers DESIGN §9 and
//!   NOTES.md quote.
//!
//! - `bundled` lists the bundled courses (`layout/bundled.rs`) with their
//!   origins and tuning, and verifies each (proves it again and requires
//!   the timers it carries). Exit status 1 if one does not.
//!
//! A `<code|file>` is a path if one exists, otherwise the text itself.
//! Exit status 2 on a bad flag.

use std::ffi::{OsStr, OsString};
use std::time::Instant;

use racer_sim::layout::{fork, Layout, LayoutFile, ProveError, Standing, Verified, RULES};
use racer_sim::rng::mix64;
use racer_sim::solver::Report;
use racer_sim::viz::ascii_strip;

fn usage(msg: &str) -> ! {
    eprintln!("{msg}");
    eprintln!(
        "usage: layout export --seed S [--index I] [--branch B] [--name NAME]\n       \
         layout prove <code|file> [--name NAME]\n       \
         layout show <code|file>\n       \
         layout check [--verify] <code|file>...\n       \
         layout survey [--seeds N]\n       \
         layout bundled"
    );
    std::process::exit(2);
}

fn parse_u64(s: &str) -> u64 {
    let v = match s.strip_prefix("0x") {
        Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            u64::from_str_radix(hex, 16).ok()
        }
        Some(_) => None,
        None if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().ok().filter(|n| n.to_string() == s)
        }
        None => None,
    };
    v.unwrap_or_else(|| usage(&format!("not a number: {s}")))
}

/// The longest layout file [`load`] reads: a code at its longest with room
/// for comments and an origin line (matching `racer_godot::custom`).
const MAX_LAYOUT_FILE: u64 = 4 * racer_sim::layout::MAX_CODE_CHARS as u64;

/// A layout file from a native path or an inline UTF-8 code, decoded.
/// Reads at most [`MAX_LAYOUT_FILE`] bytes so endless or huge files
/// (such as `/dev/zero`) are refused rather than read into memory.
fn load(arg: &OsStr) -> Result<(Layout, LayoutFile), String> {
    let text = match std::fs::File::open(arg) {
        Ok(file) => {
            use std::io::Read;
            let mut bytes = Vec::new();
            match file.take(MAX_LAYOUT_FILE + 1).read_to_end(&mut bytes) {
                Ok(_) if bytes.len() as u64 > MAX_LAYOUT_FILE => {
                    return Err(format!(
                        "file is longer than any layout file ({MAX_LAYOUT_FILE} bytes)"
                    ));
                }
                Ok(_) => match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(e) => arg.to_str().ok_or_else(|| e.to_string())?.to_owned(),
                },
                Err(e) => arg.to_str().ok_or_else(|| e.to_string())?.to_owned(),
            }
        }
        Err(e) => arg.to_str().ok_or_else(|| e.to_string())?.to_owned(),
    };
    let file = LayoutFile::parse(&text).ok_or("no RL or RD code found")?;
    let layout = Layout::from_code(&file.code).map_err(|e| e.to_string())?;
    Ok((layout, file))
}

fn summary(l: &Layout) -> String {
    let mut s = format!(
        "name {:?}, biome {}\nsegments {} ({:.0} m to the finish), gates {:?}\nobjects {}, traffic {}\ndigest {:#018x}\nstanding {:?}",
        l.name,
        l.biome.name(),
        l.segments.len(),
        l.length(),
        l.checkpoints,
        l.objects.len(),
        l.traffic.len(),
        l.hash(),
        l.standing(),
    );
    if let Some(p) = &l.proof {
        s.push_str(&format!(
            "\ntimers {}, epoch {}, stamp {:08x}",
            timers(&p.allot_ticks),
            p.epoch,
            p.stamp
        ));
    }
    s
}

/// Timers as `a + b + c s`.
fn timers(allot_ticks: &[u32]) -> String {
    let secs: Vec<String> = allot_ticks
        .iter()
        .map(|&t| format!("{:.2}", t as f64 / racer_sim::TICKS_PER_SEC as f64))
        .collect();
    format!("{} s", secs.join(" + "))
}

/// What [`Verified::Reproved`] means for `old`'s proof: the same timers
/// under a new stamp (a stale or bad stamp: prove again to restamp), or
/// other timers.
fn reproved_text(old: &Layout, new: &Layout) -> String {
    let allot = |l: &Layout| l.proof.as_ref().map(|p| p.allot_ticks.clone());
    if allot(old) == allot(new) {
        "proves to the same timers; the stamp is not this build's (prove again to restamp)"
            .to_string()
    } else {
        format!(
            "proves to other timers: {} (it carries {})",
            timers(&allot(new).unwrap_or_default()),
            timers(&allot(old).unwrap_or_default())
        )
    }
}

fn report_text(r: &Report) -> String {
    let s = |t: u32| t as f64 / racer_sim::TICKS_PER_SEC as f64;
    let mut out = format!(
        "calibrated on {}\nperfect bot {:.2} s, {:.2} s left (band 6-18)\nhuman median {:.2} s, skill gap {:.1}% (band 8-30%)\nworst margin {:.2} s, fewest passes {}/16\n",
        r.calibrated_on.describe(),
        s(r.perfect_ticks),
        s(r.perfect_left),
        s(r.human_ticks),
        r.skill_gap * 100.0,
        s(r.worst_margin),
        r.fewest_passes,
    );
    for d in &r.drift {
        out.push_str(&format!(
            "drift corner at segment {}: grip-only loses {:.2} s{}\n",
            d.start,
            d.loss,
            if d.grip_failed {
                " (ran out of time)"
            } else {
                ""
            }
        ));
    }
    out.push_str(&format!("{} ticks simulated", r.cost));
    out
}

fn export(args: &[String]) {
    let (mut seed, mut index, mut branch, mut name) = (None, 0, 0, String::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().unwrap_or_else(|| usage("missing value"));
        match a.as_str() {
            "--seed" => seed = Some(parse_u64(&val())),
            "--index" => index = parse_u64(&val()),
            "--branch" => branch = parse_u64(&val()),
            "--name" => name = val().to_ascii_uppercase(),
            other => usage(&format!("unknown flag {other}")),
        }
    }
    let seed = seed.unwrap_or_else(|| usage("--seed is required"));
    if index >= u64::from(racer_sim::gen::difficulty::TRACKS)
        || branch > 1
        || (index == 0 && branch == 1)
    {
        usage("no such track");
    }
    let f = fork(seed, index as u32, branch as u8);
    let mut layout = f.layout;
    layout.name = name;
    if let Err(p) = layout.structure() {
        usage(&format!("bad name: {p:?}"));
    }
    let code = layout.to_code().expect("a fork is structurally sound");
    eprintln!("{}", summary(&layout));
    eprintln!(
        "generated on rung {:?}; code {} characters",
        f.rung,
        code.len()
    );
    print!(
        "{}",
        LayoutFile {
            code,
            origin: Some(f.provenance.to_string()),
        }
        .encode()
    );
}

fn utf8(arg: &OsStr) -> &str {
    arg.to_str()
        .unwrap_or_else(|| usage("expected a UTF-8 argument"))
}

fn reject_unknown_flag(arg: &OsStr) {
    if arg.as_encoded_bytes().starts_with(b"-") {
        usage(&format!("unknown flag {}", arg.to_string_lossy()));
    }
}

fn prove(args: &[OsString]) {
    let (mut src, mut name, mut flags_done) = (None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !flags_done {
            match a.to_str() {
                Some("--") => {
                    flags_done = true;
                    continue;
                }
                Some("--name") => {
                    let value = it.next().unwrap_or_else(|| usage("missing value"));
                    name = Some(utf8(value).to_ascii_uppercase());
                    continue;
                }
                _ => reject_unknown_flag(a),
            }
        }
        if src.is_none() {
            src = Some(a);
        } else {
            usage(&format!("unexpected {}", a.to_string_lossy()));
        }
    }
    let src = src.unwrap_or_else(|| usage("prove what?"));
    let (mut layout, file) = load(src).unwrap_or_else(|e| {
        eprintln!("{}: {e}", src.to_string_lossy());
        std::process::exit(1)
    });
    if let Some(n) = name {
        layout.name = n;
    }
    eprintln!("rules: {RULES}");
    let t0 = Instant::now();
    let result = layout.unproven().prove();
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    match result {
        Ok((proven, report)) => {
            eprintln!("{}", report_text(&report));
            eprintln!("PROVEN in {ms:.0} ms");
            eprintln!("{}", summary(&proven));
            let code = proven.to_code().expect("proven layouts encode");
            eprintln!("share code {} characters", code.len());
            print!(
                "{}",
                LayoutFile {
                    code,
                    origin: file.origin,
                }
                .encode()
            );
        }
        Err(e) => {
            eprintln!("NOT PROVEN in {ms:.0} ms: {e}");
            std::process::exit(1);
        }
    }
}

fn show(args: &[OsString]) {
    let (mut src, mut flags_done) = (None, false);
    for a in args {
        if !flags_done {
            if a == "--" {
                flags_done = true;
                continue;
            }
            reject_unknown_flag(a);
        }
        if src.is_none() {
            src = Some(a);
        } else {
            usage("show one layout");
        }
    }
    let src = src.unwrap_or_else(|| usage("show one layout"));
    let (layout, file) = load(src).unwrap_or_else(|e| {
        eprintln!("{}: {e}", src.to_string_lossy());
        std::process::exit(1)
    });
    println!("{}", summary(&layout));
    if let Some(o) = &file.origin {
        println!("origin {o}");
    }
    let problems = layout.check();
    if !problems.is_empty() {
        println!("problems {problems:?}");
    }
    match racer_sim::layout::race_track(&layout) {
        Ok((t, _)) => print!("{}", ascii_strip(&t)),
        Err(p) => println!("cannot build: {p:?}"),
    }
}

fn check_all(args: &[OsString]) {
    let (mut verify, mut flags_done) = (false, false);
    let mut files = Vec::new();
    for a in args {
        if !flags_done {
            match a.to_str() {
                Some("--") => {
                    flags_done = true;
                    continue;
                }
                Some("--verify") => {
                    verify = true;
                    continue;
                }
                _ => reject_unknown_flag(a),
            }
        }
        files.push(a);
    }
    if files.is_empty() {
        usage("check what?");
    }
    let mut bad = 0;
    for arg in files {
        let src = arg.to_string_lossy();
        let (layout, _) = match load(arg) {
            Ok(l) => l,
            Err(e) => {
                println!("{src}: {e}");
                bad += 1;
                continue;
            }
        };
        let problems = layout.check();
        let standing = layout.standing();
        let mut line = format!(
            "{src}: {:?} {} segments, {:?}",
            layout.name,
            layout.segments.len(),
            standing
        );
        if !problems.is_empty() {
            line.push_str(&format!(", problems {problems:?}"));
            bad += 1;
        }
        // With --verify, a bad stamp re-proves and is counted below.
        if !verify && standing == Standing::BadStamp {
            line.push_str(": edited or damaged since it was proven, prove it again");
            bad += 1;
        }
        if verify && standing != Standing::Unproven {
            let t0 = Instant::now();
            let v = layout.verify();
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            line.push_str(&format!(", verify {ms:.0} ms: "));
            match v {
                Verified::Confirmed => line.push_str("confirmed"),
                Verified::Reproved(new) => {
                    line.push_str(&reproved_text(&layout, &new));
                    bad += 1;
                }
                Verified::Failed(e) => {
                    line.push_str(&format!("fails: {e}"));
                    bad += 1;
                }
                Verified::Unproven => {}
            }
        }
        println!("{line}");
    }
    if bad > 0 {
        std::process::exit(1);
    }
}

fn survey(args: &[String]) {
    let mut seeds = 20u64;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--seeds" => seeds = parse_u64(it.next().unwrap_or_else(|| usage("missing value"))),
            other => usage(&format!("unknown flag {other}")),
        }
    }
    if seeds == 0 {
        usage("--seeds must be at least 1");
    }
    let mut keys = Vec::new();
    for n in 0..seeds {
        let seed = mix64(0xBA7C_0000_0000_0000 ^ n);
        for index in 0..racer_sim::gen::difficulty::TRACKS {
            for branch in 0..if index == 0 { 1 } else { 2 } {
                keys.push((seed, index, branch));
            }
        }
    }
    type Row = (u32, usize, usize, Result<(), String>, f64);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let rows: std::sync::Mutex<Vec<(usize, Row)>> = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(&(seed, index, branch)) = keys.get(i) else {
                    break;
                };
                let layout = fork(seed, index, branch).layout;
                let draft = layout.to_code().unwrap().len();
                let t0 = Instant::now();
                let (result, share) = match layout.prove() {
                    Ok((p, _)) => (Ok(()), p.to_code().unwrap().len()),
                    Err(ProveError::Failed(f, _)) => (Err(format!("{f:?}")), 0),
                    Err(ProveError::Problems(p)) => (Err(format!("{p:?}")), 0),
                };
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                rows.lock()
                    .unwrap()
                    .push((i, (index, draft, share, result, ms)));
            });
        }
    });
    let mut rows = rows.into_inner().unwrap();
    rows.sort_by_key(|r| r.0);
    let rows: Vec<Row> = rows.into_iter().map(|r| r.1).collect();
    let pct = |v: &mut Vec<f64>, q: f64| {
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * q) as usize]
    };
    let mut drafts: Vec<f64> = rows.iter().map(|r| r.1 as f64).collect();
    let mut shares: Vec<f64> = rows
        .iter()
        .filter(|r| r.2 > 0)
        .map(|r| r.2 as f64)
        .collect();
    let mut ms: Vec<f64> = rows.iter().map(|r| r.4).collect();
    println!(
        "{} tracks from {seeds} run seeds; rules: {RULES}",
        rows.len()
    );
    println!(
        "draft code characters: median {:.0}, p95 {:.0}, max {:.0}",
        pct(&mut drafts, 0.5),
        pct(&mut drafts, 0.95),
        pct(&mut drafts, 1.0)
    );
    if !shares.is_empty() {
        println!(
            "share code characters: median {:.0}, max {:.0}",
            pct(&mut shares, 0.5),
            pct(&mut shares, 1.0)
        );
    }
    println!(
        "prove wall time (ms, {threads} threads busy): median {:.0}, p95 {:.0}, max {:.0}",
        pct(&mut ms, 0.5),
        pct(&mut ms, 0.95),
        pct(&mut ms, 1.0)
    );
    for index in 0..racer_sim::gen::difficulty::TRACKS {
        let of: Vec<&Row> = rows.iter().filter(|r| r.0 == index).collect();
        let ok = of.iter().filter(|r| r.3.is_ok()).count();
        let mut why = std::collections::BTreeMap::<String, usize>::new();
        for r in &of {
            if let Err(e) = &r.3 {
                let key = e.split(['(', ' ', '{']).next().unwrap_or(e).to_string();
                *why.entry(key).or_default() += 1;
            }
        }
        println!(
            "track {}: {ok}/{} prove; failures {why:?}",
            index + 1,
            of.len()
        );
    }
}

fn bundled() {
    use racer_sim::layout::bundled::COURSES;
    let mut bad = 0;
    for c in COURSES {
        let layout = match Layout::from_code(c.code) {
            Ok(l) => l,
            Err(e) => {
                println!("unreadable: {e}");
                bad += 1;
                continue;
            }
        };
        let t0 = Instant::now();
        let v = layout.verify();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = v == Verified::Confirmed;
        bad += usize::from(!ok);
        let verdict = match &v {
            Verified::Confirmed => "confirmed".to_string(),
            Verified::Reproved(new) => reproved_text(&layout, new),
            Verified::Failed(e) => format!("fails: {e}"),
            Verified::Unproven => "no proof".to_string(),
        };
        println!(
            "{:<12} {} chars, {:.0} m, {:?}, verify {ms:.0} ms: {}\n  origin {}\n  tuning {}",
            layout.name,
            c.code.len(),
            layout.length(),
            layout.standing(),
            verdict,
            c.origin,
            c.tuning
        );
    }
    if bad > 0 {
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        usage("which command?")
    };
    let text_args = || {
        rest.iter()
            .map(|arg| utf8(arg).to_owned())
            .collect::<Vec<_>>()
    };
    match utf8(cmd) {
        "export" => export(&text_args()),
        "prove" => prove(rest),
        "show" => show(rest),
        "check" => check_all(rest),
        "survey" => survey(&text_args()),
        "bundled" => {
            if let Some(arg) = rest.first() {
                usage(&format!("unexpected {}", arg.to_string_lossy()));
            }
            bundled()
        }
        other => usage(&format!("unknown command {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    #[cfg_attr(miri, ignore = "writes a temp file; Miri runs with isolation enabled")]
    fn load_rejects_oversized_layout_file() {
        let dir = std::env::temp_dir().join(format!("racer-layout-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.txt");
        let code = racer_sim::layout::bundled::COURSES[0].code;
        let max_bytes = MAX_LAYOUT_FILE as usize;
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "{code}").unwrap();
        let written = code.len() + 1;
        file.write_all(&vec![b' '; max_bytes + 1 - written])
            .unwrap();
        drop(file);

        let got = load(path.as_os_str());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            got.is_err(),
            "expected oversized layout file (> {max_bytes} bytes) to be rejected"
        );
        let msg = got.unwrap_err();
        assert!(msg.contains("524288"), "unexpected error: {msg}");
    }
}

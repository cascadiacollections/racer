//! Survey what the generator draws, before the solver's ladder hides it
//! (NOTES §3, "Rejection rate"). Three views of first draws, each over
//! `--seeds N` run seeds (default 200) and every track of a run:
//!
//! ```text
//! survey draws     how each first draw fares against the solver's checks
//! survey hits      how often the human bot hits each kind of hazard
//! survey losses    where it loses half a second or more to its own median
//! ```
//!
//! `batch` reports what the ladder accepts; this reports what it was
//! offered, which is what a change to the generator moves first.

use std::collections::BTreeMap;
use std::sync::Arc;

use racer_sim::bot::human::{HumanBot, HumanPlan};
use racer_sim::bot::Driver;
use racer_sim::gen::calibrate::CALIBRATION_TAG;
use racer_sim::gen::difficulty::TRACKS;
use racer_sim::gen::generate;
use racer_sim::gen::grammar::Span;
use racer_sim::race::{Phase, Race};
use racer_sim::rng::{substream, track_seed};
use racer_sim::solver::{judge, Effort, Failure};
use racer_sim::track::{ObjectKind, Surface, Track};
use racer_sim::upgrade::reachable;

/// Human trials per track, as calibration runs.
const TRIALS: usize = 16;

/// A loss worth counting, ticks: half a second, calibration's slack.
const SLOW: u32 = 60;

type Key = (u64, u32, u8);

/// Counts under a label, summed across threads.
type Tally = BTreeMap<String, Vec<u64>>;

fn add(t: &mut Tally, label: String, column: usize, n: u64) {
    let row = t.entry(label).or_default();
    if row.len() <= column {
        row.resize(column + 1, 0);
    }
    row[column] += n;
}

fn usage(msg: &str) -> ! {
    eprintln!("{msg}");
    eprintln!("usage: survey draws|hits|losses [--seeds N]");
    std::process::exit(2);
}

fn canonical<T: std::str::FromStr + ToString>(s: &str) -> Option<T> {
    let v: T = s.parse().ok()?;
    (v.to_string() == s).then_some(v)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut args = argv.iter();
    let Some(sub) = args.next().map(String::as_str) else {
        eprintln!("usage: survey draws|hits|losses [--seeds N]");
        std::process::exit(2);
    };
    let view: fn(Key, &mut Tally) = match sub {
        "draws" => draws,
        "hits" => hits,
        "losses" => losses,
        other => usage(&format!("unknown view {other}")),
    };
    let mut seeds = 200u64;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--seeds" => {
                seeds = args
                    .next()
                    .and_then(|v| canonical(v))
                    .unwrap_or_else(|| usage("--seeds wants a number"));
            }
            other => usage(&format!("unknown flag {other}")),
        }
    }
    if seeds == 0 {
        usage("--seeds must be at least 1");
    }
    let keys: Vec<Key> = (0..seeds)
        .flat_map(|s| {
            (0..TRACKS).flat_map(move |i| (0..if i == 0 { 1 } else { 2 }).map(move |b| (s, i, b)))
        })
        .collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let parts: Vec<Tally> = std::thread::scope(|scope| {
        let handles: Vec<_> = keys
            .chunks(keys.len().div_ceil(threads).max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut t = Tally::new();
                    for &k in chunk {
                        view(k, &mut t);
                    }
                    t
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut all = Tally::new();
    for part in parts {
        for (label, row) in part {
            for (column, n) in row.into_iter().enumerate() {
                add(&mut all, label.clone(), column, n);
            }
        }
    }
    println!("first draws of {seeds} run seeds");
    match sub {
        "draws" => print_draws(&all),
        "hits" => print_hits(&all),
        _ => print_losses(&all),
    }
}

const OUTCOMES: [&str; 6] = [
    "ok",
    "margins",
    "skill gap",
    "perfect band",
    "crash-prone",
    "other",
];

/// One first draw against the solver's checks.
fn draws((seed, index, branch): Key, t: &mut Tally) {
    let draft = generate(seed, index, branch, 0);
    let column = match judge(&draft, seed, index, branch, Effort::default()) {
        Ok(_) => 0,
        Err(Failure::Margins { .. }) => 1,
        Err(Failure::SkillGap(_)) => 2,
        Err(Failure::PerfectBand(_)) => 3,
        Err(Failure::CrashProne) => 4,
        Err(_) => 5,
    };
    for label in [format!("track {index}.{branch}"), "every track".into()] {
        add(t, label, column, 1);
    }
}

fn print_draws(all: &Tally) {
    println!(
        "{:14} {:>6}  {}",
        "",
        "n",
        OUTCOMES.map(|o| format!("{o:>12}")).join(" ")
    );
    for (label, row) in all {
        let n: u64 = row.iter().sum();
        let cells: Vec<String> = (0..OUTCOMES.len())
            .map(|c| {
                format!(
                    "{:>11.1}%",
                    100.0 * row.get(c).copied().unwrap_or(0) as f64 / n as f64
                )
            })
            .collect();
        println!("{label:14} {n:>6}  {}", cells.join(" "));
    }
}

/// The span `seg` is in, and what it and the span before it are.
fn context(spans: &[Span], seg: usize) -> (usize, String) {
    let i = spans
        .iter()
        .position(|s| seg >= s.start && seg < s.end)
        .unwrap_or(spans.len() - 1);
    (i, format!("{:?}", spans[i].kind))
}

/// Drive `track` [`TRIALS`] times with calibration's noise, calling `each`
/// after every tick with the trial and the race.
fn drive_trials(key: Key, track: &Arc<Track>, mut each: impl FnMut(usize, &Race)) {
    let (seed, index, branch) = key;
    let params = reachable(seed, index, branch)[0].params();
    let plan = HumanPlan::new(track, &params);
    let noise = track_seed(seed, index, branch);
    for trial in 0..TRIALS {
        let mut race = Race::new(track.clone(), params);
        let mut bot = HumanBot::new(
            plan.clone(),
            substream(noise, CALIBRATION_TAG + trial as u64),
        );
        while race.phase() == Phase::Racing {
            let input = bot.input(&race);
            race.step(input);
            each(trial, &race);
        }
    }
}

/// Columns: placements, trials that hit one.
fn hits(key: Key, t: &mut Tally) {
    let draft = generate(key.0, key.1, key.2, 0);
    let track = Arc::new(draft.track());
    let spans = &draft.layout.spans;
    let label = |kind: ObjectKind, span: &str| format!("{kind:?} on a {span}");
    for s in spans {
        for kind in [ObjectKind::Post, ObjectKind::Rock] {
            if track
                .objects_in(s.start, s.end)
                .iter()
                .any(|o| o.kind == kind)
            {
                add(t, label(kind, &format!("{:?}", s.kind)), 0, 1);
            }
        }
    }
    add(t, "Traffic car".into(), 0, track.traffic().len() as u64);
    // One hit per placement per trial: a spin is one mistake.
    let mut seen = std::collections::BTreeSet::new();
    let mut before = 0;
    let mut last = usize::MAX;
    drive_trials(key, &track, |trial, race| {
        if trial != last {
            (last, before) = (trial, 0);
        }
        if race.hits() == before {
            return;
        }
        before = race.hits();
        let seg = track.index_at(race.car().z);
        let (i, span) = context(spans, seg);
        let near = track.objects_in(seg.saturating_sub(1), (seg + 2).min(track.len()));
        match near.first() {
            Some(o) => {
                if seen.insert((trial, i, o.kind as u8)) {
                    add(t, label(o.kind, &span), 1, 1);
                }
            }
            None => add(t, "Traffic car".into(), 1, 1),
        }
    });
}

fn print_hits(all: &Tally) {
    println!(
        "{:28} {:>10} {:>16}",
        "hazard", "placements", "hit, per drive"
    );
    for (label, row) in all {
        let placed = row[0];
        if placed < 30 {
            continue;
        }
        let hit = row.get(1).copied().unwrap_or(0) as f64;
        println!(
            "{label:28} {placed:>10} {:>15.2}%",
            100.0 * hit / (placed * TRIALS as u64) as f64
        );
    }
}

/// Columns: drives through such a span, slow ones without a hit, slow ones
/// with a hit, ticks lost over the slow ones.
fn losses(key: Key, t: &mut Tally) {
    let draft = generate(key.0, key.1, key.2, 0);
    let track = Arc::new(draft.track());
    let spans = &draft.layout.spans;
    let segs = track.segments();
    let mut took = vec![[0u32; TRIALS]; spans.len()];
    let mut hit = vec![[false; TRIALS]; spans.len()];
    let (mut at, mut entered, mut before, mut last) = (0usize, 0u32, 0u32, usize::MAX);
    drive_trials(key, &track, |trial, race| {
        if trial != last {
            (last, at, entered, before) = (trial, 0, 0, 0);
        }
        if race.hits() > before {
            before = race.hits();
            hit[at][trial] = true;
        }
        let seg = track.index_at(race.car().z);
        while at + 1 < spans.len() && seg >= spans[at].end {
            took[at][trial] = race.tick() - entered;
            entered = race.tick();
            at += 1;
        }
        took[at][trial] = race.tick() - entered;
    });
    let median = |row: &[u32; TRIALS]| {
        let mut sorted = *row;
        sorted.sort_unstable();
        sorted[TRIALS / 2]
    };
    for (i, s) in spans.iter().enumerate() {
        let road = &segs[s.start..s.end];
        let mut label = format!("{:?}", s.kind);
        if !track.objects_in(s.start, s.end).is_empty() {
            label += " +objects";
        }
        for (surface, name) in [
            (Surface::Gravel, " +gravel"),
            (Surface::Ice, " +ice"),
            (Surface::Puddle, " +puddle"),
        ] {
            if road.iter().any(|x| x.surface == surface) {
                label += name;
            }
        }
        let here = median(&took[i]);
        let after = spans.get(i + 1).map(|_| median(&took[i + 1]));
        for trial in 0..TRIALS {
            // A mistake made here is often paid for on the way out, so the
            // next span's loss counts too, up to this one's.
            let lost = took[i][trial].saturating_sub(here);
            let exit = after.map_or(0, |m| took[i + 1][trial].saturating_sub(m));
            let lost = lost + exit.min(lost);
            let kind = format!("{:?}", s.kind);
            let both = [kind.clone(), label.clone()];
            for l in &both[usize::from(kind == label)..] {
                let l = l.clone();
                add(t, l.clone(), 0, 1);
                if lost >= SLOW {
                    add(t, l.clone(), if hit[i][trial] { 2 } else { 1 }, 1);
                    add(t, l, 3, lost as u64);
                }
            }
        }
    }
}

fn print_losses(all: &Tally) {
    println!(
        "{:36} {:>8} {:>12} {:>12} {:>8}",
        "span", "drives", "slow, clean", "slow, hit", "mean s"
    );
    for (label, row) in all {
        let col = |c: usize| row.get(c).copied().unwrap_or(0) as f64;
        if col(0) < 800.0 {
            continue;
        }
        let slow = (col(1) + col(2)).max(1.0);
        println!(
            "{label:36} {:>8} {:>11.2}% {:>11.2}% {:>8.2}",
            col(0),
            100.0 * col(1) / col(0),
            100.0 * col(2) / col(0),
            col(3) / slow / racer_sim::TICKS_PER_SEC as f64
        );
    }
}

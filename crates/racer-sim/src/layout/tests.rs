use proptest::prelude::*;

use super::code::{DRAFT_PREFIX, SHARE_PREFIX};
use super::*;
use crate::biome::Biome;
use crate::codec::{base32, crc16, ALPHABET};
use crate::input::Input;
use crate::race::Race;
use crate::run::{state_hash, RunPhase, RunState};
use crate::track::{fixtures, ObjectKind, Surface};

#[test]
fn a_layouts_ghost_is_kept_under_its_road_and_survives_the_file() {
    use crate::ghost::{Ghost, GhostStore, Mode};
    let l = hand_made();
    let key = l.ghost_key();
    assert_eq!(key, (l.hash(), GHOST_INDEX, 0));
    let renamed = Layout {
        name: "X".into(),
        ..l.clone()
    };
    assert_eq!(renamed.ghost_key(), key);
    let mut store = GhostStore::new();
    let g = Ghost {
        loadout: CUSTOM_LOADOUT,
        ticks: 100,
        log: Vec::new(),
    };
    for mode in [Mode::Timed, Mode::Free] {
        assert!(store.offer(key, mode, g.clone()));
    }
    let back = GhostStore::decode(&store.encode(crate::SIM_EPOCH), crate::SIM_EPOCH);
    assert_eq!(back.get(key, Mode::Timed), Some(&g));
    assert_eq!(back.get(key, Mode::Free), Some(&g));
}

/// A hand-made layout: the sweep-and-hairpin fixture with a name.
fn hand_made() -> Layout {
    Layout {
        name: "HAIRPIN".into(),
        ..Layout::from_track(&fixtures::sweep_and_hairpin())
    }
}

/// The first bundled course, without its proof: a layout that proves.
fn course() -> Layout {
    bundled::layouts()[0].unproven()
}

/// A scripted driver: weave, brake now and then, drift on a pattern.
fn script(n: u32) -> Input {
    let steer = [0, 1, 2, 3, 0, -1, -2, -3][(n / 37 % 8) as usize];
    Input::new(steer, n % 211 < 20, n % 401 < 60)
}

/// Drive a one-track run with [`script`] to its end and hash it.
fn drive_hash(key: u64, track: Arc<Track>) -> u64 {
    let mut run = RunState::single(key, track, CUSTOM_LOADOUT);
    let mut n = 0;
    while run.phase() == RunPhase::Racing {
        run.step(script(n));
        n += 1;
    }
    state_hash(&run)
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_fork_is_the_generated_road_exactly_and_races_identically() {
    for (seed, index, branch) in [(1, 0, 0), (7, 2, 1), (3, 4, 1)] {
        let built = build(seed, index, branch, Effort::default());
        let f = fork(seed, index, branch);
        assert_eq!(f.provenance.to_string().split(':').count(), 5);
        // Decoded from its code, the layout builds the generated track
        // exactly once the generated timers are put back.
        let decoded = Layout::from_code(&f.layout.to_code().unwrap()).unwrap();
        assert_eq!(decoded, f.layout);
        let mut t = decoded.track().unwrap();
        t.set_allotments(built.track.allot_ticks().to_vec());
        assert_eq!(t, *built.track);
        assert_eq!(
            crate::track::track_hash(&t),
            crate::track::track_hash(&built.track)
        );
        // So the same inputs drive to the same state hash.
        assert_eq!(
            drive_hash(9, Arc::new(t)),
            drive_hash(9, built.track.clone())
        );
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_fork_has_no_problems_and_its_code_is_within_budget() {
    for seed in 0..6 {
        for index in 0..crate::gen::difficulty::TRACKS {
            let l = fork(seed, index, 1).layout;
            assert_eq!(l.check(), vec![], "{seed} {index}");
            let code = l.to_code().unwrap();
            assert!(code.starts_with(DRAFT_PREFIX));
            // DESIGN §9.5: typical codes are a few hundred characters,
            // every one under 1 KB.
            assert!(code.len() < 1024, "{} characters", code.len());
        }
    }
}

#[test]
fn an_unproven_layout_drives_with_no_timer() {
    let l = hand_made();
    assert_eq!(l.standing(), Standing::Unproven);
    assert!(l.timed_track().is_none());
    let (track, timed) = race_track(&l).unwrap();
    assert!(!timed);
    assert!(track.allot_ticks().is_empty());
    // Untimed is the race's own cap, as calibration drives.
    let race = Race::new(track, CUSTOM_LOADOUT.params());
    assert_eq!(race.timer(), crate::race::MAX_RACE_TICKS);
    assert_eq!(l.verify(), Verified::Unproven);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_proof_is_stamped_and_the_stamp_is_checked() {
    let (proven, report) = course().prove().expect("the course proves");
    assert_eq!(report.loadouts, 1);
    assert_eq!(report.calibrated_on, CUSTOM_LOADOUT);
    assert_eq!(proven.standing(), Standing::Proven);
    let p = proven.proof.clone().unwrap();
    assert_eq!(p.epoch, crate::SIM_EPOCH);
    assert_eq!(p.allot_ticks.len(), proven.checkpoints.len());

    // Proven: timed, shared as RL, and it reads back proven.
    let (track, timed) = race_track(&proven).unwrap();
    assert!(timed);
    assert_eq!(track.allot_ticks(), &p.allot_ticks[..]);
    let code = proven.to_code().unwrap();
    assert!(code.starts_with(SHARE_PREFIX));
    let back = Layout::from_code(&code).unwrap();
    assert_eq!(back, proven);
    assert_eq!(back.standing(), Standing::Proven);
    assert_eq!(back.verify(), Verified::Confirmed);

    // Renaming keeps the proof: the name is not the road.
    let renamed = Layout {
        name: "OTHER".into(),
        ..proven.clone()
    };
    assert_eq!(renamed.standing(), Standing::Proven);

    // An edit after proving breaks the stamp, and races untimed.
    let mut edited = proven.clone();
    edited.segments[50].curve_milli += 1;
    assert_eq!(edited.check(), vec![]);
    assert_eq!(edited.standing(), Standing::BadStamp);
    assert!(edited.timed_track().is_none());
    // Timers loosened by hand break it too.
    let mut loose = proven.clone();
    loose.proof.as_mut().unwrap().allot_ticks[0] += 120;
    assert_eq!(loose.standing(), Standing::BadStamp);
    assert!(matches!(loose.verify(), Verified::Reproved(l) if *l == proven));
    // Another epoch's proof is stale, not bad: prove again.
    let mut old = proven.clone();
    let hash = old.hash();
    let q = old.proof.as_mut().unwrap();
    q.epoch += 1;
    q.stamp = stamp(hash, &q.allot_ticks, q.epoch);
    assert_eq!(old.standing(), Standing::Stale);
    assert!(old.timed_track().is_none());
    assert!(matches!(old.verify(), Verified::Reproved(l) if *l == proven));
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn proving_is_deterministic_and_ignores_an_old_proof() {
    let a = course().prove().unwrap().0;
    let b = a.prove().unwrap().0;
    assert_eq!(a, b);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives a whole course; Miri cannot finish that lap in CI"
)]
fn a_layout_that_cannot_be_driven_is_not_proven() {
    // A wall of rocks across the road a few segments past the first gate.
    let mut l = course();
    for x in [-5.0, -3.0, -1.0, 1.0, 3.0, 5.0] {
        l.objects.push(Object {
            seg: l.checkpoints[0] + 20,
            x_cm: (x * 100.0) as i16,
            kind: ObjectKind::Rock,
        });
    }
    l.objects.sort_by_key(|o| o.seg);
    assert_eq!(l.check(), vec![]);
    match l.prove() {
        Err(ProveError::Failed(f, cost)) => {
            assert!(cost > 0);
            assert!(
                matches!(f, Failure::CrashProne | Failure::Undrivable),
                "{f:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_drift_corner_past_the_finish_is_a_problem_not_a_failed_proof() {
    let l = course();
    let finish = *l.checkpoints.last().unwrap() as usize;
    let n = l.segments.len();
    assert!(n > finish + 20, "the course has runoff");
    let flag = |l: &mut Layout, from: usize, to: usize| {
        for s in &mut l.segments[from..to] {
            s.flags |= flags::DRIFT_REQ;
        }
    };
    // In the runoff, and on the finish line itself: never driven.
    let mut past = l.clone();
    flag(&mut past, finish + 5, finish + 15);
    flag(&mut past, finish + 17, n);
    assert_eq!(
        past.check(),
        vec![
            Problem::DriftPastFinish(finish as u32 + 5),
            Problem::DriftPastFinish(finish as u32 + 17),
        ]
    );
    assert!(!Problem::DriftPastFinish(0).structural());
    assert!(matches!(past.prove(), Err(ProveError::Problems(p)) if p.len() == 2));
    let mut on = l.clone();
    flag(&mut on, finish, finish + 3);
    assert_eq!(on.check(), vec![Problem::DriftPastFinish(finish as u32)]);
    // A corner that starts before the line is driven up to it: the flag
    // past the line is part of that corner, not a problem.
    let mut across = l.clone();
    flag(&mut across, finish - 3, finish + 3);
    assert_eq!(across.check(), vec![]);
}

#[test]
fn problems_name_what_is_wrong() {
    let mut l = hand_made();
    l.segments[3].curve_milli = 400;
    l.segments[4].pitch_milli = -400;
    l.segments[5].half_width_cm = 100;
    l.objects.push(Object {
        seg: 199,
        x_cm: 2000,
        kind: ObjectKind::Post,
    });
    l.traffic.push(TrafficCar::new(20.0, 20.0, 0.0));
    l.traffic.push(TrafficCar::new(200.0, 90.0, 9.0));
    assert_eq!(
        l.check(),
        vec![
            Problem::Curve(3),
            Problem::Pitch(4),
            Problem::Width(5),
            Problem::ObjectOffRoad(0),
            Problem::TrafficStart(0),
            Problem::TrafficSpeed(1),
            Problem::TrafficLane(1),
        ]
    );
    assert!(matches!(l.prove(), Err(ProveError::Problems(p)) if p.len() == 7));

    // Structural problems come alone, and stop the build and the code.
    let mut s = hand_made();
    s.checkpoints = vec![50, 40];
    assert_eq!(s.check(), vec![Problem::Gates]);
    assert_eq!(s.track(), Err(Problem::Gates));
    assert_eq!(s.to_code(), Err(CodeError::Unencodable));
    let mut f = hand_made();
    f.segments[7].flags = flags::CREST;
    assert_eq!(f.structure(), Err(Problem::Flags(7)));
    for bad in [" A", "A ", "A  B", "a", "ABCDEFGHIJKLM", "Ä"] {
        assert!(!valid_name(bad), "{bad:?}");
    }
    assert!(valid_name("") && valid_name("RIVER RUN 2"));
    let mut short = hand_made();
    short.segments.truncate(100);
    short.checkpoints = vec![10, 99];
    assert_eq!(short.check(), vec![Problem::TooShort, Problem::NoLaunch]);
}

#[test]
fn a_hand_made_code_is_pinned() {
    // Moves only with LAYOUT_FORMAT: the road is fixed data.
    let code = hand_made().to_code().unwrap();
    assert_eq!(code, PINNED_DRAFT, "{} characters", code.len());
}

/// [`a_hand_made_code_is_pinned`]'s code.
const PINNED_DRAFT: &str =
    "RD047GE70224Y86Y8QZR4290080G0ZZ0010200J87Z51Z0F0A2RY8ZJ3ZMRZJ7J5H8F0FR1FZZWAW5QR09CZ40GC1DC1V9M";

/// RIDGE RUN's share code as Phase 2 shipped it, before biomes: format 1.
const RIDGE_RUN_BEFORE_BIOMES: &str = concat!(
    "RL04M7JH40RR948N1QH7ZZX6BJ5G5GBMHC864K4H0RJW7TCQ4B0B0QZX8EGT10MT",
    "KN2ZZZZZ006D9TKA5238EG9ZZZZW01PG60C049H0Z8K28G0RP5S203300Z030602",
    "4RGF8001018G87ZW210M810000R52G80QZR80G8M84P432BGEH5S2R2GN4B0B07T",
    "0P432BG09019GZZMRD2090QZZMSQ5RC4B3C2ZT8V2R435SWSZHFX14S3YHZN4S4F",
    "T7YMK4SZAZT2BZY26RP219EDRFZZ9KEBH8GP6R5ZZYY0ZZZZZG0ABYDVMJS0M842",
    "0RGR88J5RWMCCWMX2H8NA5EKDR38S61GB4J94CC481GJHKKMTD6QCB2SPM9S4HJ9",
    "0CCC8C448400101GGGHJHHKJKKKMACX6WKTFZZZZ01F202B48GY82D06982Q0HP6",
    "M16Q0BN043C0MW0K80M40HM2404700AY8J4H4928J400AY0928J4H49280NR015G",
    "KKKKG2M0348J4H4928J4H4928J4H800AD3G1G40680014402K01J201VJ0C2009D",
    "C0V80CGR02YQ00YYG0F7R07G53NB8TA85MHR",
);

#[test]
#[cfg_attr(
    miri,
    ignore = "decodes a long share code for every biome; Miri had not finished after 7 minutes"
)]
fn a_code_from_before_biomes_reads_as_a_meadow_and_repainting_keeps_its_proof() {
    // Old codes: format 1, a meadow, the proof standing.
    let old = Layout::from_code(RIDGE_RUN_BEFORE_BIOMES).unwrap();
    assert_eq!(old.biome, Biome::Meadow);
    assert_eq!(old.to_bytes().unwrap()[0], LAYOUT_FORMAT_PLAIN);
    assert_eq!(old.to_code().unwrap(), RIDGE_RUN_BEFORE_BIOMES);
    if crate::SIM_EPOCH == bundled::MADE_IN {
        assert_eq!(old.standing(), Standing::Proven);
    }
    assert_eq!(PINNED_DRAFT, hand_made().to_code().unwrap());
    assert_eq!(
        Layout::from_code(PINNED_DRAFT).unwrap().biome,
        Biome::Meadow
    );
    // Repainted: format 2, the same digest, the same stamp, still proven,
    // and it reads back with its biome.
    for b in Biome::ALL {
        let painted = Layout {
            biome: b,
            ..old.clone()
        };
        let bytes = painted.to_bytes().unwrap();
        let want = if b == Biome::Meadow {
            LAYOUT_FORMAT_PLAIN
        } else if b.code() < 8 {
            LAYOUT_FORMAT
        } else {
            LAYOUT_FORMAT_WIDE
        };
        assert_eq!(bytes[0], want, "{b:?}");
        assert_eq!(painted.hash(), old.hash());
        assert_eq!(painted.proof, old.proof);
        assert_eq!(painted.standing(), old.standing());
        assert_eq!(painted.ghost_key(), old.ghost_key());
        let code = painted.to_code().unwrap();
        assert!(code.starts_with(SHARE_PREFIX));
        assert_eq!(Layout::from_code(&code), Ok(painted.clone()));
        // Format 2 adds at most one character; format 3's extra bit, at
        // most one more.
        let extra = if b.code() < 8 { 1 } else { 2 };
        assert!(
            code.len() <= RIDGE_RUN_BEFORE_BIOMES.len() + extra,
            "{b:?} {} vs {}",
            code.len(),
            RIDGE_RUN_BEFORE_BIOMES.len()
        );
    }
}

#[test]
fn format_two_has_one_spelling_and_refuses_unknown_biomes() {
    let l = Layout {
        biome: Biome::Coast,
        ..hand_made()
    };
    let bytes = l.to_bytes().unwrap();
    assert_eq!(bytes[0], LAYOUT_FORMAT);
    assert_eq!(Layout::from_bytes(&bytes), Ok(l.clone()));
    // The biome field (Coast = 1) written as a meadow (0), or as a code
    // format 3 owns (8, which does not fit the three bits and is not a
    // format-2 biome): refused. 5–7 are Las Vegas, Kyoto and Santorini.
    assert_eq!(
        bytes,
        [
            vec![LAYOUT_FORMAT],
            super::code::encode_body(&l, Some((1, 3)))
        ]
        .concat()
    );
    let meadow = [
        vec![LAYOUT_FORMAT],
        super::code::encode_body(&l, Some((0, 3))),
    ]
    .concat();
    assert_eq!(
        Layout::from_bytes(&meadow),
        Err(CodeError::Malformed),
        "format 2 refuses a meadow"
    );
    for b in [Biome::Vegas, Biome::Kyoto, Biome::Santorini] {
        let painted = Layout {
            biome: b,
            ..l.clone()
        };
        assert_eq!(painted.to_bytes().unwrap()[0], LAYOUT_FORMAT, "{b:?}");
        assert_eq!(
            Layout::from_code(&painted.to_code().unwrap())
                .unwrap()
                .biome,
            b
        );
    }
    let paris = Layout {
        biome: Biome::Paris,
        ..l.clone()
    };
    let wide = paris.to_bytes().unwrap();
    assert_eq!(wide[0], LAYOUT_FORMAT_WIDE);
    assert_eq!(Layout::from_bytes(&wide).unwrap().biome, Biome::Paris);
    // Format 3 spelling of a biome format 2 already owns, and of a number
    // no biome has: refused. One spelling per layout.
    for bad in [0u32, 1, 4, 7, 9, 15] {
        let bytes = [
            vec![LAYOUT_FORMAT_WIDE],
            super::code::encode_body(&l, Some((bad, 4))),
        ]
        .concat();
        assert_eq!(
            Layout::from_bytes(&bytes),
            Err(CodeError::Malformed),
            "{bad}"
        );
    }
    // A format-1 body under the format-2 byte has no biome to read.
    let mut plain = hand_made().to_bytes().unwrap();
    plain[0] = LAYOUT_FORMAT;
    assert!(Layout::from_bytes(&plain).is_err());
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_fork_keeps_its_tracks_biome() {
    for index in 0..crate::gen::difficulty::TRACKS {
        let f = fork(2, index, 0);
        assert_eq!(f.layout.biome, Biome::of_track(index));
        let back = Layout::from_code(&f.layout.to_code().unwrap()).unwrap();
        assert_eq!(back.biome, f.layout.biome);
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "tries every one-character edit of a share code; thousands of decodes under Miri"
)]
fn every_single_character_typo_is_caught() {
    let code = hand_made().to_code().unwrap();
    let body = &code.as_bytes()[DRAFT_PREFIX.len()..];
    for i in 0..body.len() {
        for &c in ALPHABET {
            if c == body[i] {
                continue;
            }
            let mut typo = code.clone().into_bytes();
            typo[DRAFT_PREFIX.len() + i] = c;
            let typo = String::from_utf8(typo).unwrap();
            assert!(Layout::from_code(&typo).is_err(), "{i} {}", c as char);
        }
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "tries thousands of edits of every bundled course's code; too slow under Miri"
)]
fn a_dropped_doubled_or_swapped_character_is_never_another_layout() {
    // Past one-character typos: the slips a person copying a code by hand
    // makes. A swap of two neighbours is a burst of at most ten bits, which
    // CRC-16 always catches; a dropped or doubled character shifts every
    // bit after it, which the padding rule and the checksum catch. Each
    // edit is refused, or (a swap of two alike characters) the same layout.
    for course in bundled::layouts() {
        let code = course.to_code().unwrap();
        let (prefix, body) = code.split_at(SHARE_PREFIX.len());
        let body = body.as_bytes();
        let mut edits = Vec::new();
        for i in 0..body.len() {
            let mut dropped = body.to_vec();
            dropped.remove(i);
            let mut doubled = body.to_vec();
            doubled.insert(i, body[i]);
            edits.extend([dropped, doubled]);
            if i + 1 < body.len() && body[i] != body[i + 1] {
                let mut swapped = body.to_vec();
                swapped.swap(i, i + 1);
                edits.push(swapped);
            }
        }
        for edit in edits {
            let text = format!("{prefix}{}", String::from_utf8(edit).unwrap());
            match Layout::from_code(&text) {
                Err(_) => {}
                Ok(l) => assert_eq!(l, course, "{text}"),
            }
        }
    }
}

#[test]
fn codes_are_forgiven_what_retyping_does() {
    let l = hand_made();
    let code = l.to_code().unwrap();
    let loose = format!(
        "  {}-{}\n",
        code[..20].to_ascii_lowercase(),
        code[20..].replace('0', "O")
    );
    assert_eq!(Layout::from_code(&loose), Ok(l));
    assert_eq!(Layout::from_code("XX123"), Err(CodeError::Prefix));
    assert_eq!(Layout::from_code("RDU"), Err(CodeError::Character));
    assert_eq!(
        Layout::from_code(&"R".repeat(MAX_CODE_CHARS + 1)),
        Err(CodeError::TooLong)
    );
    // A draft's bytes under the share prefix (proof bit clear) are refused.
    let swapped = code.replacen(DRAFT_PREFIX, SHARE_PREFIX, 1);
    assert_eq!(Layout::from_code(&swapped), Err(CodeError::Malformed));
}

#[test]
fn layout_files_and_provenance_read_back() {
    let p = Provenance {
        run_seed: 0xDEAD_BEEF,
        index: 3,
        branch: 1,
        epoch: 1,
    };
    let text = p.to_string();
    assert_eq!(text, "fork:0x00000000deadbeef:3:1:e1");
    assert_eq!(Provenance::parse(&text), Some(p));
    for bad in [
        "fork:0xdeadbeef:3:1:e1",
        "fork:0x+0000000deadbeef:3:1:e1",
        "fork:0x00000000deadbeef:3:1",
        "seed:1",
        "fork:0x+0000000deadbeef:3:1:e1",
        "fork:0x00000000deadbeef:+3:1:e1",
        "fork:0x00000000deadbeef:03:1:e1",
        "fork:0x00000000deadbeef:3:+1:e1",
        "fork:0x00000000deadbeef:3:01:e1",
        "fork:0x00000000deadbeef:3:1:e+1",
        "fork:0x00000000deadbeef:3:1:e01",
    ] {
        assert_eq!(Provenance::parse(bad), None, "{bad}");
    }
    let code = hand_made().to_code().unwrap();
    let f = LayoutFile {
        code: code.clone(),
        origin: Some(text),
    };
    let encoded = f.encode();
    assert_eq!(LayoutFile::parse(&encoded), Some(f));
    let commented = format!(
        "# a course\n\n{}\norigin later:format\n",
        code.to_ascii_lowercase()
    );
    let g = LayoutFile::parse(&commented).unwrap();
    assert_eq!(g.origin.as_deref(), Some("later:format"));
    assert_eq!(Layout::from_code(&g.code), Ok(hand_made()));
    assert_eq!(LayoutFile::parse("# nothing here\n"), None);
}

// ------------------------------------------------- run files of custom races

/// Drive a custom race of `layout` with [`script`] to its end, save it as
/// a run file the way the game does, and return the live run and the text.
fn saved_custom(layout: &Layout, timed: bool) -> (RunState, String) {
    use crate::replay::{encode_run, Ending, Replay, RunFile};
    let raced = if timed {
        layout.clone()
    } else {
        layout.unproven()
    };
    let track = Arc::new(raced.raced_track().unwrap());
    assert_eq!(!track.allot_ticks().is_empty(), timed);
    let mut run = RunState::single(raced.hash(), track, CUSTOM_LOADOUT);
    let mut n = 0;
    while run.phase() == RunPhase::Racing {
        run.step(script(n));
        n += 1;
    }
    let f = RunFile {
        epoch: crate::SIM_EPOCH,
        ending: if run.phase() == RunPhase::Won {
            Ending::Won
        } else {
            Ending::Lost
        },
        replay: Replay::of(&run),
        layout: Some(raced.to_code().unwrap()),
        daily: None,
    };
    (run, encode_run(&f))
}

/// Replay a run file's custom race from its text alone.
fn replay_custom(text: &str) -> RunState {
    let f = crate::replay::decode_run(text).unwrap();
    let layout = Layout::from_code(f.layout.as_deref().unwrap()).unwrap();
    assert_eq!(layout.hash(), f.replay.run_seed, "keyed by its road");
    let track = Arc::new(layout.raced_track().unwrap());
    f.replay
        .reconstruct_single(track, CUSTOM_LOADOUT, |_| {})
        .unwrap()
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives a whole course; Miri cannot finish that lap in CI"
)]
fn a_custom_race_saves_as_a_v2_run_file_that_replays_exactly() {
    let proven = bundled::layouts().remove(0);
    for timed in [true, false] {
        let (live, text) = saved_custom(&proven, timed);
        assert!(text.starts_with("racer-run 2\nepoch "), "{text}");
        let code_line = text.lines().nth(4).unwrap();
        let prefix = if timed { "layout RL" } else { "layout RD" };
        assert!(code_line.starts_with(prefix), "{code_line}");
        let f = crate::replay::decode_run(&text).unwrap();
        assert_eq!(crate::replay::encode_run(&f), text, "round trip");
        let back = replay_custom(&text);
        assert_eq!(state_hash(&back), state_hash(&live), "timed {timed}");
        assert_eq!(back.results(), live.results());
    }
    // A proof from older rules still replays with the timers it raced
    // with: raced_track does not ask the stamp.
    let old = Layout::from_code(FIRST_LIGHT_RULES_1).unwrap();
    let (live, text) = saved_custom(&old, true);
    assert_eq!(state_hash(&replay_custom(&text)), state_hash(&live));
}

#[test]
fn run_files_of_both_versions_read_and_damaged_layout_lines_do_not() {
    use crate::replay::{decode_run, RunFileError};
    let v1 = "racer-run 1\nepoch 1\nending won\nseed 0x0000000000000007\nlog v1 3:C\n";
    let f = decode_run(v1).unwrap();
    assert_eq!(f.layout, None);
    assert_eq!(crate::replay::encode_run(&f), v1, "generated runs stay v1");
    let code = hand_made().to_code().unwrap();
    let v2 = format!(
        "racer-run 2\nepoch 1\nending lost\nseed 0x0000000000000007\nlayout {code}\nlog v1 3:C\n"
    );
    assert_eq!(decode_run(&v2).unwrap().layout.as_deref(), Some(&*code));
    for bad in [
        "racer-run 2\nepoch 1\nending lost\nseed 0x07\nlog v1 3:C\n".to_string(),
        "racer-run 2\nepoch 1\nending lost\nseed 0x0000000000000007\nlayout \nlog v1\n".into(),
        "racer-run 2\nepoch 1\nending lost\nseed 0x0000000000000007\nlayout A B\nlog v1\n".into(),
        "racer-run 2\nepoch 1\nending lost\nseed 0x0000000000000007\nlog v1 3:C\n".into(),
    ] {
        assert!(decode_run(&bad).is_err(), "{bad}");
    }
    assert_eq!(
        decode_run("racer-run 2\nepoch 1\nending won\nseed 0x0000000000000007\nlog v1\n"),
        Err(RunFileError::Field("layout"))
    );
}

// ------------------------------------------------------ long layouts (§9.4)

#[test]
fn the_perfect_band_only_widens_and_is_the_generated_one_at_a_minute() {
    use crate::gen::difficulty::PERFECT_LEFT;
    assert_eq!(perfect_band(BAND_REF_SEGS), PERFECT_LEFT);
    let (lo, hi) = PERFECT_LEFT;
    for segs in [MIN_SEGMENTS as u32, 300, 599, 600, 601, 1200, 1800, 2047] {
        let (a, b) = perfect_band(segs);
        assert!(a <= lo && b >= hi, "{segs}: {a}..{b}");
        assert!(a == lo || b == hi, "only one edge moves");
    }
    // Three minutes of road: three times the room at the top.
    assert_eq!(perfect_band(3 * BAND_REF_SEGS), (lo, 3 * hi));
    // Half a minute: half the room at the bottom.
    assert_eq!(perfect_band(BAND_REF_SEGS / 2), (lo / 2, hi));
    // The custom rules carry it; the generated rules never do.
    assert_eq!(rules(1, 1800).perfect_left, perfect_band(1800));
}

/// `parts` end to end: each part's road up to its finish (the last one's
/// run-out kept), every gate kept but thinned to [`MAX_GATES`], objects
/// kept, traffic dropped.
fn chain(parts: &[Layout]) -> Layout {
    let mut out = Layout::default();
    for (k, p) in parts.iter().enumerate() {
        let off = out.segments.len() as u32;
        let fin = *p.checkpoints.last().unwrap() as usize;
        let end = if k + 1 == parts.len() {
            p.segments.len()
        } else {
            fin
        };
        out.segments.extend_from_slice(&p.segments[..end]);
        out.checkpoints
            .extend(p.checkpoints.iter().map(|&c| c + off));
        out.objects.extend(
            p.objects
                .iter()
                .filter(|o| (o.seg as usize) < end)
                .map(|o| Object {
                    seg: o.seg + off,
                    ..*o
                }),
        );
    }
    let n = out.checkpoints.len();
    if n > MAX_GATES {
        let last = out.checkpoints[n - 1];
        let mut cps: Vec<u32> = (1..MAX_GATES)
            .map(|i| out.checkpoints[i * n / MAX_GATES - 1])
            .collect();
        cps.push(last);
        cps.dedup();
        out.checkpoints = cps;
    }
    out
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_three_minute_layout_proves_under_the_scaled_band() {
    // Three first tracks end to end: about 7.6 km, three minutes for the
    // perfect bot. Under the generated band (18 s at most left) it fails
    // at the top; under its own band it proves, and races timed past the
    // old four-minute cap.
    let l = chain(&[
        fork(3, 0, 0).layout,
        fork(5, 1, 0).layout,
        fork(7, 0, 0).layout,
    ]);
    assert_eq!(l.check(), vec![]);
    assert!(l.length() > 7000.0, "{}", l.length());
    let (proven, report) = l.prove().expect("a long layout proves");
    let (lo, hi) = crate::gen::difficulty::PERFECT_LEFT;
    assert!(report.perfect_left > hi, "it needed the wider band");
    let band = perfect_band(*l.checkpoints.last().unwrap());
    assert!((band.0..=band.1).contains(&report.perfect_left));
    assert!(report.perfect_left >= lo);
    assert_eq!(proven.standing(), Standing::Proven);
    let track = proven.timed_track().unwrap();
    assert!(crate::race::race_cap(&track) > crate::race::MAX_RACE_TICKS);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn the_race_cap_only_grows_for_roads_no_generator_makes() {
    use crate::race::{race_cap, MAX_RACE_TICKS, RACE_CAP_SPEED};
    for (seed, index, branch) in [(1, 0, 0), (2, 4, 1), (3, 2, 0)] {
        let t = build(seed, index, branch, Effort::default()).track;
        assert_eq!(race_cap(&t), MAX_RACE_TICKS);
        assert!(
            t.finish_z() < RACE_CAP_SPEED * 240.0 * 0.85,
            "{}",
            t.finish_z()
        );
    }
    let long = chain(&[course(), course(), course()]).track().unwrap();
    let cap = race_cap(&long);
    assert!(cap > MAX_RACE_TICKS);
    let race = Race::new(Arc::new(long), CUSTOM_LOADOUT.params());
    assert_eq!(race.timer(), cap, "free drive gets the whole cap");
}

/// FIRST LIGHT as Phase 1 shipped it: stamped under [`PROOF_RULES`] 1.
const FIRST_LIGHT_RULES_1: &str = concat!(
    "RL04MSP544A9745J0REKW9ZZZZZ00HP0Z0ZH492FHFR20H7RQW1141Y1XST01Y4H",
    "C9Y40FC824Z207P44G7P03WSTJ4A441J0FY068G2192CR7G9E7B2R1YG5GSEAJGC",
    "Q5R70JWEP5G3ZZ9MC0JZW4GGAFZG1G4G869K21ZZM9H4RC493J7WG0ZK4CH7WR0Z",
    "G412FSG1Z0820ZG03YCHZZZX0CH021J4SGFZ8K68GR8G681ZZ93CB0GCQ6W7ZZ1K",
    "EBGR8P6R5ZZZ028803JC3R4K3G0GG48W044G3G14401S650G840G00QZT8008084",
    "23ZZZKG5ZZZZW00ZZSFJR888A4G90120008CC8H2CRMK96PJJJSFZY3ZZ1DPJS9B",
    "6PJ54RKH2080J09022H5462399YVZFZZZZR0BVZZ9ZMWQDJWPB5JJPPCSH208048",
    "JJJ31GRE31TE3ZDZYZZZZZG06N015JW0X4GTW0F750JA06Y06J06H2R1E005F092",
    "8J4H4928J4P00S2R02JH00A6DCFCPXN00QNW",
);

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_stamp_from_older_rules_is_stale_and_proves_again_to_the_same_timers() {
    let old = Layout::from_code(FIRST_LIGHT_RULES_1).unwrap();
    if crate::SIM_EPOCH == bundled::MADE_IN {
        assert_eq!(old.standing(), Standing::Stale);
    }
    assert!(old.timed_track().is_none(), "not this build's proof");
    let now = bundled::layouts().remove(0);
    assert_eq!(old.unproven(), now.unproven(), "the same road");
    match old.verify() {
        Verified::Reproved(l) => {
            assert_eq!(*l, now);
            assert_eq!(l.proof.unwrap().allot_ticks, old.proof.unwrap().allot_ticks);
        }
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------- property

fn segment() -> impl Strategy<Value = Segment> {
    (
        prop_oneof![-200i16..200, any::<i16>()],
        prop_oneof![-300i16..300, any::<i16>()],
        prop_oneof![Just(600u16), Just(450u16), any::<u16>()],
        0usize..4,
        0u8..8,
    )
        .prop_map(|(c, p, w, s, f)| Segment {
            curve_milli: c,
            pitch_milli: p,
            half_width_cm: w,
            surface: Surface::ALL[s],
            flags: f & AUTHORED_FLAGS,
        })
}

fn runs_of_segments() -> impl Strategy<Value = Vec<Segment>> {
    // Runs of equal segments, as editors and generators make them.
    prop::collection::vec((segment(), 1usize..40), 1..30).prop_map(|runs| {
        runs.into_iter()
            .flat_map(|(s, n)| std::iter::repeat_n(s, n))
            .take(MAX_SEGMENTS)
            .collect()
    })
}

fn layout() -> impl Strategy<Value = Layout> {
    (
        runs_of_segments(),
        prop::collection::vec(any::<u32>(), 1..=MAX_GATES),
        prop::collection::vec((any::<u32>(), any::<i16>(), any::<bool>()), 0..40),
        prop::collection::vec((0..=MAX_TRAFFIC_Z0_DM, any::<u16>(), any::<i16>()), 0..10),
        prop::collection::vec(0usize..NAME_CHARSET.len() - 1, 0..=NAME_MAX),
        prop::option::of((
            prop::collection::vec(1..=crate::race::MAX_RACE_TICKS, MAX_GATES),
            0u32..1000,
            any::<u32>(),
        )),
        0u8..Biome::ALL.len() as u8,
    )
        .prop_map(|(segments, gates, objects, traffic, name, proof, biome)| {
            let n = segments.len() as u32;
            let mut checkpoints: Vec<u32> = if n < 2 {
                Vec::new()
            } else {
                gates.iter().map(|g| 1 + g % (n - 1)).collect()
            };
            checkpoints.sort_unstable();
            checkpoints.dedup();
            let mut objects: Vec<Object> = objects
                .into_iter()
                .map(|(s, x, rock)| Object {
                    seg: s % n,
                    x_cm: x,
                    kind: if rock {
                        ObjectKind::Rock
                    } else {
                        ObjectKind::Post
                    },
                })
                .collect();
            objects.sort_by_key(|o| o.seg);
            let traffic = traffic
                .into_iter()
                .map(|(z, v, lane)| TrafficCar {
                    z0_dm: z,
                    speed_dms: v,
                    lane_cm: lane,
                })
                .collect();
            let name: String = name.iter().map(|&i| NAME_CHARSET[i] as char).collect();
            let gates = checkpoints.len();
            let proof = proof.map(|(allot, epoch, stamp)| Proof {
                allot_ticks: allot[..gates].to_vec(),
                epoch,
                stamp,
            });
            Layout {
                name,
                segments,
                checkpoints,
                objects,
                traffic,
                proof,
                biome: Biome::from_code(biome).unwrap(),
            }
        })
        .prop_filter("structurally sound", |l| l.structure().is_ok())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    #[cfg_attr(
        miri,
        ignore = "builds and codes 256 random layouts; Miri cannot finish that many within 30s"
    )]
    fn any_layout_round_trips_through_its_code(l in layout()) {
        let code = l.to_code().unwrap();
        prop_assert!(code.len() <= MAX_CODE_CHARS);
        let back = Layout::from_code(&code).unwrap();
        prop_assert_eq!(&back, &l);
        prop_assert_eq!(back.to_code().unwrap(), code);
        // It always builds a track, and a race on it as raced starts.
        prop_assert!(back.track().is_ok());
        let mut race = Race::new(Arc::new(back.raced_track().unwrap()), CUSTOM_LOADOUT.params());
        race.step(Input::NEUTRAL);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "proptest calls getcwd, which Miri isolation rejects"
    )]
    fn any_text_is_a_layout_or_an_error(text in ".{0,300}") {
        let _ = Layout::from_code(&text);
        let _ = Layout::from_code(&format!("RD{text}"));
        let _ = Layout::from_code(&format!("RL{text}"));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "decodes 256 random bodies; Miri cannot finish that many within 30s"
    )]
    fn any_framed_body_is_a_layout_or_an_error(body in prop::collection::vec(any::<u8>(), 0..400)) {
        // Bodies with a valid checksum reach the bit-level decoder.
        let mut bytes = vec![LAYOUT_FORMAT];
        bytes.extend(&body);
        let crc = crc16(&bytes);
        bytes.extend(crc.to_be_bytes());
        for prefix in [DRAFT_PREFIX, SHARE_PREFIX] {
            if let Ok(l) = Layout::from_code(&format!("{prefix}{}", base32(&bytes))) {
                prop_assert!(l.structure().is_ok());
                prop_assert!(l.track().is_ok());
                prop_assert_eq!(Layout::from_code(&l.to_code().unwrap()), Ok(l));
            }
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "decodes 256 mutated codes; Miri cannot finish that many within 30s"
    )]
    fn a_mutated_code_is_never_a_panic(l in layout(), at in any::<prop::sample::Index>(), c in 0usize..32) {
        let mut code = l.to_code().unwrap().into_bytes();
        let i = 2 + at.index(code.len() - 2);
        code[i] = ALPHABET[c];
        let _ = Layout::from_code(&String::from_utf8(code).unwrap());
    }
}

#[test]
fn a_proof_with_a_zero_timer_is_not_a_layout() {
    // The solver refuses a zero allotment (`solver::raceable`): the race
    // starts with its first allotment as the timer and decrements it on
    // tick 1. A code is anyone's text, and its stamp is a digest anyone
    // can compute, so a zero has to be refused where a proof is read.
    let mut l = hand_made();
    let hash = l.hash();
    let allot = vec![0, 1200];
    l.proof = Some(Proof {
        stamp: stamp(hash, &allot, crate::SIM_EPOCH),
        allot_ticks: allot,
        epoch: crate::SIM_EPOCH,
    });
    assert_eq!(l.structure(), Err(Problem::ProofShape));
    assert_eq!(l.to_code(), Err(CodeError::Unencodable));
    assert!(l.timed_track().is_none());
    assert_eq!(l.raced_track(), Err(Problem::ProofShape));
    // The same proof, written as an encoder that skipped the check would.
    let body = super::code::encode_body(&l, None);
    let code = crate::codec::frame(SHARE_PREFIX, [vec![LAYOUT_FORMAT_PLAIN], body].concat());
    assert_eq!(Layout::from_code(&code), Err(CodeError::Malformed));
}

#[test]
#[cfg_attr(
    miri,
    ignore = "drives whole tracks; Miri cannot finish those laps in CI"
)]
fn a_long_single_section_layout_that_proves_past_four_minutes_encodes_and_races() {
    let mut l = chain(&[
        fork(3, 2, 0).layout,
        fork(5, 2, 0).layout,
        fork(7, 1, 0).layout,
    ]);
    // Keep only the finish gate and add an uphill climb up to MAX_SEGMENTS so
    // one section needs more than MAX_RACE_TICKS (four minutes) while staying
    // well under the long-layout race cap.
    l.segments.truncate(MAX_SEGMENTS);
    l.objects.retain(|o| (o.seg as usize) < l.segments.len());
    let seg_template = Segment {
        pitch_milli: PITCH_MAX,
        surface: crate::track::Surface::Puddle,
        ..Segment::default()
    };
    while l.segments.len() < MAX_SEGMENTS {
        l.segments.push(seg_template);
    }
    l.checkpoints = vec![(l.segments.len() - 1) as u32];
    l.segments.last_mut().unwrap().flags &= !crate::track::flags::DRIFT_REQ;
    for (i, s) in l.segments.iter_mut().enumerate() {
        if s.curve_milli == 0 {
            s.pitch_milli = PITCH_MAX;
            if i >= 60 {
                s.surface = crate::track::Surface::Puddle;
            }
        }
    }
    assert_eq!(l.check(), vec![]);
    let (proven, _) = l.prove().expect("long single-section layout proves");
    let allot = proven.proof.as_ref().unwrap().allot_ticks[0];
    assert!(
        allot > crate::race::MAX_RACE_TICKS,
        "expected section allotment > MAX_RACE_TICKS ({}), got {allot}",
        crate::race::MAX_RACE_TICKS
    );
    assert_eq!(proven.structure(), Ok(()));
    assert_eq!(proven.check(), vec![]);
    let code = proven.to_code().expect("a proven layout must encode");
    assert_eq!(Layout::from_code(&code), Ok(proven.clone()));
    let timed = proven
        .timed_track()
        .expect("a proven layout must race timed");
    assert_eq!(timed.allot_ticks(), &[allot]);
    assert!(proven.raced_track().is_ok());
    assert_eq!(proven.verify(), Verified::Confirmed);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "builds and codes a 2000-segment layout several times; Miri took over four minutes"
)]
fn a_long_layout_proof_accepts_timers_up_to_its_race_cap_and_rejects_past_it() {
    let mut l = Layout {
        segments: vec![Segment::default(); 2000],
        checkpoints: vec![1990],
        ..Layout::default()
    };
    let cap = crate::race::race_cap(&l.track().unwrap());
    assert!(cap > crate::race::MAX_RACE_TICKS);
    let allot = vec![crate::race::MAX_RACE_TICKS + 1200];
    assert!(allot[0] <= cap);
    let hash = l.hash();
    l.proof = Some(Proof {
        stamp: stamp(hash, &allot, crate::SIM_EPOCH),
        allot_ticks: allot,
        epoch: crate::SIM_EPOCH,
    });
    assert_eq!(l.structure(), Ok(()));
    let code = l.to_code().expect("allotment within race_cap encodes");
    assert_eq!(Layout::from_code(&code), Ok(l.clone()));
    assert!(l.timed_track().is_some());

    // Still reject absurd allotments well above the layout's race cap.
    let huge = vec![cap + 10_000];
    l.proof = Some(Proof {
        stamp: stamp(hash, &huge, crate::SIM_EPOCH),
        allot_ticks: huge,
        epoch: crate::SIM_EPOCH,
    });
    assert_eq!(l.structure(), Err(Problem::ProofShape));
    assert_eq!(l.to_code(), Err(CodeError::Unencodable));
    assert!(l.timed_track().is_none());
    let body = super::code::encode_body(&l, None);
    let bad = crate::codec::frame(SHARE_PREFIX, [vec![LAYOUT_FORMAT_PLAIN], body].concat());
    assert_eq!(Layout::from_code(&bad), Err(CodeError::Malformed));
}

#[test]
fn max_allot_ticks_scales_with_the_long_layout_race_cap() {
    use crate::race::{race_cap_for, MAX_RACE_TICKS};

    assert_eq!(race_cap_for(0.0), MAX_RACE_TICKS);
    assert_eq!(race_cap_for(960.0 * SEG_LEN), MAX_RACE_TICKS);
    let base_max = max_allot_ticks(100);
    assert_eq!(max_allot_ticks(960), base_max);
    assert_eq!(base_max % CAL_QUANTUM, 0);
    assert!(base_max >= MAX_RACE_TICKS + CUSTOM_MARGIN);

    let long_cap = race_cap_for(1990.0 * SEG_LEN);
    let long_max = max_allot_ticks(1990);
    assert!(long_cap > MAX_RACE_TICKS);
    assert!(long_max > base_max);
    assert!(long_max >= long_cap + CUSTOM_MARGIN);
    assert_eq!(long_max % CAL_QUANTUM, 0);
}

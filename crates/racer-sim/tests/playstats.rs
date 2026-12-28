//! The `playstats` bin reads the game's run files and reports per track.

use std::process::Command;
use std::sync::Arc;

use racer_sim::replay::{encode_run, Ending, Replay, RunFile};
use racer_sim::run::{autoplay, RunPhase, RunState, TrackCache};

#[test]
#[cfg_attr(
    miri,
    ignore = "writes temp files and spawns the playstats bin; Miri cannot run filesystem or subprocess tests"
)]
fn playstats_reports_every_driven_track_of_a_finished_run() {
    let mut tracks = TrackCache::new();
    let run = autoplay(11, 3, &mut tracks).expect("seed 11 proves");
    let ending = match run.phase() {
        RunPhase::Won => Ending::Won,
        _ => Ending::Lost,
    };
    let f = RunFile {
        epoch: racer_sim::SIM_EPOCH,
        ending,
        replay: Replay::of(&run),
        layout: None,
        // A daily run's file: the date is shown.
        daily: Some("2026-10-18".into()),
    };
    let dir = std::env::temp_dir().join(format!("racer-playstats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("run-test.txt");
    std::fs::write(&path, encode_run(&f)).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // One row per driven track, then a summary row per track index.
    let rows = text.lines().filter(|l| l.contains("/16 ")).count();
    assert_eq!(rows, run.results().len(), "{text}");
    assert!(text.contains("summary by track (1 runs)"), "{text}");
    assert!(text.contains("  daily 2026-10-18  "), "{text}");
    assert!(!text.contains("QUIT"), "{text}");
}

#[test]
// APFS/HFS+ on macOS and iOS reject non-UTF-8 filenames with EILSEQ.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios")), not(miri)))]
fn playstats_reads_run_files_with_non_utf8_names() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = std::env::temp_dir().join(format!("racer-playstats-path-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(OsStr::from_bytes(b"run-\xff.txt"));
    let (text, _) = custom_run(true);
    std::fs::write(&path, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("summary by track (1 runs)"), "{stdout}");
}

#[test]
#[cfg(all(unix, not(miri)))]
fn playstats_handles_non_utf8_path_argument_without_panicking() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = std::env::temp_dir()
        .join(format!("racer-playstats-missing-{}", std::process::id()))
        .join(OsStr::from_bytes(b"run-\xff.txt"));
    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&path)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("run-\u{fffd}.txt:"), "{stderr}");
    assert!(stderr.contains("no readable run files"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
#[cfg_attr(miri, ignore = "writes a temp file and spawns the playstats bin")]
fn playstats_reads_dash_prefixed_run_files_after_separator() {
    let dir = std::env::temp_dir().join(format!("racer-playstats-dash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let name = "-run.txt";
    let (text, _) = custom_run(true);
    std::fs::write(dir.join(name), text).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .current_dir(&dir)
        .args(["--", name])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("summary by track (1 runs)"), "{stdout}");
}

/// A custom race on the first bundled course, timed or free, driven by the
/// human-like bot, as a version 2 run file.
fn custom_run(timed: bool) -> (String, RunState) {
    use racer_sim::bot::human::{HumanBot, HumanPlan};
    use racer_sim::bot::Driver;
    use racer_sim::layout::{bundled, CUSTOM_LOADOUT};
    let course = bundled::layouts().remove(0);
    let raced = if timed { course } else { course.unproven() };
    let track = Arc::new(raced.raced_track().unwrap());
    let mut run = RunState::single(raced.hash(), track.clone(), CUSTOM_LOADOUT);
    let plan = HumanPlan::new(&track, &CUSTOM_LOADOUT.params());
    let mut bot = HumanBot::new(plan, 5);
    while run.phase() == RunPhase::Racing {
        let input = bot.input(run.race());
        run.step(input);
    }
    let f = RunFile {
        epoch: racer_sim::SIM_EPOCH,
        ending: if run.phase() == RunPhase::Won {
            Ending::Won
        } else {
            Ending::Lost
        },
        replay: Replay::of(&run),
        layout: Some(raced.to_code().unwrap()),
        daily: None,
    };
    (encode_run(&f), run)
}

#[test]
#[cfg_attr(
    miri,
    ignore = "writes temp files and spawns the playstats bin; Miri cannot run filesystem or subprocess tests"
)]
fn playstats_replays_custom_races_from_their_layout_and_still_reads_v1() {
    let dir = std::env::temp_dir().join(format!("racer-playstats-c-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Vec::new();
    for timed in [true, false] {
        let (text, _) = custom_run(timed);
        assert!(text.starts_with("racer-run 2\n"));
        let path = dir.join(format!("run-layout-{timed}.txt"));
        std::fs::write(&path, text).unwrap();
        paths.push(path);
    }
    // A version 1 file, as every build before layouts wrote.
    let mut tracks = TrackCache::new();
    let run = autoplay(4, 1, &mut tracks).expect("seed 4 proves");
    let v1 = encode_run(&RunFile {
        epoch: racer_sim::SIM_EPOCH,
        ending: Ending::Lost,
        replay: Replay::of(&run),
        layout: None,
        daily: None,
    });
    assert!(v1.starts_with("racer-run 1\n"));
    let path = dir.join("run-v1.txt");
    std::fs::write(&path, v1).unwrap();
    paths.push(path);
    // And a damaged layout line, skipped with a note.
    let (text, _) = custom_run(true);
    let bad = text.replacen("layout RL", "layout RLZZ", 1);
    let path = dir.join("run-bad.txt");
    std::fs::write(&path, bad).unwrap();
    paths.push(path);

    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .args(&paths)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}\n{err}");
    assert!(text.contains("layout FIRST LIGHT"), "{text}");
    assert!(
        text.contains("(timed)") && text.contains("(free drive)"),
        "{text}"
    );
    assert!(text.contains("summary by track (3 runs)"), "{text}");
    let custom = text
        .lines()
        .find(|l| l.trim_start().starts_with("custom "))
        .expect("a custom row");
    assert!(custom.contains("      2  "), "two custom races: {custom}");
    assert!(
        err.contains("run-bad.txt: its layout does not read"),
        "{err}"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "spawns the playstats bin; Miri cannot run subprocesses"
)]
fn playstats_rejects_missing_files_and_unknown_flags() {
    for args in [&[][..], &["--"][..], &["--bogus"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("usage: playstats"), "{stderr}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "writes temp files and spawns the playstats bin")]
fn playstats_preserves_fractional_ticks_in_the_mean_margin() {
    use racer_sim::input::Input;
    use racer_sim::layout::{Layout, Proof, CUSTOM_LOADOUT};
    use racer_sim::track::Segment;

    let mut layout = Layout {
        name: "MARGIN".into(),
        segments: vec![Segment::default(); 140],
        checkpoints: vec![130],
        ..Layout::default()
    };
    let drive = |layout: &Layout| {
        let track = Arc::new(layout.raced_track().unwrap());
        let mut run = RunState::single(layout.hash(), track, CUSTOM_LOADOUT);
        while run.phase() == RunPhase::Racing {
            run.step(Input::NEUTRAL);
        }
        assert_eq!(run.phase(), RunPhase::Won);
        run
    };
    let finish_ticks = drive(&layout).results()[0].ticks;
    let dir = std::env::temp_dir().join(format!("racer-playstats-mean-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = [0, 9].map(|margin| {
        layout.proof = Some(Proof {
            allot_ticks: vec![finish_ticks + margin],
            epoch: racer_sim::SIM_EPOCH,
            stamp: 0,
        });
        let run = drive(&layout);
        assert_eq!(run.results()[0].margin, margin);
        let path = dir.join(format!("run-{margin}.txt"));
        std::fs::write(
            &path,
            encode_run(&RunFile {
                epoch: racer_sim::SIM_EPOCH,
                ending: Ending::Won,
                replay: Replay::of(&run),
                layout: Some(layout.to_code().unwrap()),
                daily: None,
            }),
        )
        .unwrap();
        path
    });
    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .args(paths)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = text
        .lines()
        .find(|l| l.trim_start().starts_with("custom "))
        .unwrap_or_else(|| panic!("missing custom summary row:\n{text}"));
    // 4.5 ticks at 120 Hz is 0.0375 s, which displays as 0.04 s.
    assert_eq!(
        summary.split_whitespace().nth(4),
        Some("0.04s"),
        "{summary}"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "writes temp files and spawns the playstats bin; Miri cannot run filesystem or subprocess tests"
)]
fn playstats_does_not_count_a_photo_finish_as_time_up() {
    use racer_sim::input::Input;
    use racer_sim::layout::{Layout, Proof, CUSTOM_LOADOUT};
    use racer_sim::track::Segment;

    // A short straight custom layout with one gate. Measure how many ticks a
    // neutral straight drive takes to finish it.
    let base = Layout {
        name: "PHOTO".into(),
        segments: vec![Segment::default(); 140],
        checkpoints: vec![130],
        ..Layout::default()
    };
    let untimed = Arc::new(base.track().unwrap());
    let mut probe = RunState::single(base.hash(), untimed, CUSTOM_LOADOUT);
    while probe.phase() == RunPhase::Racing {
        probe.step(Input::NEUTRAL);
    }
    assert_eq!(probe.phase(), RunPhase::Won);
    let finish_ticks = probe.results()[0].ticks;

    // Setting the timer to exactly `finish_ticks` produces a photo finish:
    // the race finishes (`RunPhase::Won`) with `margin == 0`.
    let mut photo_layout = base.clone();
    photo_layout.proof = Some(Proof {
        allot_ticks: vec![finish_ticks],
        epoch: racer_sim::SIM_EPOCH,
        stamp: 0,
    });
    let photo_track = Arc::new(photo_layout.raced_track().unwrap());
    let mut photo_run = RunState::single(photo_layout.hash(), photo_track, CUSTOM_LOADOUT);
    while photo_run.phase() == RunPhase::Racing {
        photo_run.step(Input::NEUTRAL);
    }
    assert_eq!(photo_run.phase(), RunPhase::Won);
    assert_eq!(photo_run.results()[0].margin, 0);

    // One tick less actually runs out of time (`RunPhase::Lost`).
    let mut lost_layout = base;
    lost_layout.proof = Some(Proof {
        allot_ticks: vec![finish_ticks - 1],
        epoch: racer_sim::SIM_EPOCH,
        stamp: 0,
    });
    let lost_track = Arc::new(lost_layout.raced_track().unwrap());
    let mut lost_run = RunState::single(lost_layout.hash(), lost_track, CUSTOM_LOADOUT);
    while lost_run.phase() == RunPhase::Racing {
        lost_run.step(Input::NEUTRAL);
    }
    assert_eq!(lost_run.phase(), RunPhase::Lost);

    let dir = std::env::temp_dir().join(format!("racer-playstats-photo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let photo_path = dir.join("run-photo.txt");
    let lost_path = dir.join("run-lost.txt");
    std::fs::write(
        &photo_path,
        encode_run(&RunFile {
            epoch: racer_sim::SIM_EPOCH,
            ending: Ending::Won,
            replay: Replay::of(&photo_run),
            layout: Some(photo_layout.to_code().unwrap()),
            daily: None,
        }),
    )
    .unwrap();
    std::fs::write(
        &lost_path,
        encode_run(&RunFile {
            epoch: racer_sim::SIM_EPOCH,
            ending: Ending::Lost,
            replay: Replay::of(&lost_run),
            layout: Some(lost_layout.to_code().unwrap()),
            daily: None,
        }),
    )
    .unwrap();

    let photo_out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&photo_path)
        .output()
        .unwrap();
    let lost_out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&lost_path)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();

    let photo_text = String::from_utf8_lossy(&photo_out.stdout);
    assert!(photo_out.status.success(), "{photo_text}");
    assert!(
        !photo_text.contains("  OUT"),
        "a photo finish cleared the finish line and must not be marked OUT:\n{photo_text}"
    );
    let photo_summary = photo_text
        .lines()
        .find(|l| l.trim_start().starts_with("custom "))
        .expect("custom summary row");
    assert!(
        photo_summary.contains("    0%"),
        "photo finish must count as 0% player outs:\n{photo_summary}"
    );

    let lost_text = String::from_utf8_lossy(&lost_out.stdout);
    assert!(lost_out.status.success(), "{lost_text}");
    assert!(
        lost_text.contains("  OUT"),
        "a time-up race must still be marked OUT:\n{lost_text}"
    );
    let lost_summary = lost_text
        .lines()
        .find(|l| l.trim_start().starts_with("custom "))
        .expect("custom summary row");
    assert!(
        lost_summary.contains("  100%"),
        "time-up race must count as 100% player outs:\n{lost_summary}"
    );
}

#[test]
#[cfg_attr(
    miri,
    ignore = "writes a temp file and spawns the playstats bin; Miri cannot run filesystem or subprocess tests"
)]
fn playstats_refuses_oversized_run_files() {
    const MAX_RUN_FILE: usize = 4 * 1024 * 1024;
    let (mut text, _) = custom_run(true);
    let pad = MAX_RUN_FILE + 1 - text.len();
    text.push_str(&"\n".repeat(pad));
    assert_eq!(text.len(), MAX_RUN_FILE + 1);

    let dir = std::env::temp_dir().join(format!("racer-playstats-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("huge.txt");
    std::fs::write(&path, text).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_playstats"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("4194304"),
        "expected size-cap error in stderr:\n{stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "oversized run file should not be replayed:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

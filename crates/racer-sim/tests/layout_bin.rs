//! Command-line behavior of the `layout` binary.

use std::process::{Command, Output};

use racer_sim::layout::{bundled, Standing};

fn check_verify(code: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_layout"))
        .args(["check", "--verify", code])
        .output()
        .unwrap()
}

fn check(code: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_layout"))
        .args(["check", code])
        .output()
        .unwrap()
}

#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn export_rejects_track_selectors_that_would_wrap() {
    // These values used to truncate to index 0 and branch 0 respectively.
    for (flag, value) in [("--index", "4294967296"), ("--branch", "256")] {
        let out = Command::new(env!("CARGO_BIN_EXE_layout"))
            .args(["export", "--seed", "0", flag, value])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag} {value}: {stderr}");
        assert!(stderr.contains("no such track"), "{flag} {value}: {stderr}");
        assert!(out.stdout.is_empty(), "{flag} {value} exported a layout");
    }
}

#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn survey_rejects_zero_seeds_instead_of_panicking() {
    let out = Command::new(env!("CARGO_BIN_EXE_layout"))
        .args(["survey", "--seeds", "0"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--seeds"), "{stderr}");
    assert!(out.stdout.is_empty(), "survey printed output for 0 seeds");
}

#[test]
// Apple filesystems can reject non-UTF-8 filenames.
#[cfg(all(unix, not(target_vendor = "apple"), not(miri)))]
fn layout_commands_read_non_utf8_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = std::env::temp_dir().join(format!("racer-layout-path-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = OsStr::from_bytes(b"-layout-\xff.txt");
    let code = bundled::layouts().remove(0).to_code().unwrap();
    std::fs::write(dir.join(file), &code).unwrap();
    let outputs = ["check", "show", "prove"].map(|sub| {
        Command::new(env!("CARGO_BIN_EXE_layout"))
            .current_dir(&dir)
            .args([sub, "--"])
            .arg(file)
            .output()
            .unwrap()
    });
    std::fs::remove_dir_all(&dir).unwrap();

    for (sub, out) in ["check", "show", "prove"].into_iter().zip(outputs) {
        assert!(
            out.status.success(),
            "{sub}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// After an epoch bump every course reads `Stale` and re-proves; whether its
/// timers moved is the question. A stale or bad stamp on unchanged timers
/// is "same timers", not "other timers", and still fails the check.
#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn check_verify_tells_a_new_stamp_from_new_timers() {
    let course = bundled::layouts().remove(0);
    let proof = course.proof.clone().unwrap();

    let mut stale = course.clone();
    stale.proof.as_mut().unwrap().epoch = racer_sim::SIM_EPOCH + 1;
    let mut bad = course.clone();
    bad.proof.as_mut().unwrap().stamp ^= 1;
    for (layout, standing) in [(stale, Standing::Stale), (bad, Standing::BadStamp)] {
        assert_eq!(layout.standing(), standing);
        let out = check_verify(&layout.to_code().unwrap());
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.contains("same timers"), "{standing:?}: {text}");
        assert!(!text.contains("other timers"), "{standing:?}: {text}");
    }

    // Timers the road does not prove to: those are other timers, and the
    // check names both.
    let mut moved = course.clone();
    moved.proof.as_mut().unwrap().allot_ticks[0] += 30;
    let out = check_verify(&moved.to_code().unwrap());
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("other timers"), "{text}");
    let secs = |t: u32| format!("{:.2}", t as f64 / racer_sim::TICKS_PER_SEC as f64);
    assert!(text.contains(&secs(proof.allot_ticks[0])), "{text}");
    assert!(text.contains(&secs(proof.allot_ticks[0] + 30)), "{text}");
}

/// Without `--verify`, nothing is proven again, so the standing is all the
/// check has. A bad stamp means the layout was edited or damaged after it
/// was proven, and fails; a stale one is what every course reads after an
/// epoch bump, and passes.
#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn check_fails_a_bad_stamp_and_passes_a_stale_one() {
    let course = bundled::layouts().remove(0);
    let out = check(&course.to_code().unwrap());
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let mut bad = course.clone();
    bad.proof.as_mut().unwrap().stamp ^= 1;
    assert_eq!(bad.standing(), Standing::BadStamp);
    let out = check(&bad.to_code().unwrap());
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("prove it again"), "{text}");

    let mut stale = course.clone();
    stale.proof.as_mut().unwrap().epoch = racer_sim::SIM_EPOCH + 1;
    assert_eq!(stale.standing(), Standing::Stale);
    let out = check(&stale.to_code().unwrap());
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn bundled_rejects_unknown_flags() {
    let out = Command::new(env!("CARGO_BIN_EXE_layout"))
        .args(["bundled", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--bogus"));
}

#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn prove_show_and_check_reject_unknown_flags() {
    let code = bundled::layouts().remove(0).to_code().unwrap();
    for args in [
        vec!["check", "--bogus"],
        vec!["check", "--bogus", code.as_str()],
        vec!["check", code.as_str(), "--bogus"],
        vec!["prove", "--bogus"],
        vec!["prove", "--bogus", code.as_str()],
        vec!["show", "--bogus"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_layout"))
            .args(&args)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args {args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(stdout.is_empty(), "args {args:?} printed stdout:\n{stdout}");
        assert!(
            stderr.contains("--bogus"),
            "args {args:?} stderr missing flag:\n{stderr}"
        );
    }

    // `--` ends flag parsing so positional arguments still work after it.
    let out = Command::new(env!("CARGO_BIN_EXE_layout"))
        .args(["check", "--", &code])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg_attr(miri, ignore = "spawns the layout bin; Miri cannot run subprocesses")]
fn export_and_survey_reject_signed_or_malformed_numbers() {
    for args in [
        vec!["export", "--seed", "0x+1"],
        vec!["export", "--seed", "+1"],
        vec!["export", "--seed", "01"],
        vec!["export", "--seed", "00"],
        vec!["export", "--seed", "0x"],
        vec!["export", "--seed", ""],
        vec!["export", "--seed", "1", "--index", "+1"],
        vec!["export", "--seed", "1", "--index", "01"],
        vec!["export", "--seed", "1", "--index", "0x+0"],
        vec!["export", "--seed", "1", "--branch", "+1"],
        vec!["export", "--seed", "1", "--branch", "01"],
        vec!["export", "--seed", "1", "--branch", "0x+0"],
        vec!["survey", "--seeds", "0x+1"],
        vec!["survey", "--seeds", "+1"],
        vec!["survey", "--seeds", "01"],
        vec!["survey", "--seeds", "0x"],
        vec!["survey", "--seeds", ""],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_layout"))
            .args(&args)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args {args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.contains("not a number"),
            "args {args:?} stderr:\n{stderr}"
        );
        assert!(stdout.is_empty(), "args {args:?} printed stdout:\n{stdout}");
    }
}

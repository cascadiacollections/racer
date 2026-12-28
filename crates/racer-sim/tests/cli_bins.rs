//! Command-line argument validation of the `trackviz`, `batch`, `survey`, and `determinism` binaries.

use std::process::Command;

#[test]
#[cfg_attr(miri, ignore = "spawns the trackviz bin; Miri cannot run subprocesses")]
fn trackviz_rejects_zero_trials_instead_of_panicking() {
    let png = std::env::temp_dir().join(format!("racer-trackviz-zero-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&png);
    let out = Command::new(env!("CARGO_BIN_EXE_trackviz"))
        .args(["--fixture", "drag_strip", "--png"])
        .arg(&png)
        .args(["--trials", "0"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&png);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--trials"), "{stderr}");
    assert!(
        !stderr.contains("panicked"),
        "trackviz panicked on --trials 0: {stderr}"
    );
    assert!(out.stdout.is_empty(), "trackviz wrote output for 0 trials");
}

#[test]
#[cfg_attr(miri, ignore = "spawns the trackviz bin; Miri cannot run subprocesses")]
fn trackviz_rejects_generated_track_selectors_for_fixtures() {
    for flag in ["--index", "--branch"] {
        let out = Command::new(env!("CARGO_BIN_EXE_trackviz"))
            .args(["--fixture", "drag_strip", flag, "0"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{flag}: {stderr}");
        assert!(
            stderr.contains(flag) && stderr.contains("--seed"),
            "{stderr}"
        );
        assert!(out.stdout.is_empty(), "trackviz drew a fixture with {flag}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "writes a temp file and spawns the trackviz bin")]
fn trackviz_does_not_treat_an_option_as_the_png_path() {
    let dir = std::env::temp_dir().join(format!("racer-trackviz-option-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("--ascii");
    std::fs::write(&path, b"keep me").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_trackviz"))
        .current_dir(&dir)
        .args([
            "--fixture",
            "drag_strip",
            "--trials",
            "1",
            "--png",
            "--ascii",
        ])
        .output()
        .unwrap();
    let contents = std::fs::read(&path);
    let explicit = Command::new(env!("CARGO_BIN_EXE_trackviz"))
        .current_dir(&dir)
        .args([
            "--fixture",
            "drag_strip",
            "--trials",
            "1",
            "--png",
            "./--ascii",
        ])
        .output()
        .unwrap();
    let png = std::fs::read(&path);
    std::fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--png needs a path"), "{stderr}");
    assert!(
        out.stdout.is_empty(),
        "trackviz rendered without a PNG path"
    );
    assert_eq!(contents.unwrap(), b"keep me");
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    assert!(png.unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
// Apple filesystems can reject non-UTF-8 filenames.
#[cfg(all(unix, not(target_vendor = "apple"), not(miri)))]
fn trackviz_writes_png_to_non_utf8_path() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = std::env::temp_dir().join(format!("racer-trackviz-path-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join(OsStr::from_bytes(b"track-\xff.png"));
    let out = Command::new(env!("CARGO_BIN_EXE_trackviz"))
        .args(["--fixture", "drag_strip", "--trials", "1", "--png"])
        .arg(&path)
        .output()
        .unwrap();
    let png = std::fs::read(&path);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(png.unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
#[cfg_attr(miri, ignore = "spawns the batch bin; Miri cannot run subprocesses")]
fn batch_rejects_zero_seeds_instead_of_reporting_nan_gates() {
    let out = Command::new(env!("CARGO_BIN_EXE_batch"))
        .args(["--seeds", "0"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stderr.contains("--seeds"), "{stderr}");
    assert!(
        stdout.is_empty(),
        "batch printed report for 0 seeds:\n{stdout}"
    );
}

#[test]
#[cfg_attr(miri, ignore = "spawns the survey bin; Miri cannot run subprocesses")]
fn survey_rejects_zero_seeds_and_invalid_or_unknown_flags() {
    for (args, expected_err) in [
        (&["draws", "--seeds", "0"][..], "--seeds"),
        (&["hits", "--seeds", "0"][..], "--seeds"),
        (&["losses", "--seeds", "0"][..], "--seeds"),
        (&["draws", "--bogus", "--seeds", "0"][..], "--bogus"),
        (&["draws", "--seeds", "0", "--seeds", "abc"][..], "--seeds"),
        (&["draws", "--seeds", "0", "--seeds"][..], "--seeds"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_survey"))
            .args(args)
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
            stderr.contains(expected_err),
            "args {args:?} stderr:\n{stderr}"
        );
        assert!(stdout.is_empty(), "args {args:?} printed output:\n{stdout}");
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "spawns the determinism bin; Miri cannot run subprocesses"
)]
fn determinism_rejects_malformed_expect_digests() {
    // Trailing `--stop` ensures unfixed builds fail immediately instead of
    // running the full 200-run simulation when `--expect` wrongly accepts input.
    for bad in ["0x0x1", "0x+1", "+1", "0x", ""] {
        let out = Command::new(env!("CARGO_BIN_EXE_determinism"))
            .args(["--expect", bad, "--stop"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "bad {bad:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(stderr.contains("--expect"), "bad {bad:?} stderr:\n{stderr}");
        assert!(stdout.is_empty(), "bad {bad:?} printed output:\n{stdout}");
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "spawns the batch, survey, and trackviz bins; Miri cannot run subprocesses"
)]
fn batch_survey_and_trackviz_reject_signed_or_non_canonical_numbers() {
    // Trailing `--bogus` ensures unfixed builds fail immediately instead of
    // running simulations when a malformed value is wrongly accepted.
    for flag in ["--seeds", "--k", "--threads"] {
        for bad in ["+1", "01", "+0", "00"] {
            let out = Command::new(env!("CARGO_BIN_EXE_batch"))
                .args([flag, bad, "--bogus"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                out.status.code(),
                Some(2),
                "batch {flag} {bad}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            assert!(
                stderr.contains(&format!("{flag} wants a number")),
                "batch {flag} {bad} stderr:\n{stderr}"
            );
            assert!(stdout.is_empty(), "batch {flag} {bad} printed stdout");
        }
    }

    for bad in ["+1", "01", "+0", "00"] {
        let out = Command::new(env!("CARGO_BIN_EXE_survey"))
            .args(["draws", "--seeds", bad, "--bogus"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "survey --seeds {bad}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.contains("--seeds wants a number"),
            "survey --seeds {bad} stderr:\n{stderr}"
        );
        assert!(stdout.is_empty(), "survey --seeds {bad} printed stdout");
    }

    for flag in ["--seed", "--index", "--branch", "--trials"] {
        for bad in ["+1", "01", "+0", "00"] {
            let out = Command::new(env!("CARGO_BIN_EXE_trackviz"))
                .args([flag, bad, "--bogus"])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                out.status.code(),
                Some(2),
                "trackviz {flag} {bad}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            );
            assert!(
                stderr.contains(&format!("bad {flag}")),
                "trackviz {flag} {bad} stderr:\n{stderr}"
            );
            assert!(stdout.is_empty(), "trackviz {flag} {bad} printed stdout");
        }
    }
}

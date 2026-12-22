//! Command-line argument validation of the `trackviz` and `batch` binaries.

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

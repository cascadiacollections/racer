//! Exercise the actual startup order, the opening demo and Racer::exit_tree.
//! On Linux, after building and importing the debug extension, run
//! `cargo test -p racer-godot --test checkpoint_startup -- --ignored`.
//! Only Linux uses these XDG paths for Godot's writable state.
#![cfg(target_os = "linux")]

use racer_godot::{
    progress::{self, Checkpoint},
    tier::Tier,
};
use racer_sim::bot::perfect::{perfect_search, PerfectBot};
use racer_sim::bot::Driver;
use racer_sim::input::Input;
use racer_sim::run::{RunPhase, RunState, TrackCache};
use std::{fs, process::Command};

fn snapshot(run: &RunState, tier: Tier) -> String {
    Checkpoint::capture(run, 0, None, None, tier)
        .unwrap()
        .encode()
}

fn launch(text: &str, edition: Tier, compatible: bool, mode: &str) -> String {
    let home = std::env::temp_dir().join(format!("racer-{mode}-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let user = home.join("godot/app_userdata/racer");
    fs::create_dir_all(&user).unwrap();
    let file = user.join(progress::FILE);
    let aside = user.join("progress.txt.corrupt");
    fs::write(&file, text).unwrap();
    // The stale sibling disappears on a write. This distinguishes an
    // unchanged fork that was saved again from exit_tree doing nothing.
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, "uncommitted").unwrap();
    let mut cmd = Command::new("godot");
    cmd.current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("XDG_DATA_HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .args(["--headless", "--path", "../..", "--fixed-fps", "60"]);
    if mode == "open" {
        cmd.args(["--quit-after", "3"]);
    } else {
        let driver = home.join("teardown.gd");
        fs::write(&driver, TEARDOWN).unwrap();
        cmd.arg("--script").arg(driver).env("STOP_AT", mode);
    }
    if edition.is_shareware() {
        cmd.args(["--", "--racer-shareware"]);
    }
    let output = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && stdout.contains("racer: sim epoch")
            && stdout.contains("racer: shareware edition") == edition.is_shareware()
            && !stderr.contains("ERROR"),
        "{stdout}\n{stderr}"
    );
    let (kept, absent) = if compatible {
        (file, aside)
    } else {
        (aside, file)
    };
    assert!(!absent.exists(), "{edition:?} ({mode})");
    assert_eq!(tmp.exists(), mode == "open", "{mode}");
    let text = fs::read_to_string(kept).unwrap();
    fs::remove_dir_all(home).unwrap();

    text
}

#[test]
#[ignore = "requires Godot 4.8 and an imported debug build"]
fn godot_checkpoint_editions() {
    let run = RunState::new(5, &mut TrackCache::new()).unwrap();
    for saved in [Tier::Full, Tier::Shareware] {
        let text = snapshot(&run, saved);
        for edition in [Tier::Full, Tier::Shareware] {
            assert_eq!(launch(&text, edition, saved == edition, "open"), text);
        }
    }
}

#[test]
#[ignore = "requires Godot 4.8 and an imported debug build"]
fn teardown_saves_live_paused_and_fork_states() {
    let mut run = RunState::new(5, &mut TrackCache::new()).unwrap();
    let close = |r: &RunState, mode: &str| {
        launch(&snapshot(r, Tier::Shareware), Tier::Shareware, true, mode)
    };
    let racing = close(&run, "racing");
    let paused = close(&run, "paused");
    // Three frames at 60 Hz after Continue. Pausing and closing add no ticks.
    for _ in 0..6 {
        run.step(Input::NEUTRAL);
    }
    assert_eq!(racing, snapshot(&run, Tier::Shareware));
    assert_eq!(paused, racing);

    let race = run.race();
    let plan = perfect_search(race.track(), race.params()).plan;
    let mut bot = PerfectBot::new(race.track(), race.params(), plan);
    while run.phase() == RunPhase::Racing {
        run.step(bot.input(run.race()));
    }
    assert_eq!(run.phase(), RunPhase::Forking);
    assert_eq!(close(&run, "fork"), snapshot(&run, Tier::Shareware));
}

// Use real input and normal scene teardown, without adding test hooks
// to the game. Wait for the worker by state rather than sleeping.
const TEARDOWN: &str = r#"
extends SceneTree

func _initialize():
    drive.call_deferred()

func press(key):
    var event = InputEventKey.new()
    event.keycode = key
    event.pressed = true
    root.push_input(event)
    await process_frame

func drive():
    var scene = load("res://godot/main.tscn").instantiate()
    root.add_child(scene)
    var racer = scene.get_node("Racer")
    await process_frame
    await press(KEY_ENTER) # dismiss the opening demo
    await press(KEY_ENTER) # continue
    var deadline = Time.get_ticks_msec() + 15000
    while racer.opening_demo_loading():
        if Time.get_ticks_msec() > deadline:
            quit(1)
            return
        await process_frame
    for i in 3:
        await process_frame
    if OS.get_environment("STOP_AT") == "paused":
        await press(KEY_P)
        await process_frame
    scene.free()
    quit()
"#;

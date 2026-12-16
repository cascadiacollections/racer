//! Writes each target's seed inputs under `fuzz/seeds/<target>/`: real
//! codes, logs and files from the encoders themselves, so the fuzzer
//! starts from inputs that already parse instead of finding a header one
//! byte at a time. Made, not committed: they follow the formats.
//!
//! `cargo run --example seeds` (add `--features godot` for `saves`).

use std::path::Path;
use std::sync::Arc;

use racer_fuzz::{stock_track, unspliced, Stock};
use racer_sim::bot::human::{HumanBot, HumanPlan};
use racer_sim::ghost::{Ghost, GhostStore, Mode};
use racer_sim::layout::{bundled, Layout, LayoutFile};
use racer_sim::race::{Phase, Race};
use racer_sim::replay::{encode_log, encode_run, Ending, Event, Replay, RunFile};
use racer_sim::run::{autoplay, RunPhase, RunState};
use racer_sim::track::fixtures;
use racer_sim::upgrade::Loadout;
use racer_sim::SIM_EPOCH;

/// The stock tracks (`racer_fuzz::stock_track`).
const STOCK: u8 = 8;

fn write(target: &str, name: &str, bytes: impl AsRef<[u8]>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("seeds")
        .join(target);
    std::fs::create_dir_all(&dir).expect("the seeds directory");
    std::fs::write(dir.join(name), bytes).expect("a seed");
}

/// The bundled courses, proven and as drafts, and each fixture that is a
/// sound layout.
fn layouts() -> Vec<Layout> {
    let mut all = bundled::layouts();
    all.extend(bundled::layouts().iter().map(Layout::unproven));
    all.extend(
        [
            fixtures::drag_strip(),
            fixtures::sweep_and_hairpin(),
            fixtures::blind_crest(),
            fixtures::hazards(),
        ]
        .iter()
        .map(Layout::from_track)
        .filter(|l| l.structure().is_ok()),
    );
    all
}

/// A race on stock track `pick`, driven by the human-like bot.
fn bot_race(pick: u8, noise: u64) -> Race {
    let track = stock_track(pick);
    let params = Loadout::BASE.params();
    let mut race = Race::new(track.clone(), params);
    let mut bot = HumanBot::new(HumanPlan::new(&track, &params), noise);
    racer_sim::bot::drive(&mut race, &mut bot);
    race
}

/// A log as the `race` target's held inputs: two bytes per hold, a wait
/// longer than 256 ticks as several.
fn held(log: &[Event]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut input = 3u8; // neutral: steer level 0, no buttons
    for e in log {
        let Event::Input { delta, input: next } = *e else {
            continue;
        };
        let mut left = delta;
        while left > 0 {
            let n = left.min(256);
            out.extend([input, (n - 1) as u8]);
            left -= n;
        }
        input = (next.steer_level() + 3) as u8
            | if next.brake() { 0x40 } else { 0 }
            | if next.drift() { 0x80 } else { 0 };
    }
    out.extend([input, 255]);
    out
}

fn main() {
    let layouts = layouts();
    for (i, l) in layouts.iter().enumerate() {
        let code = l.to_code().expect("a seed layout has a code");
        write(
            "layout_bytes",
            &format!("layout-{i}"),
            l.to_bytes().expect("and bytes"),
        );
        write("layout_code", &format!("code-{i}"), &code);
        let file = LayoutFile {
            code,
            origin: Some(format!("fork:{:#018x}:2:1:e{SIM_EPOCH}", i as u64 + 7)),
        };
        write(
            "layout_code",
            &format!("file-{i}"),
            format!("# a layout\n{}", file.encode()),
        );
    }

    // Races, and the ghosts of those that finish.
    let mut store = GhostStore::new();
    for pick in 0..STOCK {
        let race = bot_race(pick, 40 + pick as u64);
        let mut input = vec![pick, 0];
        input.extend(held(race.log()));
        write("race", &format!("stock-{pick}"), input);
        if let Some(g) = Ghost::of(&race, Loadout::BASE) {
            let key = (0x5eed_0000 + pick as u64, pick as u32 % 5, pick & 1);
            store.offer(key, Mode::of_track(race.track()), g);
        }
        write("codec", &format!("log-{pick}"), encode_log(race.log()));
    }
    for (i, l) in layouts.iter().enumerate() {
        let bytes = l.to_bytes().expect("bytes");
        let mut input = vec![u8::MAX, i as u8];
        input.extend((bytes.len() as u16).to_be_bytes());
        input.extend(&bytes);
        input.extend([3, 255, 4, 120, 0x82, 90, 0x43, 30]);
        write("race", &format!("layout-{i}"), input);
        write(
            "codec",
            &format!("layout-{i}"),
            [vec![16; 17], bytes].concat(),
        );
    }
    assert!(!store.is_empty(), "no seed race finished");
    let ghosts = store.encode(SIM_EPOCH);
    write("ghost_store", "this-epoch", &ghosts);
    write(
        "ghost_store",
        "version-1",
        ghosts
            .replace("racer-ghosts 2", "racer-ghosts 1")
            .replace(" timed ", " ")
            .replace(" free ", " "),
    );
    // The same ghosts from before a bump, waiting to be carried.
    write(
        "ghost_store",
        "other-epoch",
        store.encode(SIM_EPOCH.wrapping_add(1)),
    );
    write("ghost_store", "damaged", format!("{ghosts}g {SIM_EPOCH} 0x0000000000000007 1 0 free 99999 4294967295 v1 4294967295:L3BD 0:R3\nnot a ghost\n"));

    // Runs: generated ones on stock tracks, and custom races.
    let mut runs: Vec<(RunState, Option<&Layout>)> = (1..=4)
        .map(|seed| {
            (
                autoplay(seed, seed + 100, &mut Stock).expect("a stock run"),
                None,
            )
        })
        .collect();
    for l in layouts.iter().take(5) {
        let track = Arc::new(l.raced_track().expect("a seed layout races"));
        let mut run = RunState::single(l.hash(), track, Loadout::BASE);
        while run.phase() == RunPhase::Racing {
            run.step(racer_sim::input::Input::NEUTRAL);
        }
        runs.push((run, Some(l)));
    }
    for (i, (run, layout)) in runs.iter().enumerate() {
        let file = RunFile {
            epoch: SIM_EPOCH,
            ending: match run.phase() {
                RunPhase::Won => Ending::Won,
                RunPhase::Lost => Ending::Lost,
                _ => Ending::Quit,
            },
            replay: Replay::of(run),
            layout: layout.map(|l| l.to_code().expect("a code")),
            daily: i.is_multiple_of(2).then(|| "2026-12-13".to_string()),
        };
        write(
            "run_file",
            &format!("run-{i}"),
            unspliced(*layout, &encode_run(&file)),
        );
        write(
            "run_file",
            &format!("log-{i}"),
            unspliced(None, &encode_log(&file.replay.log)),
        );
        #[cfg(feature = "godot")]
        saves::run(i, run, *layout);
    }
    #[cfg(feature = "godot")]
    saves::files(&layouts);
    // Kept so a seed race that stops finishing is noticed here.
    assert_eq!(bot_race(0, 40).phase(), Phase::Finished);
}

#[cfg(feature = "godot")]
mod saves {
    /// Scripts for the monkey (`fuzz_targets/app.rs`): a first byte for
    /// the window and the day, then pairs of what to do and how.
    fn app() {
        const WAIT: [u8; 2] = [0, 31];
        const ENTER: [u8; 2] = [7, 0];
        const THROTTLE: [u8; 2] = [9, 1];
        const RESTART: [u8; 2] = [15, 0];
        let race = |first: u8, waits: usize| {
            let mut s = vec![first];
            s.extend(ENTER);
            s.extend([0, 3]);
            s.extend(THROTTLE);
            s.extend(WAIT.repeat(waits));
            s
        };
        // A race driven flat out to its end, a fork taken, another race.
        let mut run = race(0, 12);
        run.extend([ENTER, WAIT, WAIT, ENTER, WAIT, WAIT, WAIT, WAIT].concat());
        write("app", "run", &run);
        // Killed mid-race and launched again, then resumed.
        let mut resumed = race(1, 2);
        resumed.extend([[13, 0], RESTART, ENTER, THROTTLE, WAIT, WAIT].concat());
        write("app", "resumed", &resumed);
        // Every button of each screen in turn, on a phone and on a desktop.
        for first in [0u8, 4, 0x80] {
            let mut taps = vec![first];
            for round in 0..4u8 {
                for button in 0..12u8 {
                    taps.extend([3, button + round, 0, 1]);
                }
            }
            write("app", &format!("taps-{first}"), &taps);
        }
        // A course's code on the clipboard, then the editor's buttons.
        let mut pasted = vec![0, 14, 8];
        for button in 0..24u8 {
            pasted.extend([4, button, 0, 0, 3, button / 2, 7, 16 + button]);
        }
        write("app", "pasted", &pasted);
        // On a pad, through a day's end, a resize and a full disk.
        let mut pad = vec![2, 8, 0, 10, 1, 250];
        pad.extend(WAIT.repeat(4));
        pad.extend([13, 3, 13, 1, 3, 13, 6, 13, 2, 4, 12, 0, 8, 12, 8, 1]);
        pad.extend(WAIT.repeat(4));
        write("app", "pad", &pad);
    }

    use super::{write, Layout};
    use racer_fuzz::{stock_track, unspliced, Stock};
    use racer_godot::daily::{DailyRecord, Score};
    use racer_godot::editor::store::{DraftFile, Slots};
    use racer_godot::progress::Checkpoint;
    use racer_godot::track_store;
    use racer_sim::input::Input;
    use racer_sim::replay::Event;
    use racer_sim::run::{RunPhase, RunState};

    /// A checkpoint part-way through a run like `run`: the same seed and
    /// forks, stopped 500 ticks into its last race.
    pub fn run(i: usize, run: &RunState, layout: Option<&Layout>) {
        let mut live = match layout {
            Some(l) => RunState::single(
                run.run_seed(),
                std::sync::Arc::new(l.raced_track().expect("a seed layout races")),
                racer_sim::layout::CUSTOM_LOADOUT,
            ),
            None => RunState::new(run.run_seed(), &mut Stock).expect("a stock run"),
        };
        let forks = run
            .log()
            .iter()
            .filter(|e| matches!(e, Event::Fork { .. }))
            .count();
        for _ in 0..forks.min(2) {
            while live.phase() == RunPhase::Racing {
                live.step(Input::NEUTRAL);
            }
            if !live.fork((i % 2) as u8, &mut Stock).expect("a stock track") {
                break;
            }
        }
        for tick in 0u32..500 {
            live.step(Input::new(
                (tick / 100 % 7) as i8 - 3,
                false,
                tick.is_multiple_of(3),
            ));
        }
        let code = layout.map(|l| l.to_code().expect("a code"));
        if let Some(c) = Checkpoint::capture(
            &live,
            i as u32,
            i.is_multiple_of(2).then_some(20_800),
            code,
            false,
        ) {
            write(
                "saves",
                &format!("progress-{i}"),
                unspliced(layout, &c.encode()),
            );
        }
    }

    pub fn files(layouts: &[Layout]) {
        let mut daily = DailyRecord::default();
        daily.start(20_800);
        write("saves", "daily-started", unspliced(None, &daily.encode()));
        daily.offer(
            20_800,
            Score {
                cleared: 3,
                ticks: 21_600,
            },
        );
        write("saves", "daily-best", unspliced(None, &daily.encode()));

        for (i, l) in layouts.iter().enumerate() {
            let mut slots = Slots::default();
            assert!(slots.put(1 + i as u32, l, Some(format!("fork:0x7:{i}:1:e1"))));
            let text = format!(
                "{}slot 99 RDX\nslot 2 RD\nnot a slot\n",
                slots.encode().expect("writable")
            );
            write("saves", &format!("slots-{i}"), unspliced(Some(l), &text));
            let draft = DraftFile {
                layout: l.clone(),
                slot: Some(3),
                origin: None,
            };
            write(
                "saves",
                &format!("draft-{i}"),
                unspliced(Some(l), &draft.encode().expect("a code")),
            );
            let file = racer_sim::layout::LayoutFile {
                code: l.to_code().expect("a code"),
                origin: None,
            };
            write(
                "saves",
                &format!("layout-{i}"),
                unspliced(Some(l), &file.encode()),
            );
            // A stored track is the draft of a calibrated road.
            if l.proof.is_none() {
                let mut track = l.track().expect("a track");
                track.set_allotments(vec![3_600; l.checkpoints.len()]);
                if let Some(text) = track_store::encode((1, 0, 0), &track) {
                    write("saves", &format!("track-{i}"), unspliced(Some(l), &text));
                    // And with the digest left for the target to fill in,
                    // so a mutated timer or road still gets past it.
                    let digest = format!("{:#018x}", racer_sim::track::track_hash(&track));
                    let open = text.replace(&digest, "<digest>");
                    write(
                        "saves",
                        &format!("track-open-{i}"),
                        unspliced(Some(l), &open),
                    );
                }
            }
        }
        let _ = stock_track(0);
        app();
        write("saves", "args", unspliced(None, "--racer-layout x.txt --racer-season halloween --racer-bench-seconds 2.5 --racer-perf"));
    }
}

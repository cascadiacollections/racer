//! Any inputs on any track: the car stays finite and inside the barriers
//! on every tick, the race ends, and the race's own log is enough to drive
//! it again to the same state, as a replay and as a ghost.
//!
//! The track is a stock one (a fixture or a bundled course) or, for a
//! first byte of 255, whatever layout the bytes that follow decode to: a
//! share code is anyone's text, and the game races what it reads.
#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use racer_fuzz::{drive, held_inputs, race_hash, run_loadout, stock_track};
use racer_sim::ghost::{Ghost, GhostRun, GhostStore, Mode};
use racer_sim::layout::Layout;
use racer_sim::race::Phase;
use racer_sim::replay::{decode_log, encode_log, replay_race};
use racer_sim::SIM_EPOCH;

fuzz_target!(|data: &[u8]| {
    let Some((&[pick, loadout], mut rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let track = if pick == u8::MAX {
        let Some((len, tail)) = rest.split_first_chunk::<2>() else {
            return;
        };
        let len = (u16::from_be_bytes(*len) as usize).min(tail.len());
        let (bytes, tail) = tail.split_at(len);
        rest = tail;
        let Ok(layout) = Layout::from_bytes(bytes) else {
            return;
        };
        Arc::new(layout.raced_track().expect("a decoded layout races"))
    } else {
        stock_track(pick)
    };
    let loadout = run_loadout(loadout);
    let params = loadout.params();

    let race = drive(track.clone(), params, held_inputs(rest));

    // The log is the race: as text, and replayed.
    let log = race.log();
    assert_eq!(decode_log(&encode_log(log)).as_deref(), Ok(log));
    let (again, used) = replay_race(track.clone(), params, log).expect("a race replays");
    assert_eq!(used, log.len());
    assert_eq!(race_hash(&again), race_hash(&race), "the replay diverged");

    // A finished race is a ghost, the ghost drives to the same finish, and
    // the store reads back what it wrote.
    let ghost = Ghost::of(&race, loadout);
    assert_eq!(ghost.is_some(), race.phase() == Phase::Finished);
    let Some(ghost) = ghost else {
        return;
    };
    let mut run = GhostRun::new(track.clone(), &ghost).expect("a finished race is a ghost");
    while run.racing() {
        run.step();
    }
    assert_eq!(run.race().tick(), ghost.ticks);
    assert_eq!(run.race().phase(), Phase::Finished);
    assert_eq!(
        race_hash(run.race()),
        race_hash(&race),
        "the ghost diverged"
    );
    for (k, &split) in race.splits().iter().enumerate() {
        assert_eq!(run.split(k), Some(split));
    }
    let mut store = GhostStore::new();
    let key = (u64::from_be_bytes([pick; 8]), pick as u32, pick & 1);
    assert!(store.offer(key, Mode::of_track(&track), ghost));
    assert_eq!(
        GhostStore::decode(&store.encode(SIM_EPOCH), SIM_EPOCH),
        store
    );
});

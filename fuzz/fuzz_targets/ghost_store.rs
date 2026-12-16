//! Any text is a ghost store: "a damaged file loses the damaged ghosts,
//! never the game" (`ghost.rs`). Reading never panics, `classify` and
//! `decode` agree on what was kept, the store writes back what it read,
//! and readying any kept ghost to race is `Some` or `None`, in bounded
//! time, whatever loadout and log the file claims. Another epoch's ghost is
//! never raced as read; carried onto a track it becomes a ghost that
//! replays to its own tick, or it is gone.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::stock_track;
use racer_sim::ghost::{Carry, GhostRun, GhostStore, GhostText, Mode};
use racer_sim::race::Phase;
use racer_sim::SIM_EPOCH;

fuzz_target!(|text: &str| {
    let store = GhostStore::decode(text, SIM_EPOCH);
    match GhostStore::classify(text, SIM_EPOCH) {
        GhostText::Clean(s) | GhostText::Recovered(s) => assert_eq!(s, store),
        GhostText::Damaged => assert!(store.is_empty()),
    }
    let written = store.encode(SIM_EPOCH);
    assert_eq!(GhostStore::decode(&written, SIM_EPOCH), store);
    assert_eq!(
        GhostStore::classify(&written, SIM_EPOCH),
        GhostText::Clean(store.clone())
    );
    // Read under an epoch it has no line of, every ghost waits to be
    // carried and none is raced. The file never holds two epochs' ghosts
    // for one key and mode.
    let epochs: Vec<u32> = written
        .lines()
        .skip(1)
        .map(|l| {
            l.split(' ')
                .nth(1)
                .and_then(|e| e.parse().ok())
                .expect("an epoch")
        })
        .collect();
    let unseen = (1..)
        .map(|k: u32| SIM_EPOCH.wrapping_add(k))
        .find(|e| !epochs.contains(e))
        .expect("an epoch the file does not name");
    let later = GhostStore::decode(&written, unseen);
    assert!(later.is_empty());
    assert_eq!(later.older_len(), store.len() + store.older_len());

    // Every ghost kept, on some track: almost never the one it was
    // recorded on, so almost always refused, and never more than that.
    for (line, epoch) in written.lines().skip(1).zip(epochs) {
        let f: Vec<&str> = line.split(' ').collect();
        let seed = u64::from_str_radix(&f[2][2..], 16).expect("a seed the store wrote");
        let key = (
            seed,
            f[3].parse().expect("an index"),
            f[4].parse().expect("a branch"),
        );
        let mode = if f[5] == "timed" {
            Mode::Timed
        } else {
            Mode::Free
        };
        let track = stock_track(seed as u8);
        if epoch != SIM_EPOCH {
            assert_eq!(store.get(key, mode), None, "another epoch's, not raced");
            let mut carried = store.clone();
            match carried.carry(key, mode, &track) {
                Carry::Kept(race) => {
                    assert_eq!(race.phase(), Phase::Finished);
                    let ghost = carried.get(key, mode).expect("kept");
                    assert_eq!(ghost.ticks, race.tick());
                    let run = GhostRun::new(track.clone(), ghost).expect("it replays");
                    assert_eq!(run.best_ticks(), race.tick());
                }
                Carry::Dropped => assert_eq!(carried.get(key, mode), None),
                Carry::Nothing => panic!("an older ghost was written for {key:?}"),
            }
            assert_eq!(carried.older_len() + 1, store.older_len());
            assert!(matches!(carried.carry(key, mode, &track), Carry::Nothing));
            continue;
        }
        let ghost = store.get(key, mode).expect("a ghost the store wrote");
        if let Some(mut run) = GhostRun::new(track, ghost) {
            while run.racing() {
                run.step();
            }
            assert_eq!(run.race().phase(), Phase::Finished);
            assert_eq!(run.race().tick(), run.best_ticks());
        }
    }
});

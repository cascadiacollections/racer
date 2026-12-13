//! Any text is a ghost store: "a damaged file loses the damaged ghosts,
//! never the game" (`ghost.rs`). Reading never panics, `classify` and
//! `decode` agree on what was kept, the store writes back what it read,
//! and readying any kept ghost to race is `Some` or `None`, in bounded
//! time, whatever loadout and log the file claims.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::stock_track;
use racer_sim::ghost::{GhostRun, GhostStore, GhostText, Mode};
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
    // Another epoch's file is never this epoch's ghosts.
    assert!(GhostStore::decode(&written, SIM_EPOCH + 1).is_empty());

    // Every ghost kept, on some track: almost never the one it was
    // recorded on, so almost always refused, and never more than that.
    for line in written.lines().skip(1) {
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
        let ghost = store.get(key, mode).expect("a ghost the store wrote");
        if let Some(mut run) = GhostRun::new(stock_track(seed as u8), ghost) {
            while run.racing() {
                run.step();
            }
            assert_eq!(run.race().phase(), Phase::Finished);
            assert_eq!(run.race().tick(), run.best_ticks());
        }
    }
});

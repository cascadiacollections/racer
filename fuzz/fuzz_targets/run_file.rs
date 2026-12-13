//! Any text is a run file or an error, and a run file that parses replays
//! or is refused: never a panic, never a replay that does not end. The
//! input is `racer_fuzz::spliced`, so a custom race's `layout` line can
//! carry a layout the fuzzer made.
//!
//! Generated runs are replayed on stock tracks (`racer_fuzz::Stock`), not
//! generated ones: the state machine is the same and nothing is proven.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::{spliced, Stock};
use racer_sim::layout::{Layout, CUSTOM_LOADOUT};
use racer_sim::replay::{decode_log, decode_run, encode_log, encode_run};
use racer_sim::run::state_hash;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    let Some(text) = spliced(data) else {
        return;
    };

    // A log has one spelling: what parses is written back token for token.
    if let Ok(log) = decode_log(&text) {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(encode_log(&log), tokens.join(" "));
    }

    let Ok(file) = decode_run(&text) else {
        return;
    };
    assert_eq!(decode_run(&encode_run(&file)).as_ref(), Ok(&file));

    match &file.layout {
        None => {
            let first = file.replay.reconstruct(&mut Stock).map(|r| state_hash(&r));
            assert_eq!(
                file.replay.final_hash(&mut Stock),
                first,
                "two replays differ"
            );
            let mut ticks = 0u64;
            let observed = file
                .replay
                .reconstruct_observed(&mut Stock, |_| ticks += 1)
                .map(|r| state_hash(&r));
            assert_eq!(observed, first, "observing changed the run");
        }
        Some(code) => {
            let Ok(layout) = Layout::from_code(code) else {
                return;
            };
            let track = Arc::new(layout.raced_track().expect("a decoded layout races"));
            let hash = |t| {
                file.replay
                    .reconstruct_single(t, CUSTOM_LOADOUT, |_| {})
                    .map(|r| state_hash(&r))
            };
            assert_eq!(hash(track.clone()), hash(track), "two replays differ");
        }
    }
});

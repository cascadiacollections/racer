//! Any text is a save file the game reads or one it keeps aside: the
//! checkpoint of a race left mid-way, the daily record, the kept layouts
//! and the draft, a stored track, a layout handed over on the command
//! line. Each reader is total, writes back what it read, and whatever it
//! accepts can be acted on (resumed, raced) without a panic.
//!
//! These are `racer-godot`'s engine-free readers, so this target builds
//! with `--features godot`. The input is `racer_fuzz::spliced`: the codes
//! inside these files carry a checksum.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::{drive, spliced, Stock};
use racer_godot::daily::{DailyRecord, DailyText};
use racer_godot::editor::store::{DraftFile, DraftRead, Slots, MAX_SLOTS};
use racer_godot::progress::{self, Read};
use racer_godot::stars::{Book, StarText};
use racer_godot::{cli, custom, track_store};
use racer_sim::layout::{Layout, LayoutFile, Standing};
use racer_sim::run::{state_hash, RunPhase};
use racer_sim::track::track_hash;
use racer_sim::upgrade::Loadout;
use std::sync::Arc;

/// The key every stored-track seed is written under.
const KEY: (u64, u32, u8) = (1, 0, 0);

/// What stands for a stored track's digest in the input.
const DIGEST_MARK: &str = "<digest>";

/// A stored-track file whose `digest` line is [`DIGEST_MARK`], with the
/// digest its `allot` and `code` lines add up to. The store refuses a file
/// whose digest does not match its track, and a fuzzer cannot guess a
/// 64-bit hash any more than a checksum: without this, every change it
/// made to a seed's timers or road would be refused at that line.
fn digested(text: &str) -> String {
    if !text.contains(DIGEST_MARK) {
        return text.to_string();
    }
    let line = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key).and_then(|l| l.strip_prefix(' ')))
    };
    let allot = line("allot").and_then(|a| {
        a.split_whitespace()
            .map(|a| a.parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()
    });
    let track = line("code")
        .and_then(|c| Layout::from_code(c).ok())
        .and_then(|l| l.track().ok());
    match (allot, track) {
        (Some(allot), Some(mut track)) if allot.len() == track.checkpoints().len() => {
            track.set_allotments(allot);
            text.replace(DIGEST_MARK, &format!("{:#018x}", track_hash(&track)))
        }
        _ => text.to_string(),
    }
}

fuzz_target!(|data: &[u8]| {
    let Some(text) = spliced(data) else {
        return;
    };

    // progress.txt: a checkpoint reads back, and resuming it is a run at
    // the saved place or a refusal.
    if let Read::Checkpoint(c) = progress::read(&text) {
        assert_eq!(progress::read(&c.encode()), Read::Checkpoint(c.clone()));
        if let Ok(run) = progress::restore(&c, &mut Stock) {
            assert_eq!(state_hash(&run), c.state);
            assert!(matches!(run.phase(), RunPhase::Racing | RunPhase::Forking));
        }
    }

    // daily.txt.
    let record = DailyRecord::decode(&text);
    match DailyRecord::classify(&text) {
        DailyText::Record(r) => {
            assert_eq!(r, record);
            assert_eq!(DailyRecord::classify(&r.encode()), DailyText::Record(r));
        }
        DailyText::OtherEpoch | DailyText::Damaged => {
            assert_eq!(record, DailyRecord::default());
        }
    }

    // layouts.txt: what is written is read back as the same slots, kept
    // lines and all, so saving never loses a line it could not read.
    let slots = Slots::decode(Some(&text));
    for slot in slots.slots() {
        assert_eq!(slot.layout, Layout::from_code(&slot.code).ok());
        assert!(slots.taken(slot.n));
    }
    if let Some(n) = slots.free() {
        assert!(!slots.taken(n));
    }
    match slots.encode() {
        Some(written) => {
            let again = Slots::decode(Some(&written));
            // A slot never changes hands by saving and loading.
            for n in 0..=MAX_SLOTS + 1 {
                assert_eq!(again.taken(n), slots.taken(n), "slot {n}");
            }
            // Under a header this build knows, the file is the slots: read
            // back the same, and saved again the same text. (A file with
            // no such header is kept line for line and read on the load
            // after, so its slots are only held until then.)
            if slots.note.is_none() {
                assert_eq!(again, slots);
                assert_eq!(again.encode().as_ref(), Some(&written));
            }
        }
        None => assert!(!slots.writable),
    }

    // draft.txt.
    if let DraftRead::Draft(draft) = DraftFile::decode(Some(&text)) {
        let written = draft.encode().expect("a draft that was read has a code");
        assert_eq!(DraftFile::decode(Some(&written)), DraftRead::Draft(draft));
    }

    // A stored track: only ever the track its digest names, and a track
    // the game can race. The store hands it over without proving it again.
    if let Some(track) = track_store::decode(KEY, &digested(&text)) {
        assert!(!track.allot_ticks().is_empty() && !track.allot_ticks().contains(&0));
        let written = track_store::encode(KEY, &track).expect("a stored track is written back");
        let again = track_store::decode(KEY, &written).expect("and read back");
        assert_eq!(track_hash(&again), track_hash(&track));
        drive(Arc::new(track), Loadout::BASE.params(), std::iter::empty());
    }

    // A layout from the command line or the clipboard. A proof that does
    // not stand is proven again on load, which takes tens of milliseconds:
    // not here.
    if let Some(file) = LayoutFile::parse(&text) {
        let stands = Layout::from_code(&file.code)
            .is_ok_and(|l| matches!(l.standing(), Standing::Unproven | Standing::Proven));
        if stands {
            let (custom, _note) = custom::load(&text, false).expect("a layout that stands loads");
            assert_eq!(custom.origin, file.origin);
        }
    }

    // stars.txt: a readable file writes back the same book, and a bad
    // line does not panic or keep a star it could not read.
    match Book::classify(&text) {
        StarText::Clean(book) | StarText::Recovered(book) => {
            assert_eq!(Book::classify(&book.encode()), StarText::Clean(book));
        }
        StarText::Damaged => {}
    }

    // The developer flags: any arguments at all.
    let args: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    let _ = cli::DevArgs::parse(&args);
});

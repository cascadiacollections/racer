//! Any text is a layout or an error (`layout/code.rs`, "Totality"), and so
//! is any layout file (`LayoutFile`): what a player pastes, a clipboard
//! holds or a file on disk says.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::check_layout;
use racer_sim::layout::{Layout, LayoutFile};

fuzz_target!(|text: &str| {
    if let Ok(l) = Layout::from_code(text) {
        check_layout(&l);
    }
    if let Some(file) = LayoutFile::parse(text) {
        // What it writes, it reads back.
        assert_eq!(LayoutFile::parse(&file.encode()), Some(file.clone()));
        if let Ok(l) = Layout::from_code(&file.code) {
            check_layout(&l);
        }
    }
});

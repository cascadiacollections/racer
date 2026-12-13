//! Any bytes are a layout or an error: the bit-level decoder behind a
//! code, reached without the base32 and the checksum a fuzzer cannot
//! guess. Whatever decodes is held to `check_layout`; whatever does not
//! must be refused as text too.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_fuzz::{check_layout, check_refused};
use racer_sim::layout::Layout;

fuzz_target!(|bytes: &[u8]| {
    match Layout::from_bytes(bytes) {
        Ok(l) => check_layout(&l),
        Err(e) => check_refused(bytes, &e),
    }
});

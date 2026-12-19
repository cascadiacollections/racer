//! rustc twin of the Rattle harness. Compiles the rustc codec and the
//! same `vectors.rs`, and prints the same lines. Not a Cargo target:
//! `tools/rattle_codec_check.sh` builds it with `rustc` so the dual
//! build does not add a crate or a runtime dependency.

#![allow(dead_code)]

#[path = "../../crates/racer-sim/src/codec.rs"]
mod codec;

#[path = "src/vectors.rs"]
mod vectors;

fn main() {
    std::process::exit(vectors::run() as i32);
}

//! rustc twin of the Rattle harness. Compiles the rustc codec and the
//! same `vectors.rs`, and prints the same lines. Not a workspace
//! member: `tools/rattle_codec_check.sh` builds it with `rustc`, and
//! `rustc-harness/` is a detached Cargo crate for the dual-build
//! GitHub Action. Neither adds a runtime dependency to the game.

#![allow(dead_code)]

#[path = "../../crates/racer-sim/src/codec.rs"]
mod codec;

#[path = "src/vectors.rs"]
mod vectors;

fn main() {
    std::process::exit(vectors::run() as i32);
}

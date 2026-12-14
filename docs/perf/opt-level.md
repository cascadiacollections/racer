# Release `opt-level`

Phase 1. Fat LTO (`lto = true`) and `codegen-units = 1` were already set.
`strip` stays unset (`"none"`, the Cargo release default). Android release
builds still run `llvm-strip --strip-debug` in the Justfile and in `ci.yml`
after the library is linked. `panic` stays `"unwind"`: gdext 0.5.6 catches
callback panics with `std::panic::catch_unwind` (`godot-core` 0.5.6
`private::handle_panic`). `panic = "abort"` would skip that catch.

`opt-level` was unset, so Cargo's release default of 3 applied. Cargo's
book lists `"s"` and `"z"` as the size settings and says they are not
necessarily smaller than 3. This file is the comparison.

## How it was measured

Host only. This machine has no Android NDK, so there is no arm64 Android
library here. Target `x86_64-unknown-linux-gnu`, rustc 1.99.0
(`b940084d7`), workspace `[profile.release]` with `CARGO_PROFILE_RELEASE_OPT_LEVEL`
set to `3`, `s`, or `z` for that one build. Same source, including fat LTO
and `codegen-units = 1`.

Library: `cargo build --release -p racer-godot --lib`, then `readelf -S`
and `strip --strip-all`. The APK's `libracer_godot.so` has no symbol table
(Phase 0), so the stripped file is the size that matters. The unstripped
file is mostly `.symtab` and `.strtab`, which `s` and `z` inflate because
they inline less.

Tick time: ignored test `app::tests::sim_tick_bench`. It builds one long
fixed road (the seed does not regenerate it), starts demo seed `20261004`,
warms up 120 frames, then times 20,000 calls to `Game::tick` at 1/60 s
(40,000 sim steps at 120 Hz). The returned effects and the car's position
are passed through `std::hint::black_box`. Run with:

```text
SIM_TICK_OPT=3 cargo test --release -p racer-godot --lib sim_tick_bench -- --ignored --nocapture --exact app::tests::sim_tick_bench
```

Determinism: `cargo run --release -p racer-sim --bin determinism` at each
opt-level. All three digests match.

The same road, seed and 120-frame warmup are the `FixedWarm` case of
`crates/racer-sim/benches/sim.rs` (`just bench`). That bench times the sim
steps `Game::tick` takes, not the frame around them.
[benches.md](benches.md) records one run.

## Numbers

| opt-level | `.text` | `.rodata` | `.eh_frame` | file, unstripped | file, `strip --strip-all` | ns / `Game::tick` | ns / sim step | determinism digest |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 3 | 1,455,317 | 118,932 | 121,148 | 3,499,392 | 2,313,296 | 169 | 84 | `0x4e212342b9780fe7` |
| s | 1,159,557 | 111,172 | 184,948 | 6,330,832 | 2,362,336 | 196 | 98 | `0x4e212342b9780fe7` |
| z | 1,049,301 | 111,820 | 253,244 | 7,512,280 | 2,215,880 | 305 | 152 | `0x4e212342b9780fe7` |

`s` and `z` do shrink `.text` (20% and 28%). They also add unwind tables:
`.eh_frame` grows by 64 KB at `s` and 132 KB at `z`, because more functions
stay outlined while `panic = "unwind"` keeps a frame for each. After
`strip --strip-all`:

- `s` is **49,040 bytes larger** than 3, and 17% slower per sim step.
- `z` is **97,416 bytes smaller** than 3 (4.2% of this host library, about
  0.3% of the 32,045,508-byte Android APK), and **81% slower** per sim step
  (84 ns to 152 ns).

None of the three changes the sim digest, so this is not a determinism
split. It is a speed split. The low-end frame budget is the thing Phase 0
was protecting. 97 KB is not worth an 81% slower tick.

## Choice

`opt-level = 3`, written into `Cargo.toml` so the measured choice is not
only the Cargo default. `strip` is unchanged.

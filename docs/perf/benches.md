# Sim benches

`cargo bench -p racer-sim` (`just bench`). divan 0.1.21, in
`crates/racer-sim/benches/sim.rs`. The bench profile inherits the workspace
release profile: `opt-level = 3`, fat LTO, `codegen-units = 1`
([opt-level.md](opt-level.md)). The benches assert nothing about the
numbers. The Linux lint job compiles them with
`cargo bench -p racer-sim --locked --no-run`.

## Machine

Host only, 14 December 2026.

| | |
| --- | --- |
| OS | Ubuntu 24.04.5 LTS, Linux 6.12.115+, x86_64 |
| CPU | Intel Xeon (family 6, model 207), 4 vCPU, 2.4 GHz, KVM |
| Rust | 1.99.0 (`b940084d7`) |
| Timer precision | 27 ns (divan) |

```text
cargo bench -p racer-sim --bench sim
```

divan's default is 100 samples. `step_a_frame` pins 100 samples of 200
frames so the run is the harness's 20,000 frames. Median is the typical
call; a single slow sample pulls the mean.

## What is timed

Demo seed `20261004`, the human-like bot on the substream DEMO uses.

| Bench | What one iteration is |
| --- | --- |
| `step_a_frame` | Two sim steps, one 1/60 s frame. The race runs on from a 120-frame warmup through 20,000 frames, on the long fixed road `sim_tick_bench` uses. The time is one frame |
| `step_a_race` `FixedWarm` | One step at that warmup, before those 20,000 frames |
| `step_a_race` `Track0` | One step 15% of the way down a proven track 0 |
| `step_a_race` `Track2` | One step halfway down proven track 2, easier fork |
| `step_a_race` `Track4` | One step three quarters of the way down proven track 4, harder fork |
| `generate_a_track` | One draft (attempt 0): grammar and overlays, no proof. Args are `(index, branch)` |
| `prove_a_track` | `solver::build`, the ladder a player waits on when the next road is not cached. Same `(index, branch)` |

Cloning a parked race for `step_a_race` is outside the sample.

## Numbers

| Bench | Median | Mean |
| --- | ---: | ---: |
| `step_a_frame` | 136.4 ns | 137.5 ns |
| `step_a_race` FixedWarm | 140.5 ns | 142.8 ns |
| `step_a_race` Track0 | 61.96 ns | 62.69 ns |
| `step_a_race` Track2 | 79.25 ns | 79.34 ns |
| `step_a_race` Track4 | 208.1 ns | 211.4 ns |
| `generate_a_track` (0, 0) | 4.081 µs | 4.527 µs |
| `generate_a_track` (2, 0) | 3.596 µs | 3.682 µs |
| `generate_a_track` (4, 1) | 4.811 µs | 4.914 µs |
| `prove_a_track` (0, 0) | 20.16 ms | 20.47 ms |
| `prove_a_track` (2, 0) | 108.2 ms | 108.4 ms |
| `prove_a_track` (4, 1) | 558.2 ms | 563 ms |

A frame on the fixed road is two steps and costs about 138 ns of sim. One
step on the hard track, late, is about 208 ns; one step early on track 0 is
about 62 ns. Drafting a track is a few microseconds. Proving one is 20 ms
on the first track and about 560 ms on the hard side of the last fork.

## Against the 169 ns harness

[opt-level.md](opt-level.md) recorded `Game::tick` at 169 ns/call and 84 ns
per sim step, on another machine, at opt-level 3. That call is the whole
frame: the two sim steps, sound, the input ramp and the effects list. Its
"per sim step" figure is the frame time divided by two.

The same harness on this machine:

```text
SIM_TICK_OPT=3 cargo test --release -p racer-godot --lib sim_tick_bench -- --ignored --nocapture --exact app::tests::sim_tick_bench
```

```text
sim_tick_bench opt=3 seed=20261004 frames=20000 sim_ticks=40000 frame_ns=212 sim_tick_ns=106
```

A whole `Game::tick` here is 212 ns. `step_a_frame` over those same
20,000 frames is 138 ns of that. The rest, about 74 ns, is the frame
around the sim. The sim step on that drive averages about 69 ns.

[hotspots.md](hotspots.md) measured a generated track inside a headless
Godot run at 0.0036 ms per `Game::tick`. That is the whole frame in a busy
scene. The bare step on a proven generated track, in the table above, stays
under 220 ns.

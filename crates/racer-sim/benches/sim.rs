//! Benchmarks (divan): `cargo bench -p racer-sim` (`just bench`).
//!
//! The costs that matter are the ones a phone pays every frame and between
//! tracks: one sim step of a race (what `racer-godot`'s `Game::tick` calls
//! twice at 1/60 s), drafting the next track, and the solvability search
//! that proves it drivable (DESIGN §2.4).
//!
//! `docs/perf/opt-level.md` timed a whole `Game::tick` on a long fixed road
//! at 169 ns/call, with an ignored test (`app::tests::sim_tick_bench`). That
//! call is two of these steps plus the frame around them (sound, the input
//! ramp, the effects list). [`step_a_frame`] times the same 20_000 frames
//! the harness times, after the same warmup, with the same demo driver:
//! the reported time is one frame.
//! [`step_a_race`] times one step at that warmup and on generated tracks
//! the demo drives: early, halfway and late.
//! [`generate_a_track`] is a draft; [`prove_a_track`] is the ladder the game
//! waits on.
//!
//! Benchmarks catch what the tests cannot: a change that keeps every output
//! identical but makes it slower. They assert nothing about the numbers;
//! compare runs by hand before and after a change to the car, generation or
//! the solver. Inputs go through `black_box` so the optimiser cannot fold a
//! constant seed or a constant input into a precomputed step.
//! `docs/perf/benches.md` records one run.

#![forbid(unsafe_code)]

use std::sync::Arc;

use divan::{black_box, Bencher};
use racer_sim::bot::human::{HumanBot, HumanPlan};
use racer_sim::bot::Driver;
use racer_sim::gen;
use racer_sim::race::Phase;
use racer_sim::rng::substream;
use racer_sim::run::{RunPhase, RunState};
use racer_sim::solver::{self, Effort, Rung};
use racer_sim::track::{Builder, Track};
use racer_sim::upgrade::Loadout;

fn main() {
    divan::main();
}

/// Demo seed from `sim_tick_bench` and `--racer-bench`.
const SEED: u64 = 20261004;

/// Frames the release harness runs before it starts the timer.
const WARMUP_FRAMES: u32 = 120;

/// Frames `sim_tick_bench` times after the warmup. [`step_a_frame`] drives
/// this many, as 100 samples of 200, and reports one frame.
const TIMED_FRAMES: u32 = 20_000;

/// Where a timed step starts. The car is already there; getting there is
/// not part of the measurement.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// The fixed road, 120 frames in: where `sim_tick_bench` starts timing.
    FixedWarm,
    /// Demo seed, track 0, a short way down the road.
    Track0,
    /// Demo seed, track 2, the easier fork, halfway.
    Track2,
    /// Demo seed, track 4, the harder fork, late in the race.
    Track4,
}

/// The long fixed road `sim_tick_bench` drives. The seed does not regenerate
/// it, so the step is not paying for track generation. Allotments are long
/// on purpose: the timed frames stay inside the race.
fn fixed_road() -> Arc<Track> {
    let mut b = Builder::new();
    for _ in 0..80 {
        b.straight(40).bend(50, 16, 8).straight(20).checkpoint();
    }
    b.straight(20);
    let mut t = b.build();
    let n = t.checkpoints().len();
    t.set_allotments(vec![racer_sim::ticks(180.0); n]);
    Arc::new(t)
}

/// A track the ladder accepted for `(index, branch)` of [`SEED`]. Built once
/// per bench, outside the timer. An unvalidated track is not a road the
/// game would race, so it is not a realistic tick.
fn proven(index: u32, branch: u8) -> Arc<Track> {
    let built = solver::build(SEED, index, branch, Effort::default());
    assert!(
        built.rung != Rung::Unvalidated,
        "seed {SEED} track ({index}, {branch}) was not proven"
    );
    built.track
}

/// The demo driver on `run`: the human-like bot, noise from the same
/// substream `Game` uses when DEMO starts a track (`substream(seed, index)`).
fn demo_bot(run: &RunState, index: u32) -> HumanBot {
    let plan = HumanPlan::new(run.race().track(), run.race().params());
    HumanBot::new(plan, substream(SEED, u64::from(index)))
}

/// One step with the demo driver. Shared by the warmup and the benches.
fn step_with_bot(run: &mut RunState, bot: &mut HumanBot) {
    let input = bot.input(run.race());
    run.step(input);
}

/// A race parked at `place`, still racing. The driver has seen every tick
/// of the warmup, so its delay buffer matches the car.
fn at(place: Place) -> (RunState, HumanBot) {
    let (track, index) = match place {
        Place::FixedWarm => (fixed_road(), 0),
        Place::Track0 => (proven(0, 0), 0),
        Place::Track2 => (proven(2, 0), 2),
        Place::Track4 => (proven(4, 1), 4),
    };
    let mut run = RunState::single(SEED, track, Loadout::BASE);
    let mut bot = demo_bot(&run, index);
    match place {
        Place::FixedWarm => {
            // 120 frames at 1/60 s is 240 sim steps. The harness warms that
            // many `Game::tick` calls before timing.
            for _ in 0..WARMUP_FRAMES * 2 {
                if run.phase() != RunPhase::Racing {
                    break;
                }
                step_with_bot(&mut run, &mut bot);
            }
        }
        Place::Track0 => warm_to(&mut run, &mut bot, 0.15),
        Place::Track2 => warm_to(&mut run, &mut bot, 0.50),
        Place::Track4 => warm_to(&mut run, &mut bot, 0.75),
    }
    assert!(
        run.phase() == RunPhase::Racing && run.race().phase() == Phase::Racing,
        "{place:?} warmup ended the race at z={}",
        run.race().car().z
    );
    (run, bot)
}

/// Drive until the car reaches `fraction` of the track, or the race ends.
fn warm_to(run: &mut RunState, bot: &mut HumanBot, fraction: f64) {
    let z = fraction * run.race().track().finish_z();
    while run.phase() == RunPhase::Racing && run.race().car().z < z {
        step_with_bot(run, bot);
    }
}

/// One sim step with the demo driver, at a realistic point on the road.
/// A `Game::tick` at 1/60 s is two of these.
#[divan::bench(args = [Place::FixedWarm, Place::Track0, Place::Track2, Place::Track4])]
fn step_a_race(bencher: Bencher, place: Place) {
    let (run, bot) = at(place);
    // One thread, as a frame steps the sim. Cloning the parked race is
    // outside the sample.
    bencher
        .with_inputs(|| (run.clone(), bot.clone()))
        .bench_local_refs(|(run, bot)| {
            let input = bot.input(run.race());
            run.step(black_box(input));
            run.race().car().z
        });
}

/// One frame of the fixed road, averaged over the harness's 20_000 timed
/// frames. 100 × 200 = [`TIMED_FRAMES`]. The race keeps going from the
/// warmup, so the mean covers the bends and gates that 169 ns/call
/// averaged, not only the first straight. `Game::tick` also does the
/// frame's sound and bookkeeping; this is the two sim steps.
#[divan::bench(sample_count = 100, sample_size = 200)]
fn step_a_frame(bencher: Bencher) {
    let (mut run, mut bot) = at(Place::FixedWarm);
    bencher.bench_local(|| {
        for _ in 0..2 {
            let input = bot.input(run.race());
            run.step(black_box(input));
        }
        run.race().car().z
    });
    // 100 × 200 frames, or one frame when the bench is run as a test.
    let tick = run.race().tick();
    let full = WARMUP_FRAMES * 2 + TIMED_FRAMES * 2;
    let once = WARMUP_FRAMES * 2 + 2;
    assert!(
        run.phase() == RunPhase::Racing && (tick == full || tick == once),
        "timed frames left the race or ran an unexpected count (tick {tick})"
    );
}

/// Draft attempt 0 of a track. No timer, no proof: the grammar and the
/// overlays only. Later attempts cost the same; the index is what changes
/// the draw (longer, more drift corners, ice).
#[divan::bench(args = [(0u32, 0u8), (2, 0), (4, 1)])]
fn generate_a_track(bencher: Bencher, (index, branch): (u32, u8)) {
    bencher.bench(|| {
        gen::generate(
            black_box(SEED),
            black_box(index),
            black_box(branch),
            black_box(0),
        )
    });
}

/// The solver's ladder for one track: up to eight fresh draws, two
/// softenings, then the fallback, each calibrated and checked (DESIGN §2.4).
/// This is what a player waits on when the next road is not cached.
/// [`solver::playable`] only adds redraws when this ladder fails.
#[divan::bench(args = [(0u32, 0u8), (2, 0), (4, 1)])]
fn prove_a_track(bencher: Bencher, (index, branch): (u32, u8)) {
    bencher.bench(|| {
        solver::build(
            black_box(SEED),
            black_box(index),
            black_box(branch),
            Effort::default(),
        )
    });
}

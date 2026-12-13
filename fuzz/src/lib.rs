//! What the fuzz targets share: the checks a decoded value must pass, and
//! how a target turns raw bytes into a drive.
//!
//! A target is a rule of the form "for any input, …". libFuzzer searches
//! for an input that breaks it, guided by which branches each input
//! reaches, so it gets into corners the property tests' generators
//! (`crates/racer-sim/tests/properties.rs`) only reach by luck: a checksum
//! that happens to match, a count one past its limit, a timer of zero. A
//! panic, a failed `assert!`, an arithmetic overflow (the targets build
//! with overflow checks on) or a run over the time limit is a finding.
//!
//! See `fuzz/README.md` for how to run a target and what to do with a
//! finding.

use std::sync::{Arc, OnceLock};

use racer_sim::car::{Car, CarParams, BOOST_ACC, BOOST_VMAX, G, SPIN_DECEL, SPIN_TICKS};
use racer_sim::codec::frame;
use racer_sim::hash::Hasher;
use racer_sim::input::Input;
use racer_sim::layout::{
    bundled, CodeError, Layout, CODE_PREFIXES, DRAFT_PREFIX, MAX_CODE_CHARS, SHARE_PREFIX,
};
use racer_sim::race::{race_cap, Phase, Race};
use racer_sim::run::Tracks;
use racer_sim::solver::Unproven;
use racer_sim::track::{fixtures, Track, VERGE};
use racer_sim::upgrade::{Loadout, Upgrade};
use racer_sim::DT;

/// Everything the code format's "Totality" section promises of a layout a
/// decoder returned (`layout/code.rs`), and the round trips the game leans
/// on: a decoded layout is structurally sound, builds a track, and has one
/// code that reads back as the same layout.
pub fn check_layout(l: &Layout) {
    assert_eq!(l.structure(), Ok(()), "a decoded layout is not sound");
    // Total, whatever the answer.
    let _ = l.check();
    let _ = l.standing();
    let _ = l.seed();
    let _ = l.ghost_key();
    let _ = l.length();
    let _ = l.timed_track();

    let code = l.to_code().expect("a sound layout has a code");
    assert!(
        code.len() <= MAX_CODE_CHARS,
        "a code longer than a reader takes"
    );
    assert_eq!(Layout::from_code(&code).as_ref(), Ok(l), "code round trip");
    let bytes = l.to_bytes().expect("a sound layout has bytes");
    assert_eq!(
        Layout::from_bytes(&bytes).as_ref(),
        Ok(l),
        "bytes round trip"
    );

    let track = l.track().expect("a sound layout builds a track");
    let raced = l
        .raced_track()
        .expect("a sound layout builds its raced track");
    assert_eq!(track.len(), l.segments.len());
    assert_eq!(raced.finish_z(), track.finish_z());
    // A track written back down is the same road: how the track store
    // saves a generated track (`racer-godot/src/track_store.rs`).
    let again = Layout::from_track(&track);
    assert_eq!(again.hash(), l.hash(), "from_track changed the road");
    let _ = racer_sim::viz::ascii_strip(&track);
}

/// Bytes that are no layout must also be no layout once framed as a code,
/// under either prefix: the text path adds nothing the byte path refuses.
pub fn check_refused(bytes: &[u8], why: &CodeError) {
    for prefix in CODE_PREFIXES {
        let code = frame(prefix, bytes.to_vec());
        if code.len() <= MAX_CODE_CHARS {
            assert!(
                Layout::from_code(&code).is_err(),
                "bytes refused ({why:?}) but their code was read"
            );
        }
    }
}

/// The tracks a drive can be asked for by number: the sim's fixtures
/// (untimed) and the bundled courses with the timers they ship with. Built
/// once: a target runs thousands of times a second.
pub fn stock_track(pick: u8) -> Arc<Track> {
    static STOCK: OnceLock<Vec<Arc<Track>>> = OnceLock::new();
    let stock = STOCK.get_or_init(|| {
        let mut stock = vec![
            fixtures::drag_strip(),
            fixtures::sweep_and_hairpin(),
            fixtures::blind_crest(),
            fixtures::hazards(),
        ];
        stock.extend(
            bundled::layouts()
                .iter()
                .map(|l| l.timed_track().expect("a bundled course is proven")),
        );
        stock.into_iter().map(Arc::new).collect()
    });
    stock[pick as usize % stock.len()].clone()
}

/// A [`Tracks`] that never generates or proves anything: every key gets a
/// stock track, the same one each time. A run's state machine (five tracks,
/// forks, stacking upgrades) can then be driven by any log at fuzzing
/// speed; proving a generated track takes tens of milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stock;

impl Tracks for Stock {
    fn track(&mut self, run_seed: u64, index: u32, branch: u8) -> Result<Arc<Track>, Unproven> {
        Ok(stock_track(
            (run_seed as u8) ^ (index as u8).wrapping_mul(3) ^ branch,
        ))
    }
}

/// What stands for a layout code in a text target's input.
pub const CODE_MARK: &str = "<code>";

/// A text file with a layout code in it, from one input: two bytes of
/// length, that many bytes of layout, then the text, in which every
/// [`CODE_MARK`] becomes the code of those bytes. A code ends in a
/// checksum no fuzzer guesses, so a target that took the file as plain
/// text would never get a mutated layout past it. The code is framed as
/// the bytes decode (`RL` with a proof, `RD` without, and `RD` for bytes
/// that are no layout). `None` unless the text is UTF-8.
pub fn spliced(data: &[u8]) -> Option<String> {
    let (len, rest) = data.split_first_chunk::<2>()?;
    let len = (u16::from_be_bytes(*len) as usize).min(rest.len());
    let (bytes, text) = rest.split_at(len);
    let text = std::str::from_utf8(text).ok()?;
    if !text.contains(CODE_MARK) {
        return Some(text.to_string());
    }
    let prefix = match Layout::from_bytes(bytes) {
        Ok(l) if l.proof.is_some() => SHARE_PREFIX,
        _ => DRAFT_PREFIX,
    };
    Some(text.replace(CODE_MARK, &frame(prefix, bytes.to_vec())))
}

/// The inverse of [`spliced`], for seeds: `text` with `layout`'s code
/// (if it has one) marked, as an input.
pub fn unspliced(layout: Option<&Layout>, text: &str) -> Vec<u8> {
    let (bytes, text) = match layout {
        Some(l) => {
            let code = l.to_code().expect("a seed layout has a code");
            (
                l.to_bytes().expect("and bytes"),
                text.replace(&code, CODE_MARK),
            )
        }
        None => (Vec::new(), text.to_string()),
    };
    let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
    out.extend(bytes);
    out.extend(text.bytes());
    out
}

/// A loadout a run can really hold: at most four upgrades, one per fork
/// (`run.rs`), chosen by `pick`.
pub fn run_loadout(pick: u8) -> Loadout {
    let mut loadout = Loadout::BASE;
    let mut pick = pick as usize;
    let stacks = pick % 5;
    pick /= 5;
    for _ in 0..stacks {
        loadout = loadout.with(Upgrade::ALL[pick % Upgrade::ALL.len()]);
        pick /= 2;
        pick += 1;
    }
    loadout
}

/// Bytes as held inputs: two bytes each, an input and how long it is held
/// (1 to 256 ticks). Players hold buttons, so runs reach the states single
/// ticks miss, and 256 ticks keeps a short input from idling to the cap.
pub fn held_inputs(data: &[u8]) -> impl Iterator<Item = (Input, u32)> + '_ {
    data.as_chunks::<2>().0.iter().map(|&[input, held]| {
        let steer = (input % 7) as i8 - 3;
        (
            Input::new(steer, input & 0x40 != 0, input & 0x80 != 0),
            held as u32 + 1,
        )
    })
}

/// The fastest a car of `p` can go on `track`, m/s, with a tick's slack.
///
/// On the flat that is boosted top speed, the bound `tests/properties.rs`
/// uses. A descent raises it: the car settles where the pull of the slope
/// and the engine's fade balance (`car.rs`: `ACC·(1 − v/vmax) = G·pitch`),
/// and a layout is anyone's text, so its steepest descent can be far past
/// what `Layout::check` lets a proven one have. A spinning car has no
/// engine fade, so a descent steeper than the spin's drag speeds it up for
/// as long as the spin lasts.
pub fn top_speed(track: &Track, p: &CarParams) -> f64 {
    let descent = track
        .segments()
        .iter()
        .map(|s| -s.pitch())
        .fold(0.0, f64::max);
    let pull = G * descent;
    let settled = (p.vmax + BOOST_VMAX) * (1.0 + pull / p.accel);
    let spin = (pull - SPIN_DECEL).max(0.0) * SPIN_TICKS as f64 * DT;
    settled + spin + (pull + p.accel + BOOST_ACC) * DT + 1.0
}

/// What `tests/properties.rs` holds the car to on every tick: finite
/// numbers, a speed between zero and the track's top speed, inside the
/// barriers.
fn check_car(car: &Car, x0: f64, limit: f64, top: f64) {
    assert!(car.z.is_finite() && car.x.is_finite(), "position {car:?}");
    assert!(
        car.v.is_finite() && car.vx.is_finite() && car.charge.is_finite(),
        "motion {car:?}"
    );
    assert!(car.v >= 0.0 && car.v < top, "speed {} of {top}", car.v);
    // Inside the barrier, or, where the road narrowed under a car already
    // past it, swept back in.
    assert!(
        car.x.abs() <= limit || car.x.abs() < x0.abs(),
        "x {} past {limit}, from {x0}",
        car.x
    );
}

/// Drive a race on `track` with `inputs`, then hold the last input to the
/// end, checking the car on every tick. The race always ends: at the
/// finish, on its timer or at its cap.
pub fn drive(
    track: Arc<Track>,
    params: CarParams,
    inputs: impl Iterator<Item = (Input, u32)>,
) -> Race {
    let cap = race_cap(&track);
    let top = top_speed(&track, &params);
    let mut race = Race::new(track.clone(), params);
    let step = |race: &mut Race, input: Input| {
        let x0 = race.car().x;
        let limit = track.segment_at(race.car().z).half_width() + VERGE;
        race.step(input);
        check_car(race.car(), x0, limit, top);
    };
    let mut last = Input::NEUTRAL;
    'inputs: for (input, held) in inputs {
        last = input;
        for _ in 0..held {
            if race.phase() != Phase::Racing {
                break 'inputs;
            }
            step(&mut race, input);
        }
    }
    while race.phase() == Phase::Racing {
        step(&mut race, last);
    }
    assert!(race.tick() <= cap, "a race ran past its cap");
    race
}

/// A race's state as one number (`Race::hash_into`).
pub fn race_hash(race: &Race) -> u64 {
    let mut h = Hasher::new();
    race.hash_into(&mut h);
    h.finish()
}

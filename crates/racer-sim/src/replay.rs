//! Seed plus input log to verified reconstruction. DESIGN §8.
//!
//! Nothing else is persisted. A race is its track and its log, where each
//! log entry is a change of input and the ticks since the previous change;
//! a run (`run.rs`) is its seed and the races' logs end to end, with a fork
//! marker for each route choice. [`Replay`] rebuilds a run from exactly
//! that.
//!
//! # Event sourcing
//!
//! A replay stores inputs, never state. Everything else, from the car's
//! position to the timer, is recomputed by feeding the log back through the
//! same [`Race::step`] the live game calls. That only works because the sim
//! is deterministic to the bit (see the crate docs), and it is what keeps a
//! whole 60-second race to a few hundred bytes of text. The trade-off is that
//! a log is only meaningful to a sim that drives identically, which is what
//! [`crate::SIM_EPOCH`] tracks (DESIGN §8.3).
//!
//! Logging changes rather than ticks is the compression: a player holds a
//! steering level for many ticks, so a race of 7,200 ticks is a few hundred
//! events.

use std::sync::Arc;

use crate::car::CarParams;
use crate::hash::Hasher;
use crate::input::{Input, STEER_LEVELS};
use crate::race::{Phase, Race};
use crate::run::{state_hash, RunState, Tracks};
use crate::track::Track;
use crate::upgrade::Loadout;

/// One entry of an input log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// From `delta` ticks after the previous input change (or the race's
    /// start) the input is `input`. The input before any change is
    /// [`Input::NEUTRAL`].
    Input {
        /// Ticks since the previous change.
        delta: u32,
        /// The new input.
        input: Input,
    },
    /// The route choice after a race: take fork `branch` (DESIGN §1.3).
    Fork {
        /// 0 or 1.
        branch: u8,
    },
}

/// Fold a log into a running hash.
pub fn hash_events(h: &mut Hasher, log: &[Event]) {
    h.write_usize(log.len());
    for e in log {
        match *e {
            Event::Input { delta, input } => {
                h.write_u8(0);
                h.write_u32(delta);
                h.write_u8(input.bits());
            }
            Event::Fork { branch } => {
                h.write_u8(1);
                h.write_u8(branch);
            }
        }
    }
}

/// Why a log failed to replay. `at`, where a variant has one, is the index
/// of the first event that could not be applied.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReplayError {
    /// An input change logged after the race had already ended.
    InputAfterEnd {
        /// Index into the log.
        at: usize,
    },
    /// A fork where none can be taken: mid-race, after a lost race or after
    /// the last track, or a branch other than 0 or 1.
    UnexpectedFork {
        /// Index into the log.
        at: usize,
    },
    /// A generated track in the log did not pass the prover. Nothing was raced.
    Unproven,
}

fn open_run(run_seed: u64, tracks: &mut impl Tracks) -> Result<RunState, ReplayError> {
    RunState::new(run_seed, tracks).map_err(|_| ReplayError::Unproven)
}

fn take_fork(
    run: &mut RunState,
    branch: u8,
    tracks: &mut impl Tracks,
    at: usize,
) -> Result<(), ReplayError> {
    match run.fork(branch, tracks) {
        Ok(true) => Ok(()),
        Ok(false) => Err(ReplayError::UnexpectedFork { at }),
        Err(_) => Err(ReplayError::Unproven),
    }
}

/// Something a log of input changes can drive: a race, or a run's current
/// race.
pub trait Steppable {
    /// Advance one tick with `input`.
    fn step(&mut self, input: Input);
    /// Whether a race is under way.
    fn racing(&self) -> bool;
}

impl Steppable for Race {
    fn step(&mut self, input: Input) {
        Race::step(self, input);
    }
    fn racing(&self) -> bool {
        self.phase() == Phase::Racing
    }
}

/// Feed one race's input changes from the front of `events` to `s`, then
/// run on with the last input until the race ends. Returns how many events
/// it used: it stops at the first fork marker. `at` is the index of
/// `events[0]` in the whole log, for errors.
fn feed(s: &mut impl Steppable, events: &[Event], at: usize) -> Result<usize, ReplayError> {
    let mut used = 0;
    let mut input = Input::NEUTRAL;
    for (i, e) in events.iter().enumerate() {
        let Event::Input { delta, input: next } = *e else {
            break;
        };
        // Stop at the end of the race: stepping does nothing after it, and
        // a damaged file can ask for a wait of u32::MAX ticks.
        for _ in 0..delta {
            if !s.racing() {
                break;
            }
            s.step(input);
        }
        if !s.racing() {
            return Err(ReplayError::InputAfterEnd { at: at + i });
        }
        input = next;
        used += 1;
    }
    while s.racing() {
        s.step(input);
    }
    Ok(used)
}

/// Replay one race's input changes, `events`, on `track`, then let the race
/// run on with its last input until it ends. Returns the finished race and
/// how many events it consumed: a run's log continues with a fork marker.
///
/// A log entry that does not apply ends the reconstruction with an error
/// rather than being skipped: a log that does not replay cleanly is a
/// determinism bug, and it should be visible as one.
///
/// # Errors
///
/// [`ReplayError::InputAfterEnd`] if an input change comes after the race
/// has ended; the index is relative to `events`.
pub fn replay_race(
    track: Arc<Track>,
    params: CarParams,
    events: &[Event],
) -> Result<(Race, usize), ReplayError> {
    let mut race = Race::new(track, params);
    let used = feed(&mut race, events, 0)?;
    Ok((race, used))
}

/// A complete, replayable run: its seed and its log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    /// The run's seed.
    pub run_seed: u64,
    /// Every input change and fork, in order.
    pub log: Vec<Event>,
}

impl Replay {
    /// Snapshot a run's identity and log. Its reconstruction matches the
    /// live run at race boundaries: once the current race has ended, or a
    /// fork has just been taken.
    pub fn of(run: &RunState) -> Self {
        Replay {
            run_seed: run.run_seed(),
            log: run.log(),
        }
    }

    /// Rebuild the run, race by race, getting tracks from `tracks`. Each
    /// race is driven by its logged inputs and then runs on with the last
    /// input to its end; each fork marker takes its branch.
    ///
    /// # Errors
    ///
    /// A [`ReplayError`] naming the first log entry that cannot be applied.
    pub fn reconstruct(&self, tracks: &mut impl Tracks) -> Result<RunState, ReplayError> {
        let mut run = open_run(self.run_seed, tracks)?;
        let mut at = 0;
        loop {
            at += feed(&mut run, &self.log[at..], at)?;
            match self.log.get(at) {
                None => return Ok(run),
                Some(&Event::Fork { branch }) => {
                    take_fork(&mut run, branch, tracks, at)?;
                    at += 1;
                }
                Some(Event::Input { .. }) => unreachable!("feed stops only at a fork or the end"),
            }
        }
    }

    /// [`Replay::reconstruct`], calling `observe` with the run after every
    /// tick: how a tool counts spins, or anything else the outcome alone does
    /// not show. Observing changes nothing; the result is the same run.
    ///
    /// # Errors
    ///
    /// As [`Replay::reconstruct`].
    pub fn reconstruct_observed(
        &self,
        tracks: &mut impl Tracks,
        observe: impl FnMut(&RunState),
    ) -> Result<RunState, ReplayError> {
        let mut o = Observed {
            run: open_run(self.run_seed, tracks)?,
            observe,
        };
        let mut at = 0;
        loop {
            at += feed(&mut o, &self.log[at..], at)?;
            match self.log.get(at) {
                None => return Ok(o.run),
                Some(&Event::Fork { branch }) => {
                    take_fork(&mut o.run, branch, tracks, at)?;
                    at += 1;
                }
                Some(Event::Input { .. }) => unreachable!("feed stops only at a fork or the end"),
            }
        }
    }

    /// Reconstruct and hash. This is the number CI compares across platforms.
    ///
    /// # Errors
    ///
    /// As [`Replay::reconstruct`].
    pub fn final_hash(&self, tracks: &mut impl Tracks) -> Result<u64, ReplayError> {
        self.reconstruct(tracks).map(|r| state_hash(&r))
    }

    /// Rebuild a custom race (DESIGN §9.6): a run of the one track `track`
    /// (`RunState::single`, keyed by this replay's seed, the layout's
    /// digest) driven with `loadout`, calling `observe` after every tick as
    /// [`Replay::reconstruct_observed`] does. Its log has no forks.
    ///
    /// # Errors
    ///
    /// As [`Replay::reconstruct`]; any fork marker is unexpected.
    pub fn reconstruct_single(
        &self,
        track: Arc<Track>,
        loadout: Loadout,
        observe: impl FnMut(&RunState),
    ) -> Result<RunState, ReplayError> {
        let mut o = Observed {
            run: RunState::single(self.run_seed, track, loadout),
            observe,
        };
        let at = feed(&mut o, &self.log, 0)?;
        if at < self.log.len() {
            return Err(ReplayError::UnexpectedFork { at });
        }
        Ok(o.run)
    }
}

/// A run being reconstructed, shown to an observer after every tick.
struct Observed<F: FnMut(&RunState)> {
    run: RunState,
    observe: F,
}

impl<F: FnMut(&RunState)> Steppable for Observed<F> {
    fn step(&mut self, input: Input) {
        Steppable::step(&mut self.run, input);
        (self.observe)(&self.run);
    }
    fn racing(&self) -> bool {
        Steppable::racing(&self.run)
    }
}

// ------------------------------------------------------------- run files

/// Version of the saved-run file, its first line's second token: 2 for a
/// custom race, which carries its layout; a generated run is still written
/// as version 1, byte for byte, and both are read.
pub const RUN_FILE: u32 = 2;

/// How a saved run ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ending {
    /// Cleared every track.
    Won,
    /// The checkpoint timer ran out.
    Lost,
    /// The player quit from the pause menu.
    Quit,
}

impl Ending {
    fn token(self) -> &'static str {
        match self {
            Ending::Won => "won",
            Ending::Lost => "lost",
            Ending::Quit => "quit",
        }
    }
}

/// A run as the game saves it for playtest analysis: the sim epoch it was
/// played under (a replay is only exact under the same epoch), how it ended,
/// and the replay itself; for a custom race, the layout it was raced on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFile {
    /// `SIM_EPOCH` when it was played.
    pub epoch: u32,
    /// How it ended.
    pub ending: Ending,
    /// Seed and log. A custom race's seed is its layout's digest.
    pub replay: Replay,
    /// A custom race's layout as it was raced: its code, carrying the
    /// timers it raced with if it was timed (an `RL` code), none if it was
    /// free drive (`RD`). `None` for a generated run. Replayed with
    /// `Layout::raced_track` and [`Replay::reconstruct_single`].
    pub layout: Option<String>,
    /// For the daily run, its day as `YYYY-MM-DD` (UTC); `None` otherwise.
    /// Written as a `daily <date>` line after the log, where a reader from
    /// before daily runs stops reading, so it still reads the file.
    pub daily: Option<String>,
}

/// Why a run file did not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunFileError {
    /// The first line is not `racer-run 1` or `racer-run 2`.
    Header,
    /// A required line is missing or malformed: its key.
    Field(&'static str),
    /// The log line did not parse.
    Log(LogError),
}

/// The text form: `racer-run 1`, `epoch N`, `ending won|lost|quit`,
/// `seed 0x…`, then `log` and [`encode_log`]'s tokens. A custom race is
/// `racer-run 2`, with a `layout <code>` line between the seed and the log.
/// The daily run adds a `daily <date>` line after the log, in either version.
pub fn encode_run(f: &RunFile) -> String {
    let (version, layout) = match &f.layout {
        None => (1, String::new()),
        Some(code) => (RUN_FILE, format!("layout {code}\n")),
    };
    let daily = match &f.daily {
        None => String::new(),
        Some(date) => format!("daily {date}\n"),
    };
    format!(
        "racer-run {version}\nepoch {}\nending {}\nseed {:#018x}\n{layout}log {}\n{daily}",
        f.epoch,
        f.ending.token(),
        f.replay.run_seed,
        encode_log(&f.replay.log)
    )
}

/// Parse [`encode_run`]'s text.
///
/// # Errors
///
/// A [`RunFileError`] for the first thing that is wrong.
pub fn decode_run(text: &str) -> Result<RunFile, RunFileError> {
    let mut lines = text.lines();
    let version = match lines.next() {
        Some("racer-run 1") => 1,
        Some(h) if h == format!("racer-run {RUN_FILE}") => RUN_FILE,
        _ => return Err(RunFileError::Header),
    };
    let mut field = |key: &'static str| -> Result<&str, RunFileError> {
        lines
            .next()
            .and_then(|l| l.strip_prefix(key))
            .and_then(|l| l.strip_prefix(' '))
            .ok_or(RunFileError::Field(key))
    };
    let epoch = canonical::<u32>(field("epoch")?).ok_or(RunFileError::Field("epoch"))?;
    let ending = match field("ending")? {
        "won" => Ending::Won,
        "lost" => Ending::Lost,
        "quit" => Ending::Quit,
        _ => return Err(RunFileError::Field("ending")),
    };
    let run_seed = parse_hex_u64(field("seed")?).ok_or(RunFileError::Field("seed"))?;
    let layout = match version {
        1 => None,
        _ => {
            let code = field("layout")?;
            if code.is_empty() || code.contains(char::is_whitespace) {
                return Err(RunFileError::Field("layout"));
            }
            Some(code.to_string())
        }
    };
    let log = decode_log(field("log")?).map_err(RunFileError::Log)?;
    // Optional, and last: what follows the log is read only if it is a
    // daily line (a later build may add other lines).
    let daily = match lines.next().and_then(|l| l.strip_prefix("daily ")) {
        None => None,
        Some(d) if d.is_empty() || d.contains(char::is_whitespace) => {
            return Err(RunFileError::Field("daily"))
        }
        Some(d) => Some(d.to_string()),
    };
    Ok(RunFile {
        epoch,
        ending,
        replay: Replay { run_seed, log },
        layout,
        daily,
    })
}

// ------------------------------------------------------------- text form

/// Version of the text form, written as a leading `v1` token.
pub const LOG_FORMAT: u32 = 1;

/// The steering token for each level, left to right.
const STEER_TOKENS: [&str; 7] = ["L3", "L2", "L1", "C", "R1", "R2", "R3"];

/// Encode a log as space-separated tokens:
///
/// - `v1` comes first: the format version, [`LOG_FORMAT`].
/// - `>B` is a fork to branch `B`.
/// - `D:S` is an input change `D` ticks after the previous one, where `S`
///   is the steering (`L3`..`L1`, `C`, `R1`..`R3`) followed by `B` if the
///   brake is held and then `D` if drift is held: `40:R2D`, `3:CB`.
pub fn encode_log(log: &[Event]) -> String {
    let mut out = vec![format!("v{LOG_FORMAT}")];
    for e in log {
        out.push(match *e {
            Event::Fork { branch } => format!(">{branch}"),
            Event::Input { delta, input } => {
                let mut t = format!(
                    "{delta}:{}",
                    STEER_TOKENS[(input.steer_level() + STEER_LEVELS) as usize]
                );
                if input.brake() {
                    t.push('B');
                }
                if input.drift() {
                    t.push('D');
                }
                t
            }
        });
    }
    out.join(" ")
}

/// Why a text log was rejected. `at` is the token index, counting the
/// version token as 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogError {
    /// The text does not start with a `vN` token.
    MissingVersion,
    /// A version other than [`LOG_FORMAT`].
    UnsupportedVersion(u32),
    /// Not a token of the format, or a number not written the way
    /// [`encode_log`] writes it (`+5`, `05`).
    BadToken {
        /// Token index.
        at: usize,
    },
}

/// Parse [`encode_log`]'s format. Only canonical text is accepted, so for any
/// text this accepts, `encode_log(&decode_log(text)?)` is the same tokens.
///
/// Strict on purpose, as in Salt Line: with one canonical spelling a log can
/// be compared, deduplicated or hashed as text, and a corrupted line is
/// rejected instead of being read as something nearby. Whitespace is the one
/// allowance. Decoding checks the syntax only; whether the events make a
/// legal run is for the replay to decide.
///
/// # Errors
///
/// A [`LogError`] for the first token that breaks the format.
pub fn decode_log(text: &str) -> Result<Vec<Event>, LogError> {
    let mut toks = text.split_whitespace().enumerate();
    let version = toks
        .next()
        .and_then(|(_, t)| t.strip_prefix('v'))
        .ok_or(LogError::MissingVersion)?;
    let version: u32 = canonical(version).ok_or(LogError::MissingVersion)?;
    if version != LOG_FORMAT {
        return Err(LogError::UnsupportedVersion(version));
    }
    let mut log = Vec::new();
    for (at, tok) in toks {
        let bad = LogError::BadToken { at };
        if let Some(b) = tok.strip_prefix('>') {
            log.push(Event::Fork {
                branch: canonical(b).ok_or(bad)?,
            });
            continue;
        }
        let (d, rest) = tok.split_once(':').ok_or(bad)?;
        let delta = canonical(d).ok_or(bad)?;
        let (rest, drift) = match rest.strip_suffix('D') {
            Some(r) => (r, true),
            None => (rest, false),
        };
        let (steer, brake) = match rest.strip_suffix('B') {
            Some(r) => (r, true),
            None => (rest, false),
        };
        let level = STEER_TOKENS.iter().position(|&s| s == steer).ok_or(bad)?;
        log.push(Event::Input {
            delta,
            input: Input::new(level as i8 - STEER_LEVELS, brake, drift),
        });
    }
    Ok(log)
}

/// Parse a number only if it is written exactly as `Display` writes it.
pub(crate) fn canonical<T: core::str::FromStr + ToString>(s: &str) -> Option<T> {
    let v: T = s.parse().ok()?;
    (v.to_string() == s).then_some(v)
}

/// Parse a `0x`-prefixed hex `u64`, rejecting signs, empty values, and
/// non-hex characters. Leading zeros are allowed because writers emit
/// fixed-width `{:#018x}`.
pub(crate) fn parse_hex_u64(s: &str) -> Option<u64> {
    let hex = s.strip_prefix("0x")?;
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::RunPhase;
    use crate::track::fixtures;

    /// A race of `left` ticks that counts every call made to step it.
    struct Counted {
        left: u32,
        calls: u64,
    }

    impl Steppable for Counted {
        fn step(&mut self, _: Input) {
            self.calls += 1;
            self.left = self.left.saturating_sub(1);
        }
        fn racing(&self) -> bool {
            self.left > 0
        }
    }

    #[test]
    fn a_wait_past_the_end_of_the_race_is_not_stepped_out() {
        // A damaged ghost or run file can ask for any wait up to u32::MAX
        // before an input change. Once the race has ended the change is an
        // error whatever the wait, so the ticks after the end are not run.
        let event = |delta| Event::Input {
            delta,
            input: left(),
        };
        let mut s = Counted { left: 10, calls: 0 };
        assert_eq!(
            feed(&mut s, &[event(3), event(50_000_000), event(1)], 7),
            Err(ReplayError::InputAfterEnd { at: 8 })
        );
        assert_eq!(s.calls, 10, "stepped to the end of the race and no further");
        // A change on the very tick the race ends is still too late, and a
        // wait that ends before the race does is stepped in full.
        let mut s = Counted { left: 10, calls: 0 };
        assert_eq!(
            feed(&mut s, &[event(10)], 0),
            Err(ReplayError::InputAfterEnd { at: 0 })
        );
        let mut s = Counted { left: 10, calls: 0 };
        assert_eq!(feed(&mut s, &[event(4), event(5)], 0), Ok(2));
        assert_eq!(s.calls, 10, "then on with the last input to the end");
    }

    fn left() -> Input {
        Input::new(-2, false, true)
    }

    #[test]
    fn the_text_form_reads_as_documented() {
        let log = vec![
            Event::Input {
                delta: 40,
                input: Input::new(2, false, true),
            },
            Event::Input {
                delta: 3,
                input: Input::new(0, true, false),
            },
            Event::Fork { branch: 1 },
            Event::Input {
                delta: 0,
                input: left(),
            },
        ];
        let text = encode_log(&log);
        assert_eq!(text, "v1 40:R2D 3:CB >1 0:L2D");
        assert_eq!(decode_log(&text), Ok(log));
    }

    #[test]
    fn the_text_form_rejects_anything_it_would_not_write() {
        assert_eq!(decode_log(""), Err(LogError::MissingVersion));
        assert_eq!(decode_log("v2"), Err(LogError::UnsupportedVersion(2)));
        assert_eq!(decode_log("v01"), Err(LogError::MissingVersion));
        for bad in ["05:C", "+5:C", "5:X", "5:CDB", "5:R4", ">01", "5", "5:"] {
            assert_eq!(
                decode_log(&format!("v1 {bad}")),
                Err(LogError::BadToken { at: 1 }),
                "{bad}"
            );
        }
        assert_eq!(
            decode_log("  v1   3:C  "),
            Ok(vec![Event::Input {
                delta: 3,
                input: Input::NEUTRAL
            }])
        );
    }

    #[test]
    fn a_race_replays_from_its_log() {
        let track = Arc::new(fixtures::sweep_and_hairpin());
        let mut live = Race::new(track.clone(), CarParams::BASE);
        let mut n = 0u32;
        while live.phase() == Phase::Racing {
            n += 1;
            let steer = ((n / 37) % 7) as i8 - 3;
            live.step(Input::new(steer, n % 300 < 20, n % 500 < 100));
        }
        let (rebuilt, used) = replay_race(track, CarParams::BASE, live.log()).unwrap();
        assert_eq!(used, live.log().len());
        let (mut a, mut b) = (Hasher::new(), Hasher::new());
        live.hash_into(&mut a);
        rebuilt.hash_into(&mut b);
        assert_eq!(a.finish(), b.finish());
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives whole tracks; Miri cannot finish those laps in CI"
    )]
    fn a_run_replays_from_its_seed_and_log() {
        let mut tracks = crate::run::TrackCache::new();
        let live = crate::run::autoplay(11, 3, &mut tracks).expect("seed 11 proves");
        assert!(matches!(live.phase(), RunPhase::Won | RunPhase::Lost));
        let replay = Replay::of(&live);
        assert!(
            replay.log.iter().any(|e| matches!(e, Event::Fork { .. })) || live.results().len() == 1
        );
        let text = encode_log(&replay.log);
        assert_eq!(decode_log(&text).as_ref(), Ok(&replay.log));
        assert_eq!(replay.final_hash(&mut tracks), Ok(state_hash(&live)));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives whole tracks; Miri cannot finish those laps in CI"
    )]
    fn observing_a_reconstruction_sees_every_tick_and_changes_nothing() {
        let mut tracks = crate::run::TrackCache::new();
        let live = crate::run::autoplay(11, 3, &mut tracks).expect("seed 11 proves");
        let replay = Replay::of(&live);
        let mut ticks = 0u64;
        let rebuilt = replay
            .reconstruct_observed(&mut tracks, |_| ticks += 1)
            .unwrap();
        assert_eq!(state_hash(&rebuilt), state_hash(&live));
        let played: u64 = live.results().iter().map(|r| r.ticks as u64).sum();
        assert_eq!(ticks, played, "one call per tick of every race");
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives whole tracks; Miri cannot finish those laps in CI"
    )]
    fn a_run_file_round_trips_and_rejects_what_it_would_not_write() {
        let mut tracks = crate::run::TrackCache::new();
        let live = crate::run::autoplay(5, 1, &mut tracks).expect("seed 5 proves");
        let f = RunFile {
            epoch: crate::SIM_EPOCH,
            ending: Ending::Quit,
            replay: Replay::of(&live),
            layout: None,
            daily: None,
        };
        let text = encode_run(&f);
        assert!(text.starts_with("racer-run 1\nepoch "));
        assert_eq!(decode_run(&text), Ok(f.clone()));
        // A daily run: one more line, after the log, so a reader from
        // before daily runs (which stops at the log) reads the same file.
        let daily = RunFile {
            daily: Some("2026-10-18".into()),
            ..f.clone()
        };
        let daily_text = encode_run(&daily);
        assert_eq!(daily_text, format!("{text}daily 2026-10-18\n"));
        assert_eq!(decode_run(&daily_text), Ok(daily));
        assert_eq!(
            decode_run(&format!("{text}daily \n")),
            Err(RunFileError::Field("daily"))
        );
        assert_eq!(decode_run(&format!("{text}later 1\n")), Ok(f));
        assert_eq!(decode_run(""), Err(RunFileError::Header));
        assert_eq!(decode_run("racer-run 3\n"), Err(RunFileError::Header));
        assert_eq!(
            decode_run("racer-run 1\nepoch x\n"),
            Err(RunFileError::Field("epoch"))
        );
        assert_eq!(
            decode_run("racer-run 1\nepoch 1\nending maybe\n"),
            Err(RunFileError::Field("ending"))
        );
        assert_eq!(
            decode_run("racer-run 1\nepoch 1\nending won\nseed 12\n"),
            Err(RunFileError::Field("seed"))
        );
        assert!(matches!(
            decode_run("racer-run 1\nepoch 1\nending won\nseed 0x1\nlog v9\n"),
            Err(RunFileError::Log(_))
        ));
        assert_eq!(
            decode_run("racer-run 1\nepoch +1\nending won\nseed 0x1\nlog v1\n"),
            Err(RunFileError::Field("epoch"))
        );
        assert_eq!(
            decode_run("racer-run 1\nepoch 01\nending won\nseed 0x1\nlog v1\n"),
            Err(RunFileError::Field("epoch"))
        );
        assert_eq!(
            decode_run("racer-run 1\nepoch 1\nending won\nseed 0x+1\nlog v1\n"),
            Err(RunFileError::Field("seed"))
        );
        assert_eq!(
            decode_run("racer-run 1\nepoch 1\nending won\nseed 0x\nlog v1\n"),
            Err(RunFileError::Field("seed"))
        );
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives whole tracks; Miri cannot finish those laps in CI"
    )]
    fn a_fork_out_of_place_is_an_error() {
        let mut tracks = crate::run::TrackCache::new();
        // Braking the whole first race loses it: no fork follows a loss.
        let brake = Event::Input {
            delta: 0,
            input: Input::new(0, true, false),
        };
        let after_loss = Replay {
            run_seed: 11,
            log: vec![brake, Event::Fork { branch: 0 }],
        };
        assert_eq!(
            after_loss.reconstruct(&mut tracks).err(),
            Some(ReplayError::UnexpectedFork { at: 1 })
        );
        // And there is never a third road.
        let live = crate::run::autoplay(11, 3, &mut tracks).expect("seed 11 proves");
        if live.results().len() > 1 {
            let mut log = Replay::of(&live).log;
            let at = log
                .iter()
                .position(|e| matches!(e, Event::Fork { .. }))
                .unwrap();
            log[at] = Event::Fork { branch: 2 };
            let bad = Replay { run_seed: 11, log };
            assert_eq!(
                bad.reconstruct(&mut tracks).err(),
                Some(ReplayError::UnexpectedFork { at })
            );
        }
    }

    #[test]
    fn a_track_that_does_not_prove_is_not_replayed() {
        struct Refuse;
        impl Tracks for Refuse {
            fn track(
                &mut self,
                _: u64,
                _: u32,
                _: u8,
            ) -> Result<std::sync::Arc<crate::track::Track>, crate::solver::Unproven> {
                Err(crate::solver::Unproven {
                    failures: Vec::new(),
                })
            }
        }
        let replay = Replay {
            run_seed: 1,
            log: Vec::new(),
        };
        assert_eq!(
            replay.reconstruct(&mut Refuse).err(),
            Some(ReplayError::Unproven)
        );
    }

    #[test]
    fn an_input_after_the_end_is_an_error() {
        let track = Arc::new(fixtures::drag_strip());
        let log = [Event::Input {
            delta: crate::race::MAX_RACE_TICKS,
            input: left(),
        }];
        assert_eq!(
            replay_race(track, CarParams::BASE, &log).err(),
            Some(ReplayError::InputAfterEnd { at: 0 })
        );
    }
}

//! The race still going when the app is sent to the background.
//!
//! Focus loss writes one file, `progress.txt`, the same way the other saves
//! are written: a temporary sibling, then a rename. It is the seed and the
//! input log, plus the tick the current race had reached, so a later launch
//! can drive that log back through the sim and stop there. Nothing here is
//! part of the sim. A file from another epoch, or one that does not parse,
//! is not a checkpoint: the caller keeps those bytes aside and does not
//! resume them.
//!
//! Reconstruction matches the live run only for a race that is still going
//! or a fork that has not been taken. [`racer_sim::replay::Replay::reconstruct`]
//! runs each race out to its end, which is the wrong place to put a player
//! who was mid-corner, so this steps the log itself and stops at the saved
//! tick.

use racer_sim::input::Input;
use racer_sim::layout::{race_track, Layout, CUSTOM_LOADOUT};
use racer_sim::replay::{decode_log, encode_log, Event};
use racer_sim::run::{RunPhase, RunState, Tracks};
use racer_sim::SIM_EPOCH;

/// The file's name, in the user data directory.
pub const FILE: &str = "progress.txt";

/// A race to pick up again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// [`SIM_EPOCH`] when it was written.
    pub epoch: u32,
    /// The run seed. A custom race's seed is its layout's digest.
    pub seed: u64,
    /// Retries before this attempt, so a later run file keeps its name.
    pub attempt: u32,
    /// Tick of the race on screen. Unused when [`forking`](Self::forking).
    pub tick: u32,
    /// Sitting on the fork, the current race already finished.
    pub forking: bool,
    /// The daily's UTC day, if this is one.
    pub daily: Option<u64>,
    /// A custom race's layout code, timers included when it was timed.
    pub layout: Option<String>,
    /// A test drive: results and pause go back to the editor.
    pub test: bool,
    /// Seed plus input changes and the forks already taken.
    pub log: Vec<Event>,
}

/// What [`read`] made of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// A checkpoint this build can resume.
    Checkpoint(Checkpoint),
    /// Nothing there, or a blank file.
    Empty,
    /// Another epoch, or not a checkpoint. Keep the bytes.
    Aside,
}

impl Checkpoint {
    /// The run on screen, if it is still in progress (racing or forking).
    /// `layout` is the custom race's code, when there is one.
    pub fn capture(
        run: &RunState,
        attempt: u32,
        daily: Option<u64>,
        layout: Option<String>,
        test: bool,
    ) -> Option<Self> {
        let forking = run.phase() == RunPhase::Forking;
        if run.phase() != RunPhase::Racing && !forking {
            return None;
        }
        Some(Self {
            epoch: SIM_EPOCH,
            seed: run.run_seed(),
            attempt,
            tick: run.race().tick(),
            forking,
            daily,
            layout,
            test,
            log: run.log(),
        })
    }

    /// The text form. One line per field, the log last because it is the
    /// only field with spaces.
    pub fn encode(&self) -> String {
        format!(
            "racer-progress 1\nepoch {}\nseed {:#018x}\nattempt {}\ntick {}\nwhere {}\ndaily {}\ntest {}\nlayout {}\nlog {}\n",
            self.epoch,
            self.seed,
            self.attempt,
            self.tick,
            if self.forking { "forking" } else { "racing" },
            self.daily
                .map(|d| d.to_string())
                .unwrap_or_else(|| "-".into()),
            if self.test { "yes" } else { "no" },
            self.layout.as_deref().unwrap_or("-"),
            encode_log(&self.log),
        )
    }
}

/// Read [`Checkpoint::encode`]'s text.
pub fn read(text: &str) -> Read {
    if text.trim().is_empty() {
        return Read::Empty;
    }
    let mut lines = text.lines();
    let Some("racer-progress 1") = lines.next() else {
        return Read::Aside;
    };
    let Some(epoch) = field(&mut lines, "epoch").and_then(|s| s.parse().ok()) else {
        return Read::Aside;
    };
    if epoch != SIM_EPOCH {
        return Read::Aside;
    }
    let Some(seed) = field(&mut lines, "seed")
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok())
    else {
        return Read::Aside;
    };
    let Some(attempt) = field(&mut lines, "attempt").and_then(|s| s.parse().ok()) else {
        return Read::Aside;
    };
    let Some(tick) = field(&mut lines, "tick").and_then(|s| s.parse().ok()) else {
        return Read::Aside;
    };
    let forking = match field(&mut lines, "where") {
        Some("racing") => false,
        Some("forking") => true,
        _ => return Read::Aside,
    };
    let daily = match field(&mut lines, "daily") {
        Some("-") => None,
        Some(s) => match s.parse().ok() {
            Some(d) => Some(d),
            None => return Read::Aside,
        },
        None => return Read::Aside,
    };
    let test = match field(&mut lines, "test") {
        Some("yes") => true,
        Some("no") => false,
        _ => return Read::Aside,
    };
    let layout = match field(&mut lines, "layout") {
        Some("-") => None,
        Some(s) => Some(s.to_string()),
        None => return Read::Aside,
    };
    let Some(log) = field(&mut lines, "log").and_then(|s| decode_log(s).ok()) else {
        return Read::Aside;
    };
    if lines.any(|l| !l.trim().is_empty()) {
        return Read::Aside;
    }
    Read::Checkpoint(Checkpoint {
        epoch,
        seed,
        attempt,
        tick,
        forking,
        daily,
        layout,
        test,
        log,
    })
}

fn field<'a>(lines: &mut impl Iterator<Item = &'a str>, key: &str) -> Option<&'a str> {
    lines
        .next()
        .and_then(|l| l.strip_prefix(key))
        .and_then(|l| l.strip_prefix(' '))
}

/// Drive `events` (no fork markers) on the current race. `stop` is the tick
/// to stop on; `None` runs the race out, which is what a finished race in
/// the log did.
fn apply_race(run: &mut RunState, events: &[Event], stop: Option<u32>) -> Result<(), &'static str> {
    if events.iter().any(|e| matches!(e, Event::Fork { .. })) {
        return Err("a fork inside a race");
    }
    let mut input = Input::NEUTRAL;
    let mut last = 0u32;
    let mut i = 0usize;
    loop {
        if run.phase() != RunPhase::Racing {
            return if stop.is_some() {
                Err("the race ended before its saved tick")
            } else {
                Ok(())
            };
        }
        let tick = run.race().tick();
        if stop.is_some_and(|t| tick >= t) {
            return Ok(());
        }
        if let Some(Event::Input { delta, input: next }) = events.get(i).copied() {
            if tick == last.saturating_add(delta) {
                input = next;
                last = tick;
                i += 1;
            }
        }
        run.step(input);
    }
}

/// Rebuild the run `c` describes. `tracks` supplies a generated run's
/// roads; a custom race carries its own.
///
/// # Errors
///
/// The log does not drive back to the saved place, or a road does not prove.
pub fn restore(c: &Checkpoint, tracks: &mut impl Tracks) -> Result<RunState, &'static str> {
    if c.epoch != SIM_EPOCH {
        return Err("another epoch");
    }
    if let Some(code) = &c.layout {
        let layout = Layout::from_code(code).map_err(|_| "layout")?;
        let (track, _) = race_track(&layout).map_err(|_| "track")?;
        let mut run = RunState::single(c.seed, track, CUSTOM_LOADOUT);
        apply_race(&mut run, &c.log, Some(c.tick))?;
        if run.phase() != RunPhase::Racing || run.race().tick() != c.tick {
            return Err("custom race did not resume");
        }
        return Ok(run);
    }
    let mut run = RunState::new(c.seed, tracks).map_err(|_| "unproven")?;
    let mut rest = c.log.as_slice();
    loop {
        let at = rest.iter().position(|e| matches!(e, Event::Fork { .. }));
        let (events, branch) = match at {
            Some(i) => {
                let Event::Fork { branch } = rest[i] else {
                    return Err("fork");
                };
                (&rest[..i], Some(branch))
            }
            None => (rest, None),
        };
        let stop = if branch.is_none() && !c.forking {
            Some(c.tick)
        } else {
            None
        };
        apply_race(&mut run, events, stop)?;
        match branch {
            Some(branch) => {
                if run.phase() != RunPhase::Forking {
                    return Err("not at a fork");
                }
                if !run.fork(branch, tracks).map_err(|_| "unproven")? {
                    return Err("fork refused");
                }
                rest = &rest[at.unwrap() + 1..];
            }
            None => {
                if c.forking {
                    if run.phase() != RunPhase::Forking {
                        return Err("expected a fork");
                    }
                } else if run.phase() != RunPhase::Racing || run.race().tick() != c.tick {
                    return Err("expected the saved tick");
                }
                return Ok(run);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use racer_sim::input::Input;
    use racer_sim::run::state_hash;
    use racer_sim::solver::Unproven;
    use racer_sim::track::fixtures;
    use std::sync::Arc;

    struct Same(Arc<racer_sim::track::Track>);

    impl Tracks for Same {
        fn track(
            &mut self,
            _: u64,
            _: u32,
            _: u8,
        ) -> Result<Arc<racer_sim::track::Track>, Unproven> {
            Ok(self.0.clone())
        }
    }

    fn strip() -> Arc<racer_sim::track::Track> {
        let mut t = fixtures::drag_strip();
        let n = t.checkpoints().len();
        t.set_allotments(vec![racer_sim::ticks(30.0); n]);
        Arc::new(t)
    }

    #[test]
    fn a_mid_race_checkpoint_is_the_same_run_again() {
        let track = strip();
        let mut run = RunState::new(7, &mut Same(track)).unwrap();
        let mut input = Input::NEUTRAL;
        for t in 0..80 {
            if t == 15 {
                input = Input::from_keys(false, true, false, false);
            }
            if t == 40 {
                input = Input::from_keys(false, true, true, true);
            }
            run.step(input);
        }
        assert_eq!(run.phase(), RunPhase::Racing);
        let c = Checkpoint::capture(&run, 2, Some(20_744), None, false).unwrap();
        let text = c.encode();
        let Read::Checkpoint(back) = read(&text) else {
            panic!("did not read back");
        };
        assert_eq!(back, c);
        let restored = restore(&back, &mut Same(strip())).unwrap();
        assert_eq!(state_hash(&restored), state_hash(&run));
        assert_eq!(restored.race().tick(), run.race().tick());
        assert_eq!(restored.race().car().z, run.race().car().z);
    }

    #[test]
    fn a_fork_checkpoint_is_the_same_fork_again() {
        let track = strip();
        let mut run = RunState::new(3, &mut Same(track)).unwrap();
        let mut n = 0;
        while run.phase() == RunPhase::Racing && n < 20_000 {
            run.step(Input::NEUTRAL);
            n += 1;
        }
        assert_eq!(run.phase(), RunPhase::Forking, "the drag strip finishes");
        let c = Checkpoint::capture(&run, 0, None, None, false).unwrap();
        let Read::Checkpoint(back) = read(&c.encode()) else {
            panic!("did not read back");
        };
        let restored = restore(&back, &mut Same(strip())).unwrap();
        assert_eq!(state_hash(&restored), state_hash(&run));
        assert_eq!(restored.phase(), RunPhase::Forking);
        assert_eq!(restored.results().len(), 1);
    }

    #[test]
    fn a_stale_or_damaged_file_is_not_a_checkpoint() {
        assert!(matches!(read(""), Read::Empty));
        assert!(matches!(read("   \n"), Read::Empty));
        assert!(matches!(read("not a checkpoint\n"), Read::Aside));
        assert!(matches!(read("racer-progress 1\n"), Read::Aside));
        let track = strip();
        let mut run = RunState::new(1, &mut Same(track)).unwrap();
        run.step(Input::NEUTRAL);
        let mut c = Checkpoint::capture(&run, 0, None, None, false).unwrap();
        c.epoch = SIM_EPOCH.wrapping_add(1);
        assert!(
            matches!(read(&c.encode()), Read::Aside),
            "another epoch is kept aside, not resumed"
        );
        let mut text = Checkpoint::capture(&run, 0, None, None, false)
            .unwrap()
            .encode();
        text.push_str("extra\n");
        assert!(matches!(read(&text), Read::Aside));
    }
}

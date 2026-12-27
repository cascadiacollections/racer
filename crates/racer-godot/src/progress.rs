//! The race still going when the app is backgrounded or closed.
//!
//! Focus loss and shutdown write `progress.txt` via a temporary sibling
//! and rename. Only the committed file is eligible for Continue. It holds the
//! seed and input log, plus the tick the current race reached, so a later launch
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
//!
//! The last line is the [`state_hash`] of the run that was left, and
//! [`restore`] refuses a rebuild that does not hash the same. A file cut
//! short can still parse when the cut falls between two tokens of the log,
//! and that shorter log drives back to a race the player never drove. The
//! cut also takes the `state` line and the final newline with it, so [`read`]
//! refuses the file before anything is rebuilt.
//!
//! Older formats are kept aside: format 1 lacked a state hash and format 2
//! did not identify the edition (which determines where a run ends).

use std::io::{self, Read as _};
use std::path::Path;

use racer_sim::gen::difficulty::TRACKS;
use racer_sim::input::Input;
use racer_sim::layout::{race_track, Layout, CUSTOM_LOADOUT};
use racer_sim::replay::{decode_log, encode_log, Event};
use racer_sim::run::{state_hash, RunPhase, RunState, Tracks};
use racer_sim::SIM_EPOCH;

use crate::tier::Tier;

/// The file's name, in the user data directory.
pub const FILE: &str = "progress.txt";

const HEADER: &str = "racer-progress 3";
// Room for an input change on every tick of all five tracks, and a layout code.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// A race to pick up again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// [`SIM_EPOCH`] when it was written.
    pub epoch: u32,
    /// The run seed. A custom race's seed is its layout's digest.
    pub seed: u64,
    /// Retries before this attempt, so a later run file keeps its name.
    pub attempt: u32,
    /// Tick of the race on screen, including the finish tick at a fork.
    pub tick: u32,
    /// Sitting on the fork, the current race already finished.
    pub forking: bool,
    /// The daily's UTC day, if this is one.
    pub daily: Option<u64>,
    /// A custom race's layout code, timers included when it was timed.
    pub layout: Option<String>,
    /// The edition whose race rules apply to this checkpoint.
    pub tier: Tier,
    /// Seed plus input changes and the forks already taken.
    pub log: Vec<Event>,
    /// [`state_hash`] of the run that was left. [`restore`] checks the
    /// rebuilt run against it.
    pub state: u64,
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
        tier: Tier,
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
            tier,
            log: run.log(),
            state: state_hash(run),
        })
    }

    /// The text form. One line per field; the log is the only field with
    /// spaces, and the state hash after it ends the file.
    pub fn encode(&self) -> String {
        format!(
            "{HEADER}\nepoch {}\nseed {:#018x}\nattempt {}\ntick {}\nwhere {}\ndaily {}\ntier {}\nlayout {}\nlog {}\nstate {:#018x}\n",
            self.epoch,
            self.seed,
            self.attempt,
            self.tick,
            if self.forking { "forking" } else { "racing" },
            self.daily
                .map(|d| d.to_string())
                .unwrap_or_else(|| "-".into()),
            if self.tier.is_shareware() { "shareware" } else { "full" },
            self.layout.as_deref().unwrap_or("-"),
            encode_log(&self.log),
            self.state,
        )
    }
}

/// Read only the committed checkpoint, not an interrupted write's sibling.
pub fn load(path: &Path) -> io::Result<Read> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Read::Empty),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Ok(Read::Aside);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(std::str::from_utf8(&bytes).map_or(Read::Aside, read))
}

fn remove(path: &Path) -> io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Commit a complete checkpoint; never reuse a leftover temporary file.
pub fn save(path: &Path, text: &str) -> io::Result<()> {
    if text.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "checkpoint too large",
        ));
    }
    remove(&path.with_extension("tmp"))?;
    crate::persist::write_atomic(path, text)
}

/// Remove both copies; flush the directory where supported, as for a write.
pub fn clear(path: &Path) -> io::Result<()> {
    // Older builds can read the temp if the committed file is missing.
    let tmp = remove(&path.with_extension("tmp"));
    let main = remove(path);
    if matches!(main, Ok(true)) || matches!(tmp, Ok(true)) {
        if let Some(dir) = path.parent().and_then(|d| std::fs::File::open(d).ok()) {
            let _ = dir.sync_all();
        }
    }
    main.and(tmp).map(|_| ())
}

/// Read [`Checkpoint::encode`]'s text. Text that does not end in a newline
/// was cut short, and is not a checkpoint.
pub fn read(text: &str) -> Read {
    if text.len() > MAX_BYTES {
        return Read::Aside;
    }
    if text.trim().is_empty() {
        return Read::Empty;
    }
    if !text.ends_with('\n') {
        return Read::Aside;
    }
    let mut lines = text.lines();
    let Some(HEADER) = lines.next() else {
        return Read::Aside;
    };
    let Some(epoch) = field(&mut lines, "epoch").and_then(crate::persist::canonical::<u32>) else {
        return Read::Aside;
    };
    if epoch != SIM_EPOCH {
        return Read::Aside;
    }
    let Some(seed) = field(&mut lines, "seed").and_then(crate::persist::parse_hex_u64) else {
        return Read::Aside;
    };
    let Some(attempt) = field(&mut lines, "attempt").and_then(crate::persist::canonical::<u32>)
    else {
        return Read::Aside;
    };
    let Some(tick) = field(&mut lines, "tick").and_then(crate::persist::canonical::<u32>) else {
        return Read::Aside;
    };
    let forking = match field(&mut lines, "where") {
        Some("racing") => false,
        Some("forking") => true,
        _ => return Read::Aside,
    };
    let daily = match field(&mut lines, "daily") {
        Some("-") => None,
        Some(s) => match crate::persist::canonical::<u64>(s) {
            Some(d) => Some(d),
            None => return Read::Aside,
        },
        None => return Read::Aside,
    };
    let tier = match field(&mut lines, "tier") {
        Some("full") => Tier::Full,
        Some("shareware") => Tier::Shareware,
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
    let Some(state) = field(&mut lines, "state").and_then(crate::persist::parse_hex_u64) else {
        return Read::Aside;
    };
    if lines.any(|l| !l.trim().is_empty()) {
        return Read::Aside;
    }
    let c = Checkpoint {
        epoch,
        seed,
        attempt,
        tick,
        forking,
        daily,
        layout,
        tier,
        log,
        state,
    };
    if c.valid_shape() {
        Read::Checkpoint(c)
    } else {
        Read::Aside
    }
}

impl Checkpoint {
    fn valid_shape(&self) -> bool {
        let mut index = 0;
        for event in &self.log {
            if let Event::Fork { branch } = *event {
                index += 1;
                if branch > 1 || index >= TRACKS || self.tier.run_capped(index as usize) {
                    return false;
                }
            }
        }
        if let Some(code) = &self.layout {
            return !self.forking
                && index == 0
                && self.daily.is_none()
                && code.len() <= racer_sim::layout::MAX_CODE_CHARS;
        }
        (!self.forking || (index + 1 < TRACKS && !self.tier.run_capped(index as usize + 1)))
            && self.daily.is_none_or(|day| {
                day <= u64::from(u32::MAX) && self.seed == crate::daily::daily_seed(day)
            })
    }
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
            if stop.is_some() {
                return Err("the race ended before its saved tick");
            }
            break;
        }
        let tick = run.race().tick();
        if stop.is_some_and(|t| tick >= t) {
            break;
        }
        if let Some(Event::Input { delta, input: next }) = events.get(i).copied() {
            let at = last.checked_add(delta).ok_or("input tick overflow")?;
            if at < tick {
                return Err("input not in tick order");
            }
            if tick == at {
                input = next;
                last = tick;
                i += 1;
            }
        }
        run.step(input);
    }
    if i != events.len() {
        return Err("input after the saved race");
    }
    Ok(())
}

/// The generated tracks [`restore`] asks for, in the order it drives them.
/// A custom race carries its own road, so it needs none and restoring it
/// does not run the solver. The fork still ahead, when `c` is forking, is
/// not in this list: the run is rebuilt without it.
pub fn tracks_needed(c: &Checkpoint) -> Vec<(u64, u32, u8)> {
    if c.layout.is_some() {
        return Vec::new();
    }
    let mut keys = vec![(c.seed, 0, 0)];
    let mut index = 0u32;
    for event in &c.log {
        if let Event::Fork { branch } = event {
            index += 1;
            keys.push((c.seed, index, *branch));
        }
    }
    keys
}

/// Rebuild the run `c` describes. `tracks` supplies a generated run's
/// roads; a custom race carries its own.
///
/// # Errors
///
/// The log does not drive back to the saved place, a road does not prove,
/// or the run rebuilt is not the one that was left (its [`state_hash`]
/// differs from [`Checkpoint::state`]).
pub fn restore(c: &Checkpoint, tracks: &mut impl Tracks) -> Result<RunState, &'static str> {
    let run = rebuild(c, tracks)?;
    if state_hash(&run) != c.state {
        return Err("not the race that was left");
    }
    Ok(run)
}

fn rebuild(c: &Checkpoint, tracks: &mut impl Tracks) -> Result<RunState, &'static str> {
    if c.epoch != SIM_EPOCH || !c.valid_shape() {
        return Err("incompatible checkpoint");
    }
    if let Some(code) = &c.layout {
        let layout = Layout::from_code(code).map_err(|_| "layout")?;
        if layout.hash() != c.seed {
            return Err("wrong layout seed");
        }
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
                    if run.phase() != RunPhase::Forking || run.race().tick() != c.tick {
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
    use racer_sim::run::TrackCache;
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
    fn a_checkpoint_names_the_roads_it_drove_and_a_custom_race_names_none() {
        let c = Checkpoint {
            epoch: SIM_EPOCH,
            seed: 9,
            attempt: 0,
            tick: 10,
            forking: false,
            daily: None,
            layout: None,
            tier: Tier::Full,
            log: vec![
                Event::Input {
                    delta: 1,
                    input: Input::NEUTRAL,
                },
                Event::Fork { branch: 1 },
                Event::Input {
                    delta: 4,
                    input: Input::NEUTRAL,
                },
                Event::Fork { branch: 0 },
            ],
            state: 0,
        };
        assert_eq!(tracks_needed(&c), vec![(9, 0, 0), (9, 1, 1), (9, 2, 0)]);
        let mut forking = c.clone();
        forking.log.clear();
        forking.forking = true;
        assert_eq!(
            tracks_needed(&forking),
            vec![(9, 0, 0)],
            "the fork still ahead is not a road the log drove"
        );
        let mut custom = c;
        custom.layout = Some("RD".into());
        assert!(tracks_needed(&custom).is_empty());
    }

    #[test]
    fn a_mid_race_checkpoint_is_the_same_run_again() {
        let track = strip();
        let mut run = RunState::new(crate::daily::daily_seed(20_744), &mut Same(track)).unwrap();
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
        let c = Checkpoint::capture(&run, 2, Some(20_744), None, Tier::Full).unwrap();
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
    fn a_custom_checkpoint_rebuilds_the_exact_timed_or_free_road() {
        let timed = racer_sim::layout::bundled::layouts().remove(0);
        for layout in [timed.clone(), timed.unproven()] {
            let (track, timed) = race_track(&layout).unwrap();
            let mut run = RunState::single(layout.hash(), track, CUSTOM_LOADOUT);
            for _ in 0..100 {
                run.step(Input::from_keys(false, true, false, false));
            }
            let c = Checkpoint::capture(&run, 0, None, Some(layout.to_code().unwrap()), Tier::Full)
                .unwrap();
            let Read::Checkpoint(c) = read(&c.encode()) else {
                panic!("checkpoint did not parse");
            };
            let restored = restore(&c, &mut Same(strip())).unwrap();
            assert_eq!(state_hash(&run), state_hash(&restored));
            assert_eq!(!restored.race().track().allot_ticks().is_empty(), timed);
        }
    }

    #[test]
    fn an_input_event_past_the_saved_tick_cannot_be_silently_ignored() {
        let mut run = RunState::new(7, &mut Same(strip())).unwrap();
        run.step(Input::NEUTRAL);
        let mut c = Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        c.log.push(Event::Input {
            delta: c.tick,
            input: Input::NEUTRAL,
        });
        assert_eq!(
            restore(&c, &mut Same(strip())).err(),
            Some("input after the saved race")
        );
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
        let c = Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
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
        assert!(matches!(read("racer-progress 2\n"), Read::Aside));
        let track = strip();
        let mut run = RunState::new(1, &mut Same(track)).unwrap();
        run.step(Input::NEUTRAL);
        let mut c = Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        c.epoch = SIM_EPOCH.wrapping_add(1);
        assert!(
            matches!(read(&c.encode()), Read::Aside),
            "another epoch is kept aside, not resumed"
        );
        let mut text = Checkpoint::capture(&run, 0, None, None, Tier::Full)
            .unwrap()
            .encode();
        text.push_str("extra\n");
        assert!(matches!(read(&text), Read::Aside));
    }

    #[test]
    fn signed_and_non_canonical_numbers_are_not_a_checkpoint() {
        let track = strip();
        let mut run = RunState::new(crate::daily::daily_seed(20_744), &mut Same(track)).unwrap();
        run.step(Input::NEUTRAL);
        let good = Checkpoint::capture(&run, 1, Some(20_744), None, Tier::Full)
            .unwrap()
            .encode();
        assert!(matches!(read(&good), Read::Checkpoint(_)));
        let epoch = format!("epoch {SIM_EPOCH}\n");
        let seed_line = good.lines().find(|l| l.starts_with("seed ")).unwrap();
        let state_line = good.lines().find(|l| l.starts_with("state ")).unwrap();
        let bad_cases = [
            good.replace(&epoch, &format!("epoch +{SIM_EPOCH}\n")),
            good.replace(&epoch, &format!("epoch 0{SIM_EPOCH}\n")),
            good.replace(seed_line, "seed 0x+000000000000001"),
            good.replace(seed_line, "seed 0x"),
            good.replace("attempt 1\n", "attempt +1\n"),
            good.replace("attempt 1\n", "attempt 01\n"),
            good.replace("tick 1\n", "tick +1\n"),
            good.replace("tick 1\n", "tick 01\n"),
            good.replace("daily 20744\n", "daily +20744\n"),
            good.replace("daily 20744\n", "daily 020744\n"),
            good.replace(state_line, "state 0x+000000000000001"),
            good.replace(state_line, "state 0x"),
        ];
        for bad in bad_cases {
            assert_eq!(read(&bad), Read::Aside, "accepted:\n{bad}");
        }
    }

    /// A mid-race checkpoint on the drag strip, `ticks` in, with the input
    /// changing every few ticks so the log is long.
    fn busy_run(ticks: u32) -> RunState {
        let mut run = RunState::new(11, &mut Same(strip())).unwrap();
        for t in 0..ticks {
            let k = t / 7;
            run.step(Input::from_keys(k % 3 == 0, k % 3 == 1, k % 5 == 0, false));
        }
        assert_eq!(run.phase(), RunPhase::Racing);
        run
    }

    #[test]
    fn a_checkpoint_cut_anywhere_is_not_a_checkpoint() {
        let run = busy_run(300);
        let text = Checkpoint::capture(&run, 0, None, None, Tier::Full)
            .unwrap()
            .encode();
        for cut in 0..text.len() {
            assert!(
                !matches!(read(&text[..cut]), Read::Checkpoint(_)),
                "cut at {cut} of {} still reads:\n{}",
                text.len(),
                &text[..cut]
            );
        }
    }

    #[test]
    fn a_complete_legacy_save_does_not_identify_an_edition() {
        let run = busy_run(120);
        let current = Checkpoint::capture(&run, 0, None, None, Tier::Full)
            .unwrap()
            .encode();
        assert!(matches!(read(&current), Read::Checkpoint(_)));
        // The format-2 writer put the editor test flag here. Both values
        // have a complete log and a valid state hash, neither names a tier.
        for flag in ["test no", "test yes"] {
            let legacy = current
                .replace(HEADER, "racer-progress 2")
                .replace("tier full", flag);
            assert_eq!(read(&legacy), Read::Aside);
        }
        for bad in [
            "",
            "tier demo\n",
            "tier full\ntier shareware\n",
            "test no\n",
        ] {
            assert_eq!(read(&current.replace("tier full\n", bad)), Read::Aside);
        }
    }

    #[test]
    fn a_format_1_checkpoint_is_kept_aside() {
        // Format 1 is format 2 without the state line: whole or cut, it
        // cannot be told apart, so it is not resumed.
        let run = busy_run(120);
        let text = Checkpoint::capture(&run, 0, None, None, Tier::Full)
            .unwrap()
            .encode();
        let body = text.split_once('\n').unwrap().1;
        let state = body.rfind("state ").unwrap();
        let old = format!("racer-progress 1\n{}", &body[..state]);
        assert!(old.ends_with('\n'));
        assert!(matches!(read(&old), Read::Aside));
    }

    #[test]
    fn a_checkpoint_that_rebuilds_another_run_is_refused() {
        let run = busy_run(200);
        let mut c = Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        // A log that lost its last input change still parses and still
        // drives to the saved tick, on a different line.
        c.log.pop();
        let Read::Checkpoint(back) = read(&c.encode()) else {
            panic!("did not read back");
        };
        assert!(restore(&back, &mut Same(strip())).is_err());
    }

    /// A generated run's checkpoint cut short, as a torn write or a power
    /// cut before the renamed file's data reached the disk leaves it, is
    /// not resumed as some other race.
    #[test]
    fn a_torn_checkpoint_is_not_resumed_as_another_race() {
        let mut cache = TrackCache::new();
        let mut run = RunState::new(5, &mut cache).unwrap();
        let mut r = 9u64;
        let mut input = Input::NEUTRAL;
        for _ in 0..1500 {
            r = r
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let n = r >> 33;
            if n.is_multiple_of(6) {
                input = Input::from_keys(n % 4 < 2, n % 8 < 4, n.is_multiple_of(5), false);
            }
            run.step(input);
            if run.phase() != RunPhase::Racing {
                break;
            }
        }
        assert_eq!(run.phase(), RunPhase::Racing);
        let text = Checkpoint::capture(&run, 0, None, None, Tier::Full)
            .unwrap()
            .encode();
        // Cut between two tokens of the log: every token left is whole,
        // and the file no longer ends in a newline.
        let cut = text[..text.len() * 2 / 3].rfind(' ').unwrap();
        assert!(
            !matches!(read(&text[..cut]), Read::Checkpoint(_)),
            "a file cut mid-line reads"
        );
        // Cut after each whole line: ends in a newline, but the state line
        // is gone with whatever followed.
        for (at, _) in text
            .match_indices('\n')
            .filter(|(at, _)| at + 1 < text.len())
        {
            assert!(
                !matches!(read(&text[..=at]), Read::Checkpoint(_)),
                "a file cut after line ending at {at} reads"
            );
        }
        // The log cut between two tokens with the rest of the file intact:
        // it parses, and only the state hash can tell the shorter log drives
        // back to another race.
        let log_end = text.rfind("\nstate ").unwrap();
        let spliced = format!("{}{}", &text[..cut], &text[log_end..]);
        let Read::Checkpoint(c) = read(&spliced) else {
            panic!("the spliced file should parse:\n{spliced}");
        };
        assert!(c.log.len() < run.log().len(), "the log lost events");
        let rebuilt = rebuild(&c, &mut cache).expect("the shorter log drives to the tick");
        assert_ne!(
            state_hash(&rebuilt),
            c.state,
            "the shorter log drove to the same race; the test proves nothing"
        );
        assert_eq!(
            restore(&c, &mut cache).err(),
            Some("not the race that was left")
        );
    }
}

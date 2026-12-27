//! The ghost of the player's best run on a track: the store of best races
//! and the second race that drives one back beside the player.
//!
//! A track is its key `(run_seed, index, branch)`: the same key always
//! builds the same track (`run.rs`). When the player finishes a track, the
//! race's own input log, the loadout it was driven with and the finishing
//! tick are a complete record of that drive, because the sim is
//! deterministic (`replay.rs`). [`GhostStore`] keeps the fastest such record
//! per key and [`Mode`]; [`GhostRun`] replays one tick at a time, in
//! lockstep with the player's race, so the game can draw it.
//!
//! A timed race and a free drive of the same road keep separate ghosts: a
//! free drive's best may not finish under the timer, and a faster free
//! drive must not take the place of the timed best. Generated tracks are
//! always timed; a custom layout is timed only if proven (DESIGN §9.6).
//!
//! A ghost is display only. It is its own [`Race`] on the shared track: it
//! never touches the player's race, so the player's run, its log, its
//! replay and every hash are the same with or without one.
//!
//! # File format
//!
//! `ghosts.txt`, plain text, one ghost per line after a header:
//!
//! ```text
//! racer-ghosts 2
//! g <epoch> <run seed, 0x + 16 hex> <index> <branch> <mode> <stacks> <ticks> <log>
//! ```
//!
//! `<mode>` is `timed` or `free` ([`Mode`]). Version 1 files, from before
//! the modes were split, have no `<mode>` and are read as all timed: what
//! nearly every ghost then was. They are written back as version 2.
//! `<stacks>` is the loadout as one digit per upgrade in
//! [`Upgrade::ALL`] order (`01020`: one turbo, two brakes); `<ticks>` the
//! finishing tick; `<log>` the race's input changes in
//! [`encode_log`]'s form (`v1 40:R2D 3:CB`), which never contains a fork.
//! Any line that does not parse is dropped: a damaged file loses the
//! damaged ghosts, never the game. A ghost that parses but does not replay
//! to its recorded finishing tick is rejected when it is raced
//! ([`GhostRun::new`]).
//!
//! Lines are in the order the ghosts were last kept or raced against, the
//! oldest first, and a store holds at most [`CAPACITY`] of them (of every
//! epoch and mode): a new one past that drops the one least recently used.
//! Every run is a new seed, so without a cap the file grew by a line (about
//! 2.5 KB) for each track ever finished, was rewritten whole at every
//! finish, and was read whole into memory at launch. A file from before the
//! cap, in key order, is read oldest-first in that order and cut to the cap.
//!
//! # Another epoch's ghosts
//!
//! A line from another [`crate::SIM_EPOCH`] is not raced as it stands: its
//! log may drive differently now, and a generated key may build another
//! road. It is kept, one per key and mode, and written back under its own
//! epoch, until that key is raced again in that mode. Then
//! [`GhostStore::carry`] drives its log on the track as this build builds
//! it. If that drive finishes, it is this epoch's ghost, at the tick it
//! finishes on now; if it does not, the old line is gone. Either way the
//! ghost shown is a drive this sim makes on this road, so a bump that
//! leaves a road and its physics alone (a custom layout, a timer retune)
//! loses nobody's ghost.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::car::Car;
use crate::input::Input;
use crate::race::{Phase, Race};
use crate::replay::{decode_log, encode_log, replay_race, Event};
use crate::track::Track;
use crate::upgrade::{Loadout, Upgrade, UPGRADES};

/// Version of the ghost file, the header's second token. Version 1 (no
/// mode on a line, every ghost timed) is still read.
pub const GHOST_FILE: u32 = 2;

/// The most ghosts a store keeps, this epoch's and other epochs' together.
/// At about 2.5 KB a line, the file stays near half a megabyte. A track
/// raced again moves to the newest end, so the tracks a player keeps coming
/// back to (today's daily, a course, a seed retried) are the last to go.
pub const CAPACITY: usize = 200;

/// A track's identity: `(run_seed, index, branch)`.
pub type TrackKey = (u64, u32, u8);

/// Whether a ghost was driven against the timer or as a free drive. Each
/// key keeps one ghost per mode, and a race shows and updates only its
/// own mode's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    /// Raced against the track's timer: every generated track, and a
    /// proven layout.
    Timed,
    /// Driven with no timer: an unproven layout.
    Free,
}

impl Mode {
    /// The mode of a race on a track with these allotments: timed if it
    /// has any.
    pub fn of_track(track: &Track) -> Mode {
        if track.allot_ticks().is_empty() {
            Mode::Free
        } else {
            Mode::Timed
        }
    }

    /// Its word in the file.
    pub fn word(self) -> &'static str {
        match self {
            Mode::Timed => "timed",
            Mode::Free => "free",
        }
    }

    fn parse(word: &str) -> Option<Mode> {
        match word {
            "timed" => Some(Mode::Timed),
            "free" => Some(Mode::Free),
            _ => None,
        }
    }
}

/// One finished race, enough to drive it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ghost {
    /// The loadout it was driven with (its [`Loadout::params`] is the car).
    pub loadout: Loadout,
    /// The finishing tick.
    pub ticks: u32,
    /// The race's input changes: [`Race::log`], no fork markers.
    pub log: Vec<Event>,
}

impl Ghost {
    /// The record of `race`, if it finished.
    pub fn of(race: &Race, loadout: Loadout) -> Option<Ghost> {
        (race.phase() == Phase::Finished).then(|| Ghost {
            loadout,
            ticks: race.tick(),
            log: race.log().to_vec(),
        })
    }
}

/// The fastest finish per track and mode, for one sim epoch, and the
/// ghosts other epochs left that have not been carried over yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GhostStore {
    best: BTreeMap<(TrackKey, Mode), Ghost>,
    /// Another epoch's ghost per key and mode, with that epoch: the latest
    /// epoch's, and of one epoch the fastest. Never raced as it stands.
    older: BTreeMap<(TrackKey, Mode), (u32, Ghost)>,
    /// Every key and mode in `best` or `older` (never both), least
    /// recently kept or raced first: the file's line order, and the
    /// eviction order past [`CAPACITY`].
    order: Vec<(TrackKey, Mode)>,
}

/// What [`GhostStore::carry`] did with another epoch's ghost.
#[derive(Clone, Debug)]
pub enum Carry {
    /// No older ghost waits for this key and mode, or this epoch already
    /// has one there.
    Nothing,
    /// The old log, driven now, finished: its race, which is now this
    /// epoch's ghost there.
    Kept(Box<Race>),
    /// The old log does not finish this track now. Its line is gone.
    Dropped,
}

impl GhostStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The best on track `key` in `mode`.
    pub fn get(&self, key: TrackKey, mode: Mode) -> Option<&Ghost> {
        self.best.get(&(key, mode))
    }

    /// How many ghosts this epoch has (a track can have one per mode).
    pub fn len(&self) -> usize {
        self.best.len()
    }

    /// Whether this epoch has no ghost.
    pub fn is_empty(&self) -> bool {
        self.best.is_empty()
    }

    /// How many other epochs' ghosts wait to be carried.
    pub fn older_len(&self) -> usize {
        self.older.len()
    }

    /// Keep `g` for `key` in `mode` if it is the first finish there in that
    /// mode or faster than the one kept. Returns whether it was kept. A tie
    /// keeps the older one. The other mode's ghost is never touched. A
    /// ghost kept here retires another epoch's for the same key and mode.
    pub fn offer(&mut self, key: TrackKey, mode: Mode, g: Ghost) -> bool {
        match self.best.get(&(key, mode)) {
            Some(old) if old.ticks <= g.ticks => false,
            _ => {
                self.best.insert((key, mode), g);
                self.older.remove(&(key, mode));
                self.touch(key, mode);
                true
            }
        }
    }

    /// Mark the ghost for `key` in `mode`, of any epoch, as just used: the
    /// game calls it when a race starts against it, so the store keeps it
    /// past ghosts of tracks not raced since. Nothing if there is none.
    /// The new order is written with the next save.
    pub fn touch(&mut self, key: TrackKey, mode: Mode) {
        if !self.best.contains_key(&(key, mode)) && !self.older.contains_key(&(key, mode)) {
            return;
        }
        self.order.retain(|&k| k != (key, mode));
        self.order.push((key, mode));
        while self.order.len() > CAPACITY {
            let gone = self.order.remove(0);
            self.best.remove(&gone);
            self.older.remove(&gone);
        }
    }

    /// Bring another epoch's ghost for `key` in `mode` into this one, if
    /// one waits and this epoch has none there: drive its log on `track`
    /// with its loadout, as this build steps the car, and keep the race if
    /// it finishes. The finishing tick is the one it reaches now, not the
    /// one it was stored with. Either way the old line goes, so a key is
    /// carried at most once. [`Carry::Kept`] and [`Carry::Dropped`] mean
    /// the store changed and should be written.
    pub fn carry(&mut self, key: TrackKey, mode: Mode, track: &Arc<Track>) -> Carry {
        if self.best.contains_key(&(key, mode)) {
            return Carry::Nothing;
        }
        let Some((_, old)) = self.older.remove(&(key, mode)) else {
            return Carry::Nothing;
        };
        let race = drive_log(track.clone(), old.loadout, &old.log);
        match Ghost::of(&race, old.loadout) {
            Some(g) => {
                self.best.insert((key, mode), g);
                self.touch(key, mode);
                Carry::Kept(Box::new(race))
            }
            None => {
                self.order.retain(|&k| k != (key, mode));
                Carry::Dropped
            }
        }
    }

    /// Keep `g`, read under `epoch`, as an older ghost unless one from a
    /// later epoch, or a faster one from the same epoch, is kept already.
    fn offer_older(&mut self, epoch: u32, key: TrackKey, mode: Mode, g: Ghost) {
        match self.older.get(&(key, mode)) {
            Some((e, old)) if *e > epoch || (*e == epoch && old.ticks <= g.ticks) => {}
            _ => {
                self.older.insert((key, mode), (epoch, g));
                self.touch(key, mode);
            }
        }
    }

    /// The text form (module docs): each ghost of this epoch under `epoch`
    /// and each older ghost under its own, least recently used first, so
    /// the same store always writes the same bytes and reads back in the
    /// same order.
    pub fn encode(&self, epoch: u32) -> String {
        let mut out = format!("racer-ghosts {GHOST_FILE}\n");
        for &(key, mode) in &self.order {
            if let Some(g) = self.best.get(&(key, mode)) {
                push_line(&mut out, epoch, key, mode, g);
            } else if let Some((e, g)) = self.older.get(&(key, mode)) {
                push_line(&mut out, *e, key, mode, g);
            }
        }
        out
    }

    /// Read [`GhostStore::encode`]'s text, or a version 1 file's (every
    /// ghost timed). Ghosts recorded under `epoch` are raced; another
    /// epoch's wait for [`GhostStore::carry`]. Lenient: a wrong header
    /// gives an empty store, a bad line is skipped, and of two lines for
    /// one key and mode the faster is kept.
    pub fn decode(text: &str, epoch: u32) -> GhostStore {
        let mut store = GhostStore::new();
        let mut lines = text.lines();
        let Some(version) = lines.next().and_then(version) else {
            return store;
        };
        for line in lines {
            if let Some((e, key, mode, g)) = decode_line(line, version) {
                store.take(epoch, e, key, mode, g);
            }
        }
        store
    }

    /// File a line read under `e` into a store for `epoch`.
    fn take(&mut self, epoch: u32, e: u32, key: TrackKey, mode: Mode, g: Ghost) {
        if e == epoch {
            self.offer(key, mode, g);
        } else if !self.best.contains_key(&(key, mode)) {
            self.offer_older(e, key, mode, g);
        }
    }

    /// Tell a readable store from a file whose bytes should be kept.
    ///
    /// [`decode`] is lenient and returns an empty store for a bad header, so
    /// a caller that only uses it cannot tell damage from "no ghosts yet".
    /// A file that is only another epoch's ghosts is [`GhostText::Clean`]:
    /// nothing to race yet, and every line waiting to be carried. A bad
    /// line beside a good one, of any epoch, is [`GhostText::Recovered`]:
    /// keep the original, then write the ghosts that did parse.
    pub fn classify(text: &str, epoch: u32) -> GhostText {
        if text.trim().is_empty() {
            return GhostText::Clean(GhostStore::new());
        }
        let mut lines = text.lines();
        let Some(version) = lines.next().and_then(version) else {
            return GhostText::Damaged;
        };
        let mut store = GhostStore::new();
        let mut bad = 0u32;
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            match decode_line(line, version) {
                Some((e, key, mode, g)) => store.take(epoch, e, key, mode, g),
                None => bad += 1,
            }
        }
        if bad == 0 {
            GhostText::Clean(store)
        } else if store.is_empty() && store.older.is_empty() {
            GhostText::Damaged
        } else {
            GhostText::Recovered(store)
        }
    }
}

/// One ghost's line of the file, under `epoch`.
fn push_line(out: &mut String, epoch: u32, key: TrackKey, mode: Mode, g: &Ghost) {
    let (seed, index, branch) = key;
    let stacks: String = Upgrade::ALL
        .iter()
        .map(|&u| char::from(b'0' + g.loadout.stacks(u).min(9)))
        .collect();
    out.push_str(&format!(
        "g {epoch} {seed:#018x} {index} {branch} {} {stacks} {} {}\n",
        mode.word(),
        g.ticks,
        encode_log(&g.log)
    ));
}

/// Drive `log` on `track` with `loadout` the way [`GhostRun`] steps it,
/// then on with its last input until the race ends. Unlike
/// [`replay_race`], an input change left over after the end is not an
/// error: a log recorded under another epoch may finish sooner now. The
/// race's own log is what was applied, so it replays exactly.
fn drive_log(track: Arc<Track>, loadout: Loadout, log: &[Event]) -> Race {
    let mut race = Race::new(track, loadout.params());
    let mut input = Input::NEUTRAL;
    for e in log {
        let Event::Input { delta, input: next } = *e else {
            break;
        };
        for _ in 0..delta {
            if race.phase() != Phase::Racing {
                break;
            }
            race.step(input);
        }
        if race.phase() != Phase::Racing {
            break;
        }
        input = next;
    }
    while race.phase() == Phase::Racing {
        race.step(input);
    }
    race
}

/// How [`GhostStore::classify`] read a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhostText {
    /// Every line was empty or a ghost kept (this epoch's, or another's
    /// waiting to be carried).
    Clean(GhostStore),
    /// At least one ghost kept, and at least one line rejected.
    Recovered(GhostStore),
    /// Nothing kept, and the file was not a well-formed empty store.
    Damaged,
}

/// The file version a header line names, if it is one this build reads:
/// 1 (no modes) or [`GHOST_FILE`].
fn version(header: &str) -> Option<u32> {
    match header.trim_end() {
        "racer-ghosts 1" => Some(1),
        h if h == format!("racer-ghosts {GHOST_FILE}") => Some(GHOST_FILE),
        _ => None,
    }
}

fn parse_seed(s: &str) -> Option<u64> {
    (s.len() == 18)
        .then(|| crate::replay::parse_hex_u64(s))
        .flatten()
}

/// One `g` line of a file of `version`: its epoch, key, mode and ghost. A
/// version 1 line has no mode and is timed.
fn decode_line(line: &str, version: u32) -> Option<(u32, TrackKey, Mode, Ghost)> {
    let mut t = line.split_whitespace();
    if t.next()? != "g" {
        return None;
    }
    let epoch = crate::replay::canonical(t.next()?)?;
    let seed = parse_seed(t.next()?)?;
    let index = crate::replay::canonical(t.next()?)?;
    let branch: u8 = crate::replay::canonical(t.next()?)?;
    let mode = if version == 1 {
        Mode::Timed
    } else {
        Mode::parse(t.next()?)?
    };
    let stacks = t.next()?;
    if branch > 1 || stacks.len() != UPGRADES {
        return None;
    }
    let mut loadout = Loadout::BASE;
    for (u, d) in Upgrade::ALL.iter().zip(stacks.bytes()) {
        if !d.is_ascii_digit() {
            return None;
        }
        for _ in 0..d - b'0' {
            loadout = loadout.with(*u);
        }
    }
    let ticks = crate::replay::canonical(t.next()?)?;
    let rest: Vec<&str> = t.collect();
    let log = decode_log(&rest.join(" ")).ok()?;
    if log.iter().any(|e| matches!(e, Event::Fork { .. })) {
        return None;
    }
    Some((
        epoch,
        (seed, index, branch),
        mode,
        Ghost {
            loadout,
            ticks,
            log,
        },
    ))
}

/// A ghost being driven, one tick per player tick.
///
/// Stepping applies the log exactly as `replay::feed` does: an event's
/// input takes effect after `delta` ticks of the input before it, and the
/// last input holds to the end. So the ghost's race is, tick for tick, the
/// race that was recorded.
#[derive(Clone, Debug)]
pub struct GhostRun {
    race: Race,
    log: Vec<Event>,
    /// The next event to apply.
    next: usize,
    /// Ticks to run before `log[next]` applies.
    wait: u32,
    input: Input,
    /// The tick each gate was crossed on, from a full replay up front: the
    /// player can reach a gate before the ghost does.
    splits: Vec<u32>,
    ticks: u32,
}

impl GhostRun {
    /// Ready `g` to race on `track`. Replays it once in full first and
    /// returns `None` unless it finishes on exactly its recorded tick: a
    /// damaged or foreign record is never shown.
    pub fn new(track: Arc<Track>, g: &Ghost) -> Option<GhostRun> {
        let params = g.loadout.params();
        let (done, used) = replay_race(track.clone(), params, &g.log).ok()?;
        if used != g.log.len() || done.phase() != Phase::Finished || done.tick() != g.ticks {
            return None;
        }
        let wait = delta(&g.log, 0);
        Some(GhostRun {
            race: Race::new(track, params),
            log: g.log.clone(),
            next: 0,
            wait,
            input: Input::NEUTRAL,
            splits: done.splits().to_vec(),
            ticks: g.ticks,
        })
    }

    /// One tick. Does nothing once the ghost has finished.
    pub fn step(&mut self) {
        if !self.racing() {
            return;
        }
        while self.next < self.log.len() && self.wait == 0 {
            if let Event::Input { input, .. } = self.log[self.next] {
                self.input = input;
            }
            self.next += 1;
            self.wait = delta(&self.log, self.next);
        }
        self.race.step(self.input);
        self.wait = self.wait.saturating_sub(1);
    }

    /// Whether the ghost is still driving (and so drawn).
    pub fn racing(&self) -> bool {
        self.race.phase() == Phase::Racing
    }

    /// The ghost's car.
    pub fn car(&self) -> &Car {
        self.race.car()
    }

    /// The input it holds this tick, for its lean.
    pub fn input(&self) -> Input {
        self.race.input()
    }

    /// The ghost's race.
    pub fn race(&self) -> &Race {
        &self.race
    }

    /// The tick the ghost crosses gate `k` on.
    pub fn split(&self, k: usize) -> Option<u32> {
        self.splits.get(k).copied()
    }

    /// The finishing tick it was recorded with.
    pub fn best_ticks(&self) -> u32 {
        self.ticks
    }
}

/// `log[i]`'s delta, or "never" past the end.
fn delta(log: &[Event], i: usize) -> u32 {
    match log.get(i) {
        Some(Event::Input { delta, .. }) => *delta,
        _ => u32::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::Hasher;
    use crate::track::fixtures;

    /// Weave and brake across the sweep and hairpin until it is finished.
    fn drive(track: &Arc<Track>, loadout: Loadout, salt: u32) -> Race {
        let mut race = Race::new(track.clone(), loadout.params());
        let mut n = 0u32;
        while race.phase() == Phase::Racing {
            n += 1;
            let x = race.car().x;
            let aim = if x > 0.5 {
                -1
            } else if x < -0.5 {
                1
            } else {
                ((n + salt) / 41 % 3) as i8 - 1
            };
            race.step(Input::new(aim, (n + salt) % 211 < 9, n % 400 < 30));
        }
        race
    }

    fn sample() -> (TrackKey, Ghost, Arc<Track>) {
        let track = Arc::new(fixtures::sweep_and_hairpin());
        let loadout = Loadout::BASE.with(Upgrade::Turbo).with(Upgrade::Brakes);
        let race = drive(&track, loadout, 0);
        let g = Ghost::of(&race, loadout).expect("the fixture is finished");
        ((0xDEAD_BEEF, 2, 1), g, track)
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn the_store_round_trips_through_its_text() {
        let (key, g, _) = sample();
        let mut s = GhostStore::new();
        assert!(s.offer(key, Mode::Timed, g.clone()));
        assert!(s.offer(
            (7, 0, 0),
            Mode::Free,
            Ghost {
                loadout: Loadout::BASE,
                ticks: 900,
                log: vec![],
            }
        ));
        let text = s.encode(3);
        // Oldest first: the order they were kept in, not key order.
        assert!(
            text.starts_with("racer-ghosts 2\ng 3 0x00000000deadbeef 2 1 timed 01010 "),
            "{text}"
        );
        assert!(text.ends_with("\ng 3 0x0000000000000007 0 0 free 00000 900 v1\n"));
        assert_eq!(GhostStore::decode(&text, 3), s);
        assert_eq!(GhostStore::decode(&text, 3).encode(3), text);
    }

    /// A ghost with nothing in its log, finishing at `ticks`.
    fn bare(ticks: u32) -> Ghost {
        Ghost {
            loadout: Loadout::BASE,
            ticks,
            log: vec![],
        }
    }

    #[test]
    fn the_store_keeps_the_most_recently_used_ghosts_up_to_its_capacity() {
        let mut s = GhostStore::new();
        let n = CAPACITY as u64 + 50;
        for seed in 0..n {
            assert!(s.offer((seed, 0, 0), Mode::Timed, bare(900)));
            if seed == 3 {
                // Seed 1 is raced again: now newer than seed 3.
                s.touch((1, 0, 0), Mode::Timed);
            }
            // Seed 2 is beaten every time a track is finished: always new.
            if seed > 2 {
                let t = 900 - seed as u32;
                assert!(s.offer((2, 0, 0), Mode::Timed, bare(t)));
            }
            assert!(s.len() <= CAPACITY);
        }
        assert_eq!(s.len(), CAPACITY);
        assert!(s.get((2, 0, 0), Mode::Timed).is_some(), "kept on improving");
        assert!(s.get((n - 1, 0, 0), Mode::Timed).is_some(), "the newest");
        assert!(s.get((0, 0, 0), Mode::Timed).is_none(), "the oldest went");
        assert!(s.get((1, 0, 0), Mode::Timed).is_none(), "raced, then left");
        // The first CAPACITY - 1 seeds after 2's, and 2.
        let first_kept = n - (CAPACITY as u64 - 1);
        assert!(s.get((first_kept - 1, 0, 0), Mode::Timed).is_none());
        assert!(s.get((first_kept, 0, 0), Mode::Timed).is_some());
        // Touching a ghost that is not there changes nothing.
        let before = s.clone();
        s.touch((u64::MAX, 9, 9), Mode::Free);
        assert_eq!(s, before);
        // The order survives the file, so the next eviction is the same.
        let text = s.encode(3);
        assert_eq!(text.lines().count(), CAPACITY + 1);
        let mut read = GhostStore::decode(&text, 3);
        assert_eq!(read, s);
        read.touch((first_kept, 0, 0), Mode::Timed);
        assert!(read.offer((n, 0, 0), Mode::Timed, bare(900)));
        assert!(
            read.get((first_kept, 0, 0), Mode::Timed).is_some(),
            "touched"
        );
        assert!(read.get((first_kept + 1, 0, 0), Mode::Timed).is_none());
    }

    #[test]
    fn a_file_past_the_capacity_is_read_down_to_it_with_other_epochs_counted() {
        // An older build wrote every ghost it ever kept, in key order.
        let mut big = String::from("racer-ghosts 2\n");
        for seed in 0..(CAPACITY as u64 * 3) {
            let epoch = if seed % 2 == 0 { 3 } else { 2 };
            push_line(&mut big, epoch, (seed, 0, 0), Mode::Timed, &bare(900));
        }
        let read = GhostStore::decode(&big, 3);
        assert_eq!(read.len() + read.older_len(), CAPACITY);
        assert!(matches!(
            GhostStore::classify(&big, 3),
            GhostText::Clean(c) if c == read
        ));
        // The last lines of the file are the ones kept.
        let last = CAPACITY as u64 * 3 - 1;
        assert!(read
            .encode(3)
            .ends_with(&format!("g 2 {last:#018x} 0 0 timed 00000 900 v1\n")));
        assert_eq!(read.encode(3).lines().count(), CAPACITY + 1);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn other_epochs_bad_lines_and_bad_headers_are_ignored() {
        let (key, g, _) = sample();
        let mut s = GhostStore::new();
        s.offer(key, Mode::Timed, g);
        let good = s.encode(1);
        assert!(GhostStore::decode(&good, 2).is_empty(), "another epoch");
        assert!(
            GhostStore::decode(&good.replacen("racer-ghosts 2", "racer-ghosts 9", 1), 1).is_empty()
        );
        assert!(GhostStore::decode("", 1).is_empty());
        let junk = [
            "",
            "g",
            "garbage line",
            "g 1 0x1 0 0 timed 00000 10",           // no log
            "g 1 12 0 0 timed 00000 10 v1",         // seed not hex
            "g 1 0x1 0 2 timed 00000 10 v1",        // no third road
            "g 1 0x1 0 0 timed 0000 10 v1",         // short loadout
            "g 1 0x1 0 0 timed 0a000 10 v1",        // not a digit
            "g 1 0x1 0 0 timed 00000 10 v1 3:C >1", // a fork in a race log
            "g 1 0x1 0 0 timed 00000 10 v1 05:C",   // non-canonical log
            "g 1 0x1 0 0 timed 00000 -4 v1",        // negative ticks
            "g 1 0x1 0 0 00000 10 v1",              // no mode (version 1's line)
            "g 1 0x1 0 0 fast 00000 10 v1",         // no such mode
        ];
        let mut text = good.clone();
        for j in junk {
            text.push_str(j);
            text.push('\n');
        }
        // A truncated last line too.
        text.push_str(&good.lines().nth(1).unwrap()[..20]);
        assert_eq!(GhostStore::decode(&text, 1), s);
        assert!(matches!(
            GhostStore::classify(&good, 1),
            GhostText::Clean(_)
        ));
        assert!(matches!(
            GhostStore::classify("not ghosts\n", 1),
            GhostText::Damaged
        ));
        assert!(matches!(
            GhostStore::classify(&good, 2),
            GhostText::Clean(s) if s.is_empty()
        ));
        assert!(matches!(
            GhostStore::classify(&text, 1),
            GhostText::Recovered(_)
        ));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_timed_race_and_a_free_drive_keep_their_own_ghosts() {
        let (key, g, _) = sample();
        let mut s = GhostStore::new();
        assert!(s.offer(key, Mode::Timed, g.clone()));
        // A faster free drive of the same road is the free drive's best,
        // and the timed best stays.
        let faster = Ghost {
            ticks: g.ticks - 100,
            ..g.clone()
        };
        assert!(s.offer(key, Mode::Free, faster.clone()));
        assert_eq!(s.get(key, Mode::Timed), Some(&g));
        assert_eq!(s.get(key, Mode::Free), Some(&faster));
        assert_eq!(s.len(), 2);
        // A slower timed finish is still not kept, whatever the free best.
        let slower = Ghost {
            ticks: g.ticks + 1,
            ..g.clone()
        };
        assert!(!s.offer(key, Mode::Timed, slower.clone()));
        // A free drive slower than the timed best is still its own first.
        let mut t = GhostStore::new();
        t.offer(key, Mode::Timed, g.clone());
        assert!(t.offer(key, Mode::Free, slower.clone()));
        assert_eq!(t.get(key, Mode::Free), Some(&slower));
        // Both round-trip through the file, each under its own mode.
        let text = s.encode(crate::SIM_EPOCH);
        assert_eq!(text.lines().filter(|l| l.contains(" timed ")).count(), 1);
        assert_eq!(text.lines().filter(|l| l.contains(" free ")).count(), 1);
        assert_eq!(GhostStore::decode(&text, crate::SIM_EPOCH), s);
        assert!(matches!(
            GhostStore::classify(&text, crate::SIM_EPOCH),
            GhostText::Clean(c) if c == s
        ));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_version_1_file_reads_as_timed_ghosts_and_is_written_back_as_version_2() {
        let (key, g, _) = sample();
        let mut timed = GhostStore::new();
        timed.offer(key, Mode::Timed, g.clone());
        timed.offer(
            (7, 0, 0),
            Mode::Timed,
            Ghost {
                ticks: 900,
                log: vec![],
                ..g.clone()
            },
        );
        // The same ghosts as a version 1 file wrote them: no mode.
        let v1 = timed
            .encode(4)
            .replacen("racer-ghosts 2", "racer-ghosts 1", 1)
            .replace(" timed ", " ");
        assert!(v1.starts_with("racer-ghosts 1\ng 4 "), "{v1}");
        assert!(
            v1.ends_with("\ng 4 0x0000000000000007 0 0 01010 900 v1\n"),
            "{v1}"
        );
        let read = GhostStore::decode(&v1, 4);
        assert_eq!(read, timed, "every version 1 ghost is timed");
        assert_eq!(read.get(key, Mode::Free), None);
        assert!(matches!(GhostStore::classify(&v1, 4), GhostText::Clean(c) if c == timed));
        // Written back, it records the mode.
        let v2 = read.encode(4);
        assert!(v2.starts_with("racer-ghosts 2\n"));
        assert_eq!(GhostStore::decode(&v2, 4), timed);
        // A file that records the mode keeps it: a free ghost stays free.
        let mut free = GhostStore::new();
        free.offer(key, Mode::Free, g.clone());
        assert_eq!(
            GhostStore::decode(&free.encode(4), 4).get(key, Mode::Free),
            Some(&g)
        );
        assert_eq!(
            GhostStore::decode(&free.encode(4), 4).get(key, Mode::Timed),
            None
        );
        // A version 1 line with a mode word, or a version 2 line without
        // one, is damaged, not guessed at.
        let mixed = format!("{v1}{}", free.encode(4).lines().nth(1).unwrap());
        assert!(matches!(GhostStore::classify(&mixed, 4), GhostText::Recovered(c) if c == timed));
        let bare = format!(
            "{}\n",
            v1.replacen("racer-ghosts 1", "racer-ghosts 2", 1)
                .trim_end()
        );
        assert!(matches!(GhostStore::classify(&bare, 4), GhostText::Damaged));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn only_a_faster_finish_replaces_the_best() {
        let (key, g, _) = sample();
        let mut s = GhostStore::new();
        assert!(s.offer(key, Mode::Timed, g.clone()));
        let slower = Ghost {
            ticks: g.ticks + 1,
            ..g.clone()
        };
        assert!(!s.offer(key, Mode::Timed, slower));
        assert!(
            !s.offer(key, Mode::Timed, g.clone()),
            "a tie keeps the old one"
        );
        let faster = Ghost {
            ticks: g.ticks - 1,
            ..g.clone()
        };
        assert!(s.offer(key, Mode::Timed, faster));
        assert_eq!(s.get(key, Mode::Timed).unwrap().ticks, g.ticks - 1);
        assert_eq!(s.len(), 1);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_ghost_drives_exactly_the_stored_race() {
        let (_, g, track) = sample();
        let (want, _) = replay_race(track.clone(), g.loadout.params(), &g.log).unwrap();
        let mut ghost = GhostRun::new(track, &g).expect("it replays");
        let mut ticks = 0;
        while ghost.racing() {
            ghost.step();
            ticks += 1;
        }
        assert_eq!(ticks, g.ticks);
        assert_eq!(ghost.race().tick(), g.ticks, "finishes on its stored time");
        assert_eq!(ghost.race().log(), &g.log[..], "and logs what was stored");
        let (mut a, mut b) = (Hasher::new(), Hasher::new());
        want.hash_into(&mut a);
        ghost.race().hash_into(&mut b);
        assert_eq!(a.finish(), b.finish());
        assert_eq!(ghost.split(1), Some(g.ticks));
        // Finished: further steps change nothing.
        ghost.step();
        assert_eq!(ghost.race().tick(), g.ticks);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives whole tracks; Miri cannot finish those laps in CI"
    )]
    fn a_ghost_of_a_generated_track_finishes_on_its_stored_tick() {
        use crate::bot::human::{HumanBot, HumanPlan};
        use crate::bot::Driver;
        use crate::run::{Generate, Tracks};
        let track = Generate.track(11, 0, 0).expect("seed 11 proves");
        let loadout = Loadout::BASE;
        let mut race = Race::new(track.clone(), loadout.params());
        let mut bot = HumanBot::new(HumanPlan::new(&track, race.params()), 3);
        while race.phase() == Phase::Racing {
            let input = bot.input(&race);
            race.step(input);
        }
        let g = Ghost::of(&race, loadout).expect("the human bot finishes track 1");
        let mut store = GhostStore::new();
        store.offer((11, 0, 0), Mode::Timed, g);
        let back = GhostStore::decode(&store.encode(crate::SIM_EPOCH), crate::SIM_EPOCH);
        let g = back.get((11, 0, 0), Mode::Timed).unwrap();
        let mut ghost = GhostRun::new(track, g).expect("it replays");
        while ghost.racing() {
            ghost.step();
        }
        assert_eq!(ghost.race().tick(), race.tick());
        assert_eq!(ghost.race().splits(), race.splits());
    }

    #[test]
    fn a_refused_track_is_not_driven_as_a_ghost() {
        use crate::run::{Generate, Tracks};
        let _hook = crate::solver::fail_the_floor();
        assert!(
            Generate.track(11, 0, 0).is_err(),
            "no track, so no ghost race"
        );
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_record_that_does_not_replay_to_its_time_is_refused() {
        let (_, g, track) = sample();
        let wrong = Ghost {
            ticks: g.ticks + 3,
            ..g.clone()
        };
        assert!(GhostRun::new(track.clone(), &wrong).is_none());
        let other_car = Ghost {
            loadout: Loadout::BASE,
            ..g.clone()
        };
        assert!(GhostRun::new(track.clone(), &other_car).is_none());
        let unfinished = Ghost {
            log: vec![Event::Input {
                delta: 0,
                input: Input::new(0, true, false),
            }],
            ticks: 100,
            ..g
        };
        let mut timed = (*track).clone();
        timed.set_allotments(vec![60, 60]);
        assert!(GhostRun::new(Arc::new(timed), &unfinished).is_none());
    }
    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_stored_ghost_with_a_huge_wait_after_its_finish_is_refused_at_once() {
        // One more input change, as far after the finish as a line of
        // ghosts.txt can say: a record that parses, and that must be
        // refused without counting four thousand million ticks out first.
        let (key, g, track) = sample();
        let mut store = GhostStore::new();
        store.offer(key, Mode::Timed, g);
        let text = store.encode(crate::SIM_EPOCH);
        let text = format!("{} {}:C\n", text.trim_end(), u32::MAX);
        let read = GhostStore::decode(&text, crate::SIM_EPOCH);
        let damaged = read.get(key, Mode::Timed).expect("it parses");
        assert_eq!(damaged.log.last().map(|e| delta(&[*e], 0)), Some(u32::MAX));
        assert!(GhostRun::new(track, damaged).is_none());
    }
    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn another_epochs_ghost_waits_and_is_written_back_under_its_own_epoch() {
        let (key, g, _) = sample();
        let mut old = GhostStore::new();
        old.offer(key, Mode::Timed, g.clone());
        old.offer((7, 0, 0), Mode::Free, g.clone());
        let text = old.encode(1);
        let read = GhostStore::decode(&text, 2);
        assert!(read.is_empty(), "nothing to race as it stands");
        assert_eq!(read.get(key, Mode::Timed), None);
        assert_eq!(read.older_len(), 2);
        assert_eq!(read.encode(2), text, "kept byte for byte");
        assert!(matches!(
            GhostStore::classify(&text, 2),
            GhostText::Clean(c) if c == read
        ));
        // A bad line beside them is a recovery, not damage.
        assert!(matches!(
            GhostStore::classify(&format!("{text}garbage\n"), 2),
            GhostText::Recovered(c) if c == read
        ));
        // A finish in this epoch retires the old line for its key and mode
        // only.
        let mut read = read;
        assert!(read.offer(key, Mode::Timed, g.clone()));
        assert_eq!(read.older_len(), 1);
        let now = read.encode(2);
        assert!(
            now.contains(&format!("g 2 {:#018x} 2 1 timed ", key.0)),
            "{now}"
        );
        assert!(now.contains("g 1 0x0000000000000007 0 0 free "), "{now}");
        assert!(!now.contains(&format!("g 1 {:#018x}", key.0)), "{now}");
        // Of two epochs' lines for one key, the later epoch's waits, and a
        // line of this epoch wins over both whatever the order.
        let slower = Ghost {
            ticks: g.ticks + 9,
            ..g.clone()
        };
        let mut e3 = GhostStore::new();
        e3.offer(key, Mode::Timed, slower.clone());
        let both = format!(
            "{}{}\n",
            e3.encode(3),
            // `key`'s line: it was kept first.
            old.encode(1).lines().nth(1).unwrap()
        );
        let read = GhostStore::decode(&both, 4);
        assert_eq!(read.older_len(), 1);
        assert!(read.encode(4).contains(&format!("g 3 {:#018x}", key.0)));
        let mut now = GhostStore::new();
        now.offer(key, Mode::Timed, slower);
        let three = format!("{}{}\n", both, now.encode(4).lines().nth(1).unwrap());
        let read = GhostStore::decode(&three, 4);
        assert_eq!((read.len(), read.older_len()), (1, 0));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_carried_ghost_is_raced_at_the_tick_it_finishes_on_now() {
        let (key, g, track) = sample();
        // Recorded under another epoch, finishing at another tick: the
        // physics moved, the road did not.
        let then = Ghost {
            ticks: g.ticks + 50,
            ..g.clone()
        };
        let mut old = GhostStore::new();
        old.offer(key, Mode::Timed, then.clone());
        let mut store = GhostStore::decode(&old.encode(crate::SIM_EPOCH + 1), crate::SIM_EPOCH);
        assert!(
            GhostRun::new(track.clone(), &then).is_none(),
            "not as stored"
        );
        assert!(matches!(
            store.carry(key, Mode::Free, &track),
            Carry::Nothing
        ));
        let Carry::Kept(race) = store.carry(key, Mode::Timed, &track) else {
            panic!("the drive still finishes");
        };
        assert_eq!(race.tick(), g.ticks);
        assert_eq!(store.get(key, Mode::Timed), Some(&g));
        assert_eq!(store.older_len(), 0);
        assert!(GhostRun::new(track.clone(), &g).is_some());
        assert!(matches!(
            store.carry(key, Mode::Timed, &track),
            Carry::Nothing
        ));
        let text = store.encode(crate::SIM_EPOCH);
        assert_eq!(text, {
            let mut s = GhostStore::new();
            s.offer(key, Mode::Timed, g.clone());
            s.encode(crate::SIM_EPOCH)
        });
        // A log that runs on past the finish (it finished sooner now) is
        // carried, trimmed to what was driven.
        let mut long = g.log.clone();
        long.push(Event::Input {
            delta: u32::MAX,
            input: Input::new(1, false, false),
        });
        let then = Ghost {
            log: long,
            ..g.clone()
        };
        let mut store = GhostStore::new();
        store.offer_older(1, key, Mode::Timed, then);
        assert!(matches!(
            store.carry(key, Mode::Timed, &track),
            Carry::Kept(_)
        ));
        assert_eq!(store.get(key, Mode::Timed), Some(&g));
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "drives the sweep fixture to the finish; Miri cannot finish that lap in CI"
    )]
    fn a_ghost_that_does_not_finish_now_is_dropped() {
        let (key, g, track) = sample();
        let mut tight = (*track).clone();
        tight.set_allotments(vec![60, 60]);
        let tight = Arc::new(tight);
        let mut store = GhostStore::new();
        store.offer_older(1, key, Mode::Timed, g);
        assert!(matches!(
            store.carry(key, Mode::Timed, &tight),
            Carry::Dropped
        ));
        assert!(store.is_empty());
        assert_eq!(store.older_len(), 0);
        assert_eq!(store.encode(2), "racer-ghosts 2\n");
    }

    #[test]
    fn signed_and_non_canonical_fields_are_damaged() {
        let epoch = crate::SIM_EPOCH;
        for line in [
            format!("g +{epoch} 0x0000000000000001 0 0 timed 00000 900 v1"),
            format!("g 0{epoch} 0x0000000000000001 0 0 timed 00000 900 v1"),
            format!("g {epoch} 0x+000000000000001 0 0 timed 00000 900 v1"),
            format!("g {epoch} 0x1 0 0 timed 00000 900 v1"),
            format!("g {epoch} 0x0000000000000001 +0 0 timed 00000 900 v1"),
            format!("g {epoch} 0x0000000000000001 00 0 timed 00000 900 v1"),
            format!("g {epoch} 0x0000000000000001 0 +0 timed 00000 900 v1"),
            format!("g {epoch} 0x0000000000000001 0 00 timed 00000 900 v1"),
            format!("g {epoch} 0x0000000000000001 0 0 timed 00000 +900 v1"),
            format!("g {epoch} 0x0000000000000001 0 0 timed 00000 0900 v1"),
        ] {
            let text = format!("racer-ghosts {GHOST_FILE}\n{line}\n");
            assert_eq!(
                GhostStore::classify(&text, epoch),
                GhostText::Damaged,
                "accepted: {line}"
            );
            assert!(
                GhostStore::decode(&text, epoch).is_empty(),
                "decoded: {line}"
            );
        }
    }
}

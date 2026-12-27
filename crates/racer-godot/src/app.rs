//! The game itself, with no engine in it (Salt Line's core/adapter split).
//!
//! [`Game`] owns the mode, the run, the track builder, touch and the frame
//! clock. It is stepped by [`Game::tick`] with a frame's [`Intents`] and
//! answers with the [`Effect`]s the engine must carry out. It reads no
//! clock, file or device: the frame's length, the window and the entropy
//! for a new seed come in as arguments.
//!
//! ```text
//!  Intents ──► Game::tick ──► Vec<Effect> ──► game.rs carries them out
//!                  │
//!                  ▼
//!            &Game ──► screens::frame ──► Canvas + Vec<Button>
//!                                            │          │
//!                                   texture upload   set_buttons: next
//!                                                    frame's touches
//! ```
//!
//! The run is the sim's [`RunState`], stepped at 120 Hz from a frame-time
//! accumulator with the frame's input held for every tick in it. Modes:
//!
//! ```text
//! Title ─start─► Building ─track 1 built─► Racing ─finish─► Fork ─pick─► Racing ...
//!   ▲                                        │ time up / track 5              │
//!   └──────────────── Results ◄──────────────┘◄────────────────────────────────┘
//! ```
//!
//! RESUME waits in Building as well. The roads the checkpoint drove are
//! asked of the builder — the track store on disk, then the solver, on the
//! worker threads — and the title shows BUILDING TRACK until they are in
//! hand. The frame that accepts the tap does not prove.
//!
//! Racing pauses on focus loss and on the back gesture; DEMO lets the sim's
//! human-like bot drive and pick forks, and any input ends it.
//!
//! The ghost of the player's best (`racer_sim::ghost`) is decided here too:
//! a finished track's race is offered to the [`GhostStore`] (kept as
//! `ghosts.txt` by the adapter through [`Effect::SaveGhosts`]), and a race on
//! a track with a stored best drives a [`GhostRun`] one tick per player
//! tick. It only ever reads the player's race, never steps or changes it.
//! Stars ([`stars`]) are the same kind of record: a count read off the
//! finish margin, kept as `stars.txt` through [`Effect::SaveStars`], never
//! fed back into the race.
//!
//! RETRY SEED on the results screen starts the same seed again: the same
//! tracks, so the ghosts of the last attempt are there to race.
//!
//! DAILY on the title (DESIGN §1.4, `daily`) is today's run, the same for
//! everyone: its seed is the UTC day's, which the adapter hands in with
//! each frame's [`Intents`]. As soon as the day is known (the first frame)
//! the whole of its run, track 1 and both sides of every fork, is asked of
//! the builder in the background ([`Build::prefetch`]), so DAILY starts at
//! once and its forks never wait. Today's tries and best are a
//! [`DailyRecord`], kept as `daily.txt` through [`Effect::SaveDaily`]; a
//! daily run's file says `daily <date>`. RETRY on its results is another
//! try of the same daily.
//!
//! A custom race (DESIGN §9.6, `custom.rs`) is a run of one layout's track,
//! started by [`Game::start_custom`]: no forks, no builder, timed only when
//! the layout is proven, its ghost kept under the layout's digest. A timed
//! race and a free drive of one layout keep separate ghosts
//! ([`racer_sim::ghost::Mode`]): each shows and updates only its own. RETRY
//! on its results races the same layout again.
//!
//! The editor and the TRACKS list (DESIGN §9.11, `editor/`) are one more
//! mode, [`Mode::Editor`]: the title's TRACKS opens it, FORK THIS TRACK on
//! the pause menu and the results opens it on the track just raced, and a
//! TEST DRIVE (a custom race marked `test`) comes back to it. Its files and
//! the clipboard go out as effects ([`Effect::Store`], [`Effect::CopyText`],
//! [`Effect::ReadClipboard`]); proving and FROM SEED's track go to the
//! builder thread. DEMO never reaches it.
//!
//! Sound is decided here too (`audio`): one-shots from what changed between
//! sim ticks, the engine and tyre loops from the car each frame, the title
//! music from the mode. DEMO asks for none of it.
//!
//! A panic is not a place to keep playing. The hook in `crash` writes
//! `user://crash.txt` and raises a flag; the next frame [`Game::broken_tick`]
//! stops the run on an error screen with a button that copies the report.
//! [`Effect::survives_panic`] is false for every effect that writes or
//! deletes a file, and the adapter drops those after a panic, including
//! ones the crashed frame had already queued. The report stays where the
//! next launch looks for it.

use std::collections::BTreeSet;
use std::sync::Arc;

use racer_sim::biome::Biome;
use racer_sim::bot::human::{HumanBot, HumanPlan};
use racer_sim::bot::Driver;
use racer_sim::ghost::{Carry, Ghost, GhostRun, GhostStore, Mode as GhostMode, TrackKey};
use racer_sim::input::Input;
use racer_sim::layout::{Provenance, CUSTOM_LOADOUT};
use racer_sim::replay::{encode_run, Ending, Replay, RunFile};
use racer_sim::rng::{mix64, substream};
use racer_sim::run::{RunPhase, RunState, TrackCache};
use racer_sim::track::{fixtures, Track};
use racer_sim::DT;

use crate::audio::{loop_targets, Loops, Mixer, Sfx, Tune, Watch};
use crate::builder::{Build, Key};
use crate::custom::Custom;
use crate::daily::{self, DailyRecord, Score};
use crate::editor::store::StoreFile;
use crate::editor::{Act, Editor, Out};
use crate::frame::TickClock;
use crate::haptics::Haptic;
use crate::input::{bind, pressed, Controls, Event, Intents, SteerRamp};
use crate::layout::{buffer_size, inset_rows, Layout, H_MIN};
use crate::render::{Decor, Held};
use crate::report::{self, Host};
use crate::season::{Look, Season};
use crate::shake::Detector;
use crate::stars;
use crate::touch::{Action, Button, TouchPad};

/// The longest frame the clock accepts, seconds. A longer gap (a hitch, a
/// debugger) runs as this much, so the sim never races to catch up.
pub const MAX_FRAME: f64 = 0.1;

/// How far the background scrolls per radian the road turns, pixels.
pub const BG_PX_PER_RAD: f64 = 150.0;

/// How long DEMO looks at a fork before picking, seconds.
pub const DEMO_FORK_WAIT: f64 = 2.0;

/// How long a gate's time against the ghost stays up, race ticks.
pub const GHOST_NOTE_TICKS: u32 = 2 * racer_sim::TICKS_PER_SEC;

/// How long the finish stars stay on the road, seconds.
///
/// A touch is applied in the same `process` that draws the frame, and the
/// 200 ms steer ramp is the logged input, so this hold is only after the
/// race has already stopped. A tap skips it. It is not steering latency.
pub const CELEBRATE_SECS: f64 = 0.7;

/// The ghost file's name, in the adapter's `user://ghosts`.
pub const GHOSTS_FILE: &str = "ghosts.txt";

/// Where the game is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The title screen.
    Title,
    /// Waiting for the builder: a new run's first track, or the roads a
    /// resume still needs. The title shows BUILDING TRACK.
    Building,
    /// Driving (maybe paused).
    Racing,
    /// Choosing the next track.
    Fork,
    /// The run is over: won or out of time.
    Results,
    /// The TRACKS list and the editor (`editor`).
    Editor,
}

/// What the engine must do for the core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Something on screen changed: draw the next frame.
    Redraw,
    /// Persist the selected touch controls in the user data directory.
    SaveControls(bool),
    /// Persist whether the one-thumb pad is shown.
    SaveTouchPad(bool),
    /// The buffer is `w` by `h`: resize the canvas and the window's content
    /// scale.
    Buffer { w: i32, h: i32 },
    /// Hold the screen on (racing) or let it sleep.
    KeepScreenOn(bool),
    /// Leave the game.
    Quit,
    /// Keep a finished or abandoned player run for playtest analysis:
    /// write `text` (racer_sim::replay::encode_run) as file `name` in the
    /// runs directory. Never for DEMO.
    SaveRun { name: String, text: String },
    /// Play a one-shot sound once.
    Sound(Sfx),
    /// Pulse the phone or the pad once. Only when vibration is on, and
    /// never for DEMO.
    Haptic(Haptic),
    /// Persist the vibration setting in the user data directory.
    SaveHaptics(bool),
    /// Persist whether music, the engine and the stings are heard.
    /// `true` is sound on. Never changes the sim.
    SaveSound(bool),
    /// Persist whether bats and the low-time colour hold still.
    /// `true` is calm. Never changes the sim.
    SaveCalm(bool),
    /// Persist the car colour. Never changes the sim, and never spends stars.
    SaveLivery(crate::sprites::Livery),
    /// Set the engine and tyre loops: start, stop or retune them.
    Loops(Loops),
    /// Play a title tune (stopping any other), or stop the music.
    Music(Option<Tune>),
    /// The best-per-track store changed: write `text`
    /// ([`GhostStore::encode`]) as [`GHOSTS_FILE`] in the user data
    /// directory. Never for DEMO.
    SaveGhosts { text: String },
    /// The best star count on a track went up: write `text`
    /// ([`stars::Book::encode`]) as [`stars::FILE`]. Never for DEMO.
    /// A tie or a worse finish writes nothing.
    SaveStars { text: String },
    /// Write a layouts file (`user://layouts/<file>`) atomically, or delete
    /// it (`None`), then report with [`Game::stored`]. Never for DEMO.
    Store {
        file: StoreFile,
        text: Option<String>,
    },
    /// Put this text on the system clipboard.
    CopyText(String),
    /// Read the system clipboard and hand it to [`Game::pasted`].
    ReadClipboard,
    /// Today's daily record changed: write `text` ([`DailyRecord::encode`])
    /// as [`daily::DAILY_FILE`] in the user data directory. Never for DEMO.
    SaveDaily { text: String },
    /// The in-progress race, for a launch after the process is killed.
    /// `text` is [`crate::progress::Checkpoint::encode`].
    SaveProgress(String),
    /// The in-progress race is over, or a new run replaced it.
    ClearProgress,
    /// The player copied last session's crash report, or started a run:
    /// rename `user://crash.txt` to `user://crash-old.txt`. The title stops
    /// offering it. Not deleted.
    RetireCrash,
    /// Persist the shake-to-report setting. Never changes the sim.
    SaveShakeReport(bool),
    /// Capture the viewport as [`report::SCREENSHOT_PATH`], overwriting
    /// the previous PNG.
    CaptureScreenshot,
    /// Open this URL in the system browser (`OS.shell_open`). The player
    /// chose to; nothing is sent by the game.
    OpenUrl(String),
}

impl Effect {
    /// Whether the adapter still carries this out after a panic.
    ///
    /// Everything that writes, moves or deletes a file is dropped: the
    /// in-memory state is not trusted to replace what is on disk, and
    /// `user://crash.txt` must stay where the next launch looks for it.
    /// What is left is what the error screen needs: sound, drawing, the
    /// clipboard, quitting. A new variant has to choose a side here.
    pub fn survives_panic(&self) -> bool {
        match self {
            Effect::Redraw
            | Effect::Buffer { .. }
            | Effect::KeepScreenOn(_)
            | Effect::Quit
            | Effect::Sound(_)
            | Effect::Haptic(_)
            | Effect::Loops(_)
            | Effect::Music(_)
            | Effect::CopyText(_)
            | Effect::ReadClipboard
            | Effect::OpenUrl(_) => true,
            Effect::SaveControls(_)
            | Effect::SaveTouchPad(_)
            | Effect::SaveHaptics(_)
            | Effect::SaveSound(_)
            | Effect::SaveCalm(_)
            | Effect::SaveLivery(_)
            | Effect::SaveShakeReport(_)
            | Effect::SaveRun { .. }
            | Effect::SaveGhosts { .. }
            | Effect::SaveStars { .. }
            | Effect::SaveDaily { .. }
            | Effect::Store { .. }
            | Effect::SaveProgress(_)
            | Effect::ClearProgress
            | Effect::RetireCrash
            | Effect::CaptureScreenshot => false,
        }
    }
}

/// The DEMO driver.
struct Demo {
    bot: Option<HumanBot>,
    fork_wait: f64,
}

/// The game.
pub struct Game {
    /// Where the game is.
    pub mode: Mode,
    /// Racing, but paused.
    pub paused: bool,
    /// The layout of the current buffer.
    pub layout: Layout,
    /// The run, from the first track being built until the next title.
    pub run: Option<RunState>,
    /// The run's seed.
    pub seed: u64,
    /// The fork card selected by keys or pad.
    pub fork_sel: u8,
    /// The results button selected by keys or pad: 0 is CONTINUE, 1 is
    /// RETRY SEED.
    pub results_sel: u8,
    /// Background scroll, pixels (fractional; drawn snapped).
    pub bg: f64,
    /// Seconds since launch, for menu animation.
    pub clock: f64,
    /// Touch state.
    pub touch: TouchPad,
    /// One-thumb gestures by default; false restores the original buttons.
    pub modern_touch: bool,
    /// Whether the one-thumb scheme draws its pad under the road, with the
    /// marker that follows the thumb (SETTINGS, TOUCH PAD). Off by default:
    /// the road has the whole screen and the thumb goes down anywhere.
    pub touch_pad: bool,
    /// Whether the race is felt as well as heard (SETTINGS, VIBRATION).
    pub haptics: bool,
    /// Music, the engine and the stings (SETTINGS, SOUND). Saved. Off is
    /// mute; vibration stays its own switch.
    pub sound_on: bool,
    /// Bats and the low-time colour hold still. Default off: motion on.
    pub calm: bool,
    /// Lifetime stars when this run began. The results compare it with
    /// the bank now, so a colour opened during the run can be named.
    /// Not saved. A resumed run starts the count from the bank as it is.
    pub colour_from: u32,
    /// The player's car body. Saved. Red until lifetime stars unlock another.
    /// The stars are not spent. The sim does not read this.
    pub livery: crate::sprites::Livery,
    /// Settings overlay, accessible on the title and while paused.
    pub settings: bool,
    /// Shake-to-report (SETTINGS). Saved. Default depends on the build;
    /// the node sets it at launch. Tests leave the [`Game::new`] default.
    pub shake_to_report: bool,
    /// Host OS strings for a bug report. Set by the node.
    pub host: Host,
    /// Confirmation or report overlay. Outside the sim.
    bug: BugUi,
    shake: Detector,
    /// What is held, for drawing the pad.
    pub held: Held,
    /// Decor of the track on screen.
    pub decor: Decor,
    /// The biome of the track on screen (DESIGN §5.1): the track index's,
    /// or a custom race's layout's.
    pub biome: Biome,
    /// The track behind the title screen, and its decor.
    pub title_track: Arc<Track>,
    /// Decor of the title track, per biome ([`Biome::ALL`] order): the
    /// title shows each in turn.
    pub title_decor: Vec<Decor>,
    cache: TrackCache,
    ready: BTreeSet<Key>,
    /// Keys the builder refused. Not inserted into the cache and not raced.
    unproven: BTreeSet<Key>,
    /// Shown on the title and the fork after a refusal. Absent, the screens
    /// are unchanged.
    pub road_note: Option<String>,
    builder: Box<dyn Build>,
    buttons: Vec<Button>,
    /// Frame time not yet stepped as sim ticks.
    sim_clock: TickClock,
    /// Builds the player's held direction up to full lock, per sim tick.
    ramp: SteerRamp,
    demo: Option<Demo>,
    window: (i32, i32),
    /// The bottom inset the layout was made for, screen pixels.
    inset_px: i32,
    fx: Vec<Effect>,
    /// One-shots asked for this frame, deduplicated when sent.
    sfx: Vec<Sfx>,
    /// Watches the race on screen for one-shots.
    watch: Option<Watch>,
    mixer: Mixer,
    /// The title tune last asked to play, if any.
    music: Option<Tune>,
    /// The fastest finish per track.
    ghosts: GhostStore,
    /// The best star count per track. Not part of the sim.
    stars: stars::Book,
    /// The finish just scored, for the fork screen. Cleared on a loss and
    /// on DEMO, which draws stars from the margin alone.
    star_mark: Option<stars::Mark>,
    /// Seconds left of the finish stars on the road. The race is already
    /// over; the sim is not stepped.
    celebrate: Option<f64>,
    /// The ghost on the track being raced, if it has a stored best.
    ghost: Option<GhostRun>,
    /// The last gate's time against the ghost, ticks, and the race tick it
    /// is shown until.
    ghost_note: Option<(i64, u32)>,
    /// Gates crossed on this track so far, to notice the next.
    gates_seen: usize,
    /// Retries of this seed before this attempt, for the run file's name.
    attempt: u32,
    /// The layout being raced, in a custom race.
    pub custom: Option<Custom>,
    /// The TRACKS list and the editor.
    pub editor: Editor,
    /// Shareware or full (`tier.rs`). Set once by the node at start-up.
    pub tier: crate::tier::Tier,
    /// Today, in UTC days since the Unix epoch, once the adapter has said.
    pub today: Option<u64>,
    /// The day of the daily run being raced; `None` for any other run.
    pub daily: Option<u64>,
    /// Today's daily tries and best.
    pub daily_record: DailyRecord,
    /// A race still going when the app was last left, offered on the title.
    /// Kept while Building waits for its roads.
    resume: Option<crate::progress::Checkpoint>,
    /// A season forced on or off by `--racer-season` (DESIGN §5.2),
    /// whatever today is.
    pub forced_season: Option<Season>,
    /// `--racer-bench`: the demo picks each fork from the seed and the
    /// track index alone, not the clock, so every benchmark drives the same
    /// tracks whatever the frame pacing.
    pub fixed_forks: bool,
    /// A damaged save was kept aside. Drawn on the title only, so a race
    /// is unchanged. Cleared when a new run starts: the player has seen it.
    pub save_note: Option<String>,
    /// Last session's crash report, if `user://crash.txt` held one.
    last_crash: Option<String>,
    /// The player has copied `last_crash` this session.
    crash_copied: bool,
    /// A panic has stopped the game on the error screen. See [`Game::broken_tick`].
    broken: bool,
    /// A line on the error screen: the copy worked, or the report is not ready.
    crash_note: Option<&'static str>,
    /// This run was rebuilt from a checkpoint, for the crash report.
    resumed: bool,
}

/// Shake-to-report overlay. Not a [`Mode`]: the run stays where it was.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum BugUi {
    #[default]
    None,
    /// "REPORT A PROBLEM?" after a shake or REPORT A PROBLEM.
    Confirm {
        /// The overlay paused a live race, so cancel resumes it.
        paused_by_us: bool,
    },
    /// The report, with copy and GitHub buttons.
    Report {
        paused_by_us: bool,
        text: String,
        note: Option<&'static str>,
    },
}

/// Seconds the title shows each biome before the next.
pub const TITLE_BIOME_SECS: f64 = 6.0;

/// `racing`, `forking`, `won` or `lost`, as the crash report prints it.
fn phase_name(phase: RunPhase) -> &'static str {
    match phase {
        RunPhase::Racing => "racing",
        RunPhase::Forking => "forking",
        RunPhase::Won => "won",
        RunPhase::Lost => "lost",
    }
}

impl Game {
    /// The biome behind the title screen now: each in turn, from the meadow.
    pub fn title_biome(&self) -> Biome {
        Biome::ALL[(self.clock / TITLE_BIOME_SECS) as usize % Biome::ALL.len()]
    }

    /// The season now (DESIGN §5.2): the flag's, else today's (the daily's
    /// UTC day), else none. Presentation only: nothing simulated, stored
    /// or shared reads it.
    pub fn season(&self) -> Season {
        Season::resolve(self.forced_season, self.today)
    }

    /// How biome `b` is painted now: its twin in a season.
    pub fn look(&self, b: Biome) -> Look {
        Look::of(b, self.season())
    }

    /// A presentation clock for the scenery's animation (bats), 30 steps
    /// a second from launch: never the sim's tick.
    pub fn anim(&self) -> u32 {
        (self.clock * 30.0) as u32
    }

    /// A game on its title screen, building tracks with `builder`.
    pub fn new(builder: Box<dyn Build>) -> Game {
        let title_track = Arc::new(fixtures::sweep_and_hairpin());
        let title_decor = Biome::ALL
            .iter()
            .map(|&b| Decor::new(&title_track, b))
            .collect();
        Game {
            mode: Mode::Title,
            paused: false,
            layout: Layout::new(H_MIN),
            run: None,
            seed: 0,
            fork_sel: 0,
            bg: 0.0,
            clock: 0.0,
            touch: TouchPad::default(),
            modern_touch: true,
            touch_pad: false,
            haptics: true,
            sound_on: true,
            calm: false,
            colour_from: 0,
            livery: crate::sprites::Livery::Red,
            settings: false,
            shake_to_report: true,
            host: Host::default(),
            bug: BugUi::None,
            shake: Detector::new(),
            held: Held::default(),
            decor: Decor::default(),
            biome: Biome::Meadow,
            title_track,
            title_decor,
            cache: TrackCache::new(),
            ready: BTreeSet::new(),
            unproven: BTreeSet::new(),
            road_note: None,
            builder,
            buttons: Vec::new(),
            sim_clock: TickClock::default(),
            ramp: SteerRamp::default(),
            demo: None,
            window: (0, 0),
            inset_px: 0,
            fx: Vec::new(),
            sfx: Vec::new(),
            watch: None,
            mixer: Mixer::default(),
            music: None,
            results_sel: 0,
            ghosts: GhostStore::new(),
            stars: stars::Book::default(),
            star_mark: None,
            celebrate: None,
            ghost: None,
            ghost_note: None,
            gates_seen: 0,
            attempt: 0,
            custom: None,
            editor: Editor::new(),
            tier: crate::tier::Tier::Full,
            today: None,
            daily: None,
            daily_record: DailyRecord::default(),
            resume: None,
            forced_season: None,
            fixed_forks: false,
            save_note: None,
            last_crash: None,
            crash_copied: false,
            broken: false,
            crash_note: None,
            resumed: false,
        }
    }

    /// Last session's crash report, found at launch, for the title to offer.
    pub fn set_last_crash(&mut self, report: Option<String>) {
        self.last_crash = report;
        self.crash_copied = false;
    }

    /// Whether the title should offer last session's report.
    pub fn has_last_crash(&self) -> bool {
        self.last_crash.is_some()
    }

    /// Whether the player already copied last session's report.
    pub fn crash_copied(&self) -> bool {
        self.crash_copied
    }

    /// Whether the error screen is up.
    pub fn broken(&self) -> bool {
        self.broken
    }

    /// Whether the shake confirmation is up.
    pub fn bug_confirm(&self) -> bool {
        matches!(self.bug, BugUi::Confirm { .. })
    }

    /// Whether the bug report screen is up.
    pub fn bug_report_open(&self) -> bool {
        matches!(self.bug, BugUi::Report { .. })
    }

    /// Confirmation or report overlay.
    pub fn bug_overlay(&self) -> bool {
        !matches!(self.bug, BugUi::None)
    }

    /// Status line on the report screen, if any.
    pub fn bug_note(&self) -> Option<&str> {
        match &self.bug {
            BugUi::Report { note, .. } => *note,
            _ => None,
        }
    }

    /// Host strings for the bug report, from the node at launch.
    pub fn set_host(&mut self, host: Host) {
        self.host = host;
    }

    /// The error screen's status line, if it has one.
    pub fn crash_note(&self) -> Option<&str> {
        self.crash_note
    }

    /// The mode as the crash report names it. DEMO is tagged, so a report
    /// from the bot is not read as a player's run. A paused race says so.
    pub fn mode_name(&self) -> &'static str {
        if self.demo.is_some() {
            return match self.mode {
                Mode::Title => "Demo/Title",
                Mode::Building => "Demo/Building",
                Mode::Racing if self.paused => "Demo/Paused",
                Mode::Racing => "Demo/Racing",
                Mode::Fork => "Demo/Fork",
                Mode::Results => "Demo/Results",
                Mode::Editor => "Demo/Editor",
            };
        }
        match self.mode {
            Mode::Title => "Title",
            Mode::Building => "Building",
            Mode::Racing if self.paused => "Paused",
            Mode::Racing => "Racing",
            Mode::Fork => "Fork",
            Mode::Results => "Results",
            Mode::Editor => "Editor",
        }
    }

    /// Tell the crash hook what this frame is doing, before the frame's
    /// input is acted on. `RunState::log` is assembled here; [`crate::crash::note`]
    /// keeps the entries it already has and appends only the new ones.
    pub fn note_crash(&self) {
        let log;
        let layout;
        let daily;
        let view = match &self.run {
            Some(run) => {
                log = run.log();
                layout = self.custom.as_ref().and_then(|c| c.layout.to_code().ok());
                daily = self.daily.map(crate::daily::date);
                Some(crate::crash::RunView {
                    seed: run.run_seed(),
                    track: run.index(),
                    branch: run.branch(),
                    phase: phase_name(run.phase()),
                    tick: run.race().tick(),
                    log: &log,
                    layout: layout.as_deref(),
                    daily: daily.as_deref(),
                    resumed: self.resumed,
                    test: self.custom.as_ref().is_some_and(|c| c.test),
                    loadout: run.loadout(),
                })
            }
            None => None,
        };
        crate::crash::note(self.mode_name(), view);
    }

    /// Put last session's crash report on the clipboard. The first copy
    /// retires the report on disk, so the next launch does not offer it.
    fn copy_last_crash(&mut self) {
        let Some(text) = self.last_crash.clone() else {
            return;
        };
        self.fx.push(Effect::CopyText(text));
        self.sfx.push(Sfx::Click);
        if !self.crash_copied {
            self.crash_copied = true;
            self.fx.push(Effect::RetireCrash);
        }
        self.fx.push(Effect::Redraw);
    }

    /// The player has moved on from last session's report (a run began):
    /// stop offering it. DEMO does not count: it comes back to the title,
    /// and the report should still be there.
    fn retire_last_crash(&mut self) {
        if self.demo.is_some() {
            return;
        }
        if self.last_crash.take().is_some() && !self.crash_copied {
            self.fx.push(Effect::RetireCrash);
        }
    }
    /// A daily, ghost, run, editor or settings file was not trusted. The
    /// bytes were kept beside it. Play continues on an empty record. Not
    /// for the race checkpoint (`progress.txt`), which holds no record:
    /// that is [`Self::note_resume_refused`].
    pub fn note_damaged_save(&mut self) {
        self.save_note = Some("SAVED DATA KEPT ASIDE".into());
        self.fx.push(Effect::Redraw);
    }

    /// The race checkpoint was not resumed: cut short, an older format,
    /// another epoch, not text, or it rebuilt a different race. Every one
    /// says COULD NOT RESUME, so a player does not take it for damage to
    /// their ghosts or daily record.
    pub fn note_resume_refused(&mut self) {
        self.road_note = Some("COULD NOT RESUME".into());
        self.fx.push(Effect::Redraw);
    }

    /// Replace the ghost store with one already decoded.
    pub fn load_ghost_store(&mut self, store: racer_sim::ghost::GhostStore) {
        self.ghosts = store;
    }

    /// Read the daily record ([`daily::DAILY_FILE`]'s text) at launch.
    pub fn load_daily(&mut self, text: &str) {
        self.daily_record = DailyRecord::decode(text);
    }

    /// Today's best daily run, if today is known and has one.
    pub fn daily_best(&self) -> Option<Score> {
        self.daily_record.on(self.today?).best
    }

    /// Ask the builder, in the background, for every track of `day`'s
    /// daily run that is not built yet.
    fn prebuild_daily(&mut self, day: u64) {
        for key in daily::keys(daily::daily_seed(day)) {
            // The shareware edition's daily ends at its cap: the tracks
            // past it are never raced.
            if self.tier.run_capped(key.1 as usize) {
                continue;
            }
            if !self.built(key) {
                self.builder.prefetch(key);
            }
        }
    }

    /// Start a try of `day`'s daily run. The try is counted when its first
    /// race begins ([`Game::begin_race`]): a road refused before or while
    /// it builds starts nothing, so it is no try.
    fn start_daily(&mut self, day: u64) {
        self.start_seed(daily::daily_seed(day), false);
        // A road already refused never leaves the title, so it is not a
        // daily in progress.
        if self.run.is_some() || self.mode == Mode::Building {
            self.daily = Some(day);
        }
    }

    /// The daily run on screen ended: keep it if it is the day's best.
    fn daily_ended(&mut self) {
        let (Some(day), Some(run), None) = (self.daily, &self.run, &self.demo) else {
            return;
        };
        let lost = usize::from(run.phase() == RunPhase::Lost);
        let cleared = &run.results()[..run.results().len().saturating_sub(lost)];
        let score = Score {
            cleared: cleared.len() as u32,
            ticks: cleared.iter().map(|r| r.ticks).sum(),
        };
        if self.daily_record.offer(day, score) {
            self.fx.push(Effect::SaveDaily {
                text: self.daily_record.encode(),
            });
        }
    }

    /// Read the layouts files at launch (`None` where there is none):
    /// the slots and the draft (`editor::store`).
    pub fn load_layouts(&mut self, slots: Option<&str>, draft: Option<&str>) {
        self.editor.load(slots, draft);
    }

    /// A layouts file was written (`ok`) or not, after [`Effect::Store`].
    pub fn stored(&mut self, file: StoreFile, ok: bool) {
        if !ok {
            self.editor.sticky = Some(match file {
                StoreFile::Slots => "COULD NOT SAVE THE SLOTS".into(),
                StoreFile::Draft => "COULD NOT KEEP THE DRAFT".into(),
            });
            self.fx.push(Effect::Redraw);
        }
    }

    /// The clipboard's text, after [`Effect::ReadClipboard`].
    pub fn pasted(&mut self, text: &str) -> Vec<Effect> {
        if self.mode == Mode::Editor && self.demo.is_none() {
            let out = self.editor.pasted(text, self.builder.as_mut());
            self.carry_out(out);
        }
        self.fx.push(Effect::Redraw);
        std::mem::take(&mut self.fx)
    }

    /// Do what the editor asked.
    fn carry_out(&mut self, out: Vec<Out>) {
        for o in out {
            match o {
                Out::Store(file, text) => self.fx.push(Effect::Store { file, text }),
                Out::Copy(text) => self.fx.push(Effect::CopyText(text)),
                Out::Paste => self.fx.push(Effect::ReadClipboard),
                Out::Race(c) => self.start_custom(*c),
                Out::Title => self.go_to_title(),
                Out::Build(key) => {
                    if let Some(t) = self.track(key) {
                        let more = self.editor.forked(key, &t, self.builder.as_mut());
                        self.carry_out(more);
                    } else if self.road_refused(key) {
                        // Refused before: the builder would not be asked
                        // twice, and the answer does not change.
                        self.editor.fork_refused(key);
                    } else {
                        self.request(key);
                    }
                }
                Out::Click => self.sfx.push(Sfx::Click),
            }
        }
        self.fx.push(Effect::Redraw);
    }

    /// Open the TRACKS list.
    fn open_tracks(&mut self) {
        if self.tier.is_shareware() {
            return;
        }
        self.go_to_title();
        self.mode = Mode::Editor;
        self.editor.open_tracks(self.builder.as_mut());
    }

    /// FORK THIS TRACK: the track on screen (or the layout raced) goes to
    /// the editor as the draft.
    fn fork_this(&mut self) {
        let Some(run) = &self.run else { return };
        let track = run.race().track().clone();
        let (seed, index, branch) = (run.run_seed(), run.index(), run.branch());
        let out = match self.custom.clone() {
            Some(c) => self.editor.fork_layout(&c, self.builder.as_mut()),
            None => {
                let origin = Provenance {
                    run_seed: seed,
                    index,
                    branch,
                    epoch: racer_sim::SIM_EPOCH,
                };
                self.editor.fork_track(
                    &track,
                    Biome::of_track(index),
                    Some(origin.to_string()),
                    self.builder.as_mut(),
                )
            }
        };
        self.go_to_title();
        self.mode = Mode::Editor;
        self.carry_out(out);
    }

    /// Back to the editor after a test drive.
    fn back_to_editor(&mut self) {
        self.go_to_title();
        self.mode = Mode::Editor;
        self.editor.open_edit();
    }

    /// Read the stored ghosts ([`GHOSTS_FILE`]'s text). Damaged lines are
    /// dropped; another sim epoch's ghosts wait to be carried when their
    /// track is next raced.
    pub fn load_ghosts(&mut self, text: &str) {
        self.ghosts = GhostStore::decode(text, racer_sim::SIM_EPOCH);
    }

    /// The stored ghosts.
    pub fn ghosts(&self) -> &GhostStore {
        &self.ghosts
    }

    /// Replace the star book with one already decoded.
    pub fn load_stars(&mut self, book: stars::Book) {
        self.stars = book;
    }

    /// The stored star counts.
    pub fn stars(&self) -> &stars::Book {
        &self.stars
    }

    pub fn livery(&self) -> crate::sprites::Livery {
        self.livery
    }

    /// The next unlocked colour, or this one if nothing else is open.
    /// Stars stay in the book.
    pub fn cycle_livery(&mut self) {
        use crate::sprites::Livery;
        let earned = self.stars.earned();
        let mut next = self.livery;
        for _ in 0..Livery::ALL.len() {
            next = next.next();
            if next.unlocked(earned) {
                break;
            }
        }
        if next == self.livery {
            return;
        }
        self.livery = next;
        self.fx.push(Effect::SaveLivery(next));
    }

    /// A saved colour the book has not earned is red.
    pub fn load_livery(&mut self, stored: crate::sprites::Livery) {
        self.livery = if stored.unlocked(self.stars.earned()) {
            stored
        } else {
            crate::sprites::Livery::Red
        };
    }

    /// The finish the fork screen is celebrating, if this attempt saved one.
    pub fn star_mark(&self) -> Option<stars::Mark> {
        self.star_mark
    }

    /// Track 1 of a timed run, one-thumb, until the first star is banked.
    /// Then never again. Drawing only: the sim does not read it.
    pub fn show_coach(&self) -> bool {
        if !self.modern_touch
            || self.demo.is_some()
            || self.paused
            || self.celebrate.is_some()
            || self.stars.earned() > 0
        {
            return false;
        }
        match &self.run {
            Some(run) if run.index() == 0 => !run.race().track().allot_ticks().is_empty(),
            _ => false,
        }
    }

    /// Stars locked in on the track being raced, when it has a timer.
    pub fn star_live(&self) -> Option<stars::Live> {
        let run = self.run.as_ref()?;
        let race = run.race();
        if race.track().allot_ticks().is_empty() {
            return None;
        }
        Some(stars::live(run.index(), race.margins()))
    }

    /// The finish being held on the road, if the stars are still up.
    pub fn finish_copy(&self) -> Option<stars::ForkCopy> {
        self.celebrate?;
        let run = self.run.as_ref()?;
        let result = run.results().last()?;
        Some(stars::fork_copy(
            result.index,
            result.margin,
            self.star_mark,
        ))
    }

    /// Metres down the track where the three-star pace is, while the race
    /// is still timed and still running. Display only: the sim never reads it.
    pub fn gold_z(&self) -> Option<f64> {
        let run = self.run.as_ref()?;
        let race = run.race();
        if race.phase() != racer_sim::race::Phase::Racing {
            return None;
        }
        let next = race.next_gate();
        let elapsed = if next == 0 {
            race.tick()
        } else {
            race.tick()
                .saturating_sub(race.splits().get(next - 1).copied().unwrap_or(0))
        };
        stars::gold_z(race.track(), run.index(), next, elapsed, race.timer())
    }

    /// The ghost to draw: on this track, and still driving.
    pub fn ghost(&self) -> Option<&GhostRun> {
        self.ghost.as_ref().filter(|g| g.racing())
    }

    /// The last gate's time against the ghost while it is shown, ticks
    /// (negative is ahead of it).
    pub fn ghost_note(&self) -> Option<i64> {
        let (d, until) = self.ghost_note?;
        let tick = self.run.as_ref()?.race().tick();
        (tick < until).then_some(d)
    }

    /// The buttons drawn last frame: what this frame's touches hit.
    pub fn set_buttons(&mut self, buttons: Vec<Button>) {
        self.buttons = buttons;
    }

    /// Whether a race is drawn with the road down to the HUD strip and no
    /// pad: one thumb, its pad hidden.
    pub fn road_fills(&self) -> bool {
        self.modern_touch && !self.touch_pad
    }

    /// Whether the DEMO bot is driving.
    pub fn demo(&self) -> bool {
        self.demo.is_some()
    }

    /// Whether track `key` has been built.
    pub fn built(&self, key: Key) -> bool {
        self.ready.contains(&key)
    }

    /// Whether the builder refused `key`.
    pub fn road_refused(&self, key: Key) -> bool {
        self.unproven.contains(&key)
    }

    /// `key` could not be proved. The first track of a run being built sends
    /// the player back to the title; a fork stays up so the other road can
    /// still be taken.
    ///
    /// The note is for a road of the run on screen, or of the one being
    /// built: a refused prefetch (today's daily, from the title) is kept,
    /// and said only when that run is asked for.
    fn refuse_road(&mut self, key: Key) {
        self.unproven.insert(key);
        self.editor.fork_refused(key);
        // A resume waiting on this road cannot be rebuilt. The building
        // arm ends it this frame. Switching to the title here would let
        // this frame's confirm start a new run.
        if self.mode == Mode::Building
            && self.demo.is_none()
            && self
                .resume
                .as_ref()
                .is_some_and(|c| crate::progress::tracks_needed(c).contains(&key))
        {
            return;
        }
        let ours = match &self.run {
            Some(run) => self.custom.is_none() && run.run_seed() == key.0,
            None => self.mode == Mode::Building && self.seed == key.0,
        };
        if self.mode == Mode::Building && key == (self.seed, 0, 0) {
            self.go_to_title();
        }
        // After the title is reached, which drops an older run's note.
        if ours {
            self.road_note = Some("COULD NOT PROVE THIS ROAD".into());
        }
        self.fx.push(Effect::Redraw);
    }

    /// A track the builder has delivered. Never proves: a key still in
    /// flight is `None`.
    pub fn track(&mut self, key: Key) -> Option<Arc<Track>> {
        if !self.built(key) {
            return None;
        }
        self.cache.get(key.0, key.1, key.2)
    }

    /// Whether anything moves on its own this frame.
    pub fn busy(&self) -> bool {
        if self.broken || self.settings || self.bug_overlay() {
            return false;
        }
        match self.mode {
            Mode::Racing => !self.paused,
            Mode::Title | Mode::Building => true,
            Mode::Fork => self.demo.is_some() || !self.fork_ready(),
            Mode::Results => false,
            Mode::Editor => self.editor.animating(),
        }
    }

    /// Whether the engine should idle at the menu frame rate.
    pub fn on_menu(&self) -> bool {
        self.broken
            || self.settings
            || self.bug_overlay()
            || self.mode != Mode::Racing
            || self.paused
    }

    /// The two tracks of the coming fork, if both are built.
    pub fn fork_ready(&self) -> bool {
        let Some(run) = &self.run else { return false };
        (0..2).all(|b| {
            let key = (self.seed, run.index() + 1, b);
            self.built(key) || self.road_refused(key)
        })
    }

    /// One frame. `delta` is the frame's length in seconds.
    pub fn tick(&mut self, delta: f64, i: &Intents) -> Vec<Effect> {
        if self.broken {
            return self.broken_tick(delta, i, crate::crash::report);
        }
        let delta = delta.clamp(0.0, MAX_FRAME);
        self.step(delta, i);
        self.sound(delta);
        std::mem::take(&mut self.fx)
    }

    /// A frame of the error screen. A panic has happened somewhere in the
    /// Rust side. gdext caught it, but the state it left is not to be
    /// trusted, so the game stops here: no sim steps, no saves, just the
    /// report and a way out.
    ///
    /// `delta` is the frame's length. The screen does not spend it: nothing
    /// on it moves. `report` is the finished crash report, or `None` while
    /// the hook is still writing it; it is only asked for when the player
    /// copies it.
    pub fn broken_tick(
        &mut self,
        delta: f64,
        i: &Intents,
        report: impl FnOnce() -> Option<String>,
    ) -> Vec<Effect> {
        let _ = delta;
        if !self.broken {
            // Whatever the crashed frame asked for is not to be done, and
            // whatever the screen was last told may not have been carried
            // out. Let the screen sleep and stop the loops for certain.
            self.broken = true;
            self.settings = false;
            self.bug = BugUi::None;
            self.fx.clear();
            self.touch.release_all();
            self.crash_note = None;
            if let Some(l) = self.mixer.silence() {
                self.fx.push(Effect::Loops(l));
            }
            self.music = None;
            self.fx.push(Effect::Music(None));
            self.fx.push(Effect::KeepScreenOn(false));
            self.fx.push(Effect::Redraw);
        }
        let mut back = false;
        for e in &i.events {
            match *e {
                Event::FingerDown { index, x, y } => {
                    self.touch.finger_down(index, x, y, &self.buttons)
                }
                Event::FingerMoved { index, x, y } => {
                    self.touch.finger_moved(index, x, y, &self.buttons)
                }
                Event::FingerUp { index } => self.touch.finger_up(index),
                Event::Back => back = true,
                Event::Key(_) | Event::Pad(_) => {}
            }
        }
        self.touch.update();
        let any = |keys, pads| i.events.iter().any(|e| pressed(e, keys, pads));
        let confirm = any(bind::CONFIRM, bind::PAD_CONFIRM);
        let pause = any(bind::PAUSE, bind::PAD_PAUSE);
        if self.touch.pressed(Action::CopyReport) || confirm {
            // Only a finished report: a panic off the main thread can stop
            // the game while the hook is still writing, and half a report
            // copied looks like a whole one.
            match report() {
                Some(text) => {
                    self.fx.push(Effect::CopyText(text));
                    self.crash_note = Some("REPORT COPIED");
                }
                None => self.crash_note = Some("REPORT NOT READY"),
            }
            self.fx.push(Effect::Redraw);
        } else if self.touch.pressed(Action::Quit) || back || pause {
            self.fx.push(Effect::Quit);
        }
        std::mem::take(&mut self.fx)
    }

    /// Whether the game is silent: DEMO, or SOUND off.
    pub fn quiet(&self) -> bool {
        self.demo.is_some() || !self.sound_on
    }

    /// The frame's sound effects: its one-shots, the loops and the music.
    fn sound(&mut self, delta: f64) {
        let demo = self.demo.is_some();
        let quiet = self.quiet();
        let mut sfx = std::mem::take(&mut self.sfx);
        // Mute keeps the taps. DEMO stays still: it never asks for a pulse.
        if self.haptics && !demo {
            if let Some(h) = crate::haptics::strongest(sfx.iter().copied()) {
                self.fx.push(Effect::Haptic(h));
            }
        }
        if quiet {
            sfx.clear();
        }
        let mut seen = Vec::with_capacity(sfx.len());
        let season = self.season();
        for s in sfx.drain(..) {
            let s = s.seasonal(season);
            if !seen.contains(&s) {
                seen.push(s);
                self.fx.push(Effect::Sound(s));
            }
        }
        self.sfx = sfx;
        let target = match (&self.run, self.mode, self.paused, quiet) {
            (Some(run), Mode::Racing, false, false) if run.phase() == RunPhase::Racing => {
                Some(loop_targets(run.race().car()))
            }
            _ => None,
        };
        let ambient = season == Season::Halloween;
        if let Some(l) = self.mixer.update(delta, target, ambient) {
            self.fx.push(Effect::Loops(l));
        }
        let music = (!quiet && matches!(self.mode, Mode::Title | Mode::Building | Mode::Editor))
            .then(|| Tune::of(season));
        if music != self.music {
            self.music = music;
            self.fx.push(Effect::Music(music));
        }
    }

    /// Feed the accelerometer. A completed shake opens the confirmation
    /// unless that overlay, the report screen, or the crash screen is up,
    /// or the player turned shake-to-report off. Returns whether the
    /// confirmation overlay opened this frame.
    fn feed_shake(&mut self, delta: f64, accel: [f32; 3]) -> bool {
        let shook = self.shake.feed(accel, delta as f32);
        if !shook || !self.shake_to_report || self.broken || self.bug_overlay() {
            return false;
        }
        self.open_bug_confirm();
        true
    }

    /// Pause a live race if needed, capture the screenshot, and ask.
    fn open_bug_confirm(&mut self) {
        if self.broken || self.bug_overlay() {
            return;
        }
        let mut paused_by_us = false;
        if self.mode == Mode::Racing && !self.paused {
            self.set_paused(true);
            paused_by_us = true;
        }
        self.bug = BugUi::Confirm { paused_by_us };
        self.touch.release_all();
        self.fx.push(Effect::CaptureScreenshot);
        self.fx.push(Effect::Redraw);
    }

    fn step_bug(&mut self, back: bool, confirm: bool, pause: bool) {
        match self.bug.clone() {
            BugUi::None => {}
            BugUi::Confirm { paused_by_us } => {
                if self.touch.pressed(Action::ConfirmReport) || confirm {
                    self.open_bug_report(paused_by_us);
                } else if self.touch.pressed(Action::CancelReport) || back || pause {
                    self.close_bug(paused_by_us);
                }
            }
            BugUi::Report {
                paused_by_us, text, ..
            } => {
                if self.touch.pressed(Action::CopyReport) {
                    self.fx.push(Effect::CopyText(text));
                    self.set_bug_note("REPORT COPIED");
                    self.fx.push(Effect::Redraw);
                } else if self.touch.pressed(Action::OpenIssue) {
                    match report::github_issue(&text) {
                        report::IssueOpen::Prefill { url } => {
                            self.fx.push(Effect::OpenUrl(url));
                            self.set_bug_note("OPENED GITHUB");
                        }
                        report::IssueOpen::Paste { url } => {
                            self.fx.push(Effect::CopyText(text));
                            self.fx.push(Effect::OpenUrl(url));
                            self.set_bug_note("COPIED, PASTE THE REPORT");
                        }
                    }
                    self.fx.push(Effect::Redraw);
                } else if self.touch.pressed(Action::CloseReport) || back || pause || confirm {
                    self.close_bug(paused_by_us);
                }
            }
        }
    }

    fn open_bug_report(&mut self, paused_by_us: bool) {
        self.note_crash();
        let ctx = report::context_snapshot();
        let text = report::format_report(&report::Report {
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            epoch: racer_sim::SIM_EPOCH,
            host: &self.host,
            context: Some(&ctx),
        });
        self.bug = BugUi::Report {
            paused_by_us,
            text,
            note: None,
        };
        self.touch.release_all();
        self.sfx.push(Sfx::Click);
        self.fx.push(Effect::Redraw);
    }

    fn set_bug_note(&mut self, note: &'static str) {
        if let BugUi::Report { note: slot, .. } = &mut self.bug {
            *slot = Some(note);
        }
    }

    fn close_bug(&mut self, paused_by_us: bool) {
        self.bug = BugUi::None;
        self.touch.release_all();
        if paused_by_us && self.paused && self.mode == Mode::Racing {
            self.set_paused(false);
        } else {
            self.fx.push(Effect::Redraw);
        }
    }

    fn step(&mut self, delta: f64, i: &Intents) {
        // Settings covers the title road, which rolls with this clock. Leave
        // the clock where it is while the screen is up, or closing settings
        // jumps the road by however long it was open. The bug overlay is
        // the same kind of still screen.
        if !self.settings && !self.bug_overlay() {
            self.clock += delta;
        }
        if (i.window != self.window || i.bottom_inset != self.inset_px) && i.window.0 > 0 {
            self.touch.release_all();
            self.held = Held::default();
            self.window = i.window;
            self.inset_px = i.bottom_inset;
            let (w, h) = buffer_size(i.window);
            self.layout = Layout::with_inset(h, inset_rows(i.bottom_inset, i.window.1, h));
            self.fx.push(Effect::Buffer { w, h });
            self.fx.push(Effect::Redraw);
        }
        if let Some(day) = i.today.filter(|d| self.today != Some(*d)) {
            self.today = Some(day);
            self.prebuild_daily(day);
            self.fx.push(Effect::Redraw);
        }
        self.editor.tick(self.clock);
        for key in self.builder.refused() {
            // Defer returning to the title until the Building arm runs, so
            // this frame's Back or confirm does not act on the unseen title
            // (quitting or starting a new run).
            if self.mode == Mode::Building && key == (self.seed, 0, 0) {
                self.unproven.insert(key);
                self.editor.fork_refused(key);
            } else {
                self.refuse_road(key);
            }
        }
        for (key, track) in self.builder.poll() {
            self.cache.insert(key.0, key.1, key.2, track.clone());
            self.ready.insert(key);
            self.fx.push(Effect::Redraw);
            // FROM SEED's track: the draft, kept on disk (the editor may
            // have been left meanwhile; it opens on the fork next time).
            if self.editor.pending_fork == Some(key) {
                let out = self.editor.forked(key, &track, self.builder.as_mut());
                self.carry_out(out);
            }
        }
        let proofs = self.builder.proofs();
        if !proofs.is_empty() {
            let out = self.editor.proofs(proofs);
            self.carry_out(out);
        }
        let mut back = false;
        for e in &i.events {
            match *e {
                Event::FingerDown { index, x, y } => {
                    self.touch.finger_down(index, x, y, &self.buttons)
                }
                Event::FingerMoved { index, x, y } => {
                    self.touch.finger_moved(index, x, y, &self.buttons)
                }
                Event::FingerUp { index } => self.touch.finger_up(index),
                Event::Back => back = true,
                Event::Key(_) | Event::Pad(_) => {}
            }
        }
        self.touch.update();
        if !i.events.is_empty() {
            self.fx.push(Effect::Redraw);
        }
        let any = |keys, pads| i.events.iter().any(|e| pressed(e, keys, pads));
        let confirm = any(bind::CONFIRM, bind::PAD_CONFIRM);
        let pause = any(bind::PAUSE, bind::PAD_PAUSE);

        if self.feed_shake(delta, i.accel) {
            return;
        }
        if self.bug_overlay() {
            self.step_bug(back, confirm, pause);
            return;
        }

        if self.settings {
            // Redrawn when input arrived (above) or a setting changed, not
            // every frame: a still settings screen presents nothing.
            let before = (
                self.modern_touch,
                self.touch_pad,
                self.haptics,
                self.sound_on,
                self.calm,
                self.livery,
                self.shake_to_report,
            );
            if self.touch.pressed(Action::ToggleControls) {
                self.modern_touch = !self.modern_touch;
                self.touch.release_all();
                self.held = Held::default();
                self.ramp = SteerRamp::default();
                self.fx.push(Effect::SaveControls(self.modern_touch));
            } else if self.modern_touch && self.touch.pressed(Action::TogglePad) {
                self.touch_pad = !self.touch_pad;
                self.touch.release_all();
                self.held = Held::default();
                self.fx.push(Effect::SaveTouchPad(self.touch_pad));
            } else if self.touch.pressed(Action::ToggleHaptics) {
                self.haptics = !self.haptics;
                self.touch.release_all();
                self.fx.push(Effect::SaveHaptics(self.haptics));
                if self.haptics {
                    // A sample, so turning it on can be felt.
                    self.fx.push(Effect::Haptic(Haptic::BoostSuper));
                }
            } else if self.touch.pressed(Action::ToggleSound) {
                self.sound_on = !self.sound_on;
                self.touch.release_all();
                self.fx.push(Effect::SaveSound(self.sound_on));
            } else if self.touch.pressed(Action::ToggleCalm) {
                self.calm = !self.calm;
                self.touch.release_all();
                self.fx.push(Effect::SaveCalm(self.calm));
            } else if self.touch.pressed(Action::CycleCar) {
                self.cycle_livery();
                self.touch.release_all();
            } else if self.touch.pressed(Action::ToggleShakeReport) {
                self.shake_to_report = !self.shake_to_report;
                self.touch.release_all();
                self.fx.push(Effect::SaveShakeReport(self.shake_to_report));
            } else if self.touch.pressed(Action::ReportProblem) {
                self.touch.release_all();
                self.open_bug_confirm();
            } else if self.touch.pressed(Action::PrivacyPolicy) {
                self.touch.release_all();
                self.fx.push(Effect::OpenUrl(report::PRIVACY_POLICY.into()));
            } else if back || pause || confirm || self.touch.pressed(Action::CloseSettings) {
                self.settings = false;
                self.touch.release_all();
            }
            if !self.settings
                || before
                    != (
                        self.modern_touch,
                        self.touch_pad,
                        self.haptics,
                        self.sound_on,
                        self.calm,
                        self.livery,
                        self.shake_to_report,
                    )
            {
                self.fx.push(Effect::Redraw);
            }
            return;
        }
        if self.touch.pressed(Action::Settings) && (self.mode == Mode::Title || self.paused) {
            self.settings = true;
            self.touch.release_all();
            return;
        }

        if self.demo.is_some() && self.mode != Mode::Title {
            let woke = i
                .events
                .iter()
                .any(|e| matches!(e, Event::Key(_) | Event::Pad(_) | Event::FingerDown { .. }));
            if woke || back {
                self.go_to_title();
                return;
            }
        }
        // Back is one press. A handler that leaves the mode (a fork, a
        // test drive's results) has taken it; the screen it opened does
        // not take it again. The editor stays where it is and still sees
        // Back.
        let was = self.mode;
        if back {
            self.back();
            if self.mode == Mode::Title {
                return;
            }
        }
        let back = back && self.mode == was;
        match self.mode {
            Mode::Title => {
                let typed = |c| i.events.contains(&Event::Key(crate::input::Key::Char(c)));
                let tracks = typed(b'T');
                let daily = self.touch.pressed(Action::Daily)
                    || typed(b'D')
                    || i.events.iter().any(|e| pressed(e, &[], bind::PAD_DAILY));
                if self.has_last_crash() && (self.touch.pressed(Action::CopyReport) || typed(b'C'))
                {
                    self.copy_last_crash();
                } else if self.touch.pressed(Action::Start)
                    || typed(b'N')
                    || any(&[], bind::PAD_NEW_RUN)
                {
                    self.sfx.push(Sfx::Click);
                    self.start(i.entropy, false);
                } else if self.has_resume() && (confirm || self.touch.pressed(Action::ResumeRun)) {
                    self.sfx.push(Sfx::Click);
                    self.resume_saved();
                } else if confirm {
                    self.sfx.push(Sfx::Click);
                    self.start(i.entropy, false);
                } else if let Some(day) = self.today.filter(|_| daily) {
                    self.sfx.push(Sfx::Click);
                    self.start_daily(day);
                } else if self.touch.pressed(Action::Tracks) || tracks {
                    self.sfx.push(Sfx::Click);
                    self.open_tracks();
                } else if self.touch.pressed(Action::Demo) {
                    self.start(i.entropy, true);
                }
            }
            Mode::Building => {
                if self.resume.is_some() && self.demo.is_none() {
                    self.try_finish_resume();
                } else {
                    let key = (self.seed, 0, 0);
                    if self.road_refused(key) {
                        self.refuse_road(key);
                    } else if self.built(key) {
                        let started = RunState::new(self.seed, &mut Delivered(&self.cache));
                        match started {
                            Ok(run) => {
                                self.run = Some(run);
                                self.colour_from = self.stars.earned();
                                self.begin_race();
                            }
                            Err(_) => self.refuse_road(key),
                        }
                    }
                }
            }
            Mode::Racing => self.racing(delta, i, confirm, pause),
            Mode::Fork => self.forking(delta, i, confirm),
            Mode::Results => self.results(i, confirm),
            Mode::Editor => self.editing(i, back),
        }
    }

    /// A frame in the editor: its buttons, keys, pad and the map's touches.
    fn editing(&mut self, i: &Intents, back: bool) {
        let mut acts: Vec<Act> = self
            .touch
            .presses()
            .iter()
            .filter_map(|a| match a {
                Action::Edit(a) if !matches!(a, Act::Map | Act::Strip) => Some(*a),
                _ => None,
            })
            .collect();
        for e in &i.events {
            match *e {
                Event::FingerDown { index, x, y } | Event::FingerMoved { index, x, y } => {
                    if let Some(Action::Edit(on @ (Act::Map | Act::Strip))) =
                        self.touch.finger(index)
                    {
                        self.editor.touch(on, x, y, &self.layout);
                    }
                }
                Event::Key(_) | Event::Pad(_) => acts.extend(self.editor.key(e)),
                _ => {}
            }
        }
        if back {
            acts.push(Act::Back);
        }
        for a in acts {
            if self.mode != Mode::Editor {
                break;
            }
            let out = self.editor.act(a, self.builder.as_mut(), self.clock);
            self.carry_out(out);
        }
    }

    /// Whether there is a checkpoint to offer on the title.
    pub fn has_resume(&self) -> bool {
        self.resume.is_some()
    }

    /// Remember `c` for the title's Continue. Do not change the run cap
    /// by resuming a checkpoint made in the other edition.
    pub fn offer_resume(&mut self, c: crate::progress::Checkpoint) {
        if c.tier == self.tier {
            self.resume = Some(c);
        } else {
            self.note_resume_refused();
        }
    }

    fn retire_progress(&mut self) {
        self.resume = None;
        self.fx.push(Effect::ClearProgress);
    }

    fn tracks_progress(&self) -> bool {
        self.demo.is_none() && !self.custom.as_ref().is_some_and(|c| c.test)
    }

    /// Focus loss, background or shutdown: release controls, pause a live
    /// race and checkpoint it so another process can resume it.
    pub fn focus_lost(&mut self) -> Vec<Effect> {
        self.touch.release_all();
        self.held = Held::default();
        self.ramp = SteerRamp::default();
        self.sim_clock.reset();
        if self.mode == Mode::Racing && self.celebrate.take().is_some() {
            // A finish held on the road is decided but not yet saved: no
            // checkpoint covers it (the old one would offer the race
            // again), so a process killed now lost the run. End the hold:
            // a won run is saved, a fork gets its checkpoint below.
            self.race_over(true);
        }
        if self.mode == Mode::Racing && !self.paused && self.demo.is_none() {
            self.paused = true;
            self.fx.push(Effect::KeepScreenOn(false));
        }
        if self.tracks_progress() && matches!(self.mode, Mode::Racing | Mode::Fork) {
            if let Some(run) = &self.run {
                // A custom road must carry its code. If it cannot encode,
                // do not accidentally save it as a generated run.
                let layout = self.custom.as_ref().map(|c| c.layout.to_code()).transpose();
                if let Ok(layout) = layout {
                    if let Some(c) = crate::progress::Checkpoint::capture(
                        run,
                        self.attempt,
                        self.daily,
                        layout,
                        self.tier,
                    ) {
                        self.fx.push(Effect::SaveProgress(c.encode()));
                    }
                }
            }
        }
        if let Some(l) = self.mixer.silence() {
            self.fx.push(Effect::Loops(l));
        }
        self.fx.push(Effect::Redraw);
        std::mem::take(&mut self.fx)
    }

    /// Whether the results and pause offer FORK THIS TRACK: a player's race
    /// (not DEMO's), not a test drive of the draft itself.
    /// Never in the shareware edition, which has no editor (`tier.rs`).
    pub fn can_fork(&self) -> bool {
        !self.tier.is_shareware()
            && self.demo.is_none()
            && !self.custom.as_ref().is_some_and(|c| c.test)
    }

    /// Whether the run stopped at the shareware edition's cap (`tier.rs`):
    /// on the results screen at a fork rather than won or lost.
    pub fn shareware_ended(&self) -> bool {
        self.mode == Mode::Results
            && self
                .run
                .as_ref()
                .is_some_and(|r| r.phase() == RunPhase::Forking)
    }

    fn results(&mut self, i: &Intents, confirm: bool) {
        let any = |keys: &[_], pads: &[_]| i.events.iter().any(|e| pressed(e, keys, pads));
        let sel = self.results_sel;
        let top = if self.can_fork() { 2 } else { 1 };
        if any(bind::MENU_UP, bind::PAD_UP) {
            self.results_sel = (self.results_sel + 1).min(top);
        }
        if any(bind::MENU_DOWN, bind::PAD_DOWN) {
            self.results_sel = self.results_sel.saturating_sub(1);
        }
        if self.results_sel != sel {
            self.sfx.push(Sfx::Click);
        }
        let fork = self.touch.pressed(Action::ForkTrack) || (confirm && self.results_sel == 2);
        if fork && self.can_fork() {
            self.fork_this();
            return;
        }
        let retry = self.touch.pressed(Action::Retry) || (confirm && self.results_sel == 1);
        if retry && self.demo.is_none() {
            self.sfx.push(Sfx::Click);
            // Saturating: a resumed checkpoint's count is read from a file.
            let (seed, attempt, daily) = (self.seed, self.attempt.saturating_add(1), self.daily);
            match (self.custom.take(), daily) {
                (Some(c), _) => {
                    self.start_custom(c);
                    self.attempt = attempt;
                }
                // Another try of the same day's daily, counted as one.
                (None, Some(day)) => {
                    self.go_to_title();
                    self.start_daily(day);
                }
                (None, None) => {
                    self.go_to_title();
                    self.start_seed(seed, false);
                    self.attempt = attempt;
                }
            }
        } else if confirm || self.touch.pressed(Action::Continue) {
            self.sfx.push(Sfx::Click);
            if self.custom.as_ref().is_some_and(|c| c.test) {
                self.back_to_editor();
            } else {
                self.go_to_title();
            }
        }
    }

    fn back(&mut self) {
        match self.mode {
            Mode::Title => self.fx.push(Effect::Quit),
            // The finish being held ends, as a pause would end it.
            Mode::Racing if self.celebrate.is_some() => self.celebrate = Some(0.0),
            Mode::Racing => self.set_paused(!self.paused),
            Mode::Editor => {}
            // Leaving at a fork abandons the run, as QUIT from pause does.
            // A daily keeps what it cleared, the same as a finish or the
            // shareware cap.
            Mode::Fork => {
                self.save_run(Ending::Quit);
                self.daily_ended();
                self.go_to_title();
            }
            // A test drive's results say EDITOR and return there. Back is
            // that button (DESIGN §9.11). Any other results screen is done.
            Mode::Results if self.custom.as_ref().is_some_and(|c| c.test) => {
                self.sfx.push(Sfx::Click);
                self.back_to_editor();
            }
            _ => self.go_to_title(),
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.sfx.push(Sfx::Click);
        self.touch.release_all();
        // A pause steps no ticks, so the ramp never sees a release made
        // during it: a press after it is a new press and ramps again.
        self.ramp = SteerRamp::default();
        self.fx.push(Effect::KeepScreenOn(!paused));
        self.fx.push(Effect::Redraw);
    }

    /// Queue the current run for saving, unless DEMO drove it.
    fn save_run(&mut self, ending: Ending) {
        let (Some(run), None) = (&self.run, &self.demo) else {
            return;
        };
        // A custom race carries its layout as raced: with the proof whose
        // timers it raced under, or none for a free drive (a version 2 run
        // file, DESIGN §9.6).
        let layout = self.custom.as_ref().and_then(|c| {
            let raced = if c.timed {
                c.layout.clone()
            } else {
                c.layout.unproven()
            };
            raced.to_code().ok()
        });
        let kind = if layout.is_some() {
            "run-layout"
        } else {
            "run"
        };
        let f = RunFile {
            epoch: racer_sim::SIM_EPOCH,
            ending,
            replay: Replay::of(run),
            layout,
            daily: self.daily.map(daily::date),
        };
        let name = match self.attempt {
            0 => format!("{kind}-{:016x}.txt", f.replay.run_seed),
            n => format!("{kind}-{:016x}-{n}.txt", f.replay.run_seed),
        };
        // Retire before filing an ending: an interrupted shutdown must
        // not offer an already filed race again.
        if self.tracks_progress() {
            self.retire_progress();
        }
        self.fx.push(Effect::SaveRun {
            name,
            text: encode_run(&f),
        });
    }

    fn go_to_title(&mut self) {
        self.mode = Mode::Title;
        self.paused = false;
        self.demo = None;
        self.run = None;
        self.watch = None;
        self.ghost = None;
        self.ghost_note = None;
        self.custom = None;
        self.daily = None;
        self.resumed = false;
        self.celebrate = None;
        // A refused road is a road of the run being left; whoever sends
        // the player here for a refusal sets the note afterwards.
        self.road_note = None;
        self.results_sel = 0;
        self.touch.release_all();
        self.held = Held::default();
        self.fx.push(Effect::KeepScreenOn(false));
        self.fx.push(Effect::Redraw);
    }

    /// Start the attract sequence once, after loading saves and handling
    /// launch flags. Recovery messages must stay visible on the title.
    pub fn start_opening_demo(&mut self, entropy: u64) -> bool {
        if self.mode != Mode::Title
            || self.has_last_crash()
            || self.save_note.is_some()
            || self.road_note.is_some()
        {
            return false;
        }
        self.start(entropy, true);
        self.demo()
    }

    fn start(&mut self, entropy: u64, demo: bool) {
        self.attempt = 0;
        self.start_seed(mix64(entropy).max(1), demo);
    }

    /// Pick up the checkpoint offered on the title. The roads it drove are
    /// asked of the builder, which reads the track store and otherwise
    /// proves on a worker. This call does not prove: Building stays up
    /// until those roads are in hand, and then the log is driven back to
    /// the saved tick. A custom race carries its road and resumes at once.
    ///
    /// The roads come from [`Delivered`]: the cache the builder fills.
    /// A miss is a refusal, never a proof on this thread.
    fn resume_saved(&mut self) {
        let Some(keys) = self.resume.as_ref().map(crate::progress::tracks_needed) else {
            return;
        };
        if keys.iter().any(|k| self.road_refused(*k)) {
            self.fail_resume();
            return;
        }
        let pending: Vec<Key> = keys.into_iter().filter(|k| !self.built(*k)).collect();
        if pending.is_empty() {
            self.finish_resume();
            return;
        }
        let Some(seed) = self.resume.as_ref().map(|c| c.seed) else {
            return;
        };
        self.seed = seed;
        self.demo = None;
        for key in pending {
            self.request(key);
        }
        self.mode = Mode::Building;
        self.touch.release_all();
        self.fx.push(Effect::Redraw);
    }

    /// The builder has been polled this frame. Finish the resume once every
    /// road it needs is in hand, or give it up if one was refused.
    fn try_finish_resume(&mut self) {
        let Some(keys) = self.resume.as_ref().map(crate::progress::tracks_needed) else {
            return;
        };
        if keys.iter().any(|k| self.road_refused(*k)) {
            self.fail_resume();
            return;
        }
        if keys.iter().all(|k| self.built(*k)) {
            self.finish_resume();
        }
    }

    /// Drive the checkpoint's log back to the saved tick. Every generated
    /// road it names is already in the cache, so this does not prove.
    fn finish_resume(&mut self) {
        let Some(c) = self.resume.take() else {
            return;
        };
        let custom = match &c.layout {
            Some(code) => {
                let Some(layout) = racer_sim::layout::Layout::from_code(code).ok() else {
                    self.fail_resume();
                    return;
                };
                match crate::custom::Custom::of(layout, None, false) {
                    Ok(custom) => Some(custom),
                    Err(_) => {
                        self.fail_resume();
                        return;
                    }
                }
            }
            None => None,
        };
        let restored = crate::progress::restore(&c, &mut Delivered(&self.cache));
        match restored {
            Ok(run) => {
                self.seed = c.seed;
                self.attempt = c.attempt;
                self.daily = c.daily;
                self.custom = custom;
                self.demo = None;
                self.run = Some(run);
                self.colour_from = self.stars.earned();
                self.present_resumed();
            }
            Err(_) => self.fail_resume(),
        }
    }

    fn fail_resume(&mut self) {
        self.retire_progress();
        if self.mode != Mode::Title {
            self.go_to_title();
        } else {
            self.run = None;
            self.custom = None;
        }
        self.note_resume_refused();
    }

    /// Put a restored run on screen. Not [`begin_race`]: the daily try was
    /// counted when the race first began, and the run is already under way.
    fn present_resumed(&mut self) {
        if self.run.is_none() {
            return;
        }
        self.resumed = true;
        self.retire_last_crash();
        let Some(run) = &self.run else { return };
        let phase = run.phase();
        let index = run.index();
        let branch = run.branch();
        let ntracks = run.tracks();
        let tick = run.race().tick();
        let splits = run.race().splits().len();
        let track = run.race().track().clone();
        let watch = Watch::new(run.race());
        let biome = match &self.custom {
            Some(c) => c.layout.biome,
            None => Biome::of_track(index),
        };
        let ghost_key = match &self.custom {
            Some(c) => c.ghost_key(),
            None => (self.seed, index, branch),
        };
        let ghost_mode = GhostMode::of_track(&track);
        if self.demo.is_none() {
            self.ghosts.touch(ghost_key, ghost_mode);
        }
        let ghost = self.ghosts.get(ghost_key, ghost_mode).and_then(|g| {
            let mut ghost = GhostRun::new(track.clone(), g)?;
            for _ in 0..tick {
                if !ghost.racing() {
                    break;
                }
                ghost.step();
            }
            Some(ghost)
        });
        self.biome = biome;
        self.decor = Decor::new(&track, biome);
        self.watch = Some(watch);
        self.gates_seen = splits;
        self.ghost = if phase == RunPhase::Racing {
            ghost
        } else {
            None
        };
        self.ghost_note = None;
        self.road_note = None;
        self.sim_clock.reset();
        self.ramp = SteerRamp::default();
        self.touch.release_all();
        if phase == RunPhase::Forking {
            // The live run asked for both roads when this track began
            // (`begin_race`); this process never did, and the fork offers
            // nothing until both are built. A fork the shareware cap stops
            // at goes to the results on the frame it is reached, so a
            // checkpoint is never left at one.
            for b in 0..2 {
                self.request((self.seed, index + 1, b));
            }
            self.mode = Mode::Fork;
            self.fork_sel = 0;
            self.paused = false;
            self.fx.push(Effect::KeepScreenOn(false));
            self.fx.push(Effect::Redraw);
            return;
        }
        if phase != RunPhase::Racing {
            self.fail_resume();
            return;
        }
        if index + 1 < ntracks && !self.ends_at_fork(index as usize + 1) {
            for b in 0..2 {
                self.request((self.seed, index + 1, b));
            }
        }
        self.mode = Mode::Racing;
        self.paused = false;
        self.fx.push(Effect::KeepScreenOn(true));
        self.fx.push(Effect::Redraw);
    }

    /// Start a run of `seed`: a new one, or the same again (RETRY SEED; a
    /// daily seed later). The same seed is the same tracks, so whatever was
    /// already built is used at once.
    pub fn start_seed(&mut self, seed: u64, demo: bool) {
        if self.road_refused((seed, 0, 0)) {
            // Already refused once. Asking again would not be asked: the
            // builder has the key, and the answer does not change.
            self.seed = seed;
            self.go_to_title();
            self.road_note = Some("COULD NOT PROVE THIS ROAD".into());
            return;
        }
        self.save_note = None;
        self.resumed = false;
        if !demo {
            self.retire_progress();
        }
        self.seed = seed;
        self.forget_tracks(seed);
        self.road_note = None;
        self.request((seed, 0, 0));
        self.mode = Mode::Building;
        self.demo = demo.then_some(Demo {
            bot: None,
            fork_wait: DEMO_FORK_WAIT,
        });
        self.touch.release_all();
        self.fx.push(Effect::Redraw);
    }

    /// Drop the built tracks a run of `seed` cannot race: keep `seed`'s
    /// (this run, or the same seed again), today's daily and the editor's
    /// FROM SEED road. Without this the cache held every track of every run
    /// in the session (tens of KB each, about 30 MB after a hundred runs).
    /// A track asked for again comes back through the builder, which reads
    /// the track store.
    fn forget_tracks(&mut self, seed: u64) {
        let daily = self.today.map(daily::daily_seed);
        let fork = self.editor.pending_fork;
        let keep = |k: Key| k.0 == seed || Some(k.0) == daily || Some(k) == fork;
        self.cache.retain(keep);
        self.ready.retain(|&k| keep(k));
    }

    /// Race `c`'s layout alone, at once: a custom race (DESIGN §9.6).
    pub fn start_custom(&mut self, c: Custom) {
        self.go_to_title();
        if !c.test {
            self.retire_progress();
        }
        self.attempt = 0;
        self.seed = c.layout.hash();
        self.run = Some(RunState::single(self.seed, c.track.clone(), CUSTOM_LOADOUT));
        self.colour_from = self.stars.earned();
        self.custom = Some(c);
        self.begin_race();
    }

    /// The ghost store's key for the track being raced, and the race's
    /// mode: timed on a track with a timer (every generated track, a proven
    /// layout), free drive otherwise.
    fn track_key(&self) -> Option<(TrackKey, GhostMode)> {
        let run = self.run.as_ref()?;
        let key = match &self.custom {
            Some(c) => c.ghost_key(),
            None => (self.seed, run.index(), run.branch()),
        };
        Some((key, GhostMode::of_track(run.race().track())))
    }

    fn begin_race(&mut self) {
        let Some(run) = &self.run else { return };
        let index = run.index();
        let branch = run.branch();
        // A generated road with no timer did not pass the prover. A custom
        // free drive is allowed to be untimed; this is not one.
        let bare = self.custom.is_none() && run.race().track().allot_ticks().is_empty();
        if bare {
            self.go_to_title();
            self.unproven.insert((self.seed, index, branch));
            self.road_note = Some("COULD NOT PROVE THIS ROAD".into());
            self.fx.push(Effect::Redraw);
            return;
        }
        self.retire_last_crash();
        // The first race of a daily is a try of it: counted and saved now,
        // and its number names the run file.
        if let (0, Some(day), None) = (index, self.daily, &self.demo) {
            self.attempt = self.daily_record.start(day);
            self.fx.push(Effect::SaveDaily {
                text: self.daily_record.encode(),
            });
        }
        let Some((key, ghost_mode)) = self.track_key() else {
            return;
        };
        if let Some(run) = &self.run {
            let track = run.race().track().clone();
            self.carry_ghost(key, ghost_mode, &track, index);
        }
        // A road refused at the fork just left is behind the player now.
        self.road_note = None;
        let Some(run) = &self.run else { return };
        let track = run.race().track().clone();
        self.watch = Some(Watch::new(run.race()));
        self.biome = match &self.custom {
            Some(c) => c.layout.biome,
            None => Biome::of_track(index),
        };
        self.decor = Decor::new(&track, self.biome);
        if self.demo.is_none() {
            // Raced again: the store keeps it past tracks not raced since.
            self.ghosts.touch(key, ghost_mode);
        }
        self.ghost = match (&self.demo, self.ghosts.get(key, ghost_mode)) {
            (None, Some(g)) => GhostRun::new(track.clone(), g),
            _ => None,
        };
        self.ghost_note = None;
        self.celebrate = None;
        self.gates_seen = 0;
        if let Some(d) = &mut self.demo {
            let plan = HumanPlan::new(&track, run.race().params());
            d.bot = Some(HumanBot::new(plan, substream(self.seed, index as u64)));
            d.fork_wait = DEMO_FORK_WAIT;
        }
        // A run the shareware edition stops at the coming fork never races
        // either side of it.
        if index + 1 < run.tracks() && !self.ends_at_fork(index as usize + 1) {
            for b in 0..2 {
                self.request((self.seed, index + 1, b));
            }
        }
        self.mode = Mode::Racing;
        self.paused = false;
        self.sim_clock.reset();
        // The fork stepped no ticks, so a steer held into the last finish
        // would still be at full lock: a new race's first press ramps.
        self.ramp = SteerRamp::default();
        self.touch.release_all();
        self.fx.push(Effect::KeepScreenOn(true));
        self.fx.push(Effect::Redraw);
    }

    /// Whether the run on screen stops at the fork after `tracks_done`
    /// tracks: a player's generated run in the shareware edition, at its
    /// cap (`tier.rs`). DEMO and custom races are never capped.
    fn ends_at_fork(&self, tracks_done: usize) -> bool {
        self.demo.is_none() && self.custom.is_none() && self.tier.run_capped(tracks_done)
    }

    /// Ask for a track unless it is already built.
    fn request(&mut self, key: Key) {
        if !self.built(key) {
            self.builder.request(key);
        }
    }

    /// Bring another sim epoch's ghost for this track into this one before
    /// it is raced ([`GhostStore::carry`]): its log driven on the track as
    /// built now, kept if it finishes, dropped if not, and the file written
    /// either way. A carried timed drive is a finish this build makes on
    /// this road, so its stars are offered too. Never for DEMO, which
    /// neither shows nor saves a ghost.
    fn carry_ghost(&mut self, key: TrackKey, mode: GhostMode, track: &Arc<Track>, index: u32) {
        if self.demo.is_some() {
            return;
        }
        match self.ghosts.carry(key, mode, track) {
            Carry::Nothing => return,
            Carry::Kept(race) if mode == GhostMode::Timed => {
                let (_, improved) = self.stars.offer(key, stars::rate(index, race.min_margin()));
                if improved {
                    self.fx.push(Effect::SaveStars {
                        text: self.stars.encode(),
                    });
                }
            }
            Carry::Kept(_) | Carry::Dropped => {}
        }
        self.fx.push(Effect::SaveGhosts {
            text: self.ghosts.encode(racer_sim::SIM_EPOCH),
        });
    }

    /// The player finished the track: keep the race as its ghost if it is
    /// the best there, and have the store written if so. Never for DEMO.
    fn record_best(&mut self) {
        let Some((key, mode)) = self.track_key() else {
            return;
        };
        let (Some(run), None) = (&self.run, &self.demo) else {
            return;
        };
        let Some(g) = Ghost::of(run.race(), run.loadout()) else {
            return;
        };
        if self.ghosts.offer(key, mode, g) {
            self.fx.push(Effect::SaveGhosts {
                text: self.ghosts.encode(racer_sim::SIM_EPOCH),
            });
        }
    }

    /// The player finished a timed track: keep the star count if it is the
    /// best there. Never for DEMO, and never for a free drive.
    fn record_stars(&mut self) {
        if self.demo.is_some() {
            self.star_mark = None;
            return;
        }
        let Some((key, racer_sim::ghost::Mode::Timed)) = self.track_key() else {
            self.star_mark = None;
            return;
        };
        let Some(run) = &self.run else {
            return;
        };
        let earned = stars::rate(run.index(), run.race().min_margin());
        let (best, improved) = self.stars.offer(key, earned);
        self.star_mark = Some(stars::Mark {
            earned,
            best,
            improved,
        });
        if improved {
            self.fx.push(Effect::SaveStars {
                text: self.stars.encode(),
            });
        }
    }

    /// Touch and every other device, combined.
    fn controls(&self, i: &Intents) -> Controls {
        let t = &self.touch;
        Controls {
            left: t.held(Action::Left),
            right: t.held(Action::Right),
            brake: t.held(Action::Brake) || (self.modern_touch && t.drive_brake()),
            drift: t.held(Action::Drift) || (self.modern_touch && t.drive_drift()),
            stick: if self.modern_touch {
                t.drive_axis()
            } else {
                0.0
            },
        }
        .or(Controls::held(i))
    }

    fn racing(&mut self, delta: f64, i: &Intents, confirm: bool, pause: bool) {
        let pause = pause || self.touch.pressed(Action::Pause);
        if pause && self.celebrate.is_some() {
            // The finish is already decided and the sim has stopped: a
            // pause ends the hold (below), so the run is saved with its
            // ending rather than left behind a pause menu whose QUIT
            // would file a won run as quit.
            self.celebrate = Some(0.0);
        } else if pause {
            self.set_paused(!self.paused);
            return;
        }
        if self.paused {
            if confirm || self.touch.pressed(Action::Resume) {
                self.set_paused(false);
            } else if self.touch.pressed(Action::Quit) {
                self.sfx.push(Sfx::Click);
                self.save_run(Ending::Quit);
                self.daily_ended();
                if self.custom.as_ref().is_some_and(|c| c.test) {
                    self.back_to_editor();
                } else {
                    self.go_to_title();
                }
            } else if self.touch.pressed(Action::ForkTrack) && self.can_fork() {
                // Saved as QUIT (DESIGN §9.11). A daily keeps the tracks
                // it cleared, as QUIT and Back at a fork do, before the
                // run is dropped for the editor.
                self.save_run(Ending::Quit);
                self.daily_ended();
                self.fork_this();
            }
            return;
        }
        if let Some(left) = self.celebrate {
            // The finish is already decided and recorded: keep the road,
            // ghost, background and star mark still until the hold ends.
            let skip = confirm || self.touch.pressed(Action::Drive);
            let left = left - delta;
            if left > 0.0 && !skip {
                self.celebrate = Some(left);
                return;
            }
            self.celebrate = None;
            self.race_over(true);
            return;
        }
        let controls = self.controls(i);
        let player = controls.quantise();
        let Some(run) = &mut self.run else { return };
        self.sim_clock.add(delta);
        let mut last = player;
        while self.sim_clock.take() {
            let input = match self.demo.as_mut().and_then(|d| d.bot.as_mut()) {
                Some(bot) => bot.input(run.race()),
                None => self.ramp.shape(player, controls.left != controls.right),
            };
            run.step(input);
            // The ghost takes its tick beside the player's, from its own log.
            if let Some(g) = &mut self.ghost {
                g.step();
            }
            let splits = run.race().splits();
            while self.gates_seen < splits.len() {
                let k = self.gates_seen;
                self.gates_seen += 1;
                if let Some(at) = self.ghost.as_ref().and_then(|g| g.split(k)) {
                    let d = i64::from(splits[k]) - i64::from(at);
                    self.ghost_note = Some((d, splits[k] + GHOST_NOTE_TICKS));
                }
            }
            if let Some(w) = &mut self.watch {
                w.step(run.race(), &mut self.sfx);
            }
            last = input;
            let car = run.race().car();
            let k = run.race().track().segment_at(car.z).curvature();
            self.bg += k * car.v * DT * BG_PX_PER_RAD;
            if run.phase() != RunPhase::Racing {
                break;
            }
        }
        self.held = if self.demo.is_some() {
            held_of(last)
        } else {
            Held {
                left: controls.left || player.steer_level() < 0,
                right: controls.right || player.steer_level() > 0,
                brake: controls.brake,
                drift: controls.drift,
            }
        };
        let phase = run.phase();
        let timed = !run.race().track().allot_ticks().is_empty();
        let done = run.results().len();
        if matches!(phase, RunPhase::Forking | RunPhase::Won) {
            // A terminal finish is no longer resumable, even during its
            // presentation hold, before the result replay is written.
            if self.tracks_progress() && (phase == RunPhase::Won || self.ends_at_fork(done)) {
                self.retire_progress();
            }
            self.record_best();
            self.record_stars();
        } else if phase == RunPhase::Lost {
            self.star_mark = None;
        }
        // The stars stay on the road after a timed finish. The sim has
        // stopped. A new tap, or the hold running out, opens the fork.
        // The benchmark (`fixed_forks`) and a free drive skip it.
        let party =
            timed && !self.fixed_forks && matches!(phase, RunPhase::Forking | RunPhase::Won);
        if party {
            let skip = confirm || self.touch.pressed(Action::Drive);
            if phase == RunPhase::Won || self.ends_at_fork(done) {
                self.sfx.retain(|s| *s != Sfx::Chime);
                self.sfx.push(Sfx::Win);
            }
            if !skip {
                self.celebrate = Some(CELEBRATE_SECS);
                return;
            }
        }
        self.race_over(party);
    }

    /// Leave the race on screen once it is decided: to the fork, or to the
    /// results with the run saved. `party` says the finish was held on the
    /// road and its fanfare already played. Nothing while it is still going.
    fn race_over(&mut self, party: bool) {
        let Some(run) = &self.run else { return };
        let phase = run.phase();
        let done = run.results().len();
        match phase {
            RunPhase::Racing => {}
            RunPhase::Forking if self.ends_at_fork(done) => {
                // The shareware edition ends here, saved and scored as far
                // as it went. The run file reads as a run stopped at a
                // fork, so the format does not change. The fanfare already
                // played over the stars when there was a hold.
                if !party {
                    self.sfx.retain(|s| *s != Sfx::Chime);
                    self.sfx.push(Sfx::Win);
                }
                self.mode = Mode::Results;
                self.paused = false;
                self.touch.release_all();
                self.fx.push(Effect::KeepScreenOn(false));
                self.save_run(Ending::Quit);
                self.daily_ended();
            }
            RunPhase::Forking => {
                self.mode = Mode::Fork;
                self.paused = false;
                self.fork_sel = 0;
                self.touch.release_all();
                self.fx.push(Effect::KeepScreenOn(false));
            }
            RunPhase::Won | RunPhase::Lost => {
                let ending = if phase == RunPhase::Won {
                    Ending::Won
                } else {
                    Ending::Lost
                };
                // The fanfare or the sting stands in for the last chime.
                // A held finish already played the win over the stars.
                if !party {
                    self.sfx.retain(|s| *s != Sfx::Chime);
                    self.sfx.push(if ending == Ending::Won {
                        Sfx::Win
                    } else {
                        Sfx::TimeUp
                    });
                }
                self.mode = Mode::Results;
                self.paused = false;
                self.touch.release_all();
                self.fx.push(Effect::KeepScreenOn(false));
                self.save_run(ending);
                self.daily_ended();
            }
        }
    }

    fn forking(&mut self, delta: f64, i: &Intents, confirm: bool) {
        let any = |keys| i.events.iter().any(|e| pressed(e, keys, &[]));
        let pad_any = |pads| i.events.iter().any(|e| pressed(e, &[], pads));
        let sel = self.fork_sel;
        if any(bind::MENU_LEFT) || pad_any(bind::PAD_LEFT) {
            self.fork_sel = 0;
        }
        if any(bind::MENU_RIGHT) || pad_any(bind::PAD_RIGHT) {
            self.fork_sel = 1;
        }
        if self.fork_sel != sel {
            self.sfx.push(Sfx::Click);
        }
        if !self.fork_ready() {
            return;
        }
        let pick = if let Some(d) = &mut self.demo {
            d.fork_wait -= delta;
            let salt = match (&self.run, self.fixed_forks) {
                (Some(run), true) => u64::from(run.index()),
                _ => self.clock.to_bits(),
            };
            (d.fork_wait <= 0.0).then(|| (mix64(self.seed ^ salt) & 1) as u8)
        } else if self.touch.pressed(Action::PickEasy) {
            Some(0)
        } else if self.touch.pressed(Action::PickHard) {
            Some(1)
        } else if confirm {
            Some(self.fork_sel)
        } else {
            None
        };
        if let Some(b) = pick {
            let key = (
                self.seed,
                self.run.as_ref().map(|r| r.index() + 1).unwrap_or(0),
                b,
            );
            if self.road_refused(key) {
                self.road_note = Some("COULD NOT PROVE THIS ROAD".into());
                self.sfx.push(Sfx::Click);
                self.fx.push(Effect::Redraw);
                return;
            }
            self.sfx.push(Sfx::Click);
            let taken = self
                .run
                .as_mut()
                .map(|run| run.fork(b, &mut Delivered(&self.cache)));
            match taken {
                Some(Ok(true)) => self.begin_race(),
                Some(Err(_)) => self.refuse_road(key),
                Some(Ok(false)) | None => {}
            }
        }
    }
}

/// Tracks the builder has already delivered. A miss is a refusal, so a
/// frame never calls the solver: proving runs on the builder threads, and
/// the track store is read there first.
struct Delivered<'a>(&'a TrackCache);

impl racer_sim::run::Tracks for Delivered<'_> {
    fn track(
        &mut self,
        run_seed: u64,
        index: u32,
        branch: u8,
    ) -> Result<Arc<Track>, racer_sim::solver::Unproven> {
        self.0
            .get(run_seed, index, branch)
            .ok_or(racer_sim::solver::Unproven {
                failures: Vec::new(),
            })
    }
}

/// What a bot's input would look like held on the pad.
fn held_of(i: Input) -> Held {
    Held {
        left: i.steer_level() < 0,
        right: i.steer_level() > 0,
        brake: i.brake(),
        drift: i.drift(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{Inline, Key};
    use crate::input::Key as K;
    use crate::tier::Tier;
    use racer_sim::track::fixtures;

    /// A builder that hands out the drag strip with `allot` seconds per
    /// section.
    fn game(allot: f64) -> Game {
        Game::new(Box::new(Inline::new(move |_| {
            let mut t = fixtures::drag_strip();
            let n = t.checkpoints().len();
            t.set_allotments(vec![racer_sim::ticks(allot); n]);
            t
        })))
    }

    /// A builder that hands out two gates' worth of straight road.
    fn two_gates() -> Game {
        Game::new(Box::new(Inline::new(|_| {
            let mut b = racer_sim::track::Builder::new();
            b.straight(60)
                .checkpoint()
                .straight(60)
                .checkpoint()
                .straight(20);
            let mut t = b.build();
            t.set_allotments(vec![racer_sim::ticks(30.0); 2]);
            t
        })))
    }

    fn sounds(fx: &[Effect]) -> Vec<Sfx> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Sound(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    fn loops(fx: &[Effect]) -> Option<Loops> {
        fx.iter().rev().find_map(|e| match e {
            Effect::Loops(l) => Some(*l),
            _ => None,
        })
    }

    fn frame(g: &mut Game, events: Vec<Event>, keys: Vec<K>) -> Vec<Effect> {
        let i = Intents {
            events,
            keys_held: keys,
            window: (1080, 2400),
            entropy: 42,
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i)
    }

    fn start(g: &mut Game) {
        frame(g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Building);
        frame(g, vec![], vec![]);
        frame(g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Racing);
    }

    #[test]
    fn the_first_frame_sizes_the_buffer_from_the_window() {
        let mut g = game(30.0);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(fx.contains(&Effect::Buffer { w: 180, h: 400 }));
        assert_eq!(g.layout.h, 400);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Buffer { .. })));
    }

    #[test]
    fn title_builds_then_races_and_the_car_moves_on_auto_throttle() {
        let mut g = game(30.0);
        start(&mut g);
        for _ in 0..60 {
            frame(&mut g, vec![], vec![K::Right]);
        }
        let race = g.run.as_ref().unwrap().race();
        assert!(race.car().z > 5.0, "auto-throttle moved the car");
        assert!(race.car().x > 0.0, "steered right");
        assert!(g.held.right && !g.held.left);
        // About a second of frames is about 120 ticks.
        assert!((115..=125).contains(&race.tick()), "{}", race.tick());
    }

    #[test]
    fn leaving_the_app_keeps_the_race_and_the_title_can_resume_it() {
        // The same generator the checkpoint is rebuilt with. A stand-in
        // track would not be the road the seed names.
        let proving = || {
            use racer_sim::run::Tracks;
            Game::new(Box::new(Inline::new(|k: Key| {
                racer_sim::run::Generate
                    .track(k.0, k.1, k.2)
                    .expect("proves")
                    .as_ref()
                    .clone()
            })))
        };
        let mut g = proving();
        start(&mut g);
        for _ in 0..20 {
            frame(&mut g, vec![], vec![K::Right]);
        }
        let hash = racer_sim::run::state_hash(g.run.as_ref().unwrap());
        let tick = g.run.as_ref().unwrap().race().tick();
        let z = g.run.as_ref().unwrap().race().car().z;
        let fx = g.focus_lost();
        assert!(g.paused);
        let text = fx.iter().find_map(|e| match e {
            Effect::SaveProgress(text) => Some(text.clone()),
            _ => None,
        });
        let text = text.expect("the race was written down");
        let crate::progress::Read::Checkpoint(c) = crate::progress::read(&text) else {
            panic!("not a checkpoint");
        };

        let mut again = proving();
        again.offer_resume(c);
        let art = crate::sprites::Art::shared();
        let mut canvas = crate::raster::Canvas::new(180, 320);
        let buttons = crate::screens::frame(&mut again, &mut canvas, art);
        let resume = buttons
            .iter()
            .find(|b| b.action == Action::ResumeRun)
            .expect("RESUME is on the title");
        let (x, y) = (
            (resume.rect.x + resume.rect.w / 2) as f32,
            (resume.rect.y + resume.rect.h / 2) as f32,
        );
        again.set_buttons(buttons);
        frame(
            &mut again,
            vec![Event::FingerDown { index: 0, x, y }],
            vec![],
        );
        assert_eq!(
            again.mode,
            Mode::Building,
            "the tap asks for the road and does not prove it"
        );
        frame(&mut again, vec![], vec![]);
        assert_eq!(again.mode, Mode::Racing);
        assert!(!again.paused);
        let run = again.run.as_ref().unwrap();
        assert_eq!(racer_sim::run::state_hash(run), hash);
        assert_eq!(run.race().tick(), tick);
        assert_eq!(run.race().car().z, z);

        // Quitting writes the run and drops the checkpoint.
        frame(&mut again, vec![Event::Back], vec![]);
        again.set_buttons(vec![crate::touch::Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Quit,
        }]);
        let fx = frame(
            &mut again,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        let retire = fx
            .iter()
            .position(|e| matches!(e, Effect::ClearProgress))
            .unwrap();
        let replay = fx
            .iter()
            .position(|e| matches!(e, Effect::SaveRun { .. }))
            .unwrap();
        assert!(retire < replay);
        assert!(!again.has_resume());
        assert!(!again
            .focus_lost()
            .iter()
            .any(|e| matches!(e, Effect::SaveProgress(_))));
    }

    fn same_run(live: &Game, resumed: &Game) {
        use racer_sim::run::state_hash;
        assert_eq!(live.mode, resumed.mode);
        let a = live.run.as_ref().unwrap();
        let b = resumed.run.as_ref().unwrap();
        assert_eq!(state_hash(a), state_hash(b));
        assert_eq!(a.race().tick(), b.race().tick());
        assert_eq!(a.log(), b.log());
        assert_eq!(a.results(), b.results());
        assert_eq!(a.loadout(), b.loadout());
        assert_eq!(Replay::of(a), Replay::of(b));
    }

    fn suspend_twice(g: &mut Game) -> crate::progress::Checkpoint {
        let save = |g: &mut Game| {
            let fx = g.focus_lost();
            assert!(!fx.contains(&Effect::ClearProgress));
            assert!(run_names(&fx).is_empty());
            fx.into_iter()
                .find_map(|e| match e {
                    Effect::SaveProgress(text) => Some(text),
                    _ => None,
                })
                .unwrap()
        };
        let text = save(g);
        assert_eq!(save(g), text, "repeated suspension");
        let crate::progress::Read::Checkpoint(c) = crate::progress::read(&text) else {
            panic!("invalid save")
        };
        c
    }

    fn restart(g: &mut Game, live: &Game) {
        let c = suspend_twice(g);
        assert_eq!(c.forking, live.mode == Mode::Fork);
        let (mut fresh, keys) = asked_game(live.tier);
        fresh.offer_resume(c);
        fresh.resume_saved();
        frame(&mut fresh, vec![], vec![]);
        same_run(live, &fresh);
        assert!(keys
            .borrow()
            .iter()
            .all(|k| !live.tier.run_capped(k.1 as usize)));
        *g = fresh;
    }

    #[test]
    fn restarting_on_both_sides_of_each_fork_keeps_upgrades_caps_and_replay() {
        use racer_sim::upgrade::{fork_upgrades, Loadout};

        // Choose a seed where taking right then left stacks the same upgrade.
        let seed = (1..100)
            .find(|&s| fork_upgrades(s, 1)[1] == fork_upgrades(s, 2)[0])
            .unwrap();
        for tier in [Tier::Full, Tier::Shareware] {
            let (mut live, _) = asked_game(tier);
            let (mut resumed, _) = asked_game(tier);
            for g in [&mut live, &mut resumed] {
                g.start_seed(seed, false);
                frame(g, vec![], vec![]);
            }
            let mut expected = Loadout::BASE;
            let count = if tier.is_shareware() {
                crate::tier::SHAREWARE_TRACKS
            } else {
                racer_sim::gen::difficulty::TRACKS as usize
            };
            for index in 1..count {
                race_on(&mut live, 0);
                race_on(&mut resumed, 0);
                assert_eq!(live.mode, Mode::Fork);
                restart(&mut resumed, &live);

                let branch = index % 2;
                expected = expected.with(fork_upgrades(seed, index as u32)[branch]);
                for g in [&mut live, &mut resumed] {
                    g.fork_sel = branch as u8;
                    frame(g, vec![Event::Key(K::Enter)], vec![]);
                    assert_eq!(g.mode, Mode::Racing);
                }
                restart(&mut resumed, &live);
                assert_eq!(resumed.run.as_ref().unwrap().loadout(), expected);
            }
            let finish = |g: &mut Game| {
                let fx = race_on(g, usize::MAX);
                assert_eq!(g.mode, Mode::Results);
                assert_eq!(g.shareware_ended(), tier.is_shareware());
                assert_eq!(g.run.as_ref().unwrap().results().len(), count);
                assert_eq!(
                    endings(&fx),
                    [if tier.is_shareware() {
                        Ending::Quit
                    } else {
                        Ending::Won
                    }]
                );
                fx.into_iter()
                    .filter(|e| matches!(e, Effect::SaveRun { .. }))
                    .collect::<Vec<_>>()
            };
            assert_eq!(finish(&mut live), finish(&mut resumed));
            same_run(&live, &resumed);
        }
    }

    #[test]
    fn continuing_a_daily_after_utc_midnight_keeps_the_same_attempt_score_and_replay() {
        let midnight = 20_745.0 * 86_400.0;
        let day = daily::day_of(midnight - 1.0);
        let third_try = || {
            let mut g = game(30.0);
            g.tier = Tier::Shareware;
            g.today = Some(day);
            g.daily_record.start(day);
            g.daily_record.start(day);
            start_daily_racing(&mut g, day);
            for _ in 0..20 {
                frame(&mut g, vec![], vec![K::Right]);
            }
            g
        };
        let mut live = third_try();
        let c = suspend_twice(&mut third_try());
        let mut resumed = game(30.0);
        resumed.tier = Tier::Shareware;
        resumed.load_daily(&live.daily_record.encode());
        assert_eq!(c.attempt, 2);
        resumed.offer_resume(c);
        for g in [&mut live, &mut resumed] {
            g.tick(
                0.0,
                &Intents {
                    today: Some(daily::day_of(midnight)),
                    ..Intents::default()
                },
            );
        }
        frame(&mut resumed, vec![Event::Key(K::Enter)], vec![]);
        let fx = frame(&mut resumed, vec![], vec![]);
        assert_eq!(resumed.mode, Mode::Racing);
        assert_eq!(resumed.daily_record, live.daily_record);
        assert_eq!(resumed.daily, Some(day));
        assert_eq!(resumed.attempt, 2);
        assert_eq!(resumed.today, Some(day + 1));
        same_run(&live, &resumed);
        assert!(!fx.iter().any(|e| matches!(e, Effect::SaveDaily { .. })));

        let mut result_effects = Vec::new();
        for _ in 0..4000 {
            let events = vec![Event::Key(K::Enter)]; // choose the easy fork, skip the finish hold
            let a = frame(&mut live, events.clone(), vec![]);
            let b = frame(&mut resumed, events, vec![]);
            same_run(&live, &resumed);
            if live.mode == Mode::Results {
                let saved = |fx: Vec<Effect>| {
                    fx.into_iter()
                        .filter(|e| {
                            matches!(
                                e,
                                Effect::SaveRun { .. }
                                    | Effect::SaveDaily { .. }
                                    | Effect::ClearProgress
                            )
                        })
                        .collect::<Vec<_>>()
                };
                result_effects = saved(a);
                assert_eq!(result_effects, saved(b));
                break;
            }
        }
        assert_eq!(live.mode, Mode::Results);
        assert_eq!(live.daily_record.tries, 3);
        assert_eq!(resumed.daily_record.on(day + 1).tries, 0);
        assert_eq!(resumed.daily_best(), None);
        assert_eq!(live.daily_record.best.unwrap().cleared, 2);
        assert_eq!(live.daily_record, resumed.daily_record);
        assert!(matches!(
            result_effects.first(),
            Some(Effect::ClearProgress)
        ));
        let replay = result_effects
            .iter()
            .find_map(|e| match e {
                Effect::SaveRun { name, text } => {
                    assert!(name.ends_with("-2.txt"));
                    Some(racer_sim::replay::decode_run(text).unwrap())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(replay.daily, Some(daily::date(day)));
        assert_eq!(replay.replay, Replay::of(live.run.as_ref().unwrap()));
    }

    #[test]
    fn a_new_race_retires_the_offer_but_demo_and_editor_test_drives_leave_it_alone() {
        let mut live = game(30.0);
        start(&mut live);
        let c = crate::progress::Checkpoint::capture(
            live.run.as_ref().unwrap(),
            0,
            None,
            None,
            Tier::Full,
        )
        .unwrap();
        let mut wrong_edition = game(30.0);
        wrong_edition.tier = Tier::Shareware;
        wrong_edition.offer_resume(c.clone());
        assert!(!wrong_edition.has_resume());

        let mut g = game(30.0);
        g.offer_resume(c.clone());
        assert!(g.start_opening_demo(42));
        assert_eq!(g.seed, c.seed); // even a demo of the same road is not a Continue
        let fx = frame(&mut g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        assert!(g.demo() && g.has_resume());
        assert!(!fx.contains(&Effect::ClearProgress));
        assert_suspension_writes_no_run_or_checkpoint(&mut g);
        assert_eq!(g.resume.as_ref(), Some(&c));
        frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert!(g.has_resume());

        let layout = racer_sim::layout::bundled::layouts().remove(0);
        g.start_custom(crate::custom::Custom::of(layout.clone(), None, true).unwrap());
        assert!(g.has_resume());
        assert_suspension_writes_no_run_or_checkpoint(&mut g);
        assert_eq!(g.resume.as_ref(), Some(&c));
        g.start_custom(crate::custom::Custom::of(layout, None, false).unwrap());
        let fx = frame(&mut g, vec![], vec![]);
        assert!(!g.has_resume());
        assert!(fx.contains(&Effect::ClearProgress));

        let mut g = game(30.0);
        g.offer_resume(c);
        let fx = frame(&mut g, vec![Event::Key(K::Char(b'N'))], vec![]);
        assert_eq!(g.mode, Mode::Building);
        assert!(!g.has_resume());
        assert!(fx.contains(&Effect::ClearProgress));
    }

    #[test]
    fn a_refused_resume_says_could_not_resume_not_saved_data() {
        use racer_sim::run::{Generate, TrackCache, Tracks};
        let mut cache = TrackCache::new();
        let mut run = RunState::new(5, &mut cache).expect("proves");
        for _ in 0..200 {
            run.step(racer_sim::input::Input::NEUTRAL);
        }
        let mut c = crate::progress::Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        c.state ^= 1; // rebuilds a race other than the one left
        let mut g = Game::new(Box::new(Inline::new(|k: Key| {
            Generate
                .track(k.0, k.1, k.2)
                .expect("proves")
                .as_ref()
                .clone()
        })));
        g.offer_resume(c);
        g.resume_saved();
        assert_eq!(
            g.mode,
            Mode::Building,
            "a bad checkpoint still waits on the builder"
        );
        frame(&mut g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert!(g.run.is_none());
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT RESUME"));
        assert_eq!(g.save_note, None, "the ghosts and daily are not damaged");

        // A checkpoint refused at launch (cut short, older format) says
        // the same.
        let mut g = game(30.0);
        g.note_resume_refused();
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT RESUME"));
        assert_eq!(g.save_note, None);
    }

    #[test]
    fn a_run_resumed_at_a_fork_can_take_a_road() {
        use racer_sim::bot::perfect::{perfect_search, PerfectBot};
        use racer_sim::bot::Driver;
        use racer_sim::run::{state_hash, Generate, TrackCache, Tracks};
        // The perfect bot clears track 0 of seed 5 and stops at the fork.
        let mut cache = TrackCache::new();
        let mut run = RunState::new(5, &mut cache).expect("proves");
        let race = run.race();
        let plan = perfect_search(race.track(), race.params()).plan;
        let mut bot = PerfectBot::new(race.track(), race.params(), plan);
        let mut n = 0;
        while run.phase() == RunPhase::Racing && n < 200_000 {
            let input = bot.input(run.race());
            run.step(input);
            n += 1;
        }
        assert_eq!(run.phase(), RunPhase::Forking, "the bot clears track 0");
        let c = crate::progress::Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        let crate::progress::Read::Checkpoint(c) = crate::progress::read(&c.encode()) else {
            panic!("not a checkpoint");
        };

        // A new process: nothing built, nothing asked for yet.
        let mut g = Game::new(Box::new(Inline::new(|k: Key| {
            Generate
                .track(k.0, k.1, k.2)
                .expect("proves")
                .as_ref()
                .clone()
        })));
        g.offer_resume(c);
        frame(&mut g, vec![], vec![]);
        g.resume_saved();
        assert_eq!(
            g.mode,
            Mode::Building,
            "the fork's road is asked for, not proved here"
        );
        for _ in 0..30 {
            frame(&mut g, vec![], vec![]);
            if g.mode == Mode::Fork {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Fork, "back on the fork");
        assert_eq!(state_hash(g.run.as_ref().unwrap()), state_hash(&run));

        // Confirm picks the selected road once both are built.
        for _ in 0..600 {
            frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
            if g.mode != Mode::Fork {
                break;
            }
        }
        assert_ne!(
            g.mode,
            Mode::Fork,
            "fork_ready() = {}: the resumed fork never offers its roads",
            g.fork_ready()
        );
        assert_eq!(g.mode, Mode::Racing, "on the road picked");
        assert_eq!(g.run.as_ref().unwrap().index(), 1);
    }

    /// RESUME asks the builder and keeps drawing. The road is built when
    /// the builder answers, on a later frame, not inside the tap.
    #[test]
    fn resume_waits_for_the_builder_and_the_tap_does_not_prove() {
        use std::cell::Cell;
        use std::rc::Rc;

        use racer_sim::run::{state_hash, Tracks};
        use racer_sim::solver::Unproven;

        use crate::builder::Build;

        struct Only(Arc<Track>);
        impl Tracks for Only {
            fn track(&mut self, _: u64, _: u32, _: u8) -> Result<Arc<Track>, Unproven> {
                Ok(self.0.clone())
            }
        }

        /// Holds tracks back until `open`, and counts how many it built.
        struct Gate {
            track: Arc<Track>,
            open: Rc<Cell<bool>>,
            builds: Rc<Cell<u32>>,
            asked: Rc<Cell<u32>>,
            queue: Vec<Key>,
        }
        impl Build for Gate {
            fn request(&mut self, key: Key) {
                if !self.queue.contains(&key) {
                    self.queue.push(key);
                    self.asked.set(self.asked.get() + 1);
                }
            }
            fn poll(&mut self) -> Vec<(Key, Arc<Track>)> {
                if !self.open.get() {
                    return Vec::new();
                }
                let queued = std::mem::take(&mut self.queue);
                self.builds.set(self.builds.get() + queued.len() as u32);
                queued
                    .into_iter()
                    .map(|k| (k, self.track.clone()))
                    .collect()
            }
            fn prove(&mut self, _: u64, _: racer_sim::layout::Layout) {}
            fn proofs(&mut self) -> Vec<(u64, crate::builder::Proved)> {
                Vec::new()
            }
        }

        let mut road = fixtures::drag_strip();
        let n = road.checkpoints().len();
        road.set_allotments(vec![racer_sim::ticks(30.0); n]);
        let track = Arc::new(road);
        let mut run = RunState::new(7, &mut Only(track.clone())).unwrap();
        for _ in 0..40 {
            run.step(racer_sim::input::Input::NEUTRAL);
        }
        assert_eq!(run.phase(), RunPhase::Racing);
        let hash = state_hash(&run);
        let tick = run.race().tick();
        let c = crate::progress::Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();

        let open = Rc::new(Cell::new(false));
        let builds = Rc::new(Cell::new(0));
        let asked = Rc::new(Cell::new(0));
        let mut g = Game::new(Box::new(Gate {
            track,
            open: open.clone(),
            builds: builds.clone(),
            asked: asked.clone(),
            queue: Vec::new(),
        }));
        g.offer_resume(c);
        g.resume_saved();
        assert_eq!(g.mode, Mode::Building);
        assert_eq!(asked.get(), 1, "the tap asks for the one road");
        assert_eq!(builds.get(), 0, "and does not build it");
        assert!(g.run.is_none());
        let clock = g.clock;
        for _ in 0..4 {
            frame(&mut g, vec![], vec![]);
            assert_eq!(g.mode, Mode::Building, "still waiting on the builder");
            assert_eq!(builds.get(), 0);
            assert!(g.run.is_none());
        }
        assert!(g.clock > clock, "the loading screen keeps time");

        open.set(true);
        frame(&mut g, vec![], vec![]);
        assert_eq!(builds.get(), 1, "the answer is taken on the next poll");
        assert_eq!(g.mode, Mode::Racing);
        let restored = g.run.as_ref().unwrap();
        assert_eq!(state_hash(restored), hash);
        assert_eq!(restored.race().tick(), tick);
        assert_eq!(restored.race().car().z, run.race().car().z);
    }

    #[test]
    fn focus_loss_pauses_and_back_toggles_pause() {
        let mut g = game(30.0);
        start(&mut g);
        frame(&mut g, vec![], vec![]);
        g.focus_lost();
        assert!(g.paused);
        let tick = g.run.as_ref().unwrap().race().tick();
        frame(&mut g, vec![], vec![]);
        assert_eq!(g.run.as_ref().unwrap().race().tick(), tick, "paused");
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(!g.paused);
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(g.paused);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert!(!g.paused, "confirm resumes");
        frame(&mut g, vec![Event::Key(K::Escape)], vec![]);
        assert!(g.paused);
    }

    #[test]
    fn back_on_the_title_quits() {
        let mut g = game(30.0);
        let fx = frame(&mut g, vec![Event::Back], vec![]);
        assert!(fx.contains(&Effect::Quit));
    }

    #[test]
    fn a_finished_track_forks_and_a_pick_starts_the_next() {
        let mut g = game(60.0);
        start(&mut g);
        let mut n = 0;
        while g.mode == Mode::Racing && n < 60 * 60 {
            frame(&mut g, vec![], vec![]);
            n += 1;
        }
        assert_eq!(g.mode, Mode::Fork);
        assert!(g.fork_ready(), "both sides were built while racing");
        frame(&mut g, vec![Event::Key(K::Right)], vec![]);
        assert_eq!(g.fork_sel, 1);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        let run = g.run.as_ref().unwrap();
        assert_eq!((run.index(), run.branch()), (1, 1));
    }

    #[test]
    fn running_out_of_time_ends_the_run_on_the_results_screen() {
        let mut g = game(2.0);
        start(&mut g);
        for _ in 0..200 {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Results);
        assert_eq!(g.run.as_ref().unwrap().phase(), RunPhase::Lost);
        frame(&mut g, vec![Event::Key(K::Space)], vec![]);
        assert_eq!(g.mode, Mode::Title);
    }

    #[test]
    fn a_still_settings_screen_asks_for_no_redraw() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        g.settings = true;
        frame(&mut g, vec![], vec![]);
        for _ in 0..3 {
            let fx = frame(&mut g, vec![], vec![]);
            assert!(!fx.iter().any(|e| matches!(e, Effect::Redraw)), "{fx:?}");
        }
        // A changed setting is drawn even without an input event this frame.
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleHaptics,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 80.0,
                y: 100.0,
            }],
            vec![],
        );
        assert!(fx.iter().any(|e| matches!(e, Effect::Redraw)));
    }

    #[test]
    fn settings_do_not_advance_the_title_clock() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        let clock = g.clock;
        assert!(clock > 0.0);
        g.settings = true;
        for _ in 0..180 {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.clock, clock, "settings froze the title road");
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(!g.settings);
        frame(&mut g, vec![], vec![]);
        assert!(g.clock > clock, "the road moves again once settings closes");
    }

    #[test]
    fn settings_toggle_saves_and_releases_the_current_gesture() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        assert!(g.modern_touch);
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleControls,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 80.0,
                y: 100.0,
            }],
            vec![],
        );
        assert!(!g.modern_touch && !g.touch.active());
        assert!(fx.contains(&Effect::SaveControls(false)));
        frame(&mut g, vec![], vec![]);
        assert!(!g.modern_touch, "a held touch cannot toggle twice");
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(!g.settings);
    }

    fn felt(fx: &[Effect]) -> Vec<Haptic> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Haptic(h) => Some(*h),
                _ => None,
            })
            .collect()
    }

    fn tap_haptics_toggle(g: &mut Game) -> Vec<Effect> {
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleHaptics,
        }]);
        let fx = frame(
            g,
            vec![Event::FingerDown {
                index: 0,
                x: 80.0,
                y: 100.0,
            }],
            vec![],
        );
        frame(g, vec![Event::FingerUp { index: 0 }], vec![]);
        fx
    }

    #[test]
    fn the_vibration_toggle_saves_and_gives_a_sample_when_turned_on() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        assert!(g.haptics, "on by default");
        let fx = tap_haptics_toggle(&mut g);
        assert!(!g.haptics);
        assert!(fx.contains(&Effect::SaveHaptics(false)));
        assert_eq!(felt(&fx), vec![], "turning it off is not felt");
        let fx = tap_haptics_toggle(&mut g);
        assert!(g.haptics);
        assert!(fx.contains(&Effect::SaveHaptics(true)));
        assert_eq!(felt(&fx).len(), 1);
    }

    #[test]
    fn a_race_is_felt_where_it_is_heard_unless_vibration_is_off() {
        for on in [true, false] {
            let mut g = game(30.0);
            g.haptics = on;
            start(&mut g);
            let fx = race_on(&mut g, 0);
            let heard: Vec<Haptic> = sounds(&fx).into_iter().filter_map(Haptic::of).collect();
            assert!(heard.contains(&Haptic::Gate), "the run passed a gate");
            if on {
                assert!(felt(&fx).contains(&Haptic::Gate));
                assert!(felt(&fx).len() <= heard.len(), "one pulse a frame at most");
            } else {
                assert_eq!(felt(&fx), vec![]);
            }
        }
    }

    #[test]
    fn the_touch_pad_toggle_saves_and_is_off_until_asked_for() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        assert!(!g.touch_pad && g.road_fills());
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::TogglePad,
        }]);
        let down = || {
            vec![Event::FingerDown {
                index: 0,
                x: 80.0,
                y: 100.0,
            }]
        };
        let fx = frame(&mut g, down(), vec![]);
        assert!(g.touch_pad && !g.road_fills() && !g.touch.active());
        assert!(fx.contains(&Effect::SaveTouchPad(true)));
        // The buttons scheme always shows its pad: the toggle does nothing.
        g.modern_touch = false;
        let fx = frame(&mut g, down(), vec![]);
        assert!(g.touch_pad && !g.road_fills());
        assert!(!fx.iter().any(|e| matches!(e, Effect::SaveTouchPad(_))));
    }

    #[test]
    fn drag_controls_use_proportional_steering_and_focus_loss_releases() {
        let mut g = game(30.0);
        start(&mut g);
        g.set_buttons(vec![Button {
            rect: g.layout.controls,
            action: Action::Drive,
        }]);
        let y = (g.layout.controls.y + 45) as f32;
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 90.0,
                y,
            }],
            vec![],
        );
        assert_eq!(g.controls(&Intents::default()).quantise().steer_level(), 0);
        frame(
            &mut g,
            vec![Event::FingerMoved {
                index: 0,
                x: 110.0,
                y: y - 18.0,
            }],
            vec![],
        );
        let input = g.controls(&Intents::default()).quantise();
        assert_eq!(input.steer_level(), 2);
        assert!(input.drift() && !input.brake());
        g.focus_lost();
        assert!(g.paused && g.touch.gesture().is_none());
        assert_eq!(g.controls(&Intents::default()).quantise().steer_level(), 0);
    }

    #[test]
    fn touch_buttons_drive_like_keys() {
        use crate::layout::Layout;
        let mut g = game(30.0);
        start(&mut g);
        let l = Layout::new(400);
        g.set_buttons(vec![Button {
            rect: l.left,
            action: Action::Left,
        }]);
        let (x, y) = ((l.left.x + 5) as f32, (l.left.y + 5) as f32);
        frame(&mut g, vec![Event::FingerDown { index: 0, x, y }], vec![]);
        for _ in 0..30 {
            frame(&mut g, vec![], vec![]);
        }
        assert!(g.held.left);
        assert!(g.run.as_ref().unwrap().race().car().x < 0.0);
        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        assert!(!g.held.left);
    }

    #[test]
    fn opening_goes_straight_to_the_live_demo_and_a_tap_opens_the_title() {
        let mut g = game(60.0);
        assert!(g.start_opening_demo(42));
        assert_eq!(g.mode, Mode::Building);
        assert!(g.demo());
        let fx = frame(&mut g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        assert!(!fx.contains(&Effect::ClearProgress));
        assert!(!g.start_opening_demo(43));
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 90.0,
                y: 100.0,
            }],
            vec![],
        );
        assert_eq!(g.mode, Mode::Title);
        assert!(!g.demo());
    }

    #[test]
    fn opening_can_be_skipped_while_loading_and_never_hides_a_recovery_notice() {
        let mut g = game(60.0);
        assert!(g.start_opening_demo(42));
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert!(!g.demo());

        g.note_resume_refused();
        assert!(!g.start_opening_demo(42));
        let mut g = game(60.0);
        g.note_damaged_save();
        assert!(!g.start_opening_demo(42));
        let mut g = game(60.0);
        g.set_last_crash(Some("report".into()));
        assert!(!g.start_opening_demo(42));
    }

    #[test]
    fn the_demo_drives_by_itself_and_any_input_ends_it() {
        let mut g = game(60.0);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Demo,
        }]);
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 5.0,
                y: 5.0,
            }],
            vec![],
        );
        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        frame(&mut g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        assert!(g.demo());
        for _ in 0..120 {
            frame(&mut g, vec![], vec![]);
        }
        assert!(g.run.as_ref().unwrap().race().car().z > 20.0);
        frame(&mut g, vec![Event::Key(K::Left)], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert!(!g.demo());
    }

    #[test]
    fn each_gate_chimes_exactly_once() {
        let mut g = two_gates();
        start(&mut g);
        let mut heard = Vec::new();
        let mut n = 0;
        while g.mode == Mode::Racing && n < 60 * 60 {
            let fx = frame(&mut g, vec![], vec![]);
            let s = sounds(&fx);
            assert!(s.iter().filter(|s| **s == Sfx::Chime).count() <= 1);
            heard.extend(s);
            n += 1;
        }
        assert_eq!(g.mode, Mode::Fork);
        assert_eq!(
            heard,
            vec![Sfx::Chime, Sfx::Chime],
            "one per gate, nothing else"
        );
        let fx = frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(sounds(&fx), vec![Sfx::Click], "a fork pick clicks");
    }

    #[test]
    fn the_title_has_music_and_racing_has_the_engine_instead() {
        let mut g = game(30.0);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(fx.contains(&Effect::Music(Some(Tune::Title))));
        let fx = frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(sounds(&fx), vec![Sfx::Click]);
        let mut fx = frame(&mut g, vec![], vec![]);
        fx.extend(frame(&mut g, vec![], vec![]));
        assert_eq!(g.mode, Mode::Racing);
        assert!(fx.contains(&Effect::Music(None)));
        let started = loops(&fx).expect("the engine starts with the race");
        assert!(started.engine_volume > 0 && started.drift_volume == 0);
        let mut last = started;
        for _ in 0..120 {
            if let Some(l) = loops(&frame(&mut g, vec![], vec![])) {
                last = l;
            }
        }
        assert!(last.engine_pitch > started.engine_pitch, "it revs up");
        assert!(last.engine_volume > started.engine_volume);
    }

    #[test]
    fn pausing_fades_the_loops_out_and_resuming_brings_them_back() {
        let mut g = game(30.0);
        start(&mut g);
        for _ in 0..30 {
            frame(&mut g, vec![], vec![]);
        }
        let fx = frame(&mut g, vec![Event::Key(K::Escape)], vec![]);
        assert!(g.paused);
        assert_eq!(sounds(&fx), vec![Sfx::Click]);
        let mut last = None;
        for _ in 0..15 {
            if let Some(l) = loops(&frame(&mut g, vec![], vec![])) {
                last = Some(l);
            }
        }
        assert!(last.unwrap().silent(), "faded out within a quarter second");
        assert!((0..60).all(|_| loops(&frame(&mut g, vec![], vec![])).is_none()));
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        let back = (0..10).find_map(|_| loops(&frame(&mut g, vec![], vec![])));
        assert!(back.unwrap().engine_volume > 0);
        // Losing focus silences at once.
        let fx = g.focus_lost();
        assert!(loops(&fx).unwrap().silent());
    }

    #[test]
    fn running_out_of_time_ticks_then_stings_and_the_title_music_returns() {
        let mut g = game(3.0);
        start(&mut g);
        let mut heard = Vec::new();
        let mut music = Vec::new();
        for _ in 0..300 {
            let fx = frame(&mut g, vec![], vec![]);
            heard.extend(sounds(&fx));
            music.extend(fx.iter().filter(|e| matches!(e, Effect::Music(_))).cloned());
        }
        assert_eq!(g.mode, Mode::Results);
        assert_eq!(heard, vec![Sfx::Tick, Sfx::Tick, Sfx::TimeUp]);
        assert!(music.is_empty(), "no music on the results screen");
        assert!(g.mixer.sent().silent(), "the engine stopped");
        let fx = frame(&mut g, vec![Event::Key(K::Space)], vec![]);
        assert_eq!(sounds(&fx), vec![Sfx::Click]);
        assert!(fx.contains(&Effect::Music(Some(Tune::Title))));
    }

    /// Track 1 is two gates of straight road with time to spare; every
    /// later track runs out of time at once. One finish, then the results.
    fn one_finish() -> Game {
        Game::new(Box::new(Inline::new(|k: Key| {
            let mut b = racer_sim::track::Builder::new();
            b.straight(60)
                .checkpoint()
                .straight(60)
                .checkpoint()
                .straight(20);
            let mut t = b.build();
            let allot = if k.1 == 0 { 30.0 } else { 1.0 };
            t.set_allotments(vec![racer_sim::ticks(allot); 2]);
            t
        })))
    }

    fn ghosts_saved(fx: &[Effect]) -> Option<String> {
        fx.iter().rev().find_map(|e| match e {
            Effect::SaveGhosts { text } => Some(text.clone()),
            _ => None,
        })
    }

    fn run_names(fx: &[Effect]) -> Vec<String> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::SaveRun { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect()
    }

    /// Weave and brake for the first second, then straight: a slower drive
    /// than a ghost that went straight all the way.
    fn weave(n: usize) -> Vec<K> {
        match n {
            0..=20 => vec![K::Right],
            21..=45 => vec![K::Left],
            46..=60 => vec![K::Down],
            _ => vec![],
        }
    }

    /// Finish track 1 (keeping its ghost), run out of time on track 2 and
    /// return the effects.
    fn finish_then_lose(g: &mut Game, keys: impl Fn(usize) -> Vec<K>) -> Vec<Effect> {
        let mut fx = Vec::new();
        let mut n = 0;
        while g.mode == Mode::Racing {
            fx.extend(frame(g, vec![], keys(n)));
            n += 1;
        }
        assert_eq!(g.mode, Mode::Fork);
        fx.extend(frame(g, vec![Event::Key(K::Enter)], vec![]));
        while g.mode == Mode::Racing {
            fx.extend(frame(g, vec![], vec![]));
        }
        assert_eq!(g.mode, Mode::Results);
        fx
    }

    /// Race every track, taking the easy road at each fork, until the
    /// results screen or `stop_at_fork` forks in. Returns the effects.
    fn race_on(g: &mut Game, stop_at_fork: usize) -> Vec<Effect> {
        let mut fx = Vec::new();
        let mut forks = 0;
        for _ in 0..100_000 {
            match g.mode {
                Mode::Results => return fx,
                Mode::Fork if forks == stop_at_fork => return fx,
                Mode::Fork => {
                    forks += 1;
                    fx.extend(frame(g, vec![Event::Key(K::Enter)], vec![]));
                }
                _ => fx.extend(frame(g, vec![], vec![])),
            }
        }
        panic!("the run never reached results");
    }

    fn start_daily_racing(g: &mut Game, day: u64) {
        g.start_daily(day);
        while g.mode == Mode::Building {
            frame(g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Racing);
    }

    #[test]
    fn an_abandoned_daily_scores_what_it_cleared() {
        let day = 20_744;
        let mut g = game(30.0);
        start_daily_racing(&mut g, day);
        race_on(&mut g, 0);
        assert_eq!(g.mode, Mode::Fork);
        assert_eq!(g.run.as_ref().unwrap().results().len(), 1);
        let fx = frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
        let best = g
            .daily_record
            .on(day)
            .best
            .expect("the cleared track counts");
        assert_eq!(best.cleared, 1);
        assert!(best.ticks > 0);
        assert!(
            fx.iter().any(|e| matches!(e, Effect::SaveDaily { .. })),
            "the new best is written"
        );

        // QUIT from pause on the next track keeps the same cleared count.
        let mut g = game(30.0);
        start_daily_racing(&mut g, day);
        race_on(&mut g, 0);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(g.paused);
        g.set_buttons(vec![crate::touch::Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Quit,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 20.0,
                y: 20.0,
            }],
            vec![],
        );
        assert_eq!(g.mode, Mode::Title);
        let best = g.daily_record.on(day).best.expect("quit keeps the track");
        assert_eq!(best.cleared, 1);
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveDaily { .. })));
    }

    #[test]
    fn forking_a_daily_from_pause_scores_what_it_cleared() {
        let day = 20_744;
        let mut g = game(30.0);
        start_daily_racing(&mut g, day);
        race_on(&mut g, 0);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        frame(&mut g, vec![Event::Back], vec![]);
        assert!(g.paused);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::ForkTrack,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 20.0,
                y: 20.0,
            }],
            vec![],
        );
        assert_eq!(
            (g.mode, g.editor.page),
            (Mode::Editor, crate::editor::Page::Edit)
        );
        let best = g
            .daily_record
            .on(day)
            .best
            .expect("forking the track keeps what the daily cleared");
        assert_eq!(best.cleared, 1);
        assert!(best.ticks > 0);
        assert!(
            fx.iter().any(|e| matches!(e, Effect::SaveDaily { .. })),
            "the new best is written"
        );
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::SaveRun { text, .. } if text.contains("ending quit")
            )),
            "the abandoned run is kept"
        );
    }

    #[test]
    fn back_on_results_returns_to_the_title() {
        let mut g = one_finish();
        start(&mut g);
        finish_then_lose(&mut g, |_| vec![]);
        assert_eq!(g.mode, Mode::Results);
        frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
    }

    #[test]
    fn back_at_a_fork_keeps_the_abandoned_run() {
        let mut g = game(30.0);
        start(&mut g);
        race_on(&mut g, 0);
        assert_eq!(g.mode, Mode::Fork);
        let fx = frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
        let saved: Vec<_> = fx
            .iter()
            .filter_map(|e| match e {
                Effect::SaveRun { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(saved.len(), 1, "the abandoned run was not saved");
        assert!(saved[0].contains("ending quit"));
        assert!(fx.contains(&Effect::ClearProgress));
        assert_suspension_writes_no_run_or_checkpoint(&mut g);
    }

    #[test]
    fn a_refused_road_is_not_announced_once_the_run_moves_on() {
        let mut g = game(30.0);
        start(&mut g);
        race_on(&mut g, 0);
        assert_eq!(g.mode, Mode::Fork);
        g.unproven.insert((g.seed, 1, 1));
        // The hard road was refused: picking it says so, and stays.
        frame(&mut g, vec![Event::Key(K::Right)], vec![]);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Fork);
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
        // The easy road is raced: the note was about the last fork.
        frame(&mut g, vec![Event::Key(K::Left)], vec![]);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        assert_eq!(g.road_note, None, "a race began with the note still up");
        race_on(&mut g, 0);
        assert_eq!(g.mode, Mode::Fork);
        assert_eq!(g.road_note, None, "the next fork names the last one's road");

        // Refused while the last track was raced, and the run then ends
        // before that fork: the title does not announce it.
        g.unproven.insert((g.seed, 2, 0));
        g.refuse_road((g.seed, 2, 0));
        assert!(g.road_note.is_some());
        frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert_eq!(
            g.road_note, None,
            "the title names a road of a run that is gone"
        );
    }

    #[test]
    fn a_shareware_run_ends_saved_at_the_fork_after_the_cap() {
        let mut g = game(30.0);
        g.tier = crate::tier::Tier::Shareware;
        start(&mut g);
        let fx = race_on(&mut g, usize::MAX);
        assert_eq!(g.mode, Mode::Results);
        assert!(g.shareware_ended());
        assert_eq!(
            g.run.as_ref().unwrap().results().len(),
            crate::tier::SHAREWARE_TRACKS
        );
        let art = crate::sprites::Art::shared();
        let mut c = crate::raster::Canvas::new(1, 1);
        let buttons = crate::screens::frame(&mut g, &mut c, art);
        let retry = buttons.iter().find(|b| b.action == Action::Retry).unwrap();
        assert!(164 + 5 < retry.rect.y, "the line sits above RETRY");
        let white = (0..c.w)
            .filter(|&x| c.get(x, 166) == c.palette()[crate::palette::WHITE as usize])
            .count();
        assert!(white > 8, "the cap is written in one line");
        assert!(!g.can_fork(), "no FORK TRACK without the editor");
        assert_eq!(
            fx.iter()
                .filter(|e| matches!(e, Effect::SaveRun { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn a_refused_first_track_returns_to_the_title_and_does_not_race() {
        let mut g = game(30.0);
        g.seed = 7;
        g.mode = Mode::Building;
        g.refuse_road((7, 0, 0));
        assert_eq!(g.mode, Mode::Title);
        assert!(g.run.is_none());
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
        // Starting that seed again does not open a race on a stand-in.
        g.start_seed(7, false);
        assert_eq!(g.mode, Mode::Title);
        assert!(g.run.is_none());
    }

    #[test]
    fn a_refused_first_track_does_not_leak_same_frame_input_to_title() {
        // Confirm pressed on the exact frame the builder refuses the first
        // track must return to the title with the refusal note, not start a
        // new run on the unseen title screen.
        let mut g = Game::new(Box::new(RefusesOnce::default()));
        g.start_seed(7, false);
        assert_eq!(g.mode, Mode::Building);
        let fx = frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert_eq!(g.seed, 7, "confirm must not start a new run");
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Sound(Sfx::Click))));

        // Back pressed on the exact frame the builder refuses the first track
        // must return to the title rather than quitting the app.
        let mut g = Game::new(Box::new(RefusesOnce::default()));
        g.start_seed(7, false);
        assert_eq!(g.mode, Mode::Building);
        let fx = frame(&mut g, vec![Event::Back], vec![]);
        assert_eq!(g.mode, Mode::Title);
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Quit)),
            "Back on the building screen must not quit the app"
        );
    }

    #[test]
    fn a_refused_daily_does_not_start_a_race() {
        let mut g = game(30.0);
        let day = 20_744;
        let seed = daily::daily_seed(day);
        g.unproven.insert((seed, 0, 0));
        g.start_daily(day);
        assert_eq!(g.mode, Mode::Title);
        assert!(g.run.is_none(), "a refused daily is not raced");
        assert_eq!(g.daily, None);
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
    }

    #[test]
    fn a_refused_daily_is_not_a_try() {
        // Refused before it was asked for (the road is known bad) or while
        // it was building: either way no race started, so no try is
        // counted or saved, and the next real try is the day's first.
        let mut g = game(30.0);
        let day = 20_744;
        g.unproven.insert((daily::daily_seed(day), 0, 0));
        g.start_daily(day);
        assert!(g.run.is_none());
        assert_eq!(g.daily_record.on(day).tries, 0);
        assert!(!g.fx.iter().any(|e| matches!(e, Effect::SaveDaily { .. })));

        let mut g = Game::new(Box::new(RefusesOnce::default()));
        g.start_daily(day);
        assert_eq!(g.mode, Mode::Building);
        frame(&mut g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Title, "the builder refused the first road");
        assert_eq!(g.daily_record.on(day).tries, 0);

        // A daily that does start is one try, saved, and names its file.
        let mut g = game(30.0);
        g.start_daily(day);
        let mut fx = std::mem::take(&mut g.fx);
        while g.mode == Mode::Building {
            fx.extend(frame(&mut g, vec![], vec![]));
        }
        assert_eq!(g.mode, Mode::Racing);
        assert_eq!(g.daily_record.on(day).tries, 1);
        assert_eq!(g.attempt, 0);
        let saved: Vec<_> = fx
            .iter()
            .filter(|e| matches!(e, Effect::SaveDaily { .. }))
            .collect();
        assert_eq!(saved.len(), 1, "one try, saved once");
    }

    #[test]
    fn a_refused_prefetch_says_nothing_about_a_road_nobody_asked_for() {
        // The title prefetches today's daily; a refusal there is not a road
        // the player picked, so the title does not announce it. The refusal
        // is still kept, and said when the daily is started.
        let mut g = Game::new(Box::new(RefusesOnce::default()));
        let i = Intents {
            window: (1080, 2400),
            today: Some(20_744),
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        g.tick(1.0 / 60.0, &i);
        assert_eq!(g.mode, Mode::Title);
        assert!(g.road_refused((daily::daily_seed(20_744), 0, 0)));
        assert_eq!(g.road_note, None);
        g.start_daily(20_744);
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
    }

    #[test]
    fn starting_an_already_refused_daily_keeps_saved_resume_and_save_note() {
        let mut g = Game::new(Box::new(RefusesOnce::default()));
        let mut cache = TrackCache::new();
        let mut run = RunState::new(5, &mut cache).expect("proves");
        for _ in 0..60 {
            run.step(racer_sim::input::Input::NEUTRAL);
        }
        let checkpoint =
            crate::progress::Checkpoint::capture(&run, 0, None, None, Tier::Full).unwrap();
        g.offer_resume(checkpoint.clone());
        g.note_damaged_save();
        assert!(g.has_resume());
        assert!(g.save_note.is_some());

        let i = Intents {
            window: (1080, 2400),
            today: Some(20_744),
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        g.tick(1.0 / 60.0, &i);
        assert!(g.road_refused((daily::daily_seed(20_744), 0, 0)));

        g.start_daily(20_744);
        let fx = std::mem::take(&mut g.fx);
        assert_eq!(g.mode, Mode::Title);
        assert_eq!(g.road_note.as_deref(), Some("COULD NOT PROVE THIS ROAD"));
        assert!(g.has_resume(), "refused daily must not discard checkpoint");
        assert_eq!(g.resume.as_ref(), Some(&checkpoint));
        assert!(
            !fx.contains(&Effect::ClearProgress),
            "refused daily must not emit ClearProgress"
        );
        assert_eq!(
            g.save_note.as_deref(),
            Some("SAVED DATA KEPT ASIDE"),
            "refused daily must not clear save_note"
        );
    }

    #[test]
    fn an_uncalibrated_generated_track_is_not_raced_and_spawns_no_ghost() {
        let mut g = game(30.0);
        g.seed = 3;
        g.run = Some(RunState::single(
            3,
            Arc::new(fixtures::drag_strip()),
            CUSTOM_LOADOUT,
        ));
        g.begin_race();
        assert_eq!(g.mode, Mode::Title);
        assert!(g.run.is_none());
        assert!(g.ghost().is_none());
        assert!(g.road_refused((3, 0, 0)));
    }

    #[test]
    fn a_refused_from_seed_stops_waiting() {
        let mut g = game(30.0);
        g.mode = Mode::Editor;
        g.editor.pending_fork = Some((9, 0, 0));
        g.refuse_road((9, 0, 0));
        assert_eq!(g.mode, Mode::Editor);
        assert!(g.editor.pending_fork.is_none());
        assert_eq!(g.editor.note(), Some("COULD NOT PROVE THIS ROAD"));
    }

    #[test]
    fn a_full_run_forks_on_past_the_shareware_cap() {
        let mut g = game(30.0);
        start(&mut g);
        race_on(&mut g, crate::tier::SHAREWARE_TRACKS);
        assert_eq!(g.mode, Mode::Fork);
        assert!(!g.shareware_ended());
    }

    /// [`game`]'s builder, keeping every key asked for, requested or
    /// prefetched.
    struct Asked {
        inner: Inline<fn(Key) -> Track>,
        keys: std::rc::Rc<std::cell::RefCell<Vec<Key>>>,
    }

    impl Build for Asked {
        fn request(&mut self, key: Key) {
            self.keys.borrow_mut().push(key);
            self.inner.request(key);
        }
        fn poll(&mut self) -> Vec<(Key, Arc<Track>)> {
            self.inner.poll()
        }
        fn prove(&mut self, job: u64, layout: racer_sim::layout::Layout) {
            self.inner.prove(job, layout);
        }
        fn proofs(&mut self) -> Vec<(u64, crate::builder::Proved)> {
            self.inner.proofs()
        }
    }

    fn asked_game(tier: crate::tier::Tier) -> (Game, std::rc::Rc<std::cell::RefCell<Vec<Key>>>) {
        fn strip(_: Key) -> Track {
            let mut t = fixtures::drag_strip();
            let n = t.checkpoints().len();
            t.set_allotments(vec![racer_sim::ticks(30.0); n]);
            t
        }
        let keys = std::rc::Rc::default();
        let mut g = Game::new(Box::new(Asked {
            inner: Inline::new(strip as fn(Key) -> Track),
            keys: std::rc::Rc::clone(&keys),
        }));
        g.tier = tier;
        (g, keys)
    }

    #[test]
    fn shareware_builds_no_track_past_its_cap() {
        let cap = crate::tier::SHAREWARE_TRACKS as u32;
        let (mut g, keys) = asked_game(crate::tier::Tier::Shareware);
        let day = 20_744;
        let i = Intents {
            window: (1080, 2400),
            today: Some(day),
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        start(&mut g);
        let fx = race_on(&mut g, usize::MAX);
        assert!(g.shareware_ended());
        assert_eq!(run_names(&fx).len(), 1);
        let past: Vec<Key> = keys
            .borrow()
            .iter()
            .copied()
            .filter(|k| k.1 >= cap)
            .collect();
        assert!(past.is_empty(), "built past the cap: {past:?}");
        // The daily's own tracks up to the cap are still built ahead.
        let seed = daily::daily_seed(day);
        assert!(keys.borrow().contains(&(seed, cap - 1, 1)));

        // DEMO plays the whole run, so it still asks for every fork.
        let (mut g, keys) = asked_game(crate::tier::Tier::Shareware);
        g.start(42, true);
        for _ in 0..100_000 {
            if g.run.as_ref().is_some_and(|r| r.index() >= cap) {
                break;
            }
            frame(&mut g, vec![], vec![]);
        }
        assert!(keys.borrow().iter().any(|k| k.1 > cap), "DEMO forks on");
    }

    #[test]
    fn shareware_leaves_the_tracks_list_out() {
        let mut g = game(30.0);
        g.tier = crate::tier::Tier::Shareware;
        frame(&mut g, vec![], vec![]);
        g.open_tracks();
        assert_eq!(g.mode, Mode::Title);
    }

    /// RETRY SEED from the results, by keys.
    fn retry(g: &mut Game) {
        frame(g, vec![Event::Key(K::Up)], vec![]);
        assert_eq!(g.results_sel, 1);
        frame(g, vec![Event::Key(K::Enter)], vec![]);
        frame(g, vec![], vec![]);
        assert_eq!(g.mode, Mode::Racing, "the track is already built");
    }

    #[test]
    fn the_coach_is_track_one_until_the_first_star() {
        use crate::stars::StarText;
        let mut g = game(30.0);
        start(&mut g);
        assert!(g.show_coach());
        g.modern_touch = false;
        assert!(!g.show_coach(), "button labels are the coach");
        g.modern_touch = true;
        let text = format!(
            "racer-stars 1\ns {} {:#018x} 0 0 1\n",
            racer_sim::SIM_EPOCH,
            7u64
        );
        let StarText::Clean(book) = crate::stars::Book::classify(&text) else {
            panic!("stars file");
        };
        g.load_stars(book);
        assert!(!g.show_coach(), "the first star ends the coach for good");
    }

    #[test]
    fn one_star_unlocks_yellow_and_the_stars_are_not_spent() {
        use crate::sprites::Livery;
        use crate::stars::StarText;
        let mut g = game(30.0);
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 40),
            action: Action::CycleCar,
        }]);
        let tap = Event::FingerDown {
            index: 0,
            x: 5.0,
            y: 5.0,
        };
        let fx = frame(&mut g, vec![tap], vec![]);
        assert_eq!(g.livery(), Livery::Red);
        assert!(!fx.iter().any(|e| matches!(e, Effect::SaveLivery(_))));
        let text = format!(
            "racer-stars 1\ns {} {:#018x} 0 0 1\n",
            racer_sim::SIM_EPOCH,
            7u64
        );
        let StarText::Clean(book) = crate::stars::Book::classify(&text) else {
            panic!("stars file");
        };
        assert_eq!(book.earned(), 1);
        g.load_stars(book);
        g.load_livery(Livery::Ice);
        assert_eq!(g.livery(), Livery::Red, "ice costs six stars");
        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        let fx = frame(&mut g, vec![tap], vec![]);
        assert_eq!(g.livery(), Livery::Yellow);
        assert!(fx.contains(&Effect::SaveLivery(Livery::Yellow)));
        assert_eq!(g.stars().earned(), 1);
    }

    #[test]
    fn a_finish_holds_the_stars_on_the_road_and_a_tap_skips_them() {
        let mut g = one_finish();
        start(&mut g);
        let mut held = 0;
        // The strip is most of a kilometre. Give it time to finish.
        for _ in 0..2_000 {
            frame(&mut g, vec![], vec![]);
            if g.finish_copy().is_some() && g.mode == Mode::Racing {
                held += 1;
                break;
            }
            if g.mode == Mode::Fork {
                break;
            }
        }
        assert!(held == 1, "the stars are on the road before the fork");
        assert_eq!(g.mode, Mode::Racing);
        // A new tap is not the thumb that was already steering.
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Drive,
        }]);
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 40.0,
                y: 80.0,
            }],
            vec![],
        );
        assert_eq!(g.mode, Mode::Fork, "a tap opens the fork");
        assert!(g.finish_copy().is_none());
    }

    #[test]
    fn a_new_best_finish_stays_new_best_through_the_hold_and_onto_the_fork() {
        let mut g = one_finish();
        start(&mut g);
        for _ in 0..2_000 {
            frame(&mut g, vec![], vec![]);
            if g.finish_copy().is_some() || g.mode != Mode::Racing {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Racing);
        assert_eq!(g.finish_copy().unwrap().sub, "NEW BEST");
        assert!(g.star_mark().unwrap().improved);

        // Subsequent frames of the hold must not re-record the finish and
        // clobber `improved` to false.
        for _ in 0..5 {
            frame(&mut g, vec![], vec![]);
            assert_eq!(g.mode, Mode::Racing);
            assert_eq!(
                g.finish_copy().unwrap().sub,
                "NEW BEST",
                "finish hold kept NEW BEST after frame 1"
            );
            assert!(g.star_mark().unwrap().improved);
        }

        // Letting the hold expire onto the fork keeps NEW BEST.
        for _ in 0..120 {
            frame(&mut g, vec![], vec![]);
            if g.mode == Mode::Fork {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Fork);
        assert!(
            g.star_mark().unwrap().improved,
            "fork screen kept NEW BEST after the hold expired"
        );
        let res = g.run.as_ref().unwrap().results().last().unwrap();
        assert_eq!(
            stars::fork_copy(res.index, res.margin, g.star_mark()).sub,
            "NEW BEST"
        );

        // Skipping the hold early with a tap also keeps NEW BEST on the fork.
        let mut g = one_finish();
        start(&mut g);
        for _ in 0..2_000 {
            frame(&mut g, vec![], vec![]);
            if g.finish_copy().is_some() || g.mode != Mode::Racing {
                break;
            }
        }
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Drive,
        }]);
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 40.0,
                y: 80.0,
            }],
            vec![],
        );
        assert_eq!(g.mode, Mode::Fork);
        assert!(
            g.star_mark().unwrap().improved,
            "fork screen kept NEW BEST when the hold was skipped"
        );
    }

    #[test]
    fn a_finish_hold_does_not_scroll_the_background_or_step_the_ghost() {
        let curved = || {
            let mut b = racer_sim::track::Builder::new();
            b.bend(120, 5, 0).checkpoint().bend(20, 5, 0);
            let mut t = b.build();
            t.set_allotments(vec![racer_sim::ticks(30.0)]);
            t
        };
        let mut g = Game::new(Box::new(Inline::new(move |_| curved())));
        start(&mut g);
        // Record a slower ghost by braking briefly during the first attempt.
        for n in 0..2_000 {
            let keys = if (10..25).contains(&n) {
                vec![K::Down]
            } else {
                vec![]
            };
            frame(&mut g, vec![], keys);
            if g.mode == Mode::Fork {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Fork);
        let seed = g.seed;
        g.go_to_title();
        g.start_seed(seed, false);
        while g.mode == Mode::Building {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Racing);
        // Beat the slower ghost cleanly so it is still racing when we finish.
        for _ in 0..2_000 {
            frame(&mut g, vec![], vec![]);
            if g.finish_copy().is_some() || g.mode != Mode::Racing {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Racing);
        let bg = g.bg;
        let ghost_tick = g
            .ghost()
            .expect("the slower ghost is still on track at the finish")
            .race()
            .tick();
        for _ in 0..10 {
            frame(&mut g, vec![], vec![]);
            assert_eq!(g.mode, Mode::Racing);
            assert_eq!(g.bg, bg, "background stays still during the finish hold");
            assert_eq!(
                g.ghost().unwrap().race().tick(),
                ghost_tick,
                "ghost stays still while the race is held"
            );
        }
    }

    /// A timed one-track race of the drag strip, driven to its finish and
    /// held there (the stars on the road), with every effect so far.
    fn held_win() -> (Game, Vec<Effect>) {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        let mut track = fixtures::drag_strip();
        track.set_allotments(vec![racer_sim::ticks(30.0)]);
        let layout = racer_sim::layout::Layout::from_track(&track);
        let free = crate::custom::Custom::of(layout, None, false).unwrap();
        g.start_custom(crate::custom::Custom {
            track: Arc::new(track),
            timed: true,
            ..free
        });
        let mut fx = Vec::new();
        for _ in 0..2_000 {
            fx.extend(frame(&mut g, vec![], vec![]));
            if g.finish_copy().is_some() || g.mode != Mode::Racing {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Racing, "held on the road");
        assert_eq!(g.run.as_ref().unwrap().phase(), RunPhase::Won);
        assert!(run_names(&fx).is_empty(), "not saved yet");
        (g, fx)
    }

    fn endings(fx: &[Effect]) -> Vec<Ending> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::SaveRun { text, .. } => {
                    Some(racer_sim::replay::decode_run(text).unwrap().ending)
                }
                _ => None,
            })
            .collect()
    }

    fn assert_suspension_writes_no_run_or_checkpoint(g: &mut Game) {
        for _ in 0..2 {
            assert!(!g.focus_lost().iter().any(|e| matches!(
                e,
                Effect::SaveProgress(_) | Effect::ClearProgress | Effect::SaveRun { .. }
            )));
        }
    }

    #[test]
    fn leaving_the_app_on_a_held_win_saves_the_win() {
        // Killed in the background during the hold, the won run used to be
        // lost: no run file, and a checkpoint from earlier in the race
        // still offered on the title to be raced again.
        let (mut g, _) = held_win();
        let fx = g.focus_lost();
        assert_eq!(endings(&fx), vec![Ending::Won]);
        assert!(fx.contains(&Effect::ClearProgress));
        assert!(!fx.iter().any(|e| matches!(e, Effect::SaveProgress(_))));
        assert_eq!(g.mode, Mode::Results);
        assert!(!g.paused);
        assert_suspension_writes_no_run_or_checkpoint(&mut g);
    }

    #[test]
    fn a_pause_or_back_on_a_held_win_ends_the_hold_and_files_a_win() {
        // A pause menu over the hold offered QUIT, which saved the won run
        // as quit.
        for ev in [Event::Key(K::Escape), Event::Back] {
            let (mut g, _) = held_win();
            let fx = frame(&mut g, vec![ev], vec![]);
            assert!(!g.paused, "{ev:?}");
            assert_eq!(g.mode, Mode::Results, "{ev:?}");
            assert_eq!(endings(&fx), vec![Ending::Won], "{ev:?}");
        }
    }

    #[test]
    fn leaving_the_app_on_a_held_fork_opens_and_checkpoints_the_fork() {
        // The checkpoint was right before (a paused hold captured the
        // fork); the hold now ends first, as it does for a win.
        let mut g = one_finish();
        start(&mut g);
        for _ in 0..2_000 {
            frame(&mut g, vec![], vec![]);
            if g.finish_copy().is_some() || g.mode != Mode::Racing {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Racing, "held on the road");
        let fx = g.focus_lost();
        assert_eq!(g.mode, Mode::Fork);
        let text = fx
            .iter()
            .find_map(|e| match e {
                Effect::SaveProgress(t) => Some(t.clone()),
                _ => None,
            })
            .expect("a checkpoint");
        match crate::progress::read(&text) {
            crate::progress::Read::Checkpoint(c) => assert!(c.forking),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sound_off_is_saved_and_stops_the_title_music() {
        let mut g = game(30.0);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(fx.contains(&Effect::Music(Some(Tune::Title))));
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleSound,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 90.0,
                y: 40.0,
            }],
            vec![],
        );
        assert!(fx.contains(&Effect::SaveSound(false)));
        assert!(fx.contains(&Effect::Music(None)));
        assert!(!g.sound_on);
        assert!(g.quiet());
    }

    #[test]
    fn calm_is_saved_and_starts_off() {
        let mut g = game(30.0);
        assert!(!g.calm);
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleCalm,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 90.0,
                y: 40.0,
            }],
            vec![],
        );
        assert!(fx.contains(&Effect::SaveCalm(true)));
        assert!(g.calm);
        assert!(!Effect::SaveCalm(true).survives_panic());
    }

    #[test]
    fn a_finish_keeps_its_stars_and_a_repeat_does_not_lower_them() {
        let mut g = one_finish();
        start(&mut g);
        let fx = finish_then_lose(&mut g, |_| vec![]);
        let text = fx
            .iter()
            .find_map(|e| match e {
                Effect::SaveStars { text } => Some(text.clone()),
                _ => None,
            })
            .expect("the clear was scored");
        let book = match stars::Book::classify(&text) {
            stars::StarText::Clean(book) => book,
            other => panic!("stars written damaged: {other:?}"),
        };
        let key = (g.seed, 0, 0);
        assert_eq!(book.get(key), Some(3), "a clear with time in hand is three");
        assert_eq!(
            book.get((g.seed, 1, 0)),
            None,
            "running out of time scores nothing"
        );
        assert_eq!(g.stars().get(key), Some(3));
        assert!(g.star_mark().is_none(), "the loss cleared the fork's mark");
        retry(&mut g);
        let fx = finish_then_lose(&mut g, |_| vec![]);
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::SaveStars { .. })),
            "tying three stars does not rewrite the file"
        );
        assert_eq!(g.stars().get(key), Some(3));

        let mut g = one_finish();
        g.start(1, true);
        let mut fx = Vec::new();
        for _ in 0..20_000 {
            fx.extend(frame(&mut g, vec![], vec![]));
            if g.mode == Mode::Results {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Results, "DEMO finishes the short run");
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::SaveStars { .. })),
            "DEMO draws stars and does not save them"
        );
    }

    #[test]
    fn a_finish_is_kept_as_the_tracks_ghost_and_only_a_faster_one_replaces_it() {
        let mut g = one_finish();
        start(&mut g);
        let fx = finish_then_lose(&mut g, weave);
        let text = ghosts_saved(&fx).expect("the finish was kept");
        assert!(
            text.starts_with(&format!("racer-ghosts 2\ng {} ", racer_sim::SIM_EPOCH)),
            "{text}"
        );
        let key = (g.seed, 0, 0);
        assert!(
            text.contains(" timed "),
            "a generated track is timed: {text}"
        );
        let first = g.ghosts().get(key, GhostMode::Timed).unwrap().ticks;
        assert_eq!(first, g.run.as_ref().unwrap().results()[0].ticks);
        assert_eq!(g.ghosts().len(), 1, "a lost track keeps nothing");
        // The same weave again: a tie, nothing written.
        retry(&mut g);
        let fx = finish_then_lose(&mut g, weave);
        assert_eq!(ghosts_saved(&fx), None);
        // Straight down the road is quicker: replaced. Retry by touch.
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 40),
            action: Action::Retry,
        }]);
        let tap = Event::FingerDown {
            index: 0,
            x: 5.0,
            y: 5.0,
        };
        frame(&mut g, vec![tap], vec![]);
        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        let fx = finish_then_lose(&mut g, |_| vec![]);
        assert!(ghosts_saved(&fx).is_some());
        assert!(g.ghosts().get(key, GhostMode::Timed).unwrap().ticks < first);
        assert_eq!(
            run_names(&fx),
            vec![format!("run-{:016x}-2.txt", g.seed)],
            "a retry's run file does not overwrite the first attempt's"
        );
    }

    #[test]
    fn another_epochs_ghost_and_stars_carry_into_this_one_when_raced() {
        use crate::stars::StarText;
        // A finish recorded before a bump: its ghost and stars, saved under
        // the epoch after this one (any other epoch reads the same).
        let mut g = one_finish();
        start(&mut g);
        let seed = g.seed;
        let key = (seed, 0, 0);
        let fx = finish_then_lose(&mut g, weave);
        let now = racer_sim::SIM_EPOCH;
        let then = now + 1;
        let ghost = ghosts_saved(&fx)
            .expect("the finish was kept")
            .replace(&format!("\ng {now} "), &format!("\ng {then} "));
        let best = g.ghosts().get(key, GhostMode::Timed).unwrap().clone();
        let stars = g.stars().get(key).expect("the finish scored");
        let mut book = format!("racer-stars 1\ns {then} {seed:#018x} 0 0 3\n");
        if stars == 3 {
            book = format!("racer-stars 1\ns {then} {:#018x} 0 0 3\n", seed ^ 1);
        }

        let mut g = one_finish();
        g.load_ghosts(&ghost);
        assert!(g.ghosts().is_empty(), "not raced as it stands");
        assert_eq!(g.ghosts().older_len(), 1);
        let StarText::Clean(b) = crate::stars::Book::classify(&book) else {
            panic!("stars file");
        };
        g.load_stars(b);
        assert_eq!(g.stars().earned(), 3, "the colours stay open");
        assert_eq!(g.stars().get(key), None);
        // A run of another seed carries nothing and writes nothing.
        g.start_seed(seed ^ 0x55, false);
        let mut fx = Vec::new();
        while g.mode == Mode::Building {
            fx.extend(frame(&mut g, vec![], vec![]));
        }
        assert_eq!(g.mode, Mode::Racing);
        assert_eq!(ghosts_saved(&fx), None);
        assert!(g.ghost.is_none());
        // Raced again, the old drive is driven now and races beside the
        // player as this epoch's ghost, and the file is rewritten.
        g.go_to_title();
        g.start_seed(seed, false);
        let mut fx = Vec::new();
        while g.mode == Mode::Building {
            fx.extend(frame(&mut g, vec![], vec![]));
        }
        assert_eq!(g.mode, Mode::Racing);
        let text = ghosts_saved(&fx).expect("the carried ghost is written");
        assert!(
            text.contains(&format!("\ng {now} {seed:#018x} 0 0 timed ")),
            "{text}"
        );
        assert!(!text.contains(&format!("\ng {then} ")), "{text}");
        assert_eq!(g.ghosts().get(key, GhostMode::Timed), Some(&best));
        assert!(g.ghost.is_some(), "the carried ghost is raced");
        // Its timed finish scores this epoch's best on the road, and the
        // bank counts the track once.
        assert_eq!(g.stars().get(key), Some(stars));
        assert_eq!(g.stars().earned(), 3 + if stars == 3 { 3 } else { 0 });
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveStars { .. })));
    }

    #[test]
    fn retry_seed_races_the_same_tracks_again() {
        let mut g = game(2.0);
        start(&mut g);
        let seed = g.seed;
        let first = g.run.as_ref().unwrap().race().track().clone();
        while g.mode == Mode::Racing {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Results);
        retry(&mut g);
        assert_eq!(g.seed, seed);
        let run = g.run.as_ref().unwrap();
        assert_eq!(run.run_seed(), seed);
        assert!(
            Arc::ptr_eq(run.race().track(), &first),
            "the very track, from the cache"
        );
        assert!(g.ghost().is_none(), "nothing was finished: no ghost");
        // And with the real generator: the same seed builds the same track.
        use racer_sim::run::{Generate, Tracks};
        let a = Generate.track(seed, 0, 0).expect("proves");
        let b = Generate.track(seed, 0, 0).expect("proves");
        assert_eq!(*a, *b);
    }

    #[test]
    fn the_ghost_races_its_best_beside_the_player_and_reports_each_gate() {
        let mut g = one_finish();
        start(&mut g);
        finish_then_lose(&mut g, |_| vec![]);
        let best = g
            .ghosts()
            .get((g.seed, 0, 0), GhostMode::Timed)
            .unwrap()
            .clone();
        retry(&mut g);
        assert!(g.ghost().is_some(), "a stored best: a ghost");
        // Slower this time: the ghost pulls ahead.
        let mut n = 0;
        let mut notes = Vec::new();
        let mut ghost_done_at = None;
        while g.mode == Mode::Racing {
            frame(&mut g, vec![], weave(n));
            n += 1;
            let race = g.run.as_ref().unwrap().race();
            if let (Some(gh), true) = (g.ghost(), race.tick() > 120) {
                assert!(gh.car().z > race.car().z, "the faster ghost leads");
            }
            if g.ghost().is_none() && ghost_done_at.is_none() {
                ghost_done_at = Some(race.tick());
            }
            if let Some(d) = g.ghost_note() {
                notes.push(d);
            }
        }
        // It finished on its stored tick (seen at the end of that frame),
        // and then was gone.
        let done = ghost_done_at.expect("the ghost finished first");
        assert!(
            done >= best.ticks && done < best.ticks + 3,
            "{done} vs {}",
            best.ticks
        );
        assert!(!notes.is_empty(), "the first gate's delta was shown");
        assert!(notes.iter().all(|&d| d > 0), "behind the ghost: {notes:?}");
        // The note is the player's split minus the ghost's.
        let run = g.run.as_ref().unwrap();
        let (probe, _) = racer_sim::replay::replay_race(
            run.race().track().clone(),
            best.loadout.params(),
            &best.log,
        )
        .unwrap();
        let want = i64::from(run.race().splits()[0]) - i64::from(probe.splits()[0]);
        assert_eq!(notes[0], want);
    }

    #[test]
    fn a_ghost_never_changes_the_players_run() {
        use racer_sim::run::state_hash;
        let mut first = one_finish();
        start(&mut first);
        let fx = finish_then_lose(&mut first, |_| vec![]);
        let text = ghosts_saved(&fx).unwrap();
        let mut with = one_finish();
        let mut without = one_finish();
        with.load_ghosts(&text);
        start(&mut with);
        start(&mut without);
        assert_eq!(with.seed, first.seed);
        assert!(with.ghost().is_some() && without.ghost().is_none());
        let mut n = 0;
        while with.mode == Mode::Racing {
            frame(&mut with, vec![], weave(n));
            frame(&mut without, vec![], weave(n));
            n += 1;
            let (a, b) = (with.run.as_ref().unwrap(), without.run.as_ref().unwrap());
            assert_eq!(state_hash(a), state_hash(b), "frame {n}");
        }
        assert_eq!(without.mode, Mode::Fork);
    }

    #[test]
    fn demo_neither_keeps_nor_races_ghosts() {
        // The ghost of a straight drive of the DEMO's own first track.
        let mut probe = one_finish();
        start(&mut probe);
        let text = ghosts_saved(&finish_then_lose(&mut probe, |_| vec![])).unwrap();
        let mut g = one_finish();
        g.load_ghosts(&text);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Demo,
        }]);
        let down = Event::FingerDown {
            index: 0,
            x: 5.0,
            y: 5.0,
        };
        let mut fx = frame(&mut g, vec![down], vec![]);
        fx.extend(frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]));
        assert!(g.demo() && g.mode == Mode::Racing);
        assert_eq!(g.seed, probe.seed);
        assert!(g.ghost().is_none());
        while g.mode == Mode::Racing {
            fx.extend(frame(&mut g, vec![], vec![]));
        }
        assert_eq!(ghosts_saved(&fx), None);
    }

    #[test]
    fn a_new_run_forgets_the_last_runs_tracks_but_not_todays_daily() {
        let mut g = one_finish();
        let mut i = Intents {
            window: (1080, 2400),
            entropy: 42,
            today: Some(20_800),
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        let daily = crate::daily::keys(crate::daily::daily_seed(20_800));
        assert!(daily.iter().all(|&k| g.built(k)), "prebuilt at the title");
        let mut seeds = Vec::new();
        for n in 0..5u64 {
            i.entropy = 100 + n;
            i.events = vec![Event::Key(K::Enter)];
            g.tick(1.0 / 60.0, &i);
            i.events.clear();
            g.tick(1.0 / 60.0, &i);
            assert_eq!(g.mode, Mode::Racing);
            seeds.push(g.seed);
            assert!(g.built((g.seed, 0, 0)));
            // The fork's two roads are asked for as the race begins.
            g.tick(1.0 / 60.0, &i);
            g.go_to_title();
        }
        let last = *seeds.last().unwrap();
        for &s in &seeds[..seeds.len() - 1] {
            assert!(
                !g.built((s, 0, 0)) && g.track((s, 0, 0)).is_none(),
                "{s:#x}"
            );
        }
        assert!(g.built((last, 0, 0)) && g.built((last, 1, 0)));
        assert!(daily.iter().all(|&k| g.built(k)), "today's daily kept");
        assert_eq!(g.cache.len(), daily.len() + 3);
        // The same seed again (RETRY SEED) still has its roads at once.
        g.start_seed(last, false);
        assert!(g.built((last, 0, 0)));
    }

    #[test]
    fn a_forgotten_seed_can_be_rebuilt_through_the_worker_for_a_new_run_or_from_seed() {
        let mut strip = fixtures::drag_strip();
        let n = strip.checkpoints().len();
        strip.set_allotments(vec![racer_sim::ticks(30.0); n]);
        let track = Arc::new(strip);
        let source: crate::builder::Source = Arc::new(move |_: Key| Ok(track.clone()));
        let mut g = Game::new(Box::new(crate::builder::Worker::with(1, source)));

        let wait_until = |g: &mut Game, pred: &dyn Fn(&Game) -> bool| {
            for _ in 0..200 {
                frame(g, vec![], vec![]);
                if pred(g) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        };

        // Run seed 10, then start seed 20 so `forget_tracks` evicts seed 10.
        g.start_seed(10, false);
        assert!(wait_until(&mut g, &|g| g.mode == Mode::Racing));
        assert!(g.built((10, 0, 0)));
        g.go_to_title();

        g.start_seed(20, false);
        assert!(wait_until(&mut g, &|g| g.mode == Mode::Racing));
        assert!(!g.built((10, 0, 0)), "seed 10 was evicted from the cache");
        g.go_to_title();

        // Asking for seed 10 again (as FROM SEED or a replay/retry does)
        // must not wedge on BUILDING TRACK.
        g.start_seed(10, false);
        assert!(
            wait_until(&mut g, &|g| g.mode == Mode::Racing),
            "forgotten seed stayed stuck in {:?}",
            g.mode
        );
    }

    #[test]
    fn racing_a_track_again_keeps_its_ghost_newest_in_the_store() {
        let mut probe = one_finish();
        start(&mut probe);
        let text = ghosts_saved(&finish_then_lose(&mut probe, |_| vec![])).unwrap();
        let mine = text.lines().nth(1).unwrap().to_string();
        // Another track's ghost, kept after this one's.
        let other = format!(
            "g {} 0x00000000000000aa 0 0 timed 00000 900 v1",
            racer_sim::SIM_EPOCH
        );
        let mut g = one_finish();
        g.load_ghosts(&format!("{text}{other}\n"));
        assert_eq!(
            g.ghosts().encode(racer_sim::SIM_EPOCH).lines().nth(2),
            Some(other.as_str())
        );
        start(&mut g);
        assert!(g.ghost().is_some(), "racing its own ghost");
        let now = g.ghosts().encode(racer_sim::SIM_EPOCH);
        assert_eq!(now.lines().nth(1), Some(other.as_str()));
        assert_eq!(now.lines().nth(2), Some(mine.as_str()), "raced: newest");
    }

    #[test]
    fn in_season_the_stingers_and_the_tune_are_halloweens_and_the_wind_blows() {
        let mut g = game(3.0);
        g.forced_season = Some(Season::Halloween);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(fx.contains(&Effect::Music(Some(Tune::Halloween))));
        start(&mut g);
        let mut heard = Vec::new();
        let mut ambient = 0;
        for _ in 0..300 {
            let fx = frame(&mut g, vec![], vec![]);
            heard.extend(sounds(&fx));
            ambient = ambient.max(g.mixer.sent().ambient_volume);
        }
        assert_eq!(g.mode, Mode::Results);
        assert_eq!(heard, vec![Sfx::Tick, Sfx::Tick, Sfx::TimeUpHalloween]);
        assert!(ambient > 0, "the wind under the engine");
        assert!(g.mixer.sent().silent(), "and gone off the road");
        let fx = frame(&mut g, vec![Event::Key(K::Space)], vec![]);
        assert!(fx.contains(&Effect::Music(Some(Tune::Halloween))));
    }

    #[test]
    fn the_demo_is_silent() {
        for season in [Season::None, Season::Halloween] {
            demo_is_silent(season);
        }
    }

    fn demo_is_silent(season: Season) {
        let mut g = game(60.0);
        g.forced_season = Some(season);
        frame(&mut g, vec![], vec![]);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Demo,
        }]);
        let down = Event::FingerDown {
            index: 0,
            x: 5.0,
            y: 5.0,
        };
        let mut fx = frame(&mut g, vec![down], vec![]);
        fx.extend(frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]));
        assert!(g.demo());
        // Through a whole track, the fork and into the next.
        for _ in 0..60 * 60 {
            fx.extend(frame(&mut g, vec![], vec![]));
        }
        assert!(g.run.as_ref().unwrap().index() >= 1, "DEMO reached a fork");
        assert!(sounds(&fx).is_empty(), "{:?}", sounds(&fx));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Music(Some(_)))));
        assert!(fx
            .iter()
            .all(|e| !matches!(e, Effect::Loops(l) if !l.silent())));
        assert!(fx.contains(&Effect::Music(None)), "the title music stops");
    }

    #[test]
    fn a_timed_race_and_a_free_drive_of_one_layout_keep_separate_ghosts() {
        use racer_sim::layout::Layout;
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        let layout = Layout::from_track(&fixtures::drag_strip());
        let free = crate::custom::Custom::of(layout, None, false).unwrap();
        assert!(!free.timed);
        let mut track = fixtures::drag_strip();
        track.set_allotments(vec![racer_sim::ticks(30.0)]);
        let timed = crate::custom::Custom {
            track: Arc::new(track),
            timed: true,
            ..free.clone()
        };
        let key = free.ghost_key();
        assert_eq!(timed.ghost_key(), key, "one road");
        let drive = |g: &mut Game, c: &crate::custom::Custom, keys: fn(usize) -> Vec<K>| {
            g.start_custom(c.clone());
            let shown = g.ghost().map(|gh| gh.best_ticks());
            let mut n = 0;
            while g.mode == Mode::Racing {
                frame(g, vec![], keys(n));
                n += 1;
            }
            assert_eq!(g.run.as_ref().unwrap().phase(), RunPhase::Won);
            shown
        };
        let ticks = |g: &Game, m: GhostMode| g.ghosts().get(key, m).map(|gh| gh.ticks);
        // A slow timed race: the timed ghost.
        assert_eq!(drive(&mut g, &timed, weave), None);
        let timed_best = ticks(&g, GhostMode::Timed).expect("kept");
        assert_eq!(ticks(&g, GhostMode::Free), None);
        // A faster free drive shows no ghost (the timed one is not its
        // mode), keeps its own, and leaves the timed best alone.
        assert_eq!(drive(&mut g, &free, |_| vec![]), None);
        let free_best = ticks(&g, GhostMode::Free).expect("kept");
        assert!(free_best < timed_best);
        assert_eq!(ticks(&g, GhostMode::Timed), Some(timed_best));
        // Each mode races its own ghost.
        assert_eq!(drive(&mut g, &timed, weave), Some(timed_best));
        assert_eq!(drive(&mut g, &free, weave), Some(free_best));
        // And neither slower drive replaced anything.
        assert_eq!(ticks(&g, GhostMode::Timed), Some(timed_best));
        assert_eq!(ticks(&g, GhostMode::Free), Some(free_best));
        assert_eq!(g.ghosts().len(), 2);
    }

    #[test]
    fn a_custom_race_is_one_track_free_unless_proven_with_its_own_ghost() {
        use racer_sim::layout::Layout;
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        // An unproven layout: free drive, no timer, one track.
        let draft = Layout::from_track(&fixtures::drag_strip());
        let (c, _) = crate::custom::load(&draft.to_code().unwrap(), false).unwrap();
        assert!(!c.timed);
        let key = c.ghost_key();
        g.start_custom(c);
        assert_eq!(g.mode, Mode::Racing);
        assert!(g
            .run
            .as_ref()
            .unwrap()
            .race()
            .track()
            .allot_ticks()
            .is_empty());
        let mut fx = Vec::new();
        for _ in 0..2000 {
            fx.extend(frame(&mut g, vec![], vec![]));
            if g.mode != Mode::Racing {
                break;
            }
        }
        assert_eq!(g.mode, Mode::Results, "finished the strip");
        // Saved as a version 2 run file that replays from its layout alone.
        let saved: Vec<_> = fx
            .iter()
            .filter_map(|e| match e {
                Effect::SaveRun { name, text } => Some((name.clone(), text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, format!("run-layout-{:016x}.txt", key.0));
        let f = racer_sim::replay::decode_run(&saved[0].1).unwrap();
        let l = Layout::from_code(f.layout.as_deref().unwrap()).unwrap();
        let back = f
            .replay
            .reconstruct_single(Arc::new(l.raced_track().unwrap()), CUSTOM_LOADOUT, |_| {})
            .unwrap();
        assert_eq!(
            racer_sim::run::state_hash(&back),
            racer_sim::run::state_hash(g.run.as_ref().unwrap())
        );
        assert_eq!(g.run.as_ref().unwrap().phase(), RunPhase::Won);
        assert!(
            g.ghosts().get(key, GhostMode::Free).is_some(),
            "kept under the layout's key, as a free drive"
        );
        assert!(g.ghosts().get(key, GhostMode::Timed).is_none());
        // RETRY COURSE races it again, with its ghost.
        g.results_sel = 1;
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        assert!(g.custom.is_some() && g.ghost().is_some());
        // A proven layout races timed.
        let course = racer_sim::layout::bundled::layouts().remove(0);
        let (c, _) = crate::custom::load(&course.to_code().unwrap(), false).unwrap();
        g.start_custom(c);
        let race = g.run.as_ref().unwrap().race();
        assert_eq!(race.timer(), course.proof.unwrap().allot_ticks[0]);
    }

    // -----------------------------------------------------------------
    // Bug hunt 2026-12-03: each of these fails on main (a316dae).

    /// A builder that refuses every road, and is asked for each once only,
    /// as the worker is.
    #[derive(Default)]
    struct RefusesOnce {
        asked: BTreeSet<Key>,
        refused: Vec<Key>,
    }

    impl Build for RefusesOnce {
        fn request(&mut self, key: Key) {
            if self.asked.insert(key) {
                self.refused.push(key);
            }
        }
        fn poll(&mut self) -> Vec<(Key, Arc<Track>)> {
            Vec::new()
        }
        fn refused(&mut self) -> Vec<Key> {
            std::mem::take(&mut self.refused)
        }
        fn prove(&mut self, _: u64, _: racer_sim::layout::Layout) {}
        fn proofs(&mut self) -> Vec<(u64, crate::builder::Proved)> {
            Vec::new()
        }
    }

    /// FROM SEED on a road already refused waits for ever: the
    /// builder is never asked twice, so no second answer comes.
    #[test]
    fn from_seed_on_a_refused_road_does_not_wait_for_ever() {
        let mut g = Game::new(Box::new(RefusesOnce::default()));
        frame(&mut g, vec![], vec![]);
        frame(&mut g, vec![Event::Key(K::Char(b'T'))], vec![]);
        assert_eq!(g.mode, Mode::Editor);
        g.editor.page = crate::editor::Page::Seed;
        frame(&mut g, vec![Event::Key(K::Char(b'9'))], vec![]);
        // FORK: refused, and said so.
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        frame(&mut g, vec![], vec![]);
        assert!(g.road_refused((9, 0, 0)));
        assert_eq!(g.editor.pending_fork, None);
        assert_eq!(g.editor.note(), Some("COULD NOT PROVE THIS ROAD"));
        // FORK again: the same answer, not BUILDING TRACK... for good.
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        for _ in 0..10 {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(
            g.editor.pending_fork, None,
            "still waiting for a road the builder will not be asked for again"
        );
        assert_eq!(g.editor.note(), Some("COULD NOT PROVE THIS ROAD"));
    }

    /// Release timing for `Game::tick` on a fixed seed. Not part of `cargo test`:
    ///
    /// ```text
    /// SIM_TICK_OPT=3 cargo test --release -p racer-godot --lib sim_tick_bench -- --ignored --nocapture
    /// ```
    ///
    /// The road is a long fixed fixture (the seed does not regenerate it) so the
    /// number is the frame tick, including the 120 Hz sim steps, and not track
    /// generation. `docs/perf/opt-level.md` records one run per opt-level.
    #[test]
    #[ignore = "timing only; run with --ignored --nocapture at --release"]
    fn sim_tick_bench() {
        use std::hint::black_box;
        use std::time::Instant;
        const SEED: u64 = 20261004;
        const WARMUP: u32 = 120;
        // 20_000 frames is 40_000 sim steps. The road below is long enough
        // that this stays inside the race, so the time is sim ticks, not
        // the results screen.
        const FRAMES: u32 = 20_000;
        let mut g = Game::new(Box::new(Inline::new(|_| {
            let mut b = racer_sim::track::Builder::new();
            for _ in 0..80 {
                b.straight(40).bend(50, 16, 8).straight(20).checkpoint();
            }
            b.straight(20);
            let mut t = b.build();
            let n = t.checkpoints().len();
            t.set_allotments(vec![racer_sim::ticks(180.0); n]);
            t
        })));
        g.fixed_forks = true;
        g.start_seed(SEED, true);
        for _ in 0..8 {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Racing, "seed {SEED} did not reach a race");
        for _ in 0..WARMUP {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Racing, "warmup left the race");
        let ticks0 = g.run.as_ref().unwrap().race().tick();
        let started = Instant::now();
        for _ in 0..FRAMES {
            black_box(frame(&mut g, vec![], vec![]));
        }
        let elapsed = started.elapsed();
        assert_eq!(g.mode, Mode::Racing, "timed frames left the race");
        let race = g.run.as_ref().unwrap().race();
        let ticks1 = race.tick();
        black_box(race.car().z);
        let sim_ticks = ticks1.saturating_sub(ticks0);
        let opt = std::env::var("SIM_TICK_OPT").unwrap_or_else(|_| "default".into());
        println!(
            "sim_tick_bench opt={opt} seed={SEED} frames={FRAMES} sim_ticks={sim_ticks} \
             frame_ns={} sim_tick_ns={}",
            elapsed.as_nanos() / u128::from(FRAMES),
            if sim_ticks == 0 {
                0
            } else {
                elapsed.as_nanos() / u128::from(sim_ticks)
            },
        );
    }

    #[test]
    fn file_effects_do_not_survive_a_panic_and_the_error_screen_does() {
        assert!(Effect::Redraw.survives_panic());
        assert!(Effect::CopyText(String::new()).survives_panic());
        assert!(Effect::ReadClipboard.survives_panic());
        assert!(Effect::Quit.survives_panic());
        assert!(Effect::KeepScreenOn(false).survives_panic());
        assert!(Effect::Buffer { w: 1, h: 1 }.survives_panic());
        assert!(!Effect::RetireCrash.survives_panic());
        assert!(!Effect::ClearProgress.survives_panic());
        assert!(!Effect::SaveProgress(String::new()).survives_panic());
        assert!(!Effect::SaveRun {
            name: "a.txt".into(),
            text: String::new(),
        }
        .survives_panic());
        assert!(!Effect::SaveGhosts {
            text: String::new()
        }
        .survives_panic());
        assert!(!Effect::SaveStars {
            text: String::new()
        }
        .survives_panic());
        assert!(!Effect::SaveDaily {
            text: String::new()
        }
        .survives_panic());
        assert!(!Effect::SaveControls(true).survives_panic());
        assert!(!Effect::SaveTouchPad(false).survives_panic());
        assert!(!Effect::SaveHaptics(true).survives_panic());
        assert!(!Effect::SaveShakeReport(true).survives_panic());
        assert!(!Effect::CaptureScreenshot.survives_panic());
        assert!(Effect::OpenUrl("https://example.invalid".into()).survives_panic());
        assert!(!Effect::Store {
            file: crate::editor::store::StoreFile::Slots,
            text: None,
        }
        .survives_panic());
    }

    #[test]
    fn a_panic_stops_on_an_error_screen_that_copies_or_quits() {
        let mut g = game(30.0);
        start(&mut g);
        let fx = g.broken_tick(0.016, &Intents::default(), || None);
        assert!(g.broken());
        assert!(g.on_menu());
        assert!(!g.busy());
        assert!(fx.iter().all(Effect::survives_panic));
        assert!(fx.iter().any(|e| matches!(e, Effect::Redraw)));
        assert!(fx.contains(&Effect::Music(None)));
        assert!(fx.contains(&Effect::KeepScreenOn(false)));

        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 40, 40),
            action: Action::CopyReport,
        }]);
        let fx = g.broken_tick(
            0.016,
            &Intents {
                events: vec![Event::FingerDown {
                    index: 0,
                    x: 4.0,
                    y: 4.0,
                }],
                ..Intents::default()
            },
            || None,
        );
        assert_eq!(g.crash_note(), Some("REPORT NOT READY"));
        assert!(!fx.iter().any(|e| matches!(e, Effect::CopyText(_))));

        let fx = g.broken_tick(
            0.016,
            &Intents {
                events: vec![Event::Key(K::Enter)],
                ..Intents::default()
            },
            || Some("THE REPORT".into()),
        );
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::CopyText(t) if t == "THE REPORT")));
        assert_eq!(g.crash_note(), Some("REPORT COPIED"));

        let fx = g.broken_tick(
            0.016,
            &Intents {
                events: vec![Event::Key(K::Escape)],
                ..Intents::default()
            },
            || None,
        );
        assert!(fx.contains(&Effect::Quit));
        // A later tick does not race on.
        let tick = g.run.as_ref().unwrap().race().tick();
        let fx = g.tick(0.016, &Intents::default());
        assert!(fx.iter().all(Effect::survives_panic));
        assert_eq!(g.run.as_ref().unwrap().race().tick(), tick);
    }

    #[test]
    fn the_title_copies_last_sessions_report_once() {
        let mut g = game(30.0);
        frame(&mut g, vec![], vec![]);
        g.set_last_crash(Some("old report".into()));
        let fx = frame(&mut g, vec![Event::Key(K::Char(b'C'))], vec![]);
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::CopyText(t) if t == "old report")));
        assert!(fx.contains(&Effect::RetireCrash));
        assert!(g.crash_copied());
        let fx = frame(&mut g, vec![Event::Key(K::Char(b'C'))], vec![]);
        assert!(fx.iter().any(|e| matches!(e, Effect::CopyText(_))));
        assert!(!fx.contains(&Effect::RetireCrash));
    }

    #[test]
    fn starting_a_run_retires_the_report_and_demo_does_not() {
        let mut g = game(30.0);
        g.set_last_crash(Some("old report".into()));
        let mut fx = frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Building);
        assert!(g.has_last_crash());
        fx.extend(frame(&mut g, vec![], vec![]));
        fx.extend(frame(&mut g, vec![], vec![]));
        assert_eq!(g.mode, Mode::Racing);
        assert!(fx.contains(&Effect::RetireCrash));
        assert!(!g.has_last_crash());

        let mut g = game(30.0);
        g.set_last_crash(Some("old report".into()));
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 400),
            action: Action::Demo,
        }]);
        let mut fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 5.0,
                y: 5.0,
            }],
            vec![],
        );
        fx.extend(frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]));
        assert!(g.demo());
        assert!(!fx.contains(&Effect::RetireCrash), "{fx:?}");
        assert!(g.has_last_crash());
    }

    /// The steer level of the first input change logged in the race on
    /// screen.
    fn first_steer(g: &Game) -> i8 {
        let log = g.run.as_ref().unwrap().race().log();
        let Some(racer_sim::replay::Event::Input { input, .. }) = log.first() else {
            panic!("no input logged: {log:?}");
        };
        input.steer_level()
    }

    #[test]
    fn a_steer_held_into_the_finish_does_not_carry_into_the_next_race() {
        let mut g = game(60.0);
        start(&mut g);
        let mut n = 0;
        // Steer only for the last stretch, so the press is at full lock as
        // the car crosses the line.
        while g.mode == Mode::Racing && n < 60 * 60 {
            let race = g.run.as_ref().unwrap().race();
            let near = race.car().z > race.track().finish_z() - 30.0;
            frame(&mut g, vec![], if near { vec![K::D] } else { vec![] });
            n += 1;
        }
        assert_eq!(g.mode, Mode::Fork);
        // Let go at the fork, pick, then press again on the new start line.
        frame(&mut g, vec![], vec![]);
        frame(&mut g, vec![Event::Key(K::Enter)], vec![]);
        assert_eq!(g.mode, Mode::Racing);
        frame(&mut g, vec![], vec![K::D]);
        assert_eq!(first_steer(&g), 1, "a new press starts at the ramp's foot");
    }

    #[test]
    fn a_press_after_a_pause_ramps_again() {
        let mut g = game(60.0);
        start(&mut g);
        for _ in 0..30 {
            frame(&mut g, vec![], vec![K::D]);
        }
        let held = g.run.as_ref().unwrap().race().input();
        assert_eq!(held.steer_level(), racer_sim::input::STEER_LEVELS);
        // Pause holding the key, let go during the pause, press as play
        // resumes: no tick saw the release, but it was a new press.
        frame(&mut g, vec![Event::Key(K::Escape)], vec![K::D]);
        assert!(g.paused);
        frame(&mut g, vec![], vec![]);
        frame(&mut g, vec![Event::Key(K::Escape)], vec![]);
        assert!(!g.paused);
        frame(&mut g, vec![], vec![K::D]);
        let input = g.run.as_ref().unwrap().race().input();
        assert_eq!(input.steer_level(), 1, "{input:?}");
    }

    /// One second of frames at `hz`, in one of three paces: `Even`, every
    /// frame `1/hz`; `Uneven`, frames 30% long and short by turns; `Micros`,
    /// whole microseconds as the engine's clock counts them (6944 and 6945
    /// at 144 Hz), spread so the second is exact. Each pace sums to one
    /// second.
    fn second_of_frames(hz: u32, pace: Pace) -> Vec<f64> {
        let n = hz as usize;
        match pace {
            Pace::Even => vec![1.0 / f64::from(hz); n],
            Pace::Uneven => (0..n)
                .map(|f| {
                    // An odd count leaves the last frame even.
                    let j = if f + 1 == n && n % 2 == 1 {
                        1.0
                    } else if f % 2 == 0 {
                        1.3
                    } else {
                        0.7
                    };
                    j / f64::from(hz)
                })
                .collect(),
            Pace::Micros => (0..n as u64)
                .map(|f| ((f + 1) * 1_000_000 / n as u64 - f * 1_000_000 / n as u64) as f64 / 1e6)
                .collect(),
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Pace {
        Even,
        Uneven,
        Micros,
    }

    #[test]
    fn the_race_is_the_same_at_every_refresh_rate() {
        // Two seconds of play, right then left, at each refresh rate phones
        // and monitors run, with even and uneven frames: 120 sim ticks a
        // second whatever the frame rate, and the same race at the end. A
        // tick due on a frame's last instant runs in that frame, with that
        // frame's keys, so the reversal lands on tick 120 every time. (An
        // f64 sum of frame times ran such a tick a frame late at 48, 144
        // and 165 Hz: `frame::TickClock` counts whole units instead.)
        let mut ends = Vec::new();
        for hz in [30, 48, 50, 60, 75, 90, 120, 144, 165, 240] {
            for pace in [Pace::Even, Pace::Uneven, Pace::Micros] {
                let mut g = game(60.0);
                start(&mut g);
                let from = g.run.as_ref().unwrap().race().tick();
                for keys in [vec![K::D], vec![K::A]] {
                    for delta in second_of_frames(hz, pace) {
                        let i = Intents {
                            keys_held: keys.clone(),
                            window: (1080, 2400),
                            entropy: 42,
                            ..Intents::default()
                        };
                        g.tick(delta, &i);
                    }
                }
                let run = g.run.as_ref().unwrap();
                let ticks = run.race().tick() - from;
                ends.push((hz, pace, ticks, racer_sim::run::state_hash(run)));
            }
        }
        let (_, _, tick, hash) = ends[0];
        assert_eq!(tick, 2 * racer_sim::TICKS_PER_SEC);
        let odd: Vec<_> = ends
            .iter()
            .filter(|&&(_, _, t, h)| (t, h) != (tick, hash))
            .collect();
        assert!(odd.is_empty(), "differ from 30 Hz even: {odd:?}");
    }

    #[test]
    fn a_retry_at_the_attempt_limit_does_not_overflow() {
        // A resumed checkpoint brings its attempt count from a file, so a
        // damaged one can be at the limit when RETRY adds one.
        let mut g = game(2.0);
        start(&mut g);
        for _ in 0..200 {
            frame(&mut g, vec![], vec![]);
        }
        assert_eq!(g.mode, Mode::Results);
        g.attempt = u32::MAX;
        retry(&mut g);
        assert_eq!(g.attempt, u32::MAX);
    }

    fn feed_accel(g: &mut Game, sample: [f32; 3]) -> Vec<Effect> {
        let i = Intents {
            window: (1080, 2400),
            entropy: 42,
            accel: sample,
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i)
    }

    fn shake_phone(g: &mut Game) -> Vec<Effect> {
        let rest = [0.0, -9.81, 0.0];
        for _ in 0..30 {
            feed_accel(g, rest);
        }
        let mut fx = Vec::new();
        for i in 0..8 {
            let x = if i % 2 == 0 { 22.0 } else { -22.0 };
            fx.extend(feed_accel(g, [x, -9.81, 0.0]));
            for _ in 0..4 {
                fx.extend(feed_accel(g, rest));
            }
        }
        fx
    }

    #[test]
    fn a_shake_pauses_the_race_and_asks_before_a_report() {
        let mut g = game(30.0);
        start(&mut g);
        assert_eq!(g.mode, Mode::Racing);
        assert!(!g.paused);
        let fx = shake_phone(&mut g);
        assert!(g.bug_confirm(), "shake opens the confirmation");
        assert!(g.paused, "an accidental bump must not keep racing");
        assert!(fx.iter().any(|e| matches!(e, Effect::CaptureScreenshot)));
        let tick = g.run.as_ref().unwrap().race().tick();
        for _ in 0..30 {
            feed_accel(&mut g, [0.0, -9.81, 0.0]);
        }
        assert_eq!(
            g.run.as_ref().unwrap().race().tick(),
            tick,
            "the paused race does not step under the overlay"
        );
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::CancelReport,
        }]);
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        assert!(!g.bug_overlay());
        assert!(!g.paused, "cancel resumes the race the shake paused");
    }

    #[test]
    fn shake_is_ignored_while_the_overlay_or_the_crash_screen_is_up() {
        let mut g = game(30.0);
        start(&mut g);
        shake_phone(&mut g);
        assert!(g.bug_confirm());
        shake_phone(&mut g);
        assert!(g.bug_confirm(), "a second shake does not stack overlays");

        let mut g = game(30.0);
        start(&mut g);
        g.broken_tick(0.016, &Intents::default(), || None);
        assert!(g.broken());
        shake_phone(&mut g);
        assert!(!g.bug_overlay());
        assert!(g.broken());
    }

    #[test]
    fn shake_to_report_off_ignores_a_shake_and_the_toggle_saves() {
        let mut g = game(30.0);
        g.shake_to_report = false;
        start(&mut g);
        shake_phone(&mut g);
        assert!(!g.bug_overlay());
        assert!(!g.paused);

        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ToggleShakeReport,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        assert!(g.shake_to_report);
        assert!(fx.contains(&Effect::SaveShakeReport(true)));
    }

    #[test]
    fn the_privacy_policy_opens_once_and_leaves_settings_up() {
        let mut g = game(30.0);
        g.settings = true;
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::PrivacyPolicy,
        }]);
        let down = vec![Event::FingerDown {
            index: 0,
            x: 10.0,
            y: 10.0,
        }];
        let fx = frame(&mut g, down, vec![]);
        let open = Effect::OpenUrl(report::PRIVACY_POLICY.into());
        assert_eq!(fx.iter().filter(|e| **e == open).count(), 1);
        assert!(g.settings);
        let fx = frame(&mut g, vec![], vec![]);
        assert!(!fx.contains(&open), "a held finger does not open it again");
    }

    #[test]
    fn confirming_a_report_copies_and_can_open_github() {
        let mut g = game(30.0);
        start(&mut g);
        shake_phone(&mut g);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 200),
            action: Action::ConfirmReport,
        }]);
        frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        assert!(g.bug_report_open());
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 80),
            action: Action::CopyReport,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        let copied = fx.iter().find_map(|e| match e {
            Effect::CopyText(t) => Some(t.as_str()),
            _ => None,
        });
        let text = copied.expect("copy");
        assert!(text.contains("RACER BUG REPORT"), "{text}");
        assert!(text.contains("Nothing was sent anywhere."), "{text}");
        assert!(text.contains("seed:"), "{text}");
        assert_eq!(g.bug_note(), Some("REPORT COPIED"));

        frame(&mut g, vec![Event::FingerUp { index: 0 }], vec![]);
        g.set_buttons(vec![Button {
            rect: crate::layout::Rect::new(0, 0, 180, 80),
            action: Action::OpenIssue,
        }]);
        let fx = frame(
            &mut g,
            vec![Event::FingerDown {
                index: 0,
                x: 10.0,
                y: 10.0,
            }],
            vec![],
        );
        assert!(fx.iter().any(|e| matches!(e, Effect::OpenUrl(_))));
    }

    fn prime_shake_three_peaks(g: &mut Game) {
        let rest = [0.0, -9.81, 0.0];
        for _ in 0..30 {
            feed_accel(g, rest);
        }
        for x in [22.0, -22.0, 22.0] {
            feed_accel(g, [x, -9.81, 0.0]);
            for _ in 0..4 {
                feed_accel(g, rest);
            }
        }
        assert!(
            !g.bug_overlay(),
            "three peaks (two reversals) must not open the overlay yet"
        );
    }

    #[test]
    fn shake_opening_frame_does_not_consume_same_frame_confirm_or_pause() {
        // Space is both DRIFT while racing and CONFIRM on the bug overlay.
        // Completing a shake on the same frame must land on the confirmation
        // screen instead of immediately confirming into the report screen.
        let mut g = game(30.0);
        start(&mut g);
        prime_shake_three_peaks(&mut g);
        let i = Intents {
            events: vec![Event::Key(K::Space)],
            window: (1080, 2400),
            entropy: 42,
            accel: [-22.0, -9.81, 0.0],
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        assert!(
            g.bug_confirm(),
            "same-frame confirm/drift key must not skip confirmation"
        );
        assert!(!g.bug_report_open());
        assert!(g.paused);

        // Likewise, a same-frame pause/back key must not immediately cancel
        // the confirmation screen on the frame the shake opened it.
        let mut g = game(30.0);
        start(&mut g);
        prime_shake_three_peaks(&mut g);
        let i = Intents {
            events: vec![Event::Key(K::Escape)],
            window: (1080, 2400),
            entropy: 42,
            accel: [-22.0, -9.81, 0.0],
            ..Intents::default()
        };
        g.tick(1.0 / 60.0, &i);
        assert!(
            g.bug_confirm(),
            "same-frame pause key must not immediately dismiss confirmation"
        );
        assert!(g.paused);
    }

    #[test]
    fn closing_bug_overlay_after_focus_loss_ends_finish_hold_does_not_keep_screen_on() {
        let mut g = game(60.0);
        start(&mut g);
        let rest = [0.0, -9.81, 0.0];
        for _ in 0..60 * 60 {
            feed_accel(&mut g, rest);
            if g.celebrate.is_some() {
                break;
            }
        }
        assert!(g.celebrate.is_some(), "entered the post-finish hold");
        assert_eq!(g.mode, Mode::Racing);
        assert!(!g.paused);

        // Four alternating peaks (~0.25s < CELEBRATE_SECS) trigger a shake
        // while the post-finish hold is still active.
        for x in [22.0, -22.0, 22.0, -22.0] {
            feed_accel(&mut g, [x, -9.81, 0.0]);
            for _ in 0..4 {
                feed_accel(&mut g, rest);
            }
        }
        assert_eq!(g.mode, Mode::Racing);
        assert!(g.celebrate.is_some());
        assert!(g.bug_confirm());
        assert!(g.paused);

        // Losing focus (e.g. opening GitHub or switching apps) ends the
        // finish hold and leaves Mode::Racing for Mode::Fork.
        g.focus_lost();
        assert_eq!(g.mode, Mode::Fork);
        assert!(!g.paused, "leaving racing for the fork must clear paused");

        // Closing the bug overlay on Mode::Fork must not unpause a race that
        // already ended or re-enable KeepScreenOn on a menu screen.
        let fx = frame(&mut g, vec![Event::Key(K::Escape)], vec![]);
        assert!(!g.bug_overlay());
        assert_eq!(g.mode, Mode::Fork);
        assert!(
            !fx.contains(&Effect::KeepScreenOn(true)),
            "closing the overlay off Mode::Racing must not keep the screen on: {fx:?}"
        );
    }
}

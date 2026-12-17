//! The whole game, played by a monkey.
//!
//! The input is a script of what a player and a platform can do to the
//! core (`racer_godot::app::Game`): taps on whatever buttons the last frame
//! drew, keys, pad buttons, stray fingers, the back gesture, frames long and
//! short, the window resized or gone, the app sent to the background, the
//! clipboard, a full disk, midnight, and the process killed and started
//! again from what it had saved. Every frame with something new in it is
//! drawn, as the node draws it; of a run of idle frames, the last.
//!
//! The game must never panic, and what it writes must be what it reads:
//! each save is checked against its own reader as it is written, and a
//! restart loads the lot.
//!
//! Tracks come from a builder that never generates: the stock tracks, by
//! key, some keys refused. Proofs are the real thing ([`Layout::prove`]),
//! remembered between runs.

#![no_main]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use libfuzzer_sys::fuzz_target;
use racer_fuzz::stock_track;
use racer_godot::app::{Effect, Game};
use racer_godot::builder::{Build, Key, Proved};
use racer_godot::daily::{DailyRecord, DailyText};
use racer_godot::editor::store::{DraftFile, DraftRead, Slots, StoreFile};
use racer_godot::input::{Event, Intents, Key as K, Pad};
use racer_godot::layout::{H_MAX, H_MIN, W};
use racer_godot::progress::{self, Read};
use racer_godot::raster::Canvas;
use racer_godot::screens;
use racer_godot::sprites::Art;
use racer_godot::stars::{Book, StarText};
use racer_godot::touch::Button;
use racer_sim::ghost::{GhostStore, GhostText};
use racer_sim::layout::Layout;
use racer_sim::replay::decode_run;
use racer_sim::track::Track;
use racer_sim::{ticks, SIM_EPOCH};

/// The most frames one script plays. At the longest frame the core takes
/// (0.1 s) that is a minute and a half of racing: several short races.
const MAX_FRAMES: u32 = 900;

/// The stock tracks by key, one key in sixteen refused, and real proofs.
#[derive(Default)]
struct Shop {
    asked: Vec<Key>,
    to_prove: Vec<(u64, Layout)>,
}

/// A number from a key: which track, how long on the clock, refused or not.
fn mix(key: Key) -> u64 {
    let mut x = key.0 ^ (u64::from(key.1) << 32) ^ (u64::from(key.2) << 56);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn refused(key: Key) -> bool {
    mix(key) >> 60 == 0
}

/// The track for `key`: a pure function of it, as a builder's must be. The
/// fixtures have no timers, so they get one from the key, tight enough
/// that a monkey loses some races and wins others.
fn built(key: Key) -> Track {
    let m = mix(key);
    let mut track = (*stock_track(m as u8)).clone();
    if track.allot_ticks().is_empty() {
        let seconds = 2.0 + ((m >> 8) % 8) as f64;
        track.set_allotments(vec![ticks(seconds); track.checkpoints().len()]);
    }
    track
}

thread_local! {
    /// Proofs by layout code. A proof is a pure function of the layout, so
    /// remembering one changes nothing but the time it takes.
    static PROOFS: RefCell<HashMap<String, Proved>> = RefCell::new(HashMap::new());
}

fn prove(layout: &Layout) -> Proved {
    // A layout too long for a code is proven each time it is asked.
    let Ok(code) = layout.to_code() else {
        return layout.prove();
    };
    PROOFS.with_borrow_mut(|proofs| {
        if proofs.len() > 4096 {
            proofs.clear();
        }
        proofs.entry(code).or_insert_with(|| layout.prove()).clone()
    })
}

impl Build for Shop {
    fn request(&mut self, key: Key) {
        if !self.asked.contains(&key) {
            self.asked.push(key);
        }
    }

    fn poll(&mut self) -> Vec<(Key, Arc<Track>)> {
        let (no, yes): (Vec<Key>, Vec<Key>) = std::mem::take(&mut self.asked)
            .into_iter()
            .partition(|&k| refused(k));
        // The refused are handed over at `refused`, which the game calls
        // first: keep them for the next frame.
        self.asked = no;
        yes.into_iter().map(|k| (k, Arc::new(built(k)))).collect()
    }

    fn refused(&mut self) -> Vec<Key> {
        let (no, yes): (Vec<Key>, Vec<Key>) = std::mem::take(&mut self.asked)
            .into_iter()
            .partition(|&k| refused(k));
        self.asked = yes;
        no
    }

    fn prove(&mut self, job: u64, layout: Layout) {
        self.to_prove.push((job, layout));
    }

    fn proofs(&mut self) -> Vec<(u64, Proved)> {
        std::mem::take(&mut self.to_prove)
            .into_iter()
            .map(|(job, l)| (job, prove(&l)))
            .collect()
    }
}

/// What the node keeps for the game between launches, and the clipboard.
#[derive(Default)]
struct Disk {
    ghosts: Option<String>,
    stars: Option<String>,
    daily: Option<String>,
    progress: Option<String>,
    slots: Option<String>,
    draft: Option<String>,
    clipboard: String,
    /// Whether a layouts file can be written.
    full: bool,
}

/// The art, drawn once.
fn art() -> &'static Art {
    static ART: OnceLock<Art> = OnceLock::new();
    ART.get_or_init(Art::new)
}

/// The game as the node starts it (`game.rs`, `ready`): every save read
/// back by the reader the node uses. Nothing here was written by anyone
/// but the game, so nothing may read as damaged.
fn launch(disk: &Disk) -> Game {
    let mut g = Game::new(Box::new(Shop::default()));
    if let Some(text) = &disk.ghosts {
        match GhostStore::classify(text, SIM_EPOCH) {
            GhostText::Clean(store) => g.load_ghost_store(store),
            other => panic!("the game's own ghosts read as {other:?}"),
        }
    }
    if let Some(text) = &disk.stars {
        match Book::classify(text) {
            StarText::Clean(book) => g.load_stars(book),
            other => panic!("the game's own stars read as {other:?}"),
        }
    }
    if let Some(text) = &disk.daily {
        match DailyRecord::classify(text) {
            DailyText::Record(_) => g.load_daily(text),
            other => panic!("the game's own daily record reads as {other:?}"),
        }
    }
    if let Some(text) = &disk.slots {
        let slots = Slots::decode(Some(text));
        assert_eq!(slots.note, None, "the game's own slots: {text:?}");
        assert!(slots.writable);
    }
    if let Some(text) = &disk.draft {
        let read = DraftFile::decode(Some(text));
        assert!(
            matches!(read, DraftRead::Draft(_)),
            "the game's own draft reads as {read:?}"
        );
    }
    g.load_layouts(disk.slots.as_deref(), disk.draft.as_deref());
    if let Some(text) = &disk.progress {
        match progress::read(text) {
            Read::Checkpoint(c) => g.offer_resume(c),
            other => panic!("the game's own checkpoint reads as {other:?}"),
        }
    }
    g
}

/// A session: the game, the screen, and the world around them.
struct Session {
    g: Game,
    canvas: Canvas,
    buttons: Vec<Button>,
    disk: Disk,
    intents: Intents,
    delta: f64,
    frames: u32,
}

impl Session {
    /// Do what the game asked, as the node does (`game.rs`, `apply`).
    fn apply(&mut self, fx: Vec<Effect>, depth: u32) {
        for effect in fx {
            match effect {
                Effect::Buffer { w, h } => {
                    assert_eq!(w, W);
                    assert!((H_MIN..=H_MAX).contains(&h), "buffer height {h}");
                }
                Effect::SaveRun { name, text } => {
                    assert!(
                        !name.is_empty()
                            && name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric()
                                    || matches!(b, b'-' | b'_' | b'.'))
                            && !name.starts_with('.'),
                        "run file name {name:?}"
                    );
                    if let Err(e) = decode_run(&text) {
                        panic!("the game's own run does not read: {e:?}\n{text}");
                    }
                }
                Effect::SaveGhosts { text } => {
                    assert!(
                        matches!(GhostStore::classify(&text, SIM_EPOCH), GhostText::Clean(_)),
                        "ghosts written damaged"
                    );
                    self.disk.ghosts = Some(text);
                }
                Effect::SaveStars { text } => {
                    assert!(
                        matches!(Book::classify(&text), StarText::Clean(_)),
                        "stars written damaged: {text:?}"
                    );
                    self.disk.stars = Some(text);
                }
                Effect::SaveDaily { text } => {
                    assert!(
                        matches!(DailyRecord::classify(&text), DailyText::Record(_)),
                        "daily record written damaged: {text:?}"
                    );
                    self.disk.daily = Some(text);
                }
                Effect::SaveProgress(text) => {
                    assert!(
                        matches!(progress::read(&text), Read::Checkpoint(_)),
                        "checkpoint written damaged: {text:?}"
                    );
                    self.disk.progress = Some(text);
                }
                Effect::ClearProgress => self.disk.progress = None,
                Effect::Store { file, text } => {
                    let ok = !self.disk.full;
                    if ok {
                        match file {
                            StoreFile::Slots => self.disk.slots = text,
                            StoreFile::Draft => self.disk.draft = text,
                        }
                    }
                    self.g.stored(file, ok);
                }
                Effect::CopyText(text) => self.disk.clipboard = text,
                Effect::ReadClipboard => {
                    // A paste that asks for a paste would never end.
                    assert!(depth < 4, "pasting asks to paste again");
                    let fx = self.g.pasted(&self.disk.clipboard.clone());
                    self.apply(fx, depth + 1);
                }
                _ => {}
            }
        }
    }

    /// One frame: the events, the tick, what it asked for, and the picture.
    fn frame(&mut self, events: Vec<Event>) {
        self.step(events);
        self.draw();
    }

    /// `n` frames with nothing new in them, the last one drawn. Drawing is
    /// most of a script's time, and frames in between draw the same screens
    /// as the frames either side; the buttons a tap aims at come from the
    /// last.
    fn pass(&mut self, n: u32) {
        for _ in 1..n {
            self.step(Vec::new());
        }
        if n > 0 {
            self.frame(Vec::new());
        }
    }

    /// A frame's events, the tick and what it asked for, not drawn.
    fn step(&mut self, events: Vec<Event>) {
        self.frames += 1;
        self.intents.events = events;
        let demo = self.g.demo();
        let fx = self.g.tick(self.delta, &self.intents);
        if demo && self.g.demo() {
            // "Never for DEMO" (`app.rs`, `Effect`).
            for effect in &fx {
                assert!(
                    !matches!(
                        effect,
                        Effect::SaveRun { .. }
                            | Effect::SaveGhosts { .. }
                            | Effect::SaveStars { .. }
                            | Effect::SaveDaily { .. }
                            | Effect::Store { .. }
                    ),
                    "DEMO asked for {effect:?}"
                );
            }
        }
        self.apply(fx, 0);
        if let Some(run) = &self.g.run {
            let car = run.race().car();
            assert!(
                car.z.is_finite() && car.x.is_finite() && car.v.is_finite() && car.v >= 0.0,
                "{car:?}"
            );
        }
    }

    /// The picture, and the buttons the next frame's touches go to.
    fn draw(&mut self) {
        self.buttons = screens::frame(&mut self.g, &mut self.canvas, art());
        assert_eq!(
            (self.canvas.w, self.canvas.h),
            (self.g.layout.w, self.g.layout.h)
        );
        self.g.set_buttons(self.buttons.clone());
    }

    fn done(&self) -> bool {
        self.frames >= MAX_FRAMES
    }
}

/// The keys the node sends: the named ones, then letters and digits.
fn key(n: u8) -> K {
    const NAMED: [K; 16] = [
        K::Enter,
        K::Escape,
        K::Up,
        K::Down,
        K::Left,
        K::Right,
        K::Space,
        K::Shift,
        K::A,
        K::D,
        K::W,
        K::S,
        K::P,
        K::Backspace,
        K::Enter,
        K::Escape,
    ];
    const TYPED: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let n = n as usize % (NAMED.len() + TYPED.len());
    match NAMED.get(n) {
        Some(&k) => k,
        None => K::Char(TYPED[n - NAMED.len()]),
    }
}

const PADS: [Pad; 14] = [
    Pad::South,
    Pad::East,
    Pad::Up,
    Pad::Down,
    Pad::Left,
    Pad::Right,
    Pad::West,
    Pad::North,
    Pad::L1,
    Pad::R1,
    Pad::L2,
    Pad::R2,
    Pad::Start,
    Pad::Back,
];

/// The keys a hold can be of: steering, throttle, brake, boost.
const HELD: [K; 8] = [
    K::Up,
    K::Left,
    K::Right,
    K::Down,
    K::Space,
    K::Shift,
    K::A,
    K::D,
];

/// Windows a platform reports: phones tall and wide, desktops, a sliver,
/// and none at all (minimised).
const WINDOWS: [(i32, i32); 10] = [
    (1080, 2400),
    (1080, 1920),
    (720, 1280),
    (2400, 1080),
    (1920, 1080),
    (800, 600),
    (360, 4000),
    (4000, 300),
    (1, 1),
    (0, 0),
];

const DELTAS: [f64; 6] = [1.0 / 60.0, 0.1, 1.0 / 120.0, 1.0 / 30.0, 0.0, 0.004];

fuzz_target!(|data: &[u8]| {
    let Some((&first, script)) = data.split_first() else {
        return;
    };
    // An argument the script ran out of is 0.
    let mut script = script.iter().copied();
    let mut next = move || script.next();

    let disk = Disk::default();
    let mut s = Session {
        g: launch(&disk),
        canvas: Canvas::new(1, 1),
        buttons: Vec::new(),
        disk,
        intents: Intents {
            window: WINDOWS[(first & 7) as usize],
            entropy: u64::from(first),
            // Some launches do not know the day yet.
            today: (first & 0x80 == 0).then_some(20_800 + u64::from(first >> 3 & 3)),
            ..Intents::default()
        },
        delta: 0.1,
        frames: 0,
    };
    s.frame(Vec::new());

    while let Some(op) = next() {
        if s.done() {
            break;
        }
        let mut next = || next().unwrap_or(0);
        let arg = next();
        match op % 16 {
            // Time passes.
            0..=2 => s.pass(u32::from(arg % 32) + 1),
            // A tap on a button the last frame drew, held a while or not.
            3..=6 => {
                if s.buttons.is_empty() {
                    s.frame(Vec::new());
                    continue;
                }
                let r = s.buttons[arg as usize % s.buttons.len()].rect;
                let (x, y) = ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32);
                let index = i32::from(op >> 4 & 1);
                s.frame(vec![Event::FingerDown { index, x, y }]);
                if op % 16 == 6 {
                    s.pass(u32::from(arg >> 4));
                }
                s.frame(vec![Event::FingerUp { index }]);
            }
            7 => s.frame(vec![Event::Key(key(arg))]),
            8 => s.frame(vec![Event::Pad(PADS[arg as usize % PADS.len()])]),
            // Keys held from here on; the ones newly down are also events.
            9 => {
                let held: Vec<K> = (0..8)
                    .filter(|b| arg >> b & 1 == 1)
                    .map(|b| HELD[b])
                    .collect();
                let events = held
                    .iter()
                    .filter(|k| !s.intents.keys_held.contains(k))
                    .map(|&k| Event::Key(k))
                    .collect();
                s.intents.keys_held = held;
                s.frame(events);
            }
            // Pad buttons held, and the stick.
            10 => {
                let stick = next();
                let held: Vec<Pad> = (0..8)
                    .filter(|b| arg >> b & 1 == 1)
                    .map(|b| PADS[b])
                    .collect();
                let events = held
                    .iter()
                    .filter(|p| !s.intents.pads_held.contains(p))
                    .map(|&p| Event::Pad(p))
                    .collect();
                s.intents.pads_held = held;
                s.intents.stick_x = (f32::from(stick) - 127.5) / 127.5;
                s.frame(events);
            }
            // A finger anywhere, in any order: down, moved, up.
            11 => {
                let (x, y) = (next(), next());
                let x = f32::from(x) * (W as f32 + 20.0) / 255.0 - 10.0;
                let y = f32::from(y) * (H_MAX as f32 + 20.0) / 255.0 - 10.0;
                let index = i32::from(arg >> 2 & 3);
                s.frame(vec![match arg & 3 {
                    0 | 3 => Event::FingerDown { index, x, y },
                    1 => Event::FingerMoved { index, x, y },
                    _ => Event::FingerUp { index },
                }]);
            }
            12 => s.frame(vec![Event::Back]),
            // The world outside the game.
            13 => match arg % 8 {
                0 => {
                    let fx = s.g.focus_lost();
                    s.apply(fx, 0);
                    s.intents.clear();
                }
                1 => s.intents.window = WINDOWS[next() as usize % WINDOWS.len()],
                2 => {
                    let h = s.intents.window.1;
                    s.intents.bottom_inset = [0, 63, 126, h / 2, h][next() as usize % 5];
                }
                3 => s.intents.today = Some(s.intents.today.map_or(20_800, |d| d + 1)),
                4 => s.delta = DELTAS[next() as usize % DELTAS.len()],
                5 => s.intents.entropy = u64::from(next()) * 0x0101_0101_0101_0101,
                6 => s.disk.full = !s.disk.full,
                _ => s.frame(Vec::new()),
            },
            // Something else put on the clipboard: a course's code, or
            // anything at all.
            14 => {
                s.disk.clipboard = if arg & 1 == 0 {
                    Layout::from_track(&stock_track(arg >> 1))
                        .to_code()
                        .unwrap_or_default()
                } else {
                    let raw: Vec<u8> = (0..arg >> 1).map(|_| next()).collect();
                    String::from_utf8_lossy(&raw).into_owned()
                };
            }
            // The process is killed, and the game launched again from what
            // it had saved.
            _ => {
                let disk = std::mem::take(&mut s.disk);
                s.g = launch(&disk);
                s.disk = disk;
                s.buttons.clear();
                s.intents.clear();
                s.frame(Vec::new());
            }
        }
    }
    // Whatever was saved by the end is loadable.
    launch(&s.disk);
});

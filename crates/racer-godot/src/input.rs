//! Engine-free input: keys, pad buttons and touches as the core sees them,
//! every binding, and the quantisation to the sim's one-byte [`Input`].
//!
//! All bindings live here, in Rust; project.godot has no input map. The
//! node (`game.rs`) turns Godot's events into [`Event`]s and polls what is
//! held into [`Intents`] once a frame; nothing here names a Godot type.
//!
//! Touch and keys are equally first-class and end in the same byte:
//! a key or an original touch button builds up to full lock through [`SteerRamp`], a
//! stick or one-thumb drag is proportional through [`Input::from_axis`], so a replay cannot
//! tell the devices apart (DESIGN §3.1).

use racer_sim::input::Input;

/// The keys the game reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    A,
    D,
    W,
    S,
    Space,
    Shift,
    Enter,
    Escape,
    P,
    /// A letter or digit typed, upper case (`b'A'`..`b'Z'`, `b'0'`..`b'9'`):
    /// sent beside the named keys above, for typing names and seeds and
    /// for the editor's shortcuts.
    Char(u8),
    /// Backspace: delete the last character typed.
    Backspace,
}

/// Pad buttons the game reads (Godot's SDL layout: `South` is Xbox A).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    Left,
    Right,
    Up,
    Down,
    South,
    East,
    West,
    North,
    L1,
    R1,
    L2,
    R2,
    Start,
    Back,
}

/// Something the player did, oldest first within a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// A key went down (not a repeat).
    Key(Key),
    /// A pad button went down.
    Pad(Pad),
    /// A finger touched down at buffer pixel `(x, y)`.
    FingerDown { index: i32, x: f32, y: f32 },
    /// A finger moved.
    FingerMoved { index: i32, x: f32, y: f32 },
    /// A finger lifted.
    FingerUp { index: i32 },
    /// Android's back gesture.
    Back,
}

/// One frame of input as the node saw it, and the outside world the core
/// may not read for itself.
#[derive(Clone, Debug, Default)]
pub struct Intents {
    /// Everything since the last frame, oldest first.
    pub events: Vec<Event>,
    /// Keys down now.
    pub keys_held: Vec<Key>,
    /// Pad buttons down now, on any pad.
    pub pads_held: Vec<Pad>,
    /// The left stick's x, `-1..=1`, already dead-zoned by the node.
    pub stick_x: f32,
    /// The window, screen pixels.
    pub window: (i32, i32),
    /// Screen pixels at the bottom of the window that touches must avoid:
    /// the system's gesture area on a phone, 0 on a desktop.
    pub bottom_inset: i32,
    /// Entropy for a new run's seed (the node reads the clock).
    pub entropy: u64,
    /// Today, whole UTC days since the Unix epoch, for the daily run (the
    /// node reads the clock; nothing in the core or the sim does). `None`
    /// until known.
    pub today: Option<u64>,
    /// Accelerometer, m/s², as `Input.get_accelerometer` reports it
    /// (including gravity). `[0, 0, 0]` on a device with none. Used only
    /// by shake-to-report; never mixed into the sim or a replay.
    pub accel: [f32; 3],
}

impl Intents {
    /// Nothing pressed or held; the window, entropy and day are kept.
    pub fn clear(&mut self) {
        self.events.clear();
        self.keys_held.clear();
        self.pads_held.clear();
        self.stick_x = 0.0;
    }

    fn key(&self, k: &[Key]) -> bool {
        self.keys_held.iter().any(|h| k.contains(h))
    }

    fn pad(&self, p: &[Pad]) -> bool {
        self.pads_held.iter().any(|h| p.contains(h))
    }
}

/// Stick deflection below this reads as centred.
pub const STICK_DEAD: f32 = 0.2;

/// Keys and pad buttons for each control. Touch adds to these in `app`.
pub mod bind {
    use super::{Key, Pad};
    pub const LEFT: &[Key] = &[Key::Left, Key::A];
    pub const RIGHT: &[Key] = &[Key::Right, Key::D];
    pub const BRAKE: &[Key] = &[Key::Down, Key::S];
    pub const DRIFT: &[Key] = &[Key::Space, Key::Shift];
    pub const CONFIRM: &[Key] = &[Key::Enter, Key::Space];
    pub const PAUSE: &[Key] = &[Key::Escape, Key::P];
    pub const PAD_LEFT: &[Pad] = &[Pad::Left];
    pub const PAD_RIGHT: &[Pad] = &[Pad::Right];
    pub const PAD_BRAKE: &[Pad] = &[Pad::Down, Pad::West, Pad::L1, Pad::L2];
    pub const PAD_DRIFT: &[Pad] = &[Pad::South, Pad::R1, Pad::R2];
    pub const PAD_CONFIRM: &[Pad] = &[Pad::South, Pad::Start];
    pub const PAD_PAUSE: &[Pad] = &[Pad::Start, Pad::Back];
    /// DAILY on the title (keys: a typed `D`).
    pub const PAD_DAILY: &[Pad] = &[Pad::North];
    /// START a new run even when the confirm button would Continue.
    pub const PAD_NEW_RUN: &[Pad] = &[Pad::West];
    pub const MENU_LEFT: &[Key] = &[Key::Left, Key::A];
    pub const MENU_RIGHT: &[Key] = &[Key::Right, Key::D];
    pub const MENU_UP: &[Key] = &[Key::Up, Key::W];
    pub const MENU_DOWN: &[Key] = &[Key::Down, Key::S];
    pub const PAD_UP: &[Pad] = &[Pad::Up];
    pub const PAD_DOWN: &[Pad] = &[Pad::Down];
}

/// What the player is holding, from every device but touch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controls {
    pub left: bool,
    pub right: bool,
    pub brake: bool,
    pub drift: bool,
    /// Stick x, `-1..=1`.
    pub stick: f32,
}

impl Controls {
    /// Keys and pads held in `i`.
    pub fn held(i: &Intents) -> Controls {
        Controls {
            left: i.key(bind::LEFT) || i.pad(bind::PAD_LEFT),
            right: i.key(bind::RIGHT) || i.pad(bind::PAD_RIGHT),
            brake: i.key(bind::BRAKE) || i.pad(bind::PAD_BRAKE),
            drift: i.key(bind::DRIFT) || i.pad(bind::PAD_DRIFT),
            stick: if i.stick_x.is_finite() && i.stick_x.abs() > STICK_DEAD {
                i.stick_x.clamp(-1.0, 1.0)
            } else {
                0.0
            },
        }
    }

    /// Either source held: `self` or `other`; a pushed stick is kept.
    pub fn or(self, other: Controls) -> Controls {
        Controls {
            left: self.left || other.left,
            right: self.right || other.right,
            brake: self.brake || other.brake,
            drift: self.drift || other.drift,
            stick: if self.stick.is_finite() && self.stick.abs() > STICK_DEAD {
                self.stick
            } else {
                other.stick
            },
        }
    }

    /// The sim's byte. A digital direction is full lock and overrides the
    /// stick; both directions cancel out to straight; otherwise the stick,
    /// rescaled past the dead zone, picks one of the seven levels.
    pub fn quantise(self) -> Input {
        if self.left || self.right {
            return Input::from_keys(self.left, self.right, self.brake, self.drift);
        }
        let s = self.stick;
        // Inside the dead zone is straight. The touch drag's axis reaches
        // here unfiltered (Controls::held zeroes only a pad's stick), and
        // rescaling a value inside the zone flips its sign: a short drag
        // right steered left.
        let axis = if s.abs() <= STICK_DEAD {
            0.0
        } else {
            s.signum() * (s.abs() - STICK_DEAD) / (1.0 - STICK_DEAD)
        };
        Input::from_axis(axis as f64, self.brake, self.drift)
    }
}

/// Sim ticks a held key or button spends at each partial lock before the
/// next: level 1 for 10 ticks (83 ms), level 2 for 14 more, full lock from
/// 24 ticks (200 ms). A tap nudges; a hold still reaches full lock in time
/// for any corner. Without it, full lock on the first tick put the car on
/// the verge after about 1.5 s at 150 km/h (NOTES.md, M2a device notes).
pub const RAMP_TICKS: [u32; 2] = [10, 14];

/// Turns a digital direction (keys, d-pad, touch buttons) into steering
/// that builds over [`RAMP_TICKS`]. Stepped once per sim tick, so the ramp
/// is the same at 30, 60 or 120 frames a second, and the shaped byte is
/// what the sim and the replay log see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SteerRamp {
    /// The direction being held: -1, 0 or 1.
    dir: i8,
    /// Ticks it has been held.
    ticks: u32,
}

impl SteerRamp {
    /// One sim tick: `input` as quantised, `digital` when a key or button
    /// (not the stick) set its direction. Releasing or reversing restarts
    /// the ramp; a stick passes through untouched.
    pub fn shape(&mut self, input: Input, digital: bool) -> Input {
        let dir = if digital {
            input.steer_level().signum()
        } else {
            0
        };
        if dir != self.dir {
            self.dir = dir;
            self.ticks = 0;
        }
        if dir == 0 {
            return input;
        }
        let level = if self.ticks < RAMP_TICKS[0] {
            1
        } else if self.ticks < RAMP_TICKS[0] + RAMP_TICKS[1] {
            2
        } else {
            racer_sim::input::STEER_LEVELS
        };
        self.ticks = self.ticks.saturating_add(1);
        Input::new(dir * level, input.brake(), input.drift())
    }
}

/// Whether `e` is a press of one of `keys` or `pads`.
pub fn pressed(e: &Event, keys: &[Key], pads: &[Pad]) -> bool {
    match e {
        Event::Key(k) => keys.contains(k),
        Event::Pad(p) => pads.contains(p),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(keys: &[Key], stick: f32) -> Input {
        let i = Intents {
            keys_held: keys.to_vec(),
            stick_x: stick,
            ..Intents::default()
        };
        Controls::held(&i).quantise()
    }

    #[test]
    fn a_held_direction_ramps_to_full_lock_in_200_ms() {
        let mut r = SteerRamp::default();
        let right = Input::from_keys(false, true, false, true);
        let levels: Vec<i8> = (0..30)
            .map(|_| r.shape(right, true).steer_level())
            .collect();
        assert!(levels[..10].iter().all(|&l| l == 1));
        assert!(levels[10..24].iter().all(|&l| l == 2));
        assert!(levels[24..].iter().all(|&l| l == 3));
        // The buttons pass through.
        assert!(r.shape(right, true).drift());
    }

    #[test]
    fn releasing_or_reversing_restarts_the_ramp() {
        let mut r = SteerRamp::default();
        let left = Input::from_keys(true, false, false, false);
        let right = Input::from_keys(false, true, false, false);
        for _ in 0..40 {
            r.shape(left, true);
        }
        assert_eq!(r.shape(right, true).steer_level(), 1, "reversal starts low");
        assert_eq!(r.shape(Input::NEUTRAL, true).steer_level(), 0);
        assert_eq!(
            r.shape(left, true).steer_level(),
            -1,
            "a new press starts low"
        );
    }

    #[test]
    fn the_stick_is_not_ramped() {
        let mut r = SteerRamp::default();
        let full = Input::from_axis(1.0, false, false);
        assert_eq!(r.shape(full, false).steer_level(), 3);
    }

    #[test]
    fn keys_are_full_lock_and_cancel() {
        assert_eq!(held(&[Key::Left], 0.0).steer_level(), -3);
        assert_eq!(held(&[Key::D], 0.0).steer_level(), 3);
        assert_eq!(held(&[Key::Left, Key::Right], 0.0).steer_level(), 0);
        assert_eq!(held(&[], 0.0), Input::NEUTRAL);
        let i = held(&[Key::Down, Key::Shift], 0.0);
        assert!(i.brake() && i.drift());
        assert!(held(&[Key::Space], 0.0).drift());
    }

    #[test]
    fn the_stick_is_proportional_past_its_dead_zone() {
        assert_eq!(held(&[], 0.15).steer_level(), 0);
        assert_eq!(held(&[], -0.15).steer_level(), 0);
        assert_eq!(held(&[], 0.5).steer_level(), 1);
        assert_eq!(held(&[], 0.75).steer_level(), 2);
        assert_eq!(held(&[], 1.0).steer_level(), 3);
        assert_eq!(held(&[], -1.0).steer_level(), -3);
        // A key overrides the stick.
        assert_eq!(held(&[Key::Left], 1.0).steer_level(), -3);
    }

    #[test]
    fn a_stick_never_steers_the_other_way() {
        // The touch drag's axis comes in without Controls::held's dead zone.
        for i in 1..=100 {
            let s = i as f32 / 100.0;
            for (stick, sign) in [(s, 1), (-s, -1)] {
                let c = Controls {
                    stick,
                    ..Controls::default()
                };
                let level = c.quantise().steer_level();
                assert!(level * sign >= 0, "stick {stick} steered {level}");
                if stick.abs() <= STICK_DEAD {
                    assert_eq!(level, 0, "stick {stick} is inside the dead zone");
                }
            }
        }
    }

    #[test]
    fn pads_bind_like_keys() {
        let i = Intents {
            pads_held: vec![Pad::Right, Pad::South, Pad::L2],
            ..Intents::default()
        };
        let q = Controls::held(&i).quantise();
        assert_eq!(q.steer_level(), 3);
        assert!(q.drift() && q.brake());
        assert!(pressed(
            &Event::Pad(Pad::Start),
            bind::CONFIRM,
            bind::PAD_CONFIRM
        ));
        assert!(pressed(
            &Event::Key(Key::Escape),
            bind::PAUSE,
            bind::PAD_PAUSE
        ));
        assert!(!pressed(&Event::Back, bind::PAUSE, bind::PAD_PAUSE));
    }

    #[test]
    fn controls_combine() {
        let a = Controls {
            left: true,
            ..Controls::default()
        };
        let b = Controls {
            drift: true,
            stick: 0.6,
            ..Controls::default()
        };
        let c = a.or(b);
        assert!(c.left && c.drift);
        assert_eq!(c.stick, 0.6);
    }

    #[test]
    fn dead_zone_or_non_finite_stick_does_not_mask_other_stick() {
        let pad = Controls {
            stick: 1.0,
            ..Controls::default()
        };
        for quiet in [
            0.0,
            0.1,
            -0.15,
            STICK_DEAD,
            -STICK_DEAD,
            f32::NAN,
            f32::INFINITY,
        ] {
            let touch = Controls {
                stick: quiet,
                ..Controls::default()
            };
            let combined = touch.or(pad);
            assert_eq!(
                combined.stick, 1.0,
                "quiet/invalid touch stick {quiet} masked active pad stick"
            );
            assert_eq!(combined.quantise().steer_level(), 3);
        }
        // Active stick still takes priority over the fallback stick.
        let active = Controls {
            stick: -0.6,
            ..Controls::default()
        };
        assert_eq!(active.or(pad).stick, -0.6);
        // Controls::held treats exact dead-zone boundary and non-finite inputs as 0.0.
        for dead in [
            STICK_DEAD,
            -STICK_DEAD,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let i = Intents {
                stick_x: dead,
                ..Intents::default()
            };
            assert_eq!(
                Controls::held(&i).stick,
                0.0,
                "stick_x {dead} should be filtered to 0.0"
            );
        }
    }
}

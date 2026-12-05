//! Haptics: what the player feels through the phone or the pad.
//!
//! A pulse follows a sound the race made, so it needs no state of its own:
//! [`Haptic::of`] names the pulse for a one-shot, and the frame sends the
//! strongest one ([`strongest`]). Menu clicks, the countdown and DEMO are
//! not felt.

use crate::audio::Sfx;

/// A pulse the player feels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Haptic {
    /// A checkpoint gate passed: a tap.
    Gate,
    /// A mini boost paid out.
    BoostMini,
    /// A super boost paid out.
    BoostSuper,
    /// A spin: the heaviest pulse in a race.
    Spin,
    /// The timer ran out.
    TimeUp,
    /// The run is won.
    Win,
}

/// How long and how hard a [`Haptic`] is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pulse {
    /// Length in milliseconds.
    pub ms: i32,
    /// Strength, 0 to 1: the phone's amplitude, the pad's strong motor.
    pub strength: f32,
}

impl Haptic {
    /// The pulse that goes with a sound, if it has one. Takes the sound
    /// before its seasonal swap.
    pub fn of(s: Sfx) -> Option<Haptic> {
        match s {
            Sfx::Chime | Sfx::ChimeHalloween => Some(Haptic::Gate),
            Sfx::BoostMini => Some(Haptic::BoostMini),
            Sfx::BoostSuper => Some(Haptic::BoostSuper),
            Sfx::Spin => Some(Haptic::Spin),
            Sfx::TimeUp | Sfx::TimeUpHalloween => Some(Haptic::TimeUp),
            Sfx::Win | Sfx::WinHalloween => Some(Haptic::Win),
            Sfx::Click | Sfx::Tick => None,
        }
    }

    pub fn pulse(self) -> Pulse {
        let (ms, strength) = match self {
            Haptic::Gate => (20, 0.35),
            Haptic::BoostMini => (40, 0.5),
            Haptic::BoostSuper => (90, 0.8),
            Haptic::Spin => (220, 1.0),
            Haptic::TimeUp => (350, 0.7),
            Haptic::Win => (160, 0.6),
        };
        Pulse { ms, strength }
    }
}

/// The one pulse to send for a frame's sounds: a new pulse cuts the last
/// one off, so only the strongest is sent.
pub fn strongest(sounds: impl IntoIterator<Item = Sfx>) -> Option<Haptic> {
    sounds
        .into_iter()
        .filter_map(Haptic::of)
        .max_by(|a, b| a.pulse().strength.total_cmp(&b.pulse().strength))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_felt_or_deliberately_not() {
        for s in Sfx::ALL {
            let felt = Haptic::of(s).is_some();
            assert_eq!(felt, !matches!(s, Sfx::Click | Sfx::Tick), "{s:?}");
        }
    }

    #[test]
    fn a_seasonal_sound_feels_like_the_plain_one() {
        assert_eq!(Haptic::of(Sfx::ChimeHalloween), Haptic::of(Sfx::Chime));
        assert_eq!(Haptic::of(Sfx::TimeUpHalloween), Haptic::of(Sfx::TimeUp));
        assert_eq!(Haptic::of(Sfx::WinHalloween), Haptic::of(Sfx::Win));
    }

    #[test]
    fn a_frame_sends_its_strongest_pulse() {
        assert_eq!(
            strongest([Sfx::Chime, Sfx::Spin, Sfx::BoostMini]),
            Some(Haptic::Spin)
        );
        assert_eq!(strongest([Sfx::Click, Sfx::Tick]), None);
        assert_eq!(strongest([]), None);
    }

    #[test]
    fn pulses_are_short_and_within_range() {
        for h in [
            Haptic::Gate,
            Haptic::BoostMini,
            Haptic::BoostSuper,
            Haptic::Spin,
            Haptic::TimeUp,
            Haptic::Win,
        ] {
            let p = h.pulse();
            assert!((10..=400).contains(&p.ms), "{h:?}");
            assert!(p.strength > 0.0 && p.strength <= 1.0, "{h:?}");
        }
    }
}

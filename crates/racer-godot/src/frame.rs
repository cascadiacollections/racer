//! Engine-free frame pacing, after Salt Line's `frame.rs`: whether a frame
//! needs drawing, the engine's frame cap on menus, and frame-time
//! statistics for the profiling build.
//!
//! The frame is one software-rastered buffer, so an unchanged frame is pure
//! waste on a phone: a raster pass and a texture upload for pixels already
//! on screen. Racing changes every frame; menus change only on input.

/// Menus run at this rate at most, frames per second.
pub const IDLE_FPS: i32 = 30;

/// Decides whether this frame needs rasterising and uploading: when
/// something marked it, while anything moves, and once after the last
/// moving frame, so an effect that ran out is wiped rather than frozen.
#[derive(Debug)]
pub struct Redraw {
    dirty: bool,
    was_busy: bool,
}

impl Default for Redraw {
    /// The first frame is always drawn.
    fn default() -> Self {
        Redraw {
            dirty: true,
            was_busy: false,
        }
    }
}

impl Redraw {
    /// Something on screen changed.
    pub fn mark(&mut self) {
        self.dirty = true;
    }

    /// Once per frame; true means draw this frame.
    pub fn due(&mut self, busy: bool) -> bool {
        let due = self.dirty || busy || self.was_busy;
        self.dirty = false;
        self.was_busy = busy;
        due
    }
}

/// The engine's frame cap: [`IDLE_FPS`] on menus, the project's own cap
/// (0 is none) while racing. A project cap tighter than `IDLE_FPS` is kept.
pub fn frame_cap(on_menu: bool, project_cap: i32) -> i32 {
    match (on_menu, project_cap) {
        (false, cap) => cap,
        (true, cap) if cap > 0 => cap.min(IDLE_FPS),
        (true, _) => IDLE_FPS,
    }
}

/// The tighter of two frame caps where 0 means "no cap": the project's own
/// and the platform's power policy (the `device_power` addon: power source,
/// battery saver, thermal status and Android game mode).
pub fn tighter_cap(a: i32, b: i32) -> i32 {
    match (a > 0, b > 0) {
        (true, true) => a.min(b),
        (true, false) => a,
        (false, true) => b,
        (false, false) => 0,
    }
}

/// Units the sim clock counts a frame in, per second:
/// 2⁶·3²·5⁶·7·11·13. Every whole microsecond (the engine's own clock) is a
/// whole number of them, and so is a sim tick and a frame at every common
/// refresh rate: 30, 48, 50, 60, 72, 75, 90, 100, 120, 144, 165, 180, 240,
/// 360 Hz and the 1001-based 59.94 and 119.88.
pub const UNITS_PER_SEC: u64 = 9_009_000_000;

/// One sim tick in [`UNITS_PER_SEC`] units.
pub const UNITS_PER_TICK: u64 = UNITS_PER_SEC / racer_sim::TICKS_PER_SEC as u64;

/// The fixed-timestep accumulator: frame times in, whole sim ticks out.
///
/// Frame time is counted in integer units, not summed as `f64` seconds. A
/// float sum of `1/144` six times lands a hair under five ticks, so the
/// tick due on that frame's last instant ran a frame late, with the next
/// frame's keys: at 48, 144 and 165 Hz, and at whole-microsecond frames,
/// the race depended on the refresh rate. Here a frame is rounded once to
/// the nearest unit, which is exact for every rate [`UNITS_PER_SEC`]
/// lists, and then only added and subtracted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TickClock {
    units: u64,
}

impl TickClock {
    /// A frame of `seconds`. Negative and NaN count as none.
    pub fn add(&mut self, seconds: f64) {
        // `as` saturates: NaN and negatives are 0, and the caller's clamp
        // keeps the frame short, so the sum stays far from overflow.
        let units = (seconds * UNITS_PER_SEC as f64).round() as u64;
        self.units = self.units.saturating_add(units);
    }

    /// Take one tick if a whole one has built up.
    pub fn take(&mut self) -> bool {
        let due = self.units >= UNITS_PER_TICK;
        if due {
            self.units -= UNITS_PER_TICK;
        }
        due
    }

    /// Drop whatever part of a tick is left: a new race starts on a tick.
    pub fn reset(&mut self) {
        self.units = 0;
    }
}

/// Durations in milliseconds, summarised as mean and 95th percentile.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    samples: Vec<f64>,
}

impl Stats {
    /// Record one sample, milliseconds.
    pub fn push(&mut self, ms: f64) {
        self.samples.push(ms);
    }

    /// How many samples.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Mean, 0 when empty.
    pub fn mean(&self) -> f64 {
        if self.samples.is_empty() {
            0.0
        } else {
            self.samples.iter().sum::<f64>() / self.samples.len() as f64
        }
    }

    /// The `p`-th percentile (nearest rank), 0 when empty.
    pub fn percentile(&self, p: f64) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let mut s = self.samples.clone();
        s.sort_by(f64::total_cmp);
        let rank = ((p / 100.0) * s.len() as f64).ceil() as usize;
        s[rank.clamp(1, s.len()) - 1]
    }

    /// Forget every sample.
    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_draws_then_an_idle_one_does_not() {
        let mut r = Redraw::default();
        assert!(r.due(false));
        assert!(!r.due(false));
        r.mark();
        assert!(r.due(false));
        assert!(!r.due(false));
    }

    #[test]
    fn a_busy_spell_draws_throughout_and_once_after() {
        let mut r = Redraw::default();
        r.due(false);
        assert!(r.due(true));
        assert!(r.due(true));
        assert!(r.due(false));
        assert!(!r.due(false));
    }

    #[test]
    fn menus_cap_and_racing_keeps_the_project_cap() {
        assert_eq!(frame_cap(true, 0), IDLE_FPS);
        assert_eq!(frame_cap(false, 0), 0);
        assert_eq!(frame_cap(true, 120), IDLE_FPS);
        assert_eq!(frame_cap(true, 20), 20);
        assert_eq!(frame_cap(false, 120), 120);
    }

    #[test]
    fn the_tighter_cap_wins_and_zero_is_no_cap() {
        assert_eq!(tighter_cap(0, 0), 0);
        assert_eq!(tighter_cap(0, 60), 60);
        assert_eq!(tighter_cap(144, 0), 144);
        assert_eq!(tighter_cap(45, 60), 45);
        assert_eq!(tighter_cap(-1, 60), 60);
        // Menus still drop below a platform cap.
        assert_eq!(frame_cap(true, tighter_cap(0, 60)), IDLE_FPS);
        assert_eq!(frame_cap(false, tighter_cap(0, 60)), 60);
    }

    /// Ticks taken after each frame of `frames`.
    fn ticks_per_frame(frames: impl IntoIterator<Item = f64>) -> Vec<u32> {
        let mut c = TickClock::default();
        frames
            .into_iter()
            .map(|d| {
                c.add(d);
                let mut n = 0;
                while c.take() {
                    n += 1;
                }
                n
            })
            .collect()
    }

    #[test]
    fn a_whole_tick_is_taken_on_the_frame_it_completes() {
        // Five ticks to six frames at 144 Hz, the fifth on the sixth frame;
        // a float sum of 1/144 fell short and took it a frame late.
        let t = ticks_per_frame([1.0 / 144.0; 12]);
        assert_eq!(t, [0, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1]);
        for hz in [
            30, 48, 50, 60, 72, 75, 90, 100, 120, 144, 165, 180, 240, 360,
        ] {
            assert_eq!(UNITS_PER_SEC % hz, 0, "{hz} Hz");
            let t = ticks_per_frame(vec![1.0 / hz as f64; hz as usize]);
            assert_eq!(t.iter().sum::<u32>(), 120, "{hz} Hz");
        }
        // 59.94 Hz: 1001 frames take 1001/59.94 s, 2004 ticks.
        let t = ticks_per_frame(vec![1001.0 / 60000.0; 1001 * 2]);
        assert_eq!(t.iter().sum::<u32>(), 2004 * 2);
    }

    #[test]
    fn whole_microseconds_add_up_exactly() {
        // The engine's clock: 6944 and 6945 µs frames make a second.
        let frames =
            (0..144u64).map(|f| ((f + 1) * 1_000_000 / 144 - f * 1_000_000 / 144) as f64 / 1e6);
        assert_eq!(ticks_per_frame(frames).iter().sum::<u32>(), 120);
        let mut c = TickClock::default();
        c.add(1e-6);
        assert_eq!(c.units * 1_000_000, UNITS_PER_SEC);
    }

    #[test]
    fn no_time_is_no_tick() {
        let mut c = TickClock::default();
        for d in [0.0, -1.0, f64::NAN, f64::NEG_INFINITY] {
            c.add(d);
            assert!(!c.take(), "{d}");
        }
        c.add(f64::INFINITY);
        assert!(c.take(), "saturates, never wraps");
        c.reset();
        assert!(!c.take());
        c.add(1.0 / 120.0);
        assert!(c.take());
        assert!(!c.take());
    }

    #[test]
    fn stats_mean_and_p95() {
        let mut s = Stats::default();
        assert_eq!(s.mean(), 0.0);
        assert_eq!(s.percentile(95.0), 0.0);
        for i in 1..=100 {
            s.push(i as f64);
        }
        assert_eq!(s.mean(), 50.5);
        assert_eq!(s.percentile(95.0), 95.0);
        assert_eq!(s.percentile(100.0), 100.0);
        assert_eq!(s.len(), 100);
        s.clear();
        assert!(s.is_empty());
    }
}

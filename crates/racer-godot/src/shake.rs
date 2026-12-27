//! Shake-to-report detection from the accelerometer.
//!
//! Engine-free: the node feeds [`Input::get_accelerometer`] samples in, and
//! this module never talks to the sim. Gravity is removed with a high-pass
//! (a slow low-pass of the raw sample, subtracted), so a tilt or a pocket
//! rest does not count. A shake is several direction reversals of the
//! leftover linear acceleration, each above [`THRESHOLD`], inside
//! [`WINDOW`] seconds, then a [`COOLDOWN`] so one gesture is one report.
//!
//! Nothing here is logged, saved, or mixed into a replay.

/// Linear acceleration, m/s², a peak must reach after gravity is removed.
pub const THRESHOLD: f32 = 12.0;
/// Drop below this to end a peak, so noise around [`THRESHOLD`] is one peak.
pub const RELEASE: f32 = 6.0;
/// Seconds the reversals must land in.
pub const WINDOW: f32 = 0.5;
/// Direction reversals required inside [`WINDOW`]. Three is a back-and-forth
/// shake, not a single bump.
pub const REVERSALS: u8 = 3;
/// Seconds after a trigger during which another shake is ignored.
pub const COOLDOWN: f32 = 2.5;
/// Time constant of the gravity low-pass, seconds. Slow enough that a tilt
/// is absorbed, fast enough that a shake is not.
const GRAVITY_TAU: f32 = 0.4;
/// Shortest gap between peaks, seconds. Two samples of the same swing are
/// one peak.
const MIN_PEAK_GAP: f32 = 0.04;

/// Running shake detector. One per node; feed every frame.
#[derive(Clone, Debug)]
pub struct Detector {
    gravity: [f32; 3],
    primed: bool,
    time: f32,
    in_peak: bool,
    /// Time and linear acceleration vector of the most recent peak, if any.
    last_peak: Option<(f32, [f32; 3])>,
    /// First-peak timestamps of reversals still inside the window.
    reversal_starts: [f32; 8],
    reversal_len: usize,
    cooldown_until: f32,
}

impl Default for Detector {
    fn default() -> Self {
        Self {
            gravity: [0.0; 3],
            primed: false,
            time: 0.0,
            in_peak: false,
            last_peak: None,
            reversal_starts: [0.0; 8],
            reversal_len: 0,
            cooldown_until: 0.0,
        }
    }
}

impl Detector {
    /// A detector at rest.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one accelerometer sample (`x, y, z` in m/s²) and the frame's
    /// length. `true` once, on the frame a shake completes.
    pub fn feed(&mut self, sample: [f32; 3], dt: f32) -> bool {
        let dt = if dt.is_finite() {
            dt.clamp(0.001, 0.1)
        } else {
            0.016
        };
        self.time += dt;
        if !sample.iter().all(|v| v.is_finite()) || !magnitude(sample).is_finite() {
            return false;
        }
        if !self.primed {
            // First sample is treated as gravity, so launch does not look
            // like a jolt of 1 g.
            self.gravity = sample;
            self.primed = true;
            return false;
        }
        let alpha = dt / (GRAVITY_TAU + dt);
        let mut next_gravity = self.gravity;
        for (g, s) in next_gravity.iter_mut().zip(sample) {
            *g += alpha * (s - *g);
        }
        let linear = [
            sample[0] - next_gravity[0],
            sample[1] - next_gravity[1],
            sample[2] - next_gravity[2],
        ];
        let mag = magnitude(linear);
        if !next_gravity.iter().all(|v| v.is_finite()) || !mag.is_finite() {
            return false;
        }
        self.gravity = next_gravity;
        if self.in_peak {
            if mag < RELEASE {
                self.in_peak = false;
            }
            return false;
        }
        if mag < THRESHOLD || self.time < self.cooldown_until {
            return false;
        }
        if self
            .last_peak
            .is_some_and(|(t, _)| self.time - t < MIN_PEAK_GAP)
        {
            return false;
        }
        self.in_peak = true;
        if let Some((prev_t, prev)) = self.last_peak {
            if self.time - prev_t <= WINDOW && dot(prev, linear) < 0.0 {
                self.push_reversal(prev_t);
            }
        }
        self.last_peak = Some((self.time, linear));
        self.drop_old();
        if self.reversal_len >= usize::from(REVERSALS) {
            self.cooldown_until = self.time + COOLDOWN;
            self.reversal_len = 0;
            self.last_peak = None;
            return true;
        }
        false
    }

    fn push_reversal(&mut self, start_time: f32) {
        if self.reversal_len < self.reversal_starts.len() {
            self.reversal_starts[self.reversal_len] = start_time;
            self.reversal_len += 1;
        } else {
            self.reversal_starts.copy_within(1.., 0);
            self.reversal_starts[self.reversal_starts.len() - 1] = start_time;
        }
    }

    fn drop_old(&mut self) {
        let mut keep = 0;
        for i in 0..self.reversal_len {
            if self.time - self.reversal_starts[i] <= WINDOW {
                self.reversal_starts[keep] = self.reversal_starts[i];
                keep += 1;
            }
        }
        self.reversal_len = keep;
    }
}

fn magnitude(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Whether shake-to-report starts on when the player has not saved a choice.
/// Debug builds and iOS TestFlight (`sandboxReceipt`) default on; a store
/// release defaults off.
pub fn default_enabled(debug_build: bool, testflight: bool) -> bool {
    debug_build || testflight
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    const REST: [f32; 3] = [0.0, -9.81, 0.0];

    fn feed_n(d: &mut Detector, sample: [f32; 3], n: usize) -> bool {
        let mut hit = false;
        for _ in 0..n {
            hit |= d.feed(sample, DT);
        }
        hit
    }

    fn shake_once(d: &mut Detector) -> bool {
        // Alternate ±X well above the threshold, four peaks: three reversals.
        let mut hit = false;
        for i in 0..8 {
            let x = if i % 2 == 0 { 22.0 } else { -22.0 };
            // Peak, then a couple of rest frames so hysteresis releases.
            hit |= d.feed([x, -9.81, 0.0], DT);
            hit |= feed_n(d, REST, 4);
        }
        hit
    }

    #[test]
    fn gravity_and_tilt_do_not_trigger() {
        let mut d = Detector::new();
        assert!(!feed_n(&mut d, REST, 120), "resting on gravity");
        // Slow tilt from Y towards X over two seconds.
        for i in 0..120 {
            let t = i as f32 / 119.0;
            let sample = [-9.81 * t, -9.81 * (1.0 - t), 0.0];
            assert!(!d.feed(sample, DT), "tilt at step {i}");
        }
        // Walking-scale bob of a few m/s².
        for i in 0..90 {
            let y = -9.81 + if i % 10 < 5 { 2.5 } else { -2.5 };
            assert!(!d.feed([0.4, y, 0.2], DT), "walk at step {i}");
        }
    }

    #[test]
    fn a_single_bump_does_not_trigger() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        assert!(!d.feed([24.0, -9.81, 0.0], DT));
        assert!(!feed_n(&mut d, REST, 40));
    }

    #[test]
    fn several_reversals_inside_the_window_trigger() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        assert!(shake_once(&mut d), "a back-and-forth shake");
    }

    #[test]
    fn reversals_spread_past_the_window_do_not_trigger() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        // One reversal every 0.3 s: three of them take longer than WINDOW.
        let mut hit = false;
        for i in 0..4 {
            let x = if i % 2 == 0 { 22.0 } else { -22.0 };
            hit |= d.feed([x, -9.81, 0.0], DT);
            hit |= feed_n(&mut d, REST, 18);
        }
        assert!(!hit);
    }

    #[test]
    fn cooldown_blocks_a_second_shake_then_allows_one() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        assert!(shake_once(&mut d));
        assert!(!shake_once(&mut d), "still in cooldown");
        feed_n(&mut d, REST, (COOLDOWN / DT) as usize + 5);
        assert!(shake_once(&mut d), "after cooldown");
    }

    #[test]
    fn default_is_on_for_debug_and_testflight_only() {
        assert!(default_enabled(true, false));
        assert!(default_enabled(false, true));
        assert!(default_enabled(true, true));
        assert!(!default_enabled(false, false));
    }

    #[test]
    fn changing_dominant_axis_without_reversing_does_not_trigger() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        // Alternating which axis is slightly larger while pointing in roughly
        // the same diagonal direction (+X, -Z) must not count as reversals.
        for (x, z) in [(16.0, -15.0), (15.0, -16.0)].into_iter().cycle().take(6) {
            assert!(!d.feed([x, -9.81, z], DT));
            assert!(!feed_n(&mut d, REST, 4));
        }
    }

    #[test]
    fn sliding_window_expires_old_bump_and_still_detects_real_shake() {
        let mut d = Detector::new();
        feed_n(&mut d, REST, 30);
        // One isolated bump, then a 0.4 s pause (still within WINDOW), then a
        // fresh four-peak (three-reversal) shake spanning 0.25 s.
        assert!(!d.feed([22.0, -9.81, 0.0], DT));
        assert!(!feed_n(&mut d, REST, 24));

        // First three peaks of the fresh shake: the third lands past WINDOW
        // from the isolated bump, so only two fresh reversals are in window.
        for x in [-22.0, 22.0, -22.0] {
            assert!(!d.feed([x, -9.81, 0.0], DT));
            assert!(!feed_n(&mut d, REST, 4));
        }
        // Fourth peak completes three fresh reversals within 0.25 s <= WINDOW.
        assert!(
            d.feed([22.0, -9.81, 0.0], DT),
            "fresh 3-reversal shake should trigger even after an earlier bump"
        );
    }

    #[test]
    fn huge_finite_sample_does_not_disable_future_shakes() {
        // After priming with opposite-signed resting gravity, f32::MAX overflows
        // gravity updates and linear magnitude to inf/NaN unless rejected.
        let mut d = Detector::new();
        feed_n(&mut d, REST, 10);
        assert!(!d.feed([0.0, f32::MAX, 0.0], DT));
        assert!(shake_once(&mut d), "shake after f32::MAX spike");

        // A huge finite first sample must not poison the initial gravity estimate.
        let mut unprimed = Detector::new();
        assert!(!unprimed.feed([f32::MAX, 0.0, 0.0], DT));
        feed_n(&mut unprimed, REST, 10);
        assert!(shake_once(&mut unprimed), "shake after unprimed f32::MAX");
    }
}

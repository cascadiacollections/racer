//! Which textures to hand the R8 frame to the GPU in.
//!
//! Godot 4.7's `ImageTexture::update` re-specifies the whole image
//! (`glTexImage2D`; NOTES, the Mali upload) and has no partial-update call,
//! and on Mali the driver then converts every byte sent to its block layout
//! on the CPU. A racing frame changes about one row in seven, nearly all of
//! them the road's: the sky above and the pad below stand still, and the HUD
//! changes now and then. So the frame is one whole-frame texture with
//! [`BANDS`] bands drawn over it, each a texture of its own, and only the
//! bands whose bytes changed are sent; when most changed (a bend scrolling
//! the hills), the whole frame is, in one upload, and the bands are hidden.
//!
//! Few bands, on purpose. A first cut drew the frame as thirteen 32-row
//! strips and was slower on a Galaxy A16 than the single texture it
//! replaced: every strip is a draw call of its own every frame, and a road
//! that crosses six strips is six uploads. Five bands with the whole frame
//! beneath are at most a handful of draws, and the road falls in two.
//!
//! Engine-free: `game` owns the textures. The same scheme, with more to it,
//! is Salt Line's `strips.rs`.

/// How many bands the frame is cut into.
pub const BANDS: usize = 5;

/// Above this many changed bands the whole frame is sent instead: three
/// bands are three fifths of its bytes in three uploads.
pub const WHOLE_ABOVE: usize = 3;

/// The rows `[start, end)` of band `i` in a buffer `h` rows tall. Bands
/// cover every row exactly once, in order.
pub fn rows(h: i32, i: usize) -> (i32, i32) {
    let (n, i) = (BANDS as i32, i as i32);
    (i * h / n, (i + 1) * h / n)
}

/// Which bands differ between `prev` and `next`: both R8, row-major,
/// `width` columns and `height` rows. A `prev` of another length (nothing
/// uploaded yet, or the buffer was resized) differs everywhere.
pub fn changed(prev: &[u8], next: &[u8], width: i32, height: i32) -> [bool; BANDS] {
    if prev.len() != next.len() {
        return [true; BANDS];
    }
    let w = width.max(0) as usize;
    std::array::from_fn(|i| {
        let (y0, y1) = rows(height, i);
        let span = y0 as usize * w..y1 as usize * w;
        prev[span.clone()] != next[span]
    })
}

/// What to upload this frame, from [`Layers::plan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing changed.
    Nothing,
    /// Update the whole-frame texture; every band is now hidden.
    Whole,
    /// Update these bands; each is now shown.
    Bands([bool; BANDS]),
}

/// Which textures hold what is on screen: the whole-frame texture, with
/// some bands drawn over it.
///
/// The rule that keeps the screen right: a band is shown exactly when its
/// rows changed after the last whole-frame upload. A hidden band's rows are
/// therefore still what the whole-frame texture holds, and a shown band
/// holds its own latest rows.
#[derive(Default)]
pub struct Layers {
    shown: [bool; BANDS],
}

impl Layers {
    /// Whether band `i` is drawn over the whole-frame texture.
    pub fn shown(&self, i: usize) -> bool {
        self.shown[i]
    }

    /// The rows `[start, end)` to draw from the whole-frame texture, in
    /// runs: those of every band not shown. With the shown bands drawn from
    /// their own textures, every row of a frame `h` tall is drawn once.
    pub fn whole_rows(&self, h: i32) -> Vec<(i32, i32)> {
        let mut runs: Vec<(i32, i32)> = Vec::new();
        for i in (0..BANDS).filter(|&i| !self.shown[i]) {
            let (y0, y1) = rows(h, i);
            match runs.last_mut() {
                Some(last) if last.1 == y0 => last.1 = y1,
                _ => runs.push((y0, y1)),
            }
        }
        runs
    }

    /// Start over: the whole-frame texture holds the frame, no band shown.
    pub fn reset(&mut self) {
        self.shown = [false; BANDS];
    }

    /// Decide this frame's uploads from which bands changed, and note what
    /// will then be shown. The second value is whether the set of shown
    /// bands changed, so the node must draw again.
    pub fn plan(&mut self, changed: [bool; BANDS]) -> (Plan, bool) {
        let n = changed.iter().filter(|&&c| c).count();
        let before = self.shown;
        let plan = if n == 0 {
            Plan::Nothing
        } else if n > WHOLE_ABOVE {
            self.shown = [false; BANDS];
            Plan::Whole
        } else {
            for (shown, &c) in self.shown.iter_mut().zip(&changed) {
                *shown |= c;
            }
            Plan::Bands(changed)
        };
        (plan, self.shown != before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_cover_every_row_once_in_order() {
        for h in [1, 4, 5, 7, 320, 390, 400, 401] {
            let mut next = 0;
            for i in 0..BANDS {
                let (a, b) = rows(h, i);
                assert_eq!(a, next, "h={h} band {i} starts where the last ended");
                assert!(b >= a);
                next = b;
            }
            assert_eq!(next, h, "h={h}: the last band ends at the bottom");
        }
    }

    #[test]
    fn an_unchanged_buffer_changes_no_band_and_one_byte_changes_its_own() {
        let (w, h) = (4, 40);
        let prev = vec![1u8; (w * h) as usize];
        let mut next = prev.clone();
        assert_eq!(changed(&prev, &next, w, h), [false; BANDS]);
        // Row 17 of 40 is band 2 (rows 16 to 23).
        next[(17 * w + 3) as usize] = 9;
        assert_eq!(
            changed(&prev, &next, w, h),
            [false, false, true, false, false]
        );
        next[0] = 9;
        assert_eq!(
            changed(&prev, &next, w, h),
            [true, false, true, false, false]
        );
    }

    #[test]
    fn a_missing_or_resized_upload_changes_every_band() {
        let next = vec![0u8; 160];
        assert_eq!(changed(&[], &next, 4, 40), [true; BANDS]);
        assert_eq!(changed(&[0u8; 156], &next, 4, 40), [true; BANDS]);
    }

    /// Model the screen with a version number per band and check, over many
    /// random frames, that what is drawn always matches the frame, each row
    /// from one texture.
    #[test]
    fn the_screen_always_shows_the_latest_frame() {
        let mut layers = Layers::default();
        let mut frame = [0u32; BANDS]; // the version of each band's rows
        let mut whole = frame; // what the whole-frame texture holds
        let mut band = frame; // what each band's texture holds
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let (mut wholes, mut some) = (0, 0);
        for step in 0..5000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // Mostly a band or two (the road), sometimes all (a bend).
            let all = seed.is_multiple_of(9);
            let mut changes = [false; BANDS];
            for (i, c) in changes.iter_mut().enumerate() {
                *c = all || (seed >> (i * 3 + 8)).is_multiple_of(4);
                if *c {
                    frame[i] += 1;
                }
            }
            match layers.plan(changes).0 {
                Plan::Nothing => assert_eq!(changes, [false; BANDS]),
                Plan::Whole => {
                    whole = frame;
                    wholes += 1;
                }
                Plan::Bands(up) => {
                    assert_eq!(up, changes);
                    for i in (0..BANDS).filter(|&i| up[i]) {
                        band[i] = frame[i];
                    }
                    some += 1;
                }
            }
            for i in 0..BANDS {
                let drawn = if layers.shown(i) { band[i] } else { whole[i] };
                assert_eq!(drawn, frame[i], "step {step}: band {i} is stale");
            }
            let h = 390;
            let mut from = vec![0; h as usize];
            for (y0, y1) in layers.whole_rows(h) {
                (y0..y1).for_each(|y| from[y as usize] += 1);
            }
            for i in (0..BANDS).filter(|&i| layers.shown(i)) {
                let (y0, y1) = rows(h, i);
                (y0..y1).for_each(|y| from[y as usize] += 1);
            }
            assert!(from.iter().all(|&n| n == 1), "step {step}: {from:?}");
        }
        assert!(
            wholes > 0 && some > 0,
            "both kinds of upload must be exercised"
        );
    }

    #[test]
    fn most_bands_changing_sends_the_whole_frame_and_hides_them() {
        let mut layers = Layers::default();
        let road = [false, false, true, true, false];
        assert_eq!(layers.plan(road), (Plan::Bands(road), true));
        assert_eq!(
            layers.plan(road),
            (Plan::Bands(road), false),
            "already shown"
        );
        assert_eq!(layers.whole_rows(390), [(0, 156), (312, 390)]);
        assert_eq!(layers.plan([false; BANDS]), (Plan::Nothing, false));
        let bend = [true, true, true, true, false];
        assert_eq!(layers.plan(bend), (Plan::Whole, true));
        assert!(!layers.shown(2));
        assert_eq!(layers.whole_rows(390), [(0, 390)]);
        assert_eq!(layers.plan(bend), (Plan::Whole, false));
    }
}

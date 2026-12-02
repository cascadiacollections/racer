//! Which strips of the R8 frame to hand to the GPU.
//!
//! Godot 4.7's `ImageTexture::update` re-specifies the whole image
//! (`glTexImage2D`; NOTES, the Mali upload) and has no partial-update call,
//! so the frame is several horizontal strips and a strip whose bytes match
//! the previous upload is left alone. An empty result is an unchanged
//! buffer: the caller skips `update` entirely. The 16-colour shader is
//! unchanged; each strip is the same R8 indices, drawn at its row.
//!
//! Engine-free: `game` owns the textures.

/// Rows in one strip. A racing frame rewrites a few dozen rows in a handful
/// of runs (the near road, a digit), and the pad sits still, so a strip of
/// this height is updated or not as a whole. A finer strip would be one
/// draw per row; a coarser one would re-convert the static rows beside a
/// change.
/// The last strip of a buffer is shorter when the height does not divide.
pub const STRIP_ROWS: i32 = 32;

/// A run of rows, top to bottom, half-open at `y + h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strip {
    /// First row.
    pub y: i32,
    /// How many rows. At least 1.
    pub h: i32,
}

/// The strips that tile a buffer `height` rows tall.
pub fn strips(height: i32) -> Vec<Strip> {
    let height = height.max(1);
    let mut out = Vec::new();
    let mut y = 0;
    while y < height {
        let h = STRIP_ROWS.min(height - y);
        out.push(Strip { y, h });
        y += h;
    }
    out
}

/// Indices into `strips` whose bytes differ between `prev` and `next`.
///
/// Both are R8, row-major, `width` columns, and `strips` tiles that buffer.
/// A different length (nothing uploaded yet, or the buffer was resized)
/// dirties every strip. An empty result means the bytes are unchanged.
pub fn dirty_strips(prev: &[u8], next: &[u8], width: i32, strips: &[Strip]) -> Vec<usize> {
    if width <= 0 || strips.is_empty() {
        return Vec::new();
    }
    let width = width as usize;
    let rows: i32 = strips.iter().map(|s| s.h).sum();
    let need = rows as usize * width;
    if prev.len() != need || next.len() != need {
        return (0..strips.len()).collect();
    }
    let mut dirty = Vec::new();
    for (i, s) in strips.iter().enumerate() {
        let start = s.y as usize * width;
        let end = start + s.h as usize * width;
        if prev[start..end] != next[start..end] {
            dirty.push(i);
        }
    }
    dirty
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(w: i32, h: i32, fill: u8) -> Vec<u8> {
        vec![fill; (w * h) as usize]
    }

    #[test]
    fn strips_tile_the_buffer_and_the_last_is_short() {
        let s = strips(400);
        assert_eq!(
            s.first().copied(),
            Some(Strip {
                y: 0,
                h: STRIP_ROWS
            })
        );
        assert_eq!(s.last().copied(), Some(Strip { y: 384, h: 16 }));
        assert_eq!(s.iter().map(|s| s.h).sum::<i32>(), 400);
        let mut y = 0;
        for strip in &s {
            assert_eq!(strip.y, y);
            y += strip.h;
        }
        let exact = strips(320);
        assert!(exact.iter().all(|s| s.h == STRIP_ROWS));
        assert_eq!(exact.iter().map(|s| s.h).sum::<i32>(), 320);
    }

    #[test]
    fn an_unchanged_buffer_dirties_nothing_and_one_byte_dirties_its_strip() {
        let plan = strips(40);
        let w = 4;
        let mut prev = buffer(w, 40, 1);
        let next = prev.clone();
        assert!(dirty_strips(&prev, &next, w, &plan).is_empty());
        prev[0] = 2;
        assert_eq!(dirty_strips(&prev, &next, w, &plan), vec![0]);
        prev[0] = 1;
        let last = plan.len() - 1;
        let row = plan[last].y * w;
        prev[row as usize] = 9;
        assert_eq!(dirty_strips(&prev, &next, w, &plan), vec![last]);
    }

    #[test]
    fn a_missing_or_resized_upload_dirties_every_strip() {
        let plan = strips(40);
        let next = buffer(4, 40, 0);
        assert_eq!(dirty_strips(&[], &next, 4, &plan), vec![0, 1]);
        assert_eq!(dirty_strips(&buffer(4, 39, 0), &next, 4, &plan), vec![0, 1]);
        assert!(dirty_strips(&next, &next, 0, &plan).is_empty());
    }
}

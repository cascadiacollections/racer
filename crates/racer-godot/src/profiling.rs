//! Frame timing for device measurements (`--features profiling`; absent
//! from every normal build).
//!
//! Every two seconds of racing, one log line: the raster (painting the
//! canvas and laying out its buttons) mean and 95th percentile, the upload
//! (handing the canvas to the GPU: `Image::set_data` and
//! `ImageTexture::update`, which re-specifies the texture), the whole
//! `process` call, the frame interval the engine delivered and the fps it
//! implies, plus where the car is (track, segment, CREST/DRIFT flags), so a
//! screenshot can be timed from the log. On Android it lands in logcat
//! under the `godot` tag.
//!
//! With `--racer-gpu-check` it also checks that the screen shows the bytes
//! the game drew ([`GpuCheck`]), and [`launch_args`] is how a phone is
//! given such a flag.

use std::time::Duration;

use racer_sim::track::flags;

use crate::app::{Game, Mode};
use crate::frame::Stats;
use crate::palette::Palette;

/// The profiling APK's package (tools/android_profile.py sets it).
pub const PACKAGE: &str = "com.cascadiacollections.racer.profile";

/// The seed the profiling APK races when its args file names none.
pub const SEED: u64 = 7;

/// Maximum profiling args file size read by [`launch_args`].
pub const MAX_ARGS_FILE: u64 = 64 * 1024;

/// Developer flags for the profiling APK, read from
/// `racer-profile-args.txt` in its external files directory, whitespace
/// separated. Godot drops command-line extras from intents aimed at an
/// exported (launcher) activity, so `am start` cannot pass them; adb can
/// write this file and the app can read it (tools/android_profile.py
/// does). Empty everywhere but Android, where the command line works.
pub fn launch_args() -> Vec<String> {
    if !cfg!(target_os = "android") {
        return Vec::new();
    }
    let path = format!("/sdcard/Android/data/{PACKAGE}/files/racer-profile-args.txt");
    read_launch_args(std::path::Path::new(&path))
}

/// Read profiling flags from `path`, capping reads at [`MAX_ARGS_FILE`] bytes
/// so an oversized or endless file (such as `/dev/zero`) is ignored rather
/// than loaded into memory at launch.
fn read_launch_args(path: &std::path::Path) -> Vec<String> {
    use std::io::Read as _;
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_ARGS_FILE + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_ARGS_FILE
    {
        return Vec::new();
    }
    String::from_utf8(bytes)
        .map(|text| split_args(&text))
        .unwrap_or_default()
}

/// Parse `--racer-profile-seed=<N>` strictly as a canonical unsigned decimal
/// `u64` (rejecting signs and leading zeros such as `+7` or `07`), falling
/// back to [`SEED`] when `check` is true and no valid seed is given.
pub fn profile_seed(args: &[String], check: bool) -> Option<u64> {
    args.iter()
        .find_map(|a| {
            a.strip_prefix("--racer-profile-seed=")
                .and_then(crate::persist::canonical::<u64>)
        })
        .or(check.then_some(SEED))
}

/// The flags in an args file: whitespace separated, `#` to the end of a
/// line a comment.
fn split_args(text: &str) -> Vec<String> {
    text.lines()
        .flat_map(|line| line.split('#').next().unwrap_or("").split_whitespace())
        .map(str::to_owned)
        .collect()
}

/// Seconds of racing per summary line.
pub const WINDOW: f64 = 2.0;

/// Accumulated timings.
#[derive(Debug, Default)]
pub struct Profile {
    raster: Stats,
    upload: Stats,
    process: Stats,
    interval: Stats,
    clock: f64,
    /// The last crest announced: (track index, segment).
    crest: Option<(u32, usize)>,
}

/// A crest this close ahead is announced, metres.
pub const CREST_AHEAD: f64 = 60.0;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl Profile {
    /// One raster pass took `d`.
    pub fn raster(&mut self, d: Duration) {
        self.raster.push(ms(d));
    }

    /// One texture upload took `d`.
    pub fn upload(&mut self, d: Duration) {
        self.upload.push(ms(d));
    }

    /// A frame ended. Returns the lines to log: a `racer-event` when a
    /// blind crest comes within [`CREST_AHEAD`] (so a screenshot can be
    /// taken on it), and the summary.
    pub fn frame(&mut self, delta: f64, process: Duration, g: &Game) -> Vec<String> {
        let mut out = Vec::new();
        if let (Mode::Racing, Some(run)) = (g.mode, g.run.as_ref()) {
            let t = run.race().track();
            let z = run.race().car().z;
            let from = t.index_at(z);
            let to = t.index_at(z + CREST_AHEAD);
            if let Some(i) = (from..=to).find(|&i| t.segments()[i].has(flags::CREST)) {
                if self.crest != Some((run.index(), i)) {
                    self.crest = Some((run.index(), i));
                    out.push(format!(
                        "racer-event: crest ahead track {} seg {} in {:.0} m",
                        run.index() + 1,
                        i,
                        i as f64 * racer_sim::track::SEG_LEN - z
                    ));
                }
            }
        }
        out.extend(self.summary(delta, process, g));
        out
    }

    /// The summary line every [`WINDOW`] seconds of unpaused racing.
    fn summary(&mut self, delta: f64, process: Duration, g: &Game) -> Option<String> {
        if g.mode != Mode::Racing || g.paused {
            self.raster.clear();
            self.upload.clear();
            self.process.clear();
            self.interval.clear();
            self.clock = 0.0;
            return None;
        }
        self.process.push(ms(process));
        self.interval.push(delta * 1000.0);
        self.clock += delta;
        if self.clock < WINDOW {
            return None;
        }
        let run = g.run.as_ref()?;
        let car = run.race().car();
        let t = run.race().track();
        let i = t.index_at(car.z);
        let seg = t.segments()[i];
        let mut tags = String::new();
        if seg.has(flags::CREST) {
            tags.push_str(" CREST");
        }
        if seg.has(flags::DRIFT_REQ) {
            tags.push_str(" DRIFT_REQ");
        }
        if seg.curve_milli.abs() >= 20 {
            tags.push_str(" CURVE");
        }
        let fps = 1000.0 / self.interval.mean().max(0.001);
        let line = format!(
            "racer-prof: raster mean {:.3} p95 {:.3} ms | process mean {:.3} p95 {:.3} ms | \
             frame mean {:.2} p95 {:.2} ms, {:.1} fps | n {} | track {} seg {} curve {} \
             elev {:.1}{} | upload mean {:.3} p95 {:.3} ms",
            self.raster.mean(),
            self.raster.percentile(95.0),
            self.process.mean(),
            self.process.percentile(95.0),
            self.interval.mean(),
            self.interval.percentile(95.0),
            fps,
            self.interval.len(),
            run.index() + 1,
            i,
            seg.curve_milli,
            t.elevation_at(car.z),
            tags,
            self.upload.mean(),
            self.upload.percentile(95.0)
        );
        self.raster.clear();
        self.upload.clear();
        self.process.clear();
        self.interval.clear();
        self.clock = 0.0;
        Some(line)
    }
}

/// How far from a texel edge, in pixels, a pixel centre still counts as on
/// it. A GPU places a texture coordinate to its own precision, not to an
/// f64's: on a Galaxy S24 (Adreno 750) Salt Line's check saw a centre
/// 0.0012 of a pixel past an edge drawn from the texel before it (its
/// NOTES §11). A sixteenth of the 1/16 of a pixel GLES requires of a
/// rasteriser's sub-pixel grid covers that three times over.
const EDGE: f64 = 1.0 / 256.0;

/// The texel a viewport pixel centre `offset` pixels into a destination
/// `size` wide falls in, of a texture `n` texels wide, and whether it sits
/// on an edge between two texels (to [`EDGE`] of a pixel), where the
/// GPU's rounding may go either way.
///
/// Skipping ties loses no texel at a scale of `1 + 2 * EDGE` pixels per
/// texel or more: a texel is then wide enough that the pixel between its
/// two edge bands holds a centre. Every phone scales the 180-wide frame
/// several times over.
fn texel(offset: f64, n: i32, size: f64) -> (i32, bool) {
    let per_pixel = n as f64 / size;
    let t = offset * per_pixel;
    let i = t.floor();
    let near = EDGE * per_pixel;
    let tie = (t - i < near && i >= 1.0) || (i + 1.0 - t < near && i + 1.0 < n as f64);
    ((i as i32).clamp(0, n - 1), tie)
}

/// How many recent frames a read of the screen is compared with.
const LAG: usize = 3;

/// A frame as the game drew it: palette indices, the palette, and its size.
struct Drawn {
    indices: Vec<u8>,
    palette: Palette,
    w: i32,
    h: i32,
}

/// One wrong pixel: where on the screen, what was read, what was drawn.
pub type Wrong = (i32, i32, [u8; 3], [u8; 3]);

/// Where the frame sits in the image read back: its corner and its size,
/// in that image's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The pixels of `got` (RGBA, `iw` by `ih`) that are not the texel of
/// `drawn` under them, and how many were skipped as ties. `None` when the
/// frame is not wholly inside the image, which is its own failure.
fn wrong(got: &[u8], iw: i32, ih: i32, at: Placed, drawn: &Drawn) -> Option<(Vec<Wrong>, u64)> {
    if at.w <= 0.0
        || at.h <= 0.0
        || at.x < 0.0
        || at.y < 0.0
        || at.x + at.w > iw as f64 + 0.01
        || at.y + at.h > ih as f64 + 0.01
        || got.len() < (iw * ih * 4) as usize
    {
        return None;
    }
    let mut out = Vec::new();
    let mut ties = 0;
    let x0 = (at.x - 0.5).ceil().max(0.0) as i32;
    let y0 = (at.y - 0.5).ceil().max(0.0) as i32;
    let x1 = ((at.x + at.w - 0.5).ceil() as i32).min(iw);
    let y1 = ((at.y + at.h - 0.5).ceil() as i32).min(ih);
    for y in y0..y1 {
        let (sy, y_tie) = texel(y as f64 + 0.5 - at.y, drawn.h, at.h);
        for x in x0..x1 {
            let (sx, x_tie) = texel(x as f64 + 0.5 - at.x, drawn.w, at.w);
            if x_tie || y_tie {
                ties += 1;
                continue;
            }
            let a = ((y * iw + x) * 4) as usize;
            let index = drawn.indices[(sy * drawn.w + sx) as usize];
            let want = drawn.palette[usize::from(index.min(15))];
            if got[a..a + 3] != want[..3] {
                out.push((
                    x,
                    y,
                    [got[a], got[a + 1], got[a + 2]],
                    [want[0], want[1], want[2]],
                ));
            }
        }
    }
    Some((out, ties))
}

/// Checks that the screen shows what the game drew (`--racer-gpu-check`).
///
/// The game draws a frame of palette indices on the CPU; the GPU's part is
/// the upload, the shader that colours each index from the palette, and
/// the scaling to the window. After each drawn frame the viewport is read
/// back and every pixel of it must be the colour of the texel under it.
/// A read that matches an older frame and not the newest is counted apart
/// (the screen is a frame behind), and fails too.
///
/// It reads the viewport's own image, which a viewport drawn direct to
/// the screen does not have, so the check runs with that off (`game.rs`):
/// it covers the upload, the shader and the scaling, not the direct path's
/// mirrored draw.
#[derive(Default)]
pub struct GpuCheck {
    scene: &'static str,
    /// Drawn frames still to compare; 0 when not running.
    left: u64,
    /// The frames lately drawn, newest first.
    recent: std::collections::VecDeque<Drawn>,
    /// A frame was drawn since the last comparison.
    pending: bool,
    frames: u64,
    newest: u64,
    older: u64,
    none: u64,
    /// How many different palettes the frames compared were drawn with.
    palettes: Vec<Palette>,
    samples: Vec<Wrong>,
    ties: u64,
    /// The frame's size, the image's, and where the frame was looked for.
    last: Option<(i32, i32, i32, i32, Placed)>,
}

impl GpuCheck {
    /// Check `frames` drawn frames of the scene called `scene`.
    pub fn start(&mut self, scene: &'static str, frames: u64) {
        *self = GpuCheck {
            scene,
            left: frames,
            ..GpuCheck::default()
        };
    }

    /// Whether frames are being checked.
    pub fn running(&self) -> bool {
        self.left > 0
    }

    /// Whether a drawn frame waits to be compared with the screen.
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// The frame just handed to the GPU.
    pub fn expect(&mut self, indices: &[u8], palette: &Palette, w: i32, h: i32) {
        if self.running() {
            self.recent.push_front(Drawn {
                indices: indices.to_vec(),
                palette: *palette,
                w,
                h,
            });
            self.recent.truncate(LAG);
            self.pending = true;
        }
    }

    /// The viewport now reads `got` (RGBA, `iw` by `ih`), with the frame at
    /// `at`. Returns the scene's report line once its last frame is in.
    pub fn compare(&mut self, got: &[u8], iw: i32, ih: i32, at: Placed) -> Option<String> {
        self.pending = false;
        let mut matched = None;
        let mut first_wrong = Vec::new();
        for (lag, drawn) in self.recent.iter().enumerate() {
            if lag == 0 {
                self.last = Some((drawn.w, drawn.h, iw, ih, at));
            }
            match wrong(got, iw, ih, at, drawn) {
                Some((bad, ties)) => {
                    if lag == 0 {
                        self.ties = ties;
                    }
                    if bad.is_empty() {
                        matched = Some(lag);
                        break;
                    }
                    if lag == 0 {
                        first_wrong = bad;
                    }
                }
                None if lag == 0 => first_wrong = vec![(-1, -1, [0; 3], [0; 3])],
                None => {}
            }
        }
        if let Some(newest) = self.recent.front() {
            if !self.palettes.contains(&newest.palette) {
                self.palettes.push(newest.palette);
            }
        }
        self.frames += 1;
        match matched {
            Some(0) => self.newest += 1,
            Some(_) => self.older += 1,
            None => self.none += 1,
        }
        if matched != Some(0) {
            let room = 12usize.saturating_sub(self.samples.len());
            self.samples
                .extend(first_wrong.into_iter().take(room.min(4)));
        }
        self.left = self.left.saturating_sub(1);
        (self.left == 0).then(|| {
            let pass = self.newest == self.frames && self.frames > 0;
            format!(
                "racer-prof: gpu check scene={} {} frames={} exact_newest={} exact_older_only={} \
                 matching_none={} palettes={} frame_image_placed={:?} \
                 tie_pixels_skipped_per_frame={} samples(x,y,got,want)={:?}",
                self.scene,
                if pass { "PASS" } else { "FAIL" },
                self.frames,
                self.newest,
                self.older,
                self.none,
                self.palettes.len(),
                self.last,
                self.ties,
                self.samples
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::COLOURS;

    /// `drawn` scaled to `iw` by `ih` at `at` the way a GPU's nearest
    /// sampling does it, on a ground of `ground`.
    fn screen(drawn: &Drawn, iw: i32, ih: i32, at: Placed, ground: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..ih {
            for x in 0..iw {
                let (fx, fy) = (x as f64 + 0.5 - at.x, y as f64 + 0.5 - at.y);
                if fx < 0.0 || fy < 0.0 || fx >= at.w || fy >= at.h {
                    out.extend(ground);
                    continue;
                }
                let (sx, _) = texel(fx, drawn.w, at.w);
                let (sy, _) = texel(fy, drawn.h, at.h);
                let c = drawn.palette[usize::from(drawn.indices[(sy * drawn.w + sx) as usize])];
                out.extend([c[0], c[1], c[2], 255]);
            }
        }
        out
    }

    fn frame(salt: u8) -> Drawn {
        let (w, h) = (18, 32);
        Drawn {
            indices: (0..w * h)
                .map(|i| ((i * 7 + i / w) as u8).wrapping_add(salt) % 16)
                .collect(),
            palette: COLOURS,
            w,
            h,
        }
    }

    #[test]
    fn profile_seed_rejects_signed_and_leading_zero_values() {
        let s = |vals: &[&str]| vals.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        assert_eq!(
            profile_seed(&s(&["--racer-profile-seed=0"]), false),
            Some(0)
        );
        assert_eq!(
            profile_seed(&s(&["--racer-profile-seed=7"]), false),
            Some(7)
        );
        assert_eq!(
            profile_seed(&s(&["--racer-profile-seed=42"]), false),
            Some(42)
        );
        for bad in ["+7", "-7", "07", "00", "", "abc", "0x7"] {
            let args = s(&[&format!("--racer-profile-seed={bad}")]);
            assert_eq!(profile_seed(&args, false), None, "{bad}");
            assert_eq!(profile_seed(&args, true), Some(SEED), "{bad}");
        }
        assert_eq!(
            profile_seed(
                &s(&["--racer-profile-seed=+7", "--racer-profile-seed=9"]),
                false
            ),
            Some(9)
        );
        assert_eq!(profile_seed(&s(&[]), false), None);
        assert_eq!(profile_seed(&s(&[]), true), Some(SEED));
    }

    #[test]
    fn an_args_file_is_whitespace_separated_with_comments() {
        assert_eq!(
            split_args("--racer-gpu-check  # the check\n--racer-profile-seed=9\n"),
            ["--racer-gpu-check", "--racer-profile-seed=9"]
        );
        assert!(split_args("# nothing\n").is_empty());
    }

    #[test]
    fn read_launch_args_caps_oversized_and_endless_files() {
        let dir = std::env::temp_dir().join(format!("racer-profile-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("racer-profile-args.txt");

        assert!(read_launch_args(&path).is_empty());

        std::fs::write(
            &path,
            "--racer-gpu-check # comment\n--racer-profile-seed=9\n",
        )
        .unwrap();
        assert_eq!(
            read_launch_args(&path),
            ["--racer-gpu-check", "--racer-profile-seed=9"]
        );

        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        assert!(read_launch_args(&path).is_empty());

        let flag = b"--racer-gpu-check";
        let mut exact = vec![b' '; MAX_ARGS_FILE as usize];
        exact[..flag.len()].copy_from_slice(flag);
        std::fs::write(&path, &exact).unwrap();
        assert_eq!(read_launch_args(&path), ["--racer-gpu-check"]);

        let mut over = vec![b' '; MAX_ARGS_FILE as usize + 1];
        over[..flag.len()].copy_from_slice(flag);
        std::fs::write(&path, &over).unwrap();
        assert!(read_launch_args(&path).is_empty());

        #[cfg(unix)]
        assert!(read_launch_args(std::path::Path::new("/dev/zero")).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frame_scaled_and_letterboxed_is_exact() {
        let drawn = frame(0);
        // A phone's fractional scale with a letterbox, and a whole one.
        for at in [
            Placed {
                x: 3.25,
                y: 0.0,
                w: 47.5,
                h: 84.444,
            },
            Placed {
                x: 0.0,
                y: 10.0,
                w: 54.0,
                h: 96.0,
            },
        ] {
            let got = screen(&drawn, 54, 116, at, [9, 9, 9, 255]);
            let (bad, ties) = wrong(&got, 54, 116, at, &drawn).unwrap();
            assert!(bad.is_empty(), "{at:?}: {bad:?}");
            assert!(ties < 54 * 116 / 4, "{at:?}: {ties} ties");
        }
    }

    #[test]
    fn a_wrong_pixel_a_wrong_palette_and_a_frame_off_the_image_all_fail() {
        let drawn = frame(0);
        let at = Placed {
            x: 0.0,
            y: 0.0,
            w: 54.0,
            h: 96.0,
        };
        let mut got = screen(&drawn, 54, 96, at, [0; 4]);
        got[(40 * 54 + 20) * 4] ^= 1;
        let (bad, _) = wrong(&got, 54, 96, at, &drawn).unwrap();
        assert_eq!(bad.len(), 1);
        assert_eq!((bad[0].0, bad[0].1), (20, 40));

        let mut other = frame(0);
        other.palette[3][1] ^= 1;
        let got = screen(&other, 54, 96, at, [0; 4]);
        assert!(!wrong(&got, 54, 96, at, &drawn).unwrap().0.is_empty());

        let off = Placed { x: 10.0, ..at };
        assert!(wrong(&got, 54, 96, off, &drawn).is_none());
    }

    #[test]
    fn the_check_passes_exact_frames_and_tells_a_stale_screen_from_a_wrong_one() {
        let at = Placed {
            x: 0.0,
            y: 0.0,
            w: 54.0,
            h: 96.0,
        };
        let show = |d: &Drawn| screen(d, 54, 96, at, [0; 4]);

        let mut check = GpuCheck::default();
        assert!(!check.running());
        check.start("race", 3);
        let mut report = None;
        for salt in 0..3 {
            let d = frame(salt);
            check.expect(&d.indices, &d.palette, d.w, d.h);
            assert!(check.pending());
            report = check.compare(&show(&d), 54, 96, at);
        }
        let report = report.expect("the last frame reports");
        assert!(
            report.contains("scene=race PASS frames=3 exact_newest=3"),
            "{report}"
        );
        assert!(!check.running());

        // The screen a frame behind, then showing something never drawn.
        check.start("race", 3);
        let (a, b) = (frame(1), frame(2));
        check.expect(&a.indices, &a.palette, a.w, a.h);
        assert!(check.compare(&show(&a), 54, 96, at).is_none());
        check.expect(&b.indices, &b.palette, b.w, b.h);
        assert!(check.compare(&show(&a), 54, 96, at).is_none());
        check.expect(&b.indices, &b.palette, b.w, b.h);
        let report = check.compare(&show(&frame(9)), 54, 96, at).unwrap();
        assert!(
            report.contains("FAIL frames=3 exact_newest=1 exact_older_only=1 matching_none=1"),
            "{report}"
        );
    }

    #[test]
    fn skipping_ties_still_compares_every_texel_at_a_phones_scales() {
        // Texels over pixels: 180 wide on 720, 1080 and 1440 wide screens,
        // a tablet, and fractional letterboxed widths.
        for (n, size) in [
            (180, 720.0),
            (180, 1080.0),
            (180, 1440.0),
            (180, 1200.0),
            (180, 997.3),
            (390, 2232.2764),
        ] {
            let mut seen = vec![false; n as usize];
            for x in 0..size as i32 {
                let (t, tie) = texel(x as f64 + 0.5, n, size);
                if !tie {
                    seen[t as usize] = true;
                }
            }
            assert!(
                seen.iter().all(|&s| s),
                "{n} over {size}: a texel never compared"
            );
        }
        // The miss Salt Line measured on an Adreno is a tie.
        assert_eq!(texel(390.5 - 107.723785, 1492, 2232.2764), (189, true));
        // The first texel has no edge before it.
        assert_eq!(texel(0.0, 180, 1080.0), (0, false));
    }
}

//! Star targets: how clean a timed finish was, drawn and saved here.
//!
//! The sim already records the tightest checkpoint margin ([`Race::min_margin`]).
//! A star count is that number, read after the race, never an input to it.
//! Nothing here is hashed, replayed or written into a run file, so the
//! determinism digest does not move.
//!
//! One star is a finish, including a photo finish (the gate crossed as the
//! timer hit zero). Two stars means the tightest gate kept the cushion the
//! track was built for ([`required_margin`]: 2 s on track 1, down to 1 s on
//! track 5). Three stars means that cushion plus [`GOLD_EXTRA`]. A time-up
//! is no stars. A free drive has no timer, so it has no stars.
//!
//! The best count per track is `stars.txt`, higher only. A track's best is
//! this sim epoch's: after a bump a generated key may build another road,
//! so the fork and the results start that track again. Another epoch's
//! lines stay in the file and still count toward [`Book::earned`], the
//! lifetime bank the car colours open from, so a bump never takes a colour
//! back. DEMO draws the stars and does not write the file.

use std::collections::BTreeMap;

use racer_sim::gen::difficulty::required_margin;
use racer_sim::ghost::TrackKey;
use racer_sim::track::Track;
use racer_sim::TICKS_PER_SEC;

use crate::font;
use crate::palette::{ASPHALT_LT, INK, WHITE, YELLOW};
use crate::raster::Canvas;

/// Ticks past the track's designed cushion that earn the third star:
/// three seconds.
pub const GOLD_EXTRA: u32 = 3 * TICKS_PER_SEC;

/// Where the in-race row sits: under the gate plate and the ghost note.
pub const RACE_Y: i32 = 23;

/// The in-race stars, in buffer pixels.
pub const RACE_SCALE: i32 = 1;

/// The fork's stars, under the clear banner.
pub const FORK_Y: i32 = 20;

/// The fork's stars are twice the in-race size: this is the reward.
pub const FORK_SCALE: i32 = 2;

/// Where the finish hold draws its stars, in the sky above the car.
pub const FINISH_Y: i32 = 36;

/// The finish hold's stars: big enough to read, still clear of the car.
pub const FINISH_SCALE: i32 = 3;

/// The file's name, in the user data directory.
pub const FILE: &str = "stars.txt";

const HEADER: &str = "racer-stars 1";

/// A 5×5 star. The middle row is solid, which is the pixel tests sample.
const STAR: [&str; 5] = ["..#..", ".###.", "#####", ".#.#.", "#...#"];

const STAR_W: i32 = 5;
const STAR_H: i32 = 5;

/// The cushion the track was built so a human-like driver keeps it, ticks.
pub fn silver_ticks(index: u32) -> u32 {
    required_margin(index)
}

/// The hot-lap bar: [`silver_ticks`] plus [`GOLD_EXTRA`].
pub fn gold_ticks(index: u32) -> u32 {
    silver_ticks(index).saturating_add(GOLD_EXTRA)
}

/// Where the three-star pace is, in metres down the track.
///
/// The mark leaves the previous gate as the car does and reaches the next
/// one with exactly [`gold_ticks`] still on the timer, at one speed. It is
/// not a car and it is not saved. `None` when this leg has no timer.
///
/// `timer` is the ticks left now. `elapsed` is ticks since this leg began
/// (the race tick on the first leg, the tick minus the previous split
/// after that).
pub fn gold_z(
    track: &Track,
    index: u32,
    next_gate: usize,
    elapsed: u32,
    timer: u32,
) -> Option<f64> {
    if track.allot_ticks().is_empty() || next_gate >= track.checkpoints().len() {
        return None;
    }
    let prev = if next_gate == 0 {
        0.0
    } else {
        track.checkpoint_z(next_gate - 1)
    };
    let next = track.checkpoint_z(next_gate);
    let started = timer.saturating_add(elapsed);
    let allowed = started.saturating_sub(gold_ticks(index));
    if allowed == 0 {
        return Some(next);
    }
    let t = (f64::from(elapsed) / f64::from(allowed)).clamp(0.0, 1.0);
    Some(prev + (next - prev) * t)
}

/// Stars for a finish whose tightest gate kept `margin` ticks.
///
/// A finish is at least one. Callers pass a time-up as no finish, not as
/// a margin of zero: a photo finish is also zero, and it did clear.
pub fn rate(index: u32, margin: u32) -> u8 {
    if margin >= gold_ticks(index) {
        3
    } else if margin >= silver_ticks(index) {
        2
    } else {
        1
    }
}

/// `n` as a kid can read it.
pub fn words(n: u8) -> &'static str {
    match n {
        0 => "0 STARS",
        1 => "1 STAR",
        2 => "2 STARS",
        _ => "3 STARS",
    }
}

/// Ticks as `12.3S`, rounded up to the tenth, matching the HUD.
pub fn secs(ticks: u32) -> String {
    let tenths = (u64::from(ticks) * 10).div_ceil(u64::from(TICKS_PER_SEC));
    format!("{}.{}S", tenths / 10, tenths % 10)
}

/// What the in-race row shows from the gates crossed so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Live {
    /// Stars locked in. Zero before the first gate: nothing has been judged.
    pub filled: u8,
    /// The time to hold for the next star, under the row. Absent at three.
    pub caption: Option<String>,
}

/// The row for track `index` given the margins of the gates crossed so far.
pub fn live(index: u32, margins: &[u32]) -> Live {
    if margins.is_empty() {
        return Live {
            filled: 0,
            caption: Some(secs(gold_ticks(index))),
        };
    }
    let margin = margins.iter().copied().min().unwrap_or(0);
    let filled = rate(index, margin);
    let caption = match filled {
        3 => None,
        1 => Some(secs(silver_ticks(index))),
        _ => Some(secs(gold_ticks(index))),
    };
    Live { filled, caption }
}

/// The finish just scored, for the fork screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Stars this finish earned.
    pub earned: u8,
    /// Best on this track after the finish, this one included.
    pub best: u8,
    /// This finish raised the best, including the first one stored.
    pub improved: bool,
}

/// The fork's two lines under the stars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkCopy {
    /// Stars to draw.
    pub filled: u8,
    /// `3 STARS  GATE 12.4S LEFT`.
    pub line: String,
    /// The next bar, or the news about the best.
    pub sub: String,
    /// Draw [`ForkCopy::sub`] in yellow: it is about the best, not the next bar.
    pub hot: bool,
}

/// Copy for a finish of track `index` that kept `margin`. `mark` is absent
/// for DEMO, which shows the stars and the next bar and claims no best.
pub fn fork_copy(index: u32, margin: u32, mark: Option<Mark>) -> ForkCopy {
    let filled = rate(index, margin);
    let line = format!("{}  GATE {} LEFT", words(filled), secs(margin));
    let (sub, hot) = if mark.is_some_and(|m| m.improved) {
        ("NEW BEST".to_string(), true)
    } else if let Some(best) = mark.map(|m| m.best).filter(|best| *best > filled) {
        (format!("BEST {}", words(best)), true)
    } else if filled < 3 {
        (chase(index, filled), false)
    } else if mark.is_some() {
        ("YOUR BEST".to_string(), true)
    } else {
        ("3 STARS".to_string(), true)
    };
    ForkCopy {
        filled,
        line,
        sub,
        hot,
    }
}

fn chase(index: u32, filled: u8) -> String {
    if filled <= 1 {
        format!("KEEP {} FOR 2", secs(silver_ticks(index)))
    } else {
        format!("KEEP {} FOR 3", secs(gold_ticks(index)))
    }
}

/// Where a right-aligned in-race row starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RaceSpot {
    /// Left of the first star.
    pub x: i32,
    /// Top of the stars.
    pub y: i32,
}

/// The spot [`paint_race`] uses, so a test can sample the same pixel.
pub fn race_spot(road_w: i32, caption: Option<&str>) -> RaceSpot {
    let cap = caption.map(font::small_width).unwrap_or(0) as i32;
    let gap = if cap > 0 { 3 } else { 0 };
    let total = row_width(RACE_SCALE) + gap + cap;
    RaceSpot {
        x: road_w - 4 - total,
        y: RACE_Y,
    }
}

/// Width of three stars at `scale`, gaps included.
pub fn row_width(scale: i32) -> i32 {
    let scale = scale.max(1);
    3 * STAR_W * scale + 2 * scale
}

/// Left of a row centred on `cx`.
pub fn row_left(cx: i32, scale: i32) -> i32 {
    cx - row_width(scale) / 2
}

/// Left of the results-row stars in a buffer `width` wide.
pub fn result_x(width: i32) -> i32 {
    width - 4 - row_width(1)
}

/// A pixel of star `star` (0, 1 or 2) that is ink when the star is filled:
/// the middle of its solid middle row.
pub fn hot_at(x: i32, y: i32, scale: i32, star: u8) -> (i32, i32) {
    let scale = scale.max(1);
    let x = x + i32::from(star) * (STAR_W * scale + scale) + 2 * scale;
    (x, y + 2 * scale)
}

/// [`hot_at`] for a centred row.
pub fn hot_centered(cx: i32, y: i32, scale: i32, star: u8) -> (i32, i32) {
    hot_at(row_left(cx, scale), y, scale, star)
}

/// The in-race row, right-aligned, on an ink plate so it reads on the sky.
pub fn paint_race(c: &mut Canvas, road_w: i32, filled: u8, caption: Option<&str>) {
    let spot = race_spot(road_w, caption);
    let cap = caption.map(font::small_width).unwrap_or(0) as i32;
    let gap = if cap > 0 { 3 } else { 0 };
    let total = row_width(RACE_SCALE) + gap + cap;
    c.rect(spot.x - 2, spot.y - 1, total + 4, STAR_H + 2, INK);
    draw_at(c, spot.x, spot.y, filled, RACE_SCALE);
    if let Some(text) = caption {
        c.text(spot.x + row_width(RACE_SCALE) + gap, spot.y, text, WHITE, 1);
    }
}

/// The finish hold: the fork's words, at [`FINISH_Y`], over the road.
pub fn paint_finish(c: &mut Canvas, cx: i32, copy: &ForkCopy) {
    draw_centered(c, cx, FINISH_Y, copy.filled, FINISH_SCALE);
    let y = FINISH_Y + STAR_H * FINISH_SCALE + 4;
    c.text_centred(cx, y, &copy.line, WHITE, 1);
    c.text_centred(
        cx,
        y + 10,
        &copy.sub,
        if copy.hot { YELLOW } else { WHITE },
        1,
    );
}

/// Three stars centred on `cx`, on an ink plate. The fork's reward.
pub fn draw_centered(c: &mut Canvas, cx: i32, y: i32, filled: u8, scale: i32) {
    let scale = scale.max(1);
    let w = row_width(scale);
    let h = STAR_H * scale;
    let x = cx - w / 2;
    c.rect(x - 3, y - 2, w + 6, h + 4, INK);
    draw_at(c, x, y, filled, scale);
}

/// Three stars, top-left at `(x, y)`, no plate. Filled stars are yellow.
pub fn draw_at(c: &mut Canvas, x: i32, y: i32, filled: u8, scale: i32) {
    let scale = scale.max(1);
    let gap = scale;
    for i in 0..3u8 {
        let ink = if i < filled { YELLOW } else { ASPHALT_LT };
        blit(c, x + i32::from(i) * (STAR_W * scale + gap), y, scale, ink);
    }
}

fn blit(c: &mut Canvas, x: i32, y: i32, scale: i32, ink: u8) {
    for (ry, row) in STAR.iter().enumerate() {
        for (rx, ch) in row.chars().enumerate() {
            if ch == '#' {
                c.rect(
                    x + rx as i32 * scale,
                    y + ry as i32 * scale,
                    scale,
                    scale,
                    ink,
                );
            }
        }
    }
}

/// What [`Book::classify`] made of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StarText {
    /// A file this build wrote, or an empty one.
    Clean(Book),
    /// A good header and at least one line that did not parse. The book is
    /// the lines that did. Keep the original, then write the book.
    Recovered(Book),
    /// Not a star file. Keep the bytes.
    Damaged,
}

/// The best star count per track, for one sim epoch. A higher count
/// replaces a lower one. A tie keeps the older one. Other epochs' bests
/// are kept beside it for [`Book::earned`] only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Book {
    best: BTreeMap<TrackKey, u8>,
    /// Another epoch's best per track, with that epoch: the highest count,
    /// and of equal counts the first read. Only while it is more than this
    /// epoch's best there; a best that reaches it retires it.
    older: BTreeMap<TrackKey, (u32, u8)>,
}

impl Book {
    /// This epoch's best on `key`, if one is stored.
    pub fn get(&self, key: TrackKey) -> Option<u8> {
        self.best.get(&key).copied()
    }

    /// How many tracks have a best this epoch.
    pub fn len(&self) -> usize {
        self.best.len()
    }

    /// Whether no track has a best this epoch.
    pub fn is_empty(&self) -> bool {
        self.best.is_empty()
    }

    /// Stars banked across every track, in any epoch: per track the higher
    /// of this epoch's best and an older one, so a road raced again after a
    /// bump is not counted twice. Colours read this and never spend it.
    pub fn earned(&self) -> u32 {
        let older = self
            .older
            .iter()
            .map(|(key, &(_, n))| match self.best.get(key) {
                Some(&now) => u32::from(n.saturating_sub(now)),
                None => u32::from(n),
            });
        self.best.values().map(|n| u32::from(*n)).sum::<u32>() + older.sum::<u32>()
    }

    /// Keep `stars`, read under another `epoch`, for [`Book::earned`].
    fn offer_older(&mut self, epoch: u32, key: TrackKey, stars: u8) {
        if self.best.get(&key).is_some_and(|&now| now >= stars) {
            return;
        }
        match self.older.get(&key) {
            Some(&(_, old)) if old >= stars => {}
            _ => {
                self.older.insert(key, (epoch, stars));
            }
        }
    }

    /// Keep `stars` for `key` if it is the first or higher. Returns the
    /// best after the offer, and whether this call raised it. Zero is not
    /// a score and changes nothing.
    pub fn offer(&mut self, key: TrackKey, stars: u8) -> (u8, bool) {
        if !(1..=3).contains(&stars) {
            return (self.best.get(&key).copied().unwrap_or(0), false);
        }
        match self.best.get(&key).copied() {
            Some(old) if old >= stars => (old, false),
            _ => {
                self.best.insert(key, stars);
                if self.older.get(&key).is_some_and(|&(_, old)| old <= stars) {
                    self.older.remove(&key);
                }
                (stars, true)
            }
        }
    }

    /// The text form: this epoch's bests, then each older best that is
    /// still more than this epoch's on its track, under its own epoch.
    /// Ordered by key, so the same book always writes the same bytes.
    pub fn encode(&self) -> String {
        let mut out = format!("{HEADER}\n");
        for (&key, &stars) in &self.best {
            push_line(&mut out, racer_sim::SIM_EPOCH, key, stars);
        }
        for (&key, &(epoch, stars)) in &self.older {
            push_line(&mut out, epoch, key, stars);
        }
        out
    }

    /// Tell a file this build can replace from one it must keep.
    pub fn classify(text: &str) -> StarText {
        if text.trim().is_empty() {
            return StarText::Clean(Book::default());
        }
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return StarText::Damaged;
        }
        let mut book = Book::default();
        let mut bad = 0u32;
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            match parse_line(line) {
                Parsed::Keep(key, stars) => {
                    book.offer(key, stars);
                }
                Parsed::OtherEpoch(epoch, key, stars) => book.offer_older(epoch, key, stars),
                Parsed::Bad => bad += 1,
            }
        }
        if bad == 0 {
            StarText::Clean(book)
        } else if book.is_empty() && book.older.is_empty() {
            StarText::Damaged
        } else {
            StarText::Recovered(book)
        }
    }
}

enum Parsed {
    Keep(TrackKey, u8),
    OtherEpoch(u32, TrackKey, u8),
    Bad,
}

/// One track's line of the file, under `epoch`.
fn push_line(out: &mut String, epoch: u32, (seed, index, branch): TrackKey, stars: u8) {
    out.push_str(&format!(
        "s {epoch} {seed:#018x} {index} {branch} {stars}\n"
    ));
}

fn parse_line(line: &str) -> Parsed {
    let mut p = line.split_whitespace();
    let Some("s") = p.next() else {
        return Parsed::Bad;
    };
    let Some(epoch) = p.next().and_then(crate::persist::canonical::<u32>) else {
        return Parsed::Bad;
    };
    let Some(seed) = p.next().and_then(parse_seed) else {
        return Parsed::Bad;
    };
    let Some(index) = p.next().and_then(crate::persist::canonical::<u32>) else {
        return Parsed::Bad;
    };
    let Some(branch) = p.next().and_then(crate::persist::canonical::<u8>) else {
        return Parsed::Bad;
    };
    let Some(stars) = p.next().and_then(crate::persist::canonical::<u8>) else {
        return Parsed::Bad;
    };
    if p.next().is_some() || !(1..=3).contains(&stars) {
        return Parsed::Bad;
    }
    if epoch != racer_sim::SIM_EPOCH {
        return Parsed::OtherEpoch(epoch, (seed, index, branch), stars);
    }
    Parsed::Keep((seed, index, branch), stars)
}

fn parse_seed(s: &str) -> Option<u64> {
    if s.len() != 18 {
        return None;
    }
    crate::persist::parse_hex_u64(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::COLOURS;
    use racer_sim::ticks;

    #[test]
    fn silver_is_the_tracks_cushion_and_gold_is_three_seconds_more() {
        assert_eq!(silver_ticks(0), ticks(2.0));
        assert_eq!(gold_ticks(0), ticks(5.0));
        assert_eq!(silver_ticks(4), ticks(1.0));
        assert_eq!(gold_ticks(4), ticks(4.0));
        assert_eq!(silver_ticks(9), silver_ticks(4));
    }

    #[test]
    fn the_gold_mark_reaches_the_gate_as_the_spare_runs_out() {
        use racer_sim::track::fixtures;
        let mut t = fixtures::drag_strip();
        t.set_allotments(vec![ticks(20.0)]);
        let gate = t.checkpoint_z(0);
        assert_eq!(gold_z(&t, 0, 0, 0, ticks(20.0)), Some(0.0));
        let allowed = ticks(20.0) - gold_ticks(0);
        let half = allowed / 2;
        let z = gold_z(&t, 0, 0, half, ticks(20.0) - half).unwrap();
        assert!(
            (z - gate / 2.0).abs() < 1.0,
            "halfway is {z}, the gate is {gate}"
        );
        let at_gate = gold_z(&t, 0, 0, allowed, gold_ticks(0)).unwrap();
        assert!((at_gate - gate).abs() < 0.01);
        assert_eq!(
            gold_z(&t, 0, 0, allowed + ticks(1.0), gold_ticks(0) - ticks(1.0)),
            Some(gate)
        );
        assert_eq!(gold_z(&fixtures::drag_strip(), 0, 0, 0, 0), None);
    }

    #[test]
    fn a_finish_is_one_star_a_clean_clear_two_and_a_hot_lap_three() {
        let gold = gold_ticks(0);
        let silver = silver_ticks(0);
        assert_eq!(rate(0, 0), 1, "a photo finish still cleared");
        assert_eq!(rate(0, silver - 1), 1);
        assert_eq!(rate(0, silver), 2);
        assert_eq!(rate(0, gold - 1), 2);
        assert_eq!(rate(0, gold), 3);
        assert_eq!(rate(4, ticks(1.0)), 2);
        assert_eq!(rate(4, ticks(4.0)), 3);
        assert_eq!(words(1), "1 STAR");
        assert_eq!(words(3), "3 STARS");
    }

    #[test]
    fn the_row_names_the_next_bar_until_three_stars_are_held() {
        let open = live(0, &[]);
        assert_eq!(open.filled, 0);
        assert_eq!(open.caption.as_deref(), Some("5.0S"));
        let scraped = live(0, &[ticks(0.4), ticks(3.0)]);
        assert_eq!(scraped.filled, 1, "the tight gate decides");
        assert_eq!(scraped.caption.as_deref(), Some("2.0S"));
        let clean = live(0, &[ticks(2.0), ticks(9.0)]);
        assert_eq!(clean.filled, 2);
        assert_eq!(clean.caption.as_deref(), Some("5.0S"));
        let hot = live(4, &[ticks(4.0), ticks(6.0)]);
        assert_eq!(hot.filled, 3);
        assert_eq!(hot.caption, None);
    }

    #[test]
    fn the_fork_says_when_the_best_moved_and_what_the_next_star_costs() {
        let first = fork_copy(
            0,
            ticks(2.5),
            Some(Mark {
                earned: 2,
                best: 2,
                improved: true,
            }),
        );
        assert_eq!(first.filled, 2);
        assert_eq!(first.line, "2 STARS  GATE 2.5S LEFT");
        assert_eq!(first.sub, "NEW BEST");
        assert!(first.hot);
        let short = fork_copy(
            0,
            ticks(0.4),
            Some(Mark {
                earned: 1,
                best: 3,
                improved: false,
            }),
        );
        assert_eq!(short.sub, "BEST 3 STARS");
        let tied = fork_copy(
            0,
            ticks(2.0),
            Some(Mark {
                earned: 2,
                best: 2,
                improved: false,
            }),
        );
        assert_eq!(tied.sub, "KEEP 5.0S FOR 3");
        assert!(!tied.hot);
        let demo = fork_copy(0, ticks(6.0), None);
        assert_eq!(demo.filled, 3);
        assert_eq!(demo.sub, "3 STARS");
    }

    #[test]
    fn a_filled_star_is_yellow_and_an_open_one_is_not() {
        let mut c = Canvas::new(180, 40);
        c.set_palette(&COLOURS);
        paint_race(&mut c, 180, 2, Some("5.0S"));
        assert!(c.palette_only());
        let spot = race_spot(180, Some("5.0S"));
        let (x, y) = hot_at(spot.x, spot.y, 1, 0);
        assert_eq!(c.get(x, y), c.palette()[YELLOW as usize]);
        let (x, y) = hot_at(spot.x, spot.y, 1, 2);
        assert_eq!(c.get(x, y), c.palette()[ASPHALT_LT as usize]);
        assert_eq!(c.get(spot.x - 1, spot.y - 1), c.palette()[INK as usize]);
    }

    #[test]
    fn the_book_keeps_the_higher_count_and_writes_a_stable_file() {
        let mut book = Book::default();
        let a = (7, 0, 0);
        let b = (7, 1, 1);
        assert_eq!(book.offer(a, 0), (0, false));
        assert_eq!(book.offer(a, 2), (2, true));
        assert_eq!(book.offer(a, 2), (2, false), "a tie keeps the older");
        assert_eq!(book.offer(a, 1), (2, false));
        assert_eq!(book.offer(b, 3), (3, true));
        let text = book.encode();
        assert_eq!(Book::classify(&text), StarText::Clean(book.clone()));
        let again = book.encode();
        assert_eq!(again, text);
        assert!(text.find(&format!("{:#018x}", a.0)).unwrap() < text.find(" 1 1 3").unwrap());
    }

    #[test]
    fn a_bad_line_is_recovered_and_another_epoch_is_banked_but_not_this_books() {
        assert_eq!(Book::classify(""), StarText::Clean(Book::default()));
        assert_eq!(Book::classify("nope\n"), StarText::Damaged);
        let epoch = racer_sim::SIM_EPOCH;
        let mixed = format!(
            "{HEADER}\ns {epoch} 0x0000000000000007 0 0 2\nnot a star\ns {} 0x0000000000000007 0 0 3\n",
            epoch + 1
        );
        match Book::classify(&mixed) {
            StarText::Recovered(book) => {
                assert_eq!(book.get((7, 0, 0)), Some(2));
                assert_eq!(book.len(), 1);
                assert_eq!(book.earned(), 3, "the other epoch's 3 is banked");
                assert_eq!(
                    Book::classify(&book.encode()),
                    StarText::Clean(book),
                    "the rewrite drops the bad line"
                );
            }
            other => panic!("{other:?}"),
        }
        let old = format!(
            "{HEADER}\ns {} 0x0000000000000001 0 0 3\n",
            epoch.wrapping_add(9)
        );
        let StarText::Clean(book) = Book::classify(&old) else {
            panic!("another epoch's file is clean");
        };
        assert!(book.is_empty());
        assert_eq!(book.get((1, 0, 0)), None);
        assert_eq!(book.earned(), 3);
        assert_eq!(book.encode(), old, "kept byte for byte");
    }

    #[test]
    fn a_bump_keeps_the_bank_and_starts_each_track_again() {
        let epoch = racer_sim::SIM_EPOCH;
        let then = epoch + 1;
        // Before the bump: 3 on one track, 2 on another, 1 on a third.
        let old = format!(
            "{HEADER}\ns {then} 0x0000000000000001 0 0 3\ns {then} 0x0000000000000002 0 0 2\ns {then} 0x0000000000000003 0 0 1\n"
        );
        let StarText::Clean(mut book) = Book::classify(&old) else {
            panic!("clean");
        };
        assert_eq!(book.earned(), 6, "every colour opened before stays open");
        assert_eq!(book.get((1, 0, 0)), None, "the road is raced afresh");
        // Raced again: 1 star where 3 were is a new best of this epoch, and
        // the bank does not count the track twice or lose the 3.
        assert_eq!(book.offer((1, 0, 0), 1), (1, true));
        assert_eq!(book.earned(), 6);
        // More than before on a track adds only the difference.
        assert_eq!(book.offer((2, 0, 0), 3), (3, true));
        assert_eq!(book.earned(), 7);
        // A new track adds its own.
        assert_eq!(book.offer((4, 0, 0), 2), (2, true));
        assert_eq!(book.earned(), 9);
        // The file keeps an older line only while it is more than this
        // epoch's best on its track.
        let text = book.encode();
        assert!(
            text.contains(&format!("s {then} 0x0000000000000001 0 0 3\n")),
            "{text}"
        );
        assert!(
            !text.contains(&format!("s {then} 0x0000000000000002")),
            "{text}"
        );
        assert!(
            text.contains(&format!("s {then} 0x0000000000000003 0 0 1\n")),
            "{text}"
        );
        assert!(
            text.contains(&format!("s {epoch} 0x0000000000000002 0 0 3\n")),
            "{text}"
        );
        assert_eq!(Book::classify(&text), StarText::Clean(book.clone()));
        let read = match Book::classify(&text) {
            StarText::Clean(b) => b,
            other => panic!("{other:?}"),
        };
        assert_eq!(read.earned(), 9);
        assert_eq!(read.encode(), text);
        // Of two older epochs' lines for one track, the higher count banks.
        let two = format!(
            "{HEADER}\ns {} 0x0000000000000009 0 0 1\ns {then} 0x0000000000000009 0 0 2\n",
            then + 1
        );
        let StarText::Clean(b) = Book::classify(&two) else {
            panic!("clean");
        };
        assert_eq!(b.earned(), 2);
    }

    #[test]
    fn a_valid_header_with_only_bad_lines_is_damaged_not_recovered() {
        let only_bad = format!("{HEADER}\nnot a star\ns bad line\n");
        assert_eq!(Book::classify(&only_bad), StarText::Damaged);

        // An older epoch's valid line beside a bad line still counts as
        // recovered so those banked stars are not discarded.
        let other_epoch = racer_sim::SIM_EPOCH.wrapping_add(1);
        let older_and_bad =
            format!("{HEADER}\nnot a star\ns {other_epoch} 0x0000000000000007 0 0 3\n");
        match Book::classify(&older_and_bad) {
            StarText::Recovered(book) => {
                assert!(book.is_empty());
                assert_eq!(book.earned(), 3);
            }
            other => panic!("expected Recovered for older epoch + bad line, got {other:?}"),
        }

        // A valid header with no data lines remains clean.
        assert_eq!(
            Book::classify(&format!("{HEADER}\n")),
            StarText::Clean(Book::default())
        );
    }

    #[test]
    fn signed_and_non_canonical_fields_are_rejected() {
        let epoch = racer_sim::SIM_EPOCH;
        for bad in [
            format!("{HEADER}\ns +{epoch} 0x0000000000000001 0 0 2\n"),
            format!("{HEADER}\ns 0{epoch} 0x0000000000000001 0 0 2\n"),
            format!("{HEADER}\ns {epoch} 0x+000000000000001 0 0 2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 +0 0 2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 00 0 2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 0 +0 2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 0 00 2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 0 0 +2\n"),
            format!("{HEADER}\ns {epoch} 0x0000000000000001 0 0 02\n"),
        ] {
            assert_eq!(Book::classify(&bad), StarText::Damaged, "accepted: {bad}");
        }
    }
}

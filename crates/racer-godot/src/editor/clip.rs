//! Codes on the clipboard (DESIGN §9.11): what COPY CODE puts there and
//! what PASTE CODE finds in whatever text comes back.
//!
//! A code survives a trip through a chat or a mail: wrapped across lines,
//! indented, quoted, hyphenated, lower-cased, with words around it. So a
//! paste is searched rather than parsed: every place an `RL` or `RD`
//! starts (any case) begins a candidate, which runs on over base32
//! characters, spaces, tabs, hyphens and single line breaks, stopping at a
//! blank line or a line that starts `origin` or `#`; the first candidate
//! that decodes wins. An `origin` line after it (a layout file) comes with
//! it. Text that holds no code says why the most promising candidate
//! failed.

use racer_sim::layout::{CodeError, Layout, CODE_PREFIXES, MAX_CODE_CHARS};

/// What a paste found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pasted {
    /// The layout.
    pub layout: Layout,
    /// The `origin` line that came with it, if any.
    pub origin: Option<String>,
}

/// Whether `c` can be part of a code once spaces are dropped.
fn code_char(c: char) -> bool {
    c.is_ascii_alphanumeric() && !matches!(c.to_ascii_uppercase(), 'U')
}

/// The most characters one paste looks at, all its candidates together:
/// finding where each starts, each candidate's scan, and each length of it
/// handed to [`Layout::from_code`]. Every place `RL` or `RD` starts a word begins a
/// candidate that can run to the end of the text, and each break in it is
/// one more decode of up to that length, so without a bound a page of
/// `RL RL RL …` took time cubic in its length (8 KB: seconds; the
/// 512 KB [`paste`] accepts: days). A code with words and decoys round it
/// is a few thousand; this many is tens of milliseconds at most.
const WORK: usize = 16 * MAX_CODE_CHARS;

/// The candidate starting at byte `at`: its characters with spaces,
/// hyphens and line breaks dropped, where it ended, for each break in it
/// (where words around a code could begin) the length so far and the byte
/// it ended at, and how many bytes were looked at.
fn candidate(text: &str, at: usize) -> (String, usize, Vec<(usize, usize)>, usize) {
    let mut cuts = Vec::new();
    let mut out = String::new();
    let mut end = at;
    let mut newline = false;
    let rest = &text[at..];
    let mut scanned = rest.len();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        scanned = i + c.len_utf8();
        if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
                chars.next();
            }
            if newline {
                break; // a blank line ends it
            }
            newline = true;
            if cuts
                .last()
                .is_none_or(|c: &(usize, usize)| c.0 != out.len())
            {
                cuts.push((out.len(), end));
            }
            // A new line that starts a comment or an origin ends it.
            // (Only its first bytes: lower-casing the rest of the text at
            // every line break made a long paste quadratic.)
            let line = rest[i + 1..].trim_start_matches(['\n', '\r']).trim_start();
            if line.starts_with('#')
                || line
                    .get(..6)
                    .is_some_and(|w| w.eq_ignore_ascii_case("origin"))
            {
                break;
            }
            continue;
        }
        if c == ' ' || c == '\t' || c == '-' || c == '>' {
            // Spaces, hyphens and quote marks inside a code are dropped.
            if cuts
                .last()
                .is_none_or(|c: &(usize, usize)| c.0 != out.len())
            {
                cuts.push((out.len(), end));
            }
            continue;
        }
        if !code_char(c) {
            break;
        }
        newline = false;
        out.push(c);
        end = at + i + c.len_utf8();
        if out.len() > MAX_CODE_CHARS {
            break;
        }
    }
    (out, end, cuts, scanned)
}

/// The `origin` line after byte `from`, if the next non-blank line is one.
fn origin_after(text: &str, from: usize) -> Option<String> {
    let line = text[from..]
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let o = line.strip_prefix("origin ")?.trim();
    (!o.is_empty() && !o.contains(char::is_whitespace)).then(|| o.to_string())
}

/// Find a layout in pasted text. Bounded: past [`WORK`] characters looked
/// at, the search stops and says why the most promising candidate so far
/// failed ([`CodeError::TooLong`] if none was tried).
pub fn paste(text: &str) -> Result<Pasted, CodeError> {
    search(text).0
}

/// [`paste`], and how many characters it looked at.
fn search(text: &str) -> (Result<Pasted, CodeError>, usize) {
    if text.len() > 4 * MAX_CODE_CHARS {
        return (Err(CodeError::TooLong), 0);
    }
    let upper = text.to_ascii_uppercase();
    let mut best: Option<(usize, CodeError)> = None;
    // Where each prefix next occurs, searched for again only once a start
    // has passed it: a prefix the text does not hold is looked for once,
    // not again at every start of the other (`RLRLRL…` was quadratic).
    let mut next = CODE_PREFIXES.map(|p| upper.find(p));
    let mut work = 2 * upper.len();
    'search: while let Some(at) = next.iter().flatten().copied().min() {
        let from = at + 1;
        for (n, p) in next.iter_mut().zip(CODE_PREFIXES) {
            if n.is_some_and(|n| n < from) {
                *n = upper[from..].find(p).map(|o| from + o);
                work += n.map_or(upper.len(), |n| n + p.len()) - from;
            }
        }
        // A prefix inside a word ("HARD", "WORLD") is not a code's start.
        if at > 0 && text[..at].chars().next_back().is_some_and(code_char) {
            continue;
        }
        if work >= WORK {
            best.get_or_insert((0, CodeError::TooLong));
            break;
        }
        let (code, end, cuts, scanned) = candidate(text, at);
        work += scanned;
        // The whole run first, then shorter at each break, longest first:
        // words written after a code are not part of it.
        let tries = std::iter::once((code.len(), end)).chain(cuts.into_iter().rev());
        for (len, end) in tries {
            if len <= 2 {
                continue;
            }
            if work + len > WORK {
                best.get_or_insert((0, CodeError::TooLong));
                break 'search;
            }
            work += len;
            match Layout::from_code(&code[..len]) {
                Ok(layout) => {
                    let origin = origin_after(text, end);
                    return (Ok(Pasted { layout, origin }), work);
                }
                Err(e) => {
                    if best.as_ref().is_none_or(|(l, _)| len > *l) {
                        best = Some((len, e));
                    }
                }
            }
        }
    }
    (Err(best.map_or(CodeError::Prefix, |(_, e)| e)), work)
}

/// What COPY CODE puts on the clipboard: the code alone, one line.
pub fn copy_text(layout: &Layout) -> Option<String> {
    layout.to_code().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use racer_sim::layout::bundled;

    fn code() -> (Layout, String) {
        let l = bundled::layouts().remove(1);
        let c = l.to_code().unwrap();
        (l, c)
    }

    #[test]
    fn a_bare_code_and_a_layout_file_paste() {
        let (l, c) = code();
        assert_eq!(paste(&c).unwrap().layout, l);
        let file = format!("# my course\n{c}\norigin fork:0x0000000000000005:2:1:e1\n");
        let p = paste(&file).unwrap();
        assert_eq!(p.layout, l);
        assert_eq!(p.origin.as_deref(), Some("fork:0x0000000000000005:2:1:e1"));
        assert_eq!(copy_text(&l).as_deref(), Some(&*c));
    }

    #[test]
    fn wrapped_indented_quoted_and_lower_cased_codes_paste() {
        let (l, c) = code();
        // Wrapped at 76 like a mail, quoted, indented, with CRLF.
        let wrapped: Vec<&str> = c
            .as_bytes()
            .chunks(76)
            .map(|b| std::str::from_utf8(b).unwrap())
            .collect();
        let mail = format!(
            "Try this one:\r\n> {}\r\n\r\nKevin\r\n",
            wrapped.join("\r\n> ")
        );
        assert_eq!(paste(&mail).unwrap().layout, l);
        let spaced = format!(
            "  {}  ",
            c.as_bytes()
                .chunks(8)
                .map(|b| std::str::from_utf8(b).unwrap().to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(" - ")
        );
        assert_eq!(paste(&spaced).unwrap().layout, l);
        let indented = format!("\t{}\n\t{}\n", &c[..300], &c[300..]);
        assert_eq!(paste(&indented).unwrap().layout, l);
    }

    #[test]
    fn words_around_a_code_and_decoys_before_it_do_not_stop_it() {
        let (l, c) = code();
        let chat = format!("This one is HARD, rd: honestly RLY good: {c} - enjoy! RD");
        assert_eq!(paste(&chat).unwrap().layout, l);
        // A blank line ends a code: what follows is not part of it.
        let two = format!("{c}\n\nRD then something");
        assert_eq!(paste(&two).unwrap().layout, l);
    }

    #[test]
    fn text_without_a_code_says_why() {
        let (_, c) = code();
        assert_eq!(paste("hello"), Err(CodeError::Prefix));
        assert_eq!(paste(""), Err(CodeError::Prefix));
        let cut = &c[..c.len() - 10];
        assert!(matches!(
            paste(cut),
            Err(CodeError::Checksum | CodeError::Padding | CodeError::Malformed)
        ));
        let mut typo = c.clone().into_bytes();
        typo[100] = if typo[100] == b'A' { b'B' } else { b'A' };
        assert_eq!(
            paste(std::str::from_utf8(&typo).unwrap()),
            Err(CodeError::Checksum)
        );
        assert_eq!(
            paste(&"x".repeat(4 * MAX_CODE_CHARS + 1)),
            Err(CodeError::TooLong)
        );
    }

    #[test]
    fn a_page_of_prefixes_is_searched_in_bounded_time() {
        // Every `RL` starts a candidate running to the end, and every space
        // in it is a shorter try: 8 KB of this took seconds, 512 KB days.
        // A line break per code character lower-cased the rest of the text
        // each time.
        let budget = WORK + 8 * MAX_CODE_CHARS;
        for text in [
            "RL ".repeat(4 * MAX_CODE_CHARS / 3),
            "rd-".repeat(4 * MAX_CODE_CHARS / 3),
            // Every prefix but the first inside a word, and no `RD`.
            "RL".repeat(2 * MAX_CODE_CHARS),
            format!("RL{}", "A\n".repeat(2 * MAX_CODE_CHARS - 2)),
            format!("{}{}", "RL ".repeat(1000), " ".repeat(3 * MAX_CODE_CHARS)),
        ] {
            assert!(text.len() <= 4 * MAX_CODE_CHARS);
            let (found, work) = search(&text);
            assert!(found.is_err());
            assert!(work <= budget, "{work} characters looked at");
        }
        // A code after a long run of decoys is still found while the
        // search is within its bound.
        let (l, c) = code();
        let chat = format!("{} {c} thanks", "rd ".repeat(20));
        assert_eq!(paste(&chat).unwrap().layout, l);
    }
}

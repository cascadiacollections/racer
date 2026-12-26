//! Offline bug reports for shake-to-report.
//!
//! Same rules as the crash report (`crash.rs`): version, platform, epoch,
//! the run needed to replay, no player PII, and "Nothing was sent anywhere".
//! Delivery is the player's: copy, or open a GitHub issue URL. Nothing is
//! uploaded by the game.
//!
//! Engine-free, so the format and the URL builder are unit-tested without
//! Godot.

use std::fmt::Write as _;

use crate::crash::{self, Context};

/// Where a viewport PNG is written, overwriting the previous one.
pub const SCREENSHOT_PATH: &str = "user://bug_report.png";
/// New-issue page. [`github_issue`] appends a prefilled query when it fits.
pub const NEW_ISSUE: &str = "https://github.com/cascadiacollections/racer/issues/new";
/// The privacy policy, site/privacy.html as pages.yml publishes it.
/// SETTINGS opens it, and the App Store listing names the same page.
pub const PRIVACY_POLICY: &str = "https://cascadiacollections.github.io/racer/privacy.html";
/// Longest URL [`github_issue`] will put a full report in. Past this the
/// report is copied and the issue page opens with a short paste note.
pub const MAX_URL: usize = 1800;

/// Host strings the adapter reads from Godot. Empty when unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Host {
    /// `OS.get_name()`.
    pub os_name: String,
    /// `OS.get_version()`.
    pub os_version: String,
    /// `OS.get_model_name()`.
    pub device: String,
}

/// Everything a bug report says.
pub struct Report<'a> {
    pub version: &'a str,
    pub os: &'a str,
    pub arch: &'a str,
    pub epoch: u32,
    pub host: &'a Host,
    pub context: Option<&'a Context>,
}

/// The report as text. Plain ASCII, like the crash report.
pub fn format_report(r: &Report) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "RACER BUG REPORT");
    let _ = writeln!(s, "Paste this into a bug report: {}", crash_issues());
    let _ = writeln!(s, "Nothing was sent anywhere.");
    let _ = writeln!(s);
    let _ = writeln!(s, "version: {}", r.version);
    let _ = writeln!(s, "platform: {} {}", r.os, r.arch);
    if !r.host.os_name.is_empty() || !r.host.os_version.is_empty() {
        let _ = writeln!(
            s,
            "os: {} {}",
            empty_as_unknown(&r.host.os_name),
            empty_as_unknown(&r.host.os_version)
        );
    }
    if !r.host.device.is_empty() {
        let _ = writeln!(s, "device: {}", r.host.device);
    }
    let _ = writeln!(s, "epoch: {}", r.epoch);
    let _ = writeln!(s, "screenshot: {SCREENSHOT_PATH}");
    let Some(ctx) = r.context else {
        let _ = writeln!(s, "context: unavailable");
        return s;
    };
    let _ = writeln!(
        s,
        "mode: {}",
        if ctx.mode.is_empty() { "?" } else { ctx.mode }
    );
    let Some(run) = &ctx.run else {
        let _ = writeln!(s, "run: none");
        return s;
    };
    let _ = writeln!(s, "seed: {:#018x}", run.seed);
    let _ = writeln!(
        s,
        "track: {} (index {}) branch {}",
        run.track + 1,
        run.track,
        run.branch
    );
    let _ = writeln!(s, "phase: {}", run.phase);
    let _ = writeln!(s, "tick: {}", run.tick);
    let _ = writeln!(
        s,
        "loadout: engine {} turbo {} tyres {} brakes {} charger {}",
        run.loadout.stacks(racer_sim::upgrade::Upgrade::Engine),
        run.loadout.stacks(racer_sim::upgrade::Upgrade::Turbo),
        run.loadout.stacks(racer_sim::upgrade::Upgrade::Tyres),
        run.loadout.stacks(racer_sim::upgrade::Upgrade::Brakes),
        run.loadout.stacks(racer_sim::upgrade::Upgrade::Charger),
    );
    if let Some(date) = &run.daily {
        let _ = writeln!(s, "daily: {date}");
    }
    if run.resumed {
        let _ = writeln!(s, "resumed: yes");
    }
    if run.test {
        let _ = writeln!(s, "test: yes");
    }
    if let Some(code) = &run.layout {
        let _ = writeln!(s, "layout: {code}");
    }
    let _ = writeln!(s, "log: {}", run.log.len());
    let text = racer_sim::replay::encode_log(&run.log);
    let tokens: Vec<&str> = text.split(' ').collect();
    for chunk in tokens.chunks(10) {
        let _ = writeln!(s, "  {}", chunk.join(" "));
    }
    s
}

fn crash_issues() -> &'static str {
    "https://github.com/cascadiacollections/racer/issues"
}

fn empty_as_unknown(s: &str) -> &str {
    if s.is_empty() {
        "?"
    } else {
        s
    }
}

/// How to open GitHub for this report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueOpen {
    /// The URL holds the whole report.
    Prefill { url: String },
    /// The report is too long for a URL: copy it, then open this page.
    Paste { url: String },
}

/// Build a GitHub new-issue URL. When the prefilled URL would exceed
/// [`MAX_URL`], returns [`IssueOpen::Paste`] with a short note to paste.
pub fn github_issue(report: &str) -> IssueOpen {
    let title = percent_encode("Bug report");
    let body = percent_encode(report);
    let url = format!("{NEW_ISSUE}?title={title}&body={body}");
    if url.len() <= MAX_URL {
        IssueOpen::Prefill { url }
    } else {
        let note = percent_encode("The report was copied to the clipboard. Paste it here.");
        IssueOpen::Paste {
            url: format!("{NEW_ISSUE}?title={title}&body={note}"),
        }
    }
}

/// Percent-encode `s` for a query value. Unreserved characters stay.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Snapshot of the crash hook's context, for a report built on the main
/// thread after [`crash::note`].
pub fn context_snapshot() -> Context {
    crash::context_snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crash::RunContext;
    use racer_sim::input::Input;
    use racer_sim::replay::Event;
    use racer_sim::upgrade::{Loadout, Upgrade};

    fn shot(delta: u32, steer: i8, brake: bool, drift: bool) -> Event {
        Event::Input {
            delta,
            input: Input::new(steer, brake, drift),
        }
    }

    fn host() -> Host {
        Host {
            os_name: "Android".into(),
            os_version: "14".into(),
            device: "Pixel".into(),
        }
    }

    fn pinned() -> Context {
        let mut log = vec![
            shot(40, 2, false, true),
            shot(10, 0, true, false),
            shot(3, -1, false, false),
        ];
        log.push(Event::Fork { branch: 1 });
        log.push(shot(0, 1, false, false));
        Context {
            mode: "Racing",
            run: Some(RunContext {
                seed: 20260907,
                track: 3,
                branch: 1,
                phase: "racing",
                tick: 480,
                log,
                layout: Some("RDEXAMPLE".into()),
                daily: Some("2026-10-04".into()),
                resumed: true,
                test: true,
                loadout: Loadout::BASE.with(Upgrade::Turbo),
            }),
        }
    }

    fn sample(context: Option<&Context>, host: &Host) -> String {
        format_report(&Report {
            version: "0.1.0",
            os: "linux",
            arch: "x86_64",
            epoch: 3,
            host,
            context,
        })
    }

    #[test]
    fn the_report_format_is_pinned() {
        let ctx = pinned();
        insta::assert_snapshot!(sample(Some(&ctx), &host()));
    }

    #[test]
    fn a_report_on_the_menus_has_no_run() {
        let ctx = Context {
            mode: "Title",
            run: None,
        };
        let text = sample(Some(&ctx), &Host::default());
        assert!(text.contains("mode: Title\nrun: none\n"), "{text}");
        assert!(sample(None, &Host::default()).contains("context: unavailable\n"));
        assert!(text.contains("Nothing was sent anywhere.\n"), "{text}");
        assert!(
            text.contains("screenshot: user://bug_report.png\n"),
            "{text}"
        );
    }

    #[test]
    fn the_report_is_ascii_and_holds_no_placeholder_pii_fields() {
        let ctx = pinned();
        let text = sample(Some(&ctx), &host());
        assert!(text.is_ascii());
        assert!(!text.to_lowercase().contains("email"));
        assert!(!text.to_lowercase().contains("user name"));
        assert!(text.contains("device: Pixel\n"), "{text}");
        assert!(text.contains("os: Android 14\n"), "{text}");
    }

    #[test]
    fn a_short_report_prefills_the_issue_url() {
        match github_issue("hello world") {
            IssueOpen::Prefill { url } => {
                assert!(url.starts_with(NEW_ISSUE), "{url}");
                assert!(url.contains("title=Bug%20report"), "{url}");
                assert!(url.contains("body=hello%20world"), "{url}");
                assert!(url.len() <= MAX_URL);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_long_report_asks_to_paste_instead_of_overflowing_the_url() {
        let long = "x".repeat(MAX_URL);
        match github_issue(&long) {
            IssueOpen::Paste { url } => {
                assert!(url.starts_with(NEW_ISSUE), "{url}");
                assert!(url.contains("Paste%20it%20here"), "{url}");
                assert!(url.len() <= MAX_URL, "{}", url.len());
                assert!(!url.contains(&"x".repeat(20)), "{url}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn percent_encode_escapes_query_bytes() {
        assert_eq!(percent_encode("a b"), "a%20b");
        assert_eq!(percent_encode("a&b=c"), "a%26b%3Dc");
        assert_eq!(percent_encode("ok-_.~"), "ok-_.~");
    }
}

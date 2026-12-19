//! `dot-agent-deck whats-new` (PRD #2905): the What's new list in a terminal,
//! as text or as JSON. It reads the shared seen-state for its default range
//! and never writes it: listing is not dismissing.

use serde::Serialize;

use crate::whats_new::{self, EntriesFile, Entry, ReleaseNotes, Since, WhatsNewState};

/// The range `dot-agent-deck whats-new` was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Range {
    /// No flag: after the version run before this one, as the seen-state
    /// and the running version give it ([`WhatsNewState::default_since`]).
    Default,
    /// `--since <version>`: every release after it.
    Since(semver::Version),
    /// `--all`: every release up to the running one.
    All,
}

/// Run the command, returning what to print on stdout, or the error for
/// stderr.
pub fn run(range: Range, json: bool) -> Result<String, String> {
    let running = whats_new::running_version().ok_or_else(|| {
        "error: this build of dot-agent-deck does not know its own version, so it cannot tell \
         which What's new entries apply to it"
            .to_string()
    })?;
    let file = whats_new::entries().map_err(|e| format!("error: {e}"))?;
    let since = match range {
        Range::Default => WhatsNewState::load().default_since(&running),
        Range::Since(version) => Since::After(version),
        Range::All => Since::Beginning,
    };
    Ok(render(&file, &since, &running, json))
}

/// The output for `since` at `running`: text, or one JSON document.
pub fn render(file: &EntriesFile, since: &Since, running: &semver::Version, json: bool) -> String {
    let notes = whats_new::select(file, since, running);
    if json {
        render_json(&notes, since, running)
    } else {
        render_text(&notes, since, running)
    }
}

/// The text list: a heading naming the range, then each release, newest
/// first, its new and changed entries before its removals, each entry with the
/// `dot-agent-deck docs` command that explains it.
pub fn render_text(notes: &[ReleaseNotes], since: &Since, running: &semver::Version) -> String {
    if notes.is_empty() {
        return format!("{}\n", whats_new::empty_message(since, running));
    }
    let mut out = match since {
        Since::After(from) => format!("What's new in DOT Deck (dot-agent-deck) since v{from}\n"),
        Since::RunningOnly => format!("What's new in DOT Deck (dot-agent-deck) v{running}\n"),
        Since::Beginning => "What's new in DOT Deck (dot-agent-deck), every release\n".to_string(),
    };
    for release in notes {
        out.push('\n');
        out.push_str(&format!("v{}\n", release.version));
        let changes: Vec<&Entry> = release.new_and_changed().collect();
        if !changes.is_empty() {
            out.push_str("  New and changed\n");
            for entry in changes {
                out.push_str(&entry_line(entry));
            }
        }
        let removals: Vec<&Entry> = release.removals().collect();
        if !removals.is_empty() {
            out.push_str("  Removed\n");
            for entry in removals {
                out.push_str(&entry_line(entry));
            }
        }
    }
    out
}

fn entry_line(entry: &Entry) -> String {
    let instead = entry
        .instead
        .as_deref()
        .map(|instead| format!("  Instead: {}", clean(instead)))
        .unwrap_or_default();
    format!(
        "  - {}{instead}  (docs: dot-agent-deck docs {})\n",
        clean(&entry.text),
        clean(&entry.page)
    )
}

/// A field as the terminal gets it: no control characters and no bidi marks,
/// as the TUI draws the list. The parser already refuses both; this is the
/// text output's own guard. The JSON carries the fields as they are, escaped
/// by serde.
fn clean(text: &str) -> String {
    crate::untrusted_text::strip_control_and_bidi(text, false)
}

#[derive(Serialize)]
struct JsonList<'a> {
    running: String,
    range: &'static str,
    since: Option<String>,
    releases: Vec<JsonRelease<'a>>,
}

#[derive(Serialize)]
struct JsonRelease<'a> {
    version: String,
    entries: Vec<JsonEntry<'a>>,
}

#[derive(Serialize)]
struct JsonEntry<'a> {
    kind: &'static str,
    text: &'a str,
    page: &'a str,
    instead: Option<&'a str>,
}

/// One JSON document: the running version, the range (`since`, `running` or
/// `all`, [`Since::range_name`]), the version the range starts after (`null`
/// for `all` and for `running`), and each release newest first with its
/// entries in file order.
pub fn render_json(notes: &[ReleaseNotes], since: &Since, running: &semver::Version) -> String {
    let list = JsonList {
        running: running.to_string(),
        range: since.range_name(),
        since: match since {
            Since::After(from) => Some(from.to_string()),
            Since::RunningOnly | Since::Beginning => None,
        },
        releases: notes
            .iter()
            .map(|release| JsonRelease {
                version: release.version.to_string(),
                entries: release
                    .entries
                    .iter()
                    .map(|entry| JsonEntry {
                        kind: entry.kind.as_str(),
                        text: &entry.text,
                        page: &entry.page,
                        instead: entry.instead.as_deref(),
                    })
                    .collect(),
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&list).expect("the What's new list serializes");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whats_new::entries;

    fn v(text: &str) -> semver::Version {
        semver::Version::parse(text).unwrap()
    }

    fn file() -> EntriesFile {
        entries::parse(
            r#"
[[release]]
version = "1.1.0"
[[release.entry]]
kind = "removed"
text = "The old view is removed."
instead = "Use the new view."
page = "dashboard"
[[release.entry]]
kind = "new"
text = "A new view."
page = "dashboard"

[[release]]
version = "1.0.0"
[[release.entry]]
kind = "changed"
text = "Something changed."
page = "orchestration"
"#,
        )
        .unwrap()
    }

    /// Removals come after the new and changed entries, under their own
    /// heading, each naming what to use instead and its docs command.
    #[test]
    fn whats_new_cli_001_groups_and_names_the_docs_command() {
        let text = render(&file(), &Since::After(v("0.9.0")), &v("1.1.0"), false);
        assert_eq!(
            text,
            "What's new in DOT Deck (dot-agent-deck) since v0.9.0\n\
             \n\
             v1.1.0\n  New and changed\n  - A new view.  (docs: dot-agent-deck docs dashboard)\n  \
             Removed\n  - The old view is removed.  Instead: Use the new view.  (docs: dot-agent-deck docs dashboard)\n\
             \n\
             v1.0.0\n  New and changed\n  - Something changed.  (docs: dot-agent-deck docs orchestration)\n"
        );
    }

    /// Each empty range says so in one line.
    #[test]
    fn whats_new_cli_002_an_empty_range_says_so() {
        let file = file();
        let running = v("1.1.0");
        assert_eq!(
            render(&file, &Since::After(v("1.1.0")), &running, false),
            "Nothing new since v1.1.0.\n"
        );
        let empty = entries::parse("").unwrap();
        assert_eq!(
            render(&empty, &Since::RunningOnly, &running, false),
            "Nothing new in v1.1.0.\n"
        );
        assert_eq!(
            render(&empty, &Since::Beginning, &running, false),
            "No What's new entries yet.\n"
        );
    }

    /// The JSON keeps file order and says `null` for a missing `instead` and
    /// for a range that starts after no version.
    #[test]
    fn whats_new_cli_003_json_keeps_file_order() {
        let text = render(&file(), &Since::Beginning, &v("1.1.0"), true);
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["running"], "1.1.0");
        assert_eq!(json["range"], "all");
        assert_eq!(json["since"], serde_json::Value::Null);
        assert_eq!(json["releases"][0]["entries"][0]["kind"], "removed");
        assert_eq!(
            json["releases"][0]["entries"][1]["instead"],
            serde_json::Value::Null
        );
        assert_eq!(json["releases"][1]["version"], "1.0.0");
    }

    /// The JSON names each range, so `--all` and a running-only range, both
    /// with `since: null`, can be told apart.
    #[test]
    fn whats_new_cli_004_json_names_the_range() {
        let range = |since: &Since| {
            let text = render(&file(), since, &v("1.1.0"), true);
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            (json["range"].clone(), json["since"].clone())
        };
        assert_eq!(
            range(&Since::After(v("1.0.0"))),
            ("since".into(), "1.0.0".into())
        );
        assert_eq!(
            range(&Since::RunningOnly),
            ("running".into(), serde_json::Value::Null)
        );
        assert_eq!(
            range(&Since::Beginning),
            ("all".into(), serde_json::Value::Null)
        );
    }

    /// The text output drops control characters and bidi marks from every
    /// field before they reach the terminal.
    #[test]
    fn whats_new_cli_005_text_output_strips_control_and_bidi() {
        let entry = Entry {
            kind: crate::whats_new::EntryKind::Removed,
            text: "safe\u{202E}txet\u{1b}[2J".into(),
            page: "dash\u{2066}board".into(),
            instead: Some("use\u{200F} this\u{7}".into()),
        };
        let line = entry_line(&entry);
        assert_eq!(
            line,
            "  - safetxet[2J  Instead: use this  (docs: dot-agent-deck docs dashboard)\n"
        );
    }
}

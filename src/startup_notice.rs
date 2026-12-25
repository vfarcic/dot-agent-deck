//! The startup notice (PRD #2974): one Markdown file built into the release,
//! shown at startup by the TUI and the desktop app until it is hidden.
//!
//! The file is `startup-notice.md` at the repository root. Empty means there
//! is no notice. An optional first line, `platforms: windows, macos`, limits
//! it to those systems. The format and how to end a notice are in
//! `docs/develop/startup-notice.md`.
//!
//! Both clients draw the same parsed [`Block`]s (CLAUDE.md rule 22), so the
//! parser refuses what a notice cannot show in both: raw HTML, images and
//! tables, and a link that is not `https`. A unit test parses the embedded
//! file, so a notice that breaks a rule fails `cargo test-fast`.
//!
//! **One record per machine, shared by both clients** ([`state_path`]), under
//! the lock and atomic write What's new uses. It holds the fingerprints of the
//! notices the user hid, never an id, so a changed notice shows again. It is a
//! file of its own rather than a field of What's new's record because a
//! release from before this module rewrites that record without the fields it
//! does not know, which would bring a hidden notice back.

use std::path::PathBuf;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::untrusted_text::strip_control_and_bidi;
use crate::whats_new::{LOCK_WAIT, read_capped, write_state};

/// The dialog's title, in both clients.
pub const TITLE: &str = "Notice from DOT Deck";
/// Closes the notice until the next start.
pub const DISMISS: &str = "Dismiss";
/// Hides this notice for good.
pub const DONT_SHOW_AGAIN: &str = "Don't show again";

/// The file the hidden notices are recorded in, inside the config directory.
pub const STATE_FILE_NAME: &str = "startup-notice-state.json";
/// Names that file instead (tests, and anyone who keeps it elsewhere).
pub const STATE_ENV: &str = "DOT_AGENT_DECK_STARTUP_NOTICE_STATE";
/// `0`, `false` or `off` shows no startup notice.
pub const ENABLED_ENV: &str = "DOT_AGENT_DECK_STARTUP_NOTICE";
/// Under the `e2e` feature only: a path to a notice file read instead of the
/// embedded one.
pub const TEST_NOTICE_ENV: &str = "DOT_AGENT_DECK_TEST_STARTUP_NOTICE";

const EMBEDDED: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/startup-notice.md"));

/// The systems a `platforms:` line can name, as `std::env::consts::OS` does.
const PLATFORMS: [&str; 3] = ["linux", "macos", "windows"];

/// The most hidden notices the record keeps, oldest dropped first. More than
/// one, so two installed releases with different notices do not undo each
/// other's "Don't show again".
const MAX_HIDDEN: usize = 32;
/// The most of the record a client reads: [`MAX_HIDDEN`] fingerprints fit.
const MAX_STATE_BYTES: u64 = 8 * 1024;

/// A piece of text in one style.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Run {
    pub text: String,
    pub strong: bool,
    pub emphasis: bool,
    pub strike: bool,
    pub code: bool,
}

/// What a paragraph, a heading or a list item's text is made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Inline {
    Text(Run),
    Link { href: String, content: Vec<Run> },
    Break,
}

/// A block of the notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Block {
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    /// `start` is the first number of an ordered list.
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote {
        blocks: Vec<Block>,
    },
    Code {
        text: String,
    },
    Rule,
}

/// A notice with something to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub blocks: Vec<Block>,
    /// The systems it is for; empty means every system.
    pub platforms: Vec<String>,
    /// SHA-256 of its text without the `platforms:` line, so extending a
    /// notice to another system does not bring it back where it was hidden.
    pub fingerprint: String,
}

impl Notice {
    /// Whether it is for the system `os` (`std::env::consts::OS`).
    pub fn is_for(&self, os: &str) -> bool {
        self.platforms.is_empty() || self.platforms.iter().any(|p| p == os)
    }
}

/// Parse a notice file: `None` when it has no text. The error names what a
/// notice cannot hold.
pub fn parse(file: &str) -> Result<Option<Notice>, String> {
    let file = file.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let file = file.trim();
    let first = file.lines().next().unwrap_or_default();
    let (platforms, body) = match first.split_once(':') {
        Some((key, names)) if key.trim().eq_ignore_ascii_case("platforms") => {
            (parse_platforms(names)?, file[first.len()..].trim())
        }
        _ => (Vec::new(), file),
    };
    if body.is_empty() {
        return Ok(None);
    }
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    let blocks = parse_blocks(&mut Parser::new_ext(body, options))?;
    if blocks.is_empty() {
        return Err("the notice has text but nothing to show".into());
    }
    let fingerprint = Sha256::digest(body.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Some(Notice {
        blocks,
        platforms,
        fingerprint,
    }))
}

fn parse_platforms(names: &str) -> Result<Vec<String>, String> {
    names
        .split(',')
        .map(|name| {
            let name = name.trim().to_ascii_lowercase();
            if PLATFORMS.contains(&name.as_str()) {
                Ok(name)
            } else {
                Err(format!(
                    "`platforms:` names {name:?}; it takes a comma-separated list of {}",
                    PLATFORMS.join(", ")
                ))
            }
        })
        .collect()
}

/// The blocks up to the end of the container `events` is in.
fn parse_blocks<'a>(events: &mut impl Iterator<Item = Event<'a>>) -> Result<Vec<Block>, String> {
    let mut blocks = Vec::new();
    // A tight list item holds its text with no paragraph around it.
    let mut loose = Inlines::default();
    while let Some(event) = events.next() {
        let block = match event {
            Event::Start(Tag::Paragraph) => Block::Paragraph {
                content: parse_inlines(events)?,
            },
            Event::Start(Tag::Heading { level, .. }) => Block::Heading {
                level: heading_level(level),
                content: parse_inlines(events)?,
            },
            Event::Start(Tag::List(start)) => {
                let mut items = Vec::new();
                while let Some(Event::Start(Tag::Item)) = events.next() {
                    items.push(parse_blocks(events)?);
                }
                Block::List { start, items }
            }
            Event::Start(Tag::BlockQuote(_)) => Block::Quote {
                blocks: parse_blocks(events)?,
            },
            Event::Start(Tag::CodeBlock(_)) => {
                let mut text = String::new();
                for event in events.by_ref() {
                    match event {
                        Event::Text(part) => text.push_str(&part),
                        _ => break,
                    }
                }
                Block::Code {
                    // A tab is a control character: keep the indentation it made.
                    text: strip_control_and_bidi(
                        &text.trim_end_matches('\n').replace('\t', "    "),
                        true,
                    ),
                }
            }
            Event::Rule => Block::Rule,
            inline => {
                if loose.push(inline)? {
                    continue;
                }
                break;
            }
        };
        loose.flush_into(&mut blocks);
        blocks.push(block);
    }
    loose.flush_into(&mut blocks);
    Ok(blocks)
}

/// The text up to the end of the paragraph or heading `events` is in.
fn parse_inlines<'a>(events: &mut impl Iterator<Item = Event<'a>>) -> Result<Vec<Inline>, String> {
    let mut inlines = Inlines::default();
    for event in events.by_ref() {
        if !inlines.push(event)? {
            break;
        }
    }
    Ok(inlines.done)
}

fn heading_level(level: HeadingLevel) -> u8 {
    level as u8
}

/// Collects inline events into [`Inline`]s.
#[derive(Default)]
struct Inlines {
    done: Vec<Inline>,
    link: Option<(String, Vec<Run>)>,
    strong: usize,
    emphasis: usize,
    strike: usize,
}

impl Inlines {
    /// Take one event; `false` when it ends the block the text is in.
    fn push(&mut self, event: Event<'_>) -> Result<bool, String> {
        match event {
            Event::Text(text) => self.text(&text, false),
            Event::Code(text) => self.text(&text, true),
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak if self.link.is_some() => self.text(" ", false),
            Event::HardBreak => self.done.push(Inline::Break),
            Event::Start(Tag::Strong) => self.strong += 1,
            Event::End(TagEnd::Strong) => self.strong -= 1,
            Event::Start(Tag::Emphasis) => self.emphasis += 1,
            Event::End(TagEnd::Emphasis) => self.emphasis -= 1,
            Event::Start(Tag::Strikethrough) => self.strike += 1,
            Event::End(TagEnd::Strikethrough) => self.strike -= 1,
            Event::Start(Tag::Link { dest_url, .. }) => {
                let valid = reqwest::Url::parse(&dest_url)
                    .is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some());
                if !valid {
                    return Err(format!("the link {dest_url:?} is not an https address"));
                }
                self.link = Some((dest_url.to_string(), Vec::new()));
            }
            Event::End(TagEnd::Link) => {
                if let Some((href, content)) = self.link.take() {
                    self.done.push(Inline::Link { href, content });
                }
            }
            Event::End(_) => return Ok(false),
            Event::Start(Tag::Image { .. }) => return Err("a notice cannot hold an image".into()),
            Event::Start(Tag::Table(_)) => return Err("a notice cannot hold a table".into()),
            Event::Html(_) | Event::InlineHtml(_) | Event::Start(Tag::HtmlBlock) => {
                return Err("a notice cannot hold raw HTML or HTML comments".into());
            }
            other => return Err(format!("a notice cannot hold {other:?}")),
        }
        Ok(true)
    }

    fn text(&mut self, text: &str, code: bool) {
        let run = Run {
            text: strip_control_and_bidi(text, false),
            strong: self.strong > 0,
            emphasis: self.emphasis > 0,
            strike: self.strike > 0,
            code,
        };
        let same = |last: &Run| {
            (last.strong, last.emphasis, last.strike, last.code)
                == (run.strong, run.emphasis, run.strike, run.code)
        };
        match &mut self.link {
            Some((_, runs)) => match runs.last_mut() {
                Some(last) if same(last) => last.text.push_str(&run.text),
                _ => runs.push(run),
            },
            None => match self.done.last_mut() {
                Some(Inline::Text(last)) if same(last) => last.text.push_str(&run.text),
                _ => self.done.push(Inline::Text(run)),
            },
        }
    }

    fn flush_into(&mut self, blocks: &mut Vec<Block>) {
        let content = std::mem::take(&mut self.done);
        if !content.is_empty() {
            blocks.push(Block::Paragraph { content });
        }
    }
}

/// The notice this build carries for this system, hidden or not: `None` when
/// it has none or [`ENABLED_ENV`] turns notices off.
fn current() -> Result<Option<Notice>, String> {
    if std::env::var(ENABLED_ENV).is_ok_and(|v| turned_off(&v)) {
        return Ok(None);
    }
    #[cfg(feature = "e2e")]
    if let Ok(path) = std::env::var(TEST_NOTICE_ENV)
        && !path.is_empty()
    {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read the startup notice at {path}: {e}"))?;
        return for_system(&text, std::env::consts::OS);
    }
    for_system(EMBEDDED, std::env::consts::OS)
}

fn turned_off(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "off"
    )
}

fn for_system(file: &str, os: &str) -> Result<Option<Notice>, String> {
    Ok(parse(file)?.filter(|notice| notice.is_for(os)))
}

/// Where the record of hidden notices lives: [`STATE_FILE_NAME`] in the
/// config directory, or the file [`STATE_ENV`] names.
pub fn state_path() -> PathBuf {
    match std::env::var(STATE_ENV) {
        Ok(path) if !path.is_empty() => PathBuf::from(path),
        _ => crate::config::config_dir().join(STATE_FILE_NAME),
    }
}

/// The record of hidden notices.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Fingerprints, the newest last.
    hidden: Vec<String>,
}

/// The record at `path`; a missing, corrupt or unreadable one hides nothing.
fn read_state(path: &std::path::Path) -> State {
    read_capped(path, MAX_STATE_BYTES)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Whether the record at `path` says the user hid `notice`.
pub fn is_hidden_at(path: &std::path::Path, notice: &Notice) -> bool {
    read_state(path).hidden.contains(&notice.fingerprint)
}

/// Record at `path` that the user hid the notice with this fingerprint, in
/// both clients. The error says why it could not be saved.
pub fn hide_at(path: &std::path::Path, fingerprint: &str) -> Result<(), String> {
    const WHAT: &str = "startup notice state";
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create the {WHAT} directory: {e}"))?;
    }
    let _lock = crate::config::lock_reminder_state(path, STATE_FILE_NAME, WHAT, LOCK_WAIT)?;
    let mut state = read_state(path);
    state.hidden.retain(|hidden| hidden != fingerprint);
    state.hidden.push(fingerprint.to_string());
    let excess = state.hidden.len().saturating_sub(MAX_HIDDEN);
    state.hidden.drain(..excess);
    let text = serde_json::to_string_pretty(&state)
        .map_err(|e| format!("Failed to serialize the {WHAT}: {e}"))?;
    write_state(path, WHAT, &text)
}

/// The notice to show at this start, if any. The error is only possible for a
/// notice file the parser refuses, which the unit tests keep out of a release.
pub fn due() -> Result<Option<Notice>, String> {
    let path = state_path();
    Ok(current()?.filter(|notice| !is_hidden_at(&path, notice)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(file: &str) -> Notice {
        parse(file).expect("parses").expect("has text")
    }

    fn plain(text: &str) -> Inline {
        Inline::Text(Run {
            text: text.into(),
            ..Run::default()
        })
    }

    /// The gate for whoever writes a notice: the file this build embeds must
    /// parse, because a client cannot show one that does not.
    #[test]
    fn the_embedded_notice_parses() {
        if let Err(e) = parse(EMBEDDED) {
            panic!("startup-notice.md: {e}");
        }
    }

    #[test]
    fn a_file_with_no_text_is_no_notice() {
        for file in [
            "",
            " \n\n",
            "\u{feff}",
            "platforms: windows\n",
            "platforms: linux",
        ] {
            assert_eq!(parse(file), Ok(None), "{file:?}");
        }
    }

    #[test]
    fn the_platforms_line_limits_the_systems() {
        let everywhere = notice("Hello.");
        let some = notice("platforms: Windows, macos\r\n\r\nHello.\r\n");
        for os in PLATFORMS {
            assert!(everywhere.is_for(os), "{os}");
            assert_eq!(some.is_for(os), os != "linux", "{os}");
        }
        assert_eq!(for_system("platforms: windows\nHi.", "linux"), Ok(None));
        assert!(
            for_system("platforms: windows\nHi.", "windows")
                .unwrap()
                .is_some()
        );
        for bad in [
            "platforms: win\nHi.",
            "platforms:\nHi.",
            "platforms: linux,\nHi.",
        ] {
            assert!(parse(bad).unwrap_err().contains("platforms"), "{bad:?}");
        }
    }

    #[test]
    fn the_fingerprint_follows_the_text_only() {
        let base = notice("One.\nTwo.");
        for same in [
            "One.\r\nTwo.\r\n",
            "\n\nOne.\nTwo.\n\n",
            "platforms: windows\n\nOne.\nTwo.",
        ] {
            assert_eq!(notice(same).fingerprint, base.fingerprint, "{same:?}");
        }
        assert_ne!(notice("One.\nToo.").fingerprint, base.fingerprint);
        assert_eq!(base.fingerprint.len(), 64);
    }

    #[test]
    fn markdown_becomes_blocks_both_clients_draw() {
        let file = "# Title\n\nSoft\nwrap **bold** and `code`.  \nNext.\n\n\
                    1. one\n2. two [a *link*](https://example.com/x)\n   - nested\n\n\
                    > quoted\n\n```sh\na\n\n\tb\n```\n\n---\n\n<https://example.com/auto>";
        let bold = Inline::Text(Run {
            text: "bold".into(),
            strong: true,
            ..Run::default()
        });
        let code = Inline::Text(Run {
            text: "code".into(),
            code: true,
            ..Run::default()
        });
        let run = |text: &str, emphasis| Run {
            text: text.into(),
            emphasis,
            ..Run::default()
        };
        let paragraph = |content| Block::Paragraph { content };
        assert_eq!(
            notice(file).blocks,
            vec![
                Block::Heading {
                    level: 1,
                    content: vec![plain("Title")]
                },
                paragraph(vec![
                    plain("Soft wrap "),
                    bold,
                    plain(" and "),
                    code,
                    plain("."),
                    Inline::Break,
                    plain("Next."),
                ]),
                Block::List {
                    start: Some(1),
                    items: vec![
                        vec![paragraph(vec![plain("one")])],
                        vec![
                            paragraph(vec![
                                plain("two "),
                                Inline::Link {
                                    href: "https://example.com/x".into(),
                                    content: vec![run("a ", false), run("link", true)],
                                },
                            ]),
                            Block::List {
                                start: None,
                                items: vec![vec![paragraph(vec![plain("nested")])]],
                            },
                        ],
                    ],
                },
                Block::Quote {
                    blocks: vec![paragraph(vec![plain("quoted")])]
                },
                Block::Code {
                    text: "a\n\n    b".into()
                },
                Block::Rule,
                paragraph(vec![Inline::Link {
                    href: "https://example.com/auto".into(),
                    content: vec![run("https://example.com/auto", false)],
                }]),
            ]
        );
    }

    #[test]
    fn what_a_client_cannot_show_is_refused() {
        for (file, says) in [
            ("<b>hi</b>", "HTML"),
            ("text <br> text", "HTML"),
            ("<!-- a comment -->", "HTML"),
            ("![alt](https://example.com/a.png)", "image"),
            ("| a |\n| - |\n| b |", "table"),
            ("[x](http://example.com)", "https"),
            ("[x](docs/windows.md)", "https"),
            ("- [x](javascript:alert)", "https"),
        ] {
            let error = parse(file).expect_err(file);
            assert!(error.contains(says), "{file:?}: {error}");
        }
    }

    #[test]
    fn hiding_holds_for_that_text_and_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join(STATE_FILE_NAME);
        let (one, two) = (notice("One."), notice("Two."));
        assert!(!is_hidden_at(&path, &one));
        hide_at(&path, &one.fingerprint).unwrap();
        assert!(is_hidden_at(&path, &one));
        assert!(!is_hidden_at(&path, &two), "a changed notice shows again");
        hide_at(&path, &two.fingerprint).unwrap();
        assert!(is_hidden_at(&path, &one) && is_hidden_at(&path, &two));

        for n in 0..MAX_HIDDEN {
            hide_at(&path, &notice(&format!("Filler {n}.")).fingerprint).unwrap();
        }
        let last = notice(&format!("Filler {}.", MAX_HIDDEN - 1));
        assert!(is_hidden_at(&path, &last), "a full record is still read");
        assert!(!is_hidden_at(&path, &one), "the oldest is dropped");
    }

    #[test]
    fn a_broken_record_hides_nothing_and_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let one = notice("One.");
        for broken in ["", "{", r#"{"hidden": 3}"#] {
            std::fs::write(&path, broken).unwrap();
            assert!(!is_hidden_at(&path, &one), "{broken:?}");
            hide_at(&path, &one.fingerprint).unwrap();
            assert!(is_hidden_at(&path, &one), "{broken:?}");
        }
        assert!(hide_at(dir.path(), &one.fingerprint).is_err());
    }

    #[test]
    fn the_switch_reads_the_usual_words() {
        for off in ["0", "false", "OFF", " off "] {
            assert!(turned_off(off), "{off:?}");
        }
        for on in ["", "1", "true", "on"] {
            assert!(!turned_off(on), "{on:?}");
        }
    }
}

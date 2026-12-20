//! The What's new entries file, `whats-new.toml` (PRD #2905): its format and
//! its one parser.
//!
//! The file lists, per release, the few user-facing changes worth telling a
//! user about after an upgrade: new or changed features and removals, one line
//! each, each naming the docs page that explains it. It is written at release
//! time by the releasing agent from the changelog fragments and approved by
//! the maintainer (`.claude/skills/tag-release`).
//!
//! Two crates compile this file: the `dot_agent_deck` library (as
//! `whats_new::entries`) and `build.rs` (by `#[path]`, the way
//! `src/published_docs.rs` is shared), which parses the file at build time so
//! a file that does not parse, or names a page that is not published, fails
//! the build rather than shipping a binary whose list is silently empty. That
//! is why it depends on nothing but `std`, `toml` and `semver`, the build
//! script's dependencies. (The unit tests at the bottom compile only under
//! `cfg(test)`, which `build.rs` never is.)
//!
//! Parsing is strict, for the reason `published_docs` gives: an unknown key, a
//! missing field, a multi-line or over-long line, a version out of order or a
//! duplicate version is an error.

use std::fmt;

/// Where the file lives, relative to the repository root.
pub const ENTRIES_PATH: &str = "whats-new.toml";

/// The version a release section carries before its version is known.
pub const UNRELEASED: &str = "unreleased";

/// The longest an entry's text or its `instead` line may be, in characters.
/// The list is meant to be read at a glance; the docs page carries the rest.
pub const MAX_LINE_CHARS: usize = 160;

/// What an entry announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// A new feature.
    New,
    /// A feature that works differently now.
    Changed,
    /// A feature that is gone. The list shows a release's removals first, in
    /// their own section.
    Removed,
}

impl EntryKind {
    /// The spelling in the file (and in `dot-agent-deck whats-new --json`).
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::New => "new",
            EntryKind::Changed => "changed",
            EntryKind::Removed => "removed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "new" => Some(EntryKind::New),
            "changed" => Some(EntryKind::Changed),
            "removed" => Some(EntryKind::Removed),
            _ => None,
        }
    }
}

/// One item of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: EntryKind,
    /// One line saying what changed for the user.
    pub text: String,
    /// The docs page that explains it: a slug from `docs/published.toml`,
    /// the topic `dot-agent-deck docs <page>` prints.
    pub page: String,
    /// For a removal, what to use instead, when there is something.
    pub instead: Option<String>,
}

impl Entry {
    /// Whether clients set this entry apart as a removal.
    pub fn is_removal(&self) -> bool {
        self.kind == EntryKind::Removed
    }
}

/// Which release a section of the file describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseVersion {
    /// Written before the release's version is known. Its entries belong to
    /// whichever version is running; the release step gives the section its
    /// version.
    Unreleased,
    /// A released version (SemVer, no leading `v`, no build metadata).
    Released(semver::Version),
}

/// One release's entries, in the order the file lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: ReleaseVersion,
    pub entries: Vec<Entry>,
}

/// The whole file: its releases, newest first, an `unreleased` section (at
/// most one) leading.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntriesFile {
    pub releases: Vec<Release>,
}

/// Why the file was rejected. The message names the offending section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntriesError(pub String);

impl fmt::Display for EntriesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{ENTRIES_PATH}: {}", self.0)
    }
}

impl std::error::Error for EntriesError {}

fn err(message: impl Into<String>) -> EntriesError {
    EntriesError(message.into())
}

/// Parse the file's text. Does not check that the pages exist; that is
/// [`check_pages`], which needs the published-docs manifest.
pub fn parse(text: &str) -> Result<EntriesFile, EntriesError> {
    let table: toml::Table = text
        .parse()
        .map_err(|e| err(format!("not valid TOML: {e}")))?;
    for key in table.keys() {
        if key != "release" {
            return Err(err(format!(
                "unknown top-level key `{key}` (only `[[release]]` sections are allowed)"
            )));
        }
    }
    let sections = match table.get("release") {
        Some(toml::Value::Array(sections)) => sections.as_slice(),
        Some(_) => {
            return Err(err("`release` must be an array of tables (`[[release]]`)"));
        }
        None => &[],
    };

    let mut releases: Vec<Release> = Vec::with_capacity(sections.len());
    for (index, section) in sections.iter().enumerate() {
        let number = index + 1;
        let toml::Value::Table(section) = section else {
            return Err(err(format!("release #{number} is not a table")));
        };
        for key in section.keys() {
            if !matches!(key.as_str(), "version" | "entry") {
                return Err(err(format!(
                    "release #{number}: unknown key `{key}` (allowed: version, entry)"
                )));
            }
        }
        let version = match section.get("version") {
            Some(toml::Value::String(v)) => {
                parse_version(v).map_err(|why| err(format!("release #{number}: {why}")))?
            }
            Some(_) => {
                return Err(err(format!(
                    "release #{number}: `version` must be a string"
                )));
            }
            None => return Err(err(format!("release #{number}: missing `version`"))),
        };
        let label = match &version {
            ReleaseVersion::Unreleased => UNRELEASED.to_string(),
            ReleaseVersion::Released(v) => v.to_string(),
        };
        check_order(&releases, &version, &label)?;

        let items = match section.get("entry") {
            Some(toml::Value::Array(items)) => items.as_slice(),
            Some(_) => {
                return Err(err(format!(
                    "release {label}: `entry` must be an array of tables (`[[release.entry]]`)"
                )));
            }
            None => &[],
        };
        if items.is_empty() {
            return Err(err(format!(
                "release {label} has no `[[release.entry]]`: leave a release with nothing to say out of the file"
            )));
        }
        let mut entries = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let where_ = format!("release {label}, entry #{}", index + 1);
            entries.push(parse_entry(item, &where_)?);
        }
        releases.push(Release { version, entries });
    }
    Ok(EntriesFile { releases })
}

/// Check that every entry's page is one of `published_slugs` (the slugs of
/// `docs/published.toml`), so `dot-agent-deck docs <page>` prints it.
pub fn check_pages<'a>(
    file: &EntriesFile,
    published_slugs: impl IntoIterator<Item = &'a str> + Clone,
) -> Result<(), EntriesError> {
    for release in &file.releases {
        for entry in &release.entries {
            if !published_slugs.clone().into_iter().any(|s| s == entry.page) {
                let label = match &release.version {
                    ReleaseVersion::Unreleased => UNRELEASED.to_string(),
                    ReleaseVersion::Released(v) => v.to_string(),
                };
                return Err(err(format!(
                    "release {label}: page `{}` is not a published page (a slug from docs/published.toml, e.g. `desktop/settings`)",
                    entry.page
                )));
            }
        }
    }
    Ok(())
}

fn parse_version(text: &str) -> Result<ReleaseVersion, String> {
    if text == UNRELEASED {
        return Ok(ReleaseVersion::Unreleased);
    }
    if text.starts_with('v') {
        return Err(format!(
            "version `{text}` has a leading `v`; write it as the flake pin does, e.g. `0.53.0`"
        ));
    }
    let version = semver::Version::parse(text).map_err(|e| {
        format!("version `{text}` is neither `{UNRELEASED}` nor a SemVer version: {e}")
    })?;
    if !version.build.is_empty() {
        return Err(format!("version `{text}` carries build metadata (`+…`)"));
    }
    Ok(ReleaseVersion::Released(version))
}

/// `unreleased` comes first and at most once; released versions follow,
/// strictly newest first.
fn check_order(
    earlier: &[Release],
    version: &ReleaseVersion,
    label: &str,
) -> Result<(), EntriesError> {
    match version {
        ReleaseVersion::Unreleased => {
            if !earlier.is_empty() {
                return Err(err(format!(
                    "the `{UNRELEASED}` section must be the first `[[release]]` (and appear once)"
                )));
            }
        }
        ReleaseVersion::Released(version) => {
            if let Some(Release {
                version: ReleaseVersion::Released(previous),
                ..
            }) = earlier.last()
                && previous.cmp_precedence(version) != std::cmp::Ordering::Greater
            {
                return Err(err(format!(
                    "release {label} follows {previous}: list releases newest first, each version once"
                )));
            }
        }
    }
    Ok(())
}

fn parse_entry(item: &toml::Value, where_: &str) -> Result<Entry, EntriesError> {
    let toml::Value::Table(item) = item else {
        return Err(err(format!("{where_} is not a table")));
    };
    for key in item.keys() {
        if !matches!(key.as_str(), "kind" | "text" | "page" | "instead") {
            return Err(err(format!(
                "{where_}: unknown key `{key}` (allowed: kind, text, page, instead)"
            )));
        }
    }
    let field = |name: &str| -> Result<Option<String>, EntriesError> {
        match item.get(name) {
            Some(toml::Value::String(s)) => {
                check_line(s).map_err(|why| err(format!("{where_}: `{name}` {why}")))?;
                Ok(Some(s.clone()))
            }
            Some(_) => Err(err(format!("{where_}: `{name}` must be a string"))),
            None => Ok(None),
        }
    };
    let required = |name: &str| -> Result<String, EntriesError> {
        field(name)?.ok_or_else(|| err(format!("{where_}: missing `{name}`")))
    };
    let kind_text = required("kind")?;
    let kind = EntryKind::parse(&kind_text).ok_or_else(|| {
        err(format!(
            "{where_}: kind `{kind_text}` is not one of new, changed, removed"
        ))
    })?;
    let text = required("text")?;
    let page = required("page")?;
    if page.ends_with(".md") || page.starts_with('/') || page.contains('#') {
        return Err(err(format!(
            "{where_}: page `{page}` must be a docs slug, without `.md`, a leading `/` or a `#section`"
        )));
    }
    let instead = field("instead")?;
    if instead.is_some() && kind != EntryKind::Removed {
        return Err(err(format!(
            "{where_}: `instead` is only for a `removed` entry"
        )));
    }
    Ok(Entry {
        kind,
        text,
        page,
        instead,
    })
}

/// A line of the list: non-empty, one line, no control characters, no
/// format or invisible characters ([`is_format_or_invisible`]), no surrounding
/// whitespace, at most [`MAX_LINE_CHARS`] characters.
fn check_line(value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err("is empty".to_string());
    }
    if value.chars().any(char::is_control) {
        return Err("must be a single line with no control characters".to_string());
    }
    if let Some(c) = value.chars().find(|&c| is_format_or_invisible(c)) {
        return Err(format!(
            "contains U+{:04X}, a format or invisible character a reviewer could miss (many emoji \
             carry one: leave the emoji out); write plain visible text",
            u32::from(c)
        ));
    }
    if value.trim() != value {
        return Err("has leading or trailing whitespace".to_string());
    }
    let chars = value.chars().count();
    if chars > MAX_LINE_CHARS {
        return Err(format!(
            "is {chars} characters; keep it to one short line (at most {MAX_LINE_CHARS})"
        ));
    }
    Ok(())
}

/// Whether `c` could hide, split or reorder what a reviewer reads in an entry:
///
/// - a format character (general category Cf): bidi overrides and marks,
///   zero-width spaces and joiners, the byte-order mark, tag characters and
///   the rest of the category;
/// - a character Unicode says to draw as nothing
///   (`Default_Ignorable_Code_Point`): variation selectors, the combining
///   grapheme joiner, the Hangul fillers and the ranges reserved for more of
///   them;
/// - the line and paragraph separators, U+2028 and U+2029.
///
/// The two Unicode sets are as of version 15.1, written out here because this
/// file depends on nothing a build script lacks. Spaces, and letters that look
/// like other letters, are not in it.
fn is_format_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> semver::Version {
        semver::Version::parse(text).unwrap()
    }

    const GOOD: &str = r#"
[[release]]
version = "unreleased"

[[release.entry]]
kind = "removed"
text = "Something is removed from the desktop app."
page = "desktop/settings"
instead = "Type into the pane."

[[release]]
version = "0.53.0"

[[release.entry]]
kind = "new"
text = "A new thing."
page = "orchestration"

[[release.entry]]
kind = "changed"
text = "A changed thing."
page = "orchestration"

[[release]]
version = "0.52.5"

[[release.entry]]
kind = "new"
text = "An older thing."
page = "orchestration"
"#;

    #[test]
    fn a_well_formed_file_parses_in_file_order() {
        let file = parse(GOOD).unwrap();
        assert_eq!(file.releases.len(), 3);
        assert_eq!(file.releases[0].version, ReleaseVersion::Unreleased);
        assert_eq!(
            file.releases[1].version,
            ReleaseVersion::Released(v("0.53.0"))
        );
        let removal = &file.releases[0].entries[0];
        assert!(removal.is_removal());
        assert_eq!(removal.instead.as_deref(), Some("Type into the pane."));
        assert_eq!(file.releases[1].entries[1].kind, EntryKind::Changed);
    }

    #[test]
    fn an_empty_file_is_an_empty_list() {
        assert_eq!(parse("").unwrap(), EntriesFile::default());
    }

    fn rejects(text: &str, needle: &str) {
        let error = parse(text).expect_err("should be rejected").to_string();
        assert!(error.contains(needle), "{error:?} lacks {needle:?}");
    }

    #[test]
    fn versions_must_be_semver_newest_first_and_unreleased_leads() {
        let entry = "[[release.entry]]\nkind = \"new\"\ntext = \"x\"\npage = \"p\"\n";
        rejects(
            &format!("[[release]]\nversion = \"v0.1.0\"\n{entry}"),
            "leading `v`",
        );
        rejects(
            &format!("[[release]]\nversion = \"soon\"\n{entry}"),
            "neither `unreleased` nor a SemVer",
        );
        rejects(
            &format!("[[release]]\nversion = \"0.1.0+b1\"\n{entry}"),
            "build metadata",
        );
        rejects(
            &format!(
                "[[release]]\nversion = \"0.1.0\"\n{entry}[[release]]\nversion = \"0.2.0\"\n{entry}"
            ),
            "newest first",
        );
        rejects(
            &format!(
                "[[release]]\nversion = \"0.1.0\"\n{entry}[[release]]\nversion = \"0.1.0\"\n{entry}"
            ),
            "newest first",
        );
        rejects(
            &format!(
                "[[release]]\nversion = \"0.1.0\"\n{entry}[[release]]\nversion = \"unreleased\"\n{entry}"
            ),
            "must be the first",
        );
        rejects(
            "[[release]]\nversion = \"0.1.0\"\n",
            "has no `[[release.entry]]`",
        );
    }

    #[test]
    fn entries_are_one_short_line_of_a_known_kind() {
        let head = "[[release]]\nversion = \"0.1.0\"\n[[release.entry]]\n";
        rejects(
            &format!("{head}kind = \"fixed\"\ntext = \"x\"\npage = \"p\"\n"),
            "not one of new, changed, removed",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"a\\nb\"\npage = \"p\"\n"),
            "single line",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \" x\"\npage = \"p\"\n"),
            "leading or trailing whitespace",
        );
        rejects(
            &format!(
                "{head}kind = \"new\"\ntext = \"{}\"\npage = \"p\"\n",
                "x".repeat(161)
            ),
            "at most 160",
        );
        rejects(
            &format!("{head}kind = \"new\"\npage = \"p\"\n"),
            "missing `text`",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"x\"\npage = \"p.md\"\n"),
            "docs slug",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"x\"\npage = \"p\"\ninstead = \"y\"\n"),
            "only for a `removed` entry",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"x\"\npage = \"p\"\nextra = 1\n"),
            "unknown key `extra`",
        );
    }

    /// Scenario: an entry whose text, `instead` or page carries a bidi
    /// override (U+202E), a zero-width space (U+200B), a word joiner or a
    /// byte-order mark is refused with the character named, so a build cannot
    /// ship text that reads differently from what a reviewer approved; plain
    /// non-ASCII text such as an accent or a dash still parses.
    #[test]
    fn whats_new_entries_003_format_characters_are_refused() {
        let head = "[[release]]\nversion = \"0.1.0\"\n[[release.entry]]\n";
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"safe \\u202Eeulav\"\npage = \"p\"\n"),
            "U+202E",
        );
        // An emoji's author sees nothing invisible, so the error names emoji.
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"a \\u2764\\uFE0F b\"\npage = \"p\"\n"),
            "U+FE0F, a format or invisible character a reviewer could miss (many emoji carry one: \
             leave the emoji out)",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"zero\\u200Bwidth\"\npage = \"p\"\n"),
            "U+200B",
        );
        rejects(
            &format!(
                "{head}kind = \"removed\"\ntext = \"x\"\npage = \"p\"\ninstead = \"y\\u2060z\"\n"
            ),
            "`instead` contains U+2060, a format or invisible character",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"x\"\npage = \"p\\uFEFF\"\n"),
            "`page` contains U+FEFF, a format or invisible character",
        );
        rejects(
            &format!("{head}kind = \"new\"\ntext = \"tag\\U000E0041\"\npage = \"p\"\n"),
            "U+E0041",
        );
        // The separators, and the characters drawn as nothing that are not in
        // the format category: each range's ends.
        for c in "\u{2028}\u{2029}\u{034F}\u{115F}\u{1160}\u{17B4}\u{17B5}\u{180B}\
                  \u{180D}\u{180F}\u{2065}\u{3164}\u{FE00}\u{FE0F}\u{FFA0}\
                  \u{FFF0}\u{E0000}\u{E0100}\u{E01EF}\u{E0FFF}"
            .chars()
        {
            let code = format!("{:04X}", u32::from(c));
            rejects(
                &format!("{head}kind = \"new\"\ntext = \"a\\U{code:0>8}b\"\npage = \"p\"\n"),
                &format!("`text` contains U+{code}, a format or invisible character"),
            );
        }
        let plain = parse(&format!(
            "{head}kind = \"new\"\ntext = \"Café — naïve résumé.\"\npage = \"p\"\n"
        ))
        .expect("visible non-ASCII text parses");
        assert_eq!(plain.releases[0].entries[0].text, "Café — naïve résumé.");
    }

    #[test]
    fn pages_must_be_published_slugs() {
        let file = parse(GOOD).unwrap();
        assert!(check_pages(&file, ["desktop/settings", "orchestration"]).is_ok());
        let error = check_pages(&file, ["orchestration"])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("`desktop/settings` is not a published page"),
            "{error}"
        );
    }
}

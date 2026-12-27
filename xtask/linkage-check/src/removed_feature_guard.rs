//! Rule 21 (PRD #2875): voice control was removed from DOT Deck, and this rule
//! fails when a change brings a voice reference back.
//!
//! ## What it is for
//!
//! The removal touched the desktop app, the daemon, the docs, the skills and
//! this crate. A long-running branch cut before it, merged after it, can carry
//! voice code that applies cleanly — no conflict, no compile error, because the
//! files it adds are new. Nothing else would notice. This rule reads every file
//! git tracks and reports each line, and each file name, that names voice.
//!
//! ## How a reference is matched
//!
//! As a WORD, not a substring, so `invoice` is not a hit. A line is cut into
//! segments: first on everything that is not an ASCII letter or digit (so `_`,
//! `-`, `.` and `/` separate), then on case and digit boundaries, so
//! `VOICE_ACTIONS`, `no_voice`, `voiceActions`, `VoiceState`, `TTSEngine` and
//! `text-to-speech` each yield a listed word. A segment matches when it equals
//! one of [`WORDS`] ignoring case.
//!
//! `WORDS` is the PRD's list (`voice`, `speech`, `tts`, with the plural
//! `voices`) plus `microphone` and `dictation`, which only voice ever used here:
//! a microphone instruction survived the removal in a maintainer doc that no
//! PRD word was on. `transcription` and `transcribe` are left out, because the
//! repository uses them in their ordinary sense ("a fuller transcription of
//! SemVer", "screen fixtures transcribe the spike").
//!
//! ## The allowlist
//!
//! [`ALLOWLIST_PATH`] lists what may still name voice: the changelog's history,
//! the release note of the removal, the migration note users need to delete the
//! leftover keychain keys, redirects for the deleted pages, uses that are not
//! about the feature at all, and — temporarily — the daemon side PR 2 removes.
//! Each entry is `path` (a repo-relative path, where `*` matches within one
//! path component and `**` across them), a non-empty `reason`, and optionally
//! `contains`, which narrows the entry to the voice words lying inside that
//! text where it appears on a line (or in the file name). A hit is one
//! occurrence of a listed word, so an entry for one sentence of a file lets
//! no new voice code into the rest of it, nor a second voice word onto the
//! sentence's own line. A hit several entries cover is credited to the
//! most specific of them only, and an entry credited with no hit is a failure
//! too, so the list only shrinks and a broad entry cannot stay alive on hits
//! narrower entries already allow.
//!
//! The exception is `consumed_by_release = true`, accepted only on a literal
//! `changelog.d/<name>.md` path. A release deletes that fragment
//! (`scripts/assemble-changelog.sh`) and commits the deletion to `main`, its
//! text moving into the allowlisted `CHANGELOG.md`; once the fragment is no
//! longer tracked, its entry is not reported stale. While it is tracked, the
//! entry is checked like any other.
//!
//! ## What it does not see
//!
//! A file git does not track, so an untracked file passes until it is added —
//! CI's checkout tracks everything a pull request carries. Content inside a
//! file with a NUL byte (an image, a binary fixture), though its NAME is still
//! checked. A symlink's own content, which is its target's, read under the
//! target's path. And the feature under another name: this is a tripwire for
//! the words, not a proof that the feature is gone.

use std::path::Path;

/// The rule's `name` in `RULES`. It and [`SUMMARY`] live here rather than in
/// `main.rs` so the registration carries no listed word: this file is the
/// guard's own, and the allowlist names it whole.
pub const NAME: &str = "voice-stays-removed";

/// The rule's `summary` in `RULES`.
pub const SUMMARY: &str = "No tracked file names voice control again, in its content or its file \
     name, matched as a word (`invoice` is not a hit; `VOICE_ACTIONS`, `voiceState` and \
     `text-to-speech` are), unless an entry in \
     `xtask/linkage-check/removed-feature-allowlist.toml` covers it with a reason; an entry \
     credited with no hit (each hit goes to its most specific entry) fails too, so the list only \
     shrinks (PRD #2875), except a `consumed_by_release` fragment entry once a release has \
     deleted its fragment. Content of a file with a NUL \
     byte, and untracked files, are not read. See `removed_feature_guard`.";

/// Where the allowlist lives, repo-relative.
pub const ALLOWLIST_PATH: &str = "xtask/linkage-check/removed-feature-allowlist.toml";

/// The words a segment is compared against, lowercase. See the module docs for
/// why these and not others.
const WORDS: &[&str] = &[
    "voice",
    "voices",
    "speech",
    "tts",
    "microphone",
    "microphones",
    "dictation",
];

/// The longest excerpt of a line a finding quotes, in characters.
const EXCERPT_CHARS: usize = 120;

/// One voice reference: one occurrence of a listed word on a line of a file,
/// or (`line == 0`) in the file's name. A line naming voice twice is two hits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub line: usize,
    pub word: String,
    /// The whole line (or file name) the occurrence is on.
    pub text: String,
    /// The occurrence's byte span in `text`.
    pub start: usize,
    pub end: usize,
}

/// One allowlist entry, parsed.
#[derive(Debug)]
pub struct Entry {
    /// 1-based position in the file, for messages.
    pub index: usize,
    pub path: String,
    pattern: regex::Regex,
    pub contains: Option<String>,
    pub reason: String,
    /// The entry names a `changelog.d/` fragment that a release consumes:
    /// `scripts/assemble-changelog.sh` deletes it and `release.yml` commits
    /// the deletion to `main`, moving its text into `CHANGELOG.md`. Once the
    /// fragment is no longer tracked, the entry is not reported stale; while
    /// it is tracked, the entry is checked like any other.
    pub consumed_by_release: bool,
}

impl Entry {
    /// Whether this entry allows `hit`: its path matches, and, for an entry
    /// with `contains`, the occurrence lies inside one of the places that text
    /// appears on the line, so a new voice word added beside an allowed
    /// sentence is not covered by it.
    fn covers(&self, hit: &Hit) -> bool {
        self.pattern.is_match(&hit.path)
            && self
                .contains
                .as_deref()
                .is_none_or(|needle| spans_occurrence(&hit.text, needle, hit.start, hit.end))
    }

    /// How narrowly this entry names what it allows, for crediting a hit that
    /// several entries cover: an entry with `contains` before one without, then
    /// the longer literal path prefix (the text before the first `*` or `?`),
    /// then the longer `contains`. Ties go to the entry listed first.
    fn specificity(&self) -> (bool, usize, usize) {
        let literal = self.path.find(['*', '?']).unwrap_or(self.path.len());
        (
            self.contains.is_some(),
            literal,
            self.contains.as_deref().map_or(0, str::len),
        )
    }

    fn describe(&self) -> String {
        match &self.contains {
            Some(needle) => format!(
                "entry {} (path = {:?}, contains = {:?})",
                self.index, self.path, needle
            ),
            None => format!("entry {} (path = {:?})", self.index, self.path),
        }
    }
}

/// Whether some place `needle` appears in `text` (overlapping places
/// included) holds the byte span `start..end`.
fn spans_occurrence(text: &str, needle: &str, start: usize, end: usize) -> bool {
    text.char_indices()
        .any(|(at, _)| at <= start && end <= at + needle.len() && text[at..].starts_with(needle))
}

/// The ASCII-alphanumeric runs of `text`, each cut further at a lowercase →
/// uppercase step, a letter ↔ digit step, and before the last capital of a
/// capital run that a lowercase letter follows (`TTSEngine` → `TTS`, `Engine`).
fn segments(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .flat_map(split_case)
}

/// Every listed word in `text`, lowercase, with its byte span in `text`.
fn listed_words(text: &str) -> Vec<(usize, usize, &'static str)> {
    segments(text)
        .filter_map(|segment| {
            let word = WORDS
                .iter()
                .copied()
                .find(|word| segment.eq_ignore_ascii_case(word))?;
            // `segments` yields subslices of `text`, so the offset is exact.
            let start = segment.as_ptr() as usize - text.as_ptr() as usize;
            Some((start, start + segment.len(), word))
        })
        .collect()
}

fn split_case(token: &str) -> Vec<&str> {
    let bytes = token.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..bytes.len() {
        let (prev, cur) = (bytes[i - 1], bytes[i]);
        let lower_to_upper = prev.is_ascii_lowercase() && cur.is_ascii_uppercase();
        let letter_digit = prev.is_ascii_alphabetic() != cur.is_ascii_alphabetic();
        let acronym_end = prev.is_ascii_uppercase()
            && cur.is_ascii_uppercase()
            && bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase);
        if lower_to_upper || letter_digit || acronym_end {
            parts.push(&token[start..i]);
            start = i;
        }
    }
    parts.push(&token[start..]);
    parts
}

/// The first listed word in `text`, lowercase, if any.
#[cfg(test)]
fn listed_word(text: &str) -> Option<&'static str> {
    listed_words(text).first().map(|&(_, _, word)| word)
}

/// The hits in one file: each listed word in its name, then each in every
/// line of `content` when the file was read as text (`None` for a binary or
/// unread file), one hit per occurrence.
pub fn hits_in_file(path: &str, content: Option<&str>) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut push = |line: usize, text: &str| {
        for (start, end, word) in listed_words(text) {
            hits.push(Hit {
                path: path.to_string(),
                line,
                word: word.to_string(),
                text: text.to_string(),
                start,
                end,
            });
        }
    };
    push(0, path);
    if let Some(content) = content {
        for (index, line) in content.lines().enumerate() {
            push(index + 1, line);
        }
    }
    hits
}

/// `path` as an anchored regex: `**` matches anything, `*` anything but `/`,
/// `?` one character but `/`, everything else itself.
fn glob(path: &str) -> Result<regex::Regex, String> {
    let mut out = String::from("^");
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                out.push_str(".*");
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            other => out.push_str(&regex::escape(&other.to_string())),
        }
    }
    out.push('$');
    regex::Regex::new(&out).map_err(|e| format!("path {path:?} is not a usable pattern: {e}"))
}

/// Parse the allowlist. Every problem is a finding, so a malformed entry fails
/// the rule rather than quietly allowing or refusing nothing.
pub fn parse_allowlist(text: &str) -> Result<Vec<Entry>, Vec<String>> {
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| vec![format!("{ALLOWLIST_PATH} is not valid TOML: {e}")])?;
    let mut problems = Vec::new();
    for (key, _) in doc.iter() {
        if key != "allow" {
            problems.push(format!(
                "{ALLOWLIST_PATH}: unknown top-level key {key:?}; entries are `[[allow]]` tables"
            ));
        }
    }
    let mut entries = Vec::new();
    let tables = match doc.get("allow") {
        None => {
            return if problems.is_empty() {
                Ok(entries)
            } else {
                Err(problems)
            };
        }
        Some(item) => match item.as_array_of_tables() {
            Some(tables) => tables,
            None => {
                problems.push(format!(
                    "{ALLOWLIST_PATH}: `allow` must be an array of tables (`[[allow]]`)"
                ));
                return Err(problems);
            }
        },
    };
    for (i, table) in tables.iter().enumerate() {
        let index = i + 1;
        let string = |key: &str| -> Result<Option<String>, String> {
            match table.get(key) {
                None => Ok(None),
                Some(item) => item.as_str().map(|s| Some(s.to_string())).ok_or_else(|| {
                    format!("{ALLOWLIST_PATH}: entry {index}: `{key}` must be a string")
                }),
            }
        };
        for (key, _) in table.iter() {
            if !matches!(key, "path" | "reason" | "contains" | "consumed_by_release") {
                problems.push(format!(
                    "{ALLOWLIST_PATH}: entry {index}: unknown key {key:?} (allowed: path, reason, \
                     contains, consumed_by_release)"
                ));
            }
        }
        let (path, reason, contains) = match (string("path"), string("reason"), string("contains"))
        {
            (Ok(p), Ok(r), Ok(c)) => (p, r, c),
            (p, r, c) => {
                problems.extend([p.err(), r.err(), c.err()].into_iter().flatten());
                continue;
            }
        };
        let Some(path) = path.filter(|p| !p.trim().is_empty()) else {
            problems.push(format!(
                "{ALLOWLIST_PATH}: entry {index} has no `path`; name the file it allows"
            ));
            continue;
        };
        let Some(reason) = reason.filter(|r| !r.trim().is_empty()) else {
            problems.push(format!(
                "{ALLOWLIST_PATH}: entry {index} (path = {path:?}) has no `reason`; every entry \
                 says why that file may still name voice (PRD #2875)"
            ));
            continue;
        };
        let consumed_by_release = match table.get("consumed_by_release") {
            None => false,
            Some(item) => match item.as_bool() {
                Some(flag) => flag,
                None => {
                    problems.push(format!(
                        "{ALLOWLIST_PATH}: entry {index} (path = {path:?}): \
                         `consumed_by_release` must be true or false"
                    ));
                    continue;
                }
            },
        };
        if consumed_by_release && !is_release_fragment(&path) {
            problems.push(format!(
                "{ALLOWLIST_PATH}: entry {index} (path = {path:?}): `consumed_by_release` is only \
                 for one changelog fragment, a literal `changelog.d/<name>.md` path with no `*` \
                 or `?`: a release deletes those and nothing else"
            ));
            continue;
        }
        if contains.as_deref().is_some_and(|c| c.is_empty()) {
            problems.push(format!(
                "{ALLOWLIST_PATH}: entry {index} (path = {path:?}) has an empty `contains`; omit \
                 it to allow the whole file"
            ));
            continue;
        }
        match glob(&path) {
            Ok(pattern) => entries.push(Entry {
                index,
                path,
                pattern,
                contains,
                reason,
                consumed_by_release,
            }),
            Err(e) => problems.push(format!("{ALLOWLIST_PATH}: entry {index}: {e}")),
        }
    }
    if problems.is_empty() {
        Ok(entries)
    } else {
        Err(problems)
    }
}

/// Whether `path` names one changelog fragment, the only kind of file a
/// release deletes (`scripts/assemble-changelog.sh`): a literal
/// `changelog.d/<name>.md`, with no glob character and no subdirectory.
fn is_release_fragment(path: &str) -> bool {
    path.strip_prefix("changelog.d/").is_some_and(|name| {
        name.ends_with(".md") && name.len() > ".md".len() && !name.contains(['/', '*', '?'])
    })
}

/// At most [`EXCERPT_CHARS`] characters of `text`, trimmed.
fn excerpt(text: &str) -> String {
    let trimmed = text.trim();
    match trimmed.char_indices().nth(EXCERPT_CHARS) {
        Some((cut, _)) => format!("{}…", &trimmed[..cut]),
        None => trimmed.to_string(),
    }
}

/// The findings for `hits` against `entries`: every hit no entry covers, then
/// every entry credited with no hit. A hit several entries cover is credited
/// to the most specific of them only ([`Entry::specificity`]). `tracked` is
/// every tracked path; an entry marked `consumed_by_release` whose path is not
/// among them is not stale, since a release deleted its fragment.
pub fn check(hits: &[Hit], entries: &[Entry], tracked: &[String]) -> Vec<String> {
    let mut used = vec![false; entries.len()];
    let mut out = Vec::new();
    for hit in hits {
        // Only the most specific covering entry is credited with the hit, so a
        // broad entry that only overlaps narrower ones covers nothing of its
        // own and is reported stale.
        let best = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.covers(hit))
            .max_by(|(ia, a), (ib, b)| a.specificity().cmp(&b.specificity()).then(ib.cmp(ia)));
        if let Some((i, _)) = best {
            used[i] = true;
            continue;
        }
        let place = if hit.line == 0 {
            format!("{} (its file name)", hit.path)
        } else {
            format!("{}:{}", hit.path, hit.line)
        };
        out.push(format!(
            "{place}: `{}` names voice control, which PRD #2875 removed — remove the voice code, \
             or, if this is not voice control or is history that has to stay, add an entry with \
             a `reason` to {ALLOWLIST_PATH}: {}",
            hit.word,
            excerpt(&hit.text)
        ));
    }
    for (entry, used) in entries.iter().zip(used) {
        let consumed = entry.consumed_by_release && !tracked.contains(&entry.path);
        if !used && !consumed {
            out.push(format!(
                "{ALLOWLIST_PATH}: {} covers no voice reference any more — delete it, so the \
                 list only shrinks (PRD #2875); its reason was: {}",
                entry.describe(),
                entry.reason
            ));
        }
    }
    out
}

/// Read each of `paths` under `root` and collect its hits. A missing file (in
/// the index, gone from the work tree) is skipped; a symlink is checked by name
/// only; a file with a NUL byte is binary and checked by name only.
pub fn scan(root: &Path, paths: &[String]) -> (Vec<Hit>, Vec<String>) {
    let mut hits = Vec::new();
    let mut problems = Vec::new();
    for path in paths {
        let full = crate::paths::join_repo_relative(root, path);
        let content = match std::fs::symlink_metadata(&full) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                problems.push(format!(
                    "{path}: cannot stat it ({e}), so it was not checked"
                ));
                None
            }
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => None,
            Ok(_) => match std::fs::read(&full) {
                Ok(bytes) if bytes.contains(&0) => None,
                Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
                Err(e) => {
                    problems.push(format!(
                        "{path}: cannot read it ({e}), so it was not checked"
                    ));
                    None
                }
            },
        };
        hits.extend(hits_in_file(path, content.as_deref()));
    }
    (hits, problems)
}

pub fn run(root: &Path) -> Vec<String> {
    let listed = match crate::affected_checks::git(root, &["ls-files", "-z"]) {
        Ok(bytes) => crate::affected_checks::parse_nul_list(&bytes),
        Err(e) => {
            return vec![format!(
                "cannot list the tracked files ({e}), so no file was checked for voice references"
            )];
        }
    };
    if listed.is_empty() {
        return vec![
            "`git ls-files` listed no file, so no file was checked for voice references".into(),
        ];
    }
    let allowlist_text =
        match std::fs::read_to_string(crate::paths::join_repo_relative(root, ALLOWLIST_PATH)) {
            Ok(text) => text,
            Err(e) => return vec![format!("cannot read {ALLOWLIST_PATH}: {e}")],
        };
    let entries = match parse_allowlist(&allowlist_text) {
        Ok(entries) => entries,
        Err(problems) => return problems,
    };
    let (hits, mut out) = scan(root, &listed);
    out.extend(check(&hits, &entries, &listed));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(text: &str) -> Vec<Entry> {
        parse_allowlist(text).expect("the test allowlist parses")
    }

    #[test]
    fn identifiers_are_cut_into_words() {
        for text in [
            "VOICE_ACTIONS",
            "no_voice",
            "voiceActions",
            "VoiceState",
            "desktop_voice_start",
            "text-to-speech",
            "TTS",
            "TTSEngine",
            "useVoice2",
            "a <Voice> tag",
            "voices",
            "microphone capture",
            "push-to-talk dictation",
            "docs/desktop/voice.md",
        ] {
            assert!(listed_word(text).is_some(), "{text:?} should match");
        }
    }

    #[test]
    fn invoice_and_other_containing_words_do_not_match() {
        for text in [
            "invoice",
            "Invoice",
            "invoices",
            "INVOICE_TOTAL",
            "invoiceId",
            "voiceover",
            "speechless",
            "settings",
            "attest",
            "transcription",
        ] {
            assert_eq!(listed_word(text), None, "{text:?} should not match");
        }
    }

    #[test]
    fn a_new_voice_reference_fails_and_names_its_line() {
        let hits = hits_in_file(
            "src/new.rs",
            Some("fn ok() {}\nlet v = VoiceState::new();\n"),
        );
        let out = check(&hits, &[], &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].starts_with("src/new.rs:2: `voice`"), "{out:?}");
        assert!(out[0].contains(ALLOWLIST_PATH), "{out:?}");
        assert!(out[0].contains("PRD #2875"), "{out:?}");
    }

    #[test]
    fn a_voice_file_name_fails_even_with_clean_content() {
        let out = check(
            &hits_in_file("desktop/src/VoicePanel.tsx", Some("x\n")),
            &[],
            &[],
        );
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("(its file name)"), "{out:?}");
    }

    #[test]
    fn invoice_code_passes_with_an_empty_allowlist() {
        let hits = hits_in_file(
            "src/billing.rs",
            Some("struct Invoice;\nlet invoices = 3;\n"),
        );
        assert!(hits.is_empty(), "{hits:?}");
        assert!(check(&hits, &[], &[]).is_empty());
    }

    #[test]
    fn an_allowlisted_reference_passes() {
        let entries = allow(
            r#"
[[allow]]
path = "CHANGELOG.md"
reason = "release history"
"#,
        );
        let hits = hits_in_file("CHANGELOG.md", Some("## Voice\nVoice typing.\n"));
        assert_eq!(hits.len(), 2);
        assert!(check(&hits, &entries, &[]).is_empty());
    }

    #[test]
    fn contains_narrows_an_entry_to_its_lines() {
        let entries = allow(
            r#"
[[allow]]
path = "src/state.rs"
contains = "in a different voice"
reason = "grammatical voice"
"#,
        );
        let hits = hits_in_file(
            "src/state.rs",
            Some("/// written in a different voice\nlet voice_panel = 1;\n"),
        );
        let out = check(&hits, &entries, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].starts_with("src/state.rs:2:"), "{out:?}");
    }

    /// Qodo on PR #2891: a `contains` entry covers the voice words inside its
    /// text, not every voice word on a line that holds it.
    #[test]
    fn a_new_voice_word_beside_an_allowed_phrase_fails() {
        let entries = allow(
            r#"
[[allow]]
path = "docs/a.md"
contains = "Voice control is gone"
reason = "migration note"
"#,
        );
        let allowed = hits_in_file("docs/a.md", Some("Voice control is gone.\n"));
        assert_eq!(allowed.len(), 1, "{allowed:?}");
        assert!(check(&allowed, &entries, &[]).is_empty());

        let added = hits_in_file(
            "docs/a.md",
            Some("Voice control is gone. Use the microphone button instead.\n"),
        );
        assert_eq!(added.len(), 2, "one hit per occurrence: {added:?}");
        let out = check(&added, &entries, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].starts_with("docs/a.md:1:"), "{out:?}");
        assert!(out[0].contains("`microphone`"), "{out:?}");

        // The same word a second time on the line, outside the phrase, fails too.
        let twice = hits_in_file("docs/a.md", Some("Voice control is gone; voice is not.\n"));
        let out = check(&twice, &entries, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("`voice`"), "{out:?}");
    }

    #[test]
    fn hits_carry_each_occurrences_span() {
        let hits = hits_in_file("src/voice.rs", Some("let tts = speechRate;\n"));
        let spans: Vec<_> = hits
            .iter()
            .map(|hit| (hit.line, &hit.text[hit.start..hit.end]))
            .collect();
        assert_eq!(spans, [(0, "voice"), (1, "tts"), (1, "speech")]);
    }

    #[test]
    fn globs_match_within_and_across_components() {
        let entries = allow(
            r#"
[[allow]]
path = "src/**"
reason = "removed in PR 2 (#2875)"

[[allow]]
path = "tests/e2e_*.rs"
reason = "removed in PR 2 (#2875)"
"#,
        );
        let mut hits = hits_in_file("src/a/b/c.rs", Some("voice\n"));
        hits.extend(hits_in_file("tests/e2e_x.rs", Some("voice\n")));
        assert!(check(&hits, &entries, &[]).is_empty());
        // `*` stops at `/`, so the nested file is uncovered (and the entry,
        // covering nothing, is stale).
        let nested = hits_in_file("tests/sub/e2e_x.rs", Some("voice\n"));
        let out = check(&nested, &entries[1..], &[]);
        assert!(
            out.iter().any(|f| f.starts_with("tests/sub/e2e_x.rs:1:")),
            "{out:?}"
        );
    }

    #[test]
    fn a_broad_entry_over_a_narrower_one_is_stale_when_only_the_narrow_hits_remain() {
        let entries = allow(
            r#"
[[allow]]
path = "src/**"
reason = "removed in PR 2 (#2875)"

[[allow]]
path = "src/state.rs"
reason = "removed in PR 2 (#2875)"

[[allow]]
path = "src/state.rs"
contains = "in a different voice"
reason = "grammatical voice"
"#,
        );
        // Only the permanent sentence is left: the whole-file entry and the
        // blanket glob both cover it, but the `contains` entry is credited.
        let hits = hits_in_file("src/state.rs", Some("/// written in a different voice\n"));
        let out = check(&hits, &entries, &[]);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(
            out.iter()
                .any(|f| f.contains("entry 1 (path = \"src/**\")")),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|f| f.contains("entry 2 (path = \"src/state.rs\")")),
            "{out:?}"
        );

        // A hit only the whole-file entry and the glob cover goes to the file
        // entry, whose literal path is longer; the glob stays stale.
        let hits = hits_in_file(
            "src/state.rs",
            Some("/// written in a different voice\nlet voice_panel = 1;\n"),
        );
        let out = check(&hits, &entries, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("entry 1 (path = \"src/**\")"), "{out:?}");
    }

    #[test]
    fn a_stale_entry_fails() {
        let entries = allow(
            r#"
[[allow]]
path = "docs/gone.md"
reason = "was the voice page"
"#,
        );
        let out = check(&[], &entries, &[]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("covers no voice reference"), "{out:?}");
        assert!(out[0].contains("docs/gone.md"), "{out:?}");
    }

    /// Greptile on PR #2891: a release deletes the processed fragments and
    /// commits that to `main`, so an entry for one must not turn stale there.
    #[test]
    fn a_fragment_entry_a_release_consumed_is_not_stale_once_the_fragment_is_gone() {
        let entries = allow(
            r#"
[[allow]]
path = "changelog.d/2875.misc.md"
reason = "the removal's release note"
consumed_by_release = true
"#,
        );
        assert!(entries[0].consumed_by_release);
        let fragment = "changelog.d/2875.misc.md".to_string();
        let other = "CHANGELOG.md".to_string();

        // After the release: the fragment is no longer tracked, so its entry
        // covering nothing is not a finding.
        let after = check(&[], &entries, std::slice::from_ref(&other));
        assert!(after.is_empty(), "{after:?}");

        // Before it: the fragment is tracked, and an entry crediting no hit in
        // it is stale like any other, so the opt-in hides no forgotten entry.
        let before = check(&[], &entries, &[fragment.clone(), other]);
        assert_eq!(before.len(), 1, "{before:?}");
        assert!(
            before[0].contains("covers no voice reference"),
            "{before:?}"
        );

        // And while it is tracked with its hit, the entry covers it.
        let hits = hits_in_file(&fragment, Some("Voice control is removed.\n"));
        assert!(check(&hits, &entries, &[fragment]).is_empty());
    }

    #[test]
    fn consumed_by_release_is_refused_off_a_literal_fragment_path() {
        for path in [
            "changelog.d/*.md",
            "changelog.d/**",
            "changelog.d/sub/2875.misc.md",
            "changelog.d/.md",
            "docs/gone.md",
            "CHANGELOG.md",
        ] {
            let text =
                format!("[[allow]]\npath = {path:?}\nreason = \"x\"\nconsumed_by_release = true\n");
            let problems = parse_allowlist(&text).expect_err(&text);
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains("`consumed_by_release` is only")),
                "{path:?}: {problems:?}"
            );
        }
        let text = "[[allow]]\npath = \"changelog.d/1.misc.md\"\nreason = \"x\"\nconsumed_by_release = \"yes\"\n";
        let problems = parse_allowlist(text).expect_err(text);
        assert!(
            problems.iter().any(|p| p.contains("must be true or false")),
            "{problems:?}"
        );
        // Without the key an entry is not consumed.
        let entries = allow("[[allow]]\npath = \"changelog.d/1.misc.md\"\nreason = \"x\"\n");
        assert!(!entries[0].consumed_by_release);
    }

    #[test]
    fn an_entry_without_a_reason_fails() {
        for body in [
            "path = \"a.md\"",
            "path = \"a.md\"\nreason = \"\"",
            "path = \"a.md\"\nreason = \"   \"",
        ] {
            let problems = parse_allowlist(&format!("[[allow]]\n{body}\n"))
                .expect_err("an entry with no reason is refused");
            assert!(
                problems.iter().any(|p| p.contains("has no `reason`")),
                "{body:?}: {problems:?}"
            );
        }
    }

    #[test]
    fn malformed_entries_are_findings() {
        for (text, needle) in [
            ("[[allow]]\nreason = \"x\"\n", "has no `path`"),
            (
                "[[allow]]\npath = \"a\"\nreason = \"x\"\nreasons = \"y\"\n",
                "unknown key",
            ),
            (
                "[[allow]]\npath = \"a\"\nreason = \"x\"\ncontains = \"\"\n",
                "empty `contains`",
            ),
            ("[[allow]]\npath = 3\nreason = \"x\"\n", "must be a string"),
            ("allow = 1\n", "array of tables"),
            ("other = 1\n", "unknown top-level key"),
            ("[[allow]\n", "not valid TOML"),
        ] {
            let problems = parse_allowlist(text).expect_err(text);
            assert!(
                problems.iter().any(|p| p.contains(needle)),
                "{text:?}: {problems:?}"
            );
        }
    }

    #[test]
    fn scan_reads_text_skips_binary_content_and_missing_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.md"), "speech\n").expect("write");
        std::fs::write(dir.path().join("img.png"), b"\0voice").expect("write");
        std::fs::write(dir.path().join("voice.png"), b"\0x").expect("write");
        let paths: Vec<String> = ["a.md", "img.png", "voice.png", "gone.md"]
            .map(String::from)
            .to_vec();
        let (hits, problems) = scan(dir.path(), &paths);
        assert!(problems.is_empty(), "{problems:?}");
        let places: Vec<(&str, usize)> = hits.iter().map(|h| (h.path.as_str(), h.line)).collect();
        assert_eq!(places, [("a.md", 1), ("voice.png", 0)]);
    }

    #[cfg(unix)]
    #[test]
    fn scan_does_not_read_through_a_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("target.md"), "voice\n").expect("write");
        std::os::unix::fs::symlink("target.md", dir.path().join("link.md")).expect("symlink");
        let (hits, _) = scan(dir.path(), &["link.md".to_string()]);
        assert!(hits.is_empty(), "{hits:?}");
    }

    fn repo_root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("xtask/linkage-check sits two levels below the workspace root")
    }

    /// The live checkout, which is what the rule is for: no tracked file names
    /// voice outside the allowlist, and no allowlist entry is stale. This runs
    /// `git ls-files` on the real checkout, because the tracked set IS the
    /// rule's input (`docs/develop/fast-tier-tests.md` records why that earns the
    /// fast tier).
    #[test]
    fn the_checkout_is_clean() {
        let found = run(repo_root());
        assert!(
            found.is_empty(),
            "rule 21 fails on this checkout:\n{}",
            found.join("\n")
        );
    }

    /// …and that it is clean is not because it read nothing: the checkout's
    /// own changelog names voice, so the scan must find hits there.
    #[test]
    fn the_checkout_scan_is_not_vacuous() {
        let listed = crate::affected_checks::parse_nul_list(
            &crate::affected_checks::git(repo_root(), &["ls-files", "-z"]).expect("git ls-files"),
        );
        assert!(
            listed.len() > 1000,
            "only {} tracked files listed",
            listed.len()
        );
        let (hits, problems) = scan(repo_root(), &listed);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            hits.iter().any(|h| h.path == "CHANGELOG.md"),
            "the scan found no hit in CHANGELOG.md, so it is not reading files"
        );
    }

    /// The committed allowlist parses, so a malformed edit to it is red in the
    /// fast tier rather than first at `cargo xtask linkage-check`.
    #[test]
    fn the_real_allowlist_parses() {
        let root = repo_root();
        let text = std::fs::read_to_string(crate::paths::join_repo_relative(root, ALLOWLIST_PATH))
            .expect("the allowlist is committed");
        let entries = parse_allowlist(&text).unwrap_or_else(|p| panic!("{p:?}"));
        assert!(!entries.is_empty());
    }
}

//! Sanitizers for producer-supplied text that ends up rendered into the live
//! terminal.
//!
//! Several strings on this project's wire are written by a peer we do not
//! control — hook events arrive on a socket any agent on the deck can post to,
//! and `list_agents` records are echoed by a daemon that may be older or
//! malformed. Every one of those strings is eventually drawn into a ratatui
//! cell or written to the pre-alt-screen terminal, so a raw ESC, a NUL or a
//! Unicode bidi override in one of them can repaint, reorder or hide text the
//! user is relying on to make a decision.
//!
//! Two policies live here, and which one is right depends on where the value
//! lands. [`strip_control_and_bidi`] **strips**, because its values land in
//! width-constrained regions (a dashboard card title gets whatever columns the
//! status badge leaves it) and `\x1b` expanding to four visible characters
//! would spend that budget on the attacker's behalf.
//! [`escape_control_and_bidi`] **escapes**, because a diagnostic line wants to
//! *show* that the producer sent something peculiar rather than quietly hide
//! it, and has a whole scrollback line to spend saying so — see
//! `keybindings::sanitize_for_terminal`, which does the same for a warning
//! printed once to stderr, and `remote_doctor::render`, which routes every
//! producer-controlled field of its report through the escaping form (PRD
//! #345 audit). Pick stripping for a value that has to stay readable inside a
//! fixed box, escaping for one whose whole purpose is to be inspected.
//!
//! This is now the single implementation of the control+bidi filter.
//! [`crate::build_version_handshake`] carried a byte-identical copy until issue
//! #670 and delegates here instead. [`crate::daemon_client`] uses
//! [`on_one_line`], which drops control characters but NOT bidi — that is
//! a different seam (the `list_agents` wire boundary, on records the daemon has
//! already validated) with its own audit, and folding it in here is deliberately
//! not part of #670. Reach for this module rather than writing a third copy: it
//! is the divergence between those two that let the bidi half be present on one
//! untrusted path and absent on another.
//!
//! Issue #833 brought ONE field of that seam here — `AgentRecord.display_name`,
//! which had no filter at all rather than the control-only one. It now goes
//! through [`sanitize_display_name`], because it is the card title
//! `ui::render_card_grid` prefers and the daemon-side gate that was supposed to
//! keep it clean admitted bidi. The live-snapshot strings beside it —
//! `last_user_prompt`, `first_prompts`, `active_tool` — still use
//! `daemon_client`'s control-only filter, so that seam is now MIXED rather than
//! uniformly control-only, and `cwd` on the same record has neither (see
//! `daemon_client::sanitize_record_tab_membership`'s doc for that residual).
//! Their live counterparts arriving on the hook socket are the ones this module
//! covers: `tool_name` / `tool_detail` through [`sanitize_tool_text`], and the
//! hook's `display_name` metadata through [`sanitize_display_name`].
//! `user_prompt` at that ingest is scrubbed on neither route and is not part of
//! #833.

use crate::agent_pty::DISPLAY_NAME_MAX_LEN;
use crate::submitted_prompt::truncate_on_char_boundary;

/// Returns `true` for Unicode bidirectional formatting / override codepoints.
///
/// [`char::is_control`] does **not** catch these — they are general category
/// `Cf`, not `Cc` — but a terminal honours them, so a `U+202E`
/// (RIGHT-TO-LEFT OVERRIDE) planted in an untrusted string visually reverses
/// the characters after it. That is enough to make a name read as something it
/// is not, or to swallow the text that follows it on the same line.
pub fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}'   // LRE, RLE, PDF, LRO, RLO
            | '\u{2066}'..='\u{2069}' // LRI, RLI, FSI, PDI
            | '\u{200E}'              // LRM
            | '\u{200F}'              // RLM
            | '\u{061C}'              // ALM
    )
}

/// Drop every character from `s` that could perturb or spoof the terminal it is
/// rendered into:
///
/// - C0 control bytes (`< 0x20`) and `0x7F` (DEL),
/// - C1 controls (`0x80..=0x9F`, including U+0085 NEL) — both covered by
///   [`char::is_control`],
/// - the bidi formatting / override codepoints [`is_bidi_format_char`] names.
///
/// `keep_newlines` retains `\n` for callers whose own output is multi-line and
/// whose line structure is theirs rather than the producer's. Pass `false` for
/// any value that has to stay on one line — an embedded newline in a card title
/// or a prompt name is an extra line the producer did not get to ask for.
pub fn strip_control_and_bidi(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .filter(|&c| {
            if keep_newlines && c == '\n' {
                return true;
            }
            !(c.is_control() || is_bidi_format_char(c))
        })
        .collect()
}

/// Text of several lines as one line for display (issue #3116): each line
/// break or tab, with the white space around it, becomes one space, so the
/// words on both sides stay apart. Every other control character is dropped,
/// and a text of one line keeps its own spacing. Bidi characters are kept;
/// [`one_safe_line`] strips them too.
pub fn on_one_line(text: &str) -> String {
    start_on_one_line(text, usize::MAX)
}

/// The start of [`on_one_line`], for a caller that cuts it to `max` bytes:
/// all of it where it is no longer than that, and else more than `max` bytes
/// of it, so the caller still sees that there is something to cut.
pub fn start_on_one_line(text: &str, max: usize) -> String {
    fold_lines(text, |_| true, max)
}

/// [`on_one_line`] without bidi characters: for a sentence or a command from
/// elsewhere that is shown on one line. They go first, so a line of nothing
/// else leaves no space behind.
pub fn one_safe_line(text: &str) -> String {
    fold_lines(text, |c| !is_bidi_format_char(c), usize::MAX)
}

/// [`one_safe_line`] cut to `max` bytes, the `…` cut marker included.
fn one_safe_line_within(text: &str, max: usize) -> String {
    let start = fold_lines(text, |c| !is_bidi_format_char(c), max);
    clamp_including_marker(&start, max)
}

/// [`on_one_line`] with the characters `keep` refuses dropped too, ended early
/// once it is longer than `max` bytes. It goes into one buffer: a text from
/// elsewhere can have a line for every other byte.
fn fold_lines(text: &str, keep: impl Fn(char) -> bool, max: usize) -> String {
    let is_break = |c| {
        matches!(
            c,
            '\n' | '\r' | '\t' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let has_breaks = text.contains(is_break);
    let mut out = String::new();
    // Whether the line now read has shown nothing yet. A text of one line
    // keeps its spacing, so there this stays false.
    let mut line_start = has_breaks;
    for c in text.chars() {
        if is_break(c) {
            out.truncate(out.trim_end().len());
            line_start = true;
        } else if !c.is_control() && keep(c) && !(line_start && c.is_whitespace()) {
            if line_start && !out.is_empty() {
                out.push(' ');
            }
            line_start = false;
            out.push(c);
            // White space at the end may still go, so it does not count.
            if out.len() > max && !c.is_whitespace() {
                return out;
            }
        }
    }
    if has_breaks {
        out.truncate(out.trim_end().len());
    }
    out
}

/// Escape, rather than drop, every character [`strip_control_and_bidi`] would
/// remove: C0/C1 controls (ESC, NUL, CR, LF, DEL and friends) become their
/// `\n` / `\u{1b}` source form, and the bidi formatting / override
/// codepoints become `\u{202e}`-style escapes. Everything else — accents,
/// CJK, emoji, punctuation — passes through byte for byte.
///
/// Use this on producer-controlled text written to a **diagnostic**, where the
/// reader is trying to work out what a peer actually sent. Silently stripping
/// there would hide the very evidence the line exists to carry, and the
/// diagnostic's own conclusions are what an attacker wants to repaint: PRD
/// #345's `remote doctor` quotes ssh's stderr, the remote's registry entry and
/// the listen specs `ssh -G` resolved, every one of which a hostile remote or
/// a planted `~/.ssh/config` can fill with CSI/OSC sequences that clear the
/// screen, retitle the terminal or forge a hyperlink.
///
/// The result contains no control characters, so applying this twice is a
/// no-op on the second pass — callers may escape at the boundary where the
/// value enters an error type *and* again at the render seam without producing
/// `\\u{1b}`.
pub fn escape_control_and_bidi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else if is_bidi_format_char(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Sanitize a producer-supplied display name into something safe to store and
/// render, or `None` when nothing usable survives.
///
/// Strips control and bidi characters, trims surrounding whitespace, then
/// clamps to [`DISPLAY_NAME_MAX_LEN`] bytes on a character boundary via
/// [`clamp_including_marker`] — which builds on the same truncator
/// `ui::render_session_card` already applies to the equally producer-controlled
/// `session_id`, so a clamped name is marked with the same trailing `…` the
/// user sees on a shortened id. `None` means "no usable name": the caller
/// should leave whatever name it already had in place rather than store an
/// empty title.
///
/// The byte ceiling is deliberately the daemon's own
/// [`DISPLAY_NAME_MAX_LEN`], so a name that reaches a card through the hook
/// socket cannot be longer than one that reaches it through
/// `agent_pty::is_valid_display_name` on the attach socket. That is now true of
/// the WHOLE returned string rather than of its body: the ceiling used to be
/// applied before the `…` was appended, so this could return
/// `DISPLAY_NAME_MAX_LEN + 3` bytes — a name the daemon's gate would refuse if
/// it ever came back the other way (Greptile, PR #902). See
/// [`clamp_including_marker`]. The two differ in
/// what they do about a bad value — the daemon **rejects** the whole name,
/// this **repairs** it — because the daemon is validating a request a user just
/// typed and can retype, while this is scrubbing a field on an event whose
/// other contents we still want to apply.
///
/// Note the clamp counts BYTES, not display columns. That matches every other
/// length bound in this project and is not the render budget: the title's own
/// fit is decided later by `ui::truncate_styled_segments`, which budgets display
/// columns since issue #357. The two bounds are independent — a name well inside
/// this byte ceiling can still be wider than the title region it is drawn into,
/// and the render truncator is what ellipsizes it there.
pub fn sanitize_display_name(raw: &str) -> Option<String> {
    let stripped = strip_control_and_bidi(raw, false);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(clamp_including_marker(trimmed, DISPLAY_NAME_MAX_LEN))
}

/// Clamp `s` so the RESULT — the `…` cut marker included — is at most `max`
/// bytes, snapping back to a character boundary.
///
/// [`truncate_on_char_boundary`] keeps up to `max` bytes and THEN appends the
/// three-byte marker, so its result can be `max + 3`. That is right for its own
/// callers, whose `max` is a render budget: `ui::render_session_card` is fitting
/// a session id into a title, and three bytes of marker are part of what it
/// draws. It is wrong for both callers here, whose `max` is a byte ceiling some
/// OTHER component enforces — [`DISPLAY_NAME_MAX_LEN`] is the length
/// `agent_pty::is_valid_display_name` rejects past, and
/// [`MAX_TOOL_TEXT_BYTES`] is the length `daemon_client` clamps the same two
/// tool strings to on their other route, strictly and with no marker. A
/// sanitizer that emitted `max + 3` would produce a display name the daemon's
/// own gate refuses, which is exactly the round trip `sanitize_display_name`'s
/// doc claims cannot happen (Greptile, PR #902).
///
/// A value already within `max` passes through untouched, marker and all — the
/// reservation is made only when a cut is actually needed, so a name that
/// exactly fills the ceiling is not marked as truncated for the sake of room it
/// does not use.
///
/// Requires `max >= ELLIPSIS_LEN`; below that no output can both mark the cut
/// and fit, and the `debug_assert!` in the body says so rather than returning
/// an over-long marker.
fn clamp_including_marker(s: &str, max: usize) -> String {
    // The postcondition below genuinely does NOT hold for a `max` under
    // `ELLIPSIS_LEN`: the marker alone is three bytes, so there is no output
    // that both marks the cut and fits. `saturating_sub` would quietly return
    // an over-long `"…"` there. Both callers pass a constant far above it
    // (`DISPLAY_NAME_MAX_LEN` is 128, `MAX_TOOL_TEXT_BYTES` is 65536), so this
    // pins the precondition rather than handling it — a future caller with a
    // small budget wants `truncate_on_char_boundary` directly.
    debug_assert!(
        max >= ELLIPSIS_LEN,
        "clamp_including_marker cannot fit its own cut marker in {max} bytes"
    );
    if s.len() <= max {
        return s.to_string();
    }
    truncate_on_char_boundary(s, max.saturating_sub(ELLIPSIS_LEN))
}

/// Byte length of the `…` both clamps here reserve room for.
const ELLIPSIS_LEN: usize = '…'.len_utf8();

/// Byte ceiling applied to a producer-supplied tool name or tool detail at
/// hook ingest ([`sanitize_tool_text`]).
///
/// Deliberately the same 64 KiB `crate::daemon_client` clamps the SAME two
/// strings to when they arrive over the `list_agents` echo instead of over the
/// hook socket, and — since Greptile's review of PR #902 — the same INCLUSIVE
/// of the `…` cut marker, so neither route can return a longer string than the
/// other. The two routes carry one field between them, so a ceiling that
/// differed by route would mean the card's tool line had two different maximum
/// lengths depending on whether the TUI had reconnected — and issue #833 is
/// precisely a defect of one field's two routes disagreeing.
pub const MAX_TOOL_TEXT_BYTES: usize = 65536;

/// Sanitize a producer-supplied tool name or tool detail into something safe to
/// store and render.
///
/// Puts it on one line with [`one_safe_line`], then clamps to [`MAX_TOOL_TEXT_BYTES`]
/// on a character boundary via [`truncate_on_char_boundary`], marking the cut
/// with a trailing `…` exactly as [`sanitize_display_name`] does.
///
/// Unlike [`sanitize_display_name`] this returns a `String` rather than an
/// `Option`, and does NOT trim: an empty result is a meaningful value here (the
/// tool simply reported no detail) where an empty card title is not, and the
/// leading/trailing whitespace of a one-line tool detail is the producer's own
/// formatting of a command line rather than padding around a name.
pub fn sanitize_tool_text(raw: &str) -> String {
    one_safe_line_within(raw, MAX_TOOL_TEXT_BYTES)
}

/// Byte ceiling for one remote-supplied name shown by a daemon upgrade — an
/// agent label, a pane id, a role or orchestration name, a version. Twice the
/// daemon's own [`DISPLAY_NAME_MAX_LEN`], so no name a healthy daemon reports
/// is ever cut.
pub const REMOTE_NAME_MAX_BYTES: usize = 2 * DISPLAY_NAME_MAX_LEN;

/// Byte ceiling for a remote-supplied working directory shown by an upgrade.
pub const REMOTE_PATH_MAX_BYTES: usize = 1024;

/// Byte ceiling for a remote-supplied sentence shown by an upgrade: a refusal
/// message or a failure reason.
pub const REMOTE_MESSAGE_MAX_BYTES: usize = 4096;

/// The DISPLAY copy of one remote-supplied value that has to stay on one line
/// of a terminal (PRD #1487 audit A3): control and bidi characters stripped —
/// a line break becomes a space ([`one_safe_line`]), so the value cannot add
/// lines of its own to a list the user is deciding on — then clamped to `max` bytes, the `…` cut marker
/// included.
///
/// Display only. The restart confirmation a client sends back carries the
/// original values, because the daemon compares identities, not renderings.
pub fn display_line(raw: &str, max: usize) -> String {
    one_safe_line_within(raw, max)
}

/// Zero-width and invisible formatting marks (Unicode Cf outside the bidi set
/// [`is_bidi_format_char`] names): they hide where one word ends and the next
/// begins, or split a marker so it passes a check, without showing anything.
pub fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{206A}'..='\u{206F}' | '\u{FEFF}'
    )
}

/// PRD #1666 hardening L1: a producer-supplied NAME for one line of a human
/// surface — an inbox subject, a pane id, a sender label: controls (newlines
/// included), bidi and invisible marks stripped, at most `max_chars`
/// characters. Not clamped with a marker: a label is cut, not quoted.
pub fn label_line(raw: &str, max_chars: usize) -> String {
    strip_control_and_bidi(raw, false)
        .chars()
        .filter(|c| !is_invisible_format_char(*c))
        .take(max_chars)
        .collect()
}

/// [`display_line`] for a remote-supplied sentence whose own line breaks are
/// legitimate (a failure reason quoting a remote's stderr): newlines are kept,
/// every other control and bidi character is stripped.
pub fn display_message(raw: &str, max: usize) -> String {
    clamp_including_marker(&strip_control_and_bidi(raw, true), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_control_and_bidi_removes_escapes_del_c1_and_overrides() {
        // One string carrying every class at once: ESC, NUL, CR/LF, DEL, a C1
        // control that only `char::is_control` catches, and an RLO.
        let dirty = "ze\x1b[31mta\0-li\u{202e}ve\x7f-\u{0085}77\r\n";
        assert_eq!(strip_control_and_bidi(dirty, false), "ze[31mta-live-77");

        // `keep_newlines` is the ONLY exemption, and it is opt-in.
        assert_eq!(strip_control_and_bidi("a\nb", false), "ab");
        assert_eq!(strip_control_and_bidi("a\n\u{202e}b\x1b", true), "a\nb");

        // Text outside the ASCII range is untouched — names are UTF-8 and
        // legitimately contain accents, CJK and emoji.
        assert_eq!(
            strip_control_and_bidi("café-日本-🎉", false),
            "café-日本-🎉"
        );
    }

    /// PRD #2829: text of several lines shown on one keeps its words apart,
    /// in a tool's detail and in a sentence, and the producer's own spacing
    /// around a single line stays.
    #[test]
    fn text_of_several_lines_keeps_its_words_apart_on_one() {
        let text = "git add .\n\n\tgit commit\u{202e}\r\n";
        assert_eq!(sanitize_tool_text(text), "git add . git commit");
        assert_eq!(display_line(text, 200), "git add . git commit");
        for line_break in [
            "\n", "\r\n", "\t", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let text = format!("first{line_break}second");
            assert_eq!(one_safe_line(&text), "first second", "{line_break:?}");
        }
        assert_eq!(sanitize_tool_text("  ls  "), "  ls  ");
        assert_eq!(sanitize_tool_text("Run:\r\n\u{202e}\u{2028}"), "Run:");
        assert_eq!(
            crate::quota_block::scrub_detail("Limit reached.\nResets at 5pm."),
            "Limit reached. Resets at 5pm."
        );
    }

    /// PRD #2829: where the line breaks are changes only the spaces between
    /// the words.
    #[test]
    fn line_breaks_and_the_blanks_around_them_leave_one_space_between_words() {
        for (text, shown) in [
            ("", ""),
            ("\n\r\n\t\u{2028}", ""),
            (" \n \n ", ""),
            ("one  \n  two", "one two"),
            ("one\r\ntwo\r\n\r\nthree", "one two three"),
            ("\n  one", "one"),
            ("one  \n", "one"),
            ("  one  word  \n\x1b \n", "one  word"),
        ] {
            assert_eq!(on_one_line(text), shown, "{text:?}");
            assert_eq!(one_safe_line(text), shown, "{text:?}");
        }
    }

    /// PRD #2829: a text that is cut reads the same whether the rest of it is
    /// folded first or not, also where blanks that go again fill the limit.
    #[test]
    fn a_cut_line_is_the_start_of_the_whole_line() {
        for text in [
            "a\n".repeat(50),
            "日本\n".repeat(20),
            format!("12345678{}\n", " ".repeat(20)),
            format!("1234567{}\n9", " ".repeat(20)),
            format!("1234567{}8", " ".repeat(20)),
            "12345678".to_string(),
            "1234567\n9".to_string(),
        ] {
            assert_eq!(
                display_line(&text, 8),
                clamp_including_marker(&one_safe_line(&text), 8),
                "{text:?}"
            );
            let (whole, start) = (on_one_line(&text), start_on_one_line(&text, 8));
            assert!(whole.starts_with(&start), "{text:?}: {start:?}");
            assert_eq!(whole.len() > 8, start.len() > 8, "{text:?}: {start:?}");
            assert!(start.len() <= 8 + 30, "{text:?}: {start:?}");
        }
        assert_eq!(start_on_one_line(&"a\n".repeat(50), 8), "a a a a a");
    }

    #[test]
    fn strip_control_and_bidi_covers_every_bidi_codepoint() {
        // Enumerated rather than spot-checked: a range typo in
        // `is_bidi_format_char` would otherwise leave one override live, and one
        // is all a spoof needs.
        for c in ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}']
            .into_iter()
            .chain(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'])
            .chain(['\u{200E}', '\u{200F}', '\u{061C}'])
        {
            assert!(
                is_bidi_format_char(c),
                "U+{:04X} must be recognised",
                c as u32
            );
            let input = format!("a{c}b");
            assert_eq!(
                strip_control_and_bidi(&input, false),
                "ab",
                "U+{:04X} survived the filter",
                c as u32
            );
        }
    }

    #[test]
    fn escape_control_and_bidi_shows_what_was_sent_instead_of_hiding_it() {
        // The same fixture the stripping test uses, so the two policies are
        // directly comparable: every class survives as visible evidence.
        let dirty = "ze\x1b[31mta\0-li\u{202e}ve\x7f-\u{0085}77\r\n";
        let escaped = escape_control_and_bidi(dirty);
        assert_eq!(
            escaped,
            "ze\\u{1b}[31mta\\u{0}-li\\u{202e}ve\\u{7f}-\\u{85}77\\r\\n"
        );
        // Nothing a terminal acts on may survive — that is the whole point.
        assert!(
            !escaped
                .chars()
                .any(|c| c.is_control() || is_bidi_format_char(c)),
            "escaped output still carries a live control/bidi character: {escaped:?}"
        );

        // Ordinary text is untouched, so a report stays readable.
        assert_eq!(escape_control_and_bidi("café-日本-🎉"), "café-日本-🎉");
        assert_eq!(
            escape_control_and_bidi("port 1080 is bound"),
            "port 1080 is bound"
        );
    }

    #[test]
    fn escape_control_and_bidi_is_idempotent() {
        // Callers escape at the error boundary AND again at the render seam;
        // a second pass must not turn `\u{1b}` into `\\u{1b}`.
        for raw in ["\x1b]0;pwn\x07", "a\u{202e}b", "plain", "back\\slash"] {
            let once = escape_control_and_bidi(raw);
            assert_eq!(
                escape_control_and_bidi(&once),
                once,
                "escaping {raw:?} twice changed the result"
            );
        }
    }

    #[test]
    fn sanitize_display_name_scrubs_trims_and_drops_empties() {
        assert_eq!(
            sanitize_display_name("fix-auth-bug"),
            Some("fix-auth-bug".to_string())
        );
        assert_eq!(
            sanitize_display_name("  \x1b]0;pwn\x07 dispatch-670 \n"),
            Some("]0;pwn dispatch-670".to_string())
        );

        // Nothing usable survives → `None`, so the caller keeps the name it had
        // instead of blanking a card title. This is the case the old
        // `.filter(|n| !n.is_empty())` guard covered for the literal empty
        // string only.
        assert_eq!(sanitize_display_name(""), None);
        assert_eq!(sanitize_display_name("   "), None);
        assert_eq!(sanitize_display_name("\x1b\u{202e}\0\x7f"), None);
    }

    #[test]
    fn sanitize_display_name_clamps_on_a_char_boundary() {
        // ASCII: exactly at the ceiling passes through untouched, one over is
        // cut and marked.
        let at_cap = "a".repeat(DISPLAY_NAME_MAX_LEN);
        assert_eq!(sanitize_display_name(&at_cap), Some(at_cap.clone()));
        let over = "a".repeat(DISPLAY_NAME_MAX_LEN + 1);
        let clamped = sanitize_display_name(&over).expect("a long name is repaired, not dropped");
        // The marker is INSIDE the ceiling (Greptile, PR #902): the whole
        // returned string must be something `agent_pty::is_valid_display_name`
        // would still accept, so the body gives up three bytes to it rather
        // than the result running three bytes over.
        assert_eq!(
            clamped,
            format!("{}…", "a".repeat(DISPLAY_NAME_MAX_LEN - '…'.len_utf8()))
        );
        assert!(
            clamped.len() <= DISPLAY_NAME_MAX_LEN,
            "the marker must fit inside the ceiling, got {} bytes",
            clamped.len()
        );

        // Multi-byte: the cut must snap DOWN to a boundary rather than split a
        // character. Swept across widths and offsets because the surviving byte
        // count depends on where the ceiling lands inside the fixture, and a
        // single fixture that happens to align proves nothing.
        for filler in ['α', 'あ', '𝄞', '😀'] {
            for pad in 0..4usize {
                let raw = "x".repeat(pad) + &filler.to_string().repeat(DISPLAY_NAME_MAX_LEN);
                let out = sanitize_display_name(&raw).expect("non-empty input yields a name");
                assert!(
                    out.len() <= DISPLAY_NAME_MAX_LEN,
                    "clamp overshot the ceiling MARKER INCLUDED: {} bytes for \
                     filler {filler:?} pad {pad}",
                    out.len()
                );
                let body = out.strip_suffix('…').expect("an over-long name is marked");
                assert!(
                    body.ends_with(filler),
                    "the cut split a character for filler {filler:?} pad {pad}: {body:?}"
                );
            }
        }
    }

    #[test]
    fn sanitize_tool_text_strips_and_clamps_without_trimming() {
        // Issue #833. Same strip policy as a display name — the tool line is a
        // width-constrained region on the same card — but no trim and no
        // `Option`: an empty detail is a meaningful value where an empty card
        // title is not, and the surrounding whitespace of a command line is
        // the producer's own formatting rather than padding around a name.
        assert_eq!(sanitize_tool_text("Bash"), "Bash");
        assert_eq!(
            sanitize_tool_text("src/\u{202e}gnidaer\u{7f}\r\n rm -rf /"),
            "src/gnidaer rm -rf /"
        );
        assert_eq!(sanitize_tool_text(""), "");
        assert_eq!(sanitize_tool_text("\u{1b}\u{202e}\0\u{7f}"), "");
        // Whitespace is the producer's, and is kept.
        assert_eq!(sanitize_tool_text("  git status  "), "  git status  ");

        // Clamped on a character boundary and marked, like a display name.
        let over = "\u{3bc}".repeat(MAX_TOOL_TEXT_BYTES);
        let out = sanitize_tool_text(&over);
        // Marker inside the ceiling, matching the strict, marker-less clamp
        // `daemon_client` applies to these same two strings on their other
        // route (Greptile, PR #902).
        assert!(
            out.len() <= MAX_TOOL_TEXT_BYTES,
            "clamp overshot the ceiling MARKER INCLUDED: {} bytes",
            out.len()
        );
        let body = out.strip_suffix('…').expect("an over-long value is marked");
        assert!(
            body.len() <= MAX_TOOL_TEXT_BYTES,
            "clamp overshot the ceiling: {} bytes",
            body.len()
        );
        // A value that exactly fills the ceiling is NOT marked: the three bytes
        // are reserved only when a cut is actually needed.
        let at_cap = "a".repeat(MAX_TOOL_TEXT_BYTES);
        assert_eq!(sanitize_tool_text(&at_cap), at_cap);
        assert!(
            body.ends_with('\u{3bc}'),
            "the cut split a character: {body:?}"
        );

        // Stripping happens BEFORE the clamp, so a value padded past the
        // ceiling with control bytes is a real value once scrubbed rather than
        // 64 KiB of padding cut down and then scrubbed to nothing.
        let padded = format!("{}{}", "\u{1b}".repeat(MAX_TOOL_TEXT_BYTES + 10), "Bash");
        assert_eq!(sanitize_tool_text(&padded), "Bash");
    }

    #[test]
    fn sanitize_display_name_clamps_after_stripping_not_before() {
        // A name padded to well over the ceiling with control bytes is a REAL
        // name once scrubbed. Clamping first would cut it to 128 bytes of
        // padding and then scrub that to nothing, losing a name that fits.
        let padded = format!("{}{}", "\x1b".repeat(400), "nightly-sweep");
        assert_eq!(
            sanitize_display_name(&padded),
            Some("nightly-sweep".to_string())
        );
    }
}

//! The bytes a key press is sent to an agent's pane as. The TUI sends them, and
//! `agent_pty`'s tests read them back, so they sit below both.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// PRD #227: the C0 control byte a `Ctrl+<char>` keypress must forward to an
/// embedded pane, or `None` when the character has no control-byte meaning (the
/// caller then forwards the literal character, which is right for `Ctrl+1`,
/// `Ctrl+,`, …).
///
/// This table exists because M2 moves the Ctrl translation out of the *terminal*
/// and into *us*. In legacy mode the terminal collapsed the chord to its control
/// byte before crossterm ever saw it (`Ctrl+[` arrived as `KeyCode::Esc`,
/// `Ctrl+4` as `Char('4') + CONTROL` because crossterm re-derives that from the
/// `0x1c` byte). With `DISAMBIGUATE_ESCAPE_CODES` active the terminal instead
/// reports the *key* plus the modifier (`CSI 91;5u` → `Char('[') + CONTROL`), so
/// producing the byte is now our job. Anything missing here does not merely fail
/// to improve — it REGRESSES from the legacy behavior to a literal character.
/// That is how the `Ctrl+[` bug came back as `Ctrl+3`/`Ctrl+8`: the fix
/// enumerated aliases one at a time.
///
/// So this is written as RULES, not as an alias list:
///
/// * `@ A–Z [ \ ] ^ _` and Space — the ASCII caret rule, `byte = ch & 0x1f`.
///   Space (0x20) masks to 0x00 by the same arithmetic, which is exactly why
///   `Ctrl+Space` and `Ctrl+@` agree on NUL.
/// * `a–z` — the same rule after upcasing, giving 0x01..=0x1a.
/// * `2`–`8` — xterm's digit aliases: NUL, ESC, FS, GS, RS, US, DEL. `4`–`7` are
///   also the *only* form crossterm's legacy parser produces for `0x1c..=0x1f`
///   (`crossterm-0.28.1/src/event/sys/unix/parse.rs:110-113`), so they matter in
///   legacy mode too, not just under M2.
/// * `?` → DEL and `/` → US — xterm's two punctuation aliases that the caret
///   rule cannot produce (`?` masks to 0x1f, `/` to 0x0f).
///
/// Deliberately NOT mapped: `` Ctrl+` ``. Its ASCII value (0x60) is outside
/// xterm's Ctrl-translation range and no supported terminal collapses it to NUL,
/// so there is no legacy byte to preserve — mapping it would invent behavior
/// rather than restore it.
///
/// # The decoder half — RE-VERIFY ON A CROSSTERM UPGRADE
///
/// This table is only correct if crossterm decodes the way it is described
/// above. Two things hold that down:
///
/// 1. `keyevent_ctrl_c0_matches_crossterm_decoder` round-trips every byte below
///    through the REAL decoder — it puts a PTY on fd 0 so crossterm's
///    `pub(crate)` `parse_event` runs on genuine terminal input — and so fails
///    the moment the encoder stops being the decoder's inverse. It needs the
///    process to itself (crossterm 0.28's raw-mode flag and its lazily-built
///    event reader are PROCESS-global), so it runs under `cargo test-fast` /
///    `cargo nextest` and skips under a plain `cargo test`.
/// 2. `Cargo.toml` pins the direct dependency to `=0.28.1`, so the decoder
///    cannot change without a deliberate edit to that line.
///
/// The hand-read decoder tables stay recorded here because they are the *why*
/// behind the rules above, and because (1) proves agreement without explaining
/// it. Read out of `crossterm-0.28.1/src/event/sys/unix/parse.rs`; legacy single
/// bytes, in `parse_event`'s match order (earlier arms shadow later ones):
///
/// * `:35-91` — `0x1b` opens an escape sequence; alone, with no further input
///   pending, it is `KeyCode::Esc`.
/// * `:92-94` — `0x0d` is `Enter`.
/// * `:95-101` — `0x0a` is `Enter` ONLY when raw mode is OFF (upstream issue
///   #371). In raw mode — which is the only mode the deck forwards keys in — it
///   falls through to the arm below and arrives as `Char('j') + CONTROL`.
/// * `:102` — `0x09` is `Tab`, with NO `CONTROL` modifier.
/// * `:103-105` — `0x7f` is `Backspace`, with NO `CONTROL` modifier.
/// * `:106-109` — `0x01..=0x1a` is `Char(b - 0x01 + b'a') + CONTROL`.
/// * `:110-113` — `0x1c..=0x1f` is `Char(b - 0x1c + b'4') + CONTROL`. There is
///   no other legacy form for these four, which is why `4`–`7` are aliases.
/// * `:114-117` — `0x00` is `Char(' ') + CONTROL`.
///
/// CSI-u (`parse_csi_u_encoded_key_code`, `:497`): the codepoint becomes
/// `KeyCode::Char` verbatim (`:540-566`, with the same `Esc` / `Enter` / `Tab` /
/// `Backspace` special cases as the legacy path), and the `;<n>` parameter goes
/// through `parse_modifiers` (`:303`), which is `n.saturating_sub(1)` read as a
/// bitmask — 1 SHIFT, 2 ALT, 4 CONTROL. So `CSI 91;5u` is `Char('[') + CONTROL`:
/// under M2 every alias above arrives as its literal character plus `CONTROL`,
/// which is the whole reason this function has to exist.
///
/// `keyevent_ctrl_c0_controls` and
/// `ctrl_c0_byte_maps_exactly_the_documented_alias_set` pin the ENCODER against
/// that reading, exhaustively over all 128 ASCII characters, with no PTY needed;
/// `keyevent_ctrl_c0_matches_crossterm_decoder` pins the reading itself against
/// the shipped decoder. What none of them can do is keep the LINE REFERENCES
/// above accurate: relaxing the `=0.28.1` pin in `Cargo.toml` means re-checking
/// every one of them by hand, even when the round-trip test stays green.
pub fn ctrl_c0_byte(c: char) -> Option<u8> {
    match c {
        // `a`–`z` / `A`–`Z` → 0x01..=0x1a via the caret rule on the upcased char.
        'a'..='z' | 'A'..='Z' => Some(c.to_ascii_uppercase() as u8 & 0x1f),
        // The caret rule proper: `@`→NUL, `[`→ESC, `\`→FS, `]`→GS, `^`→RS,
        // `_`→US, and Space→NUL.
        '@' | '[' | '\\' | ']' | '^' | '_' | ' ' => Some(c as u8 & 0x1f),
        // xterm's digit aliases. `3`..`7` are contiguous with ESC..US.
        '2' => Some(0x00),
        '3'..='7' => Some(c as u8 - b'3' + 0x1b),
        '8' | '?' => Some(0x7f),
        '/' => Some(0x1f),
        _ => None,
    }
}

/// Issue #1422: the platform line-editing chords, as the bytes the desktop
/// app's agent terminal sends for them (`desktop/src/lib/terminalKeys.ts`), so
/// the same shortcut does the same thing in an agent whichever client it was
/// typed into. Each is readline's binding for the edit, and every supported
/// agent was measured to act on it (`docs/develop/desktop-gui-terminal-keys.md`, "Keys in an
/// agent's terminal").
///
/// Without this the encoder below dropped the modifier on every one of them:
/// Ctrl+Backspace and Cmd+Backspace went out as a one-character DEL, Ctrl+Delete
/// as a one-character `ESC[3~`, Cmd+Left/Right as a one-character arrow, and
/// Option+Delete as `ESC ESC[3~`, which Codex types as `[3~`.
///
/// Only the bare chord is translated (Ctrl+Shift+Backspace is not), as on the
/// desktop. The table does not depend on the platform, in either client: the
/// deck cannot tell which keyboard is in front of the user — over SSH the
/// machine it runs on is not the one being typed on — and no chord here means
/// something else on another platform. Both clients' tests read the table
/// from `tests/fixtures/editing-shortcuts.json`, so a row changed here alone
/// fails `keyevent_editing_chords_match_the_shared_table`. Cmd arrives as SUPER only from a
/// terminal speaking the kitty keyboard protocol that does not keep Cmd chords
/// for itself; Ctrl+Backspace arrives as `Backspace + CONTROL` only under that
/// protocol too, since a legacy terminal sends it as BS, the same byte as
/// Ctrl+H, which is forwarded unchanged.
pub fn editing_chord_bytes(key: &KeyEvent) -> Option<&'static [u8]> {
    let held = key.modifiers;
    match key.code {
        KeyCode::Left if held == KeyModifiers::SUPER => Some(b"\x01"), // start of line
        KeyCode::Right if held == KeyModifiers::SUPER => Some(b"\x05"), // end of line
        KeyCode::Backspace if held == KeyModifiers::SUPER => Some(b"\x15"), // delete to line start
        KeyCode::Backspace if held == KeyModifiers::CONTROL => Some(b"\x17"), // delete previous word
        KeyCode::Delete if held == KeyModifiers::CONTROL || held == KeyModifiers::ALT => {
            Some(b"\x1bd") // delete next word
        }
        _ => None,
    }
}

/// Kitty/xterm modifier parameter for a CSI sequence: `1 + bitmask`, where
/// shift=1, alt=2, ctrl=4. So Shift → 2, Alt → 3, Ctrl → 5, Ctrl+Shift → 6.
pub fn csi_modifier_param(mods: KeyModifiers) -> u8 {
    let mut bits = 0u8;
    if mods.contains(KeyModifiers::SHIFT) {
        bits |= 1;
    }
    if mods.contains(KeyModifiers::ALT) {
        bits |= 2;
    }
    if mods.contains(KeyModifiers::CONTROL) {
        bits |= 4;
    }
    1 + bits
}

/// The bytes a pane in the ordinary cursor mode receives for `key`: what
/// [`keyevent_to_pane_bytes`] sends before the pane's program has asked for
/// application cursor mode, or after it has turned it off.
#[cfg(any(test, feature = "test-support"))]
pub fn keyevent_to_bytes(key: &KeyEvent) -> Option<Vec<u8>> {
    keyevent_to_pane_bytes(key, false)
}

/// Convert a crossterm `KeyEvent` into the bytes the focused pane's program
/// receives for it. `application_cursor` is whether that program has turned on
/// application cursor mode (DECCKM, `ESC[?1h`), read from the pane's own vt100
/// parser by [`focused_pane_application_cursor`].
pub fn keyevent_to_pane_bytes(key: &KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    if let Some(bytes) = editing_chord_bytes(key) {
        return Some(bytes.to_vec());
    }

    // Alt modifier: wrap the base key bytes with an ESC prefix.
    let has_alt = key.modifiers.contains(KeyModifiers::ALT);

    // Ctrl+<key> → the C0 control byte (Alt adds ESC prefix). See
    // [`ctrl_c0_byte`] for why the whole alias table lives behind one rule-based
    // function instead of a list of match arms here.
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && let KeyCode::Char(c) = key.code
        && let Some(b) = ctrl_c0_byte(c)
    {
        return Some(if has_alt { vec![0x1b, b] } else { vec![b] });
    }

    // PRD #227: modifier-aware encoding for keys whose legacy byte form cannot
    // carry a modifier at all — the deck used to forward Shift+Enter as a bare
    // `\r`, i.e. literally the same bytes as a plain Enter, so the agent
    // submitted instead of inserting a newline.
    //
    // Only SHIFT/CONTROL open this path, plus ALT on an arrow, Home, End or
    // Delete (below). ALT on its own otherwise keeps its historical ESC-prefix
    // form (Alt+Enter → `ESC\r`), because a genuine Alt+Enter is meaningful to
    // some agents; when ALT accompanies SHIFT/CONTROL it is folded into the
    // modifier bitmask rather than dropped.
    //
    // Issue #1422: Alt+arrow is `ESC[1;3<dir>`, what xterm, the desktop app
    // and most terminals send, rather than `ESC` + the bare arrow. Claude Code
    // and Pi read that ESC-prefixed form as a one-character move and Codex
    // types its `[D` into the draft, so Option+Left (Alt+Left) did not
    // move by a word.
    //
    // Issue #1477: Home, End and Delete carry their modifiers the same way —
    // `ESC[1;<m>H`, `ESC[1;<m>F`, `ESC[3;<m>~`, Alt alone included — because
    // that is what xterm.js sends for them on the desktop. The deck used to
    // drop Shift and Ctrl on them and put Alt in front as an ESC.
    let alt_modifier_form = key.modifiers.contains(KeyModifiers::ALT)
        && matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Delete
        );
    if key.modifiers.contains(KeyModifiers::SHIFT)
        || key.modifiers.contains(KeyModifiers::CONTROL)
        || alt_modifier_form
    {
        let m = csi_modifier_param(key.modifiers);
        match key.code {
            // CSI-u: `ESC[13;2u` is the only newline encoding verified to work
            // across all supported agents (pi, claude, opencode, codex). It also
            // carries no `\r`, so the submit-debounce correctly ignores it.
            KeyCode::Enter => return Some(format!("\x1b[13;{m}u").into_bytes()),
            // Legacy CSI-with-modifier form for arrows (Shift+Up → `ESC[1;2A`).
            KeyCode::Up => return Some(format!("\x1b[1;{m}A").into_bytes()),
            KeyCode::Down => return Some(format!("\x1b[1;{m}B").into_bytes()),
            KeyCode::Right => return Some(format!("\x1b[1;{m}C").into_bytes()),
            KeyCode::Left => return Some(format!("\x1b[1;{m}D").into_bytes()),
            KeyCode::Home => return Some(format!("\x1b[1;{m}H").into_bytes()),
            KeyCode::End => return Some(format!("\x1b[1;{m}F").into_bytes()),
            KeyCode::Delete => return Some(format!("\x1b[3;{m}~").into_bytes()),
            _ => {}
        }
    }

    // Issue #1477: in application cursor mode (DECCKM) an unmodified arrow,
    // Home or End is sent in its SS3 form, as xterm.js sends it; a modified
    // one has already left above in its CSI form, as xterm does it too. Only
    // these six keys change: xterm.js reads the mode for nothing else.
    let cursor_key = |normal: &[u8], application: &[u8]| {
        Some(
            if application_cursor {
                application
            } else {
                normal
            }
            .to_vec(),
        )
    };

    // Base key bytes (without Alt). Alt prefix is added at the end.
    let base: Option<Vec<u8>> = match key.code {
        KeyCode::Char(c) => {
            let mut buf = [0u8; 4];
            Some(c.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        KeyCode::Enter => Some(vec![b'\r']),
        KeyCode::Tab => Some(vec![b'\t']),
        // Issue #1477: BS whenever Ctrl is held, as xterm.js sends it
        // (Ctrl+Shift+Backspace, and Ctrl+Alt+Backspace as `ESC BS`). The bare
        // Ctrl+Backspace is a word delete, translated above.
        KeyCode::Backspace if key.modifiers.contains(KeyModifiers::CONTROL) => Some(vec![0x08]),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => cursor_key(b"\x1b[A", b"\x1bOA"),
        KeyCode::Down => cursor_key(b"\x1b[B", b"\x1bOB"),
        KeyCode::Right => cursor_key(b"\x1b[C", b"\x1bOC"),
        KeyCode::Left => cursor_key(b"\x1b[D", b"\x1bOD"),
        KeyCode::Home => cursor_key(b"\x1b[H", b"\x1bOH"),
        KeyCode::End => cursor_key(b"\x1b[F", b"\x1bOF"),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        KeyCode::Insert => Some(b"\x1b[2~".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::F(n) => {
            let seq = match n {
                1 => "\x1bOP",
                2 => "\x1bOQ",
                3 => "\x1bOR",
                4 => "\x1bOS",
                5 => "\x1b[15~",
                6 => "\x1b[17~",
                7 => "\x1b[18~",
                8 => "\x1b[19~",
                9 => "\x1b[20~",
                10 => "\x1b[21~",
                11 => "\x1b[23~",
                12 => "\x1b[24~",
                _ => return None,
            };
            Some(seq.as_bytes().to_vec())
        }
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        _ => None,
    };

    // Prepend ESC for Alt-modified keys (e.g., Alt+Backspace → \x1b\x7f).
    match (has_alt, base) {
        (true, Some(b)) => Some([vec![0x1b], b].concat()),
        (false, b) => b,
        (true, None) => None,
    }
}

//! PRD #1886 part B: the TUI's "Let agents stop the deck?" prompt (design
//! 7.3).
//!
//! Opened over the dashboard when an agent in a deck pane asks to stop the
//! deck and the person has not answered yet. `k` keeps stopping the deck to
//! the person, `a` lets agents do it, `Esc` decides later (nothing stored);
//! keys are ignored until [`crate::trust_prompt::REQUEST_KEYS_ARM`] has passed,
//! as for the trust request review, so typing under way cannot answer it. A
//! terminal too small to show the whole question shows a [`TOO_SMALL`] notice
//! instead, and [`render`] reports it, so `ui.rs` lets only `Esc` act on it
//! (PR #2733 audit P2).
//!
//! This module holds the widget, independent of `ui.rs`'s state: [`render`],
//! with [`render_to_buffer`] as the L1 test entry point. The two labels (pane
//! name and folder) come from the agent's side: each is drawn through
//! [`crate::agent_permissions::pane_label`] / `folder_label` again, quoted, on
//! its own row and cut to fit it, so it can neither add lines nor push the
//! fixed warning or the choices off screen (finding 7).

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::agent_permissions::{
    ALLOW_LABEL, AgentPermissionRequest, BODY, KEEP_LABEL, TITLE, folder_label, pane_label,
};

/// Which choice has the focus. [`Choice::Keep`] is the default (design 7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    #[default]
    Keep,
    Allow,
}

impl Choice {
    /// The other choice (`Tab`, `←`, `→`).
    pub fn toggled(self) -> Self {
        match self {
            Choice::Keep => Choice::Allow,
            Choice::Allow => Choice::Keep,
        }
    }

    /// Whether choosing this lets agents stop the deck.
    pub fn allows(self) -> bool {
        self == Choice::Allow
    }
}

/// The footer naming the keys.
pub const FOOTER: &str = "k keep it to me · a let agents · Esc decide later";

/// PR #2733 audit P2: what the prompt says instead of the question when the
/// terminal cannot show everything the person needs to answer it.
pub const TOO_SMALL: &str = "Enlarge the terminal to answer.";

/// Under [`TOO_SMALL`]: the one key that still works.
pub const TOO_SMALL_KEYS: &str = "Esc decide later";

/// The status line after the person answered.
pub fn answered_message(allowed: bool) -> &'static str {
    if allowed {
        "Agents may now stop the deck. DOT Deck won't ask again."
    } else {
        "Stopping the deck stays with you. DOT Deck won't ask again."
    }
}

/// Between the two choices when they share a row.
const BUTTON_GAP: &str = "   ";

/// The widest the prompt is drawn.
const MAX_WIDTH: u16 = 112;

/// The columns `text` takes on a terminal.
fn cols(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

/// The columns between the quotes of `prefix` + quoted label + `suffix` in a
/// row of `width` columns.
fn label_room(prefix: &str, suffix: &str, width: usize) -> usize {
    width.saturating_sub(cols(prefix) + cols(suffix) + cols("“”"))
}

/// The columns one character takes on a terminal.
fn char_cols(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
}

/// `prefix` + quoted `label` + `suffix`, the label cut (never wrapped) by
/// display width, so the whole row fits `width` columns even when the label
/// is wide (CJK, emoji) and the closing quote and suffix stay on screen. A
/// label that fits is drawn whole; a cut one ends with `…` inside the quotes,
/// the ellipsis counted in the width (PR #2733), as the desktop app does.
fn quoted_row(prefix: &str, label: &str, suffix: &str, width: usize) -> String {
    let room = label_room(prefix, suffix, width);
    if cols(label) <= room {
        return format!("{prefix}“{label}”{suffix}");
    }
    let room = room.saturating_sub(cols("…"));
    let mut cut = String::new();
    let mut used = 0;
    for c in label.chars() {
        let w = char_cols(c);
        if used + w > room {
            break;
        }
        used += w;
        cut.push(c);
    }
    format!("{prefix}“{cut}…”{suffix}")
}

/// Whether [`quoted_row`] draws at least the label's first character in
/// `width` columns: the whole label where it fits (an empty one included),
/// otherwise its first character followed by `…`.
fn label_starts(prefix: &str, label: &str, suffix: &str, width: usize) -> bool {
    let room = label_room(prefix, suffix, width);
    if cols(label) <= room {
        return true;
    }
    let first = label.chars().next().map_or(0, char_cols);
    first + cols("…") <= room
}

/// The pane row's sentence, around the quoted pane name.
const PANE_PREFIX: &str = "An agent in pane ";
const PANE_SUFFIX: &str = " asked to stop the deck.";
/// The pane row where the sentence leaves no room for the name (PR #2733
/// review M4): the name on a row of its own, as the folder is.
const PANE_SHORT_PREFIX: &str = "Pane: ";
const FOLDER_PREFIX: &str = "Folder: ";

/// `text` word-wrapped to `width` columns.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = if line.is_empty() {
            cols(word)
        } else {
            cols(&line) + 1 + cols(word)
        };
        if needed > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The prompt's lines for an inner width of `width` characters.
pub fn lines(request: &AgentPermissionRequest, focus: Choice, width: usize) -> Vec<Line<'static>> {
    fitted_lines(request, focus, width, usize::MAX).lines
}

/// What [`fitted_lines`] draws, and whether it is the question.
pub struct Fitted {
    pub lines: Vec<Line<'static>>,
    /// Whether `lines` hold everything the person needs to answer: the pane
    /// row and the folder row, each with at least the first character of its
    /// label, both choices whole and the key hints. When not,
    /// `lines` are the [`TOO_SMALL`] notice, and the keys that answer must
    /// not answer.
    pub answerable: bool,
}

/// The prompt's parts, before they are fitted to a height.
struct Parts {
    /// The pane row and the folder row.
    labels: Vec<Line<'static>>,
    /// Whether both rows draw at least the first character of their label.
    labels_start: bool,
    /// The warning, wrapped.
    body: Vec<String>,
    /// The two choices, on one row or stacked.
    choices: Vec<Line<'static>>,
    /// The key hints, wrapped.
    footer: Vec<Line<'static>>,
}

fn parts(request: &AgentPermissionRequest, focus: Choice, width: usize) -> Parts {
    let plain = Style::default();
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let pane = pane_label(&request.pane_name);
    let folder = folder_label(&request.folder);
    // PR #2733 review M4: where the sentence leaves no room for the pane's
    // name whole, nor for its first character and `…` (under 49 columns for a
    // name that starts with a one-column character and is cut, under 50 for a
    // two-column one), the name gets a row of its own, `Pane: “…”`, rather
    // than showing as empty quotes.
    let sentence = label_starts(PANE_PREFIX, &pane, PANE_SUFFIX, width);
    let pane_row = if sentence {
        quoted_row(PANE_PREFIX, &pane, PANE_SUFFIX, width)
    } else {
        quoted_row(PANE_SHORT_PREFIX, &pane, "", width)
    };
    let labels_start = (sentence || label_starts(PANE_SHORT_PREFIX, &pane, "", width))
        && label_starts(FOLDER_PREFIX, &folder, "", width);
    let labels = vec![
        Line::from(Span::styled(pane_row, plain)),
        Line::from(Span::styled(
            quoted_row(FOLDER_PREFIX, &folder, "", width),
            plain,
        )),
    ];
    let button = |label: &str, focused: bool| {
        let text = format!("[ {label} ]");
        if focused {
            Span::styled(
                text,
                // Reversed: a light theme's yellow is dark, and black on it
                // could not be read.
                bold.fg(Color::Yellow)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD),
            )
        } else {
            Span::styled(text, plain)
        }
    };
    let keep = button(KEEP_LABEL, focus == Choice::Keep);
    let allow = button(ALLOW_LABEL, focus == Choice::Allow);
    let choices = if cols(&keep.content) + BUTTON_GAP.len() + cols(&allow.content) <= width {
        vec![Line::from(vec![keep, Span::raw(BUTTON_GAP), allow])]
    } else {
        // Too narrow for one row: stacked, so neither choice is cut off.
        vec![Line::from(keep), Line::from(allow)]
    };
    let footer = wrap(FOOTER, width)
        .into_iter()
        .map(|row| Line::from(Span::styled(row, Style::default().fg(Color::DarkGray))))
        .collect();
    Parts {
        labels,
        labels_start,
        body: wrap(BODY, width),
        choices,
        footer,
    }
}

/// The prompt's lines for an inner width of `width` and at most `rows` rows.
///
/// PRD #1886 review (Qodo 4): the pane row, the folder row, both choices and
/// the key hints always get their rows, since the keys answer for good.
/// Where everything does not fit, the spacing goes first, then the warning,
/// cut with an ellipsis. PR #2733 audit P2: where not even those rows fit, a
/// choice is wider than the prompt, or a row cannot draw the start of its
/// label (review M4), the question is not drawn at all: the [`TOO_SMALL`]
/// notice is, and [`Fitted::answerable`] says so.
pub fn fitted_lines(
    request: &AgentPermissionRequest,
    focus: Choice,
    width: usize,
    rows: usize,
) -> Fitted {
    let Parts {
        labels,
        labels_start,
        body,
        choices,
        footer,
    } = parts(request, focus, width);
    let needed = labels.len() + choices.len() + footer.len();
    let choices_whole = choices.iter().all(|row| row.width() <= width);
    if needed > rows || !choices_whole || !labels_start {
        return Fitted {
            lines: too_small(width, rows),
            answerable: false,
        };
    }
    let full = labels.len() + 1 + body.len() + 1 + choices.len() + 1 + footer.len();
    if full <= rows {
        let mut lines = labels;
        lines.push(Line::from(""));
        lines.extend(body.into_iter().map(Line::from));
        lines.push(Line::from(""));
        lines.extend(choices);
        lines.push(Line::from(""));
        lines.extend(footer);
        return Fitted {
            lines,
            answerable: true,
        };
    }
    let mut tail = choices;
    tail.extend(footer);
    let body_room = rows - needed;
    let mut lines: Vec<Line<'static>> = labels;
    if body.len() <= body_room {
        let spare = body_room - body.len();
        lines.extend(body.into_iter().map(Line::from));
        if spare > 0 {
            lines.push(Line::from(""));
        }
    } else if body_room > 0 {
        let mut kept: Vec<String> = body.into_iter().take(body_room).collect();
        if let Some(last) = kept.last_mut() {
            *last = with_ellipsis(last, width);
        }
        lines.extend(kept.into_iter().map(Line::from));
    }
    lines.extend(tail);
    Fitted {
        lines,
        answerable: true,
    }
}

/// The [`TOO_SMALL`] notice for an inner width of `width` and at most `rows`
/// rows: what fits of it, the notice first.
fn too_small(width: usize, rows: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = wrap(TOO_SMALL, width)
        .into_iter()
        .map(|row| {
            Line::from(Span::styled(
                row,
                Style::default().add_modifier(Modifier::BOLD),
            ))
        })
        .collect();
    lines.extend(
        wrap(TOO_SMALL_KEYS, width)
            .into_iter()
            .map(|row| Line::from(Span::styled(row, Style::default().fg(Color::DarkGray)))),
    );
    lines.truncate(rows);
    lines
}

/// `line` with `…` after it, cut by display width so the whole fits `width`.
fn with_ellipsis(line: &str, width: usize) -> String {
    let room = width.saturating_sub(cols("…"));
    let mut cut = String::new();
    let mut used = 0;
    for c in line.chars() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > room {
            break;
        }
        used += w;
        cut.push(c);
    }
    format!("{}…", cut.trim_end())
}

/// Draw the prompt centred in `area`, and say whether it drew the whole
/// question ([`Fitted::answerable`], with the title whole as well). The caller
/// lets the answering keys answer only while the last frame drew it.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    request: &AgentPermissionRequest,
    focus: Choice,
) -> bool {
    render_into(frame.buffer_mut(), area, request, focus)
}

/// [`render`] into a buffer.
pub fn render_into(
    buf: &mut Buffer,
    area: Rect,
    request: &AgentPermissionRequest,
    focus: Choice,
) -> bool {
    use ratatui::widgets::Widget;
    let width = area.width.min(MAX_WIDTH);
    let inner_width = width.saturating_sub(4) as usize;
    let rows = area.height.saturating_sub(2) as usize;
    let fitted = fitted_lines(request, focus, inner_width, rows);
    // The title is the question itself: a border too narrow for it cuts it.
    let title_whole = width as usize >= cols(TITLE) + 4;
    let answerable = fitted.answerable && title_whole;
    let body = if answerable {
        fitted.lines
    } else {
        too_small(inner_width, rows)
    };
    let height = (body.len() as u16 + 2).min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    Clear.render(popup, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            format!(" {TITLE} "),
            Style::default().add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(Color::Yellow));
    let inner = block.inner(popup);
    block.render(popup, buf);
    let padded = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    Paragraph::new(body).render(padded, buf);
    answerable
}

/// L1 test entry point: the prompt for `request` with `focus`, drawn over an
/// empty `width` × `height` screen.
pub fn render_to_buffer(
    request: &AgentPermissionRequest,
    focus: Choice,
    width: u16,
    height: u16,
) -> Buffer {
    render_to_buffer_answerable(request, focus, width, height).0
}

/// [`render_to_buffer`], with whether the frame drew the whole question.
pub fn render_to_buffer_answerable(
    request: &AgentPermissionRequest,
    focus: Choice,
    width: u16,
    height: u16,
) -> (Buffer, bool) {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    let answerable = render_into(&mut buf, area, request, focus);
    (buf, answerable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_plane::PermissionKey;

    fn request(pane: &str, folder: &str) -> AgentPermissionRequest {
        AgentPermissionRequest {
            request_id: "r".into(),
            key: PermissionKey::StopDeck,
            pane_id: pane.into(),
            pane_name: pane.into(),
            folder: folder.into(),
            asked_at: String::new(),
        }
    }

    fn text(buf: &Buffer) -> String {
        let area = buf.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_hostile_folder_stays_on_one_quoted_row_and_cannot_displace_the_choices() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/agent-permission-labels.json"
        ))
        .unwrap();
        let folder = format!(
            "{}{}",
            fixture["folder_prefix"].as_str().unwrap(),
            "x".repeat(4000)
        );
        for width in [60u16, 100, 160] {
            let shown = text(&render_to_buffer(
                &request(fixture["pane_raw"].as_str().unwrap(), &folder),
                Choice::Keep,
                width,
                40,
            ));
            assert!(shown.contains(TITLE), "{shown}");
            assert!(shown.contains(KEEP_LABEL), "{shown}");
            assert!(shown.contains(ALLOW_LABEL), "{shown}");
            let row = shown
                .lines()
                .find(|l| l.contains("Folder: “"))
                .expect("a folder row");
            let label = row
                .split_once("Folder: “")
                .unwrap()
                .1
                .split_once('”')
                .expect("closed on the same row")
                .0;
            assert!(label.chars().count() <= crate::agent_permissions::FOLDER_BUDGET);
            assert!(
                !label
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{200b}' | '\u{feff}'))
            );
        }
    }

    #[test]
    fn the_body_wraps_without_losing_a_word() {
        let joined = wrap(BODY, 40).join(" ");
        assert_eq!(joined, BODY);
        assert!(wrap(BODY, 40).iter().all(|l| l.chars().count() <= 40));
    }

    #[test]
    fn a_wide_label_is_cut_by_display_width_and_keeps_its_closing_quote() {
        // R12: each CJK character and emoji takes two columns; a cut by char
        // count would push the closing quote and the suffix off the row.
        let pane = "漢字".repeat(30);
        let folder = "📁".repeat(60);
        // Widths where the fixed text fits: below that no label can be shown.
        for width in [60u16, 80, 100] {
            let inner = width.saturating_sub(4) as usize;
            for line in lines(&request(&pane, &folder), Choice::Keep, inner) {
                let row: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                assert!(cols(&row) <= inner, "{row:?} wider than {inner}");
            }
            let shown = text(&render_to_buffer(
                &request(&pane, &folder),
                Choice::Keep,
                width,
                40,
            ));
            assert!(shown.contains("” asked to stop the deck."), "{shown}");
            assert!(
                shown
                    .lines()
                    .any(|l| l.contains("Folder: “") && l.contains('”'))
            );
        }
    }

    #[test]
    fn both_choices_stay_whole_in_a_narrow_terminal() {
        // R12: below the width of one button row, the choices stack.
        for width in [32u16, 40, 51, 52] {
            let shown = text(&render_to_buffer(
                &request("coder", "/w"),
                Choice::Keep,
                width,
                60,
            ));
            assert!(shown.contains(&format!("[ {KEEP_LABEL} ]")), "{shown}");
            assert!(shown.contains(&format!("[ {ALLOW_LABEL} ]")), "{shown}");
        }
    }

    #[test]
    fn focus_toggles_and_keep_is_the_default() {
        assert_eq!(Choice::default(), Choice::Keep);
        assert!(!Choice::Keep.allows());
        assert!(Choice::Keep.toggled().allows());
    }
}

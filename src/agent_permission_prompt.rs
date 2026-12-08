//! PRD #1886 part B: the TUI's "Let agents stop the deck?" prompt (design
//! 7.3).
//!
//! Opened over the dashboard when an agent in a deck pane asks to stop the
//! deck and the person has not answered yet. `k` keeps stopping the deck to
//! the person, `a` lets agents do it, `Esc` decides later (nothing stored);
//! keys are ignored until [`crate::trust_prompt::REQUEST_KEYS_ARM`] has passed,
//! as for the trust request review, so typing under way cannot answer it.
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

/// `prefix` + quoted `label` + `suffix`, the label cut (never wrapped) by
/// display width, so the whole row fits `width` columns even when the label
/// is wide (CJK, emoji) and the closing quote and suffix stay on screen.
fn quoted_row(prefix: &str, label: &str, suffix: &str, width: usize) -> String {
    let fixed = cols(prefix) + cols(suffix) + cols("“”");
    let room = width.saturating_sub(fixed);
    let mut cut = String::new();
    let mut used = 0;
    for c in label.chars() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w > room {
            break;
        }
        used += w;
        cut.push(c);
    }
    format!("{prefix}“{cut}”{suffix}")
}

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
    fitted_lines(request, focus, width, usize::MAX)
}

/// The prompt's parts, before they are fitted to a height.
struct Parts {
    /// The pane row and the folder row.
    labels: Vec<Line<'static>>,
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
    let labels = vec![
        Line::from(Span::styled(
            quoted_row(
                "An agent in pane ",
                &pane_label(&request.pane_name),
                " asked to stop the deck.",
                width,
            ),
            plain,
        )),
        Line::from(Span::styled(
            quoted_row("Folder: ", &folder_label(&request.folder), "", width),
            plain,
        )),
    ];
    let button = |label: &str, focused: bool| {
        let text = format!("[ {label} ]");
        if focused {
            Span::styled(
                text,
                bold.fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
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
        body: wrap(BODY, width),
        choices,
        footer,
    }
}

/// The prompt's lines for an inner width of `width` and at most `rows` rows.
///
/// PRD #1886 review (Qodo 4): the choices and the key hints always get their
/// rows, since the keys answer for good. Where everything does not fit, the
/// spacing goes first, then the warning, cut with an ellipsis, then the
/// folder row and the pane row. Only a screen too short for the choices
/// themselves loses the hints, then a choice row.
pub fn fitted_lines(
    request: &AgentPermissionRequest,
    focus: Choice,
    width: usize,
    rows: usize,
) -> Vec<Line<'static>> {
    let Parts {
        labels,
        body,
        choices,
        footer,
    } = parts(request, focus, width);
    let full = labels.len() + 1 + body.len() + 1 + choices.len() + 1 + footer.len();
    if full <= rows {
        let mut lines = labels;
        lines.push(Line::from(""));
        lines.extend(body.into_iter().map(Line::from));
        lines.push(Line::from(""));
        lines.extend(choices);
        lines.push(Line::from(""));
        lines.extend(footer);
        return lines;
    }
    let mut tail = choices;
    tail.extend(footer);
    tail.truncate(rows);
    let room = rows - tail.len();
    let shown_labels = labels.len().min(room);
    let body_room = room - shown_labels;
    let mut lines: Vec<Line<'static>> = labels.into_iter().take(shown_labels).collect();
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

/// Draw the prompt centred in `area`.
pub fn render(frame: &mut Frame, area: Rect, request: &AgentPermissionRequest, focus: Choice) {
    render_into(frame.buffer_mut(), area, request, focus);
}

fn render_into(buf: &mut Buffer, area: Rect, request: &AgentPermissionRequest, focus: Choice) {
    use ratatui::widgets::Widget;
    let width = area.width.min(MAX_WIDTH);
    let inner_width = width.saturating_sub(4) as usize;
    let body = fitted_lines(
        request,
        focus,
        inner_width,
        area.height.saturating_sub(2) as usize,
    );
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
}

/// L1 test entry point: the prompt for `request` with `focus`, drawn over an
/// empty `width` × `height` screen.
pub fn render_to_buffer(
    request: &AgentPermissionRequest,
    focus: Choice,
    width: u16,
    height: u16,
) -> Buffer {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    render_into(&mut buf, area, request, focus);
    buf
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

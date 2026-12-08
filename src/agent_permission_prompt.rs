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

/// The widest the prompt is drawn.
const MAX_WIDTH: u16 = 112;

/// `prefix` + quoted `label` + `suffix`, the label cut (never wrapped) so the
/// whole row fits `width` characters.
fn quoted_row(prefix: &str, label: &str, suffix: &str, width: usize) -> String {
    let fixed = prefix.chars().count() + suffix.chars().count() + 2;
    let room = width.saturating_sub(fixed);
    let cut: String = label.chars().take(room).collect();
    format!("{prefix}“{cut}”{suffix}")
}

/// `text` word-wrapped to `width` characters.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = if line.is_empty() {
            word.chars().count()
        } else {
            line.chars().count() + 1 + word.chars().count()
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
    let plain = Style::default();
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![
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
        Line::from(""),
    ];
    lines.extend(wrap(BODY, width).into_iter().map(Line::from));
    lines.push(Line::from(""));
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
    lines.push(Line::from(vec![
        button(KEEP_LABEL, focus == Choice::Keep),
        Span::raw("   "),
        button(ALLOW_LABEL, focus == Choice::Allow),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        FOOTER,
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

/// Draw the prompt centred in `area`.
pub fn render(frame: &mut Frame, area: Rect, request: &AgentPermissionRequest, focus: Choice) {
    render_into(frame.buffer_mut(), area, request, focus);
}

fn render_into(buf: &mut Buffer, area: Rect, request: &AgentPermissionRequest, focus: Choice) {
    use ratatui::widgets::Widget;
    let width = area.width.min(MAX_WIDTH);
    let inner_width = width.saturating_sub(4) as usize;
    let body = lines(request, focus, inner_width);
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
    fn focus_toggles_and_keep_is_the_default() {
        assert_eq!(Choice::default(), Choice::Keep);
        assert!(!Choice::Keep.allows());
        assert!(Choice::Keep.toggled().allows());
    }
}

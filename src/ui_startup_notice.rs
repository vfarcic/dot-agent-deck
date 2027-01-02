//! PRD #2974: the TUI's startup notice, [`crate::startup_notice`]'s text in a
//! dialog at startup.
//!
//! [`launch`] opens it once the startup has settled on a mode, over whatever
//! that is, and closing it returns there: the star reminder and a restored
//! team's review therefore come after it, and a restored pane gets the
//! keyboard back. What's new's footer hint is withheld while it is open
//! ([`is_open`]), so the two are never on screen together.
//!
//! Escape (Dismiss) closes it until the next start and `d` (Don't show again)
//! hides it for good, in both clients. `Tab` and `Shift+Tab` move between its
//! links and `Enter` opens the one marked; a click opens any of them. Like the
//! star reminder it opens by itself, so it answers nothing for its first
//! moment ([`reminder_ignores_input`]).

use super::*;
use crate::startup_notice::{self, Block as Part, Inline, Notice, Run};

/// The widest the dialog grows.
const POPUP_MAX_WIDTH: u16 = 100;
/// How far PageUp/PageDown scroll.
const PAGE: isize = 10;

/// The startup notice's part of the TUI's state: the notice while it is open,
/// the quit confirmation over it included.
#[derive(Debug, Default)]
pub(super) struct StartupNoticeUi(Option<Open>);

#[derive(Debug)]
struct Open {
    notice: Notice,
    /// The record Don't show again is saved in.
    state: PathBuf,
    /// The mode closing it returns to.
    resume: UiMode,
    /// Rows scrolled off the top; the draw clamps it.
    scroll: usize,
    /// The link `Enter` opens.
    link: Option<usize>,
    /// Whether the next draw scrolls [`Self::link`] into view.
    reveal: bool,
    /// Every link's address, in reading order.
    links: Vec<String>,
    /// Where the last draw put each link, for the mouse.
    link_rects: Vec<(usize, Rect)>,
    /// What opening a link did.
    message: Option<String>,
}

/// Open the notice due at this start, if any.
pub(super) fn launch(ui: &mut UiState) {
    match startup_notice::due() {
        Ok(Some(notice)) => open(ui, notice, startup_notice::state_path()),
        Ok(None) => {}
        Err(e) => tracing::warn!("startup notice: {e}"),
    }
}

pub(super) fn open(ui: &mut UiState, notice: Notice, state: PathBuf) {
    let mut links = Vec::new();
    collect_links(&notice.blocks, &mut links);
    ui.startup_notice.0 = Some(Open {
        notice,
        state,
        resume: ui.mode,
        scroll: 0,
        link: None,
        reveal: false,
        links,
        link_rects: Vec::new(),
        message: None,
    });
    ui.mode = UiMode::StartupNotice;
    ui.reminder_opened_at = Some(std::time::Instant::now());
}

pub(super) fn is_open(ui: &UiState) -> bool {
    ui.startup_notice.0.is_some()
}

/// The mode closing it returns to, while it is open.
pub(super) fn resume_mode(ui: &UiState) -> Option<UiMode> {
    ui.startup_notice.0.as_ref().map(|open| open.resume)
}

/// Close it, for good when `hide`.
pub(super) fn close(ui: &mut UiState, hide: bool) {
    let Some(open) = ui.startup_notice.0.take() else {
        return;
    };
    ui.mode = open.resume;
    if hide && let Err(e) = startup_notice::hide_at(&open.state, &open.notice.fingerprint) {
        ui.status_message = Some((e, std::time::Instant::now()));
    }
}

pub(super) fn scroll(ui: &mut UiState, by: isize) {
    if let Some(open) = ui.startup_notice.0.as_mut() {
        open.scroll = open.scroll.saturating_add_signed(by);
    }
}

/// Open link `index` in the browser and say in the dialog how that went, with
/// the address when it did not, as on a host with no browser.
pub(super) fn open_link(ui: &mut UiState, index: usize) {
    if let Some(open) = ui.startup_notice.0.as_mut()
        && let Some(url) = open.links.get(index)
    {
        open.link = Some(index);
        open.message = Some(match open_in_browser(url) {
            true => opened_link_status(url),
            false => format!("Your browser did not open. Visit {url}"),
        });
    }
}

#[cfg(not(test))]
fn open_in_browser(url: &str) -> bool {
    use crate::system_browser::{LAUNCH_GRACE, open_with_platform_opener};
    open_with_platform_opener(url, LAUNCH_GRACE).is_ok()
}

/// A unit test never opens a real browser.
#[cfg(test)]
fn open_in_browser(_url: &str) -> bool {
    false
}

fn move_link(open: &mut Open, forward: bool) {
    let count = open.links.len();
    if count > 0 {
        open.link = Some(match (open.link, forward) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        });
        open.reveal = true;
    }
}

pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        // Cancelling the quit comes back here (`mode_after_quit_flow`).
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    if reminder_ignores_input(ui) || reminder_ignores_held_key(ui) {
        return Action::Continue;
    }
    if key.modifiers.difference(KeyModifiers::SHIFT) != KeyModifiers::NONE {
        return Action::Continue;
    }
    match key.code {
        KeyCode::Esc => return Action::StartupNoticeClose { hide: false },
        KeyCode::Char('d') => return Action::StartupNoticeClose { hide: true },
        KeyCode::Down | KeyCode::Char('j') => scroll(ui, 1),
        KeyCode::Up | KeyCode::Char('k') => scroll(ui, -1),
        KeyCode::PageDown => scroll(ui, PAGE),
        KeyCode::PageUp => scroll(ui, -PAGE),
        KeyCode::Tab | KeyCode::BackTab => {
            let forward = key.code == KeyCode::Tab && key.modifiers.is_empty();
            if let Some(open) = ui.startup_notice.0.as_mut() {
                move_link(open, forward);
            }
        }
        KeyCode::Enter => {
            if let Some(link) = ui.startup_notice.0.as_ref().and_then(|open| open.link) {
                return Action::StartupNoticeLink(link);
            }
        }
        _ => {}
    }
    Action::Continue
}

/// The click targets of the links the last draw showed.
pub(super) fn link_targets(ui: &UiState) -> impl Iterator<Item = (Action, Rect)> + '_ {
    ui.startup_notice
        .0
        .iter()
        .flat_map(|open| &open.link_rects)
        .map(|(link, rect)| (Action::StartupNoticeLink(*link), *rect))
}

fn collect_links(blocks: &[Part], links: &mut Vec<String>) {
    for block in blocks {
        match block {
            Part::Heading { content, .. } | Part::Paragraph { content } => {
                links.extend(content.iter().filter_map(|inline| match inline {
                    Inline::Link { href, .. } => Some(href.clone()),
                    _ => None,
                }));
            }
            Part::List { items, .. } => {
                for item in items {
                    collect_links(item, links);
                }
            }
            Part::Quote { blocks } => collect_links(blocks, links),
            Part::Code { .. } | Part::Rule => {}
        }
    }
}

/// One grapheme cluster and the cells ratatui draws it in
/// ([`drawn_clusters`]): an emoji can be several characters in one cell pair.
#[derive(Clone)]
struct Glyph {
    text: String,
    width: usize,
    style: Style,
    link: Option<usize>,
}

/// What a [`Glyph`] holding a line break reads.
const BREAK: &str = "\n";

type Row = Vec<Glyph>;

fn row_width(row: &[Glyph]) -> usize {
    row.iter().map(|glyph| glyph.width).sum()
}

/// Lays the notice's blocks out as rows at one width.
struct Layout {
    width: usize,
    rows: Vec<Row>,
    /// Links met so far, numbered as [`collect_links`] orders them.
    links: usize,
    /// The link to mark.
    marked: Option<usize>,
}

impl Layout {
    /// Lay `blocks` out behind `first` on their first row and `rest` on the
    /// others. `spaced` puts an empty row between them.
    fn blocks(&mut self, blocks: &[Part], first: &str, rest: &str, spaced: bool) {
        for (n, block) in blocks.iter().enumerate() {
            if n > 0 && spaced {
                self.rows.push(prefix(rest));
            }
            let first = if n == 0 { first } else { rest };
            match block {
                Part::Heading { content, .. } => {
                    let style = Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD);
                    let text = self.inlines(content, style);
                    self.wrap(&text, first, rest);
                }
                Part::Paragraph { content } => {
                    let text = self.inlines(content, text_primary());
                    self.wrap(&text, first, rest);
                }
                Part::List { start, items } => {
                    for (i, item) in items.iter().enumerate() {
                        let marker = match start {
                            Some(start) => format!("{}. ", start.saturating_add(i as u64)),
                            None => "\u{2022} ".to_string(),
                        };
                        let lead = if i == 0 { first } else { rest };
                        let under = format!("{rest}{}", " ".repeat(marker.chars().count()));
                        self.blocks(item, &format!("{lead}{marker}"), &under, false);
                    }
                }
                Part::Quote { blocks } => {
                    let bar = "\u{2502} ";
                    self.blocks(
                        blocks,
                        &format!("{first}{bar}"),
                        &format!("{rest}{bar}"),
                        spaced,
                    );
                }
                Part::Code { text } => {
                    for (i, line) in text.split('\n').enumerate() {
                        let line = glyphs(line, Style::default().fg(Color::Yellow), None);
                        self.cut(&line, if i == 0 { first } else { rest }, rest);
                    }
                }
                Part::Rule => {
                    let mut row = prefix(first);
                    let room = self.width.saturating_sub(row_width(&row));
                    row.extend(glyphs(
                        &"\u{2500}".repeat(room),
                        Style::default().fg(Color::DarkGray),
                        None,
                    ));
                    self.rows.push(row);
                }
            }
        }
    }

    fn inlines(&mut self, content: &[Inline], base: Style) -> Row {
        let mut text = Vec::new();
        for inline in content {
            match inline {
                Inline::Text(run) => text.extend(glyphs(&run.text, run_style(run, base), None)),
                Inline::Break => text.push(Glyph {
                    text: BREAK.into(),
                    width: 0,
                    style: base,
                    link: None,
                }),
                Inline::Link { content, .. } => {
                    let mut style = base.fg(Color::Cyan).add_modifier(Modifier::UNDERLINED);
                    if self.marked == Some(self.links) {
                        style = style.add_modifier(Modifier::REVERSED);
                    }
                    for run in content {
                        let style = run_style(run, style);
                        text.extend(glyphs(&run.text, style, Some(self.links)));
                    }
                    self.links += 1;
                }
            }
        }
        text
    }

    /// Wrap `text` at its spaces; a newline in it starts a row.
    fn wrap(&mut self, text: &[Glyph], first: &str, rest: &str) {
        for (n, line) in text.split(|glyph| glyph.text == BREAK).enumerate() {
            let mut row = prefix(if n == 0 { first } else { rest });
            let mut empty = true;
            let mut space: Option<Glyph> = None;
            for word in line.split_inclusive(|glyph| glyph.text == " ") {
                let (word, after) = match word.split_last() {
                    Some((last, word)) if last.text == " " => (word, Some(last.clone())),
                    _ => (word, None),
                };
                if !word.is_empty() {
                    let gap = usize::from(!empty && space.is_some());
                    if !empty && row_width(&row) + gap + row_width(word) > self.width {
                        self.rows.push(std::mem::replace(&mut row, prefix(rest)));
                    } else if gap == 1 {
                        row.extend(space.take());
                    }
                    empty = false;
                    for glyph in word {
                        if row_width(&row) + glyph.width > self.width {
                            self.rows.push(std::mem::replace(&mut row, prefix(rest)));
                        }
                        row.push(glyph.clone());
                    }
                    space = None;
                }
                space = after.or(space);
            }
            self.rows.push(row);
        }
    }

    /// Put `line` on as many rows as it needs, its spaces kept.
    fn cut(&mut self, line: &[Glyph], first: &str, rest: &str) {
        let mut row = prefix(first);
        for glyph in line {
            if row_width(&row) + glyph.width > self.width {
                self.rows.push(std::mem::replace(&mut row, prefix(rest)));
            }
            row.push(glyph.clone());
        }
        self.rows.push(row);
    }
}

fn prefix(text: &str) -> Row {
    glyphs(text, Style::default().fg(Color::DarkGray), None)
}

fn glyphs(text: &str, style: Style, link: Option<usize>) -> Row {
    drawn_clusters(&Span::raw(text))
        .map(|(cluster, width)| Glyph {
            text: cluster.to_string(),
            width,
            style,
            link,
        })
        .collect()
}

fn run_style(run: &Run, base: Style) -> Style {
    let mut style = base;
    if run.code {
        style = style.fg(Color::Yellow);
    }
    for (on, modifier) in [
        (run.strong, Modifier::BOLD),
        (run.emphasis, Modifier::ITALIC),
        (run.strike, Modifier::CROSSED_OUT),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    style
}

fn line(row: &[Glyph]) -> Line<'static> {
    let spans = row.chunk_by(|a, b| a.style == b.style).map(|part| {
        Span::styled(
            part.iter().map(|g| g.text.as_str()).collect::<String>(),
            part[0].style,
        )
    });
    Line::from(spans.collect::<Vec<_>>())
}

/// Where `row`, drawn from (`x`, `y`), shows links.
fn row_links(row: &[Glyph], x: u16, y: u16) -> Vec<(usize, Rect)> {
    let mut at = x;
    let mut found = Vec::new();
    for part in row.chunk_by(|a, b| a.link == b.link) {
        let width = u16::try_from(row_width(part)).unwrap_or(u16::MAX);
        if let Some(link) = part[0].link {
            found.push((link, Rect::new(at, y, width, 1)));
        }
        at = at.saturating_add(width);
    }
    found
}

/// Draw the open notice over `area`. Its buttons take a click, and `d` hides
/// it, only once a flushed frame shows them (`record_flushed_confirmation`),
/// which adds [`link_targets`] to the click targets.
pub(super) fn render_overlay(
    frame: &mut Frame,
    area: Rect,
    ui: &mut UiState,
) -> Option<ConfirmDrawing> {
    let open = ui.startup_notice.0.as_mut()?;
    open.link_rects.clear();
    let width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(4));
    // The borders and a column of margin on each side.
    let text_width = usize::from(width.saturating_sub(4)).max(1);
    let mut layout = Layout {
        width: text_width,
        rows: Vec::new(),
        links: 0,
        marked: open.link,
    };
    layout.blocks(&open.notice.blocks, "", "", true);
    let rows = layout.rows;
    let mut message: Vec<String> = open
        .message
        .iter()
        .flat_map(|message| crate::upgrade_dialog::wrap(message, text_width))
        .collect();

    // At most half the rows the text and it share, so a long address leaves
    // the notice on screen.
    let shared = usize::from(area.height.saturating_sub(7));
    if message.len() > (shared / 2).max(1) {
        message.truncate((shared / 2).max(1));
        if let Some(last) = message.last_mut() {
            while drawn_width(last) >= text_width {
                last.pop();
            }
            last.push('\u{2026}');
        }
    }

    // Below the text: an empty row, what opening a link did, the keys, the
    // buttons.
    let footer = u16::try_from(message.len())
        .unwrap_or(u16::MAX)
        .saturating_add(3);
    let height = u16::try_from(rows.len())
        .unwrap_or(u16::MAX)
        .saturating_add(footer)
        .saturating_add(2)
        .min(area.height.saturating_sub(2));
    let popup = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let text_height = height.saturating_sub(footer + 2);
    let visible = usize::from(text_height);

    if std::mem::take(&mut open.reveal)
        && let Some(at) = rows
            .iter()
            .position(|row| row.iter().any(|g| g.link.is_some() && g.link == open.link))
        && !(open.scroll..open.scroll + visible).contains(&at)
    {
        open.scroll = at.saturating_sub(visible / 2);
    }
    open.scroll = open.scroll.min(rows.len().saturating_sub(visible));
    let above = open.scroll;
    let below = rows.len().saturating_sub(above + visible);

    frame.render_widget(Clear, popup);
    let accent = Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD);
    let mut block = Block::default()
        .title(format!(" {} ", startup_notice::TITLE))
        .title_style(accent)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));
    let cue = match (above, below) {
        (0, 0) => None,
        (above, 0) => Some(format!(" \u{2191} {above} more ")),
        (0, below) => Some(format!(" \u{2193} {below} more ")),
        (above, below) => Some(format!(
            " \u{2191} {above} more \u{00b7} \u{2193} {below} more "
        )),
    };
    let scrolls = cue.is_some();
    if let Some(cue) = cue {
        block = block.title_bottom(Line::styled(cue, accent));
    }
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let text = Rect {
        x: inner.x.saturating_add(1),
        width: inner.width.saturating_sub(2),
        height: text_height,
        ..inner
    };
    for (row, y) in rows.iter().skip(above).zip(text.top()..text.bottom()) {
        frame.render_widget(
            Paragraph::new(line(row)),
            Rect {
                y,
                height: 1,
                ..text
            },
        );
        open.link_rects.extend(row_links(row, text.x, y));
    }

    // The buttons are on the last row whatever the height, the keys above
    // them, and what a link did above those, each while there is room.
    let mut keys = Vec::new();
    if scrolls {
        keys.push("j/k scroll");
    }
    if !open.links.is_empty() {
        keys.push("Tab next link");
    }
    if open.link.is_some() {
        keys.push("Enter open link");
    }
    let dim = Style::default().fg(Color::DarkGray);
    let mut under: Vec<Line<'static>> = message
        .into_iter()
        .map(|part| Line::styled(part, text_primary()))
        .collect();
    under.push(Line::styled(keys.join(" \u{b7} "), dim));
    for (n, part) in under.into_iter().rev().enumerate() {
        let up = u16::try_from(n).unwrap_or(u16::MAX).saturating_add(2);
        if inner.height >= up {
            let y = inner.bottom() - up;
            frame.render_widget(
                Paragraph::new(part),
                Rect {
                    y,
                    height: 1,
                    ..text
                },
            );
        }
    }
    let buttons = [
        Button::new(
            startup_notice::DISMISS,
            "Esc",
            Action::StartupNoticeClose { hide: false },
            true,
        ),
        Button::new(
            startup_notice::DONT_SHOW_AGAIN,
            "d",
            Action::StartupNoticeClose { hide: true },
            true,
        ),
    ];
    let drawn = if inner.height > 0 {
        let row = Rect {
            y: inner.bottom() - 1,
            height: 1,
            ..inner
        };
        render_confirm_buttons(frame, &buttons, row)
    } else {
        Vec::new()
    };
    // `d` is the one choice that lasts, so it counts only where its button is
    // shown whole.
    let hide = drawn
        .get(1)
        .map(|(_, rect, label)| (rect.x, Some(rect.y), label.clone()))
        .unwrap_or((inner.x, None, String::new()));
    Some(ConfirmDrawing {
        buttons: drawn,
        choices: ConfirmChoices {
            inner,
            cells: vec![hide],
        },
    })
}

#[cfg(test)]
#[path = "ui_startup_notice_tests.rs"]
mod tests;

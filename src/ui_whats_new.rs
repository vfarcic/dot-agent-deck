//! PRD #2905: the TUI's What's new — the footer hint after an upgrade, the
//! list overlay, and Ask your agent about the whole list.
//!
//! The entries, the range and the seen-state are `crate::whats_new`'s, which
//! the desktop app reads too, so dismissing the list in either client keeps it
//! dismissed in both. This module only shows them:
//!
//! - at startup [`launch`] records the running version and, when a list is
//!   due, puts the hint in the footer: `What's new in DOT Deck v<running>
//!   since v<from>.` with `[What's new W]` and `[Dismiss H]`;
//! - `W` ([`KbAction::WhatsNew`]) opens the list at any time, from command
//!   mode or Help. While the hint shows it lists what is due; otherwise it
//!   lists what changed since the version run before this one, as
//!   `dot-agent-deck whats-new` does. Closing it, however it was opened (its
//!   `Dismiss` button, Escape, `q`, `W` or `H`), marks the list seen through
//!   the running version, as the desktop app's does;
//! - `H` ([`KbAction::DismissWhatsNew`]) dismisses the hint without opening
//!   the list;
//! - `a` in the list ([`ask`]) closes it as closing it would and opens the New
//!   Agent form showing only Command ([`ask_form`]), pre-filled with the
//!   deck's default or last agent ([`whats_new::ask_command`]). Submitting it
//!   starts a plain agent named [`whats_new::ASK_AGENT_NAME`] in a folder of
//!   the deck's own ([`whats_new::ask_dir`]), seeded with
//!   [`whats_new::ask_seed_for_notes`] of the whole list; Escape starts
//!   nothing. With no usable folder the form says so
//!   ([`whats_new::ASK_NO_FOLDER`]) and starts nothing, as on a deck in a
//!   cluster ([`whats_new::ASK_NOT_IN_A_CLUSTER`]). The list has no
//!   selection: it shows every item in full and scrolls when it is taller than
//!   its popup.

use super::*;
use crate::whats_new::{self, ReleaseNotes, Since, WhatsNewState};

/// The widest the list grows.
const POPUP_MAX_WIDTH: u16 = 100;

/// What's new's part of the TUI's state.
#[derive(Debug, Default)]
pub(super) struct WhatsNewUi {
    /// The version What's new treats as running, once [`launch`] knew it.
    running: Option<semver::Version>,
    /// The range of the list due at startup, while its hint shows.
    hint: Option<Since>,
    /// The list, while it is open.
    list: Option<List>,
}

#[cfg(test)]
impl WhatsNewUi {
    /// With a list due, for the startup notice's tests.
    pub(super) fn with_hint(since: Since, running: &str) -> Self {
        Self {
            running: whats_new::parse_version(running),
            hint: Some(since),
            list: None,
        }
    }
}

#[derive(Debug)]
struct List {
    notes: Vec<ReleaseNotes>,
    /// How many of the list's rows are scrolled off the top. The overlay
    /// clamps it to the last screenful when it draws, so a press past the end
    /// is not owed back.
    scroll: std::cell::Cell<usize>,
    /// The range the list covers, for its first line and its empty state.
    since: Since,
    opened_at: std::time::Instant,
}

/// Record this launch in the shared seen-state and show the hint when a list
/// is due. Runs before the star reminder counts the launch, which is one of
/// the signs that an earlier version ran.
pub(super) fn launch(ui: &mut UiState) {
    let Some(launch) = whats_new::launch() else {
        return;
    };
    if let Some(problem) = &launch.problem {
        tracing::warn!("What's new: {problem}");
    }
    ui.whats_new.hint = launch.due.map(|due| due.since);
    ui.whats_new.running = Some(launch.running);
}

/// The hint's sentence, while it shows. It waits behind the startup notice
/// (PRD #2974), so the two are never on screen together.
pub(super) fn hint_sentence(ui: &UiState) -> Option<String> {
    if startup_notice_view::is_open(ui) {
        return None;
    }
    let since = ui.whats_new.hint.as_ref()?;
    let running = ui.whats_new.running.as_ref()?;
    Some(match since {
        Since::After(from) => format!("What's new in DOT Deck v{running} since v{from}."),
        Since::RunningOnly | Since::Beginning => format!("What's new in DOT Deck v{running}."),
    })
}

/// Whether the footer shows the hint.
pub(super) fn hint_shown(ui: &UiState) -> bool {
    hint_sentence(ui).is_some()
}

/// Whether the hint's keys act in `mode`: command mode and the list itself.
/// Elsewhere a text field, the pane or a dialog has them.
pub(super) fn keys_act(mode: UiMode) -> bool {
    matches!(mode, UiMode::Normal | UiMode::WhatsNew)
}

fn footer_buttons(keybindings: &KeybindingConfig, keys: bool) -> [Button; 2] {
    let shortcut = |action| {
        if keys {
            button_shortcut_label(keybindings, action)
        } else {
            String::new()
        }
    };
    [
        Button::new(
            "What's new",
            shortcut(KbAction::WhatsNew),
            Action::OpenWhatsNew,
            true,
        ),
        Button::new(
            "Dismiss",
            shortcut(KbAction::DismissWhatsNew),
            Action::DismissWhatsNew,
            true,
        ),
    ]
}

fn footer_buttons_width(keybindings: &KeybindingConfig, keys: bool) -> u16 {
    let buttons = footer_buttons(keybindings, keys);
    buttons
        .iter()
        .map(|b| b.display_label().chars().count() as u16)
        .sum::<u16>()
        + buttons.len() as u16
}

/// How many footer rows the hint takes at `width`: none, one, or two when its
/// sentence and buttons do not fit side by side.
pub(super) fn footer_rows(ui: &UiState, keys: bool, width: u16) -> u16 {
    let Some(sentence) = hint_sentence(ui) else {
        return 0;
    };
    let sentence = unicode_width::UnicodeWidthStr::width(sentence.as_str());
    let buttons = usize::from(footer_buttons_width(&ui.keybindings, keys));
    if sentence + buttons <= usize::from(width) {
        1
    } else {
        2
    }
}

/// Draw the hint's row(s) in `area`, answering the buttons' click targets.
pub(super) fn render_footer(
    frame: &mut Frame,
    ui: &UiState,
    keys: bool,
    area: Rect,
) -> Vec<(Action, Rect)> {
    let Some(sentence) = hint_sentence(ui) else {
        return Vec::new();
    };
    frame.render_widget(Clear, area);
    let buttons = footer_buttons(&ui.keybindings, keys);
    let text_area = if area.height >= 2 {
        Rect { height: 1, ..area }
    } else {
        Rect {
            width: area
                .width
                .saturating_sub(footer_buttons_width(&ui.keybindings, keys)),
            ..area
        }
    };
    frame.render_widget(
        Paragraph::new(Line::styled(
            sentence,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        text_area,
    );
    let button_row = Rect {
        y: area.y + area.height.saturating_sub(1),
        height: 1,
        ..area
    };
    render_right_aligned_buttons(frame, &buttons, button_row)
}

/// Open the list: what is due while the hint shows, otherwise what changed
/// since the version run before this one.
pub(super) fn open(ui: &mut UiState) {
    let Some(running) = ui.whats_new.running.clone() else {
        ui.status_message = Some((
            "What's new is not available: this build does not know its own version.".to_string(),
            std::time::Instant::now(),
        ));
        return;
    };
    let file = match whats_new::entries() {
        Ok(file) => file,
        Err(e) => {
            ui.status_message = Some((format!("What's new: {e}"), std::time::Instant::now()));
            return;
        }
    };
    let since = match ui.whats_new.hint.clone() {
        Some(since) => since,
        None => WhatsNewState::load().default_since(&running),
    };
    ui.whats_new.list = Some(List {
        notes: whats_new::select(&file, &since, &running),
        scroll: Default::default(),
        since,
        opened_at: std::time::Instant::now(),
    });
    ui.mode = UiMode::WhatsNew;
}

/// Close the list and dismiss it: however it was opened, closing marks the
/// list seen through the running version and takes the hint down, as the
/// desktop app's Dismiss does.
pub(super) fn close(ui: &mut UiState) {
    let list = ui.whats_new.list.take();
    if ui.mode == UiMode::WhatsNew {
        ui.mode = UiMode::Normal;
    }
    if list.is_some() {
        dismiss(ui);
    }
}

/// Take the hint down and mark the list seen through the running version, in
/// the state both clients share.
pub(super) fn dismiss(ui: &mut UiState) {
    ui.whats_new.hint = None;
    let Some(running) = ui.whats_new.running.clone() else {
        return;
    };
    if let Err(e) = WhatsNewState::load().dismiss(&running) {
        ui.status_message = Some((format!("What's new: {e}"), std::time::Instant::now()));
    }
}

/// How far PageUp/PageDown move the list.
const PAGE: isize = 10;

/// Scroll the list by this many rows; the next draw clamps it.
pub(super) fn scroll(ui: &mut UiState, by: isize) {
    if let Some(list) = ui.whats_new.list.as_mut() {
        let scroll = list.scroll.get_mut();
        *scroll = scroll.saturating_add_signed(by);
    }
}

/// Ask your agent about the whole open list: close it (which dismisses it, as
/// any close does) and open [`ask_form`], seeded with
/// `whats_new::ask_seed_for_notes` of every entry the list showed. Nothing
/// happens while the list is closed or empty, where Ask your agent is not
/// offered.
pub(super) fn ask(ui: &mut UiState) {
    let dir = if ui.deck_in_cluster == Some(true) {
        Err(whats_new::ASK_NOT_IN_A_CLUSTER)
    } else {
        whats_new::ask_dir()
    };
    ask_in(ui, dir)
}

/// [`ask`] with the folder `ask_dir` answered.
fn ask_in(ui: &mut UiState, dir: Result<PathBuf, &'static str>) {
    let Some(list) = ui.whats_new.list.as_ref() else {
        return;
    };
    let seed = whats_new::ask_seed_for_notes(&list.notes);
    if seed.is_empty() {
        return;
    }
    // The deck's last command, read as the `Ctrl+n` form reads it; with a
    // default configured that form's answer is the default, which wins here too.
    let default_command = ui.config.default_command.trim();
    let last_command = form_seed_command_or(ui, default_command);
    let command = whats_new::ask_command(Some(default_command), Some(&last_command));
    close(ui);
    ui.new_pane_form = Some(ask_form(dir, command, seed));
    ui.mode = UiMode::NewPaneForm;
}

/// The New Agent form Ask your agent opens, in the desktop app's words: only
/// Command shows, and the agent is a plain one in `dir`, seeded with `seed`.
/// With no `dir` the form gives the reason and cannot be submitted.
pub(super) fn ask_form(
    dir: Result<PathBuf, &'static str>,
    command: String,
    seed: String,
) -> NewPaneFormState {
    let refusal = dir.as_ref().err().copied();
    NewPaneFormState::new_command_only(
        dir.unwrap_or_default(),
        whats_new::ASK_AGENT_NAME.to_string(),
        command.clone(),
        FormPreset {
            title: "Ask your agent about what's new",
            intro: whats_new::ASK_INTRO,
            default_command: command,
            seed,
            refusal,
        },
    )
}

/// Whether `key` is the list's own key or the dismiss key, as configured:
/// either one closes the open list.
fn closes(kb: &KeybindingConfig, key: &KeyEvent) -> bool {
    kb.matches(KbAction::WhatsNew, key) || kb.matches(KbAction::DismissWhatsNew, key)
}

/// Keys while the list is open: `j`/`k`, the arrows and PageUp/PageDown
/// scroll, `a` asks your agent about the whole list, and Escape, `q`, the
/// dismiss key or the list's own key close it; Ctrl+C keeps its PRD #40 safety
/// net. The two configured keys win over a fixed one they were rebound to, as
/// in the restart notice's list. A closing key first pressed before the list
/// opened does nothing: `W` held to open the list would close it again, and
/// closing marks it seen.
pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState, kb: &KeybindingConfig) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        ui.whats_new.list = None;
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    let held = ui
        .whats_new
        .list
        .as_ref()
        .is_some_and(|list| key_held_since_before(ui, list.opened_at));
    match key.code {
        _ if closes(kb, &key) && held => Action::Continue,
        _ if closes(kb, &key) => Action::CloseWhatsNew,
        KeyCode::Esc | KeyCode::Char('q') if held => Action::Continue,
        KeyCode::Esc | KeyCode::Char('q') => Action::CloseWhatsNew,
        KeyCode::Down | KeyCode::Char('j') => Action::WhatsNewScroll(1),
        KeyCode::Up | KeyCode::Char('k') => Action::WhatsNewScroll(-1),
        KeyCode::PageDown => Action::WhatsNewScroll(PAGE),
        KeyCode::PageUp => Action::WhatsNewScroll(-PAGE),
        KeyCode::Char('a') => Action::AskWhatsNew,
        _ => Action::Continue,
    }
}

/// How far the open list is scrolled; 0 when none is open.
pub(super) fn list_scroll(ui: &UiState) -> usize {
    ui.whats_new
        .list
        .as_ref()
        .map_or(0, |list| list.scroll.get())
}

/// Put back what [`list_scroll`] answered, after a drawing that only measures.
pub(super) fn set_list_scroll(ui: &UiState, scroll: usize) {
    if let Some(list) = ui.whats_new.list.as_ref() {
        list.scroll.set(scroll);
    }
}

/// Draw the open list over `area`, answering its buttons' click targets.
pub(super) fn render_overlay(frame: &mut Frame, area: Rect, ui: &UiState) -> Vec<(Action, Rect)> {
    match (ui.whats_new.list.as_ref(), ui.whats_new.running.as_ref()) {
        (Some(list), Some(running)) => {
            let (targets, scroll) = render_list(
                frame,
                area,
                &list.notes,
                &list.since,
                running,
                list.scroll.get(),
                &ui.keybindings,
            );
            list.scroll.set(scroll);
            targets
        }
        _ => Vec::new(),
    }
}

fn clean(text: &str) -> String {
    crate::untrusted_text::strip_control_and_bidi(text, false)
}

/// The list's rows at `width` columns: each release as a heading, then its
/// [`ReleaseNotes::sections`]: its removals first, then its new and changed
/// items, each group under its own heading. Every item is wrapped whole, then what to use instead when there is something, then the
/// docs command that explains it, as the desktop app's dialog shows them.
fn list_rows(notes: &[ReleaseNotes], width: usize) -> Vec<Line<'static>> {
    const INDENT: &str = "     ";
    let heading = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let section = Style::default().fg(Color::Yellow);
    let dim = Style::default().fg(Color::DarkGray);
    let text_width = width.saturating_sub(INDENT.len() + 1).max(1);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (n, release) in notes.iter().enumerate() {
        if n > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::styled(format!(" v{}", release.version), heading));
        for (title, entries) in release.sections() {
            lines.push(Line::styled(format!("  {title}"), section));
            for entry in entries {
                let mut push = |text: &str, first: &str, style: Style| {
                    let rows = crate::upgrade_dialog::wrap(text, text_width);
                    for (row, part) in rows.into_iter().enumerate() {
                        let lead = if row == 0 { first } else { INDENT };
                        lines.push(Line::styled(format!("{lead}{part}"), style));
                    }
                };
                push(&clean(&entry.text), "   \u{2022} ", Style::default());
                if let Some(instead) = &entry.instead {
                    let instead = format!("Instead: {}", clean(instead));
                    push(&instead, INDENT, Style::default());
                }
                let docs = format!("Docs: dot-agent-deck docs {}", clean(&entry.page));
                push(&docs, INDENT, dim);
            }
        }
    }
    lines
}

/// The list in its popup, titled as the desktop app's dialog is, with the
/// same `Since v<from>` line under the title for a range after a version. It
/// shows `scroll` rows further down, clamped to the last screenful; while
/// rows are hidden the bottom border says how many there are above and below
/// and the key line offers `j/k scroll`. With no releases it says what
/// `whats_new::empty_message` says, the words every client uses. Its buttons
/// are `[Ask your agent a]`, offered while there is something to ask about,
/// and `[Dismiss <key>]`, the dismiss key in `kb`. A fixed key that `kb` gives
/// to closing the list ([`closes`]) is not named: scrolling is offered by the
/// next pair of keys that still scrolls, and Ask your agent by its button.
/// Answers the buttons' click targets and the clamped scroll.
pub(super) fn render_list(
    frame: &mut Frame,
    area: Rect,
    notes: &[ReleaseNotes],
    since: &Since,
    running: &semver::Version,
    scroll: usize,
    kb: &KeybindingConfig,
) -> (Vec<(Action, Rect)>, usize) {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(4));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let dim = Style::default().fg(Color::DarkGray);

    let (since_line, lines) = if notes.is_empty() {
        let empty = whats_new::empty_message(since, running);
        (None, vec![Line::from(format!("  {}", clean(&empty)))])
    } else {
        let since_line = match since {
            Since::After(from) => Some(format!(" Since v{from}")),
            Since::RunningOnly | Since::Beginning => None,
        };
        (since_line, list_rows(notes, inner_width))
    };

    // Two rows below the list: the keys, then the buttons.
    const FOOTER: u16 = 2;
    let header = u16::from(since_line.is_some());
    let wanted = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(header + FOOTER + 2);
    let popup_height = wanted.min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(popup_width) / 2;
    let y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup = Rect::new(x, y, popup_width, popup_height);

    let list_height = popup_height.saturating_sub(header + FOOTER + 2);
    let visible = usize::from(list_height);
    let scroll = scroll.min(lines.len().saturating_sub(visible));
    let below = lines.len().saturating_sub(scroll + visible);
    let scrolls = scroll > 0 || below > 0;

    frame.render_widget(Clear, popup);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(" What's new in DOT Deck ")
        .border_style(Style::default().fg(Color::Cyan));
    if scrolls {
        let cue = match (scroll, below) {
            (above, 0) => format!(" \u{2191} {above} more "),
            (0, below) => format!(" \u{2193} {below} more "),
            (above, below) => format!(" \u{2191} {above} more \u{00b7} \u{2193} {below} more "),
        };
        block = block.title_bottom(Line::styled(
            cue,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height < FOOTER || inner.width == 0 {
        return (Vec::new(), scroll);
    }

    if let Some(since_line) = since_line
        && inner.height > FOOTER
    {
        let row = Rect { height: 1, ..inner };
        frame.render_widget(Paragraph::new(Line::styled(since_line, dim)), row);
    }
    if visible > 0 {
        let shown: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(visible).collect();
        let rows = Rect {
            y: inner.y + header,
            height: list_height,
            ..inner
        };
        frame.render_widget(Paragraph::new(shown), rows);
    }
    let keys_row = Rect {
        y: inner.y + inner.height - FOOTER,
        height: 1,
        ..inner
    };
    let free = |code| !closes(kb, &KeyEvent::new(code, KeyModifiers::NONE));
    let scroll_keys = [
        (KeyCode::Char('j'), KeyCode::Char('k'), "j/k scroll"),
        (KeyCode::Down, KeyCode::Up, "\u{2193}/\u{2191} scroll"),
        (KeyCode::PageDown, KeyCode::PageUp, "PgDn/PgUp scroll"),
    ];
    let ask_key = if free(KeyCode::Char('a')) { "a" } else { "" };
    let mut keys = Vec::new();
    if scrolls {
        let offered = scroll_keys
            .into_iter()
            .find(|(down, up, _)| free(*down) && free(*up));
        keys.extend(offered.map(|(_, _, words)| words));
    }
    if !notes.is_empty() && !ask_key.is_empty() {
        keys.push("a ask your agent");
    }
    keys.push("Esc dismiss");
    let keys = format!(" {}", keys.join(" \u{00b7} "));
    frame.render_widget(Paragraph::new(Line::styled(keys, dim)), keys_row);
    let buttons = [
        Button::new(
            "Ask your agent",
            ask_key,
            Action::AskWhatsNew,
            !notes.is_empty(),
        ),
        Button::new(
            whats_new::DISMISS_LABEL,
            button_shortcut_label(kb, KbAction::DismissWhatsNew),
            Action::CloseWhatsNew,
            true,
        ),
    ];
    let button_row = Rect {
        y: inner.y + inner.height - 1,
        height: 1,
        ..inner
    };
    (
        render_modal_button_row(frame, &buttons, button_row, 1),
        scroll,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whats_new::Entry;

    fn v(text: &str) -> semver::Version {
        semver::Version::parse(text).unwrap()
    }

    fn screen(buffer: &ratatui::buffer::Buffer) -> String {
        let area = buffer.area();
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn one_item_list() -> List {
        List {
            notes: vec![ReleaseNotes {
                version: v("2.0.0"),
                entries: vec![Entry {
                    kind: whats_new::EntryKind::New,
                    text: "A new view.".into(),
                    page: "dashboard".into(),
                    instead: None,
                }],
            }],
            scroll: Default::default(),
            since: Since::After(v("1.0.0")),
            opened_at: std::time::Instant::now(),
        }
    }

    /// Scenario: an empty list names its range in the words the CLI and the
    /// desktop app use, its close button reads Dismiss, and it offers no Ask
    /// your agent to press.
    #[test]
    fn whats_new_tui_001_an_empty_list_names_its_range_and_offers_dismiss() {
        let kb = KeybindingConfig::default();
        for (since, want) in [
            (Since::After(v("1.0.0")), "Nothing new since v1.0.0."),
            (Since::RunningOnly, "Nothing new in v2.0.0."),
        ] {
            let text = screen(&draw_to_buffer(80, 12, |frame| {
                let area = frame.area();
                render_list(frame, area, &[], &since, &v("2.0.0"), 0, &kb);
            }));
            assert!(text.contains(want), "{want:?} missing:\n{text}");
            assert!(text.contains("[Dismiss H]"), "{text}");
            assert!(!text.contains("[Close]"), "{text}");
            assert!(text.contains("Esc dismiss"), "{text}");
        }
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.whats_new.list = Some(List {
            notes: Vec::new(),
            scroll: Default::default(),
            since: Since::RunningOnly,
            opened_at: std::time::Instant::now(),
        });
        ui.mode = UiMode::WhatsNew;
        ask_in(&mut ui, Ok(std::env::temp_dir()));
        assert!(
            ui.new_pane_form.is_none(),
            "an empty list has nothing to ask"
        );
        assert_eq!(ui.mode, UiMode::WhatsNew);
    }

    /// Scenario: `a` on the list closes it and opens the form with only Command
    /// to fill in, for a plain agent named `whats-new` in the folder it was
    /// given, seeded with every entry of every release. Command holds the
    /// configured default, else the last command when that is an agent, else
    /// Claude Code. With no folder, or on a deck in a cluster, the form says why
    /// and Enter starts nothing.
    #[test]
    fn whats_new_tui_002_ask_opens_a_command_only_form_for_the_whole_list() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut list = one_item_list();
        list.notes.push(ReleaseNotes {
            version: v("1.5.0"),
            entries: vec![Entry {
                kind: whats_new::EntryKind::Removed,
                text: "The old view is removed.".into(),
                page: "dashboard".into(),
                instead: Some("the new view".into()),
            }],
        });
        ui.whats_new.list = Some(list);
        ui.mode = UiMode::WhatsNew;

        let dir = std::env::temp_dir();
        ask_in(&mut ui, Ok(dir.clone()));
        assert!(ui.whats_new.list.is_none(), "the list closed");
        assert_eq!(ui.mode, UiMode::NewPaneForm);
        let form = ui.new_pane_form.as_ref().expect("the form opened");
        assert_eq!(form.visible_fields(), vec![FormField::Command]);
        assert_eq!(form.dir, dir);
        assert_eq!(form.name, whats_new::ASK_AGENT_NAME);
        assert_eq!(form.command, "claude");
        let req = build_new_pane_request(form, "");
        let seed = req.seed_prompt.expect("seeded");
        assert!(seed.contains("A new view.") && seed.contains("The old view is removed."));
        assert!(req.orchestration_config.is_none() && req.authoring_kind.is_none());

        // With no `default_command` the form offers the last command when it is
        // an agent's, and starts it when Command is left blank.
        for (default, last, offered) in [
            ("", "codex --model x", "codex --model x"),
            ("  ", "codex", "codex"),
            ("", "bash", "claude"),
            ("opencode", "codex", "opencode"),
        ] {
            ui.config.default_command = default.into();
            ui.last_command = Some(last.into());
            ui.whats_new.list = Some(one_item_list());
            ui.mode = UiMode::WhatsNew;
            ask_in(&mut ui, Ok(dir.clone()));
            let form = ui.new_pane_form.as_mut().expect("the form opened");
            assert_eq!(form.command, offered, "default {default:?}, last {last:?}");
            form.command.clear();
            assert_eq!(build_new_pane_request(form, default).command, offered);
        }

        ui.whats_new.list = Some(one_item_list());
        ui.mode = UiMode::WhatsNew;
        ui.new_pane_form = None;
        ask_in(&mut ui, Err(whats_new::ASK_NO_FOLDER));
        let form = ui.new_pane_form.as_ref().expect("the form opened");
        assert_eq!(form.refusal(), Some(whats_new::ASK_NO_FOLDER));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let action = handle_new_pane_form_key(enter, &mut ui);
        assert!(matches!(action, Action::Continue), "nothing starts");
        assert_eq!(ui.mode, UiMode::NewPaneForm, "the form stays open");

        // PRD #2662: a deck in a cluster has no folder of this machine's.
        ui.deck_in_cluster = Some(true);
        ui.whats_new.list = Some(one_item_list());
        ui.mode = UiMode::WhatsNew;
        ask(&mut ui);
        let form = ui.new_pane_form.as_ref().expect("the form opened");
        assert_eq!(form.refusal(), Some(whats_new::ASK_NOT_IN_A_CLUSTER));
        let action = handle_new_pane_form_key(enter, &mut ui);
        assert!(matches!(action, Action::Continue), "nothing starts");
    }

    /// Scenario: on the Ask your agent form Tab and Shift+Tab stay on Command,
    /// typing edits it, and left blank it still starts the default agent with
    /// the form's seed.
    #[test]
    fn whats_new_tui_003_only_the_command_is_editable() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let dir = std::env::temp_dir();
        ui.new_pane_form = Some(ask_form(Ok(dir.clone()), "claude".into(), "seed".into()));
        ui.mode = UiMode::NewPaneForm;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for code in [KeyCode::Tab, KeyCode::BackTab] {
            handle_new_pane_form_key(key(code), &mut ui);
            let form = ui.new_pane_form.as_ref().unwrap();
            assert_eq!(form.focused, FormField::Command);
        }
        handle_new_pane_form_key(key(KeyCode::Char('x')), &mut ui);
        assert_eq!(ui.new_pane_form.as_ref().unwrap().command, "claudex");
        for _ in 0.."claudex".len() {
            handle_new_pane_form_key(key(KeyCode::Backspace), &mut ui);
        }
        let Action::SpawnPane(req) = handle_new_pane_form_key(key(KeyCode::Enter), &mut ui) else {
            panic!("Enter starts the agent");
        };
        assert_eq!(req.dir, dir);
        assert_eq!(req.name, whats_new::ASK_AGENT_NAME);
        assert_eq!(
            req.command, "claude",
            "a blank Command starts the default agent"
        );
        assert_eq!(req.seed_prompt.as_deref(), Some("seed"));
        assert_eq!(ui.mode, UiMode::Normal);
    }

    /// Scenario: in a list taller than its popup `j` and PageDown scroll down
    /// and `k` back up, and presses past the end are clamped by the next draw,
    /// so a single `k` then moves the list again.
    #[test]
    fn whats_new_tui_004_scrolling_past_the_end_is_not_owed_back() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let mut list = one_item_list();
        let entry = list.notes[0].entries[0].clone();
        list.notes[0].entries = vec![entry; 20];
        ui.whats_new.list = Some(list);
        ui.whats_new.running = Some(v("2.0.0"));
        ui.mode = UiMode::WhatsNew;
        let kb = KeybindingConfig::default();
        let press = |ui: &mut UiState, code| {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            let Action::WhatsNewScroll(by) = handle_key(key, ui, &kb) else {
                panic!("{code:?} scrolls");
            };
            scroll(ui, by);
            let text = screen(&draw_to_buffer(80, 20, |frame| {
                let area = frame.area();
                render_overlay(frame, area, ui);
            }));
            (ui.whats_new.list.as_ref().unwrap().scroll.get(), text)
        };
        let (at, text) = press(&mut ui, KeyCode::Char('j'));
        assert_eq!(at, 1);
        assert!(
            text.contains("\u{2191} 1 more \u{00b7} \u{2193} "),
            "{text}"
        );
        assert_eq!(press(&mut ui, KeyCode::PageDown).0, 11);
        for _ in 0..9 {
            press(&mut ui, KeyCode::PageDown);
        }
        let (end, text) = press(&mut ui, KeyCode::PageDown);
        assert!(!text.contains('\u{2193}'), "nothing below the end:\n{text}");
        assert_eq!(press(&mut ui, KeyCode::Up).0, end - 1);
    }

    /// Scenario: `W` opens the list and stays down. Its repeats, the first of
    /// them 600 ms later, do not close the list; once it has been let go, `W`
    /// does. `Esc` closes a list that has only just opened.
    #[test]
    fn whats_new_tui_006_holding_the_key_that_opens_the_list_does_not_close_it() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        let kb = KeybindingConfig::default();
        // A due list, so opening it reads no state file.
        ui.whats_new.running = Some(v("2.0.0"));
        ui.whats_new.hint = Some(Since::After(v("1.0.0")));
        let w = KeyEvent::new(KeyCode::Char('W'), KeyModifiers::SHIFT);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let press = |ui: &mut UiState, key| {
            observe_key_press(ui, &key, std::time::Instant::now());
            handle_key(key, ui, &kb)
        };
        // Let time pass, as far as the list and the key can tell.
        let pass = |ui: &mut UiState, by: std::time::Duration| {
            ui.whats_new.list.as_mut().expect("the list").opened_at -= by;
            let key = ui.key_press.as_mut().expect("a key arrived");
            key.began -= by;
            key.last -= by;
        };

        observe_key_press(&mut ui, &w, std::time::Instant::now());
        open(&mut ui);
        pass(&mut ui, std::time::Duration::from_millis(600));
        for _ in 0..30 {
            assert!(
                matches!(press(&mut ui, w), Action::Continue),
                "a held `W` closed the list"
            );
            pass(&mut ui, std::time::Duration::from_millis(33));
        }

        pass(&mut ui, crate::trust_prompt::HELD_KEY_GAP);
        assert!(matches!(press(&mut ui, w), Action::CloseWhatsNew));

        open(&mut ui);
        assert!(matches!(press(&mut ui, esc), Action::CloseWhatsNew));
    }

    /// Scenario: with the dismiss key or the list's own key rebound to one of
    /// the list's fixed keys, that key closes the list, and the key line and
    /// the buttons no longer offer it for anything else; the other fixed keys
    /// still work.
    #[test]
    fn whats_new_tui_005_a_rebound_key_wins_over_the_lists_fixed_keys() {
        let draw = |kb: &KeybindingConfig| {
            let mut ui = UiState::new(DashboardConfig::default(), kb.clone());
            let mut list = one_item_list();
            let entry = list.notes[0].entries[0].clone();
            list.notes[0].entries = vec![entry; 20];
            ui.whats_new.list = Some(list);
            ui.whats_new.running = Some(v("2.0.0"));
            ui.mode = UiMode::WhatsNew;
            let text = screen(&draw_to_buffer(80, 20, |frame| {
                let area = frame.area();
                render_overlay(frame, area, &ui);
            }));
            (ui, text)
        };
        for action in ["whats_new", "dismiss_whats_new"] {
            for (bound, code, line, ask) in [
                (
                    "j",
                    KeyCode::Char('j'),
                    " \u{2193}/\u{2191} scroll \u{00b7} a ask your agent \u{00b7} Esc dismiss",
                    "[Ask your agent a]",
                ),
                (
                    "k",
                    KeyCode::Char('k'),
                    " \u{2193}/\u{2191} scroll \u{00b7} a ask your agent \u{00b7} Esc dismiss",
                    "[Ask your agent a]",
                ),
                (
                    "a",
                    KeyCode::Char('a'),
                    " j/k scroll \u{00b7} Esc dismiss",
                    "[Ask your agent]",
                ),
                (
                    "q",
                    KeyCode::Char('q'),
                    " j/k scroll \u{00b7} a ask your agent \u{00b7} Esc dismiss",
                    "[Ask your agent a]",
                ),
            ] {
                // The dashboard's own `j`, `k` and `a` go first when two actions
                // share a key, so the user has freed them.
                let (kb, warnings) = KeybindingConfig::from_toml_str(&format!(
                    "[dashboard]\nmove_down = \"\"\nmove_up = \"\"\nrestart_notice = \"\"\n\
                     {action} = \"{bound}\"\n"
                ))
                .expect("the keys parse");
                assert!(warnings.is_empty(), "{warnings:?}");
                let case = format!("{action} = {bound:?}");
                let (mut ui, text) = draw(&kb);
                let mut press =
                    |code| handle_key(KeyEvent::new(code, KeyModifiers::NONE), &mut ui, &kb);
                assert!(matches!(press(code), Action::CloseWhatsNew), "{case}");
                assert!(matches!(press(KeyCode::Down), Action::WhatsNewScroll(1)));
                assert!(matches!(press(KeyCode::Esc), Action::CloseWhatsNew));
                if bound != "a" {
                    assert!(matches!(press(KeyCode::Char('a')), Action::AskWhatsNew));
                }
                assert!(text.contains(line), "{case}:\n{text}");
                assert!(text.contains(ask), "{case}:\n{text}");
                if action == "dismiss_whats_new" {
                    assert!(text.contains("[Dismiss "), "{case}:\n{text}");
                    assert!(!text.contains("[Dismiss H]"), "{case}:\n{text}");
                }
            }
        }
    }
}

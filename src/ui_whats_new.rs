//! PRD #2905: the TUI's What's new — the footer hint after an upgrade, the
//! list overlay, and Ask your agent on one of its items.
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
//! - `a` in the list starts the deck's default agent in the home folder,
//!   seeded with [`whats_new::ask_seed`] for the selected item, and closes the
//!   list as closing it would. With no home folder it starts nothing and says
//!   so ([`whats_new::ASK_NO_HOME`]).

use super::*;
use crate::whats_new::{self, Entry, ReleaseNotes, Since, WhatsNewState};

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

#[derive(Debug)]
struct List {
    notes: Vec<ReleaseNotes>,
    selected: usize,
    /// The range the list covers, for its empty state.
    since: Since,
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

/// The hint's sentence, while it shows.
pub(super) fn hint_sentence(ui: &UiState) -> Option<String> {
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
        selected: 0,
        since,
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

/// Move the list's selection one item down (`forward`) or up, wrapping.
pub(super) fn step(ui: &mut UiState, forward: bool) {
    if let Some(list) = ui.whats_new.list.as_mut() {
        let len = items(&list.notes).len();
        list.selected = step_scheduled_selection(list.selected, len, forward);
    }
}

/// The start of Ask your agent on the selected item: the deck's default agent
/// (`whats_new::ask_command`), in the home folder (`whats_new::ask_dir`),
/// seeded with `whats_new::ask_seed`. `None` when the list is closed or
/// empty, and when the home folder cannot be determined, which the status
/// line then says, leaving the list open.
pub(super) fn ask_request(ui: &mut UiState) -> Option<NewPaneRequest> {
    ask_request_in(ui, whats_new::ask_dir())
}

/// [`ask_request`] with the home folder `ask_dir` answered.
fn ask_request_in(
    ui: &mut UiState,
    home: Result<std::path::PathBuf, &'static str>,
) -> Option<NewPaneRequest> {
    let list = ui.whats_new.list.as_ref()?;
    let seed = whats_new::ask_seed(items(&list.notes).get(list.selected)?);
    let dir = match home {
        Ok(dir) => dir,
        Err(message) => {
            ui.status_message = Some((message.to_string(), std::time::Instant::now()));
            return None;
        }
    };
    Some(NewPaneRequest {
        dir,
        name: String::new(),
        command: whats_new::ask_command(Some(&ui.config.default_command)),
        orchestration_config: None,
        seed_prompt: Some(seed),
        authoring_kind: None,
        remember_command: false,
    })
}

/// Keys while the list is open: `j`/`k` (or the arrows) select, `a` asks your
/// agent about the selected item, and Escape, `q`, the dismiss key or the
/// list's own key close it; Ctrl+C keeps its PRD #40 safety net.
pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState, kb: &KeybindingConfig) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        ui.whats_new.list = None;
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Action::CloseWhatsNew,
        KeyCode::Down | KeyCode::Char('j') => Action::WhatsNewMove(true),
        KeyCode::Up | KeyCode::Char('k') => Action::WhatsNewMove(false),
        KeyCode::Char('a') => Action::AskWhatsNew,
        _ if kb.matches(KbAction::WhatsNew, &key)
            || kb.matches(KbAction::DismissWhatsNew, &key) =>
        {
            Action::CloseWhatsNew
        }
        _ => Action::Continue,
    }
}

/// Draw the open list over `area`, answering its buttons' click targets.
pub(super) fn render_overlay(frame: &mut Frame, area: Rect, ui: &UiState) -> Vec<(Action, Rect)> {
    match (ui.whats_new.list.as_ref(), ui.whats_new.running.as_ref()) {
        (Some(list), Some(running)) => {
            let empty = whats_new::empty_message(&list.since, running);
            render_list(frame, area, &list.notes, &empty, list.selected)
        }
        _ => Vec::new(),
    }
}

/// Every item in display order: per release, newest first, the new and
/// changed entries, then the removals. The list's selection indexes this.
fn items(notes: &[ReleaseNotes]) -> Vec<&Entry> {
    notes
        .iter()
        .flat_map(|release| release.new_and_changed().chain(release.removals()))
        .collect()
}

fn clean(text: &str) -> String {
    crate::untrusted_text::strip_control_and_bidi(text, false)
}

/// The list: each release as a heading, its new and changed items, then its
/// removals under a "Removed" heading, each removal naming what to use
/// instead. The selected item is marked `>`, shown whole and followed by the
/// docs command that explains it. With no releases it says `empty`
/// (`whats_new::empty_message`, the words every client uses).
pub(super) fn render_list(
    frame: &mut Frame,
    area: Rect,
    notes: &[ReleaseNotes],
    empty: &str,
    selected: usize,
) -> Vec<(Action, Rect)> {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(4));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let heading = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let section = Style::default().fg(Color::Yellow);
    let dim = Style::default().fg(Color::DarkGray);

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut selected_rows = (0, 0);
    let mut index = 0;
    for (n, release) in notes.iter().enumerate() {
        if n > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::styled(format!(" v{}", release.version), heading));
        let groups: [(&str, Vec<&Entry>); 2] = [
            ("New and changed", release.new_and_changed().collect()),
            ("Removed", release.removals().collect()),
        ];
        for (title, entries) in groups {
            if entries.is_empty() {
                continue;
            }
            lines.push(Line::styled(format!("  {title}"), section));
            for entry in entries {
                let mut text = clean(&entry.text);
                if let Some(instead) = &entry.instead {
                    text.push_str(&format!("  Instead: {}", clean(instead)));
                }
                if index == selected {
                    let first = lines.len();
                    let rows =
                        crate::upgrade_dialog::wrap(&text, inner_width.saturating_sub(6).max(1));
                    for (row, part) in rows.into_iter().enumerate() {
                        let lead = if row == 0 { "  >  " } else { "     " };
                        lines.push(Line::styled(format!("{lead}{part}"), heading));
                    }
                    lines.push(Line::styled(
                        format!("       dot-agent-deck docs {}", clean(&entry.page)),
                        dim,
                    ));
                    selected_rows = (first, lines.len());
                } else {
                    lines.push(Line::from(truncate_with_ellipsis(
                        &format!("     {text}"),
                        inner_width,
                    )));
                }
                index += 1;
            }
        }
    }
    if notes.is_empty() {
        lines.push(Line::from(format!("  {}", clean(empty))));
    }

    // Two rows below the list: the keys, then the buttons.
    const FOOTER: u16 = 2;
    let wanted = u16::try_from(lines.len()).unwrap_or(u16::MAX) + FOOTER + 2;
    let popup_height = wanted.min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(popup_width) / 2;
    let y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup = Rect::new(x, y, popup_width, popup_height);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" What's new ")
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height == 0 || inner.width == 0 {
        return Vec::new();
    }

    let list_height = usize::from(inner.height.saturating_sub(FOOTER));
    // Keep the selected item in view.
    let offset = selected_rows
        .1
        .saturating_sub(list_height)
        .min(selected_rows.0);
    let shown: Vec<Line<'static>> = lines.into_iter().skip(offset).take(list_height).collect();
    frame.render_widget(
        Paragraph::new(shown),
        Rect {
            height: inner.height.saturating_sub(FOOTER),
            ..inner
        },
    );
    if inner.height < FOOTER {
        return Vec::new();
    }
    let keys_row = Rect {
        y: inner.y + inner.height - FOOTER,
        height: 1,
        ..inner
    };
    frame.render_widget(
        Paragraph::new(Line::styled(
            " j/k select · a ask your agent · Esc dismiss",
            dim,
        )),
        keys_row,
    );
    let buttons = [
        Button::new("Ask your agent", "", Action::AskWhatsNew, !notes.is_empty()),
        Button::new(whats_new::DISMISS_LABEL, "", Action::CloseWhatsNew, true),
    ];
    let button_row = Rect {
        y: inner.y + inner.height - 1,
        height: 1,
        ..inner
    };
    render_modal_button_row(frame, &buttons, button_row, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            selected: 0,
            since: Since::After(v("1.0.0")),
        }
    }

    /// Scenario: an empty list names its range in the words the CLI and the
    /// desktop app use, and its close button reads Dismiss.
    #[test]
    fn whats_new_tui_001_an_empty_list_names_its_range_and_offers_dismiss() {
        for (since, want) in [
            (Since::After(v("1.0.0")), "Nothing new since v1.0.0."),
            (Since::RunningOnly, "Nothing new in v2.0.0."),
        ] {
            let empty = whats_new::empty_message(&since, &v("2.0.0"));
            let text = screen(&draw_to_buffer(80, 12, |frame| {
                let area = frame.area();
                render_list(frame, area, &[], &empty, 0);
            }));
            assert!(text.contains(want), "{want:?} missing:\n{text}");
            assert!(text.contains("[Dismiss]"), "{text}");
            assert!(!text.contains("[Close]"), "{text}");
            assert!(text.contains("Esc dismiss"), "{text}");
        }
    }

    /// Scenario: Ask your agent with no home folder starts nothing, says why
    /// on the status line and leaves the list open; with one it starts in it.
    #[test]
    fn whats_new_tui_002_ask_without_a_home_folder_starts_nothing() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.whats_new.list = Some(one_item_list());
        ui.mode = UiMode::WhatsNew;

        assert!(ask_request_in(&mut ui, Err(whats_new::ASK_NO_HOME)).is_none());
        assert_eq!(
            ui.status_message.as_ref().map(|(m, _)| m.as_str()),
            Some(whats_new::ASK_NO_HOME)
        );
        assert!(ui.whats_new.list.is_some(), "the list stays open");
        assert_eq!(ui.mode, UiMode::WhatsNew);

        let home = std::env::temp_dir();
        let req = ask_request_in(&mut ui, Ok(home.clone())).expect("a request");
        assert_eq!(req.dir, home);
        assert!(
            req.seed_prompt
                .as_deref()
                .is_some_and(|seed| seed.contains("A new view.")),
            "{:?}",
            req.seed_prompt
        );
    }
}

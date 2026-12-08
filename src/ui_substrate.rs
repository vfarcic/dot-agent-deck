//! PRD #2662: the TUI's "Substrate connection" form — the attached deck's
//! Substrate settings, an inline editor for one of them, and the connection
//! check.
//!
//! - **Open** with the `substrate_connection` key (default `,`) on the
//!   dashboard. The settings are read from the daemon the TUI is attached to,
//!   through the controller's own client ([`crate::embedded_pane::DaemonLink`]),
//!   so a TUI attached to a deck on another machine reads and writes that
//!   deck's `substrate.toml`, never one of its own.
//! - **Keys.** Up/Down (or `j`/`k`) select a setting, Enter edits it and Enter
//!   again saves it, `Ctrl+u` clears the edit, Escape cancels an edit and
//!   otherwise closes the form, `t` runs the connection check. A paste goes
//!   into the edit in progress, its first line only. No edit starts while a
//!   check runs, as in the desktop app.
//! - **Requests** run on the tokio runtime, never on the render thread; their
//!   answers come back on a channel that [`drain`] empties once per frame. An
//!   answer to an earlier opening of the form is dropped.
//! - **Words.** The source of each value is the daemon's (`set`, `default`,
//!   `unset`), and the check's lines are the CLI's, through the shared
//!   [`crate::substrate`] helpers, so the CLI, the TUI and the desktop app say
//!   the same thing. A daemon that predates the settings gets
//!   [`crate::substrate::OLDER_DAEMON`], and nothing is sent to it.

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::daemon_client::{ClientError, GatedQuery};
use crate::substrate::check::SubstrateTestReport;
use crate::substrate::settings::{SettingSource, SubstrateSettingsView};

/// The bound on reading or writing the settings.
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(15);
/// The bound on the connection check, which waits up to
/// [`crate::substrate::check::IDENTITY_TIMEOUT`] for the router identity on
/// top of the cluster calls.
const TEST_TIMEOUT: Duration = Duration::from_secs(120);
/// The form's widest.
const POPUP_MAX_WIDTH: u16 = 112;
/// The setting column's width: the longest key, `control_api` and
/// `token_file` and `size.memory`, fits.
const KEY_WIDTH: usize = 12;
/// The source column's width: `unset, required`.
const SOURCE_WIDTH: usize = 16;

/// What a key or a click asks of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    PageUp,
    PageDown,
    /// Edit the selected setting.
    Edit,
    /// Save the edit.
    Save,
    /// Cancel the edit.
    Cancel,
    /// Run the connection check.
    Test,
    Close,
}

/// Where the form's settings stand.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Loading,
    /// The daemon does not advertise the settings.
    Unsupported,
    /// The settings could not be read.
    Failed(String),
    Ready,
}

/// A daemon answer, tagged with the opening it was asked for.
enum Answer {
    Loaded(Result<GatedQuery<SubstrateSettingsView>, String>),
    Saved {
        key: String,
        result: Result<GatedQuery<SubstrateSettingsView>, String>,
    },
    /// The check asked for as check number `round`.
    Tested {
        round: u64,
        result: Result<GatedQuery<SubstrateTestReport>, String>,
    },
}

/// The form's state, kept on `UiState` while the TUI runs.
pub(super) struct SubstrateForm {
    /// The attached daemon; `None` without a daemon-backed controller (the
    /// render seams), where the form shows what it was given.
    pub(super) link: Option<crate::embedded_pane::DaemonLink>,
    /// Counts the openings; an answer for an earlier one is dropped.
    generation: u64,
    /// Counts the checks asked for and the saves that make a check's report
    /// stale; a check's answer for an earlier round is dropped.
    check_round: u64,
    tx: mpsc::Sender<(u64, Answer)>,
    rx: mpsc::Receiver<(u64, Answer)>,
    status: Status,
    settings: Option<SubstrateSettingsView>,
    report: Option<SubstrateTestReport>,
    /// Why the check did not answer.
    test_failed: Option<String>,
    /// Why the last save was refused, in the daemon's words.
    refusal: Option<String>,
    /// The last save's sentence.
    saved: Option<String>,
    selected: usize,
    /// The edit in progress: the text typed so far.
    editing: Option<String>,
    saving: bool,
    testing: bool,
    /// The body's first line, when it is taller than the form. May exceed
    /// [`Self::overflow`] (a finished check asks for the end); drawing clamps.
    scroll: usize,
    /// How many body lines the last frame could not fit, so paging stops at
    /// the end. Written by [`render`].
    overflow: std::cell::Cell<usize>,
}

impl Default for SubstrateForm {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            link: None,
            generation: 0,
            check_round: 0,
            tx,
            rx,
            status: Status::Loading,
            settings: None,
            report: None,
            test_failed: None,
            refusal: None,
            saved: None,
            selected: 0,
            editing: None,
            saving: false,
            testing: false,
            scroll: 0,
            overflow: std::cell::Cell::new(0),
        }
    }
}

impl SubstrateForm {
    /// A form showing what the render seam was given.
    fn seeded(
        settings: Option<&SubstrateSettingsView>,
        report: Option<&SubstrateTestReport>,
        refusal: Option<&str>,
        supported: bool,
    ) -> Self {
        let status = match (supported, settings) {
            (false, _) => Status::Unsupported,
            (true, Some(_)) => Status::Ready,
            (true, None) => Status::Loading,
        };
        Self {
            status,
            settings: settings.cloned(),
            report: report.cloned(),
            refusal: refusal.map(str::to_owned),
            ..Self::default()
        }
    }

    fn selected_key(&self) -> Option<&str> {
        self.settings
            .as_ref()
            .and_then(|view| view.entries.get(self.selected))
            .map(|entry| entry.key.as_str())
    }

    fn ready(&self) -> bool {
        self.status == Status::Ready && self.settings.is_some()
    }

    /// Ask the daemon on the runtime, delivering the answer to [`drain`].
    fn send<F>(&self, ask: F)
    where
        F: FnOnce(crate::daemon_client::DaemonClient) -> BoxedAsk + Send + 'static,
    {
        let Some(link) = self.link.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let generation = self.generation;
        link.runtime.spawn(async move {
            let answer = ask(link.client).await;
            let _ = tx.send((generation, answer));
        });
    }
}

type BoxedAsk = std::pin::Pin<Box<dyn std::future::Future<Output = Answer> + Send>>;

/// The daemon's refusal in its own words, or why it could not be asked.
fn reason(error: ClientError) -> String {
    match error {
        ClientError::Server(reason) => reason,
        other => format!("could not reach the deck's daemon: {other}"),
    }
}

/// `future`'s answer within `timeout`, with a failure as a sentence.
async fn bounded<T>(
    timeout: Duration,
    future: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, String> {
    match tokio::time::timeout(timeout, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err("the deck did not answer in time".into()),
    }
}

/// Open the form and ask the attached daemon for its settings.
pub(super) fn open(ui: &mut UiState) {
    let form = &mut ui.substrate;
    form.generation += 1;
    form.status = Status::Loading;
    form.settings = None;
    form.report = None;
    form.test_failed = None;
    form.refusal = None;
    form.saved = None;
    form.selected = 0;
    form.editing = None;
    form.saving = false;
    form.testing = false;
    form.scroll = 0;
    ui.mode = UiMode::SubstrateConnection;
    if ui.substrate.link.is_none() {
        // No daemon behind the controller: say so rather than spin.
        ui.substrate.status = Status::Failed("this TUI is not attached to a deck".into());
        return;
    }
    ui.substrate.send(|client| {
        Box::pin(async move {
            Answer::Loaded(bounded(SETTINGS_TIMEOUT, client.substrate_settings()).await)
        })
    });
}

/// Apply every answer that arrived since the last frame.
pub(super) fn drain(ui: &mut UiState) {
    let form = &mut ui.substrate;
    while let Ok((generation, answer)) = form.rx.try_recv() {
        if generation != form.generation {
            continue;
        }
        match answer {
            Answer::Loaded(Ok(GatedQuery::Answered(view))) => {
                form.selected = form.selected.min(view.entries.len().saturating_sub(1));
                form.settings = Some(view);
                form.status = Status::Ready;
            }
            Answer::Loaded(Ok(GatedQuery::Unsupported))
            | Answer::Saved {
                result: Ok(GatedQuery::Unsupported),
                ..
            }
            | Answer::Tested {
                result: Ok(GatedQuery::Unsupported),
                ..
            } => {
                form.status = Status::Unsupported;
                form.editing = None;
                form.saving = false;
                form.testing = false;
            }
            Answer::Loaded(Err(why)) => form.status = Status::Failed(why),
            Answer::Saved {
                key,
                result: Ok(GatedQuery::Answered(view)),
            } => {
                let cleared = view
                    .entry(&key)
                    .is_none_or(|entry| entry.source != SettingSource::Set);
                form.saved = Some(if cleared {
                    format!("Cleared {key}.")
                } else {
                    format!("Saved {key}.")
                });
                form.settings = Some(view);
                form.editing = None;
                form.refusal = None;
                form.saving = false;
                // What the check said was about the settings before the edit,
                // and so is what a check still running will say.
                form.report = None;
                form.test_failed = None;
                form.check_round += 1;
                form.testing = false;
            }
            Answer::Saved {
                key,
                result: Err(why),
            } => {
                form.refusal = Some(format!("{key} was not saved: {why}"));
                form.saving = false;
            }
            Answer::Tested { round, .. } if round != form.check_round => {}
            Answer::Tested {
                result: Ok(GatedQuery::Answered(report)),
                ..
            } => {
                form.report = Some(report);
                form.test_failed = None;
                form.testing = false;
                // The report ends with the verdict: show it, however tall
                // the report made the body.
                form.scroll = usize::MAX;
            }
            Answer::Tested {
                result: Err(why), ..
            } => {
                form.test_failed = Some(why);
                form.testing = false;
                form.scroll = usize::MAX;
            }
        }
    }
}

/// The keys while the form is open. Typing goes to the edit in progress.
pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    if let Some(buffer) = ui.substrate.editing.as_mut() {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        return match key.code {
            KeyCode::Esc => Action::Substrate(Press::Cancel),
            KeyCode::Enter => Action::Substrate(Press::Save),
            KeyCode::Char('u') if ctrl => {
                if !ui.substrate.saving {
                    buffer.clear();
                    ui.substrate.refusal = None;
                }
                Action::Continue
            }
            KeyCode::Backspace => {
                if !ui.substrate.saving {
                    buffer.pop();
                    ui.substrate.refusal = None;
                }
                Action::Continue
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                if !ui.substrate.saving {
                    buffer.push(c);
                    // The refusal was about what was typed before.
                    ui.substrate.refusal = None;
                }
                Action::Continue
            }
            _ => Action::Continue,
        };
    }
    let press = match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Press::Close,
        KeyCode::Down | KeyCode::Char('j') => Press::Down,
        KeyCode::Up | KeyCode::Char('k') => Press::Up,
        KeyCode::PageDown => Press::PageDown,
        KeyCode::PageUp => Press::PageUp,
        KeyCode::Enter | KeyCode::Char('e') => Press::Edit,
        KeyCode::Char('t') => Press::Test,
        _ => return Action::Continue,
    };
    Action::Substrate(press)
}

/// A paste while the form is open: into the edit in progress, its first line
/// only (a setting is one line, and the daemon refuses a line break), with
/// control characters dropped. Without an edit open, or while one is being
/// saved, it is ignored.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    let form = &mut ui.substrate;
    if form.saving {
        return;
    }
    let Some(buffer) = form.editing.as_mut() else {
        return;
    };
    let line = text.lines().next().unwrap_or("");
    buffer.extend(line.chars().filter(|c| !c.is_control()));
    form.refusal = None;
}

/// Do what `press` asks.
pub(super) fn press(ui: &mut UiState, press: Press) {
    let form = &mut ui.substrate;
    let rows = form.settings.as_ref().map_or(0, |view| view.entries.len());
    match press {
        // Choosing a row brings the rows, which open the body, back into view.
        Press::Up if form.editing.is_none() => {
            form.selected = form.selected.saturating_sub(1);
            form.scroll = 0;
        }
        Press::Down if form.editing.is_none() => {
            form.selected = (form.selected + 1).min(rows.saturating_sub(1));
            form.scroll = 0;
        }
        Press::Up | Press::Down => {}
        Press::PageUp => form.scroll = form.scroll.min(form.overflow.get()).saturating_sub(5),
        Press::PageDown => {
            let end = form.overflow.get();
            form.scroll = form.scroll.min(end).saturating_add(5).min(end);
        }
        Press::Edit => {
            // Not while a check runs: its report would be about the settings
            // before the edit (the desktop app disables Edit the same way).
            if form.ready() && form.editing.is_none() && !form.testing {
                // Start from the stored value; a default is not stored, so
                // saving an untouched edit does not pin it.
                let stored = form
                    .settings
                    .as_ref()
                    .and_then(|view| view.entries.get(form.selected))
                    .filter(|entry| entry.source == SettingSource::Set)
                    .and_then(|entry| entry.value.clone())
                    .unwrap_or_default();
                form.editing = Some(stored);
                form.refusal = None;
                form.saved = None;
            }
        }
        Press::Save => {
            let Some(value) = form.editing.clone() else {
                return;
            };
            let Some(key) = form.selected_key().map(str::to_owned) else {
                return;
            };
            if form.saving {
                return;
            }
            form.saving = true;
            form.refusal = None;
            form.send(move |client| {
                Box::pin(async move {
                    let result =
                        bounded(SETTINGS_TIMEOUT, client.set_substrate_setting(&key, &value)).await;
                    Answer::Saved { key, result }
                })
            });
        }
        Press::Cancel => {
            form.editing = None;
            form.refusal = None;
        }
        Press::Test => {
            if form.ready() && form.editing.is_none() && !form.testing {
                form.testing = true;
                form.report = None;
                form.test_failed = None;
                form.saved = None;
                form.check_round += 1;
                let round = form.check_round;
                form.send(move |client| {
                    Box::pin(async move {
                        Answer::Tested {
                            round,
                            result: bounded(TEST_TIMEOUT, client.test_substrate_connection()).await,
                        }
                    })
                });
            }
        }
        Press::Close => {
            form.editing = None;
            form.refusal = None;
            form.generation += 1;
            ui.mode = UiMode::Normal;
        }
    }
}

/// `text` wrapped to `width`, the first line after `first` and the rest after
/// `rest` (both counted in the width).
fn wrapped(first: &str, rest: &str, text: &str, width: usize) -> Vec<String> {
    let room = width.saturating_sub(first.chars().count()).max(8);
    wrap_words(text, room)
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                format!("{first}{line}")
            } else {
                format!("{rest}{line}")
            }
        })
        .collect()
}

/// `text` cut to `width` columns, with an ellipsis when it was longer.
fn cut(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let kept: String = text.chars().take(width.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// The source column for one setting.
fn source_words(source: SettingSource, required: bool) -> &'static str {
    match (source, required) {
        (SettingSource::Set, _) => "set",
        (SettingSource::Default, _) => "default",
        (SettingSource::Unset, true) => "unset, required",
        (SettingSource::Unset, false) => "unset",
    }
}

/// The form's body: the settings, the selected one's description, the
/// refusal or the last save, and the connection check.
fn body_lines(form: &SubstrateForm, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let view = match (&form.status, &form.settings) {
        (Status::Unsupported, _) => {
            for line in wrapped("  ", "  ", crate::substrate::OLDER_DAEMON, width) {
                lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
            }
            return lines;
        }
        (Status::Failed(why), _) => {
            for line in wrapped(
                "  ",
                "  ",
                &format!("The settings could not be read: {why}"),
                width,
            ) {
                lines.push(Line::styled(line, Style::default().fg(Color::Red)));
            }
            return lines;
        }
        (_, None) | (Status::Loading, _) => {
            lines.push(Line::from("  Reading the deck's Substrate settings…"));
            return lines;
        }
        (Status::Ready, Some(view)) => view,
    };

    // The path on the label's line when both fit, otherwise on a line of its
    // own, so a long home directory is shown whole rather than cut off.
    let file_line = format!("  Settings file: {}", view.file);
    if file_line.chars().count() <= width {
        lines.push(Line::styled(file_line, text_dim()));
    } else {
        lines.push(Line::styled("  Settings file:", text_dim()));
        lines.push(Line::styled(format!("  {}", view.file), text_dim()));
    }
    lines.push(Line::from(""));
    // As wide as the longest value (or the edit in progress), up to what the
    // form has room for; a longer value is cut with an ellipsis, and editing
    // it shows it whole.
    let room = width.saturating_sub(3 + KEY_WIDTH + 2 + 2 + SOURCE_WIDTH);
    let widest = view
        .entries
        .iter()
        .map(|entry| entry.value.as_deref().map_or(0, |v| v.chars().count()))
        .chain([
            "decided when connecting".chars().count(),
            form.editing.as_ref().map_or(0, |b| b.chars().count() + 1),
            24,
        ])
        .max()
        .unwrap_or(0);
    let value_width = widest.min(room);
    lines.push(Line::styled(
        format!(
            "   {:KEY_WIDTH$}  {:value_width$}  {}",
            "Setting", "Value", "Source"
        ),
        text_dim().add_modifier(Modifier::BOLD),
    ));
    for (i, entry) in view.entries.iter().enumerate() {
        let selected = i == form.selected;
        let editing = selected.then_some(form.editing.as_ref()).flatten();
        let marker = if selected { " › " } else { "   " };
        let key = format!("{marker}{:KEY_WIDTH$}  ", entry.key);
        let source = source_words(entry.source, entry.required);
        let mut spans = vec![Span::styled(
            key,
            if selected {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                text_primary()
            },
        )];
        match editing {
            Some(buffer) => {
                // The tail of a long edit stays in view, with the cursor.
                let shown: String = {
                    let room = value_width.saturating_sub(1);
                    let count = buffer.chars().count();
                    buffer.chars().skip(count.saturating_sub(room)).collect()
                };
                let pad = value_width.saturating_sub(shown.chars().count() + 1);
                spans.push(Span::styled(
                    format!("{shown}▏"),
                    Style::default().fg(Color::Black).bg(Color::Cyan),
                ));
                spans.push(Span::raw(" ".repeat(pad)));
            }
            None => {
                let (value, style) = match (&entry.value, entry.source) {
                    (Some(value), SettingSource::Set) => (value.clone(), text_primary()),
                    (Some(value), _) => (value.clone(), text_dim()),
                    (None, SettingSource::Default) => {
                        ("decided when connecting".to_string(), text_dim())
                    }
                    (None, _) => ("—".to_string(), text_dim()),
                };
                spans.push(Span::styled(
                    format!("{:value_width$}", cut(&value, value_width)),
                    style,
                ));
            }
        }
        let source_style = match (entry.source, entry.required) {
            (SettingSource::Unset, true) => Style::default().fg(Color::Yellow),
            (SettingSource::Set, _) => Style::default().fg(Color::Green),
            _ => text_dim(),
        };
        spans.push(Span::raw("  "));
        spans.push(Span::styled(source.to_string(), source_style));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
    if let Some(entry) = view.entries.get(form.selected) {
        for line in wrapped("  ", "  ", &entry.description, width) {
            lines.push(Line::styled(line, text_dim()));
        }
    }
    for problem in &view.problems {
        for line in wrapped("  Problem: ", "           ", problem, width) {
            lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
        }
    }
    if let Some(refusal) = &form.refusal {
        for line in wrapped("  ", "  ", refusal, width) {
            lines.push(Line::styled(line, Style::default().fg(Color::Red)));
        }
    } else if form.saving {
        lines.push(Line::from("  Saving…"));
    } else if let Some(saved) = &form.saved {
        lines.push(Line::styled(
            format!("  {saved}"),
            Style::default().fg(Color::Green),
        ));
    }

    lines.push(Line::from(""));
    lines.push(Line::styled(
        "  Connection check",
        text_primary().add_modifier(Modifier::BOLD),
    ));
    if form.testing {
        lines.push(Line::from("  Testing the connection…"));
    } else if let Some(why) = &form.test_failed {
        for line in wrapped(
            "  ",
            "  ",
            &format!("The check did not finish: {why}"),
            width,
        ) {
            lines.push(Line::styled(line, Style::default().fg(Color::Red)));
        }
    } else if let Some(report) = &form.report {
        for piece in &report.pieces {
            let mark = crate::substrate::piece_mark(piece.state);
            let style = match piece.state {
                crate::substrate::check::PieceState::Pass => Style::default().fg(Color::Green),
                crate::substrate::check::PieceState::Fail => Style::default().fg(Color::Red),
                crate::substrate::check::PieceState::Skipped => text_dim(),
                crate::substrate::check::PieceState::Info => Style::default().fg(Color::Yellow),
            };
            let first = format!("  [{mark}] {}: ", piece.id.label());
            for line in wrapped(&first, "         ", &piece.message, width) {
                lines.push(Line::styled(line, style));
            }
            if let Some(remedy) = &piece.remedy {
                for line in wrapped("         → ", "           ", remedy, width) {
                    lines.push(Line::styled(line, text_primary()));
                }
            }
        }
        let (verdict, style) = if report.ok {
            (
                crate::substrate::VERDICT_OK,
                Style::default().fg(Color::Green),
            )
        } else {
            (
                crate::substrate::VERDICT_NOT_YET,
                Style::default().fg(Color::Red),
            )
        };
        for line in wrapped("  ", "  ", verdict, width) {
            lines.push(Line::styled(line, style.add_modifier(Modifier::BOLD)));
        }
    } else {
        lines.push(Line::styled(
            "  Press t to test the connection from this deck's daemon.",
            text_dim(),
        ));
    }
    lines
}

/// Draw the form over `area`; returns its buttons' click targets.
pub(super) fn render(frame: &mut Frame, area: Rect, form: &SubstrateForm) -> Vec<(Action, Rect)> {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(2));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let lines = body_lines(form, inner_width.saturating_sub(1));
    // Body, then a blank row, the button row and the hint: plus the border.
    let wanted = lines.len().saturating_add(3 + 2);
    let popup_height = wanted.min(usize::from(area.height.saturating_sub(2))) as u16;
    let x = area.x + (area.width.saturating_sub(popup_width)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);

    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Substrate connection ")
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);

    let footer_height: u16 = 3.min(inner.height);
    let body_height = inner.height.saturating_sub(footer_height);
    let overflow = lines.len().saturating_sub(usize::from(body_height));
    form.overflow.set(overflow);
    let scroll = form.scroll.min(overflow);
    frame.render_widget(
        Paragraph::new(lines).scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
        Rect::new(inner.x, inner.y, inner.width, body_height),
    );
    let footer_area = Rect::new(inner.x, inner.y + body_height, inner.width, footer_height);
    let ready = form.ready();
    let hint = if form.editing.is_some() {
        "  Enter save · Ctrl+u clear · Esc cancel"
    } else if !ready {
        "  Esc close"
    } else if overflow > 0 {
        "  ↑/↓ select · Enter edit · t test the connection · PgUp/PgDn scroll · Esc close"
    } else {
        "  ↑/↓ select · Enter edit · t test the connection · Esc close"
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(""),
            Line::styled(hint, text_dim()),
        ]),
        footer_area,
    );
    let buttons: Vec<Button> = if form.editing.is_some() {
        vec![
            Button::new(
                "Save",
                "Enter",
                Action::Substrate(Press::Save),
                !form.saving,
            ),
            Button::new("Cancel", "Esc", Action::Substrate(Press::Cancel), true),
        ]
    } else if !ready {
        // Nothing to edit or test until the daemon has answered with its
        // settings: an older daemon never will.
        vec![Button::new(
            "Close",
            "Esc",
            Action::Substrate(Press::Close),
            true,
        )]
    } else {
        vec![
            Button::new(
                "Edit",
                "Enter",
                Action::Substrate(Press::Edit),
                ready && !form.testing,
            ),
            Button::new(
                "Test connection",
                "t",
                Action::Substrate(Press::Test),
                ready && !form.testing,
            ),
            Button::new("Close", "Esc", Action::Substrate(Press::Close), true),
        ]
    };
    let row = Rect {
        x: footer_area.x,
        y: footer_area.y + footer_area.height.saturating_sub(2).min(1),
        width: footer_area.width,
        height: 1,
    };
    render_modal_button_row(frame, &buttons, row, 2)
}

/// The L1 seam's drawing: the same [`render`] the live form uses, over a
/// form holding what the caller gave.
pub(super) fn render_seeded(
    frame: &mut Frame,
    settings: Option<&SubstrateSettingsView>,
    report: Option<&SubstrateTestReport>,
    refusal: Option<&str>,
    supported: bool,
) {
    let form = SubstrateForm::seeded(settings, report, refusal, supported);
    let area = frame.area();
    render(frame, area, &form);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::settings::{self, SubstrateSettings};

    fn ready_form() -> SubstrateForm {
        let view = settings::view(
            &SubstrateSettings::default(),
            std::path::Path::new("/cfg/substrate.toml"),
            "unit",
            vec![],
        );
        SubstrateForm::seeded(Some(&view), None, None, true)
    }

    #[test]
    fn an_edit_starts_empty_for_a_default_and_from_the_stored_value_when_set() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        // size.memory is a default: an untouched edit must not pin it.
        ui.substrate.selected = 8;
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(""));
        press(&mut ui, Press::Cancel);
        assert!(ui.substrate.editing.is_none());
        let stored = SubstrateSettings {
            image: Some("img:1".into()),
            ..SubstrateSettings::default()
        };
        let view = settings::view(&stored, std::path::Path::new("/x"), "unit", vec![]);
        ui.substrate = SubstrateForm::seeded(Some(&view), None, None, true);
        ui.substrate.selected = 6;
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some("img:1"));
    }

    #[test]
    fn typing_goes_to_the_edit_and_escape_cancels_it_before_it_closes_the_form() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let action = handle_key(key(KeyCode::Enter), &mut ui);
        assert!(matches!(action, Action::Substrate(Press::Edit)));
        press(&mut ui, Press::Edit);
        for c in "t,q".chars() {
            assert!(matches!(
                handle_key(key(KeyCode::Char(c)), &mut ui),
                Action::Continue
            ));
        }
        assert_eq!(ui.substrate.editing.as_deref(), Some("t,q"));
        handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut ui,
        );
        assert_eq!(ui.substrate.editing.as_deref(), Some(""));
        let Action::Substrate(cancel) = handle_key(key(KeyCode::Esc), &mut ui) else {
            panic!("Escape while editing cancels the edit");
        };
        assert_eq!(cancel, Press::Cancel);
        press(&mut ui, cancel);
        assert_eq!(ui.mode, UiMode::SubstrateConnection);
        let Action::Substrate(close) = handle_key(key(KeyCode::Esc), &mut ui) else {
            panic!("Escape outside an edit closes the form");
        };
        press(&mut ui, close);
        assert_eq!(ui.mode, UiMode::Normal);
    }

    #[test]
    fn an_answer_for_an_earlier_opening_is_dropped() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        let stale = ui.substrate.generation;
        ui.substrate.generation += 1;
        ui.substrate
            .tx
            .send((
                stale,
                Answer::Tested {
                    round: 0,
                    result: Err("late".into()),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert!(ui.substrate.test_failed.is_none());
    }

    #[test]
    fn a_refused_save_keeps_the_edit_open_with_the_daemon_s_reason() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.editing = Some("lots".into());
        ui.substrate.saving = true;
        let generation = ui.substrate.generation;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Saved {
                    key: "size.memory".into(),
                    result: Err("\"lots\" is not a usable size".into()),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert_eq!(ui.substrate.editing.as_deref(), Some("lots"));
        assert!(!ui.substrate.saving);
        assert_eq!(
            ui.substrate.refusal.as_deref(),
            Some("size.memory was not saved: \"lots\" is not a usable size")
        );
    }

    #[test]
    fn a_finished_check_scrolls_to_its_verdict_and_choosing_a_row_scrolls_back() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.testing = true;
        let generation = ui.substrate.generation;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Tested {
                    round: 0,
                    result: Err("no answer".into()),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert_eq!(ui.substrate.scroll, usize::MAX);
        // Paging counts from the end the last frame drew, not from the request.
        ui.substrate.overflow.set(12);
        press(&mut ui, Press::PageUp);
        assert_eq!(ui.substrate.scroll, 7);
        press(&mut ui, Press::PageDown);
        press(&mut ui, Press::PageDown);
        assert_eq!(ui.substrate.scroll, 12);
        press(&mut ui, Press::Down);
        assert_eq!(ui.substrate.scroll, 0);
    }

    fn tested(ok: bool) -> SubstrateTestReport {
        SubstrateTestReport::from_pieces(
            "a".into(),
            vec![crate::substrate::check::scope_piece(if ok {
                "ok"
            } else {
                "old"
            })],
        )
    }

    #[test]
    fn no_edit_starts_while_a_check_runs() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.testing = true;
        press(&mut ui, Press::Edit);
        assert!(ui.substrate.editing.is_none());
        ui.substrate.testing = false;
        press(&mut ui, Press::Edit);
        assert!(ui.substrate.editing.is_some());
    }

    /// A check that was running when a save landed answers about the
    /// settings before the save: its report is dropped, not shown as the
    /// saved settings' report.
    #[test]
    fn a_check_s_answer_after_a_save_is_dropped() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        let generation = ui.substrate.generation;
        ui.substrate.testing = true;
        ui.substrate.check_round = 1;
        let view = ui.substrate.settings.clone().unwrap();
        let tx = ui.substrate.tx.clone();
        tx.send((
            generation,
            Answer::Saved {
                key: "image".into(),
                result: Ok(GatedQuery::Answered(view)),
            },
        ))
        .unwrap();
        tx.send((
            generation,
            Answer::Tested {
                round: 1,
                result: Ok(GatedQuery::Answered(tested(false))),
            },
        ))
        .unwrap();
        drain(&mut ui);
        assert!(
            ui.substrate.report.is_none(),
            "the stale report was dropped"
        );
        assert!(!ui.substrate.testing);
        // A check asked for after the save is shown.
        ui.substrate.check_round += 1;
        let round = ui.substrate.check_round;
        tx.send((
            generation,
            Answer::Tested {
                round,
                result: Ok(GatedQuery::Answered(tested(true))),
            },
        ))
        .unwrap();
        drain(&mut ui);
        assert_eq!(ui.substrate.report, Some(tested(true)));
    }

    #[test]
    fn a_paste_goes_into_the_edit_as_one_line() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        paste(&mut ui, "ignored without an edit");
        assert!(ui.substrate.editing.is_none());
        ui.substrate.editing = Some("reg".into());
        ui.substrate.refusal = Some("old refusal".into());
        paste(&mut ui, "istry.example.com/agent:1\u{1b}\nsecond line");
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("registry.example.com/agent:1")
        );
        assert!(ui.substrate.refusal.is_none());
        ui.substrate.saving = true;
        paste(&mut ui, "more");
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("registry.example.com/agent:1")
        );
    }

    #[test]
    fn typing_after_a_refusal_clears_it() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for code in [KeyCode::Char('x'), KeyCode::Backspace] {
            ui.substrate.editing = Some("lots".into());
            ui.substrate.refusal = Some("size.memory was not saved".into());
            handle_key(key(code), &mut ui);
            assert!(ui.substrate.refusal.is_none(), "{code:?}");
        }
        ui.substrate.refusal = Some("size.memory was not saved".into());
        handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut ui,
        );
        assert!(ui.substrate.refusal.is_none());
    }
}

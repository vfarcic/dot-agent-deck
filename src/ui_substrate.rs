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
//!   check runs, and an edit whose save was sent cannot be cancelled until
//!   the daemon answers (a save it already received cannot be taken back),
//!   as in the desktop app. Choosing a row or opening its edit scrolls the
//!   row into view.
//! - **Requests** run on the tokio runtime, never on the render thread; their
//!   answers come back on a channel that [`drain`] empties once per frame. An
//!   answer to an earlier opening of the form is dropped.
//! - **Words.** The source of each value is the daemon's (`set`, `default`,
//!   `unset`), and the check's lines are the CLI's, through the shared
//!   [`crate::substrate`] helpers, so the CLI, the TUI and the desktop app say
//!   the same thing. A deck outside a cluster gets
//!   [`crate::substrate::cluster_deck::ONLY_IN_A_CLUSTER`], and nothing is
//!   sent to it.

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::daemon_client::{ClientError, GatedQuery};
use crate::substrate::check::SubstrateTestReport;
use crate::substrate::cluster_deck::SET_AT_INSTALL;
use crate::substrate::settings::{SettingEntry, SettingSource, SubstrateSettingsView};

use crate::substrate::{SETTINGS_TIMEOUT, TEST_TIMEOUT};
use crate::untrusted_text::escape_control_and_bidi;

/// The form's widest.
const POPUP_MAX_WIDTH: u16 = 112;
/// The setting column's narrowest: `control_api` and `size.memory` fit. A
/// longer key the daemon lists (`credentials.git:github.com`) widens the
/// column for every row, up to [`KEY_WIDTH_MAX`], so the columns stay aligned.
const KEY_WIDTH: usize = 12;
/// The setting column's widest: a git host may be any length, and a longer
/// key is cut. Its description names the host.
const KEY_WIDTH_MAX: usize = 44;
/// The source column's width.
const SOURCE_WIDTH: usize = SET_AT_INSTALL.len();
/// The settings **Change install settings** edits: the agents' default
/// size, which the install seeds and the deck keeps.
const INSTALL_SIZES: [&str; 2] = ["size.cpu", "size.memory"];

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
    /// PRD #2662 M9d: on **Change install settings**, show how to ask an
    /// agent to change the installed deck.
    AskAgent,
    /// PRD #2662 M9e: on **Change install settings**, change the credentials
    /// list and apply it.
    Credentials,
    Close,
}

/// Where the form's settings stand.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Loading,
    /// The deck is not one in a cluster.
    Unsupported,
    /// The settings could not be read.
    Failed(String),
    Ready,
}

/// A daemon answer, tagged with the opening it was asked for.
enum Answer {
    /// The settings, read when save number `round` was the latest sent.
    Loaded {
        round: u64,
        result: Result<GatedQuery<SubstrateSettingsView>, String>,
    },
    /// The answer to save number `round`.
    Saved {
        round: u64,
        key: String,
        result: Result<GatedQuery<SubstrateSettingsView>, SaveFailure>,
    },
    /// The check asked for as check number `round`.
    Tested {
        round: u64,
        result: Result<GatedQuery<SubstrateTestReport>, String>,
    },
}

use crate::substrate::SaveFailure;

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
    /// Counts the saves sent; a save's answer changes the edit only when it
    /// answers the latest.
    save_round: u64,
    /// The save round the settings shown are known to be at least as new
    /// as: a reading asked for before a later save's answer was shown is
    /// dropped, whether it read the settings or failed to (PR #2732 review).
    view_round: u64,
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
    /// How many body lines the last frame showed, and the body line of the
    /// first setting's row, so choosing a row can scroll it into view.
    /// Written by [`render`].
    body_height: std::cell::Cell<usize>,
    rows_at: std::cell::Cell<usize>,
    /// PRD #2662 M9d: **Change install settings** is open: the settings the
    /// installation fixed, and the sizes, which are saved to the deck.
    install_view: bool,
    /// Whether **Ask an agent** was pressed there.
    asked_agent: bool,
    /// The row chosen before it opened, chosen again when it closes.
    before_install: usize,
}

impl Default for SubstrateForm {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            link: None,
            generation: 0,
            check_round: 0,
            save_round: 0,
            view_round: 0,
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
            body_height: std::cell::Cell::new(0),
            rows_at: std::cell::Cell::new(0),
            install_view: false,
            asked_agent: false,
            before_install: 0,
        }
    }
}

impl SubstrateForm {
    /// A form showing what the render seam was given.
    pub(super) fn seeded(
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

    /// The rows **Change install settings** lets a person choose: the
    /// sizes, which are the deck's own settings once it runs.
    fn size_rows(&self) -> Vec<usize> {
        self.settings.as_ref().map_or_else(Vec::new, |view| {
            view.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| INSTALL_SIZES.contains(&entry.key.as_str()))
                .map(|(i, _)| i)
                .collect()
        })
    }

    /// Scroll so the selected row is in view, as the last frame laid the
    /// body out: from the top when the row fits there (the settings file and
    /// the header stay in view), else with the row on the body's last line.
    fn reveal_selected(&mut self) {
        let height = self.body_height.get();
        let line = self.rows_at.get() + self.selected;
        self.scroll = if line < height { 0 } else { line + 1 - height };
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

/// The daemon's refusal in its own words, or the client's error, worded as
/// the desktop app's bridge words it (a reading that was sent and went
/// unanswered did reach the daemon, so no "could not reach" is added).
fn reason(error: ClientError) -> String {
    let why = match error {
        ClientError::Server(reason) => reason,
        other => other.to_string(),
    };
    // Escaped where it comes in, and again where it is drawn (fix round 4,
    // R4-3): escaping twice changes nothing.
    escape_control_and_bidi(&why)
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

/// Ask the attached daemon for its settings, tagged with the latest save
/// sent; until they arrive the form keeps what it shows.
fn reload(form: &SubstrateForm) {
    let round = form.save_round;
    form.send(move |client| {
        Box::pin(async move {
            Answer::Loaded {
                round,
                result: bounded(SETTINGS_TIMEOUT, client.substrate_settings()).await,
            }
        })
    });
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
    form.install_view = false;
    form.asked_agent = false;
    form.view_round = form.save_round;
    ui.mode = UiMode::SubstrateConnection;
    if ui.substrate.link.is_none() {
        // No daemon behind the controller: say so rather than spin.
        ui.substrate.status = Status::Failed("this TUI is not attached to a deck".into());
        return;
    }
    reload(&ui.substrate);
}

/// Apply every answer that arrived since the last frame.
pub(super) fn drain(ui: &mut UiState) {
    let form = &mut ui.substrate;
    while let Ok((generation, answer)) = form.rx.try_recv() {
        if generation != form.generation {
            continue;
        }
        match answer {
            // Read before a later save's answer was shown: older than what
            // the form shows, whatever it says.
            Answer::Loaded { round, .. } if round < form.view_round => {}
            Answer::Loaded {
                round,
                result: Ok(GatedQuery::Answered(view)),
            } => {
                form.selected = form.selected.min(view.entries.len().saturating_sub(1));
                form.settings = Some(view);
                form.status = Status::Ready;
                form.view_round = round;
            }
            Answer::Loaded {
                result: Ok(GatedQuery::Unsupported),
                ..
            }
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
            Answer::Loaded {
                result: Err(why), ..
            } => form.status = Status::Failed(why),
            // An answer to an earlier save does not touch the edit open now.
            Answer::Saved { round, .. } if round != form.save_round => {}
            Answer::Saved {
                round,
                key,
                result: Ok(GatedQuery::Answered(view)),
            } => {
                let cleared = view
                    .entry(&key)
                    .is_none_or(|entry| entry.source != SettingSource::Set);
                // The daemon's key, escaped (fix round 5, R5-4).
                let shown = escape_control_and_bidi(&key);
                let said = if cleared {
                    format!("Cleared {shown}.")
                } else {
                    format!("Saved {shown}.")
                };
                form.saved = Some(said);
                form.settings = Some(view);
                form.status = Status::Ready;
                form.view_round = round;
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
                result: Err(SaveFailure::Refused(why)),
                ..
            } => {
                form.refusal = Some(format!("{key} was not saved: {why}"));
                form.saving = false;
            }
            // Nothing left the TUI: nothing was saved, and the edit stays
            // open to save again, as in the desktop app.
            Answer::Saved {
                key,
                result: Err(SaveFailure::NotSent(error)),
                ..
            } => {
                form.refusal = Some(crate::substrate::save_not_sent_sentence(
                    &key,
                    &crate::substrate::save_failure_why(&error),
                ));
                form.saving = false;
            }
            // The daemon may have written it: say so, close the edit and
            // show the stored settings, as the desktop app does.
            Answer::Saved {
                key,
                result: Err(SaveFailure::Unconfirmed(error)),
                ..
            } => {
                form.refusal = Some(crate::substrate::save_unconfirmed_sentence(
                    &key,
                    &crate::substrate::save_failure_why(&error),
                ));
                form.editing = None;
                form.saving = false;
                form.saved = None;
                // A report from before may no longer be about the settings.
                form.report = None;
                form.test_failed = None;
                form.check_round += 1;
                form.testing = false;
                reload(form);
            }
            Answer::Tested { round, .. } if round != form.check_round => {}
            Answer::Tested {
                result: Ok(GatedQuery::Answered(report)),
                ..
            } => {
                // The deck this TUI is attached to names no cluster in its
                // commands; its entry on this computer does.
                form.report = Some(match crate::cluster_link::connection::attached() {
                    Some(deck) => {
                        report.for_cluster(&crate::cluster_setup::manage::target_of(&deck))
                    }
                    None => report,
                });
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
            KeyCode::PageUp => Action::Substrate(Press::PageUp),
            KeyCode::PageDown => Action::Substrate(Press::PageDown),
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
        KeyCode::Char('a') if ui.substrate.install_view => Press::AskAgent,
        KeyCode::Char('c') if ui.substrate.install_view => Press::Credentials,
        KeyCode::Char('t') if !ui.substrate.install_view => Press::Test,
        _ => return Action::Continue,
    };
    Action::Substrate(press)
}

/// A paste while the form is open: into the edit in progress, as pasted but
/// for one line break at its end, which is how a copied line arrives. Nothing
/// else is dropped (PRD #2662 M5c fix round 5, A5-3): a value with a line
/// break or a control character inside it is the daemon's to refuse, with
/// its reason, rather than the TUI's to rewrite into another name. The edit
/// is drawn escaped. Without an edit open, or while one is being saved, it
/// is ignored.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    let form = &mut ui.substrate;
    if form.saving {
        return;
    }
    let Some(buffer) = form.editing.as_mut() else {
        return;
    };
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    buffer.push_str(text);
    form.refusal = None;
}

/// Do what `press` asks.
pub(super) fn press(ui: &mut UiState, press: Press) {
    let form = &mut ui.substrate;
    let last = form
        .settings
        .as_ref()
        .map_or(0, |view| view.entries.len().saturating_sub(1));
    match press {
        // On Change install settings only the sizes can be chosen.
        Press::Up | Press::Down if form.install_view && form.editing.is_none() => {
            let rows = form.size_rows();
            if let Some(at) = rows.iter().position(|row| *row == form.selected) {
                let next = if press == Press::Up {
                    at.saturating_sub(1)
                } else {
                    (at + 1).min(rows.len() - 1)
                };
                form.selected = rows[next];
            }
        }
        // Choosing a row brings it into view.
        Press::Up if form.editing.is_none() => {
            form.selected = form.selected.saturating_sub(1);
            form.reveal_selected();
        }
        Press::Down if form.editing.is_none() => {
            form.selected = (form.selected + 1).min(last);
            form.reveal_selected();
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
                let selected = form
                    .settings
                    .as_ref()
                    .and_then(|view| view.entries.get(form.selected));
                // PRD #2662 M9d: a setting the installation fixed opens
                // Change install settings, on its first size.
                if let Some(entry) = selected
                    && entry.source == SettingSource::Installed
                {
                    form.before_install = form.selected;
                    if let Some(first) = form.size_rows().first() {
                        form.selected = *first;
                    }
                    form.install_view = true;
                    form.asked_agent = false;
                    form.refusal = None;
                    form.saved = None;
                    form.scroll = 0;
                    return;
                }
                // Start from the stored value; a default is not stored, so
                // saving an untouched edit does not pin it.
                let stored = selected
                    .filter(|entry| entry.source == SettingSource::Set)
                    .and_then(|entry| entry.value.clone())
                    // MD1 fix round 3 (review R3-L5): a withheld value is
                    // not the value; the person types a new one.
                    .filter(|value| value != crate::substrate::settings::WITHHELD_VALUE)
                    .unwrap_or_default();
                form.editing = Some(stored);
                form.refusal = None;
                form.saved = None;
                // The edit is drawn on the row: wherever a report left the
                // body, show it.
                form.reveal_selected();
            }
        }
        Press::Save => {
            let Some(value) = form.editing.clone() else {
                return;
            };
            let Some(key) = form.selected_key().map(str::to_owned) else {
                return;
            };
            save(form, key, value);
        }
        // Not once the save is sent: the daemon may already have written it,
        // so the edit stays open, saving, until it answers.
        Press::Cancel if form.saving => {}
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
        Press::AskAgent => form.asked_agent = form.install_view,
        Press::Credentials if form.install_view => {
            let rows = form
                .settings
                .iter()
                .flat_map(|view| view.entries.iter())
                .filter_map(|entry| {
                    let purpose = entry.key.strip_prefix("credentials.")?;
                    Some((purpose.to_string(), entry.value.clone()?))
                })
                .collect();
            super::manage_deck_view::open_credentials(ui, rows);
        }
        Press::Credentials => {}
        // Back from Change install settings to the whole form.
        Press::Close if form.install_view => {
            form.install_view = false;
            form.selected = form.before_install;
            form.asked_agent = false;
            form.refusal = None;
            form.scroll = 0;
        }
        Press::Close => {
            form.editing = None;
            form.refusal = None;
            form.generation += 1;
            ui.mode = UiMode::Normal;
        }
    }
}

/// Send `value` for `key` through `SetSubstrateSetting`, unless a save is
/// already on its way.
fn save(form: &mut SubstrateForm, key: String, value: String) {
    if form.saving {
        return;
    }
    form.saving = true;
    form.refusal = None;
    form.save_round += 1;
    let round = form.save_round;
    form.send(move |client| {
        Box::pin(async move {
            let result =
                crate::substrate::save_within(&client, &key, &value, SETTINGS_TIMEOUT).await;
            Answer::Saved { round, key, result }
        })
    });
}

/// `text` wrapped to `width` terminal cells, the first line after `first` and
/// the rest after `rest` (both counted in the width). A word wider than that,
/// such as a long path, is broken across lines instead of running past the
/// border, between clusters (a character with the zero-width marks after it,
/// such as an emoji's variation selector, and what a zero-width joiner joins),
/// each measured as a whole. A line is wider than `width` only when the indent
/// leaves less room than one of its clusters takes.
pub(super) fn wrapped(first: &str, rest: &str, text: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthStr as _;
    // Measured in terminal cells, so a wide character counts two.
    let room = width.saturating_sub(first.width().max(rest.width())).max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let cells = word.width();
        if used > 0 && used + 1 + cells <= room {
            line.push(' ');
            line.push_str(word);
            used += 1 + cells;
            continue;
        }
        if used > 0 {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        // A word wider than the room is broken, at least one cluster a
        // line, rather than cut at the border.
        for cluster in clusters(word) {
            let cell = cluster.width();
            if used > 0 && used + cell > room {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push_str(cluster);
            used += cell;
        }
    }
    if used > 0 || !line.is_empty() {
        lines.push(line);
    }
    lines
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

/// `word` split where a line may break: each part a character with the
/// zero-width characters after it (variation selectors, combining marks, a
/// zero-width joiner), and a character a joiner joins, kept with it.
fn clusters(word: &str) -> Vec<&str> {
    use unicode_width::UnicodeWidthChar as _;
    let mut parts = Vec::new();
    let mut start = 0;
    let mut joined = false;
    for (at, c) in word.char_indices() {
        let zero = c == '\u{200d}' || c.width() == Some(0);
        if at > start && !zero && !joined {
            parts.push(&word[start..at]);
            start = at;
        }
        joined = c == '\u{200d}';
    }
    if start < word.len() {
        parts.push(&word[start..]);
    }
    parts
}

/// `text` cut to `width` columns, with an ellipsis when it was longer.
pub(super) fn cut(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let kept: String = text.chars().take(width.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// The source column for one setting.
fn source_words(source: SettingSource) -> &'static str {
    match source {
        SettingSource::Set => "set",
        SettingSource::Default => "default",
        SettingSource::Unset => "unset",
        SettingSource::Installed => SET_AT_INSTALL,
    }
}

/// The form's body: the settings, the selected one's description, the
/// refusal or the last save, and the connection check.
/// Also answers the body line the first setting's row is on.
fn body_lines_with_rows(form: &SubstrateForm, width: usize) -> (Vec<Line<'static>>, usize) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let view = match (&form.status, &form.settings) {
        (Status::Unsupported, _) => {
            for line in wrapped(
                "  ",
                "  ",
                &format!("{}.", crate::substrate::cluster_deck::ONLY_IN_A_CLUSTER),
                width,
            ) {
                lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
            }
            return (lines, 0);
        }
        (Status::Failed(why), _) => {
            // The last save's outcome stays in view when the settings could
            // not be read back after it (PR #2732 review): an unconfirmed
            // save may have been written all the same.
            if let Some(refusal) = &form.refusal {
                for line in wrapped("  ", "  ", &escape_control_and_bidi(refusal), width) {
                    lines.push(Line::styled(line, Style::default().fg(Color::Red)));
                }
            }
            for line in wrapped(
                "  ",
                "  ",
                &format!(
                    "The settings could not be read: {}",
                    escape_control_and_bidi(why)
                ),
                width,
            ) {
                lines.push(Line::styled(line, Style::default().fg(Color::Red)));
            }
            return (lines, 0);
        }
        (_, None) | (Status::Loading, _) => {
            lines.push(Line::from("  Reading the deck's Substrate settings…"));
            return (lines, 0);
        }
        (Status::Ready, Some(view)) => view,
    };
    // PRD #2662 M9e: a deck being removed says so above everything else.
    if view.being_removed {
        for line in wrapped(
            "  ",
            "  ",
            &format!(
                "{}: {}",
                crate::substrate::removal::BEING_REMOVED_STATE,
                crate::substrate::removal::BEING_REMOVED
            ),
            width,
        ) {
            lines.push(Line::styled(
                line,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        lines.push(Line::from(""));
    }
    if form.install_view {
        lines.extend(install_lines(form, view, width));
        return (lines, 0);
    }

    // The path on the label's line when both fit, otherwise on a line of
    // its own, so a long home directory is shown whole rather than cut off.
    let file = escape_control_and_bidi(&view.file);
    let file_line = format!("  Settings file: {file}");
    if file_line.chars().count() <= width {
        lines.push(Line::styled(file_line, text_dim()));
    } else {
        lines.push(Line::styled("  Settings file:", text_dim()));
        lines.push(Line::styled(format!("  {file}"), text_dim()));
    }
    lines.push(Line::from(""));
    // As wide as the longest value (or the edit in progress), up to what the
    // form has room for; a longer value is cut with an ellipsis, and editing
    // it shows it whole.
    let key_width = view
        .entries
        .iter()
        .map(|entry| entry.key.chars().count())
        .chain([KEY_WIDTH])
        .max()
        .unwrap_or(KEY_WIDTH)
        .min(KEY_WIDTH_MAX);
    let room = width.saturating_sub(3 + key_width + 2 + 2 + SOURCE_WIDTH);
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
    let rows_at = lines.len() + 1;
    lines.push(Line::styled(
        format!(
            "   {:key_width$}  {:value_width$}  {}",
            "Setting", "Value", "Source"
        ),
        text_dim().add_modifier(Modifier::BOLD),
    ));
    for (i, entry) in view.entries.iter().enumerate() {
        let selected = i == form.selected;
        let editing = selected.then_some(form.editing.as_ref()).flatten();
        let marker = if selected { " › " } else { "   " };
        let key = format!(
            "{marker}{:key_width$}  ",
            cut(&escape_control_and_bidi(&entry.key), key_width)
        );
        let source = source_words(entry.source);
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
                // The tail of a long edit stays in view, with the cursor;
                // escaped, as a paste keeps what it pasted (fix round 5).
                let shown: String = {
                    let buffer = escape_control_and_bidi(buffer);
                    let room = value_width.saturating_sub(1);
                    let count = buffer.chars().count();
                    buffer.chars().skip(count.saturating_sub(room)).collect()
                };
                let pad = value_width.saturating_sub(shown.chars().count() + 1);
                spans.push(Span::styled(
                    format!("{shown}▏"),
                    // Reversed, so the typed text takes the terminal's own
                    // background colour: black on cyan is hard to read in a
                    // light theme, whose cyan is dark.
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::REVERSED),
                ));
                spans.push(Span::raw(" ".repeat(pad)));
            }
            None => {
                let (value, style) = match (&entry.value, entry.source) {
                    (Some(value), SettingSource::Set) => {
                        (escape_control_and_bidi(value), text_primary())
                    }
                    (Some(value), _) => (escape_control_and_bidi(value), text_dim()),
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
        let source_style = match entry.source {
            SettingSource::Set => Style::default().fg(Color::Green),
            _ => text_dim(),
        };
        spans.push(Span::raw("  "));
        spans.push(Span::styled(source.to_string(), source_style));
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
    if let Some(entry) = view.entries.get(form.selected) {
        for line in wrapped(
            "  ",
            "  ",
            &escape_control_and_bidi(&entry.description),
            width,
        ) {
            lines.push(Line::styled(line, text_dim()));
        }
    }
    for problem in &view.problems {
        for line in wrapped(
            "  Problem: ",
            "           ",
            &escape_control_and_bidi(problem),
            width,
        ) {
            lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
        }
    }
    if let Some(refusal) = &form.refusal {
        for line in wrapped("  ", "  ", &escape_control_and_bidi(refusal), width) {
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
            &format!("The check did not finish: {}", escape_control_and_bidi(why)),
            width,
        ) {
            lines.push(Line::styled(line, Style::default().fg(Color::Red)));
        }
    } else if let Some(report) = &form.report {
        // PRD #2662 M5c fix round 2 (A2): the report quotes the cluster,
        // so its text is escaped before it reaches the
        // terminal, as the CLI's rendering escapes it.
        let report = &report.for_person();
        for piece in &report.pieces {
            let mark = crate::substrate::piece_mark(piece.state);
            let style = match piece.state {
                crate::substrate::check::PieceState::Pass => Style::default().fg(Color::Green),
                crate::substrate::check::PieceState::Fail => Style::default().fg(Color::Red),
                crate::substrate::check::PieceState::Skipped => text_dim(),
                crate::substrate::check::PieceState::Info
                | crate::substrate::check::PieceState::Unknown => {
                    Style::default().fg(Color::Yellow)
                }
                crate::substrate::check::PieceState::Warn => {
                    Style::default().fg(crate::palette::HEALTH_WARN)
                }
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
    (lines, rows_at)
}

/// PRD #2662 M9d: **Change install settings**: what the installation fixed,
/// each with its value, then the sizes, which Save writes to the deck at once.
fn install_lines(
    form: &SubstrateForm,
    view: &SubstrateSettingsView,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in wrapped(
        "  ",
        "  ",
        crate::cluster_setup::words::INSTALL_SETTINGS_LEAD,
        width,
    ) {
        lines.push(Line::styled(line, text_dim()));
    }
    lines.push(Line::from(""));
    let key_width = view
        .entries
        .iter()
        .map(|entry| entry.key.chars().count())
        .chain([KEY_WIDTH])
        .max()
        .unwrap_or(KEY_WIDTH)
        .min(KEY_WIDTH_MAX);
    let value_width = width.saturating_sub(3 + key_width + 2 + 2 + SOURCE_WIDTH);
    let row = |marker: &str, entry: &SettingEntry, value: String, style: Style| {
        Line::from(vec![
            Span::styled(
                format!(
                    "{marker}{:key_width$}  ",
                    cut(&escape_control_and_bidi(&entry.key), key_width)
                ),
                style,
            ),
            Span::styled(format!("{:value_width$}", cut(&value, value_width)), style),
            Span::raw("  "),
            Span::styled(source_words(entry.source).to_string(), text_dim()),
        ])
    };
    for entry in view
        .entries
        .iter()
        .filter(|entry| entry.source == SettingSource::Installed)
    {
        let value = entry
            .value
            .as_deref()
            .map_or_else(|| "—".to_string(), escape_control_and_bidi);
        lines.push(row("   ", entry, value, text_dim()));
    }
    lines.push(Line::from(""));
    lines.push(Line::styled(
        format!("  {}", crate::cluster_setup::words::AGENT_SIZE),
        text_primary().add_modifier(Modifier::BOLD),
    ));
    for i in form.size_rows() {
        let entry = &view.entries[i];
        let selected = i == form.selected;
        let style = if selected {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            text_primary()
        };
        let value = match (
            selected.then_some(form.editing.as_ref()).flatten(),
            &entry.value,
        ) {
            (Some(buffer), _) => format!("{}▏", escape_control_and_bidi(buffer)),
            (None, Some(value)) => escape_control_and_bidi(value),
            (None, None) => "—".to_string(),
        };
        lines.push(row(
            if selected { " › " } else { "   " },
            entry,
            value,
            style,
        ));
    }
    lines.push(Line::from(""));
    if let Some(refusal) = &form.refusal {
        for line in wrapped("  ", "  ", &escape_control_and_bidi(refusal), width) {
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
    if form.asked_agent {
        for line in wrapped(
            "  ",
            "  ",
            crate::cluster_setup::words::ASK_AGENT_ELSEWHERE,
            width,
        ) {
            lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
        }
        lines.push(Line::styled(
            format!("    {}", crate::cluster_setup::SETUP_COMMAND),
            text_primary().add_modifier(Modifier::BOLD),
        ));
    }
    lines
}

/// Draw the form over `area`; returns its buttons' click targets.
pub(super) fn render(frame: &mut Frame, area: Rect, form: &SubstrateForm) -> Vec<(Action, Rect)> {
    let popup_width = POPUP_MAX_WIDTH.min(area.width.saturating_sub(2));
    let inner_width = usize::from(popup_width.saturating_sub(2));
    let (lines, rows_at) = body_lines_with_rows(form, inner_width.saturating_sub(1));
    form.rows_at.set(rows_at);
    // Body, then a blank row, the button row and the hint: plus the border.
    let wanted = lines.len().saturating_add(3 + 2);
    let popup_height = wanted.min(usize::from(area.height.saturating_sub(2))) as u16;
    let x = area.x + (area.width.saturating_sub(popup_width)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = Rect::new(x, y, popup_width, popup_height);

    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(if form.install_view {
            format!(" {} ", crate::cluster_setup::CHANGE_INSTALL_SETTINGS)
        } else {
            " Substrate connection ".to_string()
        })
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup_area);
    frame.render_widget(block, popup_area);

    let footer_height: u16 = 3.min(inner.height);
    let body_height = inner.height.saturating_sub(footer_height);
    let overflow = lines.len().saturating_sub(usize::from(body_height));
    form.overflow.set(overflow);
    form.body_height.set(usize::from(body_height));
    let scroll = form.scroll.min(overflow);
    frame.render_widget(
        Paragraph::new(lines).scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
        Rect::new(inner.x, inner.y, inner.width, body_height),
    );
    let footer_area = Rect::new(inner.x, inner.y + body_height, inner.width, footer_height);
    let ready = form.ready();
    let hint = if form.saving {
        "  Saving… the daemon may already have written it, so it cannot be cancelled"
    } else if form.editing.is_some() {
        "  Enter save · Ctrl+u clear · Esc cancel"
    } else if !ready {
        "  Esc close"
    } else if form.install_view {
        "  ↑/↓ select a size · Enter edit · a ask an agent · c credentials · Esc back"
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
            Button::new(
                "Cancel",
                "Esc",
                Action::Substrate(Press::Cancel),
                !form.saving,
            ),
        ]
    } else if ready && form.install_view {
        vec![
            Button::new("Edit", "Enter", Action::Substrate(Press::Edit), true),
            Button::new(
                crate::cluster_setup::ASK_AN_AGENT,
                "a",
                Action::Substrate(Press::AskAgent),
                true,
            ),
            Button::new(
                crate::cluster_setup::manage::CHANGE_CREDENTIALS,
                "c",
                Action::Substrate(Press::Credentials),
                crate::cluster_link::connection::attached().is_some(),
            ),
            Button::new("Back", "Esc", Action::Substrate(Press::Close), true),
        ]
    } else if !ready {
        // Nothing to edit or test until the daemon has answered with its
        // settings: a deck outside a cluster never will.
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

    /// A word wider than the room, such as a values file's path, is broken
    /// across lines rather than running past the box's border, where the
    /// screen would cut it off.
    #[test]
    fn a_word_wider_than_the_room_is_broken_not_cut() {
        let path = format!("/home/dev/{},", "a".repeat(40));
        let text = format!("the values file {path} which names the deck");
        let lines = wrapped("  • ", "    ", &text, 24);
        for line in &lines {
            assert!(line.chars().count() <= 24, "{line:?} in {lines:?}");
        }
        let joined: String = lines
            .iter()
            .map(|line| line.trim_start_matches("  • ").trim_start())
            .collect::<Vec<_>>()
            .join("");
        assert!(joined.contains(&path), "{lines:?}");
    }
    /// A line is measured in terminal cells: wide characters (a CJK path,
    /// say) count two, so no line is wider than the width asked for, even a
    /// width narrower than the indent plus a few cells.
    #[test]
    fn lines_are_measured_in_terminal_cells() {
        use unicode_width::UnicodeWidthStr as _;
        let path = format!("/home/{}/kubeconfig", "設定".repeat(12));
        let text = format!("the kubeconfig {path} names the cluster");
        for width in [24, 10] {
            let lines = wrapped("  • ", "    ", &text, width);
            for line in &lines {
                assert!(
                    line.width() <= width,
                    "{line:?} is {} cells in {lines:?}",
                    line.width()
                );
            }
            let joined: String = lines
                .iter()
                .map(|line| line.trim_start_matches("  • ").trim_start())
                .collect::<Vec<_>>()
                .join("");
            assert!(joined.contains(&path), "{lines:?}");
        }
        // An emoji drawn wide by its variation selector, and one a joiner
        // makes of several, are each one cluster of two cells.
        for emoji in ["\u{2601}\u{fe0f}", "\u{1f469}\u{200d}\u{1f4bb}"] {
            let word = emoji.repeat(5);
            for width in [4, 5, 7] {
                let lines = wrapped("", "", &word, width);
                for line in &lines {
                    assert!(
                        line.width() <= width,
                        "{line:?} is {} cells at width {width} in {lines:?}",
                        line.width()
                    );
                }
                assert_eq!(lines.concat(), word, "{lines:?}");
            }
        }
    }
    use crate::substrate::cluster_deck::fixture::install;
    use crate::substrate::settings::{self, SubstrateSettings};
    use spec::spec;

    /// The row a setting is on: the installation's come first.
    fn row(key: &str) -> usize {
        install().entries().len() + settings::KEYS.iter().position(|k| *k == key).unwrap()
    }

    fn ready_form() -> SubstrateForm {
        let view = settings::view(
            &SubstrateSettings::default(),
            std::path::Path::new("/cfg/substrate.toml"),
            &install(),
            vec![],
        );
        SubstrateForm::seeded(Some(&view), None, None, true)
    }

    /// Scenario: Press Enter on a row the installation fixed. Change install settings opens on the agents' CPU, listing what the install fixed; Down chooses memory, Enter edits it, and Esc goes back to the whole form.
    #[spec("cluster/setup/080")]
    #[test]
    fn setup_080_a_row_the_installation_fixed_opens_change_install_settings() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        press(&mut ui, Press::Edit);
        assert!(ui.substrate.editing.is_none());
        assert!(ui.substrate.install_view);
        assert_eq!(ui.substrate.selected, row("size.cpu"));
        assert!(ui.substrate.refusal.is_none());
        let (text, targets) = drawn_form(&ui.substrate, 100, 30);
        insta::assert_snapshot!("change_install_settings", text);
        assert!(
            targets
                .iter()
                .any(|(a, _)| matches!(a, Action::Substrate(Press::AskAgent)))
        );
        // Only the sizes can be chosen.
        press(&mut ui, Press::Up);
        assert_eq!(ui.substrate.selected, row("size.cpu"));
        press(&mut ui, Press::Down);
        assert_eq!(ui.substrate.selected, row("size.memory"));
        press(&mut ui, Press::Down);
        assert_eq!(ui.substrate.selected, row("size.memory"));
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(""));
        press(&mut ui, Press::Cancel);
        // Ask an agent shows the command to run on this computer.
        assert!(matches!(
            handle_key(
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
                &mut ui
            ),
            Action::Substrate(Press::AskAgent)
        ));
        press(&mut ui, Press::AskAgent);
        let (text, _) = drawn_form(&ui.substrate, 80, 24);
        insta::assert_snapshot!("change_install_settings_asked_80x24", text);
        assert!(
            text.contains(crate::cluster_setup::SETUP_COMMAND),
            "the whole command shows: {text}"
        );
        press(&mut ui, Press::Close);
        assert!(!ui.substrate.install_view);
        assert_eq!(ui.substrate.selected, 0, "the row chosen before");
        assert_eq!(ui.mode, UiMode::SubstrateConnection);
        press(&mut ui, Press::Close);
        assert_eq!(ui.mode, UiMode::Normal);
    }

    fn drawn_form(form: &SubstrateForm, width: u16, height: u16) -> (String, Vec<(Action, Rect)>) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut targets = Vec::new();
        terminal
            .draw(|frame| targets = render(frame, frame.area(), form))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        (text, targets)
    }

    #[test]
    fn an_edit_starts_empty_for_a_default_and_from_the_stored_value_when_set() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        // size.memory is a default: an untouched edit must not pin it.
        ui.substrate.selected = row("size.memory");
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(""));
        press(&mut ui, Press::Cancel);
        assert!(ui.substrate.editing.is_none());
        let image = format!("img@sha256:{}", "0".repeat(64));
        let stored = SubstrateSettings {
            image: Some(image.clone()),
            ..SubstrateSettings::default()
        };
        let view = settings::view(&stored, std::path::Path::new("/x"), &install(), vec![]);
        ui.substrate = SubstrateForm::seeded(Some(&view), None, None, true);
        ui.substrate.selected = row("image");
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(image.as_str()));
        // MD1 fix round 3 (R3-L5): a withheld value is not offered for
        // editing; the edit starts empty.
        let withheld = SubstrateSettings {
            image: Some("img:1".into()),
            ..SubstrateSettings::default()
        };
        let view = settings::view(&withheld, std::path::Path::new("/x"), &install(), vec![]);
        assert_eq!(
            view.entry("image").and_then(|e| e.value.as_deref()),
            Some(settings::WITHHELD_VALUE)
        );
        ui.substrate = SubstrateForm::seeded(Some(&view), None, None, true);
        ui.substrate.selected = row("image");
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(""));
    }

    #[test]
    fn typing_goes_to_the_edit_and_escape_cancels_it_before_it_closes_the_form() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        ui.substrate.selected = row("image");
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
                    round: 0,
                    key: "size.memory".into(),
                    result: Err(SaveFailure::Refused("\"lots\" is not a usable size".into())),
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

    /// The daemon writes the change and its answer misses the deadline: the
    /// save is unconfirmed, not refused. A capability exchange that stalls
    /// before anything is sent is not sent (PR #2732 review).
    #[tokio::test]
    async fn a_save_whose_answer_misses_the_deadline_is_unconfirmed() {
        use crate::substrate::save_staged;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let committed = Arc::new(AtomicBool::new(false));
        let late = save_staged(Duration::from_millis(20), async { Ok(Some(())) }, |()| {
            let committed = committed.clone();
            async move {
                committed.store(true, Ordering::SeqCst);
                std::future::pending::<Result<(), ClientError>>().await
            }
        })
        .await;
        assert!(committed.load(Ordering::SeqCst));
        assert!(
            matches!(&late, Err(SaveFailure::Unconfirmed(error)) if crate::substrate::save_failure_why(error) == "the deck did not answer within 0s"),
            "{late:?}"
        );
        let stalled = save_staged(
            Duration::from_millis(20),
            std::future::pending::<Result<Option<()>, ClientError>>(),
            |()| async { Ok::<(), ClientError>(()) },
        )
        .await;
        assert!(
            matches!(stalled, Err(SaveFailure::NotSent(ClientError::TimedOut(_)))),
            "{stalled:?}"
        );
        let refused = save_staged(Duration::from_secs(1), async { Ok(Some(())) }, |()| async {
            Err::<(), _>(ClientError::Server("not a size".into()))
        })
        .await;
        assert!(
            matches!(&refused, Err(SaveFailure::Refused(why)) if why == "not a size"),
            "{refused:?}"
        );
    }

    /// A save that never left the TUI (the capability exchange ran out of
    /// time) says it was not sent and keeps the edit open to save again
    /// (PR #2732 review).
    #[test]
    fn a_save_that_was_not_sent_keeps_the_edit_open() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.editing = Some(
            "img@sha256:1111111111111111111111111111111111111111111111111111111111111111".into(),
        );
        ui.substrate.saving = true;
        ui.substrate.save_round = 1;
        let generation = ui.substrate.generation;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Saved {
                    round: 1,
                    key: "image".into(),
                    result: Err(SaveFailure::NotSent(ClientError::TimedOut(
                        Duration::from_secs(15),
                    ))),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("img@sha256:1111111111111111111111111111111111111111111111111111111111111111")
        );
        assert!(!ui.substrate.saving);
        assert_eq!(
            ui.substrate.refusal.as_deref(),
            Some(
                "image was not saved: it was not sent to the deck (the deck did not answer within 15s). The edit is still open: save it again."
            )
        );
    }

    /// A reading of the settings asked for after an unconfirmed save, which
    /// arrives once a second save's answer is shown, is older than it and is
    /// dropped, whether it read the settings or failed (PR #2732 review).
    #[test]
    fn a_reading_after_an_unconfirmed_save_does_not_hide_a_later_save() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        let generation = ui.substrate.generation;
        let stored = |image: &str| {
            settings::view(
                &SubstrateSettings {
                    image: Some(image.into()),
                    ..SubstrateSettings::default()
                },
                std::path::Path::new("/cfg/substrate.toml"),
                &install(),
                vec![],
            )
        };
        // Save 1 is unconfirmed; the form reads the settings again, tagged 1.
        ui.substrate.save_round = 2;
        ui.substrate.editing = Some(
            "img@sha256:2222222222222222222222222222222222222222222222222222222222222222".into(),
        );
        ui.substrate.saving = true;
        // Save 2 is answered with the newer value.
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Saved {
                    round: 2,
                    key: "image".into(),
                    result: Ok(GatedQuery::Answered(stored("img@sha256:2222222222222222222222222222222222222222222222222222222222222222"))),
                },
            ))
            .unwrap();
        // Then the reading asked for after save 1 arrives, read before it.
        for result in [
            Ok(GatedQuery::Answered(stored(
                "img@sha256:1111111111111111111111111111111111111111111111111111111111111111",
            ))),
            Err("the deck did not answer in time".to_string()),
        ] {
            ui.substrate
                .tx
                .send((generation, Answer::Loaded { round: 1, result }))
                .unwrap();
        }
        drain(&mut ui);
        assert_eq!(ui.substrate.status, Status::Ready);
        let shown = ui.substrate.settings.as_ref().unwrap();
        assert_eq!(
            shown.entry("image").and_then(|e| e.value.as_deref()),
            Some("img@sha256:2222222222222222222222222222222222222222222222222222222222222222")
        );
        assert_eq!(ui.substrate.saved.as_deref(), Some("Saved image."));
        // A reading asked for after save 2 is shown.
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Loaded {
                    round: 2,
                    result: Ok(GatedQuery::Answered(stored("img@sha256:3333333333333333333333333333333333333333333333333333333333333333"))),
                },
            ))
            .unwrap();
        drain(&mut ui);
        let shown = ui.substrate.settings.as_ref().unwrap();
        assert_eq!(
            shown.entry("image").and_then(|e| e.value.as_deref()),
            Some("img@sha256:3333333333333333333333333333333333333333333333333333333333333333")
        );
    }

    /// A save whose reply was lost, then a reading of the settings that
    /// fails: the form says both, that the save may have been written and
    /// that the settings could not be read (PR #2732 review).
    #[test]
    fn an_unconfirmed_save_stays_in_view_when_the_reading_after_it_fails() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.editing = Some(
            "img@sha256:1111111111111111111111111111111111111111111111111111111111111111".into(),
        );
        ui.substrate.saving = true;
        ui.substrate.save_round = 1;
        let generation = ui.substrate.generation;
        for answer in [
            Answer::Saved {
                round: 1,
                key: "image".into(),
                result: Err(SaveFailure::Unconfirmed(ClientError::Unanswered(
                    "the connection broke".into(),
                ))),
            },
            Answer::Loaded {
                round: 1,
                result: Err("the deck did not answer in time".into()),
            },
        ] {
            ui.substrate.tx.send((generation, answer)).unwrap();
        }
        drain(&mut ui);
        // Wide enough that no sentence wraps.
        let (lines, _) = body_lines_with_rows(&ui.substrate, 400);
        let text: String = lines.iter().map(|line| line.to_string() + "\n").collect();
        assert!(text.contains("image was not confirmed:"), "{text}");
        assert!(text.contains("may or may not have been saved"), "{text}");
        assert!(
            text.contains("The settings could not be read: the deck did not answer in time"),
            "{text}"
        );
    }

    /// An unconfirmed save closes the edit, says it was not confirmed (not
    /// "not saved"), and drops a report that may be about the settings
    /// before it, as the desktop app does.
    #[test]
    fn an_unconfirmed_save_closes_the_edit_and_says_it_may_have_been_saved() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.editing = Some(
            "img@sha256:1111111111111111111111111111111111111111111111111111111111111111".into(),
        );
        ui.substrate.saving = true;
        ui.substrate.report = Some(tested(true));
        let generation = ui.substrate.generation;
        let round = ui.substrate.save_round;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Saved {
                    round,
                    key: "image".into(),
                    result: Err(SaveFailure::Unconfirmed(ClientError::TimedOut(
                        Duration::from_secs(15),
                    ))),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert!(ui.substrate.editing.is_none());
        assert!(!ui.substrate.saving);
        assert!(ui.substrate.report.is_none());
        assert_eq!(
            ui.substrate.refusal.as_deref(),
            Some(
                crate::substrate::save_unconfirmed_sentence(
                    "image",
                    "the deck did not answer within 15s"
                )
                .as_str()
            )
        );
        let said = ui.substrate.refusal.clone().unwrap();
        assert!(said.starts_with("image was not confirmed:"), "{said}");
        assert!(!said.contains("was not saved"), "{said}");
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
        // A row that fits in the body's top scrolls back to the top.
        ui.substrate.body_height.set(20);
        ui.substrate.rows_at.set(3);
        press(&mut ui, Press::Down);
        assert_eq!(ui.substrate.scroll, 0);
        // One below it scrolls just far enough to show it on the last line.
        ui.substrate.body_height.set(4);
        press(&mut ui, Press::Down);
        assert_eq!(ui.substrate.scroll, 3 + 2 + 1 - 4);
    }

    /// PRD #2662 M5c fix round 2 (A2): the check's report quotes what
    /// the cluster answered, so a hostile answer reaches the TUI's report view
    /// escaped, as does the reason a check did not finish.
    #[test]
    fn the_check_report_s_text_is_escaped_in_the_tui() {
        use crate::substrate::check::{CheckPiece, PieceId, PieceState};
        let mut form = ready_form();
        form.report = Some(SubstrateTestReport::from_pieces(
            "a".into(),
            vec![CheckPiece {
                id: PieceId::ControlApi,
                state: PieceState::Fail,
                message: "name evil\u{1b}]52;c;REVB\u{7}ctx".into(),
                remedy: Some("fix \u{202e}it".into()),
            }],
        ));
        let (lines, _) = body_lines_with_rows(&form, 400);
        let text: String = lines.iter().map(|line| line.to_string() + "\n").collect();
        assert!(
            !text
                .chars()
                .any(|c| (c.is_control() && c != '\n')
                    || crate::untrusted_text::is_bidi_format_char(c)),
            "{text:?}"
        );
        assert!(
            text.contains("name evil\\u{1b}]52;c;REVB\\u{7}ctx"),
            "{text}"
        );
        assert!(text.contains("fix \\u{202e}it"), "{text}");

        form.report = None;
        form.test_failed = Some("the daemon said \u{1b}[2J".into());
        let (lines, _) = body_lines_with_rows(&form, 400);
        let text: String = lines.iter().map(|line| line.to_string() + "\n").collect();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(text.contains("the daemon said \\u{1b}[2J"), "{text}");
    }

    /// PRD #2662 M9b: a warning in the check's report, such as the cluster's
    /// certificate, is drawn in the TUI's warning colour, as the desktop
    /// draws it in its own.
    #[test]
    fn a_warning_in_the_check_s_report_uses_the_warning_colour() {
        use crate::substrate::check::{CheckPiece, PieceId, PieceState};
        let mut form = ready_form();
        form.report = Some(SubstrateTestReport::from_pieces(
            "a".into(),
            vec![CheckPiece {
                id: PieceId::ControlApi,
                state: PieceState::Warn,
                message: "the certificate expires soon".into(),
                remedy: None,
            }],
        ));
        let (lines, _) = body_lines_with_rows(&form, 400);
        let warned: Vec<_> = lines
            .iter()
            .filter(|line| line.to_string().contains("the certificate expires soon"))
            .collect();
        assert_eq!(warned.len(), 1, "{lines:?}");
        assert_eq!(warned[0].style.fg, Some(crate::palette::HEALTH_WARN));
    }

    fn tested(ok: bool) -> SubstrateTestReport {
        SubstrateTestReport::from_pieces(
            "a".into(),
            vec![crate::substrate::check::scope_piece(
                if ok { "ok" } else { "old" },
                None,
            )],
        )
    }

    /// The check of the attached deck in a cluster asks for its atespace: the
    /// form draws the command with the deck's saved kubeconfig and context.
    #[test]
    fn a_check_s_command_is_drawn_with_the_deck_s_cluster() {
        use crate::substrate::check::{AtespaceFinding, atespace_piece};
        use crate::substrate::control::ControlError;
        crate::cluster_link::connection::set_attached(
            crate::cluster_link::registry::ClusterDeckEntry {
                name: "team-deck".into(),
                id: "k7m2q4xa".into(),
                kubeconfig: Some("/home/dev/prod-config".into()),
                context: "prod-east".into(),
                namespace: "team-a".into(),
            },
        );
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        let missing = AtespaceFinding::Failed(ControlError::NotFound("no".into()));
        ui.substrate
            .tx
            .send((
                ui.substrate.generation,
                Answer::Tested {
                    round: ui.substrate.check_round,
                    result: Ok(GatedQuery::Answered(SubstrateTestReport::from_pieces(
                        "ns-a".into(),
                        vec![atespace_piece("ns-a", "deck", &missing)],
                    ))),
                },
            ))
            .unwrap();
        drain(&mut ui);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(200, 60)).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), &ui.substrate);
            })
            .unwrap();
        let drawn: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
            .replace('│', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            drawn.contains("kubectl ate --kubeconfig /home/dev/prod-config --context prod-east create atespace ns-a"),
            "{drawn}"
        );
    }

    #[test]
    fn no_edit_starts_while_a_check_runs() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.selected = row("image");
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
                round: 0,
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

    /// Once Save is sent, Cancel (the button and Escape) does nothing until
    /// the daemon answers: the write may already have happened, so the edit
    /// stays open, saving, and the answer closes it.
    #[test]
    fn an_edit_whose_save_was_sent_cannot_be_cancelled() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        ui.substrate.selected = row("image");
        press(&mut ui, Press::Edit);
        ui.substrate.editing = Some("img:2".into());
        press(&mut ui, Press::Save);
        assert!(ui.substrate.saving);
        let Action::Substrate(cancel) =
            handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), &mut ui)
        else {
            panic!("Escape asks to cancel");
        };
        press(&mut ui, cancel);
        assert_eq!(ui.substrate.editing.as_deref(), Some("img:2"));
        assert!(ui.substrate.saving);
        let view = ui.substrate.settings.clone().unwrap();
        let generation = ui.substrate.generation;
        let round = ui.substrate.save_round;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Saved {
                    round,
                    key: "image".into(),
                    result: Ok(GatedQuery::Answered(view)),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert!(ui.substrate.editing.is_none());
        assert!(!ui.substrate.saving);
    }

    /// An answer to an earlier save does not close or blame the edit open
    /// now.
    #[test]
    fn an_earlier_save_s_answer_leaves_the_current_edit_alone() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.substrate.save_round = 2;
        ui.substrate.editing = Some("new".into());
        let view = ui.substrate.settings.clone().unwrap();
        let generation = ui.substrate.generation;
        for result in [
            Err(SaveFailure::Refused("refused".to_string())),
            Err(SaveFailure::Unconfirmed(ClientError::Unanswered(
                "no answer".to_string(),
            ))),
            Err(SaveFailure::NotSent(ClientError::TimedOut(
                Duration::from_secs(1),
            ))),
            Ok(GatedQuery::Answered(view)),
        ] {
            ui.substrate
                .tx
                .send((
                    generation,
                    Answer::Saved {
                        round: 1,
                        key: "image".into(),
                        result,
                    },
                ))
                .unwrap();
        }
        drain(&mut ui);
        assert_eq!(ui.substrate.editing.as_deref(), Some("new"));
        assert!(ui.substrate.refusal.is_none());
        assert!(ui.substrate.saved.is_none());
    }

    /// Greptile's case on PR 2732: at 80x20 a settings file path that takes
    /// two lines pushes the last row below the body. Choosing
    /// it with Down and pressing Enter shows the row and its editor, after a
    /// report had scrolled the body to its verdict as well.
    #[test]
    fn the_selected_row_and_its_editor_stay_in_view_on_a_short_terminal() {
        use ratatui::{Terminal, backend::TestBackend};
        let view = settings::view(
            &SubstrateSettings::default(),
            std::path::Path::new(
                "/home/someone-with-a-rather-long-name/.config/dot-agent-deck/nested/substrate.toml",
            ),
            &install(),
            vec![],
        );
        let mut ui = UiState {
            substrate: SubstrateForm::seeded(Some(&view), None, None, true),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut draw = |ui: &UiState| {
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    render(frame, area, &ui.substrate);
                })
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let rows = view.entries.len();
        // The last row, whichever key that is.
        let last = view.entries[rows - 1].key.clone();
        let chosen = format!("› {last}");
        let grid = draw(&ui);
        assert!(grid.contains("Settings file:"), "{grid}");
        assert!(
            !grid.contains(last.as_str()),
            "the row starts below the body:\n{grid}"
        );
        for _ in 1..rows {
            press(&mut ui, Press::Down);
            draw(&ui);
        }
        let grid = draw(&ui);
        assert!(
            grid.contains(chosen.as_str()),
            "the chosen row is shown:\n{grid}"
        );
        // A finished check scrolled to its verdict; Enter still shows the edit.
        ui.substrate.scroll = usize::MAX;
        press(&mut ui, Press::Edit);
        let grid = draw(&ui);
        assert!(
            grid.lines()
                .any(|line| line.contains(chosen.as_str()) && line.contains('▏')),
            "the editor is shown on its row:\n{grid}"
        );
    }

    /// PRD #2662 M5c fix round 5 (A5-3): a paste goes into the edit as
    /// pasted, but for the one line break a copied line ends with. A line
    /// break or control character inside it is kept for the daemon to refuse
    /// rather than dropped into another value, and the edit is drawn escaped.
    #[test]
    fn a_paste_goes_into_the_edit_as_pasted() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        paste(&mut ui, "ignored without an edit");
        assert!(ui.substrate.editing.is_none());
        ui.substrate.editing = Some("reg".into());
        ui.substrate.refusal = Some("old refusal".into());
        paste(&mut ui, "istry.example.com/agent:1\r\n");
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("registry.example.com/agent:1")
        );
        assert!(ui.substrate.refusal.is_none());
        paste(&mut ui, "\u{1b}\nsecond line\n");
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("registry.example.com/agent:1\u{1b}\nsecond line")
        );
        let grid = form_text(&ui.substrate);
        assert!(grid.contains("second line"), "the edit is drawn:\n{grid}");
        assert!(
            !grid.contains('\u{1b}'),
            "the edit is drawn escaped:\n{grid}"
        );
        ui.substrate.saving = true;
        paste(&mut ui, "more");
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some("registry.example.com/agent:1\u{1b}\nsecond line")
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

    /// The form drawn 110x40.
    fn form_text(form: &SubstrateForm) -> String {
        let buffer = super::super::draw_to_buffer(110, 40, |frame| {
            let area = frame.area();
            render(frame, area, form);
        });
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    /// PRD #2662 M5c fix round 4 (R4-3, A4-2, A4-4): what the form draws
    /// from the deck here (a stored value, a problem, a refusal, why the
    /// settings could not be read) is escaped, and a stored value holding a
    /// hidden character is not put into an edit, where saving it untouched
    /// would keep it.
    #[test]
    fn the_form_escapes_the_deck_s_words_and_edits_no_hidden_value() {
        let stored = settings::parse("[network]\nallow = \"pr\\u202eod.invalid\"\n").unwrap();
        let view = settings::view(
            &stored,
            std::path::Path::new("/cfg/sub\u{202e}strate.toml"),
            &install(),
            vec!["/k/x\u{1b}[2J: failed".into()],
        );
        let mut ui = UiState {
            substrate: SubstrateForm::seeded(Some(&view), None, None, true),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        ui.substrate.refusal = Some("image was not saved: \"img\u{202e}gnp\" is not pinned".into());
        let text = form_text(&ui.substrate);
        for hidden in ['\u{202e}', '\u{1b}'] {
            assert!(!text.contains(hidden), "{hidden:?} in {text}");
        }
        assert!(text.contains("img\\u{202e}gnp"), "{text}");
        assert!(text.contains("x\\u{1b}[2J"), "{text}");
        ui.substrate.selected = view
            .entries
            .iter()
            .position(|e| e.key == "network.allow")
            .unwrap();
        ui.substrate.refusal = None;
        press(&mut ui, Press::Edit);
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some(""),
            "a hidden value is not edited"
        );

        ui.substrate.editing = None;
        ui.substrate.status = Status::Failed("no file \u{202e}x\u{1b}[2J".into());
        let text = form_text(&ui.substrate);
        assert!(
            !text.contains('\u{202e}') && !text.contains('\u{1b}'),
            "{text}"
        );
        assert!(text.contains("\\u{202e}x\\u{1b}[2J"), "{text}");
    }
}

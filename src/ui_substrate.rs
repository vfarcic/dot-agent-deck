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
//! - **Set up Substrate…** (PRD #2662 M5c) is the same form in guide mode
//!   ([`Guide`]): one step at a time, in the steps and words the daemon serves
//!   ([`crate::substrate::settings::SETUP_STEPS`]), each answer saved through
//!   the same `SetSubstrateSetting` as the form's edits, so leaving half-way
//!   keeps what was saved. It opens from New agent's **Set up Substrate…**
//!   (and goes back there), from this form's `s`, and nowhere else. Keys:
//!   Up/Down select, Enter edits and saves, Tab next step, Shift+Tab back,
//!   ◀/▶ choose the default placement, and on the Credentials step how Claude
//!   Code signs in (PRD #2662 MD1), and in an edit step through what the deck
//!   found, `t` test, Enter finish once the check passes, `w` save without
//!   testing, Escape leave.
//! - **Words.** The source of each value is the daemon's (`set`, `default`,
//!   `unset`), and the check's lines are the CLI's, through the shared
//!   [`crate::substrate`] helpers, so the CLI, the TUI and the desktop app say
//!   the same thing. A daemon that predates the settings gets
//!   [`crate::substrate::OLDER_DAEMON`], and nothing is sent to it.

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::daemon_client::{ClientError, GatedQuery};
use crate::daemon_protocol::RunsIn;
use crate::substrate::check::SubstrateTestReport;
use crate::substrate::discovery::{KubeContexts, SubstrateDiscovery};
use crate::substrate::settings::{ClaudeSignIn, SettingSource, SubstrateSettingsView};

use crate::substrate::{SETTINGS_TIMEOUT, TEST_TIMEOUT};
use crate::untrusted_text::escape_control_and_bidi;

/// PRD #2662 M5c: a daemon that serves the settings but numbers no guide
/// steps is older than the guide.
const GUIDE_TOO_OLD: &str = "This deck's daemon has no setup guide: it is older than this TUI. Edit the settings here, or restart the daemon on this version (dot-agent-deck daemon restart).";
/// The form's widest.
const POPUP_MAX_WIDTH: u16 = 112;
/// The setting column's narrowest: `control_api`, `token_file` and
/// `size.memory` fit. A longer key the daemon lists (`anthropic_key_secret`)
/// widens the column for every row, so the columns stay aligned.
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
    /// PRD #2662 M5c: open the guide from the settings form (`s`).
    Guide,
    /// The guide's next step (Tab).
    Next,
    /// The guide's previous step (Shift+Tab).
    Back,
    /// The default placement, on the guide's placement step (◀/▶).
    Place(RunsIn),
    /// PRD #2662 MD1: how Claude Code signs in, on the guide's Credentials
    /// step (◀/▶).
    SignIn(ClaudeSignIn),
    /// In an edit: the next (`true`) or previous of what the deck found.
    Propose(bool),
    /// Finish the guide once the check passed.
    Finish,
    /// Leave the guide without testing; what was saved stays.
    SaveWithoutTesting,
}

/// PRD #2662 M5c: where the guide was opened, so leaving it goes back there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GuideFrom {
    /// New agent's **Set up Substrate…**: the form comes back.
    NewAgent,
    /// The settings form's `s`: the settings form comes back.
    Settings,
}

/// PRD #2662 M5c: the guide's state while the form shows it.
pub(super) struct Guide {
    /// The step shown, counted from 1 as the daemon numbers them.
    pub(super) step: u32,
    from: GuideFrom,
    /// The kubeconfig's contexts, for the Cluster step.
    contexts: Option<KubeContexts>,
    /// What the cluster exposes, for the Addresses step.
    discovery: Option<SubstrateDiscovery>,
    discovering: bool,
    /// Why the context listing did not answer, shown on the Cluster step.
    contexts_failed: Option<String>,
    /// Why discovery did not answer, shown on the Addresses step.
    discovery_failed: Option<String>,
}

impl Guide {
    fn new(from: GuideFrom) -> Self {
        Self {
            step: 1,
            from,
            contexts: None,
            discovery: None,
            discovering: false,
            contexts_failed: None,
            discovery_failed: None,
        }
    }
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
    /// PRD #2662 M5c: the kubeconfig's contexts, for the guide, asked as
    /// listing number `round`.
    Contexts {
        round: u64,
        result: Result<GatedQuery<KubeContexts>, String>,
    },
    /// PRD #2662 M5c: the cluster's addresses, for the guide, asked as
    /// lookup number `round`.
    Discovered {
        round: u64,
        result: Result<GatedQuery<SubstrateDiscovery>, String>,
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
    /// PRD #2662 M5c: the latest context listing and address lookup asked
    /// for; an answer to an earlier one is dropped.
    contexts_round: u64,
    discovery_round: u64,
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
    /// PRD #2662 M5c: the guide, while the form shows it.
    pub(super) guide: Option<Guide>,
}

impl Default for SubstrateForm {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            link: None,
            generation: 0,
            contexts_round: 0,
            discovery_round: 0,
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
            guide: None,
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

    /// The rows the form shows, as indexes into the settings' entries: every
    /// setting, or in the guide the current step's.
    fn shown_rows(&self) -> Vec<usize> {
        let Some(view) = self.settings.as_ref() else {
            return Vec::new();
        };
        match &self.guide {
            None => (0..view.entries.len()).collect(),
            // PRD #2662 MD1: Claude Code's sign-in is a choice, not a row,
            // and its token Secret is asked only when it is used.
            Some(guide) => view
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.step.as_ref().is_some_and(|s| s.order == guide.step))
                .filter(|(_, e)| e.key != SIGN_IN_KEY)
                .filter(|(_, e)| {
                    e.key != TOKEN_KEY || self.sign_in() == Some(ClaudeSignIn::Subscription)
                })
                .map(|(i, _)| i)
                .collect(),
        }
    }

    /// PRD #2662 MD1: how the deck signs Claude Code in, when its daemon
    /// lists the setting (one older than MD1 does not).
    fn sign_in(&self) -> Option<ClaudeSignIn> {
        let entry = self.settings.as_ref()?.entry(SIGN_IN_KEY)?;
        Some(
            entry
                .value
                .as_deref()
                .and_then(|v| crate::substrate::settings::parse_claude_sign_in(v).ok())
                .unwrap_or_default(),
        )
    }

    /// PRD #2662 MD1: the guide is on the step that asks how Claude Code
    /// signs in.
    fn on_sign_in_step(&self) -> bool {
        let (Some(guide), Some(view)) = (&self.guide, &self.settings) else {
            return false;
        };
        view.entry(SIGN_IN_KEY)
            .and_then(|e| e.step.as_ref())
            .is_some_and(|step| step.order == guide.step)
    }

    /// PRD #2662 M5c: how many steps the guide has, as the daemon serves them.
    fn step_count(&self) -> u32 {
        self.settings
            .as_ref()
            .map_or(0, |view| view.steps.len() as u32)
    }

    /// PRD #2662 M5c: the settings form can open the guide: the daemon
    /// numbers its steps (one older than the guide serves none), and no
    /// check is running, as the Set up… button shows (fix round 2, R2-4).
    fn can_open_guide(&self) -> bool {
        self.guide.is_none() && self.ready() && self.step_count() > 0 && !self.testing
    }

    /// PRD #2662 M5c: the guide is on the step that asks where new agents run.
    fn on_placement_step(&self) -> bool {
        self.guide.is_some()
            && self
                .shown_rows()
                .iter()
                .any(|&i| self.key_at(i) == Some("default_runs_in"))
    }

    /// PRD #2662 M5c: the guide is on its last step, the connection check
    /// (the one that asks for no setting).
    fn on_check_step(&self) -> bool {
        self.guide.is_some() && self.ready() && self.shown_rows().is_empty()
    }

    /// PRD #2662 M5c: the last check passed, so the guide can finish.
    fn check_passed(&self) -> bool {
        self.report.as_ref().is_some_and(|report| report.ok)
    }

    fn key_at(&self, index: usize) -> Option<&str> {
        self.settings
            .as_ref()
            .and_then(|view| view.entries.get(index))
            .map(|entry| entry.key.as_str())
    }

    /// PRD #2662 M5c: select the first row of the guide's step, if the
    /// selection is not on it.
    fn select_in_step(&mut self) {
        let rows = self.shown_rows();
        if !rows.contains(&self.selected)
            && let Some(&first) = rows.first()
        {
            self.selected = first;
        }
    }

    /// PRD #2662 M5c: what the deck found for `key`, in the order ◀/▶ steps
    /// through it.
    fn proposals(&self, key: &str) -> Vec<String> {
        let Some(guide) = &self.guide else {
            return Vec::new();
        };
        // Only what the offer holds (fix rounds 3 and 4, A3-1, R4-4): a
        // value it does not offer is never put into the edit.
        match key {
            // The kubeconfig's current context first, as kubectl would use it.
            "context" => guide
                .contexts
                .as_ref()
                .map(|c| {
                    let offer = c.offer();
                    let mut found = offer.contexts;
                    if let Some(at) = offer
                        .current
                        .as_ref()
                        .and_then(|current| found.iter().position(|name| name == current))
                    {
                        let current = found.remove(at);
                        found.insert(0, current);
                    }
                    found
                })
                .unwrap_or_default(),
            "control_api" => guide
                .discovery
                .as_ref()
                .and_then(|d| d.offer().control_api)
                .into_iter()
                .collect(),
            "router" => guide
                .discovery
                .as_ref()
                .and_then(|d| d.offer().router)
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Scroll so the selected row is in view, as the last frame laid the
    /// body out: from the top when the row fits there (the settings file and
    /// the header stay in view), else with the row on the body's last line.
    fn reveal_selected(&mut self) {
        let height = self.body_height.get();
        let position = self
            .shown_rows()
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let line = self.rows_at.get() + position;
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
    form.view_round = form.save_round;
    form.guide = None;
    ui.mode = UiMode::SubstrateConnection;
    if ui.substrate.link.is_none() {
        // No daemon behind the controller: say so rather than spin.
        ui.substrate.status = Status::Failed("this TUI is not attached to a deck".into());
        return;
    }
    reload(&ui.substrate);
}

/// PRD #2662 M5c: open the form as the **Set up Substrate…** guide at its
/// first step, for the deck the TUI is attached to, asking the deck for the
/// kubeconfig's contexts to propose.
pub(super) fn open_guide(ui: &mut UiState, from: GuideFrom) {
    open(ui);
    ui.substrate.guide = Some(Guide::new(from));
    ask_contexts(&mut ui.substrate);
}

/// PRD #2662 M5c: ask the deck for the contexts of the kubeconfig its
/// settings name (or its own lookup), for the Cluster step. What the last
/// answer offered is dropped now, not when this one answers (fix round 5,
/// A5-1): it came from another kubeconfig, and ◀/▶ must not put it in the
/// edit while this lookup runs, or after it fails.
fn ask_contexts(form: &mut SubstrateForm) {
    if let Some(guide) = form.guide.as_mut() {
        guide.contexts = None;
        guide.contexts_failed = None;
    }
    form.contexts_round += 1;
    let round = form.contexts_round;
    form.send(move |client| {
        Box::pin(async move {
            Answer::Contexts {
                round,
                result: bounded(SETTINGS_TIMEOUT, client.list_kube_contexts(None)).await,
            }
        })
    });
}

/// PRD #2662 M5c: ask the deck what the cluster its settings reach exposes,
/// for the Addresses step. As for the contexts, what an earlier lookup
/// offered is dropped when this one starts (fix round 5, A5-1).
fn ask_discovery(form: &mut SubstrateForm) {
    let Some(guide) = form.guide.as_mut() else {
        return;
    };
    guide.discovery = None;
    guide.discovery_failed = None;
    if guide.discovering {
        return;
    }
    guide.discovering = true;
    form.discovery_round += 1;
    let round = form.discovery_round;
    form.send(move |client| {
        Box::pin(async move {
            Answer::Discovered {
                round,
                result: bounded(
                    crate::substrate::discovery::DISCOVERY_TIMEOUT + Duration::from_secs(5),
                    client.discover_substrate(),
                )
                .await,
            }
        })
    });
}

/// PRD #2662 M5c: leave the guide for where it was opened. What was saved
/// stays saved. Back in New agent, the form asks the deck again what it
/// offers, and, when the check `passed`, has **Substrate** chosen.
fn leave_guide(ui: &mut UiState, passed: bool) {
    let Some(guide) = ui.substrate.guide.take() else {
        return;
    };
    let form = &mut ui.substrate;
    form.editing = None;
    form.refusal = None;
    form.selected = 0;
    form.scroll = 0;
    match guide.from {
        GuideFrom::Settings => {
            // The settings form, as it was before `s`. What the guide still
            // waits for is dropped, a check included, so nothing it asked
            // for lands in the form or keeps it busy.
            form.generation += 1;
            form.testing = false;
            reload(form);
        }
        GuideFrom::NewAgent => {
            form.generation += 1;
            let Some(new_agent) = ui.new_pane_form.as_mut() else {
                ui.mode = UiMode::Normal;
                return;
            };
            new_agent.setup_chosen = false;
            // PRD #2662 (e2efix round 3): Finish records the person's choice,
            // Substrate; whatever closed the guide, the deck's options are
            // read again, a new read that drops any older one. Until that read
            // confirms Substrate, the form shows it asked for and starts
            // nothing (`decide_placement`).
            if passed {
                new_agent.choose_runs_in(crate::daemon_protocol::RunsIn::Substrate);
            }
            new_agent.focused = FormField::RunIn;
            if let Some(new_agent) = ui.new_pane_form.as_ref() {
                ask_whether_substrate_is_offered(ui, new_agent);
            }
            ui.mode = UiMode::NewPaneForm;
        }
    }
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
                // A daemon older than the guide serves no steps: say so
                // rather than show a guide with none.
                if form.guide.is_some() && form.step_count() == 0 {
                    form.guide = None;
                    form.refusal = Some(GUIDE_TOO_OLD.to_string());
                }
                form.select_in_step();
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
                let mut said = if cleared {
                    format!("Cleared {shown}.")
                } else {
                    format!("Saved {shown}.")
                };
                // Saved with the kubeconfig, as one choice (fix round 6).
                if crate::substrate::context_cleared_by(&key, form.settings.as_ref(), &view) {
                    said = format!("{said} {}", crate::substrate::CONTEXT_CLEARED);
                }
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
                cluster_changed(form, &key);
                // PRD #2662 MD1: a sign-in change can hide the selected row.
                form.select_in_step();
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
                // It may be saved (fix round 6, R6-3): what was offered for
                // the kubeconfig or context before it is offered no more.
                cluster_changed(form, &key);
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
            // PRD #2662 M5c: the guide's proposals. A daemon without them
            // (no `substrate-setup`) leaves the steps typed, saying nothing.
            Answer::Contexts { round, .. } if round != form.contexts_round => {}
            Answer::Contexts { result, .. } => {
                if let Some(guide) = form.guide.as_mut() {
                    match result {
                        Ok(GatedQuery::Answered(contexts)) => {
                            guide.contexts = Some(contexts);
                            guide.contexts_failed = None;
                        }
                        Ok(GatedQuery::Unsupported) => {
                            guide.contexts = None;
                            guide.contexts_failed = None;
                        }
                        Err(why) => {
                            guide.contexts = None;
                            guide.contexts_failed = Some(why);
                        }
                    }
                }
            }
            Answer::Discovered { round, .. } if round != form.discovery_round => {}
            Answer::Discovered { result, .. } => {
                if let Some(guide) = form.guide.as_mut() {
                    guide.discovering = false;
                    match result {
                        Ok(GatedQuery::Answered(found)) => {
                            guide.discovery = Some(found);
                            guide.discovery_failed = None;
                        }
                        Ok(GatedQuery::Unsupported) => {
                            guide.discovery = None;
                            guide.discovery_failed = None;
                        }
                        Err(why) => {
                            guide.discovery = None;
                            guide.discovery_failed = Some(why);
                        }
                    }
                }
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
    let proposing = ui.substrate.guide.is_some()
        && ui
            .substrate
            .selected_key()
            .is_some_and(|key| !ui.substrate.proposals(key).is_empty());
    if let Some(buffer) = ui.substrate.editing.as_mut() {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        return match key.code {
            KeyCode::Esc => Action::Substrate(Press::Cancel),
            // PRD #2662 M5c: step through what the deck found.
            KeyCode::Left if proposing => Action::Substrate(Press::Propose(false)),
            KeyCode::Right if proposing => Action::Substrate(Press::Propose(true)),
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
    let form = &ui.substrate;
    let press = match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Press::Close,
        KeyCode::Down | KeyCode::Char('j') => Press::Down,
        KeyCode::Up | KeyCode::Char('k') => Press::Up,
        KeyCode::PageDown => Press::PageDown,
        KeyCode::PageUp => Press::PageUp,
        // PRD #2662 M5c: the guide's own keys.
        KeyCode::Tab if form.guide.is_some() => Press::Next,
        KeyCode::BackTab if form.guide.is_some() => Press::Back,
        KeyCode::Left if form.on_placement_step() => Press::Place(RunsIn::Local),
        KeyCode::Right if form.on_placement_step() => Press::Place(RunsIn::Substrate),
        KeyCode::Enter if form.on_placement_step() => Press::Next,
        KeyCode::Left if form.on_sign_in_step() => Press::SignIn(ClaudeSignIn::ApiKey),
        KeyCode::Right if form.on_sign_in_step() => Press::SignIn(ClaudeSignIn::Subscription),
        KeyCode::Enter if form.on_check_step() => {
            if form.check_passed() {
                Press::Finish
            } else {
                Press::Test
            }
        }
        KeyCode::Char('w') if form.on_check_step() => Press::SaveWithoutTesting,
        KeyCode::Char('s') if form.can_open_guide() => Press::Guide,
        KeyCode::Enter | KeyCode::Char('e') => Press::Edit,
        // In the guide, only where it shows the check.
        KeyCode::Char('t') if form.guide.is_none() || form.on_check_step() => Press::Test,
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
    let rows = form.shown_rows();
    let at = rows.iter().position(|&i| i == form.selected);
    match press {
        // Choosing a row brings it into view; in the guide, a row of the
        // step shown.
        Press::Up if form.editing.is_none() => {
            if let Some(&row) = at.and_then(|at| rows.get(at.saturating_sub(1))) {
                form.selected = row;
            }
            form.reveal_selected();
        }
        Press::Down if form.editing.is_none() => {
            let next = at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)));
            if let Some(&row) = rows.get(next) {
                form.selected = row;
            }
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
            // In the guide, only a row of the step shown, and not the
            // placement, which ◀/▶ choose.
            if form.ready()
                && form.editing.is_none()
                && !form.testing
                && at.is_some()
                && !form.on_placement_step()
            {
                // Start from the stored value; a default is not stored, so
                // saving an untouched edit does not pin it. A stored value
                // the deck does not use (fix round 4, A4-2) is not either:
                // shown escaped in the edit, it would read as another.
                let stored = form
                    .settings
                    .as_ref()
                    .and_then(|view| view.entries.get(form.selected))
                    .filter(|entry| entry.source == SettingSource::Set)
                    .and_then(|entry| entry.value.clone())
                    .filter(|value| crate::substrate::discovery::offerable(value))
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
            if form.ready()
                && form.editing.is_none()
                && !form.testing
                && (form.guide.is_none() || form.on_check_step())
            {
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
        // PRD #2662 M5c: leaving the guide goes back where it was opened.
        Press::Close | Press::SaveWithoutTesting if form.guide.is_some() => {
            if !form.saving {
                leave_guide(ui, false);
            }
        }
        Press::SaveWithoutTesting => {}
        Press::Close => {
            form.editing = None;
            form.refusal = None;
            form.generation += 1;
            ui.mode = UiMode::Normal;
        }
        Press::Guide => {
            if form.can_open_guide() && form.editing.is_none() {
                form.guide = Some(Guide::new(GuideFrom::Settings));
                form.saved = None;
                form.refusal = None;
                form.scroll = 0;
                form.select_in_step();
                ask_contexts(form);
            }
        }
        Press::Next | Press::Back => {
            if form.editing.is_some() || form.saving || form.testing {
                return;
            }
            let count = form.step_count();
            let Some(guide) = form.guide.as_mut() else {
                return;
            };
            guide.step = if press == Press::Next {
                (guide.step + 1).min(count.max(1))
            } else {
                guide.step.saturating_sub(1).max(1)
            };
            let step = guide.step;
            form.saved = None;
            form.refusal = None;
            form.scroll = 0;
            form.select_in_step();
            // The Addresses step proposes what the cluster exposes, read
            // with the Cluster step's answers.
            if step == ADDRESSES_STEP {
                ask_discovery(form);
            }
        }
        Press::Place(place) => {
            if form.on_placement_step() && form.ready() && !form.saving && !form.testing {
                save(
                    form,
                    "default_runs_in".to_string(),
                    crate::substrate::settings::runs_in_word(place).to_string(),
                );
            }
        }
        Press::SignIn(sign_in) => {
            if form.on_sign_in_step()
                && form.ready()
                && form.editing.is_none()
                && !form.saving
                && !form.testing
            {
                save(
                    form,
                    SIGN_IN_KEY.to_string(),
                    crate::substrate::settings::claude_sign_in_word(sign_in).to_string(),
                );
            }
        }
        Press::Propose(forward) => {
            let Some(key) = form.selected_key().map(str::to_owned) else {
                return;
            };
            let proposals = form.proposals(&key);
            if proposals.is_empty() || form.saving {
                return;
            }
            // The first press shows the first proposal; then each steps on.
            let shown = form
                .editing
                .as_deref()
                .and_then(|typed| proposals.iter().position(|p| p == typed));
            let next = match shown {
                None => 0,
                Some(at) if forward => (at + 1) % proposals.len(),
                Some(at) => (at + proposals.len() - 1) % proposals.len(),
            };
            form.editing = Some(proposals[next].clone());
            form.refusal = None;
        }
        Press::Finish => {
            if form.on_check_step() && form.check_passed() && !form.testing {
                leave_guide(ui, true);
            }
        }
    }
}

/// PRD #2662 M5c: after a save of `key` that went out, answered or not. A
/// new kubeconfig has other contexts, and a new kubeconfig or context
/// reaches another cluster, so what a lookup found for the old one, or will
/// find while it still runs, is not offered (fix round 5, A5-1; fix round 6,
/// R6-3, for a save whose answer did not come back); the Addresses step asks
/// again, and the contexts are asked for again.
fn cluster_changed(form: &mut SubstrateForm, key: &str) {
    if form.guide.is_none() || !(key == "kubeconfig" || key == "context") {
        return;
    }
    form.discovery_round += 1;
    if let Some(guide) = form.guide.as_mut() {
        guide.discovery = None;
        guide.discovery_failed = None;
        guide.discovering = false;
    }
    if key == "kubeconfig" {
        ask_contexts(form);
    }
}

/// The guide's Addresses step, as [`crate::substrate::settings::SETUP_STEPS`]
/// numbers it.
const ADDRESSES_STEP: u32 = 2;

/// Send `value` for `key` through `SetSubstrateSetting`, unless a save is
/// already on its way. In the guide, a kubeconfig or a context is saved with
/// the other half of the Cluster step's choice, which the deck judges as one
/// (fix round 6, [`crate::substrate::cluster_pair_for`]).
fn save(form: &mut SubstrateForm, key: String, value: String) {
    if form.saving {
        return;
    }
    form.saving = true;
    form.refusal = None;
    form.save_round += 1;
    let round = form.save_round;
    let pair = form
        .guide
        .as_ref()
        .and(form.settings.as_ref())
        .and_then(|view| crate::substrate::cluster_pair_for(view, &key, &value));
    form.send(move |client| {
        Box::pin(async move {
            let result = match pair {
                Some((kubeconfig, context)) => {
                    crate::substrate::save_cluster(
                        &client,
                        kubeconfig.as_deref(),
                        &context,
                        SETTINGS_TIMEOUT,
                    )
                    .await
                }
                None => {
                    crate::substrate::save_within(&client, &key, &value, SETTINGS_TIMEOUT).await
                }
            };
            Answer::Saved { round, key, result }
        })
    });
}

/// `text` wrapped to `width`, the first line after `first` and the rest after
/// `rest` (both counted in the width).
pub(super) fn wrapped(first: &str, rest: &str, text: &str, width: usize) -> Vec<String> {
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
        (SettingSource::Installed, _) => "installed",
    }
}

/// The form's body: the settings, the selected one's description, the
/// refusal or the last save, and the connection check.
/// Also answers the body line the first setting's row is on.
fn body_lines_with_rows(form: &SubstrateForm, width: usize) -> (Vec<Line<'static>>, usize) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let view = match (&form.status, &form.settings) {
        (Status::Unsupported, _) => {
            for line in wrapped("  ", "  ", crate::substrate::OLDER_DAEMON, width) {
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

    if let Some(guide) = &form.guide {
        // PRD #2662 M5c: the step, in the daemon's words, and what it asks.
        let info = view.steps.iter().find(|info| info.order == guide.step);
        let title = escape_control_and_bidi(info.map_or("", |info| info.title.as_str()));
        lines.push(Line::styled(
            format!("  Step {} of {} · {title}", guide.step, view.steps.len()),
            text_primary().add_modifier(Modifier::BOLD),
        ));
        if let Some(info) = info {
            for line in wrapped("  ", "  ", &escape_control_and_bidi(&info.intro), width) {
                lines.push(Line::styled(line, text_dim()));
            }
        }
        lines.push(Line::from(""));
    } else {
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
    }
    let shown = form.shown_rows();
    let placement = form.on_placement_step();
    let check_shown = form.guide.is_none() || form.on_check_step();
    // As wide as the longest value (or the edit in progress), up to what the
    // form has room for; a longer value is cut with an ellipsis, and editing
    // it shows it whole.
    let key_width = view
        .entries
        .iter()
        .map(|entry| entry.key.chars().count())
        .chain([KEY_WIDTH])
        .max()
        .unwrap_or(KEY_WIDTH);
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
    if placement {
        // PRD #2662 M5c: the default placement is a choice, not a typed value.
        let chosen = view
            .entry("default_runs_in")
            .and_then(|entry| entry.value.as_deref())
            .and_then(|value| crate::substrate::settings::parse_runs_in(value).ok())
            .unwrap_or_default();
        let mut spans = vec![Span::styled(
            "  New agent starts them on:  ",
            text_primary(),
        )];
        for (i, (place, label)) in [
            (RunsIn::Local, PLACE_LOCAL_LABEL),
            (RunsIn::Substrate, PLACE_SUBSTRATE_LABEL),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                spans.push(Span::raw(" "));
            }
            let style = if place == chosen {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                text_primary()
            };
            spans.push(Span::styled(format!("[{label}]"), style));
        }
        lines.push(Line::from(spans));
        lines.push(Line::from(""));
        for line in wrapped(
            "  ",
            "  ",
            crate::substrate::settings::describe("default_runs_in"),
            width,
        ) {
            lines.push(Line::styled(line, text_dim()));
        }
    }
    if let Some(chosen) = form.sign_in().filter(|_| form.on_sign_in_step()) {
        // PRD #2662 MD1: how Claude Code signs in is a choice, above the
        // step's Secrets.
        let mut spans = vec![Span::styled(
            format!("  {SIGN_IN_PROMPT}  "),
            text_primary(),
        )];
        for (i, (sign_in, label)) in SIGN_IN_CHOICES.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" "));
            }
            let style = if sign_in == chosen {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                text_primary()
            };
            spans.push(Span::styled(format!("[{label}]"), style));
        }
        lines.push(Line::from(spans));
        let description = view
            .entry(SIGN_IN_KEY)
            .map_or("", |entry| entry.description.as_str());
        for line in wrapped("  ", "  ", description, width) {
            lines.push(Line::styled(line, text_dim()));
        }
        if chosen == ClaudeSignIn::Subscription {
            for line in wrapped("  ", "  ", SIGN_IN_OPENCODE_NOTE, width) {
                lines.push(Line::styled(line, text_dim()));
            }
        }
        lines.push(Line::from(""));
    }
    let rows_at = lines.len() + 1;
    if !shown.is_empty() && !placement {
        lines.push(Line::styled(
            format!(
                "   {:key_width$}  {:value_width$}  {}",
                "Setting", "Value", "Source"
            ),
            text_dim().add_modifier(Modifier::BOLD),
        ));
        for i in shown.iter().copied() {
            let Some(entry) = view.entries.get(i) else {
                continue;
            };
            let selected = i == form.selected;
            let editing = selected.then_some(form.editing.as_ref()).flatten();
            let marker = if selected { " › " } else { "   " };
            let key = format!(
                "{marker}{:key_width$}  ",
                escape_control_and_bidi(&entry.key)
            );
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
        if let Some(entry) = view
            .entries
            .get(form.selected)
            .filter(|_| shown.contains(&form.selected))
        {
            for line in wrapped(
                "  ",
                "  ",
                &escape_control_and_bidi(&entry.description),
                width,
            ) {
                lines.push(Line::styled(line, text_dim()));
            }
        }
    }
    if let Some(guide) = &form.guide {
        guide_proposals(&mut lines, form, guide, width);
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

    if !check_shown {
        return (lines, rows_at);
    }
    if form.guide.is_some() {
        // PRD #2662 M5c: what the check will find missing, before it runs.
        // The daemon's keys, escaped (fix round 5, R5-4).
        let unset: Vec<String> = view
            .entries
            .iter()
            .filter(|entry| entry.required && entry.source == SettingSource::Unset)
            .map(|entry| escape_control_and_bidi(&entry.key))
            .collect();
        if !unset.is_empty() {
            for line in wrapped(
                "  ",
                "  ",
                &format!(
                    "Still unset: {}. Go back to set them, or save without testing.",
                    unset.join(", ")
                ),
                width,
            ) {
                lines.push(Line::styled(line, Style::default().fg(Color::Yellow)));
            }
        }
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
        // PRD #2662 M5c fix round 2 (A2): the report quotes the kubeconfig
        // and the cluster, so its text is escaped before it reaches the
        // terminal, as the CLI's rendering escapes it.
        let report = &report.for_display();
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
    (lines, rows_at)
}

/// PRD #2662 M5c: the words of the placement step's two choices, as both
/// clients show them.
const PLACE_LOCAL_LABEL: &str = "This machine";
const PLACE_SUBSTRATE_LABEL: &str = "Substrate";

/// PRD #2662 MD1: the setting that says how Claude Code signs in, and the
/// one naming its subscription token's Secret.
const SIGN_IN_KEY: &str = "claude_sign_in";
const TOKEN_KEY: &str = "claude_token_secret";
/// PRD #2662 MD1: the Credentials step's sign-in choice, in the words both
/// clients show (`desktop/src/lib/substrateSetup.ts`).
const SIGN_IN_PROMPT: &str = "Claude Code signs in with:";
const SIGN_IN_CHOICES: [(ClaudeSignIn, &str); 2] = [
    (ClaudeSignIn::ApiKey, "API key"),
    (ClaudeSignIn::Subscription, "Subscription"),
];
const SIGN_IN_OPENCODE_NOTE: &str = "With Subscription, anthropic_key_secret serves OpenCode only.";

/// PRD #2662 M5c: what the deck found for the step shown: the kubeconfig's
/// contexts on Cluster, the cluster's addresses on Addresses.
fn guide_proposals(
    lines: &mut Vec<Line<'static>>,
    form: &SubstrateForm,
    guide: &Guide,
    width: usize,
) {
    let mut say = |text: String, style: Style| {
        for line in wrapped("  ", "  ", &text, width) {
            lines.push(Line::styled(line, style));
        }
    };
    let found = Style::default().fg(Color::Green);
    let failed = |why: &str| {
        format!(
            "The deck could not propose values: {}",
            escape_control_and_bidi(why)
        )
    };
    match guide.step {
        1 => {
            if let Some(why) = &guide.contexts_failed {
                say(failed(why), Style::default().fg(Color::Yellow));
            }
            // Every line from the offer (fix round 4, R4-4): a context it
            // does not offer is named only in its own sentence.
            if let Some(offer) = guide.contexts.as_ref().map(KubeContexts::offer) {
                if !offer.contexts.is_empty() {
                    let current = offer
                        .current
                        .as_deref()
                        .map(|c| format!(" (current: {c})"))
                        .unwrap_or_default();
                    say(
                        format!(
                            "Contexts on the deck's machine: {}{current}",
                            offer.contexts.join(", ")
                        ),
                        found,
                    );
                } else if offer.not_offered.is_empty() {
                    say(
                        "The deck found no contexts in its kubeconfig; type one.".into(),
                        text_dim(),
                    );
                }
                for line in offer.problems.into_iter().chain(offer.not_offered) {
                    say(line, Style::default().fg(Color::Yellow));
                }
            }
        }
        ADDRESSES_STEP => {
            if let Some(why) = &guide.discovery_failed {
                say(failed(why), Style::default().fg(Color::Yellow));
            }
            if guide.discovering {
                say(
                    "Looking in the cluster for Substrate's addresses…".into(),
                    text_dim(),
                );
            } else if let Some(offer) = guide.discovery.as_ref().map(SubstrateDiscovery::offer) {
                let mut parts = Vec::new();
                if let Some(api) = &offer.control_api {
                    parts.push(format!("control_api {api}"));
                }
                if let Some(router) = &offer.router {
                    parts.push(format!("router {router}"));
                }
                if !parts.is_empty() {
                    say(format!("Found in the cluster: {}", parts.join(", ")), found);
                }
                for note in offer.notes {
                    say(note, text_dim());
                }
                for line in offer.not_offered {
                    say(line, Style::default().fg(Color::Yellow));
                }
            }
        }
        _ => {}
    }
    if form.editing.is_some()
        && form
            .selected_key()
            .is_some_and(|key| !form.proposals(key).is_empty())
    {
        say(
            "◀/▶ put what the deck found into the edit.".into(),
            text_dim(),
        );
    }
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
        .title(if form.guide.is_some() {
            " Set up Substrate "
        } else {
            " Substrate connection "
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
    } else if form.on_check_step() {
        "  t test · Enter finish once the check passes · w save without testing · Shift+Tab back · Esc leave"
    } else if form.on_placement_step() {
        "  ◀/▶ choose · Tab next · Shift+Tab back · Esc leave (what was saved stays)"
    } else if form.on_sign_in_step() {
        "  ↑/↓ select · Enter edit · ◀/▶ Claude Code sign-in · Tab next · Shift+Tab back · Esc leave"
    } else if form.guide.is_some() {
        "  ↑/↓ select · Enter edit · Tab next · Shift+Tab back · Esc leave (what was saved stays)"
    } else if overflow > 0 {
        "  ↑/↓ select · Enter edit · t test the connection · s set up · PgUp/PgDn scroll · Esc close"
    } else {
        "  ↑/↓ select · Enter edit · t test the connection · s set up · Esc close"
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
    } else if !ready {
        // Nothing to edit or test until the daemon has answered with its
        // settings: an older daemon never will.
        vec![Button::new(
            "Close",
            "Esc",
            Action::Substrate(Press::Close),
            true,
        )]
    } else if let Some(guide) = &form.guide {
        // PRD #2662 M5c: the guide's buttons.
        let idle = !form.testing && !form.saving;
        let mut buttons = vec![Button::new(
            "Back",
            "Shift+Tab",
            Action::Substrate(Press::Back),
            idle && guide.step > 1,
        )];
        if form.on_check_step() {
            buttons.push(Button::new(
                "Test connection",
                "t",
                Action::Substrate(Press::Test),
                idle,
            ));
            buttons.push(Button::new(
                "Finish",
                "Enter",
                Action::Substrate(Press::Finish),
                idle && form.check_passed(),
            ));
            buttons.push(Button::new(
                "Save without testing",
                "w",
                Action::Substrate(Press::SaveWithoutTesting),
                !form.saving,
            ));
        } else {
            if form.on_placement_step() {
                for (place, label) in [
                    (RunsIn::Local, PLACE_LOCAL_LABEL),
                    (RunsIn::Substrate, PLACE_SUBSTRATE_LABEL),
                ] {
                    buttons.push(Button::new(
                        label,
                        if place == RunsIn::Local { "◀" } else { "▶" },
                        Action::Substrate(Press::Place(place)),
                        idle,
                    ));
                }
            } else {
                buttons.push(Button::new(
                    "Edit",
                    "Enter",
                    Action::Substrate(Press::Edit),
                    idle,
                ));
                if form.on_sign_in_step() {
                    for (sign_in, label) in SIGN_IN_CHOICES {
                        buttons.push(Button::new(
                            label,
                            if sign_in == ClaudeSignIn::ApiKey {
                                "◀"
                            } else {
                                "▶"
                            },
                            Action::Substrate(Press::SignIn(sign_in)),
                            idle,
                        ));
                    }
                }
            }
            buttons.push(Button::new(
                "Next",
                "Tab",
                Action::Substrate(Press::Next),
                idle,
            ));
        }
        buttons.push(Button::new(
            "Leave",
            "Esc",
            Action::Substrate(Press::Close),
            !form.saving,
        ));
        buttons
    } else {
        let mut buttons = vec![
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
        ];
        // A daemon older than the guide offers none.
        if form.step_count() > 0 {
            buttons.insert(
                2,
                Button::new(
                    "Set up…",
                    "s",
                    Action::Substrate(Press::Guide),
                    ready && !form.testing,
                ),
            );
        }
        buttons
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
    use spec::spec;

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
        let image = format!("img@sha256:{}", "0".repeat(64));
        let stored = SubstrateSettings {
            image: Some(image.clone()),
            ..SubstrateSettings::default()
        };
        let view = settings::view(&stored, std::path::Path::new("/x"), "unit", vec![]);
        ui.substrate = SubstrateForm::seeded(Some(&view), None, None, true);
        ui.substrate.selected = 6;
        press(&mut ui, Press::Edit);
        assert_eq!(ui.substrate.editing.as_deref(), Some(image.as_str()));
        // MD1 fix round 3 (R3-L5): a withheld value is not offered for
        // editing; the edit starts empty.
        let withheld = SubstrateSettings {
            image: Some("img:1".into()),
            ..SubstrateSettings::default()
        };
        let view = settings::view(&withheld, std::path::Path::new("/x"), "unit", vec![]);
        assert_eq!(
            view.entry("image").and_then(|e| e.value.as_deref()),
            Some(settings::WITHHELD_VALUE)
        );
        ui.substrate = SubstrateForm::seeded(Some(&view), None, None, true);
        ui.substrate.selected = 6;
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
                "unit",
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

    /// PRD #2662 M5c fix round 2 (A2): the check's report quotes the
    /// kubeconfig's context, so a hostile one reaches the TUI's report view
    /// escaped, as does the reason a check did not finish.
    #[test]
    fn the_check_report_s_text_is_escaped_in_the_tui() {
        use crate::substrate::check::{CheckPiece, PieceId, PieceState};
        let mut form = ready_form();
        form.report = Some(SubstrateTestReport::from_pieces(
            "a".into(),
            vec![CheckPiece {
                id: PieceId::Kubeconfig,
                state: PieceState::Fail,
                message: "context evil\u{1b}]52;c;REVB\u{7}ctx".into(),
                remedy: Some("fix \u{202e}it".into()),
                missing: vec![],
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
            text.contains("context evil\\u{1b}]52;c;REVB\\u{7}ctx"),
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

    /// PRD #2662 M5c fix round 2 (R2-4): `s` opens no guide while the
    /// settings form's check runs, as its Set up… button is disabled then;
    /// the guide would otherwise open locked until that check answered.
    #[test]
    fn s_opens_no_guide_while_a_check_runs() {
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        ui.substrate.testing = true;
        let s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        assert!(
            matches!(handle_key(s, &mut ui), Action::Continue),
            "s must not open the guide while a check runs"
        );
        press(&mut ui, Press::Guide);
        assert!(ui.substrate.guide.is_none());
        ui.substrate.testing = false;
        assert!(matches!(
            handle_key(s, &mut ui),
            Action::Substrate(Press::Guide)
        ));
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
        ui.substrate.selected = 6;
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
    /// two lines pushes `size.disk`, the last row, below the body. Choosing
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
            "unit",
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
        let grid = guide_text(&ui.substrate);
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

    /// The guide over an empty deck's settings, at `step`, drawn 110x40.
    fn guide_text(form: &SubstrateForm) -> String {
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

    fn guide_at(step: u32) -> SubstrateForm {
        let mut form = ready_form();
        let mut guide = Guide::new(GuideFrom::NewAgent);
        guide.step = step;
        guide.contexts = Some(KubeContexts {
            files: vec!["/home/dev/.kube/config".into()],
            contexts: vec!["kind-dev".into(), "prod".into()],
            current: Some("prod".into()),
            problems: vec![],
            withheld: 0,
        });
        form.guide = Some(guide);
        form.select_in_step();
        form
    }

    /// PRD #2662 M5c fix round 3 (A3-1): two contexts whose names differ by
    /// a direction character, the odd one current. The guide proposes only
    /// the plain one and says how many it does not offer, so what it puts
    /// into the field is a name the person can read. MD1 fix round 4 (audit
    /// A4-1): the ones it does not offer are counted, never named, and so is
    /// one that looks like a credential.
    #[test]
    fn a_context_with_a_direction_character_is_not_offered() {
        let token = format!("ghp_{}", "FAKEtoken0".repeat(4).get(..36).unwrap());
        let mut form = guide_at(1);
        form.guide.as_mut().unwrap().contexts = Some(KubeContexts {
            files: vec!["/home/dev/.kube/config".into()],
            contexts: vec![
                "prod".into(),
                "pr\u{202e}od".into(),
                "x\u{7}y".into(),
                token.clone(),
            ],
            current: Some("pr\u{202e}od".into()),
            problems: vec![],
            withheld: 0,
        });
        assert_eq!(form.proposals("context"), ["prod"]);
        let text = guide_text(&form);
        assert!(!text.contains('\u{202e}'), "{text}");
        for name in ["pr\\u{202e}od", "x\\u{7}y", "FAKEtoken"] {
            assert!(!text.contains(name), "{name} in {text}");
        }
        assert!(
            text.contains("3 contexts in the kubeconfig cannot be used"),
            "{text}"
        );
    }

    /// The line of `text` that holds `needle`, without the frame's border.
    fn line_with<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
        text.lines()
            .find(|l| l.contains(needle))
            .map(|l| l.trim().trim_matches('│').trim())
    }

    /// PRD #2662 M5c fix round 4 (R4-4, R4-2): a context or an address the
    /// guide does not offer appears only in its not-offered sentence, never
    /// on the green "found" line; a current context no listed context names
    /// is said too; and when nothing is offered the guide does not claim it
    /// found nothing.
    #[test]
    fn a_value_not_offered_is_said_once_and_never_listed_as_found() {
        let mut form = guide_at(1);
        form.guide.as_mut().unwrap().contexts = Some(KubeContexts {
            files: vec!["/home/dev/.kube/config".into()],
            contexts: vec!["prod".into(), "pr\u{202e}od".into()],
            current: Some("pr\u{202e}od".into()),
            problems: vec![],
            withheld: 0,
        });
        let text = guide_text(&form);
        assert_eq!(
            line_with(&text, "Contexts on the deck's machine"),
            Some("Contexts on the deck's machine: prod"),
            "{text}"
        );
        // MD1 fix round 4 (audit A4-1): counted, never named.
        assert_eq!(text.matches("pr\\u{202e}od").count(), 0, "{text}");
        assert!(
            text.contains("1 context in the kubeconfig cannot be used"),
            "{text}"
        );

        form.guide.as_mut().unwrap().contexts = Some(KubeContexts {
            files: vec!["/home/dev/.kube/config".into()],
            contexts: vec!["pr\u{202e}od".into()],
            current: Some("x\u{202e}y".into()),
            problems: vec![],
            withheld: 0,
        });
        let text = guide_text(&form);
        assert_eq!(
            line_with(&text, "Contexts on the deck's machine"),
            None,
            "{text}"
        );
        assert_eq!(line_with(&text, "found no contexts"), None, "{text}");
        assert!(
            text.contains("2 contexts in the kubeconfig cannot be used"),
            "{text}"
        );

        let mut form = guide_at(ADDRESSES_STEP);
        form.guide.as_mut().unwrap().discovery = Some(SubstrateDiscovery {
            control_api: Some("api.\u{202e}test:443".into()),
            router: Some("router.test:443".into()),
            notes: vec![],
        });
        let text = guide_text(&form);
        assert_eq!(
            line_with(&text, "Found in the cluster"),
            Some("Found in the cluster: router router.test:443"),
            "{text}"
        );
        assert_eq!(text.matches("api.\\u{202e}test").count(), 1, "{text}");
    }

    /// PRD #2662 M5c fix round 4 (R4-3, A4-2, A4-4): what the form draws
    /// from the deck here (a stored value, a problem, a refusal, why the
    /// settings could not be read) is escaped, and a stored value holding a
    /// hidden character is not put into an edit, where saving it untouched
    /// would keep it.
    #[test]
    fn the_form_escapes_the_deck_s_words_and_edits_no_hidden_value() {
        let stored = settings::parse("context = \"pr\\u202eod\"\n").unwrap();
        let view = settings::view(
            &stored,
            std::path::Path::new("/cfg/sub\u{202e}strate.toml"),
            "unit",
            vec!["kubeconfig /k/x\u{1b}[2J: failed".into()],
        );
        let mut ui = UiState {
            substrate: SubstrateForm::seeded(Some(&view), None, None, true),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        ui.substrate.refusal = Some("image was not saved: \"img\u{202e}gnp\" is not pinned".into());
        let text = guide_text(&ui.substrate);
        for hidden in ['\u{202e}', '\u{1b}'] {
            assert!(!text.contains(hidden), "{hidden:?} in {text}");
        }
        assert!(text.contains("img\\u{202e}gnp"), "{text}");
        assert!(text.contains("x\\u{1b}[2J"), "{text}");
        ui.substrate.selected = view
            .entries
            .iter()
            .position(|e| e.key == "context")
            .unwrap();
        ui.substrate.refusal = None;
        press(&mut ui, Press::Edit);
        assert_eq!(
            ui.substrate.editing.as_deref(),
            Some(""),
            "a hidden value is not edited"
        );

        ui.substrate.editing = None;
        ui.substrate.status = Status::Failed("no context \u{202e}x\u{1b}[2J".into());
        let text = guide_text(&ui.substrate);
        assert!(
            !text.contains('\u{202e}') && !text.contains('\u{1b}'),
            "{text}"
        );
        assert!(text.contains("\\u{202e}x\\u{1b}[2J"), "{text}");
    }

    /// Scenario: Draw the Set up Substrate guide on an empty deck at its Cluster step, its placement step and its connection check after a passing check. Cluster shows only its three settings and the deck's contexts, the current one named; the placement step shows the two choices and no table; the check step names the settings still unset, shows the passing check, and offers Finish and Save without testing.
    #[spec("substrate/setup/014")]
    #[test]
    fn setup_014_the_guide_draws_one_step_at_a_time() {
        let cluster = guide_text(&guide_at(1));
        insta::assert_snapshot!("setup_guide_cluster", cluster);
        assert!(cluster.contains("Step 1 of 7 · Cluster"), "{cluster}");
        for key in ["kubeconfig", "context", "token_file"] {
            assert!(cluster.contains(key), "{key}: {cluster}");
        }
        for other in ["control_api", "image", "size.cpu", "Connection check"] {
            assert!(!cluster.contains(other), "{other}: {cluster}");
        }
        assert!(
            cluster.contains("kind-dev, prod (current: prod)"),
            "{cluster}"
        );

        let placement = guide_text(&guide_at(6));
        insta::assert_snapshot!("setup_guide_placement", placement);
        assert!(
            placement.contains("New agent starts them on:  [This machine] [Substrate]"),
            "{placement}"
        );
        assert!(
            !placement.contains("default_runs_in  "),
            "no table: {placement}"
        );

        let reports: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/substrate-check-reports.json"
        ))
        .unwrap();
        let report: SubstrateTestReport =
            serde_json::from_value(reports["router-pass"].clone()).unwrap();
        let mut check = guide_at(7);
        check.report = Some(report);
        let check = guide_text(&check);
        insta::assert_snapshot!("setup_guide_check", check);
        assert!(check.contains("Step 7 of 7 · Test connection"), "{check}");
        assert!(
            check.contains("Still unset: control_api, router, image."),
            "{check}"
        );
        assert!(check.contains(crate::substrate::VERDICT_OK), "{check}");
        assert!(
            check.contains("[Finish Enter]") && check.contains("[Save without testing w]"),
            "{check}"
        );
    }

    /// PRD #2662 M5c: in the guide, Tab and Shift+Tab move between steps,
    /// staying within the first and last; Up/Down stay on the step's rows; the
    /// placement step's arrows choose and Enter there moves on; Enter on the
    /// check step tests until a check passed, then finishes.
    #[test]
    fn the_guides_keys_move_between_steps_and_stay_on_the_steps_rows() {
        let mut ui = UiState {
            substrate: guide_at(1),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let go = |ui: &mut UiState, code| {
            if let Action::Substrate(p) = handle_key(key(code), ui) {
                press(ui, p);
            }
        };
        go(&mut ui, KeyCode::BackTab);
        assert_eq!(ui.substrate.guide.as_ref().unwrap().step, 1);
        assert_eq!(ui.substrate.selected_key(), Some("kubeconfig"));
        for _ in 0..5 {
            go(&mut ui, KeyCode::Down);
        }
        assert_eq!(ui.substrate.selected_key(), Some("token_file"));
        go(&mut ui, KeyCode::Tab);
        assert_eq!(ui.substrate.guide.as_ref().unwrap().step, 2);
        assert_eq!(ui.substrate.selected_key(), Some("control_api"));
        for _ in 0..4 {
            go(&mut ui, KeyCode::Tab);
        }
        assert!(ui.substrate.on_placement_step());
        assert!(matches!(
            handle_key(key(KeyCode::Right), &mut ui),
            Action::Substrate(Press::Place(RunsIn::Substrate))
        ));
        assert!(matches!(
            handle_key(key(KeyCode::Left), &mut ui),
            Action::Substrate(Press::Place(RunsIn::Local))
        ));
        go(&mut ui, KeyCode::Enter);
        assert!(ui.substrate.on_check_step());
        go(&mut ui, KeyCode::Tab);
        assert_eq!(
            ui.substrate.guide.as_ref().unwrap().step,
            7,
            "the last step"
        );
        assert!(matches!(
            handle_key(key(KeyCode::Enter), &mut ui),
            Action::Substrate(Press::Test)
        ));
        ui.substrate.report = Some(SubstrateTestReport {
            ok: true,
            atespace: "unit".into(),
            pieces: vec![],
        });
        assert!(matches!(
            handle_key(key(KeyCode::Enter), &mut ui),
            Action::Substrate(Press::Finish)
        ));
    }

    /// PRD #2662 M5c fix round 1 (R1-4): a daemon that serves the settings
    /// but no guide steps (older than the guide) gets no broken "Step 1 of 0"
    /// guide from `s`, and a guide opened on it from New agent says why.
    #[test]
    fn a_daemon_without_steps_offers_no_guide() {
        let mut form = ready_form();
        form.settings.as_mut().unwrap().steps.clear();
        let mut ui = UiState {
            substrate: form,
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
        assert!(
            matches!(handle_key(s, &mut ui), Action::Continue),
            "s must not offer a guide the daemon cannot describe"
        );
        press(&mut ui, Press::Guide);
        assert!(ui.substrate.guide.is_none());
        let text = guide_text(&ui.substrate);
        assert!(!text.contains("Set up…"), "{text}");

        // Opened from New agent before the settings arrived, on such a daemon.
        let mut ui = UiState {
            mode: UiMode::SubstrateConnection,
            ..UiState::default()
        };
        ui.substrate.guide = Some(Guide::new(GuideFrom::Settings));
        let mut view = ready_form().settings.unwrap();
        view.steps.clear();
        let generation = ui.substrate.generation;
        ui.substrate
            .tx
            .send((
                generation,
                Answer::Loaded {
                    round: 0,
                    result: Ok(GatedQuery::Answered(view)),
                },
            ))
            .unwrap();
        drain(&mut ui);
        assert!(ui.substrate.guide.is_none(), "no stepless guide is shown");
        let text = guide_text(&ui.substrate);
        assert!(!text.contains("of 0"), "{text}");
        assert!(text.contains("older than"), "{text}");
    }

    /// PRD #2662 M5c fix round 1 (R1-4): `t` tests only where the guide shows
    /// the check, its last step, so no hidden check locks steps 1 to 6.
    #[test]
    fn t_tests_only_on_the_guides_check_step() {
        let mut ui = UiState {
            substrate: guide_at(1),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
        for step in 1..=6 {
            ui.substrate.guide.as_mut().unwrap().step = step;
            assert!(
                matches!(handle_key(t, &mut ui), Action::Continue),
                "step {step}: t must not start a check the step does not show"
            );
            press(&mut ui, Press::Test);
            assert!(!ui.substrate.testing, "step {step}: a hidden check ran");
        }
        ui.substrate.guide.as_mut().unwrap().step = 7;
        assert!(matches!(
            handle_key(t, &mut ui),
            Action::Substrate(Press::Test)
        ));
        // Outside the guide, `t` still tests.
        let mut ui = UiState {
            substrate: ready_form(),
            ..UiState::default()
        };
        assert!(matches!(
            handle_key(t, &mut ui),
            Action::Substrate(Press::Test)
        ));
    }

    /// PRD #2662 M5c fix round 1 (R1-9): why a lookup failed is shown on the
    /// step it was for, goes once a lookup answers, and does not follow the
    /// person to the next step.
    #[test]
    fn a_failed_proposal_stays_on_its_step_and_clears_when_answered() {
        let mut ui = UiState {
            substrate: guide_at(1),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let generation = ui.substrate.generation;
        let contexts = ui.substrate.guide.as_ref().unwrap().contexts.clone();
        let send = |ui: &mut UiState, answer: Answer| {
            ui.substrate.tx.send((generation, answer)).unwrap();
            drain(ui);
        };
        send(
            &mut ui,
            contexts_answer(Err("the deck did not answer".into())),
        );
        assert!(guide_text(&ui.substrate).contains("the deck did not answer"));
        send(
            &mut ui,
            contexts_answer(Ok(GatedQuery::Answered(contexts.unwrap()))),
        );
        let text = guide_text(&ui.substrate);
        assert!(
            !text.contains("did not answer"),
            "an answer clears it: {text}"
        );
        send(
            &mut ui,
            contexts_answer(Err("the deck did not answer".into())),
        );
        press(&mut ui, Press::Next);
        let text = guide_text(&ui.substrate);
        assert!(text.contains("Step 2 of 7"), "{text}");
        assert!(
            !text.contains("the deck did not answer"),
            "the Cluster step's failure leaked to Addresses: {text}"
        );
    }

    /// PRD #2662 M5c fix round 1 (R1-13): opening the settings form starts
    /// it without a guide, whatever a guide left behind.
    #[test]
    fn opening_the_settings_form_drops_a_guide_left_behind() {
        let mut ui = UiState {
            substrate: guide_at(3),
            ..UiState::default()
        };
        open(&mut ui);
        assert!(ui.substrate.guide.is_none());
    }

    /// Scenario: Open the Set up Substrate guide at its Credentials step on a deck that signs Claude Code in with an API key, press ▶ for Subscription and let the daemon answer the save, then press ◀ to go back. With API key the step shows the choice above the key rows and no token row; with Subscription it shows the token row and says the API key serves OpenCode only; ◀/▶ save `claude_sign_in` and nothing else; a selected token row that goes away moves the selection onto a shown row; and a daemon that does not list the sign-in shows no choice and leaves ◀/▶ alone.
    #[spec("substrate/setup/021")]
    #[test]
    fn setup_021_the_credentials_step_chooses_how_claude_code_signs_in() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut ui = UiState {
            substrate: guide_at(5),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let api = guide_text(&ui.substrate);
        insta::assert_snapshot!("setup_guide_credentials_api_key", api);
        assert!(api.contains("Step 5 of 7 · Credentials"), "{api}");
        assert!(
            api.contains("Claude Code signs in with:  [API key] [Subscription]"),
            "{api}"
        );
        assert!(api.contains("anthropic_key_secret"), "{api}");
        assert!(
            !api.contains("claude_token_secret  "),
            "no token row: {api}"
        );
        assert!(
            !api.contains("claude_sign_in  "),
            "the choice is no row: {api}"
        );
        assert!(!api.contains("serves OpenCode only"), "{api}");
        assert!(api.contains("[Subscription ▶]"), "{api}");

        assert!(matches!(
            handle_key(key(KeyCode::Right), &mut ui),
            Action::Substrate(Press::SignIn(ClaudeSignIn::Subscription))
        ));
        assert!(matches!(
            handle_key(key(KeyCode::Left), &mut ui),
            Action::Substrate(Press::SignIn(ClaudeSignIn::ApiKey))
        ));
        press(&mut ui, Press::SignIn(ClaudeSignIn::Subscription));
        assert!(ui.substrate.saving, "the choice is saved as it is pressed");

        // The daemon's answer: Claude Code now signs in with a subscription.
        let answer = |ui: &mut UiState, sign_in: &str| {
            let mut stored = SubstrateSettings::default();
            stored.apply("claude_sign_in", sign_in).unwrap();
            let view = settings::view(
                &stored,
                std::path::Path::new("/cfg/substrate.toml"),
                "unit",
                vec![],
            );
            let (generation, round) = (ui.substrate.generation, ui.substrate.save_round);
            ui.substrate
                .tx
                .send((
                    generation,
                    Answer::Saved {
                        round,
                        key: "claude_sign_in".into(),
                        result: Ok(GatedQuery::Answered(view)),
                    },
                ))
                .unwrap();
            drain(ui);
        };
        answer(&mut ui, "subscription");
        let subscription = guide_text(&ui.substrate);
        insta::assert_snapshot!("setup_guide_credentials_subscription", subscription);
        assert!(
            subscription.contains("claude_token_secret"),
            "{subscription}"
        );
        assert!(
            subscription.contains("With Subscription, anthropic_key_secret serves OpenCode only."),
            "{subscription}"
        );
        assert!(
            subscription.contains("Saved claude_sign_in."),
            "{subscription}"
        );

        // The token row selected, then hidden by going back to the API key.
        ui.substrate.selected = ui
            .substrate
            .settings
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|e| e.key == "claude_token_secret")
            .unwrap();
        press(&mut ui, Press::SignIn(ClaudeSignIn::ApiKey));
        answer(&mut ui, "api_key");
        assert_ne!(ui.substrate.selected_key(), Some("claude_token_secret"));
        assert!(
            ui.substrate.shown_rows().contains(&ui.substrate.selected),
            "the selection is on a shown row"
        );

        // A daemon older than the choice: no choice, and ◀/▶ do nothing.
        let mut old = guide_at(5);
        old.settings
            .as_mut()
            .unwrap()
            .entries
            .retain(|e| !e.key.starts_with("claude_"));
        let text = guide_text(&old);
        assert!(!text.contains("signs in with"), "{text}");
        let mut ui = UiState {
            substrate: old,
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        assert!(matches!(
            handle_key(key(KeyCode::Right), &mut ui),
            Action::Continue
        ));
        press(&mut ui, Press::SignIn(ClaudeSignIn::Subscription));
        assert!(!ui.substrate.saving);
    }

    /// PRD #2662 M5c fix round 6 (R6-3): a kubeconfig or context save whose
    /// answer did not come back may have been written, so what was offered
    /// for the kubeconfig or cluster before it is dropped, as after an
    /// answered save: no context of the old kubeconfig and no address of
    /// the old cluster is proposed, a discovery still running for it is not
    /// taken, and the contexts are asked for again.
    #[test]
    fn an_unconfirmed_kubeconfig_save_drops_what_the_old_one_offered() {
        for key in ["kubeconfig", "context"] {
            let mut ui = UiState {
                substrate: guide_at(1),
                ..UiState::default()
            };
            ui.mode = UiMode::SubstrateConnection;
            let generation = ui.substrate.generation;
            ui.substrate.guide.as_mut().unwrap().discovery = Some(SubstrateDiscovery {
                control_api: Some("10.0.0.1:443".into()),
                router: Some("10.0.0.2:4443".into()),
                notes: vec![],
            });
            ui.substrate.guide.as_mut().unwrap().discovering = true;
            let (discovery_round, contexts_round) =
                (ui.substrate.discovery_round, ui.substrate.contexts_round);
            assert_eq!(ui.substrate.proposals("context"), ["prod", "kind-dev"]);
            ui.substrate.saving = true;
            let round = ui.substrate.save_round;
            ui.substrate
                .tx
                .send((
                    generation,
                    Answer::Saved {
                        round,
                        key: key.into(),
                        result: Err(SaveFailure::Unconfirmed(ClientError::TimedOut(
                            Duration::from_secs(15),
                        ))),
                    },
                ))
                .unwrap();
            drain(&mut ui);
            let guide = ui.substrate.guide.as_ref().unwrap();
            assert!(guide.discovery.is_none(), "{key}");
            assert!(!guide.discovering, "{key}");
            assert!(ui.substrate.discovery_round > discovery_round, "{key}");
            assert!(ui.substrate.proposals("control_api").is_empty(), "{key}");
            if key == "kubeconfig" {
                assert!(ui.substrate.proposals("context").is_empty(), "{key}");
                assert!(ui.substrate.contexts_round > contexts_round, "{key}");
            }
        }
    }

    /// PRD #2662 M5c fix round 5 (A5-1): what ◀/▶ offers comes from the
    /// lookup for the settings now. A new lookup takes the last one's offer
    /// back when it starts, a failed or unsupported one offers nothing, and a
    /// saved kubeconfig or context takes back the addresses found for the
    /// old cluster, including from a lookup still running.
    #[test]
    fn an_offer_from_an_earlier_lookup_is_never_put_into_the_edit() {
        let mut ui = UiState {
            substrate: guide_at(1),
            ..UiState::default()
        };
        ui.mode = UiMode::SubstrateConnection;
        let generation = ui.substrate.generation;
        let send = |ui: &mut UiState, answer: Answer| {
            ui.substrate.tx.send((generation, answer)).unwrap();
            drain(ui);
        };
        assert_eq!(ui.substrate.proposals("context"), ["prod", "kind-dev"]);
        // A new kubeconfig was saved: its lookup starts.
        ask_contexts(&mut ui.substrate);
        assert!(ui.substrate.proposals("context").is_empty());
        let context_row = ui
            .substrate
            .settings
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|entry| entry.key == "context")
            .unwrap();
        ui.substrate.selected = context_row;
        press(&mut ui, Press::Propose(true));
        assert_eq!(
            ui.substrate.editing, None,
            "nothing to propose while it runs"
        );
        for result in [
            Err("the deck did not answer".into()),
            Ok(GatedQuery::Unsupported),
        ] {
            ask_contexts(&mut ui.substrate);
            let round = ui.substrate.contexts_round;
            send(&mut ui, Answer::Contexts { round, result });
            assert!(ui.substrate.proposals("context").is_empty());
        }

        let found = || SubstrateDiscovery {
            control_api: Some("10.0.0.1:443".into()),
            router: Some("10.0.0.2:4443".into()),
            notes: vec![],
        };
        ui.substrate.guide.as_mut().unwrap().discovery = Some(found());
        assert_eq!(ui.substrate.proposals("control_api"), ["10.0.0.1:443"]);
        // A lookup is running for the old cluster when the context is saved.
        ui.substrate.guide.as_mut().unwrap().discovering = true;
        let running = ui.substrate.discovery_round;
        let view = ui.substrate.settings.clone().unwrap();
        let round = ui.substrate.save_round;
        send(
            &mut ui,
            Answer::Saved {
                round,
                key: "context".into(),
                result: Ok(GatedQuery::Answered(view)),
            },
        );
        assert!(ui.substrate.proposals("control_api").is_empty());
        assert!(ui.substrate.proposals("router").is_empty());
        send(
            &mut ui,
            Answer::Discovered {
                round: running,
                result: Ok(GatedQuery::Answered(found())),
            },
        );
        assert!(
            ui.substrate.proposals("control_api").is_empty(),
            "the old cluster's answer is not offered"
        );
        // Entering Addresses asks again, offering nothing until it answers,
        // and nothing when it fails.
        ui.substrate.guide.as_mut().unwrap().discovery = Some(found());
        ask_discovery(&mut ui.substrate);
        assert!(ui.substrate.proposals("router").is_empty());
        let round = ui.substrate.discovery_round;
        send(
            &mut ui,
            Answer::Discovered {
                round,
                result: Err("the cluster did not answer".into()),
            },
        );
        assert!(ui.substrate.proposals("router").is_empty());
    }

    fn contexts_answer(result: Result<GatedQuery<KubeContexts>, String>) -> Answer {
        Answer::Contexts { round: 0, result }
    }
}

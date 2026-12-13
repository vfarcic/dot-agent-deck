//! PRD #2662 M5b: a close of an agent in Substrate brings its work back
//! first. The TUI asks the deck for it in the background, so the screen stays
//! live, and closes once it is there. When it does not come back, the close
//! dialog opens again with what the stop would lose and `Stop anyway`; the
//! desktop asks the same question with the same words (CLAUDE.md rule 22).

use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::agent_pty::LinkView;
use crate::daemon_client::{ClientError, GatedQuery, Incarnation};
use crate::pane::DiscardConsent;

/// Longer than the deck's own wait for the work, so its answer arrives.
const SAVE_TIMEOUT: Duration = Duration::from_secs(40);

/// The choice that stops the agent all the same, as both clients show it.
pub const STOP_ANYWAY: &str = "Stop anyway";

/// What the status line says meanwhile.
pub const SAVING: &str = "Saving the agent's work before it closes…";

/// What became of the closing agents' work, as the close dialog knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ClosingWork {
    /// Not asked for yet.
    #[default]
    Unasked,
    /// All of it is in the deck's repository.
    Saved,
    /// What closing loses, one per agent. Stop anyway loses the work of
    /// these agents alone (Qodo, PR #2732): another agent in Substrate is
    /// still saved before its stop, which is refused if its work does not
    /// come back. So is one that took over a named pane while the question
    /// was open (audit AQ-1), which the close's stops tell apart by its id
    /// and its daemon process.
    Lost(Vec<Loss>),
}

/// What closing loses of one agent's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loss {
    /// The pane the agent runs in.
    pub pane: String,
    /// The agent whose work it is, by its id and daemon process.
    pub agent: DiscardConsent,
    /// One sentence on what is lost.
    pub lost: String,
}

impl ClosingWork {
    /// The agents in `pane` whose work Stop anyway loses, which the person
    /// was told.
    pub fn discards(&self, pane: &str) -> Vec<DiscardConsent> {
        match self {
            Self::Lost(losses) => losses
                .iter()
                .filter(|loss| loss.pane == pane)
                .map(|loss| loss.agent.clone())
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// A close waiting for its agents' work.
pub(super) struct SavingClose {
    target: CloseTarget,
    keep_worktree: bool,
    rx: mpsc::Receiver<Vec<Loss>>,
}

/// The agent `agent` in `pane` as a Stop anyway names it: with the daemon
/// process it was learned from, which that stop is bound to (audit AQ-1). That
/// is the process of its own card in `pane`, else of another card there that
/// names one, else the stream's now, the one a card learned now would get
/// (review RQ2-2): a card not seen yet, or one that names no process, would
/// otherwise name none, which the pane's attachment, bound to its process,
/// does not match, and Stop anyway would ask about the same agent twice.
pub(super) fn consent_for(snapshot: &AppState, pane: &str, agent: &str) -> DiscardConsent {
    let named = |incarnation: &Incarnation| !incarnation.is_unnamed();
    let in_pane = || {
        snapshot
            .sessions
            .values()
            .filter(|card| card.pane_id.as_deref() == Some(pane))
    };
    let incarnation = in_pane()
        .filter(|card| card.agent_id.as_deref() == Some(agent))
        .map(|card| &card.incarnation)
        .find(|incarnation| named(incarnation))
        .or_else(|| {
            in_pane()
                .map(|card| &card.incarnation)
                .find(|incarnation| named(incarnation))
        })
        .or_else(|| Some(&snapshot.stream_incarnation).filter(|i| named(i)));
    DiscardConsent::new(agent, incarnation)
}

/// Ask for the work of every agent in Substrate among `panes` before
/// `target` closes; `false` when there is none, so the close goes ahead now.
pub(super) fn save_first(
    ui: &mut UiState,
    snapshot: &AppState,
    panes: &[String],
    target: &CloseTarget,
    keep_worktree: bool,
) -> bool {
    let agents: Vec<(String, String, DiscardConsent)> = panes
        .iter()
        .filter_map(|pane| Some((pane, snapshot.pane_placements.get(pane)?)))
        .filter(|(_, (_, placement))| {
            !placement.runs_in.is_local() && placement.link != LinkView::Failed
        })
        .map(|(pane, (agent, _))| {
            let consent = consent_for(snapshot, pane, agent);
            (pane.clone(), agent.clone(), consent)
        })
        .collect();
    let Some(link) = ui.substrate.link.clone().filter(|_| !agents.is_empty()) else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    link.runtime.spawn(async move {
        let mut saving = tokio::task::JoinSet::new();
        for (pane, agent, consent) in agents {
            let client = link.client.clone();
            saving.spawn(async move {
                let lost = lost_by(&client, &agent).await?;
                Some(Loss {
                    pane,
                    agent: consent,
                    lost,
                })
            });
        }
        let _ = tx.send(saving.join_all().await.into_iter().flatten().collect());
    });
    ui.status_message = Some((SAVING.to_string(), std::time::Instant::now()));
    ui.saving_close = Some(SavingClose {
        target: target.clone(),
        keep_worktree,
        rx,
    });
    true
}

/// What closing `agent` now would lose. An error of the deck's is not an
/// answer: the stop itself asks the deck again, and shows what it says.
async fn lost_by(client: &crate::daemon_client::DaemonClient, agent: &str) -> Option<String> {
    match tokio::time::timeout(SAVE_TIMEOUT, client.fetch_agent_work(agent, true)).await {
        Ok(Ok(GatedQuery::Answered(work))) => work.lost,
        Ok(Ok(GatedQuery::Unsupported)) | Ok(Err(ClientError::Server(_))) => None,
        Ok(Err(other)) => Some(format!("the deck could not say what is saved: {other}")),
        Err(_) => Some("the deck did not say in time whether the agent's work is saved".into()),
    }
}

/// The close whose work came back, for [`dispatch_action`] to do; one whose
/// work did not asks again instead. Waits while another dialog is open.
pub(super) fn drain(ui: &mut UiState, snapshot: &AppState, tabs: &TabManager) -> Option<Action> {
    if !matches!(ui.mode, UiMode::Normal | UiMode::PaneInput) {
        return None;
    }
    let lost = match ui.saving_close.as_ref()?.rx.try_recv() {
        Ok(lost) => lost,
        Err(mpsc::TryRecvError::Empty) => {
            // Kept on screen for as long as it goes on.
            ui.status_message = Some((SAVING.to_string(), std::time::Instant::now()));
            return None;
        }
        Err(mpsc::TryRecvError::Disconnected) => Vec::new(),
    };
    let closing = ui.saving_close.take()?;
    ui.status_message = None;
    let work = if lost.is_empty() {
        ClosingWork::Saved
    } else {
        ClosingWork::Lost(lost)
    };
    let saved = work == ClosingWork::Saved;
    arm(
        ui,
        snapshot,
        tabs,
        closing.target,
        closing.keep_worktree,
        work,
    );
    saved.then_some(Action::ConfirmCloseSelected)
}

/// Arm the close of `target` with what became of its agents' work.
fn arm(
    ui: &mut UiState,
    snapshot: &AppState,
    tabs: &TabManager,
    target: CloseTarget,
    keep_worktree: bool,
    work: ClosingWork,
) {
    let scope =
        resolve_close_plan(&target, tabs, snapshot).map_or(CloseScope::Pane, |plan| plan.scope());
    let losers = losers(ui, snapshot, tabs, &work);
    let prompt = CloseConfirmState {
        work,
        keep_worktree,
        losers,
        ..CloseConfirmState::default()
    };
    arm_close_confirmation(ui, prompt, target, scope, ClosePreview::default());
}

/// Whether `card` is the agent `consent` names: the same id, on the same
/// daemon process where both name one.
fn is_card_of(card: &SessionState, consent: &DiscardConsent) -> bool {
    card.agent_id.as_deref() == Some(consent.agent_id.as_str()) && same_process_as(card, consent)
}

/// Whether the daemon process `consent` names is known to be gone: the deck
/// replaced it, or the event stream now comes from another named process
/// (review R10-1). Agent and pane ids are daemon-local, so what the pane is
/// called after that is the new process's, not this agent's.
fn process_gone(snapshot: &AppState, consent: &DiscardConsent) -> bool {
    let process = &consent.incarnation;
    !process.is_unnamed()
        && (snapshot.process_replaced(process)
            || (!snapshot.stream_incarnation.is_unnamed()
                && !snapshot.stream_incarnation.same_process(process)))
}

/// Whether `card` may come from the daemon process `consent` names: one of
/// them names no process, or both name the same one.
fn same_process_as(card: &SessionState, consent: &DiscardConsent) -> bool {
    consent.incarnation.is_unnamed()
        || card.incarnation.is_unnamed()
        || card.incarnation.same_process(&consent.incarnation)
}

/// Whether `pane` still runs the agent `consent` names, as far as the deck
/// shows: its daemon process is not known to be gone, its placement names no
/// other agent, and a card in it is that agent's or none names an agent
/// (reviews R9-1 and R10-1). Another agent can take a pane over while its
/// work is saved, for up to [`SAVE_TIMEOUT`], and what the pane is called
/// then is that agent's name.
fn holds(snapshot: &AppState, pane: &str, consent: &DiscardConsent) -> bool {
    if process_gone(snapshot, consent) {
        return false;
    }
    if snapshot
        .pane_placements
        .get(pane)
        .is_some_and(|(agent, _)| *agent != consent.agent_id)
    {
        return false;
    }
    let mut named = snapshot
        .sessions
        .values()
        .filter(|card| card.pane_id.as_deref() == Some(pane) && card.agent_id.is_some())
        .peekable();
    named.peek().is_none() || named.any(|card| is_card_of(card, consent))
}

/// `name` as a line of the dialog shows it, or `None` when nothing of it is
/// left to show.
fn shown(name: &str) -> Option<String> {
    Some(name.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|name| !name.trim().is_empty())
}

/// The roles of an orchestration tab, each as its pane and its name.
type RolePanes = Vec<(String, String)>;

/// Who each loss in `work` is about, by the id of the agent whose work it is,
/// which is the identity its Stop anyway discards (Qodo, PR #2732). While the
/// loss's pane still runs that agent: the role the pane holds in an
/// orchestration tab, else the name of that agent's card or of a card that
/// names no agent, else the pane's name. Otherwise the name of that agent's
/// card, else its id (review R9-1). A name that
/// another loss's line or another role of the closing tab also reads carries
/// the agent's id too (review R9-3), so each line names the one agent it is
/// about.
fn losers(
    ui: &UiState,
    snapshot: &AppState,
    tabs: &TabManager,
    work: &ClosingWork,
) -> std::collections::BTreeMap<String, String> {
    let ClosingWork::Lost(lost) = work else {
        return std::collections::BTreeMap::new();
    };
    // The roles of the orchestration tab `pane` is in, by their panes.
    let roles = |pane: &str| -> RolePanes {
        tabs.tabs()
            .iter()
            .find_map(|tab| match tab {
                Tab::Orchestration {
                    role_pane_ids,
                    config,
                    ..
                } if role_pane_ids.iter().any(|id| id == pane) => Some(
                    role_pane_ids
                        .iter()
                        .zip(&config.roles)
                        .filter_map(|(id, role)| Some((id.clone(), shown(&role.name)?)))
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default()
    };
    // The name of a card in the loss's pane: that agent's own card, else,
    // while the pane still runs that agent, a card that names no agent and
    // may come from that agent's daemon process (review R10-1).
    let card = |loss: &Loss, holds: bool| {
        let mut cards: Vec<(bool, &String, &SessionState)> = snapshot
            .sessions
            .iter()
            .filter(|(_, card)| card.pane_id.as_deref() == Some(loss.pane.as_str()))
            .filter_map(|(key, card)| {
                if is_card_of(card, &loss.agent) {
                    Some((false, key, card))
                } else {
                    (holds && card.agent_id.is_none() && same_process_as(card, &loss.agent))
                        .then_some((true, key, card))
                }
            })
            .collect();
        cards.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        cards.into_iter().find_map(|(_, key, card)| {
            ui.display_names
                .get(key)
                .or(card.display_name.as_ref())
                .and_then(|name| shown(name))
        })
    };
    let named: Vec<(&Loss, String, RolePanes)> = lost
        .iter()
        .map(|loss| {
            let roles = roles(&loss.pane);
            let holds = holds(snapshot, &loss.pane, &loss.agent);
            let own_role = roles
                .iter()
                .find(|(pane, _)| *pane == loss.pane)
                .map(|(_, name)| name.clone());
            let name = own_role
                .filter(|_| holds)
                .or_else(|| card(loss, holds))
                .or_else(|| {
                    ui.pane_display_names
                        .get(&loss.pane)
                        .filter(|_| holds)
                        .and_then(|name| shown(name))
                })
                .unwrap_or_else(|| {
                    shown(&loss.agent.agent_id).unwrap_or_else(|| loss.agent.agent_id.clone())
                });
            (loss, name, roles)
        })
        .collect();
    named
        .iter()
        .map(|(loss, name, roles)| {
            let agent = &loss.agent.agent_id;
            let shared = named
                .iter()
                .any(|(other, same, _)| other.agent.agent_id != *agent && same == name)
                || roles
                    .iter()
                    .any(|(pane, role)| *pane != loss.pane && role == name);
            let who = if shared && name != agent {
                format!("{name} ({agent})")
            } else {
                name.clone()
            };
            (agent.clone(), who)
        })
        .collect()
}

/// What the stop of `agent` in `pane` that failed with `error` would have
/// lost; `None` when that is not why it failed.
pub(super) fn refused_for(pane: &str, agent: &DiscardConsent, error: &str) -> Option<Loss> {
    crate::daemon_protocol::unsaved_work_in(error).map(|lost| Loss {
        pane: pane.to_string(),
        agent: agent.clone(),
        lost: lost.to_string(),
    })
}

/// The deck refused a stop since its agent did something after its work came
/// back, and that did not: ask about `lost`.
pub(super) fn ask_again(
    ui: &mut UiState,
    snapshot: &AppState,
    tabs: &TabManager,
    target: CloseTarget,
    keep_worktree: bool,
    lost: Vec<Loss>,
) {
    arm(
        ui,
        snapshot,
        tabs,
        target,
        keep_worktree,
        ClosingWork::Lost(lost),
    );
}

/// The dialog's lines on what the close loses, at most `width` wide: each
/// loss after the name of the agent it is about, from `losers` (Qodo, PR
/// #2732), as the desktop's question words it (CLAUDE.md rule 22).
pub(super) fn lines(
    work: &ClosingWork,
    losers: &std::collections::BTreeMap<String, String>,
    width: usize,
) -> Vec<String> {
    let ClosingWork::Lost(lost) = work else {
        return Vec::new();
    };
    let mut lines: Vec<String> = lost
        .iter()
        .flat_map(|loss| {
            let sentence = capitalized(&loss.lost);
            let line = match losers.get(&loss.agent.agent_id) {
                Some(who) => format!("{who}: {sentence}"),
                None => sentence,
            };
            blocked_view::wrap(&line, width)
        })
        .collect();
    lines.push(String::new());
    lines
}

fn capitalized(sentence: &str) -> String {
    let mut chars = sentence.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{}.", first.to_uppercase(), chars.as_str())
    })
}

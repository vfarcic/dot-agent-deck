//! PRD #2662 M5b: a close whose stop the deck refuses because the agent went
//! on working after its work came back, against a stand-in pane controller.

use spec::spec;
use std::sync::Mutex;
use tokio::sync::RwLock;

use super::tests::{default_ui, make_session};
use super::*;
use crate::pane::{BoundPane, CloseHow, DiscardConsent, PaneDirection, PaneInfo, RenameOutcome};
use crate::project_config::OrchestrationRoleConfig;
use crate::ui::unsaved_view::Loss;

const LOST: &str =
    "the agent's work since 14:02 is not saved (why), and stopping it now loses that work";

/// Refuses to stop `busy`'s agents unless their work may be lost, and records
/// every stop as it was sent. Each pane runs agent `agent-<pane>` until
/// [`Self::replace`] puts another there; a stop discards the work of the
/// agent it reaches only when the close names that agent, as the deck's
/// pane controller decides it ([`CloseHow::discards`]).
struct WorkingPanes {
    next: Mutex<usize>,
    busy: Vec<String>,
    /// Panes whose stop fails for a reason other than unsaved work.
    broken: Vec<String>,
    stops: Mutex<Vec<(String, CloseHow)>>,
    replaced: Mutex<HashMap<String, String>>,
}

impl WorkingPanes {
    fn new(busy: &[&str]) -> Arc<Self> {
        Self::with_broken(busy, &[])
    }

    fn with_broken(busy: &[&str], broken: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            next: Mutex::new(0),
            busy: busy.iter().map(|pane| pane.to_string()).collect(),
            broken: broken.iter().map(|pane| pane.to_string()).collect(),
            stops: Mutex::new(Vec::new()),
            replaced: Mutex::new(HashMap::new()),
        })
    }

    /// The agent running in `pane` now.
    fn agent_in(&self, pane: &str) -> String {
        self.replaced
            .lock()
            .unwrap()
            .get(pane)
            .cloned()
            .unwrap_or_else(|| agent_of(pane))
    }

    /// Another agent, `agent`, takes over `pane`, as a `clear = true`
    /// delegate's respawn does.
    fn replace(&self, pane: &str, agent: &str) {
        self.replaced
            .lock()
            .unwrap()
            .insert(pane.to_string(), agent.to_string());
    }

    fn stops(&self) -> Vec<(String, CloseHow)> {
        let mut stops = std::mem::take(&mut *self.stops.lock().unwrap());
        stops.sort_by(|a, b| a.0.cmp(&b.0));
        stops
    }
}

impl PaneController for WorkingPanes {
    fn create_pane(&self, _: Option<&str>, _: Option<&str>) -> Result<String, PaneError> {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        Ok(format!("role-{n}"))
    }
    fn close_pane_how(&self, pane: &str, how: CloseHow) -> Result<(), PaneError> {
        self.stops
            .lock()
            .unwrap()
            .push((pane.to_string(), how.clone()));
        if self.broken.iter().any(|broken| broken == pane) {
            return Err(PaneError::CommandFailed(format!(
                "stop-agent timed out for pane {pane}"
            )));
        }
        let agent = self.agent_in(pane);
        if how.discards(&agent, None) || !self.busy.iter().any(|busy| busy == pane) {
            return Ok(());
        }
        let refused = crate::daemon_protocol::STOP_ERR_UNSAVED_WORK;
        Err(PaneError::UnsavedWork {
            agent: DiscardConsent::new(agent, None),
            message: format!(
                "stop-agent failed for pane {pane}: daemon returned error: {refused}{LOST}"
            ),
        })
    }
    fn close_card_how(&self, card: &BoundPane, how: CloseHow) -> Result<(), PaneError> {
        self.close_pane_how(&card.pane_id, how)
    }
    fn write_to_pane(&self, _: &str, _: &str) -> Result<(), PaneError> {
        Ok(())
    }
    fn close_pane(&self, pane: &str) -> Result<(), PaneError> {
        self.close_pane_how(pane, CloseHow::default())
    }
    fn rename_pane(&self, _: &str, name: &str) -> Result<RenameOutcome, PaneError> {
        Ok(RenameOutcome::applied(name))
    }
    fn focus_pane(&self, _: &str) -> Result<(), PaneError> {
        Ok(())
    }
    fn list_panes(&self) -> Result<Vec<PaneInfo>, PaneError> {
        Ok(Vec::new())
    }
    fn resize_pane(&self, _: &str, _: PaneDirection, _: u16) -> Result<(), PaneError> {
        Ok(())
    }
    fn name(&self) -> &str {
        "working-panes"
    }
    fn is_available(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Confirm the armed close, whose agents' work came back as `work`.
fn confirm(
    ui: &mut UiState,
    panes: &WorkingPanes,
    tabs: &mut TabManager,
    state: &SharedState,
    work: ClosingWork,
) {
    ui.close_confirm.work = work;
    let snapshot = state.blocking_read().clone();
    dispatch_action(
        Action::ConfirmCloseSelected,
        ui,
        panes,
        state,
        tabs,
        &snapshot,
        &[],
        None,
        Rect::new(0, 0, 120, 30),
    );
}

/// The agent a pane runs until another takes it over.
fn agent_of(pane: &str) -> String {
    format!("agent-{pane}")
}

/// Stop anyway for the agent first in `pane`.
fn anyway(pane: &str) -> CloseHow {
    CloseHow {
        discard: vec![DiscardConsent::new(agent_of(pane), None)],
        ..CloseHow::default()
    }
}

/// What the dialog says closing `pane` loses of `agent`'s work.
fn loss_of(pane: &str, agent: &str) -> Loss {
    Loss {
        pane: pane.to_string(),
        agent: DiscardConsent::new(agent, None),
        lost: LOST.to_string(),
    }
}

/// What the dialog says closing `pane` loses.
fn loss(pane: &str) -> Loss {
    loss_of(pane, &agent_of(pane))
}

fn asked_again(ui: &UiState, pane: &str) {
    assert_eq!(ui.mode, UiMode::CloseConfirm, "the close asks again");
    assert_eq!(ui.close_confirm.work, ClosingWork::Lost(vec![loss(pane)]));
}

/// Scenario: A person closes the card of an agent in Substrate. Its work comes back, the agent goes on working, and the stop is refused because the rest did not. The close dialog opens again with what the stop loses instead of an error line, and confirming it stops the agent, saying its work may be lost.
#[spec("substrate/work/003")]
#[test]
fn work_003_a_stop_refused_after_the_save_asks_again() {
    let panes = WorkingPanes::new(&["p1"]);
    let mut tabs = TabManager::new(panes.clone());
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut card = make_session(SessionStatus::Working);
    card.session_id = "s1".to_string();
    card.pane_id = Some("p1".to_string());
    state.blocking_write().sessions.insert("s1".into(), card);
    let mut ui = default_ui();
    let snapshot = state.blocking_read().clone();
    let filtered: Vec<(&String, &SessionState)> = snapshot.sessions.iter().collect();
    dispatch_action(
        Action::CloseSelected,
        &mut ui,
        &*panes,
        &state,
        &mut tabs,
        &snapshot,
        &filtered,
        Some("s1"),
        Rect::new(0, 0, 120, 30),
    );

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    assert_eq!(panes.stops(), [("p1".to_string(), CloseHow::default())]);
    asked_again(&ui, "p1");
    assert!(state.blocking_read().sessions.contains_key("s1"));

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    assert_eq!(panes.stops(), [("p1".to_string(), anyway("p1"))]);
    assert_eq!(ui.mode, UiMode::Normal);
    assert!(!state.blocking_read().sessions.contains_key("s1"));
}

/// Scenario: A person closes the card of an agent in Substrate whose stop is refused, so the dialog asks about that agent's work. While it is open, another agent takes over the pane, as a `clear = true` delegate's respawn does. Stop anyway does not lose the new agent's work: its stop saves first, and when the deck refuses it the dialog asks about the new agent's work in its turn (audit AQ-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_stop_anyway_keeps_the_work_of_an_agent_that_took_over_the_pane() {
    let panes = WorkingPanes::new(&["p1"]);
    let mut tabs = TabManager::new(panes.clone());
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut card = make_session(SessionStatus::Working);
    card.session_id = "s1".to_string();
    card.pane_id = Some("p1".to_string());
    state.blocking_write().sessions.insert("s1".into(), card);
    let mut ui = default_ui();
    let snapshot = state.blocking_read().clone();
    let filtered: Vec<(&String, &SessionState)> = snapshot.sessions.iter().collect();
    dispatch_action(
        Action::CloseSelected,
        &mut ui,
        &*panes,
        &state,
        &mut tabs,
        &snapshot,
        &filtered,
        Some("s1"),
        Rect::new(0, 0, 120, 30),
    );
    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    panes.stops();
    asked_again(&ui, "p1");

    panes.replace("p1", "agent-p1-next");
    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    assert_eq!(
        panes.stops(),
        [("p1".to_string(), anyway("p1"))],
        "the close names the agent it was asked about, not the pane"
    );
    assert_eq!(
        ui.mode,
        UiMode::CloseConfirm,
        "the new agent is asked about"
    );
    assert_eq!(
        ui.close_confirm.work,
        ClosingWork::Lost(vec![loss_of("p1", "agent-p1-next")])
    );
    assert!(
        state.blocking_read().sessions.contains_key("s1"),
        "the card stays with the new agent"
    );
}

/// Scenario: A person closes an orchestration's tab. One role's stop is refused for work that did not come back, and the other role stops. The tab stays with the refused role and the dialog asks about its work; confirming closes the tab.
#[spec("substrate/work/003")]
#[test]
fn work_003_a_tab_whose_role_is_refused_after_the_save_asks_again() {
    let panes = WorkingPanes::new(&["role-2"]);
    let mut tabs = TabManager::new(panes.clone());
    let role = |name: &str, start: bool| OrchestrationRoleConfig {
        agent: None,
        name: name.to_string(),
        command: "cat".to_string(),
        start,
        description: None,
        prompt_template: None,
        clear: false,
        runs_in: Default::default(),
        network: Vec::new(),
        env_passthrough: Vec::new(),
    };
    let team = OrchestrationConfig {
        default: false,
        on_demand: false,
        name: "team".to_string(),
        roles: vec![role("orchestrator", true), role("coder", false)],
    };
    tabs.open_orchestration_tab(&team, "/work", None, None, (24, 80))
        .expect("opens");
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    let snapshot = AppState::default();
    dispatch_action(
        Action::CloseSelected,
        &mut ui,
        &*panes,
        &state,
        &mut tabs,
        &snapshot,
        &[],
        None,
        Rect::new(0, 0, 120, 30),
    );
    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    assert_eq!(panes.stops().len(), 2);
    assert_eq!(tabs.tab_count(), 2, "the tab stays with the refused role");
    asked_again(&ui, "role-2");

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    let stops = panes.stops();
    assert_eq!(stops.len(), 1, "only the role left: {stops:?}");
    assert!(
        stops[0].0 == "role-2" && stops[0].1.discards(&agent_of("role-2"), None),
        "{stops:?}"
    );
    assert_eq!(tabs.tab_count(), 1);
}

/// Two roles, `role-1` and `role-2`, in a tab of their own.
fn two_roles(panes: &Arc<WorkingPanes>) -> TabManager {
    let mut tabs = TabManager::new(panes.clone());
    let role = |name: &str, start: bool| OrchestrationRoleConfig {
        agent: None,
        name: name.to_string(),
        command: "cat".to_string(),
        start,
        description: None,
        prompt_template: None,
        clear: false,
        runs_in: Default::default(),
        network: Vec::new(),
        env_passthrough: Vec::new(),
    };
    let team = OrchestrationConfig {
        default: false,
        on_demand: false,
        name: "team".to_string(),
        roles: vec![role("orchestrator", true), role("coder", false)],
    };
    tabs.open_orchestration_tab(&team, "/work", None, None, (24, 80))
        .expect("opens");
    tabs
}

/// Arm the close of the active tab.
fn armed_tab_close(
    ui: &mut UiState,
    panes: &WorkingPanes,
    tabs: &mut TabManager,
    state: &SharedState,
) {
    dispatch_action(
        Action::CloseSelected,
        ui,
        panes,
        state,
        tabs,
        &AppState::default(),
        &[],
        None,
        Rect::new(0, 0, 120, 30),
    );
}

/// Scenario: A person closes an orchestration's tab. The dialog asks about the work role-1 would lose, while role-2, whose work came back before, goes on working. Stop anyway loses role-1's work alone: role-2's stop still saves first, and when the deck refuses it the dialog asks about role-2's work instead of losing it unasked.
#[spec("substrate/work/003")]
#[test]
fn work_003_stop_anyway_loses_only_the_work_the_dialog_named() {
    let panes = WorkingPanes::new(&["role-2"]);
    let mut tabs = two_roles(&panes);
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    armed_tab_close(&mut ui, &panes, &mut tabs, &state);

    confirm(
        &mut ui,
        &panes,
        &mut tabs,
        &state,
        ClosingWork::Lost(vec![loss("role-1")]),
    );
    assert_eq!(
        panes.stops(),
        [
            ("role-1".to_string(), anyway("role-1")),
            ("role-2".to_string(), CloseHow::default())
        ]
    );
    assert_eq!(tabs.tab_count(), 2, "the tab stays with role-2");
    asked_again(&ui, "role-2");
}

/// Scenario: A person closes an orchestration's tab. One role's stop is refused for work that did not come back, and the other role's stop times out. The status line reports the time-out, and the close dialog still asks about the refused role's work.
#[spec("substrate/work/003")]
#[test]
fn work_003_another_failure_beside_a_refusal_still_asks_about_the_work() {
    let panes = WorkingPanes::with_broken(&["role-1"], &["role-2"]);
    let mut tabs = two_roles(&panes);
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    armed_tab_close(&mut ui, &panes, &mut tabs, &state);

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    asked_again(&ui, "role-1");
    let (status, _) = ui.status_message.clone().expect("the time-out is reported");
    assert!(
        status.contains("timed out") && status.contains("1 could not be stopped"),
        "{status}"
    );
}

/// Scenario: A close asks about the work of agent `a` in pane `p1`. Its Stop anyway names `a` on the daemon process of `a`'s own card in that pane; on that of another card in the pane when `a` has no card yet or its card names no process; and on the process of the deck's stream when no card in the pane names one. So the pane's controller, whose attachment is bound to a named process, recognises the agent it was asked about and does not ask about it a second time (review RQ2-2).
#[spec("substrate/work/003")]
#[test]
fn work_003_stop_anyway_names_the_process_the_agent_runs_on_without_a_card_of_its_own() {
    let card = |id: &str, pane: &str, agent: Option<&str>, process: Option<&str>| {
        let mut card = make_session(SessionStatus::Idle);
        card.session_id = id.to_string();
        card.pane_id = Some(pane.to_string());
        card.agent_id = agent.map(str::to_string);
        card.incarnation = process.map(str::to_string).into();
        card
    };
    let snapshot = |cards: Vec<SessionState>, stream: Option<&str>| {
        let mut state = AppState::default();
        for card in cards {
            state.sessions.insert(card.session_id.clone(), card);
        }
        state.stream_incarnation = stream.map(str::to_string).into();
        state
    };
    let named = |process: &str| crate::daemon_client::Incarnation::from(Some(process.to_string()));
    let consent = |state: &AppState| unsaved_view::consent_for(state, "p1", "a");

    // Its own card names its process, even beside an unnamed placeholder and
    // another agent's card in the pane.
    let own = snapshot(
        vec![
            card("placeholder", "p1", None, None),
            card("old", "p1", Some("z"), Some("proc-old")),
            card("own", "p1", Some("a"), Some("proc-a")),
        ],
        Some("proc-stream"),
    );
    assert!(consent(&own).is("a", Some(&named("proc-a"))));
    // No card of its own: another named card in the pane.
    let other = snapshot(
        vec![
            card("placeholder", "p1", None, None),
            card("seeded", "p1", None, Some("proc-a")),
        ],
        Some("proc-stream"),
    );
    assert!(consent(&other).is("a", Some(&named("proc-a"))));
    // No named card in the pane at all: the stream's process.
    let none = snapshot(
        vec![
            card("placeholder", "p1", None, None),
            card("elsewhere", "p2", Some("a"), Some("proc-x")),
        ],
        Some("proc-stream"),
    );
    assert!(consent(&none).is("a", Some(&named("proc-stream"))));
    // A deck that names no process: nothing to bind to, as before.
    let unnamed = snapshot(vec![card("placeholder", "p1", None, None)], None);
    assert!(consent(&unnamed).is("a", None));
}

/// The close dialog as it is drawn, row by row.
fn drawn(state: &CloseConfirmState) -> String {
    let buffer = render_close_confirm_to_buffer(state, 120, 30);
    let area = buffer.area;
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scenario: A person closes an orchestration's tab from its orchestrator. Only the coder's stop is refused for work that did not come back. The close dialog asks about the whole tab and names the coder as the role that loses work, and not the orchestrator the close started from (Qodo, PR #2732).
#[spec("substrate/work/003")]
#[test]
fn work_003_the_question_names_the_role_that_loses_work() {
    let panes = WorkingPanes::new(&["role-2"]);
    let mut tabs = two_roles(&panes);
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    armed_tab_close(&mut ui, &panes, &mut tabs, &state);

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    asked_again(&ui, "role-2");
    assert_eq!(ui.close_confirm.scope, CloseScope::Tab);
    let shown = drawn(&ui.close_confirm);
    assert!(
        shown.contains("Close this tab and all its agents?"),
        "a team title: {shown}"
    );
    assert!(
        shown.contains("coder: The agent's work since 14:02 is not saved"),
        "the loss names its role: {shown}"
    );
    assert!(
        !shown.contains("orchestrator"),
        "the role the close started from loses nothing: {shown}"
    );
}

/// Scenario: A person closes an orchestration's tab whose two roles share a name, and both stops are refused for work that did not come back. Each line of the close dialog names its role and the agent whose work it is, the agent each Stop anyway discards (Qodo, PR #2732).
#[spec("substrate/work/003")]
#[test]
fn work_003_roles_that_share_a_name_are_told_apart_by_their_agent() {
    let panes = WorkingPanes::new(&["role-1", "role-2"]);
    let mut tabs = TabManager::new(panes.clone());
    let role = |start: bool| OrchestrationRoleConfig {
        agent: None,
        name: "coder".to_string(),
        command: "cat".to_string(),
        start,
        description: None,
        prompt_template: None,
        clear: false,
        runs_in: Default::default(),
        network: Vec::new(),
        env_passthrough: Vec::new(),
    };
    let team = OrchestrationConfig {
        default: false,
        on_demand: false,
        name: "team".to_string(),
        roles: vec![role(true), role(false)],
    };
    tabs.open_orchestration_tab(&team, "/work", None, None, (24, 80))
        .expect("opens");
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    armed_tab_close(&mut ui, &panes, &mut tabs, &state);

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    let shown = drawn(&ui.close_confirm);
    for agent in ["agent-role-1", "agent-role-2"] {
        assert!(
            shown.contains(&format!("coder ({agent}): The agent's work")),
            "{agent}: {shown}"
        );
    }
}

/// Scenario: On the dashboard, a person selects the orchestrator's card of a two-role orchestration and closes it, which closes the whole tab. The orchestrator stops and its card goes, while the coder's stop is refused for work that did not come back. The dialog still asks about the whole tab, naming the coder, and Stop anyway stops the coder, discarding its work alone, and the tab closes (Qodo, PR #2732).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_team_close_from_a_roles_card_still_asks_after_that_role_stops() {
    let panes = WorkingPanes::new(&["role-2"]);
    let mut tabs = two_roles(&panes);
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut card = make_session(SessionStatus::Working);
    card.session_id = "s1".to_string();
    card.pane_id = Some("role-1".to_string());
    state.blocking_write().sessions.insert("s1".into(), card);
    assert!(tabs.switch_to(0), "the dashboard");
    let mut ui = default_ui();
    let snapshot = state.blocking_read().clone();
    let filtered: Vec<(&String, &SessionState)> = snapshot.sessions.iter().collect();
    dispatch_action(
        Action::CloseSelected,
        &mut ui,
        &*panes,
        &state,
        &mut tabs,
        &snapshot,
        &filtered,
        Some("s1"),
        Rect::new(0, 0, 120, 30),
    );
    assert!(
        matches!(ui.close_confirm_target, Some(CloseTarget::Session { .. })),
        "armed on the orchestrator's card: {:?}",
        ui.close_confirm_target
    );

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    assert!(
        !state.blocking_read().sessions.contains_key("s1"),
        "the orchestrator stopped and its card went"
    );
    asked_again(&ui, "role-2");
    assert_eq!(ui.close_confirm.scope, CloseScope::Tab);
    assert!(drawn(&ui.close_confirm).contains("coder: The agent's work"));
    panes.stops();

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    let stops = panes.stops();
    assert_eq!(stops.len(), 1, "the coder alone is left: {stops:?}");
    assert!(
        stops[0].0 == "role-2" && stops[0].1.discards(&agent_of("role-2"), None),
        "Stop anyway discards the coder's work: {stops:?}"
    );
    assert_eq!(tabs.tab_count(), 1, "the tab closed");
}

/// Where an agent in Substrate runs, as the deck reports it.
fn in_substrate() -> crate::agent_pty::PlacementView {
    crate::agent_pty::PlacementView {
        runs_in: crate::daemon_protocol::RunsIn::Substrate,
        atespace: None,
        actor: None,
        link: crate::agent_pty::LinkView::Connected,
        wake_error: None,
        blocked: None,
        network_note: None,
        work_saved_at: None,
        work_error: None,
        on_project: false,
    }
}

/// A card for `agent` in `pane`, shown as `name`.
fn card_in(id: &str, pane: &str, agent: &str, name: Option<&str>) -> SessionState {
    let mut card = make_session(SessionStatus::Idle);
    card.session_id = id.to_string();
    card.pane_id = Some(pane.to_string());
    card.agent_id = Some(agent.to_string());
    card.display_name = name.map(str::to_string);
    card
}

/// Ask about `lost`, armed against `target`, as a refused stop does, and say
/// who the line about `agent` names.
fn who_loses(
    snapshot: &AppState,
    tabs: &TabManager,
    target: CloseTarget,
    lost: Vec<Loss>,
    agent: &str,
) -> Option<String> {
    let mut ui = default_ui();
    unsaved_view::ask_again(&mut ui, snapshot, tabs, target, false, lost);
    assert_eq!(ui.mode, UiMode::CloseConfirm);
    ui.close_confirm.losers.get(agent).cloned()
}

/// Scenario: A close dialog asks about the work of agent `agent-p1` in pane p1, which also carries the card of another agent that ran there, named reviewer. The line names the agent Stop anyway is for, by its own card's name, coder, and by its id when its own card has no name, and not by the other agent's card (review R9-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_loss_is_named_by_the_card_of_the_agent_it_is_about() {
    let tabs = TabManager::new(WorkingPanes::new(&[]));
    let target = CloseTarget::Session {
        session_id: "own".to_string(),
        agent_id: Some(agent_of("p1")),
    };
    let snapshot = |own: Option<&str>| {
        let mut state = AppState::default();
        for card in [
            card_in("other", "p1", "agent-before", Some("reviewer")),
            card_in("own", "p1", &agent_of("p1"), own),
        ] {
            state.sessions.insert(card.session_id.clone(), card);
        }
        state
    };
    let who = |own| {
        who_loses(
            &snapshot(own),
            &tabs,
            target.clone(),
            vec![loss("p1")],
            &agent_of("p1"),
        )
    };
    assert_eq!(who(Some("coder")).as_deref(), Some("coder"));
    assert_eq!(who(None).as_deref(), Some("agent-p1"));
}

/// Scenario: An orchestration's coder, in Substrate, is asked about for work that did not come back, and another agent takes over the coder's pane before the question opens, as a `clear = true` respawn does. The line names the agent whose work Stop anyway loses by its id, not as coder, the role the new agent now holds, whether the deck shows the new agent by its placement or by its card (review R9-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_loss_whose_pane_another_agent_took_over_is_named_by_its_agent() {
    let panes = WorkingPanes::new(&[]);
    let tabs = two_roles(&panes);
    let team = CloseTarget::Tab(tab_id_of(&tabs.tabs()[1]).expect("the team's tab"));
    let lost = || vec![loss("role-2")];
    let coder = agent_of("role-2");

    assert_eq!(
        who_loses(&AppState::default(), &tabs, team.clone(), lost(), &coder).as_deref(),
        Some("coder"),
        "control: the pane still runs the agent"
    );
    let mut placed = AppState::default();
    placed
        .pane_placements
        .insert("role-2".into(), ("agent-next".into(), in_substrate()));
    assert_eq!(
        who_loses(&placed, &tabs, team.clone(), lost(), &coder).as_deref(),
        Some(coder.as_str())
    );
    let mut carded = AppState::default();
    let next = card_in("next", "role-2", "agent-next", Some("coder"));
    carded.sessions.insert("next".into(), next);
    assert_eq!(
        who_loses(&carded, &tabs, team, lost(), &coder).as_deref(),
        Some(coder.as_str())
    );
}

/// A daemon process named `name`.
fn process(name: &str) -> crate::daemon_client::Incarnation {
    Some(name.to_string()).into()
}

/// What closing `pane` loses of the work of its first agent, which the daemon
/// process `from` runs.
fn loss_from(pane: &str, from: &str) -> Loss {
    Loss {
        agent: DiscardConsent::new(agent_of(pane), Some(&process(from))),
        ..loss(pane)
    }
}

/// Scenario: An orchestration's coder, in Substrate, is asked about for work that did not come back, and the deck's daemon restarts before the question opens, so the coder's pane no longer runs that agent and holds no card yet. The line names the agent whose work Stop anyway loses by its id, not as coder, whether the deck knows the old daemon was replaced or only that its events now come from another one (review R10-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_loss_from_a_replaced_daemon_is_named_by_its_agent() {
    let panes = WorkingPanes::new(&[]);
    let tabs = two_roles(&panes);
    let team = CloseTarget::Tab(tab_id_of(&tabs.tabs()[1]).expect("the team's tab"));
    let coder = agent_of("role-2");
    let who = |state: &AppState| {
        who_loses(
            state,
            &tabs,
            team.clone(),
            vec![loss_from("role-2", "old")],
            &coder,
        )
    };

    let mut live = AppState::default();
    live.stream_incarnation = process("old");
    assert_eq!(
        who(&live).as_deref(),
        Some("coder"),
        "control: the daemon that runs the agent still feeds the deck"
    );
    let mut replaced = AppState::default();
    replaced.replaced_processes.push("old".to_string());
    assert_eq!(who(&replaced).as_deref(), Some(coder.as_str()));
    let mut restarted = AppState::default();
    restarted.stream_incarnation = process("new");
    assert_eq!(who(&restarted).as_deref(), Some(coder.as_str()));
}

/// Scenario: A close dialog asks about the work of agent `agent-p1` in pane p1, whose own card is gone, while the pane carries a card named reviewer that names no agent. When that card comes from another daemon process than the agent's, the line names the agent by its id instead of as reviewer; from the same process, as reviewer (review R10-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_loss_is_not_named_by_another_daemons_agentless_card() {
    let tabs = TabManager::new(WorkingPanes::new(&[]));
    let target = CloseTarget::Session {
        session_id: "other".to_string(),
        agent_id: Some(agent_of("p1")),
    };
    let who = |card_from: &str| {
        let mut card = card_in("other", "p1", "unused", Some("reviewer"));
        card.agent_id = None;
        card.incarnation = process(card_from);
        let mut state = AppState::default();
        state.sessions.insert(card.session_id.clone(), card);
        who_loses(
            &state,
            &tabs,
            target.clone(),
            vec![loss_from("p1", "old")],
            &agent_of("p1"),
        )
    };
    assert_eq!(
        who("old").as_deref(),
        Some("reviewer"),
        "control: the card may be the agent's"
    );
    assert_eq!(who("new").as_deref(), Some("agent-p1"));
}

/// Scenario: A person closes the tab of an orchestration with two roles named coder. Only the second coder's stop is refused for work that did not come back. The dialog's line names that coder with its agent's id, so it is not read as the other coder's (review R9-3).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_loss_whose_role_shares_its_name_with_another_role_names_its_agent() {
    let panes = WorkingPanes::new(&["role-2"]);
    let mut tabs = TabManager::new(panes.clone());
    let role = |start: bool| OrchestrationRoleConfig {
        agent: None,
        name: "coder".to_string(),
        command: "cat".to_string(),
        start,
        description: None,
        prompt_template: None,
        clear: false,
        runs_in: Default::default(),
        network: Vec::new(),
        env_passthrough: Vec::new(),
    };
    let team = OrchestrationConfig {
        default: false,
        on_demand: false,
        name: "team".to_string(),
        roles: vec![role(true), role(false)],
    };
    tabs.open_orchestration_tab(&team, "/work", None, None, (24, 80))
        .expect("opens");
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    let mut ui = default_ui();
    armed_tab_close(&mut ui, &panes, &mut tabs, &state);

    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Saved);
    asked_again(&ui, "role-2");
    let shown = drawn(&ui.close_confirm);
    assert!(
        shown.contains("coder (agent-role-2): The agent's work"),
        "{shown}"
    );
}

/// Scenario: On the dashboard, a person selects the orchestrator's card of a two-role orchestration whose coder runs in Substrate, and closes it, which closes the whole tab. While the coder's work is being saved, the orchestrator stops and its card goes; the coder's work does not come back. The dialog asks about the whole tab, and Stop anyway stops both roles and closes the tab instead of saying nothing was closed (review R9-2).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_team_close_from_a_roles_card_keeps_its_question_while_the_work_is_saved() {
    let panes = WorkingPanes::new(&[]);
    let mut tabs = two_roles(&panes);
    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    {
        let mut st = state.blocking_write();
        let card = card_in("s1", "role-1", &agent_of("role-1"), None);
        st.sessions.insert("s1".into(), card);
        st.pane_placements
            .insert("role-2".into(), (agent_of("role-2"), in_substrate()));
    }
    assert!(tabs.switch_to(0), "the dashboard");
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let dir = tempfile::tempdir().expect("a directory");
    let mut ui = default_ui();
    // No deck answers there, so the coder's work does not come back.
    ui.substrate.link = Some(crate::embedded_pane::DaemonLink {
        client: crate::daemon_client::DaemonClient::new(dir.path().join("no-deck.sock")),
        runtime: runtime.handle().clone(),
    });
    let snapshot = state.blocking_read().clone();
    let filtered: Vec<(&String, &SessionState)> = snapshot.sessions.iter().collect();
    dispatch_action(
        Action::CloseSelected,
        &mut ui,
        &*panes,
        &state,
        &mut tabs,
        &snapshot,
        &filtered,
        Some("s1"),
        Rect::new(0, 0, 120, 30),
    );
    assert!(
        matches!(ui.close_confirm_target, Some(CloseTarget::Session { .. })),
        "armed on the orchestrator's card"
    );
    confirm(&mut ui, &panes, &mut tabs, &state, ClosingWork::Unasked);
    assert!(
        panes.stops().is_empty(),
        "nothing stops while the work is saved"
    );

    state.blocking_write().sessions.remove("s1");
    let snapshot = state.blocking_read().clone();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while ui.mode != UiMode::CloseConfirm {
        assert!(std::time::Instant::now() < deadline, "the save never ended");
        assert!(unsaved_view::drain(&mut ui, &snapshot, &tabs).is_none());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(ui.close_confirm.scope, CloseScope::Tab, "the whole tab");
    assert!(
        matches!(ui.close_confirm_target, Some(CloseTarget::Tab(_))),
        "{:?}",
        ui.close_confirm_target
    );

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    let stops = panes.stops();
    assert_eq!(stops.len(), 2, "both roles stop: {stops:?}");
    assert!(
        stops[1].0 == "role-2" && stops[1].1.discards(&agent_of("role-2"), None),
        "Stop anyway discards the coder's work: {stops:?}"
    );
    assert_eq!(tabs.tab_count(), 1, "the tab closed");
}

//! PRD #2662 M5b: a close whose stop the deck refuses because the agent went
//! on working after its work came back, against a stand-in pane controller.

use spec::spec;
use std::sync::Mutex;
use tokio::sync::RwLock;

use super::tests::{default_ui, make_session};
use super::*;
use crate::pane::{BoundPane, CloseHow, PaneDirection, PaneInfo, RenameOutcome};
use crate::project_config::OrchestrationRoleConfig;

const LOST: &str =
    "the agent's work since 14:02 is not saved (why), and stopping it now loses that work";

/// Refuses to stop `busy`'s agents unless their work may be lost, and records
/// every stop as it was sent.
struct WorkingPanes {
    next: Mutex<usize>,
    busy: Vec<String>,
    stops: Mutex<Vec<(String, CloseHow)>>,
}

impl WorkingPanes {
    fn new(busy: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            next: Mutex::new(0),
            busy: busy.iter().map(|pane| pane.to_string()).collect(),
            stops: Mutex::new(Vec::new()),
        })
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
        self.stops.lock().unwrap().push((pane.to_string(), how));
        if how.discard_work || !self.busy.iter().any(|busy| busy == pane) {
            return Ok(());
        }
        let refused = crate::daemon_protocol::STOP_ERR_UNSAVED_WORK;
        Err(PaneError::CommandFailed(format!(
            "stop-agent failed for pane {pane}: daemon returned error: {refused}{LOST}"
        )))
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

fn asked_again(ui: &UiState) {
    assert_eq!(ui.mode, UiMode::CloseConfirm, "the close asks again");
    assert_eq!(
        ui.close_confirm.work,
        ClosingWork::Lost(vec![LOST.to_string()])
    );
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
    let saving = CloseHow {
        saves_work: true,
        ..CloseHow::default()
    };
    assert_eq!(panes.stops(), [("p1".to_string(), saving)]);
    asked_again(&ui);
    assert!(state.blocking_read().sessions.contains_key("s1"));

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    let anyway = CloseHow {
        discard_work: true,
        ..CloseHow::default()
    };
    assert_eq!(panes.stops(), [("p1".to_string(), anyway)]);
    assert_eq!(ui.mode, UiMode::Normal);
    assert!(!state.blocking_read().sessions.contains_key("s1"));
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
    asked_again(&ui);

    let lost = ui.close_confirm.work.clone();
    confirm(&mut ui, &panes, &mut tabs, &state, lost);
    let stops = panes.stops();
    assert_eq!(stops.len(), 1, "only the role left: {stops:?}");
    assert!(
        stops[0].0 == "role-2" && stops[0].1.discard_work,
        "{stops:?}"
    );
    assert_eq!(tabs.tab_count(), 1);
}

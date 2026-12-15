//! Issue #797: the orchestrator remit re-arm, driven frame by frame through
//! [`drive_orchestrator_remits`] against a stand-in pane controller, and the
//! per-tab state it keeps, which a closed tab must not leave behind.

use spec::spec;
use std::sync::Mutex;
use tokio::sync::RwLock;

use super::tests::make_session;
use super::*;
use crate::event::AgentEvent;
use crate::project_config::OrchestrationRoleConfig;

/// A pane controller that opens panes, answers the trust check with the
/// orchestration approved, and records every inbox post, refusing the first
/// `refuse` of them.
struct RemitPanes {
    next: Mutex<usize>,
    view: crate::project_trust::ProjectTrustView,
    refuse: Mutex<usize>,
    posts: Mutex<Vec<Result<String, String>>>,
}

impl RemitPanes {
    fn new(config: &OrchestrationConfig, refuse: usize) -> Arc<Self> {
        Arc::new(Self {
            next: Mutex::new(0),
            view: crate::project_trust::ProjectTrustView {
                project: String::new(),
                config_dir: String::new(),
                orchestration: config.name.clone(),
                state: "approved".to_string(),
                roles: config
                    .roles
                    .iter()
                    .map(|r| crate::project_trust::TrustRoleView {
                        text: crate::project_trust::ApprovedRole::from_config(r),
                        change: None,
                    })
                    .collect(),
                removed_roles: Vec::new(),
                digest: String::new(),
                config_revision: None,
            },
            refuse: Mutex::new(refuse),
            posts: Mutex::new(Vec::new()),
        })
    }

    /// Every post attempted so far: `Ok(body)` accepted, `Err(body)` refused.
    fn posts(&self) -> Vec<Result<String, String>> {
        self.posts.lock().unwrap().clone()
    }

    fn accepted(&self) -> usize {
        self.posts().iter().filter(|p| p.is_ok()).count()
    }
}

impl PaneController for RemitPanes {
    fn create_pane(&self, _: Option<&str>, _: Option<&str>) -> Result<String, PaneError> {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        Ok(format!("remit-pane-{n}"))
    }
    fn write_to_pane(&self, _: &str, _: &str) -> Result<(), PaneError> {
        Ok(())
    }
    fn close_pane(&self, _: &str) -> Result<(), PaneError> {
        Ok(())
    }
    fn rename_pane(&self, _: &str, name: &str) -> Result<crate::pane::RenameOutcome, PaneError> {
        Ok(crate::pane::RenameOutcome::applied(name))
    }
    fn focus_pane(&self, _: &str) -> Result<(), PaneError> {
        Ok(())
    }
    fn list_panes(&self) -> Result<Vec<crate::pane::PaneInfo>, PaneError> {
        Ok(Vec::new())
    }
    fn resize_pane(&self, _: &str, _: crate::pane::PaneDirection, _: u16) -> Result<(), PaneError> {
        Ok(())
    }
    fn name(&self) -> &str {
        "remit-panes"
    }
    fn is_available(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn project_trust_state(
        &self,
        _: &str,
        _: &str,
    ) -> Result<crate::daemon_client::GatedQuery<crate::project_trust::ProjectTrustView>, String>
    {
        Ok(crate::daemon_client::GatedQuery::Answered(
            self.view.clone(),
        ))
    }
    fn post_message(
        &self,
        _: &crate::pane::BoundPane,
        _: &str,
        body: &str,
        _: crate::inbox_hub::PostOrigin,
    ) -> Result<String, PaneError> {
        let mut refuse = self.refuse.lock().unwrap();
        let mut posts = self.posts.lock().unwrap();
        if *refuse > 0 {
            *refuse -= 1;
            posts.push(Err(body.to_string()));
            return Err(PaneError::NotAvailable);
        }
        posts.push(Ok(body.to_string()));
        Ok(format!("m-{}", posts.len()))
    }
}

/// A Claude Code orchestrator (the start role) and a `cat` worker.
fn remit_config() -> OrchestrationConfig {
    let role = |name: &str, command: &str, start: bool| OrchestrationRoleConfig {
        agent: None,
        name: name.to_string(),
        command: command.to_string(),
        start,
        description: None,
        prompt_template: Some(format!("You are the {name}.")),
        clear: false,
        runs_in: Default::default(),
        network: Vec::new(),
        env_passthrough: Vec::new(),
    };
    OrchestrationConfig {
        default: false,
        on_demand: false,
        name: "remit".to_string(),
        roles: vec![
            role("orchestrator", "claude", true),
            role("worker", "cat", false),
        ],
    }
}

/// One orchestration tab, opened in `cwd` with `prompt` waiting to be posted.
struct Deck {
    ui: UiState,
    panes: Arc<RemitPanes>,
    tabs: TabManager,
    tab_index: usize,
    tab_id: TabId,
    start_pane: String,
    worker_pane: String,
}

impl Deck {
    fn open(cwd: &std::path::Path, prompt: Option<&str>, refuse: usize) -> Self {
        let config = remit_config();
        let panes = RemitPanes::new(&config, refuse);
        let mut tabs = TabManager::new(panes.clone());
        let (tab_index, pane_ids) = tabs
            .open_orchestration_tab(
                &config,
                cwd.to_str().unwrap(),
                prompt.map(str::to_string),
                None,
                (80, 24),
            )
            .expect("open the orchestration tab");
        let tab_id = match &tabs.tabs()[tab_index] {
            Tab::Orchestration { id, .. } => *id,
            Tab::Dashboard { .. } => unreachable!("an orchestration tab was opened"),
        };
        Self {
            ui: UiState::new(DashboardConfig::default(), KeybindingConfig::default()),
            panes,
            tabs,
            tab_index,
            tab_id,
            start_pane: pane_ids[0].clone(),
            worker_pane: pane_ids[1].clone(),
        }
    }

    fn frame(&mut self, snapshot: &AppState, at: std::time::Instant) {
        drive_orchestrator_remits(
            &mut self.ui,
            self.panes.as_ref(),
            &mut self.tabs,
            snapshot,
            at,
        );
    }

    /// The start role's pane with `status`, its recent events `events`.
    fn start_role(&self, status: SessionStatus, events: Vec<AgentEvent>) -> AppState {
        let mut snapshot = AppState::default();
        let mut session = SessionState {
            reporting_agent: None,
            session_id: "orch".to_string(),
            pane_id: Some(self.start_pane.clone()),
            ..make_session(status)
        };
        session.recent_events.extend(events);
        snapshot.sessions.insert("orch".to_string(), session);
        snapshot
    }
}

fn event(event_type: EventType, clear: bool) -> AgentEvent {
    let mut metadata = std::collections::HashMap::new();
    if clear {
        metadata.insert(
            crate::event::CLEAR_SESSION_START_METADATA_KEY.to_string(),
            crate::event::CLEAR_SESSION_START_METADATA_VALUE.to_string(),
        );
    }
    AgentEvent {
        session_id: "orch".into(),
        agent_type: AgentType::ClaudeCode,
        event_type,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: Utc::now(),
        user_prompt: None,
        metadata,
        pane_id: None,
        agent_id: None,
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    }
}

fn ms(n: u64) -> std::time::Duration {
    std::time::Duration::from_millis(n)
}

/// Scenario: open an orchestration tab whose project cannot take the role
/// file yet (`.dot-agent-deck` is a plain file), and compact its orchestrator.
/// Nothing is posted while the file cannot be written, and meanwhile the
/// orchestrator goes back to work and the compaction's event leaves the
/// pane's recent events. Once the file can be written, the re-arm posts the
/// role on the next attempt after the retry floor, not on every frame before
/// it, and posts it once for that compaction. The same holds for a `/clear`.
#[spec("orchestration/remit/016")]
#[test]
fn remit_016_a_rearm_blocked_by_a_failed_write_retries_after_the_floor() {
    for clear in [false, true] {
        let project = tempfile::tempdir().unwrap();
        let blocker = project.path().join(".dot-agent-deck");
        std::fs::write(&blocker, "not a directory").unwrap();
        let mut deck = Deck::open(project.path(), None, 0);
        let t0 = std::time::Instant::now();
        deck.frame(&deck.start_role(SessionStatus::Idle, Vec::new()), t0);
        std::thread::sleep(ms(5));

        let trigger = if clear {
            deck.start_role(
                SessionStatus::Idle,
                vec![event(EventType::SessionStart, true)],
            )
        } else {
            deck.start_role(
                SessionStatus::Compacting,
                vec![event(EventType::Compacting, false)],
            )
        };
        let what = if clear { "/clear" } else { "compaction" };
        deck.frame(&trigger, t0 + ms(10));
        assert_eq!(
            deck.panes.posts().len(),
            0,
            "{what}: no role file could be written, so nothing is posted"
        );

        // The orchestrator works on; 50 later events push the trigger out of
        // the pane's recent events.
        let moved_on = deck.start_role(SessionStatus::Working, Vec::new());
        deck.frame(&moved_on, t0 + ms(300));
        assert_eq!(deck.panes.posts().len(), 0, "{what}: still blocked");

        std::fs::remove_file(&blocker).unwrap();
        deck.frame(&moved_on, t0 + ms(360));
        assert_eq!(
            deck.panes.posts().len(),
            0,
            "{what}: a retry inside the floor ({CLEAR_REASSERT_RETRY_FLOOR:?}) does not run"
        );
        deck.frame(&moved_on, t0 + ms(700));
        assert_eq!(
            deck.panes.accepted(),
            1,
            "{what}: once the role file can be written, the re-arm that was blocked posts \
             the role; posts: {:?}",
            deck.panes.posts()
        );
        deck.frame(&moved_on, t0 + ms(1100));
        deck.frame(&moved_on, t0 + ms(1500));
        assert_eq!(
            deck.panes.posts().len(),
            1,
            "{what}: the role is posted once for one trigger"
        );
    }
}

/// Scenario: open an orchestration tab whose daemon refuses the first two
/// inbox posts. The spawn-time post is refused and is not retried on later
/// frames; a compaction re-arms it and that post is refused too, again not
/// retried within the compaction. The next compaction, and then a `/clear`,
/// each post the role once and are accepted: a refused post costs that
/// delivery, not re-assertion for the rest of the tab's life.
#[spec("orchestration/remit/017")]
#[test]
fn remit_017_a_refused_post_does_not_turn_reassertion_off() {
    let project = tempfile::tempdir().unwrap();
    let mut deck = Deck::open(project.path(), Some("Read your role."), 2);
    let t0 = std::time::Instant::now();
    let idle = deck.start_role(SessionStatus::Idle, Vec::new());
    deck.frame(&idle, t0);
    deck.frame(&idle, t0 + ms(400));
    assert_eq!(
        deck.panes.posts(),
        vec![Err("Read your role.".to_string())],
        "the spawn-time post is refused, once"
    );
    assert!(
        deck.ui
            .status_message
            .as_ref()
            .is_some_and(|(m, _)| m.contains("not delivered")),
        "the refusal is said on the status line: {:?}",
        deck.ui.status_message
    );

    std::thread::sleep(ms(5));
    let first = deck.start_role(
        SessionStatus::Compacting,
        vec![event(EventType::Compacting, false)],
    );
    for n in 1..=4 {
        deck.frame(&first, t0 + ms(400 * (1 + n)));
    }
    let posts = deck.panes.posts();
    assert_eq!(
        posts.len(),
        2,
        "the compaction re-arms the role once, and its refused post is not retried \
         within that compaction: {posts:?}"
    );
    assert!(posts[1].is_err(), "premise: the second post is refused");

    deck.frame(&idle, t0 + ms(3000));
    std::thread::sleep(ms(5));
    let second = deck.start_role(
        SessionStatus::Compacting,
        vec![event(EventType::Compacting, false)],
    );
    deck.frame(&second, t0 + ms(3400));
    deck.frame(&second, t0 + ms(3800));
    assert_eq!(
        deck.panes.accepted(),
        1,
        "the next compaction re-asserts the role although an earlier post was refused: \
         {:?}",
        deck.panes.posts()
    );

    std::thread::sleep(ms(5));
    let cleared = deck.start_role(
        SessionStatus::Idle,
        vec![event(EventType::SessionStart, true)],
    );
    deck.frame(&cleared, t0 + ms(4200));
    deck.frame(&cleared, t0 + ms(4600));
    assert_eq!(
        deck.panes.accepted(),
        2,
        "a `/clear` re-asserts it too: {:?}",
        deck.panes.posts()
    );
    assert_eq!(deck.panes.posts().len(), 4, "and nothing else was posted");
}

/// Scenario: drive an orchestration tab through a compaction and a `/clear`
/// so the deck holds per-tab re-arm state for it, mark it as drifted from its
/// config, then close the tab with `Ctrl+w`'s close. Nothing kept for that tab
/// survives the close. A second tab, closed because the daemon reported its
/// last pane gone, is forgotten the same way.
#[spec("orchestration/remit/018")]
#[test]
fn remit_018_closing_a_tab_forgets_its_per_tab_state() {
    let project = tempfile::tempdir().unwrap();
    let mut deck = Deck::open(project.path(), Some("Read your role."), 0);
    let t0 = std::time::Instant::now();
    deck.frame(&deck.start_role(SessionStatus::Idle, Vec::new()), t0);
    std::thread::sleep(ms(5));
    let compacting = deck.start_role(
        SessionStatus::Compacting,
        vec![event(EventType::Compacting, false)],
    );
    deck.frame(&compacting, t0 + ms(400));
    std::thread::sleep(ms(5));
    let cleared = deck.start_role(
        SessionStatus::Idle,
        vec![event(EventType::SessionStart, true)],
    );
    deck.frame(&cleared, t0 + ms(800));
    surface_orchestration_config_drift(
        &mut deck.ui,
        deck.tabs.tabs().get(deck.tab_index),
        "drifted".to_string(),
    );
    assert_eq!(
        deck.panes.accepted(),
        3,
        "premise: the spawn post and both re-arms ran"
    );
    assert!(
        deck.ui.has_orchestration_tab_state(deck.tab_id),
        "premise: the deck holds state for the open tab"
    );

    let state: SharedState = Arc::new(RwLock::new(AppState::default()));
    close_tab_by_index(
        deck.tab_index,
        &mut deck.ui,
        &state,
        &mut deck.tabs,
        crate::pane::CloseHow::default(),
    );
    assert!(
        !deck
            .tabs
            .tabs()
            .iter()
            .any(|t| matches!(t, Tab::Orchestration { .. })),
        "premise: the tab closed"
    );
    assert!(
        !deck.ui.has_orchestration_tab_state(deck.tab_id),
        "a closed tab leaves no per-tab state behind"
    );

    // The daemon reports the second tab's panes gone, one by one.
    let config = remit_config();
    let (index, pane_ids) = deck
        .tabs
        .open_orchestration_tab(
            &config,
            project.path().to_str().unwrap(),
            None,
            None,
            (80, 24),
        )
        .unwrap();
    let second = match &deck.tabs.tabs()[index] {
        Tab::Orchestration { id, .. } => *id,
        Tab::Dashboard { .. } => unreachable!(),
    };
    deck.start_pane = pane_ids[0].clone();
    deck.worker_pane = pane_ids[1].clone();
    deck.frame(
        &deck.start_role(SessionStatus::Idle, Vec::new()),
        t0 + ms(1200),
    );
    assert!(
        deck.ui.has_orchestration_tab_state(second),
        "premise: the deck holds state for the second tab"
    );
    for pane_id in [deck.start_pane.clone(), deck.worker_pane.clone()] {
        apply_pane_closure(
            &state,
            deck.panes.as_ref(),
            &mut deck.tabs,
            &mut deck.ui,
            &crate::state::PaneClosure {
                pane_id,
                agent_id: None,
                queued_at: Utc::now(),
            },
        );
    }
    assert!(
        !deck
            .tabs
            .tabs()
            .iter()
            .any(|t| matches!(t, Tab::Orchestration { .. })),
        "premise: the second tab went with its last pane"
    );
    assert!(
        !deck.ui.has_orchestration_tab_state(second),
        "a tab the daemon closed leaves no per-tab state behind"
    );
}

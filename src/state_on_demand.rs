//! Issue #929: on-demand orchestrations (`on_demand = true` in
//! `.dot-agent-deck.toml`).
//!
//! Opening such an orchestration starts only its orchestrator. Each
//! `delegate --to <role>` from it starts a NEW instance of that role, a pane
//! and agent of its own registered under the name `<role>-<N>`, and the task
//! is then routed to that instance by the ordinary delegate path. An idle
//! instance is not reused by a delegate to the role name, and the role's
//! `clear` does not apply to an instance: its agent is never replaced.
//!
//! Every piece of per-instance state the daemon keeps lives in
//! [`OnDemandInstances`], one field of [`AppState`]: which declared role and
//! number each instance pane is, and the next number per role. The role maps
//! the delegate path routes on hold the instance under its instance name, so
//! nothing else in the daemon needs to know an instance from a worker started
//! at open, except where the role's own config is read
//! ([`OnDemandInstances::declared_role_of`]).

use super::*;

/// One instance the daemon started for a delegate from an on-demand
/// orchestration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDemandInstance {
    /// The orchestration instance (tab) it belongs to.
    pub orchestration: OrchestrationIdentity,
    /// The role it is an instance of, as declared in the project config.
    pub role: String,
    /// `N` in `<role>-<N>`, counted from 1 per role within `orchestration`.
    pub number: u32,
    /// `<role>-<N>`: the name it is registered and listed under.
    pub name: String,
}

/// The daemon's record of on-demand instances, by pane id, and the numbering
/// of each role within each orchestration instance.
#[derive(Debug, Default, Clone)]
pub struct OnDemandInstances {
    by_pane: HashMap<String, OnDemandInstance>,
    /// The last number handed out per (orchestration, role). Numbers are never
    /// reused within an orchestration instance, so a closed `reviewer-1` is
    /// not followed by a second, unrelated `reviewer-1`.
    last_number: HashMap<(OrchestrationIdentity, String), u32>,
}

impl OnDemandInstances {
    /// Reserve the next instance of `role` in `orchestration`: its number and
    /// its name. A name in `taken` (a declared role's name, or a pane already
    /// registered under it) is skipped, so an instance never shares its name
    /// with another routing target of the orchestration.
    pub fn allocate(
        &mut self,
        orchestration: &OrchestrationIdentity,
        role: &str,
        taken: &HashSet<String>,
    ) -> OnDemandInstance {
        let last = self
            .last_number
            .entry((orchestration.clone(), role.to_string()))
            .or_insert(0);
        loop {
            *last += 1;
            let name = format!("{role}-{last}");
            if !taken.contains(&name) {
                return OnDemandInstance {
                    orchestration: orchestration.clone(),
                    role: role.to_string(),
                    number: *last,
                    name,
                };
            }
        }
    }

    /// Record `instance` as the occupant of `pane_id`.
    pub fn record(&mut self, pane_id: &str, instance: OnDemandInstance) {
        self.by_pane.insert(pane_id.to_string(), instance);
    }

    /// The instance in `pane_id`, if the daemon started one there.
    pub fn of_pane(&self, pane_id: &str) -> Option<&OnDemandInstance> {
        self.by_pane.get(pane_id)
    }

    /// The declared role whose config (prompt template) a task to `pane_id`
    /// is wrapped in, when that pane holds an on-demand instance.
    pub fn declared_role_of(&self, pane_id: &str) -> Option<&str> {
        self.of_pane(pane_id).map(|instance| instance.role.as_str())
    }

    /// The instances of `orchestration` with their panes, by role and then
    /// number.
    pub fn of_orchestration(
        &self,
        orchestration: &OrchestrationIdentity,
    ) -> Vec<(&str, &OnDemandInstance)> {
        let mut found: Vec<(&str, &OnDemandInstance)> = self
            .by_pane
            .iter()
            .filter(|(_, instance)| &instance.orchestration == orchestration)
            .map(|(pane, instance)| (pane.as_str(), instance))
            .collect();
        found.sort_by(|(_, a), (_, b)| (&a.role, a.number).cmp(&(&b.role, b.number)));
        found
    }

    /// The pane went away ([`AppState::unregister_pane`]).
    pub fn forget_pane(&mut self, pane_id: &str) {
        self.by_pane.remove(pane_id);
    }

    /// The orchestration instance ended: no pane maps to it any more.
    pub fn forget_orchestration(&mut self, orchestration: &OrchestrationIdentity) {
        self.last_number
            .retain(|(identity, _), _| identity != orchestration);
        self.by_pane
            .retain(|_, instance| &instance.orchestration != orchestration);
    }
}

/// One role a delegate asked for that this delegate starts an instance of.
struct PlannedInstance {
    requested: String,
    role_index: usize,
    role_config: OrchestrationRoleConfig,
}

/// Issue #929: for a delegate from an on-demand orchestration, start a new
/// instance of each declared worker role it names and return the signal with
/// those roles replaced by the instances' names, for the ordinary delegate
/// path to route. A delegate from any other orchestration, or from a caller
/// that path will refuse, comes back unchanged and starts nothing. A name that
/// is not a declared worker role (an instance's name, a typo) is left as it
/// is, so the ordinary path routes or reports it.
///
/// `Err` (boxed: the reply is large) is the reply to send instead, when nothing was started: the
/// orchestration's config is not approved as it reads now, or every instance
/// the delegate asked for failed to start.
pub(super) async fn start_on_demand_instances(
    mut signal: DelegateSignal,
    state: &SharedState,
    registry: &Arc<AgentPtyRegistry>,
    event_tx: &broadcast::Sender<BroadcastMsg>,
    sender_agent_id: Option<&str>,
) -> Result<DelegateSignal, Box<crate::event::DelegateResponse>> {
    use crate::event::DelegateResponse;

    let (guard, configs) = read_guard_with_project_configs(state, |s| {
        if !s.is_orchestrator_caller(&signal.pane_id) {
            return Vec::new();
        }
        s.orchestration_cwd_of(&signal.pane_id, registry)
            .into_iter()
            .collect()
    })
    .await;
    if !guard.is_orchestrator_caller(&signal.pane_id) {
        return Ok(signal);
    }
    let (Some(identity), Some(cwd)) = (
        guard.pane_orchestration_map.get(&signal.pane_id).cloned(),
        guard.orchestration_cwd_of(&signal.pane_id, registry),
    ) else {
        return Ok(signal);
    };
    let Some(orchestration) = configs.get(&cwd).and_then(|config| {
        config
            .orchestrations
            .iter()
            .find(|o| o.name == identity.name())
    }) else {
        return Ok(signal);
    };
    if !orchestration.on_demand {
        return Ok(signal);
    }

    // Starting an instance runs the role's command, unattended, so only from
    // an orchestration whose config is approved as it reads now — the check
    // the ordinary path makes before a `clear = true` respawn.
    let caller_agent = sender_agent_id
        .map(str::to_owned)
        .or_else(|| registry.pane_current_agent_id(&signal.pane_id));
    if let Some(refusal) = configs.delegate_trust_refusal(
        &signal.pane_id,
        caller_agent.as_deref(),
        &cwd,
        identity.name(),
    ) {
        return Err(Box::new(DelegateResponse {
            error: Some(refusal),
            ..Default::default()
        }));
    }

    let caller_role = guard.pane_role_map.get(&signal.pane_id).cloned();
    let orchestrator_index = orchestration.orchestrator_role_index();
    let mut planned: Vec<PlannedInstance> = Vec::new();
    for requested in &signal.to {
        if planned.iter().any(|p| &p.requested == requested) {
            continue;
        }
        let Some((role_index, role_config)) = orchestration
            .roles
            .iter()
            .enumerate()
            .find(|(_, role)| &role.name == requested)
        else {
            continue;
        };
        // The orchestrator is never started as a worker; the ordinary path
        // reports it as reaching no worker, as it always has.
        if role_index == orchestrator_index || caller_role.as_deref() == Some(requested) {
            continue;
        }
        planned.push(PlannedInstance {
            requested: requested.clone(),
            role_index,
            role_config: role_config.clone(),
        });
    }
    if planned.is_empty() {
        return Ok(signal);
    }
    let declared: HashSet<String> = orchestration.roles.iter().map(|r| r.name.clone()).collect();
    let display_title = guard.orchestration_display_title(&identity);
    drop(guard);

    let mut started: Vec<(String, String)> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for plan in planned {
        match start_instance(
            &plan,
            &identity,
            &cwd,
            display_title.clone(),
            &declared,
            state,
            registry,
            event_tx,
        )
        .await
        {
            Ok(name) => started.push((plan.requested, name)),
            Err(error) => {
                warn!(
                    role = %plan.requested,
                    error = %error,
                    "delegate: could not start an on-demand instance of the role"
                );
                failures.push(error);
            }
        }
    }
    if started.is_empty() {
        return Err(Box::new(DelegateResponse {
            error: Some(failures.join("; ")),
            unresolved_roles: signal.to.clone(),
            ..Default::default()
        }));
    }
    // Every delegate to a role name starts a new instance, so a role named
    // twice in one signal still starts one: the duplicates collapse here, as
    // the ordinary path collapses them for a role started at open.
    let mut to: Vec<String> = Vec::with_capacity(signal.to.len());
    for requested in &signal.to {
        let target = started
            .iter()
            .find(|(role, _)| role == requested)
            .map_or(requested, |(_, name)| name);
        if !to.contains(target) {
            to.push(target.clone());
        }
    }
    signal.to = to;
    Ok(signal)
}

/// Start one instance of `plan`'s role, register it under its instance name
/// and surface it to attached clients. Answers the instance's name.
#[allow(clippy::too_many_arguments)]
async fn start_instance(
    plan: &PlannedInstance,
    identity: &OrchestrationIdentity,
    cwd: &str,
    display_title: Option<String>,
    declared: &HashSet<String>,
    state: &SharedState,
    registry: &Arc<AgentPtyRegistry>,
    event_tx: &broadcast::Sender<BroadcastMsg>,
) -> Result<String, String> {
    let instance = {
        let mut guard = state.write().await;
        let mut taken = declared.clone();
        taken.extend(
            guard
                .pane_role_map
                .iter()
                .filter(|(pane, _)| {
                    guard.pane_orchestration_map.get(pane.as_str()) == Some(identity)
                })
                .map(|(_, role)| role.clone()),
        );
        guard
            .on_demand_instances
            .allocate(identity, &plan.requested, &taken)
    };
    let pane_id = crate::spawn::next_pane_id(identity.name(), Some(plan.role_index));
    let agent_id = registry
        .spawn_agent(crate::agent_pty::SpawnOptions {
            command: Some(plan.role_config.command.as_str()),
            cwd: Some(cwd),
            display_name: Some(&instance.name),
            env: crate::spawn::pane_env(&pane_id, false),
            tab_membership: Some(crate::agent_pty::TabMembership::Orchestration {
                name: identity.name().to_string(),
                role_index: plan.role_index,
                role_name: instance.name.clone(),
                is_start_role: false,
                orchestration_cwd: Some(cwd.to_string()),
                display_title: display_title.clone(),
                orchestration_id: Some(identity.id.clone()),
            }),
            agent_type: plan.role_config.resolved_agent_type(),
            // A worker takes the origin its orchestration was started with,
            // as a role grown with `pane spawn` does.
            origin: registry.origin_of_instance(&identity.id),
            ..crate::agent_pty::SpawnOptions::default()
        })
        .map_err(|e| format!("failed to start `{}`: {e}", instance.name))?;

    registry.before_role_registration().await;
    let mut guard = state.write().await;
    // A close of the orchestration that took the new agent down before this
    // got the guard has already unregistered its pane; registering it now
    // would bring the instance back for a closed tab.
    if !registry.generation_registered(&agent_id) {
        return Err(format!(
            "`{}` was closed before its start finished registering",
            instance.name
        ));
    }
    guard.register_orchestration_role(&pane_id, &instance.name, false, identity.clone(), Some(cwd));
    let name = instance.name.clone();
    guard.on_demand_instances.record(&pane_id, instance);
    guard.announce_unproven_evictions(event_tx);
    // Best effort, like `pane spawn`'s: an attached client grows the tab with
    // the instance, in its role's column.
    let _ = event_tx.send(BroadcastMsg::OrchestrationSurface(OrchestrationSurface {
        name: identity.name().to_string(),
        cwd: cwd.to_string(),
        display_title,
        orchestration_id: Some(identity.id.clone()),
        roles: vec![OrchestrationSurfaceRole {
            pane_id,
            role_index: plan.role_index,
            role_name: name.clone(),
            is_start_role: false,
        }],
        context_path: None,
    }));
    Ok(name)
}

/// Stable codes an [`crate::event::InstanceReply`] refusal names.
pub mod instance_code {
    /// The caller is not an orchestrator of a live orchestration.
    pub const NOT_ORCHESTRATOR: &str = "not_orchestrator";
    /// The caller's orchestration does not set `on_demand = true`.
    pub const NOT_ON_DEMAND: &str = "not_on_demand";
    /// No instance of the caller's orchestration has that name.
    pub const UNKNOWN_INSTANCE: &str = "unknown_instance";
    /// The name is a declared role's, not an instance's.
    pub const DECLARED_ROLE: &str = "declared_role";
    /// The instance's agent could not be stopped.
    pub const CLOSE_FAILED: &str = "close_failed";
}

/// Issue #929: answer `instance list` or `instance close` from the
/// orchestrator in `request.pane_id`. Only the instances of the caller's own
/// orchestration are listed or closed, and only an on-demand orchestration has
/// any: any other is refused, so the orchestrator learns it addresses its
/// workers by role name. A close stops the instance's agent and removes its
/// pane as a stop from the TUI does; the deck closes an instance only when
/// asked.
pub async fn handle_instance_request(
    request: crate::event::InstanceRequest,
    state: &SharedState,
    registry: &Arc<AgentPtyRegistry>,
    event_tx: &broadcast::Sender<BroadcastMsg>,
) -> crate::event::InstanceReply {
    use crate::event::{InstanceAction, InstanceEntry, InstanceReply, InstanceState};

    let pane_id = request.pane_id.as_str();
    let (guard, configs) = read_guard_with_project_configs(state, |s| {
        if !s.is_orchestrator_caller(pane_id) {
            return Vec::new();
        }
        s.orchestration_cwd_of(pane_id, registry)
            .into_iter()
            .collect()
    })
    .await;
    if let Some(error) = guard.refuse_unless_orchestrator_caller(pane_id, "list or close instances")
    {
        return InstanceReply::refused(instance_code::NOT_ORCHESTRATOR, &error);
    }
    let (Some(identity), Some(cwd)) = (
        guard.pane_orchestration_map.get(pane_id).cloned(),
        guard.orchestration_cwd_of(pane_id, registry),
    ) else {
        return InstanceReply::refused(
            instance_code::NOT_ORCHESTRATOR,
            "the daemon holds no orchestration for this pane, so it has no instances",
        );
    };
    let Some(orchestration) = configs.get(&cwd).and_then(|config| {
        config
            .orchestrations
            .iter()
            .find(|o| o.name == identity.name())
    }) else {
        return InstanceReply::refused(
            instance_code::NOT_ON_DEMAND,
            &format!(
                "the daemon could not read orchestration `{}` from this project's \
                 .dot-agent-deck.toml, so it cannot tell whether it has instances",
                identity.name()
            ),
        );
    };
    if !orchestration.on_demand {
        return InstanceReply::refused(
            instance_code::NOT_ON_DEMAND,
            &format!(
                "orchestration `{}` does not set `on_demand = true`, so it has no instances: \
                 each of its workers is the one pane of its role, addressed by the role's name",
                identity.name()
            ),
        );
    }
    let declared: Vec<String> = orchestration.roles.iter().map(|r| r.name.clone()).collect();

    match request.action {
        InstanceAction::List => {
            let instances = guard
                .on_demand_instances
                .of_orchestration(&identity)
                .into_iter()
                .map(|(pane, instance)| InstanceEntry {
                    name: instance.name.clone(),
                    role: instance.role.clone(),
                    // Busy while it holds a delegated task it has not
                    // reported with `work-done`.
                    state: if registry.inbox().open_tasks_of(pane).is_empty() {
                        InstanceState::Idle
                    } else {
                        InstanceState::Busy
                    },
                    pane_id: Some(pane.to_string()),
                })
                .collect();
            InstanceReply {
                ok: true,
                instances,
                ..Default::default()
            }
        }
        InstanceAction::Close { name } => {
            let target = guard
                .on_demand_instances
                .of_orchestration(&identity)
                .into_iter()
                .find(|(_, instance)| instance.name == name)
                .map(|(pane, _)| pane.to_string());
            drop(guard);
            let shown = crate::untrusted_text::escape_control_and_bidi(&name);
            let Some(pane) = target else {
                if declared.contains(&name) {
                    return InstanceReply::refused(
                        instance_code::DECLARED_ROLE,
                        &format!(
                            "`{shown}` is a declared role, not an instance; close an instance \
                             by its name, such as `{shown}-1` (see `dot-agent-deck instance list`)"
                        ),
                    );
                }
                return InstanceReply::refused(
                    instance_code::UNKNOWN_INSTANCE,
                    &format!(
                        "this orchestration has no open instance named `{shown}` \
                         (see `dot-agent-deck instance list`)"
                    ),
                );
            };
            match close_instance(&pane, registry, state, event_tx).await {
                Ok(()) => InstanceReply {
                    ok: true,
                    closed: Some(name),
                    ..Default::default()
                },
                Err(error) => InstanceReply::refused(
                    instance_code::CLOSE_FAILED,
                    &format!("instance `{shown}` was not closed: {error}"),
                ),
            }
        }
    }
}

/// Stop the agent in an instance's pane and take the pane down, as a stop
/// from the TUI does: its role registration and its instance record go with
/// the pane ([`AppState::unregister_pane`]), and every attached client is told.
async fn close_instance(
    pane_id: &str,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    event_tx: &broadcast::Sender<BroadcastMsg>,
) -> Result<(), String> {
    let Some(agent_id) = registry.pane_current_agent_id(pane_id) else {
        // Its agent already ended: only the registration is left.
        state.write().await.unregister_pane(pane_id);
        return Ok(());
    };
    let record = registry.agent_record_any(&agent_id);
    let hold = registry.hold_pane_for_cleanup(pane_id, &agent_id);
    let held_pane = hold.as_ref().map(|hold| hold.pane_id().to_string());
    let result = crate::daemon_protocol::stop_agent_steps(
        &agent_id,
        record.as_ref(),
        held_pane.as_deref(),
        registry,
        state,
        event_tx,
        crate::dispatched_units::EndReason::ClosedByVerb,
    )
    .await;
    drop(hold);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(id: &str) -> OrchestrationIdentity {
        OrchestrationIdentity {
            id: id.to_string(),
            name: "team".to_string(),
        }
    }

    #[test]
    fn instances_are_numbered_per_role_and_orchestration_from_one() {
        let mut instances = OnDemandInstances::default();
        let taken = HashSet::new();
        let (a, b) = (identity("a"), identity("b"));
        assert_eq!(
            instances.allocate(&a, "reviewer", &taken).name,
            "reviewer-1"
        );
        assert_eq!(
            instances.allocate(&a, "reviewer", &taken).name,
            "reviewer-2"
        );
        assert_eq!(instances.allocate(&a, "coder", &taken).name, "coder-1");
        assert_eq!(
            instances.allocate(&b, "reviewer", &taken).name,
            "reviewer-1"
        );
    }

    #[test]
    fn an_instance_never_takes_a_name_already_in_use() {
        let mut instances = OnDemandInstances::default();
        let taken: HashSet<String> = ["reviewer-1".to_string()].into();
        let instance = instances.allocate(&identity("a"), "reviewer", &taken);
        assert_eq!((instance.number, instance.name.as_str()), (2, "reviewer-2"));
    }

    #[test]
    fn an_orchestrations_instances_are_listed_by_role_then_number_and_only_its_own() {
        let mut instances = OnDemandInstances::default();
        let (a, b) = (identity("a"), identity("b"));
        let none = HashSet::new();
        for (pane, orchestration, role) in [
            ("p1", &a, "reviewer"),
            ("p2", &a, "coder"),
            ("p3", &b, "reviewer"),
            ("p4", &a, "reviewer"),
        ] {
            let instance = instances.allocate(orchestration, role, &none);
            instances.record(pane, instance);
        }
        let listed: Vec<(&str, &str)> = instances
            .of_orchestration(&a)
            .into_iter()
            .map(|(pane, instance)| (pane, instance.name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("p2", "coder-1"),
                ("p1", "reviewer-1"),
                ("p4", "reviewer-2")
            ]
        );
    }

    #[test]
    fn a_number_is_not_reused_after_its_pane_goes() {
        let mut instances = OnDemandInstances::default();
        let a = identity("a");
        let first = instances.allocate(&a, "reviewer", &HashSet::new());
        instances.record("pane-1", first);
        assert_eq!(instances.declared_role_of("pane-1"), Some("reviewer"));
        instances.forget_pane("pane-1");
        assert_eq!(instances.declared_role_of("pane-1"), None);
        assert_eq!(
            instances.allocate(&a, "reviewer", &HashSet::new()).name,
            "reviewer-2"
        );
        instances.forget_orchestration(&a);
        assert_eq!(
            instances.allocate(&a, "reviewer", &HashSet::new()).name,
            "reviewer-1"
        );
    }
}

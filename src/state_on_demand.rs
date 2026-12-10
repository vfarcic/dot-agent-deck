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

    /// Take `pane_id`, which the role maps hold under the instance name
    /// `<role>-<number>`, as that instance: a restart brought its agent back
    /// ([`AppState::adopt_restored_instances`]). The numbering of `role`
    /// continues after `number`, so the next instance is not given a number
    /// an open one has.
    fn adopt(&mut self, pane_id: &str, instance: OnDemandInstance) {
        let last = self
            .last_number
            .entry((instance.orchestration.clone(), instance.role.clone()))
            .or_insert(0);
        *last = (*last).max(instance.number);
        self.by_pane.insert(pane_id.to_string(), instance);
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

/// Issue #929: `name` read as an instance name, `<role>-<N>`, of one of the
/// declared worker roles `workers`: that role and `N`. Only the spelling
/// [`OnDemandInstances::allocate`] produces is accepted (`N` from 1, no
/// leading zero), and a name that is itself declared (`declared`) is never an
/// instance's.
fn parse_instance_name<'a>(
    name: &str,
    workers: &'a [String],
    declared: &HashSet<String>,
) -> Option<(&'a str, u32)> {
    if declared.contains(name) {
        return None;
    }
    workers
        .iter()
        .filter_map(|role| {
            let number: u32 = name
                .strip_prefix(role.as_str())?
                .strip_prefix('-')?
                .parse()
                .ok()?;
            (number > 0 && format!("{role}-{number}") == name).then_some((role.as_str(), number))
        })
        // Roles `a` and `a-b` cannot both match one name with a number after
        // the dash, but prefer the longer role should a config contrive it.
        .max_by_key(|(role, _)| role.len())
}

impl AppState {
    /// Issue #929, decision of 2026-12-09: every instance that was open comes
    /// back after a deck restart. The automatic restore brings each agent back
    /// in its seat, registered under the name it had
    /// ([`crate::launch_records::RoleSeat`], `crate::agent_restore`), but the
    /// instance registry lives in memory only. So the registry is rebuilt from
    /// the role maps: a pane of `identity` registered under `<role>-<N>`, for
    /// a declared worker role `<role>` of `orchestration`, that the registry
    /// does not know is taken as that instance, and the numbering of `<role>`
    /// continues after the highest such `N`.
    ///
    /// Nothing new is saved for this, so neither the saved-session format nor
    /// the launch records change. A closed instance's pane is gone and does
    /// not come back, so it is never adopted. Answers whether anything was.
    pub(crate) fn adopt_restored_instances(
        &mut self,
        identity: &OrchestrationIdentity,
        orchestration: &OrchestrationRoleNames,
    ) -> bool {
        let found = self.unadopted_instances(identity, orchestration);
        let adopted = !found.is_empty();
        for (pane, instance) in found {
            tracing::info!(
                pane_id = %pane,
                instance = %instance.name,
                "on-demand: took a restored pane as the instance it was"
            );
            self.on_demand_instances.adopt(&pane, instance);
        }
        adopted
    }

    /// The panes [`Self::adopt_restored_instances`] would take, with the
    /// instance each one is.
    fn unadopted_instances(
        &self,
        identity: &OrchestrationIdentity,
        orchestration: &OrchestrationRoleNames,
    ) -> Vec<(String, OnDemandInstance)> {
        self.pane_role_map
            .iter()
            .filter(|(pane, _)| {
                self.pane_orchestration_map.get(pane.as_str()) == Some(identity)
                    && self.on_demand_instances.of_pane(pane).is_none()
                    && !self.orchestrator_pane_ids.contains(pane.as_str())
            })
            .filter_map(|(pane, name)| {
                let (role, number) =
                    parse_instance_name(name, &orchestration.workers, &orchestration.declared)?;
                Some((
                    pane.clone(),
                    OnDemandInstance {
                        orchestration: identity.clone(),
                        role: role.to_string(),
                        number,
                        name: name.clone(),
                    },
                ))
            })
            .collect()
    }
}

/// The role names of an on-demand orchestration that
/// [`AppState::adopt_restored_instances`] reads: every declared role, and the
/// worker roles among them (all but the orchestrator).
pub(crate) struct OrchestrationRoleNames {
    declared: HashSet<String>,
    workers: Vec<String>,
}

impl OrchestrationRoleNames {
    pub(crate) fn of(orchestration: &crate::project_config::OrchestrationConfig) -> Self {
        let orchestrator = orchestration.orchestrator_role_index();
        Self {
            declared: orchestration.roles.iter().map(|r| r.name.clone()).collect(),
            workers: orchestration
                .roles
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != orchestrator)
                .map(|(_, role)| role.name.clone())
                .collect(),
        }
    }
}

/// Read `state` with [`AppState::adopt_restored_instances`] applied first for
/// `identity`: a write lock is taken only when there is a restored pane to
/// adopt, and the read guard returned is taken after it.
async fn read_with_restored_instances<'a>(
    state: &'a SharedState,
    guard: tokio::sync::RwLockReadGuard<'a, AppState>,
    identity: &OrchestrationIdentity,
    names: &OrchestrationRoleNames,
) -> tokio::sync::RwLockReadGuard<'a, AppState> {
    if guard.unadopted_instances(identity, names).is_empty() {
        return guard;
    }
    drop(guard);
    let mut write = state.write().await;
    write.adopt_restored_instances(identity, names);
    write.downgrade()
}

/// How long `instance list` and `instance close` wait for the automatic
/// restore to finish before answering with the instances known so far. The
/// CLI waits up to [`crate::hook::GATED_REPLY_WAIT`] for the answer.
const AUTO_RESTORE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How often [`wait_for_auto_restore`] looks at the restore's phase.
const AUTO_RESTORE_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Wait, at most [`AUTO_RESTORE_WAIT`], until the daemon's automatic restore
/// is no longer bringing agents back. Holds no lock while it waits.
async fn wait_for_auto_restore(registry: &AgentPtyRegistry) {
    let deadline = tokio::time::Instant::now() + AUTO_RESTORE_WAIT;
    while registry.auto_restore().bringing_back() {
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                "instance request: the automatic restore was still bringing agents back; \
                 answering with the instances known so far"
            );
            return;
        }
        tokio::time::sleep(AUTO_RESTORE_POLL).await;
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
    let names = OrchestrationRoleNames::of(orchestration);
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
            &names,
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
    names: &OrchestrationRoleNames,
    state: &SharedState,
    registry: &Arc<AgentPtyRegistry>,
    event_tx: &broadcast::Sender<BroadcastMsg>,
) -> Result<String, String> {
    let instance = {
        let mut guard = state.write().await;
        // A restart may have brought instances back: number after them.
        guard.adopt_restored_instances(identity, names);
        let mut taken = names.declared.clone();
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
    use crate::event::{InstanceAction, InstanceReply};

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
    // An instance the automatic restore is still bringing back holds its
    // name only once its start finishes, so a list or close asked for while
    // the restore runs waits for it rather than answer without that instance.
    let guard = if registry.auto_restore().bringing_back() {
        drop(guard);
        wait_for_auto_restore(registry).await;
        state.read().await
    } else {
        guard
    };
    let guard = read_with_restored_instances(
        state,
        guard,
        &identity,
        &OrchestrationRoleNames::of(orchestration),
    )
    .await;

    match request.action {
        InstanceAction::List => {
            let instances = instance_entries(&guard, &identity, registry);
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

/// The open instances of `identity`, as `instance list` reports them.
fn instance_entries(
    state: &AppState,
    identity: &OrchestrationIdentity,
    registry: &AgentPtyRegistry,
) -> Vec<crate::event::InstanceEntry> {
    use crate::event::{InstanceEntry, InstanceState};
    state
        .on_demand_instances
        .of_orchestration(identity)
        .into_iter()
        .map(|(pane, instance)| InstanceEntry {
            name: instance.name.clone(),
            role: instance.role.clone(),
            // Busy while it holds a delegated task it has not reported with
            // `work-done`.
            state: if registry.inbox().open_tasks_of(pane).is_empty() {
                InstanceState::Idle
            } else {
                InstanceState::Busy
            },
            pane_id: Some(pane.to_string()),
        })
        .collect()
}

/// Issue #929 (decision 6): the list of open instances that goes with the
/// role message posted to the orchestrator in `pane_id`, at the start and
/// again after its conversation is compacted or cleared, so an instance it
/// forgot is in front of it again. `None` unless `pane_id` is the
/// orchestrator of an orchestration whose config, as it reads now, sets
/// `on_demand = true`.
///
/// Both re-arm paths reach it: the daemon's own re-arm
/// ([`crate::daemon_protocol::rearm_orchestrator`]) and a client's post of the
/// role message ([`crate::inbox_hub::PostOrigin::OrchestratorRemit`]). The
/// list is daemon state, so it is added where the message is posted rather
/// than written into the context file, which a re-arm copies forward.
pub async fn orchestrator_remit_instances(
    state: &SharedState,
    registry: &AgentPtyRegistry,
    pane_id: &str,
) -> Option<String> {
    let (guard, configs) = read_guard_with_project_configs(state, |s| {
        if !s.is_orchestrator_caller(pane_id) {
            return Vec::new();
        }
        s.orchestration_cwd_of(pane_id, registry)
            .into_iter()
            .collect()
    })
    .await;
    if !guard.is_orchestrator_caller(pane_id) {
        return None;
    }
    let identity = guard.pane_orchestration_map.get(pane_id)?.clone();
    let cwd = guard.orchestration_cwd_of(pane_id, registry)?;
    let orchestration = configs.get(&cwd).and_then(|config| {
        config
            .orchestrations
            .iter()
            .find(|o| o.name == identity.name() && o.on_demand)
    })?;
    let guard = read_with_restored_instances(
        state,
        guard,
        &identity,
        &OrchestrationRoleNames::of(orchestration),
    )
    .await;
    Some(remit_instances_text(&instance_entries(
        &guard, &identity, registry,
    )))
}

/// Issue #929: whether `pane_id` holds an open on-demand instance — a worker
/// a delegate started, which the orchestration does not need the way it needs
/// a declared role, so a person's `close --pane` may take it alone. A pane a
/// restart brought back is adopted first ([`AppState::adopt_restored_instances`]),
/// so an instance is recognised before anything has listed it since.
pub async fn pane_is_on_demand_instance(
    state: &SharedState,
    registry: &AgentPtyRegistry,
    pane_id: &str,
) -> bool {
    let (guard, configs) = read_guard_with_project_configs(state, |s| {
        if s.on_demand_instances.of_pane(pane_id).is_some() {
            return Vec::new();
        }
        s.orchestration_cwd_of(pane_id, registry)
            .into_iter()
            .collect()
    })
    .await;
    if guard.on_demand_instances.of_pane(pane_id).is_some() {
        return true;
    }
    let (Some(identity), Some(cwd)) = (
        guard.pane_orchestration_map.get(pane_id).cloned(),
        guard.orchestration_cwd_of(pane_id, registry),
    ) else {
        return false;
    };
    let Some(orchestration) = configs.get(&cwd).and_then(|config| {
        config
            .orchestrations
            .iter()
            .find(|o| o.name == identity.name() && o.on_demand)
    }) else {
        return false;
    };
    let guard = read_with_restored_instances(
        state,
        guard,
        &identity,
        &OrchestrationRoleNames::of(orchestration),
    )
    .await;
    guard.on_demand_instances.of_pane(pane_id).is_some()
}

/// The text [`orchestrator_remit_instances`] adds: one line per open
/// instance with its name, role and state, or a line saying none is open.
pub(crate) fn remit_instances_text(entries: &[crate::event::InstanceEntry]) -> String {
    let bin = crate::platform::paths::binary_name();
    if entries.is_empty() {
        return format!(
            "\n\nOpen instances: none. No instance of this orchestration is open right now; a \
             delegate to a role name starts one (`{bin} instance list` shows them)."
        );
    }
    let mut text = format!(
        "\n\nOpen instances of this orchestration right now (name, role, state); each stays \
         open until you close it with `{bin} instance close <name>`:\n"
    );
    for entry in entries {
        text.push_str(&format!(
            "\n- {}: role {}, {}",
            crate::untrusted_text::escape_control_and_bidi(&entry.name),
            crate::untrusted_text::escape_control_and_bidi(&entry.role),
            entry.state.as_str()
        ));
    }
    text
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
    fn only_an_instance_spelling_of_a_declared_worker_role_is_read_as_an_instance() {
        let workers = vec!["reviewer".to_string(), "code-reviewer".to_string()];
        let declared: HashSet<String> = ["orchestrator", "reviewer", "code-reviewer", "reviewer-9"]
            .into_iter()
            .map(String::from)
            .collect();
        let parse = |name: &str| parse_instance_name(name, &workers, &declared);
        assert_eq!(parse("reviewer-2"), Some(("reviewer", 2)));
        assert_eq!(parse("code-reviewer-1"), Some(("code-reviewer", 1)));
        for not_an_instance in [
            "reviewer",
            "reviewer-0",
            "reviewer-02",
            "reviewer-x",
            "reviewer-",
            "reviewer-9",
            "orchestrator-1",
            "coder-1",
        ] {
            assert_eq!(parse(not_an_instance), None, "{not_an_instance}");
        }
    }

    #[test]
    fn a_restored_instance_is_adopted_and_numbering_continues_after_it() {
        let a = identity("a");
        let mut state = AppState::default();
        state.register_orchestration_role("p0", "orchestrator", true, a.clone(), None);
        state.register_orchestration_role("p2", "reviewer-2", false, a.clone(), None);
        state.register_orchestration_role("p9", "reviewer", false, a.clone(), None);
        let names = OrchestrationRoleNames {
            declared: ["orchestrator", "reviewer", "coder"]
                .into_iter()
                .map(String::from)
                .collect(),
            workers: vec!["reviewer".into(), "coder".into()],
        };
        assert!(state.adopt_restored_instances(&a, &names));
        assert!(!state.adopt_restored_instances(&a, &names), "adopted once");
        let listed: Vec<(&str, &str)> = state
            .on_demand_instances
            .of_orchestration(&a)
            .into_iter()
            .map(|(pane, instance)| (pane, instance.name.as_str()))
            .collect();
        assert_eq!(listed, [("p2", "reviewer-2")]);
        assert_eq!(
            state
                .on_demand_instances
                .allocate(&a, "reviewer", &HashSet::new())
                .name,
            "reviewer-3"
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

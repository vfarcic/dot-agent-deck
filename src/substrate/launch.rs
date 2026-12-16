//! PRD #2662: the launch of an agent in Substrate. The registry builds one for
//! every start on a deck installed in a cluster
//! ([`crate::agent_pty::AgentPtyRegistry::place`]).

use std::sync::Arc;

use super::{actors, credentials, settings::SubstrateSettings};
use crate::agent_link::remote_pty::{NetworkPolicy, RemoteLaunch};
use crate::agent_link::transport::Sleeper;
use crate::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions, TabMembership};

/// The launch of the agent `opts` describes, with what its sandbox needs added
/// to its environment, or why this deck cannot start it. Blocking: it reads
/// the settings and the project. Nothing is created in the cluster before the
/// launch starts.
pub(crate) fn build(
    registry: &Arc<AgentPtyRegistry>,
    opts: &mut SpawnOptions<'_>,
) -> Result<RemoteLaunch, String> {
    if opts.authoring_kind.is_some()
        || matches!(opts.tab_membership, Some(TabMembership::Mode { .. }))
    {
        return Err(super::cluster_deck::NOT_FOR_MODES.to_string());
    }
    // Audit A18-1: before anything is created, as the rest of a refusal is.
    if let Some(why) = super::actor_env::refusal(
        &opts.role_access.env_passthrough,
        &opts.env,
        super::actor_env::daemons,
    ) {
        return Err(format!("{why}. Nothing was started."));
    }
    let pane = opts
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == DOT_AGENT_DECK_PANE_ID)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "agent".to_string());
    let access = opts.role_access.clone();
    #[cfg(feature = "e2e")]
    if matches!(registry.deck_kind(), super::cluster_deck::DeckKind::Direct) {
        use crate::agent_link::direct;
        return direct::provision(&pane, opts.cwd, registry.hook_socket())
            .map(|launch| {
                direct::with_network(launch, &pane, access.network)
                    .with_env_passthrough(access.env_passthrough)
            })
            .map_err(|e| e.to_string());
    }
    // Audit A11-2: read before the settings, so an agent whose settings a deck
    // allow saved over before it was published is caught up then.
    let deck_revision = registry.deck_network().revision();
    let settings =
        super::settings::load_from(&registry.deck_network().settings_path()).map_err(|reason| {
            format!("the Substrate settings could not be read: {reason}. Nothing was started.")
        })?;
    let settings = registry.deck_kind().settings(settings);
    let deck_revision = registry
        .deck_network()
        .observe(deck_revision, &settings.network);
    if let Some(why) = settings_refusal(&settings) {
        return Err(why);
    }
    // PRD #2662 M5a: each credential the agent reads reaches it only through
    // the gateway; the agent holds placeholders the gateway replaces
    // ([`credentials`]).
    let agent_type = opts
        .agent_type
        .clone()
        .or_else(|| crate::event::AgentType::from_command(opts.command));
    let placeholders_for = settings.clone();
    let plan = actors::Plan {
        credentials: credentials::granted(agent_type.as_ref(), &settings),
        settings,
        deck_id: registry.inbox().deck().to_string(),
        env: super::check::CheckEnv::for_deck(registry.deck_kind()),
        pane,
        role_network: access.network.clone(),
    };
    // PRD #2662 M5a: a network too long for one policy is refused here.
    plan.egress("", &[])?;
    let allow = plan.allow_list(&[]);
    // PRD #2662 M5b: the project it works on.
    let checkout = super::work::for_start(opts.cwd, &plan.settings, &allow)?;
    let transport = Arc::new(
        actors::SubstrateTransport::new(plan)
            .map_err(|e| format!("cannot make a session key for the agent: {e}"))?,
    );
    // The agent's TLS clients trust the gateway through the bundle the actor
    // mounts; the host hands the agent START's environment only.
    for name in actors::TRUST_ENV {
        opts.env
            .push((name.to_string(), actors::TRUST_BUNDLE_FILE.to_string()));
    }
    credentials::add_placeholders(&mut opts.env, agent_type.as_ref(), &placeholders_for);
    let (atespace, actor) = (
        transport.atespace().to_string(),
        transport.actor().to_string(),
    );
    let cleanup = transport.cleanup();
    let session_key = transport.session_key().to_string();
    // PRD #2662 M4: the agent sleeps as its suspended actor.
    let sleeper = Arc::clone(&transport) as Arc<dyn Sleeper>;
    let policy = Arc::clone(&transport) as Arc<dyn NetworkPolicy>;
    let launch = RemoteLaunch::new(transport, false, registry.hook_socket(), cleanup)
        .with_session_key(session_key)
        .in_actor(atespace, actor)
        .with_sleeper(sleeper)
        .with_network(allow, access.network, Some(policy))
        .with_deck_revision(deck_revision)
        .with_env_passthrough(access.env_passthrough);
    Ok(match checkout {
        Some(checkout) => launch.with_checkout(checkout),
        None => launch,
    })
}

/// Why this deck cannot start an agent with the settings as they stand, or
/// `None` when they name everything a start needs.
pub(super) fn settings_refusal(settings: &SubstrateSettings) -> Option<String> {
    let missing = settings.missing_required();
    if !missing.is_empty() {
        return Some(format!(
            "Substrate is not set up on this deck: set {} in the Substrate settings. Nothing was \
             started.",
            missing.join(", ")
        ));
    }
    let problems = settings.problems();
    if !problems.is_empty() {
        return Some(format!(
            "the Substrate settings need fixing first: {}. Nothing was started.",
            problems.join("; ")
        ));
    }
    None
}

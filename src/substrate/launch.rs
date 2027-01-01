//! PRD #2662: the launch of an agent in Substrate. The registry builds one for
//! every start on a deck installed in a cluster
//! ([`crate::agent_pty::AgentPtyRegistry::place`]).

use std::sync::Arc;

use super::cluster_deck::{DeckKind, NOT_FOR_MODES, ONLY_IN_A_CLUSTER};
use super::sizes::AgentSize;
use super::{actors, credentials, repository};
use crate::agent_link::remote_pty::{NetworkPolicy, RemoteLaunch};
use crate::agent_link::transport::Sleeper;
use crate::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions, TabMembership};

/// The launch of the agent `opts` describes, with what its sandbox needs added
/// to its environment, or why this deck cannot start it. Blocking: it reads
/// the settings. Nothing is created in the cluster before the
/// launch starts.
pub(crate) fn build(
    registry: &Arc<AgentPtyRegistry>,
    opts: &mut SpawnOptions<'_>,
) -> Result<RemoteLaunch, String> {
    // PRD #2662 M9f: what a repository starts is what was approved for it.
    let (approved, size) = super::repository_runs::admit(registry, opts)?.unzip();
    let size = size.unwrap_or_default();
    let launch = on_a_host(registry, opts, registry.credentials(), &size, For::AnAgent)?;
    let run = opts
        .repository
        .as_ref()
        .and_then(|source| source.prepared.clone());
    Ok(launch.with_approved(approved).with_size(size).with_run(run))
}

/// What a sandbox is made for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    AnAgent,
    /// Reading its repository, and nothing else.
    Reading,
}

/// A host that only reads a repository, and what its git runs with.
pub(crate) type ReaderHost = (Arc<RemoteLaunch>, Vec<(String, String)>);

/// PRD #2662 M9f: the launch of a host that only reads the repository
/// `source` names ([`super::bootstrap`]), and what its git runs with. It
/// reaches the repository's own host alone, with the deck's git credential
/// for that host when there is one. Blocking.
pub(crate) fn build_reader(
    registry: &Arc<AgentPtyRegistry>,
    source: &repository::RepositorySource,
) -> Result<(RemoteLaunch, Vec<(String, String)>), String> {
    // A pane of its own, so its host is no other's.
    let pane = format!("read-{}", crate::prep_token::random_hex128());
    let mut opts = SpawnOptions {
        env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane)],
        command: Some(READER),
        repository: Some(source.clone()),
        ..SpawnOptions::default()
    };
    let git = registry.credentials().for_git();
    let size = AgentSize::default();
    let launch = on_a_host(registry, &mut opts, git, &size, For::Reading)?;
    Ok((launch, super::actor_env::for_actor(&opts.env)))
}

/// What stands for the command where nothing is run: no agent's, so the
/// sandbox gets no agent's credential.
pub(crate) const READER: &str = "read-repository";

fn on_a_host(
    registry: &Arc<AgentPtyRegistry>,
    opts: &mut SpawnOptions<'_>,
    credentials: super::credential_list::CredentialList,
    size: &AgentSize,
    made_for: For,
) -> Result<RemoteLaunch, String> {
    let dispatcher = crate::authoring_seeds::AuthoringKind::Dispatcher;
    if opts.authoring_kind.is_some_and(|kind| kind != dispatcher)
        || matches!(opts.tab_membership, Some(TabMembership::Mode { .. }))
    {
        return Err(NOT_FOR_MODES.to_string());
    }
    // PRD #2662 M9e: a deck being removed starts nothing.
    if super::removal::is_removing() {
        return Err(super::removal::BEING_REMOVED.to_string());
    }
    let pane = opts
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == DOT_AGENT_DECK_PANE_ID)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "agent".to_string());
    // PRD #2662 M9b: the deck's own size, saved before anything else is done
    // for a fresh sandbox, so a deck whose first start could not save it
    // starts no new agent on the installation's size of the moment. Adoption,
    // a pane restart and a wake reuse their sandbox and do not come here.
    if let Some(install) = registry.deck_kind().install() {
        super::settings::size_saved_for_start(&registry.deck_network().settings_path(), install)?;
    }
    let deck = match registry.deck_kind() {
        DeckKind::Cluster(deck) => Arc::clone(deck),
        DeckKind::Machine => return Err(ONLY_IN_A_CLUSTER.to_string()),
        #[cfg(feature = "e2e")]
        DeckKind::Direct => {
            use crate::agent_link::direct;
            return direct::provision(&pane, opts, registry.hook_socket())
                .map(|launch| direct::with_network(launch, &pane))
                .map_err(|e| e.to_string());
        }
    };
    // Audit A11-2: read before the settings, so an agent whose settings a deck
    // allow saved over before it was published is caught up then.
    let deck_revision = registry.deck_network().revision();
    let mut settings = super::settings::load_from(&registry.deck_network().settings_path())
        .map_err(|reason| {
            format!("the Substrate settings could not be read: {reason}. Nothing was started.")
        })?;
    // Before the network is numbered: a value that is not valid reads as
    // unset, and its default must not become the running agents' newest.
    if let Some(why) = settings.refusal() {
        return Err(why);
    }
    let deck_revision = registry
        .deck_network()
        .observe(deck_revision, &settings.network);
    // PRD #2662 M9a: the repository it works on, and its own size and
    // image; what they leave out is the deck's.
    let checkout = repository::prepare(opts)?;
    let own = size.numbers();
    settings.size.cpu = own.cpu.or(settings.size.cpu);
    settings.size.memory = own.memory.or(settings.size.memory);
    // One that is kept is read back as it was written; one that is not valid
    // would read as unset, and the deck's would run in its place.
    if let Some(image) = &own.image
        && let Err(why) = super::settings::validate_value("image", image)
    {
        return Err(format!(
            "the image `{}`, which this start names, cannot be used: {why}. Nothing was started.",
            super::repository_trust::shown(image)
        ));
    }
    settings.image = own.image.or(settings.image);
    // PRD #2662 M5a: each credential the agent reads reaches it only through
    // the gateway; the agent holds placeholders the gateway replaces
    // ([`credentials`]).
    let agent_type = opts
        .agent_type
        .clone()
        .or_else(|| crate::event::AgentType::from_command(opts.command));
    let mut plan = actors::Plan {
        credentials: credentials::granted(agent_type.as_ref(), &credentials),
        settings,
        deck_id: registry.inbox().deck().to_string(),
        deck,
        pane,
    };
    // PRD #2662 M5a: a network too long for one policy is refused here.
    plan.egress("", &[])?;
    let mut allow = plan.allow_list(&[]);
    // Asked of the deck's whole network first: a reading reaches no host the
    // deck's agents do not.
    let host = repository::host_of(&checkout.url).to_string();
    let checkout = repository::reachable(checkout, &allow)?;
    if made_for == For::Reading {
        plan = plan.reaching_only(&host);
        allow = plan.allow_list(&[]);
    }
    let access = plan.credentials.clone();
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
    credentials::add_placeholders_of(&mut opts.env, agent_type.as_ref(), &access);
    let cleanup = transport.cleanup();
    let session_key = transport.session_key().to_string();
    // PRD #2662 M4: the agent sleeps as its suspended actor.
    let sleeper = Arc::clone(&transport) as Arc<dyn Sleeper>;
    let policy = Arc::clone(&transport) as Arc<dyn NetworkPolicy>;
    let saved = super::cluster_state::SavedHost::Actor {
        name: transport.actor().to_string(),
    };
    let launch = RemoteLaunch::new_checked(transport, false, registry.hook_socket(), cleanup)
        .with_session_key(session_key)
        .with_saved_host(saved)
        .with_sleeper(sleeper)
        .with_network(allow, Some(policy))
        .with_deck_revision(deck_revision)
        .with_checkout(checkout);
    Ok(launch)
}

/// PRD #2662 M9a: the launch over the host of `saved`, an agent a daemon
/// process before this one started: nothing is made in the cluster, nor
/// started on the host. Blocking: it reads the settings.
pub(crate) fn adopt(
    registry: &Arc<AgentPtyRegistry>,
    saved: &super::cluster_state::SavedAgent,
) -> Result<RemoteLaunch, String> {
    use super::cluster_state::SavedHost;
    let pane = saved_pane(saved);
    let with_checkout = |launch: RemoteLaunch| resumed(launch, saved);
    match (&saved.host, registry.deck_kind()) {
        #[cfg(feature = "e2e")]
        (SavedHost::Direct { dir, addr, pid }, DeckKind::Direct) => {
            use crate::agent_link::direct;
            let launch = direct::adopt(
                dir,
                addr,
                *pid,
                saved.session_key.clone(),
                registry.hook_socket(),
            )?;
            Ok(with_checkout(direct::with_network(launch, &pane)))
        }
        (SavedHost::Actor { name }, DeckKind::Cluster(_)) => {
            let (plan, deck_revision) = adoption_plan(registry, saved, pane)?;
            let allow = plan.allow_list(&saved.allowed);
            let transport = Arc::new(actors::SubstrateTransport::adopted(
                plan,
                saved.session_key.clone(),
                name.clone(),
            ));
            let cleanup = transport.cleanup();
            let sleeper = Arc::clone(&transport) as Arc<dyn Sleeper>;
            let policy = Arc::clone(&transport) as Arc<dyn NetworkPolicy>;
            Ok(with_checkout(
                RemoteLaunch::new_checked(transport, false, registry.hook_socket(), cleanup)
                    .with_session_key(saved.session_key.clone())
                    .with_saved_host(saved.host.clone())
                    .with_sleeper(sleeper)
                    .with_network(allow, Some(policy))
                    .with_deck_revision(deck_revision),
            ))
        }
        _ => Err("this deck is not the kind that started the agent".to_string()),
    }
}

/// PRD #2662 M9a: what an adopted agent's launch, over whichever host, takes
/// back from the actor map. The clone the host made stays where it was, and a
/// pane restart starts the agent in it again, in the same folder (review of
/// M9a part 2, finding 4); the sites allowed for the agent alone stay allowed,
/// and the clients name the messages it had not confirmed (finding 7).
pub(crate) fn resumed(
    launch: RemoteLaunch,
    saved: &super::cluster_state::SavedAgent,
) -> RemoteLaunch {
    let launch = launch
        .with_own_hosts(saved.allowed.clone())
        .with_approved(saved.approved.clone())
        .with_size(saved.size.clone())
        .with_run(saved.run.clone())
        .with_unconfirmed(saved.unconfirmed.clone());
    match &saved.checkout {
        Some(checkout) => launch.with_checkout(checkout.clone()),
        None => launch,
    }
}

/// PRD #2662 M9a: delete the host of `saved`, an agent the daemon before
/// this one left behind: one whose start never reached its host (its daemon
/// went before Substrate answered for it), or one that was closed and whose
/// actor could not be deleted then. `Err` while it may still be there.
/// Blocking.
pub(crate) fn remove_left_host(
    registry: &Arc<AgentPtyRegistry>,
    saved: &super::cluster_state::SavedAgent,
) -> Result<(), String> {
    registry.saved_launch(saved)?.remove_host()
}

/// The pane `saved` ran in, as its start named it.
pub(crate) fn saved_pane(saved: &super::cluster_state::SavedAgent) -> String {
    saved
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == DOT_AGENT_DECK_PANE_ID)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "agent".to_string())
}

/// The plan an adopted actor is reached and deleted with, from the deck's
/// settings as they are now and the credentials its agent was started with.
fn adoption_plan(
    registry: &Arc<AgentPtyRegistry>,
    saved: &super::cluster_state::SavedAgent,
    pane: String,
) -> Result<(actors::Plan, u64), String> {
    let DeckKind::Cluster(deck) = registry.deck_kind() else {
        return Err(ONLY_IN_A_CLUSTER.to_string());
    };
    let deck_revision = registry.deck_network().revision();
    let settings = super::settings::load_from(&registry.deck_network().settings_path())
        .map_err(|reason| format!("the Substrate settings could not be read: {reason}"))?;
    let deck_revision = registry
        .deck_network()
        .observe(deck_revision, &settings.network);
    Ok((
        actors::Plan {
            credentials: saved.credentials.clone(),
            settings,
            deck_id: registry.inbox().deck().to_string(),
            deck: Arc::clone(deck),
            pane,
        },
        deck_revision,
    ))
}

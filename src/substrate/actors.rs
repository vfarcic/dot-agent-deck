//! PRD #2662 M2: an agent's actor in Substrate — its template, its life, and
//! the transport the daemon reaches its agent host through.
//!
//! - **One template per image, size and template spec**, named
//!   [`template_name`] (`dad-<12 hex of the digest>-c<millicores>-m<MiB>-s<6
//!   hex of the spec>`), created on first use and never changed: the name
//!   carries everything it holds, so a deck whose template differs (a later
//!   version, say) gets a template of its own. Its golden snapshot is built
//!   on that first use.
//! - **One actor per pane start**, named [`actor_name`]
//!   (`d<deck id>-p<pane>-<32 hex>`), created from the template, resumed,
//!   and deleted when the pane's session ends
//!   ([`SubstrateTransport::cleanup`]). Substrate v1.0.1's resources carry
//!   no labels, so the name is the actor's ownership label: its
//!   `d<deck id>-` prefix ([`owner_prefix`]) says which deck created it. Its
//!   last part is the [`crate::agent_link::claim_commitment`] of the session
//!   key the daemon attaches with, which the host reads from the name
//!   Substrate projects into the actor ([`ACTOR_NAME_FILE`]) and checks the
//!   first attach against, so only the daemon that created the actor can
//!   claim it.
//! - **Egress**: the actor gets an egress policy whose rules let the gateway
//!   replace each credential's header on requests to its hosts with the
//!   Secret's value ([`super::credentials`], PRD #2662 M5a). The agent
//!   itself holds only placeholders.
//! - **The transport**: [`SubstrateTransport`] creates the actor in its
//!   `prepare` step (so the pane starts at once, its badge reading
//!   `starting`) and dials the agent host through the router's CONNECT
//!   tunnel, with the deck's router identity, refreshed before it expires.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::ateapi_v1 as api;
use super::check::CheckEnv;
use super::cluster::{self, RouterIdentity};
use super::cluster_deck::ClusterDeck;
use super::control::Control;
use super::credentials::Credential;
use super::kube::{self, KubeClient};
use super::settings::{Resolved, SubstrateSettings};
use crate::agent_link::transport::{BoxFuture, LinkIo, LinkTransport};

/// The agent host's HTTP port in the actor: its link and its readiness.
pub const HOST_PORT: u16 = 80;

/// The uid the agent runs as in the actor (the image's `agent` user).
pub const AGENT_UID: u32 = 1000;

/// The durable directory every actor keeps: the agent's home, its working
/// directory and the host's state.
pub const DECK_DIR: &str = "/deck";

/// The directory the egress trust bundle is projected into.
pub const TRUST_BUNDLE_DIR: &str = "/run/ate/egress-trust-bundle";

/// The projected bundle ([`TRUST_BUNDLE_FILE`]: the egress gateway's CA and
/// the system roots), and the variables that point the agent's TLS clients at
/// it.
pub use super::actor_env::{TRUST_BUNDLE_FILE, TRUST_ENV};

/// The directory the actor's own identity is projected into.
pub const ACTOR_INFO_DIR: &str = "/run/ate/actor";

/// The projected file holding the actor's name, which the host reads its
/// claim from (`agent-host --claim-file`).
pub const ACTOR_NAME_FILE: &str = "/run/ate/actor/name";

/// The trust bundles the actor trusts for outbound TLS through the gateway.
pub const TRUST_BUNDLES: &[&str] = &["egress-mitm.ate.dev", "system-roots.ate.dev"];

/// The name of the actor's egress policy.
pub const EGRESS_POLICY: &str = super::egress::EGRESS_POLICY;

/// How long the actor has to reach `RUNNING` after it is resumed. Its first
/// use builds the template's golden snapshot, which took 16–25 s in the
/// spike; the bound leaves room for a slow pull.
pub const RUNNING_LIMIT: Duration = Duration::from_secs(300);

/// How long a router identity is used before a fresh one is requested. The
/// cluster issues them for up to a day.
pub const IDENTITY_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);

/// How long requesting a router identity may take.
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long deleting an actor may take when its pane ends.
pub const DELETE_LIMIT: Duration = Duration::from_secs(15);

/// The capabilities the template adds for the agent host (root in the
/// actor); each is on Substrate v1.0.1's list of capabilities a template may
/// add.
pub const AGENT_HOST_CAPABILITIES: &[&str] =
    &["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETUID", "SETGID"];

/// The digest of `image` (`name@sha256:<hex>`), or `None` when it is not
/// pinned by digest.
pub fn image_digest(image: &str) -> Option<&str> {
    let (_, digest) = image.rsplit_once("@sha256:")?;
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}

/// The template for `image` at this size:
/// `dad-<12 hex of the digest>-c<millicores>-m<MiB>-s<6 hex of the spec>`.
/// The last part hashes the whole [`template`] this deck writes (its name and
/// atespace aside), so two decks that would write different templates never
/// share one.
pub fn template_name(image: &str, cpu_millicores: i64, memory_bytes: i64) -> String {
    use prost::Message as _;
    let digest = image_digest(image).unwrap_or("000000000000");
    let spec = template("", "", image, cpu_millicores, memory_bytes).encode_to_vec();
    // FNV-1a, 64-bit: stable across builds and platforms, unlike std's hasher.
    let hash = spec.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!(
        "dad-{}-c{cpu_millicores}-m{}-s{:06x}",
        digest[..12].to_ascii_lowercase(),
        memory_bytes >> 20,
        hash & 0xff_ffff
    )
}

/// The prefix of every actor the deck `deck_id` creates: `d<deck id>-`. It
/// is how a deck tells its own actors from another's in a shared atespace.
pub fn owner_prefix(deck_id: &str) -> String {
    let deck: String = deck_id
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    format!("d{deck}-")
}

/// Whether the deck `deck_id` created the actor `name`.
pub fn owned_by(name: &str, deck_id: &str) -> bool {
    name.starts_with(&owner_prefix(deck_id)) && crate::agent_link::claim_in(name).is_some()
}

/// The actor name for the pane `pane` of the deck `deck_id`, whose host
/// admits the session key `claim` commits to:
/// `d<deck id>-p<pane>-<claim>`, a lowercase DNS label of at most 63
/// characters (the pane part is cut to fit).
pub fn actor_name(deck_id: &str, pane: &str, claim: &str) -> String {
    let prefix = owner_prefix(deck_id);
    let room = 63usize.saturating_sub(prefix.len() + 2 + claim.len());
    let mut key: String = pane
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    key.truncate(room);
    let key = key.trim_matches('-');
    format!("{prefix}p{key}-{claim}")
}

/// The template an agent's actor is created from.
pub fn template(
    atespace: &str,
    name: &str,
    image: &str,
    cpu_millicores: i64,
    memory_bytes: i64,
) -> api::ActorTemplate {
    let limits = api::ResourceRequirements {
        limits: Some(api::Resources {
            cpu_millicores,
            memory_bytes,
        }),
    };
    api::ActorTemplate {
        metadata: Some(api::ResourceMetadata {
            atespace: atespace.to_string(),
            name: name.to_string(),
            ..Default::default()
        }),
        // Substrate v1.0.1 places an actor whose template has no selector
        // on any worker, so none is set.
        worker_selector: None,
        containers: vec![api::Container {
            name: "agent-host".to_string(),
            image: image.to_string(),
            command: [
                "/usr/local/bin/dot-agent-deck",
                "agent-host",
                "--listen",
                "tcp:0.0.0.0:80",
                "--state",
                "/deck/.host",
                "--agent-uid",
                "1000",
                "--claim-file",
                ACTOR_NAME_FILE,
            ]
            .map(str::to_string)
            .to_vec(),
            args: Vec::new(),
            env: TRUST_ENV
                .iter()
                .map(|name| api::EnvVar {
                    name: name.to_string(),
                    value: TRUST_BUNDLE_FILE.to_string(),
                })
                .collect(),
            wakeup_probe: Some(api::WakeupProbe {
                http_get: Some(api::HttpGetAction {
                    path: crate::agent_link::transport::READY_PATH.to_string(),
                    port: i32::from(HOST_PORT),
                }),
                timeout_seconds: 0,
            }),
            volume_mounts: vec![
                api::VolumeMount {
                    name: "deck".to_string(),
                    mount_path: DECK_DIR.to_string(),
                },
                api::VolumeMount {
                    name: "egress-trust".to_string(),
                    mount_path: TRUST_BUNDLE_DIR.to_string(),
                },
                api::VolumeMount {
                    name: "actor-info".to_string(),
                    mount_path: ACTOR_INFO_DIR.to_string(),
                },
            ],
            // Substrate v1.0.1 gives an actor's root only AUDIT_WRITE, KILL
            // and NET_BIND_SERVICE. The host needs CHOWN to give the agent its
            // home, work and hook directories; DAC_OVERRIDE to reach the hook
            // socket's directory, the agent's with mode 0700, as it binds the
            // socket at boot (`hooks::bind`); FOWNER to take the write bits
            // for others off `/deck` whoever owns it (`agent::give_dir`); and
            // SETUID and SETGID for `setpriv` to drop to the agent's uid, which
            // keeps none of them. The home itself is seeded as the agent.
            security_context: Some(api::SecurityContext {
                capabilities: Some(api::Capabilities {
                    add: AGENT_HOST_CAPABILITIES
                        .iter()
                        .map(|c| c.to_string())
                        .collect(),
                    drop: Vec::new(),
                }),
            }),
            resources: None,
        }],
        volumes: vec![
            api::Volume {
                name: "deck".to_string(),
                durable_dir: Some(api::DurableDirVolumeSource {}),
                ..Default::default()
            },
            api::Volume {
                name: "egress-trust".to_string(),
                system_info: Some(api::SystemInfoVolumeSource {
                    data_sources: vec![api::SystemInfoDataSource {
                        actor_metadata: None,
                        trust_bundle: Some(api::TrustBundleDataSource {
                            names: TRUST_BUNDLES.iter().map(|n| n.to_string()).collect(),
                            path: "trust-bundle.pem".to_string(),
                        }),
                    }],
                }),
                ..Default::default()
            },
            // The actor's own name, regenerated on every run and restore, so
            // an actor resumed from the template's snapshot reads its own.
            api::Volume {
                name: "actor-info".to_string(),
                system_info: Some(api::SystemInfoVolumeSource {
                    data_sources: vec![api::SystemInfoDataSource {
                        actor_metadata: Some(api::ActorMetadataDataSource {
                            items: vec![api::ActorMetadataItem {
                                field: api::ActorMetadataField::Name as i32,
                                path: "name".to_string(),
                            }],
                        }),
                        trust_bundle: None,
                    }],
                }),
                ..Default::default()
            },
        ],
        snapshot_config: Some(api::SnapshotConfig {
            preferred_fidelity: api::SnapshotFidelity::Memory as i32,
            ..Default::default()
        }),
        resources: Some(limits),
        golden_egress_policy: None,
        status: None,
    }
}

pub use super::egress::credential_uri;

/// What a Substrate start needs from the daemon, read before anything is
/// created.
#[derive(Debug, Clone)]
pub struct Plan {
    pub settings: SubstrateSettings,
    pub deck_id: String,
    pub env: CheckEnv,
    /// The pane's key (its `DOT_AGENT_DECK_PANE_ID`), for the actor's name.
    pub pane: String,
    /// The credentials the agent gets through the gateway (PRD #2662 M5a).
    pub credentials: Vec<Credential>,
    /// Its role's `network` from the project config (PRD #2662 M5a).
    pub role_network: Vec<String>,
}

impl Plan {
    /// What the agent may reach: its credentials' hosts, the git hosts, the
    /// deck's list, its role's and `agent` (hosts a person allowed for it).
    pub fn egress_inputs<'a>(&'a self, agent: &'a [String]) -> super::egress::Inputs<'a> {
        super::egress::Inputs {
            settings: &self.settings,
            credentials: &self.credentials,
            role: &self.role_network,
            agent,
        }
    }

    /// The agent's egress policy in `atespace`.
    pub fn egress(&self, atespace: &str, agent: &[String]) -> Result<api::EgressPolicy, String> {
        super::egress::policy(atespace, self.egress_inputs(agent))
    }

    /// The host patterns the agent may reach.
    pub fn allow_list(&self, agent: &[String]) -> Vec<String> {
        super::egress::allow_list(self.egress_inputs(agent))
    }
}

/// A connection to the cluster and its control API, with the settings
/// resolved.
pub struct Connection {
    pub resolved: Resolved,
    access: Access,
    token_file: Option<TokenRead>,
}

/// What a [`Connection`] reaches the cluster with.
enum Access {
    /// The kubeconfig's client, and Substrate's CA read through it.
    Kubeconfig { kube: KubeClient, ca: Vec<u8> },
    /// The files the pod of a deck installed in its cluster mounts.
    Installed(Arc<ClusterDeck>),
}

/// How long a caller waits for the control API token's file (review R10-1).
pub const TOKEN_READ_LIMIT: Duration = Duration::from_secs(5);

/// What reads a token file: [`kube::read_regular_file`], or a test's stand-in.
type ReadFile = Arc<dyn Fn(&std::path::Path) -> std::io::Result<Vec<u8>> + Send + Sync>;

/// The control API token's file, read on the blocking pool for each
/// [`Connection::control`].
///
/// Audit A8-1: a read on a stalled mount cannot be cancelled, and the caller
/// waiting on it can give up (the state questions after a failed suspend
/// time out and are asked again). The unfinished read is kept, and the next
/// caller waits on it instead of starting another, so a connection has at
/// most one token read in flight.
struct TokenRead {
    path: std::path::PathBuf,
    read_file: ReadFile,
    limit: Duration,
    in_flight: tokio::sync::Mutex<Option<tokio::task::JoinHandle<std::io::Result<Vec<u8>>>>>,
}

impl TokenRead {
    fn new(path: std::path::PathBuf) -> Self {
        Self::reading_with(
            path,
            Arc::new(|path: &std::path::Path| {
                kube::read_regular_file(path, kube::MAX_CREDENTIAL_BYTES)
            }),
        )
    }

    fn reading_with(path: std::path::PathBuf, read_file: ReadFile) -> Self {
        Self {
            path,
            read_file,
            limit: TOKEN_READ_LIMIT,
            in_flight: tokio::sync::Mutex::new(None),
        }
    }

    /// This read, giving up after `limit` instead of [`TOKEN_READ_LIMIT`].
    #[cfg(test)]
    fn limited_to(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// The file's bytes: the read in flight's, or a new read's, waited on for
    /// at most the read's limit.
    ///
    /// Review R10-1: a caller with no deadline of its own (a suspend, a
    /// resume) gets an ordinary error from a stalled mount instead of
    /// waiting on it for good, so the link's own handling of a control
    /// plane it cannot reach takes over. Giving up keeps the read in flight,
    /// as a caller giving up does.
    async fn read(&self) -> Result<Vec<u8>, String> {
        tokio::time::timeout(self.limit, self.read_unbounded())
            .await
            .map_err(|_| "the token file was not read in time".to_string())?
    }

    /// The file's bytes, waited on for as long as the caller waits: for a
    /// caller that bounds the whole call with a deadline of its own (Qodo
    /// 4885169770: the actor's deletion at pane close, which a token read
    /// capped at [`TOKEN_READ_LIMIT`] would abandon well inside its
    /// [`DELETE_LIMIT`]).
    async fn read_unbounded(&self) -> Result<Vec<u8>, String> {
        let mut in_flight = self.in_flight.lock().await;
        let read = in_flight.get_or_insert_with(|| {
            let path = self.path.clone();
            let read_file = Arc::clone(&self.read_file);
            tokio::task::spawn_blocking(move || read_file(&path))
        });
        // Dropped here (its caller gave up), the read stays in flight.
        let done = read.await;
        *in_flight = None;
        done.map_err(|_| "reading the token file did not finish".to_string())?
            .map_err(|e| format!("the token file could not be read: {e}"))
    }
}

/// How long [`Connection::control_reading`] waits for the token file.
#[derive(Clone, Copy)]
enum TokenWait {
    /// At most the read's limit ([`TOKEN_READ_LIMIT`]).
    Limited,
    /// As long as the caller, which has a deadline of its own, waits.
    CallersDeadline,
}

impl Connection {
    /// Connect with the deck's settings, as the connection check does.
    pub async fn open(plan: &Plan) -> Result<Self, String> {
        let resolved =
            super::settings::resolve(&plan.settings, &plan.deck_id, plan.env.home.as_deref());
        if let Some(deck) = &plan.env.cluster {
            return Ok(Self {
                resolved,
                token_file: Some(TokenRead::new(deck.control_api_token_file())),
                access: Access::Installed(Arc::clone(deck)),
            });
        }
        let paths = kube::kubeconfig_paths(
            resolved.kubeconfig.as_deref(),
            plan.env.kubeconfig_env.as_deref(),
            plan.env.home.as_deref(),
        );
        if paths.is_empty() {
            return Err("no kubeconfig is set and the daemon has no home folder to look in".into());
        }
        let context = resolved.context.clone();
        let cfg =
            tokio::task::spawn_blocking(move || kube::load_kubeconfigs(&paths, context.as_deref()))
                .await
                .map_err(|_| "reading the kubeconfig did not finish".to_string())?
                .map_err(|e| format!("the kubeconfig is not usable: {e}"))?;
        let kube = KubeClient::connect(&cfg)
            .await
            .map_err(|e| format!("the cluster did not answer: {e}"))?;
        let ca = cluster::serving_ca(&kube)
            .await
            .map_err(|e| format!("the cluster's CA for Substrate could not be read: {e}"))?;
        Ok(Self {
            token_file: resolved.token_file.clone().map(TokenRead::new),
            resolved,
            access: Access::Kubeconfig { kube, ca },
        })
    }

    /// Substrate's CA: on a deck installed in its cluster read again each
    /// time, since the kubelet replaces the file when the CA rotates.
    async fn ca(&self) -> Result<Vec<u8>, String> {
        match &self.access {
            Access::Kubeconfig { ca, .. } => Ok(ca.clone()),
            Access::Installed(deck) => {
                let deck = Arc::clone(deck);
                super::check::off_runtime(move || deck.substrate_ca())
                    .await
                    .unwrap_or_else(|stalled| Err(stalled.reason("Substrate's CA")))
            }
        }
    }

    /// A control API client, with a token read from the token file or
    /// minted for this call (minted tokens last an hour).
    ///
    /// The token file is waited on for at most [`TOKEN_READ_LIMIT`]: this is
    /// for a caller with no deadline of its own (a provision, a suspend, a
    /// resume), and for the state question after a failed suspend, whose
    /// deadline a wake may be waiting behind (Qodo 4885862233). The actor's
    /// deletion at pane close uses [`Self::control_by_caller_deadline`].
    pub async fn control(&self) -> Result<Control, String> {
        self.control_reading(TokenWait::Limited).await
    }

    /// [`Self::control`] for the actor's deletion at pane close, which
    /// bounds the whole call with a deadline of its own ([`DELETE_LIMIT`])
    /// and has no second attempt: the token file is waited on for as long as
    /// that deadline allows, not cut short at [`TOKEN_READ_LIMIT`]. The state
    /// question after a failed suspend keeps the cap (Qodo 4885862233).
    pub async fn control_by_caller_deadline(&self) -> Result<Control, String> {
        self.control_reading(TokenWait::CallersDeadline).await
    }

    async fn control_reading(&self, wait: TokenWait) -> Result<Control, String> {
        let address = self
            .resolved
            .control_api
            .as_deref()
            .ok_or("control_api is not set")?;
        let token = match (&self.token_file, &self.access) {
            (None, Access::Installed(deck)) => {
                return Err(format!(
                    "{} is not read",
                    deck.control_api_token_file().display()
                ));
            }
            (Some(file), _) => {
                let bytes = match wait {
                    TokenWait::Limited => file.read().await?,
                    TokenWait::CallersDeadline => file.read_unbounded().await?,
                };
                String::from_utf8_lossy(&bytes).trim().to_string()
            }
            (None, Access::Kubeconfig { kube, .. }) => cluster::mint_control_api_token(kube)
                .await
                .map_err(|e| format!("no control API token could be minted: {e}"))?,
        };
        Control::connect(address, &self.ca().await?, &token)
            .await
            .map_err(|e| e.to_string())
    }

    /// A fresh router identity.
    pub async fn router_identity(&self) -> Result<RouterIdentity, String> {
        match &self.access {
            Access::Kubeconfig { kube, .. } => {
                cluster::request_router_identity(kube, IDENTITY_TIMEOUT)
                    .await
                    .result
                    .map_err(|e| super::check::identity_failure(&e).message)
            }
            Access::Installed(deck) => {
                let deck = Arc::clone(deck);
                super::check::off_runtime(move || deck.router_identity())
                    .await
                    .unwrap_or_else(|stalled| Err(stalled.reason("the router identity")))
            }
        }
    }
}

/// Create the actor `actor` for `plan`, from its template (created first if
/// it is missing), give it its egress policy, resume it and wait until it
/// runs.
///
/// `attempted` is set just before the actor is asked for: from then on an
/// actor may exist, and the pane's cleanup deletes it.
pub async fn provision(
    conn: &Connection,
    plan: &Plan,
    actor: &str,
    attempted: &AtomicBool,
) -> Result<(), String> {
    let r = &conn.resolved;
    let image = r.image.as_deref().ok_or("image is not set")?;
    if image_digest(image).is_none() {
        return Err(format!(
            "the image {image} is not pinned by digest; {}",
            super::settings::IMAGE_DIGEST_HINT
        ));
    }
    let mut control = conn.control().await?;
    let name = template_name(image, r.cpu_millicores, r.memory_bytes);
    if !control
        .actor_template_exists(&r.atespace, &name)
        .await
        .map_err(|e| e.to_string())?
    {
        tracing::info!(template = %name, atespace = %r.atespace, "substrate: creating the agent template");
        let spec = template(&r.atespace, &name, image, r.cpu_millicores, r.memory_bytes);
        control
            .create_actor_template(spec)
            .await
            .map_err(|e| format!("the agent template {name} could not be created: {e}"))?;
    }
    attempted.store(true, Ordering::SeqCst);
    control
        .create_actor(&r.atespace, actor, &name)
        .await
        .map_err(|e| e.to_string())?;
    // PRD #2662 M5a: every actor gets a policy; one with none reaches
    // nothing at all.
    control
        .create_actor_egress_policy(&r.atespace, actor, plan.egress(&r.atespace, &[])?)
        .await
        .map_err(|e| format!("the agent's egress policy could not be created: {e}"))?;
    control
        .resume_actor(&r.atespace, actor)
        .await
        .map_err(|e| e.to_string())?;
    wait_running(&mut control, &r.atespace, actor, RUNNING_LIMIT, "start").await
}

/// Wait until the actor `actor` runs, within `limit`; one that crashes
/// meanwhile is an error carrying its crash message. `verb` names what it
/// was doing (`start`, `wake`) in the errors.
pub async fn wait_running(
    control: &mut Control,
    atespace: &str,
    actor: &str,
    limit: Duration,
    verb: &str,
) -> Result<(), String> {
    let states = ControlStates {
        control,
        atespace,
        actor,
    };
    poll_running(states, limit, verb).await
}

/// Where [`poll_running`] reads an actor's state and crash reason.
trait ActorStates {
    fn state(
        &mut self,
    ) -> impl std::future::Future<Output = Result<(i32, Option<String>), String>> + Send;
}

/// The control plane's answer for one actor.
struct ControlStates<'a> {
    control: &'a mut Control,
    atespace: &'a str,
    actor: &'a str,
}

impl ActorStates for ControlStates<'_> {
    async fn state(&mut self) -> Result<(i32, Option<String>), String> {
        self.control
            .actor_state(self.atespace, self.actor)
            .await
            .map_err(|e| e.to_string())
    }
}

/// [`wait_running`]'s loop, with the state read from `states`. The limit
/// is an absolute deadline around the whole loop (Qodo finding 10): a read
/// still in flight when it passes is abandoned, so a Running answered after
/// it is not taken as a start or a wake.
async fn poll_running(
    mut states: impl ActorStates,
    limit: Duration,
    verb: &str,
) -> Result<(), String> {
    let polled = async {
        loop {
            match states.state().await {
                Ok((state, _)) if state == api::ActorState::Running as i32 => return Ok(()),
                Ok((state, crash)) if state == api::ActorState::Crashed as i32 => {
                    let doing = if verb == "start" {
                        "starting"
                    } else {
                        "waking"
                    };
                    return Err(format!(
                        "the agent's actor crashed while {doing}: {}",
                        crash.unwrap_or_else(|| "no reason given".into())
                    ));
                }
                Ok(_) => {}
                Err(e) => tracing::debug!(error = %e, "substrate: reading the actor's state"),
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    tokio::time::timeout(limit, polled)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "the agent's actor did not {verb} within {}s",
                limit.as_secs()
            ))
        })
}

/// The delete a pane's cleanup ([`SubstrateTransport::cleanup`]) runs, on
/// the connection the session made (`held`) or a new one, bounded by the
/// cleanup's deadline rather than here.
///
/// Qodo 4885169770: the token file is waited on for as long as that deadline
/// allows ([`Connection::control_by_caller_deadline`]), not cut short at
/// [`TOKEN_READ_LIMIT`]: this is the actor's only deletion attempt.
async fn delete_actor(
    held: Option<Arc<Connection>>,
    plan: &Plan,
    actor: &str,
) -> Result<(), String> {
    let conn = match held {
        Some(conn) => conn,
        None => Arc::new(Connection::open(plan).await?),
    };
    let atespace = conn.resolved.atespace.clone();
    let mut control = conn.control_by_caller_deadline().await?;
    control
        .delete_actor(&atespace, actor)
        .await
        .map_err(|e| e.to_string())
}

/// PRD #2662 M4: how long a woken actor has to run again.
pub const WAKE_LIMIT: Duration = Duration::from_secs(60);

/// The transport to an agent host in an actor: `prepare` creates the actor,
/// `dial` reaches it through the router.
pub struct SubstrateTransport {
    plan: Plan,
    atespace: String,
    actor: String,
    ready: tokio::sync::OnceCell<Result<Arc<Ready>, String>>,
    /// The connection, kept for the delete when the pane ends, once made.
    conn: Arc<Mutex<Option<Arc<Connection>>>>,
    /// Whether the actor was asked for: until then there is nothing to
    /// delete, and the cleanup does not reach the cluster.
    attempted: Arc<AtomicBool>,
    /// The key the daemon attaches with; the actor's name commits to it.
    session_key: String,
    /// Set when the router refused the identity a dial used: the next
    /// [`LinkTransport::before_dial`] gets a fresh one.
    fresh_identity: AtomicBool,
    /// How long the cleanup's delete may take: [`DELETE_LIMIT`], shortened
    /// by the unit tests.
    delete_limit: Duration,
    /// PRD #2662 M5a: the deck's network settings the policy in force was
    /// written from: the start's, then each written change's.
    network: Mutex<super::settings::NetworkSettings>,
    /// PRD #2662 M5a (audit A10-2): the role's `network` the policy in
    /// force was written from: the start's, then a restart's.
    role: Mutex<Vec<String>>,
    /// What the agent signs in with under the policy in force (Qodo
    /// 4896924938): the start's, then a restart's.
    access: Mutex<super::credentials::Access>,
}

struct Ready {
    conn: Arc<Connection>,
    identity: tokio::sync::Mutex<Option<(Arc<rustls::ClientConfig>, Instant)>>,
}

impl std::fmt::Debug for SubstrateTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubstrateTransport")
            .field("actor", &self.actor)
            .finish_non_exhaustive()
    }
}

impl SubstrateTransport {
    pub fn new(plan: Plan) -> io::Result<Self> {
        let session_key = crate::agent_link::random_hex(32)?;
        let actor = actor_name(
            &plan.deck_id,
            &plan.pane,
            &crate::agent_link::claim_commitment(&session_key),
        );
        let atespace =
            super::settings::resolve(&plan.settings, &plan.deck_id, plan.env.home.as_deref())
                .atespace;
        Ok(Self {
            atespace,
            actor,
            ready: tokio::sync::OnceCell::new(),
            conn: Arc::new(Mutex::new(None)),
            attempted: Arc::new(AtomicBool::new(false)),
            session_key,
            fresh_identity: AtomicBool::new(false),
            delete_limit: DELETE_LIMIT,
            network: Mutex::new(plan.settings.network.clone()),
            role: Mutex::new(plan.role_network.clone()),
            access: Mutex::new(super::credentials::Access::with(
                plan.credentials.clone(),
                &plan.settings,
            )),
            plan,
        })
    }

    /// The session key the actor's host admits: the daemon's session
    /// attaches with it ([`crate::agent_link::remote_pty::RemoteLaunch::with_session_key`]).
    pub fn session_key(&self) -> &str {
        &self.session_key
    }

    /// The actor's name.
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// The atespace the actor is in.
    pub fn atespace(&self) -> &str {
        &self.atespace
    }

    /// What deletes the actor once the pane's session ends: after the link
    /// stopped, it runs on an `agent-link-cleanup` thread of its own while
    /// the session's thread settles its other cleanups (on the session's
    /// thread only when no thread could be spawned for it), bounded by
    /// [`DELETE_LIMIT`]. When the start failed before the actor was asked
    /// for, there is nothing to delete and it does nothing.
    ///
    /// Qodo 4885862221: the limit bounds the cleanup's whole wall time, not
    /// only the delete's future. A token read on a stalled mount cannot be
    /// cancelled, and one started here runs on this cleanup's runtime's
    /// blocking pool, which dropping the runtime would wait on for as long
    /// as the read takes; the runtime is let go without waiting instead.
    pub fn cleanup(&self) -> Box<dyn FnOnce() + Send> {
        let conn = Arc::clone(&self.conn);
        let plan = self.plan.clone();
        let actor = self.actor.clone();
        let attempted = Arc::clone(&self.attempted);
        let limit = self.delete_limit;
        Box::new(move || {
            if !attempted.load(Ordering::SeqCst) {
                tracing::debug!(%actor, "substrate: no actor was created, nothing to delete");
                return;
            }
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    tracing::warn!(%actor, error = %e, "substrate: the actor could not be deleted");
                    return;
                }
            };
            let held = conn.lock().unwrap_or_else(|e| e.into_inner()).clone();
            // The timeout is built inside `block_on`: a `tokio::time::Sleep`
            // made outside a runtime panics with "no reactor running".
            let outcome = runtime.block_on(async {
                tokio::time::timeout(limit, delete_actor(held, &plan, &actor)).await
            });
            // Not dropped: a drop waits for the blocking pool, where a token
            // read on a stalled mount may still be running.
            runtime.shutdown_background();
            match outcome {
                Ok(Ok(())) => tracing::info!(%actor, "substrate: deleted the agent's actor"),
                Ok(Err(e)) => {
                    tracing::warn!(%actor, error = %e, "substrate: the agent's actor could not be deleted; delete it with kubectl ate delete actor")
                }
                Err(_) => {
                    tracing::warn!(%actor, "substrate: deleting the agent's actor did not finish; delete it with kubectl ate delete actor")
                }
            }
        })
    }

    async fn ready(&self) -> Result<Arc<Ready>, String> {
        self.ready
            .get_or_init(|| async {
                let conn = Arc::new(Connection::open(&self.plan).await?);
                *self.conn.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&conn));
                provision(&conn, &self.plan, &self.actor, &self.attempted).await?;
                Ok(Arc::new(Ready {
                    conn,
                    identity: tokio::sync::Mutex::new(None),
                }))
            })
            .await
            .clone()
    }

    /// What the start made ([`Self::ready`]), never making it: only the
    /// start (`prepare`) makes the actor, since one made for anything asked
    /// before it could outlive its pane's cleanup (review R14-1, audit
    /// A13-1).
    fn made(&self) -> Result<Arc<Ready>, String> {
        match self.ready.get() {
            Some(ready) => ready.clone(),
            None => Err("the agent's actor is not made yet".to_string()),
        }
    }

    /// The router's TLS configuration with a router identity that is not
    /// about to expire; `fresh` forces a new one.
    async fn tls(&self, ready: &Ready, fresh: bool) -> Result<Arc<rustls::ClientConfig>, String> {
        let mut held = ready.identity.lock().await;
        if let Some((config, at)) = held.as_ref()
            && !fresh
            && at.elapsed() < IDENTITY_REFRESH
        {
            return Ok(Arc::clone(config));
        }
        let identity = ready.conn.router_identity().await?;
        let config = Arc::new(super::router::tls_config(
            &ready.conn.ca().await?,
            Some(&identity),
        )?);
        *held = Some((Arc::clone(&config), Instant::now()));
        Ok(config)
    }
}

/// PRD #2662 M5a: an allow, or a restart under a new role network, rewrites
/// the actor's egress policy; Substrate applies it to the running actor. The
/// candidate is checked before the control API is reached, and the deck and
/// role networks kept here change only once the write succeeded (audit
/// A10-3). A write needs the actor the start made (review R14-1).
impl SubstrateTransport {
    /// The plan `change` makes from what is in force.
    fn candidate(&self, change: &crate::agent_link::remote_pty::PolicyChange) -> Plan {
        let mut settings = self.plan.settings.clone();
        settings.network = change.deck.clone().unwrap_or_else(|| {
            self.network
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        });
        let role_network = change
            .role
            .clone()
            .unwrap_or_else(|| self.role.lock().unwrap_or_else(|e| e.into_inner()).clone());
        let access = self.access_of(change);
        access.place_in(&mut settings);
        Plan {
            settings,
            role_network,
            credentials: access.credentials,
            ..self.plan.clone()
        }
    }

    /// What the agent signs in with once `change` is written.
    fn access_of(
        &self,
        change: &crate::agent_link::remote_pty::PolicyChange,
    ) -> super::credentials::Access {
        change.access.clone().unwrap_or_else(|| {
            self.access
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }
}

impl crate::agent_link::remote_pty::NetworkPolicy for SubstrateTransport {
    fn check(&self, change: &crate::agent_link::remote_pty::PolicyChange) -> Result<(), String> {
        self.candidate(change)
            .egress(&self.atespace, &change.agent)
            .map(|_| ())
    }

    fn apply(
        &self,
        change: crate::agent_link::remote_pty::PolicyChange,
    ) -> BoxFuture<'_, Result<Vec<String>, crate::agent_link::remote_pty::WriteError>> {
        use crate::agent_link::remote_pty::WriteError;
        use crate::substrate::control::PolicyWriteError;
        Box::pin(async move {
            let plan = self.candidate(&change);
            let policy = plan.egress(&self.atespace, &change.agent)?;
            let ready = self
                .made()
                .map_err(|why| format!("the agent's network was not updated: {why}"))?;
            let mut control = ready.conn.control().await?;
            control
                .update_actor_egress_policy(&ready.conn.resolved.atespace, &self.actor, policy)
                .await
                .map_err(|e| match e {
                    PolicyWriteError::Refused(why) => {
                        WriteError::Refused(format!("the agent's network was not updated: {why}"))
                    }
                    PolicyWriteError::Unconfirmed(why) => WriteError::Unconfirmed(format!(
                        "the cluster did not confirm the change to the agent's network: {why}"
                    )),
                })?;
            *self.access.lock().unwrap_or_else(|e| e.into_inner()) = self.access_of(&change);
            *self.network.lock().unwrap_or_else(|e| e.into_inner()) = plan.settings.network.clone();
            *self.role.lock().unwrap_or_else(|e| e.into_inner()) = plan.role_network.clone();
            Ok(plan.allow_list(&change.agent))
        })
    }

    fn deck_in_force(&self) -> Option<crate::substrate::settings::NetworkSettings> {
        Some(
            self.network
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    fn access_in_force(&self) -> Option<super::credentials::Access> {
        Some(
            self.access
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }
}

/// PRD #2662 M4: an agent in Substrate sleeps as its suspended actor. The
/// suspend is synchronous ([`Control::suspend_actor`]); a resume waits up to
/// [`WAKE_LIMIT`] for the actor to run, and one the cluster has no room for
/// fails with "the cluster has no room for the agent".
impl crate::agent_link::transport::Sleeper for SubstrateTransport {
    fn suspend(
        &self,
        _hint: crate::agent_link::transport::SuspendHint,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ready = self.made()?;
            let mut control = ready.conn.control().await?;
            control
                .suspend_actor(&ready.conn.resolved.atespace, &self.actor)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Qodo finding 9: the actor's state decides, once a suspend erred. One
    /// that is suspended or still suspending is asleep, and a resume (which
    /// leaves a running actor as it is) wakes it; any other state read is
    /// awake, and the link dials it. A state that cannot be read in time is
    /// unknown (audit A7-1): the link does not dial it, and asks again.
    ///
    /// Qodo 4885862233: the token file is waited on for at most
    /// [`TOKEN_READ_LIMIT`], inside the question's own [`CALL_TIMEOUT`]. A
    /// question held on a stalled mount for the whole call's limit would hold
    /// a wake asked meanwhile for as long as the link waits on the first
    /// question; given up at the token read's limit, the state is unknown
    /// sooner, and a wake asked after that is not held behind the question
    /// (its resume has the same capped token wait, then the link's
    /// fallbacks).
    ///
    /// [`CALL_TIMEOUT`]: super::control::CALL_TIMEOUT
    fn asleep_after_failed_suspend(
        &self,
    ) -> BoxFuture<'_, crate::agent_link::transport::AfterFailedSuspend> {
        use crate::agent_link::transport::AfterFailedSuspend;
        Box::pin(async move {
            let read = async {
                let ready = self.made()?;
                let mut control = ready.conn.control().await?;
                control
                    .actor_state(&ready.conn.resolved.atespace, &self.actor)
                    .await
                    .map_err(|e| e.to_string())
            };
            match tokio::time::timeout(super::control::CALL_TIMEOUT, read).await {
                Ok(Ok((state, _)))
                    if state == api::ActorState::Suspended as i32
                        || state == api::ActorState::Suspending as i32 =>
                {
                    AfterFailedSuspend::Asleep
                }
                Ok(Ok(_)) => AfterFailedSuspend::Awake,
                Ok(Err(why)) => {
                    tracing::debug!(why, actor = %self.actor, "substrate: the actor's state after a failed suspend could not be read");
                    AfterFailedSuspend::Unknown
                }
                Err(_) => {
                    tracing::debug!(actor = %self.actor, "substrate: the actor's state after a failed suspend was not read in time");
                    AfterFailedSuspend::Unknown
                }
            }
        })
    }

    fn resume(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ready = self.made()?;
            let atespace = ready.conn.resolved.atespace.clone();
            let mut control = ready.conn.control().await?;
            control
                .resume_actor(&atespace, &self.actor)
                .await
                .map_err(|e| e.to_string())?;
            wait_running(&mut control, &atespace, &self.actor, WAKE_LIMIT, "wake").await
        })
    }
}

impl LinkTransport for SubstrateTransport {
    fn prepare(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.ready().await.map(|_| ()) })
    }

    /// A router identity that is not about to expire — a fresh one after the
    /// router refused the last — requested within [`IDENTITY_TIMEOUT`] (and
    /// its request deleted), outside the dial's own limit.
    fn before_dial(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let ready = self.made()?;
            // Cleared only once a fresh identity is in hand: an attempt cut
            // short meanwhile leaves the next one asking for a fresh one too.
            let fresh = self.fresh_identity.load(Ordering::SeqCst);
            self.tls(&ready, fresh).await?;
            if fresh {
                self.fresh_identity.store(false, Ordering::SeqCst);
            }
            Ok(())
        })
    }

    fn dial(&self) -> BoxFuture<'_, io::Result<Box<dyn LinkIo>>> {
        Box::pin(async move {
            let ready = self.made().map_err(io::Error::other)?;
            let router = ready
                .conn
                .resolved
                .router
                .clone()
                .ok_or_else(|| io::Error::other("router is not set"))?;
            let atespace = ready.conn.resolved.atespace.clone();
            // The identity `before_dial` got; never requested here, inside the
            // dial's short limit.
            let config = ready
                .identity
                .lock()
                .await
                .as_ref()
                .map(|(config, _)| Arc::clone(config))
                .ok_or_else(|| io::Error::other("no router identity yet"))?;
            match super::router::connect_actor(
                &router,
                &cluster::router_server_name(),
                config,
                &atespace,
                &self.actor,
                HOST_PORT,
            )
            .await
            {
                Ok(stream) => Ok(Box::new(stream) as Box<dyn LinkIo>),
                Err(e) => {
                    // The next attempt's `before_dial` asks for a fresh one.
                    if super::router::refused_identity(&e) {
                        self.fresh_identity.store(true, Ordering::SeqCst);
                    }
                    Err(e)
                }
            }
        })
    }

    fn describe(&self) -> String {
        format!("substrate:{}/{}", self.atespace, self.actor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: The control API token's file sits on a mount that stalls, so its read never returns while each caller gives up after its deadline, as the link's repeated state questions after a failed suspend do. Only one read is started however many callers give up, the next caller after the mount recovers takes that read's answer, and a later caller starts a fresh read (audit A8-1).
    #[tokio::test]
    async fn a_stalled_token_read_is_kept_and_reused_not_started_again() {
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (unstall, stalled) = std::sync::mpsc::channel::<()>();
        let stalled = Arc::new(std::sync::Mutex::new(stalled));
        let read = TokenRead::reading_with("/token".into(), {
            let started = Arc::clone(&started);
            Arc::new(move |_: &std::path::Path| {
                let n = started.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if n == 1 {
                    let _ = stalled
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(30));
                }
                Ok(format!("token-{n}").into_bytes())
            })
        });

        for _ in 0..3 {
            assert!(
                tokio::time::timeout(Duration::from_millis(100), read.read())
                    .await
                    .is_err(),
                "the stalled read answered"
            );
        }
        assert_eq!(
            started.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a read was started while one was still stalled"
        );

        unstall.send(()).unwrap();
        assert_eq!(
            read.read().await.unwrap(),
            b"token-1",
            "the kept read's answer"
        );
        assert_eq!(read.read().await.unwrap(), b"token-2", "a fresh read");
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// Scenario: The control API token's file sits on a mount that stalls. Each read gives up by itself at its limit, with no deadline of its caller's, and says the file was not read in time; the stalled read is still the only one started, and its answer is taken once the mount recovers (review R10-1, audit A8-1).
    #[tokio::test]
    async fn a_stalled_token_read_gives_up_at_its_own_limit_and_is_kept() {
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (unstall, stalled) = std::sync::mpsc::channel::<()>();
        let stalled = Arc::new(std::sync::Mutex::new(stalled));
        let read = TokenRead::reading_with("/token".into(), {
            let started = Arc::clone(&started);
            Arc::new(move |_: &std::path::Path| {
                let n = started.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if n == 1 {
                    let _ = stalled
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(30));
                }
                Ok(format!("token-{n}").into_bytes())
            })
        })
        .limited_to(Duration::from_millis(100));

        for _ in 0..3 {
            let why = tokio::time::timeout(Duration::from_secs(5), read.read())
                .await
                .expect("the read waited past its own limit")
                .expect_err("the stalled read answered");
            assert!(why.contains("in time"), "{why}");
        }
        assert_eq!(
            started.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a read was started while one was still stalled"
        );

        unstall.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let kept = loop {
            match read.read().await {
                Ok(bytes) => break bytes,
                Err(_) => assert!(Instant::now() < deadline, "the kept read never answered"),
            }
        };
        assert_eq!(kept, b"token-1", "the kept read's answer");
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A transport whose connection is made, with a control API token file
    /// whose read stalls until the returned sender sends or is dropped, and
    /// gives up after `limit`.
    async fn transport_with_stalled_token(
        limit: Duration,
    ) -> (SubstrateTransport, std::sync::mpsc::Sender<()>) {
        let (unstall, stalled) = std::sync::mpsc::channel::<()>();
        let stalled = std::sync::Mutex::new(stalled);
        let token = TokenRead::reading_with(
            "/token".into(),
            Arc::new(move |_: &std::path::Path| {
                let _ = stalled
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(30));
                Ok(b"token".to_vec())
            }),
        )
        .limited_to(limit);
        (transport_reading(token, "127.0.0.1:1").await, unstall)
    }

    /// A token file whose read says it started (on `entered`) from inside
    /// the read, then is held until `release` sends or is dropped, and gives
    /// up after `limit`: the test decides when the file answers, and knows
    /// the read is under way, without a timer of its own.
    struct HeldToken {
        token: TokenRead,
        entered: std::sync::mpsc::Receiver<()>,
        release: std::sync::mpsc::Sender<()>,
    }

    fn held_token(limit: Duration) -> HeldToken {
        let (entered_tx, entered) = std::sync::mpsc::channel::<()>();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let entered_tx = std::sync::Mutex::new(entered_tx);
        let held = std::sync::Mutex::new(held);
        let token = TokenRead::reading_with(
            "/token".into(),
            Arc::new(move |_: &std::path::Path| {
                let _ = entered_tx.lock().unwrap().send(());
                let _ = held.lock().unwrap().recv();
                Ok(b"token".to_vec())
            }),
        )
        .limited_to(limit);
        HeldToken {
            token,
            entered,
            release,
        }
    }

    /// A transport whose connection is made, reading the control API token
    /// with `token` and reaching the control API at `control_api`; the
    /// connection is also the one the pane's cleanup holds, and the actor
    /// counts as asked for.
    async fn transport_reading(token: TokenRead, control_api: &str) -> SubstrateTransport {
        let kube = KubeClient::connect(&kube::KubeconfigContext {
            context: "c".into(),
            server: "https://127.0.0.1:1".into(),
            ca_pem: None,
            credential: kube::Credential::None,
        })
        .await
        .unwrap();
        let conn = Arc::new(Connection {
            resolved: Resolved {
                control_api: Some(control_api.into()),
                router: None,
                kubeconfig: None,
                context: None,
                token_file: Some("/token".into()),
                atespace: "deck".into(),
                image: Some(IMAGE.into()),
                cpu_millicores: 1000,
                memory_bytes: 1 << 30,
                disk_bytes: 1 << 30,
            },
            access: Access::Kubeconfig {
                kube,
                ca: Vec::new(),
            },
            token_file: Some(token),
        });
        let transport = SubstrateTransport::new(Plan {
            settings: SubstrateSettings {
                image: Some(IMAGE.into()),
                ..SubstrateSettings::default()
            },
            deck_id: "deck".into(),
            env: CheckEnv {
                home: None,
                kubeconfig_env: None,
                cluster: None,
            },
            pane: "1".into(),
            credentials: Vec::new(),
            role_network: Vec::new(),
        })
        .unwrap();
        *transport.conn.lock().unwrap() = Some(Arc::clone(&conn));
        transport.attempted.store(true, Ordering::SeqCst);
        let ready = Arc::new(Ready {
            conn,
            identity: tokio::sync::Mutex::new(None),
        });
        assert!(transport.ready.set(Ok(ready)).is_ok());
        transport
    }

    /// A control API endpoint that records whether anything connected to
    /// it, accepting until a connection comes, its deadline passes or it is
    /// dropped; dropping it (a failing test included) stops and joins it.
    struct Endpoint {
        address: String,
        stop: Arc<AtomicBool>,
        accepting: Option<std::thread::JoinHandle<bool>>,
    }

    impl Endpoint {
        fn start(deadline: Duration) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let stop = Arc::new(AtomicBool::new(false));
            let accepting = std::thread::spawn({
                let stop = Arc::clone(&stop);
                move || {
                    let until = Instant::now() + deadline;
                    while Instant::now() < until && !stop.load(Ordering::SeqCst) {
                        match listener.accept() {
                            // Dropping the connection fails the caller's TLS
                            // handshake, which ends its call.
                            Ok((conn, _)) => {
                                drop(conn);
                                return true;
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(5)),
                        }
                    }
                    false
                }
            });
            Self {
                address,
                stop,
                accepting: Some(accepting),
            }
        }

        /// Whether anything connected, waiting for the endpoint's deadline.
        fn reached(mut self) -> bool {
            self.accepting
                .take()
                .map(|accepting| accepting.join().unwrap_or(false))
                .unwrap_or(false)
        }
    }

    impl Drop for Endpoint {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(accepting) = self.accepting.take() {
                let _ = accepting.join();
            }
        }
    }

    /// Scenario: A pane whose agent runs in Substrate is closed while the control API token's file is slow. The token read is held by the test, which knows it started; a capped token wait on the same file gives up at its limit while the read is held, the deletion, well past that limit, is still waiting, and once the file answers the deletion goes on to reach the control API, instead of giving up at the token read's limit and leaving the actor allocated (Qodo 4885169770, 4885862242).
    #[tokio::test(start_paused = true)]
    async fn a_pane_closed_while_the_token_file_is_slow_still_reaches_the_control_api() {
        let endpoint = Endpoint::start(Duration::from_secs(30));
        let limit = Duration::from_millis(200);
        let HeldToken {
            token,
            entered,
            release,
        } = held_token(limit);
        let transport = transport_reading(token, &endpoint.address).await;
        let conn = transport.conn.lock().unwrap().clone().unwrap();
        let delete = delete_actor(Some(Arc::clone(&conn)), &transport.plan, &transport.actor);
        tokio::pin!(delete);

        // The deletion starts the token read, which says so from inside it.
        assert!(futures_util::poll!(&mut delete).is_pending());
        entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the deletion never started the token read");

        // A capped wait on the same file gives up at its limit, the read
        // still held. The clock moves only when the test moves it: a paused
        // clock does not advance by itself while a blocking read runs.
        let capped = conn.control();
        tokio::pin!(capped);
        assert!(futures_util::poll!(&mut capped).is_pending());
        tokio::time::advance(limit).await;
        let why = match futures_util::poll!(&mut capped) {
            std::task::Poll::Ready(Err(why)) => why,
            std::task::Poll::Ready(Ok(_)) => panic!("the held token read answered"),
            std::task::Poll::Pending => panic!("the capped wait outlived its limit"),
        };
        assert!(why.contains("in time"), "{why}");

        // Well past the token read's limit, the deletion still waits.
        tokio::time::advance(limit * 10).await;
        assert!(
            futures_util::poll!(&mut delete).is_pending(),
            "the deletion gave up on the slow token file at the token read's limit"
        );

        // Once the file answers, the deletion reaches the control API.
        tokio::time::resume();
        release.send(()).expect("release the token read");
        let ended = tokio::time::timeout(Duration::from_secs(20), delete)
            .await
            .is_ok();
        let reached = endpoint.reached();
        assert!(
            ended,
            "the deletion did not end once the token file answered"
        );
        assert!(reached, "the deletion never reached the control API");
    }

    /// Scenario: A pane whose agent runs in Substrate is closed while the control API token's file sits on a mount that never answers. The cleanup's token read starts and stays held, and the cleanup returns once its deadline passes, instead of waiting on that unfinished read for as long as the mount stalls (Qodo 4885862221).
    #[test]
    fn a_pane_closed_while_the_token_file_never_answers_ends_at_its_deadline() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let HeldToken {
            token,
            entered,
            release,
        } = held_token(TOKEN_READ_LIMIT);
        let mut transport = runtime.block_on(transport_reading(token, "127.0.0.1:1"));
        let limit = Duration::from_millis(300);
        transport.delete_limit = limit;
        let cleanup = transport.cleanup();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            cleanup();
            let _ = done.send(());
        });
        entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the cleanup never started the token read");
        let started = Instant::now();
        let ended = finished.recv_timeout(limit + Duration::from_secs(3));
        // Held until here: a cleanup that waits on the read ends only now.
        drop(release);
        assert!(
            ended.is_ok(),
            "the cleanup waited on the held token read past its deadline ({:?})",
            started.elapsed()
        );
        drop(runtime);
    }

    /// Scenario: An agent in Substrate is woken while the control API token's file sits on a stalled mount. The resume fails within the token read's limit, saying the token file was not read in time, instead of hanging before the wake's own limit, so the link's fallbacks (an attach through the router, a retried wake) can run (review R10-1).
    #[tokio::test]
    async fn a_resume_with_a_stalled_token_file_fails_instead_of_hanging() {
        use crate::agent_link::transport::Sleeper;
        let (transport, _unstall) = transport_with_stalled_token(Duration::from_millis(200)).await;
        let why = tokio::time::timeout(Duration::from_secs(10), transport.resume())
            .await
            .expect("the resume hung on the token file")
            .expect_err("the resume succeeded");
        assert!(why.contains("token file"), "{why}");
    }

    /// Scenario: An idle agent in Substrate is put to sleep while the control API token's file sits on a stalled mount. The suspend fails within the token read's limit, saying the token file was not read in time, instead of leaving the agent suspending for good (review R10-1).
    #[tokio::test]
    async fn a_suspend_with_a_stalled_token_file_fails_instead_of_hanging() {
        use crate::agent_link::transport::{Sleeper, SuspendHint};
        let (transport, _unstall) = transport_with_stalled_token(Duration::from_millis(200)).await;
        let why = tokio::time::timeout(
            Duration::from_secs(10),
            transport.suspend(SuspendHint::default()),
        )
        .await
        .expect("the suspend hung on the token file")
        .expect_err("the suspend succeeded");
        assert!(why.contains("token file"), "{why}");
    }

    /// Scenario: An idle agent in Substrate failed to suspend, and whether it is asleep is asked while the control API token's file sits on a stalled mount. The question gives up on the file at the token read's limit and answers that the state is unknown, instead of spending the control call's whole limit on the file, so a wake asked after that limit is not held behind the question (Qodo 4885862233).
    #[tokio::test]
    async fn the_state_question_after_a_failed_suspend_gives_up_on_a_stalled_token_file_at_its_limit()
     {
        use crate::agent_link::transport::{AfterFailedSuspend, Sleeper};
        let limit = Duration::from_millis(200);
        let (transport, _unstall) = transport_with_stalled_token(limit).await;
        let asked = Instant::now();
        let after = transport.asleep_after_failed_suspend().await;
        let took = asked.elapsed();
        assert_eq!(after, AfterFailedSuspend::Unknown);
        // Far under the control call's limit (15 s), with room for a loaded
        // runner above the token read's 200 ms.
        assert!(
            took < Duration::from_secs(5),
            "the question waited {took:?} on the stalled token file, past the token read's limit of {limit:?} (the control call's limit is {:?})",
            super::super::control::CALL_TIMEOUT
        );
    }

    /// States read by a closure that returns each read's future.
    struct Scripted<F>(F);

    impl<F> ActorStates for Scripted<F>
    where
        F: FnMut() -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(i32, Option<String>), String>> + Send>,
            > + Send,
    {
        fn state(
            &mut self,
        ) -> impl std::future::Future<Output = Result<(i32, Option<String>), String>> + Send
        {
            (self.0)()
        }
    }

    /// Scenario: A woken actor's state is read while the wake has a minute to finish. A read that starts in time but answers Running only after the minute is up is a timeout, not a wake; a crash read in time still carries its reason, and Running read in time is a wake (Qodo finding 10).
    #[tokio::test(start_paused = true)]
    async fn a_state_answered_after_the_wake_limit_is_a_timeout() {
        let running = api::ActorState::Running as i32;
        let resuming = api::ActorState::Resuming as i32;
        let crashed = api::ActorState::Crashed as i32;
        let started = tokio::time::Instant::now();
        // Resuming until 59 s in; the read started then answers Running 5 s
        // later, past the limit.
        let late = poll_running(
            Scripted(move || {
                Box::pin(async move {
                    if started.elapsed() < Duration::from_secs(59) {
                        Ok((resuming, None))
                    } else {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Ok((running, None))
                    }
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
            }),
            WAKE_LIMIT,
            "wake",
        )
        .await;
        assert_eq!(
            late,
            Err("the agent's actor did not wake within 60s".to_string())
        );
        assert!(
            started.elapsed() <= WAKE_LIMIT,
            "it gave up at the limit, not after the read: {:?}",
            started.elapsed()
        );

        let crash = poll_running(
            Scripted(move || {
                Box::pin(async move { Ok((crashed, Some("out of memory".to_string()))) })
                    as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
            }),
            WAKE_LIMIT,
            "wake",
        )
        .await;
        assert_eq!(
            crash,
            Err("the agent's actor crashed while waking: out of memory".to_string())
        );

        let at = tokio::time::Instant::now();
        let in_time = poll_running(
            Scripted(move || {
                Box::pin(async move {
                    if at.elapsed() < Duration::from_secs(3) {
                        Ok((resuming, None))
                    } else {
                        Ok((running, None))
                    }
                }) as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
            }),
            WAKE_LIMIT,
            "wake",
        )
        .await;
        assert_eq!(in_time, Ok(()));
    }

    const IMAGE: &str = "localhost:5001/dot-agent-deck-agent@sha256:3f9a1c2b7e10aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// A start that failed before its actor was asked for leaves nothing to
    /// delete: the cleanup returns at once, without opening a connection to
    /// a cluster (here one that accepts and never answers, which a delete
    /// would wait on for its whole limit).
    #[test]
    fn the_cleanup_does_nothing_when_no_actor_was_asked_for() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = crate::test_temp::tempdir().unwrap();
        let kubeconfig = dir.path().join("kubeconfig");
        std::fs::write(
            &kubeconfig,
            format!(
                "apiVersion: v1\nkind: Config\ncurrent-context: c\nclusters:\n- name: c\n  cluster:\n    server: https://{}\n    insecure-skip-tls-verify: true\ncontexts:\n- name: c\n  context:\n    cluster: c\n    user: u\nusers:\n- name: u\n  user:\n    token: t\n",
                silent.local_addr().unwrap()
            ),
        )
        .unwrap();
        let transport = SubstrateTransport::new(Plan {
            settings: SubstrateSettings {
                kubeconfig: Some(kubeconfig.display().to_string()),
                image: Some(IMAGE.into()),
                ..SubstrateSettings::default()
            },
            deck_id: "deck".into(),
            env: CheckEnv {
                home: Some(dir.path().to_path_buf()),
                kubeconfig_env: None,
                cluster: None,
            },
            pane: "1".into(),
            credentials: Vec::new(),
            role_network: Vec::new(),
        })
        .unwrap();
        let started = Instant::now();
        (transport.cleanup())();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        drop(silent);
    }

    #[test]
    fn a_template_is_named_by_its_image_size_and_spec() {
        let name = template_name(IMAGE, 2000, 4 << 30);
        assert!(name.starts_with("dad-3f9a1c2b7e10-c2000-m4096-s"), "{name}");
        assert_eq!(name.len(), "dad-3f9a1c2b7e10-c2000-m4096-s".len() + 6);
        assert!(name.len() <= 63);
        assert_eq!(name, template_name(IMAGE, 2000, 4 << 30), "stable");
        assert_ne!(name, template_name(IMAGE, 1000, 4 << 30));
        assert_eq!(image_digest("busybox:latest"), None);
    }

    /// An actor's name is a DNS label that starts with its deck's ownership
    /// prefix and ends in the claim its host checks the first attach
    /// against; each start gets its own.
    #[test]
    fn an_actor_name_carries_its_deck_and_its_claim() {
        let key = crate::agent_link::random_hex(32).unwrap();
        let claim = crate::agent_link::claim_commitment(&key);
        let name = actor_name("abcd2345", "Pane_12/x", &claim);
        assert_eq!(name, format!("dabcd2345-ppane12x-{claim}"));
        assert!(name.len() <= 63);
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
        assert_eq!(crate::agent_link::claim_in(&name), Some(claim.as_str()));
        assert!(owned_by(&name, "abcd2345"));
        assert!(!owned_by(&name, "zzzz2345"));
        assert!(!owned_by("dabcd2345-p1-0123", "abcd2345"));
        let long = actor_name("abcd2345", &"x".repeat(200), &claim);
        assert!(long.len() <= 63, "{long}");
        assert_eq!(crate::agent_link::claim_in(&long), Some(claim.as_str()));
        let transport = |pane: &str| {
            SubstrateTransport::new(Plan {
                settings: SubstrateSettings::default(),
                deck_id: "abcd2345".into(),
                env: CheckEnv {
                    home: None,
                    kubeconfig_env: None,
                    cluster: None,
                },
                pane: pane.into(),
                credentials: Vec::new(),
                role_network: Vec::new(),
            })
            .unwrap()
        };
        let (a, b) = (transport("1"), transport("1"));
        assert_ne!(a.actor(), b.actor(), "each start gets its own");
        assert!(crate::agent_link::claim_matches(
            crate::agent_link::claim_in(a.actor()).unwrap(),
            a.session_key()
        ));
        assert!(!format!("{a:?}").contains(a.session_key()), "never printed");
    }

    #[test]
    fn the_template_runs_the_host_as_root_with_the_agent_on_its_own_uid() {
        let t = template("space", "t", IMAGE, 1000, 2 << 30);
        let c = &t.containers[0];
        assert_eq!(
            c.command[..2],
            ["/usr/local/bin/dot-agent-deck", "agent-host"]
        );
        assert!(c.command.windows(2).any(|w| w == ["--agent-uid", "1000"]));
        assert!(
            c.command
                .windows(2)
                .any(|w| w == ["--claim-file", ACTOR_NAME_FILE])
        );
        // The name the claim file holds is projected into the actor.
        let info = t
            .volumes
            .iter()
            .find(|v| v.name == "actor-info")
            .and_then(|v| v.system_info.as_ref())
            .expect("the actor-info volume");
        let items = &info.data_sources[0].actor_metadata.as_ref().unwrap().items;
        assert_eq!(items[0].field, api::ActorMetadataField::Name as i32);
        assert_eq!(
            format!("{ACTOR_INFO_DIR}/{}", items[0].path),
            ACTOR_NAME_FILE
        );
        assert!(
            c.volume_mounts
                .iter()
                .any(|m| m.name == "actor-info" && m.mount_path == ACTOR_INFO_DIR)
        );
        let caps = c
            .security_context
            .as_ref()
            .unwrap()
            .capabilities
            .as_ref()
            .unwrap();
        assert_eq!(
            caps.add,
            ["CHOWN", "DAC_OVERRIDE", "FOWNER", "SETUID", "SETGID"]
        );
        assert_eq!(
            c.wakeup_probe
                .as_ref()
                .unwrap()
                .http_get
                .as_ref()
                .unwrap()
                .port,
            80
        );
        assert!(t.worker_selector.is_none());
        assert_eq!(t.resources.unwrap().limits.unwrap().memory_bytes, 2 << 30);
    }

    #[test]
    fn the_key_secret_becomes_a_credential_uri() {
        assert_eq!(
            credential_uri("dad-secrets/anthropic/api-key").as_deref(),
            Some("ate-secret://k8s.io/default/dad-secrets/anthropic/api-key")
        );
        assert_eq!(credential_uri("only/two"), None);
        assert_eq!(credential_uri("a/b/c?x"), None);
    }

    /// The deck's network for a policy at Substrate's rule limit: no curated
    /// registries, and 255 hosts beside the default git host.
    fn full_network() -> super::super::settings::NetworkSettings {
        super::super::settings::NetworkSettings {
            allow: Some(
                (0..255)
                    .map(|i| format!("h{i}.example.com"))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            defaults: Some("off".into()),
        }
    }

    /// Scenario: an agent's policy already holds Substrate's 256 rules, and a person allows one more host for it, or the deck (PRD #2662 M5a, audit A10-3). The write is refused naming the count before the control API is reached, the transport keeps the deck network and the role network it had, and a check of the same change answers the same refusal; a role network that fits is accepted by the check.
    #[spec::spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_write_past_the_rule_limit_is_refused_before_anything_changes() {
        use crate::agent_link::remote_pty::{NetworkPolicy, PolicyChange};
        let transport = SubstrateTransport::new(Plan {
            settings: SubstrateSettings {
                image: Some(IMAGE.into()),
                network: full_network(),
                ..SubstrateSettings::default()
            },
            deck_id: "deck".into(),
            env: CheckEnv {
                home: None,
                kubeconfig_env: None,
                cluster: None,
            },
            pane: "1".into(),
            credentials: Vec::new(),
            role_network: Vec::new(),
        })
        .unwrap();
        let one_more = PolicyChange {
            agent: vec!["pypi.org".into()],
            deck: None,
            role: None,
            access: None,
        };
        let why = transport.check(&one_more).unwrap_err();
        assert!(why.contains("257"), "{why}");
        let why = transport.apply(one_more).await.unwrap_err().to_string();
        assert!(why.contains("257 hosts"), "{why}");
        let mut deck = full_network();
        deck.allow = Some(format!("{},pypi.org", deck.allow.unwrap()));
        let why = transport
            .apply(PolicyChange {
                agent: Vec::new(),
                deck: Some(deck),
                role: Some(vec!["docs.example.com".into()]),
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(why.contains("258 hosts"), "{why}");
        assert_eq!(*transport.network.lock().unwrap(), full_network());
        assert!(transport.role.lock().unwrap().is_empty());
        assert!(
            transport
                .check(&PolicyChange {
                    agent: Vec::new(),
                    deck: None,
                    role: Some(Vec::new()),
                    access: None,
                })
                .is_ok(),
            "the policy as it stands fits"
        );
    }

    /// Scenario: a policy write reaches an agent whose start has not made its actor yet (PRD #2662 M5a, review R14-1, audit A13-1). The write is refused saying the actor is not made yet, and nothing was started for it: no connection, no actor asked for, and the start's own attempt is still to come.
    #[spec::spec("substrate/net/010")]
    #[tokio::test]
    async fn net_010_a_policy_write_never_makes_the_actor() {
        use crate::agent_link::remote_pty::{NetworkPolicy, PolicyChange};
        let transport = SubstrateTransport::new(Plan {
            settings: SubstrateSettings {
                image: Some(IMAGE.into()),
                ..SubstrateSettings::default()
            },
            deck_id: "deck".into(),
            env: CheckEnv {
                home: None,
                kubeconfig_env: None,
                cluster: None,
            },
            pane: "1".into(),
            credentials: Vec::new(),
            role_network: Vec::new(),
        })
        .unwrap();
        let why = transport
            .apply(PolicyChange {
                agent: vec!["pypi.org".into()],
                deck: None,
                role: None,
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(why.contains("not made yet"), "{why}");
        assert!(
            transport.ready.get().is_none(),
            "the start's attempt is still to come"
        );
        assert!(
            transport.conn.lock().unwrap().is_none(),
            "nothing was connected"
        );
        assert!(
            !transport.attempted.load(Ordering::SeqCst),
            "no actor was asked for"
        );
    }

    /// Scenario: a person allows a host while Substrate's control API refuses the connection (PRD #2662 M5a, audit A10-3). The write answers why the agent's network was not updated, and the transport keeps the deck network and role network it had, so the next write is built from what is actually in force.
    #[spec::spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_refused_control_api_update_keeps_the_grants_in_force() {
        use crate::agent_link::remote_pty::{NetworkPolicy, PolicyChange};
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap().to_string();
        drop(closed);
        let token = TokenRead::reading_with(
            "/token".into(),
            Arc::new(|_: &std::path::Path| Ok(b"token".to_vec())),
        );
        let transport = transport_reading(token, &address).await;
        let before = transport.network.lock().unwrap().clone();
        let why = transport
            .apply(PolicyChange {
                agent: vec!["pypi.org".into()],
                deck: Some(super::super::settings::NetworkSettings {
                    allow: Some("docs.example.com".into()),
                    defaults: None,
                }),
                role: Some(vec!["role.example.com".into()]),
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(!why.is_empty());
        assert_eq!(*transport.network.lock().unwrap(), before);
        assert!(transport.role.lock().unwrap().is_empty());
    }

    /// Scenario: an agent started as Claude Code restarts on its actor as Codex (Qodo 4896924938). The policy the deck writes for it sends OpenAI's key where Codex signs in and no longer sends Anthropic's anywhere, and a write that names no change of sign-in keeps that.
    #[spec::spec("substrate/creds/004")]
    #[test]
    fn creds_004_a_changed_agents_policy_swaps_the_injected_keys() {
        use super::super::credentials::Access;
        use crate::agent_link::remote_pty::PolicyChange;
        use crate::event::AgentType;
        let settings = SubstrateSettings {
            image: Some(IMAGE.into()),
            anthropic_key_secret: Some("s/anthropic/api-key".into()),
            openai_key_secret: Some("s/openai/api-key".into()),
            ..SubstrateSettings::default()
        };
        let claude = Access::of(Some(&AgentType::ClaudeCode), &settings);
        let transport = SubstrateTransport::new(Plan {
            credentials: claude.credentials.clone(),
            settings: settings.clone(),
            deck_id: "deck".into(),
            env: CheckEnv {
                home: None,
                kubeconfig_env: None,
                cluster: None,
            },
            pane: "1".into(),
            role_network: Vec::new(),
        })
        .unwrap();
        let rules = |change: &PolicyChange| {
            let policy = transport.candidate(change).egress("a", &[]).unwrap();
            format!("{:?}", policy.rules)
        };
        let before = rules(&PolicyChange::default());
        assert!(before.contains("s/anthropic/api-key") && !before.contains("s/openai/api-key"));
        let codex = Access::of(Some(&AgentType::Codex), &settings);
        let change = PolicyChange {
            access: Some(codex.clone()),
            ..PolicyChange::default()
        };
        let after = rules(&change);
        assert!(
            after.contains("s/openai/api-key") && !after.contains("s/anthropic/api-key"),
            "{after}"
        );
        *transport.access.lock().unwrap() = transport.access_of(&change);
        assert_eq!(rules(&PolicyChange::default()), after);
    }
}

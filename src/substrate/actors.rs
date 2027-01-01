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
//!   tunnel, with the deck's router identity and Substrate's CA, both read
//!   again for each dial, so a certificate the kubelet replaced is used by the
//!   next one.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::ateapi_v1 as api;
use super::cluster_deck::ClusterDeck;
use super::control::{Control, ControlError, NotResumed, TemplateStanding};
use super::credentials::Access;
use super::kube;
use super::router::{self, RouterIdentity};
use super::settings::{Resolved, SubstrateSettings};
use crate::agent_link::transport::{BoxFuture, LinkIo, LinkTransport};

/// The agent host's HTTP port in the actor: its link and its readiness.
pub const HOST_PORT: u16 = 80;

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

/// How long the actor has to reach `RUNNING` after it is resumed. Its first
/// use builds the template's golden snapshot, which took 16–25 s in the
/// spike; the bound leaves room for a slow pull.
pub const RUNNING_LIMIT: Duration = Duration::from_secs(300);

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

/// Whether `name` is one [`template_name`] writes.
pub fn is_template_name(name: &str) -> bool {
    let hex = |part: Option<&str>, prefix: &str, len: usize| {
        part.and_then(|p| p.strip_prefix(prefix))
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let number = |part: Option<&str>, prefix: &str| {
        part.and_then(|p| p.strip_prefix(prefix))
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut parts = name.split('-');
    parts.next() == Some("dad")
        && hex(parts.next(), "", 12)
        && number(parts.next(), "c")
        && number(parts.next(), "m")
        && hex(parts.next(), "s", 6)
        && parts.next().is_none()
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

/// What a Substrate start needs from the daemon, read before anything is
/// created.
#[derive(Debug, Clone)]
pub struct Plan {
    pub settings: SubstrateSettings,
    pub deck_id: String,
    /// The deck's installation: how it reaches the cluster.
    pub deck: Arc<ClusterDeck>,
    /// The pane's key (its `DOT_AGENT_DECK_PANE_ID`), for the actor's name.
    pub pane: String,
    /// The credentials the agent gets through the gateway (PRD #2662 M5a).
    pub credentials: Access,
}

impl Plan {
    /// This plan for a sandbox that reaches `host` alone, with the credential
    /// for it when there is one.
    pub(super) fn reaching_only(mut self, host: &str) -> Self {
        self.settings.network = super::settings::NetworkSettings {
            allow: Some(host.to_string()),
            defaults: Some("off".to_string()),
        };
        self.credentials.retain(|grant| grant.host == host);
        self
    }

    /// What the agent may reach: its credentials' hosts, the deck's
    /// list and `agent` (hosts a person allowed for it).
    pub fn egress_inputs<'a>(&'a self, agent: &'a [String]) -> super::egress::Inputs<'a> {
        super::egress::Inputs {
            settings: &self.settings,
            credentials: &self.credentials,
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

/// How the deck reaches Substrate, with the settings resolved. The files the
/// deck's pod mounts are read when they are used, so one the kubelet replaced
/// is the one used next.
pub struct Connection {
    pub resolved: Resolved,
    deck: Arc<ClusterDeck>,
    token_file: TokenRead,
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
    fn new(plan: &Plan) -> Self {
        Self::for_deck(&plan.deck, &plan.settings)
    }

    /// PRD #2662 M9e: the deck's connection with `settings`, outside any
    /// start: what a removal deletes the atespace's contents through.
    pub fn for_deck(deck: &Arc<ClusterDeck>, settings: &SubstrateSettings) -> Self {
        Self {
            resolved: super::settings::resolve(settings, deck.install()),
            token_file: TokenRead::new(deck.control_api_token_file()),
            deck: Arc::clone(deck),
        }
    }

    /// Substrate's CA.
    async fn ca(&self) -> Result<Vec<u8>, String> {
        let deck = Arc::clone(&self.deck);
        super::check::off_runtime(move || deck.substrate_ca())
            .await
            .unwrap_or_else(|stalled| Err(stalled.reason("Substrate's CA")))
    }

    /// A control API client, with the token read for this call.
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
        let bytes = match wait {
            TokenWait::Limited => self.token_file.read().await?,
            TokenWait::CallersDeadline => self.token_file.read_unbounded().await?,
        };
        let token = String::from_utf8_lossy(&bytes).trim().to_string();
        Control::connect(&self.resolved.control_api, &self.ca().await?, &token)
            .await
            .map_err(|e| e.to_string())
    }

    /// The deck's router identity.
    pub async fn router_identity(&self) -> Result<RouterIdentity, String> {
        let deck = Arc::clone(&self.deck);
        super::check::off_runtime(move || deck.router_identity())
            .await
            .unwrap_or_else(|stalled| Err(stalled.reason("the router identity")))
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
) -> Result<(), Refusal> {
    let r = &conn.resolved;
    let image = r.image.as_str();
    if image_digest(image).is_none() {
        return Err(format!(
            "the image {image} is not pinned by digest; {}",
            super::settings::IMAGE_DIGEST_HINT
        )
        .into());
    }
    let mut control = conn.control().await?;
    let name = template_name(image, r.cpu_millicores, r.memory_bytes);
    // PRD #2662: the hourly look deletes no template meanwhile.
    let using = super::tidy::use_template(&name).await;
    let there = template_is_there(ControlStates {
        control: &mut control,
        atespace: &r.atespace,
        actor: &name,
    });
    if !there.await? {
        tracing::info!(template = %name, atespace = %r.atespace, "substrate: creating the agent template");
        let spec = template(&r.atespace, &name, image, r.cpu_millicores, r.memory_bytes);
        // PRD #2662 M9e: a template is created through the removal's gate
        // too, and counts as left until Substrate answers.
        let creating = super::removal::begin_create(super::removal::Pending::template(&name))?;
        let (created, answered) = control.create_actor_template_answered(spec).await;
        if answered {
            creating.answered();
        }
        created.map_err(|e| format!("the agent template {name} could not be created: {e}"))?;
    }
    // PRD #2662 M9e: refused once the deck is being removed; a removal begun
    // after this point waits for the answer. A start cancelled during the
    // call drops the guard unanswered, and the create stays noted.
    let creating = super::removal::begin_create(super::removal::Pending::actor(actor))?;
    attempted.store(true, Ordering::SeqCst);
    let (created, answered) = control
        .create_actor_answered(&r.atespace, actor, &name)
        .await;
    if answered {
        creating.answered();
    }
    drop(using);
    created.map_err(|e| e.to_string())?;
    // PRD #2662 M5a: every actor gets a policy; one with none reaches
    // nothing at all.
    control
        .create_actor_egress_policy(&r.atespace, actor, plan.egress(&r.atespace, &[])?)
        .await
        .map_err(|e| format!("the agent's egress policy could not be created: {e}"))?;
    place(&mut control, &r.atespace, actor, RUNNING_LIMIT, Verb::Start).await
}

/// Why an actor was not made or did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    why: String,
    /// Substrate had no worker with room for it.
    no_room: bool,
}

impl From<String> for Refusal {
    fn from(why: String) -> Self {
        Self {
            why,
            no_room: false,
        }
    }
}

impl From<ControlError> for Refusal {
    fn from(error: ControlError) -> Self {
        Self {
            no_room: matches!(error, ControlError::NoRoom(_)),
            why: error.to_string(),
        }
    }
}

/// How long a start waits for the end of its template's deletion, which the
/// deck asked for and got no answer to.
const TEMPLATE_GOING: Duration = Duration::from_secs(20);

/// Where [`template_is_there`] asks how the template stands.
trait Standing {
    fn standing(
        &mut self,
    ) -> impl std::future::Future<Output = Result<TemplateStanding, ControlError>> + Send;
}

/// The template named `actor`.
impl Standing for ControlStates<'_> {
    async fn standing(&mut self) -> Result<TemplateStanding, ControlError> {
        self.control
            .actor_template_standing(self.atespace, self.actor)
            .await
    }
}

/// Whether the start's template is there, or has to be made. One whose
/// deletion began is waited for: a sandbox made from it could not start.
async fn template_is_there(mut template: impl Standing) -> Result<bool, String> {
    let until = tokio::time::Instant::now() + TEMPLATE_GOING;
    loop {
        match template.standing().await.map_err(|e| e.to_string())? {
            TemplateStanding::Missing => return Ok(false),
            TemplateStanding::There => return Ok(true),
            TemplateStanding::Going if tokio::time::Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            TemplateStanding::Going => {
                return Err(
                    "the cluster is still deleting the agent's template; start the agent \
                            again in a few minutes"
                        .to_string(),
                );
            }
        }
    }
}

/// How long after the deck deleted an actor Substrate may still count it on
/// its worker: a delete is answered before the worker is free again, and the
/// start that follows a repository's reading comes some 20 ms later (KinD
/// run of M9f).
const FREEING: Duration = Duration::from_secs(5);

/// When this process last deleted an actor.
static LAST_DELETED: Mutex<Option<tokio::time::Instant>> = Mutex::new(None);

/// What the deck runs an actor for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Start,
    Wake,
}

impl Verb {
    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Wake => "wake",
        }
    }

    fn doing(self) -> &'static str {
        match self {
            Self::Start => "starting",
            Self::Wake => "waking",
        }
    }
}

/// Give the actor `actor` a worker and wait until it runs, all within
/// `limit`: for a worker the deck's own last delete is about to free
/// ([`FREEING`]) too.
async fn place(
    control: &mut Control,
    atespace: &str,
    actor: &str,
    limit: Duration,
    verb: Verb,
) -> Result<(), Refusal> {
    let deleted = *LAST_DELETED.lock().unwrap_or_else(|e| e.into_inner());
    let actor = ControlStates {
        control,
        atespace,
        actor,
    };
    run_actor(actor, deleted.map(|at| at + FREEING), limit, verb).await
}

/// Where [`run_actor`] asks for a worker.
trait Placement {
    fn resume(&mut self) -> impl std::future::Future<Output = Result<(), NotResumed>> + Send;
}

impl Placement for ControlStates<'_> {
    async fn resume(&mut self) -> Result<(), NotResumed> {
        self.control.resume_actor(self.atespace, self.actor).await
    }
}

/// How often an actor's state is read while the deck waits for it, and how
/// long after a call that ran out of time the next one is made.
const ASK_AGAIN: Duration = Duration::from_millis(500);

/// Ask for a worker and wait until the actor runs, all within `limit`.
///
/// While there is no room it is asked again until `room_until`, and is told at
/// once after that. The node fetches the agent's image inside the call, which
/// can take longer than [`super::control::CALL_TIMEOUT`]: Substrate (v1.0.1)
/// then goes on fetching, keeps the actor's worker and takes the same call
/// again, for the same actor, so nothing is made twice.
///
/// `Aborted` is asked again from the first call on. Substrate answers it when
/// other work on the actor is under way, such as an earlier wake, and when a
/// worker was lost or filled up meanwhile, which pass; and for a crash, which
/// the actor's state tells.
async fn run_actor(
    mut actor: impl Placement + ActorStates + Send,
    room_until: Option<tokio::time::Instant>,
    limit: Duration,
    verb: Verb,
) -> Result<(), Refusal> {
    use tonic::Code;
    // The last answer, while that is `Aborted`.
    let mut aborted = None;
    let run = async {
        let mut ran_out = false;
        loop {
            let resumed = actor.resume().await;
            aborted = None;
            let Err(not) = resumed else {
                break;
            };
            if matches!(not.error, ControlError::NoRoom(_)) {
                if room_until.is_none_or(|until| tokio::time::Instant::now() >= until) {
                    return Err(not.error.into());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            // An actor that crashed since the last call is refused with
            // `FailedPrecondition`.
            let may_have_crashed = not.code == Code::FailedPrecondition;
            if super::control::substrate_answered(not.code) && !may_have_crashed {
                return Err(not.error.into());
            }
            // Why it crashed is in its state; the call says little of it.
            if let Ok((state, crash)) = actor.state().await {
                if state == api::ActorState::Running as i32 {
                    return Ok(());
                }
                if state == api::ActorState::Crashed as i32 {
                    return Err(crashed(verb, crash).into());
                }
            }
            match not.code {
                Code::Cancelled | Code::DeadlineExceeded => ran_out = true,
                Code::Aborted => aborted = Some(not.error),
                Code::Unavailable if ran_out => {}
                _ => return Err(not.error.into()),
            }
            // Its sandbox is being deleted with the deck.
            if super::removal::is_removing() {
                return Err(super::removal::BEING_REMOVED.to_string().into());
            }
            tokio::time::sleep(ASK_AGAIN).await;
        }
        poll_running(&mut actor, verb).await.map_err(Refusal::from)
    };
    let ended = tokio::time::timeout(limit, run).await;
    ended.unwrap_or_else(|_| {
        let why = too_long(verb, limit);
        Err(match aborted {
            Some(said) => format!("{why}: {said}").into(),
            None => why.into(),
        })
    })
}

/// Why an actor that crashed does not run.
fn crashed(verb: Verb, why: Option<String>) -> String {
    format!(
        "the agent's actor crashed while {}: {}",
        verb.doing(),
        why.unwrap_or_else(|| "no reason given".into())
    )
}

fn too_long(verb: Verb, limit: Duration) -> String {
    format!(
        "the agent's actor did not {} within {}s",
        verb.name(),
        limit.as_secs()
    )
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

/// Wait until the actor whose state `states` reads runs. [`run_actor`]'s
/// limit is around it (Qodo finding 10): a read still in flight when that
/// passes is abandoned, so a Running answered after it is not taken as a start
/// or a wake.
async fn poll_running(states: &mut impl ActorStates, verb: Verb) -> Result<(), String> {
    loop {
        match states.state().await {
            Ok((state, _)) if state == api::ActorState::Running as i32 => return Ok(()),
            Ok((state, crash)) if state == api::ActorState::Crashed as i32 => {
                return Err(crashed(verb, crash));
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(error = %e, "substrate: reading the actor's state"),
        }
        tokio::time::sleep(ASK_AGAIN).await;
    }
}

/// The delete a pane's cleanup ([`SubstrateTransport::cleanup`]) runs,
/// bounded by the cleanup's deadline rather than here.
///
/// Qodo 4885169770: the token file is waited on for as long as that deadline
/// allows ([`Connection::control_by_caller_deadline`]), not cut short at
/// [`TOKEN_READ_LIMIT`]: this is the actor's only deletion attempt.
async fn delete_actor(conn: &Connection, actor: &str) -> Result<(), String> {
    let mut control = conn.control_by_caller_deadline().await?;
    control
        .delete_actor(&conn.resolved.atespace, actor)
        .await
        .map_err(|e| e.to_string())
}

/// PRD #2662 M4: how long a woken actor has to run again.
pub const WAKE_LIMIT: Duration = Duration::from_secs(60);

/// The transport to an agent host in an actor: `prepare` creates the actor,
/// `dial` reaches it through the router.
pub struct SubstrateTransport {
    plan: Plan,
    conn: Arc<Connection>,
    actor: String,
    /// Whether the start made the actor, once it was asked to.
    made: tokio::sync::OnceCell<Result<(), Refusal>>,
    /// The router's TLS configuration for the next dial, with the deck's
    /// identity and Substrate's CA as `before_dial` read them. Used by that
    /// dial alone.
    next_dial: Mutex<Option<Arc<rustls::ClientConfig>>>,
    /// Whether the actor was asked for: until then there is nothing to
    /// delete, and the cleanup does not reach the cluster.
    attempted: Arc<AtomicBool>,
    /// The key the daemon attaches with; the actor's name commits to it.
    session_key: String,
    /// How long the cleanup's delete may take: [`DELETE_LIMIT`], shortened
    /// by the unit tests.
    delete_limit: Duration,
    /// PRD #2662 M5a: the deck's network settings the policy in force was
    /// written from: the start's, then each written change's.
    network: Mutex<super::settings::NetworkSettings>,
    /// What the agent signs in with under the policy in force (Qodo
    /// 4896924938): the start's, then a restart's.
    access: Mutex<Access>,
}

impl std::fmt::Debug for SubstrateTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubstrateTransport")
            .field("actor", &self.actor)
            .field("size", &self.plan.settings.size)
            .field("image", &self.conn.resolved.image)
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
        Ok(Self {
            conn: Arc::new(Connection::new(&plan)),
            actor,
            made: tokio::sync::OnceCell::new(),
            next_dial: Mutex::new(None),
            attempted: Arc::new(AtomicBool::new(false)),
            session_key,
            delete_limit: DELETE_LIMIT,
            network: Mutex::new(plan.settings.network.clone()),
            access: Mutex::new(plan.credentials.clone()),
            plan,
        })
    }

    /// PRD #2662 M9a: the transport to `actor`, which a daemon process
    /// before this one made for the session key `session_key`: nothing is
    /// made, and closing the agent deletes it.
    pub fn adopted(plan: Plan, session_key: String, actor: String) -> Self {
        Self {
            conn: Arc::new(Connection::new(&plan)),
            actor,
            made: tokio::sync::OnceCell::new_with(Some(Ok(()))),
            next_dial: Mutex::new(None),
            attempted: Arc::new(AtomicBool::new(true)),
            session_key,
            delete_limit: DELETE_LIMIT,
            network: Mutex::new(plan.settings.network.clone()),
            access: Mutex::new(plan.credentials.clone()),
            plan,
        }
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
        &self.conn.resolved.atespace
    }

    /// What deletes the actor once the pane's session ends: after the link
    /// stopped, it runs on the session's thread, bounded by [`DELETE_LIMIT`]. When the start failed before the actor was asked
    /// for, there is nothing to delete and it does nothing.
    ///
    /// Qodo 4885862221: the limit bounds the cleanup's whole wall time, not
    /// only the delete's future. A token read on a stalled mount cannot be
    /// cancelled, and one started here runs on this cleanup's runtime's
    /// blocking pool, which dropping the runtime would wait on for as long
    /// as the read takes; the runtime is let go without waiting instead.
    ///
    /// Security audit of M9a part 2, finding 6: it says whether the actor is
    /// gone (deleted, or never made), and why not otherwise, so the deck's
    /// actor map keeps an agent whose actor may still be there.
    pub fn cleanup(&self) -> crate::agent_link::remote_pty::Cleanup {
        let conn = Arc::clone(&self.conn);
        let actor = self.actor.clone();
        let attempted = Arc::clone(&self.attempted);
        let limit = self.delete_limit;
        Box::new(move || {
            if !attempted.load(Ordering::SeqCst) {
                tracing::debug!(%actor, "substrate: no actor was created, nothing to delete");
                return Ok(());
            }
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    tracing::warn!(%actor, error = %e, "substrate: the actor could not be deleted");
                    return Err(e.to_string());
                }
            };
            // The timeout is built inside `block_on`: a `tokio::time::Sleep`
            // made outside a runtime panics with "no reactor running".
            let outcome = runtime
                .block_on(async { tokio::time::timeout(limit, delete_actor(&conn, &actor)).await });
            // Not dropped: a drop waits for the blocking pool, where a token
            // read on a stalled mount may still be running.
            runtime.shutdown_background();
            match outcome {
                Ok(Ok(())) => {
                    *LAST_DELETED.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(tokio::time::Instant::now());
                    tracing::info!(%actor, "substrate: deleted the agent's actor");
                    Ok(())
                }
                Ok(Err(e)) => {
                    tracing::warn!(%actor, error = %e, "substrate: the agent's actor could not be deleted; delete it with kubectl ate delete actor");
                    Err(e)
                }
                Err(_) => {
                    tracing::warn!(%actor, "substrate: deleting the agent's actor did not finish; delete it with kubectl ate delete actor");
                    Err(format!("Substrate did not answer within {limit:?}"))
                }
            }
        })
    }

    /// What the start made, never making it: only the start (`prepare`)
    /// makes the actor, since one made for anything asked before it could
    /// outlive its pane's cleanup (review R14-1, audit A13-1).
    fn made(&self) -> Result<&Connection, String> {
        match self.made.get() {
            Some(Ok(())) => Ok(&*self.conn),
            Some(Err(refusal)) => Err(refusal.why.clone()),
            None => Err("the agent's actor is not made yet".to_string()),
        }
    }
}

/// PRD #2662 M5a: an allow, or a restart that signs in with something else,
/// rewrites the actor's egress policy; Substrate applies it to the running
/// actor. The candidate is checked before the control API is reached, and the
/// deck's network and the access kept here change only once the write
/// succeeded (audit A10-3). A write needs the actor the start made (review R14-1).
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
        Plan {
            settings,
            credentials: self.access_of(change),
            ..self.plan.clone()
        }
    }

    /// What the agent signs in with once `change` is written.
    fn access_of(&self, change: &crate::agent_link::remote_pty::PolicyChange) -> Access {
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
            .egress(self.atespace(), &change.agent)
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
            let policy = plan.egress(self.atespace(), &change.agent)?;
            let conn = self
                .made()
                .map_err(|why| format!("the agent's network was not updated: {why}"))?;
            let mut control = conn.control().await?;
            control
                .update_actor_egress_policy(self.atespace(), &self.actor, policy)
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

    fn access_in_force(&self) -> Option<Access> {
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
            let mut control = self.made()?.control().await?;
            control
                .suspend_actor(self.atespace(), &self.actor)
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
                let mut control = self.made()?.control().await?;
                control
                    .actor_state(self.atespace(), &self.actor)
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
            let mut control = self.made()?.control().await?;
            place(
                &mut control,
                self.atespace(),
                &self.actor,
                WAKE_LIMIT,
                Verb::Wake,
            )
            .await
            .map_err(|refusal| refusal.why)
        })
    }
}

impl LinkTransport for SubstrateTransport {
    fn prepare(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.made
                .get_or_init(|| provision(&self.conn, &self.plan, &self.actor, &self.attempted))
                .await
                .clone()
                .map_err(|refusal| refusal.why)
        })
    }

    fn no_room(&self) -> bool {
        matches!(self.made.get(), Some(Err(refusal)) if refusal.no_room)
    }

    /// Substrate's record of the actor says how it ended. An answer that does
    /// not come in time, or is a refusal, says nothing.
    fn ended(&self) -> BoxFuture<'_, Option<crate::agent_link::transport::HostEnd>> {
        Box::pin(async move {
            let read = async {
                let mut control = self.made()?.control().await?;
                let end = control.actor_end(self.atespace(), &self.actor).await;
                end.map_err(|e| e.to_string())
            };
            let why = match tokio::time::timeout(super::control::CALL_TIMEOUT, read).await {
                Ok(Ok(end)) => return end,
                Ok(Err(why)) => why,
                Err(_) => "no answer in time".to_string(),
            };
            tracing::debug!(why, actor = %self.actor, "substrate: how the agent's actor stands could not be read");
            None
        })
    }

    /// The router identity and Substrate's CA, read outside the dial's own
    /// limit. Read for every dial and kept for none: the kubelet replaces
    /// both files, and a connection made from older ones could present an
    /// expired certificate or distrust a router with a new one.
    fn before_dial(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.made()?;
            let identity = self.conn.router_identity().await?;
            let config = router::tls_config(&self.conn.ca().await?, Some(&identity))?;
            *self.next_dial.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(config));
            Ok(())
        })
    }

    fn dial(&self) -> BoxFuture<'_, io::Result<Box<dyn LinkIo>>> {
        Box::pin(async move {
            let conn = self.made().map_err(io::Error::other)?;
            // What `before_dial` read; never read here, inside the dial's
            // short limit.
            let config = self
                .next_dial
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .ok_or_else(|| io::Error::other("no router identity yet"))?;
            let stream = router::connect_actor(
                &conn.resolved.router,
                &router::router_server_name(),
                config,
                self.atespace(),
                &self.actor,
                HOST_PORT,
            )
            .await?;
            Ok(Box::new(stream) as Box<dyn LinkIo>)
        })
    }

    fn describe(&self) -> String {
        format!("substrate:{}/{}", self.atespace(), self.actor)
    }
}

#[cfg(test)]
mod tests {
    use spec::spec;
    use std::time::Instant;

    use super::super::cluster_deck::fixture;
    use super::*;

    /// Scenario: Substrate has no worker free when the deck starts an agent. Right after the deck deleted another agent it asks again until that one's worker is free, gives up with Substrate's reason once that takes too long, and with no agent deleted it says so at once.
    #[tokio::test(start_paused = true)]
    async fn a_start_waits_for_the_worker_the_decks_own_delete_frees() {
        struct Full {
            until: tokio::time::Instant,
            asked: usize,
        }
        impl Placement for &mut Full {
            async fn resume(&mut self) -> Result<(), NotResumed> {
                self.asked += 1;
                if tokio::time::Instant::now() < self.until {
                    return Err(NotResumed {
                        error: ControlError::NoRoom("no worker".into()),
                        code: tonic::Code::ResourceExhausted,
                    });
                }
                Ok(())
            }
        }
        impl ActorStates for &mut Full {
            async fn state(&mut self) -> Result<(i32, Option<String>), String> {
                Ok((api::ActorState::Running as i32, None))
            }
        }
        async fn place_until(
            full: &mut Full,
            until: Option<tokio::time::Instant>,
        ) -> Result<(), Refusal> {
            run_actor(full, until, RUNNING_LIMIT, Verb::Start).await
        }
        let now = tokio::time::Instant::now();
        let full = |until| Full { until, asked: 0 };
        let mut briefly = full(now + Duration::from_millis(250));
        assert_eq!(place_until(&mut briefly, Some(now + FREEING)).await, Ok(()));
        assert_eq!(briefly.asked, 4);
        let no_room = Err(Refusal::from(ControlError::NoRoom("no worker".into())));
        // What a start is refused with still says which it was.
        assert!(Refusal::from(ControlError::NoRoom("no worker".into())).no_room);
        assert!(!Refusal::from(ControlError::Other("no room".into())).no_room);
        let mut stays = full(now + 10 * FREEING);
        assert_eq!(place_until(&mut stays, Some(now + FREEING)).await, no_room);
        assert!(now.elapsed() < 2 * FREEING);
        let mut none_deleted = full(now + 10 * FREEING);
        assert_eq!(place_until(&mut none_deleted, None).await, no_room);
        assert_eq!(none_deleted.asked, 1);
    }

    /// A start makes its template when there is none, uses one that is there,
    /// and waits for one that is being deleted: it is made again once it is
    /// gone, and the start fails, saying so, when that takes too long.
    #[tokio::test(start_paused = true)]
    async fn a_start_waits_for_the_end_of_its_templates_deletion() {
        struct Going(Option<tokio::time::Instant>);
        impl Standing for Going {
            async fn standing(&mut self) -> Result<TemplateStanding, ControlError> {
                Ok(match self.0 {
                    None => TemplateStanding::There,
                    Some(gone) if tokio::time::Instant::now() < gone => TemplateStanding::Going,
                    Some(_) => TemplateStanding::Missing,
                })
            }
        }
        let now = tokio::time::Instant::now();
        assert_eq!(template_is_there(Going(None)).await, Ok(true));
        assert_eq!(template_is_there(Going(Some(now))).await, Ok(false));
        let soon = Going(Some(now + Duration::from_secs(3)));
        assert_eq!(template_is_there(soon).await, Ok(false));
        assert_eq!(now.elapsed(), Duration::from_secs(3));
        let stuck = template_is_there(Going(Some(now + Duration::from_secs(600)))).await;
        assert!(stuck.unwrap_err().contains("start the agent again"));
        assert!(now.elapsed() < 2 * TEMPLATE_GOING);
    }

    /// The hourly look knows a template of the deck's by its name.
    #[test]
    fn a_template_name_is_known_for_one() {
        let name = template_name(&format!("r/i@sha256:{}", "aB".repeat(32)), 1500, 8 << 30);
        assert!(is_template_name(&name), "{name}");
        for other in [
            "",
            "dad",
            "dad-notes",
            "probe",
            &format!("{name}-x"),
            &name[1..],
        ] {
            assert!(!is_template_name(other), "{other}");
        }
    }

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
    fn transport_with_stalled_token(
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
        (transport_reading(token, fixture::without_files()), unstall)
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

    /// What a start of an agent with no credential needs, on `deck`.
    fn plan_on(deck: Arc<ClusterDeck>) -> Plan {
        Plan {
            settings: SubstrateSettings {
                image: Some(IMAGE.into()),
                ..SubstrateSettings::default()
            },
            deck_id: "deck".into(),
            deck,
            pane: "1".into(),
            credentials: Vec::new(),
        }
    }

    /// Scenario: A deck lets its agents reach a package index and the usual sites, and holds git credentials for two hosts and an API key. The sandbox that reads a repository on one of the hosts reaches that host alone, with its git credential alone; the one that reads from a host with no credential gets none.
    #[spec("substrate/trust/010")]
    #[test]
    fn trust_010_a_reading_reaches_its_repositorys_host_alone() {
        use super::super::credentials::{Credential, granted};
        let list = super::super::credential_list::listed(&[
            ("git:github.com", "team/github"),
            ("git:git.example.com", "team/other"),
            ("openai", "team/openai/key"),
        ]);
        let plan = || {
            let mut plan = plan_on(fixture::without_files());
            plan.credentials = granted(None, &list);
            plan.settings.network.allow = Some("pypi.org".into());
            plan
        };
        assert!(plan().allow_list(&[]).len() > 3);
        let reading = plan().reaching_only("github.com");
        assert_eq!(reading.allow_list(&[]), ["github.com"]);
        let held: Vec<_> = reading.credentials.iter().map(|g| &g.credential).collect();
        assert_eq!(held, [&Credential::GitBasic]);
        let policy = format!("{:?}", reading.egress("a", &[]).unwrap());
        assert!(policy.contains("github.com"), "{policy}");
        for other in ["pypi.org", "api.github.com", "git.example.com", "openai"] {
            assert!(!policy.contains(other), "{policy}");
        }
        let reading = plan().reaching_only("public.example.com");
        assert_eq!(reading.allow_list(&[]), ["public.example.com"]);
        assert_eq!(reading.credentials, []);
    }

    /// The transport of an actor `deck` made, reading the control API token
    /// with `token`; the actor counts as asked for.
    fn transport_reading(token: TokenRead, deck: Arc<ClusterDeck>) -> SubstrateTransport {
        let mut transport = SubstrateTransport::new(plan_on(deck)).unwrap();
        Arc::get_mut(&mut transport.conn).unwrap().token_file = token;
        transport.attempted.store(true, Ordering::SeqCst);
        transport.made.set(Ok(())).unwrap();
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
        let dir = crate::test_temp::tempdir().unwrap();
        let transport = transport_reading(
            token,
            fixture::with_control_api(dir.path(), &endpoint.address),
        );
        let conn = Arc::clone(&transport.conn);
        let delete = delete_actor(&conn, &transport.actor);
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
        let HeldToken {
            token,
            entered,
            release,
        } = held_token(TOKEN_READ_LIMIT);
        let mut transport = transport_reading(token, fixture::without_files());
        let limit = Duration::from_millis(300);
        transport.delete_limit = limit;
        let cleanup = transport.cleanup();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = cleanup();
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
    }

    /// Scenario: An agent in Substrate is woken while the control API token's file sits on a stalled mount. The resume fails within the token read's limit, saying the token file was not read in time, instead of hanging before the wake's own limit, so the link's fallbacks (an attach through the router, a retried wake) can run (review R10-1).
    #[tokio::test]
    async fn a_resume_with_a_stalled_token_file_fails_instead_of_hanging() {
        use crate::agent_link::transport::Sleeper;
        let (transport, _unstall) = transport_with_stalled_token(Duration::from_millis(200));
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
        let (transport, _unstall) = transport_with_stalled_token(Duration::from_millis(200));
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
        let (transport, _unstall) = transport_with_stalled_token(limit);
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

    /// Its resume is answered at once.
    impl<F: Send> Placement for Scripted<F> {
        async fn resume(&mut self) -> Result<(), NotResumed> {
            Ok(())
        }
    }

    /// The states `states` reads, waited on as a wake does.
    async fn wake<S: Placement + ActorStates + Send>(states: S) -> Result<(), String> {
        let woke = run_actor(states, None, WAKE_LIMIT, Verb::Wake).await;
        woke.map_err(|refusal| refusal.why)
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
        let late = wake(Scripted(move || {
            Box::pin(async move {
                if started.elapsed() < Duration::from_secs(59) {
                    Ok((resuming, None))
                } else {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok((running, None))
                }
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
        }))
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

        let crash = wake(Scripted(move || {
            Box::pin(async move { Ok((crashed, Some("out of memory".to_string()))) })
                as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
        }))
        .await;
        assert_eq!(
            crash,
            Err("the agent's actor crashed while waking: out of memory".to_string())
        );

        let at = tokio::time::Instant::now();
        let in_time = wake(Scripted(move || {
            Box::pin(async move {
                if at.elapsed() < Duration::from_secs(3) {
                    Ok((resuming, None))
                } else {
                    Ok((running, None))
                }
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
        }))
        .await;
        assert_eq!(in_time, Ok(()));
    }

    /// What [`Slow`] answers a resume with: a status code, and after how long.
    type Answer = (Option<tonic::Code>, Duration);

    /// An actor whose resumes answer in order, the last one again and again,
    /// and whose state is `state` once `from` has passed, Resuming before.
    struct Slow {
        answers: Vec<Answer>,
        state: (api::ActorState, Option<&'static str>),
        from: tokio::time::Instant,
        asked: usize,
    }

    impl Placement for &mut Slow {
        async fn resume(&mut self) -> Result<(), NotResumed> {
            let (code, after) = self.answers[self.asked.min(self.answers.len() - 1)];
            self.asked += 1;
            tokio::time::sleep(after).await;
            match code {
                None => Ok(()),
                Some(code) => Err(NotResumed {
                    error: match code {
                        tonic::Code::ResourceExhausted => ControlError::NoRoom("no worker".into()),
                        _ => super::super::control::classify_status(code, ""),
                    },
                    code,
                }),
            }
        }
    }

    impl ActorStates for &mut Slow {
        async fn state(&mut self) -> Result<(i32, Option<String>), String> {
            if tokio::time::Instant::now() < self.from {
                return Ok((api::ActorState::Resuming as i32, None));
            }
            Ok((self.state.0 as i32, self.state.1.map(String::from)))
        }
    }

    /// Scenario: The cluster's node has to fetch an agent's image, which takes longer than one call to Substrate may. The deck goes on asking about the same sandbox until it runs, says why when the sandbox crashed instead, and gives up at the start's limit. A wake that meets an earlier one still at work is asked again too, and says what Substrate answered last when its time is up. No room and a refusal are still told at once.
    #[spec("substrate/start/037")]
    #[tokio::test(start_paused = true)]
    async fn start_037_a_start_waits_for_a_slow_image_and_says_why_it_crashed() {
        use tonic::Code;
        let now = tokio::time::Instant::now();
        let call = super::super::control::CALL_TIMEOUT;
        let at_once = Duration::ZERO;
        async fn run(slow: &mut Slow) -> Result<(), Refusal> {
            run_actor(slow, None, RUNNING_LIMIT, Verb::Start).await
        }
        let slow = |answers: &[Answer], state, from| Slow {
            answers: answers.to_vec(),
            state,
            from: tokio::time::Instant::now() + from,
            asked: 0,
        };
        let running = (api::ActorState::Running, None);
        let resuming = (api::ActorState::Resuming, None);
        let pulls = (
            api::ActorState::Crashed,
            Some("atelet Run: MANIFEST_UNKNOWN"),
        );
        let crashed = "the agent's actor crashed while starting: atelet Run: MANIFEST_UNKNOWN";

        // Two calls run out of time, one meets the call before it, and the
        // next one finds the image there.
        let mut late = slow(
            &[
                (Some(Code::Cancelled), call),
                (Some(Code::Aborted), at_once),
                (Some(Code::DeadlineExceeded), call),
                (None, at_once),
            ],
            running,
            Duration::from_secs(32),
        );
        assert_eq!(run(&mut late).await, Ok(()));
        assert_eq!(late.asked, 4);

        for code in [Code::Internal, Code::Unknown, Code::Aborted] {
            let mut bad = slow(&[(Some(code), at_once)], pulls, at_once);
            assert_eq!(run(&mut bad).await.unwrap_err().why, crashed, "{code:?}");
            assert_eq!(bad.asked, 1, "{code:?}");
        }
        // The pull fails after the first call gave up on it.
        let mut bad_late = slow(
            &[
                (Some(Code::Cancelled), call),
                (Some(Code::Aborted), at_once),
            ],
            pulls,
            Duration::from_secs(20),
        );
        assert_eq!(run(&mut bad_late).await.unwrap_err().why, crashed);
        // It fails between two calls, and the second one is refused for it.
        let mut refused = slow(
            &[
                (Some(Code::Cancelled), call),
                (Some(Code::FailedPrecondition), at_once),
            ],
            pulls,
            call + Duration::from_millis(100),
        );
        assert_eq!(run(&mut refused).await.unwrap_err().why, crashed);
        assert_eq!(refused.asked, 2);

        // An earlier wake is still at work when this one starts.
        async fn woken(slow: &mut Slow) -> Result<(), Refusal> {
            run_actor(slow, None, WAKE_LIMIT, Verb::Wake).await
        }
        let mut met = slow(
            &[
                (Some(Code::Aborted), at_once),
                (Some(Code::Aborted), at_once),
                (None, at_once),
            ],
            running,
            Duration::from_secs(1),
        );
        assert_eq!(woken(&mut met).await, Ok(()));
        assert_eq!(met.asked, 3);
        let started = tokio::time::Instant::now();
        let mut busy = slow(&[(Some(Code::Aborted), at_once)], resuming, at_once);
        let why = woken(&mut busy).await.unwrap_err().why;
        let said = "the agent's actor did not wake within 60s: Aborted: ";
        assert!(why.starts_with(said), "{why}");
        assert_eq!(started.elapsed(), WAKE_LIMIT);

        let started = tokio::time::Instant::now();
        let mut never = slow(&[(Some(Code::Cancelled), call)], resuming, at_once);
        assert_eq!(
            run(&mut never).await.unwrap_err().why,
            "the agent's actor did not start within 300s"
        );
        assert_eq!(started.elapsed(), RUNNING_LIMIT);

        let at = tokio::time::Instant::now();
        for code in [
            Code::ResourceExhausted,
            Code::PermissionDenied,
            Code::NotFound,
            Code::FailedPrecondition,
            Code::Internal,
            Code::Unavailable,
        ] {
            let mut no = slow(&[(Some(code), at_once)], resuming, at_once);
            let refusal = run(&mut no).await.unwrap_err();
            assert_eq!(refusal.no_room, code == Code::ResourceExhausted, "{code:?}");
            assert_eq!(no.asked, 1, "{code:?}");
        }
        assert_eq!(at.elapsed(), at_once, "told at once");
        assert!(now.elapsed() > RUNNING_LIMIT);
    }

    /// Scenario: An agent's image takes long to fetch, and meanwhile another start of the deck holds the lock that a removal of the deck uses, because the deck's volume does not answer. The start still ends at its limit, and a person who closes the agent does not wait for that lock either. When the deck is already being removed, the start ends and says so, also while the lock is held.
    #[spec("substrate/start/039")]
    #[test]
    fn start_039_a_waiting_start_does_not_wait_for_the_removal_lock() {
        use super::super::removal;
        /// Why a start ends whose image never arrives, or that it was closed
        /// after `closing`. In a thread of its own, since what it guards
        /// against is a thread that stands still.
        fn ends(closing: Duration) -> String {
            let (tell, told) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .start_paused(true)
                    .build()
                    .unwrap();
                let ended = runtime.block_on(async {
                    let mut slow = Slow {
                        answers: vec![(
                            Some(tonic::Code::Cancelled),
                            super::super::control::CALL_TIMEOUT,
                        )],
                        state: (api::ActorState::Resuming, None),
                        from: tokio::time::Instant::now(),
                        asked: 0,
                    };
                    let run = run_actor(&mut slow, None, RUNNING_LIMIT, Verb::Start);
                    tokio::time::timeout(closing, run).await
                });
                let _ = tell.send(ended.map_or("closed".into(), |run| run.unwrap_err().why));
            });
            let told = told.recv_timeout(Duration::from_secs(20));
            told.expect("the wait stands still")
        }
        let held = removal::hold_the_gate();
        assert_eq!(ends(Duration::from_secs(40)), "closed");
        let too_long = "the agent's actor did not start within 300s";
        assert_eq!(ends(RUNNING_LIMIT * 2), too_long);

        drop(held);
        let dir = crate::test_temp::tempdir().unwrap();
        removal::begin(dir.path()).unwrap();
        let _held = removal::hold_the_gate();
        assert_eq!(ends(RUNNING_LIMIT * 2), removal::BEING_REMOVED);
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
        let address = silent.local_addr().unwrap().to_string();
        let deck = fixture::with_control_api(dir.path(), &address);
        let transport = SubstrateTransport::new(plan_on(deck)).unwrap();
        let started = Instant::now();
        assert_eq!((transport.cleanup())(), Ok(()));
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
        let long = actor_name("abcd2345", &"x".repeat(200), &claim);
        assert!(long.len() <= 63, "{long}");
        assert_eq!(crate::agent_link::claim_in(&long), Some(claim.as_str()));
        let transport = |pane: &str| {
            SubstrateTransport::new(Plan {
                deck_id: "abcd2345".into(),
                pane: pane.into(),
                ..plan_on(fixture::without_files())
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
            crate::substrate::egress::credential_uri("dad-secrets/anthropic/api-key").as_deref(),
            Some("ate-secret://k8s.io/default/dad-secrets/anthropic/api-key")
        );
        assert_eq!(crate::substrate::egress::credential_uri("only/two"), None);
        assert_eq!(crate::substrate::egress::credential_uri("a/b/c?x"), None);
    }

    /// The deck's network for a policy at Substrate's rule limit: no curated
    /// registries, and 256 hosts.
    fn full_network() -> super::super::settings::NetworkSettings {
        super::super::settings::NetworkSettings {
            allow: Some(
                (0..256)
                    .map(|i| format!("h{i}.example.com"))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            defaults: Some("off".into()),
        }
    }

    /// Scenario: an agent's policy already holds Substrate's 256 rules, and a person allows one more host for it, or the deck (PRD #2662 M5a, audit A10-3). The write is refused naming the count before the control API is reached, the transport keeps the deck network it had, and a check of the same change answers the same refusal; the policy as it stands passes the check.
    #[spec::spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_write_past_the_rule_limit_is_refused_before_anything_changes() {
        use crate::agent_link::remote_pty::{NetworkPolicy, PolicyChange};
        let mut plan = plan_on(fixture::without_files());
        plan.settings.network = full_network();
        let transport = SubstrateTransport::new(plan).unwrap();
        let one_more = PolicyChange {
            agent: vec!["pypi.org".into()],
            deck: None,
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
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(why.contains("257 hosts"), "{why}");
        assert_eq!(*transport.network.lock().unwrap(), full_network());
        assert!(
            transport.check(&PolicyChange::default()).is_ok(),
            "the policy as it stands fits"
        );
    }

    /// Scenario: a policy write reaches an agent whose start has not made its actor yet (PRD #2662 M5a, review R14-1, audit A13-1). The write is refused saying the actor is not made yet, and nothing was started for it: no actor was asked for, and the start's own attempt is still to come.
    #[spec::spec("substrate/net/010")]
    #[tokio::test]
    async fn net_010_a_policy_write_never_makes_the_actor() {
        use crate::agent_link::remote_pty::{NetworkPolicy, PolicyChange};
        let transport = SubstrateTransport::new(plan_on(fixture::without_files())).unwrap();
        let why = transport
            .apply(PolicyChange {
                agent: vec!["pypi.org".into()],
                deck: None,
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(why.contains("not made yet"), "{why}");
        assert!(
            transport.made.get().is_none(),
            "the start's attempt is still to come"
        );
        assert!(
            !transport.attempted.load(Ordering::SeqCst),
            "no actor was asked for"
        );
    }

    /// Scenario: a person allows a host while Substrate's control API refuses the connection (PRD #2662 M5a, audit A10-3). The write answers why the agent's network was not updated, and the transport keeps the deck network it had, so the next write is built from what is actually in force.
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
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = fixture::with_control_api(dir.path(), &address);
        let transport = transport_reading(token, deck);
        let before = transport.network.lock().unwrap().clone();
        let why = transport
            .apply(PolicyChange {
                agent: vec!["pypi.org".into()],
                deck: Some(super::super::settings::NetworkSettings {
                    allow: Some("docs.example.com".into()),
                    defaults: None,
                }),
                access: None,
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(!why.is_empty());
        assert_eq!(*transport.network.lock().unwrap(), before);
    }

    /// Scenario: an agent started as Claude Code restarts on its actor as Codex (Qodo 4896924938). The policy the deck writes for it sends OpenAI's key where Codex signs in and no longer sends Anthropic's anywhere, and a write that names no change of sign-in keeps that.
    #[spec::spec("substrate/creds/004")]
    #[test]
    fn creds_004_a_changed_agents_policy_swaps_the_injected_keys() {
        use super::super::credentials::granted;
        use crate::agent_link::remote_pty::PolicyChange;
        use crate::event::AgentType;
        let settings = SubstrateSettings {
            image: Some(IMAGE.into()),
            ..SubstrateSettings::default()
        };
        let list = super::super::credential_list::listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("openai", "s/openai/api-key"),
        ]);
        let transport = SubstrateTransport::new(Plan {
            credentials: granted(Some(&AgentType::ClaudeCode), &list),
            settings,
            ..plan_on(fixture::without_files())
        })
        .unwrap();
        let rules = |change: &PolicyChange| {
            let policy = transport.candidate(change).egress("a", &[]).unwrap();
            format!("{:?}", policy.rules)
        };
        let before = rules(&PolicyChange::default());
        assert!(before.contains("s/anthropic/api-key") && !before.contains("s/openai/api-key"));
        let change = PolicyChange {
            access: Some(granted(Some(&AgentType::Codex), &list)),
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

    /// A certificate authority of a test's own.
    type TestCa = rcgen::CertifiedIssuer<'static, rcgen::KeyPair>;

    fn test_key() -> rcgen::KeyPair {
        rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap()
    }

    fn test_ca() -> TestCa {
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        // A name of its own, so a certificate of another is an unknown
        // issuer's rather than a bad signature of this one's.
        let name = crate::agent_link::random_hex(8).unwrap();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        rcgen::CertifiedIssuer::self_signed(params, test_key()).unwrap()
    }

    /// A certificate `ca` signed for `name`, expired when `expired`, with its
    /// key.
    fn issued(ca: &TestCa, name: &str, expired: bool) -> (Vec<u8>, rcgen::KeyPair) {
        let key = test_key();
        let mut params = rcgen::CertificateParams::new(vec![name.to_string()]).unwrap();
        if expired {
            params.not_after = rcgen::date_time_ymd(2001, 1, 1);
        }
        let cert = params.signed_by(&key, ca).unwrap();
        (cert.der().to_vec(), key)
    }

    fn test_pem(label: &str, der: &[u8]) -> String {
        let body = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der);
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    }

    /// A stand-in for Substrate's router: TLS 1.3 with the certificate `ca`
    /// signed, a client certificate `clients` signed required, and `200` to a
    /// `CONNECT`. It sends each client certificate it took.
    async fn router_standing_in(
        ca: &TestCa,
        clients: &TestCa,
    ) -> (String, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(clients.as_ref().der().clone()).unwrap();
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::clone(&provider),
        )
        .build()
        .unwrap();
        let (cert, key) = issued(ca, &router::router_server_name(), false);
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![CertificateDer::from(cert)],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    continue;
                };
                let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
                let _ = tx.send(leaf);
                let mut buf = [0u8; 1024];
                let _ = tls.read(&mut buf).await;
                let _ = tls.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
            }
        });
        (address, rx)
    }

    /// Scenario: The router's certificate authority and the deck's router certificate are replaced in the deck's mounted files while the deck runs. The next dial presents the new certificate; one the router refused as expired, and a router the old authority did not sign, are each reached on the first dial after the files are replaced.
    #[spec("substrate/host/018")]
    #[tokio::test]
    async fn host_018_a_rotated_router_certificate_or_ca_is_used_by_the_next_dial() {
        let dir = crate::test_temp::tempdir().unwrap();
        fixture::files_in(dir.path());
        let (old_ca, ca, clients) = (test_ca(), test_ca(), test_ca());
        let mount = |name: &str, content: String| {
            std::fs::write(dir.path().join(name), content).unwrap();
        };
        let mount_ca = |ca: &TestCa| {
            mount(
                "substrate-ca.crt",
                test_pem("CERTIFICATE", ca.as_ref().der()),
            );
        };
        let mount_identity = |expired: bool| {
            let (cert, key) = issued(&clients, "deck.test", expired);
            mount(
                "router-identity.pem",
                test_pem("PRIVATE KEY", &key.serialize_der()) + &test_pem("CERTIFICATE", &cert),
            );
            cert
        };
        let (address, mut presented) = router_standing_in(&ca, &clients).await;
        mount_ca(&old_ca);
        mount_identity(true);
        let deck = fixture::with_router(dir.path(), &address);
        let transport = transport_reading(TokenRead::new("/none".into()), deck);
        let dial = async || {
            transport.before_dial().await?;
            transport.dial().await.map(drop).map_err(|e| e.to_string())
        };

        let untrusted = dial()
            .await
            .expect_err("the old CA did not sign the router");
        assert!(untrusted.contains("UnknownIssuer"), "{untrusted}");
        mount_ca(&ca);
        let expired = dial().await.expect_err("the deck's certificate is expired");
        assert!(!expired.contains("UnknownIssuer"), "{expired}");
        for _ in 0..2 {
            let cert = mount_identity(false);
            dial().await.expect("the replaced certificate is accepted");
            assert_eq!(presented.recv().await.unwrap(), cert);
        }
    }
}

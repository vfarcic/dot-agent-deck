//! PRD #2662: the connection check — `dot-agent-deck substrate test`, and the
//! clients' **Test connection** — naming each piece of a deck's Substrate
//! connection, its state, and what to do about it.
//!
//! The pieces, in the order the check reaches them ([`PieceId`]):
//!
//! 1. `settings`: the required settings are set and every stored value is
//!    valid; each missing one is named.
//! 2. `kubeconfig`: the kubeconfig is there and usable.
//! 3. `cluster`: the Kubernetes API answered with those credentials.
//! 4. `control_api`: Substrate's control API answered over verified TLS and
//!    accepted the token.
//! 5. `atespace`: the deck's atespace exists and the deck may create and
//!    manage actors in it (the editor role), checked by asking to create an
//!    actor template that Substrate refuses as invalid
//!    ([`super::control::Control::can_edit`]).
//! 6. `router_identity`: the router identity was issued (a
//!    `PodCertificateRequest` in `ate-system`, which the check creates and
//!    deletes again; a delete that fails fails this piece).
//! 7. `router`: the router accepted that identity.
//! 8. `router_scope`: always reported, as information: that identity reaches
//!    every actor in the cluster, not only this deck's.
//!
//! A piece whose input is missing, or whose earlier piece failed, is
//! `skipped` and says why. The report is built from names, addresses, paths,
//! the check's own sentences and the messages the cluster and Substrate
//! answered; the tokens, keys and certificates the check holds are not put in
//! it, and neither is an exec credential plugin's output.
//!
//! What the check changes in the cluster: it creates a `TokenRequest` (a
//! short-lived token for `ate-client`, when no `token_file` is set), and it
//! creates and then deletes a `PodCertificateRequest` in `ate-system`. It
//! changes no deck setting and starts no actor.
//!
//! The verdict functions ([`settings_piece`], [`kube_failure`],
//! [`control_failure`], [`atespace_piece`], [`identity_failure`],
//! [`router_piece`], [`scope_piece`]) are pure, so the wording and the
//! states are tested without a cluster; [`run`] connects the pieces.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::cluster::{self, IdentityError, NotDeleted};
use super::control::{Control, ControlError};
use super::kube::{self, KubeClient, KubeError};
use super::router::{self, RouterProbe};
use super::settings::{Resolved, SubstrateSettings};

/// How long the router identity may take to be issued.
pub const IDENTITY_TIMEOUT: Duration = Duration::from_secs(30);

/// One piece of the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PieceId {
    Settings,
    Kubeconfig,
    Cluster,
    ControlApi,
    Atespace,
    RouterIdentity,
    Router,
    RouterScope,
}

impl PieceId {
    /// Every piece, in report order.
    pub const ALL: [PieceId; 8] = [
        Self::Settings,
        Self::Kubeconfig,
        Self::Cluster,
        Self::ControlApi,
        Self::Atespace,
        Self::RouterIdentity,
        Self::Router,
        Self::RouterScope,
    ];

    /// Its id as the JSON and the CLI write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Kubeconfig => "kubeconfig",
            Self::Cluster => "cluster",
            Self::ControlApi => "control_api",
            Self::Atespace => "atespace",
            Self::RouterIdentity => "router_identity",
            Self::Router => "router",
            Self::RouterScope => "router_scope",
        }
    }

    /// A short name for people.
    pub fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Kubeconfig => "Kubeconfig",
            Self::Cluster => "Cluster",
            Self::ControlApi => "Control API",
            Self::Atespace => "Atespace",
            Self::RouterIdentity => "Router identity",
            Self::Router => "Router",
            Self::RouterScope => "Router identity's reach",
        }
    }
}

/// A piece's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PieceState {
    /// It works.
    Pass,
    /// It does not, and the remedy says what to do.
    Fail,
    /// Not checked: its input is missing or an earlier piece failed.
    Skipped,
    /// A statement, not a test: it neither passes nor fails.
    Info,
}

/// One piece's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckPiece {
    pub id: PieceId,
    pub state: PieceState,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
    /// For `settings`: the required keys that are not set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

impl CheckPiece {
    fn new(id: PieceId, state: PieceState, message: impl Into<String>) -> Self {
        Self {
            id,
            state,
            message: message.into(),
            remedy: None,
            missing: Vec::new(),
        }
    }

    fn pass(id: PieceId, message: impl Into<String>) -> Self {
        Self::new(id, PieceState::Pass, message)
    }

    fn fail(id: PieceId, message: impl Into<String>, remedy: impl Into<String>) -> Self {
        Self {
            remedy: Some(remedy.into()),
            ..Self::new(id, PieceState::Fail, message)
        }
    }

    /// Not checked because of `why`.
    pub fn skipped(id: PieceId, why: impl Into<String>) -> Self {
        Self::new(id, PieceState::Skipped, why)
    }
}

/// The whole check's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateTestReport {
    /// Whether every piece passed (an `info` piece counts as passing).
    pub ok: bool,
    /// The atespace the check used.
    pub atespace: String,
    pub pieces: Vec<CheckPiece>,
}

impl SubstrateTestReport {
    /// The report for `pieces`, in [`PieceId::ALL`]'s order.
    pub fn from_pieces(atespace: String, mut pieces: Vec<CheckPiece>) -> Self {
        pieces.sort_by_key(|p| PieceId::ALL.iter().position(|id| *id == p.id));
        let ok = pieces
            .iter()
            .all(|p| matches!(p.state, PieceState::Pass | PieceState::Info));
        Self {
            ok,
            atespace,
            pieces,
        }
    }

    /// The piece `id`.
    pub fn piece(&self, id: PieceId) -> Option<&CheckPiece> {
        self.pieces.iter().find(|p| p.id == id)
    }
}

const SET: &str = "dot-agent-deck substrate set";

/// The `settings` piece.
pub fn settings_piece(settings: &SubstrateSettings) -> CheckPiece {
    let missing = settings.missing_required();
    let problems = settings.problems();
    if missing.is_empty() && problems.is_empty() {
        return CheckPiece::pass(PieceId::Settings, "Every required setting is set.");
    }
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("Not set: {}.", missing.join(", ")));
    }
    if !problems.is_empty() {
        parts.push(format!("Not valid: {}.", problems.join("; ")));
    }
    let first = missing
        .first()
        .copied()
        .or_else(|| problems.first().and_then(|p| p.split(':').next()))
        .unwrap_or("control_api");
    CheckPiece {
        missing: missing.iter().map(|k| (*k).to_string()).collect(),
        ..CheckPiece::fail(
            PieceId::Settings,
            parts.join(" "),
            format!("Set each one with `{SET} <key> <value>`, e.g. `{SET} {first} <value>`."),
        )
    }
}

/// A Kubernetes failure, as the piece `id` (`kubeconfig`, `cluster`,
/// `control_api` while reading the CA or minting a token, or
/// `router_identity`) reports it.
pub fn kube_failure(id: PieceId, error: &KubeError) -> CheckPiece {
    let message = error.to_string();
    let remedy = match error {
        KubeError::KubeconfigMissing(_) => format!(
            "Point the deck at a kubeconfig on the daemon's machine: `{SET} kubeconfig /path/to/kubeconfig`."
        ),
        KubeError::KubeconfigInvalid(_) => "Fix the kubeconfig, or choose another context with `dot-agent-deck substrate set context <name>`.".to_string(),
        KubeError::Unreachable(_) => "Check that the cluster is running and that the daemon's machine can reach its API server.".to_string(),
        KubeError::Tls(_) => "The cluster's certificate was not trusted: check the kubeconfig's certificate-authority for this cluster.".to_string(),
        KubeError::Unauthorized(_) => "The kubeconfig's credentials were refused: renew them (log in again) and test again.".to_string(),
        KubeError::Forbidden(_) => match id {
            PieceId::ControlApi => "The kubeconfig's user needs to list clusterTrustBundles, and to create serviceaccounts/token for ate-client in ate-system unless a token_file is set.".to_string(),
            PieceId::RouterIdentity => "The kubeconfig's user needs to create, get and delete podcertificaterequests in the ate-system namespace.".to_string(),
            _ => "The kubeconfig's user lacks a permission the deck needs; ask the cluster's admin.".to_string(),
        },
        KubeError::NotFound(_) => match id {
            PieceId::ControlApi => "Substrate does not seem to be installed in this cluster: install it with its own installer.".to_string(),
            _ => "The cluster does not serve what the deck needs; check the Kubernetes version Substrate requires.".to_string(),
        },
        KubeError::Api(_) => "Test again; if it keeps failing, the message above is the cluster's own.".to_string(),
    };
    CheckPiece::fail(id, message, remedy)
}

/// A control API failure, as the `control_api` piece reports it.
pub fn control_failure(error: &ControlError, address: &str) -> CheckPiece {
    let id = PieceId::ControlApi;
    match error {
        ControlError::Unreachable(m) => CheckPiece::fail(
            id,
            format!("The control API at {address} did not answer: {m}"),
            format!(
                "Check the address (`{SET} control_api <host:port>`) and that the control API is exposed to the daemon's machine."
            ),
        ),
        ControlError::Tls(m) => CheckPiece::fail(
            id,
            format!("TLS to the control API at {address} failed: {m}"),
            "Check that control_api points at Substrate's control API and not another service.",
        ),
        ControlError::Unauthenticated(m) => CheckPiece::fail(
            id,
            format!("The control API refused the token: {m}"),
            format!(
                "Give a valid token file (`{SET} token_file <path>`), or clear token_file to mint one through the kubeconfig."
            ),
        ),
        ControlError::PermissionDenied(m) | ControlError::NotFound(m) | ControlError::Other(m) => {
            CheckPiece::fail(
                id,
                format!("The control API answered with an error: {m}"),
                "Test again; if it keeps failing, the message above is Substrate's own.",
            )
        }
    }
}

/// The `control_api` piece's sentence when it passed, authenticating as
/// `principal`; `minted` when that is the token the check minted for
/// `ate-client`, whose reach it then states.
pub fn control_pass_message(address: &str, principal: &str, minted: bool) -> String {
    let mut message = format!(
        "The control API at {address} answered over verified TLS, authenticating as {principal}."
    );
    if minted {
        message.push_str(&format!(
            " In Substrate's default install that account is a bootstrap owner of the whole Substrate install, far more than the editor role on this deck's atespace; to give the deck a narrower token, set token_file (`{SET} token_file <path>`) to a token with the editor role on the atespace only."
        ));
    }
    message
}

/// What the control API said about the atespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtespaceFinding {
    /// It exists, holds `actors` actors (first page), and the caller is an
    /// editor or not.
    Found { actors: usize, editor: bool },
    /// The call failed.
    Failed(ControlError),
}

/// The `atespace` piece.
pub fn atespace_piece(atespace: &str, principal: &str, finding: &AtespaceFinding) -> CheckPiece {
    let id = PieceId::Atespace;
    let ask_admin = format!(
        "Ask the cluster's Substrate admin to create atespace {atespace} (`kubectl ate create atespace {atespace}`) and grant {principal} the editor role on it, or choose an atespace you can use with `{SET} atespace <name>`."
    );
    match finding {
        AtespaceFinding::Found {
            actors,
            editor: true,
        } => CheckPiece::pass(
            id,
            format!(
                "Atespace {atespace} exists ({actors} actor{} now) and {principal} can create and manage actors in it (editor).",
                if *actors == 1 { "" } else { "s" }
            ),
        ),
        AtespaceFinding::Found { editor: false, .. } => CheckPiece::fail(
            id,
            format!(
                "Atespace {atespace} exists, but {principal} cannot create actors in it: it lacks the editor role."
            ),
            format!(
                "Ask the cluster's Substrate admin to grant {principal} the editor role on atespace {atespace}."
            ),
        ),
        AtespaceFinding::Failed(ControlError::NotFound(_)) => CheckPiece::fail(
            id,
            format!("There is no atespace {atespace} in this cluster."),
            ask_admin,
        ),
        AtespaceFinding::Failed(ControlError::PermissionDenied(_)) => CheckPiece::fail(
            id,
            format!(
                "{principal} cannot see atespace {atespace}: it does not exist, or {principal} has no role on it."
            ),
            ask_admin,
        ),
        AtespaceFinding::Failed(other) => CheckPiece::fail(
            id,
            format!("Checking atespace {atespace} failed: {other}"),
            "Test again; if it keeps failing, the message above is Substrate's own.",
        ),
    }
}

/// A router identity failure, as the `router_identity` piece reports it.
pub fn identity_failure(error: &IdentityError) -> CheckPiece {
    let id = PieceId::RouterIdentity;
    match error {
        IdentityError::Kube(e) => kube_failure(id, e),
        IdentityError::NoApi => CheckPiece::fail(
            id,
            "The cluster serves no PodCertificateRequest API, which Substrate's router identity needs.",
            "Use a Kubernetes version and configuration that Substrate supports (its install enables PodCertificateRequest).",
        ),
        IdentityError::Refused(m) => CheckPiece::fail(
            id,
            format!("Substrate's signer refused the router identity: {m}"),
            "Check that this Substrate install allows clients outside the cluster (its atenet-client identity).",
        ),
        IdentityError::TimedOut(t) => CheckPiece::fail(
            id,
            format!(
                "Substrate's signer did not issue the router identity within {}s.",
                t.as_secs()
            ),
            "Check that Substrate's podcertcontroller is running in ate-system, then test again.",
        ),
        IdentityError::Local(m) => CheckPiece::fail(
            id,
            format!("The router identity could not be prepared: {m}"),
            "Test again; if it keeps failing, report it with the message above.",
        ),
    }
}

/// The `router_identity` piece when the identity was issued in
/// `issued_in`, and whether the check could delete its request afterwards.
pub fn identity_piece(issued_in: Duration, not_deleted: Option<&NotDeleted>) -> CheckPiece {
    let issued = format!(
        "Obtained a client certificate for {} from a PodCertificateRequest in {} ({} ms)",
        cluster::router_identity_spiffe_id(),
        cluster::SYSTEM_NAMESPACE,
        issued_in.as_millis()
    );
    match not_deleted {
        None => CheckPiece::pass(PieceId::RouterIdentity, format!("{issued}.")),
        Some(left) => CheckPiece::fail(
            PieceId::RouterIdentity,
            format!(
                "{issued}, but the request {} could not be deleted afterwards: {}",
                left.name, left.error
            ),
            not_deleted_remedy(&left.name),
        ),
    }
}

/// The `router_identity` piece for `attempt`, and the identity when one was
/// issued.
pub(crate) fn identity_report(
    attempt: cluster::IdentityAttempt,
) -> (CheckPiece, Option<cluster::RouterIdentity>) {
    match attempt.result {
        Ok(id) => (
            identity_piece(id.issued_in, attempt.not_deleted.as_ref()),
            Some(id),
        ),
        Err(e) => {
            let piece = identity_failure(&e);
            let piece = match &attempt.not_deleted {
                Some(left) => with_not_deleted(piece, left),
                None => piece,
            };
            (piece, None)
        }
    }
}

fn not_deleted_remedy(name: &str) -> String {
    format!(
        "The kubeconfig's user needs to delete podcertificaterequests in the {ns} namespace; until then, delete {name} by hand (`kubectl -n {ns} delete podcertificaterequest {name}`).",
        ns = cluster::SYSTEM_NAMESPACE
    )
}

/// `piece` (a failed `router_identity`) with a note that its request could
/// not be deleted either.
fn with_not_deleted(mut piece: CheckPiece, left: &NotDeleted) -> CheckPiece {
    piece.message.push_str(&format!(
        " The request {} could not be deleted afterwards either: {}",
        left.name, left.error
    ));
    let remedy = piece.remedy.take().unwrap_or_default();
    piece.remedy = Some(
        format!("{remedy} {}", not_deleted_remedy(&left.name))
            .trim()
            .to_string(),
    );
    piece
}

/// The `router` piece.
pub fn router_piece(address: &str, probe: &RouterProbe) -> CheckPiece {
    let id = PieceId::Router;
    match probe {
        RouterProbe::Accepted { status, message } => CheckPiece::pass(
            id,
            format!(
                "The router at {address} accepted the deck's identity (it answered {status} for a test actor that does not exist: {message})."
            ),
        ),
        RouterProbe::IdentityRefused(m) => CheckPiece::fail(
            id,
            format!("The router at {address} refused the deck's identity: {m}"),
            format!(
                "The Substrate install must allow {} (ate-setup's --ingress-allowed-spiffe-ids); check too that router points at the router's CONNECT-TLS listener.",
                cluster::router_identity_spiffe_id()
            ),
        ),
        RouterProbe::Unreachable(m) => CheckPiece::fail(
            id,
            format!("The router at {address} did not answer: {m}"),
            format!(
                "Check the address (`{SET} router <host:port>`, the router's CONNECT-TLS listener, port 8444 inside the cluster) and that it is exposed to the daemon's machine."
            ),
        ),
        RouterProbe::Tls(m) => CheckPiece::fail(
            id,
            format!("TLS to the router at {address} failed: {m}"),
            "Check that router points at Substrate's router's CONNECT-TLS listener and not another service.",
        ),
        RouterProbe::Unexpected(m) => CheckPiece::fail(
            id,
            format!("The router at {address} answered something the deck cannot read: {m}"),
            "Check that router points at Substrate's router's CONNECT-TLS listener.",
        ),
    }
}

/// The `router_scope` piece: always information.
pub fn scope_piece(atespace: &str) -> CheckPiece {
    CheckPiece::new(
        PieceId::RouterScope,
        PieceState::Info,
        format!(
            "The router identity ({}) reaches every actor in the cluster, in every atespace, not only this deck's ({atespace}): Substrate's router checks the identity, not the atespace. Whoever can use this deck's kubeconfig can obtain the same identity.",
            cluster::router_identity_spiffe_id()
        ),
    )
}

/// Where the check reads the daemon's environment from.
#[derive(Debug, Clone, Default)]
pub struct CheckEnv {
    pub home: Option<PathBuf>,
    pub kubeconfig_env: Option<String>,
}

impl CheckEnv {
    /// The daemon's own environment.
    pub fn from_process() -> Self {
        Self {
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
            kubeconfig_env: std::env::var("KUBECONFIG").ok(),
        }
    }
}

/// Run the whole check for `settings` of the deck `deck_id`.
pub async fn run(
    settings: &SubstrateSettings,
    deck_id: &str,
    env: &CheckEnv,
) -> SubstrateTestReport {
    let resolved = super::settings::resolve(settings, deck_id, env.home.as_deref());
    let atespace = resolved.atespace.clone();
    let mut pieces = vec![settings_piece(settings), scope_piece(&atespace)];
    run_connection(&resolved, env, &mut pieces).await;
    SubstrateTestReport::from_pieces(atespace, pieces)
}

fn skip_rest(pieces: &mut Vec<CheckPiece>, from: &[PieceId], why: &str) {
    for id in from {
        pieces.push(CheckPiece::skipped(*id, why));
    }
}

async fn run_connection(r: &Resolved, env: &CheckEnv, pieces: &mut Vec<CheckPiece>) {
    use PieceId::*;
    // Kubeconfig.
    let Some(path) = kube::kubeconfig_path(
        r.kubeconfig.as_deref(),
        env.kubeconfig_env.as_deref(),
        env.home.as_deref(),
    ) else {
        pieces.push(kube_failure(
            Kubeconfig,
            &KubeError::KubeconfigMissing(
                "no kubeconfig is set and the daemon has no home folder to look in".into(),
            ),
        ));
        skip_rest(
            pieces,
            &[Cluster, ControlApi, Atespace, RouterIdentity, Router],
            "Not checked: the kubeconfig is not usable.",
        );
        return;
    };
    let cfg = match kube::load_kubeconfig(&path, r.context.as_deref()) {
        Ok(cfg) => cfg,
        Err(e) => {
            pieces.push(kube_failure(Kubeconfig, &e));
            skip_rest(
                pieces,
                &[Cluster, ControlApi, Atespace, RouterIdentity, Router],
                "Not checked: the kubeconfig is not usable.",
            );
            return;
        }
    };
    pieces.push(CheckPiece::pass(
        Kubeconfig,
        format!(
            "Using {}, context {}, with {}.",
            path.display(),
            cfg.context,
            cfg.credential.kind()
        ),
    ));

    // Cluster.
    let kube = match KubeClient::connect(&cfg).await {
        Ok(k) => k,
        Err(e) => {
            pieces.push(kube_failure(Cluster, &e));
            skip_rest(
                pieces,
                &[ControlApi, Atespace, RouterIdentity, Router],
                "Not checked: the cluster did not answer.",
            );
            return;
        }
    };
    match kube.server_version().await {
        Ok(version) => pieces.push(CheckPiece::pass(
            Cluster,
            format!(
                "The Kubernetes API at {} answered (Kubernetes {version}).",
                cfg.server
            ),
        )),
        Err(e) => {
            pieces.push(kube_failure(Cluster, &e));
            skip_rest(
                pieces,
                &[ControlApi, Atespace, RouterIdentity, Router],
                "Not checked: the cluster did not answer.",
            );
            return;
        }
    }

    // The serving CA both endpoints are verified against.
    let ca = match cluster::serving_ca(&kube).await {
        Ok(ca) => Some(ca),
        Err(e) => {
            pieces.push(kube_failure(ControlApi, &e));
            skip_rest(
                pieces,
                &[Atespace],
                "Not checked: the control API is not reachable.",
            );
            None
        }
    };

    if let Some(ca) = &ca {
        control_pieces(r, &kube, ca, pieces).await;
    }

    // Router identity, then the router.
    let (piece, identity) =
        identity_report(cluster::request_router_identity(&kube, IDENTITY_TIMEOUT).await);
    pieces.push(piece);
    match (identity, &ca, &r.router) {
        (_, _, None) => pieces.push(CheckPiece::skipped(
            Router,
            "Not checked: router is not set.",
        )),
        (None, _, Some(_)) => pieces.push(CheckPiece::skipped(
            Router,
            "Not checked: there is no router identity.",
        )),
        (Some(_), None, Some(_)) => pieces.push(CheckPiece::skipped(
            Router,
            "Not checked: the cluster's CA for Substrate could not be read.",
        )),
        (Some(id), Some(ca), Some(address)) => {
            let piece = match router::tls_config(ca, Some(&id)) {
                Ok(config) => router_piece(
                    address,
                    &router::probe(address, &cluster::router_server_name(), config, &r.atespace)
                        .await,
                ),
                Err(m) => router_piece(address, &RouterProbe::Tls(m)),
            };
            pieces.push(piece);
        }
    }
}

async fn control_pieces(r: &Resolved, kube: &KubeClient, ca: &[u8], pieces: &mut Vec<CheckPiece>) {
    use PieceId::*;
    let Some(address) = &r.control_api else {
        pieces.push(CheckPiece::skipped(
            ControlApi,
            "Not checked: control_api is not set.",
        ));
        pieces.push(CheckPiece::skipped(
            Atespace,
            "Not checked: control_api is not set.",
        ));
        return;
    };
    let (token, principal) = match &r.token_file {
        Some(file) => match std::fs::read_to_string(file) {
            Ok(t) if !t.trim().is_empty() => (
                t.trim().to_string(),
                format!("the token in {}", file.display()),
            ),
            Ok(_) => {
                pieces.push(CheckPiece::fail(
                    ControlApi,
                    format!("The token file {} is empty.", file.display()),
                    format!("Put a control API token in it, or clear token_file (`{SET} token_file \"\"`)."),
                ));
                pieces.push(CheckPiece::skipped(
                    Atespace,
                    "Not checked: the control API is not reachable.",
                ));
                return;
            }
            Err(e) => {
                pieces.push(CheckPiece::fail(
                    ControlApi,
                    format!("The token file {} could not be read: {e}", file.display()),
                    format!("Fix the path (`{SET} token_file <path>`), or clear it to mint a token through the kubeconfig."),
                ));
                pieces.push(CheckPiece::skipped(
                    Atespace,
                    "Not checked: the control API is not reachable.",
                ));
                return;
            }
        },
        None => match cluster::mint_control_api_token(kube).await {
            Ok(t) => (t, cluster::minted_token_principal()),
            Err(e) => {
                pieces.push(kube_failure(ControlApi, &e));
                pieces.push(CheckPiece::skipped(
                    Atespace,
                    "Not checked: the control API is not reachable.",
                ));
                return;
            }
        },
    };
    let mut control = match Control::connect(address, ca, &token).await {
        Ok(c) => c,
        Err(e) => {
            pieces.push(control_failure(&e, address));
            pieces.push(CheckPiece::skipped(
                Atespace,
                "Not checked: the control API is not reachable.",
            ));
            return;
        }
    };
    // The first call authenticates; an atespace answer of any kind proves
    // the control API is reachable and the token accepted.
    let atespace = control.get_atespace(&r.atespace).await;
    match &atespace {
        Err(
            e @ (ControlError::Unreachable(_)
            | ControlError::Tls(_)
            | ControlError::Unauthenticated(_)),
        ) => {
            pieces.push(control_failure(e, address));
            pieces.push(CheckPiece::skipped(
                Atespace,
                "Not checked: the control API is not reachable.",
            ));
            return;
        }
        _ => pieces.push(CheckPiece::pass(
            ControlApi,
            control_pass_message(address, &principal, r.token_file.is_none()),
        )),
    }
    let finding = match atespace {
        Err(e) => AtespaceFinding::Failed(e),
        Ok(()) => match control.count_actors(&r.atespace).await {
            Err(e) => AtespaceFinding::Failed(e),
            Ok(actors) => match control.can_edit(&r.atespace).await {
                Ok(editor) => AtespaceFinding::Found { actors, editor },
                Err(e) => AtespaceFinding::Failed(e),
            },
        },
    };
    pieces.push(atespace_piece(&r.atespace, &principal, &finding));
}

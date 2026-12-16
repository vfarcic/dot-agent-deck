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
//! PRD #2662 M5a adds two, reported where [`PieceId::ALL`] places them:
//! `credentials` (after `atespace`: which agents each named credential
//! Secret serves, and whether the credential provider's namespace policy
//! lets the deck's atespace use the Secrets' namespaces, read from the
//! ConfigMap and never from a Secret; a note when it cannot tell) and
//! `snapshots` (last, always a note: what a sleeping agent's snapshot
//! holds).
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
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::Semaphore;

use serde::{Deserialize, Serialize};

use super::cluster::{self, IdentityError, NotDeleted};
use super::cluster_deck::ClusterDeck;
use super::control::{Control, ControlError};
use super::kube::{self, KubeClient, KubeError};
use super::router::{self, RouterProbe};
use super::settings::{Resolved, SubstrateSettings};

/// How long the router identity may take to be issued.
pub const IDENTITY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long reading the kubeconfig (with the files it names) or the token
/// file may take, waiting for a free [`FILE_WORKERS`] slot included. The
/// reads run off the async runtime, so a file on a stalled mount holds a
/// blocking thread, not the daemon's workers, and the check reports it and
/// moves on.
pub const FILE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many credential-file reads may run at once, over every check on the
/// daemon. A read that outlives [`FILE_TIMEOUT`] keeps its slot until it
/// really ends, so reads stuck on a stalled mount cannot pile up in the
/// runtime's shared blocking pool however often the check is retried: once
/// the slots are all held, a check waits for one within its timeout and then
/// reports that earlier reads are still stuck.
pub const FILE_WORKERS: usize = 2;

/// How long the whole check may take on the daemon. The clients wait
/// [`super::TEST_TIMEOUT`], longer than this, so a check that runs to its
/// end still reaches them; a piece still running when it runs out fails, and
/// the pieces after it are skipped.
pub const CHECK_BUDGET: Duration = Duration::from_secs(100);

/// One piece of the connection.
///
/// Review R12-4: a piece this build does not know, added by a later daemon,
/// reads as [`PieceId::Unknown`] rather than failing the whole report, so a
/// new piece is additive on the wire. No build answers `unknown` itself.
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
    /// PRD #2662 M5a: which agents each named credential Secret serves, and
    /// whether the deck's atespace may use the Secrets' namespaces.
    Credentials,
    /// PRD #2662 M5a: a note on what a sleeping agent's snapshot holds.
    Snapshots,
    /// A piece a later daemon added.
    #[serde(other)]
    Unknown,
}

impl PieceId {
    /// Every piece, in report order.
    pub const ALL: [PieceId; 10] = [
        Self::Settings,
        Self::Kubeconfig,
        Self::Cluster,
        Self::ControlApi,
        Self::Atespace,
        Self::Credentials,
        Self::RouterIdentity,
        Self::Router,
        Self::RouterScope,
        Self::Snapshots,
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
            Self::Credentials => "credentials",
            Self::Snapshots => "snapshots",
            Self::Unknown => "unknown",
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
            Self::Credentials => "Credentials",
            Self::Snapshots => "Snapshots",
            Self::Unknown => "Other",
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
    /// The report for `pieces`, in [`PieceId::ALL`]'s order; a piece this
    /// build does not know goes after the others.
    pub fn from_pieces(atespace: String, mut pieces: Vec<CheckPiece>) -> Self {
        pieces.sort_by_key(|p| {
            PieceId::ALL
                .iter()
                .position(|id| *id == p.id)
                .unwrap_or(PieceId::ALL.len())
        });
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

    /// PRD #2662 M5c fix round 2 (A2): the report as a person is shown it,
    /// with the control and bidi characters in its text escaped
    /// ([`crate::untrusted_text::escape_control_and_bidi`]). Its sentences
    /// quote a kubeconfig's context and file names, a cluster's and a
    /// server's own words, so a hostile kubeconfig could otherwise drive the
    /// terminal that shows them. The CLI's rendering, the TUI's report view
    /// and the desktop's report all go through this; `--json` keeps the
    /// report as the daemon sent it.
    pub fn for_display(&self) -> Self {
        use crate::untrusted_text::escape_control_and_bidi as escape;
        Self {
            ok: self.ok,
            atespace: escape(&self.atespace),
            pieces: self
                .pieces
                .iter()
                .map(|piece| CheckPiece {
                    id: piece.id,
                    state: piece.state,
                    message: escape(&piece.message),
                    remedy: piece.remedy.as_deref().map(escape),
                    missing: piece.missing.iter().map(|key| escape(key)).collect(),
                })
                .collect(),
        }
    }
}

const SET: &str = "dot-agent-deck substrate set";

/// The `settings` piece's line when `size.disk` is set: Substrate v1.0.1
/// has no way to size an actor's durable volume, so the value does nothing
/// yet, and the check says so rather than let it read as applied.
pub const DISK_NOT_APPLIED: &str = "Every required setting is set. size.disk is not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default.";

/// The `settings` piece.
pub fn settings_piece(settings: &SubstrateSettings) -> CheckPiece {
    let missing = settings.missing_required();
    let problems = settings.problems();
    if missing.is_empty() && problems.is_empty() {
        if settings.size.disk.is_some() {
            return CheckPiece::pass(PieceId::Settings, DISK_NOT_APPLIED);
        }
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
        KubeError::Conflict(_) => "An object of the name the deck chose already exists, and the deck left it alone; test again (each test chooses a new name).".to_string(),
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
                format!(
                    "The control API at {address} answered with an error, so the token is not confirmed: {m}"
                ),
                format!(
                    "Check that control_api (`{SET} control_api <host:port>`) points at Substrate's control API; if it does, test again: the message above is the server's own."
                ),
            )
        }
    }
}

/// The `kubeconfig` piece's sentence when it passed: `using` names the file
/// (or the merged files), `credential` the kind of credential the context
/// gives ([`kube::Credential::kind`]).
pub fn kubeconfig_pass_message(using: &str, context: &str, credential: &str) -> String {
    format!("Using {using}, context {context}, with {credential}.")
}

/// The `cluster` piece's sentence when the API server at `server` answered
/// with its `version`.
pub fn cluster_pass_message(server: &str, version: &str) -> String {
    format!("The Kubernetes API at {server} answered (Kubernetes {version}).")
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

/// The `control_api` piece from the control API's answer to the first call
/// (reading the atespace), and the `atespace` piece when that answer leaves
/// nothing to check there. Success, or an answer the control API gives only
/// after it has authenticated the caller (no role on the atespace, or no
/// such atespace), proves the token was accepted; any other error (an
/// `Unimplemented` from another gRPC service, an `Internal`, a protocol
/// error) proves nothing about the token, so the piece fails and the
/// atespace is skipped.
pub fn control_verdict(
    answer: &Result<(), ControlError>,
    address: &str,
    principal: &str,
    minted: bool,
) -> (CheckPiece, Option<CheckPiece>) {
    match answer {
        Ok(()) | Err(ControlError::PermissionDenied(_) | ControlError::NotFound(_)) => (
            CheckPiece::pass(
                PieceId::ControlApi,
                control_pass_message(address, principal, minted),
            ),
            None,
        ),
        Err(e) => (
            control_failure(e, address),
            Some(CheckPiece::skipped(
                PieceId::Atespace,
                match e {
                    ControlError::Unreachable(_) | ControlError::Tls(_) => {
                        "Not checked: the control API is not reachable."
                    }
                    _ => "Not checked: the control API did not confirm the token.",
                },
            )),
        ),
    }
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
                "The router at {address} accepted the deck's identity: it answered {status} ({message}) to a CONNECT for a test actor that does not exist. That proves the identity and the route to the router, not that any actor is reachable."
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
            format!("The router at {address} did not confirm the deck's identity: {m}"),
            format!(
                "Check that router (`{SET} router <host:port>`) points at Substrate's router's CONNECT-TLS listener; if it does, test again: a 5xx is the router's own trouble."
            ),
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

/// The credential provider's namespace policy: the ConfigMap in
/// `ate-system` that says which namespaces' Secrets each atespace may use.
pub const NAMESPACE_POLICY: &str = "k8s-credential-provider-namespace-policy";

/// The key of [`NAMESPACE_POLICY`] that holds the policy.
pub const NAMESPACE_POLICY_KEY: &str = "namespace-policy.yaml";

/// What the check learned of the namespaces the deck's atespace may use
/// Secrets from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantFinding {
    /// The policy was read: these namespaces (none when the atespace is not
    /// listed, or there is no policy).
    Allowed(Vec<String>),
    /// The policy could not be read, for this reason.
    Unreadable(String),
    /// The check did not get as far as reading it, for this reason.
    NotChecked(String),
}

/// The namespaces `atespace` may use Secrets from in the policy text
/// `policy` ([`NAMESPACE_POLICY_KEY`]'s value): `policies`, each with an
/// `atespace` and its `allowedNamespaces`.
pub fn granted_namespaces(policy: &str, atespace: &str) -> Result<Vec<String>, String> {
    use yaml_rust2::{Yaml, YamlLoader};
    let docs = YamlLoader::load_from_str(policy)
        .map_err(|e| format!("its {NAMESPACE_POLICY_KEY} is not YAML: {e}"))?;
    let mut allowed = Vec::new();
    let Some(doc) = docs.first() else {
        return Ok(allowed);
    };
    let policies = match &doc["policies"] {
        Yaml::Array(policies) => policies.as_slice(),
        Yaml::BadValue | Yaml::Null => &[],
        _ => {
            return Err(format!(
                "its {NAMESPACE_POLICY_KEY} holds no list of policies"
            ));
        }
    };
    for entry in policies {
        if entry["atespace"].as_str() != Some(atespace) {
            continue;
        }
        if let Yaml::Array(namespaces) = &entry["allowedNamespaces"] {
            for namespace in namespaces.iter().filter_map(Yaml::as_str) {
                if !allowed.iter().any(|n| n == namespace) {
                    allowed.push(namespace.to_string());
                }
            }
        }
    }
    Ok(allowed)
}

/// Who a credential serves, as the check says it, with Claude Code signing
/// in as `sign_in` (PRD #2662 MD1).
fn serves(
    credential: super::credentials::Credential,
    sign_in: super::settings::ClaudeSignIn,
) -> &'static str {
    use super::credentials::Credential;
    use super::settings::ClaudeSignIn;
    match (credential, sign_in) {
        (Credential::AnthropicKey, ClaudeSignIn::ApiKey) => "Claude Code and OpenCode",
        (Credential::AnthropicKey, ClaudeSignIn::Subscription) => "OpenCode",
        (Credential::ClaudeToken, _) => {
            "Claude Code (subscription; whether Anthropic accepts the token is not checked)"
        }
        (Credential::OpenAiKey, _) => "Codex and OpenCode",
        (Credential::GitBasic | Credential::GitToken, _) => "every agent's git and gh",
    }
}

/// The `credentials` piece: each credential setting that names a Secret,
/// where that Secret is and which agents it serves, and whether the deck's
/// atespace may use Secrets in its namespace, as `grant` found. It fails when
/// Claude Code is to sign in with a subscription and no token Secret is
/// named (PRD #2662 MD1). No Secret is read: the line is built from the
/// settings and the policy, so a token Anthropic refuses passes here.
pub fn credentials_piece(
    settings: &SubstrateSettings,
    atespace: &str,
    grant: &GrantFinding,
) -> CheckPiece {
    use super::credentials::Credential;
    use super::settings::ClaudeSignIn;
    let id = PieceId::Credentials;
    let sign_in = super::settings::claude_sign_in(settings);
    let valid = |setting: &str| {
        settings
            .get(setting)
            .filter(|v| super::settings::validate_value(setting, v).is_ok())
            .map(str::to_string)
    };
    let mut named: Vec<(&str, String, Credential)> = Vec::new();
    // The token Secret when Claude Code signs in with an API key: named, but
    // given to nobody.
    let mut unused: Option<String> = None;
    for credential in Credential::ALL {
        let setting = credential.setting();
        if named.iter().any(|(s, ..)| *s == setting) {
            continue;
        }
        let Some(value) = valid(setting) else {
            continue;
        };
        if credential == Credential::ClaudeToken && sign_in == ClaudeSignIn::ApiKey {
            unused = Some(value);
            continue;
        }
        named.push((setting, value, credential));
    }
    let no_token = sign_in == ClaudeSignIn::Subscription && valid("claude_token_secret").is_none();
    // A token Secret named under api_key is set but serves nobody.
    let none = if unused.is_some() { "in use" } else { "set" };
    let unused_note = unused
        .map(|secret| {
            format!(" claude_token_secret ({secret}) is not used: claude_sign_in is api_key.")
        })
        .unwrap_or_default();
    if no_token {
        let serving: String = named
            .iter()
            .map(|(setting, secret, credential)| {
                format!(
                    "{setting} ({secret}) serves {}. ",
                    serves(*credential, sign_in)
                )
            })
            .collect();
        return CheckPiece::fail(
            id,
            format!(
                "{serving}Claude Code is set to sign in with a subscription, but claude_token_secret is not set, so Claude Code agents in Substrate start without a credential."
            ),
            format!(
                "Set it with `{SET} claude_token_secret <namespace/secret/key>`, or set claude_sign_in to api_key (`{SET} claude_sign_in api_key`)."
            ),
        );
    }
    if named.is_empty() {
        return CheckPiece::new(
            id,
            PieceState::Info,
            format!(
                "No credential Secret is {none}, so agents in Substrate get no model key or git token from the deck. Name one with `{SET} anthropic_key_secret <namespace/secret/key>` (or openai_key_secret, git_token_secret).{unused_note}"
            ),
        );
    }
    let lines: Vec<String> = named
        .iter()
        .map(|(setting, secret, credential)| {
            format!(
                "{setting} ({secret}) serves {}",
                serves(*credential, sign_in)
            )
        })
        .collect();
    let mut namespaces: Vec<&str> = Vec::new();
    for (_, secret, _) in &named {
        let namespace = secret.split('/').next().unwrap_or_default();
        if !namespaces.contains(&namespace) {
            namespaces.push(namespace);
        }
    }
    let serving = format!("{}.{unused_note}", lines.join("; "));
    let wanted = namespaces.join(", ");
    match grant {
        GrantFinding::Allowed(allowed) => {
            let missing: Vec<&str> = namespaces
                .iter()
                .copied()
                .filter(|n| !allowed.iter().any(|a| a == n))
                .collect();
            if missing.is_empty() {
                CheckPiece::pass(
                    id,
                    format!("{serving} Atespace {atespace} may use Secrets in {wanted}."),
                )
            } else {
                let missing = missing.join(", ");
                CheckPiece::fail(
                    id,
                    format!(
                        "{serving} Atespace {atespace} may not use Secrets in {missing}, so the credentials kept there are not given to its agents."
                    ),
                    format!(
                        "Ask the cluster's admin to list {missing} under atespace {atespace}'s allowedNamespaces in the {NAMESPACE_POLICY_KEY} of ConfigMap {}/{NAMESPACE_POLICY}, then restart deployment/k8s-credential-provider there.",
                        cluster::SYSTEM_NAMESPACE
                    ),
                )
            }
        }
        GrantFinding::Unreadable(why) | GrantFinding::NotChecked(why) => CheckPiece::new(
            id,
            PieceState::Info,
            format!(
                "{serving} The deck cannot tell whether atespace {atespace} may use Secrets in {wanted}: {why}."
            ),
        ),
    }
}

/// The `snapshots` piece: always a note.
pub fn snapshots_piece() -> CheckPiece {
    CheckPiece::new(
        PieceId::Snapshots,
        PieceState::Info,
        "A sleeping agent's snapshot holds its conversation, its files and its terminal, but no credential the deck gives through Secrets; whoever can read this cluster's snapshot storage can read it, and Substrate 1.0.1 does not encrypt it per agent. `dot-agent-deck docs substrate-credentials` says more.",
    )
}

/// The `credentials` piece's grant: the namespaces the deck's atespace may
/// use Secrets from, read from [`NAMESPACE_POLICY`] through `kube`. A policy
/// that does not exist grants nothing.
async fn read_grant(kube: &KubeClient, atespace: &str) -> GrantFinding {
    let path = format!(
        "/api/v1/namespaces/{}/configmaps/{NAMESPACE_POLICY}",
        cluster::SYSTEM_NAMESPACE
    );
    match kube
        .get(&path, "the credential provider's namespace policy")
        .await
    {
        Ok(map) => {
            let text = map["data"][NAMESPACE_POLICY_KEY].as_str().unwrap_or("");
            match granted_namespaces(text, atespace) {
                Ok(allowed) => GrantFinding::Allowed(allowed),
                Err(why) => GrantFinding::Unreadable(format!(
                    "{}/{NAMESPACE_POLICY} could not be read: {why}",
                    cluster::SYSTEM_NAMESPACE
                )),
            }
        }
        Err(KubeError::NotFound(_)) => GrantFinding::Allowed(Vec::new()),
        Err(e) => GrantFinding::Unreadable(format!(
            "{}/{NAMESPACE_POLICY} could not be read: {e}",
            cluster::SYSTEM_NAMESPACE
        )),
    }
}

/// Where the check reads the daemon's environment from.
#[derive(Debug, Clone, Default)]
pub struct CheckEnv {
    pub home: Option<PathBuf>,
    pub kubeconfig_env: Option<String>,
    /// On a deck installed in its cluster, the installation: what the check
    /// and the agents' actors reach the cluster with, in place of a
    /// kubeconfig.
    pub cluster: Option<Arc<ClusterDeck>>,
}

impl CheckEnv {
    /// The daemon's own environment.
    pub fn from_process() -> Self {
        Self {
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
            kubeconfig_env: std::env::var("KUBECONFIG").ok(),
            cluster: None,
        }
    }

    /// The environment of the daemon of a deck of this kind.
    pub fn for_deck(kind: &super::cluster_deck::DeckKind) -> Self {
        Self {
            cluster: kind.cluster().cloned(),
            ..Self::from_process()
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
    let mut pieces = vec![
        settings_piece(settings),
        scope_piece(&atespace),
        snapshots_piece(),
    ];
    let grant = std::sync::Mutex::new(GrantFinding::NotChecked(
        "the check did not reach the cluster".into(),
    ));
    run_within(CHECK_BUDGET, &resolved, env, &grant, &mut pieces).await;
    let grant = grant.into_inner().unwrap_or_else(|e| e.into_inner());
    pieces.push(credentials_piece(settings, &atespace, &grant));
    SubstrateTestReport::from_pieces(atespace, pieces)
}

/// The connection pieces, within `budget`: past it, the piece that was
/// running fails and the rest are skipped. Cancelling the pieces runs their
/// cleanup (the router identity's request is deleted on drop, in the
/// background), and a request whose delete had not answered is named in
/// the report with how to delete it by hand.
async fn run_within(
    budget: Duration,
    r: &Resolved,
    env: &CheckEnv,
    grant: &std::sync::Mutex<GrantFinding>,
    pieces: &mut Vec<CheckPiece>,
) {
    let outstanding = cluster::OutstandingRequest::default();
    if tokio::time::timeout(budget, run_connection(r, env, &outstanding, grant, pieces))
        .await
        .is_ok()
    {
        return;
    }
    out_of_time(budget, env.cluster.is_some(), pieces);
    if let Some(name) = outstanding.name() {
        note_unconfirmed_delete(pieces, &name);
    }
}

/// After [`out_of_time`]: the router identity's request `name` may still be
/// in the cluster, because the check stopped before its delete answered.
///
/// Nothing is added when the piece already names the request: its own
/// cleanup reported it ([`identity_report`]) before the check stopped, so
/// the warning and its remedy are there once (PR #2732 review).
pub fn note_unconfirmed_delete(pieces: &mut [CheckPiece], name: &str) {
    let Some(piece) = pieces.iter_mut().find(|p| p.id == PieceId::RouterIdentity) else {
        return;
    };
    if piece.message.contains(name) {
        return;
    }
    piece.message.push_str(&format!(
        " Its PodCertificateRequest {name} was still being deleted when the check stopped, so its deletion is unconfirmed; the daemon goes on deleting it in the background."
    ));
    let remedy = piece.remedy.take().unwrap_or_default();
    piece.remedy = Some(
        format!(
            "{remedy} If `kubectl -n {ns} get podcertificaterequest {name}` still finds it, {}",
            not_deleted_remedy(name),
            ns = cluster::SYSTEM_NAMESPACE
        )
        .trim()
        .to_string(),
    );
}

/// `pieces` completed after the check ran out of `budget`; `installed` on a
/// deck in its cluster, whose check reads no kubeconfig.
pub fn out_of_time(budget: Duration, installed: bool, pieces: &mut Vec<CheckPiece>) {
    use PieceId::*;
    let mut first = true;
    for id in [
        Kubeconfig,
        Cluster,
        ControlApi,
        Atespace,
        RouterIdentity,
        Router,
    ] {
        if pieces.iter().any(|p| p.id == id) || (installed && matches!(id, Kubeconfig | Cluster)) {
            continue;
        }
        pieces.push(if first {
            CheckPiece::fail(
                id,
                format!(
                    "The check stopped here: it did not finish within {}s.",
                    budget.as_secs()
                ),
                "Test again; if it keeps stopping here, check that what this piece reaches answers from the daemon's machine.",
            )
        } else {
            CheckPiece::skipped(id, "Not checked: the check ran out of time.")
        });
        first = false;
    }
}

/// Why [`off_runtime`] has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stalled {
    /// Every [`FILE_WORKERS`] slot stayed held by earlier reads.
    Busy,
    /// The work did not finish in time (it keeps its thread and its slot
    /// until it does, but the check goes on), or panicked.
    Unfinished,
}

impl Stalled {
    /// Why reading `what` has no answer, for the report.
    pub(super) fn reason(self, what: &str) -> String {
        let secs = FILE_TIMEOUT.as_secs();
        match self {
            Self::Busy => format!(
                "reading {what} could not start within {secs}s: earlier reads of credential files are still stuck (is a mount stalled?)"
            ),
            Self::Unfinished => format!("reading {what} did not finish within {secs}s"),
        }
    }
}

/// The slots every check's credential-file reads share.
pub(super) fn file_workers() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(FILE_WORKERS)))
}

/// `work` on a blocking thread, in one of the [`FILE_WORKERS`] slots,
/// waited for (the slot included) at most [`FILE_TIMEOUT`].
pub(super) async fn off_runtime<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stalled> {
    off_runtime_in(file_workers(), FILE_TIMEOUT, work).await
}

/// [`off_runtime`] with its slots and its limit given. The slot's permit is
/// moved into the blocking closure, so it is held until the work really
/// ends, not until the caller stops waiting.
async fn off_runtime_in<T: Send + 'static>(
    slots: &Arc<Semaphore>,
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Stalled> {
    let deadline = tokio::time::Instant::now() + limit;
    let permit = match tokio::time::timeout_at(deadline, slots.clone().acquire_owned()).await {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) | Err(_) => return Err(Stalled::Busy),
    };
    let job = tokio::task::spawn_blocking(move || {
        let _slot = permit;
        work()
    });
    match tokio::time::timeout_at(deadline, job).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(Stalled::Unfinished),
    }
}

fn skip_rest(pieces: &mut Vec<CheckPiece>, from: &[PieceId], why: &str) {
    for id in from {
        pieces.push(CheckPiece::skipped(*id, why));
    }
}

async fn run_connection(
    r: &Resolved,
    env: &CheckEnv,
    outstanding: &cluster::OutstandingRequest,
    grant: &std::sync::Mutex<GrantFinding>,
    pieces: &mut Vec<CheckPiece>,
) {
    use PieceId::*;
    if let Some(deck) = &env.cluster {
        return run_installed(r, deck, grant, pieces).await;
    }
    // Kubeconfig.
    let paths = kube::kubeconfig_paths(
        r.kubeconfig.as_deref(),
        env.kubeconfig_env.as_deref(),
        env.home.as_deref(),
    );
    if paths.is_empty() {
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
    }
    let named = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let loaded = {
        let paths = paths.clone();
        let context = r.context.clone();
        off_runtime(move || kube::load_kubeconfigs(&paths, context.as_deref()))
            .await
            .unwrap_or_else(|stalled| Err(KubeError::KubeconfigInvalid(stalled.reason(&named))))
    };
    let cfg = match loaded {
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
    let using = if paths.len() > 1 {
        format!("the KUBECONFIG files {named}, merged as kubectl merges them")
    } else {
        named
    };
    pieces.push(CheckPiece::pass(
        Kubeconfig,
        kubeconfig_pass_message(&using, &cfg.context, cfg.credential.kind()),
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
            cluster_pass_message(&cfg.server, &version),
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

    // PRD #2662 M5a: the namespaces the atespace may use Secrets from.
    let found = read_grant(&kube, &r.atespace).await;
    *grant.lock().unwrap_or_else(|e| e.into_inner()) = found;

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
    let (piece, identity) = identity_report(
        cluster::request_router_identity_tracked(&kube, IDENTITY_TIMEOUT, outstanding).await,
    );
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

/// The connection pieces of a deck installed in its cluster, which reads the
/// CA, its control API token and its router identity from the files the pod
/// mounts. The Kubernetes API is asked only for the credential provider's
/// grant, so its not answering fails none of them.
async fn run_installed(
    r: &Resolved,
    deck: &Arc<ClusterDeck>,
    grant: &std::sync::Mutex<GrantFinding>,
    pieces: &mut Vec<CheckPiece>,
) {
    use PieceId::*;
    let found = match deck.kubernetes().await {
        Ok(kube) => read_grant(&kube, &r.atespace).await,
        Err(why) => GrantFinding::Unreadable(format!(
            "{}/{NAMESPACE_POLICY} could not be read: {why}",
            cluster::SYSTEM_NAMESPACE
        )),
    };
    *grant.lock().unwrap_or_else(|e| e.into_inner()) = found;
    let files = {
        let deck = Arc::clone(deck);
        off_runtime(move || {
            (
                deck.substrate_ca(),
                deck.control_api_token(),
                deck.router_identity(),
            )
        })
        .await
        .unwrap_or_else(|stalled| {
            let why = stalled.reason("the deck's mounted files");
            (Err(why.clone()), Err(why.clone()), Err(why))
        })
    };
    let (ca, token, identity) = files;
    match (&ca, &token) {
        (Ok(ca), Ok(token)) => {
            let principal = token_subject(token).unwrap_or_else(|| "the deck's token".into());
            let address = &deck.install().control_api;
            control_answers(r, address, ca, token, &principal, false, pieces).await;
        }
        (Err(why), _) | (_, Err(why)) => {
            pieces.push(CheckPiece::fail(
                ControlApi,
                format!("{why}."),
                MOUNT_REMEDY,
            ));
            skip_rest(
                pieces,
                &[Atespace],
                "Not checked: the control API is not reachable.",
            );
        }
    }
    pieces.push(match &identity {
        Ok(_) => CheckPiece::pass(
            RouterIdentity,
            "The deck has its router certificate.".to_string(),
        ),
        Err(why) => CheckPiece::fail(RouterIdentity, format!("{why}."), MOUNT_REMEDY),
    });
    pieces.push(match (&identity, &ca, &r.router) {
        (_, _, None) => CheckPiece::skipped(Router, "Not checked: router is not set."),
        (Err(_), _, _) => CheckPiece::skipped(Router, "Not checked: there is no router identity."),
        (_, Err(_), _) => CheckPiece::skipped(
            Router,
            "Not checked: the cluster's CA for Substrate could not be read.",
        ),
        (Ok(id), Ok(ca), Some(address)) => match router::tls_config(ca, Some(id)) {
            Ok(config) => router_piece(
                address,
                &router::probe(address, &cluster::router_server_name(), config, &r.atespace).await,
            ),
            Err(m) => router_piece(address, &RouterProbe::Tls(m)),
        },
    });
}

/// Who the service account token `token` says it is (its `sub`), for the
/// report's sentences only: nothing is decided from it, and the token itself
/// is not repeated. `None` for a token that says nothing readable.
fn token_subject(token: &str) -> Option<String> {
    let claims = token.split('.').nth(1)?;
    let claims = base64::Engine::decode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        claims.as_bytes(),
    )
    .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
    let subject = kube::clean(claims["sub"].as_str()?, 200);
    (!subject.is_empty()).then_some(subject)
}

/// What to do about a file the pod should have mounted.
const MOUNT_REMEDY: &str = "The deck's pod mounts this file: check the pod's volumes and its events (kubectl describe pod), then test again.";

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
        Some(file) => {
            let read = {
                let file = file.clone();
                off_runtime(move || kube::read_regular_file(&file, kube::MAX_CREDENTIAL_BYTES))
                    .await
                    .unwrap_or_else(|stalled| {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            stalled.reason("it"),
                        ))
                    })
            };
            match read.map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string()) {
                Ok(t) if !t.is_empty() => (t, format!("the token in {}", file.display())),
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
            }
        }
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
    control_answers(
        r,
        address,
        ca,
        &token,
        &principal,
        r.token_file.is_none(),
        pieces,
    )
    .await;
}

/// The control API's and the atespace's pieces, from what the control API at
/// `address` answers to `token`. `minted` when the check minted it.
async fn control_answers(
    r: &Resolved,
    address: &str,
    ca: &[u8],
    token: &str,
    principal: &str,
    minted: bool,
    pieces: &mut Vec<CheckPiece>,
) {
    use PieceId::*;
    let mut control = match Control::connect(address, ca, token).await {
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
    let atespace = control.get_atespace(&r.atespace).await;
    let (piece, skipped) = control_verdict(&atespace, address, principal, minted);
    pieces.push(piece);
    if let Some(skipped) = skipped {
        pieces.push(skipped);
        return;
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
    pieces.push(atespace_piece(&r.atespace, principal, &finding));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `size.disk` the user set passes the settings piece, which says the
    /// value is not applied yet; without one the line is the plain pass.
    #[test]
    fn a_set_disk_size_is_reported_as_not_applied() {
        let mut settings = SubstrateSettings::default();
        for (k, v) in [
            ("control_api", "a:1"),
            ("router", "b:2"),
            (
                "image",
                "r/i@sha256:0000000000000000000000000000000000000000000000000000000000000000",
            ),
        ] {
            settings.apply(k, v).unwrap();
        }
        let plain = settings_piece(&settings);
        assert_eq!(plain.state, PieceState::Pass);
        assert!(!plain.message.contains("size.disk"), "{}", plain.message);
        settings.apply("size.disk", "50Gi").unwrap();
        let noted = settings_piece(&settings);
        assert_eq!(noted.state, PieceState::Pass);
        assert!(
            noted.message.contains("size.disk is not applied yet"),
            "{}",
            noted.message
        );
    }

    fn env_with(kubeconfig_env: Option<String>) -> CheckEnv {
        CheckEnv {
            home: None,
            kubeconfig_env,
            cluster: None,
        }
    }

    fn settings_with(pairs: &[(&str, &str)]) -> SubstrateSettings {
        let mut settings = SubstrateSettings::default();
        for (k, v) in pairs {
            settings.apply(k, v).unwrap();
        }
        settings
    }

    /// Only an answer the control API gives after authenticating the caller
    /// passes the `control_api` piece; an `Unimplemented` (another gRPC
    /// service at the address) or any other error fails it and skips the
    /// atespace, instead of blaming the atespace.
    #[test]
    fn only_an_answer_after_authentication_confirms_the_token() {
        for answer in [
            Ok(()),
            Err(ControlError::PermissionDenied("no role".into())),
            Err(ControlError::NotFound("no atespace".into())),
        ] {
            let (piece, skipped) = control_verdict(&answer, "h:1", "me", false);
            assert_eq!(piece.state, PieceState::Pass, "{answer:?}");
            assert!(skipped.is_none());
        }
        for (answer, why) in [
            (
                ControlError::Other("Unimplemented: unknown service".into()),
                "did not confirm the token",
            ),
            (
                ControlError::Other("Internal: boom".into()),
                "did not confirm the token",
            ),
            (
                ControlError::Unauthenticated("bad".into()),
                "did not confirm the token",
            ),
            (ControlError::Unreachable("refused".into()), "not reachable"),
        ] {
            let (piece, skipped) = control_verdict(&Err(answer.clone()), "h:1", "me", false);
            assert_eq!(piece.id, PieceId::ControlApi);
            assert_eq!(piece.state, PieceState::Fail, "{answer:?}");
            let skipped = skipped.expect("the atespace is skipped");
            assert_eq!(skipped.id, PieceId::Atespace);
            assert_eq!(skipped.state, PieceState::Skipped);
            assert!(
                skipped.message.contains(why),
                "{answer:?}: {}",
                skipped.message
            );
        }
        let (unimplemented, _) = control_verdict(
            &Err(ControlError::Other("Unimplemented: x".into())),
            "h:1",
            "me",
            false,
        );
        assert!(
            unimplemented.message.contains("token is not confirmed")
                && unimplemented
                    .remedy
                    .as_deref()
                    .unwrap_or_default()
                    .contains("control_api"),
            "{unimplemented:?}"
        );
    }

    /// A named pipe given as the kubeconfig is refused at once rather than
    /// read: the check answers, and does not wait on a writer.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_named_pipe_as_the_kubeconfig_fails_its_piece_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let fifo = dir.path().join("kubeconfig");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let settings = settings_with(&[("kubeconfig", fifo.to_str().unwrap())]);
        let report = tokio::time::timeout(
            Duration::from_secs(5),
            run(&settings, "abcdefgh", &env_with(None)),
        )
        .await
        .expect("the check answered");
        let piece = report.piece(PieceId::Kubeconfig).unwrap();
        assert_eq!(piece.state, PieceState::Fail);
        assert!(piece.message.contains("not a regular file"), "{piece:?}");
    }

    /// With no kubeconfig setting, every file the daemon's `KUBECONFIG`
    /// names is read and merged, and the piece says so.
    #[tokio::test]
    async fn several_kubeconfig_files_are_merged_and_named() {
        let dir = crate::test_temp::tempdir().unwrap();
        let contexts = dir.path().join("contexts");
        let clusters = dir.path().join("clusters");
        std::fs::write(
            &contexts,
            "current-context: dev\ncontexts:\n- name: dev\n  context: {cluster: c}\n",
        )
        .unwrap();
        std::fs::write(
            &clusters,
            "clusters:\n- name: c\n  cluster: {server: \"https://127.0.0.1:9\"}\n",
        )
        .unwrap();
        let sep = kube::KUBECONFIG_SEPARATOR;
        let missing = dir.path().join("missing");
        let env = env_with(Some(format!(
            "{}{sep}{}{sep}{}",
            contexts.display(),
            missing.display(),
            clusters.display()
        )));
        let report = run(&SubstrateSettings::default(), "abcdefgh", &env).await;
        let piece = report.piece(PieceId::Kubeconfig).unwrap();
        assert_eq!(piece.state, PieceState::Pass, "{piece:?}");
        assert!(
            piece.message.contains("merged as kubectl merges them")
                && piece.message.contains("context dev"),
            "{piece:?}"
        );

        let none = env_with(Some(format!(
            "{}{sep}{}",
            missing.display(),
            missing.display()
        )));
        let report = run(&SubstrateSettings::default(), "abcdefgh", &none).await;
        let piece = report.piece(PieceId::Kubeconfig).unwrap();
        assert_eq!(piece.state, PieceState::Fail);
        assert!(
            piece.message.contains("there is no kubeconfig at"),
            "{piece:?}"
        );
    }

    /// The check stops within its budget: the piece still running fails and
    /// names the budget, and every later piece is skipped.
    #[tokio::test]
    async fn a_check_that_runs_out_of_its_budget_reports_where_it_stopped() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((conn, _)) = listener.accept().await {
                held.push(conn);
            }
        });
        let dir = crate::test_temp::tempdir().unwrap();
        let kubeconfig = dir.path().join("config");
        std::fs::write(
            &kubeconfig,
            format!(
                "current-context: dev\ncontexts:\n- name: dev\n  context: {{cluster: c}}\nclusters:\n- name: c\n  cluster: {{server: \"https://{addr}\"}}\n"
            ),
        )
        .unwrap();
        let settings = settings_with(&[("kubeconfig", kubeconfig.to_str().unwrap())]);
        let resolved = super::super::settings::resolve(&settings, "abcdefgh", None);
        let mut pieces = Vec::new();
        // The cluster piece never finishes (the server accepts and holds), so
        // the budget only has to outlast the kubeconfig read before it: 300 ms
        // did not on a loaded box during a full `cargo test-fast`, failing the
        // Kubeconfig piece by the budget instead.
        tokio::time::timeout(
            Duration::from_secs(15),
            run_within(
                Duration::from_secs(3),
                &resolved,
                &env_with(None),
                &std::sync::Mutex::new(GrantFinding::NotChecked("not reached".into())),
                &mut pieces,
            ),
        )
        .await
        .expect("the budget bounded the check");
        let state = |id| pieces.iter().find(|p| p.id == id).map(|p| p.state);
        assert_eq!(state(PieceId::Kubeconfig), Some(PieceState::Pass));
        let cluster = pieces.iter().find(|p| p.id == PieceId::Cluster).unwrap();
        assert_eq!(cluster.state, PieceState::Fail);
        assert!(
            cluster.message.contains("The check stopped here"),
            "{cluster:?}"
        );
        for id in [
            PieceId::ControlApi,
            PieceId::Atespace,
            PieceId::RouterIdentity,
            PieceId::Router,
        ] {
            assert_eq!(state(id), Some(PieceState::Skipped), "{id:?}");
        }
    }

    /// A check that stopped while its router identity request was still
    /// being deleted names the request, says its deletion is unconfirmed,
    /// and gives the command that deletes it by hand.
    #[test]
    fn a_check_out_of_time_names_a_request_whose_delete_is_unconfirmed() {
        let mut pieces = vec![
            CheckPiece::pass(PieceId::Kubeconfig, "ok"),
            CheckPiece::pass(PieceId::Cluster, "ok"),
            CheckPiece::pass(PieceId::ControlApi, "ok"),
            CheckPiece::pass(PieceId::Atespace, "ok"),
        ];
        out_of_time(CHECK_BUDGET, false, &mut pieces);
        note_unconfirmed_delete(&mut pieces, "dot-agent-deck-0123456789abcdef");
        let piece = pieces
            .iter()
            .find(|p| p.id == PieceId::RouterIdentity)
            .unwrap();
        assert_eq!(piece.state, PieceState::Fail);
        assert!(
            piece.message.contains("The check stopped here"),
            "{piece:?}"
        );
        assert!(
            piece.message.contains("dot-agent-deck-0123456789abcdef")
                && piece.message.contains("unconfirmed"),
            "{piece:?}"
        );
        let remedy = piece.remedy.clone().unwrap_or_default();
        assert!(
            remedy.contains(
                "kubectl -n ate-system delete podcertificaterequest dot-agent-deck-0123456789abcdef"
            ),
            "{remedy}"
        );
    }

    /// A check whose identity request's delete timed out, and which then
    /// ran out of its budget, names the request and its remedy once
    /// (PR #2732 review).
    #[test]
    fn a_request_already_reported_is_not_named_twice() {
        let name = "dot-agent-deck-0123456789abcdef";
        let left = NotDeleted {
            name: name.into(),
            error: super::super::kube::KubeError::Unreachable(
                "its deletion was not confirmed within 10s; the deck goes on deleting it in the background".into(),
            ),
        };
        let mut pieces = vec![
            CheckPiece::pass(PieceId::Kubeconfig, "ok"),
            CheckPiece::pass(PieceId::Cluster, "ok"),
            CheckPiece::pass(PieceId::ControlApi, "ok"),
            CheckPiece::pass(PieceId::Atespace, "ok"),
            identity_piece(Duration::from_millis(40), Some(&left)),
        ];
        out_of_time(CHECK_BUDGET, false, &mut pieces);
        note_unconfirmed_delete(&mut pieces, name);
        let piece = pieces
            .iter()
            .find(|p| p.id == PieceId::RouterIdentity)
            .unwrap();
        assert_eq!(piece.message.matches(name).count(), 1, "{piece:?}");
        let remedy = piece.remedy.clone().unwrap_or_default();
        assert_eq!(
            remedy
                .matches("kubectl -n ate-system delete podcertificaterequest")
                .count(),
            1,
            "{remedy}"
        );
    }

    /// Reads that outlive their deadline keep their slot until they really
    /// end: retried checks cannot start more blocked reads than there are
    /// slots, they report that earlier reads are stuck, and a slot frees up
    /// once its read ends.
    #[tokio::test]
    async fn timed_out_reads_cannot_pile_up_past_the_slots() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let slots = Arc::new(Semaphore::new(1));
        let started = Arc::new(AtomicUsize::new(0));
        let (release, stuck) = std::sync::mpsc::channel::<()>();
        let stuck = Arc::new(std::sync::Mutex::new(stuck));
        let limit = Duration::from_millis(100);
        let mut answers = Vec::new();
        for _ in 0..4 {
            let started = started.clone();
            let stuck = stuck.clone();
            answers.push(
                off_runtime_in(&slots, limit, move || {
                    started.fetch_add(1, Ordering::SeqCst);
                    let _ = stuck.lock().unwrap().recv();
                })
                .await,
            );
        }
        assert_eq!(answers[0], Err(Stalled::Unfinished));
        assert!(
            answers[1..].iter().all(|a| *a == Err(Stalled::Busy)),
            "{answers:?}"
        );
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "a retry started another blocked read"
        );
        assert!(Stalled::Busy.reason("x").contains("still stuck"));

        release.send(()).unwrap();
        let answer = off_runtime_in(&slots, Duration::from_secs(5), || 7).await;
        assert_eq!(answer, Ok(7));
    }

    #[test]
    fn the_clients_wait_longer_than_the_check_runs() {
        assert!(super::super::TEST_TIMEOUT > CHECK_BUDGET + FILE_TIMEOUT);
    }
}

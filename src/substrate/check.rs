//! PRD #2662: the connection check — `dot-agent-deck substrate test`, and the
//! clients' **Test connection** — naming each piece of a cluster deck's
//! Substrate connection, its state, and what to do about it.
//!
//! The pieces, in the order the check reports them ([`PieceId::ALL`]):
//!
//! 1. `settings`: every stored value is valid; each that is not is named.
//! 2. `control_api`: Substrate's control API answered over verified TLS and
//!    accepted the token.
//! 3. `atespace`: the deck's atespace exists and the deck may create and
//!    manage actors in it (the editor role), checked by asking to create an
//!    actor template that Substrate refuses as invalid
//!    ([`super::control::Control::can_edit`]).
//! 4. `credentials`: which agents each row of the credentials list serves, and
//!    whether the credential provider's namespace policy lets the deck's
//!    atespace use the Secrets' namespaces, read from the ConfigMap and never
//!    from a Secret; a note when it cannot tell.
//! 5. `router_identity`: the deck's pod has its router certificate.
//! 6. `router`: the router accepted that identity.
//! 7. `router_scope`: always reported, as information: that identity reaches
//!    every actor in the cluster, not only this deck's.
//! 8. `snapshots`: always a note: what a sleeping agent's snapshot holds.
//! 9. `certificate_requests` (PRD #2662 M9b): whether the deck's own account
//!    may request certificates cluster-wide, in its own namespace, in
//!    `ate-system` or where its credentials' Secrets are, asked with
//!    SelfSubjectAccessReviews. Such a grant lets the deck pass as any part
//!    of Substrate, so it is a warning by name; it does not stop agents from
//!    starting.
//!
//! A piece whose input is missing, or whose earlier piece failed, is
//! `skipped` and says why. The report is built from names, addresses, paths,
//! the check's own sentences and the messages the cluster and Substrate
//! answered; the tokens, keys and certificates the check holds are not put in
//! it. The check changes no deck setting and starts no actor.
//!
//! The verdict functions ([`settings_piece`], [`control_failure`],
//! [`atespace_piece`], [`router_piece`], [`scope_piece`]) are pure, so the
//! wording and the states are tested without a cluster; [`run`] connects the
//! pieces.

use crate::cluster_deck_cli::Target;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::Semaphore;

use serde::{Deserialize, Serialize};

use super::cluster_deck::ClusterDeck;
use super::control::{Control, ControlError, SYSTEM_NAMESPACE};
use super::credential_list::CredentialList;
use super::kube::{self, KubeClient, KubeError};
use super::router::{self, RouterIdentity, RouterProbe};
use super::settings::{Resolved, SubstrateSettings};

/// How long reading the files the deck's pod mounts may take, waiting for a
/// free [`FILE_WORKERS`] slot included. The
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
    /// PRD #2662 M9b: whether the deck's account may request certificates.
    CertificateRequests,
    /// A piece a later daemon added.
    #[serde(other)]
    Unknown,
}

impl PieceId {
    /// Every piece, in report order.
    pub const ALL: [PieceId; 9] = [
        Self::Settings,
        Self::ControlApi,
        Self::Atespace,
        Self::Credentials,
        Self::CertificateRequests,
        Self::RouterIdentity,
        Self::Router,
        Self::RouterScope,
        Self::Snapshots,
    ];

    /// Its id as the JSON and the CLI write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::ControlApi => "control_api",
            Self::Atespace => "atespace",
            Self::RouterIdentity => "router_identity",
            Self::Router => "router",
            Self::RouterScope => "router_scope",
            Self::Credentials => "credentials",
            Self::Snapshots => "snapshots",
            Self::CertificateRequests => "certificate_requests",
            Self::Unknown => "unknown",
        }
    }
    /// A short name for people.
    pub fn label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::ControlApi => "Control API",
            Self::Atespace => "Atespace",
            Self::RouterIdentity => "Router identity",
            Self::Router => "Router",
            Self::RouterScope => "Router identity's reach",
            Self::Credentials => "Credentials",
            Self::Snapshots => "Snapshots",
            Self::CertificateRequests => "Certificate requests",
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
    /// PRD #2662 M9b: it works, but something about it needs a person: the
    /// message says what. Agents still start. A client from before this
    /// state cannot read a report that carries it; no release has such a
    /// client, since the Substrate surface is not released yet.
    Warn,
    /// A state this build does not know, from a newer deck: read as a note
    /// ([`PieceState::Info`]), so a report that carries one is still read.
    #[serde(other)]
    Unknown,
}

/// One piece's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckPiece {
    pub id: PieceId,
    pub state: PieceState,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

impl CheckPiece {
    fn new(id: PieceId, state: PieceState, message: impl Into<String>) -> Self {
        Self {
            id,
            state,
            message: message.into(),
            remedy: None,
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
        let ok = pieces.iter().all(|p| {
            matches!(
                p.state,
                PieceState::Pass | PieceState::Info | PieceState::Warn | PieceState::Unknown
            )
        });
        Self {
            ok,
            atespace,
            pieces,
        }
    }

    /// The report of the deck of `target`, as that deck's client shows it:
    /// each command in it is pointed at the deck's cluster
    /// ([`Target::pointed_with_note`]). The report itself names no cluster,
    /// which the deck cannot know as the client does.
    pub fn for_cluster(&self, target: &Target) -> Self {
        let mut report = self.clone();
        for piece in &mut report.pieces {
            piece.message = target.pointed_with_note(&piece.message);
            piece.remedy = piece
                .remedy
                .as_deref()
                .map(|remedy| target.pointed_with_note(remedy));
        }
        report
    }

    /// PRD #2662 M5c fix round 2 (A2): the report as a person is shown it,
    /// with the control and bidi characters in its text escaped
    /// ([`crate::untrusted_text::escape_control_and_bidi`]). Its sentences
    /// can hold text from outside the deck (a token's subject, a certificate's
    /// names, Substrate's reason for a refusal), which could otherwise drive
    /// the terminal that shows them. The CLI's rendering goes through this, and the TUI's
    /// report view and the desktop's report through [`Self::for_person`]; `--json` keeps the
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
                })
                .collect(),
        }
    }

    /// [`Self::for_display`] for the TUI and the desktop app, which only a
    /// person reads: Substrate's words without their frame. The CLI keeps it,
    /// as an agent can be given a command's output.
    pub fn for_person(&self) -> Self {
        use crate::untrusted_text::without_substrate_frame as plain;
        let mut report = self.for_display();
        for piece in &mut report.pieces {
            piece.message = plain(&piece.message);
            piece.remedy = piece.remedy.as_deref().map(plain);
        }
        report
    }
}

const SET: &str = "dot-agent-deck substrate set";

/// The `settings` piece.
pub fn settings_piece(settings: &SubstrateSettings) -> CheckPiece {
    let problems = settings.problems();
    let Some(first) = problems.first().and_then(|p| p.split(':').next()) else {
        return CheckPiece::pass(PieceId::Settings, "Every setting is valid.");
    };
    CheckPiece::fail(
        PieceId::Settings,
        format!("Not valid: {}.", problems.join("; ")),
        format!("Set each one with `{SET} <key> <value>`, e.g. `{SET} {first} <value>`."),
    )
}

/// What to do about a file the pod should have mounted.
const MOUNT_REMEDY: &str = "The deck's pod mounts this file: check the pod's volumes and its events (kubectl describe pod), then test again.";

/// A control API failure, as the `control_api` piece reports it.
pub fn control_failure(error: &ControlError, address: &str) -> CheckPiece {
    let id = PieceId::ControlApi;
    match error {
        ControlError::Unreachable(m) => CheckPiece::fail(
            id,
            format!("The control API at {address} did not answer: {m}"),
            "Check that Substrate's control API is running and that the deck's pod can reach it; the deck got this address when it was installed.",
        ),
        ControlError::Tls(m) => CheckPiece::fail(
            id,
            format!("TLS to the control API at {address} failed: {m}"),
            "Check that the address the deck was installed with is Substrate's control API and not another service.",
        ),
        ControlError::Unauthenticated(m) => CheckPiece::fail(
            id,
            format!("The control API refused the token: {m}"),
            MOUNT_REMEDY,
        ),
        ControlError::PermissionDenied(m)
        | ControlError::NotFound(m)
        | ControlError::NoRoom(m)
        | ControlError::Other(m) => CheckPiece::fail(
            id,
            format!(
                "The control API at {address} answered with an error, so the token is not confirmed: {m}"
            ),
            "Check that the address the deck was installed with is Substrate's control API; if it is, test again.",
        ),
    }
}

/// The `control_api` piece's sentence when it passed, authenticating as
/// `principal`.
pub fn control_pass_message(address: &str, principal: &str) -> String {
    format!(
        "The control API at {address} answered over verified TLS, authenticating as {principal}."
    )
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
) -> (CheckPiece, Option<CheckPiece>) {
    match answer {
        Ok(()) | Err(ControlError::PermissionDenied(_) | ControlError::NotFound(_)) => (
            CheckPiece::pass(
                PieceId::ControlApi,
                control_pass_message(address, principal),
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
        "Ask the cluster's Substrate admin to create atespace {atespace} (`kubectl ate create atespace {atespace}`) and grant {principal} the editor role on it."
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
            "Test again.",
        ),
    }
}

/// The `router_identity` piece: whether the deck could read its router
/// certificate.
pub fn identity_piece(identity: &Result<RouterIdentity, String>) -> CheckPiece {
    let id = PieceId::RouterIdentity;
    match identity {
        Ok(_) => CheckPiece::pass(id, "The deck has its router certificate."),
        Err(why) => CheckPiece::fail(id, format!("{why}."), MOUNT_REMEDY),
    }
}

/// The `router` piece; `spiffe_id` is the deck's own identity
/// ([`RouterIdentity::spiffe_id`]).
pub fn router_piece(address: &str, probe: &RouterProbe, spiffe_id: Option<&str>) -> CheckPiece {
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
                "The Substrate install must allow the deck's identity{} (ate-setup's --ingress-allowed-spiffe-ids); check too that the address the deck was installed with is the router's CONNECT-TLS listener.",
                named(spiffe_id)
            ),
        ),
        RouterProbe::Unreachable(m) => CheckPiece::fail(
            id,
            format!("The router at {address} did not answer: {m}"),
            "Check that Substrate's router is running and that the deck's pod can reach its CONNECT-TLS listener (port 8444); the deck got this address when it was installed.",
        ),
        RouterProbe::Tls(m) => CheckPiece::fail(
            id,
            format!("TLS to the router at {address} failed: {m}"),
            "Check that the address the deck was installed with is the CONNECT-TLS listener of Substrate's router and not another service.",
        ),
        RouterProbe::Unexpected(m) => CheckPiece::fail(
            id,
            format!("The router at {address} did not confirm the deck's identity: {m}"),
            "Check that the address the deck was installed with is the CONNECT-TLS listener of Substrate's router; if it is, test again: a 5xx is the router's own trouble.",
        ),
    }
}

/// ` (<spiffe id>)`, or nothing when the certificate carries none or was not
/// read.
fn named(spiffe_id: Option<&str>) -> String {
    spiffe_id.map(|id| format!(" ({id})")).unwrap_or_default()
}

/// The `router_scope` piece: always information. `spiffe_id` is the deck's
/// own identity ([`RouterIdentity::spiffe_id`]).
pub fn scope_piece(atespace: &str, spiffe_id: Option<&str>) -> CheckPiece {
    CheckPiece::new(
        PieceId::RouterScope,
        PieceState::Info,
        format!(
            "The router identity{} reaches every actor in the cluster, in every atespace, not only this deck's ({atespace}): Substrate's router checks the identity, not the atespace. Whoever can read the files of the deck's pod can use it.",
            named(spiffe_id)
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
    /// listed, or there is no policy), each for every Secret in it.
    Allowed(Vec<String>),
    /// The policy was read, and at least one of the atespace's grants admits
    /// only the Secrets a `secretSelector` picks: each grant as written. A
    /// Secret is admitted when any one grant for its namespace admits it.
    Selective(Vec<NamespaceGrant>),
    /// The policy could not be read, for this reason.
    Unreadable(String),
    /// The check did not get as far as reading it, for this reason.
    NotChecked(String),
}

/// Which Secrets in a namespace one grant admits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSelector {
    /// Those carrying every one of these labels.
    Labels(std::collections::BTreeMap<String, String>),
    /// A selector this check does not evaluate, such as `matchExpressions`.
    NotEvaluated,
}

/// One namespace one policy entry grants an atespace, and which of its
/// Secrets: every one when `selector` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceGrant {
    pub namespace: String,
    pub selector: Option<SecretSelector>,
}

impl NamespaceGrant {
    /// Whether this grant admits a Secret in `namespace` labelled `labels`;
    /// `None` when its selector is not evaluated.
    pub fn admits(
        &self,
        namespace: &str,
        labels: &std::collections::BTreeMap<String, String>,
    ) -> Option<bool> {
        if self.namespace != namespace {
            return Some(false);
        }
        match &self.selector {
            None => Some(true),
            Some(SecretSelector::Labels(wanted)) => {
                Some(wanted.iter().all(|(k, v)| labels.get(k) == Some(v)))
            }
            Some(SecretSelector::NotEvaluated) => None,
        }
    }
}

/// Whether any of `grants` admits a Secret in `namespace` labelled `labels`,
/// as the credential provider decides (any one grant is enough); `None`
/// when none admits it and one whose selector is not evaluated might.
pub fn admitted(
    grants: &[NamespaceGrant],
    namespace: &str,
    labels: &std::collections::BTreeMap<String, String>,
) -> Option<bool> {
    let mut unknown = false;
    for grant in grants {
        match grant.admits(namespace, labels) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => unknown = true,
        }
    }
    if unknown { None } else { Some(false) }
}

/// The namespaces `atespace` may use Secrets from in the policy text
/// `policy` ([`NAMESPACE_POLICY_KEY`]'s value): `policies`, each with an
/// `atespace` and its `allowedNamespaces`, whatever Secret selector a grant
/// carries ([`namespace_grants`] keeps them).
pub fn granted_namespaces(policy: &str, atespace: &str) -> Result<Vec<String>, String> {
    let mut allowed: Vec<String> = Vec::new();
    for grant in namespace_grants(policy, atespace)? {
        if !allowed.contains(&grant.namespace) {
            allowed.push(grant.namespace);
        }
    }
    Ok(allowed)
}

/// What `policy` grants `atespace`, as [`GrantFinding::Allowed`] when no
/// grant carries a Secret selector, otherwise [`GrantFinding::Selective`].
pub fn grant_finding(policy: &str, atespace: &str) -> Result<GrantFinding, String> {
    let grants = namespace_grants(policy, atespace)?;
    if grants.iter().any(|g| g.selector.is_some()) {
        return Ok(GrantFinding::Selective(grants));
    }
    let mut allowed: Vec<String> = Vec::new();
    for grant in grants {
        if !allowed.contains(&grant.namespace) {
            allowed.push(grant.namespace);
        }
    }
    Ok(GrantFinding::Allowed(allowed))
}

/// Each namespace each policy entry for `atespace` grants in `policy`, with
/// the entry's `secretSelector`: `matchLabels` is evaluated, anything else
/// in it is [`SecretSelector::NotEvaluated`].
pub fn namespace_grants(policy: &str, atespace: &str) -> Result<Vec<NamespaceGrant>, String> {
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
        let selector = match &entry["secretSelector"] {
            Yaml::BadValue | Yaml::Null => None,
            Yaml::Hash(fields) => {
                let mut labels = std::collections::BTreeMap::new();
                let mut evaluated = true;
                for (field, value) in fields {
                    match (field.as_str(), value) {
                        (Some("matchLabels"), Yaml::Hash(pairs)) => {
                            for (k, v) in pairs {
                                match (k.as_str(), v.as_str()) {
                                    (Some(k), Some(v)) => {
                                        labels.insert(k.to_string(), v.to_string());
                                    }
                                    _ => evaluated = false,
                                }
                            }
                        }
                        (Some("matchLabels"), Yaml::Null) => {}
                        (Some("matchExpressions"), Yaml::Array(e)) if e.is_empty() => {}
                        _ => evaluated = false,
                    }
                }
                Some(if evaluated {
                    SecretSelector::Labels(labels)
                } else {
                    SecretSelector::NotEvaluated
                })
            }
            _ => Some(SecretSelector::NotEvaluated),
        };
        if let Yaml::Array(namespaces) = &entry["allowedNamespaces"] {
            for namespace in namespaces.iter().filter_map(Yaml::as_str) {
                allowed.push(NamespaceGrant {
                    namespace: namespace.to_string(),
                    selector: selector.clone(),
                });
            }
        }
    }
    Ok(allowed)
}

/// The `credentials` piece: each row of the deck's credentials list, where
/// its Secret is and which agents it serves, and whether the deck's atespace
/// may use Secrets in its namespace, as `grant` found. No Secret is read: the
/// line is built from the list and the policy, so a token a provider refuses
/// passes here.
pub fn credentials_piece(
    list: &CredentialList,
    atespace: &str,
    grant: &GrantFinding,
) -> CheckPiece {
    let id = PieceId::Credentials;
    if list.rows().is_empty() {
        return CheckPiece::new(
            id,
            PieceState::Info,
            "The deck was installed with no credentials, so agents in Substrate get no model key or git token from it. The list is set at install: give `dot-agent-deck cluster-deck prepare` a --credential for each, then install the deck's chart again with the values file it writes.",
        );
    }
    let lines: Vec<String> = list.rows().iter().map(|row| list.describe(row)).collect();
    let serving = format!(
        "{}. Whether a provider accepts them is not checked.",
        lines.join("; ")
    );
    let namespaces = list.namespaces();
    let wanted = namespaces.join(", ");
    // The namespaces granted for every Secret, and those granted only for
    // the Secrets a selector picks.
    let (open, selective): (Vec<&str>, Vec<&str>) = match grant {
        GrantFinding::Allowed(allowed) => {
            (allowed.iter().map(String::as_str).collect(), Vec::new())
        }
        GrantFinding::Selective(grants) => (
            grants
                .iter()
                .filter(|g| g.selector.is_none())
                .map(|g| g.namespace.as_str())
                .collect(),
            grants
                .iter()
                .filter(|g| g.selector.is_some())
                .map(|g| g.namespace.as_str())
                .collect(),
        ),
        GrantFinding::Unreadable(why) | GrantFinding::NotChecked(why) => {
            return CheckPiece::new(
                id,
                PieceState::Info,
                format!(
                    "{serving} The deck cannot tell whether atespace {atespace} may use Secrets in {wanted}: {}.",
                    why.trim_end_matches('.')
                ),
            );
        }
    };
    let missing: Vec<&str> = namespaces
        .iter()
        .map(String::as_str)
        .filter(|n| !open.contains(n) && !selective.contains(n))
        .collect();
    let selected: Vec<&str> = namespaces
        .iter()
        .map(String::as_str)
        .filter(|n| !open.contains(n) && selective.contains(n))
        .collect();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        return CheckPiece::fail(
            id,
            format!(
                "{serving} Atespace {atespace} may not use Secrets in {missing}, so the credentials kept there are not given to its agents."
            ),
            format!(
                "Ask the cluster's admin to list {missing} under atespace {atespace}'s allowedNamespaces in the {NAMESPACE_POLICY_KEY} of ConfigMap {}/{NAMESPACE_POLICY}, then restart deployment/k8s-credential-provider there.",
                SYSTEM_NAMESPACE
            ),
        );
    }
    if !selected.is_empty() {
        // The deck reads no Secret, so it cannot tell whether its Secrets
        // carry the labels a selector asks for.
        return CheckPiece::new(
            id,
            PieceState::Info,
            format!(
                "{serving} Atespace {atespace} may use only the Secrets in {} that the Substrate owner's secretSelector picks; whether the deck's Secrets carry its labels is not checked here. `dot-agent-deck cluster-deck verify` checks them.",
                selected.join(", ")
            ),
        );
    }
    CheckPiece::pass(
        id,
        format!("{serving} Atespace {atespace} may use Secrets in {wanted}."),
    )
}

/// The `snapshots` piece: always a note.
pub fn snapshots_piece() -> CheckPiece {
    CheckPiece::new(
        PieceId::Snapshots,
        PieceState::Info,
        "A sleeping agent's snapshot holds its conversation, its files and its terminal, but no credential the deck gives through Secrets; whoever can read this cluster's snapshot storage can read it, and Substrate 1.0.1 does not encrypt it per agent. `dot-agent-deck docs substrate-credentials` says more.",
    )
}

/// PRD #2662 M9b: where the `certificate_requests` piece asks, and what.
const CERTIFICATE_RESOURCES: [(&str, &str); 2] = [
    ("podcertificaterequests", "PodCertificateRequests"),
    ("certificatesigningrequests", "CertificateSigningRequests"),
];

/// What the `certificate_requests` piece found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateFinding {
    /// Every place was asked.
    Checked {
        /// Each place the account may request certificates, in words
        /// (`cluster-wide (CertificateSigningRequests)`).
        found: Vec<String>,
        /// The namespaces asked beside the deck's own and Substrate's: those
        /// of its credentials' Secrets.
        secrets: Vec<String>,
    },
    /// A question went unanswered, for this reason.
    Unknown(String),
}

/// The `certificate_requests` piece from what was found.
pub fn certificate_piece(finding: &CertificateFinding) -> CheckPiece {
    let id = PieceId::CertificateRequests;
    match finding {
        CertificateFinding::Checked { found, secrets } if found.is_empty() => {
            let mut places = vec![
                "cluster-wide".to_string(),
                "in this deck's namespace".to_string(),
            ];
            places.extend(
                std::iter::once(SYSTEM_NAMESPACE)
                    .chain(secrets.iter().map(String::as_str))
                    .map(|namespace| format!("in {namespace}")),
            );
            let last = places.pop().unwrap_or_default();
            CheckPiece::pass(id, format!("not allowed {} or {last}.", places.join(", ")))
        }
        CertificateFinding::Checked { found: places, .. } => CheckPiece::new(
            id,
            PieceState::Warn,
            format!(
                "this deck's account may request certificates {}, which lets it pass as any part of Substrate. Ask your cluster's administrator to remove that permission.",
                and_list(places)
            ),
        ),
        CertificateFinding::Unknown(why) => CheckPiece::new(
            id,
            PieceState::Warn,
            format!("could not be checked: {}.", why.trim_end_matches('.')),
        ),
    }
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// PRD #2662 M9b review P2-6: the certificate-request line of the newest
/// survey that finished, at the deck's start or on a readiness check since,
/// with that survey's number. Its warning is listed with the Substrate
/// settings' problems ([`certificate_warning`]), which both clients show, so
/// nobody has to run the check to see it.
static LATEST_CERTIFICATES: std::sync::Mutex<Option<(u64, CheckPiece)>> =
    std::sync::Mutex::new(None);

/// The number the next certificate survey takes.
static NEXT_SURVEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A certificate survey, numbered in the order surveys began (M9b recheck
/// P2-3): its finding is kept only if no survey that began after it has
/// already been kept, so a survey that started before the cluster's
/// permissions changed cannot replace what a later one found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Survey(u64);

impl Survey {
    /// Number a survey that begins now.
    pub fn begin() -> Self {
        Self(NEXT_SURVEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Keep `piece` as `survey`'s finding, unless a later survey's is kept.
fn record_certificates(survey: Survey, piece: &CheckPiece) {
    let mut latest = LATEST_CERTIFICATES
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if latest.as_ref().is_some_and(|(kept, _)| *kept > survey.0) {
        return;
    }
    *latest = Some((survey.0, piece.clone()));
}

/// The certificate-request warning the deck found last, as the Substrate
/// settings list it: `None` when its last finding was not a warning, or it
/// has not checked yet.
pub fn certificate_warning() -> Option<String> {
    LATEST_CERTIFICATES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|(_, piece)| piece)
        .filter(|piece| piece.state == PieceState::Warn)
        .map(|piece| format!("{}: {}", piece.id.label(), piece.message))
}

/// PRD #2662 M9b review P2-6: the check a deck in a cluster runs when it
/// starts, as the design asks, without waiting for a readiness check. Its
/// finding is kept for [`certificate_warning`] and a warning is logged. It
/// stops nothing: agents start whatever it finds.
///
/// Every step is bounded: the mounted CA and token are read within
/// [`super::cluster_deck::KUBERNETES_FILES_TIMEOUT`] on a thread that holds
/// nothing when the daemon exits, and each request to the Kubernetes API has
/// the client's own timeout. A read that does not finish is a warning that
/// the permissions could not be checked.
pub async fn check_certificate_requests_at_start(deck: Arc<ClusterDeck>) {
    let survey = Survey::begin();
    let finding = match deck.kubernetes().await {
        Ok(kube) => {
            let secrets = deck.install().credentials.namespaces();
            let namespace = kube.service_account_namespace();
            read_certificate_grants(&kube, namespace.as_deref(), &secrets).await
        }
        Err(why) => {
            CertificateFinding::Unknown(format!("the deck cannot reach the Kubernetes API: {why}"))
        }
    };
    record_certificate_finding(survey, &finding);
}

/// Keep `finding` as `survey`'s ([`record_certificates`]), and log it when
/// it is a warning.
fn record_certificate_finding(survey: Survey, finding: &CertificateFinding) -> CheckPiece {
    let piece = certificate_piece(finding);
    if piece.state == PieceState::Warn {
        tracing::warn!(message = %piece.message, "Certificate requests");
    }
    record_certificates(survey, &piece);
    piece
}

/// Ask the Kubernetes API, as the deck's own account, whether it may create
/// certificate requests cluster-wide, in `namespace`, in `ate-system` and in
/// each of `secrets`, its credentials' namespaces.
pub async fn read_certificate_grants(
    kube: &KubeClient,
    namespace: Option<&str>,
    secrets: &[String],
) -> CertificateFinding {
    let Some(namespace) = namespace else {
        return CertificateFinding::Unknown(
            "the deck's Kubernetes token does not say which namespace the deck is in".into(),
        );
    };
    let secrets: Vec<String> = secrets
        .iter()
        .filter(|s| *s != namespace && *s != SYSTEM_NAMESPACE)
        .cloned()
        .collect();
    let mut places: Vec<(Option<&str>, String)> = vec![
        (None, "cluster-wide".to_string()),
        (
            Some(namespace),
            format!("in this deck's namespace {namespace}"),
        ),
        (Some(SYSTEM_NAMESPACE), format!("in {SYSTEM_NAMESPACE}")),
    ];
    places.extend(
        secrets
            .iter()
            .map(|s| (Some(s.as_str()), format!("in {s}"))),
    );
    let mut found = Vec::new();
    for (scope, place) in &places {
        let mut kinds = Vec::new();
        for (resource, kind) in CERTIFICATE_RESOURCES {
            // A CertificateSigningRequest is cluster-scoped: only the
            // cluster-wide question means anything for it.
            if scope.is_some() && resource == "certificatesigningrequests" {
                continue;
            }
            let review = serde_json::json!({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectAccessReview",
                "spec": {"resourceAttributes": {
                    "group": "certificates.k8s.io",
                    "resource": resource,
                    "verb": "create",
                    "namespace": scope.unwrap_or(""),
                }},
            });
            let answer = kube
                .post(
                    "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
                    &review,
                    &format!("asking whether the deck may create {kind} {place}"),
                )
                .await;
            match answer {
                Ok(answer) => {
                    let status = &answer["status"];
                    // PRD #2662 M9b audit L3: a "no" that comes with an
                    // evaluation error is not a no: an authorizer could not
                    // answer, and may say yes once it can.
                    let evaluation_error = status["evaluationError"]
                        .as_str()
                        .filter(|error| !error.trim().is_empty());
                    match (status["allowed"].as_bool(), evaluation_error) {
                        (Some(true), _) => kinds.push(kind),
                        (Some(false), None) => {}
                        (Some(false), Some(error)) => {
                            return CertificateFinding::Unknown(format!(
                                "the Kubernetes API could not decide whether the deck may create {kind} {place}; Kubernetes said: {}",
                                crate::untrusted_text::escape_control_and_bidi(error.trim())
                            ));
                        }
                        (None, _) => {
                            return CertificateFinding::Unknown(format!(
                                "the Kubernetes API's answer to whether the deck may create {kind} {place} says neither yes nor no"
                            ));
                        }
                    }
                }
                Err(e) => return CertificateFinding::Unknown(e.to_string()),
            }
        }
        if !kinds.is_empty() {
            found.push(format!("{place} ({})", kinds.join(", ")));
        }
    }
    CertificateFinding::Checked { found, secrets }
}

/// The `credentials` piece's grant: the namespaces the deck's atespace may
/// use Secrets from, read from [`NAMESPACE_POLICY`] through `kube`. A policy
/// that does not exist grants nothing.
async fn read_grant(kube: &KubeClient, atespace: &str) -> GrantFinding {
    let path = format!(
        "/api/v1/namespaces/{}/configmaps/{NAMESPACE_POLICY}",
        SYSTEM_NAMESPACE
    );
    match kube
        .get(&path, "the credential provider's namespace policy")
        .await
    {
        Ok(map) => {
            let text = map["data"][NAMESPACE_POLICY_KEY].as_str().unwrap_or("");
            match grant_finding(text, atespace) {
                Ok(finding) => finding,
                Err(why) => GrantFinding::Unreadable(format!(
                    "{}/{NAMESPACE_POLICY} could not be read: {why}",
                    SYSTEM_NAMESPACE
                )),
            }
        }
        Err(KubeError::NotFound(_)) => GrantFinding::Allowed(Vec::new()),
        Err(e) => GrantFinding::Unreadable(format!(
            "{}/{NAMESPACE_POLICY} could not be read: {e}",
            SYSTEM_NAMESPACE
        )),
    }
}

/// What the connection pieces learned for the pieces beside them, kept when
/// the check runs out of time.
struct Learned {
    grant: GrantFinding,
    /// PRD #2662 M9b: whether the deck may request certificates.
    certificates: CertificateFinding,
    /// The deck's own identity, once its certificate was read.
    spiffe_id: Option<String>,
}

/// Run the whole check for `settings` on `deck`.
pub async fn run(settings: &SubstrateSettings, deck: &Arc<ClusterDeck>) -> SubstrateTestReport {
    let survey = Survey::begin();
    let resolved = super::settings::resolve(settings, deck.install());
    let atespace = resolved.atespace.clone();
    let mut pieces = vec![settings_piece(settings), snapshots_piece()];
    let learned = std::sync::Mutex::new(Learned {
        grant: GrantFinding::NotChecked("the check did not reach the cluster".into()),
        certificates: CertificateFinding::Unknown("the check did not reach the cluster".into()),
        spiffe_id: None,
    });
    run_within(CHECK_BUDGET, &resolved, deck, &learned, &mut pieces).await;
    let learned = learned.into_inner().unwrap_or_else(|e| e.into_inner());
    pieces.push(scope_piece(&atespace, learned.spiffe_id.as_deref()));
    pieces.push(credentials_piece(
        &deck.install().credentials,
        &atespace,
        &learned.grant,
    ));
    pieces.push(record_certificate_finding(survey, &learned.certificates));
    SubstrateTestReport::from_pieces(atespace, pieces)
}

/// The connection pieces, within `budget`: past it, the piece that was
/// running fails and the rest are skipped.
async fn run_within(
    budget: Duration,
    r: &Resolved,
    deck: &Arc<ClusterDeck>,
    learned: &std::sync::Mutex<Learned>,
    pieces: &mut Vec<CheckPiece>,
) {
    if tokio::time::timeout(budget, run_connection(r, deck, learned, pieces))
        .await
        .is_err()
    {
        out_of_time(budget, pieces);
    }
}

/// `pieces` completed after the check ran out of `budget`.
fn out_of_time(budget: Duration, pieces: &mut Vec<CheckPiece>) {
    use PieceId::*;
    let mut first = true;
    for id in [ControlApi, Atespace, RouterIdentity, Router] {
        if pieces.iter().any(|p| p.id == id) {
            continue;
        }
        pieces.push(if first {
            CheckPiece::fail(
                id,
                format!(
                    "The check stopped here: it did not finish within {}s.",
                    budget.as_secs()
                ),
                "Test again; if it keeps stopping here, check that what this piece reaches answers from the deck's pod.",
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

/// The connection pieces: the deck reads the CA, its control API token and
/// its router identity from the files its pod mounts. The Kubernetes API is
/// asked only for the credential provider's grant, so its not answering fails
/// none of them.
async fn run_connection(
    r: &Resolved,
    deck: &Arc<ClusterDeck>,
    learned: &std::sync::Mutex<Learned>,
    pieces: &mut Vec<CheckPiece>,
) {
    use PieceId::*;
    let (found, certificates) = match deck.kubernetes().await {
        Ok(kube) => (
            read_grant(&kube, &r.atespace).await,
            read_certificate_grants(
                &kube,
                kube.service_account_namespace().as_deref(),
                &deck.install().credentials.namespaces(),
            )
            .await,
        ),
        Err(why) => (
            GrantFinding::Unreadable(format!(
                "{}/{NAMESPACE_POLICY} could not be read: {why}",
                SYSTEM_NAMESPACE
            )),
            CertificateFinding::Unknown(format!("the deck cannot reach the Kubernetes API: {why}")),
        ),
    };
    {
        let mut learned = learned.lock().unwrap_or_else(|e| e.into_inner());
        learned.grant = found;
        learned.certificates = certificates;
    }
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
    let spiffe_id = identity.as_ref().ok().and_then(|id| id.spiffe_id());
    learned
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .spiffe_id
        .clone_from(&spiffe_id);
    match (&ca, &token) {
        (Ok(ca), Ok(token)) => {
            let principal = token_subject(token).unwrap_or_else(|| "the deck's token".into());
            control_pieces(r, ca, token, &principal, pieces).await;
        }
        (Err(why), _) | (_, Err(why)) => {
            pieces.push(CheckPiece::fail(
                ControlApi,
                format!("{why}."),
                MOUNT_REMEDY,
            ));
            pieces.push(CheckPiece::skipped(
                Atespace,
                "Not checked: the control API is not reachable.",
            ));
        }
    }
    pieces.push(identity_piece(&identity));
    pieces.push(match (&identity, &ca) {
        (Err(_), _) => CheckPiece::skipped(Router, "Not checked: there is no router identity."),
        (_, Err(_)) => CheckPiece::skipped(
            Router,
            "Not checked: the cluster's CA for Substrate could not be read.",
        ),
        (Ok(id), Ok(ca)) => match router::tls_config(ca, Some(id)) {
            Ok(config) => router_piece(
                &r.router,
                &router::probe(
                    &r.router,
                    &router::router_server_name(),
                    config,
                    &r.atespace,
                )
                .await,
                spiffe_id.as_deref(),
            ),
            Err(m) => router_piece(&r.router, &RouterProbe::Tls(m), None),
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

/// The control API's and the atespace's pieces, from what the control API
/// answers to `token`.
async fn control_pieces(
    r: &Resolved,
    ca: &[u8],
    token: &str,
    principal: &str,
    pieces: &mut Vec<CheckPiece>,
) {
    use PieceId::*;
    let address = &r.control_api;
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
    let (piece, skipped) = control_verdict(&atespace, address, principal);
    pieces.push(piece);
    if let Some(skipped) = skipped {
        pieces.push(skipped);
        return;
    }
    let finding = match atespace {
        Err(e) => AtespaceFinding::Failed(e),
        Ok(()) => match control.actor_names(&r.atespace).await {
            Err(e) => AtespaceFinding::Failed(e),
            Ok(actors) => match control.can_edit(&r.atespace).await {
                Ok(editor) => AtespaceFinding::Found {
                    actors: actors.len(),
                    editor,
                },
                Err(e) => AtespaceFinding::Failed(e),
            },
        },
    };
    pieces.push(atespace_piece(&r.atespace, principal, &finding));
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// A Kubernetes API that answers each SelfSubjectAccessReview with
    /// `allowed(resource, namespace)`, or with 403 when that is `None`.
    async fn access_reviews(
        allowed: impl Fn(&str, &str) -> Option<bool> + Send + Sync + 'static,
    ) -> KubeClient {
        access_review_statuses(move |resource, namespace| {
            allowed(resource, namespace).map(|yes| serde_json::json!({"allowed": yes}))
        })
        .await
    }

    /// [`access_reviews`], answering each review's whole `status`.
    async fn access_review_statuses(
        allowed: impl Fn(&str, &str) -> Option<serde_json::Value> + Send + Sync + 'static,
    ) -> KubeClient {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let allowed = Arc::new(allowed);
        tokio::spawn(async move {
            while let Ok((mut conn, _)) = listener.accept().await {
                let allowed = Arc::clone(&allowed);
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    let body = loop {
                        let n = conn.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break body.to_string();
                            }
                        }
                    };
                    let review: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let attributes = &review["spec"]["resourceAttributes"];
                    assert_eq!(attributes["verb"], "create");
                    assert_eq!(attributes["group"], "certificates.k8s.io");
                    let reply = match allowed(
                        attributes["resource"].as_str().unwrap(),
                        attributes["namespace"].as_str().unwrap(),
                    ) {
                        Some(status) => {
                            let body = serde_json::json!({"status": status}).to_string();
                            format!(
                                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        None => "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    };
                    let _ = conn.write_all(reply.as_bytes()).await;
                    let _ = conn.shutdown().await;
                });
            }
        });
        KubeClient::with(
            reqwest::Client::builder().no_proxy(),
            format!("http://{addr}"),
            "token".into(),
        )
        .unwrap()
    }

    /// Scenario: The deck asks the Kubernetes API whether its account may request certificates cluster-wide, in its own namespace, in ate-system and where its credentials' Secrets are, against an API that says no everywhere, one that allows PodCertificateRequests in ate-system and CertificateSigningRequests cluster-wide, one that refuses the question, and with no namespace known. No everywhere is an ok line; each yes is a warning naming every place found and telling the reader to ask the administrator to remove it; a refused or impossible question is a warning that it could not be checked, with the reason. No warning makes the report fail.
    #[spec("substrate/check/007")]
    #[tokio::test]
    async fn check_007_certificate_requests_warn_for_each_answer() {
        let none = access_reviews(|_, _| Some(false)).await;
        let finding = read_certificate_grants(&none, Some("team-a"), &[]).await;
        assert_eq!(
            finding,
            CertificateFinding::Checked {
                found: Vec::new(),
                secrets: Vec::new()
            }
        );
        let piece = certificate_piece(&finding);
        assert_eq!(piece.state, PieceState::Pass);
        assert_eq!(crate::substrate::piece_mark(piece.state), "ok  ");
        assert_eq!(
            piece.message,
            "not allowed cluster-wide, in this deck's namespace or in ate-system."
        );
        let secrets = ["dad-secrets".to_string(), "team-a".to_string()];
        let finding = read_certificate_grants(&none, Some("team-a"), &secrets).await;
        assert_eq!(
            certificate_piece(&finding).message,
            "not allowed cluster-wide, in this deck's namespace, in ate-system or in dad-secrets."
        );
        let there = access_reviews(|resource, namespace| {
            Some(resource == "podcertificaterequests" && namespace == "dad-secrets")
        })
        .await;
        let finding = read_certificate_grants(&there, Some("team-a"), &secrets).await;
        let piece = certificate_piece(&finding);
        assert_eq!(piece.state, PieceState::Warn);
        assert!(
            piece
                .message
                .contains("in dad-secrets (PodCertificateRequests)"),
            "{}",
            piece.message
        );

        let some = access_reviews(|resource, namespace| {
            Some(matches!(
                (resource, namespace),
                ("podcertificaterequests", "ate-system") | ("certificatesigningrequests", "")
            ))
        })
        .await;
        let piece = certificate_piece(&read_certificate_grants(&some, Some("team-a"), &[]).await);
        assert_eq!(piece.state, PieceState::Warn);
        assert_eq!(
            piece.message,
            "this deck's account may request certificates cluster-wide (CertificateSigningRequests) and in ate-system (PodCertificateRequests), which lets it pass as any part of Substrate. Ask your cluster's administrator to remove that permission."
        );
        assert_eq!(crate::substrate::piece_mark(piece.state), "warn");
        let own = access_reviews(|resource, namespace| {
            Some(resource == "podcertificaterequests" && namespace == "team-a")
        })
        .await;
        let piece = certificate_piece(&read_certificate_grants(&own, Some("team-a"), &[]).await);
        assert!(
            piece
                .message
                .contains("in this deck's namespace team-a (PodCertificateRequests)"),
            "{}",
            piece.message
        );

        let refused = access_reviews(|_, _| None).await;
        let piece =
            certificate_piece(&read_certificate_grants(&refused, Some("team-a"), &[]).await);
        assert_eq!(piece.state, PieceState::Warn);
        assert!(
            piece.message.starts_with("could not be checked: "),
            "{}",
            piece.message
        );
        assert!(
            piece.message.contains("403 (Forbidden)"),
            "{}",
            piece.message
        );
        let piece = certificate_piece(&read_certificate_grants(&none, None, &[]).await);
        assert_eq!(
            piece.message,
            "could not be checked: the deck's Kubernetes token does not say which namespace the deck is in."
        );

        let report = SubstrateTestReport::from_pieces("a".into(), vec![piece]);
        assert!(report.ok, "a warning does not stop agents from starting");
        assert_eq!(PieceId::CertificateRequests.label(), "Certificate requests");
        assert_eq!(
            PieceId::CertificateRequests.as_str(),
            "certificate_requests"
        );
    }

    /// Scenario: The deck asks whether its account may request certificates, against a Kubernetes API that answers not allowed but with an evaluation error (a webhook authorizer that was down, a role that could not be resolved), and with text holding a terminal escape. The line is a warning that the question could not be checked, quoting Kubernetes' error as text and never as an ok line saying it is not allowed.
    #[spec("substrate/check/008")]
    #[tokio::test]
    async fn check_008_an_access_review_that_could_not_be_evaluated_is_not_a_no() {
        let failing = access_review_statuses(|resource, namespace| {
            Some(
                if resource == "podcertificaterequests" && namespace == "ate-system" {
                    serde_json::json!({
                        "allowed": false,
                        "evaluationError": "webhook authorizer unavailable\u{1b}[2J",
                    })
                } else {
                    serde_json::json!({"allowed": false})
                },
            )
        })
        .await;
        let finding = read_certificate_grants(&failing, Some("team-a"), &[]).await;
        let piece = certificate_piece(&finding);
        assert_eq!(piece.state, PieceState::Warn, "{}", piece.message);
        assert!(
            piece.message.starts_with("could not be checked: "),
            "{}",
            piece.message
        );
        assert!(
            piece.message.contains("webhook authorizer unavailable"),
            "{}",
            piece.message
        );
        assert!(!piece.message.contains('\u{1b}'), "{}", piece.message);

        // An evaluation error beside a yes is still a yes.
        let allowed_anyway = access_review_statuses(|resource, namespace| {
            let csr = resource == "certificatesigningrequests" && namespace.is_empty();
            Some(if csr {
                serde_json::json!({"allowed": true, "evaluationError": "one authorizer failed"})
            } else {
                serde_json::json!({"allowed": false})
            })
        })
        .await;
        let piece =
            certificate_piece(&read_certificate_grants(&allowed_anyway, Some("team-a"), &[]).await);
        assert_eq!(piece.state, PieceState::Warn);
        assert!(
            piece
                .message
                .contains("cluster-wide (CertificateSigningRequests)"),
            "{}",
            piece.message
        );
    }

    /// Scenario: The deck's startup survey of its certificate permissions begins, then the cluster's administrator grants it CertificateSigningRequests cluster-wide and a connection check runs, finding the grant. The startup survey, which read the cluster before the change, finishes last with nothing found. The warning stays listed, because the newer check's finding is kept; a survey begun after both replaces it.
    #[spec("substrate/check/010")]
    #[tokio::test]
    async fn check_010_an_older_survey_does_not_replace_a_newer_ones_finding() {
        let before = access_reviews(|_, _| Some(false)).await;
        let after = access_reviews(|resource, namespace| {
            Some(resource == "certificatesigningrequests" && namespace.is_empty())
        })
        .await;
        let startup = Survey::begin();
        let found_at_start = read_certificate_grants(&before, Some("team-a"), &[]).await;
        let manual = Survey::begin();
        record_certificate_finding(
            manual,
            &read_certificate_grants(&after, Some("team-a"), &[]).await,
        );
        let warning = certificate_warning().expect("the newer check's warning is listed");
        assert!(
            warning.starts_with(
                "Certificate requests: this deck's account may request certificates cluster-wide"
            ),
            "{warning}"
        );
        record_certificate_finding(startup, &found_at_start);
        assert_eq!(
            certificate_warning(),
            Some(warning),
            "the older survey's finding was not kept"
        );
        let later = Survey::begin();
        record_certificate_finding(
            later,
            &read_certificate_grants(&before, Some("team-a"), &[]).await,
        );
        assert_eq!(
            certificate_warning(),
            None,
            "a later survey's finding is kept"
        );
    }

    /// A piece state this build does not know, from a newer deck, is read as
    /// a note, so the report that carries it is still read.
    #[test]
    fn a_state_from_a_newer_deck_is_read_as_a_note() {
        let piece: CheckPiece = serde_json::from_value(serde_json::json!({
            "id": "credentials",
            "state": "brand_new_state",
            "message": "m",
        }))
        .unwrap();
        assert_eq!(piece.state, PieceState::Unknown);
        assert_eq!(crate::substrate::piece_mark(piece.state), "note");
    }

    /// Scenario: The check runs on a deck whose mounted router certificate carries its own pod's namespace and service account, with nothing answering at any address. The line on what the router identity reaches names that identity; with a certificate that carries no SPIFFE ID, it names none.
    #[tokio::test]
    async fn the_check_names_the_identity_in_the_decks_own_certificate() {
        use super::super::cluster_deck::{ROUTER_IDENTITY_FILE, cluster_deck_files};
        let dir = crate::test_temp::tempdir().unwrap();
        cluster_deck_files::write(
            dir.path(),
            &format!(
                "control_api = \"127.0.0.1:1\"\nrouter = \"127.0.0.1:1\"\natespace = \"deck-1\"\n\
                 kubernetes_api = \"https://127.0.0.1:1\"\n{}",
                super::super::cluster_deck::fixture::INSTALL_TAIL
            ),
        );
        let deck = Arc::new(ClusterDeck::load(dir.path()).unwrap());
        let scope = async || {
            run(&SubstrateSettings::default(), &deck)
                .await
                .pieces
                .into_iter()
                .find(|p| p.id == PieceId::RouterScope)
                .unwrap()
                .message
        };
        let named = format!(
            "The router identity ({}) reaches",
            cluster_deck_files::SPIFFE_ID
        );
        let message = scope().await;
        assert!(message.starts_with(&named), "{message}");

        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(vec!["deck.test".to_string()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let identity = RouterIdentity {
            chain: vec![cert.der().to_vec()],
            key_pkcs8: key.serialize_der(),
        };
        assert_eq!(identity.spiffe_id(), None);
        std::fs::remove_file(dir.path().join(ROUTER_IDENTITY_FILE)).unwrap();
        let message = scope().await;
        assert!(
            message.starts_with("The router identity reaches"),
            "{message}"
        );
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
            let (piece, skipped) = control_verdict(&answer, "h:1", "me");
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
            let (piece, skipped) = control_verdict(&Err(answer.clone()), "h:1", "me");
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
        );
        assert!(
            unimplemented.message.contains("token is not confirmed"),
            "{unimplemented:?}"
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
        let deck =
            super::super::cluster_deck::fixture::with_control_api(dir.path(), &addr.to_string());
        let resolved =
            super::super::settings::resolve(&SubstrateSettings::default(), deck.install());
        let mut pieces = Vec::new();
        // The control API accepts and never answers, so its piece never
        // finishes.
        tokio::time::timeout(
            Duration::from_secs(15),
            run_within(
                Duration::from_secs(3),
                &resolved,
                &deck,
                &std::sync::Mutex::new(Learned {
                    grant: GrantFinding::NotChecked("not reached".into()),
                    certificates: CertificateFinding::Unknown("not reached".into()),
                    spiffe_id: None,
                }),
                &mut pieces,
            ),
        )
        .await
        .expect("the budget bounded the check");
        let state = |id| pieces.iter().find(|p| p.id == id).map(|p| p.state);
        let control = pieces.iter().find(|p| p.id == PieceId::ControlApi).unwrap();
        assert_eq!(control.state, PieceState::Fail);
        assert!(
            control.message.contains("The check stopped here"),
            "{control:?}"
        );
        for id in [PieceId::Atespace, PieceId::RouterIdentity, PieceId::Router] {
            assert_eq!(state(id), Some(PieceState::Skipped), "{id:?}");
        }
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

    /// A grant's Secret selector is kept: `matchLabels` is evaluated, any
    /// other selector is not, and any one grant admitting a Secret is
    /// enough. The deck's own check, which reads no Secret, does not say a
    /// selected Secret may be used.
    #[test]
    fn a_secret_selector_is_kept_and_any_grant_admits() {
        let atespace = "dot-agent-deck-k7m2q4xa";
        let policy = format!(
            "policies:\n- atespace: {atespace}\n  allowedNamespaces: [keys]\n  secretSelector:\n    matchLabels: {{app: deck}}\n- atespace: {atespace}\n  allowedNamespaces: [keys, more]\n  secretSelector:\n    matchExpressions: [{{key: app, operator: Exists}}]\n- atespace: other\n  allowedNamespaces: [keys]\n"
        );
        let grants = namespace_grants(&policy, atespace).unwrap();
        assert_eq!(grants.len(), 3);
        assert_eq!(
            granted_namespaces(&policy, atespace).unwrap(),
            ["keys", "more"]
        );
        let labels = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(
            admitted(&grants, "keys", &labels(&[("app", "deck")])),
            Some(true)
        );
        assert_eq!(
            admitted(&grants, "keys", &labels(&[])),
            None,
            "the expression might admit it"
        );
        assert_eq!(
            admitted(&grants[..1], "keys", &labels(&[("app", "x")])),
            Some(false)
        );
        assert_eq!(admitted(&grants, "elsewhere", &labels(&[])), Some(false));
        assert!(matches!(
            grant_finding(&policy, atespace).unwrap(),
            GrantFinding::Selective(_)
        ));
        let open = format!("policies:\n- atespace: {atespace}\n  allowedNamespaces: [keys]\n");
        assert_eq!(
            grant_finding(&open, atespace).unwrap(),
            GrantFinding::Allowed(vec!["keys".into()])
        );

        let list =
            crate::substrate::credential_list::listed(&[("anthropic", "keys/anthropic/api-key")]);
        let piece = credentials_piece(&list, atespace, &grant_finding(&policy, atespace).unwrap());
        assert_eq!(piece.state, PieceState::Info, "{piece:?}");
        assert!(
            piece.message.contains(
                "only the Secrets in keys that the Substrate owner's secretSelector picks"
            ),
            "{piece:?}"
        );
        let piece = credentials_piece(&list, atespace, &grant_finding(&open, atespace).unwrap());
        assert_eq!(piece.state, PieceState::Pass, "{piece:?}");
    }
}

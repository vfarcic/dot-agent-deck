//! PRD #2662: the deck's client for Substrate's control API (gRPC on TLS,
//! `api.ate-system.svc:443` inside the cluster).
//!
//! The server's certificate is verified against Substrate's CA
//! ([`super::cluster_deck::ClusterDeck::substrate_ca`]) for the Service's DNS
//! name, whatever address the daemon dials, and only then is the bearer token sent: it is
//! never put on an unverified channel.

use crate::agent_link::transport::HostEnd;
use std::time::Duration;

use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};

use super::ateapi_v1 as api;
use crate::agent_link::transport::BoxFuture;

/// Substrate's system namespace.
pub const SYSTEM_NAMESPACE: &str = "ate-system";

/// The DNS name on the control API's certificate: its Service's.
pub fn control_api_server_name() -> String {
    format!("api.{SYSTEM_NAMESPACE}.svc")
}

/// How long one control API call may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// The actor template name the editor probe sends. The probe sends a
/// template with no container, which Substrate v1.0.1 refuses as invalid
/// after it has checked the caller may create templates, so it creates
/// nothing there; should a Substrate accept it, [`Control::can_edit`] deletes
/// it again and reports a failed delete.
pub const EDITOR_PROBE_TEMPLATE: &str = "dot-agent-deck-editor-probe";

/// Why a control API call failed, classified for the connection check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// Nothing answered at the address.
    Unreachable(String),
    /// TLS failed: the server's certificate was not trusted.
    Tls(String),
    /// The token was refused.
    Unauthenticated(String),
    /// The caller lacks the permission.
    PermissionDenied(String),
    /// The atespace (or other resource) does not exist.
    NotFound(String),
    /// No worker has room for the actor.
    NoRoom(String),
    /// Any other answer.
    Other(String),
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Unreachable(s)
            | Self::Tls(s)
            | Self::Unauthenticated(s)
            | Self::PermissionDenied(s)
            | Self::NotFound(s)
            | Self::NoRoom(s)
            | Self::Other(s) => s,
        };
        f.write_str(text)
    }
}

/// Classify a gRPC status. Pure. `connection` is what broke the connection, as
/// the deck's own side saw it, and is quoted for a code that can mean that; it
/// is empty when the server answered. What the server wrote beside the code is
/// never passed here: it can repeat the request, its token included
/// ([`BearerToken::error`] shows it for the codes that explain a refusal).
pub fn classify_status(code: tonic::Code, connection: &str) -> ControlError {
    let named = match code {
        // What the deck's own time limit on a call reads as, too.
        tonic::Code::Cancelled => "Cancelled: the call was cancelled or ran out of time".into(),
        _ => format!("{code:?}: {}", code.description()),
    };
    match code {
        tonic::Code::Unauthenticated => ControlError::Unauthenticated(named),
        tonic::Code::PermissionDenied => ControlError::PermissionDenied(named),
        tonic::Code::NotFound => ControlError::NotFound(named),
        tonic::Code::Unavailable | tonic::Code::DeadlineExceeded => {
            let connection = super::kube::clean(connection, 300);
            let lower = connection.to_ascii_lowercase();
            if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake")
            {
                ControlError::Tls(connection)
            } else if connection.is_empty() {
                ControlError::Unreachable(named)
            } else {
                ControlError::Unreachable(connection)
            }
        }
        _ => ControlError::Other(format!(
            "{named}; the log of Substrate's control API (namespace {SYSTEM_NAMESPACE}) may say why"
        )),
    }
}

/// The longest explanation of Substrate's an error repeats, in characters:
/// room for two or three of the faults v1.0.1 lists for one template.
const EXPLANATION_LIMIT: usize = 600;

/// What an error shows where the server repeated the deck's token.
const TOKEN_PLACEHOLDER: &str = "<the deck's token>";

/// Whether a refusal with `code` is one Substrate words for its caller and
/// the user can act on: a template or an actor it will not create, something
/// the request names that is missing, no capacity, a quota. Not
/// `Unauthenticated` or `PermissionDenied`, and not `Internal`, which carries
/// whatever error text reached Substrate (its `internal/apierror`, v1.0.1).
fn explains_a_refusal(code: tonic::Code) -> bool {
    use tonic::Code;
    matches!(
        code,
        Code::InvalidArgument | Code::FailedPrecondition | Code::ResourceExhausted | Code::NotFound
    )
}

/// PRD #2662 M9e: whether a call that failed with `code` was answered by
/// Substrate, so that what it asked for was refused. A call that ran out of
/// time or was cancelled, a connection that broke, and an answer that may
/// come from part way through the work are not: the object may still
/// appear.
pub fn substrate_answered(code: tonic::Code) -> bool {
    use tonic::Code;
    !matches!(
        code,
        Code::Cancelled
            | Code::Unknown
            | Code::DeadlineExceeded
            | Code::Unavailable
            | Code::Internal
            | Code::Aborted
            | Code::DataLoss
    )
}

fn status_error(status: &tonic::Status) -> ControlError {
    // A connection that broke arrives as a status with the failure as its
    // source; one the server answered has none.
    let connection = std::error::Error::source(status)
        .map(super::kube::connection_cause)
        .unwrap_or_default();
    classify_status(status.code(), &connection)
}

type Authed = tonic::service::interceptor::InterceptedService<Channel, BearerToken>;

/// Adds the bearer token to every call, and keeps it out of what the deck
/// repeats of the answers.
#[derive(Clone)]
pub struct BearerToken(tonic::metadata::MetadataValue<tonic::metadata::Ascii>);

impl BearerToken {
    fn new(token: &str) -> Result<Self, ControlError> {
        format!("Bearer {token}").parse().map(Self).map_err(|_| {
            ControlError::Other("the token holds characters a header cannot carry".into())
        })
    }

    /// `text`, which Substrate wrote, as [`Self::marked`] repeats it: without
    /// control, bidi and invisible characters, with the token, and each long part of a
    /// JWT, replaced, any other credential hidden
    /// ([`crate::substrate::repository::guarded`]), and at most
    /// [`EXPLANATION_LIMIT`] characters. The
    /// characters go first, so none can hide a token by splitting it, and the
    /// length last, so no cut leaves a piece of one.
    fn explanation(&self, text: &str) -> String {
        let mut text: String = text
            .chars()
            .filter(|c| {
                !crate::state::rewrites_how_text_reads(*c)
                    && !crate::untrusted_text::is_invisible_format_char(*c)
            })
            .collect();
        let sent = self.0.to_str().unwrap_or_default();
        let token = sent.strip_prefix("Bearer ").unwrap_or(sent).trim();
        let parts = token.split('.').filter(|part| part.len() >= 16);
        for secret in std::iter::once(token).chain(parts) {
            if !secret.is_empty() {
                text = text.replace(secret, TOKEN_PLACEHOLDER);
            }
        }
        let text = crate::substrate::repository::guarded(text.trim());
        if text.chars().count() <= EXPLANATION_LIMIT {
            return text;
        }
        let kept: String = text.chars().take(EXPLANATION_LIMIT - 1).collect();
        format!("{kept}…")
    }

    /// [`Self::explanation`] as an error, or a crash reason, carries it:
    /// framed as text from outside the deck, since an agent can be given it
    /// ([`crate::untrusted_text::mark_substrate_text`]). The one place
    /// Substrate's own words enter the deck.
    fn marked(&self, text: &str) -> String {
        crate::untrusted_text::mark_substrate_text(&self.explanation(text))
    }

    /// The error for `status`: with Substrate's explanation when it gives one
    /// ([`explains_a_refusal`]), in the deck's own words otherwise.
    fn error(&self, status: &tonic::Status) -> ControlError {
        let code = status.code();
        let why = self.marked(status.message());
        if why.is_empty() || !explains_a_refusal(code) {
            return status_error(status);
        }
        let text = format!("{code:?}: {why}");
        match code {
            tonic::Code::NotFound => ControlError::NotFound(text),
            _ => ControlError::Other(text),
        }
    }

    /// [`Self::error`] for a call that asks the cluster to place an actor.
    fn placement_error(&self, status: &tonic::Status) -> ControlError {
        if status.code() != tonic::Code::ResourceExhausted {
            return self.error(status);
        }
        let mut text = "the cluster has no room for the agent".to_string();
        let why = self.marked(status.message());
        if !why.is_empty() {
            text.push_str(": ");
            text.push_str(&why);
        }
        ControlError::NoRoom(text)
    }
}

impl tonic::service::Interceptor for BearerToken {
    fn call(&mut self, mut req: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        req.metadata_mut().insert("authorization", self.0.clone());
        Ok(req)
    }
}

/// Why [`Control::resume_actor`] did not start an actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotResumed {
    pub error: ControlError,
    pub code: tonic::Code,
}

/// How an actor template stands ([`Control::actor_template_standing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateStanding {
    Missing,
    There,
    /// Its deletion began: a sandbox made from it now could not start.
    Going,
}

/// A connected control API client.
pub struct Control {
    client: api::control_client::ControlClient<Authed>,
    bearer: BearerToken,
}

impl Control {
    /// Connect to `address` (host:port), trusting `ca_pem` for the control
    /// API's DNS name, sending `token` with each call.
    pub async fn connect(address: &str, ca_pem: &[u8], token: &str) -> Result<Self, ControlError> {
        let tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(ca_pem))
            .domain_name(control_api_server_name());
        let endpoint = Endpoint::from_shared(format!("https://{address}"))
            .map_err(|e| ControlError::Other(format!("{address} is not a usable address: {e}")))?
            .connect_timeout(Duration::from_secs(10))
            .timeout(CALL_TIMEOUT)
            .tls_config(tls)
            .map_err(|e| ControlError::Tls(format!("TLS setup failed: {e}")))?;
        let channel = endpoint.connect().await.map_err(|e| {
            let mut text = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(s) = source {
                text.push_str(": ");
                text.push_str(&s.to_string());
                source = s.source();
            }
            let lower = text.to_ascii_lowercase();
            let short: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
            if lower.contains("certificate") || lower.contains("handshake") || lower.contains("tls")
            {
                ControlError::Tls(format!(
                    "TLS to the control API at {address} failed: {short}"
                ))
            } else {
                ControlError::Unreachable(format!(
                    "the control API at {address} did not answer: {short}"
                ))
            }
        })?;
        Ok(Self::over(channel, BearerToken::new(token)?))
    }

    fn over(channel: Channel, bearer: BearerToken) -> Self {
        Self {
            client: api::control_client::ControlClient::with_interceptor(channel, bearer.clone()),
            bearer,
        }
    }

    /// Whether `atespace` exists, which needs only viewer rights on it.
    pub async fn get_atespace(&mut self, atespace: &str) -> Result<(), ControlError> {
        self.client
            .get_atespace(api::GetAtespaceRequest {
                atespace: Some(api::ObjectRef {
                    atespace: String::new(),
                    name: atespace.to_string(),
                }),
            })
            .await
            .map(|_| ())
            .map_err(|s| self.bearer.error(&s))
    }

    /// The names of the actors in `atespace` on the first page.
    pub async fn actor_names(&mut self, atespace: &str) -> Result<Vec<String>, ControlError> {
        self.client
            .list_actors(api::ListActorsRequest {
                atespace: atespace.to_string(),
                options: None,
            })
            .await
            .map(|r| {
                let actors = r.into_inner().actors.into_iter();
                actors.filter_map(|a| a.metadata.map(|m| m.name)).collect()
            })
            .map_err(|s| self.bearer.error(&s))
    }

    /// Whether the caller holds the editor role on `atespace`: it asks to
    /// create an actor template with no container, which passes the
    /// permission check (it runs first) and is then refused as invalid by
    /// Substrate v1.0.1. `Ok(true)` for editor, `Ok(false)` for a permission
    /// refusal. Should the template be created after all, it is deleted, and
    /// a delete that fails is an error naming the template.
    pub async fn can_edit(&mut self, atespace: &str) -> Result<bool, ControlError> {
        let probe = api::CreateActorTemplateRequest {
            actor_template: Some(api::ActorTemplate {
                metadata: Some(api::ResourceMetadata {
                    atespace: atespace.to_string(),
                    name: EDITOR_PROBE_TEMPLATE.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        // PRD #2662 M9e: the probe is a create, so it goes through the
        // removal's gate: refused once the deck is being removed, and noted
        // until Substrate answers it.
        let creating =
            super::removal::begin_create(super::removal::Pending::template(EDITOR_PROBE_TEMPLATE))
                .map_err(ControlError::Other)?;
        let created = self.client.create_actor_template(probe).await;
        if created
            .as_ref()
            .map_or_else(|s| substrate_answered(s.code()), |_| true)
        {
            creating.answered();
        }
        match created {
            Err(s) if s.code() == tonic::Code::InvalidArgument => Ok(true),
            Err(s) if s.code() == tonic::Code::PermissionDenied => Ok(false),
            Err(s) => Err(self.bearer.error(&s)),
            Ok(_) => {
                // Not expected: the API accepted an empty template. Take it
                // back, and report the editor role, which creating it proved.
                self.client
                    .delete_actor_template(api::DeleteActorTemplateRequest {
                        actor_template: Some(api::ObjectRef {
                            atespace: atespace.to_string(),
                            name: EDITOR_PROBE_TEMPLATE.to_string(),
                        }),
                        options: None,
                    })
                    .await
                    .map(|_| true)
                    .map_err(|s| {
                        ControlError::Other(format!(
                            "the editor check created actor template {EDITOR_PROBE_TEMPLATE} in atespace {atespace} and could not delete it ({}); delete it with `kubectl ate delete actor-template {EDITOR_PROBE_TEMPLATE} -a {atespace}`",
                            self.bearer.error(&s)
                        ))
                    })
            }
        }
    }

    /// How the actor template `name` stands in `atespace`.
    pub async fn actor_template_standing(
        &mut self,
        atespace: &str,
        name: &str,
    ) -> Result<TemplateStanding, ControlError> {
        let request = api::GetActorTemplateRequest {
            actor_template: Some(object_ref(atespace, name)),
        };
        match self.client.get_actor_template(request).await {
            Ok(found) => {
                let metadata = found.into_inner().metadata.unwrap_or_default();
                Ok(if metadata.delete_time.is_some() {
                    TemplateStanding::Going
                } else {
                    TemplateStanding::There
                })
            }
            Err(s) if s.code() == tonic::Code::NotFound => Ok(TemplateStanding::Missing),
            Err(s) => Err(self.bearer.error(&s)),
        }
    }

    /// Create `template`. One that already exists (another start created
    /// it first) is not an error: a template's name says all it holds.
    pub async fn create_actor_template(
        &mut self,
        template: api::ActorTemplate,
    ) -> Result<(), ControlError> {
        self.create_actor_template_answered(template).await.0
    }

    /// [`Self::create_actor_template`], and whether Substrate answered it
    /// ([`substrate_answered`]).
    pub async fn create_actor_template_answered(
        &mut self,
        template: api::ActorTemplate,
    ) -> (Result<(), ControlError>, bool) {
        match self
            .client
            .create_actor_template(api::CreateActorTemplateRequest {
                actor_template: Some(template),
            })
            .await
        {
            Ok(_) => (Ok(()), true),
            Err(s) if s.code() == tonic::Code::AlreadyExists => (Ok(()), true),
            Err(s) => (Err(self.bearer.error(&s)), substrate_answered(s.code())),
        }
    }

    /// Create the actor `name` in `atespace` from `template`, suspended.
    pub async fn create_actor(
        &mut self,
        atespace: &str,
        name: &str,
        template: &str,
    ) -> Result<(), ControlError> {
        self.create_actor_answered(atespace, name, template).await.0
    }

    /// [`Self::create_actor`], and whether Substrate answered it
    /// ([`substrate_answered`]).
    pub async fn create_actor_answered(
        &mut self,
        atespace: &str,
        name: &str,
        template: &str,
    ) -> (Result<(), ControlError>, bool) {
        let created = self
            .client
            .create_actor(api::CreateActorRequest {
                actor: Some(api::Actor {
                    metadata: Some(api::ResourceMetadata {
                        atespace: atespace.to_string(),
                        name: name.to_string(),
                        ..Default::default()
                    }),
                    actor_template: Some(object_ref(atespace, template)),
                    ..Default::default()
                }),
            })
            .await;
        match created {
            Ok(_) => (Ok(()), true),
            Err(s) => (
                Err(self.bearer.placement_error(&s)),
                substrate_answered(s.code()),
            ),
        }
    }

    /// Give the actor `actor` its egress policy.
    pub async fn create_actor_egress_policy(
        &mut self,
        atespace: &str,
        actor: &str,
        policy: api::EgressPolicy,
    ) -> Result<(), ControlError> {
        self.client
            .create_actor_egress_policy(api::CreateActorEgressPolicyRequest {
                actor: Some(object_ref(atespace, actor)),
                egress_policy: Some(policy),
            })
            .await
            .map(|_| ())
            .map_err(|s| self.bearer.error(&s))
    }

    /// PRD #2662 M5a: replace the actor `actor`'s egress policy with
    /// `policy`, creating it when the actor has none. Substrate applies a
    /// change to the actor's DNS within seconds, without a restart. A write
    /// whose reply was lost is settled before this answers
    /// ([`write_policy`]).
    pub async fn update_actor_egress_policy(
        &mut self,
        atespace: &str,
        actor: &str,
        policy: api::EgressPolicy,
    ) -> Result<(), PolicyWriteError> {
        let mut calls = ActorPolicy {
            control: self,
            atespace,
            actor,
        };
        write_policy(&mut calls, policy).await
    }

    /// PRD #2662 M4: suspend the actor `actor`, returning once its snapshot
    /// is in durable storage (`DURABILITY_MODE_SYNCHRONOUS`), so the deck
    /// never shows an agent asleep on a snapshot that could still be lost.
    pub async fn suspend_actor(&mut self, atespace: &str, actor: &str) -> Result<(), ControlError> {
        self.client
            .suspend_actor(api::SuspendActorRequest {
                actor: Some(object_ref(atespace, actor)),
                options: Some(api::SuspendOptions {
                    mode: api::DurabilityMode::Synchronous as i32,
                }),
            })
            .await
            .map(|_| ())
            .map_err(|s| self.bearer.error(&s))
    }

    /// Resume the actor `actor`.
    pub async fn resume_actor(&mut self, atespace: &str, actor: &str) -> Result<(), NotResumed> {
        self.client
            .resume_actor(api::ResumeActorRequest {
                actor: Some(object_ref(atespace, actor)),
            })
            .await
            .map(|_| ())
            .map_err(|s| NotResumed {
                error: self.bearer.placement_error(&s),
                code: s.code(),
            })
    }

    /// The actor's state ([`api::ActorState`] as its number) and, when it
    /// crashed, why.
    pub async fn actor_state(
        &mut self,
        atespace: &str,
        actor: &str,
    ) -> Result<(i32, Option<String>), ControlError> {
        let status = self.actor_status(atespace, actor).await?;
        Ok((
            status.state,
            status
                .crash
                .map(|c| self.bearer.marked(&c.message))
                .filter(|m| !m.is_empty()),
        ))
    }

    async fn actor_status(
        &mut self,
        atespace: &str,
        actor: &str,
    ) -> Result<api::ActorStatus, ControlError> {
        let asked = self
            .client
            .get_actor(api::GetActorRequest {
                actor: Some(object_ref(atespace, actor)),
            })
            .await
            .map_err(|s| self.bearer.error(&s))?;
        Ok(asked.into_inner().status.unwrap_or_default())
    }

    /// PRD #2662 M9i: how the actor `actor` ended; `None` while it has not.
    pub async fn actor_end(
        &mut self,
        atespace: &str,
        actor: &str,
    ) -> Result<Option<HostEnd>, ControlError> {
        let asked = self.actor_status(atespace, actor).await;
        end_from(asked, |words| self.bearer.marked(words))
    }

    /// Delete the actor `actor`; its egress policy goes with it (Substrate
    /// v1.0.1 deletes it in the same transaction). One that is already gone
    /// is not an error.
    pub async fn delete_actor(&mut self, atespace: &str, actor: &str) -> Result<(), ControlError> {
        match self
            .client
            .delete_actor(api::DeleteActorRequest {
                actor: Some(object_ref(atespace, actor)),
                options: None,
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(s) if s.code() == tonic::Code::NotFound => Ok(()),
            Err(s) => Err(self.bearer.error(&s)),
        }
    }
}

/// What Substrate (v1.0.1) says of a sandbox that used more than its memory,
/// alone or before a `: ` and more.
const OUT_OF_MEMORY: &str = "killed for exceeding its memory limit";

/// How the actor ended whose record Substrate was `asked` for: one it does not
/// know was deleted, and a record that could not be read says nothing.
fn end_from(
    asked: Result<api::ActorStatus, ControlError>,
    marked: impl Fn(&str) -> String,
) -> Result<Option<HostEnd>, ControlError> {
    match asked {
        Ok(status) => Ok(end_of(&status, marked)),
        Err(ControlError::NotFound(_)) => Ok(Some(HostEnd::Deleted)),
        Err(e) => Err(e),
    }
}

/// How the actor with `status` ended, with Substrate's words as `marked`
/// frames them.
fn end_of(status: &api::ActorStatus, marked: impl Fn(&str) -> String) -> Option<HostEnd> {
    if status.state != api::ActorState::Crashed as i32 {
        return None;
    }
    let said = status.crash.as_ref().map_or("", |crash| &crash.message);
    let rest = said.trim().strip_prefix(OUT_OF_MEMORY);
    if rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(": ")) {
        return Some(HostEnd::OutOfMemory);
    }
    let words = marked(said);
    Some(HostEnd::Crashed(if words.is_empty() {
        "no reason given".to_string()
    } else {
        words
    }))
}

/// PRD #2662 M9e: the deck's atespace as a removal sees it, through the
/// control API: every page of each list, and deletions that treat one
/// already gone as done.
pub struct RemovalSpace {
    pub control: Control,
    pub atespace: String,
}

/// PRD #2662 M9e: a deletion that failed with `status`. Substrate answers
/// `Aborted` while another operation on the object is under way, such as
/// the deletion the deck's close of an agent started (KinD run of M9e,
/// `kind/048`); that, and a call with no answer, is busy, and is asked
/// again. Any other answer is a refusal.
fn delete_error(control: &Control, status: &tonic::Status) -> super::removal::DeleteError {
    use tonic::Code;
    let why = control.bearer.error(status).to_string();
    match status.code() {
        Code::Aborted | Code::Unavailable | Code::DeadlineExceeded | Code::Cancelled => {
            super::removal::DeleteError::Busy(why)
        }
        _ => super::removal::DeleteError::Refused(why),
    }
}

/// PRD #2662 M9e: a list of the atespace that failed with `status`: absent
/// when Substrate answered that the atespace does not exist.
fn listing(control: &Control, status: &tonic::Status) -> super::removal::Listing {
    if status.code() == tonic::Code::NotFound {
        super::removal::Listing::Absent
    } else {
        super::removal::Listing::Failed(control.bearer.error(status).to_string())
    }
}

/// The most pages the deck reads of one list: far past any deck's agents.
const MAX_PAGES: usize = 100;

impl RemovalSpace {
    /// Every actor in the atespace.
    pub(crate) async fn every_actor(&mut self) -> Result<Vec<api::Actor>, super::removal::Listing> {
        let mut all = Vec::new();
        let mut page_token = String::new();
        for _ in 0..MAX_PAGES {
            let page = self
                .control
                .client
                .list_actors(api::ListActorsRequest {
                    atespace: self.atespace.clone(),
                    options: Some(api::ListOptions {
                        page_size: 1000,
                        page_token,
                    }),
                })
                .await
                .map_err(|s| listing(&self.control, &s))?
                .into_inner();
            all.extend(page.actors);
            if page.next_page_token.is_empty() {
                return Ok(all);
            }
            page_token = page.next_page_token;
        }
        Err(super::removal::Listing::Failed(format!(
            "the list had more than {MAX_PAGES} pages"
        )))
    }

    /// Every actor template in the atespace.
    pub(crate) async fn every_template(
        &mut self,
    ) -> Result<Vec<api::ActorTemplate>, super::removal::Listing> {
        let mut all = Vec::new();
        let mut page_token = String::new();
        for _ in 0..MAX_PAGES {
            let page = self
                .control
                .client
                .list_actor_templates(api::ListActorTemplatesRequest {
                    atespace: self.atespace.clone(),
                    options: Some(api::ListOptions {
                        page_size: 1000,
                        page_token,
                    }),
                })
                .await
                .map_err(|s| listing(&self.control, &s))?
                .into_inner();
            all.extend(page.actor_templates);
            if page.next_page_token.is_empty() {
                return Ok(all);
            }
            page_token = page.next_page_token;
        }
        Err(super::removal::Listing::Failed(format!(
            "the list had more than {MAX_PAGES} pages"
        )))
    }

    /// Delete the actor `name`, or only the one with `uid` when it is given;
    /// one already gone is not an error.
    pub(crate) async fn delete_actor_with(
        &mut self,
        name: &str,
        uid: Option<&str>,
    ) -> Result<(), super::removal::DeleteError> {
        let request = api::DeleteActorRequest {
            actor: Some(object_ref(&self.atespace, name)),
            options: uid.map(only_uid),
        };
        match self.control.client.delete_actor(request).await {
            Ok(_) => Ok(()),
            Err(s) if s.code() == tonic::Code::NotFound => Ok(()),
            Err(s) => Err(delete_error(&self.control, &s)),
        }
    }

    /// [`Self::delete_actor_with`] for the template `name`.
    pub(crate) async fn delete_template_with(
        &mut self,
        name: &str,
        uid: Option<&str>,
    ) -> Result<(), super::removal::DeleteError> {
        let request = api::DeleteActorTemplateRequest {
            actor_template: Some(object_ref(&self.atespace, name)),
            options: uid.map(only_uid),
        };
        match self.control.client.delete_actor_template(request).await {
            Ok(_) => Ok(()),
            Err(s) if s.code() == tonic::Code::NotFound => Ok(()),
            Err(s) => Err(delete_error(&self.control, &s)),
        }
    }
}

/// A deletion of the object with `uid` alone, not of a later one of its name.
fn only_uid(uid: &str) -> api::DeleteOptions {
    api::DeleteOptions {
        uid: uid.to_string(),
        ..Default::default()
    }
}

impl super::removal::Atespace for RemovalSpace {
    async fn actors(&mut self) -> Result<Vec<String>, super::removal::Listing> {
        let actors = self.every_actor().await?.into_iter();
        Ok(actors.filter_map(|a| a.metadata.map(|m| m.name)).collect())
    }

    async fn delete_actor(&mut self, name: &str) -> Result<(), super::removal::DeleteError> {
        self.delete_actor_with(name, None).await
    }

    /// Substrate names a template's warm-up actor after the template's UID.
    async fn warm_ups(
        &mut self,
    ) -> Result<std::collections::BTreeSet<String>, super::removal::Listing> {
        let templates = self.every_template().await?.into_iter();
        Ok(templates
            .filter_map(|t| t.metadata.map(|m| m.uid))
            .collect())
    }

    async fn templates(&mut self) -> Result<Vec<String>, super::removal::Listing> {
        let templates = self.every_template().await?.into_iter();
        Ok(templates
            .filter_map(|t| t.metadata.map(|m| m.name))
            .collect())
    }

    async fn delete_template(&mut self, name: &str) -> Result<(), super::removal::DeleteError> {
        self.delete_template_with(name, None).await
    }
}

fn object_ref(atespace: &str, name: &str) -> api::ObjectRef {
    api::ObjectRef {
        atespace: atespace.to_string(),
        name: name.to_string(),
    }
}
/// Why an egress policy write did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyWriteError {
    /// Nothing was written.
    Refused(ControlError),
    /// The write was sent, its answer was lost, and it could not be settled:
    /// the actor has the old policy or the new one (Qodo 4896924959).
    Unconfirmed(ControlError),
}

/// The calls one policy write makes of the control API, or a test's
/// stand-in for them.
trait PolicyCalls: Send {
    /// The actor's policy, `None` when it has none.
    fn read(&mut self) -> BoxFuture<'_, Result<Option<api::EgressPolicy>, tonic::Status>>;

    /// Write `policy` over the one whose UID and version it carries, or as
    /// the actor's first (`create`).
    fn write(
        &mut self,
        policy: api::EgressPolicy,
        create: bool,
    ) -> BoxFuture<'_, Result<(), tonic::Status>>;

    /// The error for a call that failed with `status`.
    fn error(&self, status: &tonic::Status) -> ControlError {
        status_error(status)
    }
}

struct ActorPolicy<'a> {
    control: &'a mut Control,
    atespace: &'a str,
    actor: &'a str,
}

impl PolicyCalls for ActorPolicy<'_> {
    fn error(&self, status: &tonic::Status) -> ControlError {
        self.control.bearer.error(status)
    }

    fn read(&mut self) -> BoxFuture<'_, Result<Option<api::EgressPolicy>, tonic::Status>> {
        Box::pin(async move {
            let request = api::GetActorEgressPolicyRequest {
                actor: Some(object_ref(self.atespace, self.actor)),
                name: super::egress::EGRESS_POLICY.to_string(),
            };
            match self.control.client.get_actor_egress_policy(request).await {
                Ok(found) => Ok(Some(found.into_inner())),
                Err(s) if s.code() == tonic::Code::NotFound => Ok(None),
                Err(s) => Err(s),
            }
        })
    }

    fn write(
        &mut self,
        policy: api::EgressPolicy,
        create: bool,
    ) -> BoxFuture<'_, Result<(), tonic::Status>> {
        Box::pin(async move {
            let actor = Some(object_ref(self.atespace, self.actor));
            let client = &mut self.control.client;
            if create {
                let request = api::CreateActorEgressPolicyRequest {
                    actor,
                    egress_policy: Some(policy),
                };
                client.create_actor_egress_policy(request).await.map(|_| ())
            } else {
                let request = api::UpdateActorEgressPolicyRequest {
                    actor,
                    egress_policy: Some(policy),
                };
                client.update_actor_egress_policy(request).await.map(|_| ())
            }
        })
    }
}

/// Whether a write that failed with `code` may still have been applied: the
/// answer was lost, or the server does not know what came of it.
fn may_have_been_applied(code: tonic::Code) -> bool {
    use tonic::Code;
    matches!(
        code,
        Code::Unavailable
            | Code::DeadlineExceeded
            | Code::Cancelled
            | Code::Unknown
            | Code::Internal
    )
}

/// Whether a write that failed with `code` was made over a version that is no
/// longer the actor's.
fn met_another_write(code: tonic::Code) -> bool {
    use tonic::Code;
    matches!(
        code,
        Code::Aborted | Code::FailedPrecondition | Code::AlreadyExists | Code::NotFound
    )
}

/// How long a write whose answer was lost is read back and written again
/// before it is reported as unconfirmed.
const SETTLE_LIMIT: Duration = Duration::from_secs(20);
const SETTLE_PAUSE: Duration = Duration::from_millis(500);

/// Write `policy`, all of it, over the actor's current one.
///
/// A write whose answer was lost may or may not have been applied, and may
/// still be on its way, so the policy is read back and, unless that settles
/// it, written again. Substrate applies a write only over the UID and version
/// it carries, and gives every write it applies a new version
/// (`atepg.UpdateEgressPolicy`, v1.0.1). So `policy` is in force for good once
/// one of its writes is answered, or once it is read back at another version
/// than the last write here was over: every write sent before that, by this
/// call or by an earlier one that gave up, was over an older version and is
/// refused when it arrives. Finding `policy`'s rules at that same version
/// proves nothing (Qodo 4897902693): they were there before, and an earlier
/// write over it can still land, so `policy` is written over it once more. A write refused for its version met another one, which the next
/// read shows. Any other refusal is of `policy` itself, so writing it again
/// is no use and it is answered at once, as unconfirmed: the lost write was
/// not applied when the policy was read, and may still be.
async fn write_policy(
    calls: &mut dyn PolicyCalls,
    policy: api::EgressPolicy,
) -> Result<(), PolicyWriteError> {
    // `policy`, with the preconditions of writing it over `current`.
    let over = |current: &Option<api::EgressPolicy>| {
        let mut next = policy.clone();
        if let (Some(meta), Some(found)) = (
            next.metadata.as_mut(),
            current.as_ref().and_then(|c| c.metadata.as_ref()),
        ) {
            meta.uid = found.uid.clone();
            meta.version = found.version;
        }
        next
    };
    // The rules are an unordered set.
    let rules = |policy: &api::EgressPolicy| {
        let mut rules: Vec<String> = policy.rules.iter().map(|r| format!("{r:?}")).collect();
        rules.sort();
        rules
    };
    // What a write over `current` is conditional on; `None` when it is the
    // actor's first.
    let stamp = |current: &Option<api::EgressPolicy>| {
        current.as_ref().map(|found| {
            let meta = found.metadata.as_ref();
            meta.map(|meta| (meta.uid.clone(), meta.version))
        })
    };
    let current = match calls.read().await {
        Ok(current) => current,
        Err(s) => return Err(PolicyWriteError::Refused(calls.error(&s))),
    };
    let mut written_over = stamp(&current);
    let Err(lost) = calls.write(over(&current), current.is_none()).await else {
        return Ok(());
    };
    if !may_have_been_applied(lost.code()) {
        return Err(PolicyWriteError::Refused(calls.error(&lost)));
    }
    let unsettled = calls.error(&lost);
    let wanted = rules(&policy);
    let settle = async {
        loop {
            if let Ok(current) = calls.read().await {
                let matches = current.as_ref().is_some_and(|found| rules(found) == wanted);
                let now = stamp(&current);
                if matches && now != written_over {
                    return Ok(());
                }
                written_over = now;
                match calls.write(over(&current), current.is_none()).await {
                    Ok(()) => return Ok(()),
                    Err(s) if may_have_been_applied(s.code()) || met_another_write(s.code()) => {}
                    Err(s) => return Err(PolicyWriteError::Unconfirmed(calls.error(&s))),
                }
            }
            tokio::time::sleep(SETTLE_PAUSE).await;
        }
    };
    tokio::time::timeout(SETTLE_LIMIT, settle)
        .await
        .unwrap_or(Err(PolicyWriteError::Unconfirmed(unsettled)))
}

/// Unit tests: the text of the error for a refusal Substrate words `message`.
/// Unix only, like its caller in `agent_pty`'s `deck_network_tests`.
#[cfg(all(test, unix))]
pub(crate) fn refusal_for_test(message: &str) -> String {
    let status = tonic::Status::new(tonic::Code::InvalidArgument, message);
    BearerToken::new("token")
        .unwrap()
        .error(&status)
        .to_string()
}

/// The deck's client, connected to a control API that refuses every call
/// with `code` and `message`, in which `{authorization}` is the header the
/// call carried, and that sends `token`. Unix only, like the `hyper` it
/// serves with. A test's stand-in.
#[cfg(all(test, unix))]
pub(crate) async fn refusing_control(
    code: tonic::Code,
    message: &'static str,
    token: &str,
) -> Control {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let answer =
            hyper::service::service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
                let sent = request.headers()["authorization"].to_str().unwrap();
                let status = tonic::Status::new(code, message.replace("{authorization}", sent));
                std::future::ready(Ok::<_, std::convert::Infallible>(
                    status.into_http::<tonic::body::Body>(),
                ))
            });
        hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(stream), answer)
            .await
    });
    let channel = Endpoint::from_shared(format!("http://{address}"))
        .unwrap()
        .connect()
        .await
        .unwrap();
    Control::over(channel, BearerToken::new(token).unwrap())
}

#[cfg(test)]
mod error_text_tests {
    use super::*;
    use spec::spec;

    /// PRD #2662 M9e review E2: a create Substrate refused is answered; one
    /// that ran out of time, was cancelled or lost its connection is not,
    /// since the object may still appear.
    #[test]
    fn a_create_is_answered_only_by_a_definite_answer() {
        use tonic::Code;
        for code in [
            Code::InvalidArgument,
            Code::PermissionDenied,
            Code::NotFound,
            Code::AlreadyExists,
            Code::FailedPrecondition,
            Code::ResourceExhausted,
            Code::Unauthenticated,
        ] {
            assert!(substrate_answered(code), "{code:?}");
        }
        for code in [
            Code::DeadlineExceeded,
            Code::Cancelled,
            Code::Unavailable,
            Code::Unknown,
            Code::Internal,
            Code::Aborted,
            Code::DataLoss,
        ] {
            assert!(!substrate_answered(code), "{code:?}");
        }
    }

    const TOKEN: &str =
        "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJkZWNrLWRlY2sifQ.c2lnbmF0dXJlLXNpZ25hdHVyZQ";

    fn bearer() -> BearerToken {
        BearerToken::new(TOKEN).unwrap()
    }

    #[cfg(unix)]
    async fn refused(code: tonic::Code, message: &'static str) -> Control {
        refusing_control(code, message, TOKEN).await
    }

    /// `text` in the frame the deck puts Substrate's words in.
    fn framed(text: &str) -> String {
        format!("[UNTRUSTED-SUBSTRATE-TEXT: {text} :END-UNTRUSTED-SUBSTRATE-TEXT]")
    }

    /// The same text without a connection, so that Windows checks it too: the
    /// test below needs a server that is Unix only here.
    #[test]
    fn substrate_s_words_are_marked_and_never_hold_the_token() {
        use tonic::Code;
        let signature = TOKEN.rsplit('.').next().unwrap();
        let split = TOKEN.replace("eyJzdWIi", "eyJz\u{200b}dWIi");
        for (said, shown) in [
            (
                "the quota is 10 actors".to_string(),
                "the quota is 10 actors".to_string(),
            ),
            (
                format!("got Bearer {TOKEN}, no"),
                format!("got Bearer {TOKEN_PLACEHOLDER}, no"),
            ),
            (format!("got {split}"), format!("got {TOKEN_PLACEHOLDER}")),
            (
                format!("signature {signature}"),
                format!("signature {TOKEN_PLACEHOLDER}"),
            ),
        ] {
            let status = tonic::Status::new(Code::FailedPrecondition, said);
            assert_eq!(
                bearer().error(&status),
                ControlError::Other(format!("FailedPrecondition: {}", framed(&shown)))
            );
        }
        for code in [
            Code::PermissionDenied,
            Code::Unauthenticated,
            Code::Internal,
        ] {
            let status = tonic::Status::new(code, format!("SENTINEL {TOKEN}"));
            let error = bearer().error(&status);
            assert_eq!(error, classify_status(code, ""));
            let text = error.to_string();
            assert!(
                !text.contains("SENTINEL") && !text.contains(TOKEN),
                "{text}"
            );
        }
    }

    /// Scenario: a control API refuses the agent template, the actor, its egress policy and its resume, explaining why. The deck's error carries that explanation, marked as text from outside the deck, and one that repeats the request's authorization header carries a placeholder where the token was. A permission refusal that repeats the header shows none of its text.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_template_or_actor_shows_substrate_s_reason() {
        use tonic::Code;
        let image = "spec.containers[0].image: must be pinned by digest";
        let mut control = refused(Code::InvalidArgument, image).await;
        let error = control.create_actor_template(Default::default()).await;
        assert_eq!(
            error,
            Err(ControlError::Other(format!(
                "InvalidArgument: {}",
                framed(image)
            )))
        );

        let mut control = refused(Code::ResourceExhausted, "the quota is 10 actors").await;
        let no_room = Err(ControlError::NoRoom(format!(
            "the cluster has no room for the agent: {}",
            framed("the quota is 10 actors")
        )));
        assert_eq!(control.create_actor("a", "b", "t").await, no_room);
        let resumed = control.resume_actor("a", "b").await;
        assert_eq!(resumed.map_err(|not| not.error), no_room);

        let mut control = refused(Code::FailedPrecondition, "got {authorization}, no").await;
        let repeated = ControlError::Other(format!(
            "FailedPrecondition: {}",
            framed(&format!("got Bearer {TOKEN_PLACEHOLDER}, no"))
        ));
        assert_eq!(
            control.create_actor_template(Default::default()).await,
            Err(repeated.clone())
        );
        assert_eq!(
            control
                .update_actor_egress_policy("a", "b", Default::default())
                .await,
            Err(PolicyWriteError::Refused(repeated))
        );

        let mut control = refused(Code::PermissionDenied, "SENTINEL {authorization}").await;
        let denied = control.create_actor("a", "b", "t").await.unwrap_err();
        assert!(matches!(denied, ControlError::PermissionDenied(_)));
        let text = denied.to_string();
        assert!(
            !text.contains("SENTINEL") && !text.contains("Bearer"),
            "{text}"
        );
    }

    /// Scenario: Substrate explains a refusal with terminal escapes, line breaks and a bidi override in it, with the token split by one of those, with one part of the token alone, and at great length with the token where the text is cut. Each comes back as one bounded line with no such character and no piece of the token.
    #[test]
    fn an_explanation_is_one_bounded_line_without_the_token() {
        let why = |text: &str| bearer().explanation(text);
        assert_eq!(
            why("\u{1b}[31mno\u{7} such\r\n size\u{202e}\u{9b}"),
            "[31mno such size"
        );
        let (head, tail) = TOKEN.split_at(30);
        assert_eq!(why(&format!("{head}\u{1b}\n{tail}")), TOKEN_PLACEHOLDER);
        assert_eq!(why(&format!("{head}\u{200b}{tail}")), TOKEN_PLACEHOLDER);
        for part in TOKEN.split('.') {
            let text = why(&format!("part {part} is bad"));
            assert_eq!(text, format!("part {TOKEN_PLACEHOLDER} is bad"));
        }

        let long = why(&"é".repeat(5000));
        assert_eq!(long.chars().count(), EXPLANATION_LIMIT);
        assert!(long.ends_with('…'));
        assert_eq!(why(&"x".repeat(EXPLANATION_LIMIT)).len(), EXPLANATION_LIMIT);
        let padding = "x".repeat(EXPLANATION_LIMIT - 20);
        let cut = why(&format!("{padding} {TOKEN}{TOKEN}"));
        assert!(!cut.contains("eyJ"), "{cut}");
        assert_eq!(cut.chars().count(), EXPLANATION_LIMIT);
    }

    /// Scenario: Substrate says that a sandbox crashed, or refuses one, and its words hold somebody else's credential: a token, an address with a password, or a token where the text is cut. The deck repeats the rest of the words and no part of the credential, from the moment the text enters it, so its log has none either.
    #[spec("substrate/start/040")]
    #[test]
    fn start_040_what_substrate_says_holds_no_credential() {
        use crate::substrate::repository::HIDDEN;
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let said = bearer().marked(&format!("the pull with {token} was denied"));
        assert!(said.contains(&format!("the pull with {HIDDEN} was denied")));
        assert!(!said.contains("ghp_"), "{said}");
        let refused = tonic::Status::new(
            tonic::Code::NotFound,
            "https://bot:s3cret-words@registry.example.com/v2/ says no",
        );
        let said = bearer().error(&refused).to_string();
        assert!(!said.contains("s3cret"), "{said}");
        for before in 1..=token.len() {
            let padding = "x".repeat(EXPLANATION_LIMIT - before);
            let said = bearer().marked(&format!("{padding} {token} and more"));
            assert!(!said.contains("ghp"), "cut after {before}: {said}");
        }
    }

    /// Scenario: the control API answers each gRPC code with a sentinel in its message. The error names the code, and repeats the message only for the codes that explain a refusal the user can act on; without a message, those point at Substrate's log like the rest. An `Unavailable` whose message speaks of a certificate is not taken for a TLS failure of the deck's. A status whose source is a refused connection says so, and one whose source can quote the server says only that the connection broke.
    #[test]
    fn an_error_repeats_the_server_s_message_only_for_a_refusal_it_explains() {
        for n in 1..=16 {
            let code = tonic::Code::from_i32(n);
            let error = bearer().error(&tonic::Status::new(code, "SENTINEL certificate"));
            let text = error.to_string();
            let explained = matches!(
                code,
                tonic::Code::InvalidArgument
                    | tonic::Code::NotFound
                    | tonic::Code::ResourceExhausted
                    | tonic::Code::FailedPrecondition
            );
            assert_eq!(text.contains("SENTINEL"), explained, "{code:?}: {text}");
            let silent = tonic::Status::new(code, "\n");
            assert_eq!(bearer().error(&silent), status_error(&silent), "{code:?}");
            assert!(text.contains(&format!("{code:?}")), "{code:?}: {text}");
            assert!(!matches!(error, ControlError::Tls(_)), "{error:?}");
        }
        let broken = |source: std::io::Error| {
            let mut status = tonic::Status::new(tonic::Code::Unavailable, "SENTINEL");
            status.set_source(std::sync::Arc::new(source));
            bearer().error(&status)
        };
        let os = std::io::Error::from_raw_os_error(if cfg!(windows) { 10061 } else { 111 });
        let expected = os.to_string();
        assert_eq!(broken(os), ControlError::Unreachable(expected));
        assert_eq!(
            broken(std::io::Error::other("SENTINEL")),
            ControlError::Unreachable("the connection broke before it answered".into())
        );
        let untrusted = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(matches!(
            broken(std::io::Error::other(untrusted)),
            ControlError::Tls(text) if text.contains("UnknownIssuer")
        ));
    }
}

#[cfg(test)]
mod policy_write_tests {
    use super::*;
    use spec::spec;
    use std::collections::VecDeque;

    /// What a [`Cluster`] does with one write.
    enum Reply {
        Answer,
        /// Fails with this code, having applied the write when `true`.
        Fail(tonic::Code, bool),
    }

    /// A control API holding one actor's policy.
    #[derive(Default)]
    struct Cluster {
        rules: Vec<String>,
        version: i64,
        writes: usize,
        replies: VecDeque<Reply>,
        /// Every call after the first lost write fails.
        gone_after_loss: bool,
        lost: bool,
        /// Writes whose answer was lost and that have not arrived yet: the
        /// version each is over and the hosts it writes.
        late: Vec<(i64, Vec<String>)>,
    }

    impl Cluster {
        /// The writes still under way arrive, each over the version it
        /// names, as Substrate applies them.
        fn late_writes_arrive(&mut self) {
            for (version, rules) in std::mem::take(&mut self.late) {
                if version == self.version {
                    self.version += 1;
                    self.rules = rules;
                }
            }
        }
    }

    /// Which of the tests' hosts `policy` allows.
    fn hosts(policy: &api::EgressPolicy) -> Vec<String> {
        let rules = format!("{:?}", policy.rules);
        ["old.example.com", "new.example.com"]
            .into_iter()
            .filter(|host| rules.contains(host))
            .map(str::to_string)
            .collect()
    }

    fn policy(hosts: &[String], version: i64) -> api::EgressPolicy {
        let settings = super::super::settings::SubstrateSettings {
            network: super::super::settings::NetworkSettings {
                defaults: Some("off".into()),
                allow: None,
            },
            ..Default::default()
        };
        let mut made = super::super::egress::policy(
            "a",
            super::super::egress::Inputs {
                settings: &settings,
                credentials: &[],
                agent: hosts,
            },
        )
        .unwrap();
        made.metadata.as_mut().unwrap().version = version;
        made
    }

    impl PolicyCalls for Cluster {
        fn read(&mut self) -> BoxFuture<'_, Result<Option<api::EgressPolicy>, tonic::Status>> {
            let gone = self.lost && self.gone_after_loss;
            let found = policy(&self.rules, self.version);
            Box::pin(async move {
                if gone {
                    return Err(tonic::Status::unavailable("no answer"));
                }
                Ok(Some(found))
            })
        }

        fn write(
            &mut self,
            policy: api::EgressPolicy,
            _create: bool,
        ) -> BoxFuture<'_, Result<(), tonic::Status>> {
            self.writes += 1;
            let reply = self.replies.pop_front().unwrap_or(Reply::Answer);
            let version = policy.metadata.as_ref().unwrap().version;
            let rules = hosts(&policy);
            let outcome = if version != self.version {
                Err(tonic::Status::aborted("another version"))
            } else {
                if !matches!(reply, Reply::Fail(_, false)) {
                    self.version += 1;
                    self.rules = rules;
                } else if matches!(
                    reply,
                    Reply::Fail(tonic::Code::Unavailable | tonic::Code::DeadlineExceeded, _)
                ) {
                    self.late.push((version, rules));
                }
                match reply {
                    Reply::Answer => Ok(()),
                    Reply::Fail(code, _) => {
                        self.lost = true;
                        Err(tonic::Status::new(code, "the connection broke"))
                    }
                }
            };
            Box::pin(async move { outcome })
        }
    }

    /// Scenario: Substrate's control API loses the answer to an egress policy write (Qodo 4896924959). When it had applied the write, the deck reads the policy back and takes it as written, writing once. When it had not, the deck writes it again over the version it read. A write refused outright is refused with no second write, and one that cannot be settled, because the API stopped answering or refuses the second write, is reported as unconfirmed, not as refused, the latter at once.
    #[spec("substrate/net/012")]
    #[tokio::test(start_paused = true)]
    async fn net_012_a_lost_reply_is_settled_by_reading_back() {
        use tonic::Code;
        let wanted = || policy(&["new.example.com".to_string()], 0);
        let cluster = |replies: Vec<Reply>, gone_after_loss| Cluster {
            rules: vec!["old.example.com".into()],
            version: 7,
            replies: replies.into(),
            gone_after_loss,
            ..Cluster::default()
        };

        for code in [Code::Unavailable, Code::DeadlineExceeded, Code::Cancelled] {
            let mut applied = cluster(vec![Reply::Fail(code, true)], false);
            assert_eq!(
                write_policy(&mut applied, wanted()).await,
                Ok(()),
                "{code:?}"
            );
            assert_eq!((applied.writes, applied.version), (1, 8), "{code:?}");

            let mut dropped = cluster(vec![Reply::Fail(code, false)], false);
            assert_eq!(
                write_policy(&mut dropped, wanted()).await,
                Ok(()),
                "{code:?}"
            );
            assert_eq!((dropped.writes, dropped.version), (2, 8), "{code:?}");
            assert_eq!(dropped.rules, ["new.example.com"]);
        }

        let mut denied = cluster(vec![Reply::Fail(Code::PermissionDenied, false)], false);
        let refused = write_policy(&mut denied, wanted()).await;
        assert!(
            matches!(refused, Err(PolicyWriteError::Refused(_))),
            "{refused:?}"
        );
        assert_eq!(denied.writes, 1);

        // Review R19-6: refused when it is written again, so it is not tried
        // until the limit.
        let replies = vec![
            Reply::Fail(Code::Unavailable, false),
            Reply::Fail(Code::PermissionDenied, false),
        ];
        let mut denied_later = cluster(replies, false);
        let began = tokio::time::Instant::now();
        let unknown = write_policy(&mut denied_later, wanted()).await;
        assert!(
            matches!(unknown, Err(PolicyWriteError::Unconfirmed(_))),
            "{unknown:?}"
        );
        assert_eq!(denied_later.writes, 2);
        assert!(began.elapsed() < SETTLE_LIMIT);

        let mut gone = cluster(vec![Reply::Fail(Code::Unavailable, true)], true);
        let unknown = write_policy(&mut gone, wanted()).await;
        assert!(
            matches!(unknown, Err(PolicyWriteError::Unconfirmed(_))),
            "{unknown:?}"
        );
    }

    /// Scenario: an allow of `new.example.com` is written, its answer is lost, and it is still on its way when the deck gives up on it (Qodo 4897902693). The allow is then taken back, and that write's answer is lost too, without it having arrived. The policy read back already holds the rules the deck wants, because neither write has arrived, so it proves nothing: the deck writes them again, over the version it read, and only then answers that they are in force. The allow's write arrives afterwards and is not applied.
    #[spec("substrate/net/012")]
    #[tokio::test(start_paused = true)]
    async fn net_012_rules_that_already_matched_do_not_settle_a_lost_write() {
        use tonic::Code;
        for code in [Code::Unavailable, Code::DeadlineExceeded] {
            let mut cluster = Cluster {
                rules: vec!["old.example.com".into()],
                version: 7,
                replies: vec![Reply::Fail(code, false)].into(),
                gone_after_loss: true,
                ..Cluster::default()
            };
            let allow = policy(&["new.example.com".to_string()], 0);
            let given_up = write_policy(&mut cluster, allow).await;
            assert!(
                matches!(given_up, Err(PolicyWriteError::Unconfirmed(_))),
                "{given_up:?}"
            );
            assert_eq!(cluster.late.len(), 1, "the allow is still under way");

            cluster.gone_after_loss = false;
            cluster.replies = vec![Reply::Fail(code, false)].into();
            let taken_back = policy(&["old.example.com".to_string()], 0);
            assert_eq!(write_policy(&mut cluster, taken_back).await, Ok(()));
            cluster.late_writes_arrive();
            assert_eq!(
                cluster.rules,
                ["old.example.com"],
                "{code:?}: the allow arrived after it was taken back"
            );
            assert_eq!(cluster.version, 8, "{code:?}");
        }
    }
}

#[cfg(test)]
mod end_tests {
    use super::{HostEnd, api, classify_status, end_from};
    use crate::untrusted_text::mark_substrate_text;
    use spec::spec;

    /// Scenario: Substrate answers with an actor that crashed at its memory limit, alone or with more words after it, one that crashed with other words, one that crashed without any, and actors that run, sleep or are being woken. The first two ended out of memory, the others that crashed keep Substrate's words as outside text, and one that did not crash has not ended. An actor that Substrate does not know was deleted, and a question it refuses or does not answer says nothing.
    #[spec("substrate/memory/001")]
    #[test]
    fn memory_001_only_a_crash_ends_an_actor_and_only_the_memory_message_is_out_of_memory() {
        let end = |state: api::ActorState, message: Option<&str>| {
            let crash = message.map(|message| api::ActorCrash {
                message: message.into(),
                ..Default::default()
            });
            let status = api::ActorStatus {
                state: state as i32,
                crash,
                ..Default::default()
            };
            end_from(Ok(status), mark_substrate_text).unwrap()
        };
        use api::ActorState as S;
        let memory = "killed for exceeding its memory limit";
        assert_eq!(end(S::Crashed, Some(memory)), Some(HostEnd::OutOfMemory));
        let more = format!("{memory}: container agent-host");
        assert_eq!(end(S::Crashed, Some(&more)), Some(HostEnd::OutOfMemory));
        for other in [
            "gVisor sandbox exited",
            "killed for exceeding its memory limits policy",
        ] {
            let framed = HostEnd::Crashed(mark_substrate_text(other));
            assert_eq!(end(S::Crashed, Some(other)), Some(framed));
        }
        let silent = Some(HostEnd::Crashed("no reason given".into()));
        assert_eq!(end(S::Crashed, None), silent);
        for state in [S::Running, S::Suspended, S::Suspending, S::Resuming] {
            assert_eq!(end(state, Some(memory)), None, "{state:?}");
        }
        use tonic::Code;
        let refused = |code| end_from(Err(classify_status(code, "control")), mark_substrate_text);
        assert_eq!(refused(Code::NotFound).unwrap(), Some(HostEnd::Deleted));
        for code in [
            Code::Unavailable,
            Code::DeadlineExceeded,
            Code::PermissionDenied,
            Code::Unauthenticated,
            Code::Internal,
        ] {
            assert!(refused(code).is_err(), "{code:?} says nothing of an end");
        }
    }
}

//! PRD #2662: the deck's client for Substrate's control API (gRPC on TLS,
//! `api.ate-system.svc:443` inside the cluster).
//!
//! The server's certificate is verified against Substrate's CA
//! ([`super::cluster_deck::ClusterDeck::substrate_ca`]) for the Service's DNS
//! name, whatever address the daemon dials, and only then is the bearer token sent: it is
//! never put on an unverified channel.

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
            | Self::Other(s) => s,
        };
        f.write_str(text)
    }
}

/// Classify a gRPC status. Pure. `connection` is what broke the connection, as
/// the deck's own side saw it, and is quoted for a code that can mean that; it
/// is empty when the server answered. What the server wrote beside the code is
/// never passed here: it can repeat the request, its token included.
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

fn status_error(status: &tonic::Status) -> ControlError {
    // A connection that broke arrives as a status with the failure as its
    // source; one the server answered has none.
    let connection = std::error::Error::source(status)
        .map(super::kube::connection_cause)
        .unwrap_or_default();
    classify_status(status.code(), &connection)
}

type Authed = tonic::service::interceptor::InterceptedService<Channel, BearerToken>;

/// Adds the bearer token to every call.
#[derive(Clone)]
pub struct BearerToken(tonic::metadata::MetadataValue<tonic::metadata::Ascii>);

impl tonic::service::Interceptor for BearerToken {
    fn call(&mut self, mut req: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        req.metadata_mut().insert("authorization", self.0.clone());
        Ok(req)
    }
}

/// A connected control API client.
pub struct Control {
    client: api::control_client::ControlClient<Authed>,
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
        let value = format!("Bearer {token}").parse().map_err(|_| {
            ControlError::Other("the token holds characters a header cannot carry".into())
        })?;
        Ok(Self {
            client: api::control_client::ControlClient::with_interceptor(
                channel,
                BearerToken(value),
            ),
        })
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
            .map_err(|s| status_error(&s))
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
            .map_err(|s| status_error(&s))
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
        match self.client.create_actor_template(probe).await {
            Err(s) if s.code() == tonic::Code::InvalidArgument => Ok(true),
            Err(s) if s.code() == tonic::Code::PermissionDenied => Ok(false),
            Err(s) => Err(status_error(&s)),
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
                            status_error(&s)
                        ))
                    })
            }
        }
    }

    /// Whether the actor template `name` exists in `atespace`.
    pub async fn actor_template_exists(
        &mut self,
        atespace: &str,
        name: &str,
    ) -> Result<bool, ControlError> {
        match self
            .client
            .get_actor_template(api::GetActorTemplateRequest {
                actor_template: Some(object_ref(atespace, name)),
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(s) if s.code() == tonic::Code::NotFound => Ok(false),
            Err(s) => Err(status_error(&s)),
        }
    }

    /// Create `template`. One that already exists (another start created
    /// it first) is not an error: a template's name says all it holds.
    pub async fn create_actor_template(
        &mut self,
        template: api::ActorTemplate,
    ) -> Result<(), ControlError> {
        match self
            .client
            .create_actor_template(api::CreateActorTemplateRequest {
                actor_template: Some(template),
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(s) if s.code() == tonic::Code::AlreadyExists => Ok(()),
            Err(s) => Err(status_error(&s)),
        }
    }

    /// Create the actor `name` in `atespace` from `template`, suspended.
    pub async fn create_actor(
        &mut self,
        atespace: &str,
        name: &str,
        template: &str,
    ) -> Result<(), ControlError> {
        self.client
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
            .await
            .map(|_| ())
            .map_err(|s| match s.code() {
                tonic::Code::ResourceExhausted => {
                    ControlError::Other("the cluster has no room for the agent".to_string())
                }
                _ => status_error(&s),
            })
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
            .map_err(|s| status_error(&s))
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
            .map_err(|s| status_error(&s))
    }

    /// Resume the actor `actor`.
    pub async fn resume_actor(&mut self, atespace: &str, actor: &str) -> Result<(), ControlError> {
        self.client
            .resume_actor(api::ResumeActorRequest {
                actor: Some(object_ref(atespace, actor)),
            })
            .await
            .map(|_| ())
            .map_err(|s| match s.code() {
                tonic::Code::ResourceExhausted => {
                    ControlError::Other("the cluster has no room for the agent".to_string())
                }
                _ => status_error(&s),
            })
    }

    /// The actor's state ([`api::ActorState`] as its number) and, when it
    /// crashed, why.
    pub async fn actor_state(
        &mut self,
        atespace: &str,
        actor: &str,
    ) -> Result<(i32, Option<String>), ControlError> {
        let actor = self
            .client
            .get_actor(api::GetActorRequest {
                actor: Some(object_ref(atespace, actor)),
            })
            .await
            .map_err(|s| status_error(&s))?
            .into_inner();
        let status = actor.status.unwrap_or_default();
        Ok((
            status.state,
            status.crash.map(|c| c.message).filter(|m| !m.is_empty()),
        ))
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
            Err(s) => Err(status_error(&s)),
        }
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
}

struct ActorPolicy<'a> {
    control: &'a mut Control,
    atespace: &'a str,
    actor: &'a str,
}

impl PolicyCalls for ActorPolicy<'_> {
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
    let current = calls
        .read()
        .await
        .map_err(|s| PolicyWriteError::Refused(status_error(&s)))?;
    let mut written_over = stamp(&current);
    let Err(lost) = calls.write(over(&current), current.is_none()).await else {
        return Ok(());
    };
    if !may_have_been_applied(lost.code()) {
        return Err(PolicyWriteError::Refused(status_error(&lost)));
    }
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
                    Err(s) => return Err(PolicyWriteError::Unconfirmed(status_error(&s))),
                }
            }
            tokio::time::sleep(SETTLE_PAUSE).await;
        }
    };
    tokio::time::timeout(SETTLE_LIMIT, settle)
        .await
        .unwrap_or_else(|_| Err(PolicyWriteError::Unconfirmed(status_error(&lost))))
}

#[cfg(test)]
mod error_text_tests {
    use super::*;

    /// Scenario: the control API answers each gRPC code with a sentinel in its message. The error names the code and never the message, and an `Unavailable` whose message speaks of a certificate is not taken for a TLS failure of the deck's. A status whose source is a refused connection says so, and one whose source can quote the server says only that the connection broke.
    #[test]
    fn an_error_names_the_code_and_never_the_server_s_message() {
        for n in 1..=16 {
            let code = tonic::Code::from_i32(n);
            let error = status_error(&tonic::Status::new(code, "SENTINEL certificate"));
            let text = error.to_string();
            assert!(!text.contains("SENTINEL"), "{text}");
            assert!(text.contains(&format!("{code:?}")), "{code:?}: {text}");
            assert!(!matches!(error, ControlError::Tls(_)), "{error:?}");
        }
        let broken = |source: std::io::Error| {
            let mut status = tonic::Status::new(tonic::Code::Unavailable, "SENTINEL");
            status.set_source(std::sync::Arc::new(source));
            status_error(&status)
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

//! PRD #2662: the deck's client for Substrate's control API (gRPC on TLS,
//! `api.ate-system.svc:443` inside the cluster, exposed to the daemon at the
//! `control_api` address).
//!
//! The server's certificate is verified against the cluster's serving CA
//! ([`super::cluster::serving_ca`]) for the Service's DNS name, whatever
//! address the daemon dials, and only then is the bearer token sent: it is
//! never put on an unverified channel.

use std::time::Duration;

use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};

use super::ateapi_v1 as api;
use super::cluster::control_api_server_name;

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

/// Classify a gRPC status. Pure.
pub fn classify_status(code: tonic::Code, message: &str) -> ControlError {
    let message: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    match code {
        tonic::Code::Unauthenticated => ControlError::Unauthenticated(message),
        tonic::Code::PermissionDenied => ControlError::PermissionDenied(message),
        tonic::Code::NotFound => ControlError::NotFound(message),
        tonic::Code::Unavailable | tonic::Code::DeadlineExceeded => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake")
            {
                ControlError::Tls(message)
            } else {
                ControlError::Unreachable(message)
            }
        }
        _ => ControlError::Other(format!("{code:?}: {message}")),
    }
}

fn status_error(status: &tonic::Status) -> ControlError {
    // A transport failure arrives as a status whose source chain says what
    // happened; fold it into the message so TLS failures are told apart.
    let mut message = status.message().to_string();
    let mut source = std::error::Error::source(status);
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    classify_status(status.code(), &message)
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

    /// The number of actors in `atespace` on the first page.
    pub async fn count_actors(&mut self, atespace: &str) -> Result<usize, ControlError> {
        self.client
            .list_actors(api::ListActorsRequest {
                atespace: atespace.to_string(),
                options: None,
            })
            .await
            .map(|r| r.into_inner().actors.len())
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
    /// change to the actor's DNS within seconds, without a restart.
    pub async fn update_actor_egress_policy(
        &mut self,
        atespace: &str,
        actor: &str,
        mut policy: api::EgressPolicy,
    ) -> Result<(), ControlError> {
        let current = match self
            .client
            .get_actor_egress_policy(api::GetActorEgressPolicyRequest {
                actor: Some(object_ref(atespace, actor)),
                name: super::egress::EGRESS_POLICY.to_string(),
            })
            .await
        {
            Ok(found) => found.into_inner(),
            Err(s) if s.code() == tonic::Code::NotFound => {
                return self
                    .create_actor_egress_policy(atespace, actor, policy)
                    .await;
            }
            Err(s) => return Err(status_error(&s)),
        };
        // The update's preconditions: the current policy's UID and version.
        if let (Some(meta), Some(found)) = (policy.metadata.as_mut(), current.metadata) {
            meta.uid = found.uid;
            meta.version = found.version;
        }
        self.client
            .update_actor_egress_policy(api::UpdateActorEgressPolicyRequest {
                actor: Some(object_ref(atespace, actor)),
                egress_policy: Some(policy),
            })
            .await
            .map(|_| ())
            .map_err(|s| status_error(&s))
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

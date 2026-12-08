//! PRD #2662: a minimal Kubernetes API client for the deck's Substrate
//! connection, built on the `reqwest` client the crate already has.
//!
//! The deck needs a handful of Kubernetes calls and no watch, informer or
//! typed API: reading the cluster's version, listing `ClusterTrustBundle`s
//! (the CA that signs Substrate's serving certificates), creating a
//! `TokenRequest` (a control API token for Substrate's client service
//! account) and a `PodCertificateRequest` (the router identity), so this is a
//! JSON-over-HTTPS client rather than a full Kubernetes crate.
//!
//! The kubeconfig is read as `kubectl` reads it for these cases: the selected
//! (or current) context's cluster `server`, `certificate-authority(-data)` or
//! `insecure-skip-tls-verify`, and its user's `token`, `tokenFile`,
//! `client-certificate(-data)` with `client-key(-data)`, or an `exec`
//! credential plugin (the form cloud providers use). Relative file paths are
//! read against the kubeconfig's own folder. What it does not read is refused
//! with its name (`auth-provider`, basic auth, `tls-server-name`,
//! `proxy-url`), never ignored. Credentials stay in memory: nothing here
//! writes or logs one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use yaml_rust2::{Yaml, YamlLoader};

/// How long one Kubernetes request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long an `exec` credential plugin may run.
const EXEC_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a Kubernetes step failed, classified for the connection check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KubeError {
    /// No kubeconfig at the path, or none found by the standard lookup.
    KubeconfigMissing(String),
    /// The kubeconfig is there and cannot be used: not YAML, no such context,
    /// a form of credential this deck does not read, an unreadable file it
    /// names.
    KubeconfigInvalid(String),
    /// The API server did not answer: refused, unresolvable, timed out.
    Unreachable(String),
    /// TLS to the API server failed: its certificate was not trusted.
    Tls(String),
    /// The API server refused the credentials (401).
    Unauthorized(String),
    /// The credentials are valid and lack a permission (403).
    Forbidden(String),
    /// The resource or API is not there (404).
    NotFound(String),
    /// Any other answer.
    Api(String),
}

impl std::fmt::Display for KubeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::KubeconfigMissing(s)
            | Self::KubeconfigInvalid(s)
            | Self::Unreachable(s)
            | Self::Tls(s)
            | Self::Unauthorized(s)
            | Self::Forbidden(s)
            | Self::NotFound(s)
            | Self::Api(s) => s,
        };
        f.write_str(text)
    }
}

/// The kubeconfig file the deck reads: `explicit` when given, else the first
/// entry of `kubeconfig_env` (the daemon's `KUBECONFIG`), else
/// `~/.kube/config` under `home`.
pub fn kubeconfig_path(
    explicit: Option<&Path>,
    kubeconfig_env: Option<&str>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    let separator = if cfg!(windows) { ';' } else { ':' };
    if let Some(first) =
        kubeconfig_env.and_then(|v| v.split(separator).find(|p| !p.trim().is_empty()))
    {
        return Some(PathBuf::from(first));
    }
    home.map(|h| h.join(".kube").join("config"))
}

/// What the selected context resolves to, before any credential is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeconfigContext {
    pub context: String,
    pub server: String,
    /// The CA's PEM, when the kubeconfig names one.
    pub ca_pem: Option<Vec<u8>>,
    pub insecure: bool,
    pub credential: Credential,
}

/// The user's credential, as the kubeconfig gives it.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    None,
    Token(String),
    ClientCert { cert_pem: Vec<u8>, key_pem: Vec<u8> },
    Exec(ExecPlugin),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print key material, even in a test failure.
        f.write_str(match self {
            Self::None => "Credential::None",
            Self::Token(_) => "Credential::Token(..)",
            Self::ClientCert { .. } => "Credential::ClientCert(..)",
            Self::Exec(_) => "Credential::Exec(..)",
        })
    }
}

impl Credential {
    /// The kind of credential, in words, for the check's report.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::None => "no credential",
            Self::Token(_) => "a bearer token",
            Self::ClientCert { .. } => "a client certificate",
            Self::Exec(_) => "an exec credential plugin",
        }
    }
}

/// A kubeconfig `exec` credential plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecPlugin {
    pub api_version: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

fn s<'a>(y: &'a Yaml, key: &str) -> Option<&'a str> {
    y[key].as_str().filter(|v| !v.is_empty())
}

fn named<'a>(doc: &'a Yaml, list: &str, name: &str, inner: &str) -> Option<&'a Yaml> {
    doc[list]
        .as_vec()?
        .iter()
        .find(|e| e["name"].as_str() == Some(name))
        .map(|e| &e[inner])
        .filter(|y| !y.is_badvalue())
}

/// Parse kubeconfig `text` (read from `path`, against whose folder relative
/// paths resolve) and resolve `context` (or its current context). Pure apart
/// from reading the files the kubeconfig itself names.
pub fn parse_kubeconfig(
    text: &str,
    path: &Path,
    context: Option<&str>,
) -> Result<KubeconfigContext, KubeError> {
    let invalid = |why: String| KubeError::KubeconfigInvalid(format!("{}: {why}", path.display()));
    let docs =
        YamlLoader::load_from_str(text).map_err(|_| invalid("it is not valid YAML".into()))?;
    let doc = docs.first().ok_or_else(|| invalid("it is empty".into()))?;
    let context_name = match context {
        Some(c) => c.to_string(),
        None => s(doc, "current-context")
            .ok_or_else(|| {
                invalid("it has no current-context; set the Substrate context setting".into())
            })?
            .to_string(),
    };
    let ctx = named(doc, "contexts", &context_name, "context")
        .ok_or_else(|| invalid(format!("it has no context named {context_name:?}")))?;
    let cluster_name = s(ctx, "cluster")
        .ok_or_else(|| invalid(format!("context {context_name:?} names no cluster")))?;
    let cluster = named(doc, "clusters", cluster_name, "cluster")
        .ok_or_else(|| invalid(format!("it has no cluster named {cluster_name:?}")))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let read_named = |file: &str| -> Result<Vec<u8>, KubeError> {
        let p = Path::new(file);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        };
        std::fs::read(&p).map_err(|e| {
            invalid(format!(
                "the file it names, {}, could not be read: {e}",
                p.display()
            ))
        })
    };
    let decode = |field: &str, data: &str| -> Result<Vec<u8>, KubeError> {
        base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .map_err(|_| invalid(format!("{field} is not valid base64")))
    };
    let server = s(cluster, "server")
        .ok_or_else(|| invalid(format!("cluster {cluster_name:?} has no server")))?
        .to_string();
    if !server.starts_with("https://") {
        return Err(invalid(format!(
            "cluster {cluster_name:?}'s server is not an https:// address"
        )));
    }
    for unsupported in ["tls-server-name", "proxy-url"] {
        if s(cluster, unsupported).is_some() {
            return Err(invalid(format!(
                "cluster {cluster_name:?} sets {unsupported}, which this deck does not support yet"
            )));
        }
    }
    let ca_pem = match (
        s(cluster, "certificate-authority-data"),
        s(cluster, "certificate-authority"),
    ) {
        (Some(data), _) => Some(decode("certificate-authority-data", data)?),
        (None, Some(file)) => Some(read_named(file)?),
        (None, None) => None,
    };
    let insecure = cluster["insecure-skip-tls-verify"]
        .as_bool()
        .unwrap_or(false);

    let credential = match s(ctx, "user") {
        None => Credential::None,
        Some(user_name) => {
            let user = named(doc, "users", user_name, "user")
                .ok_or_else(|| invalid(format!("it has no user named {user_name:?}")))?;
            if !user["auth-provider"].is_badvalue() {
                return Err(invalid(format!(
                    "user {user_name:?} uses an auth-provider, which this deck does not support; use an exec credential plugin"
                )));
            }
            if s(user, "username").is_some() || s(user, "password").is_some() {
                return Err(invalid(format!(
                    "user {user_name:?} uses a username and password, which this deck does not support"
                )));
            }
            let cert = match (
                s(user, "client-certificate-data"),
                s(user, "client-certificate"),
            ) {
                (Some(d), _) => Some(decode("client-certificate-data", d)?),
                (None, Some(f)) => Some(read_named(f)?),
                _ => None,
            };
            let key = match (s(user, "client-key-data"), s(user, "client-key")) {
                (Some(d), _) => Some(decode("client-key-data", d)?),
                (None, Some(f)) => Some(read_named(f)?),
                _ => None,
            };
            if let Some(token) = s(user, "token") {
                Credential::Token(token.to_string())
            } else if let Some(file) = s(user, "tokenFile") {
                let bytes = read_named(file)?;
                Credential::Token(String::from_utf8_lossy(&bytes).trim().to_string())
            } else if let (Some(cert_pem), Some(key_pem)) = (cert.clone(), key.clone()) {
                Credential::ClientCert { cert_pem, key_pem }
            } else if cert.is_some() || key.is_some() {
                return Err(invalid(format!(
                    "user {user_name:?} has a client certificate without its key, or a key without its certificate"
                )));
            } else if !user["exec"].is_badvalue() {
                let exec = &user["exec"];
                let command = s(exec, "command")
                    .ok_or_else(|| {
                        invalid(format!("user {user_name:?}'s exec plugin names no command"))
                    })?
                    .to_string();
                let args = exec["args"]
                    .as_vec()
                    .map(|v| {
                        v.iter()
                            .filter_map(|a| a.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let env = exec["env"]
                    .as_vec()
                    .map(|v| {
                        v.iter()
                            .filter_map(|e| {
                                Some((s(e, "name")?.to_string(), e["value"].as_str()?.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Credential::Exec(ExecPlugin {
                    api_version: s(exec, "apiVersion")
                        .unwrap_or("client.authentication.k8s.io/v1")
                        .to_string(),
                    command,
                    args,
                    env,
                })
            } else {
                Credential::None
            }
        }
    };
    Ok(KubeconfigContext {
        context: context_name,
        server: server.trim_end_matches('/').to_string(),
        ca_pem,
        insecure,
        credential,
    })
}

/// Read and parse the kubeconfig at `path`.
pub fn load_kubeconfig(path: &Path, context: Option<&str>) -> Result<KubeconfigContext, KubeError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(KubeError::KubeconfigMissing(format!(
                "there is no kubeconfig at {}",
                path.display()
            )));
        }
        Err(e) => {
            return Err(KubeError::KubeconfigInvalid(format!(
                "{} could not be read: {e}",
                path.display()
            )));
        }
    };
    parse_kubeconfig(&text, path, context)
}

/// What an exec plugin answered.
enum ExecAnswer {
    Token(String),
    ClientCert { cert_pem: Vec<u8>, key_pem: Vec<u8> },
}

async fn run_exec(plugin: &ExecPlugin) -> Result<ExecAnswer, KubeError> {
    let invalid = |why: String| {
        KubeError::KubeconfigInvalid(format!(
            "the exec credential plugin {}: {why}",
            plugin.command
        ))
    };
    let info = serde_json::json!({
        "apiVersion": plugin.api_version,
        "kind": "ExecCredential",
        "spec": {"interactive": false},
    });
    let mut cmd = tokio::process::Command::new(&plugin.command);
    cmd.args(&plugin.args)
        .envs(plugin.env.iter().map(|(k, v)| (k, v)))
        .env("KUBERNETES_EXEC_INFO", info.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(EXEC_TIMEOUT, cmd.output())
        .await
        .map_err(|_| invalid(format!("did not answer within {}s", EXEC_TIMEOUT.as_secs())))?
        .map_err(|e| invalid(format!("could not run: {e}")))?;
    if !output.status.success() {
        // Its stderr is its own diagnostic, not a credential; keep one line.
        let first = String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>();
        return Err(invalid(format!("exited with {}: {first}", output.status)));
    }
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| invalid("did not print an ExecCredential".into()))?;
    let status = &answer["status"];
    if let Some(token) = status["token"].as_str().filter(|t| !t.is_empty()) {
        return Ok(ExecAnswer::Token(token.to_string()));
    }
    match (
        status["clientCertificateData"].as_str(),
        status["clientKeyData"].as_str(),
    ) {
        (Some(cert), Some(key)) => Ok(ExecAnswer::ClientCert {
            cert_pem: cert.as_bytes().to_vec(),
            key_pem: key.as_bytes().to_vec(),
        }),
        _ => Err(invalid(
            "answered no token and no client certificate".into(),
        )),
    }
}

/// A connected client for one cluster, from a kubeconfig context.
pub struct KubeClient {
    http: reqwest::Client,
    server: String,
    bearer: Option<String>,
}

impl KubeClient {
    /// Build the client: run the exec plugin if there is one, and set up TLS
    /// with the kubeconfig's CA and client certificate.
    pub async fn connect(cfg: &KubeconfigContext) -> Result<Self, KubeError> {
        let invalid = |why: String| KubeError::KubeconfigInvalid(why);
        let mut builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(10));
        if let Some(ca) = &cfg.ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(ca).map_err(|_| {
                invalid("the kubeconfig's certificate authority is not a PEM certificate".into())
            })?;
            builder = builder.tls_certs_only(certs);
        }
        if cfg.insecure {
            builder = builder.danger_accept_invalid_certs(true);
        }
        let (cert_key, bearer) = match &cfg.credential {
            Credential::None => (None, None),
            Credential::Token(t) => (None, Some(t.clone())),
            Credential::ClientCert { cert_pem, key_pem } => {
                (Some((cert_pem.clone(), key_pem.clone())), None)
            }
            Credential::Exec(plugin) => match run_exec(plugin).await? {
                ExecAnswer::Token(t) => (None, Some(t)),
                ExecAnswer::ClientCert { cert_pem, key_pem } => (Some((cert_pem, key_pem)), None),
            },
        };
        if let Some((cert_pem, key_pem)) = cert_key {
            let mut pem = key_pem;
            pem.push(b'\n');
            pem.extend_from_slice(&cert_pem);
            let identity = reqwest::Identity::from_pem(&pem).map_err(|_| {
                invalid("the kubeconfig's client certificate or key is not usable PEM".into())
            })?;
            builder = builder.identity(identity);
        }
        let http = builder
            .build()
            .map_err(|e| invalid(format!("the cluster's TLS settings could not be used: {e}")))?;
        Ok(Self {
            http,
            server: cfg.server.clone(),
            bearer,
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.server))
            .header("Accept", "application/json");
        if let Some(token) = &self.bearer {
            req = req.bearer_auth(token);
        }
        req
    }

    async fn send(
        &self,
        req: reqwest::RequestBuilder,
        what: &str,
    ) -> Result<serde_json::Value, KubeError> {
        let resp = req
            .send()
            .await
            .map_err(|e| classify_transport(&e, &self.server))?;
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        if status.is_success() {
            return Ok(body);
        }
        let message = body["message"]
            .as_str()
            .map(|m| {
                m.chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect::<String>()
            })
            .unwrap_or_else(|| status.to_string());
        Err(match status.as_u16() {
            401 => KubeError::Unauthorized(format!(
                "{what}: the cluster refused the kubeconfig's credentials ({message})"
            )),
            403 => KubeError::Forbidden(format!("{what}: {message}")),
            404 => KubeError::NotFound(format!("{what}: {message}")),
            _ => KubeError::Api(format!("{what}: {status}: {message}")),
        })
    }

    /// GET `path`.
    pub async fn get(&self, path: &str, what: &str) -> Result<serde_json::Value, KubeError> {
        self.send(self.request(reqwest::Method::GET, path), what)
            .await
    }

    /// POST `body` to `path`.
    pub async fn post(
        &self,
        path: &str,
        body: &serde_json::Value,
        what: &str,
    ) -> Result<serde_json::Value, KubeError> {
        self.send(self.request(reqwest::Method::POST, path).json(body), what)
            .await
    }

    /// DELETE `path`.
    pub async fn delete(&self, path: &str, what: &str) -> Result<serde_json::Value, KubeError> {
        self.send(self.request(reqwest::Method::DELETE, path), what)
            .await
    }

    /// The API server's version (`gitVersion`), which proves it answered and
    /// accepted the credentials.
    pub async fn server_version(&self) -> Result<String, KubeError> {
        let v = self
            .get("/version", "reading the cluster's version")
            .await?;
        Ok(v["gitVersion"].as_str().unwrap_or("unknown").to_string())
    }

    /// Whether the cluster serves `resource` in `group_version` (e.g.
    /// `certificates.k8s.io/v1`).
    pub async fn serves(&self, group_version: &str, resource: &str) -> Result<bool, KubeError> {
        match self
            .get(
                &format!("/apis/{group_version}"),
                "discovering the cluster's APIs",
            )
            .await
        {
            Ok(v) => Ok(v["resources"]
                .as_array()
                .is_some_and(|r| r.iter().any(|e| e["name"].as_str() == Some(resource)))),
            Err(KubeError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// Classify a transport failure: TLS (an untrusted certificate) or the
/// server not answering.
fn classify_transport(e: &reqwest::Error, server: &str) -> KubeError {
    let mut chain = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        chain.push_str(": ");
        chain.push_str(&s.to_string());
        source = s.source();
    }
    let lower = chain.to_ascii_lowercase();
    if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake") {
        KubeError::Tls(format!("TLS to {server} failed: {}", tail(&chain)))
    } else {
        KubeError::Unreachable(format!("{server} did not answer: {}", tail(&chain)))
    }
}

fn tail(chain: &str) -> String {
    chain
        .rsplit(": ")
        .next()
        .unwrap_or(chain)
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

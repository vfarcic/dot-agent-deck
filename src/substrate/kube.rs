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
//! (or current) context's cluster `server` and `certificate-authority(-data)`,
//! and its user's `token`, `tokenFile`, `client-certificate(-data)` with
//! `client-key(-data)`, or an `exec` credential plugin (the form cloud
//! providers use). Relative file paths, and an exec plugin's `command` when it
//! names a path, are read against the kubeconfig's own folder; a bare command
//! name is looked up on `PATH`, as `kubectl` does. These fields are refused
//! with their name rather than ignored: the cluster's `tls-server-name`,
//! `proxy-url` and `insecure-skip-tls-verify: true`, and the user's
//! `auth-provider`, `username`/`password`, the impersonation fields (`as`,
//! `as-uid`, `as-groups`, `as-user-extra`), and an exec plugin's
//! `interactiveMode: Always` or `provideClusterInfo: true`. Other fields this
//! module does not name are not read. Credentials stay in memory: nothing
//! here writes or logs one, and an exec plugin's own output is not copied
//! into an error.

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
    /// The kubeconfig user it belongs to, to name it in an error.
    pub user: String,
    pub api_version: String,
    /// The program: an absolute path, a path resolved against the
    /// kubeconfig's folder, or a bare name looked up on `PATH`.
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

fn s<'a>(y: &'a Yaml, key: &str) -> Option<&'a str> {
    y[key].as_str().filter(|v| !v.is_empty())
}

/// Whether `y` holds a value: an absent key and an explicit YAML `null` (as
/// `kubectl config` and client-go write unset fields) are both "not there".
fn present(y: &Yaml) -> bool {
    !y.is_badvalue() && !y.is_null()
}

/// `text` without control characters, at most `max` characters: for a
/// string the cluster or a server answered, before it reaches a terminal.
pub(crate) fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// Whether `command` names a path rather than a program to look up on
/// `PATH`: it holds a path separator, as client-go decides it.
fn names_a_path(command: &str) -> bool {
    command.contains('/') || (cfg!(windows) && command.contains('\\'))
}

/// The program an exec plugin's `command` runs, resolved as client-go
/// resolves it: a relative path is read against the kubeconfig's folder
/// `dir`, never the daemon's working directory; a bare name stays a name, for
/// a `PATH` lookup.
pub fn resolve_exec_command(command: &str, dir: &Path) -> PathBuf {
    let path = Path::new(command);
    if names_a_path(command) && !path.is_absolute() {
        dir.join(path)
    } else {
        path.to_path_buf()
    }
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
    // The cluster's certificate is where the check learns the CA it then
    // trusts for Substrate, and the credentials go to it: an unverified
    // server would undo both.
    if cluster["insecure-skip-tls-verify"].as_bool() == Some(true) {
        return Err(invalid(format!(
            "cluster {cluster_name:?} sets insecure-skip-tls-verify, which this deck refuses: it sends credentials to the cluster and trusts the certificate authority the cluster names, so it needs the cluster's own certificate verified; give its certificate-authority instead"
        )));
    }
    let ca_pem = match (
        s(cluster, "certificate-authority-data"),
        s(cluster, "certificate-authority"),
    ) {
        (Some(data), _) => Some(decode("certificate-authority-data", data)?),
        (None, Some(file)) => Some(read_named(file)?),
        (None, None) => None,
    };
    let credential = match s(ctx, "user") {
        None => Credential::None,
        Some(user_name) => {
            let user = named(doc, "users", user_name, "user")
                .ok_or_else(|| invalid(format!("it has no user named {user_name:?}")))?;
            if present(&user["auth-provider"]) {
                return Err(invalid(format!(
                    "user {user_name:?} uses an auth-provider, which this deck does not support; use an exec credential plugin"
                )));
            }
            if s(user, "username").is_some() || s(user, "password").is_some() {
                return Err(invalid(format!(
                    "user {user_name:?} uses a username and password, which this deck does not support"
                )));
            }
            // Ignoring an impersonation field would act as the user's own
            // identity, not the one the kubeconfig asks for.
            for field in ["as", "as-uid", "as-groups", "as-user-extra"] {
                if present(&user[field]) {
                    return Err(invalid(format!(
                        "user {user_name:?} sets {field} (impersonation), which this deck does not support"
                    )));
                }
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
                let token = String::from_utf8_lossy(&bytes).trim().to_string();
                if token.is_empty() {
                    return Err(invalid(format!(
                        "user {user_name:?}'s tokenFile {file} is empty"
                    )));
                }
                Credential::Token(token)
            } else if let (Some(cert_pem), Some(key_pem)) = (cert.clone(), key.clone()) {
                Credential::ClientCert { cert_pem, key_pem }
            } else if cert.is_some() || key.is_some() {
                return Err(invalid(format!(
                    "user {user_name:?} has a client certificate without its key, or a key without its certificate"
                )));
            } else if present(&user["exec"]) {
                let exec = &user["exec"];
                let command = s(exec, "command").ok_or_else(|| {
                    invalid(format!("user {user_name:?}'s exec plugin names no command"))
                })?;
                if exec["interactiveMode"].as_str() == Some("Always") {
                    return Err(invalid(format!(
                        "user {user_name:?}'s exec plugin sets interactiveMode: Always, and the deck's daemon has no terminal to give it"
                    )));
                }
                if exec["provideClusterInfo"].as_bool() == Some(true) {
                    return Err(invalid(format!(
                        "user {user_name:?}'s exec plugin sets provideClusterInfo, which this deck does not support"
                    )));
                }
                let command = resolve_exec_command(command, dir);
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
                    user: user_name.to_string(),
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
    // Named by its kubeconfig user, not its command line: nothing the
    // plugin was given or printed is copied into the error.
    let invalid = |why: String| {
        KubeError::KubeconfigInvalid(format!(
            "the exec credential plugin of user {:?} {why}",
            plugin.user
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
        .map_err(|e| invalid(format!("could not run: {}", e.kind())))?;
    if !output.status.success() {
        // Its stderr is not copied: a plugin may print a token or a key in
        // its diagnostics, and this error reaches the clients.
        return Err(invalid(format!(
            "failed ({}); run it yourself to see why",
            output.status
        )));
    }
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| invalid("did not print an ExecCredential".into()))?;
    let status = &answer["status"];
    if let Some(token) = status["token"].as_str().filter(|t| !t.is_empty()) {
        return Ok(ExecAnswer::Token(token.to_string()));
    }
    match (
        status["clientCertificateData"]
            .as_str()
            .filter(|c| !c.is_empty()),
        status["clientKeyData"].as_str().filter(|k| !k.is_empty()),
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

/// A connected client for one cluster, from a kubeconfig context. Cloning it
/// shares the connection pool.
#[derive(Clone)]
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
        let body = resp.json::<serde_json::Value>().await;
        if status.is_success() {
            // A 200 that is not JSON is not the Kubernetes API: a proxy, a
            // login page or another service on that address.
            return body.map_err(|_| {
                KubeError::Api(format!(
                    "{what}: {} answered, but not as the Kubernetes API (its answer is not JSON)",
                    self.server
                ))
            });
        }
        let body = body.unwrap_or(serde_json::Value::Null);
        let message = body["message"]
            .as_str()
            .map(|m| clean(m, 300))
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
        v["gitVersion"]
            .as_str()
            .map(|version| clean(version, 64))
            .filter(|version| !version.is_empty())
            .ok_or_else(|| {
                KubeError::Api(format!(
                    "reading the cluster's version: {} answered, but not with a Kubernetes version",
                    self.server
                ))
            })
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
    clean(chain.rsplit(": ").next().unwrap_or(chain), 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &str = "LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0tCg=="; // "-----BEGIN CERTIFICATE-----\n"

    /// A kubeconfig whose one context `dev` points at cluster `c` and user
    /// `u`, with `cluster` and `user` as the two maps' extra lines.
    fn kubeconfig(cluster: &str, user: &str) -> String {
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: dev\ncontexts:\n- name: dev\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster:\n    server: https://k.example:6443\n{cluster}users:\n- name: u\n  user:\n{user}"
        )
    }

    fn parse(text: &str) -> Result<KubeconfigContext, KubeError> {
        parse_kubeconfig(text, Path::new("/cfg/kube/config"), None)
    }

    fn refused(text: &str, why: &str) {
        match parse(text) {
            Err(KubeError::KubeconfigInvalid(m)) => assert!(m.contains(why), "{m:?} lacks {why:?}"),
            other => panic!("expected a refusal naming {why:?}, got {other:?}"),
        }
    }

    #[test]
    fn kubeconfig_path_prefers_the_setting_then_kubeconfig_then_home() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(
            kubeconfig_path(Some(Path::new("/x/k")), Some("/y/k"), Some(Path::new("/h"))),
            Some(PathBuf::from("/x/k"))
        );
        assert_eq!(
            kubeconfig_path(
                None,
                Some(&format!("{sep}/y/k{sep}/z/k")),
                Some(Path::new("/h"))
            ),
            Some(PathBuf::from("/y/k"))
        );
        assert_eq!(
            kubeconfig_path(None, Some(" "), Some(Path::new("/h"))),
            Some(Path::new("/h").join(".kube").join("config"))
        );
        assert_eq!(kubeconfig_path(None, None, None), None);
    }

    #[test]
    fn each_supported_credential_form_parses() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = dir.path().join("config");
        std::fs::write(dir.path().join("token"), "  tok-from-file \n").unwrap();
        std::fs::write(dir.path().join("cert.pem"), "CERT").unwrap();
        std::fs::write(dir.path().join("key.pem"), "KEY").unwrap();
        let at = |text: &str| parse_kubeconfig(text, &path, None).unwrap().credential;

        assert_eq!(
            at(&kubeconfig("", "    token: abc\n")),
            Credential::Token("abc".into())
        );
        assert_eq!(
            at(&kubeconfig("", "    tokenFile: token\n")),
            Credential::Token("tok-from-file".into())
        );
        assert_eq!(
            at(&kubeconfig(
                "",
                "    client-certificate: cert.pem\n    client-key: key.pem\n"
            )),
            Credential::ClientCert {
                cert_pem: b"CERT".to_vec(),
                key_pem: b"KEY".to_vec()
            }
        );
        assert_eq!(
            at(&kubeconfig(
                "",
                "    client-certificate-data: Q0VSVA==\n    client-key-data: S0VZ\n"
            )),
            Credential::ClientCert {
                cert_pem: b"CERT".to_vec(),
                key_pem: b"KEY".to_vec()
            }
        );
        let Credential::Exec(plugin) = at(&kubeconfig(
            "",
            "    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n      command: aws\n      args: [eks, get-token]\n      env:\n      - {name: AWS_PROFILE, value: dev}\n      interactiveMode: IfAvailable\n",
        )) else {
            panic!("an exec plugin")
        };
        assert_eq!(plugin.user, "u");
        assert_eq!(plugin.command, PathBuf::from("aws"));
        assert_eq!(plugin.args, ["eks", "get-token"]);
        assert_eq!(plugin.env, [("AWS_PROFILE".to_string(), "dev".to_string())]);
        assert_eq!(plugin.api_version, "client.authentication.k8s.io/v1beta1");
        assert_eq!(at(&kubeconfig("", "    {}\n")), Credential::None);
        std::fs::write(dir.path().join("blank"), " \n").unwrap();
        assert!(matches!(
            parse_kubeconfig(&kubeconfig("", "    tokenFile: blank\n"), &path, None),
            Err(KubeError::KubeconfigInvalid(m)) if m.contains("is empty")
        ));

        let full = parse_kubeconfig(
            &kubeconfig(
                &format!("    certificate-authority-data: {CA}\n"),
                "    token: t\n",
            ),
            &path,
            Some("dev"),
        )
        .unwrap();
        assert_eq!(full.context, "dev");
        assert_eq!(full.server, "https://k.example:6443");
        assert_eq!(
            full.ca_pem.as_deref(),
            Some(&b"-----BEGIN CERTIFICATE-----\n"[..])
        );
    }

    #[test]
    fn explicit_nulls_are_read_as_absent() {
        // As `kubectl config` and client-go write unset fields.
        let text = kubeconfig(
            "    insecure-skip-tls-verify: null\n    proxy-url: null\n",
            "    token: abc\n    auth-provider: null\n    exec: null\n    as: null\n    as-groups: null\n",
        );
        assert_eq!(
            parse(&text).unwrap().credential,
            Credential::Token("abc".into())
        );
        let text = kubeconfig("", "    exec: null\n");
        assert_eq!(parse(&text).unwrap().credential, Credential::None);
    }

    #[test]
    fn what_the_deck_does_not_support_is_refused_by_name() {
        refused("{{", "not valid YAML");
        refused(
            &kubeconfig("", "    token: t\n").replace("current-context: dev\n", ""),
            "current-context",
        );
        refused(
            &kubeconfig("", "    token: t\n").replace("cluster: c, ", ""),
            "names no cluster",
        );
        refused(
            &kubeconfig("", "    token: t\n").replace("name: c\n", "name: other\n"),
            "no cluster named",
        );
        refused(
            &kubeconfig("", "    token: t\n").replace("name: u\n", "name: other\n"),
            "no user named",
        );
        refused(
            &kubeconfig("", "    token: t\n").replace("https://", "http://"),
            "https://",
        );
        for (cluster, why) in [
            ("    tls-server-name: x\n", "tls-server-name"),
            ("    proxy-url: http://p:3128\n", "proxy-url"),
            (
                "    insecure-skip-tls-verify: true\n",
                "insecure-skip-tls-verify",
            ),
            ("    certificate-authority-data: '%%'\n", "not valid base64"),
            (
                "    certificate-authority: missing.pem\n",
                "could not be read",
            ),
        ] {
            refused(&kubeconfig(cluster, "    token: t\n"), why);
        }
        for (user, why) in [
            ("    auth-provider: {name: gcp}\n", "auth-provider"),
            (
                "    username: me\n    password: pw\n",
                "username and password",
            ),
            ("    token: t\n    as: admin\n", "as (impersonation)"),
            ("    token: t\n    as-uid: \"1\"\n", "as-uid"),
            (
                "    token: t\n    as-groups: [system:masters]\n",
                "as-groups",
            ),
            (
                "    token: t\n    as-user-extra: {k: [v]}\n",
                "as-user-extra",
            ),
            ("    client-certificate-data: Q0VSVA==\n", "without its key"),
            ("    client-key-data: S0VZ\n", "without its key"),
            ("    exec: {apiVersion: v1}\n", "names no command"),
            (
                "    exec: {command: x, interactiveMode: Always}\n",
                "interactiveMode",
            ),
            (
                "    exec: {command: x, provideClusterInfo: true}\n",
                "provideClusterInfo",
            ),
        ] {
            refused(&kubeconfig("", user), why);
        }
    }

    #[test]
    fn an_exec_command_naming_a_path_resolves_against_the_kubeconfig_not_the_cwd() {
        let dir = Path::new("/cfg/kube");
        assert_eq!(
            resolve_exec_command("./get-token", dir),
            dir.join("./get-token")
        );
        assert_eq!(
            resolve_exec_command("bin/get-token", dir),
            dir.join("bin/get-token")
        );
        assert_eq!(
            resolve_exec_command("get-token", dir),
            PathBuf::from("get-token")
        );
        #[cfg(unix)]
        assert_eq!(
            resolve_exec_command("/usr/bin/aws", dir),
            PathBuf::from("/usr/bin/aws")
        );
        let Credential::Exec(plugin) = parse(&kubeconfig("", "    exec: {command: ./get-token}\n"))
            .unwrap()
            .credential
        else {
            panic!("an exec plugin")
        };
        assert_eq!(plugin.command, Path::new("/cfg/kube").join("./get-token"));
    }

    /// A plugin named by a relative path runs from beside the kubeconfig:
    /// no file of that name is in the process's working directory, so a
    /// lookup there would not have found it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_exec_plugin_that_runs_is_the_one_beside_the_kubeconfig() {
        use std::os::unix::fs::PermissionsExt as _;
        let kube_dir = crate::test_temp::tempdir().unwrap();
        let name = format!("dad-exec-{}", std::process::id());
        assert!(!std::env::current_dir().unwrap().join(&name).exists());
        let beside = kube_dir.path().join(&name);
        crate::test_isolation::write_script(
            &beside,
            "#!/bin/sh\nprintf '%s' '{\"apiVersion\":\"client.authentication.k8s.io/v1\",\"kind\":\"ExecCredential\",\"status\":{\"token\":\"beside\"}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = kubeconfig("", &format!("    exec: {{command: ./{name}}}\n"));
        let cfg = parse_kubeconfig(&text, &kube_dir.path().join("config"), None).unwrap();
        let Credential::Exec(plugin) = &cfg.credential else {
            panic!("an exec plugin")
        };
        match run_exec(plugin).await {
            Ok(ExecAnswer::Token(t)) => assert_eq!(t, "beside"),
            Ok(ExecAnswer::ClientCert { .. }) => panic!("a token was printed"),
            Err(e) => panic!("the plugin beside the kubeconfig did not run: {e}"),
        }
    }

    /// A failing plugin's stderr, which may hold a secret, is not copied into
    /// the error the clients see.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_plugin_s_stderr_is_not_copied_into_the_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let plugin_path = dir.path().join("leaky");
        crate::test_isolation::write_script(
            &plugin_path,
            "#!/bin/sh\necho 'token=SYNTHETIC-SECRET-2662' >&2\nexit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&plugin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plugin = ExecPlugin {
            user: "u".into(),
            api_version: "client.authentication.k8s.io/v1".into(),
            command: plugin_path.clone(),
            args: vec!["--secret-arg=SYNTHETIC-ARG-2662".into()],
            env: vec![],
        };
        let Err(error) = run_exec(&plugin).await else {
            panic!("the plugin failed")
        };
        let text = error.to_string();
        assert!(
            matches!(error, KubeError::KubeconfigInvalid(_)),
            "{error:?}"
        );
        assert!(
            text.contains("user \"u\"") && text.contains("failed"),
            "{text}"
        );
        for secret in ["SYNTHETIC-SECRET-2662", "SYNTHETIC-ARG-2662", "leaky"] {
            assert!(!text.contains(secret), "{secret} reached the error: {text}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn empty_certificate_fields_from_a_plugin_are_not_a_certificate() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let plugin_path = dir.path().join("empty");
        crate::test_isolation::write_script(
            &plugin_path,
            "#!/bin/sh\nprintf '%s' '{\"status\":{\"token\":\"\",\"clientCertificateData\":\"\",\"clientKeyData\":\"\"}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&plugin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plugin = ExecPlugin {
            user: "u".into(),
            api_version: "client.authentication.k8s.io/v1".into(),
            command: plugin_path,
            args: vec![],
            env: vec![],
        };
        let Err(error) = run_exec(&plugin).await else {
            panic!("an empty answer is refused")
        };
        assert!(
            error
                .to_string()
                .contains("answered no token and no client certificate"),
            "{error}"
        );
    }

    #[test]
    fn clean_strips_control_characters_and_bounds_the_length() {
        assert_eq!(clean("v1.3\u{1b}[31m0\n", 64), "v1.3[31m0");
        assert_eq!(clean(&"x".repeat(100), 10).len(), 10);
    }
}

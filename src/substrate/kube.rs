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
//! names a path, are read against the folder of the kubeconfig file that
//! holds the entry; a bare command name is looked up on `PATH`, as `kubectl`
//! does. A `KUBECONFIG` naming several files is merged as `kubectl` merges
//! it: files that do not exist are skipped, the first file to set
//! `current-context` sets it, and the first file to name a context, cluster
//! or user supplies it. Every file is read only when it is a regular file of
//! a bounded size ([`read_regular_file`]): a FIFO, a device or a directory
//! named as a credential is refused rather than read. The kubeconfig files
//! together are bounded too ([`MAX_KUBECONFIG_TOTAL_BYTES`]). These fields are refused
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
/// The largest kubeconfig file the deck reads.
pub const MAX_KUBECONFIG_BYTES: u64 = 16 << 20;
/// The most kubeconfig bytes the deck reads in all, over every file
/// `KUBECONFIG` names: a merged kubeconfig gets the budget of one file.
pub const MAX_KUBECONFIG_TOTAL_BYTES: u64 = MAX_KUBECONFIG_BYTES;
/// The largest file a kubeconfig names (a CA, a client certificate or key,
/// a token file), and the largest control API token file.
pub const MAX_CREDENTIAL_BYTES: u64 = 1 << 20;

fn not_regular() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, "it is not a regular file")
}

fn too_large(max: u64) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("it is larger than {max} bytes"),
    )
}

/// The bytes of the regular file at `path`, at most `max` of them. Anything
/// else — a FIFO, a socket, a device, a directory — is refused before it is
/// opened, so a credential path cannot block the reader on a pipe nobody
/// writes, and a file larger than `max` is refused rather than read whole.
/// A missing file keeps [`std::io::ErrorKind::NotFound`].
pub fn read_regular_file(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    if meta.len() > max {
        return Err(too_large(max));
    }
    read_opened_regular_file(path, max)
}

/// Open `path` and read it when what was opened is a regular file of at
/// most `max` bytes. The path may have been replaced since
/// [`read_regular_file`] looked at it, so the type is checked on the opened
/// descriptor; on Unix the open does not block (`O_NONBLOCK`), so a FIFO
/// swapped in returns at once and is refused instead of waiting for a
/// writer. `O_NONBLOCK` changes nothing for a regular file's reads.
fn read_opened_regular_file(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    if meta.len() > max {
        return Err(too_large(max));
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(too_large(max));
    }
    Ok(bytes)
}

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
    /// A create named an object that already exists, or a delete's UID
    /// precondition did not match the object there (409): the API server
    /// stored or deleted nothing for it.
    Conflict(String),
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
            | Self::Conflict(s)
            | Self::Api(s) => s,
        };
        f.write_str(text)
    }
}

/// The separator between the files `KUBECONFIG` names.
pub const KUBECONFIG_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// The kubeconfig files the deck reads, in merge order: `explicit` alone
/// when given, else every non-empty entry of `kubeconfig_env` (the daemon's
/// `KUBECONFIG`, without repeats), else `~/.kube/config` under `home`.
pub fn kubeconfig_paths(
    explicit: Option<&Path>,
    kubeconfig_env: Option<&str>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(path) = explicit {
        return vec![path.to_path_buf()];
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in kubeconfig_env
        .unwrap_or("")
        .split(KUBECONFIG_SEPARATOR)
        .filter(|p| !p.trim().is_empty())
    {
        let path = PathBuf::from(entry);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if paths.is_empty()
        && let Some(home) = home
    {
        paths.push(home.join(".kube").join("config"));
    }
    paths
}

/// The first file [`kubeconfig_paths`] names: the one a single-file setup
/// reads.
pub fn kubeconfig_path(
    explicit: Option<&Path>,
    kubeconfig_env: Option<&str>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    kubeconfig_paths(explicit, kubeconfig_env, home)
        .into_iter()
        .next()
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

/// One parsed kubeconfig file and the folder its relative paths resolve
/// against.
struct KubeconfigDoc<'a> {
    doc: &'a Yaml,
    dir: &'a Path,
}

/// The first entry named `name` in `list` across `docs`, in merge order, and
/// the folder of the file it came from.
fn named<'a>(
    docs: &[KubeconfigDoc<'a>],
    list: &str,
    name: &str,
    inner: &str,
) -> Option<(&'a Yaml, &'a Path)> {
    docs.iter().find_map(|d| {
        d.doc[list]
            .as_vec()?
            .iter()
            .find(|e| e["name"].as_str() == Some(name))
            .map(|e| &e[inner])
            .filter(|y| !y.is_badvalue())
            .map(|y| (y, d.dir))
    })
}

/// Parse kubeconfig `text` (read from `path`, against whose folder relative
/// paths resolve) and resolve `context` (or its current context). Pure apart
/// from reading the files the kubeconfig itself names.
pub fn parse_kubeconfig(
    text: &str,
    path: &Path,
    context: Option<&str>,
) -> Result<KubeconfigContext, KubeError> {
    parse_kubeconfigs(&[(path.to_path_buf(), text.to_string())], context)
}

/// Parse the kubeconfig `files` (each its path and text, in `KUBECONFIG`
/// order), merged as `kubectl` merges them, and resolve `context` (or the
/// merged current context). Pure apart from reading the files the
/// kubeconfigs themselves name.
pub fn parse_kubeconfigs(
    files: &[(PathBuf, String)],
    context: Option<&str>,
) -> Result<KubeconfigContext, KubeError> {
    let label = files
        .iter()
        .map(|(p, _)| p.display().to_string())
        .collect::<Vec<_>>()
        .join(&KUBECONFIG_SEPARATOR.to_string());
    let label = if files.len() > 1 {
        format!("{label} (merged)")
    } else {
        label
    };
    let invalid = |why: String| KubeError::KubeconfigInvalid(format!("{label}: {why}"));
    let mut loaded: Vec<(Vec<Yaml>, &Path)> = Vec::new();
    for (path, text) in files {
        let docs = YamlLoader::load_from_str(text).map_err(|_| {
            KubeError::KubeconfigInvalid(format!("{}: it is not valid YAML", path.display()))
        })?;
        loaded.push((docs, path.parent().unwrap_or(Path::new("."))));
    }
    let docs: Vec<KubeconfigDoc<'_>> = loaded
        .iter()
        .filter_map(|(docs, dir)| docs.first().map(|doc| KubeconfigDoc { doc, dir }))
        .collect();
    if docs.is_empty() {
        return Err(invalid("it is empty".into()));
    }
    let context_name = match context {
        Some(c) => c.to_string(),
        None => docs
            .iter()
            .find_map(|d| s(d.doc, "current-context"))
            .ok_or_else(|| {
                invalid("it has no current-context; set the Substrate context setting".into())
            })?
            .to_string(),
    };
    // PRD #2662 M5c fix round 4 (A4-1, A4-2): the deck connects through no
    // context the guide would not offer, the kubeconfig's current one
    // included, so a name that reads as another is never the one used. MD1
    // fix round 4 (audit A4-1): nor one that looks like a credential, and
    // neither refusal repeats the name, which may be one.
    let source = if context.is_some() {
        "the Substrate context setting"
    } else {
        "its current-context"
    };
    if !super::discovery::context_usable(&context_name) {
        return Err(invalid(format!(
            "the context {source} names is not used: its name holds control or direction characters, has spaces at either end, or looks like a credential. Rename it in the kubeconfig, or set the Substrate context setting"
        )));
    }
    let (ctx, _) = named(&docs, "contexts", &context_name, "context")
        .ok_or_else(|| invalid(format!("it has no context of the name {source} gives")))?;
    let cluster_name = s(ctx, "cluster")
        .ok_or_else(|| invalid(format!("context {context_name:?} names no cluster")))?;
    let (cluster, cluster_dir) = named(&docs, "clusters", cluster_name, "cluster")
        .ok_or_else(|| invalid(format!("it has no cluster named {cluster_name:?}")))?;
    let read_named = |dir: &Path, file: &str| -> Result<Vec<u8>, KubeError> {
        let p = Path::new(file);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        };
        read_regular_file(&p, MAX_CREDENTIAL_BYTES).map_err(|e| {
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
        (None, Some(file)) => Some(read_named(cluster_dir, file)?),
        (None, None) => None,
    };
    let credential = match s(ctx, "user") {
        None => Credential::None,
        Some(user_name) => {
            let (user, dir) = named(&docs, "users", user_name, "user")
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
                (None, Some(f)) => Some(read_named(dir, f)?),
                _ => None,
            };
            let key = match (s(user, "client-key-data"), s(user, "client-key")) {
                (Some(d), _) => Some(decode("client-key-data", d)?),
                (None, Some(f)) => Some(read_named(dir, f)?),
                _ => None,
            };
            if let Some(token) = s(user, "token") {
                Credential::Token(token.to_string())
            } else if let Some(file) = s(user, "tokenFile") {
                let bytes = read_named(dir, file)?;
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
    load_kubeconfigs(&[path.to_path_buf()], context)
}

/// Read the kubeconfig files `paths` (in [`kubeconfig_paths`]'s order) and
/// parse them merged. With several, a file that does not exist is skipped,
/// as `kubectl` skips it; with one, or when none exists, it is
/// [`KubeError::KubeconfigMissing`]. The files together may hold at most
/// [`MAX_KUBECONFIG_TOTAL_BYTES`]; past that the merge is refused before
/// anything is parsed. Blocking: the check runs it off the async runtime.
pub fn load_kubeconfigs(
    paths: &[PathBuf],
    context: Option<&str>,
) -> Result<KubeconfigContext, KubeError> {
    load_kubeconfigs_within(paths, context, MAX_KUBECONFIG_TOTAL_BYTES)
}

/// [`load_kubeconfigs`] with a total budget of `total` bytes.
fn load_kubeconfigs_within(
    paths: &[PathBuf],
    context: Option<&str>,
    total: u64,
) -> Result<KubeconfigContext, KubeError> {
    let mut files = Vec::new();
    let mut left = total;
    for path in paths {
        // Each file may use what the earlier files left of the budget, and
        // never more than one file's limit.
        let max = left.min(MAX_KUBECONFIG_BYTES);
        match read_regular_file(path, max) {
            Ok(bytes) => {
                left = left.saturating_sub(bytes.len() as u64);
                files.push((path.clone(), String::from_utf8_lossy(&bytes).into_owned()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData && max < MAX_KUBECONFIG_BYTES => {
                return Err(KubeError::KubeconfigInvalid(format!(
                    "{} could not be read: the KUBECONFIG files together are larger than {total} bytes, the most the deck reads",
                    path.display()
                )));
            }
            Err(e) => {
                return Err(KubeError::KubeconfigInvalid(format!(
                    "{} could not be read: {e}",
                    path.display()
                )));
            }
        }
    }
    if files.is_empty() {
        let named = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(KubeError::KubeconfigMissing(if paths.len() > 1 {
            format!("there is no kubeconfig at any of {named}")
        } else {
            format!("there is no kubeconfig at {named}")
        }));
    }
    parse_kubeconfigs(&files, context)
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
        // No redirect is followed: the client certificate belongs to this
        // client, not to the server's origin, so a redirect to another
        // origin would present it there.
        let mut builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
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
        if status.is_redirection() {
            let to = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|l| l.to_str().ok())
                .map(|l| clean(l, 200))
                .unwrap_or_else(|| "nowhere".into());
            return Err(KubeError::Api(format!(
                "{what}: {} answered {status}, a redirect to {to}, which the deck does not follow: the Kubernetes API does not redirect, so check the kubeconfig's server",
                self.server
            )));
        }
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
            409 => KubeError::Conflict(format!("{what}: {message}")),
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

    /// DELETE `path` only while the object there has the UID `uid`: the API
    /// server answers 409 ([`KubeError::Conflict`]) and deletes nothing when
    /// another object, such as a replacement under the same name, is there.
    pub async fn delete_if_uid(
        &self,
        path: &str,
        uid: &str,
        what: &str,
    ) -> Result<serde_json::Value, KubeError> {
        let options = serde_json::json!({
            "apiVersion": "v1",
            "kind": "DeleteOptions",
            "preconditions": {"uid": uid},
        });
        self.send(
            self.request(reqwest::Method::DELETE, path).json(&options),
            what,
        )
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
    // Classified on the causes, not on the top error's text: that names the
    // request's URL, and a path such as `/apis/certificates.k8s.io/…` would
    // read as a certificate problem.
    let mut causes = String::new();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        causes.push_str(": ");
        causes.push_str(&s.to_string());
        source = s.source();
    }
    let chain = if causes.is_empty() {
        e.to_string()
    } else {
        causes.trim_start_matches(": ").to_string()
    };
    let lower = causes.to_ascii_lowercase();
    if e.is_timeout() {
        KubeError::Unreachable(format!("{server} did not answer in time: {}", tail(&chain)))
    } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake")
    {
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

    /// MD1 fix round 4: a context the Substrate setting names and the
    /// kubeconfig does not have is refused without repeating it, since it
    /// may be a credential pasted into the setting; a current-context the
    /// kubeconfig itself names is named.
    #[test]
    fn a_missing_context_from_the_setting_is_not_repeated() {
        let text = kubeconfig("", "    token: t\n");
        let probe = "ghp_FAKEtoken0123ab";
        match parse_kubeconfig(&text, Path::new("/cfg/kube/config"), Some(probe)) {
            Err(KubeError::KubeconfigInvalid(m)) => {
                assert!(m.contains("context setting"), "{m}");
                assert!(!m.contains("FAKEtoken"), "{m}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        refused(
            &text.replace("current-context: dev", "current-context: gone"),
            "no context of the name its current-context gives",
        );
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
    fn kubeconfig_paths_keep_every_kubeconfig_entry_in_order_without_repeats() {
        let sep = KUBECONFIG_SEPARATOR;
        assert_eq!(
            kubeconfig_paths(
                None,
                Some(&format!("/a/k{sep}{sep}/b/k{sep}/a/k")),
                Some(Path::new("/h"))
            ),
            vec![PathBuf::from("/a/k"), PathBuf::from("/b/k")]
        );
        assert_eq!(
            kubeconfig_paths(Some(Path::new("/x/k")), Some("/y/k"), None),
            vec![PathBuf::from("/x/k")]
        );
    }

    /// Several `KUBECONFIG` files merge as kubectl merges them: a missing one
    /// is skipped, the first `current-context` wins, the first file naming an
    /// entry supplies it, and each entry's relative paths resolve against
    /// its own file's folder.
    #[test]
    fn several_kubeconfig_files_merge_as_kubectl_merges_them() {
        let first = crate::test_temp::tempdir().unwrap();
        let second = crate::test_temp::tempdir().unwrap();
        std::fs::write(
            first.path().join("config"),
            "current-context: dev\ncontexts:\n- name: dev\n  context: {cluster: c, user: u}\n",
        )
        .unwrap();
        std::fs::write(second.path().join("token"), "from-second\n").unwrap();
        std::fs::write(
            second.path().join("config"),
            "current-context: other\ncontexts:\n- name: dev\n  context: {cluster: wrong, user: wrong}\nclusters:\n- name: c\n  cluster: {server: \"https://k.example:6443\"}\nusers:\n- name: u\n  user: {tokenFile: token}\n",
        )
        .unwrap();
        let paths = vec![
            first.path().join("config"),
            first.path().join("missing"),
            second.path().join("config"),
        ];
        let cfg = load_kubeconfigs(&paths, None).unwrap();
        assert_eq!(cfg.context, "dev");
        assert_eq!(cfg.server, "https://k.example:6443");
        assert_eq!(cfg.credential, Credential::Token("from-second".into()));

        let missing = load_kubeconfigs(&[first.path().join("no"), second.path().join("no")], None);
        assert!(
            matches!(&missing, Err(KubeError::KubeconfigMissing(m)) if m.contains("any of")),
            "{missing:?}"
        );
    }

    #[test]
    fn only_a_regular_file_of_a_bounded_size_is_read() {
        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "12345").unwrap();
        assert_eq!(read_regular_file(&file, 5).unwrap(), b"12345");
        let big = read_regular_file(&file, 4).unwrap_err();
        assert!(big.to_string().contains("larger than 4 bytes"), "{big}");
        let folder = read_regular_file(dir.path(), 5).unwrap_err();
        assert!(
            folder.to_string().contains("not a regular file"),
            "{folder}"
        );
        assert_eq!(
            read_regular_file(&dir.path().join("none"), 5)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    /// A named pipe given as a credential is refused before it is opened:
    /// opening one blocks until a writer comes, and none will.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_refused_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let fifo = dir.path().join("token");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let error = read_regular_file(&fifo, MAX_CREDENTIAL_BYTES).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
        let text = kubeconfig("", &format!("    tokenFile: {}\n", fifo.display()));
        refused(&text, "not a regular file");
        let loaded = load_kubeconfig(&fifo, None);
        assert!(
            matches!(&loaded, Err(KubeError::KubeconfigInvalid(m)) if m.contains("not a regular file")),
            "{loaded:?}"
        );
    }

    /// A path replaced by a named pipe after [`read_regular_file`] looked at
    /// it: the open does not wait for a writer, and the opened descriptor is
    /// refused as not a regular file.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_swapped_in_after_the_look_is_refused_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "a token").unwrap();
        // What read_regular_file saw: a regular file.
        assert!(std::fs::metadata(&path).unwrap().is_file());
        // The swap, between the look and the open.
        std::fs::remove_file(&path).unwrap();
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let opened = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_opened_regular_file(&opened, MAX_CREDENTIAL_BYTES));
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("opening the swapped-in pipe blocked waiting for a writer");
        let error = answer.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    /// The `KUBECONFIG` files together are bounded, not only each file: files
    /// each under the per-file limit whose sum is over the total are refused
    /// before anything is parsed, while a merge within it keeps the first
    /// file's precedence and skips a missing file.
    #[test]
    fn the_kubeconfig_files_together_are_bounded() {
        let dir = crate::test_temp::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::write(
            &first,
            "current-context: dev\ncontexts:\n- name: dev\n  context: {cluster: c, user: u}\n",
        )
        .unwrap();
        std::fs::write(
            &second,
            "current-context: other\nclusters:\n- name: c\n  cluster: {server: \"https://k.example:6443\"}\nusers:\n- name: u\n  user: {token: t}\n",
        )
        .unwrap();
        let sizes =
            std::fs::metadata(&first).unwrap().len() + std::fs::metadata(&second).unwrap().len();
        let paths = vec![first.clone(), dir.path().join("missing"), second.clone()];

        let within = load_kubeconfigs_within(&paths, None, sizes).unwrap();
        assert_eq!(within.context, "dev");
        assert_eq!(within.credential, Credential::Token("t".into()));

        let over = load_kubeconfigs_within(&paths, None, sizes - 1);
        assert!(
            matches!(&over, Err(KubeError::KubeconfigInvalid(m))
                if m.contains("together are larger than") && m.contains(&second.display().to_string())),
            "{over:?}"
        );
    }

    /// A redirect is not followed: the client certificate and token are not
    /// offered to a second origin, which never sees a request.
    #[tokio::test]
    async fn a_redirect_is_reported_and_not_followed() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        async fn serve(reply: String, hits: Arc<AtomicUsize>) -> std::net::SocketAddr {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut conn, _)) = listener.accept().await {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 4096];
                    let _ = conn.read(&mut buf).await;
                    let _ = conn.write_all(reply.as_bytes()).await;
                    let _ = conn.shutdown().await;
                }
            });
            addr
        }
        let second_hits = Arc::new(AtomicUsize::new(0));
        let second = serve(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
            second_hits.clone(),
        )
        .await;
        let first = serve(
            format!("HTTP/1.1 302 Found\r\nLocation: http://{second}/version\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let kube = KubeClient::connect(&KubeconfigContext {
            context: "fake".into(),
            server: format!("http://{first}"),
            ca_pem: None,
            credential: Credential::Token("secret".into()),
        })
        .await
        .unwrap();
        let error = kube.server_version().await.unwrap_err();
        assert!(
            matches!(&error, KubeError::Api(m) if m.contains("302") && m.contains("does not follow")),
            "{error:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            second_hits.load(Ordering::SeqCst),
            0,
            "the redirect was followed"
        );
    }

    #[test]
    fn clean_strips_control_characters_and_bounds_the_length() {
        assert_eq!(clean("v1.3\u{1b}[31m0\n", 64), "v1.3[31m0");
        assert_eq!(clean(&"x".repeat(100), 10).len(), 10);
    }
}

//! PRD #2662 M9b: what a client asks the user's `kubectl` to do for a deck in
//! a cluster.
//!
//! DOT Deck reads no kubeconfig and holds no Kubernetes credential of its
//! own: `kubectl` does, `exec` plugins included. Two commands are run, each
//! with the deck's kubeconfig, context and namespace:
//!
//! - `kubectl get secret <client Secret> -o json`, whose output is read into
//!   memory and parsed there. The key travels from `kubectl`'s output to the
//!   TLS configuration and nowhere else: no file, no argument, no log.
//! - `kubectl port-forward pod/<deck>-0 :<link port> --address=127.0.0.1`,
//!   supervised by [`Forward`]: restarted when it exits or does not start in
//!   time, with `kubectl`'s own reason kept for the clients to show.
//!
//! Every value reaches `kubectl` as `--flag=value`, and each was validated
//! when the deck was registered, so none is read as another flag.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use super::registry::ClusterDeckEntry;
use super::tls::LinkIdentity;
use super::{ACCEPTED_DECK_KEY, CLIENT_CERT_KEY, CLIENT_KEY_KEY, LINK_PORT};

/// The environment variable naming the `kubectl` to run, when it is not the
/// one on `PATH`.
pub const KUBECTL_ENV: &str = "DOT_AGENT_DECK_KUBECTL";

/// What a client says when `kubectl` cannot be run at all.
pub const KUBECTL_MISSING: &str = "kubectl was not found. DOT Deck reaches a deck in a cluster \
     through kubectl, so install kubectl and make sure it is on your PATH, or set \
     DOT_AGENT_DECK_KUBECTL to its path.";

/// How long `kubectl port-forward` has to say where it listens.
pub const FORWARD_START_TIMEOUT: Duration = Duration::from_secs(30);

/// How long `kubectl get secret` may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest wait between two restarts of a forward that keeps failing.
pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);

/// The most of `kubectl`'s output a reason keeps.
const REASON_LIMIT: usize = 600;

/// Why a `kubectl` command gave no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KubectlError {
    /// `kubectl` could not be started: [`KUBECTL_MISSING`].
    #[error("{KUBECTL_MISSING}")]
    Missing,
    /// It ran and failed; `reason` is what it said.
    #[error("{0}")]
    Failed(String),
}

/// `kubectl`, pointed at one deck's cluster and namespace.
#[derive(Debug, Clone)]
pub struct Kubectl {
    program: OsString,
    kubeconfig: Option<PathBuf>,
    context: String,
    namespace: String,
}

impl Kubectl {
    /// The `kubectl` that reaches `deck`: [`KUBECTL_ENV`]'s, or `kubectl` on
    /// `PATH`.
    pub fn for_deck(deck: &ClusterDeckEntry) -> Self {
        let program = std::env::var_os(KUBECTL_ENV)
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| OsString::from("kubectl"));
        Self::with_program(program, deck)
    }

    /// [`Self::for_deck`] with the program named.
    pub fn with_program(program: impl Into<OsString>, deck: &ClusterDeckEntry) -> Self {
        Self {
            program: program.into(),
            kubeconfig: deck.kubeconfig.clone(),
            context: deck.context.clone(),
            namespace: deck.namespace.clone(),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(kubeconfig) = &self.kubeconfig {
            let mut flag = OsString::from("--kubeconfig=");
            flag.push(kubeconfig);
            command.arg(flag);
        }
        command
            .arg(format!("--context={}", self.context))
            .arg(format!("--namespace={}", self.namespace))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    /// Read the client's half of deck `id`'s link from its Secret, into
    /// memory.
    pub async fn client_identity(&self, id: &str) -> Result<LinkIdentity, KubectlError> {
        let secret = super::client_secret_name(id);
        let mut command = self.command();
        command
            .args(["get", "secret", &secret, "--output=json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().map_err(spawn_error)?;
        let output = tokio::time::timeout(COMMAND_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| {
                KubectlError::Failed(format!(
                    "kubectl did not read the Secret {secret} within {} seconds",
                    COMMAND_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|e| KubectlError::Failed(format!("kubectl could not be run: {e}")))?;
        if !output.status.success() {
            return Err(KubectlError::Failed(format!(
                "kubectl could not read the Secret {secret}: {}",
                reason_of(&output.stderr, output.status)
            )));
        }
        identity_from_secret_json(&output.stdout, &secret).map_err(KubectlError::Failed)
    }

    /// PRD #2662 M9b: the id of the deck named `name` in this namespace, from
    /// its pod's labels ([`super::LABEL_NAME`], [`super::LABEL_ID`]). Reading
    /// pods is what an operator of a deck may do already.
    pub async fn deck_id_named(&self, name: &str) -> Result<String, KubectlError> {
        let mut command = self.command();
        command
            .args(["get", "pods"])
            .arg(format!("--selector={}={name}", super::LABEL_NAME))
            .arg("--output=json")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().map_err(spawn_error)?;
        let output = tokio::time::timeout(COMMAND_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| {
                KubectlError::Failed("kubectl did not list the deck's pods in time".into())
            })?
            .map_err(|e| KubectlError::Failed(format!("kubectl could not be run: {e}")))?;
        if !output.status.success() {
            return Err(KubectlError::Failed(format!(
                "kubectl could not list the pods in {}: {}",
                self.namespace,
                reason_of(&output.stderr, output.status)
            )));
        }
        let pods: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| KubectlError::Failed("kubectl's list of pods is not JSON".into()))?;
        let mut ids: Vec<String> = pods["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pod| pod["metadata"]["labels"][super::LABEL_ID].as_str())
            .map(str::to_string)
            .collect();
        ids.sort();
        ids.dedup();
        match ids.as_slice() {
            [id] if super::is_deck_id(id) => Ok(id.clone()),
            [id] => Err(KubectlError::Failed(format!(
                "the deck {name}'s pod names {id:?} as its id, which is not a deck id"
            ))),
            [] => Err(KubectlError::Failed(format!(
                "no deck named {name} runs in namespace {} of context {}",
                self.namespace, self.context
            ))),
            _ => Err(KubectlError::Failed(format!(
                "more than one deck is named {name} in namespace {}: pass its id with --id",
                self.namespace
            ))),
        }
    }

    /// The `port-forward` command for deck `id`.
    fn port_forward(&self, id: &str) -> Command {
        let mut command = self.command();
        command
            .arg("port-forward")
            .arg(format!("pod/{}-0", super::workload_name(id)))
            .arg(format!(":{LINK_PORT}"))
            .arg("--address=127.0.0.1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

fn spawn_error(error: std::io::Error) -> KubectlError {
    if error.kind() == std::io::ErrorKind::NotFound {
        KubectlError::Missing
    } else {
        KubectlError::Failed(format!("kubectl could not be started: {error}"))
    }
}

/// What `kubectl` said on standard error, trimmed to its last lines.
fn reason_of(stderr: &[u8], status: std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    if text.is_empty() {
        return format!("kubectl exited with {status} and said nothing");
    }
    tail(text)
}

fn tail(text: &str) -> String {
    let text = text.trim();
    if text.len() <= REASON_LIMIT {
        return text.to_string();
    }
    let mut start = text.len() - REASON_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// The client's half from `kubectl get secret -o json`'s output. An error
/// names the Secret and the missing key, never a value.
fn identity_from_secret_json(json: &[u8], secret: &str) -> Result<LinkIdentity, String> {
    use base64::Engine as _;
    let value: serde_json::Value = serde_json::from_slice(json)
        .map_err(|_| format!("kubectl's answer for the Secret {secret} is not JSON"))?;
    let field = |key: &str| -> Result<Vec<u8>, String> {
        let encoded = value["data"][key]
            .as_str()
            .ok_or_else(|| format!("the Secret {secret} has no {key}"))?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| format!("the Secret {secret}'s {key} is not base64"))
    };
    LinkIdentity::from_pem(
        &field(CLIENT_CERT_KEY)?,
        &field(CLIENT_KEY_KEY)?,
        &field(ACCEPTED_DECK_KEY)?,
    )
    .map_err(|reason| format!("the Secret {secret}: {reason}"))
}

/// Where a supervised forward is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardState {
    /// `kubectl port-forward` is starting.
    Starting,
    /// It listens on this loopback port.
    Up { port: u16 },
    /// It is not running, for `reason`, and starts again after a wait.
    Down { reason: String },
}

/// A supervised `kubectl port-forward` to one deck. Stopped when dropped.
pub struct Forward {
    state: watch::Receiver<ForwardState>,
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Forward {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forward")
            .field("state", &*self.state.borrow())
            .finish()
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        // Dropping the task drops the child, which `kill_on_drop` stops.
        self.task.abort();
    }
}

impl Forward {
    /// Start forwarding to deck `id`, and wait for the first forward to come
    /// up. A `kubectl` that cannot be run, or a first forward that fails, is
    /// an error with `kubectl`'s reason, and nothing keeps running.
    pub async fn start(kubectl: Kubectl, id: &str) -> Result<Self, KubectlError> {
        let (tx, mut rx) = watch::channel(ForwardState::Starting);
        let first = run_once(&kubectl, id, &tx).await;
        let child = match first {
            Ok(child) => child,
            Err(Outcome::Missing) => return Err(KubectlError::Missing),
            Err(Outcome::Failed(reason)) => return Err(KubectlError::Failed(reason)),
        };
        rx.mark_unchanged();
        let id = id.to_string();
        let task = tokio::spawn(supervise(kubectl, id, tx, child));
        Ok(Self { state: rx, task })
    }

    /// Where the forward is now.
    pub fn state(&self) -> ForwardState {
        self.state.borrow().clone()
    }

    /// A receiver that sees every change of [`Self::state`].
    pub fn watch(&self) -> watch::Receiver<ForwardState> {
        self.state.clone()
    }
}

enum Outcome {
    Missing,
    Failed(String),
}

/// A running forward: the child and what it says.
struct Running {
    child: tokio::process::Child,
    stderr: Arc<std::sync::Mutex<String>>,
}

/// Start one `kubectl port-forward` and wait until it says where it listens.
async fn run_once(
    kubectl: &Kubectl,
    id: &str,
    state: &watch::Sender<ForwardState>,
) -> Result<Running, Outcome> {
    let _ = state.send(ForwardState::Starting);
    let mut child = kubectl
        .port_forward(id)
        .spawn()
        .map_err(|error| match spawn_error(error) {
            KubectlError::Missing => Outcome::Missing,
            KubectlError::Failed(reason) => Outcome::Failed(reason),
        })?;
    let stderr = Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let keep = Arc::clone(&stderr);
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut kept = keep.lock().unwrap_or_else(|p| p.into_inner());
                kept.push_str(&String::from_utf8_lossy(&buf[..n]));
                if kept.len() > 4 * REASON_LIMIT {
                    let cut = tail(&kept);
                    *kept = cut;
                }
            }
        });
    }
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut lines = BufReader::new(stdout).lines();
    let said = |stderr: &Arc<std::sync::Mutex<String>>| {
        tail(&stderr.lock().unwrap_or_else(|p| p.into_inner()))
    };
    let port = tokio::time::timeout(FORWARD_START_TIMEOUT, async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(port) = forwarding_port(&line) {
                return Some(port);
            }
        }
        None
    })
    .await;
    let port = match port {
        Ok(Some(port)) => port,
        Ok(None) => {
            let status = child.wait().await.ok();
            // Let the reader take the last of standard error.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let reason = said(&stderr);
            return Err(Outcome::Failed(if reason.is_empty() {
                format!(
                    "kubectl port-forward exited{} and said nothing",
                    status.map(|s| format!(" with {s}")).unwrap_or_default()
                )
            } else {
                format!("kubectl port-forward failed: {reason}")
            }));
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(Outcome::Failed(format!(
                "kubectl port-forward did not start within {} seconds{}",
                FORWARD_START_TIMEOUT.as_secs(),
                Some(said(&stderr))
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(": {s}"))
                    .unwrap_or_default()
            )));
        }
    };
    // Keep reading what it prints, so it never blocks on a full pipe.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    let _ = state.send(ForwardState::Up { port });
    Ok(Running { child, stderr })
}

/// The local port in `kubectl port-forward`'s "Forwarding from" line.
fn forwarding_port(line: &str) -> Option<u16> {
    let rest = line.trim().strip_prefix("Forwarding from ")?;
    let (local, _) = rest.split_once(" -> ")?;
    let (host, port) = local.rsplit_once(':')?;
    (host == "127.0.0.1").then_some(())?;
    port.parse().ok()
}

/// Restart the forward whenever it exits, waiting longer after each failure.
async fn supervise(
    kubectl: Kubectl,
    id: String,
    state: watch::Sender<ForwardState>,
    mut running: Running,
) {
    let mut delay = Duration::from_secs(1);
    loop {
        let started = tokio::time::Instant::now();
        let status = running.child.wait().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let said = tail(&running.stderr.lock().unwrap_or_else(|p| p.into_inner()));
        let mut reason = match (said.is_empty(), status) {
            (false, _) => format!("kubectl port-forward exited: {said}"),
            (true, Ok(status)) => format!("kubectl port-forward exited with {status}"),
            (true, Err(e)) => format!("kubectl port-forward could not be waited for: {e}"),
        };
        tracing::warn!(%reason, deck = %id, "the forward to a deck in a cluster ended; starting it again");
        if started.elapsed() > Duration::from_secs(60) {
            delay = Duration::from_secs(1);
        }
        running = loop {
            let _ = state.send(ForwardState::Down {
                reason: reason.clone(),
            });
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(MAX_RESTART_DELAY);
            match run_once(&kubectl, &id, &state).await {
                Ok(next) => break next,
                Err(Outcome::Missing) => reason = KUBECTL_MISSING.to_string(),
                Err(Outcome::Failed(failed)) => {
                    tracing::warn!(reason = %failed, deck = %id, "the forward to a deck in a cluster did not start");
                    reason = failed;
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_forwarding_line_names_the_local_port() {
        assert_eq!(
            forwarding_port("Forwarding from 127.0.0.1:41234 -> 7432"),
            Some(41234)
        );
        assert_eq!(forwarding_port("Forwarding from [::1]:41234 -> 7432"), None);
        assert_eq!(forwarding_port("Handling connection for 41234"), None);
    }

    #[test]
    fn a_secret_without_a_key_is_named_and_no_value_is_shown() {
        let json = br#"{"data":{"tls.crt":"Zm9v","deck.crt":"YmFy"}}"#;
        let err = identity_from_secret_json(json, "s").unwrap_err();
        assert_eq!(err, "the Secret s has no tls.key");
        let err = identity_from_secret_json(b"not json", "s").unwrap_err();
        assert_eq!(err, "kubectl's answer for the Secret s is not JSON");
        let json = br#"{"data":{"tls.crt":"Zm9v","tls.key":"c2VjcmV0LWtleQ==","deck.crt":"YmFy"}}"#;
        let err = identity_from_secret_json(json, "s").unwrap_err();
        assert!(
            !err.contains("secret-key") && !err.contains("c2VjcmV0"),
            "{err}"
        );
    }
}

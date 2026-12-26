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
//!
//! What `kubectl` writes is outside text: a cluster, a kubeconfig `exec`
//! plugin or `kubectl` itself chooses it. A reason quoting it is marked as
//! `kubectl`'s ([`kubectl_said`]) and passed through
//! [`crate::untrusted_text::escape_control_and_bidi`], so a control sequence
//! or a bidi override shows as text in a terminal, a log or the desktop
//! instead of acting there. The Secret read's failure quotes nothing at all:
//! it is mapped to a sentence of DOT Deck's own per cause ([`secret_refusal`]),
//! since what `kubectl` says about a Secret is the one place it might repeat
//! part of one.
//!
//! The client's key is read from `kubectl`'s output straight into
//! [`Zeroizing`] buffers of a fixed capacity ([`read_erasing`]), and held in
//! such buffers to the PEM [`LinkIdentity`] reads, so each copy this module
//! makes is erased when it is dropped, a timed-out or failed read included,
//! rather than left in freed memory. What it cannot reach: the pipe's kernel
//! buffer, and the copies the JSON and PEM parsers and rustls make inside
//! themselves (see [`LinkIdentity`]).

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;
use zeroize::Zeroizing;

use super::registry::ClusterDeckEntry;
use super::tls::LinkIdentity;
use super::{ACCEPTED_DECK_KEY, CLIENT_CERT_KEY, CLIENT_KEY_KEY, LINK_PORT};
use crate::deck_list::{hide_credentials, shown_field};

/// The environment variable naming the `kubectl` to run, when it is not the
/// one on `PATH`.
pub const KUBECTL_ENV: &str = "DOT_AGENT_DECK_KUBECTL";

/// What a client says when `kubectl` cannot be run at all.
pub const KUBECTL_MISSING: &str = "kubectl was not found. DOT Deck reaches a deck in a cluster \
     through kubectl, so install kubectl and make sure it is on your PATH, or set \
     DOT_AGENT_DECK_KUBECTL to its path.";

/// The `kubectl` to run: [`KUBECTL_ENV`]'s, or `kubectl` on `PATH`.
pub fn kubectl_program() -> OsString {
    std::env::var_os(KUBECTL_ENV)
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| OsString::from("kubectl"))
}

/// How long `kubectl port-forward` has to say where it listens. A `kubectl`
/// that closes its output without saying so and keeps running is given up on
/// within it too; stopping it comes after.
pub const FORWARD_START_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a `kubectl port-forward` that closed its output before it said
/// where it listens has to exit on its own before it is stopped.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// How long `kubectl get secret` may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// The most a Secret read's output may hold: a link Secret is a few
/// kilobytes, and a fixed capacity is what keeps [`read_erasing`] from ever
/// reallocating, which would leave the old buffer unerased.
const MAX_SECRET_OUTPUT: usize = 256 * 1024;

/// The most of a Secret read's error output that is kept; the rest is read
/// and dropped.
const MAX_SECRET_ERRORS: usize = 16 * 1024;

/// Everything `from` writes, read into a [`Zeroizing`] buffer allocated once
/// with `capacity`, through an erasing chunk: no copy of it is left
/// unerased by this read, whether it completes, fails or is dropped part
/// way. Past `capacity` the rest is read and dropped, and `overflowed` says
/// so.
async fn read_erasing(
    mut from: impl tokio::io::AsyncRead + Unpin,
    capacity: usize,
) -> std::io::Result<(Zeroizing<Vec<u8>>, bool)> {
    let mut all = Zeroizing::new(Vec::with_capacity(capacity));
    let mut chunk = Zeroizing::new([0u8; 8192]);
    let mut overflowed = false;
    loop {
        let n = from.read(&mut chunk[..]).await?;
        if n == 0 {
            return Ok((all, overflowed));
        }
        let room = capacity - all.len();
        overflowed |= n > room;
        all.extend_from_slice(&chunk[..n.min(room)]);
    }
}

/// The longest wait between two restarts of a forward that keeps failing.
pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);

/// The most of `kubectl`'s output a reason keeps.
pub(crate) const REASON_LIMIT: usize = 600;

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
        Self::with_program(kubectl_program(), deck)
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
        let mut child = command.spawn().map_err(spawn_error)?;
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(KubectlError::Failed(
                "kubectl could not be run: its output was not captured".into(),
            ));
        };
        // PRD #2662 M9b re-audit R2: read here rather than through
        // `wait_with_output`, whose own buffers would be dropped unerased on
        // the timeout. Dropping the child on the timeout stops it
        // (`kill_on_drop`), and the partial buffers are erased.
        let read = async {
            let (out, err, status) = tokio::join!(
                read_erasing(out, MAX_SECRET_OUTPUT),
                read_erasing(err, MAX_SECRET_ERRORS),
                child.wait(),
            );
            Ok::<_, std::io::Error>((out?, err?.0, status?))
        };
        let read = tokio::time::timeout(COMMAND_TIMEOUT, read).await;
        let Ok(read) = read else {
            crate::cluster_deck_cli::stop_and_wait(&mut child).await;
            return Err(KubectlError::Failed(format!(
                "kubectl did not read the Secret {secret} within {} seconds",
                COMMAND_TIMEOUT.as_secs()
            )));
        };
        let ((stdout, overflowed), stderr, status) =
            read.map_err(|e| KubectlError::Failed(format!("kubectl could not be run: {e}")))?;
        if !status.success() {
            return Err(KubectlError::Failed(secret_refusal(
                &stderr,
                status,
                &secret,
                &self.context,
                &self.namespace,
            )));
        }
        if overflowed {
            return Err(KubectlError::Failed(format!(
                "the Secret {secret} is larger than a link Secret can be"
            )));
        }
        identity_from_secret_json(&stdout, &secret).map_err(KubectlError::Failed)
    }

    /// PRD #2662 M9b: the id of the deck named `name` in this namespace, from
    /// its pod's labels ([`super::LABEL_NAME`], [`super::LABEL_ID`]). Reading
    /// pods is what an operator of a deck may do already.
    pub async fn deck_id_named(&self, name: &str) -> Result<String, KubectlError> {
        // The cluster commands' runner, with their limits on time and output.
        let runner = crate::cluster_deck_cli::Kubectl::with_program(
            self.program.clone(),
            self.kubeconfig.clone(),
            self.context.clone(),
        );
        let args = [
            format!("--namespace={}", self.namespace),
            "get".into(),
            "pods".into(),
            format!("--selector={}={name}", super::LABEL_NAME),
            "--output=json".into(),
        ];
        let output = runner.output(&args, None).await.map_err(|e| match e {
            crate::cluster_deck_cli::KubectlError::Missing => KubectlError::Missing,
            e => KubectlError::Failed(format!(
                "kubectl could not list the pods in {}: {e}",
                self.namespace
            )),
        })?;
        if !output.status.success() {
            return Err(KubectlError::Failed(format!(
                "kubectl could not list the pods in {}: {}",
                shown_field(&self.namespace),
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
        // PRD #2662 M9b (recheck 7): reported as the deck list shows them;
        // kubectl was given them as written.
        let name = shown_field(name);
        let namespace = shown_field(&self.namespace);
        match ids.as_slice() {
            [id] if super::is_deck_id(id) => Ok(id.clone()),
            [_] => Err(KubectlError::Failed(format!(
                "the deck {name}'s pod does not carry a deck id in its {} label",
                super::LABEL_ID
            ))),
            [] => Err(KubectlError::Failed(format!(
                "no deck named {name} runs in namespace {namespace} of context {}",
                shown_field(&self.context)
            ))),
            _ => Err(KubectlError::Failed(format!(
                "more than one deck is named {name} in namespace {namespace}: pass its id with --id"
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

/// What `kubectl` said on standard error, trimmed to its last lines and
/// marked as its ([`kubectl_said`]).
fn reason_of(stderr: &[u8], status: std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    if text.is_empty() {
        return format!("kubectl exited with {status} and said nothing");
    }
    kubectl_said(text)
}

/// `text`, which `kubectl` wrote, as a reason may quote it: its tail, with
/// every control and bidi character escaped so it shows as text, after
/// `kubectl said:` so a reader knows whose words they are. A token in it is
/// hidden first ([`hide_credentials`]): `kubectl` repeats a context it does
/// not find.
pub fn kubectl_said(text: &str) -> String {
    format!(
        "kubectl said: {}",
        crate::untrusted_text::escape_control_and_bidi(&tail(&hide_credentials(text)))
    )
}

/// Why `kubectl get secret` failed, in DOT Deck's own words. `kubectl`'s
/// output is read to tell the causes apart and never repeated: an error
/// about a Secret is the one place it could quote part of one.
fn secret_refusal(
    stderr: &[u8],
    status: std::process::ExitStatus,
    secret: &str,
    context: &str,
    namespace: &str,
) -> String {
    let (context, namespace) = (shown_field(context), shown_field(namespace));
    // Matched on the bytes as captured, so no copy of what kubectl said is
    // made outside the erasing buffer it was read into (M9b recheck 2).
    let has = |needle: &str| {
        stderr
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    };
    if has("(NotFound)") {
        format!(
            "the Secret {secret} is not in namespace {namespace}: the deck is not installed there, or its link Secrets were not created"
        )
    } else if has("(Forbidden)") {
        format!(
            "your Kubernetes account may not read the Secret {secret} in namespace {namespace}: ask the deck's owner for access"
        )
    } else if has("(Unauthorized)") || has("You must be logged in") {
        format!("the cluster of context {context} did not accept your credentials: sign in again")
    } else if has("context was not found") || has("no context exists") {
        format!("your kubeconfig has no context named {context}")
    } else if has("Unable to connect to the server")
        || has("connection refused")
        || has("no such host")
        || has("i/o timeout")
    {
        format!("kubectl could not reach the cluster of context {context}")
    } else {
        format!("kubectl could not read the Secret {secret} (it exited with {status})")
    }
}

/// The last [`REASON_LIMIT`] bytes of `text`, from the start of a word, after
/// a space, where one starts in them. That is for the reader; it protects no
/// token, since a cut can still fall inside one, so `text` is hidden first
/// ([`hide_credentials`]).
fn tail(text: &str) -> String {
    let text = text.trim();
    if text.len() <= REASON_LIMIT {
        return text.to_string();
    }
    let mut start = text.len() - REASON_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let cut = &text[start..];
    let whole = cut
        .find(|c: char| c.is_ascii() && crate::deck_list::ends_word(c as u8))
        .map_or(cut, |at| &cut[at..]);
    format!("…{}", whole.trim_start())
}

/// The end of what a running `kubectl` has written to standard error, for a
/// reason to quote. Text is hidden ([`hide_credentials`]) before anything is
/// cut (PRD #2662 M9b recheck 2, A3): each word is held as written until a
/// space ends it, however many reads it comes in, then hidden and kept; only
/// hidden text is cut, and a word longer than is kept is dropped whole. A
/// word ends only where a capture may end one ([`crate::deck_list::ends_word`]):
/// a tab or a carriage return inside a token, or a character a read cuts in
/// two, does not split it (M9b recheck 3, B1). So a cut leaves nothing of a
/// token [`hide_credentials`] would know in the whole text; the word still
/// being read when a reason is taken is shown as far as it was read.
#[derive(Default)]
struct Said {
    /// The whole words read, hidden, and their tail once there are many.
    shown: String,
    /// The word still being read, as written: bytes, so that a character a
    /// read cuts in two is decoded whole.
    word: Vec<u8>,
    /// The word being read is longer than is kept, so none of it is.
    dropping: bool,
}

impl Said {
    fn push(&mut self, bytes: &[u8]) {
        use crate::deck_list::ends_word;
        const MOST: usize = 4 * REASON_LIMIT;
        for part in bytes.split_inclusive(|byte| ends_word(*byte)) {
            let ended = part.last().is_some_and(|byte| ends_word(*byte));
            let word = &part[..part.len() - usize::from(ended)];
            if !self.dropping {
                self.word.extend_from_slice(word);
                if self.word.len() > MOST {
                    self.word.clear();
                    self.dropping = true;
                    self.shown.push('…');
                }
            }
            if ended {
                let word = std::mem::take(&mut self.word);
                self.shown
                    .push_str(&hide_credentials(&String::from_utf8_lossy(&word)));
                self.shown.push(' ');
                self.dropping = false;
            }
            if self.shown.len() > MOST {
                // The space that ended the word stays: the next one is
                // another word.
                self.shown = format!("{} ", tail(&self.shown));
            }
        }
    }

    /// What it said, as a reason quotes it ([`kubectl_said`]); `None` when it
    /// said nothing.
    fn reason(&self) -> Option<String> {
        let said = format!("{}{}", self.shown, String::from_utf8_lossy(&self.word));
        (!said.trim().is_empty()).then(|| kubectl_said(&said))
    }
}

/// The fields of a Secret the link reads, each erased when dropped.
#[derive(serde::Deserialize)]
struct SecretJson {
    #[serde(default)]
    data: std::collections::HashMap<String, Zeroizing<String>>,
}

/// The client's half from `kubectl get secret -o json`'s output. An error
/// names the Secret and the missing key, never a value. Every copy of the
/// key it makes (the JSON field, the decoded PEM) is erased when dropped.
fn identity_from_secret_json(json: &[u8], secret: &str) -> Result<LinkIdentity, String> {
    use base64::Engine as _;
    let value: SecretJson = serde_json::from_slice(json)
        .map_err(|_| format!("kubectl's answer for the Secret {secret} is not JSON"))?;
    let field = |key: &str| -> Result<Zeroizing<Vec<u8>>, String> {
        let encoded = value
            .data
            .get(key)
            .ok_or_else(|| format!("the Secret {secret} has no {key}"))?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded.as_bytes())
            .map(Zeroizing::new)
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
    stderr: Arc<std::sync::Mutex<Said>>,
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
    let stderr = Arc::new(std::sync::Mutex::new(Said::default()));
    if let Some(mut err) = child.stderr.take() {
        let keep = Arc::clone(&stderr);
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                keep.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(&buf[..n]);
            }
        });
    }
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut lines = BufReader::new(stdout);
    let said = |stderr: &Arc<std::sync::Mutex<Said>>| {
        stderr.lock().unwrap_or_else(|p| p.into_inner()).reason()
    };
    // ONE deadline for reading where it listens and for the wait for an exit
    // after its output ends. Stopping a child that missed it (the kill and its
    // reap) and the moment given to its error output come after the deadline,
    // so the start can run slightly past FORWARD_START_TIMEOUT.
    let deadline = tokio::time::Instant::now() + FORWARD_START_TIMEOUT;
    let port = tokio::time::timeout_at(deadline, async {
        let mut line = Vec::new();
        loop {
            line.clear();
            // Bytes, decoded lossily: a line that is not UTF-8 is skipped
            // rather than ending the read.
            match lines.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => return None,
                Ok(_) => {
                    if let Some(port) = forwarding_port(&String::from_utf8_lossy(&line)) {
                        return Some(port);
                    }
                }
            }
        }
    })
    .await;
    let port = match port {
        Ok(Some(port)) => port,
        Ok(None) => {
            // Its output ended before it said where it listens: it will not
            // say so now. Wait a moment for it to exit and say why, within
            // the deadline, and stop it if it does not.
            let grace = deadline.min(tokio::time::Instant::now() + EXIT_GRACE);
            let status = match tokio::time::timeout_at(grace, child.wait()).await {
                Ok(status) => status.ok(),
                Err(_) => {
                    let _ = child.kill().await;
                    None
                }
            };
            // Let the reader take the last of standard error.
            tokio::time::sleep(Duration::from_millis(50)).await;
            return Err(Outcome::Failed(match (said(&stderr), status) {
                (Some(reason), _) => format!("kubectl port-forward failed; {reason}"),
                (None, Some(status)) => {
                    format!("kubectl port-forward exited with {status} and said nothing")
                }
                (None, None) => "kubectl port-forward stopped writing before it said where it listens, so it was stopped".to_string(),
            }));
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(Outcome::Failed(format!(
                "kubectl port-forward did not start within {} seconds{}",
                FORWARD_START_TIMEOUT.as_secs(),
                said(&stderr).map(|s| format!("; {s}")).unwrap_or_default()
            )));
        }
    };
    // Keep reading what it prints, so it never blocks on a full pipe.
    tokio::spawn(async move {
        let mut sink = Vec::new();
        while let Ok(n) = lines.read_until(b'\n', &mut sink).await {
            if n == 0 {
                break;
            }
            sink.clear();
        }
    });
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
        let said = running
            .stderr
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reason();
        let mut reason = match (said, status) {
            (Some(said), _) => format!("kubectl port-forward exited; {said}"),
            (None, Ok(status)) => format!("kubectl port-forward exited with {status}"),
            (None, Err(e)) => format!("kubectl port-forward could not be waited for: {e}"),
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

    /// PRD #2662 M9b (recheck 7): what a failed `kubectl` is reported as shows
    /// the deck's context, namespace and name as the deck list does, and
    /// hides a token `kubectl` repeated, before cutting what it said.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_kubectl_failure_never_prints_a_field_the_list_hides() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::process::ExitStatusExt as _;
        let token = format!("ghp_{}", "F".repeat(36));
        let dir = crate::test_temp::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        for value in [format!("{token}.prod"), "ctx-\u{202e}evil".to_string()] {
            let mut said = Vec::new();
            for cause in [
                "error: context was not found for specified context: x",
                "Unable to connect to the server",
                "You must be logged in",
                "(NotFound)",
                "(Forbidden)",
            ] {
                said.push(secret_refusal(
                    cause.as_bytes(),
                    std::process::ExitStatus::from_raw(256),
                    "dot-agent-deck-k7m2q4xa-link-client",
                    &value,
                    &value,
                ));
            }
            let deck = ClusterDeckEntry {
                name: value.clone(),
                id: "k7m2q4xa".into(),
                kubeconfig: None,
                context: value.clone(),
                namespace: value.clone(),
            };
            for script in [
                "echo '{\"items\":[]}'",
                "echo '{\"items\":[{\"metadata\":{\"labels\":{}}}]}'",
                "echo \"error: $1 is no context\" >&2; exit 1",
            ] {
                crate::test_isolation::write_script(&program, format!("#!/bin/sh\n{script}\n"))
                    .unwrap();
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
                let kubectl = Kubectl::with_program(&program, &deck);
                let Err(KubectlError::Failed(why)) = kubectl.deck_id_named(&value).await else {
                    panic!("no deck is there to find");
                };
                said.push(why);
            }
            let long = format!("error: {value} {}", "x".repeat(REASON_LIMIT - 20));
            said.push(kubectl_said(&long));
            // A flood is cut as it is read.
            let mut flood = Said::default();
            for _ in 0..10 {
                flood.push(format!("{value} {}", "x".repeat(REASON_LIMIT - 20)).as_bytes());
            }
            said.push(flood.reason().expect("it said something"));
            let raw: Vec<&String> = said
                .iter()
                .filter(|line| line.contains("FFFF") || line.contains('\u{202e}'))
                .collect();
            assert!(raw.is_empty(), "printed as written: {raw:#?}");
        }
    }

    /// PRD #2662 M9b recheck 2, finding A3: a token in a word with no space in
    /// it is hidden wherever the cut of a long error falls, in one read or
    /// across several, though the cut leaves too little of it to be known as
    /// one.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_token_in_a_flood_without_spaces_is_never_shown_in_part() {
        use std::os::unix::fs::PermissionsExt as _;
        let token = format!("ghp_{}", "F".repeat(36));
        let dir = crate::test_temp::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        let deck = ClusterDeckEntry {
            name: "team".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: "ctx".into(),
            namespace: "ns".into(),
        };
        // The reader keeps the end of what it read, in reads of 1024 bytes:
        // each length puts the token somewhere else around the cut.
        let mut texts = Vec::new();
        for before in (2380..2500).step_by(6).chain([1000, 1010, 3050]) {
            texts.push(format!(
                "{}/{token}/{}",
                "x".repeat(before),
                "y".repeat(3072usize.saturating_sub(before + token.len() + 2))
            ));
        }
        // PRD #2662 M9b recheck 3, finding B1: a control or bidi character
        // inside a token, other than a line break, ends no word, wherever the
        // cut falls. A line break ends one (`deck_list::ends_word`).
        let (first, rest) = token.split_at(20);
        for unseen in ['\t', '\r', '\u{85}', '\u{202e}'] {
            for after in (540..600).step_by(5) {
                texts.push(format!(
                    "{} {first}{unseen}{rest} {}\n",
                    "x".repeat(2000),
                    "y".repeat(after)
                ));
            }
            // A read ends inside the character, where it has several bytes.
            texts.push(format!("{} {first}{unseen}{rest}\n", "x".repeat(1002)));
        }
        for text in texts {
            let written = dir.path().join("said");
            std::fs::write(&written, &text).unwrap();
            crate::test_isolation::write_script(
                &program,
                format!("#!/bin/sh\ncat '{}' >&2\nexit 1\n", written.display()),
            )
            .unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let kubectl = Kubectl::with_program(&program, &deck);
            let (state, _seen) = watch::channel(ForwardState::Starting);
            let Err(Outcome::Failed(why)) = run_once(&kubectl, "k7m2q4xa", &state).await else {
                panic!("the forward cannot start");
            };
            assert!(
                !why.contains("FFFF"),
                "part of the token was shown: {why}\nof {text:?}"
            );
        }
    }

    /// A token at the end of a long error from `kubectl`, where the cut
    /// keeps it, is hidden and the rest of what `kubectl` said is shown.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_token_at_the_end_of_a_long_error_is_hidden() {
        use std::os::unix::fs::PermissionsExt as _;
        let token = format!("ghp_{}", "Fk7x2m9q4w".repeat(4).get(..36).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("kubectl");
        let padding = "x".repeat(REASON_LIMIT * 2);
        crate::test_isolation::write_script(
            &stub,
            format!("#!/bin/sh\necho '{padding} auth helper failed with {token}' >&2\nexit 1\n"),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let deck = ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        };
        let error = Kubectl::with_program(stub.as_os_str(), &deck)
            .deck_id_named("team-deck")
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("ghp_"), "{error}");
        assert!(
            error.contains(&format!(
                "auth helper failed with {}",
                crate::deck_list::HIDDEN_CREDENTIAL
            )),
            "{error}"
        );
        assert_eq!(
            kubectl_said("connection refused"),
            "kubectl said: connection refused"
        );
    }

    /// The Secret's output lands in one buffer that is never reallocated, so
    /// no earlier, unerased copy of it is left behind; past the capacity the
    /// rest is read, dropped and reported.
    /// A refusal is classified on kubectl's bytes as they are, invalid UTF-8
    /// beside the cause included, and repeats none of them.
    #[cfg(unix)]
    #[test]
    fn a_secret_refusal_is_classified_on_the_bytes_kubectl_wrote() {
        use std::os::unix::process::ExitStatusExt as _;
        let mut said = b"Error from server (Forbidden): \xff\xfe FAKEKEYMATERIAL".to_vec();
        let refusal = secret_refusal(
            &said,
            std::process::ExitStatus::from_raw(256),
            "dot-agent-deck-k7m2q4xa-link-client",
            "kind-deck",
            "team-a",
        );
        assert!(refusal.starts_with("your Kubernetes account may not read the Secret"));
        assert!(!refusal.contains("FAKEKEYMATERIAL"));
        said.clear();
        said.extend_from_slice(b"\xc3 error: no context exists with the name");
        let refusal = secret_refusal(
            &said,
            std::process::ExitStatus::from_raw(256),
            "dot-agent-deck-k7m2q4xa-link-client",
            "kind-deck",
            "team-a",
        );
        assert_eq!(refusal, "your kubeconfig has no context named kind-deck");
    }

    #[tokio::test]
    async fn a_secret_read_keeps_one_buffer_and_never_grows_it() {
        let written: Vec<u8> = (0..20_000u32).map(|n| (n % 251) as u8).collect();
        let (all, overflowed) = read_erasing(&written[..], 32 * 1024).await.unwrap();
        assert_eq!(&all[..], &written[..]);
        assert!(!overflowed);
        assert_eq!(all.capacity(), 32 * 1024, "allocated once, never grown");

        let (kept, overflowed) = read_erasing(&written[..], 1000).await.unwrap();
        assert_eq!(&kept[..], &written[..1000]);
        assert!(overflowed);
        assert_eq!(kept.capacity(), 1000);
    }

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

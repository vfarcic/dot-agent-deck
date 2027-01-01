//! PRD #2662 M9b: opening a deck in a cluster, as every client does it.
//!
//! [`ClusterConnection::open`] reads the client's half of the link through
//! `kubectl`, starts the supervised `kubectl port-forward`, and puts the
//! [`Relay`] in front of it. The client then connects to
//! [`ClusterConnection::address`] as it would to a deck on this computer.
//! Dropping the connection stops the forward and removes the socket.
//!
//! The TUI (`connect <name>`), the CLI and the desktop app all open a deck in
//! a cluster through this one type, so they say the same things when it
//! cannot be reached: [`KUBECTL_MISSING`] when `kubectl` cannot be run, and
//! [`forward_down_message`] when the forward ended.

use std::path::Path;

use tokio::sync::watch;

pub use super::kubectl::KUBECTL_MISSING;
use super::kubectl::{Forward, ForwardState, Kubectl, KubectlError};
use super::registry::ClusterDeckEntry;
use super::relay::Relay;
use crate::deck_list::shown_field;

/// Why a deck in a cluster could not be opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot open {}: {reason}", shown_field(deck))]
pub struct OpenError {
    /// The deck's name.
    pub deck: String,
    /// Why, in words a client shows as they are.
    pub reason: String,
    /// Whether the reason is that `kubectl` could not be run.
    pub kubectl_missing: bool,
}

/// What a client shows while the forward to `deck` is down.
pub fn forward_down_message(deck: &str, reason: &str) -> String {
    let deck = shown_field(deck);
    let reason = reason.trim_end_matches('.');
    format!(
        "The connection to {deck} through kubectl port-forward ended: {reason}. DOT Deck is starting it again."
    )
}

/// An open link to one deck in a cluster.
pub struct ClusterConnection {
    deck: ClusterDeckEntry,
    // Field order is drop order: the relay stops taking connections before
    // the forward under it stops.
    relay: Relay,
    forward: Forward,
}

impl std::fmt::Debug for ClusterConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterConnection")
            .field("deck", &self.deck.name)
            .field("address", &self.relay.address())
            .field("forward", &self.forward.state())
            .finish()
    }
}

impl ClusterConnection {
    /// Open `deck` through the user's `kubectl`.
    pub async fn open(deck: &ClusterDeckEntry) -> Result<Self, OpenError> {
        Self::open_with(Kubectl::for_deck(deck), deck).await
    }

    /// [`Self::open`] through `kubectl`.
    pub async fn open_with(kubectl: Kubectl, deck: &ClusterDeckEntry) -> Result<Self, OpenError> {
        let address = super::relay::fresh_address().map_err(|e| OpenError {
            deck: deck.name.clone(),
            reason: format!("cannot make a local socket for it: {e}"),
            kubectl_missing: false,
        })?;
        Self::open_at(kubectl, deck, address).await
    }

    /// [`Self::open_with`], with the local socket at `address`.
    pub async fn open_at(
        kubectl: Kubectl,
        deck: &ClusterDeckEntry,
        address: std::path::PathBuf,
    ) -> Result<Self, OpenError> {
        let fail = |reason: String, kubectl_missing: bool| OpenError {
            deck: deck.name.clone(),
            reason,
            kubectl_missing,
        };
        let from_kubectl = |error: KubectlError| match error {
            KubectlError::Missing => fail(KUBECTL_MISSING.to_string(), true),
            KubectlError::Failed(reason) => fail(reason, false),
        };
        deck.validate().map_err(|reason| fail(reason, false))?;
        let identity = kubectl
            .client_identity(&deck.id)
            .await
            .map_err(from_kubectl)?;
        let (tls, name) =
            super::tls::client_config(&identity, &deck.id).map_err(|reason| fail(reason, false))?;
        drop(identity);
        let forward = Forward::start(kubectl, &deck.id)
            .await
            .map_err(from_kubectl)?;
        let relay = Relay::start(address, forward.watch(), tls, name).map_err(|e| {
            fail(
                format!("cannot listen on a local socket for it: {e}"),
                false,
            )
        })?;
        Ok(Self {
            deck: deck.clone(),
            relay,
            forward,
        })
    }

    /// The local socket a client connects to.
    pub fn address(&self) -> &Path {
        self.relay.address()
    }

    /// The deck this connection opens.
    pub fn deck(&self) -> &ClusterDeckEntry {
        &self.deck
    }

    /// Where the forward is now.
    pub fn state(&self) -> ForwardState {
        self.forward.state()
    }

    /// A receiver that sees every change of the forward.
    pub fn watch(&self) -> watch::Receiver<ForwardState> {
        self.forward.watch()
    }

    /// What a client shows about the forward now: `None` while it is up.
    pub fn problem(&self) -> Option<String> {
        problem_of(&self.deck.name, &self.state())
    }

    /// Keep [`current_problem`] up to date while this connection's forward
    /// runs, for a client that shows it in place (the TUI's status bar).
    pub fn publish_problems(&self) -> tokio::task::JoinHandle<()> {
        let mut watch = self.watch();
        let name = self.deck.name.clone();
        tokio::spawn(async move {
            loop {
                let text = problem_of(&name, &watch.borrow_and_update());
                *PROBLEM.lock().unwrap_or_else(|p| p.into_inner()) = text;
                if watch.changed().await.is_err() {
                    *PROBLEM.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    return;
                }
            }
        })
    }
}

/// What the TUI shows about the forward of the deck it is attached to, as
/// [`ClusterConnection::publish_problems`] keeps it.
static PROBLEM: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The forward's problem now, for a client attached through a published
/// connection; `None` while the forward is up, and on a deck not in a
/// cluster.
pub fn current_problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// PRD #2662 M9e: the deck in a cluster this process's TUI is attached to,
/// which `connect` opened from this computer's list: what **Remove deck**,
/// **Upgrade** and the credentials list act on.
static ATTACHED: std::sync::Mutex<Option<ClusterDeckEntry>> = std::sync::Mutex::new(None);

/// Record `entry` as the deck the TUI is attached to.
pub fn set_attached(entry: ClusterDeckEntry) {
    *ATTACHED.lock().unwrap_or_else(|p| p.into_inner()) = Some(entry);
}

/// The deck the TUI is attached to, when `connect` opened one in a cluster.
pub fn attached() -> Option<ClusterDeckEntry> {
    ATTACHED.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// What a client shows about a forward in `state` to deck `name`.
pub fn problem_of(name: &str, state: &ForwardState) -> Option<String> {
    match state {
        ForwardState::Up { .. } => None,
        ForwardState::Starting => Some(format!(
            "Starting kubectl port-forward to {} again.",
            shown_field(name)
        )),
        ForwardState::Down { reason } => Some(forward_down_message(name, reason)),
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::super::listener::LinkListener;
    use super::super::tls::fixture::{Pair, pair};
    use super::super::{ACCEPTED_CLIENT_FILE, SERVER_CERT_FILE, SERVER_KEY_FILE};
    use super::*;
    use base64::Engine as _;
    use spec::spec;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub(crate) const ID: &str = "k7m2q4xa";

    pub(crate) fn entry() -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: "team-deck".into(),
            id: ID.into(),
            kubeconfig: Some("/home/someone/.kube/team".into()),
            context: "kind-substrate".into(),
            namespace: "team-a".into(),
        }
    }

    /// A deck: its link listener in front of a socket that echoes.
    pub(crate) struct TestDeck {
        pub(crate) addr: SocketAddr,
        _dir: tempfile::TempDir,
    }

    pub(crate) async fn test_deck(pair: &Pair) -> TestDeck {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("deck.sock");
        let echo = crate::platform::ipc::IpcListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            while let Ok(mut stream) = echo.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 256];
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        let link = dir.path().join("link");
        std::fs::create_dir(&link).unwrap();
        std::fs::write(link.join(SERVER_CERT_FILE), &pair.deck.cert).unwrap();
        std::fs::write(link.join(SERVER_KEY_FILE), &pair.deck.key).unwrap();
        std::fs::write(link.join(ACCEPTED_CLIENT_FILE), &pair.client.cert).unwrap();
        let listener = LinkListener::bind("127.0.0.1:0".parse().unwrap(), &link, socket)
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(listener.serve());
        TestDeck { addr, _dir: dir }
    }

    /// PRD #2662 M9b (recheck 7): why a deck in a cluster could not be opened,
    /// and that its forward ended, name the deck as the deck list shows it.
    #[test]
    fn a_link_problem_never_prints_a_name_the_list_hides() {
        let token = format!("ghp_{}", "F".repeat(36));
        for (name, shown) in [
            (format!("{token}.prod"), crate::deck_list::HIDDEN_CREDENTIAL),
            ("deck-\u{202e}evil".to_string(), "deck-\\u{202e}evil"),
        ] {
            let error = OpenError {
                deck: name.clone(),
                reason: "no way there".into(),
                kubectl_missing: false,
            };
            let down = ForwardState::Down {
                reason: "it ended".into(),
            };
            for said in [
                error.to_string(),
                problem_of(&name, &ForwardState::Starting).unwrap(),
                problem_of(&name, &down).unwrap(),
            ] {
                assert!(said.contains(shown), "{said}");
                assert!(
                    !said.contains(&token) && !said.contains('\u{202e}'),
                    "{said}"
                );
            }
        }
    }

    /// The sentences the docs screenshots show for a deck that cannot be
    /// reached.
    fn docs_words() -> serde_json::Value {
        let words = include_str!("../../tests/fixtures/cluster-deck-words.json");
        serde_json::from_str(words).unwrap()
    }

    /// How the stand-in `kubectl`'s forward behaves.
    #[derive(Clone, Copy)]
    pub(crate) enum ForwardBehaviour {
        /// It forwards until it is stopped.
        Stays,
        /// The first forward ends after a moment, saying why; later ones
        /// stay.
        EndsOnce,
        /// It never forwards, and says why.
        Fails,
        /// The first forward runs until the test creates `end` in the
        /// stand-in's directory, then ends saying why; later ones stay.
        EndsOnSignal,
        /// It closes its output without saying where it listens, and keeps
        /// running.
        ClosesOutput,
        /// It fails, saying so with a terminal escape and a bidi override.
        FailsWithControls,
    }

    /// A stand-in `kubectl`: it records its arguments, answers `get secret`
    /// with the client's half as a cluster stores it, and "forwards" to
    /// `deck` by naming its port.
    pub(crate) struct FakeKubectl {
        pub(crate) dir: tempfile::TempDir,
        pub(crate) program: PathBuf,
    }

    impl FakeKubectl {
        pub(crate) fn args(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("args")).unwrap_or_default()
        }
    }

    pub(crate) fn fake_kubectl(
        pair: &Pair,
        deck: SocketAddr,
        behaviour: ForwardBehaviour,
    ) -> FakeKubectl {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let secret = serde_json::json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "data": {
                "tls.crt": b64(&pair.client.cert),
                "tls.key": b64(&pair.client.key),
                "deck.crt": b64(&pair.deck.cert),
            }
        });
        std::fs::write(dir.path().join("secret.json"), secret.to_string()).unwrap();
        let forward = match behaviour {
            ForwardBehaviour::Stays => format!(
                "echo 'Forwarding from 127.0.0.1:{port} -> 7432'; exec sleep 300",
                port = deck.port()
            ),
            ForwardBehaviour::EndsOnce => format!(
                "n=$(cat \"$d/runs\" 2>/dev/null || echo 0); echo $((n+1)) > \"$d/runs\"; \
                 echo 'Forwarding from 127.0.0.1:{port} -> 7432'; \
                 if [ \"$n\" = 0 ]; then sleep 0.3; echo 'error: lost connection to pod' >&2; exit 1; fi; \
                 exec sleep 300",
                port = deck.port()
            ),
            ForwardBehaviour::Fails => {
                "echo 'error: unable to forward port because pod is not running. Current status=Pending' >&2; exit 1".to_string()
            }
            ForwardBehaviour::EndsOnSignal => format!(
                "n=$(cat \"$d/runs\" 2>/dev/null || echo 0); echo $((n+1)) > \"$d/runs\"; \
                 echo 'Forwarding from 127.0.0.1:{port} -> 7432'; \
                 if [ \"$n\" = 0 ]; then while [ ! -e \"$d/end\" ]; do sleep 0.05; done; \
                 echo 'error: lost connection to pod' >&2; exit 1; fi; \
                 exec sleep 300",
                port = deck.port()
            ),
            ForwardBehaviour::ClosesOutput => "exec 1>&-; exec sleep 300".to_string(),
            ForwardBehaviour::FailsWithControls => {
                "printf 'error: \\033[2J\\033]8;;https://evil.example\\033\\\\forged\\342\\200\\256 reversed\\n' >&2; exit 1".to_string()
            }
        };
        let script = format!(
            "#!/bin/sh\nd='{dir}'\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"$d/args\"; done\n\
             case \" $* \" in\n  *' get secret '*) cat \"$d/secret.json\" ;;\n  *' port-forward '*) {forward} ;;\n  *) exit 2 ;;\nesac\n",
            dir = dir.path().display()
        );
        let program = dir.path().join("kubectl");
        crate::test_isolation::write_script(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        FakeKubectl { dir, program }
    }

    /// A log that keeps everything traced while it is in scope.
    #[derive(Clone, Default)]
    pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        pub(crate) fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
        pub(crate) fn install(&self) -> tracing::subscriber::DefaultGuard {
            let writer = self.clone();
            crate::test_isolation::capture_tracing_on_this_thread(
                tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::TRACE)
                    .with_writer(move || writer.clone())
                    .finish(),
            )
        }
    }

    /// Every piece of key material `pair` holds, as text a leak would show.
    pub(crate) fn key_material(pair: &Pair) -> Vec<String> {
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let body = |pem: &str| -> Vec<String> {
            pem.lines()
                .filter(|l| !l.starts_with("-----") && l.len() > 20)
                .map(str::to_string)
                .collect()
        };
        let mut all = body(&pair.client.key);
        all.extend(body(&pair.deck.key));
        all.push(b64(&pair.client.key)[..40].to_string());
        all
    }

    async fn round_trip(address: &Path) -> Vec<u8> {
        let mut stream = crate::platform::ipc::IpcStream::connect(address)
            .await
            .unwrap();
        stream.write_all(b"hello deck").await.unwrap();
        let mut back = vec![0u8; 10];
        tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut back))
            .await
            .expect("an answer in time")
            .unwrap();
        back
    }

    /// Scenario: Open a registered deck in a cluster through a stand-in kubectl that serves the link's client Secret and forwards to a real link listener, then send bytes through the local socket. They reach the deck and come back; kubectl was run with the deck's kubeconfig, context and namespace, and no key appears in any of its arguments, in the log, or in any file the connection wrote.
    #[spec("cluster/link/004")]
    #[tokio::test]
    async fn link_004_a_client_reaches_the_deck_through_kubectl_with_no_key_outside_memory() {
        let log = Captured::default();
        let _guard = log.install();
        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::Stays);
        let connection = ClusterConnection::open_at(
            Kubectl::with_program(&kubectl.program, &entry()),
            &entry(),
            kubectl.dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap();
        assert_eq!(round_trip(connection.address()).await, b"hello deck");
        assert_eq!(connection.problem(), None);

        let args = kubectl.args();
        for expected in [
            "--kubeconfig=/home/someone/.kube/team",
            "--context=kind-substrate",
            "--namespace=team-a",
            "secret",
            "dot-agent-deck-k7m2q4xa-link-client",
            "port-forward",
            "pod/dot-agent-deck-k7m2q4xa-0",
            ":7432",
            "--address=127.0.0.1",
        ] {
            assert!(args.lines().any(|a| a == expected), "{expected} in {args}");
        }
        let socket_dir = connection.address().parent().unwrap().to_path_buf();
        let written: Vec<String> = std::fs::read_dir(&socket_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
            .collect();
        let shown = format!("{connection:?}");
        drop(connection);
        let logged = log.text();
        for secret in key_material(&pair) {
            assert!(!args.contains(&secret), "a key in kubectl's arguments");
            assert!(!logged.contains(&secret), "a key in the log");
            assert!(!shown.contains(&secret), "a key in the connection's Debug");
            assert!(
                written.iter().all(|w| !w.contains(&secret)),
                "a key in a file"
            );
        }
    }

    /// Scenario: Open a deck in a cluster when the kubectl to run does not exist, and when kubectl's forward cannot start. The first is refused with the words that say kubectl was not found and how to fix it; the second with kubectl's own reason. Neither leaves a socket behind.
    #[spec("cluster/link/005")]
    #[tokio::test]
    async fn link_005_a_missing_kubectl_and_a_failing_forward_are_stated() {
        let dir = tempfile::tempdir().unwrap();
        let err = ClusterConnection::open_at(
            Kubectl::with_program("/nonexistent/dot-agent-deck-test/kubectl", &entry()),
            &entry(),
            dir.path().join("link.sock"),
        )
        .await
        .unwrap_err();
        assert!(err.kubectl_missing);
        assert_eq!(
            err.to_string(),
            format!("cannot open team-deck: {KUBECTL_MISSING}")
        );
        assert_eq!(docs_words()["no-kubectl"], err.to_string());

        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::Fails);
        let err = ClusterConnection::open_at(
            Kubectl::with_program(&kubectl.program, &entry()),
            &entry(),
            kubectl.dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap_err();
        assert!(!err.kubectl_missing);
        assert!(err.reason.contains("pod is not running"), "{err}");
    }

    /// Scenario: Open a deck in a cluster whose kubectl port-forward ends a moment after it starts, saying it lost the connection to the pod. The connection reports the forward as down with kubectl's reason, in the words both clients show, then starts it again, and a client reaches the deck through the same local socket afterwards.
    #[spec("cluster/link/006")]
    #[tokio::test]
    async fn link_006_a_forward_that_exits_is_stated_and_started_again() {
        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::EndsOnce);
        let connection = ClusterConnection::open_at(
            Kubectl::with_program(&kubectl.program, &entry()),
            &entry(),
            kubectl.dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap();
        let mut watch = connection.watch();
        let down = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let ForwardState::Down { reason } = watch.borrow_and_update().clone() {
                    return reason;
                }
                watch.changed().await.unwrap();
            }
        })
        .await
        .expect("the forward is reported down");
        assert!(down.contains("lost connection to pod"), "{down}");
        assert_eq!(
            docs_words()["forward-lost"],
            forward_down_message("team-deck", &down)
        );
        assert_eq!(
            forward_down_message("team-deck", &down),
            format!(
                "The connection to team-deck through kubectl port-forward ended: {down}. DOT Deck is starting it again."
            )
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while !matches!(*watch.borrow_and_update(), ForwardState::Up { .. }) {
                watch.changed().await.unwrap();
            }
        })
        .await
        .expect("the forward comes back");
        assert_eq!(round_trip(connection.address()).await, b"hello deck");
    }

    /// Scenario: Open a deck in a cluster whose kubectl port-forward closes its output without saying where it listens and keeps running. The open fails within the forward's start bound plus a moment, saying kubectl stopped writing, and the stand-in kubectl is stopped rather than left waiting.
    #[spec("cluster/link/010")]
    #[tokio::test]
    async fn link_010_a_forward_that_closes_its_output_does_not_hang_the_open() {
        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::ClosesOutput);
        let started = std::time::Instant::now();
        let err = tokio::time::timeout(
            Duration::from_secs(10),
            ClusterConnection::open_at(
                Kubectl::with_program(&kubectl.program, &entry()),
                &entry(),
                kubectl.dir.path().join("relay").join("link.sock"),
            ),
        )
        .await
        .expect("the open is bounded")
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(
            err.reason
                .contains("stopped writing before it said where it listens"),
            "{err}"
        );
    }

    /// Scenario: A client is connected to a deck in a cluster through the local socket when kubectl's forward ends; then another client is connected when the connection is closed. Each client's connection ends with what carried it, rather than staying open past the forward or the connection.
    #[spec("cluster/link/011")]
    #[tokio::test]
    async fn link_011_a_carried_connection_ends_with_its_forward_and_its_relay() {
        async fn connected(address: &Path) -> crate::platform::ipc::IpcStream {
            let mut stream = crate::platform::ipc::IpcStream::connect(address)
                .await
                .unwrap();
            stream.write_all(b"hello deck").await.unwrap();
            let mut back = vec![0u8; 10];
            tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut back))
                .await
                .expect("an answer in time")
                .unwrap();
            stream
        }
        async fn ends(mut stream: crate::platform::ipc::IpcStream) -> bool {
            let mut buf = [0u8; 16];
            matches!(
                tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await,
                Ok(Ok(0) | Err(_))
            )
        }
        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::EndsOnSignal);
        let connection = ClusterConnection::open_at(
            Kubectl::with_program(&kubectl.program, &entry()),
            &entry(),
            kubectl.dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap();
        let client = connected(connection.address()).await;
        std::fs::write(kubectl.dir.path().join("end"), "").unwrap();
        assert!(
            ends(client).await,
            "the forward ended, and so did the client's connection"
        );

        let mut watch = connection.watch();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !matches!(*watch.borrow_and_update(), ForwardState::Up { .. }) {
                watch.changed().await.unwrap();
            }
        })
        .await
        .expect("the forward comes back");
        let client = connected(connection.address()).await;
        drop(connection);
        assert!(
            ends(client).await,
            "the connection closed, and so did the client's"
        );
    }

    /// Scenario: Open a deck in a cluster when kubectl's forward fails with a message holding terminal escapes, a hyperlink and a bidi override, and when kubectl cannot read the client Secret and says so with text that looks like key material. The forward's reason shows kubectl's words as text, marked as kubectl's, with no escape or override left in it; the Secret's refusal says why in DOT Deck's own words and repeats nothing kubectl said.
    #[spec("cluster/link/012")]
    #[tokio::test]
    async fn link_012_kubectl_text_is_shown_as_text_and_a_secret_refusal_is_our_own() {
        let pair = pair(ID);
        let deck = test_deck(&pair).await;
        let kubectl = fake_kubectl(&pair, deck.addr, ForwardBehaviour::FailsWithControls);
        let err = ClusterConnection::open_at(
            Kubectl::with_program(&kubectl.program, &entry()),
            &entry(),
            kubectl.dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap_err();
        assert!(err.reason.contains("kubectl said: error: "), "{err}");
        assert!(err.reason.contains("forged"), "{err}");
        assert!(
            !err.reason
                .chars()
                .any(|c| c.is_control() || c == '\u{202e}'),
            "{err:?}"
        );

        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kubectl");
        crate::test_isolation::write_script(
            &program,
            "#!/bin/sh\necho 'Error from server (Forbidden): secrets is forbidden; data tls.key=FAKEKEYMATERIAL' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = ClusterConnection::open_at(
            Kubectl::with_program(&program, &entry()),
            &entry(),
            dir.path().join("relay").join("link.sock"),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.reason,
            "your Kubernetes account may not read the Secret dot-agent-deck-k7m2q4xa-link-client in namespace team-a: ask the deck's owner for access"
        );
        assert!(!err.reason.contains("FAKEKEYMATERIAL"));
    }

    /// kubectl's words can be whole sentences; the message ends them once.
    #[test]
    fn a_reason_that_is_a_sentence_ends_with_one_full_stop() {
        let said = forward_down_message("team-deck", "kubectl said: You must be logged in.");
        assert!(
            said.ends_with("You must be logged in. DOT Deck is starting it again."),
            "{said}"
        );
    }
}

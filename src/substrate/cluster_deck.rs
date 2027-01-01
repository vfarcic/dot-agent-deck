//! PRD #2662: a deck installed in the cluster that runs Agent Substrate.
//!
//! A deck runs its agents where the deck is installed. `daemon serve` makes a
//! machine deck, whose agents run on its own machine; `daemon serve
//! --cluster`, which the deck's pod runs, makes a cluster deck, whose agents
//! run in Substrate. The kind is fixed when the daemon starts and held by its
//! agent registry ([`DeckKind`]); it is not a setting, so no client and no
//! agent changes it.
//!
//! A cluster deck reads how it reaches the cluster from files in
//! [`CLUSTER_DIR`], which the pod mounts: where Substrate is ([`Install`]),
//! Substrate's CA, a control API token, the deck's own router certificate,
//! and a Kubernetes API token with its CA for the one object the readiness
//! check reads there. The kubelet replaces the certificate, the tokens and
//! the CAs while the deck runs, so each is read again when it is used. A
//! daemon started with `--cluster` that is missing one refuses to start,
//! naming the file, and never becomes a machine deck instead.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use super::credential_list::{self, CredentialList};
use super::kube::{self, KubeClient};
use super::router::RouterIdentity;

/// Where the pod mounts a cluster deck's files.
pub const CLUSTER_DIR: &str = "/run/dot-agent-deck/cluster";

/// `e2e` builds only: a directory in place of [`CLUSTER_DIR`], so the KinD
/// tests run the daemon in cluster mode outside a pod.
pub const CLUSTER_DIR_ENV: &str = "DOT_AGENT_DECK_E2E_CLUSTER_DIR";

/// Where Substrate is, and the deck's atespace: fixed at install.
pub const INSTALL_FILE: &str = "install.toml";
/// The CA of Substrate's serving certificates, PEM.
pub const SUBSTRATE_CA_FILE: &str = "substrate-ca.crt";
/// The bearer token the deck presents to Substrate's control API.
pub const CONTROL_API_TOKEN_FILE: &str = "control-api-token";
/// The deck's router identity: its private key and certificate chain in one
/// PEM file, as a `podCertificate` volume projection writes them.
pub const ROUTER_IDENTITY_FILE: &str = "router-identity.pem";
/// The Kubernetes API's CA, PEM.
pub const KUBERNETES_CA_FILE: &str = "kubernetes-ca.crt";
/// The bearer token the deck presents to the Kubernetes API.
pub const KUBERNETES_TOKEN_FILE: &str = "kubernetes-token";

/// Why a deck on a machine does nothing with Substrate.
pub const ONLY_IN_A_CLUSTER: &str =
    "Agents run in Substrate only on a deck installed in the cluster";

/// PRD #2662 M9h: what a person or an agent is told who asks a deck in a
/// cluster for a scheduled task.
pub const NO_SCHEDULES: &str = "This deck runs in a cluster and has no scheduled tasks.";

/// Why a cluster deck starts no mode but the dispatcher: the others work on
/// files of the deck's own machine.
pub const NOT_FOR_MODES: &str = "this deck runs its agents in sandboxes in Substrate, and of the \
     modes, only the dispatcher runs there. Nothing was started.";

/// Why a deck refuses to change what its installation fixed
/// ([`Install::entries`]).
pub const FIXED_AT_INSTALL: &str = "is set at install and cannot be changed here";

/// Where a value the installation fixed came from, as every client says it.
pub const SET_AT_INSTALL: &str = "set at install";

/// How long reading the mounted Kubernetes CA and token may take before the
/// deck gives up on them (PRD #2662 M9b re-audit R3): a regular file on a
/// stalled mount can block its read for as long as the mount stalls.
pub const KUBERNETES_FILES_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Room for one [`read_detached`] read at a time: a read that outlives its
/// caller's wait keeps the slot until it returns (PRD #2662 M9b re-audit 2
/// R2), so a stalled mount holds one thread, however often it is asked for.
pub(crate) struct ReadSlot(std::sync::atomic::AtomicBool);

impl ReadSlot {
    pub(crate) const fn new() -> Self {
        Self(std::sync::atomic::AtomicBool::new(false))
    }
}

/// Why [`read_detached`] has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// It did not finish within its limit, or its thread could not start.
    TimedOut,
    /// A read from an earlier call still holds the slot.
    StillReading,
}

/// `work` on a thread of its own, waited for at most `limit`, while `slot`
/// is free; a call that finds the slot taken starts nothing.
///
/// Not tokio's blocking pool, on purpose: a runtime shutting down waits for
/// every task in that pool, so a read stuck on a stalled mount would hold
/// the daemon's exit for as long as the mount stalls. A detached thread
/// holds nothing when the process exits. A read that never returns keeps
/// its thread, and `slot`, until the process exits.
pub(crate) async fn read_detached<T: Send + 'static>(
    slot: &'static ReadSlot,
    limit: std::time::Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Unread> {
    use std::sync::atomic::Ordering;
    if slot.0.swap(true, Ordering::AcqRel) {
        return Err(Unread::StillReading);
    }
    /// Frees the slot when the read ends, a panic included.
    struct Held(&'static ReadSlot);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.0.store(false, Ordering::Release);
        }
    }
    let held = Held(slot);
    let (tx, rx) = tokio::sync::oneshot::channel();
    // A thread that cannot start drops `held` with its closure.
    std::thread::Builder::new()
        .name("deck-file-read".into())
        .spawn(move || {
            let _held = held;
            let _ = tx.send(work());
        })
        .map_err(|_| Unread::TimedOut)?;
    match tokio::time::timeout(limit, rx).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(Unread::TimedOut),
    }
}

/// The directory a cluster deck reads: [`CLUSTER_DIR`], or in an `e2e` build
/// the one [`CLUSTER_DIR_ENV`] names.
pub fn cluster_dir() -> PathBuf {
    #[cfg(feature = "e2e")]
    if let Some(dir) = std::env::var_os(CLUSTER_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(CLUSTER_DIR)
}

/// Whether this process runs in the pod of a deck in a cluster, which mounts
/// what the installation decided.
pub fn in_the_decks_pod() -> bool {
    cluster_dir().join(INSTALL_FILE).exists()
}

/// [`INSTALL_FILE`]: what the installation decided. The chart writes it into
/// the deck's install ConfigMap (`charts/dot-agent-deck`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// `host:port` of Substrate's control API.
    pub control_api: String,
    /// `host:port` of Substrate's router.
    pub router: String,
    /// The atespace that holds this deck's agents.
    pub atespace: String,
    /// The Kubernetes API's URL: HTTPS, with no credential in it
    /// ([`kube::server_url`]).
    #[serde(default = "in_cluster_kubernetes")]
    pub kubernetes_api: String,
    /// The image the deck's agents run in, pinned by digest: the one the
    /// release ships, which the chart fills. The `image` setting replaces it
    /// with a project's own.
    pub agent_image: String,
    /// The agents' size until someone chooses another: the deck's default
    /// size setting falls back to it. The chart requires one, so no deck
    /// starts with a size nobody chose.
    pub default_size: InstallSize,
    /// The credentials the deck gives its agents ([`credential_list`]); none
    /// when the file lists none.
    #[serde(default, deserialize_with = "credential_list::deserialize")]
    pub credentials: CredentialList,
}

/// [`Install::default_size`]: CPU and memory, in the forms the `size.*`
/// settings take.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallSize {
    pub cpu: String,
    pub memory: String,
}

impl Install {
    /// What a client is shown of the installation beside the settings, each
    /// as a key, its value and what it is. A set refuses these keys
    /// ([`Self::fixes`]).
    pub fn entries(&self) -> Vec<(String, String, String)> {
        let mut entries: Vec<(String, String, String)> = [
            ("control_api", &self.control_api),
            ("router", &self.router),
            ("atespace", &self.atespace),
            ("agent_image", &self.agent_image),
        ]
        .into_iter()
        .map(|(key, value)| {
            let what = super::settings::describe(key);
            (key.to_string(), value.clone(), what.to_string())
        })
        .collect();
        entries.extend(self.credentials.entries());
        entries
    }

    /// Whether `key` is one the installation fixed, or a row the credentials
    /// list could hold.
    pub fn fixes(&self, key: &str) -> bool {
        key.split('.').next() == Some(credential_list::CREDENTIALS_KEY)
            || self.entries().iter().any(|(fixed, ..)| fixed == key)
    }
}

/// The Kubernetes API's address inside a cluster.
fn in_cluster_kubernetes() -> String {
    "https://kubernetes.default.svc".to_string()
}

/// A cluster deck's installation, and where its files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterDeck {
    dir: PathBuf,
    install: Install,
}

impl ClusterDeck {
    /// Blocking: the cluster deck whose files are in `dir`. Every file must
    /// be there and readable as what it is; the error names the one that is
    /// not, and never holds its content.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(INSTALL_FILE);
        let text = String::from_utf8(read(&path)?)
            .map_err(|_| format!("{} is not text", path.display()))?;
        let install: Install = toml::from_str(&text).map_err(|e| {
            format!(
                "{} could not be read: {}",
                path.display(),
                e.message().trim_end()
            )
        })?;
        for (key, checked) in [
            ("control_api", validate_address(&install.control_api)),
            ("router", validate_address(&install.router)),
            ("atespace", validate_atespace(&install.atespace)),
            (
                "kubernetes_api",
                kube::server_url(&install.kubernetes_api).map(|_| ()),
            ),
            (
                "agent_image",
                super::settings::validate_value("image", &install.agent_image).map(|_| ()),
            ),
            (
                "default_size.cpu",
                super::settings::validate_value("size.cpu", &install.default_size.cpu).map(|_| ()),
            ),
            (
                "default_size.memory",
                super::settings::validate_value("size.memory", &install.default_size.memory)
                    .map(|_| ()),
            ),
        ] {
            checked.map_err(|why| format!("{}: {key}: {why}", path.display()))?;
        }
        let deck = Self {
            dir: dir.to_path_buf(),
            install,
        };
        super::router::tls_config(&deck.substrate_ca()?, Some(&deck.router_identity()?))
            .map_err(|why| format!("{}: {why}", deck.dir.display()))?;
        deck.control_api_token()?;
        read(&deck.path(KUBERNETES_CA_FILE))?;
        deck.token(KUBERNETES_TOKEN_FILE)?;
        Ok(deck)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn install(&self) -> &Install {
        &self.install
    }

    /// Blocking: Substrate's CA, read now.
    pub fn substrate_ca(&self) -> Result<Vec<u8>, String> {
        read(&self.path(SUBSTRATE_CA_FILE))
    }

    /// The file the control API token is read from.
    pub fn control_api_token_file(&self) -> PathBuf {
        self.path(CONTROL_API_TOKEN_FILE)
    }

    /// Blocking: the control API token, read now.
    pub fn control_api_token(&self) -> Result<String, String> {
        self.token(CONTROL_API_TOKEN_FILE)
    }

    fn token(&self, name: &str) -> Result<String, String> {
        let path = self.path(name);
        let token = String::from_utf8_lossy(&read(&path)?).trim().to_string();
        if token.is_empty() {
            return Err(format!("{} is empty", path.display()));
        }
        Ok(token)
    }

    /// Blocking: the deck's router identity, read now.
    pub fn router_identity(&self) -> Result<RouterIdentity, String> {
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject as _};
        let path = self.path(ROUTER_IDENTITY_FILE);
        let pem = read(&path)?;
        let chain: Vec<Vec<u8>> = CertificateDer::pem_slice_iter(&pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| format!("{} is not valid PEM", path.display()))?
            .into_iter()
            .map(|cert| cert.to_vec())
            .collect();
        if chain.is_empty() {
            return Err(format!("{} holds no certificate", path.display()));
        }
        let key = PrivatePkcs8KeyDer::from_pem_slice(&pem)
            .map_err(|_| format!("{} holds no PKCS#8 private key", path.display()))?;
        Ok(RouterIdentity {
            chain,
            key_pkcs8: key.secret_pkcs8_der().to_vec(),
        })
    }

    /// A Kubernetes API client with the token and CA read now, within
    /// [`KUBERNETES_FILES_TIMEOUT`] ([`read_detached`]).
    pub async fn kubernetes(self: &Arc<Self>) -> Result<KubeClient, String> {
        static KUBERNETES_FILES_READ: ReadSlot = ReadSlot::new();
        let deck = Arc::clone(self);
        let (ca, token) = read_detached(&KUBERNETES_FILES_READ, KUBERNETES_FILES_TIMEOUT, move || {
            Ok::<_, String>((
                read(&deck.path(KUBERNETES_CA_FILE))?,
                deck.token(KUBERNETES_TOKEN_FILE)?,
            ))
        })
        .await
        .map_err(|unread| match unread {
            Unread::TimedOut => format!(
                "reading the deck's Kubernetes CA and token did not finish within {}s",
                KUBERNETES_FILES_TIMEOUT.as_secs()
            ),
            Unread::StillReading => "still reading the deck's Kubernetes CA and token from an earlier check: the mount they are on may be stalled".to_string(),
        })??;
        KubeClient::new(&self.install.kubernetes_api, &ca, token)
    }
}

/// `host:port`, with an IPv6 host in brackets. A scheme is refused rather
/// than guessed at: both endpoints are TLS, and the deck adds it.
fn validate_address(value: &str) -> Result<(), String> {
    if value.contains("://") {
        return Err("give host:port, without a scheme such as https://".into());
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (host, rest) = rest
            .split_once(']')
            .ok_or("an IPv6 address needs its closing ]")?;
        let port = rest.strip_prefix(':').ok_or("give host:port")?;
        (host, port)
    } else {
        value.rsplit_once(':').ok_or("give host:port")?
    };
    // Unbracketed, a host holds no `:` (an IPv6 address goes in brackets)
    // and none of the characters a URL would read as something else.
    let bad = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || crate::untrusted_text::is_bidi_format_char(c)
            || matches!(c, '/' | '@' | '?' | '#' | '[' | ']')
    };
    let bracketed = value.starts_with('[');
    if host.is_empty() || host.contains(bad) || (!bracketed && host.contains(':')) {
        return Err("the host part is missing or not a host name".into());
    }
    match port.parse::<u16>() {
        Ok(port) if port > 0 => Ok(()),
        _ => Err("the part after the last : is not a port (1-65535)".into()),
    }
}

/// A Kubernetes short name, the form Substrate requires of an atespace:
/// lowercase letters, digits and `-`, starting and ending with a letter or
/// digit, at most 63 characters.
fn validate_atespace(value: &str) -> Result<(), String> {
    let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let bytes = value.chars();
    if value.is_empty() || value.len() > 63 {
        return Err("an atespace name has 1 to 63 characters".into());
    }
    if !bytes.clone().all(|c| ok_char(c) || c == '-')
        || !value.starts_with(ok_char)
        || !value.ends_with(ok_char)
    {
        return Err(
            "an atespace name has only lowercase letters, digits and -, and starts and ends with a letter or digit"
                .into(),
        );
    }
    Ok(())
}

/// The non-empty regular file at `path`; the error names the path.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = kube::read_regular_file(path, kube::MAX_CREDENTIAL_BYTES).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{} is missing", path.display())
        } else {
            format!("{} could not be read: {e}", path.display())
        }
    })?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(format!("{} is empty", path.display()));
    }
    Ok(bytes)
}

/// Where a deck is installed, and so where its agents run. Fixed for the
/// daemon's life.
#[derive(Debug, Clone, Default)]
pub enum DeckKind {
    /// On a machine: its agents run there.
    #[default]
    Machine,
    /// In a cluster: its agents run in Substrate.
    Cluster(Arc<ClusterDeck>),
    /// In an `e2e` build: a cluster deck with no cluster, whose agents run on
    /// agent hosts on this machine ([`crate::agent_link::direct`]).
    #[cfg(all(unix, feature = "e2e"))]
    Direct,
}

impl DeckKind {
    /// Blocking: the kind `daemon serve` makes, with `--cluster` or without.
    pub fn at_start(cluster: bool) -> Result<Self, String> {
        #[cfg(all(unix, feature = "e2e"))]
        if crate::agent_link::direct::enabled() {
            return Ok(Self::Direct);
        }
        if !cluster {
            return Ok(Self::Machine);
        }
        if !cfg!(unix) {
            return Err("a deck in a cluster cannot run on Windows".into());
        }
        ClusterDeck::load(&cluster_dir())
            .map(|deck| Self::Cluster(Arc::new(deck)))
            .map_err(|why| {
                format!("this deck was started with --cluster, and {why}. It was not started.")
            })
    }

    /// Whether this deck is installed in a cluster.
    pub fn is_cluster(&self) -> bool {
        !matches!(self, Self::Machine)
    }

    /// The deck's files, on a cluster deck; a [`Self::Direct`] one has none.
    pub fn cluster(&self) -> Option<&Arc<ClusterDeck>> {
        match self {
            Self::Cluster(deck) => Some(deck),
            _ => None,
        }
    }

    /// What the installation fixed, on a cluster deck.
    pub fn install(&self) -> Option<&Install> {
        match self {
            Self::Machine => None,
            Self::Cluster(deck) => Some(deck.install()),
            #[cfg(all(unix, feature = "e2e"))]
            Self::Direct => Some(&crate::agent_link::direct::INSTALL),
        }
    }
}

#[cfg(test)]
#[path = "cluster_deck_files.rs"]
pub(super) mod cluster_deck_files;

/// A cluster deck's files, for this crate's tests.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;

    const INSTALL: &str = concat!(
        "control_api = \"api.ate-system.svc:443\"\nrouter = \"atenet-router.ate-system.svc:8444\"\natespace = \"deck-1\"\n",
        "agent_image = \"ghcr.io/vfarcic/dot-agent-deck/agent@sha256:",
        "6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455\"\n",
        "default_size = { cpu = \"2\", memory = \"4Gi\" }\n",
    );

    pub(crate) use super::cluster_deck_files::INSTALL_TAIL;

    /// A cluster deck's files, complete, with a certificate of their own.
    pub(crate) fn files_in(dir: &Path) {
        super::cluster_deck_files::write(dir, INSTALL);
    }

    /// A deck whose files are in `dir`, with its control API at `address`.
    pub(crate) fn with_control_api(dir: &Path, address: &str) -> Arc<ClusterDeck> {
        files_in(dir);
        let mut deck = ClusterDeck::load(dir).unwrap();
        deck.install.control_api = address.to_string();
        Arc::new(deck)
    }

    /// The deck whose files are in `dir` as they stand, with its router at
    /// `address`.
    #[cfg(unix)]
    pub(crate) fn with_router(dir: &Path, address: &str) -> Arc<ClusterDeck> {
        let mut deck = ClusterDeck::load(dir).unwrap();
        deck.install.router = address.to_string();
        Arc::new(deck)
    }

    /// A deck for a test that reads none of its files.
    #[cfg(unix)]
    pub(crate) fn without_files() -> Arc<ClusterDeck> {
        Arc::new(ClusterDeck {
            dir: "/no-such-directory".into(),
            install: install(),
        })
    }

    /// An installation as [`files_in`] writes it.
    pub(crate) fn install() -> Install {
        toml::from_str(INSTALL).unwrap()
    }

    /// The kind of a deck whose files are in `dir`.
    #[cfg(unix)]
    pub(crate) fn kind(dir: &Path) -> DeckKind {
        files_in(dir);
        DeckKind::Cluster(Arc::new(ClusterDeck::load(dir).unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: The deck reads its mounted Kubernetes files while the mount is stalled, so the read never returns. The deck stops waiting at its limit and goes on, and the daemon's runtime then shuts down at once rather than waiting for the stuck read.
    #[spec("substrate/check/011")]
    #[test]
    fn check_011_a_stalled_mounted_file_read_is_bounded_and_holds_no_shutdown() {
        let (stall, stalled) = std::sync::mpsc::channel::<()>();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        static SLOT: ReadSlot = ReadSlot::new();
        let read = runtime.block_on(read_detached(
            &SLOT,
            std::time::Duration::from_millis(200),
            move || {
                let _ = stalled.recv();
            },
        ));
        assert_eq!(
            read,
            Err(super::Unread::TimedOut),
            "a read that did not finish is no answer"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let (dropped, shut_down) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(runtime);
            let _ = dropped.send(());
        });
        let prompt = shut_down
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok();
        drop(stall);
        assert!(
            prompt,
            "the runtime shut down without waiting for the stuck read"
        );
    }

    /// Scenario: The deck's mounted Kubernetes files stall, and readiness checks keep asking for them. The first check's read waits on the mount; every later check is told at once that an earlier read is still going and starts no read of its own; once the mount answers, the next check reads again.
    #[spec("substrate/check/012")]
    #[tokio::test]
    async fn check_012_repeated_checks_on_a_stalled_mount_hold_one_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SLOT: super::ReadSlot = super::ReadSlot::new();
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let limit = std::time::Duration::from_millis(50);
        let (release, stalled) = std::sync::mpsc::channel::<()>();
        let stalled = std::sync::Mutex::new(stalled);
        let first = super::read_detached(&SLOT, limit, move || {
            STARTED.fetch_add(1, Ordering::SeqCst);
            let _ = stalled.lock().unwrap().recv();
        })
        .await;
        assert_eq!(first, Err(super::Unread::TimedOut));
        for _ in 0..5 {
            let later = super::read_detached(&SLOT, limit, || {
                STARTED.fetch_add(1, Ordering::SeqCst);
            })
            .await;
            assert_eq!(later, Err(super::Unread::StillReading));
        }
        assert_eq!(STARTED.load(Ordering::SeqCst), 1, "one read, one thread");
        drop(release);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match super::read_detached(&SLOT, limit, || 7).await {
                Ok(value) => break assert_eq!(value, 7),
                Err(super::Unread::StillReading) if std::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await
                }
                other => panic!("the slot did not free once the mount answered: {other:?}"),
            }
        }
    }

    fn files() -> tempfile::TempDir {
        let dir = crate::test_temp::tempdir().unwrap();
        fixture::files_in(dir.path());
        dir
    }

    /// Scenario: A cluster deck's directory holds every file the pod mounts. It loads, says where Substrate is and which atespace is the deck's, and its certificate and token are read again after the files are replaced.
    #[test]
    fn a_complete_directory_makes_a_cluster_deck() {
        let dir = files();
        let deck = ClusterDeck::load(dir.path()).unwrap();
        assert_eq!(
            deck.install().kubernetes_api,
            "https://kubernetes.default.svc"
        );
        let entries = deck.install().entries();
        let shown: Vec<(&str, &str)> = entries
            .iter()
            .map(|(key, value, _)| (key.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("control_api", "api.ate-system.svc:443"),
                ("router", "atenet-router.ate-system.svc:8444"),
                ("atespace", "deck-1"),
                (
                    "agent_image",
                    "ghcr.io/vfarcic/dot-agent-deck/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455"
                ),
                ("credentials", "none"),
            ]
        );

        std::fs::write(dir.path().join(CONTROL_API_TOKEN_FILE), "rotated").unwrap();
        assert_eq!(deck.control_api_token().unwrap(), "rotated");
        let before = deck.router_identity().unwrap().key_pkcs8;
        let other = files();
        std::fs::copy(
            other.path().join(ROUTER_IDENTITY_FILE),
            dir.path().join(ROUTER_IDENTITY_FILE),
        )
        .unwrap();
        assert_ne!(deck.router_identity().unwrap().key_pkcs8, before);
    }

    /// Scenario: The install file lists a credential whose Secret's key is a made-up token. The deck refuses to start, naming the file and what the credential is for, and the reason holds no part of the token. With a Secret's name there, the deck starts with that list.
    #[spec("substrate/creds/009")]
    #[test]
    fn creds_009_a_deck_installed_with_a_token_for_a_reference_does_not_start() {
        let dir = files();
        let path = dir.path().join(INSTALL_FILE);
        let install = std::fs::read_to_string(&path).unwrap();
        let load = |key: &str| {
            let list = format!(
                "credentials = [\n  {{ for = \"openai\", secret = \"dad-secrets/openai/{key}\" }},\n]\n"
            );
            std::fs::write(&path, format!("{install}{list}")).unwrap();
            ClusterDeck::load(dir.path())
        };
        let token = format!("sk-proj-{}", "fake0token1".repeat(5));
        let why = load(&token).unwrap_err();
        assert!(
            why.contains(&path.display().to_string()) && why.contains("openai"),
            "{why}"
        );
        assert!(!why.contains("fake0token1"), "{why}");
        let deck = load("api-key").unwrap();
        assert_eq!(
            deck.install().credentials,
            credential_list::listed(&[("openai", "dad-secrets/openai/api-key")])
        );
    }

    /// Scenario: Each of a cluster deck's files is taken away in turn, then left empty. The deck is refused both times, naming that file.
    #[test]
    fn a_missing_or_empty_file_refuses_the_deck_and_is_named() {
        for name in [
            INSTALL_FILE,
            SUBSTRATE_CA_FILE,
            CONTROL_API_TOKEN_FILE,
            ROUTER_IDENTITY_FILE,
            KUBERNETES_CA_FILE,
            KUBERNETES_TOKEN_FILE,
        ] {
            let dir = files();
            let path = dir.path().join(name);
            std::fs::remove_file(&path).unwrap();
            let why = ClusterDeck::load(dir.path()).unwrap_err();
            assert_eq!(why, format!("{} is missing", path.display()));
            std::fs::write(&path, "\n").unwrap();
            let why = ClusterDeck::load(dir.path()).unwrap_err();
            assert_eq!(why, format!("{} is empty", path.display()));
        }
    }

    /// Scenario: The install file names addresses a deck cannot dial (a scheme, no port, port 0, an IPv6 address without its brackets, a user or a query in the host) and atespaces Substrate has no such name for. Each is refused with a reason that does not repeat it; a name, an IPv4 and a bracketed IPv6 address pass.
    #[spec::spec("substrate/settings/003")]
    #[test]
    fn settings_003_an_address_or_atespace_that_is_not_one_is_refused() {
        for (address, why) in [
            ("https://api:443", "scheme"),
            ("api.example.com", "host:port"),
            ("host:0", "port"),
            ("[fd00::2:30844", "closing ]"),
            ("::1:30844", "host"),
            ("a:b:443", "host"),
            ("user:pass@host:443", "host"),
            ("host?x:443", "host"),
            ("host#x:443", "host"),
            ("ho st:443", "host"),
            ("a\u{202e}b:443", "host"),
        ] {
            let refused = validate_address(address).expect_err(address);
            assert!(refused.contains(why), "{address}: {refused}");
            assert!(!refused.contains(address), "{address}: {refused}");
        }
        for address in ["172.18.0.2:30443", "[fd00::2]:30844", "api.example.com:443"] {
            assert_eq!(validate_address(address), Ok(()), "{address}");
        }
        let long = "a".repeat(64);
        for (atespace, why) in [
            ("Team-A", "lowercase"),
            ("-team", "starts and ends"),
            (long.as_str(), "63"),
        ] {
            let refused = validate_atespace(atespace).expect_err(atespace);
            assert!(refused.contains(why), "{atespace}: {refused}");
        }
        assert_eq!(validate_atespace("team-a"), Ok(()));
    }

    /// Scenario: The install file names a control API address that is no address, then leaves out the atespace. Both are refused with the file and the key.
    #[test]
    fn an_install_file_that_is_not_usable_is_refused() {
        let dir = files();
        let path = dir.path().join(INSTALL_FILE);
        std::fs::write(
            &path,
            format!(
                "control_api = \"no port\"\nrouter = \"r:1\"\natespace = \"deck-1\"\n{}",
                fixture::INSTALL_TAIL
            ),
        )
        .unwrap();
        let why = ClusterDeck::load(dir.path()).unwrap_err();
        assert!(
            why.contains("install.toml") && why.contains("control_api"),
            "{why}"
        );
        std::fs::write(
            &path,
            format!(
                "control_api = \"a:1\"\nrouter = \"r:1\"\n{}",
                fixture::INSTALL_TAIL
            ),
        )
        .unwrap();
        let why = ClusterDeck::load(dir.path()).unwrap_err();
        assert!(
            why.contains("install.toml") && why.contains("atespace"),
            "{why}"
        );
    }

    /// Scenario: The install file leaves out the agent image, then the default size, then names an image not pinned by digest and sizes that are not sizes. Each is refused at load with the file and the key, and the refusal never repeats the value; the complete file names its image beside the addresses and its size as the first default.
    #[spec("substrate/install/001")]
    #[test]
    fn install_001_the_install_file_names_the_agent_image_and_a_default_size() {
        let dir = files();
        let path = dir.path().join(INSTALL_FILE);
        let head = "control_api = \"a:1\"\nrouter = \"r:1\"\natespace = \"deck-1\"\n";
        let image = "agent_image = \"r.example/a@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455\"\n";
        let size = "default_size = { cpu = \"500m\", memory = \"2Gi\" }\n";
        for (text, key, secret) in [
            (format!("{head}{size}"), "agent_image", None),
            (format!("{head}{image}"), "default_size", None),
            (
                format!("{head}agent_image = \"r.example/agent:hunter2\"\n{size}"),
                "agent_image",
                Some("hunter2"),
            ),
            (
                format!("{head}{image}default_size = {{ cpu = \"zero\", memory = \"2Gi\" }}\n"),
                "default_size.cpu",
                Some("zero"),
            ),
            (
                format!("{head}{image}default_size = {{ cpu = \"1\", memory = \"lots\" }}\n"),
                "default_size.memory",
                Some("lots"),
            ),
            (
                format!("{head}{image}default_size = {{ cpu = \"1\" }}\n"),
                "memory",
                None,
            ),
        ] {
            std::fs::write(&path, &text).unwrap();
            let why = ClusterDeck::load(dir.path()).unwrap_err();
            assert!(
                why.contains("install.toml") && why.contains(key),
                "{key}: {why}"
            );
            if let Some(secret) = secret {
                assert!(!why.contains(secret), "{key}: {why}");
            }
        }
        std::fs::write(&path, format!("{head}{image}{size}")).unwrap();
        let deck = ClusterDeck::load(dir.path()).unwrap();
        assert_eq!(
            deck.install().agent_image,
            "r.example/a@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455"
        );
        assert_eq!(
            deck.install().default_size,
            InstallSize {
                cpu: "500m".into(),
                memory: "2Gi".into()
            }
        );
    }

    /// Scenario: The install file names a Kubernetes API that is not an HTTPS address with a host alone: plain HTTP, another scheme, no host, a user and password, a query, a fragment, or text that is no URL. The deck is refused at load, naming the file and the key, and so is the client that would carry the token; neither repeats the password. HTTPS addresses, with a port, an IPv6 host or a path, pass.
    #[test]
    fn a_kubernetes_api_the_token_must_not_go_to_is_refused() {
        let dir = files();
        let path = dir.path().join(INSTALL_FILE);
        let install = |url: &str| {
            std::fs::write(
                &path,
                format!(
                    "control_api = \"a:1\"\nrouter = \"r:1\"\natespace = \"deck-1\"\nkubernetes_api = {url}\n{}",
                    fixture::INSTALL_TAIL
                ),
            )
            .unwrap();
            ClusterDeck::load(dir.path())
        };
        let ca = std::fs::read(dir.path().join(KUBERNETES_CA_FILE)).unwrap();
        let client = |url: &str| KubeClient::new(url, &ca, "t".into()).map(|_| ());
        for url in [
            "http://kubernetes.default.svc",
            "ftp://kubernetes.default.svc",
            "https://",
            "https://me:hunter2@k.example.com",
            "https://hunter2@k.example.com",
            "https://k.example.com?token=hunter2",
            "https://k.example.com#hunter2",
            "me:hunter2@k.example.com:6443",
        ] {
            let why = install(&format!("\"{url}\"")).expect_err(url);
            assert!(
                why.contains("install.toml") && why.contains("kubernetes_api"),
                "{url}: {why}"
            );
            assert!(!why.contains("hunter2"), "{url}: {why}");
            let why = client(url).expect_err(url);
            assert!(!why.contains("hunter2"), "{url}: {why}");
        }
        let unquoted = install("https://me:hunter2@k.example.com").unwrap_err();
        assert!(!unquoted.contains("hunter2"), "{unquoted}");
        for url in [
            "https://kubernetes.default.svc",
            "https://10.0.0.1:6443",
            "https://[fd00::1]:6443",
            "https://rancher.example.com/k8s/clusters/c-1",
        ] {
            install(&format!("\"{url}\"")).expect(url);
            client(url).expect(url);
        }
    }
}

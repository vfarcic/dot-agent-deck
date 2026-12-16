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

use super::cluster::RouterIdentity;
use super::kube::{self, KubeClient};
use super::settings::{self, SettingSource, SubstrateSettings, SubstrateSettingsView};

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

/// The settings a cluster deck takes from its installation: shown to a
/// client, and refused by a set ([`FIXED_AT_INSTALL`]).
pub const INSTALL_KEYS: [&str; 3] = ["control_api", "router", "atespace"];

/// Why a deck on a machine does nothing with Substrate.
pub const ONLY_IN_A_CLUSTER: &str =
    "Agents run in Substrate only on a deck installed in the cluster";

/// Why a cluster deck starts no mode, whose prompt works on files of the
/// deck's own machine.
pub const NOT_FOR_MODES: &str = "this deck runs its agents in sandboxes in Substrate, and a mode \
     works on the deck's own files. Start an agent with no mode instead. Nothing was started.";

/// Why a cluster deck refuses to change one of [`INSTALL_KEYS`].
pub const FIXED_AT_INSTALL: &str = "is fixed when the deck is installed in its cluster";

/// The directory a cluster deck reads: [`CLUSTER_DIR`], or in an `e2e` build
/// the one [`CLUSTER_DIR_ENV`] names.
pub fn cluster_dir() -> PathBuf {
    #[cfg(feature = "e2e")]
    if let Some(dir) = std::env::var_os(CLUSTER_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(CLUSTER_DIR)
}

/// [`INSTALL_FILE`]: what the installation decided.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// `host:port` of Substrate's control API.
    pub control_api: String,
    /// `host:port` of Substrate's router.
    pub router: String,
    /// The atespace that holds this deck's agents.
    pub atespace: String,
    /// The Kubernetes API's URL.
    #[serde(default = "in_cluster_kubernetes")]
    pub kubernetes_api: String,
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
        for (key, value) in [
            ("control_api", &install.control_api),
            ("router", &install.router),
            ("atespace", &install.atespace),
        ] {
            settings::validate_value(key, value)
                .map_err(|why| format!("{}: {key}: {why}", path.display()))?;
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

    /// `stored` with what the installation fixed in place of whatever the
    /// settings file holds for it.
    pub fn settings(&self, stored: SubstrateSettings) -> SubstrateSettings {
        SubstrateSettings {
            control_api: Some(self.install.control_api.clone()),
            router: Some(self.install.router.clone()),
            atespace: Some(self.install.atespace.clone()),
            kubeconfig: None,
            context: None,
            token_file: None,
            ..stored
        }
    }

    /// Mark in `view` what the installation fixed.
    pub fn show(&self, view: &mut SubstrateSettingsView) {
        for entry in &mut view.entries {
            if INSTALL_KEYS.contains(&entry.key.as_str()) {
                entry.source = SettingSource::Installed;
            }
        }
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
            issued_in: std::time::Duration::ZERO,
        })
    }

    /// A Kubernetes API client with the token and CA read now.
    pub async fn kubernetes(self: &Arc<Self>) -> Result<KubeClient, String> {
        let deck = Arc::clone(self);
        let (ca, token) = tokio::task::spawn_blocking(move || {
            Ok::<_, String>((
                read(&deck.path(KUBERNETES_CA_FILE))?,
                deck.token(KUBERNETES_TOKEN_FILE)?,
            ))
        })
        .await
        .map_err(|_| "reading the deck's Kubernetes token did not finish".to_string())??;
        KubeClient::connect(&kube::KubeconfigContext {
            context: String::new(),
            server: self.install.kubernetes_api.clone(),
            ca_pem: Some(ca),
            credential: kube::Credential::Token(token),
        })
        .await
        .map_err(|e| e.to_string())
    }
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

    /// The installation, on a cluster deck.
    pub fn cluster(&self) -> Option<&Arc<ClusterDeck>> {
        match self {
            Self::Machine => None,
            Self::Cluster(deck) => Some(deck),
            #[cfg(all(unix, feature = "e2e"))]
            Self::Direct => None,
        }
    }

    /// `stored` as this deck uses it ([`ClusterDeck::settings`]).
    pub fn settings(&self, stored: SubstrateSettings) -> SubstrateSettings {
        match self.cluster() {
            Some(deck) => deck.settings(stored),
            None => stored,
        }
    }
}

/// A cluster deck's files, for this crate's tests.
#[cfg(test)]
pub(crate) mod fixture {
    use super::*;

    fn pem(label: &str, der: &[u8]) -> String {
        let body = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der);
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    }

    /// A cluster deck's files, complete, with a certificate of their own.
    pub(crate) fn files_in(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = rcgen::CertificateParams::new(vec!["deck.test".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let cert = pem("CERTIFICATE", cert.der());
        for (name, content) in [
            (
                INSTALL_FILE,
                "control_api = \"api.ate-system.svc:443\"\nrouter = \"atenet-router.ate-system.svc:8444\"\natespace = \"deck-1\"\n".to_string(),
            ),
            (SUBSTRATE_CA_FILE, cert.clone()),
            (CONTROL_API_TOKEN_FILE, "control-token\n".to_string()),
            (
                ROUTER_IDENTITY_FILE,
                format!("{}{cert}", pem("PRIVATE KEY", &key.serialize_der())),
            ),
            (KUBERNETES_CA_FILE, cert.clone()),
            (KUBERNETES_TOKEN_FILE, "kubernetes-token\n".to_string()),
        ] {
            std::fs::write(dir.join(name), content).unwrap();
        }
    }

    /// The kind of a deck whose files are in `dir`.
    pub(crate) fn kind(dir: &Path) -> DeckKind {
        files_in(dir);
        DeckKind::Cluster(Arc::new(ClusterDeck::load(dir).unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> tempfile::TempDir {
        let dir = crate::test_temp::tempdir().unwrap();
        fixture::files_in(dir.path());
        dir
    }

    /// Scenario: A cluster deck's directory holds every file the pod mounts. It loads, its installation replaces what the settings file says about reaching Substrate and keeps the rest, and its certificate and token are read again after the files are replaced.
    #[test]
    fn a_complete_directory_makes_a_cluster_deck() {
        let dir = files();
        let deck = ClusterDeck::load(dir.path()).unwrap();
        assert_eq!(
            deck.install().kubernetes_api,
            "https://kubernetes.default.svc"
        );
        let settings = deck.settings(SubstrateSettings {
            control_api: Some("elsewhere:1".into()),
            kubeconfig: Some("/home/me/.kube/config".into()),
            sleep_after: Some("10m".into()),
            ..SubstrateSettings::default()
        });
        assert_eq!(
            settings.control_api.as_deref(),
            Some("api.ate-system.svc:443")
        );
        assert_eq!(settings.atespace.as_deref(), Some("deck-1"));
        assert_eq!(settings.kubeconfig, None);
        assert_eq!(settings.sleep_after.as_deref(), Some("10m"));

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

    /// Scenario: The install file names a control API address that is no address, then leaves out the atespace. Both are refused with the file and the key.
    #[test]
    fn an_install_file_that_is_not_usable_is_refused() {
        let dir = files();
        let path = dir.path().join(INSTALL_FILE);
        std::fs::write(
            &path,
            "control_api = \"no port\"\nrouter = \"r:1\"\natespace = \"deck-1\"\n",
        )
        .unwrap();
        let why = ClusterDeck::load(dir.path()).unwrap_err();
        assert!(
            why.contains("install.toml") && why.contains("control_api"),
            "{why}"
        );
        std::fs::write(&path, "control_api = \"a:1\"\nrouter = \"r:1\"\n").unwrap();
        let why = ClusterDeck::load(dir.path()).unwrap_err();
        assert!(
            why.contains("install.toml") && why.contains("atespace"),
            "{why}"
        );
    }
}

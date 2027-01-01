//! PRD #2662: the developer KinD cluster `scripts/substrate-kind.sh up`
//! creates, as the KinD-backed tests read it from the env file beside its
//! kubeconfig (`DAD_SUBSTRATE_KIND_KUBECONFIG` names the kubeconfig).

use std::path::{Path, PathBuf};

/// The cluster's details, from its env file.
pub struct KindCluster {
    pub kubeconfig: PathBuf,
    pub context: String,
    #[allow(dead_code)]
    pub control_api: String,
    #[allow(dead_code)]
    pub router: String,
    #[allow(dead_code)]
    pub atespace: String,
    name: String,
    deck_dir: std::sync::OnceLock<PathBuf>,
    /// The deck's agent image (`scripts/substrate-kind.sh image`).
    #[allow(dead_code)]
    pub image: Option<String>,
    /// The same from an e2e build (`image --e2e`), whose agent host reads and
    /// clones the stub's repository, which is served over plain HTTP.
    #[allow(dead_code)]
    pub e2e_image: Option<String>,
    /// [`Self::e2e_image`] before Antigravity is added: another image, for a
    /// role with one of its own.
    #[allow(dead_code)]
    pub e2e_plain_image: Option<String>,
    /// The env file itself; only the live test reads it back.
    #[allow(dead_code)]
    pub env_file: PathBuf,
}

/// The cluster `DAD_SUBSTRATE_KIND_KUBECONFIG` points at, or `None` when it
/// is unset or names no env file of the script.
pub fn kind_cluster() -> Option<KindCluster> {
    let given = PathBuf::from(std::env::var("DAD_SUBSTRATE_KIND_KUBECONFIG").ok()?);
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    let kubeconfig = given.canonicalize().unwrap_or(given);
    let dir = kubeconfig.parent()?;
    let env_file = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("substrate-kind-") && n.ends_with(".env"))
        })
        .find(|p| {
            read_env(p).iter().any(|(k, v)| {
                k == "DAD_SUBSTRATE_KIND_KUBECONFIG" && same(Path::new(v), &kubeconfig)
            })
        })?;
    let vars = read_env(&env_file);
    let get = |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    Some(KindCluster {
        context: get("DAD_SUBSTRATE_KIND_CONTEXT")?,
        control_api: get("DAD_SUBSTRATE_KIND_CONTROL_API")?,
        router: get("DAD_SUBSTRATE_KIND_ROUTER")?,
        atespace: get("DAD_SUBSTRATE_KIND_ATESPACE")?,
        name: get("DAD_SUBSTRATE_KIND_CLUSTER")?,
        deck_dir: std::sync::OnceLock::new(),
        image: get("DAD_SUBSTRATE_KIND_IMAGE"),
        e2e_image: get("DAD_SUBSTRATE_KIND_AGENT_E2E_IMAGE"),
        e2e_plain_image: get("DAD_SUBSTRATE_KIND_AGENT_E2E_PLAIN_IMAGE"),
        kubeconfig,
        env_file,
    })
}

/// The env file's `NAME=value` lines.
pub fn read_env(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// The settings that run the agent image, sized within the KinD WorkerPool's
/// per-worker ceiling (2 CPU, 3Gi). Where Substrate is comes from the deck's
/// own files ([`KindCluster::deck_dir`]).
pub fn settings(image: &str) -> Vec<(&'static str, String)> {
    vec![
        ("image", image.to_string()),
        ("size.cpu", "1".to_string()),
        ("size.memory", "2Gi".to_string()),
    ]
}

impl KindCluster {
    /// Close every agent of this test deck before its daemon goes away.
    /// Keep the returned guard after the daemon binding, so it drops first.
    /// Its separate process also reaps these actors if nextest kills the test.
    #[allow(dead_code)]
    pub fn cleanup_deck(&self, socket: &Path) -> DeckCleanup {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        assert!(socket.starts_with(crate::common::harness_temp_root()));
        let hello = serde_json::from_value(serde_json::json!({
            "op": "hello",
            "client_version": dot_agent_deck::daemon_protocol::PROTOCOL_VERSION,
        }))
        .expect("a Hello");
        let deck_id = crate::common::attach_request_on(socket, &hello)
            .expect("the test deck answers Hello")
            .deck_id
            .expect("the test deck has an id");
        let log = crate::common::harness_temp_root().join(format!("kind-cleanup-{deck_id}.log"));
        let output = std::fs::File::create(&log).expect("cleanup log");
        let child = Command::new("python3")
            .args(["-c", include_str!("kind_cleanup.py")])
            .arg(socket)
            .arg(deck_id)
            .arg(dot_agent_deck::daemon_protocol::PROTOCOL_VERSION.to_string())
            .arg(self.kubeconfig.parent().unwrap().join("src"))
            .arg(&self.kubeconfig)
            .arg(&self.context)
            .arg(&self.atespace)
            .stdin(Stdio::piped())
            .stderr(output.try_clone().expect("cleanup stderr"))
            .stdout(output)
            // nextest signals the test's process group on timeout. This
            // watcher must outlive it and observe EOF on its lifetime pipe.
            .process_group(0)
            .spawn()
            .expect("start the KinD fixture cleanup watcher");
        DeckCleanup { child, log }
    }

    /// The files a deck installed in this cluster gets from its pod's mounts,
    /// written by `scripts/substrate-kind.sh cluster-dir` on first use, so each
    /// test's tokens and certificate are its own and fresh.
    pub fn deck_dir(&self) -> &Path {
        self.deck_dir.get_or_init(|| {
            let dir = crate::common::harness_temp_root().join("cluster-deck");
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/substrate-kind.sh");
            let out = std::process::Command::new(script)
                .arg("cluster-dir")
                .arg(&dir)
                .env("DAD_SUBSTRATE_KIND_DIR", self.kubeconfig.parent().unwrap())
                .env("DAD_SUBSTRATE_KIND_CLUSTER", &self.name)
                .output()
                .expect("run scripts/substrate-kind.sh");
            assert!(
                out.status.success(),
                "scripts/substrate-kind.sh cluster-dir: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            dir
        })
    }

    /// Install this test's deck with `rows` as its credentials list, each as
    /// what it is for and its Secret, a `custom` one's settings after it as
    /// `--credential` takes them. Before its daemon starts: the list is read
    /// once.
    #[allow(dead_code)]
    pub fn install_credentials(&self, rows: &[(&str, String)]) {
        let rows: Vec<String> = rows
            .iter()
            .map(|(purpose, given)| {
                let mut parts = given.split(',');
                let mut row = format!("for = {purpose:?}, secret = {:?}", parts.next().unwrap());
                for (key, value) in parts.map(|p| p.split_once('=').expect("NAME=value")) {
                    row.push_str(&format!(", {key} = {value:?}"));
                }
                format!("{{ {row} }}")
            })
            .collect();
        let path = self
            .deck_dir()
            .join(dot_agent_deck::substrate::cluster_deck::INSTALL_FILE);
        let mut install = std::fs::read_to_string(&path).expect("the install file");
        install.push_str(&format!("credentials = [{}]\n", rows.join(", ")));
        std::fs::write(&path, install).expect("write the install file");
    }

    /// The variable that points `daemon serve --cluster` at [`Self::deck_dir`].
    pub fn deck_env(&self) -> (&'static str, &str) {
        (
            dot_agent_deck::substrate::cluster_deck::CLUSTER_DIR_ENV,
            self.deck_dir().to_str().expect("a UTF-8 temp path"),
        )
    }
}

/// Owns the sole writer of the cleanup watcher's close-on-exec lifetime pipe.
#[allow(dead_code)]
pub struct DeckCleanup {
    child: std::process::Child,
    log: PathBuf,
}

impl Drop for DeckCleanup {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let status = self.child.wait();
        if !matches!(status, Ok(status) if status.success()) {
            let log = std::fs::read_to_string(&self.log).unwrap_or_default();
            if std::thread::panicking() {
                eprintln!("KinD fixture cleanup failed: {status:?}\n{log}");
            } else {
                panic!("KinD fixture cleanup failed: {status:?}\n{log}");
            }
        }
    }
}

/// The cluster's control API, reached as the deck reaches it.
async fn control_api(cluster: &KindCluster) -> dot_agent_deck::substrate::control::Control {
    use dot_agent_deck::substrate::{cluster_deck::ClusterDeck, control::Control};
    let deck = ClusterDeck::load(cluster.deck_dir()).expect("the cluster deck's files");
    Control::connect(
        &deck.install().control_api,
        &deck.substrate_ca().expect("the CA"),
        &deck.control_api_token().expect("a token"),
    )
    .await
    .expect("the control API")
}

/// The actor the deck whose attach socket is `socket` made for `pane`, as the
/// cluster lists it: the one whose name carries that deck's id and that pane
/// (`d<deck id>-p<pane>-<claim>`). `None` when there is none.
#[allow(dead_code)]
pub fn actor_of(cluster: &KindCluster, socket: &Path, pane: &str) -> Option<String> {
    let hello = serde_json::from_value(serde_json::json!({
        "op": "hello",
        "client_version": dot_agent_deck::daemon_protocol::PROTOCOL_VERSION,
    }))
    .expect("a Hello");
    let deck_id = crate::common::attach_request_on(socket, &hello)
        .expect("the deck answers Hello")
        .deck_id
        .expect("the deck has an id");
    // The name of any actor of that pane, without its last part, the claim.
    let claim = dot_agent_deck::agent_link::claim_commitment("");
    let named = dot_agent_deck::substrate::actors::actor_name(&deck_id, pane, &claim);
    let prefix = named.strip_suffix(&claim).expect("the claim is last");
    let names = tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            control_api(cluster)
                .await
                .actor_names(&cluster.atespace)
                .await
        })
        .expect("the cluster lists its actors");
    let mut made = names.into_iter().filter(|name| name.starts_with(prefix));
    let actor = made.next();
    assert_eq!(made.next(), None, "one actor for {pane} beside {actor:?}");
    actor
}

/// The actor's state in the cluster, read the way the daemon reads it:
/// `Some(state)` while it exists, `None` once it is gone.
pub async fn actor_state(cluster: &KindCluster, actor: &str) -> Option<i32> {
    use dot_agent_deck::substrate::control;
    let mut api = control_api(cluster).await;
    match api.actor_state(&cluster.atespace, actor).await {
        Ok((state, _)) => Some(state),
        Err(control::ControlError::NotFound(_)) => None,
        Err(e) => panic!("reading actor {actor}: {e}"),
    }
}

/// Wait up to `limit` for the actor to be gone; panics naming its state.
pub fn wait_deleted(cluster: &KindCluster, actor: &str, limit: std::time::Duration) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let deadline = std::time::Instant::now() + limit;
    loop {
        match rt.block_on(actor_state(cluster, actor)) {
            None => return,
            Some(state) => assert!(
                std::time::Instant::now() < deadline,
                "stopping the agent must delete its actor {actor} within {}s; it is in state {state}",
                limit.as_secs()
            ),
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// The daemon's own log for a KinD test: a file under the harness's temp
/// root (the only place a test daemon may open one), echoed on a failure.
pub struct DaemonLog(pub std::path::PathBuf);

impl DaemonLog {
    pub fn new(name: &str) -> Self {
        Self(crate::common::harness_temp_root().join(format!("{name}-daemon.log")))
    }

    /// The variables that point the daemon's log here.
    pub fn env(&self) -> [(&'static str, String); 2] {
        [
            ("DOT_AGENT_DECK_LOG", self.0.to_string_lossy().into_owned()),
            ("RUST_LOG", "dot_agent_deck=debug".into()),
        ]
    }
}

impl Drop for DaemonLog {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Ok(log) = std::fs::read_to_string(&self.0)
        {
            eprintln!("---- the daemon's substrate, agent-link and hook lines ----");
            for line in log.lines().filter(|l| {
                l.contains("substrate")
                    || l.contains("agent link")
                    || l.contains("agent_link")
                    || l.contains("hook")
                    || l.contains("inbox")
                    || l.contains("Received event")
            }) {
                eprintln!("{line}");
            }
        }
    }
}

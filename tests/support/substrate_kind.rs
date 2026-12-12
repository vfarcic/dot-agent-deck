//! PRD #2662: the developer KinD cluster `scripts/substrate-kind.sh up`
//! creates, as the KinD-backed tests read it from the env file beside its
//! kubeconfig (`DAD_SUBSTRATE_KIND_KUBECONFIG` names the kubeconfig).

use std::path::{Path, PathBuf};

/// The cluster's details, from its env file.
pub struct KindCluster {
    pub kubeconfig: PathBuf,
    pub context: String,
    pub control_api: String,
    pub router: String,
    pub atespace: String,
    /// The deck's agent image (`scripts/substrate-kind.sh image`).
    pub image: Option<String>,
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
        image: get("DAD_SUBSTRATE_KIND_IMAGE"),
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

/// The settings that point a daemon at the cluster and the agent image,
/// sized within the KinD WorkerPool's per-worker ceiling (2 CPU, 3Gi).
pub fn settings(cluster: &KindCluster, image: &str) -> Vec<(&'static str, String)> {
    vec![
        ("control_api", cluster.control_api.clone()),
        ("router", cluster.router.clone()),
        (
            "kubeconfig",
            cluster.kubeconfig.to_string_lossy().into_owned(),
        ),
        ("context", cluster.context.clone()),
        ("atespace", cluster.atespace.clone()),
        ("image", image.to_string()),
        ("size.cpu", "1".to_string()),
        ("size.memory", "2Gi".to_string()),
    ]
}

/// The actor's state in the cluster, read the way the daemon reads it:
/// `Some(state)` while it exists, `None` once it is gone.
pub async fn actor_state(cluster: &KindCluster, actor: &str) -> Option<i32> {
    use dot_agent_deck::substrate::{cluster as ate, control, kube};
    let cfg =
        kube::load_kubeconfig(&cluster.kubeconfig, Some(&cluster.context)).expect("kubeconfig");
    let client = kube::KubeClient::connect(&cfg).await.expect("cluster");
    let ca = ate::serving_ca(&client).await.expect("the serving CA");
    let token = ate::mint_control_api_token(&client).await.expect("a token");
    let mut api = control::Control::connect(&cluster.control_api, &ca, &token)
        .await
        .expect("the control API");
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
                    || l.contains("Received event")
            }) {
                eprintln!("{line}");
            }
        }
    }
}

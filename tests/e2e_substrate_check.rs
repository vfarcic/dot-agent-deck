#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: `dot-agent-deck substrate show | set | test` against a real,
//! isolated daemon and the developer KinD cluster that
//! `scripts/substrate-kind.sh up` creates (docs/develop/substrate-kind.md).
//!
//! Without that cluster — `DAD_SUBSTRATE_KIND_KUBECONFIG` unset, as in CI —
//! the test prints `SKIP:` and returns, so lane 1 stays green without KinD.
//! No agent and no agent credential is involved: the kubeconfig is the local
//! development cluster's own.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};

use spec::spec;

/// The developer cluster's details, from the env file
/// `scripts/substrate-kind.sh up` writes beside the kubeconfig.
struct KindCluster {
    kubeconfig: PathBuf,
    context: String,
    control_api: String,
    router: String,
    atespace: String,
}

fn kind_cluster() -> Option<KindCluster> {
    let kubeconfig = PathBuf::from(std::env::var("DAD_SUBSTRATE_KIND_KUBECONFIG").ok()?);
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
            read_env(p)
                .iter()
                .any(|(k, v)| k == "DAD_SUBSTRATE_KIND_KUBECONFIG" && Path::new(v) == kubeconfig)
        })?;
    let vars = read_env(&env_file);
    let get = |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    Some(KindCluster {
        context: get("DAD_SUBSTRATE_KIND_CONTEXT")?,
        control_api: get("DAD_SUBSTRATE_KIND_CONTROL_API")?,
        router: get("DAD_SUBSTRATE_KIND_ROUTER")?,
        atespace: get("DAD_SUBSTRATE_KIND_ATESPACE")?,
        kubeconfig,
    })
}

fn read_env(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

fn text(out: &std::process::Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Scenario: start an isolated daemon, read its empty Substrate settings,
/// point it at the KinD cluster with `substrate set` (addresses, kubeconfig,
/// context, the test atespace, an image), then run `substrate test --json`:
/// every piece passes, the router's reach is reported as information, and
/// the settings file holds no key material; the same router probe without
/// a client certificate is refused. Prints SKIP without the cluster.
#[spec("substrate/check/003")]
#[test]
fn check_003_substrate_test_passes_every_piece_against_kind() {
    let Some(cluster) = kind_cluster() else {
        // Not a real-agent preflight, so DOT_AGENT_DECK_REQUIRE_REAL_E2E does
        // not turn this into a failure: the cluster is opt-in developer
        // tooling, absent from CI by design.
        eprintln!(
            "SKIP: [e2e] no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)"
        );
        return;
    };
    let daemon = common::spawn_daemon_serve(None, "0");
    let cwd = daemon.home.clone();
    let cli = |args: &[&str]| daemon.run_deck_cli(&cwd, args);

    let shown = cli(&["substrate", "show", "--json"]);
    assert!(shown.status.success(), "show: {}", text(&shown));
    let view: serde_json::Value =
        serde_json::from_slice(&shown.stdout).expect("show --json is JSON");
    let file = PathBuf::from(view["file"].as_str().expect("the settings file is named"));
    let control = view["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["key"] == "control_api")
        .unwrap();
    assert_eq!(control["source"], "unset", "{view:#}");
    assert_eq!(control["required"], true);

    let refused = cli(&["substrate", "set", "colour", "blue"]);
    assert_eq!(
        refused.status.code(),
        Some(1),
        "unknown key: {}",
        text(&refused)
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unknown Substrate setting"));

    let kubeconfig = cluster.kubeconfig.to_string_lossy().into_owned();
    for (key, value) in [
        ("control_api", cluster.control_api.as_str()),
        ("router", cluster.router.as_str()),
        ("kubeconfig", kubeconfig.as_str()),
        ("context", cluster.context.as_str()),
        ("atespace", cluster.atespace.as_str()),
        ("image", "localhost:5001/dot-agent-deck-agent:e2e"),
    ] {
        let set = cli(&["substrate", "set", key, value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }

    let tested = cli(&["substrate", "test", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&tested.stdout)
        .unwrap_or_else(|_| panic!("test --json is JSON: {}", text(&tested)));
    eprintln!("substrate test report:\n{report:#}");
    let pieces = report["pieces"].as_array().expect("pieces");
    let ids: Vec<&str> = pieces.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "settings",
            "kubeconfig",
            "cluster",
            "control_api",
            "atespace",
            "router_identity",
            "router",
            "router_scope"
        ],
        "{report:#}"
    );
    for piece in pieces {
        let want = if piece["id"] == "router_scope" {
            "info"
        } else {
            "pass"
        };
        assert_eq!(piece["state"], want, "piece {}: {report:#}", piece["id"]);
    }
    assert_eq!(report["ok"], true, "{report:#}");
    assert_eq!(report["atespace"], cluster.atespace.as_str());
    assert!(
        tested.status.success(),
        "test exits 0 when every piece passes: {}",
        text(&tested)
    );
    let control = pieces.iter().find(|p| p["id"] == "control_api").unwrap();
    assert!(
        control["message"]
            .as_str()
            .unwrap()
            .contains("system:serviceaccount:ate-system:ate-client"),
        "{control:#}"
    );

    // Nothing secret reached the report or the settings file.
    let report_text = String::from_utf8_lossy(&tested.stdout);
    let stored = std::fs::read_to_string(&file).expect("the settings file was written");
    for haystack in [report_text.as_ref(), stored.as_str()] {
        for secret in ["BEGIN", "PRIVATE KEY", "Bearer", "eyJ"] {
            assert!(
                !haystack.contains(secret),
                "{secret:?} appears in:\n{haystack}"
            );
        }
    }
    assert!(
        stored.contains(&kubeconfig),
        "the kubeconfig is stored as a path: {stored}"
    );

    // The human form names each piece.
    let human = cli(&["substrate", "test"]);
    let out = String::from_utf8_lossy(&human.stdout);
    assert!(
        human.status.success()
            && out.contains("[ok  ] Router:")
            && out.contains("[note] Router identity's reach:"),
        "{}",
        text(&human)
    );

    // The router's pass depends on the identity: the same probe with no
    // client certificate is refused, and reads as a refused identity.
    use dot_agent_deck::substrate::{cluster as ate, kube, router};
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let anonymous = runtime.block_on(async {
        let cfg =
            kube::load_kubeconfig(&cluster.kubeconfig, Some(&cluster.context)).expect("kubeconfig");
        let client = kube::KubeClient::connect(&cfg).await.expect("cluster");
        let ca = ate::serving_ca(&client).await.expect("the serving CA");
        let config =
            router::tls_config(&ca, None).expect("a TLS config without a client certificate");
        router::probe(
            &cluster.router,
            &ate::router_server_name(),
            config,
            &cluster.atespace,
        )
        .await
    });
    assert!(
        matches!(anonymous, router::RouterProbe::IdentityRefused(_)),
        "a probe with no identity must be refused: {anonymous:?}"
    );
}

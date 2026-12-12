#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: `dot-agent-deck substrate show | set | test` against a real,
//! isolated daemon and the developer KinD cluster that
//! `scripts/substrate-kind.sh up` creates (docs/develop/substrate-kind.md).
//!
//! Without that cluster — `DAD_SUBSTRATE_KIND_KUBECONFIG` unset, as in CI —
//! the test prints `SKIP:` and returns, so lane 1 stays green without KinD;
//! with `DOT_AGENT_DECK_REQUIRE_REAL_E2E` set, it fails instead.
//! No agent and no agent credential is involved: the kubeconfig is the local
//! development cluster's own.

dot_agent_deck_test_harness::link!();

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::path::{Path, PathBuf};

use spec::spec;

/// A KinD test that cannot run here prints `SKIP:` and returns; under
/// `DOT_AGENT_DECK_REQUIRE_REAL_E2E` it fails as unverified instead, so a run
/// meant to exercise the cluster cannot pass without one.
fn skip_kind(why: &str) {
    assert!(!common::require_real_e2e(), "UNVERIFIED: {why}");
    eprintln!("SKIP: [e2e] {why}");
}

/// Scenario: Start an isolated daemon without a cluster and set an image pinned by digest through the CLI, then read it back with its source and settings file. Refuse an invalid memory size without changing the file, and test the connection to see missing required settings, a missing kubeconfig path with a remedy, skipped dependent checks and router-scope information.
#[spec("substrate/cli/001")]
#[test]
fn cli_001_substrate_settings_round_trip_without_a_cluster() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let cli = |args: &[&str]| daemon.run_deck_cli(&daemon.home, args);
    let pinned_image = concat!(
        "registry.example.test/agent:cli@sha256:",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    );
    let output = cli(&["substrate", "set", "image", pinned_image, "--json"]);
    assert!(output.status.success(), "{}", text(&output));
    let set: serde_json::Value = serde_json::from_slice(&output.stdout).expect("set JSON");
    let output = cli(&["substrate", "show", "--json"]);
    assert!(output.status.success(), "{}", text(&output));
    let shown: serde_json::Value = serde_json::from_slice(&output.stdout).expect("show JSON");
    assert_eq!(
        set, shown,
        "set and show must return the daemon's same view"
    );
    let image = shown["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "image")
        .unwrap();
    assert_eq!(image["value"], pinned_image);
    assert_eq!(image["source"], "set");
    let file = Path::new(shown["file"].as_str().expect("daemon settings path"));
    assert!(
        file.starts_with(&daemon.home),
        "settings must belong to the isolated daemon: {}",
        file.display()
    );
    let before = std::fs::read_to_string(file).expect("daemon wrote its file");
    assert_eq!(
        dot_agent_deck::substrate::settings::parse(&before)
            .unwrap()
            .image
            .as_deref(),
        Some(pinned_image)
    );
    let refused = cli(&["substrate", "set", "size.memory", "lots"]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("is not a size"),
        "{}",
        text(&refused)
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), before);

    let tested = cli(&["substrate", "test", "--json"]);
    assert_eq!(tested.status.code(), Some(1), "{}", text(&tested));
    let report: serde_json::Value = serde_json::from_slice(&tested.stdout).expect("test JSON");
    assert_eq!(report["ok"], false, "{report:#}");
    let pieces = report["pieces"].as_array().unwrap();
    let settings = pieces
        .iter()
        .find(|piece| piece["id"] == "settings")
        .unwrap();
    assert_eq!(settings["state"], "fail", "{report:#}");
    assert_eq!(
        settings["missing"],
        serde_json::json!(["control_api", "router"])
    );
    let kubeconfig = pieces
        .iter()
        .find(|piece| piece["id"] == "kubeconfig")
        .unwrap();
    let missing_path = daemon.home.join(".kube/config");
    assert_eq!(kubeconfig["state"], "fail", "{report:#}");
    assert!(
        kubeconfig["message"]
            .as_str()
            .unwrap()
            .contains(missing_path.to_str().unwrap()),
        "{report:#}"
    );
    assert!(
        kubeconfig["remedy"]
            .as_str()
            .unwrap()
            .contains("dot-agent-deck substrate set kubeconfig"),
        "{report:#}"
    );
    let scope = pieces
        .iter()
        .find(|piece| piece["id"] == "router_scope")
        .unwrap();
    assert_eq!(scope["state"], "info", "{report:#}");
    for id in [
        "cluster",
        "control_api",
        "atespace",
        "router_identity",
        "router",
    ] {
        let piece = pieces.iter().find(|piece| piece["id"] == id).unwrap();
        assert_eq!(piece["state"], "skipped", "{report:#}");
    }
    let human = cli(&["substrate", "test"]);
    let output = String::from_utf8_lossy(&human.stdout);
    assert_eq!(human.status.code(), Some(1));
    for expected in [
        "[FAIL] Settings: Not set: control_api, router.",
        "Set each one with",
        "[FAIL] Kubeconfig: there is no kubeconfig at",
        missing_path.to_str().unwrap(),
        "dot-agent-deck substrate set kubeconfig",
        "[skip] Cluster:",
        "[note] Router identity's reach:",
        "The deck cannot use Substrate yet:",
    ] {
        assert!(
            output.contains(expected),
            "missing {expected:?}: {}",
            text(&human)
        );
    }
}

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
    let given = PathBuf::from(std::env::var("DAD_SUBSTRATE_KIND_KUBECONFIG").ok()?);
    // A relative path names the same file as the absolute one the env file
    // records: compare the two canonically, falling back to the text.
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
/// every piece passes, the router's reach, the credentials (none named) and
/// the snapshot note are reported as information, and the settings file
/// holds no key material; the same router probe without
/// a client certificate is refused. Prints SKIP without the cluster.
#[spec("substrate/check/003")]
#[test]
fn check_003_substrate_test_passes_every_piece_against_kind() {
    let Some(cluster) = kind_cluster() else {
        // The cluster is opt-in developer tooling, absent from CI by design,
        // where the flag is unset; a run that sets it means to exercise the
        // cluster, so a missing one fails it, as kind_004 does.
        return skip_kind(
            "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
        );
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
        // Pinned by digest, as the setting requires; the check pulls nothing.
        (
            "image",
            "localhost:5001/dot-agent-deck-agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
        ),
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
            "credentials",
            "router_identity",
            "router",
            "router_scope",
            "snapshots"
        ],
        "{report:#}"
    );
    for piece in pieces {
        // No credential Secret is named here, so the Credentials line is a
        // note, like the two lines that always are.
        let want = if ["router_scope", "credentials", "snapshots"]
            .iter()
            .any(|id| piece["id"] == *id)
        {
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

/// Scenario: serve the attach protocol with a settings file whose kubeconfig
/// runs an exec credential plugin that leaves a marker file, then ask for the
/// connection check, a settings change and a settings read as a process the
/// daemon cannot place (as an agent's pane that hid itself would be): all
/// three are refused with PRD #1886's client-only refusal, the plugin never
/// runs and the file is unchanged. The same check asked as a person runs, and
/// the plugin's marker appears.
#[spec("substrate/check/004")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_004_an_agent_s_pane_cannot_test_or_change_the_connection() {
    use dot_agent_deck::agent_pty::AgentPtyRegistry;
    use dot_agent_deck::daemon_protocol::{
        CLIENT_ONLY_REFUSED_FROM_AGENT, KIND_REQ, KIND_RESP, read_frame, serve_attach, write_frame,
    };
    use dot_agent_deck::platform::ipc::{IpcListener, IpcStream};
    use dot_agent_deck::request_origin::{Lookups, test_lookups};
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;

    async fn ask(endpoint: &Path, body: Value) -> Value {
        let mut stream = IpcStream::connect(endpoint).await.unwrap();
        write_frame(&mut stream, KIND_REQ, &serde_json::to_vec(&body).unwrap())
            .await
            .unwrap();
        let (kind, reply) =
            tokio::time::timeout(std::time::Duration::from_secs(60), read_frame(&mut stream))
                .await
                .expect("the daemon answers")
                .unwrap()
                .expect("an attach reply");
        assert_eq!(kind, KIND_RESP);
        serde_json::from_slice(&reply).unwrap()
    }

    common::init_test_env();
    let dir = test_temp::tempdir().unwrap();
    let marker = dir.path().join("plugin-ran");
    let plugin = dir.path().join("plugin");
    std::fs::write(
        &plugin,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let kubeconfig = dir.path().join("kubeconfig");
    std::fs::write(
        &kubeconfig,
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: c\ncontexts:\n- name: c\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster: {{server: \"https://127.0.0.1:9\"}}\nusers:\n- name: u\n  user:\n    exec: {{apiVersion: client.authentication.k8s.io/v1, command: {}}}\n",
            plugin.display()
        ),
    )
    .unwrap();
    let settings = dir.path().join("substrate.toml");
    let stored = format!("kubeconfig = \"{}\"\n", kubeconfig.display());
    std::fs::write(&settings, &stored).unwrap();
    // SAFETY: nextest runs each test in its own process, and this is set
    // before the server or any thread that reads it starts.
    unsafe {
        std::env::set_var("DOT_AGENT_DECK_CONFIG", dir.path().join("config.toml"));
    }

    for person in [false, true] {
        let endpoint = dir.path().join(format!("attach-{person}.sock"));
        let listener = IpcListener::bind(&endpoint).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let lookups = if person {
            Lookups {
                session_of: |_| Some(1),
                parent_of: |_| Some(1),
            }
        } else {
            // A sender whose ancestry cannot be read, as an agent's pane
            // that hid itself would be: PRD #1886 classes it `Unverified`,
            // which its gate refuses like an agent's pane.
            Lookups {
                session_of: |_| None,
                parent_of: |_| None,
            }
        };
        let guard = test_lookups::install(&registry, lookups);
        let (events, _) = tokio::sync::broadcast::channel(16);
        let server = tokio::spawn(serve_attach(listener, registry.clone(), events));

        let tested = ask(&endpoint, json!({"op": "test-substrate-connection"})).await;
        if person {
            assert_eq!(tested["ok"], true, "{tested}");
            let pieces = tested["substrate_test"]["pieces"]
                .as_array()
                .expect("a report");
            let cluster = pieces.iter().find(|p| p["id"] == "cluster").unwrap();
            assert_eq!(cluster["state"], "fail", "{tested}");
            assert!(marker.exists(), "a person's check ran the plugin: {tested}");
        } else {
            assert_eq!(tested["ok"], false, "{tested}");
            assert_eq!(tested["error"], CLIENT_ONLY_REFUSED_FROM_AGENT);
            assert!(tested.get("substrate_test").is_none(), "{tested}");
            let set = ask(
                &endpoint,
                // A value the handler would store (a valid router
                // address), so the unchanged file below proves the gate
                // held rather than the value's validation.
                json!({"op": "set-substrate-setting", "key": "router", "value": "10.0.0.99:30844"}),
            )
            .await;
            assert_eq!(set["ok"], false, "{set}");
            assert_eq!(set["error"], CLIENT_ONLY_REFUSED_FROM_AGENT, "{set}");
            let read = ask(&endpoint, json!({"op": "get-substrate-settings"})).await;
            assert_eq!(read["ok"], false, "{read}");
            assert_eq!(read["error"], CLIENT_ONLY_REFUSED_FROM_AGENT, "{read}");
            assert!(read.get("substrate_settings").is_none(), "{read}");
            assert!(!marker.exists(), "an agent's request ran the exec plugin");
            assert_eq!(std::fs::read_to_string(&settings).unwrap(), stored);
        }
        server.abort();
        let _ = server.await;
        drop(guard);
    }
}

#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: `dot-agent-deck substrate show | set | test` against the real,
//! isolated daemon of a deck in a cluster: one whose cluster does not answer,
//! and the developer KinD cluster that `scripts/substrate-kind.sh up` creates
//! (docs/develop/substrate-kind.md).
//!
//! Without that cluster — `DAD_SUBSTRATE_KIND_KUBECONFIG` unset, as in CI —
//! its test prints `SKIP:` and returns, so lane 1 stays green without KinD;
//! with `DOT_AGENT_DECK_REQUIRE_REAL_E2E` set, it fails instead.
//! No agent and no agent credential is involved.

dot_agent_deck_test_harness::link!();

#[path = "../src/substrate/cluster_deck_files.rs"]
mod cluster_deck_files;
#[path = "support/substrate_kind.rs"]
#[allow(dead_code)]
mod substrate_kind;
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::path::{Path, PathBuf};

use spec::spec;
use substrate_kind::kind_cluster;

/// A KinD test that cannot run here prints `SKIP:` and returns; under
/// `DOT_AGENT_DECK_REQUIRE_REAL_E2E` it fails as unverified instead, so a run
/// meant to exercise the cluster cannot pass without one.
fn skip_kind(why: &str) {
    assert!(!common::require_real_e2e(), "UNVERIFIED: {why}");
    eprintln!("SKIP: [e2e] {why}");
}

/// An install file whose addresses nothing listens on.
fn nothing_listens() -> String {
    format!(
        "control_api = \"127.0.0.1:9\"\nrouter = \"127.0.0.1:9\"\natespace = \"deck-1\"\nkubernetes_api = \"https://127.0.0.1:9\"\n{}",
        cluster_deck_files::INSTALL_TAIL
    )
}

/// Scenario: Start the daemon of a deck whose cluster does not answer and set an image pinned by digest through the CLI, then read it back with its source and settings file. Refuse an invalid memory size without changing the file, clear the image, and test the connection to see the missing image, the control API and the router that do not answer with a remedy each, the skipped atespace check and router-scope information.
#[spec("substrate/cli/001")]
#[test]
fn cli_001_substrate_settings_round_trip_without_a_cluster() {
    let mounts = common::harness_tempdir().expect("the deck's mounts");
    cluster_deck_files::write(mounts.path(), &nothing_listens());
    let daemon = common::spawn_cluster_daemon_serve(&[(
        dot_agent_deck::substrate::cluster_deck::CLUSTER_DIR_ENV,
        mounts.path().to_str().expect("a UTF-8 temp path"),
    )]);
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

    let cleared = cli(&["substrate", "set", "image", ""]);
    assert!(cleared.status.success(), "{}", text(&cleared));
    let tested = cli(&["substrate", "test", "--json"]);
    assert_eq!(tested.status.code(), Some(1), "{}", text(&tested));
    let report: serde_json::Value = serde_json::from_slice(&tested.stdout).expect("test JSON");
    assert_eq!(report["ok"], false, "{report:#}");
    let pieces = report["pieces"].as_array().unwrap();
    let piece = |id: &str| pieces.iter().find(|piece| piece["id"] == id).unwrap();
    assert_eq!(piece("settings")["state"], "pass", "{report:#}");
    for id in ["control_api", "router"] {
        assert_eq!(piece(id)["state"], "fail", "{report:#}");
        let message = piece(id)["message"].as_str().unwrap();
        assert!(message.contains("127.0.0.1:9"), "{report:#}");
        assert!(piece(id)["remedy"].is_string(), "{report:#}");
    }
    assert_eq!(piece("atespace")["state"], "skipped", "{report:#}");
    assert_eq!(piece("router_identity")["state"], "pass", "{report:#}");
    assert_eq!(piece("router_scope")["state"], "info", "{report:#}");
    let human = cli(&["substrate", "test"]);
    let output = String::from_utf8_lossy(&human.stdout);
    assert_eq!(human.status.code(), Some(1));
    for expected in [
        "[ok  ] Settings: Every setting is valid.",
        "[FAIL] Control API: The control API at 127.0.0.1:9 did not answer",
        "[skip] Atespace:",
        "[ok  ] Router identity:",
        "[FAIL] Router:",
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

/// Scenario: Start the daemon of a deck installed with 2 CPU and 4Gi on an empty settings file and show its settings through the CLI: the size reads 2 and 4Gi, set, and the deck's settings file holds them. Clearing the CPU is refused with a reason, and the file is unchanged.
#[spec("substrate/cli/003")]
#[test]
fn cli_003_the_first_start_saves_the_installations_size() {
    let mounts = common::harness_tempdir().expect("the deck's mounts");
    cluster_deck_files::write(mounts.path(), &nothing_listens());
    let daemon = common::spawn_cluster_daemon_serve(&[(
        dot_agent_deck::substrate::cluster_deck::CLUSTER_DIR_ENV,
        mounts.path().to_str().expect("a UTF-8 temp path"),
    )]);
    let cli = |args: &[&str]| daemon.run_deck_cli(&daemon.home, args);
    let output = cli(&["substrate", "show", "--json"]);
    assert!(output.status.success(), "{}", text(&output));
    let shown: serde_json::Value = serde_json::from_slice(&output.stdout).expect("show JSON");
    let entry = |key: &str| {
        shown["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == key)
            .unwrap()
            .clone()
    };
    for (key, value) in [("size.cpu", "2"), ("size.memory", "4Gi")] {
        assert_eq!(entry(key)["value"], value, "{shown:#}");
        assert_eq!(entry(key)["source"], "set", "{shown:#}");
    }
    let file = Path::new(shown["file"].as_str().expect("daemon settings path"));
    let before = std::fs::read_to_string(file).expect("the first start wrote the file");
    let saved = dot_agent_deck::substrate::settings::parse(&before).unwrap();
    assert_eq!(saved.size.cpu.as_deref(), Some("2"));
    assert_eq!(saved.size.memory.as_deref(), Some("4Gi"));

    let refused = cli(&["substrate", "set", "size.cpu", ""]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("new value"),
        "{}",
        text(&refused)
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), before);
}

fn text(out: &std::process::Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Scenario: start the daemon of a deck installed in the KinD cluster with the
/// files its pod would mount; `substrate show` gives where Substrate is and the
/// atespace as installed, and setting one of them is refused. With an image
/// set, `substrate test --json` passes every piece, reports the router's reach,
/// the credentials (none named) and the snapshot note as information, writes no
/// key material to the report or the settings file, and the same router probe
/// without a client certificate is refused. It prints SKIP without the cluster.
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
    let daemon = common::spawn_cluster_daemon_serve(&[cluster.deck_env()]);
    let cwd = daemon.home.clone();
    let cli = |args: &[&str]| daemon.run_deck_cli(&cwd, args);

    let shown = cli(&["substrate", "show", "--json"]);
    assert!(shown.status.success(), "show: {}", text(&shown));
    let view: serde_json::Value =
        serde_json::from_slice(&shown.stdout).expect("show --json is JSON");
    let file = PathBuf::from(view["file"].as_str().expect("the settings file is named"));
    for (key, installed) in [
        ("control_api", &cluster.control_api),
        ("router", &cluster.router),
        ("atespace", &cluster.atespace),
    ] {
        let entry = view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["key"] == key)
            .unwrap();
        assert_eq!(entry["source"], "installed", "{view:#}");
        assert_eq!(entry["value"], installed.as_str());
        let refused = cli(&["substrate", "set", key, installed]);
        assert_eq!(refused.status.code(), Some(1), "{key}: {}", text(&refused));
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains(dot_agent_deck::substrate::cluster_deck::FIXED_AT_INSTALL),
            "{}",
            text(&refused)
        );
    }

    let refused = cli(&["substrate", "set", "colour", "blue"]);
    assert_eq!(
        refused.status.code(),
        Some(1),
        "unknown key: {}",
        text(&refused)
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unknown Substrate setting"));

    // Pinned by digest, as the setting requires; the check pulls nothing.
    let image = "localhost:5001/dot-agent-deck-agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";
    let set = cli(&["substrate", "set", "image", image]);
    assert!(set.status.success(), "set image: {}", text(&set));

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
            "control_api",
            "atespace",
            "credentials",
            "certificate_requests",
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
    assert!(stored.contains(image), "{stored}");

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
    use dot_agent_deck::substrate::{cluster_deck::ClusterDeck, router};
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let anonymous = runtime.block_on(async {
        let ca = ClusterDeck::load(cluster.deck_dir())
            .and_then(|deck| deck.substrate_ca())
            .expect("the serving CA");
        let config =
            router::tls_config(&ca, None).expect("a TLS config without a client certificate");
        router::probe(
            &cluster.router,
            &router::router_server_name(),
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

/// Scenario: Serve the attach protocol of a cluster deck and ask for settings, a connection check and a repository start as a process the daemon cannot place, as with an agent hiding its pane. These requests are refused even when the start claims approval; no actor is requested and the saved settings stay unchanged, while a person's connection check reaches the API.
#[spec("substrate/check/004")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_004_an_agent_s_pane_cannot_test_or_change_the_connection() {
    use dot_agent_deck::agent_pty::AgentPtyRegistry;
    use dot_agent_deck::daemon_protocol::{
        APPROVAL_IS_A_PERSONS, CLIENT_ONLY_REFUSED_FROM_AGENT, KIND_REQ, KIND_RESP, read_frame,
        serve_attach, write_frame,
    };
    use dot_agent_deck::platform::ipc::{IpcListener, IpcStream};
    use dot_agent_deck::request_origin::{Lookups, test_lookups};
    use dot_agent_deck::substrate::cluster_deck::{ClusterDeck, DeckKind};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    // Stands in for Substrate and counts who dials it, hanging up on each.
    let substrate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = substrate.local_addr().unwrap();
    let dialled = Arc::new(AtomicUsize::new(0));
    let counted = dialled.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = substrate.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let mounts = dir.path().join("mounts");
    cluster_deck_files::write(
        &mounts,
        &format!(
            "control_api = \"{address}\"\nrouter = \"{address}\"\natespace = \"deck-1\"\nkubernetes_api = \"https://{address}\"\n{}",
            cluster_deck_files::INSTALL_TAIL
        ),
    );
    let deck = Arc::new(ClusterDeck::load(&mounts).unwrap());
    let settings = dir.path().join("substrate.toml");
    let stored = "sleep_after = \"5m\"\n";
    std::fs::write(&settings, stored).unwrap();
    // SAFETY: nextest runs each test in its own process, and this is set
    // before the server or any thread that reads it starts.
    unsafe {
        std::env::set_var("DOT_AGENT_DECK_CONFIG", dir.path().join("config.toml"));
    }

    for person in [false, true] {
        let endpoint = dir.path().join(format!("attach-{person}.sock"));
        let listener = IpcListener::bind(&endpoint).unwrap();
        let registry = Arc::new(AgentPtyRegistry::for_deck(DeckKind::Cluster(deck.clone())));
        let lookups = if person {
            Lookups {
                session_of: |_| Some(1),
                parent_of: |_| Some(1),
                ended: |_| false,
            }
        } else {
            // A sender whose ancestry cannot be read, as an agent's pane
            // that hid itself would be: PRD #1886 classes it `Unverified`,
            // which its gate refuses like an agent's pane.
            Lookups {
                session_of: |_| None,
                parent_of: |_| None,
                ended: |_| false,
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
            let control = pieces.iter().find(|p| p["id"] == "control_api").unwrap();
            assert_eq!(control["state"], "fail", "{tested}");
            assert!(dialled.load(Ordering::SeqCst) > 0, "{tested}");
        } else {
            let start = ask(
                &endpoint,
                json!({
                    "op":"start-agent", "command":"pi", "agent_type":"pi",
                    "repository":{"url":"https://github.com/acme/widgets","branch":"main"},
                    "size":{"cpu":"1","memory":"2Gi"},
                    // Caller-supplied approval cannot turn an agent into a person.
                    "approved":true,
                }),
            )
            .await;
            assert_eq!(
                start["ok"], false,
                "an agent cannot approve a repository start: {start}"
            );
            assert_eq!(start["error"], CLIENT_ONLY_REFUSED_FROM_AGENT, "{start}");
            assert!(
                registry.is_empty(),
                "a refused repository start creates no agent"
            );
            for (body, why) in [
                (
                    json!({"op":"prepare-repository-orchestration",
                        "repository":{"url":"https://github.com/acme/widgets"},
                        "command":"pi","agent_type":"pi",
                        "commit":"a".repeat(40),"digest":"d","approve":0}),
                    APPROVAL_IS_A_PERSONS,
                ),
                (
                    json!({"op":"revoke-repository-trust",
                        "url":"https://github.com/acme/widgets"}),
                    CLIENT_ONLY_REFUSED_FROM_AGENT,
                ),
            ] {
                let refused = ask(&endpoint, body).await;
                assert_eq!(refused["ok"], false, "{refused}");
                assert_eq!(refused["error"], why, "{refused}");
            }
            assert_eq!(tested["ok"], false, "{tested}");
            assert_eq!(tested["error"], CLIENT_ONLY_REFUSED_FROM_AGENT);
            assert!(tested.get("substrate_test").is_none(), "{tested}");
            let set = ask(
                &endpoint,
                // A value the handler would store, so the unchanged file
                // below proves the gate held rather than the value's
                // validation.
                json!({"op": "set-substrate-setting", "key": "sleep_after", "value": "off"}),
            )
            .await;
            assert_eq!(set["ok"], false, "{set}");
            assert_eq!(set["error"], CLIENT_ONLY_REFUSED_FROM_AGENT, "{set}");
            let read = ask(&endpoint, json!({"op": "get-substrate-settings"})).await;
            assert_eq!(read["ok"], false, "{read}");
            assert_eq!(read["error"], CLIENT_ONLY_REFUSED_FROM_AGENT, "{read}");
            assert!(read.get("substrate_settings").is_none(), "{read}");
            assert_eq!(
                dialled.load(Ordering::SeqCst),
                0,
                "an agent's request reached Substrate"
            );
            assert_eq!(std::fs::read_to_string(&settings).unwrap(), stored);
        }
        server.abort();
        let _ = server.await;
        drop(guard);
    }
}

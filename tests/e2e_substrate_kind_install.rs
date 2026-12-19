#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662 M9b: a deck installed into the developer KinD cluster
//! (`scripts/substrate-kind.sh up`) the way a person installs one, then
//! opened from this computer through `kubectl port-forward`, by the TUI in a
//! PTY and by the desktop app's connection path
//! (`remote_tunnel::EndpointConnection::open_cluster`).
//!
//! The agents are stand-ins (shell scripts) in the deck's own agent image,
//! cloning the stub git server's repository with the dummy git Secret: no
//! agent credential is used. Without the cluster or its fixtures the tests
//! print `SKIP:` and return; with `DOT_AGENT_DECK_REQUIRE_REAL_E2E` set they
//! fail instead.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_kind.rs"]
#[allow(dead_code)]
mod substrate_kind;

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

#[path = "support/cluster_install.rs"]
mod cluster_install;

use std::path::Path;
use std::time::Duration;

use cluster_install::*;
use dot_agent_deck::daemon_client::DaemonClient;
use dot_agent_deck::remote_tunnel::EndpointConnection;
use spec::spec;

/// How long a screen may take to show what a step changed, through the
/// port-forward.
const SHOWN: Duration = Duration::from_secs(60);

/// How long the deck's pod may take to come back and take its agents again.
const BACK: Duration = Duration::from_secs(240);

/// A stand-in agent that prints `ready` and answers each line it reads.
fn answering(ready: &str) -> String {
    format!(
        "stty -echo; printf 'CLONED:'; cat pushed.txt; printf '\\n{ready}\\n'; while IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done"
    )
}

/// Open the deck as the desktop app does, from this client's registry entry.
fn desktop_connection(rt: &tokio::runtime::Runtime, install: &Install) -> EndpointConnection {
    let entry = install.entry();
    rt.block_on(EndpointConnection::open_cluster(&entry))
        .unwrap_or_else(|e| panic!("the desktop's path opens the deck: {e}"))
}

/// The Substrate setting every test's agents need: the dummy git Secret.
fn set_git_secret(address: &Path, install: &Install) {
    let reply = repository::request(
        address,
        serde_json::json!({"op":"set-substrate-setting","key":"git_token_secret","value":install.secret}),
    );
    assert_eq!(reply["ok"], true, "set git_token_secret: {reply}");
}

/// Register the deck as a person does, and check what was recorded.
fn register(install: &Install) {
    let added = install.remote_add();
    assert!(
        added.status.success(),
        "remote add --kubernetes: {}\n{}",
        text(&added),
        install.deck_log()
    );
    let entry = install.entry();
    assert_eq!(entry.id, install.id, "remote add finds the deck's id");
    assert_eq!(entry.namespace, install.namespace);
}

/// Type a stand-in's start into the TUI's New agent form, past the
/// approval's words.
fn start_in_tui(tui: &Terminal, name: &str, script: &str) {
    tui.send("\x0e");
    tui.wait("Repository:", SHOWN);
    // Field order: Repository, Branch, Subdirectory, CPU, Memory, Name, Command.
    tui.send(&format!("{REPOSITORY}\tmain\t\t\t\t{name}\t"));
    tui.send(&format!("env sh -c {}", shlex::try_quote(script).unwrap()));
    tui.wait_unwrapped("hooks included", SHOWN);
    tui.send("\r");
}

/// Scenario: From an empty namespace on the KinD cluster, run `cluster-deck prepare`, the `helm` command it prints and, as the Substrate owner, every command `cluster-deck owner-commands` prints (step 4's `kubectl edit` through a scripted editor). Register the deck with `remote add --kubernetes`, open it with `connect` in a terminal and start an agent from the stub git server's repository through the New agent form, past the approval's words: its pane shows the cloned file. Then open the deck through the desktop app's connection path and start a second agent there, whose output shows the cloned file too.
#[spec("substrate/kind/031")]
#[test]
fn kind_031_a_first_install_opens_in_both_clients_and_starts_agents() {
    let Some(install) = Install::first("kind031", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let desktop = desktop_connection(&rt, &install);
    let address = desktop.connect_address().to_path_buf();
    set_git_secret(&address, &install);

    let tui = Terminal::new(
        &["connect", &install.name],
        &install.env(),
        install.home.path(),
    );
    tui.wait("No active agents", SHOWN);
    start_in_tui(&tui, "kind031-tui", &answering("KIND031-TUI-READY"));
    tui.wait("KIND031-TUI-READY", FIRST_START);
    tui.wait("CLONED:pushed", SHOWN);
    tui.send("typed-in-the-tui\r");
    tui.wait("ANSWER:typed-in-the-tui", SHOWN);

    let reply = repository::request(
        &address,
        start_body(&answering("KIND031-DESKTOP-READY"), "kind031-desktop"),
    );
    assert_eq!(reply["ok"], true, "the desktop's start: {reply}");
    let id = reply["id"].as_str().unwrap().to_string();
    let client = DaemonClient::new(address.clone());
    let mut pane = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "KIND031-DESKTOP-READY",
        FIRST_START,
    ));
    assert!(seen.contains("CLONED:pushed"), "{seen}");
    rt.block_on(pane.write_input(b"typed-on-the-desktop\r"))
        .unwrap();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "ANSWER:typed-on-the-desktop",
        SHOWN,
    ));

    let records = common::agent_records_on(&address);
    assert_eq!(records.len(), 2, "both clients' agents run on the deck");
    for record in records {
        rt.block_on(client.stop_agent(&record.id)).unwrap();
    }
}

/// Scenario: Install a deck on KinD, open it with `connect` in a terminal and start an answering agent from the stub repository. Kill the terminal's `kubectl port-forward`: the TUI says the port-forward ended and that DOT Deck is starting it again, and a line typed afterwards is answered. Delete the deck's pod mid-work: a new pod starts, the pane says DOT Deck restarted, a line typed then is answered, and the deck lists the same agent under the same id.
#[spec("substrate/kind/033")]
#[test]
fn kind_033_a_dropped_forward_and_a_deleted_pod_keep_the_agent() {
    let Some(install) = Install::first("kind033", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let desktop = desktop_connection(&rt, &install);
    let address = desktop.connect_address().to_path_buf();
    set_git_secret(&address, &install);

    let tui = Terminal::new(
        &["connect", &install.name],
        &install.env(),
        install.home.path(),
    );
    tui.wait("No active agents", SHOWN);
    start_in_tui(&tui, "kind033", &answering("KIND033-READY"));
    tui.wait("KIND033-READY", FIRST_START);
    tui.send("before\r");
    tui.wait("ANSWER:before", SHOWN);
    let records = common::agent_records_on(&address);
    assert_eq!(records.len(), 1);
    let agent = records[0].id.clone();

    // The forward drops; the client starts it again and says so.
    let forwards = tui.port_forwards();
    assert_eq!(forwards.len(), 1, "the TUI runs one port-forward");
    // SAFETY: a kubectl this test's own TUI started.
    unsafe {
        libc::kill(forwards[0], libc::SIGKILL);
    }
    tui.wait_unwrapped("through kubectl port-forward ended", SHOWN);
    assert!(
        common::wait_until(SHOWN, || {
            let now = tui.port_forwards();
            now.len() == 1 && now[0] != forwards[0]
        }),
        "the TUI starts the port-forward again"
    );
    assert!(
        common::wait_until(SHOWN, || {
            tui.send("after-drop\r");
            common::wait_until(Duration::from_secs(5), || {
                tui.screen().contains("ANSWER:after-drop")
            })
        }),
        "a line typed after the forward came back is answered; screen:\n{}",
        tui.screen()
    );

    // The pod is deleted mid-work.
    let old = install.pod_uid();
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "delete",
        "pod",
        &install.pod(),
        "--wait=false",
    ]);
    assert!(
        common::wait_until(BACK, || {
            install
                .kubectl(&[
                    "-n",
                    &install.namespace,
                    "get",
                    "pod",
                    &install.pod(),
                    "-o",
                    "jsonpath={.metadata.uid}",
                ])
                .stdout
                .ne(old.as_bytes())
        }),
        "a new pod replaces the deleted one"
    );
    install.wait_rollout();
    tui.wait(repository::RESTART_NOTICE, BACK);
    assert!(
        common::wait_until(SHOWN, || {
            tui.send("after-restart\r");
            common::wait_until(Duration::from_secs(5), || {
                tui.screen().contains("ANSWER:after-restart")
            })
        }),
        "a line typed after the restart is answered; screen:\n{}",
        tui.screen()
    );
    assert!(
        common::wait_until(SHOWN, || {
            let now = common::agent_records_on(&address);
            now.len() == 1 && now[0].id == agent
        }),
        "the new pod lists the same agent under the same id"
    );
    let client = DaemonClient::new(address);
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// The alpine image the capture sidecar is built from, pinned.
const CAPTURE_BASE: &str =
    "alpine@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf";

/// Build and push the capture sidecar's image (alpine with tcpdump) to the
/// cluster's local registry; its digest reference.
fn capture_image() -> String {
    let tag = "localhost:5001/dad-loopback-capture:dev";
    let mut build = std::process::Command::new("docker")
        .args(["build", "-t", tag, "-"])
        .env("DOCKER_BUILDKIT", "1")
        .env("BUILDX_BUILDER", "default")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    build
        .stdin
        .take()
        .unwrap()
        .write_all(format!("FROM {CAPTURE_BASE}\nRUN apk add --no-cache tcpdump\n").as_bytes())
        .unwrap();
    let out = build.wait_with_output().unwrap();
    assert!(out.status.success(), "docker build: {}", text(&out));
    let out = std::process::Command::new("docker")
        .args(["push", "--quiet", tag])
        .output()
        .unwrap();
    assert!(out.status.success(), "docker push: {}", text(&out));
    let out = std::process::Command::new("docker")
        .args([
            "inspect",
            "-f",
            "{{range .RepoDigests}}{{println .}}{{end}}",
            tag,
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.starts_with("localhost:5001/dad-loopback-capture@sha256:"))
        .expect("the pushed capture image's digest")
        .to_string()
}

/// The DER bytes of the PEM private key at `key` of Secret `name`.
fn secret_key_der(install: &Install, name: &str, key: &str) -> Vec<u8> {
    use base64::Engine as _;
    let encoded = install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "get",
        "secret",
        name,
        "-o",
        &format!("jsonpath={{.data.{}}}", key.replace('.', "\\.")),
    ]);
    let engine = base64::engine::general_purpose::STANDARD;
    let pem = engine.decode(encoded.trim()).expect("the Secret's value");
    let pem = String::from_utf8(pem).expect("a PEM key");
    let body: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .concat();
    let der = engine.decode(body).expect("the PEM's body");
    assert!(der.len() > 32, "a key of some length");
    der
}

/// Whether `haystack` holds `needle`.
fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Scenario: Install a deck on KinD with a sidecar in its pod that captures every packet on the pod's loopback interface. Open it through the desktop app's connection path, start an answering agent and type a unique line, which the agent answers. The capture holds TLS records on the link's port, and neither the typed line, nor any protocol frame's text, nor the deck's or the client's private key.
#[spec("substrate/kind/042")]
#[test]
fn kind_042_a_loopback_capture_in_the_deck_pod_sees_only_ciphertext() {
    if substrate_kind::kind_cluster().is_none() {
        return skip("no KinD Substrate cluster is configured (DAD_SUBSTRATE_KIND_KUBECONFIG)");
    }
    let image = capture_image();
    let sidecar = serde_json::json!({
        "containers": [{
            "name": "capture",
            "image": image,
            "command": ["tcpdump", "-i", "lo", "-U", "-s", "0", "-Z", "root", "-w", "/capture/lo.pcap"],
            "securityContext": {"runAsUser": 0, "runAsNonRoot": false,
                "capabilities": {"add": ["NET_RAW", "NET_ADMIN"]}},
            "volumeMounts": [{"name": "capture", "mountPath": "/capture"}],
        }],
        "volumes": [{"name": "capture", "emptyDir": {}}],
    });
    let Some(install) = Install::first("kind042", Some(sidecar)) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let desktop = desktop_connection(&rt, &install);
    let address = desktop.connect_address().to_path_buf();
    set_git_secret(&address, &install);

    let reply = repository::request(&address, start_body(&answering("KIND042-READY"), "kind042"));
    assert_eq!(reply["ok"], true, "start: {reply}");
    let id = reply["id"].as_str().unwrap().to_string();
    let client = DaemonClient::new(address.clone());
    let mut pane = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "KIND042-READY",
        FIRST_START,
    ));
    let marker = format!("kind042-plaintext-{}", std::process::id());
    rt.block_on(pane.write_input(format!("{marker}\r").as_bytes()))
        .unwrap();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        &format!("ANSWER:{marker}"),
        SHOWN,
    ));
    // tcpdump writes each packet as it comes (-U), so the packets that
    // carried the answer are in the file once it has any traffic.
    let read_capture = || {
        install
            .kubectl(&[
                "-n",
                &install.namespace,
                "exec",
                &install.pod(),
                "-c",
                "capture",
                "--",
                "cat",
                "/capture/lo.pcap",
            ])
            .stdout
    };
    assert!(
        common::wait_until(SHOWN, || read_capture().len() > 4096),
        "the sidecar captures the link's traffic"
    );
    let capture = read_capture();
    assert!(
        capture.len() > 4096,
        "the sidecar captured the link's traffic"
    );
    let port = dot_agent_deck::cluster_link::LINK_PORT.to_be_bytes();
    assert!(
        holds(&capture, &port),
        "the capture holds packets on the link's port"
    );
    assert!(
        holds(&capture, &[0x17, 0x03, 0x03]),
        "the capture holds TLS application data records"
    );
    assert!(!holds(&capture, marker.as_bytes()), "no typed line");
    assert!(!holds(&capture, b"ANSWER:"), "no line the agent wrote");
    for frame in [
        &b"\"op\""[..],
        b"start-agent",
        b"KIND042-READY",
        b"agent_records",
    ] {
        assert!(
            !holds(&capture, frame),
            "no protocol frame text ({})",
            String::from_utf8_lossy(frame)
        );
    }
    assert!(!holds(&capture, b"PRIVATE KEY"), "no PEM key");
    let server = secret_key_der(
        &install,
        &dot_agent_deck::cluster_link::server_secret_name(&install.id),
        dot_agent_deck::cluster_link::SERVER_KEY_FILE,
    );
    let client_key = secret_key_der(
        &install,
        &dot_agent_deck::cluster_link::client_secret_name(&install.id),
        dot_agent_deck::cluster_link::CLIENT_KEY_KEY,
    );
    // The key's tail: the private scalar sits within it, and a run this long
    // does not occur by chance.
    for (which, der) in [("deck", &server), ("client", &client_key)] {
        let tail = &der[der.len() - 32..];
        assert!(!holds(&capture, tail), "no part of the {which}'s key");
    }
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// The connection check's `certificate_requests` line.
fn certificate_line(address: &Path) -> serde_json::Value {
    let reply = repository::request(
        address,
        serde_json::json!({"op":"test-substrate-connection"}),
    );
    assert_eq!(reply["ok"], true, "the connection check: {reply}");
    let report = &reply["substrate_test"];
    let pieces = report["pieces"]
        .as_array()
        .or_else(|| report.as_array())
        .unwrap_or_else(|| panic!("the report lists its pieces: {report}"));
    pieces
        .iter()
        .find(|p| p["id"] == "certificate_requests")
        .unwrap_or_else(|| panic!("the report has the certificate line: {report}"))
        .clone()
}

/// Scenario: Install a deck on KinD. Its connection check passes the certificate line. Then a Role in ate-system and a Role in the deck's own namespace each let the deck's account create PodCertificateRequests: the next check warns, naming both places, and the deck's Substrate settings list the same warning. An agent started afterwards still starts and answers.
#[spec("substrate/kind/050")]
#[test]
fn kind_050_certificate_grants_warn_by_name_and_agents_still_start() {
    let Some(install) = Install::first("kind050", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let desktop = desktop_connection(&rt, &install);
    let address = desktop.connect_address().to_path_buf();
    set_git_secret(&address, &install);

    let before = certificate_line(&address);
    assert_eq!(before["state"], "pass", "no grant yet: {before}");

    let account = format!("{}:{}", install.namespace, install.workload());
    let grant = format!("{}-cert-grant", install.atespace());
    for namespace in ["ate-system", install.namespace.as_str()] {
        install.kubectl_ok(&[
            "-n",
            namespace,
            "create",
            "role",
            &grant,
            "--verb",
            "create",
            "--resource",
            "podcertificaterequests.certificates.k8s.io",
        ]);
        install.kubectl_ok(&[
            "-n",
            namespace,
            "create",
            "rolebinding",
            &grant,
            "--role",
            &grant,
            "--serviceaccount",
            &account,
        ]);
    }
    let after = std::cell::RefCell::new(serde_json::Value::Null);
    assert!(
        common::wait_until(SHOWN, || {
            *after.borrow_mut() = certificate_line(&address);
            after.borrow()["state"] == "warn"
        }),
        "the check warns once both grants exist: {}",
        after.borrow()
    );
    let after = after.into_inner();
    let message = after["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("in this deck's namespace {}", install.namespace)),
        "the warning names the deck's namespace: {message}"
    );
    assert!(
        message.contains("in ate-system"),
        "the warning names ate-system: {message}"
    );
    let settings =
        repository::request(&address, serde_json::json!({"op":"get-substrate-settings"}));
    let problems = settings["substrate_settings"]["problems"].to_string();
    assert!(
        problems.contains("in ate-system") && problems.contains(&install.namespace),
        "the settings list the warning: {problems}"
    );

    let reply = repository::request(&address, start_body(&answering("KIND050-READY"), "kind050"));
    assert_eq!(reply["ok"], true, "an agent still starts: {reply}");
    let id = reply["id"].as_str().unwrap().to_string();
    let client = DaemonClient::new(address.clone());
    let mut pane = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "KIND050-READY",
        FIRST_START,
    ));
    rt.block_on(client.stop_agent(&id)).unwrap();
}

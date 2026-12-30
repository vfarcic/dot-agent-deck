#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662 M9b: a deck installed into the developer KinD cluster
//! (`scripts/substrate-kind.sh up`) the way a person installs one, then
//! opened from this computer through `kubectl port-forward`: by the TUI in a
//! PTY, and by the client library's cluster connection
//! (`remote_tunnel::EndpointConnection::open_cluster`) for the requests a
//! test makes itself. The desktop app's backend opening one is the desktop
//! crate's `substrate/kind/032`.
//!
//! The agents are stand-ins (shell scripts) in the deck's own agent image,
//! cloning the stub git server's repository with the dummy git Secret: no
//! agent credential is used. Without the cluster or its fixtures the tests
//! print `SKIP:` and return; with `DOT_AGENT_DECK_REQUIRE_REAL_E2E` set they
//! fail instead. `substrate/kind/034` and `substrate/kind/043` need no
//! cluster: they check the install's cleanup script and the capture reader.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_kind.rs"]
#[allow(dead_code)]
mod substrate_kind;

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

#[path = "support/cluster_install.rs"]
mod cluster_install;

#[path = "support/cluster_terminal.rs"]
mod cluster_terminal;

#[path = "support/loopback_capture.rs"]
mod loopback_capture;

use std::path::Path;
use std::time::Duration;

use cluster_install::*;
use cluster_terminal::Terminal;
use dot_agent_deck::daemon_client::DaemonClient;
use dot_agent_deck::remote_tunnel::EndpointConnection;
use spec::spec;

/// How long a screen may take to show what a step changed, through the
/// port-forward.
const SHOWN: Duration = Duration::from_secs(60);

/// How long the deck's pod may take to come back and take its agents again.
const BACK: Duration = Duration::from_secs(240);

/// A stand-in agent that prints `ready` and answers each line it reads.
/// `ready` is printed in two halves joined by `printf`, so the command's own
/// text, which the New agent form shows, never holds it.
fn answering(ready: &str) -> String {
    let (first, second) = ready.split_at(ready.len() / 2);
    format!(
        "stty -echo; printf 'CLONED:'; cat pushed.txt; printf '\\n%s%s\\n' '{first}' '{second}'; while IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done"
    )
}

/// Open the deck through the client library's cluster connection, from this
/// client's registry entry, for requests the test makes itself.
fn link_connection(rt: &tokio::runtime::Runtime, install: &Install) -> EndpointConnection {
    let entry = install.entry();
    rt.block_on(EndpointConnection::open_cluster(&entry))
        .unwrap_or_else(|e| panic!("the cluster connection opens the deck: {e}"))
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
    // Field order: Repository, Branch, Subdirectory, Start, CPU, Memory, Image, Name, Command.
    tui.send(&format!("{REPOSITORY}\tmain\t\t\t\t\t\t{name}\t"));
    tui.send(&format!("env sh -c {}", shlex::try_quote(script).unwrap()));
    tui.send("\r");
    // The deck reads the repository in a sandbox of its own first.
    tui.wait("Commit:", FIRST_START);
    tui.read_to_the_end(SHOWN);
    tui.send("s");
}

/// Scenario: From an empty namespace on the KinD cluster, run `cluster-deck prepare`, the `helm` command it prints and, as the Substrate owner, every command `cluster-deck owner-commands` prints (step 4's `kubectl edit` through a scripted editor). Register the deck with `remote add --kubernetes`, open it with `connect` in a terminal and start an agent from the stub git server's repository through the New agent form and its review. Its pane shows the cloned file and answers a typed line.
#[spec("substrate/kind/031")]
#[test]
fn kind_031_a_first_install_opens_in_the_tui_and_starts_an_agent() {
    let Some(install) = Install::first("kind031", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();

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

    let records = common::agent_records_on(&address);
    assert_eq!(records.len(), 1, "the TUI's agent runs on the deck");
    let client = DaemonClient::new(address);
    for record in records {
        rt.block_on(client.stop_agent(&record.id)).unwrap();
    }
}

/// Scenario: On the KinD cluster, install one deck with the `helm` command `cluster-deck prepare` prints, and a second one in the same namespace by applying the chart's plain render with `kubectl`, as a GitOps tool does. `cluster-deck verify` passes both, every line of it, and then fails the second once a Service that selects its pod is created.
#[spec("substrate/kind/053")]
#[test]
fn kind_053_a_plain_render_passes_verify_as_a_helm_install_does() {
    let Some(install) = Install::first("kind053", None) else {
        return;
    };
    let plain = install.add_deck("plain", true);
    for (name, id) in [
        (install.name.as_str(), install.id.as_str()),
        ("plain", &plain),
    ] {
        let out = install.cli(&prepend("cluster-deck", "verify", &install.args_for(name)));
        let said = text(&out);
        assert_eq!(out.status.code(), Some(0), "{name}: {said}");
        let lines = String::from_utf8_lossy(&out.stdout);
        // The plain deck is installed with no credentials, which is a note.
        assert!(
            lines.lines().all(|l| l.starts_with("[ok  ] ")
                || l.starts_with("[note] Credentials: the deck was installed with no credentials")),
            "{said}"
        );
        assert!(said.contains(id), "{name}: {said}");
    }
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "create",
        "service",
        "clusterip",
        "exposes-it",
        "--tcp=7432",
    ]);
    // `app` is the selector `create service` gives it, which no deck's pod has.
    let selector = serde_json::json!({"spec": {"selector": {
        "app": null,
        "deck.devopstoolkit.ai/id": plain,
    }}});
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "patch",
        "service",
        "exposes-it",
        "--type",
        "merge",
        "--patch",
        &selector.to_string(),
    ]);
    let verify =
        |name: &str| install.cli(&prepend("cluster-deck", "verify", &install.args_for(name)));
    let out = verify("plain");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("selects the pod: exposes-it"),
        "{}",
        text(&out)
    );
    let out = verify(&install.name);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

/// Scenario: On the KinD cluster, install two decks in one namespace. `remote list --discover` lists both with their own ids; `cluster-deck check` says each name is taken, naming its id, and that a third is free beside them; `cluster-deck verify` passes each by its own id; and once both are registered here, `remote test` reaches each one.
#[spec("substrate/kind/046")]
#[test]
fn kind_046_two_decks_in_one_namespace_are_told_apart() {
    let Some(install) = Install::first("kind046", None) else {
        return;
    };
    let second = install.add_deck("second", false);
    assert_ne!(second, install.id);
    let decks = [
        (install.name.as_str(), install.id.as_str()),
        ("second", second.as_str()),
    ];
    let kubeconfig = install.cluster.kubeconfig.to_str().unwrap();
    let discover = [
        "remote",
        "list",
        "--discover",
        "--context",
        &install.cluster.context,
        "--kubeconfig",
        kubeconfig,
    ]
    .map(String::from);
    let found = text(&install.cli(&discover));
    for (name, id) in decks {
        assert!(
            found.contains(&format!(
                "  {name}  namespace {}, id {id}, running",
                install.namespace
            )),
            "{name}:\n{found}"
        );
    }

    let check = |name: &str| {
        let mut args = install.args_for(name);
        args.push("--allow-unknown-substrate-version".into());
        install.cli(&prepend("cluster-deck", "check", &args))
    };
    for (name, id) in decks {
        let out = check(name);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(
            text(&out).contains(&format!("already has a deck named {name} (id {id})")),
            "{}",
            text(&out)
        );
        let out = install.cli(&prepend("cluster-deck", "verify", &install.args_for(name)));
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        assert!(text(&out).contains(&format!("{name} (id {id})")));
    }
    let out = check("third");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("third is free"), "{}", text(&out));

    register(&install);
    let add = [
        "remote",
        "add",
        "second",
        "--kubernetes",
        "--context",
        &install.cluster.context,
        "--namespace",
        &install.namespace,
        "--kubeconfig",
        kubeconfig,
    ]
    .map(String::from);
    assert!(
        common::wait_until(Duration::from_secs(120), || install
            .cli(&add)
            .status
            .success()),
        "the second deck could not be added"
    );
    for (name, _) in decks {
        let out = install.cli(&["remote", "test", name].map(String::from));
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        assert!(text(&out).contains(&format!("{name} answered")));
    }
}

/// A stand-in agent for the restart contract, after `substrate/restart/003`'s:
/// it counts its own launches, records each typed line it applies in a
/// ledger, runs a deck command (`inbox fetch`) in the background on
/// `command`, counting each run, and prints all of it between `REPORT-BEGIN`
/// and `REPORT-END` on `report`. One line, since the New agent form's
/// Command field is one: each line below ends its statement.
fn restart_agent() -> String {
    r#"stty -echo;
printf '%s\n' "$$" >> "$HOME/kind033-launches";
receipts="$HOME/kind033-receipts";
result="$HOME/kind033-command-result";
printf 'CLONED:'; cat pushed.txt; printf '\n%s-%s\n' KIND033 READY;
while :; do
IFS= read -r line || continue;
case "$line" in
command) ( printf 'run\n' >> "$HOME/kind033-command-runs"; printf 'COMMAND-STARTED\n'; "$DOT_AGENT_DECK_EXE" inbox fetch > "$HOME/kind033-command-output" 2>&1; printf 'COMMAND-EXIT:%s\n' "$?" > "$result" ) & ;;
report) printf 'REPORT-BEGIN\n'; printf 'LAUNCHES:%s\n' "$(wc -l < "$HOME/kind033-launches" | tr -d ' ')"; printf 'RUNS:%s\n' "$(cat "$HOME/kind033-command-runs" 2>/dev/null | wc -l | tr -d ' ')"; test ! -f "$receipts" || cat "$receipts"; test ! -f "$result" || { printf 'COMMAND-OUTPUT-BEGIN\n'; cat "$HOME/kind033-command-output" "$result"; }; printf 'REPORT-END\n' ;;
*) printf 'APPLIED:%s\n' "$line" >> "$receipts"; printf 'APPLIED:%s\n' "$line" ;;
esac;
done"#
        .lines()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The deck's actors in its atespace, each as its name, uid and creation
/// time, from `kubectl ate`.
fn actor_identities(install: &Install) -> Vec<String> {
    let out = install.ate(&["get", "actors", "-a", &install.atespace(), "-o", "json"]);
    let listed: serde_json::Value = serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("kubectl ate lists the actors as JSON ({e}): {out}"));
    listed["actors"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|actor| {
            let meta = &actor["metadata"];
            format!(
                "{} {} {}",
                meta["name"], meta["uid"], meta["creationTimestamp"]
            )
        })
        .collect()
}

/// The `report` of [`restart_agent`] on `pane`.
fn restart_report(
    rt: &tokio::runtime::Runtime,
    pane: &mut dot_agent_deck::daemon_client::AttachConnection,
) -> String {
    rt.block_on(pane.write_input(b"report\n")).unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(pane, &mut seen, "REPORT-END", SHOWN));
    let seen = seen.replace("\r\n", "\n");
    let begin = seen.rfind("REPORT-BEGIN\n").expect("the report begins");
    seen[begin..].to_string()
}

/// Scenario: Install a deck on KinD, open it with `connect` in a terminal and start a counting stand-in agent through the New agent form. Kill the terminal's `kubectl port-forward`: the TUI says so and starts it again. Then type a line and start a deck command in the agent, type another line and delete the deck's pod at once: a new pod takes the same agent under the same id in the same actor, the pane says DOT Deck restarted, the agent's own counts show it was never launched again, each line arrived at most once, and the command ran once and ended with a truthful outcome.
#[spec("substrate/kind/033")]
#[test]
fn kind_033_a_dropped_forward_and_a_deleted_pod_keep_the_agent() {
    let Some(install) = Install::first("kind033", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();

    let tui = Terminal::new(
        &["connect", &install.name],
        &install.env(),
        install.home.path(),
    );
    tui.wait("No active agents", SHOWN);
    start_in_tui(&tui, "kind033", &restart_agent());
    tui.wait("KIND033-READY", FIRST_START);
    let records = common::agent_records_on(&address);
    assert_eq!(records.len(), 1, "the deck lists the agent: {records:?}");
    let agent = records[0].id.clone();
    let client = DaemonClient::new(address.clone());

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

    // A line typed and a deck command started, then the pod deleted at once.
    let actors = actor_identities(&install);
    assert_eq!(actors.len(), 1, "the agent has one actor: {actors:?}");
    let old_pod = install.pod_uid();
    let mut old = rt.block_on(client.attach(&agent)).unwrap();
    let mut seen = String::new();
    rt.block_on(old.write_input(b"before-restart\ncommand\n"))
        .unwrap();
    rt.block_on(read_until(&mut old, &mut seen, "COMMAND-STARTED", SHOWN));
    // Sent once while the pod is going: it may be lost, never repeated.
    let _ = rt.block_on(old.write_input(b"crossing-restart\n"));
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "delete",
        "pod",
        &install.pod(),
        "--wait=false",
    ]);
    drop(old);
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
                .ne(old_pod.as_bytes())
        }),
        "a new pod replaces the deleted one"
    );
    install.wait_rollout();
    tui.wait(repository::RESTART_NOTICE, BACK);
    assert!(
        common::wait_until(SHOWN, || {
            let now = common::agent_records_on(&address);
            now.len() == 1 && now[0].id == agent
        }),
        "the new pod lists the same agent under the same id"
    );
    assert!(
        repository::reported_restart(&address, &agent).is_some(),
        "the deck reports the agent taken back"
    );
    assert_eq!(
        actor_identities(&install),
        actors,
        "the agent runs in the same actor"
    );

    let mut new = rt.block_on(client.attach(&agent)).unwrap();
    rt.block_on(new.write_input(b"after-restart\n")).unwrap();
    let mut after = String::new();
    rt.block_on(read_until(
        &mut new,
        &mut after,
        "APPLIED:after-restart",
        SHOWN,
    ));
    let new = std::cell::RefCell::new(new);
    let report = std::cell::RefCell::new(String::new());
    assert!(
        common::wait_until(SHOWN, || {
            *report.borrow_mut() = restart_report(&rt, &mut new.borrow_mut());
            report.borrow().contains("COMMAND-EXIT:")
        }),
        "the command ends: {}",
        report.borrow()
    );
    let report = report.into_inner();
    assert!(
        report.contains("LAUNCHES:1\n"),
        "the pod's restart did not launch the agent again:\n{report}"
    );
    assert!(
        report.contains("RUNS:1\n"),
        "the deck command ran once:\n{report}"
    );
    for (line, required) in [
        ("before-restart", true),
        ("crossing-restart", false),
        ("after-restart", true),
    ] {
        let count = report
            .lines()
            .filter(|l| l.trim_end() == format!("APPLIED:{line}"))
            .count();
        assert!(
            count <= 1 && (!required || count == 1),
            "each typed line arrives at most once ({line}: {count}):\n{report}"
        );
    }
    let command = report
        .split_once("COMMAND-OUTPUT-BEGIN\n")
        .expect("the report carries the command's output")
        .1;
    let (reply, code) = command
        .rsplit_once("COMMAND-EXIT:")
        .expect("the command's exit status");
    let code = code.lines().next().unwrap_or("").trim();
    let outcome = match code {
        "0" => "success",
        "1" if reply.contains("so no message was taken") => "known-not-sent",
        "1" if reply.contains("marked as a possible repeat") => "uncertain",
        other => panic!(
            "the interrupted command must end in success, known-not-sent or uncertain delivery, not exit {other}:\n{report}"
        ),
    };
    eprintln!("KIND033 COMMAND_OUTCOME {outcome}");
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// Scenario: Install a deck on KinD and open it with `connect` in a terminal. One agent dispatches work no person approved and then waits for the person; a second start asks for more memory than the cluster has. Delete the deck's pod: the new pod still lists the agent as waiting, the start that waits for approval and the start that failed with its reason, and the terminal shows all three. Close the failed one: another new pod no longer lists it.
#[spec("substrate/kind/040")]
#[test]
fn kind_040_what_needs_a_person_is_still_marked_after_the_pod_is_deleted() {
    use dot_agent_deck::agent_pty::LinkView;
    use dot_agent_deck::state::SessionStatus;
    let Some(install) = Install::first("kind040", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    let client = DaemonClient::new(address.clone());

    // One command for both: a repository keeps one approval for each kind of
    // agent. The second never runs it.
    let script = format!(
        "stty -echo; \"$DOT_AGENT_DECK_EXE\" dispatch gadget --repo {REPOSITORY} --single \
         --command claude --task KIND040; \"$DOT_AGENT_DECK_EXE\" agent-event --type waiting; \
         printf '%s-%s\\n' KIND040 WAITS; exec cat"
    );
    let asking = repository::approve_and_start(&address, start_body(&script, "kind040-asking"));
    assert_eq!(asking["ok"], true, "{asking}");
    let asking = asking["id"].as_str().unwrap().to_string();
    let mut pane = rt.block_on(client.attach(&asking)).unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "KIND040-WAITS",
        FIRST_START,
    ));
    drop(pane);
    let mut body = start_body(&script, "kind040-failed");
    body["size"]["memory"] = serde_json::json!("900Gi");
    let failed = repository::approve_and_start(&address, body);
    assert_eq!(failed["ok"], true, "{failed}");
    let failed = failed["id"].as_str().unwrap().to_string();

    let waits = || {
        common::agent_records_on(&address).iter().any(|record| {
            record.id == asking
                && record
                    .live
                    .as_ref()
                    .is_some_and(|live| live.status == SessionStatus::WaitingForInput)
        })
    };
    let why = || {
        common::agent_records_on(&address)
            .into_iter()
            .find(|record| record.id == failed)
            .and_then(|record| record.placement)
            .filter(|placement| placement.link == LinkView::StartFailed)
            .and_then(|placement| placement.start_error)
    };
    let approvals = || {
        let listed = rt.block_on(client.trust_requests());
        listed.ok().flatten().map_or(0, |list| list.requests.len())
    };
    assert!(
        common::wait_until(BACK, || waits() && why().is_some() && approvals() == 1),
        "before the restart: waits {}, failed {:?}, approvals {}",
        waits(),
        why(),
        approvals()
    );
    let reason = why();

    let replace_pod = || {
        let old = install.pod_uid();
        let pod = ["-n", &install.namespace, "delete", "pod", &install.pod()];
        install.kubectl_ok(&pod);
        install.wait_rollout();
        assert_ne!(install.pod_uid(), old, "a new pod replaces the deleted one");
    };
    let tui = Terminal::new(
        &["connect", &install.name],
        &install.env(),
        install.home.path(),
    );
    tui.wait("Did not start:", SHOWN);
    replace_pod();
    assert!(
        common::wait_until(BACK, || waits() && why() == reason && approvals() == 1),
        "after the restart: waits {}, failed {:?}, was {reason:?}, approvals {}",
        waits(),
        why(),
        approvals()
    );
    for shown in ["Did not start:", "Needs Input", "1 approval waiting"] {
        tui.wait(shown, BACK);
    }

    rt.block_on(client.stop_agent(&failed)).unwrap();
    replace_pod();
    assert!(
        common::wait_until(BACK, waits),
        "the agent is taken back again"
    );
    assert_eq!(why(), None, "a failed start that was closed stays closed");
    rt.block_on(client.stop_agent(&asking)).unwrap();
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

/// The capture sidecar's file, as it is now.
fn read_capture(install: &Install) -> Vec<u8> {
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
}

/// Open a connection from inside the pod to a closed loopback `port`, and
/// wait until the capture holds its SYN: everything tcpdump saw before it is
/// then in the file (`-U` writes each packet as it is processed). The SYN's
/// place in the capture.
fn fence(install: &Install, port: u16) -> usize {
    let _ = install.kubectl(&[
        "-n",
        &install.namespace,
        "exec",
        &install.pod(),
        "-c",
        "capture",
        "--",
        "sh",
        "-c",
        &format!("nc -w 1 127.0.0.1 {port} </dev/null"),
    ]);
    let found = std::cell::Cell::new(None);
    assert!(
        common::wait_until(SHOWN, || {
            found.set(
                loopback_capture::segments(&read_capture(install))
                    .iter()
                    .find(|s| s.syn && s.destination.1 == port)
                    .map(|s| s.index),
            );
            found.get().is_some()
        }),
        "the capture shows the fence connection to port {port}"
    );
    found.get().unwrap()
}

/// Scenario: Install a deck on KinD with a sidecar in its pod that captures every packet on the pod's loopback interface. Open the deck through the client library's cluster connection, start an answering agent, and between two fence connections that prove the capture covers it, type a unique line, which the agent answers. Every TCP stream on the loopback, reassembled, holds neither the typed line, nor any protocol frame's text, nor either private key or its scalar, and each link stream the capture saw from its start is TLS records throughout, carrying the exchange in both directions.
#[spec("substrate/kind/042")]
#[test]
fn kind_042_a_loopback_capture_in_the_deck_pod_sees_only_ciphertext() {
    use loopback_capture::{ec_private_scalar, holds, segments, streams, tls_records};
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
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();

    let reply =
        repository::approve_and_start(&address, start_body(&answering("KIND042-READY"), "kind042"));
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
    let opened = fence(&install, 39998);
    let marker = format!("kind042-plaintext-{}", std::process::id());
    rt.block_on(pane.write_input(format!("{marker}\r").as_bytes()))
        .unwrap();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        &format!("ANSWER:{marker}"),
        SHOWN,
    ));
    let closed = fence(&install, 39999);
    let capture = read_capture(&install);
    let all = streams(&segments(&capture));

    // The link's streams: TLS from their first byte, and carrying the marked
    // exchange both ways between the fences.
    let port = dot_agent_deck::cluster_link::LINK_PORT;
    let link_streams: Vec<_> = all
        .iter()
        .filter(|s| s.destination.1 == port || s.source.1 == port)
        .collect();
    let whole: Vec<_> = link_streams
        .iter()
        .filter(|s| s.from_start && s.gaps == 0)
        .collect();
    assert!(
        !whole.is_empty(),
        "the capture saw a link connection from its start ({} link streams)",
        link_streams.len()
    );
    for stream in &whole {
        let records = tls_records(&stream.bytes).unwrap_or_else(|why| {
            panic!(
                "the link stream to port {} is not TLS throughout: {why}",
                stream.destination.1
            )
        });
        assert!(records > 0, "the link stream carries application data");
    }
    let fenced = |inbound: bool| {
        whole.iter().any(|s| {
            (s.destination.1 == port) == inbound
                && s.carried.iter().any(|i| (opened..closed).contains(i))
        })
    };
    assert!(
        fenced(true) && fenced(false),
        "the link carried the typed line and its answer between the fences"
    );

    // Nothing on any loopback stream, nor anywhere in the file, in the clear.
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
    let mut needles: Vec<(String, Vec<u8>)> = vec![
        ("the typed line".into(), marker.clone().into_bytes()),
        ("a line the agent wrote".into(), b"ANSWER:".to_vec()),
        ("a PEM key".into(), b"PRIVATE KEY".to_vec()),
    ];
    for frame in ["\"op\"", "start-agent", "KIND042-READY", "agent_records"] {
        needles.push((format!("protocol frame text {frame}"), frame.into()));
    }
    for (which, der) in [("deck", &server), ("client", &client_key)] {
        let scalar = ec_private_scalar(der);
        assert_eq!(scalar.len(), 32, "a P-256 private scalar");
        needles.push((format!("the {which}'s private scalar"), scalar));
        needles.push((format!("the {which}'s whole key"), der.clone()));
    }
    for (what, needle) in &needles {
        assert!(!holds(&capture, needle), "the capture file holds {what}");
        for stream in &all {
            assert!(
                !holds(&stream.bytes, needle),
                "the loopback stream from port {} to port {} holds {what}",
                stream.source.1,
                stream.destination.1
            );
        }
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

/// Scenario: Install a deck on KinD, whose connection check passes the certificate line. Add a Role and RoleBinding in ate-system and in the deck's own namespace that let the deck's account create PodCertificateRequests: the check then warns naming both places, and the deck's Substrate settings list the warning. An agent started afterwards still starts and answers a typed line.
#[spec("substrate/kind/050")]
#[test]
fn kind_050_certificate_grants_warn_by_name_and_agents_still_start() {
    let Some(install) = Install::first("kind050", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();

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
    // Each grant reaches the deck's permission checks in its own time: wait
    // for the warning that names both.
    let deck_namespace = format!("in this deck's namespace {}", install.namespace);
    let after = std::cell::RefCell::new(serde_json::Value::Null);
    assert!(
        common::wait_until(SHOWN, || {
            *after.borrow_mut() = certificate_line(&address);
            let after = after.borrow();
            let message = after["message"].as_str().unwrap_or("");
            after["state"] == "warn"
                && message.contains(&deck_namespace)
                && message.contains("in ate-system")
        }),
        "the check warns naming both grants: {}",
        after.borrow()
    );
    let after = after.into_inner();
    let message = after["message"].as_str().unwrap();
    assert!(
        message.contains(&deck_namespace),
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

    let reply =
        repository::approve_and_start(&address, start_body(&answering("KIND050-READY"), "kind050"));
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
    rt.block_on(pane.write_input(b"after-the-warning\r"))
        .unwrap();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "ANSWER:after-the-warning",
        SHOWN,
    ));
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// Scenario: On the KinD cluster, install a deck with the values `cluster-deck prepare` wrote for a credential of each kind, two git hosts and a custom host with its own header and prefix among them, each a dummy value of its own, and allow one ordinary site. An OpenCode and a Claude Code stand-in each send the stub a request under every one of those hosts: each provider and git host receives the dummy value listed for it and no other, and the allowed site only what the agent itself sent. The deck is then upgraded with a shorter list that names another Anthropic Secret, and a site is allowed for the OpenCode agent, which never stopped: every host still receives what it did before, while an OpenCode agent started after the upgrade gets the new list alone.
#[spec("substrate/kind/045")]
#[test]
fn kind_045_each_host_receives_its_own_credential_and_an_allowed_site_none() {
    const GITLAB: &str = "RFVNTVktR0lUTEFCLUlOSkVDVEVE";
    const ROTATED: &str = "DUMMY-ANTHROPIC-AFTER-UPGRADE";
    const MODELS: &str = "DUMMY-MODELS-INJECTED";
    let Some(install) = Install::with_credentials("kind045", None, |install| {
        vec![
            format!("anthropic={}/anthropic", install.secret),
            format!("claude-subscription={}/claude-token", install.secret),
            format!("openai={}/openai", install.secret),
            format!("git:github.com={}", install.secret),
            format!("git:gitlab.example.com={}/own", install.namespace),
            format!(
                "custom:models.example.com={}/own/models,header=Api-Key,prefix=Key ,env=MODELS_KEY",
                install.namespace
            ),
        ]
    }) else {
        return;
    };
    // The second git host's value, and the one the upgrade names, in the
    // deck's own namespace.
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "create",
        "secret",
        "generic",
        "own",
        &format!("--from-literal=basic={GITLAB}"),
        &format!("--from-literal=anthropic={ROTATED}"),
        &format!("--from-literal=models={MODELS}"),
    ]);
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    for (key, value) in [
        ("network.defaults", "off"),
        ("network.allow", "docs.example.com"),
    ] {
        let reply = repository::request(
            &address,
            serde_json::json!({"op":"set-substrate-setting","key":key,"value":value}),
        );
        assert_eq!(reply["ok"], true, "set {key}: {reply}");
    }

    let client = DaemonClient::new(address.clone());
    const HOSTS: &str = "api-anthropic-com api-openai-com api-github-com github-com gitlab-example-com models-example-com docs-example-com";
    let own = |name: &str| format!("the-agents-own-{name}");
    // The agent sends every host a request for each line it reads, whose
    // path is that line.
    let start = |agent_type: &str, pane: &str| {
        let script = format!(
            "stty -echo; while read -r ask; do printf '%s-env-%s-%s\\n' \"$ask\" \"$(env | grep -c DUMM[Y])\" \"$MODELS_KEY\"; for h in {HOSTS}; do curl -s -m 20 -o /dev/null -w \"$ask-$h-%{{http_code}}\\n\" -H 'x-api-key: {}' -H 'api-key: {}' -H 'authorization: {}' \"http://$h.{}/$ask\"; done; printf 'ASKED-%s\\n' \"$ask\"; done",
            own("x-api-key"),
            own("api-key"),
            own("authorization"),
            install.stub,
        );
        let mut body = start_body(&script, &format!("kind045-{pane}"));
        body["agent_type"] = serde_json::json!(agent_type);
        let reply = repository::approve_and_start(&address, body);
        assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
        reply["id"].as_str().unwrap().to_string()
    };
    // What each host received of the agent `id`'s requests named `ask`: the
    // host, its `x-api-key`, its `api-key` and its `authorization`.
    type Received = Vec<(String, String, String, String)>;
    let ask = |id: &str, ask: &str| -> Received {
        let ask = format!("{}-{ask}", install.namespace);
        let mut pane = rt.block_on(client.attach(id)).unwrap();
        rt.block_on(pane.write_input(format!("{ask}\n").as_bytes()))
            .unwrap();
        let mut seen = String::new();
        let asked = format!("ASKED-{ask}");
        rt.block_on(read_until(&mut pane, &mut seen, &asked, FIRST_START));
        let log = install.kubectl_ok(&["-n", "dad-stub", "logs", "deployment/stub"]);
        let mut received: Received = log
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|line| {
                line["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with(&format!("/{ask}")))
            })
            .map(|line| {
                let of = |key: &str| line[key].as_str().unwrap_or_default().to_string();
                let host = of("host").split('.').next().unwrap().to_string();
                (host, of("x-api-key"), of("api-key"), of("authorization"))
            })
            .collect();
        received.sort();
        // The agent holds no key, and a placeholder for the custom one.
        let custom = received.iter().any(|row| row.0 == "models-example-com");
        let placeholder = if custom {
            "dad-custom-placeholder-"
        } else {
            ""
        };
        assert!(
            seen.contains(&format!("{ask}-env-0-{placeholder}")),
            "{seen}"
        );
        for (host, ..) in &received {
            assert!(
                seen.contains(&format!("{ask}-{host}-401")),
                "{host}: {seen}"
            );
        }
        received
    };
    // `rows`: a host and the header its credential replaces, with the value.
    let expected = |rows: &[(&str, &str, &str)]| -> Received {
        let mut expected: Received = rows
            .iter()
            .chain(&[("docs-example-com", "", "")])
            .map(|(host, header, value)| {
                let sent = |name: &str| {
                    if *header == name {
                        value.to_string()
                    } else {
                        own(name)
                    }
                };
                (
                    host.to_string(),
                    sent("x-api-key"),
                    sent("api-key"),
                    sent("authorization"),
                )
            })
            .collect();
        expected.sort();
        expected
    };
    let gitlab = format!("Basic {GITLAB}");
    let gh = ("api-github-com", "authorization", "token DUMMY-GH-INJECTED");
    let github = (
        "github-com",
        "authorization",
        "Basic RFVNTVktR0lULUlOSkVDVEVE",
    );
    let gitlab = ("gitlab-example-com", "authorization", gitlab.as_str());
    let models = format!("Key {MODELS}");
    let models = ("models-example-com", "api-key", models.as_str());
    let opencode_had = expected(&[
        ("api-anthropic-com", "x-api-key", "DUMMY-ANTHROPIC-INJECTED"),
        (
            "api-openai-com",
            "authorization",
            "Bearer DUMMY-OPENAI-INJECTED",
        ),
        gh,
        github,
        gitlab,
        models,
    ]);

    let opencode = start("open_code", "opencode");
    assert_eq!(ask(&opencode, "opencode"), opencode_had);
    let claude = start("claude_code", "claude");
    assert_eq!(
        ask(&claude, "claude"),
        expected(&[
            (
                "api-anthropic-com",
                "authorization",
                "Bearer DUMMY-CLAUDE-TOKEN-INJECTED",
            ),
            gh,
            github,
            gitlab,
            models,
        ])
    );
    rt.block_on(client.stop_agent(&claude)).unwrap();

    // An upgrade changes the list while the OpenCode agent runs.
    install.upgrade(&[
        format!("anthropic={}/own/anthropic", install.namespace),
        format!("git:github.com={}", install.secret),
    ]);
    assert!(
        common::wait_until(BACK, || {
            let now = common::agent_records_on(&address);
            now.len() == 1 && now[0].id == opencode
        }),
        "the upgraded deck lists the running agent"
    );
    let reply = repository::request(
        &address,
        serde_json::json!({"op":"allow-substrate-host","id":opencode,"host":"more.example.com","scope":"agent"}),
    );
    assert_eq!(reply["ok"], true, "allow a site: {reply}");
    assert_eq!(
        ask(&opencode, "opencode-after-upgrade"),
        opencode_had,
        "the running agent keeps what it started with"
    );
    let newer = start("open_code", "newer");
    assert_eq!(
        ask(&newer, "newer"),
        expected(&[("api-anthropic-com", "x-api-key", ROTATED), gh, github])
    );
    for id in [&opencode, &newer] {
        rt.block_on(client.stop_agent(id)).unwrap();
    }
}

/// What the cleanup script's stand-in cluster holds (`support/cluster_install_fake.py`).
fn fake_cluster(fail_reads: bool, policy_races: u32) -> serde_json::Value {
    serde_json::json!({
        "release": true,
        "atespace": true,
        "actors": ["dot-agent-deck-fixture-a"],
        "templates": ["template-a"],
        "router_args": [
            "--listen=:8443",
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/dad-kind/sa/router",
            "--ingress-allowed-spiffe-ids=spiffe://fixture/deck",
        ],
        "policy": "policies:\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces:\n  - dad-secrets\n- atespace: dad-kind\n  allowedNamespaces:\n  - dad-secrets",
        "roles": true,
        "namespace": true,
        "fail_reads": fail_reads,
        "policy_races": policy_races,
    })
}

/// A policy in which the deck's recorded entry was extended after the
/// install with one more namespace: its recorded bytes are only the start of
/// the entry, and taking them out would leave that namespace under `dad-kind`.
const EXTENDED_POLICY: &str = "policies:\n- atespace: dad-kind\n  allowedNamespaces:\n  - dad-secrets\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces:\n  - dad-secrets\n  - added-later";

/// A stand-in cluster for the install's cleanup script, in a directory of
/// its own that also keeps what the script records between runs, as the
/// script's own directory does.
struct FakeCluster {
    dir: tempfile::TempDir,
    bin: std::path::PathBuf,
}

impl FakeCluster {
    fn new() -> Self {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = common::harness_tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let fake = dir.path().join("fake.py");
        std::fs::write(&fake, include_str!("support/cluster_install_fake.py")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        for tool in ["kubectl", "kubectl-ate", "helm"] {
            symlink(&fake, bin.join(tool)).unwrap();
        }
        // What the install recorded adding to the two shared objects.
        std::fs::write(
            dir.path().join("cleanup.sh.router-entry"),
            "--ingress-allowed-spiffe-ids=spiffe://fixture/deck",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("cleanup.sh.policy-entry"),
            "\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces:\n  - dad-secrets",
        )
        .unwrap();
        Self { dir, bin }
    }

    /// The cleanup's record `what`, as the script left it.
    fn record(&self, what: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(format!("cleanup.sh.{what}"))).ok()
    }

    /// Run the cleanup script, as [`Install`] writes it, against `state`;
    /// its output and what the cluster holds after.
    fn run(&self, state: &serde_json::Value) -> (std::process::Output, serde_json::Value) {
        self.run_locked(state, &self.dir.path().join("locks").join("grants.lock"))
    }

    /// [`Self::run`], with the grant lock at `lock`.
    fn run_locked(
        &self,
        state: &serde_json::Value,
        lock: &Path,
    ) -> (std::process::Output, serde_json::Value) {
        let state_file = self.dir.path().join("state.json");
        std::fs::write(&state_file, state.to_string()).unwrap();
        let script = self.script(lock);
        // Bounded, so a script that blocks fails the test instead.
        let out = std::process::Command::new("timeout")
            .args(["120", "bash", "-c", &script])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.path())
            .env("FAKE_STATE", &state_file)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let after = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        (out, after)
    }

    /// Run the cleanup script against `state` as [`Install`]'s drop runs it
    /// ([`run_cleanup`]: the policy change checked before it is made), with
    /// `verify` after it; what it returned, whether the script is kept, and
    /// what the cluster holds after.
    fn run_checked(
        &self,
        state: &serde_json::Value,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> (Result<(), String>, bool, serde_json::Value) {
        let state_file = self.dir.path().join("state.json");
        std::fs::write(&state_file, state.to_string()).unwrap();
        let path = self.dir.path().join("cleanup.sh");
        let lock = self.dir.path().join("locks").join("grants.lock");
        std::fs::write(&path, self.script(&lock)).unwrap();
        let home = self.dir.path().to_str().unwrap();
        let result = cluster_install::run_cleanup(
            &path,
            &[("HOME", home), ("FAKE_STATE", state_file.to_str().unwrap())],
            "dot-agent-deck-fixture",
            Duration::from_secs(120),
            verify,
        );
        let after = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        (result, path.exists(), after)
    }

    /// The cleanup script, as [`Install`] writes it, for this stand-in.
    fn script(&self, lock: &Path) -> String {
        cleanup_script(&[
            ("BIN", self.bin.to_str().unwrap()),
            ("KC", "fixture-kubeconfig"),
            ("CTX", "fixture"),
            ("NS", "dad-fixture"),
            ("NAME", "deck"),
            ("ATESPACE", "dot-agent-deck-fixture"),
            ("SPIFFE", "spiffe://fixture/deck"),
            ("LOCK", lock.to_str().unwrap()),
            (
                "PENDING",
                self.dir.path().join("cleanup.sh").to_str().unwrap(),
            ),
        ])
    }
}

/// [`FakeCluster::run`] in a fresh stand-in cluster.
fn run_cleanup(state: &serde_json::Value) -> (std::process::Output, serde_json::Value) {
    FakeCluster::new().run(state)
}

/// The first of the tools the cleanup script needs that this machine lacks.
fn missing_cleanup_tool() -> Option<&'static str> {
    let has = |tool: &str| {
        std::process::Command::new("bash")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .is_ok_and(|out| out.status.success())
    };
    ["timeout", "python3"].into_iter().find(|t| !has(t))
}

/// Scenario: On the KinD cluster, a scripted stand-in follows the brief of the agent that adds a deck in a cluster where it stores a key: it takes the brief's own command, fills in the context, a namespace of the test's own, a Secret and a key, and runs it with a made-up key in a variable, twice. The first run creates the Secret, which holds the key; the second fails because it exists. Neither run's output holds the key or its Base64.
#[spec("substrate/kind/052")]
#[test]
fn kind_052_the_briefs_key_command_never_shows_the_key() {
    use base64::Engine as _;
    let Some(cluster) = substrate_kind::kind_cluster() else {
        cluster_install::skip("DAD_SUBSTRATE_KIND_KUBECONFIG names no KinD cluster of the script");
        return;
    };
    const KEY: &str = "sk-ant-api03-kind052Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4w";
    let namespace = format!("dad-kind052-{}", std::process::id());
    let bin = cluster.kubeconfig.parent().unwrap().join("bin");
    let kubectl = |args: &[&str]| {
        cluster_install::kubectl_in(
            &bin,
            &cluster.kubeconfig,
            &cluster.context,
            args,
            Duration::from_secs(60),
        )
    };
    struct Namespace<'a>(&'a dyn Fn(&[&str]) -> std::process::Output, String);
    impl Drop for Namespace<'_> {
        fn drop(&mut self) {
            let _ = (self.0)(&["delete", "namespace", &self.1, "--wait=false"]);
        }
    }
    let created = kubectl(&["create", "namespace", &namespace]);
    assert!(created.status.success(), "{}", text(&created));
    let _cleanup = Namespace(&kubectl, namespace.clone());

    // The brief's command, as the stand-in reads it.
    let seed = dot_agent_deck::authoring_seeds::add_cluster_deck_seed_prompt();
    let command = seed
        .split('`')
        .find(|part| part.contains("create secret generic"))
        .expect("the brief says how to store a key")
        .replace("$<VARIABLE>", "$KIND052_KEY")
        .replace("<context>", &cluster.context)
        .replace("<secret namespace>", &namespace)
        .replace("<secret>", "kind052-key")
        .replace("<key>", "api-key");
    let run = || {
        std::process::Command::new("bash")
            .args(["-c", &command])
            .env("KIND052_KEY", KEY)
            .env("KUBECONFIG", &cluster.kubeconfig)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(KEY);
    let first = run();
    let second = run();
    assert!(first.status.success(), "{}", text(&first));
    assert!(!second.status.success(), "it exists: {}", text(&second));
    assert!(
        text(&second).contains("already exists"),
        "{}",
        text(&second)
    );
    for out in [&first, &second] {
        let said = text(out);
        assert!(!said.contains(KEY), "the key is not shown: {said}");
        assert!(!said.contains(&encoded), "nor its Base64: {said}");
        assert!(!said.contains(&encoded[..24]), "nor a piece of it: {said}");
    }
    let stored = kubectl(&[
        "--namespace",
        &namespace,
        "get",
        "secret",
        "kind052-key",
        "--output=jsonpath={.data.api-key}",
    ]);
    assert!(stored.status.success(), "{}", text(&stored));
    assert_eq!(
        String::from_utf8_lossy(&stored.stdout).trim(),
        encoded,
        "the Secret holds the key"
    );
}

/// Scenario: Run the KinD install's cleanup script against stand-ins for kubectl, kubectl-ate and helm, by hand and as the test runs it, checking each policy change with a YAML decoder before the script makes it. A failed read fails it with everything kept, other writers' changes are kept, every copy of the recorded router argument goes and the recorded policy entry goes byte for byte, while anything but those bytes as a whole entry (a comma list, a reformatted, flow-style, anchored or extended entry) and a change the check refuses (a second entry for the deck) leave the object unchanged and fail the run. A stalled read after the script fails within its budget with the script kept, a run whose restart and rollout failed is finished by the next, and a second run finds nothing to do.
#[spec("substrate/kind/034")]
#[test]
fn kind_034_the_install_cleanup_fails_on_a_failed_read_and_keeps_others_changes() {
    if let Some(missing) = missing_cleanup_tool() {
        // The KinD tooling runs on Linux, which has all three.
        return skip(&format!("{missing} is not installed here"));
    }
    let (out, after) = run_cleanup(&fake_cluster(true, 0));
    let said = text(&out);
    assert!(
        !out.status.success(),
        "a failed read fails the cleanup: {said}"
    );
    assert!(said.contains("could not be listed"), "{said}");
    assert!(
        said.contains("atespace dot-agent-deck-fixture could not be read"),
        "{said}"
    );
    assert!(
        said.contains("the router's Deployment could not be read"),
        "{said}"
    );
    assert!(
        said.contains("the credential provider's namespace policy could not be read"),
        "{said}"
    );
    assert_eq!(
        after["atespace"], true,
        "the atespace is not taken for gone"
    );
    assert!(
        after["router_args"]
            .to_string()
            .contains("spiffe://fixture/deck")
    );
    assert!(
        after["policy"]
            .as_str()
            .unwrap()
            .contains("dot-agent-deck-fixture")
    );

    let (out, after) = run_cleanup(&fake_cluster(false, 2));
    assert!(out.status.success(), "{}", text(&out));
    let policy = after["policy"].as_str().unwrap();
    assert!(!policy.contains("dot-agent-deck-fixture"), "{policy}");
    for kept in ["dad-kind", "raced-1", "raced-0"] {
        assert!(
            policy.contains(kept),
            "another writer's entry {kept} is kept: {policy}"
        );
    }

    let (out, after) = run_cleanup(&fake_cluster(false, 9));
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("it changed under each of 5 attempts"),
        "{}",
        text(&out)
    );
    assert!(
        after["policy"]
            .as_str()
            .unwrap()
            .contains("dot-agent-deck-fixture")
    );

    // The install's editor, on the ConfigMap as `kubectl edit` shows it:
    // what it records is in the policy it leaves, byte for byte.
    let edit = common::harness_tempdir().unwrap();
    let editor = edit.path().join("editor.py");
    std::fs::write(&editor, POLICY_EDITOR).unwrap();
    let configmap = edit.path().join("configmap.yaml");
    std::fs::write(
        &configmap,
        "apiVersion: v1\ndata:\n  namespace-policy.yaml: |\n    policies:\n    - atespace: dad-kind\n      allowedNamespaces:\n      - dad-secrets\nkind: ConfigMap\n",
    )
    .unwrap();
    let record = edit.path().join("policy-entry");
    let ran = std::process::Command::new("python3")
        .arg(&editor)
        .args(["dot-agent-deck-fixture", "dad-secrets"])
        .arg(&record)
        .arg(&configmap)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", text(&ran));
    let edited =
        yaml_rust2::YamlLoader::load_from_str(&std::fs::read_to_string(&configmap).unwrap())
            .unwrap();
    let policy = edited[0]["data"]["namespace-policy.yaml"].as_str().unwrap();
    let recorded = std::fs::read_to_string(&record).unwrap();
    assert_eq!(
        policy.matches(&recorded).count(),
        1,
        "the record {recorded:?} is in the policy {policy:?}"
    );
    assert!(policy_grants_nothing(policy, "dot-agent-deck-fixture").is_err());
    assert_eq!(
        policy.replacen(&recorded, "", 1),
        "policies:\n- atespace: dad-kind\n  allowedNamespaces:\n  - dad-secrets\n",
        "taking the record out leaves the policy as it was"
    );

    // Every copy of the recorded router argument goes; another ID, and one
    // that only begins with the deck's, stay.
    let mut state = fake_cluster(false, 0);
    state["router_args"] = serde_json::json!([
        "--listen=:8443",
        "--ingress-allowed-spiffe-ids=spiffe://fixture/deck",
        "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/dad-kind/sa/router",
        "--ingress-allowed-spiffe-ids=spiffe://fixture/deck",
        "--ingress-allowed-spiffe-ids=spiffe://fixture/deck-two",
    ]);
    let (out, after) = run_cleanup(&state);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        after["router_args"],
        serde_json::json!([
            "--listen=:8443",
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/dad-kind/sa/router",
            "--ingress-allowed-spiffe-ids=spiffe://fixture/deck-two",
        ])
    );

    // The deck's ID in any other form: the router is left as it is.
    let mut state = fake_cluster(false, 0);
    state["router_args"] = serde_json::json!([
        "--listen=:8443",
        "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/dad-kind/sa/router,spiffe://fixture/deck",
    ]);
    let (out, after) = run_cleanup(&state);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("other than as the argument this install added"),
        "{said}"
    );
    assert_eq!(after["router_args"], state["router_args"]);

    // A policy without the recorded bytes as they were written is left as
    // it is, though the maintained decoder still reads the deck's grant in
    // it: the entry reformatted, a flow-style policy beside another entry's
    // `[010]`, and an anchored key with the atespace spelled with an escape.
    for policy in [
        "policies:\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces: [dad-secrets]\n- atespace: dad-kind\n  allowedNamespaces:\n  - dad-secrets",
        "policies: [{atespace: dot-agent-deck-fixture, allowedNamespaces: [dad-secrets]}, {atespace: kept, allowedNamespaces: [010]}]",
        "&anchor policies:\n- atespace: \"dot-agent-deck-\\u0066ixture\"\n  allowedNamespaces: [dad-secrets]\n",
        EXTENDED_POLICY,
    ] {
        let mut state = fake_cluster(false, 0);
        state["policy"] = policy.into();
        let (out, after) = run_cleanup(&state);
        let said = text(&out);
        assert!(!out.status.success(), "{policy}: {said}");
        assert!(said.contains("byte for byte"), "{said}");
        assert_eq!(after["policy"], policy, "the policy is left as it is");
        assert!(
            policy_grants_nothing(policy, "dot-agent-deck-fixture").is_err(),
            "the decoder reads the deck's grant in {policy}"
        );
    }

    // Run as the test runs it, the extended entry fails the same way, before
    // anything is asked.
    let mut state = fake_cluster(false, 0);
    state["policy"] = EXTENDED_POLICY.into();
    let (result, kept, after) = FakeCluster::new().run_checked(&state, || Ok(()));
    let said = result.unwrap_err();
    assert!(said.contains("as a whole entry"), "{said}");
    assert!(kept, "the script is kept");
    assert_eq!(after["policy"], EXTENDED_POLICY);

    // A second entry for the deck's atespace, added by hand: the recorded
    // entry is whole, so a run by hand takes it out and leaves the other,
    // and the test's check refuses that change before it is made.
    let doubled = "policies:\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces:\n  - dad-secrets\n- atespace: dot-agent-deck-fixture\n  allowedNamespaces:\n  - elsewhere";
    let mut state = fake_cluster(false, 0);
    state["policy"] = doubled.into();
    let (result, kept, after) = FakeCluster::new().run_checked(&state, || Ok(()));
    let said = result.unwrap_err();
    assert!(said.contains("refused before it was made"), "{said}");
    assert!(said.contains("did more than take out"), "{said}");
    assert!(kept, "the script is kept");
    assert_eq!(after["policy"], doubled, "the policy is left as it is");
    let (out, after) = run_cleanup(&state);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        policy_grants_nothing(after["policy"].as_str().unwrap(), "dot-agent-deck-fixture").is_err(),
        "by hand, only the recorded entry goes: {after}"
    );

    // A read after the script that stalls fails within its budget, with
    // the request deadline the script's own reads have, and keeps the
    // script.
    let stall = common::harness_tempdir().unwrap();
    let bin = stall.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(
        bin.join("kubectl"),
        format!(
            "#!/bin/sh\necho \"$@\" > {}\nexec sleep 600\n",
            stall.path().join("args").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        bin.join("kubectl"),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .unwrap();
    let script = stall.path().join("cleanup.sh");
    std::fs::write(&script, "exit 0\n").unwrap();
    let started = std::time::Instant::now();
    let said = cluster_install::run_cleanup(
        &script,
        &[],
        "dot-agent-deck-fixture",
        Duration::from_secs(60),
        || {
            verify_cleanup(
                |args| {
                    kubectl_in(
                        &bin,
                        Path::new("kubeconfig"),
                        "fixture",
                        args,
                        Duration::from_secs(3),
                    )
                },
                "dot-agent-deck-fixture",
                "spiffe://fixture/deck",
            )
        },
    )
    .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "a stalled read ends with its budget"
    );
    assert!(said.contains("could not be read"), "{said}");
    assert!(said.contains("killed after"), "{said}");
    assert!(script.exists(), "the script is kept");
    let args = std::fs::read_to_string(stall.path().join("args")).unwrap();
    assert!(args.contains(REQUEST_TIMEOUT), "{args}");

    // A change made whose restart and rollout then failed: the run fails,
    // and the next one, finding the grants gone, still finishes them.
    let cluster = FakeCluster::new();
    let mut state = fake_cluster(false, 0);
    state["fail_restarts"] = 1.into();
    state["fail_router_status"] = 1.into();
    state["provider_loaded"] = state["policy"].clone();
    let (out, after) = cluster.run(&state);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        !after["policy"]
            .as_str()
            .unwrap()
            .contains("dot-agent-deck-fixture"),
        "{after}"
    );
    assert!(
        after["provider_loaded"]
            .as_str()
            .unwrap()
            .contains("dot-agent-deck-fixture"),
        "the provider still runs with the grant: {after}"
    );
    assert_eq!(after["router_confirmed"], false, "{after}");
    let (out, after) = cluster.run(&after);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        after["provider_loaded"], after["policy"],
        "the run after restarts the provider: {after}"
    );
    assert_eq!(
        after["router_confirmed"], true,
        "the run after waits for the router: {after}"
    );

    let cluster = FakeCluster::new();
    let (result, kept, after) = cluster.run_checked(&fake_cluster(false, 0), || Ok(()));
    result.unwrap();
    assert!(!kept, "the script is deleted once it succeeded");
    for gone in ["release", "atespace", "roles", "namespace"] {
        assert_eq!(after[gone], false, "{gone} is removed: {after}");
    }
    assert_eq!(after["actors"], serde_json::json!([]));
    assert_eq!(after["templates"], serde_json::json!([]));
    assert_eq!(
        after["router_args"],
        serde_json::json!([
            "--listen=:8443",
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/dad-kind/sa/router",
        ])
    );
    assert_eq!(
        after["policy"],
        "policies:\n- atespace: dad-kind\n  allowedNamespaces:\n  - dad-secrets"
    );
    assert_eq!(cluster.record("policy-entry"), None, "its record is done");
    assert_eq!(cluster.record("policy-plan"), None, "its plan is gone");
    // The test's checks: a change to another entry is caught.
    let before = fake_cluster(false, 0)["policy"]
        .as_str()
        .unwrap()
        .to_string();
    policy_edit_took_out_only(
        &before,
        after["policy"].as_str().unwrap(),
        "dot-agent-deck-fixture",
    )
    .unwrap();
    assert!(
        policy_edit_took_out_only(
            &before,
            "policies:
- atespace: dad-kind
  allowedNamespaces:
  - elsewhere",
            "dot-agent-deck-fixture"
        )
        .is_err()
    );
    router_names_nothing(&after["router_args"].to_string(), "spiffe://fixture/deck").unwrap();
    assert!(
        router_names_nothing(r#"["--a=spiffe://fixture/deck"]"#, "spiffe://fixture/deck").is_err()
    );
    let (again, _) = cluster.run(&after);
    assert!(
        again.status.success(),
        "a second run finds nothing to do: {}",
        text(&again)
    );
}

/// A `python3` for kind/035: as the real one (REAL), except that the
/// cleanup script's `grants lock TARGET` finds TARGET replaced by a FIFO
/// right after it opened it.
const LOCK_SWAPPING_PYTHON: &str = r#"#!/bin/bash
if [[ "$1" == -c && "$3" == lock ]]; then
  SWAP_CODE="$2" exec REAL -c 'import os
code = os.environ.pop("SWAP_CODE")
real_open = os.open
def swapping_open(path, *args, **kwargs):
    fd = real_open(path, *args, **kwargs)
    if path == "TARGET" and not os.path.exists(path + ".swapped"):
        os.remove(path)
        os.mkfifo(path, 0o600)
        open(path + ".swapped", "w").close()
    return fd
os.open = swapping_open
exec(compile(code, "grants", "exec"))' "${@:3}"
fi
exec REAL "$@"
"#;

/// Scenario: Take the KinD tests' grant lock from the test and from the cleanup script. A missing directory is created private to this user and the lock is taken, and a lock file replaced by a FIFO right after the script checked it does not stop the script, which holds the lock on what it checked; a directory others can write to, a directory that is a symbolic link, a lock file that is one and a FIFO with no reader in its place are each refused at once, and the cleanup script then exits non-zero with the router's and the policy's entries left as they were.
#[spec("substrate/kind/035")]
#[test]
fn kind_035_the_grant_lock_is_taken_only_in_a_private_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    if let Some(missing) = missing_cleanup_tool() {
        return skip(&format!("{missing} is not installed here"));
    }
    let mode = |dir: &Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    let root = common::harness_tempdir().unwrap();

    let fresh = root.path().join("fresh").join("context.lock");
    let held = GrantLock::try_take(&fresh).expect("a missing directory is made");
    assert_eq!(mode(&root.path().join("fresh")), 0o700);
    drop(held);
    let fresh = root.path().join("shell-fresh").join("context.lock");
    let (out, _) = FakeCluster::new().run_locked(&fake_cluster(false, 0), &fresh);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(mode(&root.path().join("shell-fresh")), 0o700);

    let open = root.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o770)).unwrap();
    let private = root.path().join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&private, root.path().join("linked")).unwrap();
    std::fs::write(root.path().join("elsewhere"), "").unwrap();
    symlink(root.path().join("elsewhere"), private.join("context.lock")).unwrap();
    let fifo = private.join("fifo.lock");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    // The lock file replaced by a FIFO once the script's check has opened
    // it: the lock is held on what was checked, so the run neither opens the
    // FIFO nor waits, and cleans up.
    let cluster = FakeCluster::new();
    let swapped = root.path().join("swapped").join("context.lock");
    let python = std::process::Command::new("bash")
        .args(["-c", "command -v python3"])
        .output()
        .unwrap();
    let python = String::from_utf8(python.stdout).unwrap();
    let wrapper = cluster.bin.join("python3");
    std::fs::write(
        &wrapper,
        LOCK_SWAPPING_PYTHON
            .replace("REAL", python.trim())
            .replace("TARGET", swapped.to_str().unwrap()),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = std::time::Instant::now();
    let (out, after) = cluster.run_locked(&fake_cluster(false, 0), &swapped);
    let said = text(&out);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the script does not open the lock's path again: {said}"
    );
    assert!(out.status.success(), "{said}");
    assert!(
        std::fs::symlink_metadata(&swapped)
            .is_ok_and(|m| std::os::unix::fs::FileTypeExt::is_fifo(&m.file_type())),
        "the lock's path was replaced"
    );
    assert!(
        !after["router_args"]
            .to_string()
            .contains("spiffe://fixture/deck"),
        "{after}"
    );

    for lock in [
        open.join("context.lock"),
        root.path().join("linked").join("other.lock"),
        private.join("context.lock"),
        fifo,
    ] {
        // On a thread, so an open that blocks fails the test.
        let (tx, rx) = std::sync::mpsc::channel();
        let path = lock.clone();
        std::thread::spawn(move || {
            let _ = tx.send(GrantLock::try_take(&path).is_err());
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)),
            Ok(true),
            "{} is refused at once",
            lock.display()
        );
        let started = std::time::Instant::now();
        let (out, after) = FakeCluster::new().run_locked(&fake_cluster(false, 0), &lock);
        let said = text(&out);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the script answers at once: {said}"
        );
        assert!(!out.status.success(), "{}: {said}", lock.display());
        assert!(said.contains("was not taken"), "{said}");
        assert!(
            after["router_args"]
                .to_string()
                .contains("spiffe://fixture/deck"),
            "{after}"
        );
        assert!(
            after["policy"]
                .as_str()
                .unwrap()
                .contains("dot-agent-deck-fixture"),
            "{after}"
        );
    }
}

/// Scenario: Build a loopback capture in memory, with a connection whose data arrives out of order, retransmitted and split mid-word, and check what `substrate/kind/042` relies on. The reassembled stream holds the word the raw file does not; a stream of TLS records parses and plaintext does not; and the private scalar read from a freshly made P-256 PKCS#8 key is found when split across two segments, while it is not the key's last 32 bytes.
#[spec("substrate/kind/043")]
#[test]
fn kind_043_the_capture_reader_finds_split_plaintext_and_the_private_scalar() {
    use loopback_capture::*;
    let needle = b"SECRET-NEEDLE";
    let (a, b) = needle.split_at(6);
    let capture = synthetic_capture(&[
        (40000, 7432, 99, true, &[]),
        (40000, 7432, 100 + 3 + a.len() as u32, false, b),
        (40000, 7432, 100, false, b"abc"),
        (40000, 7432, 103, false, a),
        (40000, 7432, 103, false, a),
    ]);
    assert!(!holds(&capture, needle), "the raw file splits the word");
    let found = streams(&segments(&capture));
    assert_eq!(found.len(), 1);
    assert!(found[0].from_start && found[0].gaps == 0);
    assert_eq!(found[0].bytes, b"abcSECRET-NEEDLE");

    let mut tls = vec![22, 3, 1, 0, 2, 1, 1];
    tls.extend_from_slice(&[23, 3, 3, 0, 3, 9, 9, 9, 23, 3, 3, 0, 9]);
    assert_eq!(
        tls_records(&tls),
        Ok(2),
        "the last record, cut short, counts too"
    );
    assert!(tls_records(b"{\"op\":\"hello\"}").is_err());

    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let der = key.serialize_der();
    let scalar = ec_private_scalar(&der);
    assert_eq!(scalar.len(), 32);
    assert_ne!(
        &der[der.len() - 32..],
        &scalar[..],
        "the key's tail is its public point, not its scalar"
    );
    let (first, second) = scalar.split_at(16);
    let capture = synthetic_capture(&[
        (7432, 40001, 1, true, &[]),
        (7432, 40001, 2, false, first),
        (7432, 40001, 18, false, second),
    ]);
    assert!(!holds(&capture, &scalar));
    assert!(
        streams(&segments(&capture))
            .iter()
            .any(|s| holds(&s.bytes, &scalar)),
        "the split scalar is found in the reassembled stream"
    );
}

/// The deck's actors in its atespace, as `kubectl ate` prints each.
fn actors(install: &Install) -> Vec<serde_json::Value> {
    let out = install.ate(&["get", "actors", "-a", &install.atespace(), "-o", "json"]);
    let listed: serde_json::Value = serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("kubectl ate lists the actors as JSON ({e}): {out}"));
    listed["actors"].as_array().cloned().unwrap_or_default()
}

/// Start a stand-in through the link, and wait until it prints `ready`.
fn start_ready(rt: &tokio::runtime::Runtime, address: &Path, pane: &str, ready: &str) -> String {
    let reply = repository::approve_and_start(address, start_body(&answering(ready), pane));
    assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
    let id = reply["id"].as_str().unwrap().to_string();
    let mut attached = rt
        .block_on(DaemonClient::new(address.to_path_buf()).attach(&id))
        .unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(&mut attached, &mut seen, ready, FIRST_START));
    id
}

/// `remote remove <name> --uninstall --yes`, as this computer's client.
fn remove(install: &Install, name: &str) -> std::process::Output {
    install.cli(&["remote", "remove", name, "--uninstall", "--yes"].map(String::from))
}

/// The names of the sandboxes (`actor`) or templates (`actor-template`) in
/// the deck's atespace.
fn names_of(install: &Install, kind: &str) -> Vec<String> {
    let out = install.ate(&["get", kind, "-a", &install.atespace(), "-o", "json"]);
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let key = if kind == "actor" {
        "actors"
    } else {
        "actorTemplates"
    };
    let listed = listed[key].as_array().cloned().unwrap_or_default();
    listed
        .iter()
        .map(|object| object["metadata"]["name"].as_str().unwrap().to_string())
        .collect()
}

/// Scenario: On the KinD cluster, a deck in an atespace of its own looks for what to clean up every 45 seconds. It holds an agent asleep in a size of its own, a start of a size no worker has that was closed, a sandbox with the deck's own prefix that the deck did not start, and one with another deck's. The deck's settings first name the sandbox of its own, and later it is gone; the other one stays named with the command that deletes it, and no template goes while it is there. Once a person deleted it, the template of the size no worker has goes with its warm-up sandbox, the default size's stays, and the sleeping agent wakes and answers.
#[spec("substrate/kind/061")]
#[test]
fn kind_061_the_deck_cleans_up_what_nothing_uses_and_nothing_else() {
    let Some(install) = Install::first("kind061", None) else {
        return;
    };
    register(&install);
    let every = format!(
        "{}=45",
        dot_agent_deck::substrate::test_hooks::LOOK_EVERY_ENV
    );
    let workload = format!("statefulset/{}", install.workload());
    install.kubectl_ok(&[
        "-n",
        &install.namespace,
        "set",
        "env",
        &workload,
        "-c",
        "deck",
        &every,
    ]);
    install.wait_rollout();
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    let client = DaemonClient::new(address.clone());
    let set = repository::request(
        &address,
        serde_json::json!({"op":"set-substrate-setting","key":"sleep_after","value":"1m"}),
    );
    assert_eq!(set["ok"], true, "sleep_after: {set}");

    let usual = start_ready(&rt, &address, "kind061-usual", "KIND061-USUAL-READY");
    rt.block_on(client.stop_agent(&usual)).unwrap();
    let sized = |pane: &str, memory: &str, script: &str| {
        let mut body = start_body(script, pane);
        body["size"] = serde_json::json!({"cpu":"500m","memory":memory});
        let reply = repository::approve_and_start(&address, body);
        assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
        reply["id"].as_str().unwrap().to_string()
    };
    // It says that it finished, as an agent's hook does, so it may sleep.
    let sleeper = sized(
        "kind061-sleep",
        "2Gi",
        &answering("KIND061-SLEEP-READY").replace(
            "; while",
            "; \"$DOT_AGENT_DECK_EXE\" agent-event --type finished; while",
        ),
    );
    let sleeping = || {
        let mut actors = actors(&install).into_iter();
        actors
            .find(|a| a.to_string().contains("kind061-sleep"))
            .filter(|a| a.to_string().to_ascii_lowercase().contains("suspended"))
    };
    assert!(
        common::wait_until(Duration::from_secs(240), || sleeping().is_some()),
        "the idle agent sleeps: {:?}",
        actors(&install)
    );
    let of_size = |memory: &str| {
        let templates = names_of(&install, "actor-template").into_iter();
        templates
            .filter(|name| name.contains(memory))
            .collect::<Vec<_>>()
    };
    let (usual_size, sleepers) = (of_size("-m1024-"), of_size("-m2048-"));
    assert_eq!((usual_size.len(), sleepers.len()), (1, 1));

    // One that this deck did not make, before any template is out of use.
    let others = "dother000-pkind061-x";
    let make = |name: &str| {
        let atespace = install.atespace();
        install.ate(&[
            "create",
            "actor",
            name,
            "-a",
            &atespace,
            "--template",
            &usual_size[0],
        ]);
    };
    make(others);

    // No worker has 4Gi: the start fails, and its template's warm-up waits.
    let too_large = sized("kind061-large", "4Gi", &answering("KIND061-NEVER"));
    let failed = || {
        let listed = repository::request(&address, serde_json::json!({"op":"list-agents"}));
        let agents = listed["agent_records"].as_array().unwrap().iter();
        let mut agents = agents.filter(|agent| agent["id"] == too_large);
        agents
            .next()
            .is_some_and(|a| a["placement"]["start_error"].is_string())
    };
    assert!(common::wait_until(Duration::from_secs(120), failed));
    rt.block_on(client.stop_agent(&too_large)).unwrap();

    // One that the deck made and lost sight of.
    let made = sleeping().unwrap()["metadata"]["name"].clone();
    let prefix = made
        .as_str()
        .unwrap()
        .split('-')
        .next()
        .unwrap()
        .to_string();
    let lost = format!("{prefix}-pkind061-lost");
    make(&lost);
    let told = || {
        repository::request(&address, serde_json::json!({"op":"get-substrate-settings"}))
            .to_string()
    };
    assert!(
        common::wait_until(Duration::from_secs(120), || told().contains(&lost)),
        "the deck names it first: {}",
        told()
    );
    assert!(
        names_of(&install, "actor").contains(&lost),
        "and deletes it at the next look only"
    );
    let gone = || !names_of(&install, "actor").contains(&lost) && !told().contains(&lost);
    assert!(
        common::wait_until(Duration::from_secs(120), gone),
        "{}\n{}",
        told(),
        install.deck_log()
    );
    // Another one lost sight of goes at the second look from here: two more
    // looks change nothing else, and no template goes beside another deck's
    // sandbox.
    let again = format!("{prefix}-pkind061-again");
    make(&again);
    assert!(
        common::wait_until(Duration::from_secs(120), || told().contains(&again)),
        "{}",
        told()
    );
    let gone = || !names_of(&install, "actor").contains(&again);
    assert!(
        common::wait_until(Duration::from_secs(120), gone),
        "{}",
        told()
    );
    let unused = of_size("-m4096-");
    assert_eq!(unused.len(), 1, "it stays beside another deck's sandbox");
    let command = format!(
        "kubectl ate delete actor {others} -a {}",
        install.atespace()
    );
    assert!(told().contains(&command), "{}", told());

    // Each template's warm-up sandbox is named after the template's UID.
    let warm_up_of = |template: &str| {
        let args = [
            "get",
            "actor-template",
            "-a",
            &install.atespace(),
            "-o",
            "json",
        ];
        let listed: serde_json::Value = serde_json::from_str(&install.ate(&args)).unwrap();
        let mut all = listed["actorTemplates"].as_array().unwrap().iter();
        let one = all.find(|one| one["metadata"]["name"] == template);
        let uid = one.and_then(|one| one["metadata"]["uid"].as_str());
        uid.expect("the template's UID").to_string()
    };
    let going = warm_up_of(&unused[0]);
    let mut kept: std::collections::BTreeSet<_> = [&usual_size[0], &sleepers[0]]
        .map(|template| warm_up_of(template))
        .into();
    install.ate(&["delete", "actor", others, "-a", &install.atespace()]);
    assert!(
        common::wait_until(Duration::from_secs(180), || of_size("-m4096-").is_empty()),
        "{:?}",
        names_of(&install, "actor-template")
    );
    let has = |name: &String| names_of(&install, "actor").contains(name);
    assert!(
        common::wait_until(Duration::from_secs(60), || !has(&going)),
        "the warm-up of the 4Gi template goes with it"
    );
    kept.insert(made.as_str().unwrap().to_string());
    let left = names_of(&install, "actor").into_iter();
    let more: Vec<_> = left.filter(|name| !kept.contains(name)).collect();
    assert_eq!(more, Vec::<String>::new(), "nothing else is left");
    assert_eq!(of_size("-m1024-"), usual_size);
    assert_eq!(of_size("-m2048-"), sleepers);

    let mut attached = rt.block_on(client.attach(&sleeper)).unwrap();
    rt.block_on(attached.write_input(b"kind061-awake\n"))
        .unwrap();
    rt.block_on(read_until(
        &mut attached,
        &mut String::new(),
        "ANSWER:kind061-awake",
        FIRST_START,
    ));
}

/// Scenario: On the KinD cluster, start a working and a sleeping stand-in agent on a deck and run `remote remove --uninstall --yes`: both sandboxes and their template are deleted, the deck is uninstalled and forgotten, and the owner's `kubectl ate delete atespace` then succeeds. A second deck sent `RemoveDeck` directly comes back from a deleted pod refusing starts, and Remove finishes it. A deck applied from a plain render is told to remove it from its repository first, and one whose workload is already gone is reported as not checked.
#[spec("substrate/kind/048")]
#[test]
fn kind_048_a_removed_deck_leaves_an_empty_atespace_from_every_stopping_point() {
    let Some(install) = Install::first("kind048", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    let set = repository::request(
        &address,
        serde_json::json!({"op":"set-substrate-setting","key":"sleep_after","value":"1m"}),
    );
    assert_eq!(set["ok"], true, "sleep_after: {set}");
    start_ready(&rt, &address, "kind048-work", "KIND048-WORK-READY");
    // The deck lets an agent sleep only once it reports that it is idle: this
    // one says it finished, as an agent's hook does, right after its first
    // line (KinD run of M9e: a plain shell loop never sleeps).
    let reply = repository::approve_and_start(
        &address,
        start_body(
            &format!(
                "{}; \"$DOT_AGENT_DECK_EXE\" agent-event --type finished; while IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done",
                answering("KIND048-SLEEP-READY")
                    .split("; while")
                    .next()
                    .unwrap()
            ),
            "kind048-sleep",
        ),
    );
    assert_eq!(reply["ok"], true, "the sleeping agent starts: {reply}");
    // Its own actor, not any suspended one: Substrate keeps a template's
    // golden actor suspended in the same atespace.
    let asleep = || {
        actors(&install).iter().any(|a| {
            let a = a.to_string();
            a.contains("kind048-sleep") && a.to_ascii_lowercase().contains("suspended")
        })
    };
    assert!(
        common::wait_until(Duration::from_secs(240), asleep),
        "the idle agent sleeps before the removal: {:?}",
        actors(&install)
    );
    drop(link);

    let removed = remove(&install, &install.name);
    let said = text(&removed);
    assert_eq!(
        removed.status.code(),
        Some(0),
        "{said}\n{}",
        install.deck_log()
    );
    assert!(
        said.contains("nothing it made is left in its atespace"),
        "{said}"
    );
    assert!(
        said.contains(" delete atespace "),
        "the owner's step: {said}"
    );
    assert!(actors(&install).is_empty(), "no actor is left");
    install.ate(&["delete", "atespace", &install.atespace()]);
    let gone = install.kubectl(&[
        "-n",
        &install.namespace,
        "get",
        "statefulset",
        &install.workload(),
    ]);
    assert!(!gone.status.success(), "the deck is uninstalled");
    assert!(
        !text(&install.cli(&["remote", "list"].map(String::from))).contains(&install.name),
        "the entry is forgotten"
    );

    // A removal begun by the deck, the client gone after step 2, and the pod
    // deleted: the deck comes back still being removed.
    let second = Install::first("kind048b", None).expect("the cluster is still there");
    register(&second);
    let link = link_connection(&rt, &second);
    let address = link.connect_address().to_path_buf();
    start_ready(&rt, &address, "kind048b-work", "KIND048B-READY");
    let removal = repository::request(&address, serde_json::json!({"op":"remove-deck"}));
    assert_eq!(removal["ok"], true, "RemoveDeck: {removal}");
    drop(link);
    let before = second.pod_uid();
    second.kubectl_ok(&[
        "-n",
        &second.namespace,
        "delete",
        "pod",
        &second.pod(),
        "--wait=false",
    ]);
    assert!(
        common::wait_until(BACK, || second
            .kubectl(&[
                "-n",
                &second.namespace,
                "get",
                "pod",
                &second.pod(),
                "-o",
                "jsonpath={.metadata.uid}"
            ])
            .stdout
            != before.as_bytes()),
        "the pod comes back"
    );
    second.wait_rollout();
    let link = link_connection(&rt, &second);
    let address = link.connect_address().to_path_buf();
    let refused = repository::approve_and_start(
        &address,
        start_body(&answering("KIND048B-AGAIN"), "kind048b-again"),
    );
    assert_ne!(
        refused["ok"], true,
        "a deck being removed starts nothing: {refused}"
    );
    assert!(refused.to_string().contains("being removed"), "{refused}");
    drop(link);
    let finished = remove(&second, &second.name);
    assert_eq!(finished.status.code(), Some(0), "{}", text(&finished));

    // From a plain render: its agents go, and the person is told to remove
    // it from its repository.
    let plain = install.add_deck("kind048-plain", true);
    let added = install.cli(&prepend(
        "remote",
        "add",
        &[
            "kind048-plain".to_string(),
            "--kubernetes".into(),
            "--context".into(),
            install.cluster.context.clone(),
            "--namespace".into(),
            install.namespace.clone(),
            "--kubeconfig".into(),
            install.cluster.kubeconfig.display().to_string(),
        ],
    ));
    assert!(added.status.success(), "{}", text(&added));
    let told = remove(&install, "kind048-plain");
    assert_eq!(told.status.code(), Some(4), "{}", text(&told));
    assert!(
        text(&told).contains("installed from a repository (a plain render)"),
        "{}",
        text(&told)
    );
    assert!(
        install
            .kubectl(&[
                "-n",
                &install.namespace,
                "get",
                "statefulset",
                &dot_agent_deck::cluster_link::workload_name(&plain)
            ])
            .status
            .success(),
        "a deck from a repository is not uninstalled"
    );

    // Its workload deleted first, with an agent running: not checked.
    let fourth = Install::first("kind048d", None).expect("the cluster is still there");
    register(&fourth);
    let link = link_connection(&rt, &fourth);
    start_ready(
        &rt,
        link.connect_address(),
        "kind048d-work",
        "KIND048D-READY",
    );
    drop(link);
    fourth.kubectl_ok(&[
        "-n",
        &fourth.namespace,
        "delete",
        "statefulset",
        &fourth.workload(),
    ]);
    let unchecked = remove(&fourth, &fourth.name);
    let said = text(&unchecked);
    assert_eq!(unchecked.status.code(), Some(0), "{said}");
    assert!(
        said.contains("is no longer in the cluster") && said.contains("could not check"),
        "{said}"
    );
    assert!(
        !actors(&fourth).is_empty(),
        "its agent's sandbox is still there, for the owner"
    );
}

/// Scenario: On the KinD cluster, install a deck, start a stand-in agent, make the deck older through Helm with a chart of an older appVersion, and run `remote upgrade <name> --yes --chart <the checkout's chart>`: the command returns once the pod is replaced, and the agent comes back with its conversation. Then, with the deck scaled down, a state format newer than its own is written to its volume from a pod of its own. Scaled up, the deck refuses to start and changes nothing on its volume.
#[spec("substrate/kind/051")]
#[test]
fn kind_051_an_upgrade_keeps_a_working_agent_and_an_older_deck_refuses_a_newer_format() {
    let Some(install) = Install::first("kind051", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    let link = link_connection(&rt, &install);
    let id = start_ready(&rt, link.connect_address(), "kind051-work", "KIND051-READY");
    drop(link);
    // The deck looks older through Helm's own change, a chart whose
    // appVersion is older: a label set with `kubectl label` would be another
    // tool's field, which Helm refuses to take over.
    let chart = Path::new(env!("CARGO_MANIFEST_DIR")).join("charts/dot-agent-deck");
    let older = install.home.path().join("older-chart");
    let copied = std::process::Command::new("cp")
        .args(["-R", chart.to_str().unwrap(), older.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(copied.success(), "the chart is copied");
    let manifest = older.join("Chart.yaml");
    let yaml = std::fs::read_to_string(&manifest).unwrap();
    let yaml: String = yaml
        .lines()
        .map(|l| {
            if l.starts_with("appVersion:") {
                "appVersion: \"0.0.1\"".to_string()
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&manifest, yaml).unwrap();
    install.helm_upgrade_to(&older);
    let link = link_connection(&rt, &install);
    assert!(
        common::wait_until(BACK, || common::agent_records_on(link.connect_address())
            .iter()
            .any(|r| r.id == id)),
        "the working agent is back before the upgrade under test"
    );
    drop(link);
    let before = install.pod_uid();
    let upgraded = install.cli(&[
        "remote".to_string(),
        "upgrade".into(),
        install.name.clone(),
        "--yes".into(),
        "--chart".into(),
        chart.display().to_string(),
    ]);
    assert!(
        upgraded.status.success(),
        "{}\n{}",
        text(&upgraded),
        install.deck_log()
    );
    // No wait of the test's own: the command reports success only once the
    // new pod replaced the old one and runs.
    assert_ne!(
        install.pod_uid(),
        before,
        "the upgrade replaced the pod before it said so"
    );
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    assert!(
        common::wait_until(BACK, || common::agent_records_on(&address)
            .iter()
            .any(|r| r.id == id)),
        "the working agent comes back after the upgrade"
    );
    let mut pane = rt
        .block_on(DaemonClient::new(address.clone()).attach(&id))
        .unwrap();
    rt.block_on(pane.write_input(b"after-the-upgrade\r"))
        .unwrap();
    let mut seen = String::new();
    rt.block_on(read_until(
        &mut pane,
        &mut seen,
        "ANSWER:after-the-upgrade",
        SHOWN,
    ));
    drop(pane);
    drop(link);

    // The deck's image has no shell: its volume is changed and read from a
    // pod of its own while the deck is scaled down.
    install.scale(0);
    let newer = format!(
        "f=$(find /var/lib/dot-agent-deck -name {}) && printf '{{\"format\":{}}}' > \"$f\" && ls -lR /var/lib/dot-agent-deck | md5sum",
        dot_agent_deck::substrate::cluster_state::FORMAT_FILE,
        dot_agent_deck::substrate::cluster_state::FORMAT + 1
    );
    let listing = install.on_the_volume(&newer);
    install.scale(1);
    assert!(
        common::wait_until(BACK, || install
            .deck_log()
            .contains(dot_agent_deck::substrate::cluster_state::NEWER)),
        "the deck says why it stops: {}",
        install.deck_log()
    );
    install.scale(0);
    let after = install.on_the_volume("ls -lR /var/lib/dot-agent-deck | md5sum");
    assert_eq!(
        listing.lines().last(),
        after.lines().last(),
        "nothing on its volume changed"
    );
}

/// Scenario: On the KinD cluster, install a deck with a dummy credential for github.com and start a stand-in agent that sends the stub a request under github.com and gitlab.example.com, then run `cluster-deck credentials … --yes --chart <the checkout's chart>` adding gitlab.example.com with the same dummy Secret. The command returns once the pod is replaced and the deck lists the new credential. The running agent comes back and still reaches only github.com, with its credential, while an agent started afterwards reaches both hosts with it.
#[spec("substrate/kind/055")]
#[test]
fn kind_055_changed_credentials_replace_the_pod_and_reach_new_agents() {
    let Some(install) = Install::first("kind055", None) else {
        return;
    };
    register(&install);
    let rt = repository::runtime();
    const HOSTS: &str = "github-com gitlab-example-com";
    const OWN: &str = "the-agents-own-authorization";
    const INJECTED: &str = "Basic RFVNTVktR0lULUlOSkVDVEVE";
    // An agent that sends each host a request for each line it reads, whose
    // path is that line.
    let start = |address: &Path, pane: &str| {
        let script = format!(
            "stty -echo; printf 'READY-%s\\n' {pane}; while read -r ask; do for h in {HOSTS}; do curl -s -m 20 -o /dev/null -H 'authorization: {OWN}' \"http://$h.{}/$ask\"; done; printf 'ASKED-%s\\n' \"$ask\"; done",
            install.stub,
        );
        let reply = repository::approve_and_start(address, start_body(&script, pane));
        assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
        let id = reply["id"].as_str().unwrap().to_string();
        let mut attached = rt
            .block_on(DaemonClient::new(address.to_path_buf()).attach(&id))
            .unwrap();
        let mut seen = String::new();
        rt.block_on(read_until(
            &mut attached,
            &mut seen,
            &format!("READY-{pane}"),
            FIRST_START,
        ));
        id
    };
    // The `authorization` each host received of agent `id`'s requests named
    // `ask`, by host.
    let ask = |address: &Path, id: &str, ask: &str| -> Vec<(String, String)> {
        let ask = format!("{}-{ask}", install.namespace);
        let mut pane = rt
            .block_on(DaemonClient::new(address.to_path_buf()).attach(id))
            .unwrap();
        rt.block_on(pane.write_input(format!("{ask}\n").as_bytes()))
            .unwrap();
        let mut seen = String::new();
        rt.block_on(read_until(
            &mut pane,
            &mut seen,
            &format!("ASKED-{ask}"),
            FIRST_START,
        ));
        let log = install.kubectl_ok(&["-n", "dad-stub", "logs", "deployment/stub"]);
        let mut received: Vec<(String, String)> = log
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|line| {
                line["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with(&format!("/{ask}")))
            })
            .map(|line| {
                let host = line["host"].as_str().unwrap_or_default();
                (
                    host.split('.').next().unwrap().to_string(),
                    line["authorization"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect();
        received.sort();
        received
    };
    // With no credential for it and no permission, gitlab.example.com is a
    // blocked host: the stub receives nothing for it.
    let github_only = || vec![("github-com".to_string(), INJECTED.to_string())];

    let link = link_connection(&rt, &install);
    let kept = start(link.connect_address(), "kind055-before");
    assert_eq!(
        ask(link.connect_address(), &kept, "first"),
        github_only(),
        "before the change, only github.com is reached, with the credential"
    );
    drop(link);
    let chart = Path::new(env!("CARGO_MANIFEST_DIR")).join("charts/dot-agent-deck");
    let before = install.pod_uid();
    let mut args = prepend("cluster-deck", "credentials", &install.target_args());
    args.extend([
        "--credential".to_string(),
        format!("git:github.com={}", install.secret),
        "--credential".into(),
        format!("git:gitlab.example.com={}", install.secret),
        "--yes".into(),
        "--chart".into(),
        chart.display().to_string(),
    ]);
    let changed = install.cli(&args);
    let said = text(&changed);
    assert!(changed.status.success(), "{said}\n{}", install.deck_log());
    assert!(said.contains("until they are restarted"), "{said}");
    // No wait of the test's own: the command reports success only once the
    // new pod replaced the old one and runs.
    assert_ne!(
        install.pod_uid(),
        before,
        "changed credentials replaced the pod before the command said so"
    );
    let link = link_connection(&rt, &install);
    let address = link.connect_address().to_path_buf();
    let settings =
        repository::request(&address, serde_json::json!({"op":"get-substrate-settings"}));
    assert!(
        settings
            .to_string()
            .contains("credentials.git:gitlab.example.com"),
        "the deck lists the new credential: {settings}"
    );
    assert!(
        common::wait_until(BACK, || common::agent_records_on(&address)
            .iter()
            .any(|r| r.id == kept)),
        "the running agent comes back with the pod"
    );
    assert_eq!(
        ask(&address, &kept, "kept"),
        github_only(),
        "the running agent keeps the list it started with"
    );
    let fresh = start(&address, "kind055-after");
    assert_eq!(
        ask(&address, &fresh, "fresh"),
        ["github-com", "gitlab-example-com"].map(|host| (host.to_string(), INJECTED.to_string())),
        "an agent started after the change gets the new list"
    );
}

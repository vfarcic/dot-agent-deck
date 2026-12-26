#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662 M9d: the TUI's **Add a deck**, set up by hand, through a PTY
//! against a stand-in `kubectl` and a stand-in `helm`.

dot_agent_deck_test_harness::link!();

#[path = "support/cluster_reads.rs"]
mod cluster_reads;

use common::TuiDeck;
use spec::spec;
use std::os::unix::fs::PermissionsExt as _;

/// A made-up credential of a shape the token check knows.
const TOKEN: &str = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";

/// The stand-in `helm`: says its version, records every other call's
/// arguments in `helm-calls`, and "installs" the deck by copying the objects
/// in `after-helm/` into the pretend cluster.
const HELM: &str = r#"#!/bin/bash
dir="$(dirname "$0")/../cluster"
if [ "$1" = version ]; then echo "v3.16.2+g13654a5"; exit 0; fi
printf '%s\n' "$*" >> "$dir/helm-calls"
cp "$dir"/after-helm/* "$dir"/
echo "Release \"team-deck\" has been upgraded. Happy Helming!"
"#;

/// Scenario: In the TUI press A, then m for Set it up by hand, against a stand-in kubectl whose kubeconfig has the context kind-dev and a stand-in helm. The screen finds both tools and the context; a made-up key typed as the deck's name is refused on c without being drawn; with team-a and team-deck the check's lines appear; i without a size is refused for Agent CPU; with 2 CPU and 4Gi, i runs the check, prepare and helm as lines of progress, and helm is run with the deck's name, namespace and values file. The link the stand-in cannot open stops it at Add, and says so.
#[spec("cluster/setup/071")]
#[test]
fn setup_071_set_it_up_by_hand_checks_and_installs_through_the_tui() {
    let reads = cluster_reads::Reads::new();
    reads.set(
        "version",
        &serde_json::json!({
            "clientVersion": {"gitVersion": "v1.36.0"},
            "serverVersion": {"gitVersion": "v1.36.1"},
        })
        .to_string(),
    );
    reads.set("contexts", "kind-dev\nprod-eu\n");
    reads.set("current", "kind-dev\n");
    reads.allow_prepare();
    // What helm leaves in the cluster: the deck as the chart renders it.
    let after = reads.root.join("cluster/after-helm");
    std::fs::create_dir(&after).unwrap();
    let installed = cluster_reads::Reads::with_deck();
    for name in [
        "sets",
        "set",
        "pod",
        "secrets",
        "install",
        "secret-keys-anthropic",
        "secret-keys-github",
        "policy",
    ] {
        std::fs::copy(installed.root.join("cluster").join(name), after.join(name)).unwrap();
    }
    let helm = reads.root.join("bin/helm");
    std::fs::write(&helm, HELM).unwrap();
    std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755)).unwrap();

    let deck = TuiDeck::builder()
        .with_pty_size(140, 50)
        .with_env(
            "DOT_AGENT_DECK_KUBECTL",
            reads.root.join("bin/kubectl").to_str().unwrap(),
        )
        .with_env(
            "PATH",
            format!(
                "{}:{}",
                reads.root.join("bin").display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"A");
    deck.wait_for_string("Where should the new deck run?");
    deck.wait_for_string("Kubernetes cluster (Substrate)");
    deck.send_keys(b"m");
    deck.wait_until_grid("both tools and the context are found", |grid| {
        grid.contains("Deck name")
            && grid.contains("helm v3.16.2+g13654a5 found")
            && grid.contains("◀ kind-dev ▶")
    });

    // Rows: Kubeconfig, Cluster, Namespace, Deck name, Agent CPU, Agent memory.
    let edit = |text: &str| {
        deck.send_keys(b"\r\x15");
        deck.send_keys(text.as_bytes());
        deck.send_keys(b"\r");
    };
    deck.send_keys(b"\x1b[B\x1b[B\x1b[B");
    edit(TOKEN);
    deck.send_keys(b"c");
    deck.wait_until_grid("the key is refused for the deck's name", |grid| {
        grid.contains("credential") && grid.contains("✗")
    });
    let grid = deck.snapshot_grid();
    assert!(!grid.contains(TOKEN), "the key is never drawn:\n{grid}");
    assert!(
        !reads.calls().iter().any(|call| call.contains(TOKEN)),
        "nothing ran with it"
    );

    edit("team-deck");
    deck.send_keys(b"\x1b[A");
    edit("team-a");
    deck.send_keys(b"c");
    deck.wait_until_grid("the check's lines", |grid| {
        grid.contains("context kind-dev answers, running Kubernetes v1.36.1")
            && grid.contains("Storage")
    });

    deck.send_keys(b"i");
    deck.wait_until_grid("Install wants a size", |grid| {
        grid.contains("Agent CPU") && grid.contains("✗")
    });
    deck.send_keys(b"\x1b[B\x1b[B");
    edit("2");
    deck.send_keys(b"\x1b[B");
    edit("4Gi");
    deck.send_keys(b"i");
    deck.wait_until_grid("the install runs to the link and stops there", |grid| {
        grid.contains("Nothing after the failed step ran")
    });
    let grid = deck.snapshot_grid();
    for step in [
        "✓ Check the cluster",
        "✓ Prepare the namespace",
        "✓ Install the chart with helm",
        "✓ Wait for the deck to start",
        "✗ Add the deck on this computer",
    ] {
        assert!(grid.contains(step), "{step}:\n{grid}");
    }
    let helm_calls =
        std::fs::read_to_string(reads.root.join("cluster/helm-calls")).expect("helm ran");
    assert!(
        helm_calls.contains("install team-deck")
            && !helm_calls.contains("upgrade")
            && !helm_calls.contains("uninstall")
            && helm_calls.contains("--kube-context kind-dev")
            && helm_calls.contains("--namespace team-a")
            && helm_calls.contains("--values "),
        "{helm_calls}"
    );
    assert!(!helm_calls.contains(TOKEN));
    // Escape goes back to the settings, which keep what was typed.
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("back to the settings", |grid| {
        grid.contains("Deck name") && grid.contains("team-deck")
    });
}

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

/// Scenario: Ask a deck to start the agent that adds a deck in a cluster, once for each agent the picker offers, with that agent's option for running commands without asking (and Devin's mode also from the start's environment, Claude Code's whole-Bash allowance, and Codex's joined spelling). Each start is refused, naming the option by its usual spelling, and starts nothing; a program that is no agent the deck knows, given an option or not, and a start with no command are refused with a sentence of their own; the same start with a stand-in named claude, which carries no such option, is started. Pi has no such option, so there is nothing of its to refuse.
#[spec("cluster/setup/081")]
#[test]
fn setup_081_the_setup_agent_never_starts_with_a_blanket_approval_option() {
    let local = common::spawn_daemon_serve(None, "0");
    let start = |command: Option<&str>, env: &[(&str, &str)]| {
        let mut env: Vec<[&str; 2]> = env.iter().map(|(k, v)| [*k, *v]).collect();
        env.push(["DOT_AGENT_DECK_PANE_ID", "setup-081"]);
        repository::request(
            &local.attach_socket,
            serde_json::json!({
                "op": "start-agent",
                "command": command,
                "cwd": local.home,
                "rows": 24,
                "cols": 80,
                "display_name": "add a deck",
                "env": env,
                "authoring_kind": "add-cluster-deck",
            }),
        )
    };
    let offered: Vec<&str> = dot_agent_deck::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.default_command)
        .collect();
    for (agent, command, env, option) in [
        (
            "claude",
            "claude --dangerously-skip-permissions",
            &[][..],
            "--dangerously-skip-permissions",
        ),
        (
            "claude",
            "claude --permission-mode bypassPermissions",
            &[][..],
            "--permission-mode bypassPermissions",
        ),
        (
            "claude",
            "claude --allowedTools Bash",
            &[][..],
            "--allowedTools Bash",
        ),
        ("codex", "codex --yolo", &[][..], "--yolo"),
        (
            "codex",
            "codex -anever",
            &[][..],
            "--ask-for-approval never",
        ),
        (
            "codex",
            "codex -a never",
            &[][..],
            "--ask-for-approval never",
        ),
        ("opencode", "opencode --auto", &[][..], "--auto"),
        (
            "devin",
            "devin --permission-mode dangerous",
            &[][..],
            "--permission-mode dangerous",
        ),
        (
            "devin",
            "devin",
            &[("DEVIN_PERMISSION_MODE", "smart")][..],
            "DEVIN_PERMISSION_MODE=smart",
        ),
        ("agy", "agy --mode auto", &[][..], "--mode auto"),
    ] {
        assert!(offered.contains(&agent), "{agent} is offered");
        let reply = start(Some(command), env);
        assert_eq!(reply["ok"], false, "{command}: {reply}");
        let said = reply.to_string();
        assert!(
            said.contains(option) && said.contains("Nothing was started"),
            "{command}: {said}"
        );
    }
    // Every agent with a command is covered above, but Pi, which has no
    // option that skips its questions.
    for agent in offered {
        assert!(
            ["claude", "codex", "opencode", "devin", "agy", "pi"].contains(&agent),
            "a new agent needs its options here: {agent}"
        );
    }
    // A program that is no agent the deck knows is refused with a sentence of
    // its own: not as two commands, and without its words. So is a start with
    // no command, which would open the user's shell.
    for command in [
        Some("my-agent"),
        Some("my-agent --yolo"),
        Some("my-agent \"claude --permission-mode auto\""),
        Some("sh -c my-agent"),
        None,
    ] {
        let reply = start(command, &[]);
        assert_eq!(reply["ok"], false, "{command:?}: {reply}");
        let said = reply.to_string();
        assert!(
            said.contains("is not an agent DOT Deck knows")
                && said.contains("Nothing was started")
                && !said.contains("more than one command")
                && !said.contains("my-agent"),
            "{command:?}: {said}"
        );
    }
    assert!(
        local.agent_records().is_empty(),
        "no refused start left an agent: {:?}",
        local.agent_records()
    );
    // A stand-in named after an agent, whatever it runs.
    let bin = common::harness_tempdir().unwrap();
    let claude = bin.path().join("claude");
    std::fs::write(&claude, "#!/bin/sh\nexec cat\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let reply = start(claude.to_str(), &[]);
    assert_eq!(
        reply["ok"], true,
        "a command that keeps asking starts: {reply}"
    );
}

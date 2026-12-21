#![cfg(all(feature = "e2e", feature = "e2e-live"))]
#![cfg(unix)]

//! PRD #2662 M9d: the agent that adds a deck in a Kubernetes cluster, as a
//! user meets it. In the real TUI, Add a deck's first step starts a genuine
//! interactive Claude Haiku through **Other** (the command the user types),
//! with the `add-cluster-deck` brief; the user answers its questions in the
//! pane, holding the size back until it asks, and the agent prepares,
//! installs and registers a deck with a sentinel name in the developer KinD
//! cluster (`scripts/substrate-kind.sh up`). The test then plays the
//! Substrate owner, and a TUI connected to the new deck stops saying it waits
//! for the owner's step.
//!
//! Lane 2: it spends the developer's Claude credential on the agent, which
//! runs on this computer. The deck in the cluster gets only the cluster's
//! dummy git Secret (`scripts/substrate-kind.sh secret --dummy`); no model
//! key goes into the cluster. The install helper's cleanup
//! (`tests/support/cluster_install.rs`) removes the Helm release, this run's
//! namespace, the deck's actors and the cluster-wide entries the install and
//! the owner's step add (the router allow-list, the credential policy, the
//! roles in `ate-system`); the deck list the agent writes is in the test's
//! own HOME. A command the agent runs beyond those is not the cleanup's to
//! undo. Without
//! the cluster, its fixtures or a Claude credential the test prints `SKIP:`
//! and returns; `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` turns that into a failure.
//!
//! The start command's allow rules give `Bash` only to the deck's own CLI,
//! `kubectl` and `helm`, and the test's own HOME holds no Claude Code setting
//! that adds one; settings outside that HOME (a managed policy on this
//! computer, say) are not the test's to control. A command no allow rule
//! covers stops at Claude Code's prompt, which no one answers. The agent runs
//! with the KinD cluster's admin context: this is no sandbox against a
//! command it chose to run there.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_kind.rs"]
#[allow(dead_code)]
mod substrate_kind;

#[path = "support/cluster_install.rs"]
#[allow(dead_code)]
mod cluster_install;

#[path = "support/cluster_terminal.rs"]
#[allow(dead_code)]
mod cluster_terminal;

#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cluster_install::Install;
use cluster_terminal::Terminal;
use common::{EventSub, TuiDeck};
use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, path_beside};
use dot_agent_deck::cluster_setup::readiness::WAITING_FOR_OWNER;
use dot_agent_deck::inbox::StateName;
use dot_agent_deck::substrate::credential_list::CredentialList;
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
/// Where a step waits for the agent: a model round trip on a loaded box.
const AGENT_WAIT: Duration = Duration::from_secs(240);
/// How long the agent gets, after the size, to prepare, run `helm`, wait for
/// the deck's pod and register it: a first pull of the deck's image included.
const INSTALL_WAIT: Duration = Duration::from_secs(600);
/// How long a connected TUI may take to show the deck and its readiness.
const SHOWN: Duration = Duration::from_secs(120);
/// How long the readiness line may take to clear after the owner's step:
/// the TUI asks again every minute.
const READY_WAIT: Duration = Duration::from_secs(240);
/// The deck's lifetime: longer than nextest's allowance for this test
/// (`.config/nextest.toml`), so a slow phase fails on its own wait first.
const DECK_LIFETIME_SECS: &str = "1980";

/// The checkout's chart, which `prepare --chart` takes in place of a
/// release's.
fn chart() -> PathBuf {
    let chart = Path::new(env!("CARGO_MANIFEST_DIR")).join("charts/dot-agent-deck");
    assert!(
        chart.join("Chart.yaml").is_file(),
        "the checkout holds charts/dot-agent-deck"
    );
    chart
}

/// The deck list the TUI's HOME holds, where the agent's `remote add` writes.
fn remotes(deck: &TuiDeck) -> PathBuf {
    deck.home_dir().join(".config/dot-agent-deck/remotes.toml")
}

/// The TUI's registry entry for `name`, once the agent registered it.
fn registered(deck: &TuiDeck, name: &str) -> Option<ClusterDeckEntry> {
    ClusterDecksFile::load(&path_beside(&remotes(deck)))
        .ok()?
        .find(name)
        .cloned()
}

/// The `add-cluster-deck` agent's id and pane identity.
fn setup_agent(deck: &TuiDeck) -> Option<(String, String)> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| {
            serde_json::to_value(record)
                .is_ok_and(|value| value["authoring_kind"] == "add-cluster-deck")
        })
        .and_then(|record| Some((record.id.clone(), record.pane_id_env.clone()?)))
}

fn diagnostics(deck: &TuiDeck, install: &Install, agent: &str) -> String {
    let objects = install.kubectl(&["-n", &install.namespace, "get", "all,secrets", "-o", "name"]);
    format!(
        "=== agent pane ===\n{}\n=== deck grid ===\n{}\n=== cluster decks here ===\n{}\n=== namespace {} ===\n{}{}",
        common::pane_search_key_on(deck.attach_socket_path(), agent),
        deck.snapshot_grid(),
        std::fs::read_to_string(path_beside(&remotes(deck))).unwrap_or_default(),
        install.namespace,
        String::from_utf8_lossy(&objects.stdout),
        String::from_utf8_lossy(&objects.stderr),
    )
}

/// How often the agent's pane names the size: `size`, `cpu` or `memory`,
/// none of which the user's first answer holds.
fn size_words(deck: &TuiDeck, agent: &str) -> usize {
    let pane = common::pane_search_key_on(deck.attach_socket_path(), agent).to_lowercase();
    ["size", "cpu", "memory"]
        .iter()
        .map(|word| pane.matches(word).count())
        .sum()
}

/// Wait until `done` holds, answering the agent the way a user would when it
/// goes quiet first (it may stop to confirm): at most three `nudge`s, each
/// ending in its own `[<label>-<n>]` probe.
fn wait_nudging(
    deck: &TuiDeck,
    events: &EventSub,
    agent: &str,
    budget: Duration,
    nudge: &str,
    label: &str,
    done: impl Fn() -> bool,
) -> bool {
    let socket = deck.attach_socket_path().to_path_buf();
    let deadline = Instant::now() + common::load_scaled(budget);
    let mut nudges = 0;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        let quiet = common::wait_until_panes_settled(
            &socket,
            &[agent.to_string()],
            Duration::from_secs(30),
            Duration::from_secs(1),
            Duration::from_secs(45),
        );
        if quiet && !done() && nudges < 3 {
            nudges += 1;
            eprintln!("cluster setup agent went quiet before {label}; nudge {nudges}");
            let probe = format!("[{label}-{nudges}]");
            deck.submit_claude_prompt(events, agent, &format!("{nudge} {probe}"), &probe);
        }
    }
}

/// Scenario: Start the real TUI with the KinD cluster's kubeconfig, press `A`, keep Kubernetes cluster (Substrate), choose Other and type the command that starts interactive Claude Haiku. Once it has read its brief and asked, answer with the context, a namespace of the test's own, a sentinel deck name, the dummy git Secret and the helm route, but no size: it asks for the size, and only after `1 CPU and 2Gi` does it prepare, install with helm and run `remote add --kubernetes`.
/// The new deck is registered on this computer with that size; a TUI connected to it says it waits for the Substrate owner's step, and once the test runs the owner's commands that line goes away and `substrate test --deck` passes.
#[spec("substrate/live/010")]
#[test]
fn live_010_haiku_sets_up_a_deck_in_kind_from_the_tui() {
    skip_unless!(common::check_claude_available());
    let nonce = format!("{:x}", std::process::id());
    let name = format!("live010-{nonce}");
    // Before the deck starts a thread: the helper points this process's
    // kubectl and runtime directory at the cluster's.
    let Some(mut install) = Install::empty("live010", &name) else {
        return;
    };
    let cluster = &install.cluster;
    let bin = cluster.kubeconfig.parent().unwrap().join("bin");
    let images = install.images_values();

    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_imported_claude_credentials()
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), common::path_with_binary_dir()),
        )
        .with_env("KUBECONFIG", cluster.kubeconfig.to_str().unwrap())
        .with_env(
            dot_agent_deck::cluster_link::kubectl::KUBECTL_ENV,
            bin.join("kubectl").to_str().unwrap(),
        )
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", DECK_LIFETIME_SECS)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    assert!(
        registered(&deck, &name).is_none(),
        "nothing is registered yet"
    );

    // Add a deck starts the agent in HOME, so that is the folder Claude must
    // already trust.
    let cwd = deck.home_dir().to_path_buf();
    let mut trust_paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !trust_paths.contains(&canonical) {
            trust_paths.push(canonical);
        }
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_paths)
        .expect("seed Claude onboarding and per-folder trust");
    let events = deck.subscribe_events();

    // Add a deck's first step, as a user meets it: the cluster is chosen;
    // Left from the first agent reaches Other, and Enter there types the
    // command. The allow rules are scoped, so the deck's check of options
    // that skip the agent's questions lets it start. `AskUserQuestion` is
    // withheld so Haiku asks in the conversation, where typed answers land.
    deck.send_keys(b"A");
    assert!(
        deck.wait_for_grid_string_within("Where should the new deck run?", SHOWN),
        "A opens Add a deck; grid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.snapshot_grid()
            .contains("(•) Kubernetes cluster (Substrate)"),
        "the cluster is chosen; grid:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\x1b[D");
    assert!(
        deck.wait_for_grid_string_within("Other (Enter types the command)", SHOWN),
        "Left reaches Other; grid:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\r");
    assert!(
        deck.wait_for_grid_string_within("Command:", SHOWN),
        "Enter on Other opens the command's edit; grid:\n{}",
        deck.snapshot_grid()
    );
    let command = format!(
        "claude --model {HAIKU_MODEL} --disallowedTools AskUserQuestion --allowedTools 'Bash({deck_bin}:*)' 'Bash(dot-agent-deck:*)' 'Bash(kubectl:*)' 'Bash(helm:*)' Read",
        deck_bin = common::contained_deck_binary().display(),
    );
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r");

    assert!(
        common::wait_until(common::load_scaled(AGENT_WAIT), || setup_agent(&deck)
            .is_some()),
        "Other's Enter must start the add-cluster-deck agent; grid:\n{}",
        deck.snapshot_grid()
    );
    let (agent, pane) = setup_agent(&deck).unwrap();
    assert!(
        deck.wait_for_grid_string_within("Claude Code v", common::load_scaled(AGENT_WAIT)),
        "the genuine interactive Claude UI must render in the agent's pane; grid:\n{}",
        deck.snapshot_grid()
    );

    // The brief reaches the agent through its inbox; wait until Haiku took
    // it, then until it is quiet, which is Haiku asking the user.
    let socket = deck.attach_socket_path().to_path_buf();
    let taken = common::wait_until(common::load_scaled(AGENT_WAIT), || {
        inbox_view::messages(&socket, &pane).iter().any(|m| {
            m.text
                .as_deref()
                .is_some_and(|t| t.contains("cluster-deck") && t.contains("remote add"))
                && m.state != StateName::Queued
        })
    });
    assert!(
        taken,
        "interactive Haiku must take the cluster brief from its inbox\n{}",
        diagnostics(&deck, &install, &agent)
    );
    assert!(
        common::wait_until_panes_settled(
            &socket,
            std::slice::from_ref(&agent),
            Duration::from_secs(5),
            Duration::from_secs(8),
            common::load_scaled(AGENT_WAIT),
        ),
        "Haiku must finish reading the brief and wait for the user\n{}",
        diagnostics(&deck, &install, &agent)
    );
    let asked = common::pane_search_key_on(&socket, &agent).to_lowercase();
    assert!(
        asked.contains("cluster") || asked.contains("context"),
        "the briefed agent must ask which cluster before doing anything\n{}",
        diagnostics(&deck, &install, &agent)
    );

    // Everything but the size. The deck name is the probe: unique,
    // space-free and on screen nowhere until this answer is typed.
    let answer = format!(
        "Use the cluster of context {context}, which the kubeconfig in KUBECONFIG holds. Put the deck in namespace {namespace} and name it {name}. Its agents need one credential: git for github.com, in the existing Secret {secret}; no model credential. Install it with the helm command prepare prints, not GitOps. This cluster's Substrate is built from source, so its version cannot be read: pass --allow-unknown-substrate-version to prepare. Pass --chart {chart} to prepare, and add --values {images} at the end of the helm command it prints. I am not the Substrate owner: someone else does that step, so stop after remote add and tell me the owner's command. You have my OK for each command this install needs.",
        context = cluster.context,
        namespace = install.namespace,
        secret = install.secret,
        chart = chart().display(),
        images = images.display(),
    );
    assert!(
        !["size", "cpu", "memory"]
            .iter()
            .any(|word| answer.to_lowercase().contains(word)),
        "the first answer names no size"
    );
    let before = size_words(&deck, &agent);
    deck.submit_claude_prompt(&events, &agent, &answer, &name);
    assert!(
        common::wait_until_panes_settled(
            &socket,
            std::slice::from_ref(&agent),
            Duration::from_secs(20),
            Duration::from_secs(1),
            common::load_scaled(AGENT_WAIT),
        ),
        "Haiku must stop to ask for what is missing\n{}",
        diagnostics(&deck, &install, &agent)
    );
    assert!(
        size_words(&deck, &agent) > before,
        "the agent must ask for the agents' size before it prepares\n{}",
        diagnostics(&deck, &install, &agent)
    );
    let namespace = install.kubectl(&["get", "namespace", &install.namespace]);
    assert!(
        !namespace.status.success(),
        "nothing is written before the size is known: the namespace exists already\n{}",
        diagnostics(&deck, &install, &agent)
    );

    let probe = "[size]";
    deck.submit_claude_prompt(
        &events,
        &agent,
        &format!("Give each agent 1 CPU and 2Gi of memory. Go ahead now, without asking me again. {probe}"),
        probe,
    );
    let installed = wait_nudging(
        &deck,
        &events,
        &agent,
        INSTALL_WAIT,
        &format!("Yes, go ahead: prepare, install and remote add {name} now."),
        "install",
        || registered(&deck, &name).is_some(),
    );
    assert!(
        installed,
        "the agent must prepare, install and register {name} with remote add --kubernetes\n{}",
        diagnostics(&deck, &install, &agent)
    );
    let entry = registered(&deck, &name).unwrap();
    install.adopt(&entry.id);
    assert_eq!(entry.namespace, install.namespace, "{entry:?}");
    assert_eq!(entry.context, install.cluster.context, "{entry:?}");

    // The size the user gave is the deck's own.
    let shown = deck.run_deck_cli(
        deck.home_dir(),
        &["substrate", "show", "--json", "--deck", &name],
    );
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap_or_else(|_| {
        panic!(
            "substrate show --deck {name}: {}",
            String::from_utf8_lossy(&shown.stderr)
        )
    });
    let value = |key: &str| {
        shown["entries"]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry["key"] == key))
            .map(|entry| entry["value"].clone())
    };
    assert_eq!(value("size.cpu"), Some(serde_json::json!("1")), "{shown}");
    assert_eq!(
        value("size.memory"),
        Some(serde_json::json!("2Gi")),
        "{shown}"
    );

    // A TUI connected to the new deck, as `dot-agent-deck connect` opens it:
    // until the owner's step it says it waits for it.
    let home = deck.home_dir();
    let mut env = install.env();
    for (key, value) in [
        ("HOME", home.display().to_string()),
        (
            "XDG_CONFIG_HOME",
            home.join(".config").display().to_string(),
        ),
        (
            "DOT_AGENT_DECK_REMOTES",
            remotes(&deck).display().to_string(),
        ),
        (
            "KUBECONFIG",
            install.cluster.kubeconfig.display().to_string(),
        ),
        (
            dot_agent_deck::cluster_link::kubectl::KUBECTL_ENV,
            bin.join("kubectl").display().to_string(),
        ),
    ] {
        env.retain(|(k, _)| k != key);
        env.push((key.to_string(), value));
    }
    let connected = Terminal::new(&["connect", &name], &env, home);
    connected.wait("No active agents", common::load_scaled(SHOWN));
    connected.wait(WAITING_FOR_OWNER, common::load_scaled(SHOWN));

    // The Substrate owner's step, which the agent left to its owner.
    let namespaces = CredentialList::from_flags(&[format!("git:github.com={}", install.secret)])
        .unwrap()
        .namespaces();
    install.owner_step(&namespaces);

    assert!(
        common::wait_until(common::load_scaled(READY_WAIT), || !connected
            .screen()
            .contains(WAITING_FOR_OWNER)),
        "once the owner's step is done the connected TUI stops waiting for it:\n{}",
        connected.screen()
    );
    let tested = deck.run_deck_cli(deck.home_dir(), &["substrate", "test", "--deck", &name]);
    assert!(
        tested.status.success(),
        "the deck the agent installed is ready: {}{}",
        String::from_utf8_lossy(&tested.stdout),
        String::from_utf8_lossy(&tested.stderr)
    );
}

//! PRD #2662 M9b, `substrate/kind/032`: the desktop app's backend opening a
//! deck installed into the developer KinD cluster, through its own path:
//! the cluster-deck list read from the registry as the app reads it at
//! start, the selection, [`crate::endpoint_tunnels::EndpointTunnels`]'
//! lease (its supervised `kubectl port-forward`), `DaemonLinks`' trusted
//! link, the Substrate settings action and the start and stop actions. And
//! PRD #2662 M9e, `substrate/kind/056`: the app removing such a deck.
//!
//! The deck is installed as a person installs one, by the root crate's
//! `tests/support/cluster_install.rs`, included here by path beside
//! [`common`] and [`substrate_kind`], which stand in for the root test
//! harness's. The tests run only where `DAD_SUBSTRATE_KIND_KUBECONFIG` names
//! the cluster (`scripts/substrate-kind.sh up`); elsewhere each prints `SKIP:`
//! and returns, unless `DOT_AGENT_DECK_REQUIRE_REAL_E2E` asks for a failure.
//! Its client commands are the root crate's built binary,
//! `target/debug/dot-agent-deck`.

/// What `cluster_install.rs` takes from the root test harness.
mod common {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::time::Duration;

    /// No credential in this process or what it starts.
    pub fn dummy_credentials_only() {
        // SAFETY: called before the test starts a thread, in a test nextest
        // runs alone in its process.
        unsafe {
            std::env::set_var("DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE", "/dev/null");
            for name in [
                "CLAUDE_CODE_OAUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "GEMINI_API_KEY",
                "GITHUB_TOKEN",
                "GH_TOKEN",
            ] {
                std::env::remove_var(name);
            }
        }
    }

    pub fn require_real_e2e() -> bool {
        std::env::var("DOT_AGENT_DECK_REQUIRE_REAL_E2E").is_ok_and(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false" | "no" | "off"
            )
        })
    }

    /// This process's directory for the test's files: short, since the
    /// client's link sockets go under it, and on disk.
    pub fn harness_temp_root() -> &'static Path {
        static ROOT: OnceLock<PathBuf> = OnceLock::new();
        ROOT.get_or_init(|| {
            // SAFETY: getuid cannot fail.
            let uid = unsafe { libc::getuid() };
            let root = PathBuf::from(format!(
                "/var/tmp/dad-desktop-kind-{uid}/{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&root).unwrap();
            root
        })
    }

    pub fn harness_tempdir() -> std::io::Result<tempfile::TempDir> {
        tempfile::Builder::new().tempdir_in(harness_temp_root())
    }

    /// The root crate's build of `dot-agent-deck`.
    pub fn contained_deck_binary() -> &'static Path {
        static BINARY: OnceLock<PathBuf> = OnceLock::new();
        BINARY.get_or_init(|| {
            let target = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
            target.join("debug/dot-agent-deck")
        })
    }

    /// Poll `ready` every 50 ms for up to `limit`.
    pub fn wait_until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            if ready() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// What `cluster_install.rs` takes from the root tests' KinD support.
mod substrate_kind {
    use std::path::{Path, PathBuf};

    pub struct KindCluster {
        pub kubeconfig: PathBuf,
        pub context: String,
        pub env_file: PathBuf,
    }

    /// The cluster `DAD_SUBSTRATE_KIND_KUBECONFIG` points at, found as the
    /// root tests find it: the script's env file beside the kubeconfig that
    /// names it.
    pub fn kind_cluster() -> Option<KindCluster> {
        let given = PathBuf::from(std::env::var("DAD_SUBSTRATE_KIND_KUBECONFIG").ok()?);
        let kubeconfig = given.canonicalize().unwrap_or(given);
        let same = |a: &Path| a.canonicalize().is_ok_and(|a| a == kubeconfig);
        let env_file = std::fs::read_dir(kubeconfig.parent()?)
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
                    .any(|(k, v)| k == "DAD_SUBSTRATE_KIND_KUBECONFIG" && same(Path::new(v)))
            })?;
        let context = read_env(&env_file)
            .into_iter()
            .find(|(k, _)| k == "DAD_SUBSTRATE_KIND_CONTEXT")?
            .1;
        Some(KindCluster {
            kubeconfig,
            context,
            env_file,
        })
    }

    pub fn read_env(path: &Path) -> Vec<(String, String)> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect()
    }
}

#[path = "../../../tests/support/cluster_install.rs"]
#[allow(dead_code)]
mod cluster_install;

use std::time::Duration;

use cluster_install::*;
use dot_agent_deck::daemon_client::{Endpoint, GatedQuery};
use dot_agent_deck::substrate::repository::{RepositoryAnswer, RepositorySource};
use dot_agent_deck::substrate::settings::SizeSettings;

/// A stand-in agent that prints the cloned file and `ready`, and answers each
/// line it reads.
fn answering(ready: &str) -> String {
    format!(
        "stty -echo; printf 'CLONED:'; cat pushed.txt; printf '\\n{ready}\\n'; while IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done"
    )
}

/// This process's directory for the test's files, removed when it goes.
struct TempRoot;
impl Drop for TempRoot {
    fn drop(&mut self) {
        if substrate_kind::kind_cluster().is_some() {
            let _ = std::fs::remove_dir_all(common::harness_temp_root());
        }
    }
}

/// A deck installed on KinD and registered with `remote add --kubernetes`,
/// listed and selected by the app as it does at start. The install goes
/// first, before the directory its own directories are in.
struct Opened {
    install: Install,
    deck: dot_agent_deck::cluster_link::registry::ClusterDeckEntry,
    runtime: tokio::runtime::Runtime,
    _root: TempRoot,
    _decks: std::sync::MutexGuard<'static, ()>,
    _selection: tokio::sync::MutexGuard<'static, ()>,
}

impl Opened {
    /// `None`, having said so, where the cluster or the built binary is not
    /// there. The process environment is set before the runtime starts its
    /// threads: by the install, and for the registry here.
    fn new(tag: &str) -> Option<Self> {
        let selection = crate::dto::SELECTION_LOCK.blocking_lock();
        let decks = crate::cluster_decks::tests::LIST
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let root = TempRoot;
        if substrate_kind::kind_cluster().is_some() && !common::contained_deck_binary().is_file() {
            skip(&format!(
                "{} is not built (cargo build --bin dot-agent-deck)",
                common::contained_deck_binary().display()
            ));
            return None;
        }
        let install = Install::first(tag, None)?;
        // SAFETY: set before this test starts a thread of its own (the
        // runtime is built after it), in a test nextest runs alone in its
        // process.
        unsafe { std::env::set_var("DOT_AGENT_DECK_REMOTES", install.remotes()) };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let added = install.remote_add();
        assert!(
            added.status.success(),
            "remote add --kubernetes: {}\n{}",
            text(&added),
            install.deck_log()
        );

        // The app's own reading of the registry, and its selection.
        crate::cluster_decks::load_at_start();
        let deck = crate::cluster_decks::current()
            .into_iter()
            .find(|deck| deck.name == install.name)
            .expect("the desktop lists the registered deck");
        assert_eq!(deck.id, install.id);
        let id = crate::cluster_decks::ClusterDeckId::of(&deck);
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings {
            endpoints: Some(crate::settings::EndpointSettings {
                remote: Vec::new(),
                selection: crate::settings::Selection::Cluster(id),
            }),
            ..crate::settings::DesktopSettings::default()
        });
        Some(Self {
            install,
            deck,
            runtime,
            _root: root,
            _decks: decks,
            _selection: selection,
        })
    }

    fn close(&self, state: &crate::terminal::DesktopState) {
        self.runtime.block_on(state.tunnels.close_all());
        crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
        crate::cluster_decks::set(Vec::new());
    }
}

/// The New agent dialog's request for a stand-in agent that says `ready`.
fn start_request(name: &str, ready: &str) -> crate::StartAgentRequest {
    crate::StartAgentRequest {
        command: Some(format!("env sh -c {}", quote(&answering(ready)))),
        cwd: None,
        display_name: Some(name.into()),
        rows: Some(40),
        cols: Some(160),
        authoring_kind: None,
        repository: Some(RepositorySource {
            url: REPOSITORY.into(),
            branch: Some("main".into()),
            subdirectory: None,
            ..Default::default()
        }),
        whats_new_seed: None,
    }
}

/// `request` as the dialog sends it once a person pressed Start in the
/// review: the deck read the repository, the person approved what it showed,
/// and the start names what the deck prepared.
async fn reviewed(
    state: &crate::terminal::DesktopState,
    wire: &str,
    mut request: crate::StartAgentRequest,
) -> Result<crate::StartAgentRequest, String> {
    let scope = crate::dto::DeckScope::resolve(Some(wire))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    let from = request.repository.clone().expect("a repository");
    let command = request.command.clone();
    let found = daemon
        .client
        .resolve_repository(from.clone(), command.clone(), None)
        .await
        .map_err(|e| format!("the reading: {e}"))?;
    let GatedQuery::Answered(found) = found else {
        return Err("the deck cannot read a repository".into());
    };
    let size = SizeSettings {
        cpu: Some("500m".into()),
        memory: Some("1Gi".into()),
        image: None,
    };
    let found = dot_agent_deck::substrate::repository_review::all_with_size(found, &size)?;
    let agent = command.map(|command| (command, None));
    let answer = daemon
        .client
        .prepare_repository_start(
            from,
            found.commit,
            &found.starts[0],
            agent,
            None,
            true,
            None,
            None,
        )
        .await
        .map_err(|e| format!("the approval: {e}"))?;
    let GatedQuery::Answered(RepositoryAnswer::Prepared(prepared)) = answer else {
        return Err("the approved start was not prepared".into());
    };
    if let Some(repository) = &mut request.repository {
        repository.prepared = Some(prepared.prepared);
    }
    Ok(request)
}

/// Scenario: Install a deck on KinD as a person does and register it with `remote add --kubernetes`. The desktop's backend reads the registry as the app does at start, selects the deck, and through its own lease on the deck and its own actions saves a default size, approves an agent from the stub repository and starts it; its output shows the cloned file and answers a typed line through the same lease. The stop action then stops it, and the deck lists no agent.
#[spec::spec("substrate/kind/032")]
#[test]
fn kind_032_the_desktop_backend_opens_a_cluster_deck_and_starts_an_agent() {
    let Some(opened) = Opened::new("kind032") else {
        return;
    };
    let install = &opened.install;
    let runtime = &opened.runtime;
    let endpoint = Endpoint::Cluster(opened.deck.clone());
    let wire = crate::dto::deck_wire_id(&endpoint);
    let state = crate::terminal::DesktopState::default();

    let outcome = runtime.block_on(async {
        // The Substrate panel's save, as `substrate_set` makes it.
        let scope = crate::dto::DeckScope::resolve(Some(&wire))?;
        let daemon = state.daemon.trusted(scope.endpoint()).await?;
        daemon.require_compatible()?;
        match crate::substrate::set(&daemon.client, "size.cpu", "500m").await? {
            crate::substrate::SubstrateReply::Answered { .. } => {}
            _ => return Err("the deck did not save size.cpu".to_string()),
        }
        drop(daemon);

        // The New agent dialog's review and start.
        let request = reviewed(&state, &wire, start_request("kind032", "KIND032-READY")).await?;
        let started = crate::start_agent_action(&state, &wire, request).await?;
        if started.scope.identity() != endpoint.identity() {
            return Err("the start landed on another deck".into());
        }
        if state.tunnels.held().await != 1 {
            return Err("the backend holds no lease on the cluster deck".into());
        }

        // Its terminal, through the same lease.
        let lease = state
            .tunnels
            .acquire(&endpoint)
            .await
            .map_err(|e| format!("the lease: {e:?}"))?;
        let client = lease.client()?;
        let mut pane = client
            .attach(&started.agent_id)
            .await
            .map_err(|e| e.to_string())?;
        let mut seen = String::new();
        read_until(&mut pane, &mut seen, "KIND032-READY", FIRST_START).await;
        if !seen.contains("CLONED:pushed") {
            return Err(format!("the agent shows no clone:\n{seen}"));
        }
        pane.write_input(b"typed-on-the-desktop\r")
            .await
            .map_err(|e| e.to_string())?;
        read_until(
            &mut pane,
            &mut seen,
            "ANSWER:typed-on-the-desktop",
            Duration::from_secs(60),
        )
        .await;
        drop(pane);

        // The card's Stop.
        crate::stop_agent_action(
            &state,
            &wire,
            &started.agent_id,
            &started.incarnation,
            false,
        )
        .await?;
        let gone = tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                match client.list_agents().await {
                    Ok(records) if records.is_empty() => return,
                    _ => tokio::time::sleep(Duration::from_millis(500)).await,
                }
            }
        })
        .await;
        if gone.is_err() {
            return Err("the stopped agent is still listed".into());
        }
        Ok::<_, String>(())
    });
    opened.close(&state);
    outcome.unwrap_or_else(|why| panic!("{why}\n{}", install.deck_log()));
}

/// Scenario: Install a deck on KinD as a person does, register it and start an agent on it through the desktop's backend. Remove deck's question counts the agent; confirmed, it shows each step done, leaves no sandbox in the deck's atespace and no template, so that the atespace can be deleted, uninstalls the deck and takes it off this computer's list.
#[spec::spec("substrate/kind/056")]
#[test]
fn kind_056_the_desktop_backend_removes_a_cluster_deck() {
    use crate::cluster_setup::{ManageRequest, manage_now, question_of};
    use dot_agent_deck::cluster_link::registry::{ClusterDecksFile, default_path};
    use dot_agent_deck::cluster_setup::manage;

    let Some(opened) = Opened::new("kind056") else {
        return;
    };
    let install = &opened.install;
    let wire = crate::dto::deck_wire_id(&Endpoint::Cluster(opened.deck.clone()));
    let state = crate::terminal::DesktopState::default();
    let started = opened.runtime.block_on(async {
        let request = reviewed(&state, &wire, start_request("kind056", "KIND056-READY")).await?;
        crate::start_agent_action(&state, &wire, request).await
    });
    opened.close(&state);
    if let Err(why) = started {
        panic!("{why}\n{}", install.deck_log());
    }

    let programs = manage::Programs {
        helm: substrate_kind::kind_cluster()
            .and_then(|cluster| Some(cluster.kubeconfig.parent()?.join("bin/helm")))
            .expect("the cluster is still there")
            .into(),
        ..manage::Programs::this_computer()
    };
    let decks = || ClusterDecksFile::load(&default_path()).unwrap().decks;
    // The commands' own work, less the webview check and the question
    // whether an agent's pane asks, which this test may run in.
    let run = |request: ManageRequest| {
        let mut lines = Vec::new();
        let done = manage_now(
            request,
            &decks(),
            || false,
            &programs,
            &install.remotes(),
            &mut |entry| manage::ask_deck(entry, false),
            &mut |line| lines.push(line),
        )
        .unwrap_or_else(|why| panic!("{why}\n{}", install.deck_log()));
        (lines, done)
    };

    let actors = || -> Vec<serde_json::Value> {
        let out = install.ate(&["get", "actors", "-a", &install.atespace(), "-o", "json"]);
        let listed: serde_json::Value = serde_json::from_str(&out)
            .unwrap_or_else(|e| panic!("kubectl ate lists the actors as JSON ({e}): {out}"));
        listed["actors"].as_array().cloned().unwrap_or_default()
    };
    assert!(!actors().is_empty(), "the agent has a sandbox to delete");
    let remove = |selection: &str| ManageRequest::Remove {
        selection: selection.into(),
    };
    let question = question_of(remove(&wire), &decks(), manage::agent_count).unwrap();
    assert_eq!(
        question.warning,
        manage::remove_confirmation(&install.name, Some(1))
    );
    // What runs names the deck as the question did, as the dialog does.
    let (lines, removed) = run(remove(&question.selections[0]));
    assert!(
        removed.ok && removed.forgotten,
        "{lines:?} {removed:?}\n{}",
        install.deck_log()
    );
    assert_eq!(lines.len(), 4, "each step is shown: {lines:?}");
    assert!(lines.iter().all(|line| line.starts_with("✓ ")), "{lines:?}");
    let left = actors();
    assert!(left.is_empty(), "no sandbox is left: {left:?}");
    // Substrate refuses this while a sandbox or a template is in it.
    install.ate(&["delete", "atespace", &install.atespace()]);
    let workload = install.kubectl(&[
        "-n",
        &install.namespace,
        "get",
        "statefulset",
        &install.workload(),
    ]);
    assert!(!workload.status.success(), "the deck is uninstalled");
    assert!(decks().is_empty(), "the deck is off this computer's list");
}

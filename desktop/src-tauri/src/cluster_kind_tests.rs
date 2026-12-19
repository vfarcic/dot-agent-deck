//! PRD #2662 M9b, `substrate/kind/032`: the desktop app's backend opening a
//! deck installed into the developer KinD cluster, through its own path:
//! the cluster-deck list read from the registry as the app reads it at
//! start, the selection, [`crate::endpoint_tunnels::EndpointTunnels`]'
//! lease (its supervised `kubectl port-forward`), `DaemonLinks`' trusted
//! link, the Substrate settings action and the start and stop actions.
//!
//! The deck is installed as a person installs one, by the root crate's
//! `tests/support/cluster_install.rs`, included here by path beside
//! [`common`] and [`substrate_kind`], which stand in for the root test
//! harness's. The test runs only where `DAD_SUBSTRATE_KIND_KUBECONFIG` names
//! the cluster (`scripts/substrate-kind.sh up`); elsewhere it prints `SKIP:`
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
use dot_agent_deck::daemon_client::Endpoint;
use dot_agent_deck::substrate::repository::RepositorySource;
use dot_agent_deck::substrate::settings::SizeSettings;

/// A stand-in agent that prints the cloned file and `ready`, and answers each
/// line it reads.
fn answering(ready: &str) -> String {
    format!(
        "stty -echo; printf 'CLONED:'; cat pushed.txt; printf '\\n{ready}\\n'; while IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done"
    )
}

/// Scenario: Install a deck on KinD as a person does and register it with `remote add --kubernetes`. The desktop's backend reads the registry as the app does at start, selects the deck, and through its own lease on the deck and its own actions sets the dummy git Secret and starts an agent from the stub repository, whose output shows the cloned file and answers a typed line through the same lease. The stop action then stops it, and the deck lists no agent.
#[spec::spec("substrate/kind/032")]
#[test]
#[allow(
    clippy::await_holding_lock,
    reason = "the cluster-deck list's test lock only keeps tests in one process from sharing the list; nothing this test awaits takes it"
)]
fn kind_032_the_desktop_backend_opens_a_cluster_deck_and_starts_an_agent() {
    // The process environment is set before the runtime below starts its
    // threads: by the install, and for the registry here.
    let _selection = crate::dto::SELECTION_LOCK.blocking_lock();
    let _decks = crate::cluster_decks::tests::LIST
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    // Declared before the install, so it goes after the install's own
    // directories: this process's directory for the test's files.
    struct TempRoot;
    impl Drop for TempRoot {
        fn drop(&mut self) {
            if substrate_kind::kind_cluster().is_some() {
                let _ = std::fs::remove_dir_all(common::harness_temp_root());
            }
        }
    }
    let _root = TempRoot;
    if substrate_kind::kind_cluster().is_some() && !common::contained_deck_binary().is_file() {
        return skip(&format!(
            "{} is not built (cargo build --bin dot-agent-deck)",
            common::contained_deck_binary().display()
        ));
    }
    let Some(install) = Install::first("kind032", None) else {
        return;
    };
    // SAFETY: set before this test starts a thread of its own (the runtime
    // is built after it), in a test nextest runs alone in its process.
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
    let id = crate::cluster_decks::endpoint_id(&deck).expect("a deck id is an endpoint id");
    crate::dto::apply_settings_selection(&crate::settings::DesktopSettings {
        endpoints: Some(crate::settings::EndpointSettings {
            remote: Vec::new(),
            selection: crate::settings::Selection::One(id),
        }),
        ..crate::settings::DesktopSettings::default()
    });
    let endpoint = Endpoint::Cluster(deck);
    let wire = crate::dto::deck_wire_id(&endpoint);
    let state = crate::terminal::DesktopState::default();

    let outcome = runtime.block_on(async {
        // The Substrate panel's save, as `substrate_set` makes it.
        let scope = crate::dto::DeckScope::resolve(Some(&wire))?;
        let daemon = state.daemon.trusted(scope.endpoint()).await?;
        daemon.require_compatible()?;
        match crate::substrate::set(&daemon.client, "git_token_secret", &install.secret).await? {
            crate::substrate::SubstrateReply::Answered { .. } => {}
            _ => return Err("the deck did not save git_token_secret".to_string()),
        }
        drop(daemon);

        // The New agent dialog's start.
        let started = crate::start_agent_action(
            &state,
            &wire,
            crate::StartAgentRequest {
                command: Some(format!("env sh -c {}", quote(&answering("KIND032-READY")))),
                cwd: None,
                display_name: Some("kind032".into()),
                rows: Some(40),
                cols: Some(160),
                authoring_kind: None,
                repository: Some(RepositorySource {
                    url: REPOSITORY.into(),
                    branch: Some("main".into()),
                    subdirectory: None,
                }),
                size: Some(SizeSettings {
                    cpu: Some("500m".into()),
                    memory: Some("1Gi".into()),
                }),
            },
        )
        .await?;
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
    runtime.block_on(state.tunnels.close_all());
    crate::dto::apply_settings_selection(&crate::settings::DesktopSettings::default());
    crate::cluster_decks::set(Vec::new());
    outcome.unwrap_or_else(|why| panic!("{why}\n{}", install.deck_log()));
}

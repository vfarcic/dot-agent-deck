#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662: a deck installed in a cluster (`daemon serve --cluster`), as far
//! as it goes without one.

dot_agent_deck_test_harness::link!();

#[path = "../src/substrate/cluster_deck_files.rs"]
mod cluster_deck_files;

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

#[path = "support/cluster_terminal.rs"]
#[allow(dead_code)]
mod cluster_terminal;

use dot_agent_deck::substrate::{cluster_deck, cluster_state};
use spec::spec;
use std::path::{Path, PathBuf};

/// Scenario: run `daemon serve --cluster` with a directory in place of its pod's mounts that holds the install file and none of the credentials. It prints the missing file's path and that the deck was not started, exits with an error, and no attach socket appears.
#[spec("substrate/deck/001")]
#[test]
fn deck_001_a_missing_file_refuses_the_deck_by_name() {
    let dir = common::race_safe_tempdir();
    let mounts = dir.path().join("mounts");
    std::fs::create_dir(&mounts).unwrap();
    std::fs::write(
        mounts.join(cluster_deck::INSTALL_FILE),
        "control_api = \"api.ate-system.svc:443\"\nrouter = \"atenet-router.ate-system.svc:8444\"\natespace = \"deck-1\"\nagent_image = \"r.example/agent@sha256:0000000000000000000000000000000000000000000000000000000000000000\"\ndefault_size = { cpu = \"2\", memory = \"4Gi\" }\n",
    )
    .unwrap();
    let attach = dir.path().join("attach.sock");
    let mut command = std::process::Command::new(common::contained_deck_binary());
    command
        .args(["daemon", "serve", "--cluster"])
        .env_clear()
        .envs(common::config_containment_env())
        .env("HOME", dir.path())
        .env("DOT_AGENT_DECK_SOCKET", dir.path().join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
        .env("DOT_AGENT_DECK_STATE_DIR", dir.path().join("state"))
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "60")
        .env(cluster_deck::CLUSTER_DIR_ENV, &mounts);
    let out = command.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    let missing = mounts.join(cluster_deck::SUBSTRATE_CA_FILE);
    assert!(
        said.contains(&format!("{} is missing", missing.display()))
            && said.contains("It was not started."),
        "{said}"
    );
    assert!(!attach.exists(), "{said}");
}

/// Every file under `root`, with its bytes, and every directory, sorted.
fn everything_under(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn walk(dir: &Path, found: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                found.push((path.clone(), None));
                walk(&path, found);
            } else {
                found.push((path.clone(), Some(std::fs::read(&path).unwrap_or_default())));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Run `daemon serve --cluster` on a complete set of mounts, with `home` and
/// `state` as its volume, and answer its exit and what it printed.
fn serve_on_volume(dir: &Path) -> std::process::Output {
    let mounts = dir.join("mounts");
    cluster_deck_files::write(
        &mounts,
        &format!(
            "control_api = \"127.0.0.1:9\"\nrouter = \"127.0.0.1:9\"\natespace = \"deck-1\"\nkubernetes_api = \"https://127.0.0.1:9\"\n{}",
            cluster_deck_files::INSTALL_TAIL
        ),
    );
    let mut command = std::process::Command::new(common::contained_deck_binary());
    command
        .args(["daemon", "serve", "--cluster"])
        .env_clear()
        .envs(common::config_containment_env())
        .env("HOME", dir.join("volume/home"))
        .env("DOT_AGENT_DECK_SOCKET", dir.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", dir.join("attach.sock"))
        .env("DOT_AGENT_DECK_STATE_DIR", dir.join("volume/state"))
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "60")
        .env(cluster_deck::CLUSTER_DIR_ENV, &mounts);
    command.output().unwrap()
}

/// A volume as a deck leaves it: an empty home, and a state directory,
/// owner-only, holding `format` as its saved-state format.
fn volume(dir: &Path, format: u64) -> PathBuf {
    let volume = dir.join("volume");
    std::fs::create_dir_all(volume.join("home")).unwrap();
    let state = volume.join("state");
    std::fs::create_dir_all(&state).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        state.join(cluster_state::FORMAT_FILE),
        format!("{{\"format\":{format}}}"),
    )
    .unwrap();
    volume
}

/// Scenario: start `daemon serve --cluster` on a volume whose saved state comes from a newer release and whose settings file does not exist yet. The daemon stops with the upgrade instruction, and the volume is byte for byte as it was: no settings file, no lock and no other new file.
#[spec("substrate/deck/002")]
#[test]
fn deck_002_a_newer_volume_is_refused_before_anything_is_written() {
    let dir = common::race_safe_tempdir();
    let volume = volume(dir.path(), u64::from(u32::MAX));
    let before = everything_under(&volume);
    let out = serve_on_volume(dir.path());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("written by a newer DOT Deck"), "{said}");
    assert_eq!(
        everything_under(&volume),
        before,
        "the volume changed: {said}"
    );
}

/// Scenario: hold the lock of a deck's volume from another process and start `daemon serve --cluster` on it, with no settings file yet. The daemon gives up waiting and stops, and the volume is byte for byte as it was: no settings file, no settings lock and no other new file.
#[spec("substrate/deck/003")]
#[test]
fn deck_003_a_volume_another_deck_holds_is_refused_before_anything_is_written() {
    let dir = common::race_safe_tempdir();
    let volume = volume(dir.path(), 1);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(volume.join("state").join(cluster_state::LOCK_FILE))
        .unwrap();
    held.try_lock().unwrap();
    let before = everything_under(&volume);
    let out = serve_on_volume(dir.path());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("It was not started."), "{said}");
    assert_eq!(
        everything_under(&volume),
        before,
        "the volume changed: {said}"
    );
    drop(held);
}

/// A deck in a cluster as a client on this computer meets it, with no
/// cluster: `daemon serve --cluster` with its link listening on loopback, and
/// a stand-in `kubectl` that reads the client's half of the link from a file
/// and "forwards" by naming the listener's port.
struct LinkedDeck {
    daemon: std::process::Child,
    dir: tempfile::TempDir,
    attach: PathBuf,
}

impl Drop for LinkedDeck {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

impl LinkedDeck {
    fn start() -> Self {
        use base64::Engine as _;
        use dot_agent_deck::cluster_deck_cli::{Target, keys::LinkKeys};
        const ID: &str = "k7m2q4xa";
        let dir = common::race_safe_tempdir();
        let root = dir.path();
        let mounts = root.join("mounts");
        cluster_deck_files::write(
            &mounts,
            &format!(
                "control_api = \"127.0.0.1:9\"\nrouter = \"127.0.0.1:9\"\natespace = \"deck-1\"\nkubernetes_api = \"https://127.0.0.1:9\"\n{}",
                cluster_deck_files::INSTALL_TAIL
            ),
        );
        let target = Target {
            kubeconfig: None,
            context: "kind-dev".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        };
        let keys: serde_json::Value =
            serde_json::from_slice(&LinkKeys::new(ID).unwrap().request(&target, ID)).unwrap();
        let half = |i: usize| keys["items"][i]["stringData"].as_object().unwrap().clone();
        let link = root.join("link");
        std::fs::create_dir(&link).unwrap();
        for (name, value) in half(0) {
            std::fs::write(link.join(name), value.as_str().unwrap()).unwrap();
        }
        let data: serde_json::Map<String, serde_json::Value> = half(1)
            .into_iter()
            .map(|(key, value)| {
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode(value.as_str().unwrap());
                (key, encoded.into())
            })
            .collect();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(
            bin.join("secret.json"),
            serde_json::json!({"kind": "Secret", "data": data}).to_string(),
        )
        .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let kubectl = bin.join("kubectl");
        std::fs::write(
            &kubectl,
            format!(
                "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/calls\"\ncase \" $* \" in\n  *' get secret '*) cat \"$d/secret.json\" ;;\n  *' port-forward '*) echo 'Forwarding from 127.0.0.1:{port} -> 7432'; exec sleep 300 ;;\n  *) exit 2 ;;\nesac\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            root.join("cluster-decks.toml"),
            format!(
                "[[deck]]\nname = \"team-deck\"\nid = \"{ID}\"\ncontext = \"kind-dev\"\nnamespace = \"team-a\"\n"
            ),
        )
        .unwrap();

        let attach = root.join("attach.sock");
        let home = root.join("home");
        std::fs::create_dir(&home).unwrap();
        let daemon = std::process::Command::new(common::contained_deck_binary())
            .args(["daemon", "serve", "--cluster", "--link-listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--link-dir")
            .arg(&link)
            .env_clear()
            .envs(common::config_containment_env())
            .env("HOME", &home)
            .env("DOT_AGENT_DECK_SOCKET", root.join("hook.sock"))
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach)
            .env("DOT_AGENT_DECK_STATE_DIR", root.join("state"))
            .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
            .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "300")
            .env(cluster_deck::CLUSTER_DIR_ENV, &mounts)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(root.join("daemon.err")).unwrap())
            .spawn()
            .unwrap();
        let deck = Self {
            daemon,
            attach,
            dir,
        };
        assert!(
            common::wait_until(std::time::Duration::from_secs(60), || {
                std::os::unix::net::UnixStream::connect(&deck.attach).is_ok()
                    && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            }),
            "the deck did not start: {}",
            std::fs::read_to_string(deck.dir.path().join("daemon.err")).unwrap_or_default()
        );
        deck
    }

    /// What a client on this computer runs with, its own daemon's socket
    /// being `local`.
    fn client_env(&self, local: &Path) -> Vec<(String, String)> {
        let root = self.dir.path();
        [
            ("HOME", root.join("client")),
            ("XDG_RUNTIME_DIR", root.to_path_buf()),
            ("DOT_AGENT_DECK_KUBECTL", root.join("bin/kubectl")),
            ("DOT_AGENT_DECK_REMOTES", root.join("remotes.toml")),
            ("DOT_AGENT_DECK_STATE_DIR", root.join("client-state")),
            ("DOT_AGENT_DECK_ATTACH_SOCKET", local.to_path_buf()),
            ("PATH", PathBuf::from("/usr/bin:/bin")),
        ]
        .map(|(key, value)| (key.to_string(), value.display().to_string()))
        .to_vec()
    }

    fn cli(&self, args: &[&str], extra: &[(&str, &str)]) -> std::process::Output {
        std::process::Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .envs(common::config_containment_env())
            .envs(self.client_env(&self.dir.path().join("no-daemon.sock")))
            .envs(extra.iter().copied())
            .output()
            .unwrap()
    }

    fn kubectl_calls(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("bin/calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

fn said(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Scenario: Register a deck in a cluster on this computer and, from a person's terminal, test it with `remote test`, then read and change its settings with `substrate show`, `set` and `test`, each with `--deck` and its name. The deck answers each one through its link; a size and a `sleep_after` set this way are in what `show` prints, and the deck's own settings file holds them. An unknown deck name, and a deck whose pod is gone, are each said.
#[spec("cluster/link/014")]
#[test]
fn link_014_a_person_tests_and_configures_a_cluster_deck_by_name() {
    let mut deck = LinkedDeck::start();
    let out = deck.cli(&["remote", "test", "team-deck"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(
        said(&out).contains("team-deck answered and is compatible")
            && said(&out).contains("dot-agent-deck connect team-deck"),
        "{}",
        said(&out)
    );

    let out = deck.cli(
        &[
            "substrate",
            "set",
            "size.memory",
            "6Gi",
            "--deck",
            "team-deck",
        ],
        &[],
    );
    assert!(out.status.success(), "{}", said(&out));
    let out = deck.cli(
        &[
            "substrate",
            "set",
            "sleep_after",
            "5m",
            "--deck",
            "team-deck",
        ],
        &[],
    );
    assert!(out.status.success(), "{}", said(&out));
    let out = deck.cli(&["substrate", "show", "--json", "--deck", "team-deck"], &[]);
    let shown: serde_json::Value = serde_json::from_slice(&out.stdout).expect("show JSON");
    let value = |key: &str| {
        shown["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == key)
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(value("size.memory"), "6Gi");
    assert_eq!(value("sleep_after"), "5m");
    let file = PathBuf::from(shown["file"].as_str().unwrap());
    assert!(file.starts_with(deck.dir.path()), "the deck's own file");
    assert!(std::fs::read_to_string(file).unwrap().contains("6Gi"));

    let out = deck.cli(&["substrate", "test", "--deck", "team-deck"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(said(&out).contains("127.0.0.1:9"), "{}", said(&out));

    let out = deck.cli(&["substrate", "show", "--deck", "nowhere"], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(said(&out).contains("remote list"), "{}", said(&out));

    deck.daemon.kill().unwrap();
    deck.daemon.wait().unwrap();
    let out = deck.cli(&["remote", "test", "team-deck"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        said(&out)
            .contains("cluster-deck verify --context kind-dev --namespace team-a --name team-deck"),
        "{}",
        said(&out)
    );
}

/// Scenario: From a person's terminal, allow sites on a deck in a cluster with `substrate allow`, `--all-agents` and `--deck` once before the site and once after it: both sites are then in that deck's `network.allow`. Allow one for a single pane instead: the deck answers that it has no such agent, and `network.allow` stays as it was. Without a name after `--deck`, with an empty one, with neither or both of `--pane` and `--all-agents`, or with the site taken for the deck's name, the command is refused with exit 2 and no deck is asked. A site that is a token, holds one, or is a URL is refused, and neither the deck nor the command repeats it.
#[spec("cluster/link/016")]
#[test]
fn link_016_allow_reaches_the_deck_and_the_agents_it_names() {
    let deck = LinkedDeck::start();
    let allow = |args: &[&str]| deck.cli(&[&["substrate", "allow"], args].concat(), &[]);
    let allowed = || {
        let out = deck.cli(&["substrate", "show", "--json", "--deck", "team-deck"], &[]);
        let shown: serde_json::Value = serde_json::from_slice(&out.stdout).expect("show JSON");
        shown["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == "network.allow")
            .unwrap()["value"]
            .clone()
    };
    for args in [
        ["--deck", "team-deck", "--all-agents", "a.example.com"],
        ["b.example.com", "--all-agents", "--deck", "team-deck"],
    ] {
        let out = allow(&args);
        assert!(
            out.status.success() && said(&out).contains("every agent may reach it"),
            "{args:?}: {}",
            said(&out)
        );
    }
    assert_eq!(allowed(), "a.example.com,b.example.com");

    let out = allow(&["c.example.com", "--pane", "77", "--deck", "team-deck"]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(said(&out).contains("77"), "{}", said(&out));
    assert_eq!(allowed(), "a.example.com,b.example.com");

    let before = deck.kubectl_calls();
    for args in [
        &["c.example.com", "--all-agents", "--deck"] as &[&str],
        &["c.example.com", "--all-agents", "--deck", ""],
        &["--deck", "--all-agents", "c.example.com"],
        &["c.example.com", "--deck", "team-deck"],
        &["c.example.com", "--pane", "1", "--all-agents"],
        &["--all-agents", "--deck", "c.example.com"],
    ] {
        let out = allow(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
    }
    assert_eq!(deck.kubectl_calls(), before, "no deck was asked");

    // A refused host is not repeated, by the deck or by the command: it may
    // be a credential pasted into the wrong place.
    let token = format!("glpat-{}", "Fk7x2m9q4w".repeat(3));
    for host in [
        format!("{token}.example.com"),
        format!("https://{token}@example.com/"),
        "https://docs.example.com/fake-path-0451".to_string(),
    ] {
        let out = allow(&[&host, "--all-agents", "--deck", "team-deck"]);
        let said = said(&out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(
            !said.contains(&token) && !said.contains("fake-path-0451"),
            "{said}"
        );
        assert!(said.contains("host name"), "{said}");
    }
    assert_eq!(allowed(), "a.example.com,b.example.com");
}

/// Scenario: From an agent's pane of the deck on this computer, change a size of a deck in a cluster with `substrate set size.cpu --deck`, then try its network, its settings, its connection check, an allow, and an allow without a scope. The size is changed, the allow without a scope is refused before any deck is asked; each of the others is refused, telling the agent to ask the person, without kubectl being run. The same requests sent to the cluster's deck itself, saying they come from an agent's pane, are refused by the deck too, sizes excepted; and where no deck runs on this computer, the pane's own variables are enough.
#[spec("cluster/link/015")]
#[test]
fn link_015_an_agent_of_another_deck_changes_sizes_only() {
    let deck = LinkedDeck::start();
    let local = common::spawn_daemon_serve(None, "0");
    let refused = "only size.cpu and size.memory";
    let binary = common::contained_deck_binary();

    // In the pane: each command's output and exit code, in a file of its own.
    let commands = [
        ("size", "substrate set size.cpu 3 --deck team-deck"),
        (
            "network",
            "substrate set network.allow pypi.org --deck team-deck",
        ),
        ("show", "substrate show --deck team-deck"),
        ("test", "substrate test --deck team-deck"),
        (
            "allow",
            "substrate allow pypi.org --all-agents --deck team-deck",
        ),
        (
            "allow-one",
            "substrate allow --deck team-deck --pane 1 pypi.org",
        ),
        (
            "allow-unscoped",
            "substrate allow pypi.org --deck team-deck",
        ),
    ];
    let results = deck.dir.path().join("results");
    std::fs::create_dir(&results).unwrap();
    let env: String = deck
        .client_env(&local.attach_socket)
        .iter()
        .map(|(key, value)| format!("{key}='{value}' "))
        .collect();
    let mut script = String::from("#!/bin/sh\n");
    for (name, args) in commands {
        script.push_str(&format!(
            "env {env}'{}' {args} > '{dir}/{name}' 2>&1; echo \"exit $?\" >> '{dir}/{name}'\n",
            binary.display(),
            dir = results.display(),
        ));
    }
    script.push_str(&format!("touch '{}/done'\nexec cat\n", results.display()));
    let program = deck.dir.path().join("agent.sh");
    std::fs::write(&program, script).unwrap();
    let reply = repository::request(
        &local.attach_socket,
        serde_json::json!({
            "op": "start-agent",
            "command": format!("sh '{}'", program.display()),
            "cwd": local.home,
            "agent_type": "claude_code",
            "rows": 40,
            "cols": 160,
        }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(
        common::wait_until(std::time::Duration::from_secs(120), || {
            results.join("done").exists()
        }),
        "the pane's commands did not finish"
    );
    let result = |name: &str| std::fs::read_to_string(results.join(name)).unwrap();
    // Without a scope it is refused before any deck is asked.
    assert!(
        result("allow-unscoped").contains("--pane")
            && result("allow-unscoped").ends_with("exit 2\n"),
        "{}",
        result("allow-unscoped")
    );
    assert!(
        result("size").contains("Set size.cpu to 3.") && result("size").ends_with("exit 0\n"),
        "{}",
        result("size")
    );
    for name in ["network", "show", "test", "allow", "allow-one"] {
        let got = result(name);
        assert!(
            got.contains(refused) && got.contains("Ask the person") && got.ends_with("exit 1\n"),
            "{name}: {got}"
        );
    }

    // The deck's own rule, whatever the command that asks did.
    let ask = |mut request: serde_json::Value| {
        request["from_agent_pane"] = true.into();
        repository::request(&deck.attach, request)
    };
    for request in [
        serde_json::json!({"op": "set-substrate-setting", "key": "network.allow", "value": "pypi.org"}),
        serde_json::json!({"op": "set-substrate-setting", "key": "image", "value": ""}),
        serde_json::json!({"op": "get-substrate-settings"}),
        serde_json::json!({"op": "test-substrate-connection"}),
        serde_json::json!({"op": "allow-substrate-host", "host": "pypi.org", "scope": "deck"}),
    ] {
        let reply = ask(request.clone());
        assert_eq!(reply["ok"], false, "{request}");
        assert!(
            reply["error"].as_str().unwrap_or("").contains(refused),
            "{request}: {reply}"
        );
    }
    let reply = ask(
        serde_json::json!({"op": "set-substrate-setting", "key": "size.memory", "value": "5Gi"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");

    // No deck here: the pane's variables say it.
    let before = deck.kubectl_calls();
    let pane = [("DOT_AGENT_DECK_PANE_ID", "7")];
    let out = deck.cli(&["substrate", "show", "--deck", "team-deck"], &pane);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(said(&out).contains(refused), "{}", said(&out));
    assert_eq!(deck.kubectl_calls(), before, "refused before the link");
    let out = deck.cli(
        &["substrate", "set", "size.cpu", "4", "--deck", "team-deck"],
        &pane,
    );
    assert!(out.status.success(), "{}", said(&out));
}

/// Scenario: Open a stand-in deck in a cluster with `connect team-deck` in a terminal, with stand-ins for `kubectl` that show it installed by Helm and for `helm`. Press `D`: the confirmation names the deck and says every sandbox is deleted. `Enter` runs the removal, whose result, scrolled up with `PgUp`, shows each step done, `helm uninstall` run and the deck gone from this computer's list, and `Enter` then leaves the TUI.
#[spec("cluster/setup/094")]
#[test]
fn setup_094_d_confirm_and_the_result_in_a_terminal() {
    use std::os::unix::fs::PermissionsExt as _;
    let deck = LinkedDeck::start();
    let root = deck.dir.path().to_path_buf();
    let bin = root.join("bin");
    let port = {
        let script = std::fs::read_to_string(bin.join("kubectl")).unwrap();
        let at = script.find("127.0.0.1:").unwrap() + "127.0.0.1:".len();
        script[at..].split(' ').next().unwrap().to_string()
    };
    let statefulset = serde_json::json!({
        "metadata": {
            "labels": {"app.kubernetes.io/managed-by": "Helm"},
            "annotations": {"meta.helm.sh/release-name": "team-deck"},
        }
    });
    std::fs::write(bin.join("statefulset.json"), statefulset.to_string()).unwrap();
    std::fs::write(
        bin.join("kubectl"),
        format!(
            "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/calls\"\ncase \" $* \" in\n  *' get statefulset '*) cat \"$d/statefulset.json\" ;;\n  *' get secrets '*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"sh.helm.release.v1.team-deck.v1\"}}}}]}}' ;;\n  *' get secret '*) cat \"$d/secret.json\" ;;\n  *' auth can-i '*) echo yes ;;\n  *' delete secret '*) exit 0 ;;\n  *' port-forward '*) echo 'Forwarding from 127.0.0.1:{port} -> 7432'; exec sleep 300 ;;\n  *) exit 2 ;;\nesac\n"
        ),
    )
    .unwrap();
    std::fs::write(
        bin.join("helm"),
        cluster_terminal::HELM_WITH_THE_DECKS_RELEASE,
    )
    .unwrap();
    for program in ["kubectl", "helm"] {
        std::fs::set_permissions(bin.join(program), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let mut env = deck.client_env(&root.join("no-daemon.sock"));
    for (key, value) in &mut env {
        if key == "PATH" {
            *value = format!("{}:/usr/bin:/bin", bin.display());
        }
    }
    env.extend(
        common::config_containment_env()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v)),
    );
    env.push(("TERM".into(), "xterm-256color".into()));
    let mut tui = cluster_terminal::Terminal::new(&["connect", "team-deck"], &env, &root);
    let limit = std::time::Duration::from_secs(60);
    // The overlay wraps its sentences inside a box: read them with the
    // borders and the line breaks taken out.
    let in_box = |needle: &str| {
        let flat = |text: String| {
            text.replace('│', " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert!(
            common::wait_until(limit, || flat(tui.screen()).contains(needle)),
            "the TUI must show {needle:?}; screen:\n{}",
            tui.screen()
        );
    };
    tui.wait("No active agents", limit);
    tui.send("D");
    tui.wait("Remove deck team-deck", limit);
    in_box("Every agent's sandbox and everything in it will be deleted");
    tui.send("\r");
    in_box("Enter leaves this TUI");
    // The Substrate owner's commands come last and fill the screen.
    tui.send("\x1b[5~");
    in_box("✓ Delete its keys and this entry");
    let calls = std::fs::read_to_string(bin.join("calls")).unwrap_or_default();
    assert!(
        calls
            .lines()
            .any(|l| l.starts_with("helm uninstall team-deck")),
        "{calls}"
    );
    let listed = std::fs::read_to_string(root.join("cluster-decks.toml")).unwrap_or_default();
    assert!(!listed.contains("team-deck"), "forgotten: {listed}");
    tui.send("\r");
    let child = std::sync::Mutex::new(&mut tui.child);
    let ended = common::wait_until(limit, || {
        matches!(child.lock().unwrap().try_wait(), Ok(Some(_)))
    });
    assert!(ended, "Enter leaves the TUI; screen:\n{}", tui.screen());
}

/// Scenario: In the pod of a deck in a cluster, whose mounts tell a command there where it runs, every `schedule` command is refused with the sentence that such a deck has no scheduled tasks, and no schedules file is written.
#[spec("cluster/schedules/004")]
#[test]
fn schedules_004_the_schedule_commands_are_refused_in_the_decks_pod() {
    let dir = common::race_safe_tempdir();
    let mounts = dir.path().join("mounts");
    std::fs::create_dir(&mounts).unwrap();
    std::fs::write(mounts.join(cluster_deck::INSTALL_FILE), "").unwrap();
    let schedules = dir.path().join("schedules.toml");
    let folder = dir.path().to_str().unwrap();
    let add = [
        "add",
        "--name",
        "nightly",
        "--cron",
        "0 3 * * *",
        "--working-dir",
        folder,
        "--command",
        "true",
        "--prompt",
        "Go.",
    ];
    for args in [
        &add[..],
        &["update", "--name", "nightly", "--prompt", "Go."],
        &["list"],
        &["enable", "--name", "nightly"],
        &["disable", "--name", "nightly"],
        &["remove", "--name", "nightly"],
        &["run-now", "--name", "nightly"],
        &["reload"],
    ] {
        let mut command = std::process::Command::new(common::contained_deck_binary());
        command
            .arg("schedule")
            .args(args)
            .env_clear()
            .envs(common::config_containment_env())
            .env("HOME", dir.path())
            .env("DOT_AGENT_DECK_SCHEDULES", &schedules)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", dir.path().join("a.sock"))
            .env(cluster_deck::CLUSTER_DIR_ENV, &mounts);
        let out = command.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}: {said}");
        assert!(
            said.contains(cluster_deck::NO_SCHEDULES),
            "{args:?}: {said}"
        );
        assert!(!schedules.exists(), "{args:?} wrote a file");
    }
}

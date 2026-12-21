//! PRD #2662 M9b: what the CLI makes of the two deck lists, `remotes.toml` and
//! `cluster-decks.toml`: `connect` with no name offers every deck in them, and
//! a broken one is reported without its text.
#![cfg(all(unix, not(feature = "e2e")))]

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

use spec::spec;

dot_agent_deck_test_harness::link!();

const CLUSTER_DECK: &str = "[[deck]]
name = \"team-deck\"
id = \"abcdefgh\"
context = \"team-context\"
namespace = \"team-namespace\"
";

/// Run the deck with `args` over the registries given, typing `answer`, with
/// a `kubectl` that always fails. It must fail too. Answers its stdout, its
/// stderr and the arguments `kubectl` was run with.
fn refused(
    args: &[&str],
    remotes: &str,
    cluster_decks: &str,
    answer: &str,
) -> (String, String, String) {
    let dir = common::harness_tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("remotes.toml"), remotes).unwrap();
    std::fs::write(at("cluster-decks.toml"), cluster_decks).unwrap();
    std::fs::write(
        at("kubectl"),
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\necho \"error: context was not found for specified context: $1\" >&2\nexit 1\n",
            at("kubectl-args").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(at("kubectl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = Command::new(common::contained_deck_binary())
        .args(args)
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", "/usr/bin:/bin")
        .env("DOT_AGENT_DECK_REMOTES", at("remotes.toml"))
        .env("DOT_AGENT_DECK_KUBECTL", at("kubectl"))
        .env("DOT_AGENT_DECK_STATE_DIR", at("state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that reads no answer may have ended already.
    let _ = child.stdin.take().unwrap().write_all(answer.as_bytes());
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{args:?} succeeded");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        std::fs::read_to_string(at("kubectl-args")).unwrap_or_default(),
    )
}

/// Scenario: Register one deck, in a cluster, and run `dot-agent-deck connect` with no name. It says it connects to that deck and reaches for its cluster, as it does for an only ssh remote, rather than saying that nothing is configured.
#[spec("remote/connect/008")]
#[test]
fn connect_008_with_no_name_opens_the_only_deck_though_it_is_in_a_cluster() {
    let (shown, said, asked) = refused(&["connect"], "remotes = []\n", CLUSTER_DECK, "");
    assert!(
        shown.contains("Connecting to team-deck..."),
        "{shown}{said}"
    );
    assert!(asked.contains("team-context"), "{asked}\n{said}");
    assert!(!said.contains("No remotes configured"), "{said}");
}

/// Scenario: Register an ssh remote and a deck in a cluster, and run `dot-agent-deck connect` with no name. It lists both under one numbering, the cluster deck with its context and namespace, and choosing its number reaches for that deck's cluster. With hand-edited contexts, one holding a fabricated token and one a bidi override, the picker and the error that follows hide the first and escape the second, `kubectl` is given both as written, and the refusals of `connect` and `remote` for a name that is missing or taken do not print the token.
#[spec("remote/connect/009")]
#[test]
fn connect_009_with_no_name_lists_cluster_decks_after_the_ssh_remotes() {
    let remotes = "[[remotes]]
name = \"my-vm\"
type = \"ssh\"
host = \"198.51.100.10\"
port = 22
version = \"0.0.0\"
added_at = \"2026-12-20T00:00:00Z\"
";
    let (shown, said, asked) = refused(&["connect"], remotes, CLUSTER_DECK, "2\n");
    for row in ["1) my-vm", "2) team-deck"] {
        assert!(shown.contains(row), "no {row:?} in {shown}{said}");
    }
    assert!(
        shown.contains("context team-context, namespace team-namespace"),
        "{shown}"
    );
    assert!(asked.contains("team-context"), "{asked}\n{said}");

    // A hand-edited list: a context holding a fabricated token inside a
    // longer value, and one holding a bidi override. The picker prints
    // neither as it is, and the deck chosen still reaches kubectl with its
    // context as written.
    let token = format!("ghp_{}", "F".repeat(36));
    let decks = format!(
        "{CLUSTER_DECK}
[[deck]]
name = \"token-deck\"
id = \"bcdefghi\"
context = \"{token}.prod\"
namespace = \"team-namespace\"

[[deck]]
name = \"bidi-deck\"
id = \"cdefghij\"
context = \"ctx-\\u202eevil\"
namespace = \"team-namespace\"
"
    );
    let (shown, said, asked) = refused(&["connect"], remotes, &decks, "3\n");
    assert!(shown.contains("3) token-deck"), "{shown}{said}");
    assert!(
        !shown.contains(&token),
        "the picker printed the token: {shown}"
    );
    assert!(
        shown.contains("context (hidden: it looks like a credential)"),
        "{shown}"
    );
    assert!(
        !shown.contains('\u{202e}'),
        "the picker printed a bidi override: {shown}"
    );
    assert!(shown.contains("context ctx-\\u{202e}evil"), "{shown}");
    assert!(
        asked.contains(&format!("{token}.prod")),
        "kubectl is given the context as written: {asked}\n{said}"
    );
    // What the failed connect then says hides it too (recheck 7).
    assert!(
        said.contains("no context named (hidden: it looks like a credential)"),
        "{said}"
    );
    assert!(
        !said.contains(&token),
        "the error printed the token: {said}"
    );
    let (_, said, asked) = refused(&["connect"], remotes, &decks, "4\n");
    assert!(
        asked.contains("ctx-\u{202e}evil"),
        "kubectl is given the context as written: {asked}"
    );
    assert!(
        said.contains("no context named ctx-\\u{202e}evil"),
        "{said}"
    );
    assert!(
        !said.contains('\u{202e}'),
        "the error printed a bidi override: {said}"
    );

    // Nor does the picker for a deck whose name or host holds the token, a
    // connect to one, or what `connect` and `remote` answer to a name no deck
    // has or one already does. These stop before a `remote` command's work.
    let remotes = format!(
        "[[remotes]]
name = \"{token}\"
type = \"ssh\"
host = \"dev@{token}.example\"
port = 22
version = \"0.0.0\"
added_at = \"2026-12-20T00:00:00Z\"
"
    );
    let decks = format!(
        "[[deck]]
name = \"{token}.team\"
id = \"bcdefghi\"
context = \"{token}.prod\"
namespace = \"team-namespace\"
"
    );
    let missing = format!("{token}.missing");
    let named = format!("{token}.team");
    for args in [
        &["connect"][..],
        &["connect", &missing],
        &["connect", &named],
        &["remote", "remove", &missing],
        &["remote", "upgrade", &missing],
        &["remote", "test", &missing],
        &["remote", "doctor", &missing],
        &["remote", "add", &named, "dev@build-box"],
        &["remote", "add", &token, "dev@build-box"],
        &[
            "remote",
            "add",
            &named,
            "--kubernetes",
            "--context",
            "c",
            "--namespace",
            "n",
        ],
    ] {
        let (shown, said, _) = refused(args, &remotes, &decks, "2\n");
        assert!(
            !shown.contains(&token) && !said.contains(&token),
            "{args:?} printed the token: {shown}{said}"
        );
    }
}

/// Scenario: A file of decks is edited by hand and goes wrong on a line that holds a pasted secret, terminal control characters and a very long value. Every command that reads it refuses, naming the file and the line and column, and prints nothing of what the line says, in a message of a few lines.
#[spec("cluster/registry/016")]
#[test]
fn registry_016_the_cli_reports_a_broken_list_without_its_text() {
    let line = format!(
        "context = \"fabricated-secret \u{1b}]0;title\u{7} \u{202e} {}",
        "long ".repeat(2000)
    );
    let broken_cluster = format!("[[deck]]\nname = \"team-deck\"\n{line}\n");
    let broken_remotes = format!("[[remotes]]\nname = \"my-vm\"\n{line}\n");
    let add_cluster: &[&str] = &[
        "remote",
        "add",
        "new",
        "--kubernetes",
        "--context",
        "c",
        "--namespace",
        "n",
    ];
    for (args, file, remotes, cluster) in [
        (
            &["connect"][..],
            "cluster-decks.toml",
            "remotes = []\n",
            broken_cluster.as_str(),
        ),
        (
            &["connect", "team-deck"],
            "cluster-decks.toml",
            "remotes = []\n",
            &broken_cluster,
        ),
        (
            add_cluster,
            "cluster-decks.toml",
            "remotes = []\n",
            &broken_cluster,
        ),
        (&["connect"], "remotes.toml", &broken_remotes, ""),
        (&["remote", "list"], "remotes.toml", &broken_remotes, ""),
        (
            &["remote", "remove", "my-vm"],
            "remotes.toml",
            &broken_remotes,
            "",
        ),
    ] {
        let (shown, said, _) = refused(args, remotes, cluster, "");
        let all = format!("{shown}{said}");
        assert!(all.contains(file), "{args:?} names the file: {all}");
        assert!(all.contains("line 3, column "), "{args:?} {file}: {all}");
        for leaked in [
            "fabricated-secret",
            "long long",
            "\u{1b}",
            "\u{7}",
            "\u{202e}",
        ] {
            assert!(
                !all.contains(leaked),
                "{args:?} {file} prints {leaked:?}: {all}"
            );
        }
        assert!(all.len() < 2000, "{args:?} {file}: {} bytes", all.len());
    }
}

/// Scenario: Register a deck in a cluster and no ssh remote, and pipe `dot-agent-deck remote upgrade --all --json`. Stdout is one report that lists the cluster deck as skipped, saying to upgrade it by name, and neither `kubectl` nor `helm` is run, since its Helm upgrade asks first. The command exits non-zero, since a deck was left out.
#[spec("remote/upgrade/011")]
#[test]
fn upgrade_011_json_lists_a_deck_in_a_cluster_as_skipped() {
    let dir = common::harness_tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("remotes.toml"), "remotes = []\n").unwrap();
    std::fs::write(at("cluster-decks.toml"), CLUSTER_DECK).unwrap();
    for program in ["kubectl", "helm"] {
        std::fs::write(
            at(program),
            format!(
                "#!/bin/sh\necho {program} \"$@\" >> '{}'\nexit 1\n",
                at("ran").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(at(program), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = Command::new(common::contained_deck_binary())
        .args(["remote", "upgrade", "--all", "--json"])
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("DOT_AGENT_DECK_REMOTES", at("remotes.toml"))
        .env("DOT_AGENT_DECK_KUBECTL", at("kubectl"))
        .env("DOT_AGENT_DECK_STATE_DIR", at("state"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "a deck left out is not a success; stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("one JSON report ({e}); stdout:\n{stdout}\nstderr:\n{stderr}"));
    let decks = report["decks"].as_array().expect("a deck per row");
    assert_eq!(decks.len(), 1, "{report}");
    assert_eq!(decks[0]["deck"], "team-deck");
    assert_eq!(decks[0]["status"], "skipped");
    assert_eq!(
        decks[0]["result"]["reason"]["kind"], "in-a-cluster",
        "{report}"
    );
    let line = decks[0]["line"].as_str().unwrap();
    assert!(
        line.starts_with("Skipped:") && line.contains("remote upgrade"),
        "{line}"
    );
    assert_eq!(
        std::fs::read_to_string(at("ran")).unwrap_or_default(),
        "",
        "nothing is run for it"
    );
}

/// Run the deck with `args` over a registry holding one deck in a cluster
/// and no ssh remote, with stand-in `kubectl` and `helm` that record being
/// run and fail, and `env` on top. Answers the output and what was run.
fn with_a_cluster_deck(args: &[&str], env: &[(&str, &str)]) -> (std::process::Output, String) {
    let dir = common::harness_tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::write(at("remotes.toml"), "remotes = []\n").unwrap();
    std::fs::write(at("cluster-decks.toml"), CLUSTER_DECK).unwrap();
    for program in ["kubectl", "helm"] {
        std::fs::write(
            at(program),
            format!(
                "#!/bin/sh\necho {program} \"$@\" >> '{}'\nexit 1\n",
                at("ran").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(at(program), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut command = Command::new(common::contained_deck_binary());
    command
        .args(args)
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("DOT_AGENT_DECK_REMOTES", at("remotes.toml"))
        .env("DOT_AGENT_DECK_KUBECTL", at("kubectl"))
        .env("DOT_AGENT_DECK_STATE_DIR", at("state"))
        .stdin(Stdio::null());
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command.output().unwrap();
    let ran = std::fs::read_to_string(at("ran")).unwrap_or_default();
    (out, ran)
}

/// Scenario: Register a deck in a cluster and run `dot-agent-deck remote upgrade team-deck --json`. It is refused before anything runs: stdout is empty, stderr says to run it without `--json`, the exit status is non-zero, and neither `kubectl` nor `helm` is run.
#[spec("cluster/setup/086")]
#[test]
fn setup_086_json_is_refused_for_a_deck_in_a_cluster_by_name() {
    let (out, ran) =
        with_a_cluster_deck(&["remote", "upgrade", "team-deck", "--json", "--yes"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        stderr.contains("without --json") && stderr.contains("Nothing was upgraded"),
        "{stderr}"
    );
    assert_eq!(ran, "", "nothing is run");
}

/// Scenario: From a shell that carries a deck pane's identity, run `remote remove team-deck --uninstall --yes`, `remote upgrade team-deck --yes` and `cluster-deck credentials … --none --yes` against a registered deck in a cluster. Each is refused as a person's act, exits non-zero, and runs neither `kubectl` nor `helm`.
#[spec("cluster/setup/087")]
#[test]
fn setup_087_an_agent_in_a_deck_pane_cannot_remove_upgrade_or_change_a_cluster_deck() {
    let pane = [("DOT_AGENT_DECK_PANE_ID", "pane-7")];
    for args in [
        vec!["remote", "remove", "team-deck", "--uninstall", "--yes"],
        vec!["remote", "upgrade", "team-deck", "--yes"],
        vec![
            "cluster-deck",
            "credentials",
            "--context",
            "team-context",
            "--namespace",
            "team-namespace",
            "--name",
            "team-deck",
            "--none",
            "--yes",
        ],
    ] {
        let (out, ran) = with_a_cluster_deck(&args, &pane);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}: {stderr}");
        assert!(
            stderr.contains(dot_agent_deck::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT),
            "{args:?}: {stderr}"
        );
        assert_eq!(ran, "", "{args:?}: nothing is run");
    }
}

/// Scenario: Run `remote remove` with `--uninstall` and a name that is not on the list, shaped like a GitHub token. It is refused, and neither stdout nor stderr repeats the name.
#[spec("cluster/setup/088")]
#[test]
fn setup_088_an_unknown_name_is_refused_without_repeating_it() {
    let token = format!("ghp_{}", "Zq8vN2kLm4".repeat(4).get(..36).unwrap());
    let (out, ran) =
        with_a_cluster_deck(&["remote", "remove", &token, "--uninstall", "--yes"], &[]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{all}");
    assert!(!all.contains("ghp_") && !all.contains("Zq8vN2"), "{all}");
    assert!(all.contains("not a deck in a cluster"), "{all}");
    assert_eq!(ran, "");
}

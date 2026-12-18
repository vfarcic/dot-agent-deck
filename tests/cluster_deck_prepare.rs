//! PRD #2662 M9b: `cluster-deck prepare` and `owner-commands` against a
//! stand-in `kubectl` that records every call and keeps a pretend cluster's
//! state in files.
#![cfg(unix)]

dot_agent_deck_test_harness::link!();

use spec::spec;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Output;

/// The stand-in: each call's arguments, one per line, then a blank line, in
/// `calls`; its standard input in `stdin-<n>`. The pretend cluster: `ns` (the
/// namespace exists), `label` (its api-access label), `secrets` (the Secrets'
/// names), `ids` (the deck ids the labels name). `fail-create` makes the
/// Secrets' create fail repeating its input, as a server error might.
const STUB: &str = r#"#!/bin/bash
dir="$(dirname "$0")/../cluster"
n=$(ls "$dir"/stdin-* 2>/dev/null | wc -l)
for a in "$@"; do printf '%s\n' "$a" >> "$dir/calls"; done
printf '\n' >> "$dir/calls"
args=" $* "
case "$args" in
  *" get secrets,statefulsets "*) cat "$dir/ids" 2>/dev/null || true ;;
  *" get namespace "*) if [ -e "$dir/ns" ]; then printf 'team-a|%s' "$(cat "$dir/label" 2>/dev/null)"; fi ;;
  *" create namespace "*) touch "$dir/ns" ;;
  *" label namespace "*) printf true > "$dir/label" ;;
  *" get secrets "*) cat "$dir/secrets" 2>/dev/null || true ;;
  *" create --filename=- "*)
    cat > "$dir/stdin-$n"
    if [ -e "$dir/fail-create" ]; then
      echo "Error from server: $(cat "$dir/stdin-$n")" >&2
      exit 1
    fi
    grep -o '"name":"dot-agent-deck-[a-z2-7]*-link-[a-z]*"' "$dir/stdin-$n" | sed 's/"name":"//; s/"$//' >> "$dir/secrets"
    grep -o '"deck.devopstoolkit.ai/id":"[a-z2-7]*"' "$dir/stdin-$n" | head -1 | sed 's/.*:"//; s/"$//' >> "$dir/ids"
    ;;
  *) echo "the stand-in kubectl does not know: $*" >&2; exit 3 ;;
esac
"#;

struct Cluster {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Cluster {
    fn new() -> Self {
        let dir = common::harness_tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("cluster")).unwrap();
        let stub = root.join("bin/kubectl");
        std::fs::write(&stub, STUB).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { _dir: dir, root }
    }

    fn state(&self, name: &str) -> PathBuf {
        self.root.join("cluster").join(name)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.state(name)).unwrap_or_default()
    }

    fn values(&self) -> PathBuf {
        self.root.join("deck-values.yaml")
    }

    fn run(&self, args: &[&str]) -> Output {
        std::process::Command::new(common::contained_deck_binary())
            .arg("cluster-deck")
            .args(args)
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", "/usr/bin:/bin")
            .env("DOT_AGENT_DECK_KUBECTL", self.root.join("bin/kubectl"))
            .env("DOT_AGENT_DECK_STATE_DIR", self.root.join("state"))
            .output()
            .unwrap()
    }

    fn prepare(&self, extra: &[&str]) -> Output {
        let values = self.values();
        let mut args = vec![
            "prepare",
            "--context",
            "kind-dev",
            "--namespace",
            "team-a",
            "--name",
            "team-deck",
            "--cpu",
            "2",
            "--memory",
            "8Gi",
            "--values-file",
            values.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    /// Each recorded call's arguments.
    fn calls(&self) -> Vec<Vec<String>> {
        self.read("calls")
            .split("\n\n")
            .filter(|c| !c.trim().is_empty())
            .map(|c| c.lines().map(str::to_string).collect())
            .collect()
    }

    /// The private keys the stand-in was sent, and their body lines.
    fn key_material(&self) -> Vec<String> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(self.root.join("cluster")).unwrap() {
            let path = entry.unwrap().path();
            if !path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("stdin-")
            {
                continue;
            }
            let request: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            for item in request["items"].as_array().unwrap() {
                let key = item["stringData"]["tls.key"].as_str().unwrap();
                found.extend(
                    key.lines()
                        .filter(|l| !l.starts_with("-----"))
                        .map(str::to_string),
                );
            }
        }
        found
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn files_under(dir: &Path, skip: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.starts_with(skip) {
            continue;
        }
        if path.is_dir() {
            out.extend(files_under(&path, skip));
        } else {
            out.push(path);
        }
    }
    out
}

/// Scenario: Run `cluster-deck prepare` against an empty pretend cluster. It creates the namespace, labels it for Substrate's control API, creates both link Secrets through kubectl's standard input, writes a values file with the deck's name, id and default size, and prints a `helm` command naming the context. No key reaches any kubectl argument, the values file, any other file or the output, and every kubectl call names the context.
#[spec("substrate/install/003")]
#[test]
fn install_003_prepare_creates_what_the_chart_needs_and_keys_go_only_to_stdin() {
    let cluster = Cluster::new();
    let out = cluster.prepare(&["--storage-class", "fast-ssd"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");

    assert!(cluster.state("ns").exists(), "the namespace was created");
    assert_eq!(cluster.read("label"), "true");
    let ids = cluster.read("ids");
    let id = ids.trim();
    assert!(
        id.len() == 8
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)),
        "{id}"
    );
    let secrets = cluster.read("secrets");
    assert!(secrets.contains(&format!("dot-agent-deck-{id}-link-server")));
    assert!(secrets.contains(&format!("dot-agent-deck-{id}-link-client")));

    let values = std::fs::read_to_string(cluster.values()).unwrap();
    for line in [
        "name: team-deck",
        &format!("id: {id}"),
        "cpu: \"2\"",
        "memory: \"8Gi\"",
        "className: fast-ssd",
    ] {
        assert!(values.contains(line), "{line}:\n{values}");
    }
    assert!(
        said.contains("helm upgrade --install team-deck ")
            && said.contains("--kube-context kind-dev --namespace team-a --values "),
        "{said}"
    );
    assert!(
        said.contains(
            "cluster-deck owner-commands --context kind-dev --namespace team-a --name team-deck"
        ),
        "{said}"
    );

    let keys = cluster.key_material();
    assert!(keys.len() >= 4, "both keys went to kubectl's input");
    let calls = cluster.calls();
    for call in &calls {
        assert_eq!(call[0], "--context=kind-dev", "{call:?}");
        for arg in call {
            assert!(!arg.contains("PRIVATE KEY"), "{arg}");
            for key in &keys {
                assert!(!arg.contains(key.as_str()), "a key in kubectl's arguments");
            }
        }
    }
    for path in files_under(&cluster.root, &cluster.root.join("cluster")) {
        let content = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
        assert!(!content.contains("PRIVATE KEY"), "{}", path.display());
        for key in &keys {
            assert!(
                !content.contains(key.as_str()),
                "a key in {}",
                path.display()
            );
        }
    }
    for key in &keys {
        assert!(!said.contains(key.as_str()), "a key in the output");
    }
}

/// Scenario: Run `cluster-deck prepare` twice against one pretend cluster. The second run keeps the deck's id and its Secrets, creates nothing, sends no key and writes the same id into the values file; a run whose namespace already exists and is labelled does not touch it.
#[spec("substrate/install/004")]
#[test]
fn install_004_prepare_run_again_keeps_the_id_and_the_keys() {
    let cluster = Cluster::new();
    assert!(cluster.prepare(&[]).status.success());
    let first = std::fs::read_to_string(cluster.values()).unwrap();
    let id = cluster.read("ids").trim().to_string();
    let before = cluster.calls().len();

    let out = cluster.prepare(&[]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains(&format!("Kept deck id {id}")), "{said}");
    assert!(said.contains("Kept the link's Secrets"), "{said}");
    assert_eq!(std::fs::read_to_string(cluster.values()).unwrap(), first);
    let again: Vec<String> = cluster.calls()[before..]
        .iter()
        .map(|c| c[1].clone())
        .collect();
    assert_eq!(again, ["get", "get", "get"], "only reads the second time");
    assert_eq!(cluster.read("secrets").lines().count(), 2);
}

/// Scenario: Run `cluster-deck prepare` where kubectl cannot be found, where only one of the two link Secrets exists, where the Secrets' create fails with a server error that repeats its input, with a size that is not a size, and with a credential typed as the context. Each exits 1 with a sentence saying what to do, and none prints key material or the credential.
#[spec("substrate/install/005")]
#[test]
fn install_005_prepare_refuses_with_a_reason_and_never_repeats_a_key() {
    let cluster = Cluster::new();
    let out = std::process::Command::new(common::contained_deck_binary())
        .args([
            "cluster-deck",
            "owner-commands",
            "--context",
            "kind-dev",
            "--namespace",
            "team-a",
            "--name",
            "team-deck",
        ])
        .env_clear()
        .env("HOME", &cluster.root)
        .env("PATH", cluster.root.join("nowhere"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("kubectl was not found"),
        "{}",
        text(&out)
    );

    std::fs::write(cluster.state("ids"), "k7m2q4xa\n").unwrap();
    std::fs::write(
        cluster.state("secrets"),
        "dot-agent-deck-k7m2q4xa-link-server\n",
    )
    .unwrap();
    let out = cluster.prepare(&[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("dot-agent-deck-k7m2q4xa-link-client does not")
            && said.contains("--context kind-dev --namespace team-a delete secret dot-agent-deck-k7m2q4xa-link-server"),
        "{said}"
    );
    assert!(!cluster.values().exists(), "no values file for a half deck");

    let cluster = Cluster::new();
    std::fs::write(cluster.state("fail-create"), "").unwrap();
    let out = cluster.prepare(&[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("not shown") && !said.contains("BEGIN") && !said.contains("stringData"),
        "{said}"
    );
    for key in cluster.key_material() {
        assert!(!said.contains(&key), "a key in the refusal");
    }
    assert!(
        said.contains("Already done: Created namespace team-a."),
        "{said}"
    );

    let cluster = Cluster::new();
    let out = cluster.run(&[
        "prepare",
        "--context",
        "kind-dev",
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
        "--cpu",
        "lots",
        "--memory",
        "8Gi",
        "--values-file",
        "v.yaml",
    ]);
    assert!(text(&out).contains("--cpu:"), "{}", text(&out));
    assert!(cluster.calls().is_empty(), "nothing ran");

    let token = format!("sk-ant-api03-{}", "Zq9Xw8Vu".repeat(12));
    let out = cluster.run(&[
        "prepare",
        "--context",
        &token,
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
        "--cpu",
        "2",
        "--memory",
        "8Gi",
        "--values-file",
        "v.yaml",
    ]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        said.contains("credential") && !said.contains(&token),
        "{said}"
    );
    assert!(cluster.calls().is_empty(), "nothing ran");
}

/// Scenario: Run `cluster-deck owner-commands` for a prepared deck, with a kubeconfig and a Secret namespace. It prints the Substrate owner's step for that deck's id: the atespace, the editor binding for the deck's account, the router allow-list addition, the credential grant and the read of it, every kubectl command naming the context and the kubeconfig; for a name with no deck it says to run prepare first.
#[spec("substrate/install/006")]
#[test]
fn install_006_owner_commands_name_the_context_and_the_decks_id() {
    let cluster = Cluster::new();
    assert!(cluster.prepare(&[]).status.success());
    let id = cluster.read("ids").trim().to_string();
    let out = cluster.run(&[
        "owner-commands",
        "--kubeconfig",
        "/home/me/kube config",
        "--context",
        "kind-dev",
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
        "--secret-namespace",
        "dad-secrets",
    ]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    for needle in [
        format!("create atespace dot-agent-deck-{id}"),
        format!("user:system:serviceaccount:team-a:dot-agent-deck-{id}"),
        format!(
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-{id}"
        ),
        format!("- atespace: dot-agent-deck-{id}"),
        "allowedNamespaces: [dad-secrets]".to_string(),
    ] {
        assert!(said.contains(&needle), "{needle}:\n{said}");
    }
    for line in said.lines().filter(|l| l.starts_with("kubectl")) {
        assert!(
            line.starts_with("kubectl --kubeconfig '/home/me/kube config' --context kind-dev")
                || line.starts_with(
                    "kubectl ate --kubeconfig '/home/me/kube config' --context kind-dev"
                ),
            "{line}"
        );
    }
    let last = cluster.calls().pop().unwrap();
    assert_eq!(last[0], "--kubeconfig=/home/me/kube config");
    assert_eq!(last[1], "--context=kind-dev");

    let empty = Cluster::new();
    let out = empty.run(&[
        "owner-commands",
        "--context",
        "kind-dev",
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains("Run `dot-agent-deck cluster-deck prepare --context kind-dev"),
        "{}",
        text(&out)
    );
}

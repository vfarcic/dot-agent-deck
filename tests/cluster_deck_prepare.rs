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
/// names), `ids` (the deck ids the labels name), `install` (the install file
/// in the deck's ConfigMap, once it is installed), `releases` (the Secrets
/// Helm keeps for a release of the deck's name). `fail-create` makes the
/// Secrets' create fail: with the server's refusal it names (`forbidden`,
/// `exists`, `notfound`, `unauthorized`, `connect`), or else repeating its
/// input, as a server error might. `with-key` adds to that refusal excerpts
/// of the private key it was sent, of every length and in three forms.
const STUB: &str = r#"#!/bin/bash
dir="$(dirname "$0")/../cluster"
n=$(ls "$dir"/stdin-* 2>/dev/null | wc -l)
for a in "$@"; do printf '%s\n' "$a" >> "$dir/calls"; done
printf '\n' >> "$dir/calls"
args=" $* "
case "$args" in
  *" get secrets,statefulsets "*) cat "$dir/ids" 2>/dev/null || true ;;
  *" get clustertrustbundles "*) echo servicedns.podcert.ate.dev/identity ;;
  *" get deployment ate-api-server "*) echo 'ghcr.io/agent-substrate/ateapi:v1.0.1@sha256:0123' ;;
  *" get namespace "*) if [ -e "$dir/ns" ]; then printf 'team-a|%s' "$(cat "$dir/label" 2>/dev/null)"; fi ;;
  *" create namespace "*) touch "$dir/ns" ;;
  *" label namespace "*) printf true > "$dir/label" ;;
  *" get secrets "*" owner=helm,"*) cat "$dir/releases" 2>/dev/null || true ;;
  *" get statefulset "*) ;;
  *" get secrets "*) cat "$dir/secrets" 2>/dev/null || true ;;
  *" get configmap "*) cat "$dir/install" 2>/dev/null || true ;;
  *" create --filename=- "*)
    cat > "$dir/stdin-$n"
    if [ -e "$dir/fail-create" ]; then
      case "$(cat "$dir/fail-create")" in
        forbidden) said='Error from server (Forbidden): error when creating "STDIN": secrets is forbidden: User "kind-dev" cannot create resource "secrets" in API group "" in the namespace "team-a"' ;;
        exists) said='Error from server (AlreadyExists): error when creating "STDIN": secrets "dot-agent-deck-k7m2q4xa-link-server" already exists' ;;
        notfound) said='Error from server (NotFound): error when creating "STDIN": namespaces "team-a" not found' ;;
        unauthorized) said='error: You must be logged in to the server (Unauthorized)' ;;
        connect) said='The connection to the server 127.0.0.1:6443 was refused - did you specify the right host or port?' ;;
        *) said="Error from server: $(cat "$dir/stdin-$n")" ;;
      esac
      if [ -e "$dir/with-key" ]; then
        key=$(grep -o '"tls.key":"[^"]*"' "$dir/stdin-$n" | head -1 | sed 's/^"tls.key":"//; s/"$//')
        body=${key#*KEY-----\\n}
        body=${body%%\\n-----END*}
        flat=${body//\\n/}
        spaced=$(printf '%s' "$flat" | sed 's/..../& /g')
        for form in "$body" "$flat" "$spaced"; do
          for len in $(seq 1 ${#form}); do said="$said; ${form:3:$len}"; done
        done
      fi
      printf '%s\n' "$said" >&2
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
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = std::process::Command::new(common::contained_deck_binary());
        command
            .arg("cluster-deck")
            .args(args)
            .env_clear()
            .env("HOME", &self.root)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("DOT_AGENT_DECK_KUBECTL", self.root.join("bin/kubectl"))
            .env("DOT_AGENT_DECK_STATE_DIR", self.root.join("state"));
        command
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
        "name: \"team-deck\"",
        &format!("id: \"{id}\""),
        "cpu: \"2\"",
        "memory: \"8Gi\"",
        "className: \"fast-ssd\"",
    ] {
        assert!(values.contains(line), "{line}:\n{values}");
    }
    assert!(
        said.contains("helm install team-deck ")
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
    assert_eq!(again, ["get"; 6], "only reads the second time");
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

/// Scenario: Run `cluster-deck owner-commands` with a kubeconfig for a deck installed with credentials in two namespaces. It prints the Substrate owner's step for that deck's id: the atespace, the editor binding for the deck's account, the router allow-list addition and a credential grant for exactly those namespaces, every kubectl command naming the context and the kubeconfig. Before the install it says to install first, with no credentials it asks for no grant, and for a name with no deck it says to run prepare first.
#[spec("substrate/install/006")]
#[test]
fn install_006_owner_commands_name_the_context_and_the_decks_id() {
    let cluster = Cluster::new();
    assert!(cluster.prepare(&[]).status.success());
    let id = cluster.read("ids").trim().to_string();
    let owner = || {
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
        ]);
        let said = text(&out);
        assert!(out.status.success(), "{said}");
        said
    };
    let said = owner();
    assert!(said.contains("The deck is not installed yet"), "{said}");
    std::fs::write(
        cluster.state("install"),
        "atespace = \"x\"\ncredentials = [\n]\n",
    )
    .unwrap();
    let said = owner();
    assert!(
        said.contains("installed with no credentials") && !said.contains("allowedNamespaces"),
        "{said}"
    );
    std::fs::write(
        cluster.state("install"),
        "credentials = [\n  { for = \"openai\", secret = \"dad-secrets/openai/api-key\" },\n  { for = \"git:github.com\", secret = \"team-a/github\" },\n]\n",
    )
    .unwrap();
    let said = owner();
    for needle in [
        format!("create atespace dot-agent-deck-{id}"),
        format!("user:system:serviceaccount:team-a:dot-agent-deck-{id}"),
        format!(
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-{id}"
        ),
        format!("- atespace: dot-agent-deck-{id}"),
        "allowedNamespaces: [dad-secrets, team-a]".to_string(),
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
    assert!(
        last.contains(&format!("dot-agent-deck-{id}-install")),
        "{last:?}"
    );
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

/// Whether `said` holds any eight characters in a row of a line of `keys`.
fn repeats_a_key(said: &str, keys: &[String]) -> bool {
    keys.iter().any(|line| {
        line.as_bytes()
            .windows(8)
            .any(|w| said.contains(std::str::from_utf8(w).unwrap()))
    })
}

/// Scenario: Run `cluster-deck prepare` where the cluster refuses the link's Secrets as forbidden, as already existing, for a namespace not found, as unauthorized, where kubectl cannot reach the cluster, and with an error of no known kind, each once as the server says it and once with excerpts of the private key it was sent added, of every length and in three forms. Each run exits 1 naming the cause in the deck's own words and kubectl's exit status, and the two runs print exactly the same text: nothing kubectl said reaches the output.
#[spec("substrate/install/009")]
#[test]
fn install_009_a_refused_key_request_is_told_in_the_decks_own_words() {
    for (cause, says) in [
        ("forbidden", "the cluster refused: forbidden"),
        (
            "exists",
            "the cluster refused: one of the link's Secrets already exists",
        ),
        ("notfound", "the cluster refused: not found"),
        ("unauthorized", "the cluster refused: unauthorized"),
        ("connect", "kubectl could not reach the cluster"),
        ("other", "what kubectl said is not shown"),
    ] {
        let run = |with_key: bool| {
            let cluster = Cluster::new();
            std::fs::write(cluster.state("fail-create"), cause).unwrap();
            if with_key {
                std::fs::write(cluster.state("with-key"), "").unwrap();
            }
            let out = cluster.prepare(&[]);
            (out, cluster)
        };
        let (plain, _) = run(false);
        let (keyed, cluster) = run(true);
        let said = text(&keyed);
        assert_eq!(keyed.status.code(), Some(1), "{cause}: {said}");
        assert!(said.contains(says), "{cause}: {said}");
        assert!(said.contains("kubectl exited with 1"), "{cause}: {said}");
        assert_eq!(
            said,
            text(&plain),
            "{cause}: the key's excerpts changed what is shown"
        );
        let keys = cluster.key_material();
        assert!(!keys.is_empty());
        assert!(
            !repeats_a_key(&said, &keys),
            "{cause}: a key excerpt in {said}"
        );
        assert!(!cluster.values().exists(), "{cause}: no values file");
    }
}

/// Scenario: Type a made-up token that is also a valid Kubernetes name into each field of `cluster-deck prepare` and `owner-commands` in turn: the context, the namespace, the deck's name, the storage class, the kubeconfig and values-file paths, the chart, the sizes and each part of a credential. Each run exits 1 saying that the field looks like a credential, repeats the token nowhere, runs no kubectl and writes no values file.
#[spec("substrate/install/010")]
#[test]
fn install_010_a_credential_in_any_typed_field_is_refused_before_kubectl() {
    // Made up, and a valid DNS label: lowercase letters, digits and `-`.
    let token = format!("glpat-{}", "x7k2m9q4".repeat(3));
    let cluster = Cluster::new();
    let values = cluster.values();
    let values = values.to_str().unwrap();
    let in_path = format!("/home/me/{token}/values.yaml");
    let kubeconfig = format!("/home/me/{token}/config");
    let chart = format!("oci://ghcr.io/{token}/charts");
    let prepare = |flag: &str, value: &str| {
        let mut args: Vec<String> = [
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
            values,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        match args.iter().position(|a| a == flag) {
            Some(i) => args[i + 1] = value.to_string(),
            None => args.extend([flag.to_string(), value.to_string()]),
        }
        args
    };
    let mut runs: Vec<(String, Vec<String>)> = [
        ("--context", token.as_str()),
        ("--namespace", token.as_str()),
        ("--name", token.as_str()),
        ("--storage-class", token.as_str()),
        ("--kubeconfig", kubeconfig.as_str()),
        ("--values-file", in_path.as_str()),
        ("--chart", chart.as_str()),
        ("--cpu", token.as_str()),
        ("--memory", token.as_str()),
        ("--credential", token.as_str()),
        ("--credential", &format!("openai={token}")),
        ("--credential", &format!("openai={token}/openai/api-key")),
        (
            "--credential",
            &format!("openai=dad-secrets/{token}/api-key"),
        ),
        (
            "--credential",
            &format!("openai=dad-secrets/openai/{token}"),
        ),
        (
            "--credential",
            &format!("git:github.com=dad-secrets/{token}"),
        ),
        (
            "--credential",
            &format!("git:{token}.example.com=dad-secrets/git"),
        ),
    ]
    .iter()
    .map(|(flag, value)| (flag.to_string(), prepare(flag, value)))
    .collect();
    let owner = [
        "owner-commands",
        "--context",
        "kind-dev",
        "--namespace",
        &token,
        "--name",
        "team-deck",
    ];
    runs.push((
        "owner-commands --namespace".into(),
        owner.iter().map(|s| s.to_string()).collect(),
    ));
    for (what, args) in runs {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = cluster.run(&args);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(1), "{what}: {said}");
        assert!(said.contains("credential"), "{what}: {said}");
        assert!(!said.contains(&token), "{what} repeated the token: {said}");
        assert!(cluster.calls().is_empty(), "{what}: kubectl ran");
        assert!(!cluster.values().exists(), "{what}: a values file");
    }
}

/// The stand-in for the router step: `get` prints the router's arguments in
/// `$STATE/args` as the jsonpath asks for them (one per line for a `range`,
/// else a JSON list), and `patch` leaves `$STATE/patched`.
const ROUTER_STUB: &str = r#"#!/bin/bash
for a in "$@"; do
  if [ "$a" = patch ]; then touch "$STATE/patched"; exit 0; fi
done
case " $* " in
  *range*) cat "$STATE/args" ;;
  *) printf '['; sed 's/.*/"&"/' "$STATE/args" | paste -sd, - | tr -d '\n'; printf ']' ;;
esac
"#;

/// Scenario: Run the router step that `owner-commands` prints, through bash, against a stand-in router whose allow-list holds the deck's SPIFFE ID exactly, holds it in a comma-separated list, holds only a longer ID that begins with it, names it in another argument, or holds nothing. Only the first two skip the change; each of the others adds the deck's ID.
#[spec("substrate/install/011")]
#[test]
fn install_011_the_router_step_matches_the_decks_id_exactly() {
    let cluster = Cluster::new();
    assert!(cluster.prepare(&[]).status.success());
    let id = cluster.read("ids").trim().to_string();
    let out = cluster.run(&[
        "owner-commands",
        "--context",
        "kind-dev",
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
    ]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let step = said
        .lines()
        .skip_while(|l| !l.starts_with("# 3."))
        .find(|l| l.starts_with("kubectl"))
        .unwrap_or_else(|| panic!("no router step in {said}"))
        .to_string();
    let spiffe = format!("spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-{id}");
    let flag = "--ingress-allowed-spiffe-ids";
    let bin = cluster.root.join("router-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("kubectl"), ROUTER_STUB).unwrap();
    std::fs::set_permissions(bin.join("kubectl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    for (case, args, skips) in [
        (
            "exact",
            vec!["--port=8444".to_string(), format!("{flag}={spiffe}")],
            true,
        ),
        (
            "listed",
            vec![format!(
                "{flag}=spiffe://cluster.local/ns/other/sa/x,{spiffe}"
            )],
            true,
        ),
        ("longer", vec![format!("{flag}={spiffe}-old")], false),
        ("elsewhere", vec![format!("--note={spiffe}")], false),
        ("none", vec![], false),
    ] {
        let state = cluster.root.join(format!("router-{case}"));
        std::fs::create_dir_all(&state).unwrap();
        let mut list = args.join("\n");
        if !list.is_empty() {
            list.push('\n');
        }
        std::fs::write(state.join("args"), list).unwrap();
        let ran = std::process::Command::new("/bin/bash")
            .args(["-c", &step])
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("STATE", &state)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{case}: {}", text(&ran));
        assert_eq!(!state.join("patched").exists(), skips, "{case}: {step}");
    }
}

/// Scenario: Run `cluster-deck prepare` with a credential of each kind, with none, and with ones it refuses: no `=`, something unknown, a git host that is an address, a reference with too few parts and the same purpose twice. The values file holds the rows in the order given, or no list at all; each refusal exits 1 naming `--credential` and what to give, and runs no kubectl and writes no file.
#[spec("substrate/creds/017")]
#[test]
fn creds_017_prepare_writes_the_credentials_it_is_given() {
    let cluster = Cluster::new();
    let out = cluster.prepare(&[
        "--credential",
        "claude-subscription=dad-secrets/claude/token",
        "--credential",
        "anthropic=dad-secrets/anthropic/api-key",
        "--credential",
        "openai=dad-secrets/openai/api-key",
        "--credential",
        "git:GitHub.com=dad-secrets/github",
        "--credential",
        "custom:me.openai.azure.com=dad-secrets/azure/key,env=AZURE_OPENAI_API_KEY,header=Api-Key,prefix=",
    ]);
    assert!(out.status.success(), "{}", text(&out));
    let values = std::fs::read_to_string(cluster.values()).unwrap();
    let list = values.split_once("credentials:\n").expect(&values).1;
    assert!(
        list.starts_with(concat!(
            "  - for: \"claude-subscription\"\n    secret: \"dad-secrets/claude/token\"\n",
            "  - for: \"anthropic\"\n    secret: \"dad-secrets/anthropic/api-key\"\n",
            "  - for: \"openai\"\n    secret: \"dad-secrets/openai/api-key\"\n",
            "  - for: \"git:github.com\"\n    secret: \"dad-secrets/github\"\n",
            "  - for: \"custom:me.openai.azure.com\"\n    secret: \"dad-secrets/azure/key\"\n",
            "    header: \"api-key\"\n    prefix: \"\"\n    env: \"AZURE_OPENAI_API_KEY\"\n",
        )),
        "{values}"
    );

    let none = Cluster::new();
    assert!(none.prepare(&[]).status.success());
    let values = std::fs::read_to_string(none.values()).unwrap();
    assert!(!values.contains("credentials"), "{values}");

    let refusing = Cluster::new();
    for (flags, says) in [
        (["anthropic"].as_slice(), "FOR=REF"),
        (&["gemini=a/b/c"], "claude-subscription"),
        (&["git:10.0.0.1=a/b"], "give a host name"),
        (&["openai=a/b"], "namespace/secret/key"),
        (&["git:github.com=a/b/c"], "namespace/secret"),
        (&["openai=a/b/c", "openai=a/b/d"], "openai is listed twice"),
        (&["custom:x.example.com=a/b/c"], "give env"),
        (
            &["openai=a/b/c", "custom:api.openai.com=a/b/d,env=K"],
            "openai already sets the header authorization for api.openai.com",
        ),
    ] {
        let args: Vec<&str> = flags.iter().flat_map(|f| ["--credential", f]).collect();
        let out = refusing.prepare(&args);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(1), "{flags:?}: {said}");
        assert!(
            said.contains("--credential")
                && said.contains(says)
                && said.contains("Nothing was run."),
            "{flags:?}: {said}"
        );
        assert!(refusing.calls().is_empty(), "{flags:?}: kubectl ran");
        assert!(!refusing.values().exists(), "{flags:?}: a values file");
    }
}

/// With `HELM_DRIVER` keeping Helm's releases outside Secrets, `check`,
/// `prepare` and `credentials` each say to unset it and run nothing.
#[test]
fn another_helm_driver_is_refused_before_anything_runs() {
    let cluster = Cluster::new();
    let target = [
        "--context",
        "kind-dev",
        "--namespace",
        "team-a",
        "--name",
        "team-deck",
    ];
    let values = cluster.values();
    let size = [
        "--cpu",
        "2",
        "--memory",
        "8Gi",
        "--values-file",
        values.to_str().unwrap(),
    ];
    for (command, more) in [
        ("check", &[][..]),
        ("prepare", &size[..]),
        ("credentials", &["--none", "--yes"][..]),
    ] {
        let args: Vec<&str> = [command]
            .iter()
            .chain(&target)
            .chain(more)
            .copied()
            .collect();
        let out = cluster
            .command(&args)
            .env("HELM_DRIVER", "configmap")
            .output()
            .unwrap();
        let said = text(&out);
        assert!(!out.status.success(), "{command}: {said}");
        assert!(said.contains("Unset HELM_DRIVER"), "{command}: {said}");
        assert!(cluster.calls().is_empty(), "{command}: kubectl ran");
    }
    assert!(!cluster.values().exists());
    let mut args = vec!["prepare"];
    args.extend(target);
    args.extend(size);
    let out = cluster
        .command(&args)
        .env("HELM_DRIVER", "secret")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
}

/// `prepare` creates nothing and shows no install command when Helm holds the
/// name for another release, or for this deck's own that something may still
/// be changing. A free name gets `helm install`, which refuses one taken
/// meanwhile, and this deck's own failed install `helm upgrade --install`.
#[test]
fn prepare_refuses_a_name_helm_holds_for_another_release() {
    let release = r#"{"items":[{"metadata":{"name":"sh.helm.release.v1.team-deck.v1"}}]}"#;
    let cluster = Cluster::new();
    std::fs::write(cluster.state("releases"), release).unwrap();
    let out = cluster.prepare(&[]);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("Helm release named team-deck that is not this deck's")
            && said.contains("choose another name")
            && said.contains("Nothing was created"),
        "{said}"
    );
    assert!(!said.contains("helm upgrade"), "{said}");
    assert!(!cluster.values().exists());
    for call in cluster.calls() {
        assert!(
            !call.iter().any(|word| word == "create" || word == "label"),
            "{call:?}"
        );
    }

    let cluster = Cluster::new();
    let first = text(&cluster.prepare(&[]));
    assert!(
        first.contains("helm install team-deck ") && !first.contains("helm up"),
        "{first}"
    );
    std::fs::write(cluster.state("releases"), release).unwrap();
    let id = cluster.read("ids").lines().next().unwrap().to_string();
    let helm = cluster.root.join("bin/helm");
    for (status, unfinished) in [
        ("pending-install", true),
        ("uninstalling", true),
        ("failed", false),
    ] {
        std::fs::write(
            &helm,
            format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n  'get metadata') echo '{{\"chart\":\"dot-agent-deck\",\"status\":\"{status}\"}}' ;;\n  'get manifest') printf 'kind: StatefulSet\\nmetadata:\\n  name: dot-agent-deck-{id}\\n  labels:\\n    deck.devopstoolkit.ai/id: \"{id}\"\\n' ;;\n  *) exit 2 ;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = cluster.prepare(&[]);
        let said = text(&out);
        assert_eq!(out.status.success(), !unfinished, "{status}: {said}");
        if unfinished {
            assert!(
                said.contains("may still be running")
                    && said.contains("clear it with helm uninstall team-deck --kube-context kind-dev --namespace team-a")
                    && said.contains("Nothing was created"),
                "{status}: {said}"
            );
            assert!(
                !said.contains("helm install") && !said.contains("helm up"),
                "{said}"
            );
        } else {
            assert!(
                said.contains("helm upgrade --install team-deck ") && !said.contains("helm un"),
                "{said}"
            );
        }
    }
}

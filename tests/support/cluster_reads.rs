//! A pretend cluster for the `cluster-deck` commands that only read: a
//! stand-in `kubectl` that answers each question from a file, and the objects
//! of a deck as the chart renders them. It refuses every command that would
//! change something, unless the test allows the ones `prepare` runs with
//! [`Reads::allow_prepare`].

#![allow(dead_code)]

use crate::common;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Output;

pub const ID: &str = "k7m2q4xa";

/// Each question is answered from the file named here, or refused with the
/// text of `<file>.err`. `denied` lists what `auth can-i` says no to, one
/// `<verb> <resource>[/<subresource>]` per line. `calls` records every call.
const STUB: &str = r#"#!/bin/bash
dir="$(dirname "$0")/../cluster"
printf '%s\n' "$*" >> "$dir/calls"
args=" $* "
ns=$(printf '%s\n' "$@" | sed -n 's/^--namespace=//p')
case "$args" in
  *" auth can-i "*)
    asked=$(printf '%s' "$args" | sed 's/.* auth can-i \([^ ]* [^ ]*\) .*/\1/')
    sub=$(printf '%s\n' "$@" | sed -n 's/^--subresource=/\//p')
    asked="$asked$sub"
    if [ -e "$dir/can-i.err" ]; then cat "$dir/can-i.err" >&2; exit 1; fi
    if grep -qxF "$asked" "$dir/denied" 2>/dev/null; then echo no; exit 1; fi
    echo yes; exit 0 ;;
  *" version "*) f=version ;;
  *" get clustertrustbundles "*) f=bundles ;;
  *" get deployment ate-api-server "*) f=images ;;
  *" get namespace "*) f=namespace ;;
  *" get namespaces "*) f=namespaces ;;
  *" get storageclasses "*) f=classes ;;
  *" get secrets,statefulsets "*) f=ids ;;
  *" get statefulsets "*) f=sets; if [ -n "$ns" ] && [ -e "$dir/sets-$ns" -o -e "$dir/sets-$ns.err" ]; then f="sets-$ns"; fi ;;
  *" get statefulset "*) f=set ;;
  *" get pod "*) f=pod ;;
  *" get services "*) f=services ;;
  *" get ingresses.networking.k8s.io "*) f=ingresses ;;
  *" get secrets "*" owner=helm,"*) f=releases ;;
  *" get secrets "*) f=secrets ;;
  *" get secret "*) f="secret-$ns-$(printf '%s' "$args" | sed 's/.* get secret \([^ ]*\) .*/\1/')" ;;
  *" get configmap k8s-credential-provider-namespace-policy "*) f=policy ;;
  *" get configmap "*) f=install ;;
  *" get workerpools.ate.dev "*) f=pools ;;
  *" config get-contexts "*) f=contexts ;;
  *" config current-context "*) f=current ;;
  *" create namespace "*|*" label namespace "*)
    if [ ! -e "$dir/writable" ]; then echo "the stand-in kubectl refuses: $*" >&2; exit 3; fi
    exit 0 ;;
  *" create --filename=- "*)
    if [ ! -e "$dir/writable" ]; then echo "the stand-in kubectl refuses: $*" >&2; exit 3; fi
    # What prepare sends holds the link's keys: read and dropped, never kept.
    cat > /dev/null; exit 0 ;;
  *) echo "the stand-in kubectl refuses: $*" >&2; exit 3 ;;
esac
if [ -e "$dir/$f.err" ]; then cat "$dir/$f.err" >&2; exit 1; fi
cat "$dir/$f" 2>/dev/null || true
"#;

pub struct Reads {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
}

impl Reads {
    /// A cluster that can take a deck: Substrate v1.0.1, every permission, a
    /// default StorageClass, no deck, and two workers of 8 CPU and 32Gi.
    pub fn new() -> Self {
        let dir = common::harness_tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("cluster")).unwrap();
        let stub = root.join("bin/kubectl");
        std::fs::write(&stub, STUB).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let reads = Self { _dir: dir, root };
        let items = |items: Value| json!({"items": items}).to_string();
        for (name, content) in [
            (
                "version",
                json!({"serverVersion": {"gitVersion": "v1.36.1"}}).to_string(),
            ),
            (
                "bundles",
                "servicedns.podcert.ate.dev/identity\n".to_string(),
            ),
            (
                "images",
                "ghcr.io/agent-substrate/ateapi:v1.0.1@sha256:0123\n".to_string(),
            ),
            ("namespace", "team-a|true".to_string()),
            (
                "classes",
                items(json!([
                    {"metadata": {"name": "fast-ssd"}},
                    {"metadata": {"name": "standard", "annotations": {
                        "storageclass.kubernetes.io/is-default-class": "true"}}},
                ])),
            ),
            ("ingresses", items(json!([]))),
            (
                "pools",
                items(json!([{
                    "spec": {"template": {"resources": {"limits": {"cpu": "8", "memory": "32Gi"}}}},
                    "status": {"readyReplicas": 2},
                }])),
            ),
        ] {
            reads.set(name, &content);
        }
        reads
    }

    /// [`Self::new`] with the deck `team-deck` installed in `team-a`, as the
    /// chart renders it and the API server stores it.
    pub fn with_deck() -> Self {
        let reads = Self::new();
        let set = statefulset("team-a", "team-deck", ID);
        reads.set_decks("sets", &[&set]);
        reads.set("set", &set.to_string());
        reads.set("pod", &pod(&set).to_string());
        reads.set("secrets", &secret_facts(ID));
        reads.set(
            "install",
            "credentials = [\n  { for = \"anthropic\", secret = \"keys/anthropic/api-key\" },\n  { for = \"git:github.com\", secret = \"keys/github\" },\n]\n",
        );
        reads.set("secret-keys-anthropic", "there\napi-key\n");
        reads.set("secret-keys-github", "there\nbasic\ntoken\n");
        reads.set(
            "policy",
            &format!("policies:\n- atespace: dot-agent-deck-{ID}\n  allowedNamespaces: [keys]\n"),
        );
        reads
    }

    /// Let the stand-in accept the writes `cluster-deck prepare` runs: the
    /// namespace's create and label, and the link's Secrets, whose content it
    /// drops.
    pub fn allow_prepare(&self) {
        self.set("writable", "");
    }

    pub fn set(&self, name: &str, content: &str) {
        std::fs::write(self.root.join("cluster").join(name), content).unwrap();
    }

    /// Answer the question `name` with a line for each StatefulSet, as
    /// `kubectl` prints the fields asked for.
    pub fn set_decks(&self, name: &str, sets: &[&Value]) {
        let word = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let lines = sets.iter().map(|set| {
            let (meta, labels) = (&set["metadata"], &set["metadata"]["labels"]);
            let ready = set["status"]["readyReplicas"].as_u64();
            format!(
                "{}\t{}\t{}\t{}\n",
                word(&meta["namespace"]),
                word(&labels["deck.devopstoolkit.ai/name"]),
                word(&labels["deck.devopstoolkit.ai/id"]),
                ready.map(|n| n.to_string()).unwrap_or_default()
            )
        });
        self.set(name, &lines.collect::<String>());
    }

    /// The namespace's Services, each a name and a selector or null, as
    /// `kubectl` prints the two.
    pub fn set_services(&self, services: &[(&str, Value)]) {
        let lines = services.iter().map(|(name, selector)| match selector {
            Value::Null => format!("{name}\t\n"),
            selector => format!("{name}\t{selector}\n"),
        });
        self.set("services", &lines.collect::<String>());
    }

    /// Make the question answered from `name` fail, with `said`.
    pub fn fail(&self, name: &str, said: &str) {
        self.set(&format!("{name}.err"), &format!("{said}\n"));
    }

    /// Change the JSON object answered from `name`.
    pub fn change(&self, name: &str, change: impl FnOnce(&mut Value)) {
        let path = self.root.join("cluster").join(name);
        let mut value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut value);
        std::fs::write(path, value.to_string()).unwrap();
    }

    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("cluster/calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Run the built command with `args`.
    pub fn cli(&self, args: &[&str]) -> Output {
        std::process::Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", "/usr/bin:/bin")
            .env("DOT_AGENT_DECK_KUBECTL", self.root.join("bin/kubectl"))
            .env("DOT_AGENT_DECK_STATE_DIR", self.root.join("state"))
            .env("DOT_AGENT_DECK_REMOTES", self.root.join("remotes.toml"))
            .env("DOT_AGENT_DECK_LOG", self.root.join("log"))
            .output()
            .unwrap()
    }

    /// Run `cluster-deck <command>` for `team-deck` in `team-a`.
    pub fn cluster_deck(&self, command: &str, extra: &[&str]) -> Output {
        let mut args = vec![
            "cluster-deck",
            command,
            "--context",
            "kind-dev",
            "--namespace",
            "team-a",
            "--name",
            "team-deck",
        ];
        args.extend_from_slice(extra);
        self.cli(&args)
    }
}

pub fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// What `verify`'s template prints for the two Secrets `prepare` makes.
pub fn secret_facts(id: &str) -> String {
    ["server", "client"]
        .map(|side| {
            let name = format!("dot-agent-deck-{id}-link-{side}");
            [
                "there",
                "mark app.kubernetes.io/component",
                "mark app.kubernetes.io/name",
                "mark deck.devopstoolkit.ai/id",
                "mark deck.devopstoolkit.ai/name",
            ]
            .map(|fact| format!("{name} {fact}\n"))
            .concat()
        })
        .concat()
}

/// The deck's StatefulSet, as the chart renders it. `tests/chart_render.rs`
/// checks `verify` against the rendered chart itself.
pub fn statefulset(namespace: &str, name: &str, id: &str) -> Value {
    let workload = format!("dot-agent-deck-{id}");
    let labels = json!({
        "app.kubernetes.io/name": "dot-agent-deck",
        "app.kubernetes.io/managed-by": "Helm",
        "deck.devopstoolkit.ai/id": id,
        "deck.devopstoolkit.ai/name": name,
    });
    json!({
        "metadata": {"name": workload, "namespace": namespace, "labels": labels},
        "spec": {
            "replicas": 1,
            "template": {
                "metadata": {"labels": labels},
                "spec": {
                    "serviceAccountName": workload,
                    "automountServiceAccountToken": false,
                    "securityContext": {
                        "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532,
                        "fsGroup": 65532, "seccompProfile": {"type": "RuntimeDefault"},
                    },
                    "containers": [{
                        "name": "deck",
                        "securityContext": {
                            "allowPrivilegeEscalation": false, "privileged": false,
                            "readOnlyRootFilesystem": true, "capabilities": {"drop": ["ALL"]},
                        },
                        "volumeMounts": [
                            {"name": "cluster", "mountPath": "/run/dot-agent-deck/cluster", "readOnly": true},
                            {"name": "link", "mountPath": "/run/dot-agent-deck/link", "readOnly": true},
                            {"name": "state", "mountPath": "/var/lib/dot-agent-deck"},
                            {"name": "tmp", "mountPath": "/tmp"},
                        ],
                    }],
                    "volumes": [
                        {"name": "cluster", "projected": {"defaultMode": 288, "sources": [
                            {"configMap": {"name": format!("{workload}-install"), "items": [{"key": "install.toml", "path": "install.toml"}]}},
                            {"clusterTrustBundle": {"signerName": "servicedns.podcert.ate.dev/identity", "labelSelector": {"matchLabels": {"podcert.ate.dev/canarying": "live"}}, "path": "substrate-ca.crt"}},
                            {"serviceAccountToken": {"audience": "api.ate-system.svc", "expirationSeconds": 3600, "path": "control-api-token"}},
                            {"podCertificate": {"signerName": "podidentity.podcert.ate.dev/identity", "keyType": "ECDSAP256", "credentialBundlePath": "router-identity.pem"}},
                            {"serviceAccountToken": {"expirationSeconds": 3600, "path": "kubernetes-token"}},
                            {"configMap": {"name": "kube-root-ca.crt", "items": [{"key": "ca.crt", "path": "kubernetes-ca.crt"}]}},
                        ]}},
                        {"name": "link", "secret": {"secretName": format!("{workload}-link-server"), "defaultMode": 288}},
                        {"name": "tmp", "emptyDir": {"sizeLimit": "64Mi"}},
                    ],
                },
            },
            "volumeClaimTemplates": [{"metadata": {"name": "state"}}],
        },
        "status": {"readyReplicas": 1},
    })
}

/// The running pod of a StatefulSet, with what the API server adds.
pub fn pod(set: &Value) -> Value {
    let workload = set["metadata"]["name"].as_str().unwrap();
    let mut pod = json!({
        "metadata": {
            "name": format!("{workload}-0"),
            "labels": set["spec"]["template"]["metadata"]["labels"],
        },
        "spec": set["spec"]["template"]["spec"],
        "status": {
            "phase": "Running",
            "containerStatuses": [{
                "name": "deck", "ready": true, "restartCount": 0,
                "state": {"running": {"startedAt": "2026-12-20T10:00:00Z"}}, "lastState": {},
            }],
        },
    });
    pod["spec"]["containers"][0]["securityContext"]["procMount"] = json!("Default");
    for source in pod["spec"]["volumes"][0]["projected"]["sources"]
        .as_array_mut()
        .unwrap()
    {
        if source["podCertificate"].is_object() {
            source["podCertificate"]["maxExpirationSeconds"] = json!(86400);
        }
    }
    pod["spec"]["volumes"].as_array_mut().unwrap().push(json!({
        "name": "state",
        "persistentVolumeClaim": {"claimName": format!("state-{workload}-0")},
    }));
    pod
}

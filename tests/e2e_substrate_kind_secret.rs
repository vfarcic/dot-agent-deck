#![cfg(feature = "e2e")]
#![cfg(target_os = "linux")]

//! PRD #2662 M2: `scripts/substrate-kind.sh secret` and `secret-delete`
//! against a stand-in cluster — fake `docker`, `kind` and `kubectl` that keep
//! the cluster's namespaces, Secrets and credential policy in files — so the
//! ownership rules of the real-agent test's Secret are checked without KinD
//! and without a real key: what `secret` creates is labelled and undone when
//! it fails part way, and `secret-delete` removes only that.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use spec::spec;

#[path = "support/substrate_secret.rs"]
mod substrate_secret;
use substrate_secret::SecretGuard;

const CLUSTER: &str = "dad-secret-test";
const ATESPACE: &str = "dad-kind";
/// Not a key: the stand-in cluster only stores it, and the test checks it
/// never appears on a command line.
const DUMMY_KEY: &str = "dummy-value-for-the-stand-in-cluster";
const OWNER: &str = "dot-agent-deck-substrate-kind";

/// `kubectl` with the cluster kept under `$FAKE_STATE`: `ns/<name>` holds a
/// namespace's `created-by` label, `secret/<ns>/<name>` a Secret's label, uid
/// and data, `others/<ns>/<kind>` the names of other objects of a kind its
/// discovery (`api-resources`) lists, `policy` the credential provider's
/// policy and `policy-by` its `granted-by` annotation. A listing answers only for the kinds it was asked for. `$FAKE_FAIL` names a step that fails. Every call is
/// logged (its arguments only) to `calls.log`. The stub's ConfigMap,
/// Deployment and Services are kept as `obj/<ns>/<kind>/<name>`, holding a
/// label and a uid.
const FAKE_KUBECTL: &str = r#"#!/usr/bin/env bash
set -u
S="${FAKE_STATE}"
args=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --context) shift 2 ;;
    *) args+=("$1"); shift ;;
  esac
done
set -- "${args[@]}"
ns=""
if [[ "${1:-}" == "-n" ]]; then ns="$2"; shift 2; fi
printf '%s %s\n' "${ns}" "$*" >>"${S}/calls.log"
fail() { [[ "${FAKE_FAIL:-}" == "$1" ]] && { echo "fake kubectl: failing $1" >&2; exit 1; }; return 0; }
field() { sed -n "s/^$1: //p" <<<"$2"; }
case "$1" in
  get)
    case "$2" in
      configmap/*|deployment/*|service/*)
        f="${S}/obj/${ns}/$2"
        [[ -f "${f}" ]] || exit 0
        if [[ "$*" == *metadata.uid* ]]; then sed -n 2p "${f}" | tr -d '\n'
        else printf '%s|%s' "${2#*/}" "$(sed -n 1p "${f}")"; fi
        ;;
      configmap)
        # The policy, and its `granted-by` annotation before it when asked for.
        if [[ "$*" == *annotations.granted-by* ]]; then
          if [[ -f "${S}/policy-by" ]]; then cat "${S}/policy-by"; fi
          printf '|'
        fi
        cat "${S}/policy"
        ;;
      secrets)
        fail list-secrets
        for f in "${S}/secret/${ns}"/*; do if [[ -f "${f}" ]]; then echo "secret/$(basename "${f}")"; fi; done
        ;;
      namespace/*)
        n="${2#namespace/}"
        if [[ -f "${S}/ns/${n}" ]]; then printf '%s|%s' "${n}" "$(cat "${S}/ns/${n}")"; fi
        ;;
      secret/*)
        n="${2#secret/}"; f="${S}/secret/${ns}/${n}"
        fail "get-${n}"
        if [[ "$*" == *metadata.uid* ]]; then
          if [[ -f "${f}" ]]; then sed -n 2p "${f}" | tr -d '\n'; fi
          exit 0
        fi
        if [[ -f "${f}" ]]; then printf '%s|%s' "${n}" "$(sed -n 1p "${f}")"; fi
        ;;
      secret)
        f="${S}/secret/${ns}/$3"
        [[ -f "${f}" ]] || { echo "NotFound" >&2; exit 1; }
        sed -n 2p "${f}" | tr -d '\n'
        ;;
      *,*)
        fail list
        IFS=, read -r -a kinds <<<"$2"
        for k in "${kinds[@]}"; do
          case "${k}" in
            secrets) for f in "${S}/secret/${ns}"/*; do [[ -f "${f}" ]] && echo "secret/$(basename "${f}")"; done ;;
            configmaps)
              echo configmap/kube-root-ca.crt
              for f in "${S}/obj/${ns}/configmap"/*; do [[ -f "${f}" ]] && echo "configmap/$(basename "${f}")"; done ;;
            services) for f in "${S}/obj/${ns}/service"/*; do [[ -f "${f}" ]] && echo "service/$(basename "${f}")"; done ;;
            deployments.apps) for f in "${S}/obj/${ns}/deployment"/*; do [[ -f "${f}" ]] && echo "deployment.apps/$(basename "${f}")"; done ;;
            events) if [[ -d "${S}/obj/${ns}" ]]; then echo event/stub.17f; fi ;;
            serviceaccounts) echo serviceaccount/default ;;
            *) if [[ -f "${S}/others/${ns}/${k}" ]]; then cat "${S}/others/${ns}/${k}"; fi ;;
          esac
        done
        ;;
      *) echo "fake kubectl: unexpected get $*" >&2; exit 1 ;;
    esac
    ;;
  create)
    case "$2" in
      namespace) printf 'kind: Namespace\nname: %s\n' "$3" ;;
      secret)
        data="$(base64 -w0)"
        printf 'kind: Secret\nnamespace: %s\nname: %s\ndata: %s\n' "${ns}" "$4" "${data}"
        ;;
      configmap)
        value=""
        printf 'namespace: %s\nname: %s\n' "${ns}" "$3"
        for a in "$@"; do
          case "${a}" in
            --from-literal=namespace-policy.yaml=*) value="${a#--from-literal=namespace-policy.yaml=}" ;;
          esac
        done
        printf 'kind: ConfigMap\npolicy: %s\n' "$(printf '%s' "${value}" | base64 -w0)"
        ;;
      *) echo "fake kubectl: unexpected create $*" >&2; exit 1 ;;
    esac
    ;;
  label)
    label=""
    for a in "$@"; do
      case "${a}" in created-by=*) label="${a#created-by=}" ;; esac
    done
    cat
    printf 'label: %s\n' "${label}"
    ;;
  annotate)
    cat
    for a in "$@"; do
      case "${a}" in granted-by=*) printf 'granted-by: %s\n' "${a#granted-by=}" ;; esac
    done
    ;;
  apply)
    doc="$(cat)"
    case "$(field kind "${doc}")" in
      Namespace)
        n="$(field name "${doc}")"; mkdir -p "${S}/ns"
        if [[ -n "$(field label "${doc}")" || ! -f "${S}/ns/${n}" ]]; then
          printf '%s' "$(field label "${doc}")" >"${S}/ns/${n}"
        fi
        ;;
      Secret)
        fail secret-apply
        n="$(field name "${doc}")"; sns="$(field namespace "${doc}")"
        mkdir -p "${S}/secret/${sns}"; f="${S}/secret/${sns}/${n}"
        uid="$( [[ -f "${f}" ]] && sed -n 2p "${f}" || echo "uid-${RANDOM}${RANDOM}" )"
        printf '%s\n%s\n%s\n' "$(field label "${doc}")" "${uid}" "$(field data "${doc}")" >"${f}"
        ;;
      ConfigMap|Deployment|Service)
        n="$(field name "${doc}")"; sns="$(field namespace "${doc}")"
        if [[ -z "${n}" ]]; then
          n="$(sed -n 's/^metadata: {name: \([^,]*\),.*/\1/p' <<<"${doc}")"
          sns="$(sed -n 's/^metadata: {.*namespace: \([^},]*\).*/\1/p' <<<"${doc}")"
        fi
        if [[ "${sns}" != ate-system ]]; then
          k="$(field kind "${doc}")"; d="${S}/obj/${sns}/${k,,}"; mkdir -p "${d}"
          uid="$( [[ -f "${d}/${n}" ]] && sed -n 2p "${d}/${n}" || echo "uid-${RANDOM}${RANDOM}" )"
          printf '%s\n%s\n' "$(field label "${doc}")" "${uid}" >"${d}/${n}"
          exit 0
        fi
        fail policy-apply
        field policy "${doc}" | base64 -d >"${S}/policy"
        rm -f "${S}/policy-by"
        by="$(field granted-by "${doc}")"
        if [[ -n "${by}" ]]; then printf '%s' "${by}" >"${S}/policy-by"; fi
        ;;
      *) echo "fake kubectl: unexpected apply" >&2; exit 1 ;;
    esac
    ;;
  delete)
    if [[ "$2" == "--raw" ]]; then
      path="$3"; body="$5"
      sns="$(cut -d/ -f5 <<<"${path}")"; n="$(cut -d/ -f7 <<<"${path}")"
      f="${S}/secret/${sns}/${n}"
      case "${path}" in
        */configmaps/*) f="${S}/obj/${sns}/configmap/${n}" ;;
        */services/*) f="${S}/obj/${sns}/service/${n}" ;;
        /apis/apps/v1/*) f="${S}/obj/$(cut -d/ -f6 <<<"${path}")/deployment/$(cut -d/ -f8 <<<"${path}")" ;;
      esac
      want="$(sed -n 's/.*"uid":"\([^"]*\)".*/\1/p' "${body}")"
      [[ -f "${f}" && "$(sed -n 2p "${f}")" == "${want}" ]] || { echo "Conflict: uid precondition" >&2; exit 1; }
      rm -f "${f}"
    elif [[ "$2" == "namespace" ]]; then
      rm -rf "${S}/ns/$3" "${S}/secret/$3" "${S}/others/$3" "${S}/obj/$3"
    else
      echo "fake kubectl: unexpected delete $*" >&2; exit 1
    fi
    ;;
  rollout)
    case "$2" in
      restart) echo restart >>"${S}/restarts" ;;
      status) fail rollout-status ;;
    esac
    ;;
  wait) ;;
  api-resources)
    fail discovery
    printf '%s\n' configmaps deployments.apps events pods secrets serviceaccounts services \
      networkpolicies.networking.k8s.io widgets.example.com
    ;;
  *) echo "fake kubectl: unexpected $*" >&2; exit 1 ;;
esac
"#;

const FAKE_KIND: &str = r#"#!/usr/bin/env bash
case "$1 $2" in
  "get clusters") echo "${FAKE_CLUSTER}" ;;
  *) echo "fake kind: unexpected $*" >&2; exit 1 ;;
esac
"#;

/// A local Linux Docker Engine whose node container is `node-1`.
const FAKE_DOCKER: &str = r#"#!/usr/bin/env bash
case "$1" in
  info)
    case "$*" in
      *OperatingSystem*) echo "Ubuntu" ;;
      *OSType*) echo linux ;;
    esac ;;
  context) echo "unix:///var/run/docker.sock" ;;
  inspect) echo node-1 ;;
  *) echo "fake docker: unexpected $*" >&2; exit 1 ;;
esac
"#;

/// The stand-in cluster: the script's directory with the fakes in its
/// `bin`, the ownership record and env file `up` would have written, and an
/// empty credential policy.
struct Cluster {
    _dir: tempfile::TempDir,
    dir: PathBuf,
    state: PathBuf,
}

impl Cluster {
    fn new() -> Self {
        // Audit L2-1: dummy credentials only; never the host's Claude token.
        common::dummy_credentials_only();
        let dir = tempfile::Builder::new()
            .prefix("dad-kind-secret-")
            .tempdir_in(common::harness_temp_root())
            .expect("a scratch dir");
        let root = dir.path().to_path_buf();
        let bin = root.join("bin");
        let state = root.join("state");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(state.join("ns")).unwrap();
        for (name, body) in [
            ("kubectl", FAKE_KUBECTL),
            ("kind", FAKE_KIND),
            ("docker", FAKE_DOCKER),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, body).unwrap();
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join(format!("owner-{CLUSTER}")),
            format!("cluster={CLUSTER}\nnode=node-1\n"),
        )
        .unwrap();
        std::fs::write(
            root.join(format!("substrate-kind-{CLUSTER}.env")),
            format!("DAD_SUBSTRATE_KIND_CLUSTER={CLUSTER}\n"),
        )
        .unwrap();
        std::fs::write(state.join("policy"), "policies: []").unwrap();
        Self {
            _dir: dir,
            dir: root,
            state,
        }
    }

    fn run(&self, command: &str, fail: Option<&str>) -> Output {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/substrate-kind.sh");
        let mut process = Command::new("bash");
        process.arg(script);
        self.configure(&mut process, fail);
        process.arg(command).output().expect("run the script")
    }

    fn configure(&self, process: &mut Command, fail: Option<&str>) {
        let path = format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        process
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.dir)
            .env("DAD_SUBSTRATE_KIND_DIR", &self.dir)
            .env("DAD_SUBSTRATE_KIND_CLUSTER", CLUSTER)
            .env("DAD_SUBSTRATE_ATESPACE", ATESPACE)
            .env("ANTHROPIC_API_KEY", DUMMY_KEY)
            .env("FAKE_STATE", &self.state)
            .env("FAKE_CLUSTER", CLUSTER)
            .env("FAKE_FAIL", fail.unwrap_or(""));
    }

    fn command(&self, program: &str) -> Command {
        let mut command = if program == "script" {
            let mut command = Command::new("bash");
            command.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/substrate-kind.sh"));
            command
        } else {
            Command::new(self.dir.join("bin").join(program))
        };
        self.configure(&mut command, None);
        command
    }

    fn namespace(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.state.join("ns").join(name)).ok()
    }

    fn secret(&self, ns: &str, name: &str) -> Option<String> {
        std::fs::read_to_string(self.state.join("secret").join(ns).join(name)).ok()
    }

    fn put_secret(&self, ns: &str, name: &str, label: &str) {
        let dir = self.state.join("secret").join(ns);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), format!("{label}\nuid-{name}\ndata\n")).unwrap();
    }

    /// The stub's objects in `dad-stub`, as `kind/name`, sorted.
    fn stub_objects(&self) -> Vec<String> {
        let mut found = Vec::new();
        for kind in ["configmap", "deployment", "service"] {
            let dir = self.state.join("obj/dad-stub").join(kind);
            for entry in std::fs::read_dir(dir).into_iter().flatten() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                found.push(format!("{kind}/{name}"));
            }
        }
        found.sort();
        found
    }

    /// Someone else's object in `dad-stub`: no label of the script's.
    fn put_foreign(&self, kind: &str, name: &str) -> PathBuf {
        let dir = self.state.join("obj/dad-stub").join(kind);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), "\nuid-foreign\n").unwrap();
        dir.join(name)
    }

    /// Record an agent image in the env file, as `image` does.
    fn with_image(&self) {
        let path = self.dir.join(format!("substrate-kind-{CLUSTER}.env"));
        let env = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!("{env}DAD_SUBSTRATE_KIND_IMAGE=r/i@sha256:0\n"),
        )
        .unwrap();
    }

    fn policy(&self) -> String {
        std::fs::read_to_string(self.state.join("policy")).unwrap()
    }

    fn env_file(&self) -> String {
        std::fs::read_to_string(self.dir.join(format!("substrate-kind-{CLUSTER}.env"))).unwrap()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.state.join("calls.log")).unwrap_or_default()
    }
}

fn text(out: &Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn granted() -> String {
    format!("policies:\n- atespace: {ATESPACE}\n  allowedNamespaces:\n  - dad-secrets")
}

/// Scenario: on a stand-in cluster with nothing in it, create and delete the labelled Secret and grant with a dummy key. The live-test fixture removes its credentials on both normal exit and panic, and the key never appears on a command line.
#[spec("substrate/secret/001")]
#[test]
fn secret_001_setup_and_cleanup_round_trip() {
    let cluster = Cluster::new();
    let out = cluster.run("secret", None);
    assert!(out.status.success(), "secret: {}", text(&out));
    assert_eq!(cluster.namespace("dad-secrets").as_deref(), Some(OWNER));
    let secret = cluster
        .secret("dad-secrets", "anthropic")
        .expect("the Secret");
    assert!(secret.starts_with(&format!("{OWNER}\n")), "{secret}");
    assert_eq!(cluster.policy(), granted());
    assert!(
        cluster
            .env_file()
            .contains("DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET=dad-secrets/anthropic/api-key")
    );

    let out = cluster.run("secret-delete", None);
    assert!(out.status.success(), "secret-delete: {}", text(&out));
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), None);
    assert_eq!(cluster.namespace("dad-secrets"), None);
    assert_eq!(cluster.policy(), "policies: []");
    assert!(!cluster.env_file().contains("ANTHROPIC_SECRET"));
    for unwind in [false, true] {
        let temporary = Cluster::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SecretGuard::create(|program| temporary.command(program))
                .expect("temporary live-test credentials");
            assert!(temporary.secret("dad-secrets", "anthropic").is_some());
            assert_eq!(temporary.policy(), granted());
            assert!(!unwind, "simulate a failed live test");
        }));
        assert_eq!(result.is_err(), unwind);
        assert_eq!(temporary.secret("dad-secrets", "anthropic"), None);
        assert_eq!(temporary.namespace("dad-secrets"), None);
        assert_eq!(temporary.policy(), "policies: []");
        assert!(!temporary.env_file().contains("ANTHROPIC_SECRET"));
        assert!(!temporary.calls().contains(DUMMY_KEY));
    }
    assert!(
        !cluster.calls().contains(DUMMY_KEY),
        "the key went through a command line: {}",
        cluster.calls()
    );
}

/// Scenario: after `secret`, someone adds an unrelated Secret and widens the credential policy; `secret-delete` leaves those changes alone. The live-test fixture also refuses pre-existing labelled credentials or grants, preserving their bytes whether script setup would succeed or fail.
#[spec("substrate/secret/002")]
#[test]
fn secret_002_cleanup_keeps_what_the_script_did_not_create() {
    let cluster = Cluster::new();
    let out = cluster.run("secret", None);
    assert!(out.status.success(), "secret: {}", text(&out));
    cluster.put_secret("dad-secrets", "other", "");
    let widened = format!(
        "{}\n- atespace: someone-else\n  allowedNamespaces:\n  - dad-secrets",
        granted()
    );
    std::fs::write(cluster.state.join("policy"), &widened).unwrap();

    let out = cluster.run("secret-delete", None);
    assert!(out.status.success(), "secret-delete: {}", text(&out));
    assert_eq!(
        cluster.secret("dad-secrets", "anthropic"),
        None,
        "its own Secret goes"
    );
    assert!(
        cluster.secret("dad-secrets", "other").is_some(),
        "the unrelated Secret stays"
    );
    assert_eq!(
        cluster.namespace("dad-secrets").as_deref(),
        Some(OWNER),
        "a namespace holding something else stays"
    );
    assert_eq!(cluster.policy(), widened, "a changed policy is left alone");

    // A prior successful script invocation belongs to the developer, even
    // when it carries the same labels the live test would use.
    for failure in [None, Some("secret-apply"), Some("rollout-status")] {
        let existing = Cluster::new();
        assert!(existing.run("secret", None).status.success());
        let before = existing.secret("dad-secrets", "anthropic");
        let policy = existing.policy();
        let env = existing.env_file();
        let setup = SecretGuard::create(|program| {
            let mut command = existing.command(program);
            command.env("FAKE_FAIL", failure.unwrap_or(""));
            command
        });
        let refused = setup.is_err();
        drop(setup);
        assert_eq!(
            existing.secret("dad-secrets", "anthropic"),
            before,
            "live-test cleanup must preserve the developer's existing Secret"
        );
        assert_eq!(existing.policy(), policy, "the developer's grant stays");
        assert_eq!(existing.env_file(), env, "the developer's env file stays");
        assert!(refused, "live-test setup must refuse existing credentials");
    }
    // A namespace and Secret also belong to the developer when no grant
    // is currently installed (for example during manual setup).
    let existing = Cluster::new();
    std::fs::write(existing.state.join("ns/dad-secrets"), OWNER).unwrap();
    existing.put_secret("dad-secrets", "anthropic", OWNER);
    let before = existing.secret("dad-secrets", "anthropic");
    let setup = SecretGuard::create(|program| existing.command(program));
    let refused = setup.is_err();
    drop(setup);
    assert_eq!(existing.secret("dad-secrets", "anthropic"), before);
    assert_eq!(existing.policy(), "policies: []");
    assert!(refused, "live-test setup must refuse an existing namespace");

    // An existing grant belongs to the developer even without a namespace.
    let existing = Cluster::new();
    std::fs::write(existing.state.join("policy"), granted()).unwrap();
    let env = existing.env_file();
    let setup = SecretGuard::create(|program| existing.command(program));
    assert!(
        setup.is_err(),
        "live-test setup must refuse an existing grant"
    );
    drop(setup);
    assert_eq!(existing.policy(), granted());
    assert_eq!(existing.env_file(), env);
    assert_eq!(existing.namespace("dad-secrets"), None);

    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("kept namespace dad-secrets"), "{said}");
    assert!(
        said.contains("remove atespace dad-kind's entry yourself"),
        "{said}"
    );
}

/// Scenario: `secret` fails part way — once while applying the Secret, once while the credential provider restarts with the new grant. Both a direct script invocation and the live-test fixture leave no Secret, no namespace and the policy they found, and record nothing in the env file.
#[spec("substrate/secret/003")]
#[test]
fn secret_003_a_failed_setup_undoes_what_it_changed() {
    for step in ["secret-apply", "rollout-status"] {
        let cluster = Cluster::new();
        let out = cluster.run("secret", Some(step));
        assert!(
            !out.status.success(),
            "{step}: the setup fails: {}",
            text(&out)
        );
        assert_eq!(cluster.secret("dad-secrets", "anthropic"), None, "{step}");
        assert_eq!(cluster.namespace("dad-secrets"), None, "{step}");
        assert_eq!(cluster.policy(), "policies: []", "{step}");
        assert!(!cluster.env_file().contains("ANTHROPIC_SECRET"), "{step}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("undoing what this run changed"),
            "{step}: {}",
            text(&out)
        );
        let temporary = Cluster::new();
        let setup = SecretGuard::create(|program| {
            let mut command = temporary.command(program);
            command.env("FAKE_FAIL", step);
            command
        });
        assert!(setup.is_err(), "{step}: live setup must fail");
        drop(setup);
        assert_eq!(temporary.secret("dad-secrets", "anthropic"), None, "{step}");
        assert_eq!(temporary.namespace("dad-secrets"), None, "{step}");
        assert_eq!(temporary.policy(), "policies: []", "{step}");
        assert!(!temporary.env_file().contains("ANTHROPIC_SECRET"), "{step}");
    }
}

/// Scenario: the namespace already exists without the script's label and holds a Secret of the same name. `secret` refuses before changing anything, and `secret-delete` afterwards leaves the namespace and that Secret in place.
#[spec("substrate/secret/004")]
#[test]
fn secret_004_refuses_and_keeps_a_namespace_it_did_not_create() {
    let cluster = Cluster::new();
    std::fs::write(cluster.state.join("ns").join("dad-secrets"), "").unwrap();
    cluster.put_secret("dad-secrets", "anthropic", "");
    let before = cluster.secret("dad-secrets", "anthropic");

    let out = cluster.run("secret", None);
    assert!(!out.status.success(), "secret refuses: {}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("this script did not create it"),
        "{}",
        text(&out)
    );
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), before);
    assert_eq!(cluster.policy(), "policies: []");

    let out = cluster.run("secret-delete", None);
    assert!(out.status.success(), "secret-delete: {}", text(&out));
    assert_eq!(
        cluster.secret("dad-secrets", "anthropic"),
        before,
        "not its Secret"
    );
    assert_eq!(
        cluster.namespace("dad-secrets").as_deref(),
        Some(""),
        "not its namespace"
    );
}

/// Scenario: after `secret`, someone replaces the script's Secret with their own Secret of the same name, without the script's label. `secret-delete` leaves that Secret alone and keeps the namespace the script created, because deleting the namespace would delete the Secret with it.
#[spec("substrate/secret/005")]
#[test]
fn secret_005_cleanup_keeps_the_namespace_for_a_replaced_secret() {
    let cluster = Cluster::new();
    let out = cluster.run("secret", None);
    assert!(out.status.success(), "secret: {}", text(&out));
    cluster.put_secret("dad-secrets", "anthropic", "");
    let replaced = cluster.secret("dad-secrets", "anthropic");

    let out = cluster.run("secret-delete", None);
    assert!(out.status.success(), "secret-delete: {}", text(&out));
    assert_eq!(
        cluster.secret("dad-secrets", "anthropic"),
        replaced,
        "the replacement Secret stays"
    );
    assert_eq!(
        cluster.namespace("dad-secrets").as_deref(),
        Some(OWNER),
        "the namespace holding it stays"
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("left Secret dad-secrets/anthropic alone"),
        "{said}"
    );
    assert!(
        said.contains("kept namespace dad-secrets") && said.contains("secret/anthropic"),
        "{said}"
    );
}

/// Scenario: after `secret`, the namespace gains a NetworkPolicy, and in another run a custom resource, neither of which a fixed list of kinds would name; in a third run the cluster's discovery fails. Each `secret-delete` deletes the script's own Secret and keeps the namespace and whatever is in it.
#[spec("substrate/secret/006")]
#[test]
fn secret_006_cleanup_keeps_the_namespace_for_any_kind_and_on_failed_discovery() {
    /// One run: an object of a discovered kind put in the namespace
    /// (`(kind, name)`), or the step the fake cluster fails.
    struct Case {
        name: &'static str,
        object: Option<(&'static str, &'static str)>,
        fail: Option<&'static str>,
    }
    let cases = [
        Case {
            name: "networkpolicy",
            object: Some((
                "networkpolicies.networking.k8s.io",
                "networkpolicy.networking.k8s.io/deny-all",
            )),
            fail: None,
        },
        Case {
            name: "custom resource",
            object: Some(("widgets.example.com", "widget.example.com/w1")),
            fail: None,
        },
        Case {
            name: "failed discovery",
            object: None,
            fail: Some("discovery"),
        },
    ];
    for Case {
        name: case,
        object,
        fail,
    } in cases
    {
        let cluster = Cluster::new();
        let out = cluster.run("secret", None);
        assert!(out.status.success(), "{case}: secret: {}", text(&out));
        let others = cluster.state.join("others").join("dad-secrets");
        if let Some((kind, name)) = object {
            std::fs::create_dir_all(&others).unwrap();
            std::fs::write(others.join(kind), format!("{name}\n")).unwrap();
        }

        let out = cluster.run("secret-delete", fail);
        assert!(
            out.status.success(),
            "{case}: secret-delete: {}",
            text(&out)
        );
        assert_eq!(
            cluster.secret("dad-secrets", "anthropic"),
            None,
            "{case}: its own Secret goes"
        );
        assert_eq!(
            cluster.namespace("dad-secrets").as_deref(),
            Some(OWNER),
            "{case}: the namespace stays"
        );
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains("kept namespace dad-secrets"),
            "{case}: {said}"
        );
        match object {
            Some((kind, name)) => {
                assert_eq!(
                    std::fs::read_to_string(others.join(kind)).ok().as_deref(),
                    Some(format!("{name}\n").as_str()),
                    "{case}: the object stays"
                );
                assert!(said.contains(name), "{case}: {said}");
            }
            None => assert!(said.contains("could not be discovered"), "{case}: {said}"),
        }
    }
}

/// Scenario: both of the script's Secrets may use the grant, and the cluster cannot be read when `secret-delete` asks which Secrets are there (Qodo 4896924982). The command fails saying so, and the Secret, the grant and the namespace are as they were, since the other Secret's agents may still need them.
#[spec("substrate/secret/007")]
#[test]
fn secret_007_an_unreadable_counterpart_keeps_the_grant() {
    let cluster = Cluster::new();
    let out = cluster.run("secret", None);
    assert!(out.status.success(), "secret: {}", text(&out));
    cluster.put_secret("dad-secrets", "dad-dummy", OWNER);
    let before = cluster.secret("dad-secrets", "anthropic");

    let out = cluster.run("secret-delete", Some("list-secrets"));
    assert!(!out.status.success(), "secret-delete fails: {}", text(&out));
    assert_eq!(cluster.policy(), granted(), "the grant stays");
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), before);
    assert_eq!(cluster.namespace("dad-secrets").as_deref(), Some(OWNER));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("cannot list the Secrets in dad-secrets"),
        "{said}"
    );

    let out = cluster.run("secret-delete", None);
    assert!(out.status.success(), "secret-delete: {}", text(&out));
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), None);
    assert_eq!(cluster.policy(), granted(), "the other Secret uses it");
}

/// Scenario: a developer put the atespace's grant in the credential provider's policy by hand, in the same words the script writes, for a Secret of their own in a namespace the script did not create (Qodo 4897902695). `secret` refuses that namespace, and neither `secret-delete` nor `secret-delete --dummy` afterwards removes the grant. The same holds for a hand-made grant the script's own `secret` found already there. A grant the script did install stays while any Secret it did not delete is in the namespace, whoever made it, and goes with the last one.
#[spec("substrate/secret/008")]
#[test]
fn secret_008_cleanup_keeps_a_grant_the_script_did_not_install() {
    let delete = |cluster: &Cluster, dummy: bool| {
        let mut command = cluster.command("script");
        command.arg("secret-delete");
        if dummy {
            command.arg("--dummy");
        }
        let out = command.output().expect("run the script");
        assert!(out.status.success(), "secret-delete: {}", text(&out));
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    let cluster = Cluster::new();
    std::fs::write(cluster.state.join("ns/dad-secrets"), "").unwrap();
    cluster.put_secret("dad-secrets", "anthropic", "");
    std::fs::write(cluster.state.join("policy"), granted()).unwrap();
    assert!(!cluster.run("secret", None).status.success(), "refused");
    for dummy in [false, true] {
        let said = delete(&cluster, dummy);
        assert_eq!(cluster.policy(), granted(), "dummy {dummy}: {said}");
        assert!(cluster.secret("dad-secrets", "anthropic").is_some());
    }

    // The grant was there first; the script's own Secret comes and goes.
    let cluster = Cluster::new();
    std::fs::write(cluster.state.join("policy"), granted()).unwrap();
    assert!(cluster.run("secret", None).status.success());
    let said = delete(&cluster, false);
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), None);
    assert_eq!(cluster.policy(), granted(), "not its grant: {said}");
    assert!(said.contains("this script did not install it"), "{said}");

    // The script's grant, which someone else's Secret has come to use.
    let cluster = Cluster::new();
    assert!(cluster.run("secret", None).status.success());
    cluster.put_secret("dad-secrets", "theirs", "");
    let said = delete(&cluster, false);
    assert_eq!(cluster.secret("dad-secrets", "anthropic"), None);
    assert_eq!(cluster.policy(), granted(), "a Secret still uses it");
    assert!(said.contains("secret/theirs"), "{said}");
    std::fs::remove_file(cluster.state.join("secret/dad-secrets/theirs")).unwrap();
    delete(&cluster, false);
    assert_eq!(cluster.policy(), "policies: []", "with the last Secret");
    assert_eq!(cluster.namespace("dad-secrets"), None);
}

/// Scenario: `stub` is run before `image`, so the env file names no agent image (Qodo summary item 46). It fails saying to run `image` first, instead of exiting with nothing printed, and creates nothing.
#[spec("substrate/stub/001")]
#[test]
fn stub_001_without_an_image_it_says_what_to_run() {
    let cluster = Cluster::new();
    let out = cluster.run("stub", None);
    assert!(!out.status.success(), "stub: {}", text(&out));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("names no agent image") && said.contains("image first"),
        "{said}"
    );
    assert_eq!(cluster.namespace("dad-stub"), None);
}

/// Scenario: Serve the stub's canned model replies on this machine and ask for one in each provider's streaming shape, as Claude Code, Codex and Antigravity do. Each answers the text the KinD tests look for and says that the turn ended, a request that holds a second task gets another text, and a path no provider has is a 404. The stub also says how many turns gave each task, in each provider's shape, without the model's own words.
#[spec("substrate/stub/003")]
#[test]
fn stub_003_a_model_request_gets_a_reply_that_ends_the_turn() {
    let replies =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/substrate-stub-model.js");
    let ask = r#"
const model = require(process.argv[1]);
const server = require("http").createServer((q, r) => {
  const parts = [];
  q.on("data", (d) => parts.push(d)).on("end", () => model(q, Buffer.concat(parts).toString(), r));
});
server.listen(0, "127.0.0.1", async () => {
  const at = `http://127.0.0.1:${server.address().port}/run/model`;
  const post = async (path, more) => (await fetch(at + path, { method: "POST", body: JSON.stringify({ stream: true, model: "m", ...more }) })).text();
  const one = "KIND-TASK-ONE: do it", two = "KIND-TASK-TWO: do it", said1 = "KIND-TASK-ONE is done";
  const text = (role, text) => ({ role, content: [{ type: "text", text: "a hook" }, { type: "text", text }] });
  const turns = {
    anthropic: { system: "KIND-TASK-ONE", messages: [text("user", one), { role: "assistant", content: said1 }, { role: "user", content: two }] },
    openai: { input: [{ type: "message", role: "user", content: "ring" }, text("developer", one), text("assistant", said1),
      { type: "reasoning", summary: [] }, text("developer", two), text("developer", two)] },
    gemini: { contents: [{ role: "user", parts: [{ text: one }] }, { role: "model", parts: [{ text: said1 }] }] },
  };
  const said = { anthropic: await post("/v1/messages?beta=true"), openai: await post("/v1/responses"),
    gemini: await post("/v1beta/models/gemini-x:streamGenerateContent?alt=sse"),
    models: await (await fetch(at + "/v1beta/models")).text(), other: String((await fetch(at + "/v1/other")).status),
    anthropic2: await post("/v1/messages", turns.anthropic), openai2: await post("/v1/responses", turns.openai),
    gemini1: await post("/v1beta/models/gemini-x:streamGenerateContent?alt=sse", turns.gemini),
    given: Object.values(turns).map((t) => model.given(JSON.stringify(t))).concat([model.given("not json")]) };
  console.log(JSON.stringify(said));
  server.closeAllConnections();
  server.close();
});"#;
    let out = std::process::Command::new("node")
        .args(["-e", ask])
        .arg(&replies)
        .output()
        .expect("run node");
    assert!(out.status.success(), "{}", text(&out));
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).expect("its answers");
    let events = |of: &str| -> Vec<serde_json::Value> {
        let body = said[of].as_str().unwrap();
        body.lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|l| serde_json::from_str(l).expect("an event is JSON"))
            .collect()
    };
    let claude = events("anthropic");
    assert_eq!(claude[2]["delta"]["text"], "KIND-TURN-DONE");
    assert_eq!(claude[4]["delta"]["stop_reason"], "end_turn");
    assert_eq!(claude.last().unwrap()["type"], "message_stop");
    let codex = events("openai");
    let done = codex.last().unwrap();
    assert_eq!(done["type"], "response.completed");
    let output = &done["response"]["output"][0]["content"][0]["text"];
    assert_eq!(output, "KIND-TURN-DONE");
    let agy = &events("gemini")[0]["candidates"][0];
    assert_eq!(agy["content"]["parts"][0]["text"], "KIND-TURN-DONE");
    assert_eq!(agy["finishReason"], "STOP");
    assert!(said["models"].as_str().unwrap().contains("models/gemini-"));
    assert_eq!(said["other"], "404");
    assert_eq!(events("anthropic2")[2]["delta"]["text"], "KIND-SECOND-DONE");
    let done = &events("openai2").pop().unwrap()["response"];
    assert_eq!(
        done["output"][0]["content"][0]["text"], "KIND-SECOND-DONE",
        "{done}"
    );
    let first = &events("gemini1")[0]["candidates"][0];
    assert_eq!(first["content"]["parts"][0]["text"], "KIND-TURN-DONE");
    assert_eq!(
        said["given"],
        serde_json::json!([
            {"KIND-TASK-ONE": 1, "KIND-TASK-TWO": 1},
            {"KIND-TASK-ONE": 1, "KIND-TASK-TWO": 2},
            {"KIND-TASK-ONE": 1},
            {},
        ])
    );
}

/// Scenario: `stub` then `stub-delete` on a cluster holding nothing else leaves nothing. With someone's own Service added to the stub's namespace, `stub-delete` deletes the script's objects, keeps that Service and the namespace, and says so. With someone's own ConfigMap under the stub's name, `stub` refuses and changes nothing. (Qodo 4896924979.)
#[spec("substrate/stub/002")]
#[test]
fn stub_002_only_its_own_objects_are_changed_or_deleted() {
    let own = [
        "configmap/stub",
        "deployment/stub",
        "service/api-anthropic-com",
        "service/api-github-com",
        "service/api-openai-com",
        "service/docs-example-com",
        "service/generativelanguage-googleapis-com",
        "service/github-com",
        "service/gitlab-example-com",
        "service/models-example-com",
    ];
    let cluster = Cluster::new();
    cluster.with_image();
    let out = cluster.run("stub", None);
    assert!(out.status.success(), "stub: {}", text(&out));
    assert_eq!(cluster.stub_objects(), own);
    let out = cluster.run("stub", None);
    assert!(out.status.success(), "stub again: {}", text(&out));
    let out = cluster.run("stub-delete", None);
    assert!(out.status.success(), "stub-delete: {}", text(&out));
    assert_eq!(cluster.namespace("dad-stub"), None);
    assert!(!cluster.env_file().contains("KIND_STUB"));

    let shared = Cluster::new();
    shared.with_image();
    assert!(shared.run("stub", None).status.success());
    shared.put_foreign("service", "theirs");
    let out = shared.run("stub-delete", None);
    assert!(out.status.success(), "stub-delete: {}", text(&out));
    assert_eq!(shared.stub_objects(), ["service/theirs"]);
    assert_eq!(shared.namespace("dad-stub").as_deref(), Some(OWNER));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("kept namespace dad-stub") && said.contains("service/theirs"),
        "{said}"
    );

    let taken = Cluster::new();
    taken.with_image();
    std::fs::write(taken.state.join("ns/dad-stub"), OWNER).unwrap();
    let theirs = taken.put_foreign("configmap", "stub");
    let before = std::fs::read_to_string(&theirs).unwrap();
    let out = taken.run("stub", None);
    assert!(!out.status.success(), "stub refuses: {}", text(&out));
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), before);
    assert_eq!(taken.stub_objects(), ["configmap/stub"], "nothing created");
    let out = taken.run("stub-delete", None);
    assert!(out.status.success(), "stub-delete: {}", text(&out));
    assert_eq!(taken.stub_objects(), ["configmap/stub"], "nothing deleted");
}

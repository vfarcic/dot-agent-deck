//! PRD #2662 M9b: a deck installed into the developer KinD cluster the way a
//! person installs one — `cluster-deck prepare`, the `helm` command it
//! prints, then the Substrate owner's commands `cluster-deck owner-commands`
//! prints — for the KinD tests that open it from this computer. The test
//! plays the person and the Substrate owner; `kubectl edit` in step 4 gets a
//! scripted editor instead of a person.
//!
//! The deck runs the e2e build of the deck image
//! (`scripts/substrate-kind.sh image --e2e`), and the test sets one variable
//! on its StatefulSet after the install, `DOT_AGENT_DECK_E2E_CREDENTIAL_STUB`,
//! so the agents clone the stub git server's repository with the dummy git
//! Secret. Nothing else differs from a person's install.
//!
//! Everything the install changes is undone by a cleanup script written
//! before the first change ([`Install::cleanup_script`]): `helm uninstall`,
//! the deck's actors and atespace, its SPIFFE ID in the router's allow-list,
//! its entry in the credential provider's namespace policy, the roles in
//! `ate-system`, and the namespace. [`Install`]'s drop runs it and deletes it
//! once it succeeded; a run that failed or that nextest killed leaves it in
//! `.substrate-kind/cleanup/`, beside the cluster's kubeconfig, to run by hand.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::common;
use crate::substrate_kind::{KindCluster, kind_cluster, read_env};

/// The repository the stub git server serves, under its HTTPS name.
pub const REPOSITORY: &str = "https://github.com/dot-deck/fixture.git";

/// How long an agent's first start may take: a new template's golden
/// snapshot, and the agent image pulled onto a worker.
pub const FIRST_START: Duration = Duration::from_secs(300);

/// How long the deck's pod may take to run after a change to it.
const ROLLOUT: &str = "300s";

/// Why a KinD install test cannot run here: it prints `SKIP:` and returns,
/// unless `DOT_AGENT_DECK_REQUIRE_REAL_E2E` asks for a failure.
pub fn skip(why: &str) {
    assert!(!common::require_real_e2e(), "UNVERIFIED: {why}");
    eprintln!("SKIP: [e2e] {why}");
}

/// A deck this test installed, and the client side that reaches it.
pub struct Install {
    pub cluster: KindCluster,
    pub namespace: String,
    pub name: String,
    pub id: String,
    /// The client's HOME, holding its registry (`remotes.toml` and
    /// `cluster-decks.toml`).
    pub home: tempfile::TempDir,
    /// The dummy git Secret, `<namespace>/<name>`.
    pub secret: String,
    /// The stub's DNS suffix.
    pub stub: String,
    bin: PathBuf,
    script: PathBuf,
    runtime: PathBuf,
}

impl Install {
    /// Install a deck named `tag` from an empty namespace, as a person and a
    /// Substrate owner do, with `patch` (a strategic-merge patch of the
    /// StatefulSet's pod template spec, or `None`) applied with the e2e
    /// variable. `None` when the KinD cluster or its fixtures are missing.
    pub fn first(tag: &str, patch: Option<serde_json::Value>) -> Option<Self> {
        common::dummy_credentials_only();
        let Some(cluster) = kind_cluster() else {
            skip(
                "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
            );
            return None;
        };
        let vars = read_env(&cluster.env_file);
        let get = |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let (Some(deck_image), Some(agent_image), Some(secret), Some(stub)) = (
            get("DAD_SUBSTRATE_KIND_DECK_E2E_IMAGE"),
            get("DAD_SUBSTRATE_KIND_IMAGE"),
            get("DAD_SUBSTRATE_KIND_DUMMY_SECRET"),
            get("DAD_SUBSTRATE_KIND_STUB"),
        ) else {
            skip(
                "the KinD cluster's env file lacks the e2e deck image, the agent image, the dummy Secret or the stub (run scripts/substrate-kind.sh image --e2e, secret --dummy and stub)",
            );
            return None;
        };
        let bin = cluster.kubeconfig.parent().unwrap().join("bin");
        for tool in ["kubectl", "kubectl-ate", "helm"] {
            if !bin.join(tool).is_file() {
                skip(&format!(
                    "{} is missing (run scripts/substrate-kind.sh up and helm)",
                    bin.join(tool).display()
                ));
                return None;
            }
        }
        // The desktop's connection path runs in this process and finds
        // kubectl as a client does.
        // SAFETY: set before the test starts a thread, in a test nextest
        // runs alone in its process.
        unsafe {
            std::env::set_var(
                dot_agent_deck::cluster_link::kubectl::KUBECTL_ENV,
                bin.join("kubectl"),
            );
        }
        // Lowercase letters and digits, from the clock and the pid: a fresh
        // namespace per run.
        let nonce = {
            let n = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                ^ u128::from(std::process::id()) << 40;
            let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
            (0..5)
                .map(|i| alphabet[((n >> (i * 6)) % 36) as usize] as char)
                .collect::<String>()
        };
        let namespace = format!("dad-{tag}-{nonce}");
        let home = common::harness_tempdir().unwrap();
        // The client's runtime directory, where its local link sockets go: a
        // short path, since a socket's path has a length limit. The harness
        // points this process's at nothing; the desktop's path, which runs
        // here, needs one.
        let runtime = common::harness_temp_root().join(format!("r{nonce}"));
        std::fs::create_dir_all(&runtime).unwrap();
        // SAFETY: set before the test starts a thread, as above.
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        }
        // Beside the cluster's kubeconfig, which outlives this process's
        // temp root, so a cleanup that failed can be run again by hand.
        let cleanups = cluster.kubeconfig.parent().unwrap().join("cleanup");
        std::fs::create_dir_all(&cleanups).unwrap();
        let script = cleanups.join(format!("cluster-install-{namespace}.sh"));
        let mut install = Self {
            cluster,
            namespace,
            name: tag.to_string(),
            id: String::new(),
            home,
            secret,
            stub,
            bin,
            script,
            runtime,
        };
        let absent = install.kubectl(&["get", "namespace", &install.namespace.clone()]);
        assert!(
            !absent.status.success(),
            "the test's namespace must not exist yet"
        );
        install.write_cleanup();

        // 1. prepare.
        let values = install.home.path().join("deck.yaml");
        let chart = Path::new(env!("CARGO_MANIFEST_DIR")).join("charts/dot-agent-deck");
        let mut args = install.target_args();
        args.extend(
            [
                "--cpu",
                "500m",
                "--memory",
                "1Gi",
                "--values-file",
                values.to_str().unwrap(),
                "--chart",
                chart.to_str().unwrap(),
            ]
            .map(String::from),
        );
        let prepared = install.cli(&prepend("cluster-deck", "prepare", &args));
        assert!(prepared.status.success(), "prepare: {}", text(&prepared));
        let printed = String::from_utf8_lossy(&prepared.stdout).into_owned();
        install.id = std::fs::read_to_string(&values)
            .unwrap()
            .lines()
            .find_map(|l| l.trim().strip_prefix("id: "))
            .map(|id| id.trim_matches('"').to_string())
            .expect("the values file names the deck's id");
        assert!(dot_agent_deck::cluster_link::is_deck_id(&install.id));
        install.write_cleanup();

        // 2. The helm command prepare printed, with the images this
        // checkout built (a release's chart carries its own).
        let helm = printed
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("helm upgrade --install"))
            .unwrap_or_else(|| panic!("prepare prints the helm command:\n{printed}"))
            .to_string();
        let images = install.home.path().join("images.yaml");
        std::fs::write(
            &images,
            format!("images:\n  deck: {deck_image}\n  agent: {agent_image}\n"),
        )
        .unwrap();
        let helm = format!("{helm} --values {}", images.display());
        let out = install.shell(&helm, &[]);
        assert!(out.status.success(), "{helm}: {}", text(&out));

        // 3. The owner's commands, run as printed; step 4's `kubectl edit`
        // gets an editor that adds the deck's grant as the comment asks.
        let mut args = install.target_args();
        args.extend(["--secret-namespace".into(), install.secret_namespace()]);
        let owner = install.cli(&prepend("cluster-deck", "owner-commands", &args));
        assert!(owner.status.success(), "owner-commands: {}", text(&owner));
        let editor = install.home.path().join("policy-editor.py");
        std::fs::write(&editor, POLICY_EDITOR).unwrap();
        let editor_command = format!(
            "python3 {} {} {}",
            editor.display(),
            install.atespace(),
            install.secret_namespace()
        );
        for line in String::from_utf8_lossy(&owner.stdout).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let out = install.shell(line, &[("KUBE_EDITOR", editor_command.as_str())]);
            assert!(out.status.success(), "owner command {line}: {}", text(&out));
        }
        for deployment in ["atenet-router", "k8s-credential-provider"] {
            install.kubectl_ok(&[
                "-n",
                "ate-system",
                "rollout",
                "status",
                &format!("deployment/{deployment}"),
                &format!("--timeout={ROLLOUT}"),
            ]);
        }

        // 4. The e2e stand-in's one variable, and the test's own patch.
        let mut spec = patch.unwrap_or_else(|| serde_json::json!({}));
        let containers = spec
            .as_object_mut()
            .unwrap()
            .entry("containers")
            .or_insert_with(|| serde_json::json!([]));
        containers.as_array_mut().unwrap().push(serde_json::json!({
            "name": "deck",
            "env": [{"name": dot_agent_deck::substrate::egress::E2E_CREDENTIAL_STUB_ENV, "value": install.stub}],
        }));
        let body = serde_json::json!({"spec": {"template": {"spec": spec}}}).to_string();
        install.kubectl_ok(&[
            "-n",
            &install.namespace.clone(),
            "patch",
            "statefulset",
            &install.workload(),
            "--type",
            "strategic",
            "--patch",
            &body,
        ]);
        install.wait_rollout();
        Some(install)
    }

    /// The deck's StatefulSet, and its atespace.
    pub fn workload(&self) -> String {
        dot_agent_deck::cluster_link::workload_name(&self.id)
    }

    pub fn atespace(&self) -> String {
        self.workload()
    }

    /// The deck's pod.
    pub fn pod(&self) -> String {
        format!("{}-0", self.workload())
    }

    fn secret_namespace(&self) -> String {
        self.secret.split('/').next().unwrap().to_string()
    }

    /// `--context … --kubeconfig … --namespace … --name …`.
    pub fn target_args(&self) -> Vec<String> {
        [
            "--context",
            &self.cluster.context,
            "--kubeconfig",
            self.cluster.kubeconfig.to_str().unwrap(),
            "--namespace",
            &self.namespace,
            "--name",
            &self.name,
        ]
        .map(String::from)
        .to_vec()
    }

    /// The client's environment: its own HOME and registry, `kubectl` on
    /// `PATH`, and no credential.
    pub fn env(&self) -> Vec<(String, String)> {
        let home = self.home.path();
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        [
            ("HOME", home.to_str().unwrap().to_string()),
            (
                "XDG_CONFIG_HOME",
                home.join(".config").display().to_string(),
            ),
            (
                "DOT_AGENT_DECK_REMOTES",
                self.remotes().display().to_string(),
            ),
            ("XDG_RUNTIME_DIR", self.runtime.display().to_string()),
            ("PATH", path),
            ("TERM", "xterm-256color".into()),
            ("LANG", "C.UTF-8".into()),
            ("DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE", "/dev/null".into()),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .to_vec()
    }

    /// The client's remotes file; the cluster decks are beside it.
    pub fn remotes(&self) -> PathBuf {
        self.home.path().join("remotes.toml")
    }

    /// This client's registry entry for the deck.
    pub fn entry(&self) -> dot_agent_deck::cluster_link::registry::ClusterDeckEntry {
        use dot_agent_deck::cluster_link::registry::{ClusterDecksFile, path_beside};
        ClusterDecksFile::load(&path_beside(&self.remotes()))
            .unwrap()
            .find(&self.name)
            .expect("the registry holds the deck")
            .clone()
    }

    /// Run the deck's CLI as this computer's client.
    pub fn cli(&self, args: &[String]) -> Output {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .envs(self.env())
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// `remote add <name> --kubernetes`, retried while the new pod's daemon
    /// is still starting, for at most two minutes.
    pub fn remote_add(&self) -> Output {
        let args = [
            "remote",
            "add",
            &self.name,
            "--kubernetes",
            "--context",
            &self.cluster.context,
            "--namespace",
            &self.namespace,
            "--kubeconfig",
            self.cluster.kubeconfig.to_str().unwrap(),
        ]
        .map(String::from);
        let last = std::cell::RefCell::new(None);
        common::wait_until(Duration::from_secs(120), || {
            let out = self.cli(&args);
            let done = out.status.success();
            *last.borrow_mut() = Some(out);
            done
        });
        last.into_inner().expect("remote add ran")
    }

    fn shell(&self, line: &str, extra: &[(&str, &str)]) -> Output {
        Command::new("bash")
            .args(["-c", line])
            .env_clear()
            .envs(self.env())
            .envs(extra.iter().copied())
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// `kubectl` against the KinD cluster as its admin.
    pub fn kubectl(&self, args: &[&str]) -> Output {
        Command::new(self.bin.join("kubectl"))
            .arg("--kubeconfig")
            .arg(&self.cluster.kubeconfig)
            .args(["--context", &self.cluster.context])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// [`Self::kubectl`], which must succeed; its stdout.
    pub fn kubectl_ok(&self, args: &[&str]) -> String {
        let out = self.kubectl(args);
        assert!(out.status.success(), "kubectl {args:?}: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Wait until the StatefulSet's current revision runs.
    pub fn wait_rollout(&self) {
        let out = self.kubectl(&[
            "-n",
            &self.namespace,
            "rollout",
            "status",
            &format!("statefulset/{}", self.workload()),
            &format!("--timeout={ROLLOUT}"),
        ]);
        if !out.status.success() {
            let describe = self.kubectl(&["-n", &self.namespace, "describe", "pod", &self.pod()]);
            let logs = self.kubectl(&["-n", &self.namespace, "logs", &self.pod(), "-c", "deck"]);
            panic!(
                "the deck's pod did not run: {}\n{}\n{}",
                text(&out),
                text(&describe),
                text(&logs)
            );
        }
    }

    /// The deck's pod's uid, to tell a new pod from the old.
    pub fn pod_uid(&self) -> String {
        self.kubectl_ok(&[
            "-n",
            &self.namespace,
            "get",
            "pod",
            &self.pod(),
            "-o",
            "jsonpath={.metadata.uid}",
        ])
    }

    /// The deck container's log, for a failure message.
    pub fn deck_log(&self) -> String {
        text(&self.kubectl(&[
            "-n",
            &self.namespace,
            "logs",
            &self.pod(),
            "-c",
            "deck",
            "--tail=200",
        ]))
    }

    /// (Re)write the cleanup script for what is known so far.
    fn write_cleanup(&self) {
        let spiffe = if self.id.is_empty() {
            String::new()
        } else {
            dot_agent_deck::cluster_deck_cli::spiffe_id(&self.namespace, &self.id)
        };
        let atespace = if self.id.is_empty() {
            String::new()
        } else {
            self.atespace()
        };
        let q = |s: &str| shlex::try_quote(s).unwrap().into_owned();
        let body = format!(
            "#!/usr/bin/env bash\n\
             # Undo the KinD install of deck {name} in namespace {ns} (PRD #2662 M9b tests).\n\
             set -u\n\
             BIN={bin}\nKC={kc}\nCTX={ctx}\nNS={ns_q}\nNAME={name_q}\nATESPACE={atespace}\nSPIFFE={spiffe}\n\
             {cleanup}",
            name = self.name,
            ns = self.namespace,
            bin = q(self.bin.to_str().unwrap()),
            kc = q(self.cluster.kubeconfig.to_str().unwrap()),
            ctx = q(&self.cluster.context),
            ns_q = q(&self.namespace),
            name_q = q(&self.name),
            atespace = q(&atespace),
            spiffe = q(&spiffe),
            cleanup = CLEANUP,
        );
        std::fs::write(&self.script, body).unwrap();
    }

    /// The cleanup script's path.
    #[allow(dead_code)]
    pub fn cleanup_script(&self) -> &Path {
        &self.script
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        let out = Command::new("bash")
            .arg(&self.script)
            .stdin(Stdio::null())
            .output();
        match out {
            Ok(out) if out.status.success() => {
                let _ = std::fs::remove_file(&self.script);
            }
            Ok(out) => eprintln!(
                "cluster install cleanup failed; run {} again: {}",
                self.script.display(),
                text(&out)
            ),
            Err(e) => eprintln!(
                "cluster install cleanup did not run ({e}); run {}",
                self.script.display()
            ),
        }
    }
}

fn prepend(a: &str, b: &str, rest: &[String]) -> Vec<String> {
    [a.to_string(), b.to_string()]
        .into_iter()
        .chain(rest.iter().cloned())
        .collect()
}

/// A command's exit status and both outputs, for a failure message.
pub fn text(out: &Output) -> String {
    format!(
        "{}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The editor step 4's `kubectl edit` runs: it adds the deck's grant under
/// `policies:` in the ConfigMap's namespace-policy.yaml, keeping the rest.
const POLICY_EDITOR: &str = r#"import sys
path, atespace, namespace = sys.argv[3], sys.argv[1], sys.argv[2]
lines = open(path).read().split("\n")
out = []
done = False
for line in lines:
    stripped = line.strip()
    if not done and stripped in ("policies:", "policies: []"):
        indent = line[: len(line) - len(line.lstrip())]
        out.append(indent + "policies:")
        out.append(indent + "- atespace: " + atespace)
        out.append(indent + "  allowedNamespaces:")
        out.append(indent + "  - " + namespace)
        done = True
        continue
    out.append(line)
if not done:
    sys.exit("no policies: line in " + path)
open(path, "w").write("\n".join(out))
"#;

/// The cleanup script's body, after its variables. Each step tolerates what
/// is already gone, so it can run again.
const CLEANUP: &str = r#"export PATH="${BIN}:${PATH}"
k() { kubectl --kubeconfig "${KC}" --context "${CTX}" "$@"; }
ate() { kubectl-ate --kubeconfig "${KC}" --context "${CTX}" "$@"; }
status=0
# The deck first, so nothing starts another actor; its agents keep running.
if helm --kubeconfig "${KC}" --kube-context "${CTX}" --namespace "${NS}" status "${NAME}" >/dev/null 2>&1; then
  helm --kubeconfig "${KC}" --kube-context "${CTX}" --namespace "${NS}" uninstall "${NAME}" --wait --timeout 5m || status=1
fi
if [[ -n "${ATESPACE}" ]]; then
  # The deck's actors, its templates, then its atespace.
  for _ in $(seq 1 60); do
    names="$(ate get actors -a "${ATESPACE}" -o json 2>/dev/null | python3 -c 'import json,sys
try:
    print(" ".join(a["metadata"]["name"] for a in json.load(sys.stdin).get("actors", [])))
except Exception:
    pass')"
    [[ -z "${names}" ]] && break
    for n in ${names}; do ate delete actor "${n}" -a "${ATESPACE}" >/dev/null 2>&1 || true; done
    sleep 2
  done
  # Substrate refuses to delete an atespace that holds a template.
  templates="$(ate get actor-templates -a "${ATESPACE}" -o json 2>/dev/null | python3 -c 'import json,sys
try:
    print(" ".join(t["metadata"]["name"] for t in json.load(sys.stdin).get("actorTemplates", [])))
except Exception:
    pass')"
  for t in ${templates}; do ate delete actor-template "${t}" -a "${ATESPACE}" >/dev/null 2>&1 || true; done
  if ate get atespace "${ATESPACE}" >/dev/null 2>&1; then
    for _ in $(seq 1 30); do
      ate delete atespace "${ATESPACE}" >/dev/null 2>&1 && break
      sleep 2
    done
    ate get atespace "${ATESPACE}" >/dev/null 2>&1 && { echo "atespace ${ATESPACE} remains"; status=1; }
  fi
  # Its SPIFFE ID in the router's allow-list.
  args="$(k -n ate-system get deployment atenet-router -o 'jsonpath={.spec.template.spec.containers[0].args}')"
  idx="$(python3 -c 'import json,sys
a = json.loads(sys.argv[1] or "[]")
v = "--ingress-allowed-spiffe-ids=" + sys.argv[2]
print(a.index(v) if v in a else "")' "${args}" "${SPIFFE}")"
  if [[ -n "${idx}" ]]; then
    k -n ate-system patch deployment atenet-router --type json --patch "[{\"op\":\"test\",\"path\":\"/spec/template/spec/containers/0/args/${idx}\",\"value\":\"--ingress-allowed-spiffe-ids=${SPIFFE}\"},{\"op\":\"remove\",\"path\":\"/spec/template/spec/containers/0/args/${idx}\"}]" >/dev/null || status=1
    k -n ate-system rollout status deployment/atenet-router --timeout=300s >/dev/null || status=1
  fi
  # Its entry in the credential provider's namespace policy.
  policy="$(k -n ate-system get configmap k8s-credential-provider-namespace-policy -o 'jsonpath={.data.namespace-policy\.yaml}')"
  patch="$(python3 -c 'import json,sys
text, atespace = sys.argv[1], sys.argv[2]
out, skip, changed = [], False, False
for line in text.split("\n"):
    if line.strip() == "- atespace: " + atespace:
        skip, changed = True, True
        continue
    if skip and line.startswith(" ") and not line.lstrip().startswith("- atespace:"):
        continue
    skip = False
    out.append(line)
new = "\n".join(out)
if new.strip() == "policies:":
    new = "policies: []"
print(json.dumps({"data": {"namespace-policy.yaml": new}}) if changed else "")' "${policy}" "${ATESPACE}")"
  if [[ -n "${patch}" ]]; then
    k -n ate-system patch configmap k8s-credential-provider-namespace-policy --type merge --patch "${patch}" >/dev/null || status=1
    k -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null || status=1
    k -n ate-system rollout status deployment/k8s-credential-provider --timeout=300s >/dev/null || status=1
  fi
  # The roles the owner's step 5 and the certificate test made there.
  k -n ate-system delete role,rolebinding "${ATESPACE}-policy-read" "${ATESPACE}-cert-grant" --ignore-not-found >/dev/null || status=1
fi
k delete namespace "${NS}" --ignore-not-found --wait=true --timeout=300s >/dev/null || status=1
exit "${status}"
"#;

/// A program in a PTY, its screen parsed by vt100, for the TUI half.
pub struct Terminal {
    pub child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    writer: Mutex<Box<dyn Write + Send>>,
    grid: Arc<Mutex<vt100::Parser>>,
}

impl Terminal {
    /// Start the deck's binary with `args` in a 45×160 PTY, in `env` only.
    pub fn new(args: &[&str], env: &[(String, String)], cwd: &Path) -> Self {
        let (rows, cols) = (45, 160);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(common::contained_deck_binary());
        command.args(args);
        command.env_clear();
        command.cwd(cwd);
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let grid = Arc::new(Mutex::new(dot_agent_deck::vt_grid::parser(rows, cols, 0)));
        let grid_thread = Arc::clone(&grid);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(size) = reader.read(&mut buffer) {
                if size == 0 {
                    break;
                }
                grid_thread.lock().unwrap().process(&buffer[..size]);
            }
        });
        Self {
            child,
            _master: pair.master,
            writer: Mutex::new(writer),
            grid,
        }
    }

    /// The screen as it is now.
    pub fn screen(&self) -> String {
        self.grid.lock().unwrap().screen().contents()
    }

    pub fn send(&self, keys: &str) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    /// Wait up to `limit` for `needle` on the screen.
    pub fn wait(&self, needle: &str, limit: Duration) {
        assert!(
            common::wait_until(limit, || self.screen().contains(needle)),
            "the TUI must show {needle:?}; screen:\n{}",
            self.screen()
        );
    }

    /// Wait up to `limit` for the screen with the line breaks taken out to
    /// hold `needle`, for a sentence the TUI wraps.
    pub fn wait_unwrapped(&self, needle: &str, limit: Duration) {
        let flat = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            common::wait_until(limit, || flat(self.screen()).contains(needle)),
            "the TUI must show {needle:?}; screen:\n{}",
            self.screen()
        );
    }

    /// The pids of `kubectl port-forward` processes under this program.
    pub fn port_forwards(&self) -> Vec<i32> {
        let Some(root) = self.child.process_id() else {
            return Vec::new();
        };
        descendants(root as i32)
            .into_iter()
            .filter(|pid| {
                std::fs::read(format!("/proc/{pid}/cmdline"))
                    .map(|c| {
                        let c = String::from_utf8_lossy(&c);
                        c.contains("kubectl") && c.contains("port-forward")
                    })
                    .unwrap_or(false)
            })
            .collect()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(pid) = self.child.process_id() {
            // SAFETY: portable-pty gives the child its own session and group;
            // this kills only that group, which this test started.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.wait();
    }
}

/// Every process under `root`, from `/proc`.
pub fn descendants(root: i32) -> Vec<i32> {
    let mut parents: Vec<(i32, i32)> = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // The fields after the command's closing parenthesis: state, ppid.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            continue;
        };
        if let Some(ppid) = rest.split_whitespace().nth(1).and_then(|p| p.parse().ok()) {
            parents.push((pid, ppid));
        }
    }
    let mut found = vec![root];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        found.extend(
            parents
                .iter()
                .filter(|(_, ppid)| *ppid == parent)
                .map(|(pid, _)| *pid),
        );
        i += 1;
    }
    found.remove(0);
    found
}

/// Read `pane` until `marker`, within `limit`; what was read.
pub async fn read_until(
    pane: &mut dot_agent_deck::daemon_client::AttachConnection,
    seen: &mut String,
    marker: &str,
    limit: Duration,
) {
    tokio::time::timeout(limit, async {
        while !seen.contains(marker) {
            match pane.next_output().await.unwrap() {
                Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                None => panic!("the pane ended before {marker:?}:\n{seen}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the pane never showed {marker:?}:\n{seen}"));
}

/// The body of a `start-agent` for a stand-in agent running `script` in the
/// stub's repository, as both clients send it.
pub fn start_body(script: &str, pane: &str) -> serde_json::Value {
    let command = format!("env sh -c {}", shlex::try_quote(script).unwrap());
    serde_json::json!({"op":"start-agent", "command":command, "agent_type":"pi",
        "rows":40, "cols":160, "display_name":pane,
        "env":[["DOT_AGENT_DECK_PANE_ID",pane]],
        "repository":{"url":REPOSITORY,"branch":"main"},
        "size":{"cpu":"500m","memory":"1Gi"}})
}

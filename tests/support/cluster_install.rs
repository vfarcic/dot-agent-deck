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
//! before the first change ([`cleanup_script`], its body in
//! `cluster_install_cleanup.sh`): `helm uninstall`, the deck's actors and
//! atespace, its SPIFFE ID in the router's allow-list, its entry in the
//! credential provider's namespace policy, the roles in `ate-system`, and the
//! namespace. [`Install`]'s drop runs it ([`run_cleanup`], which checks the
//! script's change to the credential provider's policy with a YAML decoder
//! before the script makes it) and deletes it once it succeeded; a cleanup
//! that failed fails the test, and a run that failed or that nextest
//! killed leaves the script in `.substrate-kind/cleanup/`, beside the
//! cluster's kubeconfig, to run by hand.
//!
//! The router's allow-list and the credential provider's policy are shared by
//! every deck on the cluster, and other worktrees run KinD tests against the
//! same cluster with state directories of their own. So the install's owner
//! step and the cleanup's change to those two objects hold [`GrantLock`], a
//! file lock named for the cluster's context in one directory per user on
//! this machine ([`grant_lock_path`]), and the cleanup's changes carry a
//! JSON-patch test of the value they read.
//!
//! The module is shared with the desktop crate's KinD test, which includes
//! it by path beside `common` and `substrate_kind` modules of its own.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::cluster_deck_cli::owner;
use dot_agent_deck::substrate::credential_list::CredentialList;

use super::common;
use super::substrate_kind::{KindCluster, kind_cluster, read_env};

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
    lock: PathBuf,
    deck_image: String,
    agent_image: String,
}

impl Install {
    /// Install a deck named `tag` from an empty namespace, as a person and a
    /// Substrate owner do, with `patch` (a strategic-merge patch of the
    /// StatefulSet's pod template spec, or `None`) applied with the e2e
    /// variable. `None` when the KinD cluster or its fixtures are missing.
    pub fn first(tag: &str, patch: Option<serde_json::Value>) -> Option<Self> {
        Self::with_credentials(tag, patch, |install| {
            vec![format!("git:github.com={}", install.secret)]
        })
    }

    /// [`Self::first`], prepared with the credentials `list` answers, each
    /// as `FOR=REF`.
    pub fn with_credentials(
        tag: &str,
        patch: Option<serde_json::Value>,
        list: impl FnOnce(&Self) -> Vec<String>,
    ) -> Option<Self> {
        common::dummy_credentials_only();
        let mut install = Self::begin(tag)?;

        // 1. prepare.
        let credentials = list(&install);
        let namespaces = CredentialList::from_flags(&credentials)
            .unwrap()
            .namespaces();
        let helm = install.prepare(&install.name, &credentials);
        install.id = install.prepared_id(&install.name);
        assert!(dot_agent_deck::cluster_link::is_deck_id(&install.id));
        install.write_cleanup();

        // 2. The helm command prepare printed, with the images this
        // checkout built (a release's chart carries its own).
        install.images_values();
        install.helm(&helm);

        // 3. The owner's commands, run as printed.
        install.owner_step(&namespaces);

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

    /// An empty namespace of this run's own and its cleanup, for a deck named
    /// `name` that someone else (a real agent) prepares and installs. Its id
    /// is not known until [`Self::adopt`]; until then the cleanup removes the
    /// release by `name` and the namespace. `None` when the KinD cluster or
    /// its fixtures are missing. Unlike [`Self::first`] it leaves this
    /// process's Claude token alone: the agent that installs the deck is a
    /// real one, while the deck itself gets only the dummy git Secret.
    #[allow(dead_code)]
    pub fn empty(tag: &str, name: &str) -> Option<Self> {
        let mut install = Self::begin(tag)?;
        install.name = name.to_string();
        install.write_cleanup();
        Some(install)
    }

    /// Take the deck `name` with the id `id` as this install's, once someone
    /// else prepared it, so the cleanup removes what its owner step adds.
    #[allow(dead_code)]
    pub fn adopt(&mut self, id: &str) {
        assert!(dot_agent_deck::cluster_link::is_deck_id(id), "{id:?}");
        self.id = id.to_string();
        self.write_cleanup();
    }

    /// The preflight, the run's namespace (not created yet), the client's
    /// HOME and runtime directory, and the cleanup script, written before
    /// anything changes in the cluster.
    fn begin(tag: &str) -> Option<Self> {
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
            get("DAD_SUBSTRATE_KIND_AGENT_E2E_IMAGE"),
            get("DAD_SUBSTRATE_KIND_DUMMY_SECRET"),
            get("DAD_SUBSTRATE_KIND_STUB"),
        ) else {
            skip(
                "the KinD cluster's env file lacks the e2e deck image, the e2e agent image, the dummy Secret or the stub (run scripts/substrate-kind.sh image --e2e, secret --dummy and stub)",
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
        let lock = grant_lock_path(&cluster.context);
        let install = Self {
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
            lock,
            deck_image,
            agent_image,
        };
        let absent = install.kubectl(&["get", "namespace", &install.namespace.clone()]);
        assert!(
            !absent.status.success(),
            "the test's namespace must not exist yet"
        );
        install.write_cleanup();
        Some(install)
    }

    /// The values file that names this checkout's deck and agent images,
    /// which a `helm` command of [`Self::prepare`]'s takes after its own.
    pub fn images_values(&self) -> PathBuf {
        let images = self.home.path().join("images.yaml");
        std::fs::write(
            &images,
            format!(
                "images:\n  deck: {}\n  agent: {}\n",
                self.deck_image, self.agent_image
            ),
        )
        .unwrap();
        images
    }

    /// The Substrate owner's step for this deck: every command
    /// `cluster-deck owner-commands` prints, run as printed, under the
    /// cluster's grant lock; step 4's `kubectl edit` gets an editor that adds
    /// the deck's grant for the credentials' `namespaces` as its comment asks.
    /// Waits for the router and the credential provider to roll out.
    pub fn owner_step(&self, namespaces: &[String]) {
        let install = self;
        let args = install.target_args();
        let owner = install.cli(&prepend("cluster-deck", "owner-commands", &args));
        assert!(owner.status.success(), "owner-commands: {}", text(&owner));
        let granted = format!("allowedNamespaces: [{}]", namespaces.join(", "));
        assert!(
            text(&owner).contains(&granted),
            "{granted}: {}",
            text(&owner)
        );
        // The router's allow-list and the provider's policy are shared: one
        // KinD run at a time changes them.
        let held = GrantLock::take(&install.lock);
        let editor = install.home.path().join("policy-editor.py");
        std::fs::write(&editor, POLICY_EDITOR).unwrap();
        // What the install adds to the two shared objects is recorded beside
        // the cleanup script, which takes out exactly that: the editor
        // records the policy entry's bytes as it inserts them, and the router
        // argument is recorded before the command that adds it.
        let editor_command = format!(
            "python3 {} {} {} {}",
            editor.display(),
            install.atespace(),
            namespaces.join(","),
            quote(install.record("policy-entry").to_str().unwrap()),
        );
        for line in String::from_utf8_lossy(&owner.stdout).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.contains(&format!("patch deployment {}", owner::ROUTER)) {
                let spiffe =
                    dot_agent_deck::cluster_deck_cli::spiffe_id(&install.namespace, &install.id);
                std::fs::write(
                    install.record("router-entry"),
                    format!("{}={spiffe}", owner::ALLOW_FLAG),
                )
                .unwrap();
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
        drop(held);
    }

    /// Install one more deck, `name`, in this install's namespace, whose
    /// cleanup removes it: `prepare`, then either the `helm` command it
    /// prints or, with `plain`, the chart rendered by `helm template` and
    /// applied with `kubectl`, as a GitOps tool does it. The Substrate owner's
    /// step is not run, so no agent can start on it. Answers its deck id.
    #[allow(dead_code)]
    pub fn add_deck(&self, name: &str, plain: bool) -> String {
        let helm = self.prepare(name, &[]);
        if plain {
            let render = self.with_images(&helm.replacen("helm install", "helm template", 1));
            let line = format!(
                "set -o pipefail; {render} | kubectl --kubeconfig {} --context {} --namespace {} apply --filename -",
                quote(self.cluster.kubeconfig.to_str().unwrap()),
                quote(&self.cluster.context),
                self.namespace
            );
            let out = self.shell(&line, &[]);
            assert!(out.status.success(), "{line}: {}", text(&out));
        } else {
            self.helm(&helm);
        }
        let id = self.prepared_id(name);
        self.kubectl_ok(&[
            "-n",
            &self.namespace,
            "rollout",
            "status",
            &format!(
                "statefulset/{}",
                dot_agent_deck::cluster_link::workload_name(&id)
            ),
            &format!("--timeout={ROLLOUT}"),
        ]);
        id
    }

    /// `cluster-deck prepare` for the deck `name` with `credentials`, each as
    /// `FOR=REF`, and the `helm` command it printed.
    fn prepare(&self, name: &str, credentials: &[String]) -> String {
        // The checkout's chart, from either crate that includes this file.
        let chart = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .map(|dir| dir.join("charts/dot-agent-deck"))
            .find(|chart| chart.join("Chart.yaml").is_file())
            .expect("the checkout holds charts/dot-agent-deck");
        let values = self.values(name);
        let mut args = self.args_for(name);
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
                // The KinD cluster's Substrate is built from source, so its
                // image names no release.
                "--allow-unknown-substrate-version",
            ]
            .map(String::from),
        );
        for credential in credentials {
            args.extend(["--credential".into(), credential.clone()]);
        }
        let prepared = self.cli(&prepend("cluster-deck", "prepare", &args));
        assert!(prepared.status.success(), "prepare: {}", text(&prepared));
        let printed = String::from_utf8_lossy(&prepared.stdout).into_owned();
        printed
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("helm install ") || l.starts_with("helm upgrade --install "))
            .unwrap_or_else(|| panic!("prepare prints the helm command:\n{printed}"))
            .to_string()
    }

    /// Run `command`, a `helm` command [`Self::prepare`] answered, with the
    /// images of this checkout.
    fn helm(&self, command: &str) {
        let command = self.with_images(command);
        let out = self.shell(&command, &[]);
        assert!(out.status.success(), "{command}: {}", text(&out));
    }

    fn with_images(&self, command: &str) -> String {
        format!("{command} --values {}", self.images_values().display())
    }

    /// Change the installed deck's credentials to `credentials` as a person
    /// does, `prepare` and its `helm` command again, and wait for the pod
    /// that replaces the deck's.
    #[allow(dead_code)]
    pub fn upgrade(&self, credentials: &[String]) {
        let before = self.pod_uid();
        self.helm(&self.prepare(&self.name, credentials));
        self.wait_rollout();
        assert_ne!(self.pod_uid(), before, "a changed list replaces the pod");
    }

    /// Upgrade the installed deck through Helm to `chart`, keeping its values
    /// and this checkout's images, so that Helm owns every field it changes;
    /// then wait for its pod. Setup for a test, not the product's upgrade.
    #[allow(dead_code)]
    pub fn helm_upgrade_to(&self, chart: &Path) {
        let command = format!(
            "helm upgrade {} {} --kubeconfig {} --kube-context {} --namespace {} --reuse-values",
            quote(&self.name),
            quote(chart.to_str().unwrap()),
            quote(self.cluster.kubeconfig.to_str().unwrap()),
            quote(&self.cluster.context),
            quote(&self.namespace),
        );
        self.helm(&command);
        self.wait_rollout();
    }

    /// This checkout's agent image, as the install was given it.
    #[allow(dead_code)]
    pub fn agent_image(&self) -> String {
        let images = std::fs::read_to_string(self.home.path().join("images.yaml")).unwrap();
        images
            .lines()
            .find_map(|l| l.trim().strip_prefix("agent: "))
            .expect("images.yaml names the agent image")
            .to_string()
    }

    /// Scale the deck's StatefulSet to `replicas`; at 0, wait until its pod
    /// is gone.
    #[allow(dead_code)]
    pub fn scale(&self, replicas: u32) {
        let out = self.kubectl(&[
            "-n",
            &self.namespace,
            "scale",
            &format!("statefulset/{}", self.workload()),
            &format!("--replicas={replicas}"),
        ]);
        assert!(out.status.success(), "scale: {}", text(&out));
        if replicas == 0 {
            let out = self.kubectl(&[
                "-n",
                &self.namespace,
                "wait",
                "--for=delete",
                &format!("pod/{}", self.pod()),
                &format!("--timeout={ROLLOUT}"),
            ]);
            assert!(out.status.success(), "the deck's pod goes: {}", text(&out));
        }
    }

    /// Run `script` with `sh` in a pod of its own that mounts the deck's
    /// volume where the deck does, as the deck's user, and answer what it
    /// printed. The deck's image has no shell, so this one uses the agent
    /// image; scale the deck to 0 first ([`Self::scale`]), since the volume
    /// is mounted by one pod at a time.
    #[allow(dead_code)]
    pub fn on_the_volume(&self, script: &str) -> String {
        let name = format!("{}-volume", self.workload());
        let overrides = serde_json::json!({
            "apiVersion": "v1",
            "spec": {
                "restartPolicy": "Never",
                "securityContext": {"runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532},
                "containers": [{
                    "name": name,
                    "image": self.agent_image(),
                    "command": ["sh", "-c", script],
                    "volumeMounts": [{"name": "state", "mountPath": "/var/lib/dot-agent-deck"}],
                }],
                "volumes": [{"name": "state", "persistentVolumeClaim": {"claimName": format!("state-{}", self.pod())}}],
            }
        });
        let run = |args: &[&str]| {
            let out = self.kubectl(args);
            assert!(out.status.success(), "{args:?}: {}", text(&out));
            out
        };
        run(&[
            "-n",
            &self.namespace,
            "run",
            &name,
            "--restart=Never",
            &format!("--image={}", self.agent_image()),
            &format!("--overrides={overrides}"),
        ]);
        run(&[
            "-n",
            &self.namespace,
            "wait",
            "--for=jsonpath={.status.phase}=Succeeded",
            &format!("pod/{name}"),
            &format!("--timeout={ROLLOUT}"),
        ]);
        let printed = String::from_utf8_lossy(&run(&["-n", &self.namespace, "logs", &name]).stdout)
            .into_owned();
        run(&["-n", &self.namespace, "delete", "pod", &name, "--wait=true"]);
        printed
    }

    /// The values file `prepare` writes for the deck `name`.
    fn values(&self, name: &str) -> PathBuf {
        self.home.path().join(format!("{name}.yaml"))
    }

    /// The id `prepare` gave the deck `name`.
    fn prepared_id(&self, name: &str) -> String {
        std::fs::read_to_string(self.values(name))
            .unwrap()
            .lines()
            .find_map(|l| l.trim().strip_prefix("id: "))
            .map(|id| id.trim_matches('"').to_string())
            .expect("the values file names the deck's id")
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

    /// `--context … --kubeconfig … --namespace … --name …`.
    pub fn target_args(&self) -> Vec<String> {
        self.args_for(&self.name)
    }

    /// [`Self::target_args`] for the deck `name` in this namespace.
    pub fn args_for(&self, name: &str) -> Vec<String> {
        [
            "--context",
            &self.cluster.context,
            "--kubeconfig",
            self.cluster.kubeconfig.to_str().unwrap(),
            "--namespace",
            &self.namespace,
            "--name",
            name,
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

    /// `kubectl` against the KinD cluster as its admin ([`kubectl_in`]).
    pub fn kubectl(&self, args: &[&str]) -> Output {
        kubectl_in(
            &self.bin,
            &self.cluster.kubeconfig,
            &self.cluster.context,
            args,
            KUBECTL_BUDGET,
        )
    }

    /// `kubectl ate` against the KinD cluster, which must succeed within
    /// [`KUBECTL_BUDGET`]; its stdout.
    pub fn ate(&self, args: &[&str]) -> String {
        let out = output_within(
            Command::new(self.bin.join("kubectl-ate"))
                .arg("--kubeconfig")
                .arg(&self.cluster.kubeconfig)
                .args(["--context", &self.cluster.context])
                .args(args),
            KUBECTL_BUDGET,
        );
        assert!(out.status.success(), "kubectl ate {args:?}: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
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
        let body = cleanup_script(&[
            ("BIN", self.bin.to_str().unwrap()),
            ("KC", self.cluster.kubeconfig.to_str().unwrap()),
            ("CTX", &self.cluster.context),
            ("NS", &self.namespace),
            ("NAME", &self.name),
            ("ATESPACE", &atespace),
            ("SPIFFE", &spiffe),
            ("LOCK", self.lock.to_str().unwrap()),
            ("PENDING", self.script.to_str().unwrap()),
        ]);
        std::fs::write(&self.script, body).unwrap();
    }

    /// The cleanup script's path.
    #[allow(dead_code)]
    pub fn script_path(&self) -> &Path {
        &self.script
    }

    /// The cleanup's record `what` (`router-entry`, `policy-entry`,
    /// `router-pending`, `policy-pending`), beside its script.
    fn record(&self, what: &str) -> PathBuf {
        PathBuf::from(format!("{}.{what}", self.script.display()))
    }
}

/// How long one `kubectl` or `kubectl ate` call from this code may take in
/// all: longer than the longest `--timeout` it passes ([`ROLLOUT`]).
pub const KUBECTL_BUDGET: Duration = Duration::from_secs(360);

/// The deadline of each request, as the cleanup script's `k` sets it.
pub const REQUEST_TIMEOUT: &str = "--request-timeout=60s";

/// `kubectl` from `bin` against `kubeconfig`'s `context`, each request
/// bounded by [`REQUEST_TIMEOUT`] and the whole call by `budget`
/// ([`output_within`]).
pub fn kubectl_in(
    bin: &Path,
    kubeconfig: &Path,
    context: &str,
    args: &[&str],
    budget: Duration,
) -> Output {
    output_within(
        Command::new(bin.join("kubectl"))
            .arg(REQUEST_TIMEOUT)
            .arg("--kubeconfig")
            .arg(kubeconfig)
            .args(["--context", context])
            .args(args),
        budget,
    )
}

/// Run `command` with no input, in a process group of its own, which is
/// killed once `budget` has passed: its output, the kill said at the end of
/// its stderr.
pub fn output_within(command: &mut Command, budget: Duration) -> Output {
    use std::os::unix::process::CommandExt;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + budget;
    let mut killed = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            // SAFETY: the child leads its own process group, made above.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            killed = true;
            break child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = stdout.join().unwrap();
    let mut stderr = stderr.join().unwrap();
    if killed {
        stderr.extend_from_slice(format!("\nkilled after {budget:?}").as_bytes());
    }
    Output {
        status,
        stdout,
        stderr,
    }
}

/// After the cleanup script succeeded: read through `kubectl` (its
/// arguments; [`kubectl_in`]'s bounds), with a YAML decoder the credential
/// provider's policy grants `atespace` nothing, and the router's arguments
/// do not name `spiffe`.
pub fn verify_cleanup(
    kubectl: impl Fn(&[&str]) -> Output,
    atespace: &str,
    spiffe: &str,
) -> Result<(), String> {
    let read = |jsonpath: &str, what: &str| {
        let out = kubectl(&[
            "-n",
            owner::SUBSTRATE_NAMESPACE,
            "get",
            what,
            "-o",
            &format!("jsonpath={jsonpath}"),
        ]);
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!("{what} could not be read: {}", text(&out)))
        }
    };
    let policy = read(
        "{.data.namespace-policy\\.yaml}",
        &format!("configmap/{}", owner::NAMESPACE_POLICY),
    )?;
    policy_grants_nothing(&policy, atespace)?;
    let args = read(
        "{.spec.template.spec.containers[0].args}",
        &format!("deployment/{}", owner::ROUTER),
    )?;
    router_names_nothing(&args, spiffe)
}

/// Run the cleanup script at `script` (with `envs`, killed after
/// `budget`), answering each change to the credential provider's policy it
/// asks about ([`check_policy_plan`]) before it makes it; then `verify`. The
/// script is deleted once both passed, and kept, to run by hand, otherwise.
pub fn run_cleanup(
    script: &Path,
    envs: &[(&str, &str)],
    atespace: &str,
    budget: Duration,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let kept = |what: String| format!("{what}; run {} again", script.display());
    let mut child = Command::new("timeout")
        .arg(budget.as_secs().to_string())
        .arg("bash")
        .arg(script)
        .envs(envs.iter().copied())
        .env("CLEANUP_ASK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| kept(format!("cluster install cleanup did not run ({e})")))?;
    let mut stderr = child.stderr.take().unwrap();
    let said = std::thread::spawn(move || {
        let mut said = String::new();
        let _ = stderr.read_to_string(&mut said);
        said
    });
    let mut answers = child.stdin.take().unwrap();
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        let Some(plan) = line.strip_prefix("cleanup-check ") else {
            continue;
        };
        let answer = match check_policy_plan(Path::new(plan), atespace) {
            Ok(()) => "ok".to_string(),
            Err(e) => e.replace('\n', " "),
        };
        let _ = writeln!(answers, "{answer}");
    }
    drop(answers);
    let status = child
        .wait()
        .map_err(|e| kept(format!("cluster install cleanup was lost ({e})")))?;
    let said = said.join().unwrap_or_default();
    if !status.success() {
        return Err(kept(format!(
            "cluster install cleanup failed ({status}):\n{said}"
        )));
    }
    verify().map_err(|e| {
        format!(
            "cluster install cleanup ran, but {e}; check by hand, then delete {}",
            script.display()
        )
    })?;
    let _ = std::fs::remove_file(script);
    Ok(())
}

/// `Ok` when the change the cleanup script would make to the credential
/// provider's policy (`plan` holds the policy before and after it, as JSON)
/// takes out only `atespace`'s entries and leaves it no grant.
pub fn check_policy_plan(plan: &Path, atespace: &str) -> Result<(), String> {
    let edit: serde_json::Value = std::fs::read_to_string(plan)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| format!("{} could not be read", plan.display()))?;
    let (Some(before), Some(after)) = (edit["before"].as_str(), edit["after"].as_str()) else {
        return Err(format!(
            "{} holds no policy before and after",
            plan.display()
        ));
    };
    policy_edit_took_out_only(before, after, atespace)?;
    policy_grants_nothing(after, atespace)
}

/// `Ok` when the credential provider's `policy` grants `atespace` no
/// namespace, read as the deck's own connection check reads it.
pub fn policy_grants_nothing(policy: &str, atespace: &str) -> Result<(), String> {
    let granted: std::collections::BTreeSet<String> =
        dot_agent_deck::substrate::check::namespace_grants(policy, atespace)?
            .into_iter()
            .map(|grant| grant.namespace)
            .collect();
    if granted.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the credential provider's policy still grants atespace {atespace} {granted:?}"
        ))
    }
}

/// `Ok` when the router's arguments (`args`, as text) do not name `spiffe`.
pub fn router_names_nothing(args: &str, spiffe: &str) -> Result<(), String> {
    let named = args
        .split(|c: char| matches!(c, '=' | ',' | '"' | '[' | ']') || c.is_whitespace())
        .any(|token| token == spiffe);
    if named {
        Err(format!(
            "the router's arguments still name {spiffe}: {args}"
        ))
    } else {
        Ok(())
    }
}

/// `Ok` when the policy `after` is `before` without its entries for
/// `atespace`, read as YAML documents: every other entry and key unchanged.
pub fn policy_edit_took_out_only(before: &str, after: &str, atespace: &str) -> Result<(), String> {
    use yaml_rust2::{Yaml, YamlLoader};
    let load = |text: &str| {
        YamlLoader::load_from_str(text).map_err(|e| format!("a policy is not YAML: {e}"))
    };
    let mut expected = load(before)?;
    let after = load(after)?;
    if let Some(Yaml::Hash(root)) = expected.first_mut()
        && let Some(Yaml::Array(policies)) = root.get_mut(&Yaml::String("policies".into()))
    {
        policies.retain(|entry| entry["atespace"].as_str() != Some(atespace));
    }
    if expected == after {
        Ok(())
    } else {
        Err(format!(
            "the cleanup's change to the policy did more than take out atespace {atespace}'s entries:\nbefore:\n{before}\nafter:\n{after:?}"
        ))
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        let (atespace, spiffe) = if self.id.is_empty() {
            (String::new(), String::new())
        } else {
            (
                self.atespace(),
                dot_agent_deck::cluster_deck_cli::spiffe_id(&self.namespace, &self.id),
            )
        };
        let verify = || {
            if atespace.is_empty() {
                Ok(())
            } else {
                verify_cleanup(|args| self.kubectl(args), &atespace, &spiffe)
            }
        };
        // Longer than the script's own bounded steps take together.
        let budget = Duration::from_secs(3600);
        if let Err(e) = run_cleanup(&self.script, &[], &atespace, budget, verify) {
            fail_or_warn(e);
        }
    }
}

/// A cleanup that failed fails the test; while the test is already failing,
/// a second panic would abort the process, so it is said instead.
fn fail_or_warn(message: String) {
    if std::thread::panicking() {
        eprintln!("{message}");
    } else {
        panic!("{message}");
    }
}

/// `s` as one shell word.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The lock every KinD install test on this machine takes to change the
/// objects all decks on the cluster with `context` share: one per user and
/// cluster, so runs from different worktrees, each with its own KinD state
/// directory, take the same one. Its directory is private to the user
/// ([`GrantLock::try_take`] refuses one that is not).
pub fn grant_lock_path(context: &str) -> PathBuf {
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/var/tmp/dad-substrate-kind-{uid}")).join(format!("{context}.lock"))
}

/// [`grant_lock_path`]'s lock, held until dropped. The cleanup script takes
/// the same lock, after the same checks, on the descriptor it checked.
pub struct GrantLock(#[allow(dead_code)] std::fs::File);

impl GrantLock {
    /// Wait up to fifteen minutes for the lock.
    pub fn take(path: &Path) -> Self {
        Self::try_take(path).unwrap_or_else(|e| panic!("{e}"))
    }

    /// [`Self::take`], or why the lock was not taken. The lock's directory
    /// is made private to this user when it is missing, and refused when it
    /// is a symbolic link, not this user's, or writable by others; the lock
    /// file is never opened through a symbolic link nor waited on as a FIFO,
    /// and must be a file of this user's.
    pub fn try_take(path: &Path) -> Result<Self, String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        let refused =
            |why: String| format!("the grant lock {} was not taken: {why}", path.display());
        let dir = path.parent().unwrap();
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(refused(format!("{} could not be made: {e}", dir.display()))),
        }
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|e| refused(format!("{} could not be read: {e}", dir.display())))?;
        if meta.file_type().is_symlink() {
            return Err(refused(format!("{} is a symbolic link", dir.display())));
        }
        if !meta.is_dir() || meta.uid() != uid {
            return Err(refused(format!(
                "{} is not a directory of this user's",
                dir.display()
            )));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(refused(format!("others can write to {}", dir.display())));
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| refused(format!("it could not be opened: {e}")))?;
        let meta = file
            .metadata()
            .map_err(|e| refused(format!("it could not be read: {e}")))?;
        if !meta.is_file() || meta.uid() != uid {
            return Err(refused("it is not a file of this user's".into()));
        }
        // SAFETY: flock on a descriptor this process owns.
        let taken = common::wait_until(Duration::from_secs(900), || unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0
        });
        if !taken {
            return Err(format!(
                "another KinD run held {} for fifteen minutes",
                path.display()
            ));
        }
        Ok(Self(file))
    }
}

pub fn prepend(a: &str, b: &str, rest: &[String]) -> Vec<String> {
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
/// `policies:` in the ConfigMap's namespace-policy.yaml, keeping the rest,
/// and records the bytes it inserted for the cleanup script. The editor sees
/// the policy as a block scalar inside the ConfigMap, indented as deep as its
/// `policies:` line; the policy itself holds the lines without that indent,
/// so they are recorded without it.
pub const POLICY_EDITOR: &str = r#"import sys
atespace, namespaces, record, path = sys.argv[1:5]
lines = open(path).read().split("\n")
for n, line in enumerate(lines):
    if line.strip() == "policies:":
        indent = line[: len(line) - len(line.lstrip())]
        entry = ["- atespace: " + atespace, "  allowedNamespaces:"]
        entry += ["  - " + namespace for namespace in namespaces.split(",")]
        open(record, "w").write("".join("\n" + e for e in entry))
        lines[n + 1 : n + 1] = [indent + e for e in entry]
        open(path, "w").write("\n".join(lines))
        sys.exit(0)
sys.exit("no policies: line in " + path)
"#;

/// The cleanup script's body, after its variables.
const CLEANUP: &str = include_str!("cluster_install_cleanup.sh");

/// The whole cleanup script for `vars` (`BIN`, `KC`, `CTX`, `NS`, `NAME`,
/// `ATESPACE`, `SPIFFE`, `LOCK` and `PENDING`, the path its records of
/// unfinished rollouts are named from; `ATESPACE` and `SPIFFE` empty while
/// the deck's id is not known).
pub fn cleanup_script(vars: &[(&str, &str)]) -> String {
    let mut script = String::from(
        "#!/usr/bin/env bash\n# Undo a KinD install of a deck (PRD #2662 M9b tests).\nset -u\n",
    );
    for (key, value) in vars {
        script.push_str(&format!("{key}={}\n", quote(value)));
    }
    script.push_str(CLEANUP);
    script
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
    let command = format!("env sh -c {}", quote(script));
    serde_json::json!({"op":"start-agent", "command":command, "agent_type":"pi",
        "rows":40, "cols":160, "display_name":pane,
        "env":[["DOT_AGENT_DECK_PANE_ID",pane]],
        "repository":{"url":REPOSITORY,"branch":"main"},
        "size":{"cpu":"500m","memory":"1Gi"}})
}

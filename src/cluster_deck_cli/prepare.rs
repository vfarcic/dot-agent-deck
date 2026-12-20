//! PRD #2662 M9b: `cluster-deck prepare`, what a deck needs in its cluster
//! before the chart installs it.
//!
//! In order, each through the user's `kubectl`:
//!
//! 1. The deck id: the one a deck of this name in the namespace already has
//!    (from its objects' labels), or eight new random characters.
//! 2. Substrate's version ([`super::check::accept_substrate`]): one this
//!    build does not support is refused, and so is one that cannot be read
//!    unless the person accepts it. Nothing is written before this.
//! 3. The namespace, created when missing, and its label
//!    `ate.dev/api-access=true`, which lets the deck's pod reach Substrate's
//!    control API.
//! 4. The link's two key Secrets ([`super::keys`]), created when neither
//!    exists and kept when both do. One without the other is refused: new
//!    keys for one side would no longer match the other.
//! 5. The values file, on this computer: the deck's name, id and default
//!    size, and its storage class when one was chosen. Never key material.
//!
//! Then it prints the `helm` command that installs the chart with that file,
//! naming the context, and the command that prints the Substrate owner's
//! step. Run again, it keeps the id and the keys that exist.

use std::path::{Path, PathBuf};

use super::keys::{LinkKeys, refusal};
use super::{
    API_ACCESS_LABEL, KubectlError, Target, client_secret_name, existing_deck_id, field,
    namespace_state, new_deck_id, server_secret_name, shell_quote,
};

/// Where the chart is published.
pub const CHART: &str = "oci://ghcr.io/vfarcic/charts/dot-agent-deck";

/// What `prepare` is asked for.
#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub target: Target,
    pub cpu: String,
    pub memory: String,
    pub storage_class: Option<String>,
    pub values_file: PathBuf,
    /// A chart to install in place of the published one, such as a checkout's
    /// `charts/dot-agent-deck`: the printed command names it, with no
    /// version.
    pub chart: Option<String>,
    /// Install although Substrate's version could not be read.
    pub allow_unknown_substrate_version: bool,
}

/// What `prepare` did, line by line, and the commands it shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prepared {
    pub id: String,
    pub done: Vec<String>,
    pub helm: String,
    pub owner: String,
}

impl Prepared {
    /// The text `prepare` prints.
    pub fn render(&self) -> String {
        let mut text = String::new();
        for line in &self.done {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("\nInstall the deck with:\n\n  ");
        text.push_str(&self.helm);
        text.push_str(
            "\n\nThen a Substrate owner gives it its atespace and access; these print their commands:\n\n  ",
        );
        text.push_str(&self.owner);
        text.push('\n');
        text
    }
}

/// The chart version this build installs: its own release, without build
/// metadata.
fn chart_version() -> String {
    let version = env!("DAD_VERSION");
    version
        .split_once('+')
        .map_or(version, |(v, _)| v)
        .to_string()
}

/// Run `prepare`. An error says what failed and what was already done.
pub fn run(options: &PrepareOptions) -> Result<Prepared, String> {
    let target = options.target.clone().validated()?;
    let size =
        |key: &str, value: &str| crate::substrate::settings::validate_value(key, value).map(|_| ());
    field("--cpu", &options.cpu, |v| size("size.cpu", v))?;
    field("--memory", &options.memory, |v| size("size.memory", v))?;
    let (cpu, memory) = (options.cpu.clone(), options.memory.clone());
    if let Some(class) = &options.storage_class {
        field("--storage-class", class, storage_class)?;
    }
    field(
        "--values-file",
        &options.values_file.to_string_lossy(),
        |_| Ok(()),
    )?;
    if let Some(chart) = &options.chart {
        field("--chart", chart, |_| Ok(()))?;
    }
    if options.values_file.is_dir() {
        return Err(format!(
            "--values-file: {} is a directory; give a file path",
            options.values_file.display()
        ));
    }
    let mut prepared = Prepared::default();
    let failed = |prepared: &Prepared, what: &str, e: KubectlError| {
        let mut why = format!("{what}: {e}");
        if !prepared.done.is_empty() {
            why.push_str(&format!(" Already done: {}", prepared.done.join(" ")));
        }
        why
    };

    prepared.id = match existing_deck_id(&target)? {
        Some(id) => {
            prepared.done.push(format!(
                "Kept deck id {id}: namespace {} already has a deck named {}.",
                target.namespace, target.name
            ));
            id
        }
        None => new_deck_id()?,
    };
    let id = prepared.id.clone();
    let kubectl = target.kubectl();
    super::check::accept_substrate(&kubectl, options.allow_unknown_substrate_version)?;

    // 3. The namespace and its label.
    let (exists, labelled) = namespace_state(&kubectl, &target.namespace)
        .map_err(|e| failed(&prepared, "reading the namespace failed", e))?;
    if !exists {
        kubectl
            .run(
                &[
                    "create".into(),
                    "namespace".into(),
                    target.namespace.clone(),
                ],
                None,
            )
            .map_err(|e| failed(&prepared, "creating the namespace failed", e))?;
        prepared
            .done
            .push(format!("Created namespace {}.", target.namespace));
    }
    if !labelled {
        kubectl
            .run(
                &[
                    "label".into(),
                    "namespace".into(),
                    target.namespace.clone(),
                    format!("{API_ACCESS_LABEL}=true"),
                    "--overwrite".into(),
                ],
                None,
            )
            .map_err(|e| failed(&prepared, "labelling the namespace failed", e))?;
        prepared.done.push(format!(
            "Labelled namespace {} {API_ACCESS_LABEL}=true, so the deck can reach Substrate's control API.",
            target.namespace
        ));
    }

    // 4. The link's Secrets: their names only, never their data.
    let (server, client) = (server_secret_name(&id), client_secret_name(&id));
    let names = kubectl
        .run(
            &[
                "get".into(),
                "secrets".into(),
                server.clone(),
                client.clone(),
                format!("--namespace={}", target.namespace),
                "--ignore-not-found".into(),
                "--output=jsonpath={range .items[*]}{.metadata.name}{\"\\n\"}{end}".into(),
            ],
            None,
        )
        .map_err(|e| failed(&prepared, "reading the link's Secrets failed", e))?;
    let has = |name: &str| names.lines().any(|line| line.trim() == name);
    match (has(&server), has(&client)) {
        (true, true) => prepared
            .done
            .push(format!("Kept the link's Secrets {server} and {client}.")),
        (false, false) => {
            let keys = LinkKeys::new(&id)?;
            kubectl
                .run_withholding(
                    &[
                        "create".into(),
                        "--filename=-".into(),
                        "--output=name".into(),
                    ],
                    Some(&keys.request(&target, &id)),
                    |code, said| refusal(code, said, &target),
                )
                .map_err(|e| failed(&prepared, "creating the link's Secrets failed", e))?;
            prepared.done.push(format!(
                "Created the link's Secrets {server} and {client} (their keys were written only to the cluster)."
            ));
        }
        (one, _) => {
            let (there, missing) = if one {
                (&server, &client)
            } else {
                (&client, &server)
            };
            return Err(failed(
                &prepared,
                "the link's keys are incomplete",
                KubectlError::Failed(format!(
                    "{there} exists and {missing} does not, and new keys for one side would not match the other. Delete {there} (kubectl {} --namespace {} delete secret {there}) and run prepare again: the deck gets new keys.",
                    target.cluster_flags(),
                    target.namespace
                )),
            ));
        }
    }

    // 5. The values file.
    write_values(&options.values_file, &target, &id, &cpu, &memory, options).map_err(|why| {
        failed(
            &prepared,
            "writing the values file failed",
            KubectlError::Failed(why),
        )
    })?;
    prepared.done.push(format!(
        "Wrote the values file {}.",
        options.values_file.display()
    ));

    let chart = match &options.chart {
        Some(chart) => shell_quote(chart),
        None => format!("{CHART} --version {}", chart_version()),
    };
    let kubeconfig = target
        .kubeconfig
        .as_ref()
        .map(|path| format!(" --kubeconfig {}", shell_quote(&path.to_string_lossy())))
        .unwrap_or_default();
    prepared.helm = format!(
        "helm upgrade --install {} {chart}{kubeconfig} --kube-context {} --namespace {} --values {}",
        target.name,
        shell_quote(&target.context),
        target.namespace,
        shell_quote(&options.values_file.to_string_lossy()),
    );
    prepared.owner = format!(
        "dot-agent-deck cluster-deck owner-commands {} --namespace {} --name {}",
        target.cluster_flags(),
        target.namespace,
        target.name
    );
    Ok(prepared)
}

/// A StorageClass name: a Kubernetes subdomain name.
pub(super) fn storage_class(value: &str) -> Result<(), String> {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if value.is_empty()
        || value.len() > 253
        || !value.chars().all(|c| ok(c) || c == '-' || c == '.')
        || !value.starts_with(ok)
        || !value.ends_with(ok)
    {
        return Err("give the name of a StorageClass (kubectl get storageclasses)".into());
    }
    Ok(())
}

/// The values file `prepare` writes for deck `id` named `name`. Every value
/// is a YAML string in double quotes, so a name such as `true`, `123` or
/// `null` stays the string it was typed as.
pub fn values_yaml(
    name: &str,
    id: &str,
    cpu: &str,
    memory: &str,
    storage_class: Option<&str>,
) -> String {
    // A JSON string is a YAML double-quoted scalar.
    let q = |value: &str| serde_json::to_string(value).expect("a string encodes");
    let mut text = format!(
        "# Written by `dot-agent-deck cluster-deck prepare` for helm's --values.\n\
         # It holds no key material: the link's keys are Secrets in the cluster.\n\
         deck:\n  name: {}\n  id: {}\ndefaultSize:\n  cpu: {}\n  memory: {}\n",
        q(name),
        q(id),
        q(cpu),
        q(memory)
    );
    if let Some(class) = storage_class {
        text.push_str(&format!("storage:\n  className: {}\n", q(class)));
    }
    text
}

/// Write the values file: a temporary file created new beside it, so a link
/// planted at a temporary name is never followed, then renamed over the
/// values file's own entry. A link at the values file's path is refused, not
/// followed: the folder may be one other accounts can write, and a link there
/// would redirect the write to a file the person never named.
fn write_values(
    path: &Path,
    target: &Target,
    id: &str,
    cpu: &str,
    memory: &str,
    options: &PrepareOptions,
) -> Result<(), String> {
    let text = values_yaml(
        &target.name,
        id,
        cpu,
        memory,
        options.storage_class.as_deref(),
    );
    crate::config::write_file_replacing_entry(path, text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: plant symlinks, pointing at a file of the user's, at the temporary names a values-file write could use in its folder, then write the values file. The user's file is unchanged and the values file holds the deck's values: the write follows no planted link.
    #[spec("substrate/install/014")]
    #[test]
    fn install_014_the_values_file_write_follows_no_planted_link() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "the user's own file\n").unwrap();
        let path = dir.path().join("deck-values.yaml");
        let pid = std::process::id();
        let mut planted = vec![dir.path().join(format!(".deck-values.yaml.prepare-{pid}"))];
        planted.extend((0..8).map(|n| {
            dir.path()
                .join(format!(".dot-agent-deck-config.{pid}.{n}.tmp"))
        }));
        for link in &planted {
            std::os::unix::fs::symlink(&victim, link).unwrap();
        }
        let target = Target {
            kubeconfig: None,
            context: "kind-dev".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        };
        let options = PrepareOptions {
            target: target.clone(),
            cpu: "2".into(),
            memory: "8Gi".into(),
            storage_class: None,
            values_file: path.clone(),
            chart: None,
            allow_unknown_substrate_version: false,
        };
        write_values(&path, &target, "k7m2q4xa", "2", "8Gi", &options).unwrap();
        assert_eq!(
            std::fs::read_to_string(&victim).unwrap(),
            "the user's own file\n"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("k7m2q4xa"), "{written}");
        assert!(
            !std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the values file is a file of its own"
        );
    }

    /// Scenario: put a symlink to a file of the user's where the values file goes, then write the values file there. The write is refused, naming the link, the user's file is unchanged and the link is left as it was; a regular file already there is replaced.
    #[spec("substrate/install/015")]
    #[test]
    fn install_015_a_link_at_the_values_file_is_refused_and_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "the user's own file\n").unwrap();
        let path = dir.path().join("deck-values.yaml");
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        let target = Target {
            kubeconfig: None,
            context: "kind-dev".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        };
        let options = PrepareOptions {
            target: target.clone(),
            cpu: "2".into(),
            memory: "8Gi".into(),
            storage_class: None,
            values_file: path.clone(),
            chart: None,
            allow_unknown_substrate_version: false,
        };
        let why = write_values(&path, &target, "k7m2q4xa", "2", "8Gi", &options).unwrap_err();
        assert!(why.contains("link"), "{why}");
        assert_eq!(
            std::fs::read_to_string(&victim).unwrap(),
            "the user's own file\n"
        );
        assert_eq!(std::fs::read_link(&path).unwrap(), victim);

        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "old values\n").unwrap();
        write_values(&path, &target, "k7m2q4xa", "2", "8Gi", &options).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("k7m2q4xa"));
    }

    /// Scenario: between the values-file write's check of its path and its write probe, another account swaps a FIFO, with no reader, into the path. The write is refused within seconds, saying a regular file is needed, instead of waiting on the FIFO, and the FIFO is left in place.
    #[spec("substrate/install/016")]
    #[test]
    fn install_016_a_fifo_swapped_in_is_refused_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deck-values.yaml");
        std::fs::write(&path, "old values\n").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let swapped = path.clone();
        std::thread::spawn(move || {
            let fifo = swapped.clone();
            crate::config::after_next_entry_check(move || {
                std::fs::remove_file(&fifo).unwrap();
                let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
                // SAFETY: `name` is a NUL-terminated path that outlives the call.
                assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            });
            let _ = tx.send(crate::config::write_file_replacing_entry(
                &swapped,
                b"values\n",
            ));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the write waited on the FIFO instead of refusing it");
        let why = result.unwrap_err().to_string();
        assert!(why.contains("not a regular file"), "{why}");
        use std::os::unix::fs::FileTypeExt as _;
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_fifo()
        );
    }
}

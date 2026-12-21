//! PRD #2662 M9e: what a person does to a deck already in a cluster, the
//! client's half, shared by the CLI and both clients: **Remove deck**,
//! **Upgrade**, and applying a changed credentials list.
//!
//! Each runs the user's `kubectl` and `helm` on this computer with the deck's
//! context, namespace and kubeconfig, and the deck's own link for what only
//! the deck may do ([`crate::daemon_protocol::AttachRequest::RemoveDeck`]).
//! How the deck came into the cluster decides what they may do to it
//! ([`InstalledBy`]): a deck installed from a repository by Argo CD, Flux or a
//! plain render is changed there, not here.

use crate::deck_list::shown_field;
use std::path::{Path, PathBuf};

use crate::cluster_deck_cli::{KubectlError, Target, owner, shell_quote};
use crate::cluster_link::registry::ClusterDeckEntry;
use crate::cluster_link::{client_secret_name, server_secret_name, workload_name};
use crate::substrate::credential_list::CredentialList;
use crate::substrate::removal::DeckRemoval;

/// The words a person confirms before an upgrade, on its own or for all.
pub const UPGRADE_WARNING: &str = "If this deck is managed another way, for example through GitOps with Argo CD or Flux, do not proceed: upgrade it through that tool instead.";

/// The words a person confirms before the credentials list changes through
/// Helm.
pub const CHANGE_WARNING: &str = "If this deck is managed another way, for example through GitOps with Argo CD or Flux, do not proceed: change it through that tool instead.";

/// The button that removes a deck, in both clients.
pub const REMOVE_DECK: &str = "Remove deck";

/// The button that upgrades a deck, in both clients.
pub const UPGRADE: &str = "Upgrade";

/// The button that applies a changed credentials list.
pub const APPLY: &str = "Apply";

/// What a removal never deletes, said at its end.
pub const NOT_DELETED: &str =
    "Not deleted: your credential Secrets, the namespace, and branches on the remote.";

/// Helm's annotation naming the release an object belongs to.
const HELM_RELEASE_ANNOTATION: &str = "meta.helm.sh/release-name";
/// Argo CD's tracking annotation, and its older label.
const ARGO_ANNOTATION: &str = "argocd.argoproj.io/tracking-id";
const ARGO_LABEL: &str = "argocd.argoproj.io/instance";
/// The prefixes of the labels Flux puts on what it applies.
const FLUX_PREFIXES: [&str; 2] = ["kustomize.toolkit.fluxcd.io/", "helm.toolkit.fluxcd.io/"];
/// The chart's label with the deck's version.
const VERSION_LABEL: &str = "app.kubernetes.io/version";

/// The programs a change runs on this computer: the user's `kubectl` and
/// `helm`, or a test's stand-ins.
#[derive(Debug, Clone)]
pub struct Programs {
    pub kubectl: std::ffi::OsString,
    pub helm: std::ffi::OsString,
}

impl Programs {
    /// This computer's: `kubectl` as [`crate::cluster_link::kubectl::kubectl_program`]
    /// finds it, and `helm` on `PATH`.
    pub fn this_computer() -> Self {
        Self {
            kubectl: super::tools::Tool::Kubectl.program(),
            helm: super::tools::Tool::Helm.program(),
        }
    }

    fn kubectl(&self, target: &Target) -> crate::cluster_deck_cli::Kubectl {
        crate::cluster_deck_cli::Kubectl::with_program(
            self.kubectl.clone(),
            target.kubeconfig.clone(),
            target.context.clone(),
        )
    }
}

/// How a deck came into its cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstalledBy {
    /// `helm`, by this computer or anyone's: a release of this name.
    Helm { release: String },
    /// Argo CD, which renders the chart and leaves no Helm release.
    ArgoCd,
    /// Flux, which labels what it applies.
    Flux,
    /// A plain render applied some other way, with no Helm release.
    Render,
    /// Nothing: the deck's workload is not in the cluster.
    Missing,
}

impl InstalledBy {
    /// Its name in a sentence.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Helm { .. } => "Helm",
            Self::ArgoCd => "Argo CD",
            Self::Flux => "Flux",
            Self::Render => "a plain render",
            Self::Missing => "nothing",
        }
    }

    /// Whether it came from a repository: what changes it is a commit there.
    pub fn from_repository(&self) -> bool {
        matches!(self, Self::ArgoCd | Self::Flux | Self::Render)
    }
}

/// How the deck whose workload is `statefulset` (the JSON `kubectl get`
/// prints, null when it is not there) came into the cluster; `release_exists`
/// says whether a Helm release of a name is in its namespace.
pub fn classify(
    statefulset: &serde_json::Value,
    release_exists: impl FnOnce(&str) -> Result<bool, String>,
) -> Result<InstalledBy, String> {
    if statefulset.is_null() {
        return Ok(InstalledBy::Missing);
    }
    let metadata = &statefulset["metadata"];
    let has = |map: &str, wanted: &dyn Fn(&str) -> bool| {
        metadata[map]
            .as_object()
            .is_some_and(|m| m.keys().any(|k| wanted(k)))
    };
    if has("labels", &|k| {
        FLUX_PREFIXES.iter().any(|p| k.starts_with(p))
    }) {
        return Ok(InstalledBy::Flux);
    }
    if has("annotations", &|k| k == ARGO_ANNOTATION) || has("labels", &|k| k == ARGO_LABEL) {
        return Ok(InstalledBy::ArgoCd);
    }
    match metadata["annotations"][HELM_RELEASE_ANNOTATION].as_str() {
        Some(release) if release_exists(release)? => Ok(InstalledBy::Helm {
            release: release.to_string(),
        }),
        _ => Ok(InstalledBy::Render),
    }
}

/// The `kubectl` target of `entry`.
pub fn target_of(entry: &ClusterDeckEntry) -> Target {
    Target {
        kubeconfig: entry.kubeconfig.clone(),
        context: entry.context.clone(),
        namespace: entry.namespace.clone(),
        name: entry.name.clone(),
    }
}

/// The deck's workload as `kubectl` prints it; null when it is not there.
fn workload(programs: &Programs, target: &Target, id: &str) -> Result<serde_json::Value, String> {
    programs
        .kubectl(target)
        .json(&[
            "get",
            "statefulset",
            &workload_name(id),
            "--namespace",
            &target.namespace,
            "--ignore-not-found",
            "--output",
            "json",
        ])
        .map_err(|e| format!("reading the deck's workload failed: {e}"))
}

/// How deck `entry` came into its cluster.
pub fn installed_by(programs: &Programs, entry: &ClusterDeckEntry) -> Result<InstalledBy, String> {
    let target = target_of(entry);
    let statefulset = workload(programs, &target, &entry.id)?;
    classify(&statefulset, |release| {
        let selector = format!("owner=helm,name={release}");
        programs
            .kubectl(&target)
            .json(&[
                "get",
                "secrets",
                "--namespace",
                &target.namespace,
                "--selector",
                &selector,
                "--output",
                "json",
            ])
            .map(|list| list["items"].as_array().is_some_and(|i| !i.is_empty()))
            .map_err(|e| format!("looking for the deck's Helm release failed: {e}"))
    })
}

/// The version deck `entry` runs, from its workload's label; `None` when it
/// is not there or names none.
pub fn deck_version(
    programs: &Programs,
    entry: &ClusterDeckEntry,
) -> Result<Option<String>, String> {
    let statefulset = workload(programs, &target_of(entry), &entry.id)?;
    Ok(statefulset["metadata"]["labels"][VERSION_LABEL]
        .as_str()
        .map(str::to_string))
}

/// This client's version, as the chart's: without build metadata.
pub fn client_version() -> String {
    let version = env!("DAD_VERSION");
    version
        .split_once('+')
        .map_or(version, |(v, _)| v)
        .to_string()
}

/// What an upgrade of a deck on `deck` to `client` would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradePlan {
    /// The deck runs an older version: upgrade it to `to`.
    Upgrade { from: String, to: String },
    /// It runs this client's version already.
    Current(String),
    /// It runs a newer version than this client: a downgrade, refused.
    Newer { deck: String, client: String },
    /// Its version cannot be compared.
    Unknown(String),
}

/// The plan for a deck on version `deck` and a client on `client`.
pub fn upgrade_plan(deck: &str, client: &str) -> UpgradePlan {
    let parse = |v: &str| semver::Version::parse(v.trim().trim_start_matches('v')).ok();
    match (parse(deck), parse(client)) {
        (Some(d), Some(c)) if d < c => UpgradePlan::Upgrade {
            from: deck.to_string(),
            to: client.to_string(),
        },
        (Some(d), Some(c)) if d == c => UpgradePlan::Current(deck.to_string()),
        (Some(_), Some(_)) => UpgradePlan::Newer {
            deck: deck.to_string(),
            client: client.to_string(),
        },
        _ => UpgradePlan::Unknown(deck.to_string()),
    }
}

impl UpgradePlan {
    /// One line for a person.
    pub fn describe(&self, name: &str) -> String {
        let name = shown_field(name);
        match self {
            Self::Upgrade { from, to } => format!("{name} runs {from}; it is upgraded to {to}."),
            Self::Current(v) => format!("{name} already runs {v}, this client's version."),
            Self::Newer { deck, client } => format!(
                "{name} runs {deck}, newer than this client's {client}: downgrading is refused. Upgrade this client instead."
            ),
            Self::Unknown(v) => {
                format!("{name}'s version ({v}) cannot be compared with this client's.")
            }
        }
    }
}

/// The text a person confirms before deck `name` and its `agents` are
/// removed; `None` when the count could not be read.
pub fn remove_confirmation(name: &str, agents: Option<usize>) -> String {
    let name = shown_field(name);
    let what = match agents {
        Some(0) => format!("This deletes {name}, which runs no agents."),
        Some(1) => format!("This deletes {name} and its agent."),
        Some(n) => format!("This deletes {name} and its {n} agents."),
        None => format!("This deletes {name} and all its agents."),
    };
    format!(
        "{what} Every agent's sandbox and everything in it will be deleted. Nothing is saved first."
    )
}

/// A step of a removal, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveStep {
    /// How it was installed, and whether this user may uninstall it.
    Access,
    /// The deck deletes its agents and everything in its atespace.
    Agents,
    /// `helm uninstall`.
    Uninstall,
    /// The link's keys and the entry on this computer.
    Forget,
}

impl RemoveStep {
    /// The step's words.
    pub fn label(self) -> &'static str {
        match self {
            Self::Access => "Check your access",
            Self::Agents => "Delete the agents",
            Self::Uninstall => "Uninstall the deck",
            Self::Forget => "Delete its keys and this entry",
        }
    }
}

/// What a removal ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveOutcome {
    /// Removed; `owner` is what a Substrate owner runs now.
    Removed { owner: String },
    /// The deck could not delete everything: the install stays.
    Incomplete(DeckRemoval),
    /// The deck's agents are deleted, and it came from a repository: remove
    /// it there, then Remove again.
    FromRepository { message: String },
    /// The deck was no longer in the cluster: its keys and entry are
    /// cleared, and its sandboxes were not checked.
    NotInCluster { message: String, owner: String },
    /// The deck did not answer: nothing was removed.
    NoAnswer { message: String },
}

impl RemoveOutcome {
    /// What a person reads.
    pub fn render(&self) -> String {
        match self {
            Self::Removed { owner } => format!("{NOT_DELETED}\n\n{owner}"),
            Self::Incomplete(removal) => format!(
                "{}\nThe deck stays installed until nothing is left.",
                removal.render()
            ),
            Self::FromRepository { message } | Self::NoAnswer { message } => message.clone(),
            Self::NotInCluster { message, owner } => format!("{message}\n\n{owner}"),
        }
    }

    /// Whether the deck is gone from this computer's list.
    pub fn forgotten(&self) -> bool {
        matches!(self, Self::Removed { .. } | Self::NotInCluster { .. })
    }
}

/// A line of progress: the step, and what happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveProgress {
    pub step: RemoveStep,
    pub done: Result<String, String>,
}

/// What the client needs of the deck itself: its removal, through the link.
/// A test hands in its own.
pub type AskDeck<'a> = &'a mut dyn FnMut(&ClusterDeckEntry) -> Result<DeckRemoval, String>;

/// Remove deck `entry`, recorded beside the remotes file `remotes`, in the
/// order the deck needs: check access, have the deck delete its agents,
/// uninstall it, then delete its keys and the entry. `ask_deck` sends
/// [`crate::daemon_protocol::AttachRequest::RemoveDeck`] ([`ask_deck`]).
/// Pressed again, it carries on from wherever the last one stopped.
pub fn remove(
    programs: &Programs,
    entry: &ClusterDeckEntry,
    remotes: &Path,
    ask_deck: AskDeck<'_>,
    progress: &mut dyn FnMut(RemoveProgress),
) -> Result<RemoveOutcome, String> {
    let target = target_of(entry);
    let failed = |progress: &mut dyn FnMut(RemoveProgress), step: RemoveStep, why: String| {
        progress(RemoveProgress {
            step,
            done: Err(why.clone()),
        });
        Err(why)
    };
    let done = |progress: &mut dyn FnMut(RemoveProgress), step: RemoveStep, what: String| {
        progress(RemoveProgress {
            step,
            done: Ok(what),
        })
    };
    // 1. How it was installed, and whether this user may uninstall it.
    let installed = match installed_by(programs, entry) {
        Ok(installed) => installed,
        Err(why) => return failed(progress, RemoveStep::Access, why),
    };
    if installed == InstalledBy::Missing {
        if let Err(why) = forget(programs, entry, &target, remotes) {
            return failed(progress, RemoveStep::Forget, why);
        }
        done(
            progress,
            RemoveStep::Forget,
            "deleted its keys and this entry".into(),
        );
        return Ok(RemoveOutcome::NotInCluster {
            message: format!(
                "{name} is no longer in the cluster. DOT Deck could not check whether its sandboxes were deleted. A Substrate owner can check and delete what is left in {atespace}:",
                name = shown_field(&entry.name),
                atespace = workload_name(&entry.id),
            ),
            owner: owner::remove_commands(&target, &entry.id, None),
        });
    }
    if let InstalledBy::Helm { .. } = &installed {
        match uninstall_access(programs, &target) {
            Ok(None) => {}
            Ok(Some(missing)) | Err(missing) => {
                return failed(progress, RemoveStep::Access, missing);
            }
        }
    }
    done(
        progress,
        RemoveStep::Access,
        format!("installed by {}", installed.label()),
    );

    // 2. The deck deletes its agents.
    let removal = match ask_deck(entry) {
        Ok(removal) => removal,
        Err(why) => {
            let _ = failed(progress, RemoveStep::Agents, why.clone());
            return Ok(RemoveOutcome::NoAnswer {
                message: no_answer(entry, &target, &installed, &why),
            });
        }
    };
    if !removal.complete() {
        let _ = failed(progress, RemoveStep::Agents, removal.headline());
        return Ok(RemoveOutcome::Incomplete(removal));
    }
    done(progress, RemoveStep::Agents, removal.headline());
    let InstalledBy::Helm { release } = installed else {
        return Ok(RemoveOutcome::FromRepository {
            message: format!(
                "{name}'s agents are deleted and it starts no more. It was installed from a repository ({by}): remove it there, then press Remove again to clear its keys and this entry.",
                name = shown_field(&entry.name),
                by = installed.label(),
            ),
        });
    };

    // 3. Uninstall.
    if let Err(why) =
        super::install::run_helm_with(&programs.helm, &uninstall_args(&target, &release))
    {
        return failed(progress, RemoveStep::Uninstall, why);
    }
    done(
        progress,
        RemoveStep::Uninstall,
        format!("release {release} uninstalled"),
    );

    // 4. Its keys and the entry.
    if let Err(why) = forget(programs, entry, &target, remotes) {
        return failed(progress, RemoveStep::Forget, why);
    }
    done(
        progress,
        RemoveStep::Forget,
        "deleted its keys and this entry".into(),
    );
    Ok(RemoveOutcome::Removed {
        owner: owner::remove_commands(&target, &entry.id, None),
    })
}

/// What a person is told when the deck did not answer: nothing was removed,
/// and how to do it by hand.
fn no_answer(
    entry: &ClusterDeckEntry,
    target: &Target,
    installed: &InstalledBy,
    why: &str,
) -> String {
    let uninstall = match installed {
        InstalledBy::Helm { release } => format!(
            "helm {}",
            uninstall_args(target, release)
                .iter()
                .map(|a| shell_quote(a))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        other => format!(
            "Remove it from the repository {} applies it from.",
            other.label()
        ),
    };
    format!(
        "Nothing was removed: {name} did not answer ({why}). To remove it by hand, uninstall it, then have a Substrate owner delete what is left:\n{uninstall}\n{owner}",
        name = shown_field(&entry.name),
        owner = target
            .owner_command()
            .replace("owner-commands", "owner-commands --remove"),
    )
}

/// What `helm uninstall` is run with.
fn uninstall_args(target: &Target, release: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["uninstall".into(), release.into()];
    if let Some(path) = &target.kubeconfig {
        args.extend(["--kubeconfig".into(), path.to_string_lossy().into_owned()]);
    }
    args.extend([
        "--kube-context".into(),
        target.context.clone(),
        "--namespace".into(),
        target.namespace.clone(),
        "--wait".into(),
    ]);
    args
}

/// What this user may not delete that `helm uninstall` and the keys need,
/// as one sentence; `None` when they may delete all of it.
fn uninstall_access(programs: &Programs, target: &Target) -> Result<Option<String>, String> {
    let kubectl = programs.kubectl(target);
    let mut missing = Vec::new();
    for resource in ["statefulsets", "serviceaccounts", "configmaps", "secrets"] {
        match kubectl.can_i("delete", resource, Some(&target.namespace)) {
            Ok(true) => {}
            Ok(false) => missing.push(resource),
            Err(e) => return Err(format!("checking your access failed: {e}")),
        }
    }
    Ok((!missing.is_empty()).then(|| {
        format!(
            "Nothing was removed: your Kubernetes access does not let you delete {} in namespace {}, which uninstalling the deck needs.",
            missing.join(", "),
            shown_field(&target.namespace)
        )
    }))
}

/// Delete the link's two key Secrets and the entry on this computer.
fn forget(
    programs: &Programs,
    entry: &ClusterDeckEntry,
    target: &Target,
    remotes: &Path,
) -> Result<(), String> {
    let args: Vec<String> = [
        "delete".to_string(),
        "secret".to_string(),
        server_secret_name(&entry.id),
        client_secret_name(&entry.id),
        "--namespace".to_string(),
        target.namespace.clone(),
        "--ignore-not-found".to_string(),
    ]
    .into();
    programs
        .kubectl(target)
        .run(&args, None)
        .map_err(|e: KubectlError| format!("deleting the link's keys failed: {e}"))?;
    crate::cluster_link::registry::remove(remotes, &entry.name).map(|_| ())
}

/// [`remove`]'s `ask_deck` through the deck's link.
pub fn ask_deck(entry: &ClusterDeckEntry) -> Result<DeckRemoval, String> {
    use crate::daemon_client::GatedQuery;
    let entry = entry.clone();
    let run = async move {
        let connection = crate::cluster_link::connection::ClusterConnection::open(&entry)
            .await
            .map_err(|e| e.to_string())?;
        let client = crate::daemon_client::DaemonClient::new(connection.address().to_path_buf())
            .with_protocol_gate();
        match client.remove_deck().await {
            Ok(GatedQuery::Answered(removal)) => Ok(removal),
            Ok(GatedQuery::Unsupported) => Err(format!(
                "{} runs a version that cannot remove itself; upgrade it first",
                shown_field(&entry.name)
            )),
            Err(e) => Err(e.to_string()),
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the deck could not be reached: {e}"))?
        .block_on(run)
}

/// How many agents deck `entry` runs, through its link; `None` when it does
/// not answer.
pub fn agent_count(entry: &ClusterDeckEntry) -> Option<usize> {
    let entry = entry.clone();
    let run = async move {
        let connection = crate::cluster_link::connection::ClusterConnection::open(&entry)
            .await
            .ok()?;
        let client = crate::daemon_client::DaemonClient::new(connection.address().to_path_buf())
            .with_protocol_gate();
        client.list_agents().await.ok().map(|agents| agents.len())
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?
        .block_on(run)
}

/// A change made through `helm upgrade`: a new version, or a new credentials
/// list. `chart` is a chart in place of the published one, such as a
/// checkout's `charts/dot-agent-deck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// To this client's version.
    Upgrade,
    /// The credentials list, replaced whole, at the deck's own version.
    Credentials(CredentialList),
}

/// What [`change`] needs.
#[derive(Debug, Clone)]
pub struct ChangeRequest {
    pub entry: ClusterDeckEntry,
    pub change: Change,
    pub chart: Option<String>,
}

/// Run `request`'s change through `helm upgrade`, keeping every other value
/// the deck was installed with, and wait until the deck runs again.
/// Progress lines go to `note`. The answer is what a person reads at the end.
pub fn change(
    programs: &Programs,
    request: &ChangeRequest,
    note: &mut dyn FnMut(String),
) -> Result<String, String> {
    let entry = &request.entry;
    let release = match installed_by(programs, entry)? {
        InstalledBy::Helm { release } => release,
        InstalledBy::Missing => {
            return Err(format!(
                "{} is no longer in the cluster.",
                shown_field(&entry.name)
            ));
        }
        other => {
            return Err(format!(
                "{} was installed by {} and has no Helm release: change it through that tool instead.",
                shown_field(&entry.name),
                other.label()
            ));
        }
    };
    let deck = deck_version(programs, entry)?.unwrap_or_default();
    let (version, values) = match &request.change {
        Change::Upgrade => match upgrade_plan(&deck, &client_version()) {
            UpgradePlan::Upgrade { to, .. } => (to, Vec::new()),
            UpgradePlan::Current(_) if request.chart.is_some() => (deck.clone(), Vec::new()),
            plan => return Err(plan.describe(&entry.name)),
        },
        Change::Credentials(list) => (deck.clone(), credential_values(list)),
    };
    let target = target_of(entry);
    let args = upgrade_args(
        &target,
        &release,
        request.chart.as_deref(),
        &version,
        &values,
    );
    note(format!("helm upgrade {release}"));
    super::install::run_helm_with(&programs.helm, &args)?;
    note("helm upgraded the release; waiting for the deck to run again".into());
    super::install::wait_started(&target, super::install::START_TIMEOUT, note)?;
    Ok(match &request.change {
        Change::Upgrade => format!("{} now runs {version}.", shown_field(&entry.name)),
        Change::Credentials(list) => format!(
            "{name} now gives new agents {count}. Running agents keep the credentials they started with until they are restarted. If a Secret is in a namespace the deck did not use before, a Substrate owner runs the step again:\n{owner}",
            name = shown_field(&entry.name),
            count = match list.rows().len() {
                0 => "no credentials".to_string(),
                1 => "1 credential".to_string(),
                n => format!("{n} credentials"),
            },
            owner = target.owner_command(),
        ),
    })
}

/// The `--set-json` value that replaces the credentials list: names of
/// Secrets, never a value.
fn credential_values(list: &CredentialList) -> Vec<String> {
    let rows: Vec<serde_json::Value> = list
        .rows()
        .iter()
        .map(|row| serde_json::json!({"for": row.purpose.to_string(), "secret": row.secret}))
        .collect();
    vec![
        "--set-json".into(),
        format!("credentials={}", serde_json::Value::Array(rows)),
    ]
}

/// What `helm upgrade` is run with: the deck's values kept, `extra` on top.
fn upgrade_args(
    target: &Target,
    release: &str,
    chart: Option<&str>,
    version: &str,
    extra: &[String],
) -> Vec<String> {
    let mut args: Vec<String> = vec!["upgrade".into(), release.into()];
    match chart {
        Some(chart) => args.push(chart.into()),
        None => args.extend([
            crate::cluster_deck_cli::prepare::CHART.into(),
            "--version".into(),
            version.into(),
        ]),
    }
    if let Some(path) = &target.kubeconfig {
        args.extend(["--kubeconfig".into(), path.to_string_lossy().into_owned()]);
    }
    args.extend([
        "--kube-context".into(),
        target.context.clone(),
        "--namespace".into(),
        target.namespace.clone(),
        "--reset-then-reuse-values".into(),
    ]);
    args.extend(extra.iter().cloned());
    args
}

/// The registry file beside the remotes file `remotes`.
pub fn registry_path(remotes: &Path) -> PathBuf {
    crate::cluster_link::registry::path_beside(remotes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn statefulset(labels: serde_json::Value, annotations: serde_json::Value) -> serde_json::Value {
        json!({"metadata": {"labels": labels, "annotations": annotations}})
    }

    /// A deck installed with Helm, by Argo CD, by Flux and from a plain
    /// render are told apart, and a missing one is said to be missing.
    #[test]
    fn helm_argo_flux_and_a_render_are_told_apart() {
        let helm = statefulset(
            json!({"app.kubernetes.io/managed-by": "Helm"}),
            json!({HELM_RELEASE_ANNOTATION: "team-deck"}),
        );
        assert_eq!(
            classify(&helm, |r| Ok(r == "team-deck")).unwrap(),
            InstalledBy::Helm {
                release: "team-deck".into()
            }
        );
        // The annotation alone, with no release, is a render of Helm's
        // output applied another way.
        assert_eq!(classify(&helm, |_| Ok(false)).unwrap(), InstalledBy::Render);
        let argo = statefulset(
            json!({"app.kubernetes.io/managed-by": "Helm"}),
            json!({ARGO_ANNOTATION: "deck:apps/StatefulSet:team-a/dot-agent-deck-k7m2q4xa"}),
        );
        assert_eq!(classify(&argo, |_| Ok(false)).unwrap(), InstalledBy::ArgoCd);
        let argo_label = statefulset(json!({ARGO_LABEL: "deck"}), json!({}));
        assert_eq!(
            classify(&argo_label, |_| Ok(false)).unwrap(),
            InstalledBy::ArgoCd
        );
        // Flux's helm-controller leaves a Helm release too: its label wins.
        for label in [
            "kustomize.toolkit.fluxcd.io/name",
            "helm.toolkit.fluxcd.io/name",
        ] {
            let flux = statefulset(
                json!({label: "deck"}),
                json!({HELM_RELEASE_ANNOTATION: "team-deck"}),
            );
            assert_eq!(classify(&flux, |_| Ok(true)).unwrap(), InstalledBy::Flux);
        }
        let render = statefulset(
            json!({"app.kubernetes.io/name": "dot-agent-deck"}),
            json!({}),
        );
        assert_eq!(
            classify(&render, |_| Ok(true)).unwrap(),
            InstalledBy::Render
        );
        assert_eq!(
            classify(&serde_json::Value::Null, |_| Ok(true)).unwrap(),
            InstalledBy::Missing
        );
        assert!(InstalledBy::Render.from_repository() && !InstalledBy::Missing.from_repository());
    }

    /// An upgrade goes forward only: a newer deck is a downgrade, refused.
    #[test]
    fn an_upgrade_goes_forward_only() {
        assert_eq!(
            upgrade_plan("0.40.0", "0.41.2"),
            UpgradePlan::Upgrade {
                from: "0.40.0".into(),
                to: "0.41.2".into()
            }
        );
        assert_eq!(
            upgrade_plan("0.41.2", "0.41.2"),
            UpgradePlan::Current("0.41.2".into())
        );
        let newer = upgrade_plan("0.42.0", "0.41.2");
        assert!(
            newer
                .describe("team-deck")
                .contains("downgrading is refused"),
            "{newer:?}"
        );
        assert!(matches!(
            upgrade_plan("", "0.41.2"),
            UpgradePlan::Unknown(_)
        ));
    }

    /// The confirmation names the deck and its agents, and that nothing is
    /// saved.
    #[test]
    fn the_confirmation_names_the_deck_and_its_agents() {
        assert_eq!(
            remove_confirmation("team-deck", Some(4)),
            "This deletes team-deck and its 4 agents. Every agent's sandbox and everything in it will be deleted. Nothing is saved first."
        );
        assert!(remove_confirmation("d", Some(1)).starts_with("This deletes d and its agent."));
        assert!(remove_confirmation("d", None).contains("all its agents"));
    }

    fn target() -> Target {
        Target {
            kubeconfig: Some("/home/me/.kube/work config".into()),
            context: "kind-dot".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        }
    }

    /// The upgrade keeps the deck's values and names its context; the
    /// credentials go as names of Secrets, never a value.
    #[test]
    fn the_upgrade_keeps_the_values_and_names_the_context() {
        let args = upgrade_args(&target(), "team-deck", None, "0.41.2", &[]);
        let line = args.join(" ");
        for needle in [
            "upgrade team-deck oci://ghcr.io/vfarcic/charts/dot-agent-deck --version 0.41.2",
            "--kube-context kind-dot",
            "--namespace team-a",
            "--reset-then-reuse-values",
        ] {
            assert!(line.contains(needle), "{needle}: {line}");
        }
        let list = crate::substrate::credential_list::listed(&[
            ("anthropic", "dad-secrets/anthropic/api-key"),
            ("git:github.com", "team-a/github"),
        ]);
        let values = credential_values(&list);
        assert_eq!(values[0], "--set-json");
        assert_eq!(
            values[1],
            r#"credentials=[{"for":"anthropic","secret":"dad-secrets/anthropic/api-key"},{"for":"git:github.com","secret":"team-a/github"}]"#
        );
        let none = credential_values(&CredentialList::default());
        assert_eq!(none[1], "credentials=[]");
        let uninstall = uninstall_args(&target(), "team-deck").join(" ");
        assert!(
            uninstall.starts_with("uninstall team-deck --kubeconfig")
                && uninstall.contains("--kube-context kind-dot --namespace team-a"),
            "{uninstall}"
        );
    }
}

/// Removing a deck against stand-ins for `kubectl` and `helm` that keep the
/// cluster's state in files, from each point where an earlier removal could
/// have stopped.
#[cfg(all(test, unix))]
mod order_tests {
    use super::*;
    use crate::substrate::removal::Left;
    use std::os::unix::fs::PermissionsExt;

    const KUBECTL: &str = r#"#!/bin/bash
dir="$(dirname "$0")"
printf 'kubectl %s\n' "$*" >> "$dir/calls"
case " $* " in
  *" get statefulset "*) cat "$dir/set" 2>/dev/null; exit 0 ;;
  *" get secrets "*) cat "$dir/releases" 2>/dev/null; exit 0 ;;
  *" auth can-i "*)
    asked=$(printf '%s' "$*" | sed 's/.*auth can-i delete \([^ ]*\).*/\1/')
    if grep -qxF "$asked" "$dir/denied" 2>/dev/null; then echo no; exit 1; fi
    echo yes; exit 0 ;;
  *" delete secret "*)
    if [ -e "$dir/delete.err" ]; then cat "$dir/delete.err" >&2; exit 1; fi
    exit 0 ;;
esac
echo "the stand-in kubectl refuses: $*" >&2; exit 3
"#;

    const HELM: &str = r#"#!/bin/bash
dir="$(dirname "$0")"
printf 'helm %s\n' "$*" >> "$dir/calls"
case "$1" in
  uninstall) rm -f "$dir/set"; exit 0 ;;
esac
echo "the stand-in helm refuses: $*" >&2; exit 3
"#;

    struct Cluster {
        _dir: tempfile::TempDir,
        root: PathBuf,
        programs: Programs,
        remotes: PathBuf,
    }

    impl Cluster {
        /// `team-deck`, installed by `how` and on this computer's list.
        fn with(how: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            for (name, script) in [("kubectl", KUBECTL), ("helm", HELM)] {
                let path = root.join(name);
                crate::test_isolation::write_script(&path, script).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let (key, value) = match how {
                "helm" => (HELM_RELEASE_ANNOTATION, "team-deck"),
                _ => (
                    ARGO_ANNOTATION,
                    "team:apps/StatefulSet:team-a/dot-agent-deck-k7m2q4xa",
                ),
            };
            let mut annotations = serde_json::Map::new();
            annotations.insert(key.to_string(), value.into());
            let set = serde_json::json!({"metadata": {"annotations": annotations, "labels": {}}});
            std::fs::write(root.join("set"), set.to_string()).unwrap();
            std::fs::write(
                root.join("releases"),
                serde_json::json!({"items": [{"metadata": {"name": "sh.helm.release.v1.team-deck.v1"}}]})
                    .to_string(),
            )
            .unwrap();
            let remotes = root.join("remotes.toml");
            crate::cluster_link::registry::add(&remotes, entry()).unwrap();
            let programs = Programs {
                kubectl: root.join("kubectl").into(),
                helm: root.join("helm").into(),
            };
            Self {
                _dir: dir,
                root,
                programs,
                remotes,
            }
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.root.join("calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        fn clear_calls(&self) {
            let _ = std::fs::remove_file(self.root.join("calls"));
        }

        fn listed(&self) -> bool {
            crate::cluster_link::registry::cluster_deck_names(&self.remotes)
                .unwrap()
                .contains(&"team-deck".to_string())
        }

        fn remove(
            &self,
            answer: Result<DeckRemoval, String>,
        ) -> (Result<RemoveOutcome, String>, bool) {
            let mut asked = false;
            let outcome = remove(
                &self.programs,
                &entry(),
                &self.remotes,
                &mut |_| {
                    asked = true;
                    answer.clone()
                },
                &mut |_| {},
            );
            (outcome, asked)
        }
    }

    fn entry() -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        }
    }

    fn emptied() -> DeckRemoval {
        DeckRemoval {
            atespace: "dot-agent-deck-k7m2q4xa".into(),
            deleted: 3,
            left: Vec::new(),
        }
    }

    fn one_left() -> DeckRemoval {
        DeckRemoval {
            left: vec![Left {
                what: "actor coder-1".into(),
                why: "the control API refused".into(),
                command: Some("kubectl ate delete actor coder-1 -a dot-agent-deck-k7m2q4xa".into()),
            }],
            ..emptied()
        }
    }

    fn uninstalled(calls: &[String]) -> bool {
        calls
            .iter()
            .any(|c| c.starts_with("helm uninstall team-deck"))
    }

    fn keys_deleted(calls: &[String]) -> bool {
        calls.iter().any(|c| c.contains(" delete secret "))
    }

    /// A deck whose agents are not all deleted is neither uninstalled nor
    /// forgotten; removing it again carries on, in order: access, agents,
    /// uninstall, keys and entry.
    #[test]
    fn an_incomplete_removal_uninstalls_nothing_and_remove_again_finishes() {
        let cluster = Cluster::with("helm");
        let (outcome, asked) = cluster.remove(Ok(one_left()));
        assert!(asked);
        let Ok(RemoveOutcome::Incomplete(left)) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(left.left.len(), 1);
        let calls = cluster.calls();
        assert!(!uninstalled(&calls) && !keys_deleted(&calls), "{calls:#?}");
        assert!(cluster.listed());

        cluster.clear_calls();
        let (outcome, _) = cluster.remove(Ok(emptied()));
        assert!(
            matches!(outcome, Ok(RemoveOutcome::Removed { .. })),
            "{outcome:?}"
        );
        let calls = cluster.calls();
        let at = |pattern: &str| {
            calls
                .iter()
                .position(|c| c.contains(pattern))
                .unwrap_or_else(|| panic!("no {pattern} in {calls:#?}"))
        };
        assert!(at("auth can-i delete secrets") < at("helm uninstall team-deck"));
        assert!(at("helm uninstall team-deck") < at(" delete secret "));
        assert!(calls[at("helm uninstall")].contains("--wait"), "{calls:#?}");
        assert!(!cluster.listed());
    }

    /// A removal that stopped after the uninstall, before its keys and entry
    /// were deleted, finds the deck gone from the cluster when run again: it
    /// deletes them and says what a Substrate owner checks.
    #[test]
    fn a_removal_stopped_after_the_uninstall_finishes_without_the_deck() {
        let cluster = Cluster::with("helm");
        std::fs::write(cluster.root.join("delete.err"), "connection refused").unwrap();
        let (outcome, _) = cluster.remove(Ok(emptied()));
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(uninstalled(&cluster.calls()) && cluster.listed());

        std::fs::remove_file(cluster.root.join("delete.err")).unwrap();
        cluster.clear_calls();
        let (outcome, asked) = cluster.remove(Ok(one_left()));
        assert!(!asked, "a deck no longer in the cluster is not asked");
        let Ok(RemoveOutcome::NotInCluster { message, owner }) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(message.contains("is no longer in the cluster"), "{message}");
        assert!(
            owner.contains("delete atespace dot-agent-deck-k7m2q4xa"),
            "{owner}"
        );
        assert!(keys_deleted(&cluster.calls()) && !cluster.listed());
    }

    /// A deck applied from a repository has its agents deleted, then is left
    /// for the repository to remove; once it has, removing again forgets it.
    #[test]
    fn a_deck_from_a_repository_is_left_to_it_then_forgotten() {
        let cluster = Cluster::with("argo");
        let (outcome, asked) = cluster.remove(Ok(emptied()));
        assert!(asked);
        let Ok(RemoveOutcome::FromRepository { message }) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(
            message.contains("installed from a repository (Argo CD)"),
            "{message}"
        );
        let calls = cluster.calls();
        assert!(!uninstalled(&calls) && !keys_deleted(&calls), "{calls:#?}");
        assert!(cluster.listed());

        std::fs::remove_file(cluster.root.join("set")).unwrap();
        let (outcome, _) = cluster.remove(Ok(emptied()));
        assert!(
            matches!(outcome, Ok(RemoveOutcome::NotInCluster { .. })),
            "{outcome:?}"
        );
        assert!(!cluster.listed());
    }

    /// Without the access to uninstall, nothing is asked or removed; a deck
    /// that does not answer is not uninstalled, and the person is told how
    /// to remove it by hand.
    #[test]
    fn missing_access_or_no_answer_removes_nothing() {
        let cluster = Cluster::with("helm");
        std::fs::write(cluster.root.join("denied"), "secrets\n").unwrap();
        let (outcome, asked) = cluster.remove(Ok(emptied()));
        assert!(!asked);
        let why = outcome.unwrap_err();
        assert!(
            why.contains("does not let you delete secrets in namespace team-a"),
            "{why}"
        );

        std::fs::remove_file(cluster.root.join("denied")).unwrap();
        cluster.clear_calls();
        let (outcome, _) = cluster.remove(Err("the forward is down".into()));
        let Ok(RemoveOutcome::NoAnswer { message }) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(
            message.contains("did not answer (the forward is down)")
                && message.contains("helm uninstall team-deck")
                && message.contains("owner-commands --remove"),
            "{message}"
        );
        assert!(!uninstalled(&cluster.calls()) && cluster.listed());
    }
}

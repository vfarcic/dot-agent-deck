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

/// The button that opens the credentials list to change, in both clients.
pub const CHANGE_CREDENTIALS: &str = "Change credentials";

/// What the credentials list says above its rows.
pub const CREDENTIALS_LEAD: &str = "The deck gives its agents these credentials. Each row names a Kubernetes Secret, never a value. Apply replaces the deck's pod; running agents keep the credentials they started with until they are restarted.";

/// Upgrade for every deck in a cluster on this computer's list.
pub const UPGRADE_ALL: &str = "Upgrade decks in a cluster";

/// Said in place of a question whose warning the window cannot show whole:
/// nothing can be confirmed then.
pub const TOO_SMALL: &str = "Make this window bigger: it cannot show the whole warning.";

/// Said when a confirmed change is refused since the deck's entry on this
/// computer is not the one the question was about.
pub const ENTRY_CHANGED: &str = "Nothing was changed: the entry of a deck this was about is gone from this computer or was changed since you were asked. Open the deck again, then try again.";

/// Said while a change runs.
pub const RUNNING: &str = "Running; each step is shown as it runs";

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
    /// Its workload names a Helm release that is not shown to be this deck's.
    /// Nothing touches the release.
    OtherRelease(Doubt),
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
            Self::OtherRelease(_) => "a Helm release that is not this deck's",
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

/// Why a Helm release is not shown to be a deck's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doubt {
    /// What was found, or why it could not be checked.
    pub why: String,
    /// What a person does about it, naming no command against the release.
    pub next: String,
    /// Whether Helm's record was read and says the release is another's.
    pub another: bool,
}

/// Refuse to go on when `HELM_DRIVER` has Helm keep its releases anywhere but
/// in Secrets, where this module looks for them: a deck's own release would
/// not be found.
pub fn helm_driver_refused() -> Result<(), String> {
    helm_driver_checked(std::env::var_os("HELM_DRIVER").as_deref())
}

fn helm_driver_checked(driver: Option<&std::ffi::OsStr>) -> Result<(), String> {
    if driver.is_none_or(|driver| ["", "secret", "secrets"].iter().any(|ok| driver == *ok)) {
        return Ok(());
    }
    Err("HELM_DRIVER is set to something other than secret, and DOT Deck finds a deck's Helm release only in Secrets. Unset HELM_DRIVER, then try again. Nothing was run.".into())
}

/// What Helm has under the name a deck would be installed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameInHelm {
    /// No release.
    Free,
    /// This deck's own release, and the deck is installed.
    Installed,
    /// This deck's own, from an install that failed, with no deck running:
    /// Helm installs over it.
    Failed,
    /// This deck's own, which something is changing, or was when it stopped:
    /// Helm installs over it only once it is uninstalled, which is the
    /// person's to decide. Says what to do, with no full stop.
    Unfinished(String),
}

/// The statuses of a release something is changing, or was when it stopped.
const UNFINISHED: [&str; 4] = [
    "pending-install",
    "pending-upgrade",
    "pending-rollback",
    "uninstalling",
];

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

/// How deck `entry` came into its cluster. A Helm release its workload names
/// is its own only when Helm's record of the release says so
/// ([`release_is_the_decks`]): the name is an annotation, which anyone who may
/// edit the workload writes, and a release of that name may be another app.
pub fn installed_by(programs: &Programs, entry: &ClusterDeckEntry) -> Result<InstalledBy, String> {
    let target = target_of(entry);
    let statefulset = workload(programs, &target, &entry.id)?;
    let found = classify(&statefulset, |release| {
        release_exists(programs, &target, release)
            .map_err(|e| format!("looking for the deck's Helm release failed: {e}"))
    })?;
    let InstalledBy::Helm { release } = found else {
        return Ok(found);
    };
    Ok(
        match release_is_the_decks(programs, &target, &entry.id, &release) {
            Ok(_) => InstalledBy::Helm { release },
            Err(doubt) => InstalledBy::OtherRelease(doubt),
        },
    )
}

/// Whether Helm has a release named `release` in `target`'s namespace, in
/// any state.
fn release_exists(
    programs: &Programs,
    target: &Target,
    release: &str,
) -> Result<bool, KubectlError> {
    let selector = format!("owner=helm,name={release}");
    programs
        .kubectl(target)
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
}

/// What Helm has under `target`'s name. `id` is the deck prepared under that
/// name, if one is. A release that is not shown to be that deck's is refused,
/// in words that end with what to do and have no full stop.
pub fn name_in_helm(
    programs: &Programs,
    target: &Target,
    id: Option<&str>,
) -> Result<NameInHelm, String> {
    const RENAME: &str = "choose another name for this deck";
    let shown = target.shown();
    let (name, namespace) = (&shown.name, &shown.namespace);
    let exists = release_exists(programs, target, &target.name).map_err(|e| {
        format!(
            "whether namespace {namespace} has a Helm release named {name} could not be read: {e}. Check that you may list Secrets there, then try again"
        )
    })?;
    if !exists {
        return Ok(NameInHelm::Free);
    }
    let taken = format!(
        "namespace {namespace} already has a Helm release named {name} that is not this deck's, and installing would replace it"
    );
    let Some(id) = id else {
        return Err(format!("{taken}: {RENAME}"));
    };
    match release_is_the_decks(programs, target, id, &target.name) {
        Ok(status) => {
            let unfinished = UNFINISHED.contains(&status.as_str());
            if !unfinished && status != "failed" {
                return Ok(NameInHelm::Installed);
            }
            let set = workload(programs, target, id)?;
            if unfinished {
                let made = !set.is_null();
                return Ok(NameInHelm::Unfinished(wait_or_clear(target, &status, made)));
            }
            let ready = set["status"]["readyReplicas"].as_u64().unwrap_or(0) > 0;
            Ok(if ready {
                NameInHelm::Installed
            } else {
                NameInHelm::Failed
            })
        }
        Err(doubt) if doubt.another => Err(format!("{taken} ({}): {RENAME}", doubt.why)),
        Err(doubt) => Err(format!("{}. {}, or {RENAME}", doubt.why, doubt.next)),
    }
}

/// What to do about this deck's own release in one of the [`UNFINISHED`]
/// statuses. `made` says whether the deck's StatefulSet is there: its volume
/// is deleted with it.
fn wait_or_clear(target: &Target, status: &str, made: bool) -> String {
    let shown = target.shown();
    let (runs, volume) = if made {
        (
            format!(
                " If the deck runs, add it to this computer with {}.",
                target.add_command()
            ),
            ", which also deletes the deck's volume with everything saved in it",
        )
    } else {
        Default::default()
    };
    format!(
        "another install or removal of {} may still be running: its Helm release is {status}. Wait for it, then try again.{runs} If nothing is running, clear it with helm {}{volume}, then install again",
        shown.name,
        quoted(&uninstall_args(&shown, &shown.name))
    )
}

/// The chart a deck is installed with, as a release's record names it.
const CHART_NAME: &str = "dot-agent-deck";

/// Whether `release` is deck `id`'s, by Helm's own record of it: it is of the
/// deck's chart, and its manifest holds the deck's StatefulSet and no object
/// without the deck's id. Answers the release's status.
fn release_is_the_decks(
    programs: &Programs,
    target: &Target,
    id: &str,
    release: &str,
) -> Result<String, Doubt> {
    use super::install::HelmError;
    use crate::cluster_deck_cli::outside_name;
    let shown = outside_name(release);
    let (major, minor) = super::tools::HELM_AT_LEAST;
    let unread = |why: String, next: String| Doubt {
        why: format!("whether the Helm release {shown} is this deck's could not be checked: {why}"),
        next,
        another: false,
    };
    let look = || {
        format!(
            "Check that helm {major}.{minor} or later reaches the cluster from this computer, then try again"
        )
    };
    let another = |why: String| Doubt {
        why,
        next: format!(
            "Find out how this deck was installed and make the change that way, or ask whoever installed it to put the deck's own release in the annotation {HELM_RELEASE_ANNOTATION} of its StatefulSet"
        ),
        another: true,
    };
    let ask = |what: &str, extra: &[&str]| {
        let mut args: Vec<String> = vec!["get".into(), what.into(), release.into()];
        args.extend(helm_flags(target));
        args.extend(extra.iter().map(|arg| arg.to_string()));
        super::install::helm_output(&programs.helm, &args).map_err(|e| match &e {
            HelmError::Missing => unread(
                "helm was not found".into(),
                format!("Install helm {major}.{minor} or later on this computer, then try again"),
            ),
            e if e.is_forbidden() => unread(
                e.to_string(),
                format!(
                    "Ask the cluster's administrator for permission to read Secrets in namespace {}, where Helm keeps its releases, then try again",
                    target.shown().namespace
                ),
            ),
            e => unread(e.to_string(), look()),
        })
    };
    let metadata: serde_json::Value =
        serde_json::from_str(&ask("metadata", &["--output", "json"])?).unwrap_or_default();
    let chart = metadata["chart"]
        .as_str()
        .ok_or_else(|| unread("helm named no chart for it".into(), look()))?;
    if chart != CHART_NAME {
        return Err(another(format!(
            "the Helm release {shown} is of the chart {}, not {CHART_NAME}: it is another app's",
            outside_name(chart)
        )));
    }
    if !manifest_is_the_decks(&ask("manifest", &[])?, id) {
        return Err(another(format!(
            "the Helm release {shown} does not hold this deck (id {id}) alone: it is another deck's or another app's"
        )));
    }
    Ok(metadata["status"].as_str().unwrap_or_default().to_string())
}

/// Whether the release `manifest` holds deck `id`'s StatefulSet, and every
/// object in it carries the deck's id, as the chart renders them.
fn manifest_is_the_decks(manifest: &str, id: &str) -> bool {
    let Ok(objects) = yaml_rust2::YamlLoader::load_from_str(manifest) else {
        return false;
    };
    let mut objects = objects
        .iter()
        .filter(|o| !o.is_null() && !o.is_badvalue())
        .peekable();
    let mut workload_there = false;
    objects.peek().is_some()
        && objects.all(|object| {
            let metadata = &object["metadata"];
            workload_there |= object["kind"].as_str() == Some("StatefulSet")
                && metadata["name"].as_str() == Some(workload_name(id).as_str());
            metadata["labels"][crate::cluster_deck_cli::LABEL_ID].as_str() == Some(id)
        })
        && workload_there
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
        // The deck's version is its workload's label, which anyone who may
        // edit the workload writes (review of M9e, E7).
        let version = crate::cluster_deck_cli::outside_name;
        match self {
            Self::Upgrade { from, to } => format!(
                "{name} runs {}; it is upgraded to {}.",
                version(from),
                version(to)
            ),
            Self::Current(v) => {
                format!("{name} already runs {}, this client's version.", version(v))
            }
            Self::Newer { deck, client } => format!(
                "{name} runs {}, newer than this client's {}: downgrading is refused. Upgrade this client instead.",
                version(deck),
                version(client)
            ),
            Self::Unknown(v) => format!(
                "{name}'s version ({}) cannot be compared with this client's.",
                version(v)
            ),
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
    /// The deck deletes its agents and everything of its own in its atespace.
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
    /// Removed; `owner` is what a Substrate owner runs now, and `kept` what
    /// the deck left because it did not make it.
    Removed { kept: Option<String>, owner: String },
    /// The deck of `target` could not delete everything: the install stays.
    Incomplete {
        removal: DeckRemoval,
        target: Target,
    },
    /// The deck's agents are deleted, and it came from a repository: remove
    /// it there, then Remove again.
    FromRepository { message: String },
    /// The deck was no longer in the cluster: its keys and entry are
    /// cleared, and its sandboxes were not checked.
    NotInCluster { message: String, owner: String },
    /// The Helm release the deck's workload names is not shown to be this
    /// deck's: nothing was asked of the deck, and nothing was removed.
    NotItsRelease { message: String },
    /// The deck did not take the removal: nothing was removed.
    NoAnswer { message: String },
    /// The deck took the removal and its answer was lost: it may have
    /// deleted some or all of its agents. Nothing was uninstalled.
    Unknown { message: String },
}

impl RemoveOutcome {
    /// What a person reads.
    pub fn render(&self) -> String {
        match self {
            Self::Removed { kept, owner } => match kept {
                Some(kept) => format!("{NOT_DELETED}\n\n{kept}\n\n{owner}"),
                None => format!("{NOT_DELETED}\n\n{owner}"),
            },
            Self::Incomplete { removal, target } => format!(
                "{}\nThe deck stays installed until nothing is left.",
                removal.render(target)
            ),
            Self::FromRepository { message }
            | Self::NotItsRelease { message }
            | Self::NoAnswer { message }
            | Self::Unknown { message } => message.clone(),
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

/// Why the deck's removal came back without an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskFailed {
    /// The request did not reach the deck, or the deck refused it before it
    /// deleted anything. The text says which.
    NotSent(String),
    /// The request was sent and no answer was read: the deck may have acted
    /// on it.
    Unknown(String),
}

/// What the client needs of the deck itself: its removal, through the link.
/// A test hands in its own.
pub type AskDeck<'a> = &'a mut dyn FnMut(&ClusterDeckEntry) -> Result<DeckRemoval, AskFailed>;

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
    helm_driver_refused()?;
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
        match forget(programs, entry, &target, remotes) {
            Ok(what) => done(progress, RemoveStep::Forget, what),
            Err(why) => return failed(progress, RemoveStep::Forget, why),
        }
        return Ok(RemoveOutcome::NotInCluster {
            message: format!(
                "{name} is no longer in the cluster. DOT Deck could not check whether its sandboxes were deleted. A Substrate owner can check and delete what is left in {atespace}:",
                name = shown_field(&entry.name),
                atespace = workload_name(&entry.id),
            ),
            owner: owner::remove_commands(&target, &entry.id, None),
        });
    }
    if let InstalledBy::OtherRelease(doubt) = &installed {
        let _ = failed(progress, RemoveStep::Access, doubt.why.clone());
        return Ok(RemoveOutcome::NotItsRelease {
            message: format!(
                "Nothing was removed: {}. {}.\n{}",
                doubt.why,
                doubt.next,
                by_hand(entry, &target, &installed)
            ),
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
        Err(AskFailed::NotSent(why)) => {
            let _ = failed(progress, RemoveStep::Agents, why.clone());
            return Ok(RemoveOutcome::NoAnswer {
                message: format!(
                    "Nothing was removed: {}.\n{}",
                    why.trim_end_matches('.'),
                    by_hand(entry, &target, &installed)
                ),
            });
        }
        Err(AskFailed::Unknown(why)) => {
            let _ = failed(progress, RemoveStep::Agents, why.clone());
            return Ok(RemoveOutcome::Unknown {
                message: format!(
                    "{name} was asked to delete its agents and its answer was lost ({why}). It may have deleted some or all of them, and once it has begun it starts no agent. Nothing was uninstalled. Remove again: the deck carries on from where it stopped and says what is left.\n{by_hand}",
                    name = shown_field(&entry.name),
                    by_hand = by_hand(entry, &target, &installed),
                ),
            });
        }
    };
    if !removal.complete() {
        let _ = failed(progress, RemoveStep::Agents, removal.headline());
        return Ok(RemoveOutcome::Incomplete { removal, target });
    }
    done(progress, RemoveStep::Agents, removal.headline());
    let kept = removal.render_kept(&target);
    let InstalledBy::Helm { release } = installed else {
        return Ok(RemoveOutcome::FromRepository {
            message: format!(
                "{name}'s agents are deleted and it starts no more. It was installed from a repository ({by}): remove it there, then press Remove again to clear its keys and this entry.{kept}",
                name = shown_field(&entry.name),
                by = installed.label(),
                kept = kept.map(|kept| format!("\n\n{kept}")).unwrap_or_default(),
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
        format!(
            "release {} uninstalled",
            crate::cluster_deck_cli::outside_name(&release)
        ),
    );

    // 4. Its keys and the entry.
    match forget(programs, entry, &target, remotes) {
        Ok(what) => done(progress, RemoveStep::Forget, what),
        Err(why) => return failed(progress, RemoveStep::Forget, why),
    }
    Ok(RemoveOutcome::Removed {
        kept,
        owner: owner::remove_commands(&target, &entry.id, None),
    })
}

/// How to remove deck `entry` by hand when it cannot do its part: a
/// Substrate owner deletes what is left in its atespace and undoes the
/// owner's step, with commands made from the deck's id, and the deck is
/// uninstalled. The commands need nothing in the cluster, so they still work
/// once the deck is gone.
fn by_hand(entry: &ClusterDeckEntry, target: &Target, installed: &InstalledBy) -> String {
    let shown = target.shown();
    let uninstall = match installed {
        // The release's name is the workload's annotation, which anyone who
        // may edit the workload writes: a command is printed only for one
        // that has a name's form (audit of M9e, E3).
        InstalledBy::Helm { release }
            if crate::cluster_deck_cli::outside_name(release) != *release =>
        {
            format!(
                "Uninstall its Helm release in namespace {}; `helm list {}` names it, since the name the deck records is not shown here.",
                shown_field(&target.namespace),
                quoted(&helm_flags(&shown))
            )
        }
        InstalledBy::Helm { release } => {
            format!("helm {}", quoted(&uninstall_args(&shown, release)))
        }
        // Never the release: only what carries this deck's id.
        InstalledBy::OtherRelease(_) => format!(
            "kubectl {} --namespace {} delete statefulsets,serviceaccounts,configmaps,secrets --selector {}={}",
            target.cluster_flags(),
            shell_quote(&shown.namespace),
            crate::cluster_deck_cli::LABEL_ID,
            entry.id
        ),
        other => format!(
            "Remove it from the repository {} applies it from.",
            other.label()
        ),
    };
    format!(
        "To remove it by hand, uninstall it:\n{uninstall}\nthen have a Substrate owner run these:\n{owner}",
        uninstall = noted(target, uninstall),
        owner = owner::remove_commands(target, &entry.id, None),
    )
}

/// `command`, a shown one, then what to do with a part of `target` it hides.
fn noted(target: &Target, command: String) -> String {
    match target.hidden_note() {
        Some(note) => format!("{command}\n{note}"),
        None => command,
    }
}

/// `args` as a shown command has them.
fn quoted(args: &[String]) -> String {
    let words: Vec<_> = args.iter().map(|a| shell_quote(a)).collect();
    words.join(" ")
}

/// The options that point `helm` at `target`'s cluster and namespace.
fn helm_flags(target: &Target) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(path) = &target.kubeconfig {
        args.extend(["--kubeconfig".into(), path.to_string_lossy().into_owned()]);
    }
    args.extend([
        "--kube-context".into(),
        target.context.clone(),
        "--namespace".into(),
        target.namespace.clone(),
    ]);
    args
}

/// What `helm uninstall` is run with.
fn uninstall_args(target: &Target, release: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["uninstall".into(), release.into()];
    args.extend(helm_flags(target));
    args.push("--wait".into());
    args
}

/// What this user may not delete that `helm uninstall` and the keys need,
/// as one sentence; `None` when they may delete all of it.
fn uninstall_access(programs: &Programs, target: &Target) -> Result<Option<String>, String> {
    let kubectl = programs.kubectl(target);
    let mut missing = Vec::new();
    for resource in ["statefulsets", "serviceaccounts", "configmaps", "secrets"] {
        match kubectl.can_i("delete", resource, None, Some(&target.namespace)) {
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

/// Delete the link's two key Secrets and the entry on this computer, and say
/// so. An entry that changed meanwhile is another deck's, or this one's in
/// another place, and stays.
fn forget(
    programs: &Programs,
    entry: &ClusterDeckEntry,
    target: &Target,
    remotes: &Path,
) -> Result<String, String> {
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
    let gone = crate::cluster_link::registry::remove_entry(remotes, entry)?;
    Ok(if gone {
        "deleted its keys and this entry"
    } else {
        "deleted its keys; its entry on this computer was changed meanwhile and is kept"
    }
    .into())
}

/// [`remove`]'s `ask_deck` through the deck's link. `from_agent_pane` is
/// whether an agent in a deck pane asked ([`caller_is_agent`]); the deck
/// refuses it.
pub fn ask_deck(entry: &ClusterDeckEntry, from_agent_pane: bool) -> Result<DeckRemoval, AskFailed> {
    use crate::daemon_client::{ClientError, GatedQuery};
    let entry = entry.clone();
    let name = shown_field(&entry.name);
    let run = async move {
        let connection = crate::cluster_link::connection::ClusterConnection::open(&entry)
            .await
            .map_err(|e| {
                AskFailed::NotSent(format!(
                    "{} could not be reached: {e}",
                    shown_field(&entry.name)
                ))
            })?;
        let client = crate::daemon_client::DaemonClient::new(connection.address().to_path_buf())
            .with_protocol_gate()
            .from_agent_pane(from_agent_pane);
        let name = shown_field(&entry.name);
        match client.remove_deck().await {
            Ok(GatedQuery::Answered(removal)) => Ok(removal),
            Ok(GatedQuery::Unsupported) => Err(AskFailed::NotSent(format!(
                "{name} runs a version that cannot remove itself; upgrade it first"
            ))),
            // The deck refuses before it deletes anything.
            Err(ClientError::Server(why)) => Err(AskFailed::NotSent(format!(
                "{name} refused: {}",
                crate::deck_list::shown_text(&why, false)
            ))),
            Err(e @ (ClientError::Unanswered(_) | ClientError::Malformed(_))) => Err(
                AskFailed::Unknown(crate::deck_list::shown_text(&e.to_string(), false)),
            ),
            Err(e) => Err(AskFailed::NotSent(format!(
                "{name} could not be reached: {}",
                crate::deck_list::shown_text(&e.to_string(), false)
            ))),
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| AskFailed::NotSent(format!("{name} could not be reached: {e}")))?
        .block_on(run)
}

/// Whether the caller is an agent in a pane of the deck on this computer.
/// That deck knows its agents by the processes above a caller; without one,
/// or with one too old to say, or one that does not answer within 5
/// seconds, the pane's own variables decide.
pub async fn caller_is_agent_async() -> bool {
    let here = crate::daemon_client::DaemonClient::new(
        crate::endpoint_resolve::client_attach_socket_path(),
    );
    let asked = tokio::time::timeout(std::time::Duration::from_secs(5), here.caller_is_agent());
    match asked.await {
        Ok(Ok(Some(agent))) => agent,
        _ => crate::trust_cli::in_deck_pane(),
    }
}

/// [`caller_is_agent_async`], for a caller with no runtime.
pub fn caller_is_agent() -> bool {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(caller_is_agent_async()),
        Err(_) => crate::trust_cli::in_deck_pane(),
    }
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

/// What a person asks a client to do to a deck in a cluster: the question it
/// asks once, and the work once it is confirmed. Both clients show what this
/// answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// **Remove deck**.
    Remove(ClusterDeckEntry),
    /// **Upgrade**, of one deck or of several.
    Upgrade(Vec<ClusterDeckEntry>),
    /// **Apply** a credentials list: what each is for, and its Secret.
    Credentials(ClusterDeckEntry, Vec<(String, String)>),
}

/// How an [`Action`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// What a person reads.
    pub text: String,
    pub ok: bool,
    /// Whether the deck is gone from this computer.
    pub forgotten: bool,
}

impl Finished {
    fn failed(text: String) -> Self {
        Self {
            text,
            ok: false,
            forgotten: false,
        }
    }
}

/// The credentials list `rows` make, or why it is refused.
pub fn credential_list(rows: &[(String, String)]) -> Result<CredentialList, String> {
    let flags: Vec<String> = rows.iter().map(|(p, s)| format!("{p}={s}")).collect();
    CredentialList::from_flags(&flags)
}

/// A part of a credential's row as it is shown: never one that looks like a
/// credential itself.
pub fn shown_credential(value: &str) -> String {
    crate::cluster_deck_cli::shown_value(value)
}

impl Action {
    /// The dialog's title.
    pub fn title(&self) -> String {
        match self {
            Self::Remove(entry) => format!("{REMOVE_DECK} {}", shown_field(&entry.name)),
            Self::Upgrade(entries) => match entries.as_slice() {
                [entry] => format!("{UPGRADE} {}", shown_field(&entry.name)),
                _ => UPGRADE_ALL.to_string(),
            },
            Self::Credentials(entry, _) => format!("Credentials of {}", shown_field(&entry.name)),
        }
    }

    /// What must be read before confirming; `agents` is how many agents a
    /// deck to remove has, when known.
    pub fn warning(&self, agents: Option<usize>) -> String {
        match self {
            Self::Remove(entry) => remove_confirmation(&entry.name, agents),
            Self::Upgrade(_) => UPGRADE_WARNING.to_string(),
            Self::Credentials(..) => CHANGE_WARNING.to_string(),
        }
    }

    /// What is said below the warning: what the action does, or leaves.
    pub fn detail(&self) -> String {
        match self {
            Self::Remove(_) => NOT_DELETED.to_string(),
            Self::Upgrade(entries) => {
                let names: Vec<String> = entries.iter().map(|e| shown_field(&e.name)).collect();
                format!(
                    "This runs helm upgrade to this client's version, {}, keeping each deck's values, for: {}.",
                    client_version(),
                    names.join(", ")
                )
            }
            Self::Credentials(entry, rows) => {
                let listed: Vec<String> = rows
                    .iter()
                    .map(|(p, s)| format!("{} from {}", shown_credential(p), shown_credential(s)))
                    .collect();
                format!(
                    "This replaces {}'s credentials list with {}. Its pod is replaced; running agents keep the credentials they started with until they are restarted.",
                    shown_field(&entry.name),
                    if listed.is_empty() {
                        "nothing".to_string()
                    } else {
                        listed.join("; ")
                    }
                )
            }
        }
    }

    /// The button that confirms it.
    pub fn confirm(&self) -> &'static str {
        match self {
            Self::Remove(_) => REMOVE_DECK,
            Self::Upgrade(_) => UPGRADE,
            Self::Credentials(..) => APPLY,
        }
    }

    /// The entries it changes.
    fn entries(&self) -> &[ClusterDeckEntry] {
        match self {
            Self::Remove(entry) | Self::Credentials(entry, _) => std::slice::from_ref(entry),
            Self::Upgrade(entries) => entries,
        }
    }

    /// Do it, once a person confirmed it; it blocks until it is done. It is
    /// refused, as the CLI's commands are, when `caller_is_agent` says that
    /// an agent in a deck pane asks, and when an entry it is about is no
    /// longer on the list beside `remotes` as it was asked about
    /// ([`still_listed`]). Each step's line goes to `line`;
    /// `ask_deck` is [`remove`]'s.
    pub fn run(
        &self,
        caller_is_agent: fn() -> bool,
        programs: &Programs,
        remotes: &Path,
        ask_deck: AskDeck<'_>,
        line: &mut dyn FnMut(String),
    ) -> Finished {
        if caller_is_agent() {
            return Finished::failed(
                crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT.to_string(),
            );
        }
        if let Err(why) = still_listed(remotes, self.entries()) {
            return Finished::failed(why);
        }
        match self {
            Self::Remove(entry) => {
                let outcome = remove(programs, entry, remotes, ask_deck, &mut |p| {
                    line(match &p.done {
                        Ok(what) => format!("✓ {}: {what}", p.step.label()),
                        Err(why) => format!("✗ {}: {why}", p.step.label()),
                    })
                });
                match outcome {
                    Ok(outcome) => Finished {
                        text: outcome.render(),
                        ok: outcome.forgotten(),
                        forgotten: outcome.forgotten(),
                    },
                    Err(why) => Finished::failed(why),
                }
            }
            Self::Upgrade(entries) => {
                let mut text = Vec::new();
                let mut ok = true;
                for entry in entries {
                    let request = ChangeRequest {
                        entry: entry.clone(),
                        change: Change::Upgrade,
                        chart: None,
                    };
                    let name = shown_field(&entry.name);
                    match change(programs, &request, &mut |note| {
                        line(format!("{name}: {note}"))
                    }) {
                        Ok(done) => text.push(done),
                        Err(why) => {
                            ok = false;
                            text.push(format!("{name}: {why}"));
                        }
                    }
                }
                Finished {
                    text: text.join("\n"),
                    ok,
                    forgotten: false,
                }
            }
            Self::Credentials(entry, rows) => {
                let done = credential_list(rows).and_then(|list| {
                    let request = ChangeRequest {
                        entry: entry.clone(),
                        change: Change::Credentials(list),
                        chart: None,
                    };
                    change(programs, &request, line)
                });
                match done {
                    Ok(text) => Finished {
                        text,
                        ok: true,
                        forgotten: false,
                    },
                    Err(why) => Finished::failed(why),
                }
            }
        }
    }
}

/// Refuse a change a person confirmed when one of `entries`, which the
/// question was about, is not on the list beside `remotes` as it was then:
/// it would reach a deck nobody asked about.
pub fn still_listed(remotes: &Path, entries: &[ClusterDeckEntry]) -> Result<(), String> {
    if crate::cluster_link::registry::holds(remotes, entries)? {
        Ok(())
    } else {
        Err(ENTRY_CHANGED.to_string())
    }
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
    change_within(programs, request, super::install::START_TIMEOUT, note)
}

/// [`change`], which gives up on each wait after `timeout`.
fn change_within(
    programs: &Programs,
    request: &ChangeRequest,
    timeout: std::time::Duration,
    note: &mut dyn FnMut(String),
) -> Result<String, String> {
    helm_driver_refused()?;
    let entry = &request.entry;
    let name = shown_field(&entry.name);
    let unchanged = |why: &str, next: &str| {
        let why = why.trim_end_matches('.');
        Err(format!("{name} was not changed: {why}. {next}."))
    };
    let release = match installed_by(programs, entry) {
        Ok(InstalledBy::Helm { release }) => release,
        Ok(InstalledBy::Missing) => {
            return unchanged(
                "it is no longer in the cluster",
                "Install it again, or use Remove deck to take it off this computer's list",
            );
        }
        Ok(InstalledBy::OtherRelease(doubt)) => return unchanged(&doubt.why, &doubt.next),
        Ok(InstalledBy::Render) => {
            return unchanged(
                "it was installed by a plain render and has no Helm release",
                "Render the chart again with the change and apply it the way it was applied before",
            );
        }
        Ok(tool) => {
            let tool = tool.label();
            return unchanged(
                &format!("it was installed by {tool} and has no Helm release"),
                &format!("Make the change in the repository {tool} applies it from"),
            );
        }
        Err(why) => {
            return unchanged(
                &why,
                &format!(
                    "Check that kubectl reaches the cluster and that you may read StatefulSets and Secrets in namespace {}, then try again",
                    shown_field(&entry.namespace)
                ),
            );
        }
    };
    let target = target_of(entry);
    let deck = deck_version(programs, entry)?.unwrap_or_default();
    let (version, values) = match &request.change {
        Change::Upgrade => match upgrade_plan(&deck, &client_version()) {
            UpgradePlan::Upgrade { to, .. } => (to, Vec::new()),
            UpgradePlan::Current(_) if request.chart.is_some() => (deck.clone(), Vec::new()),
            // The label says which version was asked for. An upgrade that
            // did not finish leaves it too, so the pod is looked at.
            plan @ UpgradePlan::Current(_) => {
                wait_running(programs, &target, &entry.id, timeout, note)?;
                return Ok(plan.describe(&entry.name));
            }
            plan => return Err(plan.describe(&entry.name)),
        },
        Change::Credentials(list) => (deck.clone(), credential_values(list)),
    };
    let args = upgrade_args(
        &target,
        &release,
        request.chart.as_deref(),
        &version,
        &values,
    );
    note(format!(
        "helm upgrade {}",
        crate::cluster_deck_cli::outside_name(&release)
    ));
    super::install::run_helm_with(&programs.helm, &args).map_err(|said| {
        field_conflict(&said, &target, &entry.id)
            .map(|plain| format!("{plain}\nHelm said: {said}"))
            .unwrap_or(said)
    })?;
    note("helm upgraded the release; waiting for the new pod to replace the old one".into());
    wait_running(programs, &target, &entry.id, timeout, note)?;
    Ok(match &request.change {
        Change::Upgrade => format!(
            "{} now runs {}.",
            shown_field(&entry.name),
            crate::cluster_deck_cli::outside_name(&version)
        ),
        Change::Credentials(list) => format!(
            "{name} now gives new agents {count}. Running agents keep the credentials they started with until they are restarted. If a Secret is in a namespace the deck did not use before, a Substrate owner runs the step again:\n{owner}",
            name = shown_field(&entry.name),
            count = match list.rows().len() {
                0 => "no credentials".to_string(),
                1 => "1 credential".to_string(),
                n => format!("{n} credentials"),
            },
            owner = noted(&target, target.owner_command()),
        ),
    })
}

/// What a person is told when Helm refused the change because a field of
/// the deck's workload was last set by another tool, such as `kubectl
/// label`: which field, which tool, and what to do. `None` when `said`, what
/// Helm said, is another failure. Every value from it goes through
/// [`crate::cluster_deck_cli::outside_name`], and a command is printed only
/// for a label or annotation whose key has a name's form.
fn field_conflict(said: &str, target: &Target, id: &str) -> Option<String> {
    use crate::cluster_deck_cli::outside_name;
    let after = said.split_once("conflict with \"")?.1;
    let (manager, rest) = after.split_once('"')?;
    let field = rest
        .split_once(": ")?
        .1
        .split(|c: char| c.is_whitespace() || c == ',' || c == ']')
        .next()?
        .trim_start_matches('.');
    let (shown_manager, shown_field) = (outside_name(manager), outside_name(field));
    let mut text = format!(
        "Helm did not change the deck: {shown_field} of its StatefulSet was last set by {shown_manager}, a change made outside Helm, and Helm does not take a field over from another tool. Undo that change so that only Helm sets the field, then try again."
    );
    let remove = |verb: &str, key: &str| {
        (outside_name(key) == key).then(|| {
            format!(
                " For it, run: kubectl {} {verb} statefulset {} --namespace {} {key}-",
                target.cluster_flags(),
                workload_name(id),
                shell_quote(&target.shown().namespace),
            )
        })
    };
    let command = if let Some(key) = field.strip_prefix("metadata.labels.") {
        remove("label", key)
    } else if let Some(key) = field.strip_prefix("metadata.annotations.") {
        remove("annotate", key)
    } else {
        None
    };
    if let Some(command) = command {
        text.push_str(&noted(target, command));
    }
    Some(text)
}

/// Wait until deck `id` runs its newest revision, as the chart made it. The
/// old pod stays ready until it is replaced, so the deck is checked only
/// once the StatefulSet runs the new one (review of M9e, E4).
fn wait_running(
    programs: &Programs,
    target: &Target,
    id: &str,
    timeout: std::time::Duration,
    note: &mut dyn FnMut(String),
) -> Result<(), String> {
    wait_rolled_out(programs, target, id, timeout, ROLLOUT_POLL, note)?;
    let kubectl = programs.kubectl(target);
    super::install::wait_started(
        &|| {
            Ok(crate::cluster_deck_cli::verify::run_registered(
                &kubectl, target, id,
            ))
        },
        timeout,
        note,
    )
}

/// How often [`wait_rolled_out`] reads the StatefulSet.
const ROLLOUT_POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// Wait until deck `id`'s StatefulSet runs its newest revision on every
/// replica, within `timeout`: each new reason it does not yet goes to
/// `note`.
fn wait_rolled_out(
    programs: &Programs,
    target: &Target,
    id: &str,
    timeout: std::time::Duration,
    poll: std::time::Duration,
    note: &mut dyn FnMut(String),
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut last = String::new();
    loop {
        let waiting = match workload(programs, target, id) {
            Ok(statefulset) if statefulset.is_null() => {
                Some("the deck's StatefulSet is not in the cluster".to_string())
            }
            Ok(statefulset) => rollout_waiting(&statefulset),
            Err(why) => Some(why),
        };
        let Some(waiting) = waiting else {
            return Ok(());
        };
        if waiting != last {
            note(waiting.clone());
            last.clone_from(&waiting);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "the deck's new pod did not replace the old one within {} seconds: {waiting}",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(poll.min(deadline.saturating_duration_since(std::time::Instant::now())));
    }
}

/// Why `statefulset` does not yet run its newest revision on every replica;
/// `None` once it does and every replica is ready.
fn rollout_waiting(statefulset: &serde_json::Value) -> Option<String> {
    let number = |v: &serde_json::Value| v.as_i64().unwrap_or(0);
    let status = &statefulset["status"];
    if number(&status["observedGeneration"]) < number(&statefulset["metadata"]["generation"]) {
        return Some("Kubernetes has not yet taken in the change".into());
    }
    let replicas = statefulset["spec"]["replicas"].as_i64().unwrap_or(1);
    let update = status["updateRevision"].as_str().unwrap_or_default();
    let current = status["currentRevision"].as_str().unwrap_or_default();
    if number(&status["updatedReplicas"]) < replicas || update != current {
        return Some("the old pod is being replaced by the new one".into());
    }
    if number(&status["readyReplicas"]) < replicas {
        return Some("the new pod is not ready yet".into());
    }
    None
}

/// The `--set-json` value that replaces the credentials list: names of
/// Secrets, never a value.
fn credential_values(list: &CredentialList) -> Vec<String> {
    let rows: Vec<std::collections::BTreeMap<_, _>> = list
        .rows()
        .iter()
        .map(|row| row.fields().into_iter().collect())
        .collect();
    vec![
        "--set-json".into(),
        format!("credentials={}", serde_json::json!(rows)),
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
    args.extend(helm_flags(target));
    args.push("--reset-then-reuse-values".into());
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

    /// `HELM_DRIVER` is refused unless Helm keeps its releases in Secrets.
    #[test]
    fn only_a_helm_that_keeps_releases_in_secrets_is_used() {
        for ok in [None, Some(""), Some("secret"), Some("secrets")] {
            assert_eq!(helm_driver_checked(ok.map(std::ffi::OsStr::new)), Ok(()));
        }
        for other in ["configmap", "configmaps", "sql", "memory", "Secret", " "] {
            let why = helm_driver_checked(Some(std::ffi::OsStr::new(other))).unwrap_err();
            assert!(why.contains("Unset HELM_DRIVER"), "{why}");
        }
    }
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

    /// Helm's refusal of a field another tool set is said in plain words,
    /// naming the field and the tool, with the command that undoes a label;
    /// another failure is left as Helm said it, and a token is not shown.
    #[test]
    fn a_field_set_outside_helm_is_explained() {
        let said = "[UNTRUSTED-SUBSTRATE-TEXT: Error: UPGRADE FAILED: conflict occurred while applying object team-a/dot-agent-deck-k7m2q4xa apps/v1, Kind=StatefulSet: Apply failed with 1 conflict: conflict with \"kubectl-label\" using apps/v1: .metadata.labels.app.kubernetes.io/version :END-UNTRUSTED-SUBSTRATE-TEXT]";
        let plain = field_conflict(said, &target(), "k7m2q4xa").unwrap();
        assert!(
            plain.contains("metadata.labels.app.kubernetes.io/version of its StatefulSet was last set by kubectl-label"),
            "{plain}"
        );
        assert!(
            plain.contains("label statefulset dot-agent-deck-k7m2q4xa --namespace team-a app.kubernetes.io/version-"),
            "{plain}"
        );
        assert!(
            field_conflict("Error: UPGRADE FAILED: timed out", &target(), "k7m2q4xa").is_none()
        );
        let token = format!("ghp_{}", "Fk7x2m9q4w".repeat(4).get(..36).unwrap());
        let sneaky = format!("conflict with \"{token}\" using apps/v1: .metadata.labels.{token}");
        let plain = field_conflict(&sneaky, &target(), "k7m2q4xa").unwrap();
        assert!(!plain.contains("ghp_"), "{plain}");
        assert!(
            !plain.contains("kubectl --"),
            "no command for a key that is not a name: {plain}"
        );
    }

    /// The commands a person runs when the deck cannot be removed from here
    /// hide what the deck list hides, and say to put in the saved value;
    /// what `helm` is run with keeps it.
    #[test]
    fn the_commands_to_run_by_hand_hide_what_the_deck_list_hides() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let entry = ClusterDeckEntry {
            name: format!("demo.{TOKEN}"),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: format!("prod:{TOKEN}"),
            namespace: "team-a".into(),
        };
        let target = target_of(&entry);
        let release = "team-deck".to_string();
        let text = by_hand(&entry, &target, &InstalledBy::Helm { release });
        assert!(!text.contains("glpat-"), "{text}");
        assert!(
            text.contains("helm uninstall team-deck --kube-context '(hidden: it looks like a credential)' --namespace team-a"),
            "{text}"
        );
        assert!(
            text.contains("put in the value you saved for this deck"),
            "{text}"
        );
        assert!(
            uninstall_args(&target, "team-deck").contains(&entry.context),
            "what runs keeps the context"
        );
        let unnamed = InstalledBy::Helm {
            release: TOKEN.into(),
        };
        let text = by_hand(&entry, &target, &unnamed);
        assert!(!text.contains("glpat-"), "{text}");
        assert!(
            text.contains("`helm list --kube-context '(hidden: it looks like a credential)' --namespace team-a`"),
            "{text}"
        );
        let other = InstalledBy::OtherRelease(Doubt {
            why: "w".into(),
            next: "n".into(),
            another: true,
        });
        let text = by_hand(&entry, &target, &other);
        assert!(
            !text.contains("glpat-")
                && text.contains("put in the value you saved for this deck")
                && text.contains("--selector deck.devopstoolkit.ai/id=k7m2q4xa"),
            "{text}"
        );
        let conflict = "conflict with \"kubectl-label\" using apps/v1: .metadata.labels.app";
        let text = field_conflict(conflict, &target, "k7m2q4xa").unwrap();
        assert!(
            !text.contains("glpat-") && text.contains("put in the value"),
            "{text}"
        );
    }

    /// A StatefulSet is rolled out only once Kubernetes took in the change,
    /// every replica runs the newest revision and is ready: an old pod that
    /// is still ready does not count.
    #[test]
    fn a_rollout_waits_for_the_new_revision() {
        let set = |generation: i64, status: serde_json::Value| json!({"metadata": {"generation": generation}, "spec": {"replicas": 1}, "status": status});
        let old_still_ready = set(
            2,
            json!({"observedGeneration": 2, "currentRevision": "r1", "updateRevision": "r2", "updatedReplicas": 0, "readyReplicas": 1}),
        );
        assert!(
            rollout_waiting(&old_still_ready)
                .unwrap()
                .contains("being replaced")
        );
        let unseen = set(
            3,
            json!({"observedGeneration": 2, "currentRevision": "r2", "updateRevision": "r2", "updatedReplicas": 1, "readyReplicas": 1}),
        );
        assert!(
            rollout_waiting(&unseen)
                .unwrap()
                .contains("not yet taken in")
        );
        let starting = set(
            2,
            json!({"observedGeneration": 2, "currentRevision": "r2", "updateRevision": "r2", "updatedReplicas": 1, "readyReplicas": 0}),
        );
        assert!(
            rollout_waiting(&starting)
                .unwrap()
                .contains("not ready yet")
        );
        let done = set(
            2,
            json!({"observedGeneration": 2, "currentRevision": "r2", "updateRevision": "r2", "updatedReplicas": 1, "readyReplicas": 1}),
        );
        assert_eq!(rollout_waiting(&done), None);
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
            (
                "custom:me.openai.azure.com",
                "team-a/azure/key,header=api-key,prefix=,env=AZURE_OPENAI_API_KEY",
            ),
        ]);
        let values = credential_values(&list);
        assert_eq!(values[0], "--set-json");
        assert_eq!(
            values[1],
            r#"credentials=[{"for":"anthropic","secret":"dad-secrets/anthropic/api-key"},{"for":"git:github.com","secret":"team-a/github"},{"env":"AZURE_OPENAI_API_KEY","for":"custom:me.openai.azure.com","header":"api-key","prefix":"","secret":"team-a/azure/key"}]"#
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
    use serde_json::json;
    use spec::spec;
    use std::os::unix::fs::PermissionsExt;

    const KUBECTL: &str = r#"#!/bin/bash
dir="$(dirname "$0")"
printf 'kubectl %s\n' "$*" >> "$dir/calls"
case " $* " in
  *" get statefulset "*)
    if [ -e "$dir/get.err" ]; then cat "$dir/get.err" >&2; exit 1; fi
    cat "$dir/set" 2>/dev/null; exit 0 ;;
  *" get statefulsets "*) printf 'team-a\tteam-deck\tk7m2q4xa\t1\n'; exit 0 ;;
  *" get pod "*) cat "$dir/pod" 2>/dev/null; exit 0 ;;
  *" get services "*) exit 0 ;;
  *" get configmap "*) echo '# no credentials'; exit 0 ;;
  *" get secrets dot-agent-deck-"*)
    for word in "$@"; do case "$word" in dot-agent-deck-*) echo "$word there" ;; esac; done
    exit 0 ;;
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
  get)
    if [ -e "$dir/$2.err" ]; then cat "$dir/$2.err" >&2; exit 1; fi
    cat "$dir/$2"; exit 0 ;;
  uninstall) rm -f "$dir/set"; exit 0 ;;
  upgrade) exit 0 ;;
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
            std::fs::write(
                root.join("metadata"),
                r#"{"name":"team-deck","chart":"dot-agent-deck"}"#,
            )
            .unwrap();
            std::fs::write(root.join("manifest"), manifest("k7m2q4xa")).unwrap();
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

        /// The deck runs `version` as the chart made it: rolled out when
        /// `replaced`, and otherwise with its old pod still the ready one.
        fn runs(&self, version: &str, replaced: bool) {
            use crate::cluster_deck_cli::verify::chart_spec;
            let id = "k7m2q4xa";
            let path = self.root.join("set");
            let mut set: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            set["metadata"]["labels"][VERSION_LABEL] = version.into();
            set["metadata"]["generation"] = json!(2);
            set["spec"] = json!({
                "replicas": 1,
                "template": {"metadata": {"labels": {}}, "spec": chart_spec(id, None)},
                "volumeClaimTemplates": [{"metadata": {"name": "state"}}],
            });
            let current = if replaced { "r2" } else { "r1" };
            set["status"] = json!({
                "observedGeneration": 2,
                "currentRevision": current,
                "updateRevision": "r2",
                "updatedReplicas": i32::from(replaced),
                "readyReplicas": 1,
            });
            std::fs::write(&path, set.to_string()).unwrap();
            let claim = format!("state-{}-0", workload_name(id));
            let pod = json!({
                "metadata": {"labels": {}},
                "spec": chart_spec(id, Some(&claim)),
                "status": {"containerStatuses": [{"name": "deck", "ready": true}]},
            });
            std::fs::write(self.root.join("pod"), pod.to_string()).unwrap();
        }

        /// `action`, asked by a person; the deck, asked to remove itself,
        /// deletes everything after `meanwhile` ran.
        fn run(&self, action: &Action, mut meanwhile: impl FnMut()) -> (Vec<String>, Finished) {
            let mut lines = Vec::new();
            let finished = action.run(
                || false,
                &self.programs,
                &self.remotes,
                &mut |_| {
                    meanwhile();
                    Ok(emptied())
                },
                &mut |line| lines.push(line),
            );
            (lines, finished)
        }

        fn list(&self) -> Vec<ClusterDeckEntry> {
            crate::cluster_link::registry::ClusterDecksFile::load(&registry_path(&self.remotes))
                .unwrap()
                .decks
        }

        /// The list holds `entries` and nothing else.
        fn now_lists(&self, entries: &[ClusterDeckEntry]) {
            crate::cluster_link::registry::ClusterDecksFile {
                decks: entries.to_vec(),
            }
            .save(&registry_path(&self.remotes))
            .unwrap();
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
            answer: Result<DeckRemoval, AskFailed>,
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

    /// What `helm get manifest` prints for deck `id`'s release, in part.
    fn manifest(id: &str) -> String {
        ["ConfigMap", "ServiceAccount", "StatefulSet"]
            .map(|kind| {
                let suffix = if kind == "ConfigMap" { "-install" } else { "" };
                format!("---\n# Source: dot-agent-deck/templates/x.yaml\nkind: {kind}\nmetadata:\n  name: dot-agent-deck-{id}{suffix}\n  labels:\n    deck.devopstoolkit.ai/id: \"{id}\"\n")
            })
            .concat()
    }

    fn emptied() -> DeckRemoval {
        DeckRemoval {
            atespace: "dot-agent-deck-k7m2q4xa".into(),
            deleted: 3,
            left: Vec::new(),
            kept: Vec::new(),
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
        let Ok(RemoveOutcome::Incomplete { removal, target }) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(removal, one_left());
        assert_eq!(target, target_of(&entry()));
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

    /// Scenario: The deck deleted its own agents and kept another deck's sandbox. Its Helm release is uninstalled and it is forgotten all the same, and the result names that sandbox, says why it stayed, and says which of the Substrate owner's steps to leave out, before those steps. A deck installed from a repository says it too.
    #[spec("cluster/setup/097")]
    #[test]
    fn setup_097_a_removal_that_kept_another_decks_sandbox_finishes_and_says_so() {
        let kept = || DeckRemoval {
            kept: vec![Left {
                what: "the sandbox dxyz-p1-c".into(),
                why: "another deck may use it".into(),
                command: Some(
                    "kubectl ate delete actor dxyz-p1-c -a dot-agent-deck-k7m2q4xa".into(),
                ),
            }],
            ..emptied()
        };
        let cluster = Cluster::with("helm");
        let (outcome, _) = cluster.remove(Ok(kept()));
        let outcome = outcome.unwrap();
        assert!(outcome.forgotten() && !cluster.listed(), "{outcome:?}");
        assert!(uninstalled(&cluster.calls()));
        let said = outcome.render();
        let at = |part: &str| {
            said.find(part)
                .unwrap_or_else(|| panic!("{part:?} in {said}"))
        };
        assert!(
            at("the sandbox dxyz-p1-c: another deck may use it") < at("leave out steps 2 and 4")
        );
        assert!(at("leave out steps 2 and 4") < at("# 1. What is left"));
        assert!(at("# 2. The atespace") < at("# 4. Remove the entry for atespace"));

        let cluster = Cluster::with("argo");
        let (outcome, _) = cluster.remove(Ok(kept()));
        let said = outcome.unwrap().render();
        assert!(said.contains("the sandbox dxyz-p1-c"), "{said}");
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
        assert!(owner.contains("leave out steps 2 and 4"), "{owner}");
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

    /// A change waits while the old pod is still the one running, and gives
    /// up with the reason once the time is up; it does not report success.
    #[test]
    fn a_change_waits_until_the_new_pod_replaced_the_old_one() {
        let cluster = Cluster::with("helm");
        let mut set: serde_json::Value =
            serde_json::from_slice(&std::fs::read(cluster.root.join("set")).unwrap()).unwrap();
        set["metadata"]["generation"] = json!(2);
        set["status"] = json!({"observedGeneration": 2, "currentRevision": "r1", "updateRevision": "r2", "updatedReplicas": 0, "readyReplicas": 1});
        std::fs::write(cluster.root.join("set"), set.to_string()).unwrap();
        let mut notes = Vec::new();
        let waited = wait_rolled_out(
            &cluster.programs,
            &target_of(&entry()),
            "k7m2q4xa",
            std::time::Duration::from_millis(300),
            std::time::Duration::from_millis(50),
            &mut |n| notes.push(n),
        );
        let why = waited.unwrap_err();
        assert!(
            why.contains("did not replace the old one") && why.contains("being replaced"),
            "{why}"
        );
        assert_eq!(notes.len(), 1, "one note per new reason: {notes:?}");

        set["status"] = json!({"observedGeneration": 2, "currentRevision": "r2", "updateRevision": "r2", "updatedReplicas": 1, "readyReplicas": 1});
        std::fs::write(cluster.root.join("set"), set.to_string()).unwrap();
        assert!(
            wait_rolled_out(
                &cluster.programs,
                &target_of(&entry()),
                "k7m2q4xa",
                std::time::Duration::from_millis(300),
                std::time::Duration::from_millis(50),
                &mut |_| {},
            )
            .is_ok()
        );
    }

    /// A wait whose time is up by the first answer, as on a slow computer,
    /// still notes what it waited for.
    #[test]
    fn a_wait_with_no_time_left_still_notes_the_reason() {
        let cluster = Cluster::with("helm");
        cluster.runs(&client_version(), false);
        let mut notes = Vec::new();
        wait_rolled_out(
            &cluster.programs,
            &target_of(&entry()),
            "k7m2q4xa",
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
            &mut |note| notes.push(note),
        )
        .unwrap_err();
        assert_eq!(notes, ["the old pod is being replaced by the new one"]);
    }

    /// An upgrade that did not finish leaves the new version's label on the
    /// deck. Upgrading again says it already runs that version only once the
    /// new pod does, and until then says what the first upgrade said.
    #[test]
    fn already_upgraded_is_said_only_once_the_new_pod_runs() {
        let cluster = Cluster::with("helm");
        cluster.runs(&client_version(), false);
        let request = ChangeRequest {
            entry: entry(),
            change: Change::Upgrade,
            chart: None,
        };
        let mut notes = Vec::new();
        let why = change_within(
            &cluster.programs,
            &request,
            std::time::Duration::from_millis(50),
            &mut |note| notes.push(note),
        )
        .unwrap_err();
        assert!(
            why.contains("the deck's new pod did not replace the old one")
                && !why.contains("already"),
            "{why}"
        );
        assert_eq!(notes, ["the old pod is being replaced by the new one"]);

        cluster.runs(&client_version(), true);
        let (_, again) = cluster.run(&Action::Upgrade(vec![entry()]), || ());
        assert!(again.ok, "{again:?}");
        assert!(again.text.contains("already runs"), "{again:?}");
        assert!(
            !cluster
                .calls()
                .iter()
                .any(|c| c.starts_with("helm upgrade")),
            "nothing is upgraded twice"
        );
    }

    /// A deck saved with a context that holds what looks like a credential
    /// inside a longer value is upgraded, and its credentials are changed:
    /// the check of the deck afterwards accepts the saved context, which is
    /// never shown.
    #[test]
    fn a_saved_context_the_list_hides_is_checked_after_a_change() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let cluster = Cluster::with("helm");
        let saved = ClusterDeckEntry {
            context: format!("prod:{TOKEN}"),
            ..entry()
        };
        saved.validate().expect("the list keeps such a context");
        assert!(
            target_of(&saved).validated().is_err(),
            "a typed one is refused"
        );
        cluster.now_lists(std::slice::from_ref(&saved));
        cluster.runs("0.1.0", true);
        for (action, said) in [
            (Action::Upgrade(vec![saved.clone()]), "team-deck now runs"),
            (
                Action::Credentials(saved.clone(), Vec::new()),
                "team-deck now gives new agents no credentials",
            ),
        ] {
            let (lines, finished) = cluster.run(&action, || ());
            assert!(finished.ok, "{lines:?} {finished:?}");
            assert!(finished.text.contains(said), "{finished:?}");
            let shown = format!("{lines:?} {finished:?}");
            assert!(!shown.contains("glpat-"), "{shown}");
        }
        let context = format!("--context={}", saved.context);
        assert!(
            cluster.calls().iter().any(|c| c.contains(" get pod ")
                && (c.contains(&context) || c.contains(&format!("--context {}", saved.context)))),
            "the check runs with the saved context: {:#?}",
            cluster.calls()
        );
    }

    /// Between the question and the confirmation the entry is replaced by
    /// one of the same id in another cluster, or by another deck of its
    /// name: nothing runs, whatever was asked.
    #[test]
    fn a_change_is_refused_once_the_entry_it_was_about_changed() {
        let cluster = Cluster::with("helm");
        cluster.runs("0.1.0", true);
        let moved = ClusterDeckEntry {
            context: "another-cluster".into(),
            ..entry()
        };
        let named_the_same = ClusterDeckEntry {
            id: "bcdefghi".into(),
            ..entry()
        };
        for now in [vec![moved], vec![named_the_same], Vec::new()] {
            cluster.now_lists(&now);
            for action in [
                Action::Remove(entry()),
                Action::Upgrade(vec![entry()]),
                Action::Credentials(entry(), Vec::new()),
            ] {
                let (lines, finished) = cluster.run(&action, || panic!("the deck is not asked"));
                assert_eq!(finished, Finished::failed(ENTRY_CHANGED.into()));
                assert!(lines.is_empty(), "{lines:?}");
            }
            assert!(cluster.calls().is_empty(), "{:#?}", cluster.calls());
            assert_eq!(cluster.list(), now);
        }
    }

    /// The list cannot be read once a change is confirmed, and its folder is
    /// named like a token: each change says so without the name, and runs
    /// nothing.
    #[test]
    fn a_list_that_cannot_be_read_is_named_without_a_token_in_its_path() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let mut cluster = Cluster::with("helm");
        let folder = cluster.root.join(TOKEN);
        std::fs::create_dir(&folder).unwrap();
        cluster.remotes = folder.join("remotes.toml");
        std::fs::write(registry_path(&cluster.remotes), "deck = 1").unwrap();
        for action in [
            Action::Remove(entry()),
            Action::Upgrade(vec![entry()]),
            Action::Credentials(entry(), Vec::new()),
        ] {
            let (lines, finished) = cluster.run(&action, || panic!("the deck is not asked"));
            assert!(!finished.ok && lines.is_empty(), "{finished:?} {lines:?}");
            assert!(!finished.text.contains("glpat"), "{finished:?}");
            assert!(
                finished
                    .text
                    .contains("/(hidden: it looks like a credential)/"),
                "{finished:?}"
            );
        }
        assert!(cluster.calls().is_empty(), "{:#?}", cluster.calls());
    }

    /// While a removal runs, the deck's entry is replaced by another deck of
    /// its name, or by one of its id in another cluster: the entry now there
    /// is not the removed deck's, and stays. The removed deck's own entry
    /// goes even when it was given another name.
    #[test]
    fn a_removal_forgets_only_the_entry_it_removed() {
        let other = ClusterDeckEntry {
            id: "bcdefghi".into(),
            context: "another-cluster".into(),
            ..entry()
        };
        let moved = ClusterDeckEntry {
            context: "another-cluster".into(),
            ..entry()
        };
        let renamed = ClusterDeckEntry {
            name: "new-name".into(),
            ..entry()
        };
        for (now, kept, said) in [
            (
                other.clone(),
                vec![other],
                "deleted its keys and this entry",
            ),
            (
                moved.clone(),
                vec![moved],
                "was changed meanwhile and is kept",
            ),
            (renamed, Vec::new(), "deleted its keys and this entry"),
        ] {
            let cluster = Cluster::with("helm");
            let (lines, finished) = cluster.run(&Action::Remove(entry()), || {
                cluster.now_lists(std::slice::from_ref(&now))
            });
            assert!(finished.ok && finished.forgotten, "{finished:?}");
            assert!(lines[3].contains(said), "{lines:?}");
            assert_eq!(cluster.list(), kept);
        }
    }

    /// `kubectl` fails and repeats a saved context that holds a token split
    /// by a direction character. The deck list hides that context, and so
    /// does the result: neither piece of it shows.
    #[test]
    fn a_failure_never_shows_what_the_deck_list_hides() {
        let cluster = Cluster::with("helm");
        let saved = ClusterDeckEntry {
            context: "prod:glpat-aaaaaaaaaa\u{202e}bbbbbbbbbb".into(),
            ..entry()
        };
        assert_eq!(
            shown_field(&saved.context),
            crate::deck_list::HIDDEN_CREDENTIAL
        );
        cluster.now_lists(std::slice::from_ref(&saved));
        std::fs::write(
            cluster.root.join("get.err"),
            format!("error: context \"{}\" does not exist", saved.context),
        )
        .unwrap();
        for action in [
            Action::Remove(saved.clone()),
            Action::Upgrade(vec![saved.clone()]),
        ] {
            let (lines, finished) = cluster.run(&action, || panic!("the deck is not asked"));
            let shown = format!("{lines:?} {}", finished.text);
            assert!(!finished.ok, "{shown}");
            assert!(
                !shown.contains("aaaaaaaaaa") && !shown.contains("bbbbbbbbbb"),
                "{shown}"
            );
            assert!(
                shown.contains(crate::deck_list::HIDDEN_CREDENTIAL),
                "{shown}"
            );
        }
    }

    /// The deck's workload names a release that is another chart's, another
    /// deck's, holds more than this deck, or that Helm cannot answer for:
    /// Remove and Upgrade refuse, the deck is not asked to delete its agents,
    /// the release is neither uninstalled nor upgraded, and the commands to
    /// run by hand delete by the deck's id and never name the release.
    #[test]
    fn a_release_that_is_not_this_decks_is_never_touched() {
        let other_app = "---\nkind: Service\nmetadata:\n  name: shop\n";
        let nothing = String::new();
        for (file, content, said) in [
            (
                "metadata",
                r#"{"chart":"shop"}"#.to_string(),
                "is of the chart shop, not dot-agent-deck",
            ),
            (
                "metadata",
                "not JSON".to_string(),
                "helm named no chart for it",
            ),
            (
                "manifest",
                manifest("bcdefghi"),
                "does not hold this deck (id k7m2q4xa) alone",
            ),
            (
                "manifest",
                manifest("k7m2q4xa") + other_app,
                "does not hold this deck",
            ),
            ("manifest", nothing, "does not hold this deck"),
        ] {
            let cluster = Cluster::with("helm");
            cluster.runs("0.1.0", true);
            std::fs::write(cluster.root.join(file), content).unwrap();
            let (outcome, asked) = cluster.remove(Ok(emptied()));
            assert!(!asked, "{said}");
            let Ok(outcome @ RemoveOutcome::NotItsRelease { .. }) = outcome else {
                panic!("{outcome:?}")
            };
            let message = outcome.render();
            assert!(
                message.starts_with("Nothing was removed: ") && message.contains(said),
                "{message}"
            );
            assert!(!message.contains("helm uninstall"), "{message}");
            assert!(
                message.contains("kubectl --context kind-dot --namespace team-a delete statefulsets,serviceaccounts,configmaps,secrets --selector deck.devopstoolkit.ai/id=k7m2q4xa"),
                "{message}"
            );
            assert_by_hand(&message);
            for action in [
                Action::Upgrade(vec![entry()]),
                Action::Credentials(entry(), Vec::new()),
            ] {
                let (_, finished) = cluster.run(&action, || panic!("the deck is not asked"));
                assert!(!finished.ok && finished.text.contains(said), "{finished:?}");
                assert!(
                    finished.text.contains("team-deck was not changed: ")
                        && !finished.text.contains("helm uninstall")
                        && !finished.text.contains("helm upgrade"),
                    "{finished:?}"
                );
            }
            let calls = cluster.calls();
            assert!(
                !uninstalled(&calls)
                    && !keys_deleted(&calls)
                    && !calls.iter().any(|c| c.starts_with("helm upgrade")),
                "{calls:#?}"
            );
            assert!(cluster.listed());
        }
    }

    /// An upgrade or a credentials change that is refused says what to do
    /// about that reason, and offers no Helm command.
    #[test]
    fn a_refused_change_says_what_to_do_next() {
        type Plant = fn(&Cluster);
        /// Its name, how the deck was installed, what is planted, and what
        /// the refusal says: why, and what to do.
        type Case = (
            &'static str,
            &'static str,
            Plant,
            &'static str,
            &'static str,
        );
        let cases: [Case; 6] = [
            (
                "helm is missing",
                "helm",
                |c| std::fs::remove_file(c.root.join("helm")).unwrap(),
                "helm was not found",
                "Install helm 3.14 or later on this computer, then try again.",
            ),
            (
                "Helm's record may not be read",
                "helm",
                |c| {
                    std::fs::write(c.root.join("metadata.err"), "Error: secrets is forbidden: User \"dev\" cannot list resource \"secrets\"\n").unwrap()
                },
                "secrets is forbidden",
                "Ask the cluster's administrator for permission to read Secrets in namespace team-a",
            ),
            (
                "helm get fails",
                "helm",
                |c| {
                    std::fs::write(
                        c.root.join("manifest.err"),
                        "Error: Kubernetes cluster unreachable\n",
                    )
                    .unwrap()
                },
                "Error: Kubernetes cluster unreachable",
                "Check that helm 3.14 or later reaches the cluster from this computer, then try again.",
            ),
            (
                "another app's release",
                "helm",
                |c| std::fs::write(c.root.join("metadata"), r#"{"chart":"shop"}"#).unwrap(),
                "it is another app's",
                "Find out how this deck was installed and make the change that way",
            ),
            (
                "Argo CD",
                "argo",
                |_| (),
                "it was installed by Argo CD and has no Helm release",
                "Make the change in the repository Argo CD applies it from.",
            ),
            (
                "gone",
                "helm",
                |c| std::fs::remove_file(c.root.join("set")).unwrap(),
                "it is no longer in the cluster",
                "Install it again",
            ),
        ];
        for (name, how, plant, why, next) in cases {
            let cluster = Cluster::with(how);
            cluster.runs("0.1.0", true);
            plant(&cluster);
            for action in [
                Action::Upgrade(vec![entry()]),
                Action::Credentials(entry(), Vec::new()),
            ] {
                let (_, finished) = cluster.run(&action, || panic!("the deck is not asked"));
                let text = &finished.text;
                assert!(
                    !finished.ok && text.contains(why) && text.contains(next),
                    "{name}: {text}"
                );
                assert!(
                    !text.contains("Prepare and show") && !text.contains("helm upgrade"),
                    "{name}: {text}"
                );
            }
            let calls = cluster.calls();
            assert!(
                !calls.iter().any(|c| c.starts_with("helm upgrade")),
                "{name}: {calls:#?}"
            );
        }
    }

    /// What Helm has under a new deck's name decides whether it can be
    /// installed: nothing, or this deck's own failed install, and never a
    /// release that is not shown to be this deck's. One that something may
    /// still be changing is left to the person, who is told when clearing it
    /// deletes the deck's volume.
    #[test]
    fn a_name_helm_holds_for_another_release_is_refused() {
        let ours = |status: &str| format!(r#"{{"chart":"dot-agent-deck","status":"{status}"}}"#);
        let look = |cluster: &Cluster, id: Option<&str>| {
            let target = target_of(&entry());
            name_in_helm(&cluster.programs, &target, id)
        };
        let prepared = Some("k7m2q4xa");
        let cluster = Cluster::with("helm");
        std::fs::remove_file(cluster.root.join("releases")).unwrap();
        assert_eq!(look(&cluster, None), Ok(NameInHelm::Free));
        assert_eq!(look(&cluster, prepared), Ok(NameInHelm::Free));

        let cluster = Cluster::with("helm");
        for (status, running, found) in [
            ("deployed", true, NameInHelm::Installed),
            ("failed", false, NameInHelm::Failed),
            ("failed", true, NameInHelm::Installed),
        ] {
            std::fs::write(cluster.root.join("metadata"), ours(status)).unwrap();
            if running {
                std::fs::write(cluster.root.join("set"), "{}").unwrap();
                cluster.runs("0.1.0", true);
            } else {
                let _ = std::fs::remove_file(cluster.root.join("set"));
            }
            assert_eq!(look(&cluster, prepared), Ok(found), "{status} {running}");
        }

        for status in UNFINISHED {
            for made in [false, true] {
                std::fs::write(cluster.root.join("metadata"), ours(status)).unwrap();
                let _ = std::fs::remove_file(cluster.root.join("set"));
                if made {
                    std::fs::write(cluster.root.join("set"), "{}").unwrap();
                    cluster.runs("0.1.0", false);
                }
                let Ok(NameInHelm::Unfinished(why)) = look(&cluster, prepared) else {
                    panic!("{status} is left to the person")
                };
                assert!(
                    why.contains("may still be running")
                        && why.contains(&format!("is {status}. Wait for it"))
                        && why.contains("clear it with helm uninstall team-deck")
                        && why.contains("--kube-context kind-dot --namespace team-a"),
                    "{why}"
                );
                assert_eq!(why.contains("deletes the deck's volume"), made, "{why}");
                assert_eq!(why.contains("remote add team-deck"), made, "{why}");
            }
        }
        std::fs::write(cluster.root.join("metadata"), ours("failed")).unwrap();

        let why = look(&cluster, None).unwrap_err();
        assert!(
            why.contains("already has a Helm release named team-deck that is not this deck's")
                && why.ends_with("choose another name for this deck"),
            "{why}"
        );
        std::fs::write(cluster.root.join("manifest"), manifest("bcdefghi")).unwrap();
        let why = look(&cluster, prepared).unwrap_err();
        assert!(
            why.contains("does not hold this deck (id k7m2q4xa) alone")
                && why.ends_with("choose another name for this deck"),
            "{why}"
        );
        std::fs::remove_file(cluster.root.join("helm")).unwrap();
        let why = look(&cluster, prepared).unwrap_err();
        assert!(
            why.contains("helm was not found. Install helm 3.14 or later on this computer")
                && why.ends_with("or choose another name for this deck"),
            "{why}"
        );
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
        let (outcome, _) = cluster.remove(Err(AskFailed::NotSent(
            "team-deck could not be reached: the forward is down".into(),
        )));
        let Ok(RemoveOutcome::NoAnswer { message }) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(
            message.starts_with(
                "Nothing was removed: team-deck could not be reached: the forward is down"
            ) && message.contains("helm uninstall team-deck"),
            "{message}"
        );
        assert_by_hand(&message);
        assert!(!uninstalled(&cluster.calls()) && cluster.listed());
    }

    /// The by-hand commands come from the deck's saved id, not from a
    /// command that would need the deck still in the cluster.
    fn assert_by_hand(message: &str) {
        assert!(!message.contains("owner-commands"), "{message}");
        assert!(
            message
                .contains("kubectl ate --context kind-dot get actors -a dot-agent-deck-k7m2q4xa")
                && message.contains("delete atespace dot-agent-deck-k7m2q4xa"),
            "{message}"
        );
    }

    /// A removal sent and never answered does not say that nothing was
    /// removed: the deck may have deleted its agents. Nothing is uninstalled
    /// or forgotten, and Remove again finishes it.
    #[test]
    fn a_lost_answer_says_the_outcome_is_unknown() {
        let cluster = Cluster::with("helm");
        let (outcome, asked) = cluster.remove(Err(AskFailed::Unknown(
            "no answer was read after the request was sent (connection reset)".into(),
        )));
        assert!(asked);
        let Ok(RemoveOutcome::Unknown { message }) = outcome else {
            panic!("{outcome:?}")
        };
        assert!(!message.contains("Nothing was removed"), "{message}");
        assert!(
            message.contains("its answer was lost") && message.contains("Remove again"),
            "{message}"
        );
        assert_by_hand(&message);
        let calls = cluster.calls();
        assert!(!uninstalled(&calls) && !keys_deleted(&calls), "{calls:#?}");
        assert!(cluster.listed());
        let (outcome, _) = cluster.remove(Ok(emptied()));
        assert!(
            matches!(outcome, Ok(RemoveOutcome::Removed { .. })),
            "{outcome:?}"
        );
    }
}

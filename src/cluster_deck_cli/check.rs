//! PRD #2662 M9c: `cluster-deck check`, whether a cluster can take a deck.
//!
//! Six lines, and one for each credential it is asked about, each read through
//! the user's `kubectl`: the cluster answers,
//! Substrate is there and of a version this build supports, the user may
//! create what `prepare` and the chart create, the deck's volume has a
//! StorageClass, the name is free (of decks, and of a Helm release that is not
//! this deck's), and a suggested agent size from the
//! cluster's WorkerPools. It writes nothing.
//!
//! Substrate has no version call (v1.0.1), so its version is the tag of its
//! release image. An install whose image has no such tag, a source build
//! among them, is a warning the person accepts with
//! `--allow-unknown-substrate-version`; a version that is read and not
//! supported is not accepted by it. `prepare` applies the same rule through
//! [`accept_substrate`].

use serde_json::Value;

use super::discover::{FoundDeck, decks};
use super::owner::SUBSTRATE_NAMESPACE;
use super::prepare::storage_class;
use super::{
    Kubectl, KubectlError, Line, Report, Target, credentials, deck_ids, field, namespace_state,
    outside_name, outside_names, outside_text,
};
use crate::cluster_setup::manage::{NameInHelm, Programs, name_in_helm};
use crate::substrate::check::PieceState;
use crate::substrate::credential_list::CredentialList;
use crate::substrate::settings::{parse_bytes, parse_cpu_millicores};

/// The Substrate majors this build works with.
pub const SUPPORTED_MAJORS: [u64; 1] = [1];

/// The flag that accepts a Substrate whose version cannot be read.
pub const ALLOW_UNKNOWN: &str = "--allow-unknown-substrate-version";

/// The signer of Substrate's trust bundle, and the label of the bundle the
/// chart mounts.
const TRUST_SIGNER: &str = "servicedns.podcert.ate.dev/identity";
const TRUST_LABEL: &str = "podcert.ate.dev/canarying=live";

/// Substrate's control API: its Deployment, and its image's name.
const CONTROL_API: &str = "ate-api-server";
const CONTROL_API_IMAGE: &str = "ateapi";

/// What `check` is asked.
#[derive(Debug, Clone)]
pub struct CheckOptions {
    pub target: Target,
    pub storage_class: Option<String>,
    /// The credentials the deck would give its agents, each as `FOR=REF`.
    pub credentials: Vec<String>,
    pub allow_unknown_substrate_version: bool,
}

/// What the cluster says about its Substrate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Substrate {
    /// Not installed, and what is missing.
    Missing(String),
    /// Its version, of a major this build supports.
    Supported(String),
    /// Its version, of a major this build supports, and why its trust bundle
    /// could not be read.
    SupportedUnseen(String, String),
    /// Its version, of a major this build does not support.
    Unsupported(String),
    /// Why its version could not be read.
    Unknown(String),
}

/// Run `check`. An error is an option that was refused before anything ran.
pub fn run(options: &CheckOptions) -> Result<Report, String> {
    let target = options.target.clone().validated()?;
    if let Some(class) = &options.storage_class {
        field("--storage-class", class, |v| storage_class(v, &target))?;
    }
    let wanted = CredentialList::from_flags(&options.credentials).map_err(credential_refused)?;
    Ok(run_with(&target.kubectl(), &target, options, &wanted))
}

fn run_with(
    kubectl: &Kubectl,
    target: &Target,
    options: &CheckOptions,
    wanted: &CredentialList,
) -> Report {
    let cluster = cluster_line(kubectl, target);
    if cluster.state == PieceState::Fail {
        let skipped = [
            "Substrate",
            "Permission to install",
            "Storage",
            "Name",
            "Agent size",
        ]
        .map(|title| {
            Line::new(
                PieceState::Skipped,
                title,
                "not checked, since the cluster gave no answer",
            )
        });
        return Report {
            lines: std::iter::once(cluster).chain(skipped).collect(),
        };
    }
    let mut report = Report {
        lines: vec![
            cluster,
            substrate_line(substrate(kubectl), options.allow_unknown_substrate_version),
            permission_line(kubectl, target),
            storage_line(kubectl, options.storage_class.as_deref()),
            name_line(kubectl, target),
            size_line(kubectl),
        ],
    };
    report
        .lines
        .extend(credentials::wanted(kubectl, target, wanted));
    report
}

/// Why a `--credential` was refused, for `check` and `prepare` alike.
pub(super) fn credential_refused(why: String) -> String {
    format!("--credential: {why}. Nothing was run.")
}

/// What to do with a part a remedy's command hides, to go after the remedy.
pub(super) fn hint(target: &Target) -> String {
    target
        .hidden_note()
        .map(|note| format!(". {}", note.trim_end_matches('.')))
        .unwrap_or_default()
}

fn cluster_line(kubectl: &Kubectl, target: &Target) -> Line {
    let title = "Cluster";
    match kubectl.json(&["version", "--output=json"]) {
        Ok(version) => {
            let server = version["serverVersion"]["gitVersion"].as_str();
            let answers = format!(
                "context {} answers, running Kubernetes {}",
                target.shown().context,
                server.map_or("of an unknown version".into(), outside_name)
            );
            let client = version["clientVersion"]["gitVersion"].as_str();
            match client.zip(server).and_then(|(client, server)| {
                crate::cluster_setup::tools::kubectl_skew(client, server)
            }) {
                Some(skew) => Line::new(PieceState::Warn, title, format!("{answers}, but {skew}")),
                None => Line::new(PieceState::Pass, title, answers),
            }
        }
        Err(KubectlError::Missing) => {
            Line::new(PieceState::Fail, title, KubectlError::Missing.to_string())
        }
        Err(e) => Line::new(
            PieceState::Fail,
            title,
            format!("context {} gave no answer: {e}", target.shown().context),
        )
        .remedy(format!(
            "Check that kubectl {} version answers, signing in again if it asks for that{}",
            target.cluster_flags(),
            hint(target)
        )),
    }
}

/// What the cluster says about its Substrate. Whatever `kubectl` could not
/// read is a reason its version is unknown, a refused permission among them:
/// a person who may install a deck may well not read Substrate's namespace.
/// The version is read even when the trust bundle is refused, so a version
/// that can be read is never called unknown.
pub fn substrate(kubectl: &Kubectl) -> Substrate {
    let bundles = kubectl.run(
        &[
            "get".into(),
            "clustertrustbundles".into(),
            format!("--selector={TRUST_LABEL}"),
            "--output=jsonpath={range .items[*]}{.spec.signerName}{\"\\n\"}{end}".into(),
        ],
        None,
    );
    match bundles {
        Ok(signers) if signers.lines().any(|line| line.trim() == TRUST_SIGNER) => {}
        Ok(_) => {
            return Substrate::Missing(format!(
                "the cluster has no trust bundle for {TRUST_SIGNER}"
            ));
        }
        Err(KubectlError::Failed(said)) if said.contains("have a resource type") => {
            return Substrate::Missing(
                "the cluster does not serve ClusterTrustBundles, which Substrate needs".into(),
            );
        }
        Err(e) => {
            return match version(kubectl) {
                Substrate::Supported(version) => Substrate::SupportedUnseen(version, e.to_string()),
                other => other,
            };
        }
    }
    version(kubectl)
}

/// Substrate's version, from its control API's Deployment.
fn version(kubectl: &Kubectl) -> Substrate {
    let deployment = match kubectl.run(
        &[
            "get".into(),
            "deployment".into(),
            CONTROL_API.into(),
            format!("--namespace={SUBSTRATE_NAMESPACE}"),
            "--ignore-not-found".into(),
            "--output=jsonpath={range .spec.template.spec.containers[*]}{.image}{\"\\n\"}{end}"
                .into(),
        ],
        None,
    ) {
        Ok(images) => images,
        Err(e) => {
            return Substrate::Unknown(format!(
                "the Deployment {CONTROL_API} in {SUBSTRATE_NAMESPACE} could not be read: {e}"
            ));
        }
    };
    if deployment.trim().is_empty() {
        return Substrate::Unknown(format!(
            "{SUBSTRATE_NAMESPACE} has no Deployment {CONTROL_API}, whose image carries it"
        ));
    }
    version_of(deployment.lines())
}

/// Substrate's version from the images of its control API's pod.
fn version_of<'a>(mut images: impl Iterator<Item = &'a str>) -> Substrate {
    let name_and_tag = |image: &str| {
        let image = image.trim().split('@').next().unwrap_or_default();
        let last = image.rsplit('/').next().unwrap_or_default();
        match last.split_once(':') {
            Some((name, tag)) => (name.to_string(), Some(tag.to_string())),
            None => (last.to_string(), None),
        }
    };
    let Some((_, tag)) = images
        .by_ref()
        .map(name_and_tag)
        .find(|(name, _)| name == CONTROL_API_IMAGE)
    else {
        return Substrate::Unknown(format!(
            "its control API runs an image not named {CONTROL_API_IMAGE}"
        ));
    };
    let Some(tag) = tag else {
        return Substrate::Unknown(
            "its control API's image is pinned by digest only, with no release tag, as a source build's is"
                .into(),
        );
    };
    let parts: Option<Vec<u64>> = {
        let core = tag.strip_prefix('v').unwrap_or(&tag);
        let core = core.split(['-', '+']).next().unwrap_or_default();
        core.split('.').map(|part| part.parse().ok()).collect()
    };
    match parts.as_deref() {
        Some([major, _, _]) if SUPPORTED_MAJORS.contains(major) => {
            Substrate::Supported(outside_name(&tag))
        }
        Some([_, _, _]) => Substrate::Unsupported(outside_name(&tag)),
        _ => Substrate::Unknown(format!(
            "its control API's image tag {} is not a release's",
            outside_text(&tag)
        )),
    }
}

fn supported() -> String {
    SUPPORTED_MAJORS.map(|major| major.to_string()).join(" or ")
}

fn unsupported(version: &str) -> String {
    format!(
        "the cluster runs Substrate {version}, and this DOT Deck ({}) works with Substrate {}",
        env!("DAD_VERSION"),
        supported()
    )
}

fn substrate_line(found: Substrate, allowed: bool) -> Line {
    let title = "Substrate";
    match found {
        Substrate::Supported(version) => Line::new(
            PieceState::Pass,
            title,
            format!("version {version} is installed"),
        ),
        Substrate::SupportedUnseen(version, why) => Line::new(
            PieceState::Info,
            title,
            format!("version {version} is installed; its trust bundle could not be read: {why}"),
        ),
        Substrate::Missing(what) => {
            Line::new(PieceState::Fail, title, format!("not installed: {what}"))
                .remedy("Install Agent Substrate in the cluster, or use a cluster that has it")
        }
        Substrate::Unsupported(version) => {
            Line::new(PieceState::Fail, title, unsupported(&version)).remedy(format!(
                "Use a DOT Deck that supports it, or a cluster with Substrate {}",
                supported()
            ))
        }
        Substrate::Unknown(why) if allowed => Line::new(
            PieceState::Info,
            title,
            format!("its version could not be read: {why}. Accepted with {ALLOW_UNKNOWN}"),
        ),
        Substrate::Unknown(why) => Line::new(
            PieceState::Warn,
            title,
            format!("its version could not be read: {why}"),
        )
        .remedy(format!(
            "This DOT Deck works with Substrate {}. If that is what the cluster runs, pass {ALLOW_UNKNOWN} to check and to prepare",
            supported()
        )),
    }
}

/// `prepare`'s rule for the cluster's Substrate: one this build supports, or
/// one whose version cannot be read and the person accepted.
pub fn accept_substrate(kubectl: &Kubectl, allowed: bool) -> Result<(), String> {
    let line = substrate_line(substrate(kubectl), allowed);
    match line.state {
        PieceState::Pass | PieceState::Info => Ok(()),
        _ => Err(format!(
            "Substrate: {}. {}. Nothing was created.",
            line.message,
            line.remedy.unwrap_or_default()
        )),
    }
}

/// One permission the cluster is asked about.
struct Question<'a> {
    verb: &'a str,
    resource: &'a str,
    subresource: Option<&'a str>,
    /// The namespace it is asked in, or none for a cluster-wide one.
    namespace: Option<&'a str>,
    /// What it lets the user do, as the line says it.
    what: String,
}

fn permission_line(kubectl: &Kubectl, target: &Target) -> Line {
    let title = "Permission to install";
    let namespace = target.namespace.as_str();
    let shown_namespace = target.shown().namespace;
    let (exists, labelled) = match namespace_state(kubectl, namespace) {
        Ok(state) => state,
        Err(e) => {
            return Line::new(
                PieceState::Fail,
                title,
                format!("namespace {shown_namespace} could not be read: {e}"),
            );
        }
    };
    let named = format!("namespace/{namespace}");
    let inside = Some(namespace);
    let mut asked: Vec<Question> = Vec::new();
    if !exists {
        asked.push(Question {
            verb: "create",
            resource: "namespaces",
            subresource: None,
            namespace: None,
            what: "create namespaces".to_string(),
        });
    }
    if !labelled {
        asked.push(Question {
            verb: "patch",
            resource: &named,
            subresource: None,
            namespace: None,
            what: format!("label namespace {shown_namespace}"),
        });
    }
    // `prepare` and `helm upgrade --install` both use them: `prepare` looks
    // for the link's Secrets by name and by label, and Helm keeps its release
    // in a Secret it updates, reads each object before it writes it, and
    // applies it with a patch. `verify`, which the install waits for, reads
    // the pod and the Services, and `remote add` finds the pod by its labels.
    for (resource, shown, verbs) in [
        (
            "secrets",
            "Secrets",
            &["get", "list", "create", "update"][..],
        ),
        ("configmaps", "ConfigMaps", &["get", "create", "patch"]),
        (
            "serviceaccounts",
            "ServiceAccounts",
            &["get", "create", "patch"],
        ),
        (
            "statefulsets.apps",
            "StatefulSets",
            &["get", "list", "create", "patch"],
        ),
        ("pods", "Pods", &["get", "list"]),
        ("services", "Services", &["list"]),
    ] {
        for verb in verbs {
            asked.push(Question {
                verb,
                resource,
                subresource: None,
                namespace: inside,
                what: format!("{verb} {shown} in namespace {shown_namespace}"),
            });
        }
    }
    // The link. kubectl 1.34 and 1.36 were both refused with `get` alone and
    // both connected with `create` alone, on Kubernetes 1.37.
    asked.push(Question {
        verb: "create",
        resource: "pods",
        subresource: Some("portforward"),
        namespace: inside,
        what: format!("port-forward to Pods in namespace {shown_namespace}"),
    });
    // At once: each question is one run of kubectl, and a sign-in plugin can
    // take a second of each.
    let answers: Vec<Result<bool, KubectlError>> = std::thread::scope(|scope| {
        let running: Vec<_> = asked
            .iter()
            .map(|q| scope.spawn(|| kubectl.can_i(q.verb, q.resource, q.subresource, q.namespace)))
            .collect();
        running
            .into_iter()
            .map(|thread| {
                thread.join().unwrap_or_else(|_| {
                    Err(KubectlError::Failed("the question did not finish".into()))
                })
            })
            .collect()
    });
    let mut missing = Vec::new();
    for (Question { what, .. }, answer) in asked.iter().zip(answers) {
        match answer {
            Ok(true) => {}
            Ok(false) => missing.push(what.as_str()),
            Err(e) => {
                return Line::new(
                    PieceState::Fail,
                    title,
                    format!("whether you may {what} could not be read: {e}"),
                );
            }
        }
    }
    if missing.is_empty() {
        return Line::new(
            PieceState::Pass,
            title,
            format!(
                "you may do what the install and the connection to the deck need in namespace {shown_namespace}"
            ),
        );
    }
    Line::new(
        PieceState::Fail,
        title,
        format!("you may not {}", missing.join(", or ")),
    )
    .remedy(
        "Ask the cluster's administrator for that permission, or have someone who has it install the deck",
    )
}

/// The annotations that mark a StorageClass as the default.
const DEFAULT_CLASS: [&str; 2] = [
    "storageclass.kubernetes.io/is-default-class",
    "storageclass.beta.kubernetes.io/is-default-class",
];

/// The class Kubernetes gives a volume that names none, and how many are
/// marked as the default: the newest of them, and of two as old as each other
/// the first by name (`GetDefaultClass`, Kubernetes v1.36.1).
fn default_class(classes: &[Value]) -> Option<(String, usize)> {
    let mut marked: Vec<(&str, &str)> = classes
        .iter()
        .map(|class| &class["metadata"])
        .filter(|meta| {
            DEFAULT_CLASS
                .iter()
                .any(|mark| meta["annotations"][*mark] == "true")
        })
        // Kubernetes writes every time in UTC in one form, which sorts as
        // text.
        .filter_map(|meta| {
            let created = meta["creationTimestamp"].as_str().unwrap_or_default();
            Some((created, meta["name"].as_str()?))
        })
        .collect();
    marked.sort_by(|(a_made, a), (b_made, b)| b_made.cmp(a_made).then(a.cmp(b)));
    Some((marked.first()?.1.to_string(), marked.len()))
}

fn storage_line(kubectl: &Kubectl, chosen: Option<&str>) -> Line {
    let title = "Storage";
    let classes = match kubectl.json(&["get", "storageclasses", "--output=json"]) {
        Ok(list) => list,
        Err(e) => {
            return match chosen {
                Some(class) => Line::new(
                    PieceState::Info,
                    title,
                    format!("the StorageClasses could not be read, so {class} is not checked: {e}"),
                ),
                None => Line::new(
                    PieceState::Warn,
                    title,
                    format!("the StorageClasses could not be read, so whether one is the default is not known: {e}"),
                )
                .remedy("Name the one the deck uses with --storage-class"),
            };
        }
    };
    let items = classes["items"].as_array().cloned().unwrap_or_default();
    let name = |class: &Value| class["metadata"]["name"].as_str().map(str::to_string);
    let names: Vec<String> = items.iter().filter_map(name).collect();
    let list = if names.is_empty() {
        "the cluster has no StorageClass".to_string()
    } else {
        format!("the cluster has {}", outside_names(&names))
    };
    match (chosen, default_class(&items)) {
        (Some(class), _) if names.iter().any(|name| name == class) => Line::new(
            PieceState::Pass,
            title,
            format!("the deck's volume uses StorageClass {class}"),
        ),
        (Some(class), _) => Line::new(
            PieceState::Fail,
            title,
            format!("there is no StorageClass {class}: {list}"),
        )
        .remedy("Pass one of the cluster's with --storage-class"),
        (None, Some((class, marked))) => {
            let several = match marked {
                1 => String::new(),
                n => format!(", the newest of the {n} marked as the default"),
            };
            Line::new(
                PieceState::Pass,
                title,
                format!(
                    "the deck's volume uses the default StorageClass {}{several}",
                    outside_name(&class)
                ),
            )
        }
        (None, None) => Line::new(
            PieceState::Fail,
            title,
            format!("no StorageClass is the default and none was chosen: {list}"),
        )
        .remedy("Choose one with --storage-class"),
    }
}

fn name_line(kubectl: &Kubectl, target: &Target) -> Line {
    let title = "Name";
    let shown = target.shown();
    let (name, namespace) = (&shown.name, &shown.namespace);
    let failed = |e: KubectlError| {
        Line::new(
            PieceState::Fail,
            title,
            format!("the decks in namespace {namespace} could not be read: {e}"),
        )
    };
    let installed = match decks(kubectl, Some(&target.namespace)) {
        Ok(decks) => decks,
        Err(e) => return failed(e),
    };
    let (same, others): (Vec<&FoundDeck>, Vec<&FoundDeck>) =
        installed.iter().partition(|deck| deck.name == target.name);
    let prepared = match deck_ids(target) {
        Ok(ids) => ids,
        Err(e) => return failed(e),
    };
    let release = name_in_helm(
        &Programs::this_computer(),
        target,
        prepared.first().map(String::as_str),
    );
    let retry =
        prepared.len() == 1 && matches!(release, Ok(NameInHelm::Failed | NameInHelm::Interrupted));
    if !same.is_empty() && !retry {
        let ids: Vec<String> = same.iter().map(|deck| outside_name(&deck.id)).collect();
        return Line::new(
            PieceState::Fail,
            title,
            format!(
                "namespace {namespace} already has a deck named {name} (id {})",
                ids.join(", id ")
            ),
        )
        .remedy(format!(
            "Add that deck to this computer with {}, or choose another name{}",
            target.add_command(),
            hint(target)
        ));
    }
    let release = match release {
        Ok(release) => release,
        Err(why) => return Line::new(PieceState::Fail, title, why),
    };
    let mut message = match prepared.as_slice() {
        [] => format!("{name} is free in namespace {namespace}"),
        ids => format!(
            "prepare already ran for {name} (id {}) in namespace {namespace}; run again, it keeps that id and its keys",
            ids.join(", id ")
        ),
    };
    match release {
        NameInHelm::Failed => {
            message.push_str(". An earlier install of it failed, and installing again finishes it")
        }
        NameInHelm::Interrupted => message.push_str(
            ". An earlier install of it was interrupted, and is cleared before installing again",
        ),
        NameInHelm::Free | NameInHelm::Installed => {}
    }
    if !others.is_empty() {
        let others: Vec<String> = others
            .iter()
            .map(|deck| {
                format!(
                    "{} (id {})",
                    outside_name(&deck.name),
                    outside_name(&deck.id)
                )
            })
            .collect();
        message.push_str(&format!(". Also there: {}", others.join(", ")));
    }
    Line::new(PieceState::Pass, title, message)
}

/// One worker's limits, and how many ready workers have them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Workers {
    ready: u64,
    cpu: String,
    memory: String,
    millicores: i64,
    bytes: i64,
}

/// Half of a worker, less a tenth for overhead: whole cores and Gi, or steps
/// of 100m and 128Mi below 1 core and 2Gi. `None` when nothing is left.
fn suggestion(millicores: i64, bytes: i64) -> Option<(String, String)> {
    const MI: i64 = 1 << 20;
    const GI: i64 = 1 << 30;
    let share = |whole: i64| (i128::from(whole) * 9 / 20) as i64;
    let cpu = match share(millicores) {
        m if m >= 1000 => (m / 1000).to_string(),
        m if m >= 100 => format!("{}m", m / 100 * 100),
        _ => return None,
    };
    let memory = match share(bytes) {
        b if b >= 2 * GI => format!("{}Gi", b / GI),
        b if b >= 128 * MI => format!("{}Mi", b / (128 * MI) * 128),
        _ => return None,
    };
    Some((cpu, memory))
}

/// The largest ready workers of `pools`, by memory and then CPU.
fn largest_workers(pools: &Value) -> Option<Workers> {
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    };
    let mut workers: Vec<Workers> = pools["items"]
        .as_array()?
        .iter()
        .filter_map(|pool| {
            let limits = &pool["spec"]["template"]["resources"]["limits"];
            let (cpu, memory) = (text(&limits["cpu"])?, text(&limits["memory"])?);
            Some(Workers {
                ready: pool["status"]["readyReplicas"]
                    .as_u64()
                    .filter(|n| *n > 0)?,
                millicores: parse_cpu_millicores(&cpu).ok()?,
                bytes: parse_bytes(&memory).ok()?,
                cpu,
                memory,
            })
        })
        .collect();
    workers.sort_by_key(|w| (w.bytes, w.millicores));
    let mut largest = workers.pop()?;
    largest.ready += workers
        .iter()
        .filter(|w| (w.bytes, w.millicores) == (largest.bytes, largest.millicores))
        .map(|w| w.ready)
        .sum::<u64>();
    Some(largest)
}

fn size_line(kubectl: &Kubectl) -> Line {
    let title = "Agent size";
    let note = |message: String| Line::new(PieceState::Info, title, message);
    let pools = match kubectl.json(&[
        "get",
        "workerpools.ate.dev",
        "--all-namespaces",
        "--output=json",
    ]) {
        Ok(pools) => pools,
        Err(e) => {
            return note(format!(
                "no suggestion, since Substrate's WorkerPools could not be read: {e}"
            ));
        }
    };
    let Some(workers) = largest_workers(&pools) else {
        return note(
            "no suggestion, since no WorkerPool has ready workers with a CPU and memory limit"
                .into(),
        );
    };
    let count = match workers.ready {
        1 => "1 worker".to_string(),
        n => format!("{n} workers"),
    };
    let workers_are = format!("{count} of {} CPU and {}", workers.cpu, workers.memory);
    note(match suggestion(workers.millicores, workers.bytes) {
        Some((cpu, memory)) => format!(
            "{workers_are}: {cpu} CPU and {memory} lets two agents share a worker (prepare --cpu {cpu} --memory {memory})"
        ),
        None => format!("{workers_are}: too small to share between two agents"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_version_is_the_release_tag_of_the_control_apis_image() {
        let of = |image: &str| version_of([image].into_iter());
        let digest = "sha256:0123";
        assert_eq!(
            of(&format!("ghcr.io/agent-substrate/ateapi:v1.0.1@{digest}")),
            Substrate::Supported("v1.0.1".into())
        );
        assert_eq!(
            of("registry.example.com:5000/mirror/ateapi:1.4.0-rc.1"),
            Substrate::Supported("1.4.0-rc.1".into())
        );
        assert_eq!(
            of(&format!("ghcr.io/agent-substrate/ateapi:v2.0.0@{digest}")),
            Substrate::Unsupported("v2.0.0".into())
        );
        for unread in [
            &format!("localhost:5001/ateapi@{digest}") as &str,
            "ghcr.io/agent-substrate/ateapi:latest",
            "ghcr.io/agent-substrate/ateapi:v1",
            "ghcr.io/agent-substrate/other:v1.0.1",
        ] {
            assert!(matches!(of(unread), Substrate::Unknown(_)), "{unread}");
        }
        assert_eq!(
            version_of(["sidecar:v9.9.9", "x/ateapi:v1.0.1"].into_iter()),
            Substrate::Supported("v1.0.1".into()),
            "another container's tag is not Substrate's"
        );
    }

    #[test]
    fn the_suggestion_is_half_of_a_worker_less_a_tenth() {
        let suggest = |cpu: &str, memory: &str| {
            suggestion(
                parse_cpu_millicores(cpu).unwrap(),
                parse_bytes(memory).unwrap(),
            )
        };
        let some = |cpu: &str, memory: &str| Some((cpu.to_string(), memory.to_string()));
        assert_eq!(suggest("8", "32Gi"), some("3", "14Gi"));
        assert_eq!(suggest("2", "3Gi"), some("900m", "1280Mi"));
        assert_eq!(suggest("2230m", "3Gi"), some("1", "1280Mi"));
        assert_eq!(suggest("200m", "128Mi"), None);
    }

    #[test]
    fn the_default_class_is_the_newest_one_marked_and_then_the_first_by_name() {
        let class = |name: &str, made: &str, mark: &str| json!({"metadata": {"name": name, "creationTimestamp": made, "annotations": {mark: "true"}}});
        let [mark, beta] = DEFAULT_CLASS;
        let (january, february) = ("2026-01-05T09:00:00Z", "2026-02-01T08:00:00Z");
        let chosen = |classes: &[Value]| default_class(classes);
        assert_eq!(
            chosen(&[
                class("a-older", january, mark),
                class("z-newer", february, beta),
                class("y-newest", "2026-03-01T08:00:00Z", "other"),
            ]),
            Some(("z-newer".to_string(), 2))
        );
        assert_eq!(
            chosen(&[class("b", january, mark), class("a", january, mark)]),
            Some(("a".to_string(), 2))
        );
        assert_eq!(chosen(&[]), None);
    }

    #[test]
    fn the_largest_ready_workers_are_counted_across_pools() {
        let pool = |ready: u64, cpu: Value, memory: &str| {
            json!({
                "spec": {"template": {"resources": {"limits": {"cpu": cpu, "memory": memory}}}},
                "status": {"readyReplicas": ready},
            })
        };
        let pools = json!({"items": [
            pool(2, json!("8"), "32Gi"),
            pool(0, json!("64"), "256Gi"),
            pool(1, json!(8), "32Gi"),
            pool(5, json!("4"), "16Gi"),
            {"spec": {}, "status": {"readyReplicas": 3}},
        ]});
        let largest = largest_workers(&pools).unwrap();
        assert_eq!((largest.ready, largest.memory.as_str()), (3, "32Gi"));
        assert_eq!(largest_workers(&json!({"items": []})), None);
    }
}

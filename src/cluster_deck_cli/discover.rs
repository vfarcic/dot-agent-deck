//! PRD #2662 M9c: `remote list --discover`, the decks in a cluster, whoever
//! installed them, found by the label of their StatefulSet in each namespace
//! the user may list.

use std::path::{Path, PathBuf};

use super::{
    Kubectl, KubectlError, LABEL_APP, LABEL_APP_VALUE, LABEL_ID, LABEL_NAME, MAX_NAME, Target,
    dns_label, is_deck_id, outside_name, validate_cluster,
};
use crate::cluster_link::registry::ClusterDeckEntry;

/// How many namespaces are asked at once, when each must be asked alone.
const AT_ONCE: usize = 8;

/// A deck's StatefulSet, as its labels name it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FoundDeck {
    pub namespace: String,
    pub name: String,
    pub id: String,
    pub running: bool,
}

/// The decks in `namespace`, or in the whole cluster.
pub(super) fn decks(
    kubectl: &Kubectl,
    namespace: Option<&str>,
) -> Result<Vec<FoundDeck>, KubectlError> {
    let selector = format!("--selector={LABEL_APP}={LABEL_APP_VALUE}");
    let place = match namespace {
        Some(namespace) => format!("--namespace={namespace}"),
        None => "--all-namespaces".to_string(),
    };
    // One line for each, of only what is shown: this may ask a whole cluster.
    let label = |key: &str| format!("{{.metadata.labels.{}}}", key.replace('.', "\\."));
    let output = format!(
        "--output=jsonpath={{range .items[*]}}{{.metadata.namespace}}{{\"\\t\"}}{}{{\"\\t\"}}{}{{\"\\t\"}}{{.status.readyReplicas}}{{\"\\n\"}}{{end}}",
        label(LABEL_NAME),
        label(LABEL_ID)
    );
    let args = ["get", "statefulsets", &place, &selector, &output].map(String::from);
    let mut found: Vec<FoundDeck> = kubectl
        .run(&args, None)?
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let mut text = || parts.next().filter(|part| !part.is_empty());
            Some(FoundDeck {
                namespace: text()?.to_string(),
                name: text()?.to_string(),
                id: text()?.to_string(),
                running: text().and_then(|n| n.parse().ok()) >= Some(1),
            })
        })
        .collect();
    found.sort();
    Ok(found)
}

/// What a search of a cluster found.
struct Found {
    decks: Vec<FoundDeck>,
    /// The namespaces that could not be asked, with why.
    unread: Vec<(String, KubectlError)>,
}

/// Every deck the user may see: in one question where they may list the
/// whole cluster, otherwise namespace by namespace.
fn search(kubectl: &Kubectl) -> Result<Found, String> {
    match decks(kubectl, None) {
        Ok(decks) => {
            return Ok(Found {
                decks,
                unread: Vec::new(),
            });
        }
        Err(e) if e.is_forbidden() => {}
        Err(e) => return Err(e.to_string()),
    }
    let names = kubectl
        .run(
            &[
                "get".into(),
                "namespaces".into(),
                "--output=jsonpath={range .items[*]}{.metadata.name}{\"\\n\"}{end}".into(),
            ],
            None,
        )
        .map_err(|e| {
            format!(
                "you may list neither the cluster's StatefulSets nor its namespaces, so its decks cannot be searched for: {e}. Ask for the deck's name and namespace, and add it with remote add --kubernetes"
            )
        })?;
    let names: Vec<&str> = names
        .lines()
        .map(str::trim)
        .filter(|name| dns_label(name, 63).is_ok())
        .collect();
    let mut found = Found {
        decks: Vec::new(),
        unread: Vec::new(),
    };
    for some in names.chunks(AT_ONCE) {
        let answers: Vec<_> = std::thread::scope(|scope| {
            let running: Vec<_> = some
                .iter()
                .map(|name| scope.spawn(|| decks(kubectl, Some(name))))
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
        for (name, answer) in some.iter().zip(answers) {
            match answer {
                Ok(decks) => found.decks.extend(decks),
                Err(e) => found.unread.push((name.to_string(), e)),
            }
        }
    }
    Ok(found)
}

/// The file `kubectl` reads for a `--kubeconfig` choice: the one given, or its
/// own default (`KUBECONFIG`, else `~/.kube/config`). `KUBECONFIG` can name
/// several files; such a list is compared as it is written.
fn kubeconfig_file(choice: Option<&Path>) -> Option<PathBuf> {
    let path = choice
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("KUBECONFIG")
                .filter(|list| !list.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| Some(std::env::home_dir()?.join(".kube/config")))?;
    Some(path.canonicalize().unwrap_or(path))
}

/// Search the cluster of `context` and say what is there: each deck, whether
/// it runs, and the name it has on this computer or the command that adds it.
/// `known` are the cluster decks registered here.
pub fn run(
    kubeconfig: Option<PathBuf>,
    context: &str,
    known: &[ClusterDeckEntry],
) -> Result<String, String> {
    validate_cluster(kubeconfig.as_deref(), context)?;
    let file = kubeconfig_file(kubeconfig.as_deref());
    let found = search(&Kubectl::new(kubeconfig.clone(), context.to_string()))?;
    let mut text = match found.decks.as_slice() {
        [] => format!("No decks found in the cluster of context {context}.\n"),
        _ => format!("Decks in the cluster of context {context}:\n"),
    };
    for deck in &found.decks {
        text.push_str(&format!(
            "  {}  namespace {}, id {}, {}\n",
            outside_name(&deck.name),
            outside_name(&deck.namespace),
            outside_name(&deck.id),
            if deck.running {
                "running"
            } else {
                "not running"
            }
        ));
        let here = known.iter().find(|entry| {
            entry.id == deck.id
                && entry.namespace == deck.namespace
                && entry.context == context
                && kubeconfig_file(entry.kubeconfig.as_deref()) == file
        });
        let twice = found
            .decks
            .iter()
            .filter(|other| other.namespace == deck.namespace && other.name == deck.name)
            .count()
            > 1;
        text.push_str(&match here {
            Some(entry) => format!("    on this computer as {}\n", entry.name),
            None if dns_label(&deck.name, MAX_NAME).is_err()
                || dns_label(&deck.namespace, 63).is_err()
                || !is_deck_id(&deck.id) =>
            {
                "    its labels are not a deck's name and id, so it cannot be added\n".to_string()
            }
            None => {
                let target = Target {
                    kubeconfig: kubeconfig.clone(),
                    context: context.to_string(),
                    namespace: deck.namespace.clone(),
                    name: deck.name.clone(),
                };
                let id = if twice {
                    format!(" --id {}", deck.id)
                } else {
                    String::new()
                };
                format!("    add it: {}{id}\n", target.add_command())
            }
        });
    }
    if let Some((name, why)) = found.unread.first() {
        let more = match found.unread.len() - 1 {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        text.push_str(&format!(
            "Not searched, since they could not be listed: namespace {name}{more}: {why}\n"
        ));
    }
    Ok(text)
}

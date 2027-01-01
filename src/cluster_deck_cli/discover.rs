//! PRD #2662 M9c: `remote list --discover`, the decks in a cluster, whoever
//! installed them, found by the label of their StatefulSet in each namespace
//! the user may list.

use crate::deck_list::shown_field;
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

/// Search the cluster of `context`: each deck, whether it runs, and the name
/// it has on this computer or what **Add** would register. `known` are the
/// cluster decks registered here. Names are shown as [`outside_name`] shows
/// them.
pub fn found(
    kubeconfig: Option<PathBuf>,
    context: &str,
    known: &[ClusterDeckEntry],
) -> Result<crate::cluster_setup::Found, String> {
    use crate::cluster_setup::{Found, FoundDeck as Row};
    validate_cluster(kubeconfig.as_deref(), context)?;
    let file = kubeconfig_file(kubeconfig.as_deref());
    let searched = search(&Kubectl::new(kubeconfig.clone(), context.to_string()))?;
    let decks = searched
        .decks
        .iter()
        .map(|deck| {
            let here = known
                .iter()
                .find(|entry| {
                    entry.id == deck.id
                        && entry.namespace == deck.namespace
                        && entry.context == context
                        && kubeconfig_file(entry.kubeconfig.as_deref()) == file
                })
                .map(|entry| entry.name.clone());
            let addable = dns_label(&deck.name, MAX_NAME).is_ok()
                && dns_label(&deck.namespace, 63).is_ok()
                && is_deck_id(&deck.id);
            Row {
                name: outside_name(&deck.name),
                namespace: outside_name(&deck.namespace),
                id: outside_name(&deck.id),
                running: deck.running,
                here,
                entry: addable.then(|| ClusterDeckEntry {
                    name: deck.name.clone(),
                    id: deck.id.clone(),
                    kubeconfig: kubeconfig.clone(),
                    context: context.to_string(),
                    namespace: deck.namespace.clone(),
                }),
            }
        })
        .collect();
    let unread = searched.unread.first().map(|(name, why)| {
        let more = match searched.unread.len() - 1 {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        format!(
            "Not searched, since they could not be listed: namespace {}{more}: {why}",
            outside_name(name)
        )
    });
    Ok(Found { decks, unread })
}

/// Search the cluster of `context` and say what is there: each deck, whether
/// it runs, and the name it has on this computer or the command that adds it.
/// `known` are the cluster decks registered here.
pub fn run(
    kubeconfig: Option<PathBuf>,
    context: &str,
    known: &[ClusterDeckEntry],
) -> Result<String, String> {
    let found = found(kubeconfig.clone(), context, known)?;
    let mut text = match found.decks.as_slice() {
        [] => format!("No decks found in the cluster of context {context}.\n"),
        _ => format!("Decks in the cluster of context {context}:\n"),
    };
    for deck in &found.decks {
        text.push_str(&format!(
            "  {}  namespace {}, id {}, {}\n",
            shown_field(&deck.name),
            shown_field(&deck.namespace),
            shown_field(&deck.id),
            if deck.running {
                "running"
            } else {
                "not running"
            }
        ));
        let twice = found
            .decks
            .iter()
            .filter(|other| other.namespace == deck.namespace && other.name == deck.name)
            .count()
            > 1;
        text.push_str(&match (&deck.here, &deck.entry) {
            (Some(name), _) => format!("    on this computer as {}\n", shown_field(name)),
            (None, None) => {
                "    its labels are not a deck's name and id, so it cannot be added\n".to_string()
            }
            (None, Some(entry)) => {
                let target = Target {
                    kubeconfig: kubeconfig.clone(),
                    context: context.to_string(),
                    namespace: entry.namespace.clone(),
                    name: entry.name.clone(),
                };
                let id = if twice {
                    format!(" --id {}", entry.id)
                } else {
                    String::new()
                };
                let note = target
                    .hidden_note()
                    .map(|note| format!("    {note}\n"))
                    .unwrap_or_default();
                format!("    add it: {}{id}\n{note}", target.add_command())
            }
        });
    }
    if let Some(unread) = &found.unread {
        text.push_str(unread);
        text.push('\n');
    }
    Ok(text)
}

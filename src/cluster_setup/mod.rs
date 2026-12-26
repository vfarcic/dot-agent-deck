//! PRD #2662 M9d: **Add a deck** for a deck in a Kubernetes cluster — the
//! part both clients share.
//!
//! The steps, fields, defaults, checks, refusals and every word the TUI and
//! the desktop app show live here, so the two say the same thing; each client
//! only draws them and maps its keys or clicks onto them.
//!
//! 1. **Where should the new deck run?** ([`WHERE_TITLE`]): another machine
//!    over SSH, or a Kubernetes cluster with Agent Substrate. Both continue to
//!    the agent picker; the cluster choice adds [`BY_HAND`].
//! 2. **The setup agent** ([`crate::authoring_seeds::AuthoringKind::AddClusterDeck`])
//!    works in a pane on this computer; the daemon refuses a start whose
//!    command carries an option it knows lets the agent run commands without
//!    asking, starts anything but an agent it knows, or cannot be read as one
//!    plain agent command ([`crate::blanket_approval`]).
//! 3. **The settings screen**, by hand: [`form`] holds its fields and checks,
//!    [`tools`] says whether `kubectl` and `helm` are here, [`found_decks`]
//!    lists the decks already in the cluster, and [`install`] runs the check,
//!    `prepare`, `helm`, the wait for the pod and the registration, step by
//!    step.
//! 4. **Readiness** ([`readiness`]): the deck's own connection check, run in
//!    its pod, until every line passes.
//!
//! Every function that runs `kubectl` or `helm` blocks: a client calls it on
//! a thread of its own, never on one that draws.

pub mod form;
pub mod install;
pub mod manage;
pub mod readiness;
pub mod tools;
pub mod words;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cluster_deck_cli::discover;
use crate::cluster_link::registry::ClusterDeckEntry;

/// The first step's question.
pub const WHERE_TITLE: &str = "Where should the new deck run?";
/// The first step's SSH choice.
pub const WHERE_SSH: &str = "Another machine (SSH)";
/// The first step's cluster choice.
pub const WHERE_CLUSTER: &str = "Kubernetes cluster (Substrate)";
/// What the cluster choice offers besides the agent.
pub const BY_HAND: &str = "Set it up by hand";
/// The settings screen's title.
pub const SETTINGS_TITLE: &str = "Add a deck in a Kubernetes cluster";
/// The heading of the list of decks already in the cluster.
pub const FOUND_TITLE: &str = "Decks already in this cluster that your kubeconfig can reach";
/// The button that adds one of them.
pub const ADD: &str = "Add";
/// The button that runs the check.
pub const CHECK: &str = "Check";
/// What a client offers once a deck is added: open it in place of the
/// current one.
pub const OPEN_NOW: &str = "Open it now";
/// The screen for an installed deck's install settings.
pub const CHANGE_INSTALL_SETTINGS: &str = "Change install settings";
/// The button that starts the setup agent to make a change.
pub const ASK_AN_AGENT: &str = "Ask an agent";
/// The command a person runs on their own computer, where the setup agent
/// needs to run, when a client is attached to a deck elsewhere.
pub const SETUP_COMMAND: &str = "dot-agent-deck remote setup --cluster";

/// What a client attached to a deck that is not on the user's own computer
/// (one in a cluster, or one reached over SSH) says in place of starting the
/// setup agent, which needs the user's kubeconfig.
pub fn elsewhere_words() -> String {
    format!(
        "The agent that adds a deck in a cluster runs on your own computer, where your kubeconfig is, and this view is attached to a deck elsewhere. Run this in a terminal on your computer: {SETUP_COMMAND}"
    )
}

/// The first step's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    Ssh,
    Cluster,
}

impl Where {
    pub const ALL: [Where; 2] = [Where::Ssh, Where::Cluster];

    pub fn label(self) -> &'static str {
        match self {
            Where::Ssh => WHERE_SSH,
            Where::Cluster => WHERE_CLUSTER,
        }
    }

    /// The agent it starts.
    pub fn kind(self) -> crate::authoring_seeds::AuthoringKind {
        match self {
            Where::Ssh => crate::authoring_seeds::AuthoringKind::AddDeck,
            Where::Cluster => crate::authoring_seeds::AuthoringKind::AddClusterDeck,
        }
    }

    /// Whether it offers [`BY_HAND`].
    pub fn by_hand(self) -> bool {
        self == Where::Cluster
    }
}

/// A deck the user's kubeconfig can see in the cluster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundDeck {
    /// Its name, as a name or as text from outside.
    pub name: String,
    pub namespace: String,
    pub id: String,
    pub running: bool,
    /// The name it has on this computer, when it is already added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<String>,
    /// What **Add** registers, or none when its labels are not a deck's name
    /// and id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<ClusterDeckEntry>,
}

/// What a search of the cluster found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub decks: Vec<FoundDeck>,
    /// A namespace that could not be searched, and why, with how many more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
}

/// The decks in the cluster of `context`, each with whether this computer
/// has it, as `remote list --discover` finds them. A kubeconfig or a context
/// the form would refuse is refused first, so kubectl never runs with it.
pub fn found_decks(kubeconfig: Option<PathBuf>, context: &str) -> Result<Found, String> {
    form::refuse_target(kubeconfig.as_deref(), Some(context))?;
    use crate::cluster_link::registry::{ClusterDecksFile, default_path};
    let known = ClusterDecksFile::load(&default_path())
        .map(|file| file.decks)
        .unwrap_or_default();
    discover::found(kubeconfig, context, &known)
}

/// Register `entry`, a deck the list found, on this computer: **Add**. Its
/// kubeconfig is saved as an absolute path, as an install saves it, so the
/// deck opens from any folder.
pub fn add_found(entry: ClusterDeckEntry) -> Result<ClusterDeckEntry, String> {
    let entry = with_absolute_kubeconfig(entry);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the deck could not be added: {e}"))?
        .block_on(crate::cluster_link::add_deck(
            entry,
            true,
            &crate::remote::default_remotes_path(),
        ))
}

/// `entry` with its kubeconfig as an absolute path.
fn with_absolute_kubeconfig(entry: ClusterDeckEntry) -> ClusterDeckEntry {
    ClusterDeckEntry {
        kubeconfig: entry
            .kubeconfig
            .map(|path| std::path::absolute(&path).unwrap_or(path)),
        ..entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";

    /// The search of a cluster refuses a kubeconfig or a context holding a
    /// key before kubectl is started with it.
    #[test]
    fn the_search_refuses_a_kubeconfig_or_a_context_before_running_kubectl() {
        let why =
            found_decks(Some(PathBuf::from(format!("/home/u/{TOKEN}"))), "kind-dot").unwrap_err();
        assert!(why.starts_with("Kubeconfig: "), "{why}");
        assert!(!why.contains(TOKEN), "{why}");
        let why = found_decks(None, TOKEN).unwrap_err();
        assert!(why.starts_with("Cluster: "), "{why}");
        assert!(!why.contains(TOKEN), "{why}");
    }

    /// **Add** saves the kubeconfig as an absolute path, so the deck opens
    /// from any folder.
    #[test]
    fn add_found_saves_an_absolute_kubeconfig() {
        let entry = ClusterDeckEntry {
            name: "review".into(),
            id: "p3n5r7ta".into(),
            kubeconfig: Some("kube/team".into()),
            context: "kind-dot".into(),
            namespace: "team-b".into(),
        };
        let saved = with_absolute_kubeconfig(entry.clone());
        let path = saved.kubeconfig.unwrap();
        assert!(path.is_absolute(), "{path:?}");
        assert!(path.ends_with("kube/team"), "{path:?}");
        let none = ClusterDeckEntry {
            kubeconfig: None,
            ..entry
        };
        assert_eq!(with_absolute_kubeconfig(none.clone()), none);
    }
}

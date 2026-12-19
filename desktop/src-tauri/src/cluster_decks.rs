//! PRD #2662 M9b: the decks in Kubernetes clusters, as the desktop shows and
//! opens them.
//!
//! They are registered by the CLI (`dot-agent-deck remote add <name>
//! --kubernetes …`) in `cluster-decks.toml`
//! ([`dot_agent_deck::cluster_link::registry`]), a file of their own beside
//! `remotes.toml`, so the ssh rows the desktop edits stay as they are. The app
//! reads the file when it starts ([`load_at_start`]), and again whenever it
//! changes while the app is open ([`crate::deck_list_watch::ClusterDecksPoll`],
//! beside the `remotes.toml` poll), and keeps the list here, so
//! [`crate::settings::EndpointSettings::resolve`] can name a cluster deck
//! without reading a file. The app does not edit the file.
//!
//! The list kept here is the one **in force**: the fleet and the selection
//! were resolved against it. Only those two change it (M9b recheck 2): a
//! settings read answers it ([`listed`]) and never reads the file, so a
//! registration the poll has not applied yet cannot reach the window, or
//! make the poll think it already applied it. Each change takes the next
//! [`ClusterDecksUpdate::revision`], which the window orders snapshots and
//! change events by.
//!
//! A cluster deck's id on the desktop's wire is `cluster-<deck id>`
//! ([`endpoint_id`]): the deck's own id, which is unique in the file, under a
//! prefix no ssh row's minted id carries.

use std::sync::RwLock;

use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, default_path};
use dot_agent_deck::daemon_client::Endpoint;
use serde::Serialize;

use crate::settings::EndpointId;

/// The prefix of a cluster deck's [`EndpointId`].
const ID_PREFIX: &str = "cluster-";

/// The event the webview's settings hook takes the cluster decks from when
/// the file changed while the app is open; its payload is the
/// [`ClusterDecksUpdate`] [`set`] answers.
pub(crate) const CLUSTER_DECKS_CHANGED_EVENT: &str = "desktop://cluster-decks-changed";

/// The list in force, and its revision.
struct InForce {
    revision: u64,
    decks: Vec<ClusterDeckEntry>,
}

static DECKS: RwLock<InForce> = RwLock::new(InForce {
    revision: 0,
    decks: Vec::new(),
});

/// The list in force as the webview shows it, with the revision it was put
/// into force at: a later change has a higher one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterDecksUpdate {
    pub revision: u64,
    pub decks: Vec<ClusterDeckDto>,
}

/// A cluster deck as the webview lists it: no path, no key, nothing the
/// webview needs not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClusterDeckDto {
    /// What a selection names it by, [`endpoint_id`].
    pub id: String,
    /// The name it was registered under, which `connect` takes.
    pub name: String,
    /// Its kubeconfig context.
    pub context: String,
    /// Its namespace.
    pub namespace: String,
}

/// `deck`'s id on the desktop's wire.
pub fn endpoint_id(deck: &ClusterDeckEntry) -> Option<EndpointId> {
    EndpointId::parse(&format!("{ID_PREFIX}{}", deck.id)).ok()
}

/// Read the registry as the app starts, before its stored selection goes into
/// force, and put what it holds into force. A file that cannot be read is
/// logged and leaves no cluster deck listed, as an unreadable `remotes.toml`
/// leaves no remote deck; the poll reads it again.
pub fn load_at_start() {
    let decks = match ClusterDecksFile::load(&default_path()) {
        Ok(file) => file.decks,
        Err(error) => {
            eprintln!("desktop decks: the list of decks in clusters could not be read: {error}");
            Vec::new()
        }
    };
    set(decks);
}

/// Put `decks` into force under the next revision, and answer them as the
/// webview shows them.
pub fn set(decks: Vec<ClusterDeckEntry>) -> ClusterDecksUpdate {
    let mut in_force = DECKS.write().unwrap_or_else(|p| p.into_inner());
    in_force.revision += 1;
    in_force.decks = decks;
    update_of(&in_force)
}

/// The list in force now, as the webview shows it.
pub fn listed() -> ClusterDecksUpdate {
    update_of(&DECKS.read().unwrap_or_else(|p| p.into_inner()))
}

fn update_of(in_force: &InForce) -> ClusterDecksUpdate {
    ClusterDecksUpdate {
        revision: in_force.revision,
        decks: in_force.decks.iter().filter_map(dto).collect(),
    }
}

fn dto(deck: &ClusterDeckEntry) -> Option<ClusterDeckDto> {
    Some(ClusterDeckDto {
        id: endpoint_id(deck)?.as_str().to_string(),
        name: deck.name.clone(),
        context: deck.context.clone(),
        namespace: deck.namespace.clone(),
    })
}

/// The list in force now.
pub fn current() -> Vec<ClusterDeckEntry> {
    DECKS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .decks
        .clone()
}

/// The endpoint of the listed cluster deck `id` names, if one does.
pub fn find(id: &EndpointId) -> Option<Endpoint> {
    let deck_id = id.as_str().strip_prefix(ID_PREFIX)?;
    DECKS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .decks
        .iter()
        .find(|deck| deck.id == deck_id)
        .cloned()
        .map(Endpoint::Cluster)
}

/// Every listed cluster deck's endpoint, in file order.
pub fn endpoints() -> Vec<Endpoint> {
    DECKS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .decks
        .iter()
        .cloned()
        .map(Endpoint::Cluster)
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn deck(name: &str, id: &str) -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: "kind-deck".into(),
            namespace: "decks".into(),
        }
    }

    /// The list is process-wide, so the tests that set it take this lock.
    pub(crate) static LIST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_cluster_deck_is_found_by_its_prefixed_id_and_lists_no_path() {
        let _held = LIST.lock().unwrap_or_else(|p| p.into_inner());
        let mut with_config = deck("team", "abcdefgh");
        with_config.kubeconfig = Some("/home/dev/.kube/team".into());
        let before = listed().revision;
        let update = set(vec![with_config.clone(), deck("other", "bcdefghi")]);
        assert!(update.revision > before, "a change takes a later revision");
        assert_eq!(listed(), update);
        let rows = update.decks;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "cluster-abcdefgh");
        assert!(!serde_json::to_string(&rows).unwrap().contains(".kube"));
        let id = EndpointId::parse("cluster-abcdefgh").unwrap();
        assert_eq!(find(&id), Some(Endpoint::Cluster(with_config)));
        assert_eq!(find(&EndpointId::parse("abcdefgh").unwrap()), None);
        assert_eq!(endpoints().len(), 2);
        set(Vec::new());
    }
}

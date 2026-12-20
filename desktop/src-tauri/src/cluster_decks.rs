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
//! ([`endpoint_id_beside`]): the deck's own id, which is unique in the file,
//! under a prefix no ssh row's minted id carries. An ssh row's id can also be
//! written by hand, as any word, so a row can already have that one. The row
//! keeps it, since a stored selection may name it, and the cluster deck is
//! `cluster-<deck id>-2` (or the next free number) beside it.

use std::sync::RwLock;

use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, default_path};
use dot_agent_deck::daemon_client::Endpoint;
use serde::Serialize;

use crate::settings::{EndpointId, EndpointSettings, RemoteEndpointSettings, Selection};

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
    /// What a selection names it by, [`endpoint_id_beside`].
    pub id: String,
    /// The name it was registered under, which `connect` takes.
    pub name: String,
    /// Its kubeconfig context.
    pub context: String,
    /// Its namespace.
    pub namespace: String,
}

/// `deck`'s id on the desktop's wire beside the ssh rows of `endpoints`: the
/// one it is selected by, when it is the selected deck, so the selector shows
/// it as such; else `cluster-<deck id>`, or that with the first number that
/// leaves every ssh row its own id.
pub fn endpoint_id_beside(
    deck: &ClusterDeckEntry,
    endpoints: &EndpointSettings,
) -> Option<EndpointId> {
    if let Selection::One(id) = &endpoints.selection
        && names(id, deck, &endpoints.remote)
    {
        return Some(id.clone());
    }
    let base = format!("{ID_PREFIX}{}", deck.id);
    std::iter::once(base.clone())
        .chain((2u64..).map(|n| format!("{base}-{n}")))
        .map_while(|raw| EndpointId::parse(&raw).ok())
        .find(|id| names(id, deck, &endpoints.remote))
}

/// Whether `id` means `deck`: one of the forms [`endpoint_id_beside`] gives
/// it, and no ssh row's own id.
fn names(id: &EndpointId, deck: &ClusterDeckEntry, rows: &[RemoteEndpointSettings]) -> bool {
    id.as_str()
        .strip_prefix(ID_PREFIX)
        .and_then(|rest| rest.strip_prefix(deck.id.as_str()))
        .is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix('-')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        && rows.iter().all(|row| row.id != *id)
}

/// [`endpoint_id_beside`] with no ssh row.
#[cfg(test)]
pub fn endpoint_id(deck: &ClusterDeckEntry) -> Option<EndpointId> {
    endpoint_id_beside(deck, &EndpointSettings::default())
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
/// webview shows them beside `endpoints`.
pub fn set_beside(
    decks: Vec<ClusterDeckEntry>,
    endpoints: &EndpointSettings,
) -> ClusterDecksUpdate {
    let mut in_force = DECKS.write().unwrap_or_else(|p| p.into_inner());
    in_force.revision += 1;
    in_force.decks = decks;
    update_of(&in_force, endpoints)
}

/// [`set_beside`] with no ssh row, for a caller that shows no window the
/// answer.
pub fn set(decks: Vec<ClusterDeckEntry>) -> ClusterDecksUpdate {
    set_beside(decks, &EndpointSettings::default())
}

/// The list in force now, as the webview shows it beside `endpoints`.
pub fn listed_beside(endpoints: &EndpointSettings) -> ClusterDecksUpdate {
    update_of(&DECKS.read().unwrap_or_else(|p| p.into_inner()), endpoints)
}

/// [`listed_beside`] with no ssh row.
#[cfg(test)]
pub fn listed() -> ClusterDecksUpdate {
    listed_beside(&EndpointSettings::default())
}

/// The same decks under a later revision, when the ssh rows going from
/// `before` to `after` changes the id one of them is listed by; `None` when
/// the window's list still holds.
pub fn relisted(before: &EndpointSettings, after: &EndpointSettings) -> Option<ClusterDecksUpdate> {
    let mut in_force = DECKS.write().unwrap_or_else(|p| p.into_inner());
    if update_of(&in_force, before) == update_of(&in_force, after) {
        return None;
    }
    in_force.revision += 1;
    Some(update_of(&in_force, after))
}

fn update_of(in_force: &InForce, endpoints: &EndpointSettings) -> ClusterDecksUpdate {
    ClusterDecksUpdate {
        revision: in_force.revision,
        decks: in_force
            .decks
            .iter()
            .filter_map(|deck| dto(deck, endpoints))
            .collect(),
    }
}

fn dto(deck: &ClusterDeckEntry, endpoints: &EndpointSettings) -> Option<ClusterDeckDto> {
    Some(ClusterDeckDto {
        id: endpoint_id_beside(deck, endpoints)?.as_str().to_string(),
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

/// The endpoint of the listed cluster deck `id` names beside the ssh `rows`,
/// if one does: an id a row has is that row's.
pub fn find_beside(id: &EndpointId, rows: &[RemoteEndpointSettings]) -> Option<Endpoint> {
    DECKS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .decks
        .iter()
        .find(|deck| names(id, deck, rows))
        .cloned()
        .map(Endpoint::Cluster)
}

/// [`find_beside`] with no ssh row.
#[cfg(test)]
pub fn find(id: &EndpointId) -> Option<Endpoint> {
    find_beside(id, &[])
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

    /// Scenario: remotes.toml holds an SSH deck whose id was written by hand as the very id the app gives a deck in a cluster. The app lists both, under different ids, and the SSH deck keeps its own id and name. Selecting each one connects to that one, and selecting every deck connects to both. After the SSH deck is removed, the cluster deck chosen meanwhile is still the selected one and is listed under the id it was chosen by.
    #[spec::spec("cluster/registry/014")]
    #[test]
    fn registry_014_an_ssh_deck_and_a_cluster_deck_of_one_id_are_both_reachable() {
        use crate::settings::{Selection, load_snapshot_at};
        let _held = LIST.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (settings, remotes) = (
            dir.path().join("desktop.toml"),
            dir.path().join("remotes.toml"),
        );
        std::fs::write(
            &remotes,
            "[[remotes]]\nname = \"box\"\nid = \"cluster-abcdefgh\"\ntype = \"ssh\"\nhost = \"box.example\"\nport = 22\nsocket = \"/run/user/1000/dot-agent-deck-attach.sock\"\nversion = \"0.1.0\"\nadded_at = \"2026-01-01T00:00:00Z\"\n",
        )
        .unwrap();
        let cluster = deck("team", "abcdefgh");
        set(vec![cluster.clone()]);

        let snapshot = load_snapshot_at(&settings, &remotes);
        let mut endpoints = snapshot.settings.endpoints.expect("the SSH deck is read");
        let ssh = endpoints.remote[0].clone();
        assert_eq!(ssh.id.as_str(), "cluster-abcdefgh", "the SSH id is kept");
        let listed = snapshot.cluster_decks[0].id.clone();
        assert_ne!(listed, ssh.id.as_str(), "one id lists two decks");

        endpoints.selection = Selection::One(ssh.id.clone());
        let opened = endpoints.resolve();
        assert_eq!(opened.fallback, None);
        let ssh_endpoint = Endpoint::Remote(ssh.endpoint().expect("it has a socket"));
        assert_eq!(opened.endpoint, ssh_endpoint, "the SSH deck was selected");
        endpoints.selection = Selection::One(EndpointId::parse(&listed).unwrap());
        assert_eq!(
            endpoints.resolve().endpoint,
            Endpoint::Cluster(cluster.clone())
        );
        let chosen = endpoints.clone();
        endpoints.selection = Selection::All;
        let every = endpoints.connectable_endpoints();
        assert!(every.contains(&ssh_endpoint), "{every:?}");
        assert!(every.contains(&Endpoint::Cluster(cluster.clone())));

        std::fs::write(&remotes, "").unwrap();
        std::fs::write(
            &settings,
            format!(
                "version = 1\n[endpoints]\nselection = \"{}\"\n",
                chosen.selection.as_token()
            ),
        )
        .unwrap();
        let snapshot = load_snapshot_at(&settings, &remotes);
        let endpoints = snapshot.settings.endpoints.expect("the selection is read");
        assert_eq!(endpoints.resolve().endpoint, Endpoint::Cluster(cluster));
        assert_eq!(snapshot.cluster_decks[0].id, listed);
        set(Vec::new());
    }
}

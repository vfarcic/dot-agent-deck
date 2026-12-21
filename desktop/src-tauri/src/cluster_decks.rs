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
//! A selection names a cluster deck by a [`ClusterDeckId`],
//! `cluster:<deck id>`. An ssh row's id is an [`crate::settings::EndpointId`],
//! which holds no `:`, so a stored choice of one is never read as a choice of
//! the other, whatever rows come and go.

use std::sync::RwLock;

use dot_agent_deck::cluster_link::is_deck_id;
use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile, default_path};
use dot_agent_deck::daemon_client::Endpoint;
use serde::Serialize;

/// What starts a [`ClusterDeckId`]'s token.
const ID_PREFIX: &str = "cluster:";

/// What a selection names a deck in a cluster by: `cluster:<deck id>`, the
/// deck id being the one the file holds it under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterDeckId(String);

impl ClusterDeckId {
    /// The one `deck` is named by.
    pub fn of(deck: &ClusterDeckEntry) -> Self {
        Self(format!("{ID_PREFIX}{}", deck.id))
    }

    /// `token` as one; `None` when it has another form.
    pub fn parse(token: &str) -> Option<Self> {
        token
            .strip_prefix(ID_PREFIX)
            .is_some_and(is_deck_id)
            .then(|| Self(token.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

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
    /// What a selection names it by, its [`ClusterDeckId`].
    pub id: String,
    /// The name it was registered under, which `connect` takes.
    pub name: String,
    /// Its kubeconfig context.
    pub context: String,
    /// Its namespace.
    pub namespace: String,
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
        decks: in_force
            .decks
            .iter()
            .map(|deck| ClusterDeckDto {
                id: ClusterDeckId::of(deck).0,
                // PRD #2662 M9b audit F2: shown as every deck list shows a
                // field; kubectl is given the entry itself (`current`).
                name: dot_agent_deck::deck_list::shown_field(&deck.name),
                context: dot_agent_deck::deck_list::shown_field(&deck.context),
                namespace: dot_agent_deck::deck_list::shown_field(&deck.namespace),
            })
            .collect(),
    }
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
pub fn find(id: &ClusterDeckId) -> Option<Endpoint> {
    DECKS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .decks
        .iter()
        .find(|deck| ClusterDeckId::of(deck) == *id)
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
        assert_eq!(rows[0].id, "cluster:abcdefgh");
        assert!(!serde_json::to_string(&rows).unwrap().contains(".kube"));
        let id = ClusterDeckId::parse("cluster:abcdefgh").unwrap();
        assert_eq!(find(&id), Some(Endpoint::Cluster(with_config)));
        for other in [
            "abcdefgh",
            "cluster-abcdefgh",
            "cluster:",
            "cluster:abcdefgh-2",
        ] {
            assert_eq!(ClusterDeckId::parse(other), None, "{other}");
        }
        assert!(crate::settings::EndpointId::parse(id.as_str()).is_err());
        assert_eq!(endpoints().len(), 2);
        set(Vec::new());
    }

    /// `remotes.toml` with one SSH row of that name and id.
    fn ssh_row(name: &str, id: &str) -> String {
        format!(
            "[[remotes]]\nname = \"{name}\"\nid = \"{id}\"\ntype = \"ssh\"\nhost = \"box.example\"\nport = 22\nsocket = \"/run/user/1000/dot-agent-deck-attach.sock\"\nversion = \"0.1.0\"\nadded_at = \"2026-01-01T00:00:00Z\"\n"
        )
    }

    /// What the app resolves to when it starts over the two files, with the
    /// stored selection `token`.
    fn restarted(
        dir: &std::path::Path,
        remotes: &str,
        token: &str,
    ) -> (
        crate::settings::EndpointSettings,
        crate::settings::ResolvedEndpoint,
    ) {
        let (settings, list) = (dir.join("desktop.toml"), dir.join("remotes.toml"));
        std::fs::write(&list, remotes).unwrap();
        std::fs::write(
            &settings,
            format!("version = 1\n[endpoints]\nselection = \"{token}\"\n"),
        )
        .unwrap();
        let endpoints = crate::settings::load_snapshot_at(&settings, &list)
            .settings
            .endpoints
            .expect("the selection is read");
        assert_eq!(endpoints.selection.as_token(), token, "the choice is kept");
        let resolved = endpoints.resolve();
        (endpoints, resolved)
    }

    /// Scenario: A deck in a cluster is chosen and saved, and an SSH deck is written into remotes.toml by hand under an id that looks like the cluster deck's, before or after. Whatever order they came in, the app lists both, opens each when it is the one chosen, and connects to both under All daemons; after a restart each saved choice opens its own deck.
    #[spec::spec("cluster/registry/014")]
    #[test]
    fn registry_014_an_ssh_deck_and_a_cluster_deck_are_never_taken_for_each_other() {
        let _held = LIST.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let cluster = deck("team", "abcdefgh");
        let listed = set(vec![cluster.clone()]).decks[0].id.clone();
        for ssh_id in ["cluster-abcdefgh", "cluster-abcdefgh-2", "abcdefgh"] {
            let rows = ssh_row("box", ssh_id);
            let (endpoints, opened) = restarted(dir.path(), &rows, &listed);
            assert_eq!(
                opened.endpoint,
                Endpoint::Cluster(cluster.clone()),
                "{ssh_id}"
            );
            assert_eq!(opened.fallback, None);
            let ssh = endpoints.remote[0].clone();
            assert_eq!(ssh.id.as_str(), ssh_id, "the SSH deck keeps its id");
            let ssh_endpoint = Endpoint::Remote(ssh.endpoint().expect("it has a socket"));
            assert_eq!(super::listed().decks[0].id, listed, "and so does the other");

            let (_, opened) = restarted(dir.path(), &rows, ssh_id);
            assert_eq!(opened.endpoint, ssh_endpoint, "{ssh_id}");
            let (every, _) = restarted(dir.path(), &rows, "all");
            let every = every.connectable_endpoints();
            assert!(every.contains(&ssh_endpoint), "{every:?}");
            assert!(every.contains(&Endpoint::Cluster(cluster.clone())));
        }
        set(Vec::new());
    }

    /// Scenario: A deck in a cluster is chosen and saved, then removed from the list, and an SSH deck has an id that looks like the removed deck's. The app falls back to the local daemon and says the chosen one is no longer configured, as it does for a removed SSH deck; it opens no other deck. An SSH deck removed beside a cluster deck falls back the same way.
    #[spec::spec("cluster/registry/015")]
    #[test]
    fn registry_015_a_chosen_deck_that_is_gone_never_becomes_another() {
        let _held = LIST.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let listed = set(vec![deck("team", "abcdefgh")]).decks[0].id.clone();
        set(Vec::new());
        for rows in [String::new(), ssh_row("box", "cluster-abcdefgh")] {
            let (_, opened) = restarted(dir.path(), &rows, &listed);
            assert_eq!(
                opened.endpoint,
                crate::local_deck::local_endpoint(),
                "{rows}"
            );
            let why = opened.fallback.expect("it says so").to_string();
            assert!(why.contains("is no longer configured"), "{why}");
        }
        set(vec![deck("team", "abcdefgh")]);
        let (_, opened) = restarted(dir.path(), "", "cluster-abcdefgh");
        assert_eq!(opened.endpoint, crate::local_deck::local_endpoint());
        assert!(opened.fallback.is_some());
        set(Vec::new());
    }
}

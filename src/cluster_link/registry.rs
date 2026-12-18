//! PRD #2662 M9b: `cluster-decks.toml`, the decks in clusters this computer
//! reaches.
//!
//! One `[[deck]]` row per deck: the name the user knows it by, its deck id,
//! and how `kubectl` reaches its cluster (a kubeconfig, a context and a
//! namespace). It is a file of its own, beside `remotes.toml`, because an
//! older build fails on an unknown row there, or drops it when it saves. A
//! name is unique across both files, so `connect <name>` and the desktop's
//! deck list each mean one deck by it.
//!
//! No row holds key material: the link's keys stay in the cluster, and the
//! client reads its own from there on each connect.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::remote::RemoteConfigError;

/// The file's name, beside `remotes.toml`.
pub const FILE_NAME: &str = "cluster-decks.toml";

/// Where the file is: `$DOT_AGENT_DECK_CLUSTER_DECKS` when set, else beside
/// the remotes file in the configuration directory.
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("DOT_AGENT_DECK_CLUSTER_DECKS").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    crate::config::config_dir().join(FILE_NAME)
}

/// One deck in a cluster.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClusterDeckEntry {
    /// The name the user gave the deck at install.
    pub name: String,
    /// The deck id `prepare` drew: eight base-32 characters.
    pub id: String,
    /// The kubeconfig `kubectl` reads; `kubectl`'s own default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig: Option<PathBuf>,
    /// The kubeconfig context of the deck's cluster.
    pub context: String,
    /// The deck's namespace.
    pub namespace: String,
}

impl ClusterDeckEntry {
    /// Refuse a row that could not name a deck, or whose values would reach
    /// `kubectl` as something other than the value they are.
    pub fn validate(&self) -> Result<(), String> {
        if !super::is_deck_id(&self.id) {
            return Err(format!(
                "deck {:?} has the id {:?}, which is not a deck id (eight characters, a-z and 2-7)",
                self.name, self.id
            ));
        }
        if !is_valid_name(&self.name) {
            return Err(format!(
                "{:?} is not a deck name: use letters, digits, '-', '_' and '.', starting with a letter or digit",
                self.name
            ));
        }
        if !is_dns_label(&self.namespace) {
            return Err(format!(
                "deck {:?}: {:?} is not a Kubernetes namespace name",
                self.name, self.namespace
            ));
        }
        if self.context.is_empty() || self.context.chars().any(char::is_control) {
            return Err(format!(
                "deck {:?}: the context is empty or holds a control character",
                self.name
            ));
        }
        if let Some(kubeconfig) = &self.kubeconfig
            && kubeconfig.as_os_str().is_empty()
        {
            return Err(format!(
                "deck {:?}: the kubeconfig path is empty",
                self.name
            ));
        }
        Ok(())
    }
}

/// A deck name: what `connect <name>` takes and the deck list shows.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A DNS label, as Kubernetes names a namespace.
pub fn is_dns_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

/// The file's content.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterDecksFile {
    #[serde(default, rename = "deck")]
    pub decks: Vec<ClusterDeckEntry>,
}

impl ClusterDecksFile {
    /// Read the file at `path`; a missing file is an empty list. A row that
    /// does not validate makes the whole read fail, naming it.
    pub fn load(path: &Path) -> Result<Self, RemoteConfigError> {
        let Some(contents) = crate::deck_list::read_registry(path)? else {
            return Ok(Self::default());
        };
        let file: Self = toml::from_str(&contents).map_err(|source| RemoteConfigError::Parse {
            path: path.display().to_string(),
            source,
        })?;
        for deck in &file.decks {
            deck.validate()
                .map_err(|reason| RemoteConfigError::Unwritable {
                    path: path.display().to_string(),
                    reason,
                })?;
        }
        Ok(file)
    }

    /// Replace the file at `path` with this list, atomically.
    pub fn save(&self, path: &Path) -> Result<(), RemoteConfigError> {
        let contents = toml::to_string_pretty(self)?;
        crate::deck_list::write_atomic(path, &contents)
    }

    /// The deck named `name`.
    pub fn find(&self, name: &str) -> Option<&ClusterDeckEntry> {
        self.decks.iter().find(|deck| deck.name == name)
    }
}

/// Add `entry` to the file at `path`, refusing a name either file already
/// holds (`remotes` is the remotes file's path).
pub fn add(path: &Path, remotes: &Path, entry: ClusterDeckEntry) -> Result<(), String> {
    entry.validate()?;
    let remote_names = crate::remote::RemotesFile::load(remotes).map_err(|e| e.to_string())?;
    if remote_names.remotes.iter().any(|r| r.name == entry.name) {
        return Err(format!(
            "a remote named {:?} already exists in {}; names are unique across remotes and cluster decks",
            entry.name,
            remotes.display()
        ));
    }
    let mut file = ClusterDecksFile::load(path).map_err(|e| e.to_string())?;
    if file.find(&entry.name).is_some() {
        return Err(format!(
            "a cluster deck named {:?} already exists",
            entry.name
        ));
    }
    if let Some(same) = file.decks.iter().find(|deck| deck.id == entry.id) {
        return Err(format!(
            "deck {} is already registered, as {:?}",
            entry.id, same.name
        ));
    }
    file.decks.push(entry);
    file.save(path).map_err(|e| e.to_string())
}

/// Remove the deck named `name` from the file at `path`. Whether it was
/// there.
pub fn remove(path: &Path, name: &str) -> Result<bool, String> {
    let mut file = ClusterDecksFile::load(path).map_err(|e| e.to_string())?;
    let before = file.decks.len();
    file.decks.retain(|deck| deck.name != name);
    if file.decks.len() == before {
        return Ok(false);
    }
    file.save(path).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn entry(name: &str, id: &str) -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: "kind-substrate".into(),
            namespace: "team-a".into(),
        }
    }

    /// Scenario: Register a cluster deck, read the file back, and remove it; then try to register a deck whose name a remote already uses, a second deck with the same id, and rows with a bad id, namespace or name. The first round trips; each of the others is refused with the reason and leaves the file as it was.
    #[spec("cluster/registry/001")]
    #[test]
    fn registry_001_cluster_decks_are_registered_by_unique_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let remotes = dir.path().join("remotes.toml");
        std::fs::write(
            &remotes,
            "[[remotes]]\nname = \"box\"\ntype = \"ssh\"\nhost = \"box.example\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-01-01T00:00:00Z\"\n",
        )
        .unwrap();

        add(&path, &remotes, entry("team-deck", "k7m2q4xa")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[deck]]"), "{text}");
        let file = ClusterDecksFile::load(&path).unwrap();
        assert_eq!(
            file.find("team-deck"),
            Some(&entry("team-deck", "k7m2q4xa"))
        );

        let err = add(&path, &remotes, entry("box", "abcdefgh")).unwrap_err();
        assert!(
            err.contains("unique across remotes and cluster decks"),
            "{err}"
        );
        let err = add(&path, &remotes, entry("team-deck", "abcdefgh")).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        let err = add(&path, &remotes, entry("other", "k7m2q4xa")).unwrap_err();
        assert!(
            err.contains("already registered, as \"team-deck\""),
            "{err}"
        );
        let err = add(&path, &remotes, entry("other", "K7M2Q4XA")).unwrap_err();
        assert!(err.contains("not a deck id"), "{err}");
        let mut bad = entry("other", "abcdefgh");
        bad.namespace = "--all-namespaces".into();
        assert!(add(&path, &remotes, bad).unwrap_err().contains("namespace"));
        assert!(
            add(&path, &remotes, entry("-x", "abcdefgh"))
                .unwrap_err()
                .contains("deck name")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

        assert!(remove(&path, "team-deck").unwrap());
        assert!(!remove(&path, "team-deck").unwrap());
        assert!(ClusterDecksFile::load(&path).unwrap().decks.is_empty());
    }
}

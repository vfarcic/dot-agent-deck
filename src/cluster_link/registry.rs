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

use crate::deck_list::shown_field;
use crate::remote::RemoteConfigError;

/// The file's name, beside `remotes.toml`.
pub const FILE_NAME: &str = "cluster-decks.toml";

/// Where the file is: [`path_beside`] the remotes file
/// ([`crate::remote::default_remotes_path`]).
pub fn default_path() -> PathBuf {
    path_beside(&crate::remote::default_remotes_path())
}

/// Where the file is for the remotes file at `remotes`:
/// `$DOT_AGENT_DECK_CLUSTER_DECKS` when set, else beside it. Every writer of
/// either file finds the other through this, so the name check
/// ([`name_holder`]) reads the pair that belongs together.
pub fn path_beside(remotes: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os("DOT_AGENT_DECK_CLUSTER_DECKS").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    remotes
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(FILE_NAME)
}

/// Which of the two lists holds a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameHolder {
    /// A remote (ssh) deck in `remotes.toml`.
    Remote,
    /// A deck in a cluster in `cluster-decks.toml`.
    ClusterDeck,
}

/// PRD #2662 M9b review P2-3: THE name check, which every write that gives a
/// deck a name runs, in both lists: `remote add` and `remote add
/// --kubernetes`, the desktop's add and rename, and the desktop's check while
/// a name is typed. A name is unique across `remotes` and the cluster decks
/// file beside it ([`path_beside`]), so `connect <name>` and the deck lists
/// each mean one deck by it. Answers the list that holds `name`, if one does.
pub fn name_holder(remotes: &Path, name: &str) -> Result<Option<NameHolder>, RemoteConfigError> {
    if crate::remote::RemotesFile::load(remotes)?
        .remotes
        .iter()
        .any(|remote| remote.name == name)
    {
        return Ok(Some(NameHolder::Remote));
    }
    Ok(ClusterDecksFile::load(&path_beside(remotes))?
        .find(name)
        .map(|_| NameHolder::ClusterDeck))
}

/// The names the cluster decks beside `remotes` hold, for a caller that
/// derives a free name rather than checking one.
pub fn cluster_deck_names(remotes: &Path) -> Result<Vec<String>, RemoteConfigError> {
    Ok(ClusterDecksFile::load(&path_beside(remotes))?
        .decks
        .into_iter()
        .map(|deck| deck.name)
        .collect())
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

/// Whether `value`, or one of its `/`-separated parts, is as a whole a
/// known token ([`crate::substrate::settings::is_credential_token`], the
/// token rule every check shares). One that only holds a token inside a
/// longer value is not: the list keeps it and shows it hidden.
fn is_a_credential(value: &str) -> bool {
    value
        .split('/')
        .any(|part| crate::substrate::settings::is_credential_token(part.trim()))
}

impl ClusterDeckEntry {
    /// Refuse a row that could not name a deck, whose values would reach
    /// `kubectl` as something other than the value they are, or one of whose
    /// values is a credential pasted into the wrong field ([`is_a_credential`]).
    /// A value that only holds one is kept as written and shown hidden
    /// (M9b recheck 7). A refusal names the field, never its value:
    /// the value may be that credential (PRD #2662 M9b audit L2).
    pub fn validate(&self) -> Result<(), String> {
        let mut fields = vec![
            ("deck name", self.name.as_str()),
            ("deck id", self.id.as_str()),
            ("namespace", self.namespace.as_str()),
            ("context", self.context.as_str()),
        ];
        let kubeconfig = self
            .kubeconfig
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        if let Some(path) = &kubeconfig {
            fields.push(("kubeconfig path", path.as_str()));
        }
        if let Some((field, _)) = fields.iter().find(|(_, value)| is_a_credential(value)) {
            return Err(format!(
                "the {field} looks like a credential (a token or a key), which no deck setting holds: give the {field} itself"
            ));
        }
        if !is_valid_name(&self.name) {
            return Err(
                "the deck name is not a deck name: use letters, digits, '-', '_' and '.', starting with a letter or digit, at most 63 characters"
                    .into(),
            );
        }
        if !super::is_deck_id(&self.id) {
            return Err(format!(
                "deck {}: the deck id is not a deck id (eight characters, a-z and 2-7)",
                shown_field(&self.name)
            ));
        }
        if !is_dns_label(&self.namespace) {
            return Err(format!(
                "deck {}: the namespace is not a Kubernetes namespace name",
                shown_field(&self.name)
            ));
        }
        if self.context.is_empty() || self.context.chars().any(char::is_control) {
            return Err(format!(
                "deck {}: the context is empty or holds a control character",
                shown_field(&self.name)
            ));
        }
        if kubeconfig.is_some_and(|path| path.is_empty()) {
            return Err(format!(
                "deck {}: the kubeconfig path is empty",
                shown_field(&self.name)
            ));
        }
        Ok(())
    }
}

impl ClusterDeckEntry {
    /// What `remote add --kubernetes` prints once the deck is registered.
    pub fn added_line(&self) -> String {
        format!(
            "Added {} (deck {}, context {}, namespace {}). Open it with `dot-agent-deck connect {}`.",
            shown_field(&self.name),
            self.id,
            shown_field(&self.context),
            shown_field(&self.namespace),
            shown_field(&self.name)
        )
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
    /// does not validate, or that has the name or the deck id of a row before
    /// it, makes the whole read fail, naming it: each would mean two decks.
    /// Every failure is [`RemoteConfigError::ClusterDecks`], so whoever
    /// reports it names this file rather than `remotes.toml`.
    pub fn load(path: &Path) -> Result<Self, RemoteConfigError> {
        let failed = |reason: String| RemoteConfigError::ClusterDecks {
            path: crate::deck_list::shown_path(path),
            reason,
        };
        let contents = crate::deck_list::read_registry(path).map_err(|error| {
            failed(match error {
                RemoteConfigError::Io { source, .. } => source.to_string(),
                other => other.to_string(),
            })
        })?;
        let Some(contents) = contents else {
            return Ok(Self::default());
        };
        let file: Self = toml::from_str(&contents)
            .map_err(|error| failed(crate::deck_list::describe_parse_error(&contents, &error)))?;
        for (row, deck) in file.decks.iter().enumerate() {
            let refused = |reason: String| failed(format!("row {}: {reason}", row + 1));
            deck.validate().map_err(refused)?;
            for (earlier, other) in file.decks[..row].iter().enumerate() {
                let shared = if other.name == deck.name {
                    format!("the name {}", shown_field(&deck.name))
                } else if other.id == deck.id {
                    format!("the deck id {}", deck.id)
                } else {
                    continue;
                };
                return Err(refused(format!(
                    "{shared} is already row {}'s: give each deck a name and a deck id of its own, or remove one of the rows",
                    earlier + 1
                )));
            }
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

/// Add `entry` to the cluster decks file beside `remotes` ([`path_beside`]),
/// refusing a name either list already holds ([`name_holder`]). The check
/// and the write hold the deck list's edit lock
/// ([`crate::deck_list::while_locked`]), which the remote decks' writers
/// hold for theirs.
pub fn add(remotes: &Path, entry: ClusterDeckEntry) -> Result<(), String> {
    entry.validate()?;
    crate::deck_list::while_locked(remotes, || add_locked(remotes, entry))
        .map_err(|e| e.to_string())?
}

fn add_locked(remotes: &Path, entry: ClusterDeckEntry) -> Result<(), String> {
    match name_holder(remotes, &entry.name).map_err(|e| e.to_string())? {
        Some(NameHolder::Remote) => {
            return Err(format!(
                "a remote deck is already named {}: names are unique across remote decks and decks in clusters",
                shown_field(&entry.name)
            ));
        }
        Some(NameHolder::ClusterDeck) => {
            return Err(format!(
                "a deck in a cluster is already named {}",
                shown_field(&entry.name)
            ));
        }
        None => {}
    }
    let path = path_beside(remotes);
    let mut file = ClusterDecksFile::load(&path).map_err(|e| e.to_string())?;
    if let Some(same) = file.decks.iter().find(|deck| deck.id == entry.id) {
        return Err(format!(
            "deck {} is already registered, as \"{}\"",
            entry.id,
            shown_field(&same.name)
        ));
    }
    file.decks.push(entry);
    file.save(&path).map_err(|e| e.to_string())
}

/// Remove the deck named `name` from the cluster decks file beside
/// `remotes`, under the deck list's edit lock, as [`add`]. Whether it was
/// there.
pub fn remove(remotes: &Path, name: &str) -> Result<bool, String> {
    crate::deck_list::while_locked(remotes, || {
        let path = path_beside(remotes);
        let mut file = ClusterDecksFile::load(&path).map_err(|e| e.to_string())?;
        let before = file.decks.len();
        file.decks.retain(|deck| deck.name != name);
        if file.decks.len() == before {
            return Ok(false);
        }
        file.save(&path).map_err(|e| e.to_string())?;
        Ok(true)
    })
    .map_err(|e| e.to_string())?
}

/// Whether `a` and `b` are one deck in one place: the same id, reached
/// through the same kubeconfig, context and namespace. A name can be given to
/// another deck, so it does not tell.
fn same_deck(a: &ClusterDeckEntry, b: &ClusterDeckEntry) -> bool {
    a.id == b.id
        && a.kubeconfig == b.kubeconfig
        && a.context == b.context
        && a.namespace == b.namespace
}

/// Remove `entry`'s own row from the cluster decks file beside `remotes`, as
/// [`remove`] does by name: a row that took its name since, or one of its id
/// that now names another place, is another deck's and stays. Whether no row
/// has its id any more.
pub fn remove_entry(remotes: &Path, entry: &ClusterDeckEntry) -> Result<bool, String> {
    crate::deck_list::while_locked(remotes, || {
        let path = path_beside(remotes);
        let mut file = ClusterDecksFile::load(&path).map_err(|e| e.to_string())?;
        let before = file.decks.len();
        file.decks.retain(|deck| !same_deck(deck, entry));
        if file.decks.len() != before {
            file.save(&path).map_err(|e| e.to_string())?;
        }
        Ok(!file.decks.iter().any(|deck| deck.id == entry.id))
    })
    .map_err(|e| e.to_string())?
}

/// Whether every one of `entries` is on the list beside `remotes` exactly as
/// given.
pub fn holds(remotes: &Path, entries: &[ClusterDeckEntry]) -> Result<bool, String> {
    let file = ClusterDecksFile::load(&path_beside(remotes)).map_err(|e| e.to_string())?;
    Ok(entries.iter().all(|entry| file.decks.contains(entry)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// PRD #2662 M9b (recheck 7): what registering a deck prints, and why a
    /// registration or a list is refused, show each field as the deck list
    /// does. The values are kept as written.
    #[test]
    fn registering_a_deck_never_prints_a_field_the_list_hides() {
        let token = format!("ghp_{}", "F".repeat(36));
        let entry = |name: &str, id: &str, context: &str| ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: context.into(),
            namespace: "team-a".into(),
        };
        let named = format!("{token}.prod");
        let hidden = crate::deck_list::HIDDEN_CREDENTIAL;
        let line = entry("team", "abcdefgh", &named).added_line();
        assert!(line.contains(&format!("context {hidden}")), "{line}");
        assert!(!line.contains(&token), "{line}");
        let line = entry("team", "abcdefgh", "ctx-\u{202e}evil").added_line();
        assert!(line.contains("ctx-\\u{202e}evil"), "{line}");

        let dir = crate::test_temp::tempdir().unwrap();
        let remotes = dir.path().join("remotes.toml");
        add(&remotes, entry(&named, "abcdefgh", "one")).expect("registered as written");
        let mut said = vec![
            entry(&named, "abcdefgh", "one").added_line(),
            add(&remotes, entry(&named, "bcdefghi", "two")).expect_err("the name is taken"),
            add(&remotes, entry("other", "abcdefgh", "two")).expect_err("the id is taken"),
            entry(&named, "not-an-id", "one")
                .validate()
                .expect_err("a bad id"),
        ];
        let path = path_beside(&remotes);
        let twice = std::fs::read_to_string(&path).unwrap().repeat(2);
        std::fs::write(&path, twice).unwrap();
        said.push(
            ClusterDecksFile::load(&path)
                .expect_err("one name on two rows")
                .to_string(),
        );
        for line in said {
            assert!(line.contains(hidden) && !line.contains(&token), "{line}");
        }
    }

    fn entry(name: &str, id: &str) -> ClusterDeckEntry {
        ClusterDeckEntry {
            name: name.into(),
            id: id.into(),
            kubeconfig: None,
            context: "kind-substrate".into(),
            namespace: "team-a".into(),
        }
    }

    fn remotes_with_box(dir: &Path) -> PathBuf {
        let remotes = dir.join("remotes.toml");
        std::fs::write(
            &remotes,
            "[[remotes]]\nname = \"box\"\ntype = \"ssh\"\nhost = \"box.example\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-01-01T00:00:00Z\"\n",
        )
        .unwrap();
        remotes
    }

    /// Scenario: Register a cluster deck, read the file back, and remove it; then try to register a deck whose name a remote already uses, a second deck with the same id, and rows with a bad id, namespace or name. The first round trips; each of the others is refused with the reason and leaves the file as it was.
    #[spec("cluster/registry/001")]
    #[test]
    fn registry_001_cluster_decks_are_registered_by_unique_name() {
        let dir = tempfile::tempdir().unwrap();
        let remotes = remotes_with_box(dir.path());
        let path = path_beside(&remotes);
        assert_eq!(path, dir.path().join(FILE_NAME));

        add(&remotes, entry("team-deck", "k7m2q4xa")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[deck]]"), "{text}");
        let file = ClusterDecksFile::load(&path).unwrap();
        assert_eq!(
            file.find("team-deck"),
            Some(&entry("team-deck", "k7m2q4xa"))
        );

        let err = add(&remotes, entry("box", "abcdefgh")).unwrap_err();
        assert!(
            err.contains("unique across remote decks and decks in clusters"),
            "{err}"
        );
        let err = add(&remotes, entry("team-deck", "abcdefgh")).unwrap_err();
        assert!(err.contains("already named team-deck"), "{err}");
        let err = add(&remotes, entry("other", "k7m2q4xa")).unwrap_err();
        assert!(
            err.contains("already registered, as \"team-deck\""),
            "{err}"
        );
        let err = add(&remotes, entry("other", "K7M2Q4XA")).unwrap_err();
        assert!(err.contains("not a deck id"), "{err}");
        let mut bad = entry("other", "abcdefgh");
        bad.namespace = "--all-namespaces".into();
        assert!(add(&remotes, bad).unwrap_err().contains("namespace"));
        assert!(
            add(&remotes, entry("-x", "abcdefgh"))
                .unwrap_err()
                .contains("deck name")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

        assert!(remove(&remotes, "team-deck").unwrap());
        assert!(!remove(&remotes, "team-deck").unwrap());
        assert!(ClusterDecksFile::load(&path).unwrap().decks.is_empty());
    }

    /// Scenario: Edit cluster-decks.toml by hand so that two rows have one name, then so that two rows have one deck id, and read the list. Each time the list is refused naming the file, the two rows and what they share, as any other mistake in it is, and nothing can be registered beside it; with the mistake corrected the list reads again.
    #[spec("cluster/registry/013")]
    #[test]
    fn registry_013_a_hand_edited_file_cannot_hold_one_deck_twice() {
        let dir = tempfile::tempdir().unwrap();
        let remotes = remotes_with_box(dir.path());
        let path = path_beside(&remotes);
        let written = |decks: &[ClusterDeckEntry]| {
            let file = ClusterDecksFile {
                decks: decks.to_vec(),
            };
            std::fs::write(&path, toml::to_string_pretty(&file).unwrap()).unwrap();
        };
        let (first, other) = (entry("other", "bbbbbbbb"), entry("team", "aaaaaaaa"));
        for (twice, shared) in [
            (entry("team", "cccccccc"), "the name team"),
            (entry("again", "aaaaaaaa"), "the deck id aaaaaaaa"),
        ] {
            written(&[first.clone(), other.clone(), twice]);
            let err = ClusterDecksFile::load(&path).unwrap_err().to_string();
            assert!(err.contains(&path.display().to_string()), "{err}");
            assert!(err.contains("row 3") && err.contains("row 2"), "{err}");
            assert!(err.contains(shared), "{err}");
            let err = add(&remotes, entry("new", "dddddddd")).unwrap_err();
            assert!(err.contains(shared), "{err}");
        }
        written(&[first, other]);
        assert_eq!(ClusterDecksFile::load(&path).unwrap().decks.len(), 2);
    }

    /// Scenario: Break cluster-decks.toml by hand in the ways a person does: a line that is not TOML, a key twice, a value of the wrong type, a missing key. Reading the list names the file, the line and column and the kind of mistake each time, and repeats nothing the file says, also when the line holds a secret, control characters or a very long value.
    #[spec("cluster/registry/016")]
    #[test]
    fn registry_016_a_broken_file_is_reported_without_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_beside(&dir.path().join("remotes.toml"));
        let secret = format!("fabricated-secret {}", "long ".repeat(2000));
        for (text, at, kind) in [
            (
                format!("[[deck]]\nname = \"{secret}\u{1b}[2J\u{202e}\n"),
                "line 2, column ",
                "not valid TOML",
            ),
            (
                format!("[[deck]]\nname = \"team\"\nname = \"{secret}\"\n"),
                "line 3, column 1",
                "a key is there twice",
            ),
            (
                format!("[[deck]]\nname = [\"{secret}\"]\n"),
                "line 2, column 8",
                "a value has the wrong type",
            ),
            (
                format!("deck = \"{secret}\"\n"),
                "line 1, column 8",
                "a value has the wrong type",
            ),
            (
                format!("[[deck]]\nname = \"team\"\ncontext = \"{secret}\"\n"),
                "line 1, column 1",
                "a required key is missing",
            ),
        ] {
            std::fs::write(&path, &text).unwrap();
            let error = ClusterDecksFile::load(&path).unwrap_err();
            for shown in [error.to_string(), format!("{error:?}")] {
                assert!(shown.contains(FILE_NAME), "{shown}");
                assert!(shown.contains(at), "{at}: {shown}");
                assert!(shown.contains(kind), "{kind}: {shown}");
                assert!(!shown.contains("fabricated-secret"), "{shown}");
                assert!(!shown.chars().any(char::is_control), "{shown}");
                assert!(shown.len() < 1000, "{} bytes", shown.len());
            }
        }
    }

    /// Scenario: Two writers race to give the name team to a deck: one adds a remote deck named team through the shared deck-list writer while the other registers a deck in a cluster named team, beside a long list of other cluster decks. Exactly one of them succeeds, the other is refused for the name, and only one of the two lists holds team; repeated many times.
    #[spec("cluster/registry/005")]
    #[test]
    fn registry_005_two_writers_cannot_both_take_one_name() {
        for round in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let remotes = remotes_with_box(dir.path());
            let mut file = ClusterDecksFile::default();
            for n in 0..2500usize {
                // `z` and seven base-32 digits of n: a deck id none of the
                // writers' own decks has.
                let id: String = std::iter::once('z')
                    .chain((0..7).rev().map(|place| {
                        b"abcdefghijklmnopqrstuvwxyz234567"[(n >> (5 * place)) & 31] as char
                    }))
                    .collect();
                file.decks.push(entry(&format!("deck-{n}"), &id));
            }
            file.save(&path_beside(&remotes)).unwrap();
            let row = crate::remote::RemoteEntry {
                name: "team".into(),
                ..crate::remote::RemotesFile::load(&remotes).unwrap().remotes[0].clone()
            };
            let start = std::sync::Arc::new(std::sync::Barrier::new(2));
            let ssh = std::thread::spawn({
                let (remotes, start) = (remotes.clone(), std::sync::Arc::clone(&start));
                move || {
                    start.wait();
                    crate::deck_list::add(&remotes, row).is_ok()
                }
            });
            let cluster = std::thread::spawn({
                let (remotes, start) = (remotes.clone(), std::sync::Arc::clone(&start));
                move || {
                    start.wait();
                    add(&remotes, entry("team", "abcdefgh")).is_ok()
                }
            });
            let (ssh, cluster) = (ssh.join().unwrap(), cluster.join().unwrap());
            assert!(
                ssh != cluster,
                "round {round}: exactly one writer took the name"
            );
            let in_remotes = crate::remote::RemotesFile::load(&remotes)
                .unwrap()
                .remotes
                .iter()
                .any(|r| r.name == "team");
            let in_clusters = ClusterDecksFile::load(&path_beside(&remotes))
                .unwrap()
                .find("team")
                .is_some();
            assert_eq!((in_remotes, in_clusters), (ssh, cluster), "round {round}");
        }
    }

    /// Scenario: The list of decks in clusters is malformed. A remote deck added through the shared deck-list writer (which `remote add` uses), a remote deck renamed through the shared rename helper (which the desktop uses), and a deck in a cluster registered are each refused with a message that names the cluster decks file and its path, not the remotes file, which is left as it was.
    #[spec("cluster/registry/012")]
    #[test]
    fn registry_012_a_malformed_cluster_file_is_named_in_the_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let remotes = remotes_with_box(dir.path());
        let before = std::fs::read_to_string(&remotes).unwrap();
        std::fs::write(path_beside(&remotes), "this is = = not toml\n").unwrap();
        let names_the_file = |message: String| {
            assert!(
                message.contains("Cannot read the cluster decks file at")
                    && message.contains(FILE_NAME),
                "{message}"
            );
            assert!(!message.contains("remotes file"), "{message}");
        };
        let row = crate::remote::RemoteEntry {
            name: "fresh".into(),
            ..crate::remote::RemotesFile::load(&remotes).unwrap().remotes[0].clone()
        };
        names_the_file(
            crate::deck_list::add(&remotes, row)
                .unwrap_err()
                .to_string(),
        );
        names_the_file(
            crate::deck_list::rename(
                &remotes,
                crate::deck_list::DeckRef::Name("box"),
                "fresh",
                |_| true,
            )
            .unwrap_err()
            .to_string(),
        );
        names_the_file(add(&remotes, entry("team", "k7m2q4xa")).unwrap_err());
        assert_eq!(std::fs::read_to_string(&remotes).unwrap(), before);
    }

    /// Scenario: Register a cluster deck named team, then add a remote deck named team through the shared deck-list writer and rename a remote deck to team. Each is refused, saying a deck in a cluster already has the name, the one name check says which list holds each name, and remotes.toml keeps no row named team.
    #[spec("cluster/registry/002")]
    #[test]
    fn registry_002_a_remote_deck_cannot_take_a_cluster_decks_name() {
        let dir = tempfile::tempdir().unwrap();
        let remotes = remotes_with_box(dir.path());
        add(&remotes, entry("team", "k7m2q4xa")).unwrap();
        assert_eq!(
            name_holder(&remotes, "team").unwrap(),
            Some(NameHolder::ClusterDeck)
        );
        assert_eq!(
            name_holder(&remotes, "box").unwrap(),
            Some(NameHolder::Remote)
        );
        assert_eq!(name_holder(&remotes, "free").unwrap(), None);

        let row = crate::remote::RemoteEntry {
            name: "team".into(),
            ..crate::remote::RemotesFile::load(&remotes).unwrap().remotes[0].clone()
        };
        let err = crate::deck_list::add(&remotes, row).unwrap_err();
        assert!(
            err.to_string()
                .contains("deck in a cluster is already named 'team'"),
            "{err}"
        );
        let err = crate::deck_list::rename(
            &remotes,
            crate::deck_list::DeckRef::Name("box"),
            "team",
            |_| true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("named 'team' already exists"),
            "{err}"
        );
        let names: Vec<String> = crate::remote::RemotesFile::load(&remotes)
            .unwrap()
            .remotes
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["box".to_string()]);
    }

    /// Scenario: Try to register cluster decks whose name, id, namespace, context or kubeconfig path is an API token pasted into the wrong field, including tokens the name and namespace rules would otherwise accept. Each is refused naming the field, and no refusal repeats the token.
    #[spec("cluster/registry/003")]
    #[test]
    fn registry_003_a_credential_in_any_field_is_refused_and_not_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let remotes = remotes_with_box(dir.path());
        // Fabricated, token-shaped values only.
        let github = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let gitlab = format!("glpat-{}", "x1y2z3w4v5".repeat(3));
        let anthropic = format!("sk-ant-api03-{}", "q".repeat(80));
        let mut cases: Vec<(&str, ClusterDeckEntry)> = Vec::new();
        cases.push(("deck name", entry(&github, "abcdefgh")));
        cases.push(("deck id", entry("team", &anthropic)));
        let mut namespace = entry("team", "abcdefgh");
        namespace.namespace = gitlab.clone();
        cases.push(("namespace", namespace));
        let mut context = entry("team", "abcdefgh");
        context.context = anthropic.clone();
        cases.push(("context", context));
        let mut kubeconfig = entry("team", "abcdefgh");
        kubeconfig.kubeconfig = Some(PathBuf::from(format!("/home/dev/{github}")));
        cases.push(("kubeconfig path", kubeconfig));
        let overlong = entry(&format!("x{anthropic}"), "abcdefgh");
        for (field, case) in cases {
            let err = add(&remotes, case).unwrap_err();
            assert!(
                err.contains(&format!("the {field} looks like a credential")),
                "{err}"
            );
            for token in [&github, &gitlab, &anthropic] {
                assert!(!err.contains(token.as_str()), "{field}: {err}");
            }
        }
        let err = add(&remotes, overlong).unwrap_err();
        assert!(!err.contains(&anthropic), "{err}");
        assert!(!path_beside(&remotes).exists());
    }
}

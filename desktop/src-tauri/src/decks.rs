//! Issue #1350 — the desktop's side of the deck list it shares with the CLI.
//!
//! The remote decks live in `remotes.toml`, read and written through
//! [`dot_agent_deck::deck_list`]; `desktop.toml` keeps what describes the app
//! (appearance, zoom, which deck is selected). This module translates between
//! the two shapes:
//!
//! - a registry row ([`RemoteEntry`]) becomes a [`RemoteEndpointSettings`] —
//!   the row type the rest of the desktop already works with, so the webview,
//!   the fleet view and the tunnels are unchanged;
//! - a save becomes a list of one-row edits ([`edits`]), each applied against
//!   a fresh read of the file ([`apply`]), so a deck `remote add` wrote while
//!   the app was open is never overwritten by the list the app loaded;
//! - the rows a pre-#1350 build kept in `desktop.toml` are merged into the
//!   registry once ([`migrate`]).
//!
//! # The field names do not cross
//!
//! The registry calls the key file `key`; the desktop calls it `identity`,
//! because `key` trips the settings credential tripwire
//! (`no_settings_key_name_trips_the_credential_tripwire`). The rename happens
//! here, between two typed values, so no `key` name ever reaches the settings
//! document or the webview. Both are paths — never key material.

use std::path::{Path, PathBuf};

use dot_agent_deck::deck_list::{self, DeckName, DeckRef, NameDigest, RenameDeckError};
use dot_agent_deck::remote::{RemoteConfigError, RemoteEntry, RemotesFile};
use dot_agent_deck::remote_tunnel::{Hostname, RemoteSocketPath, SshPort, SshUser};

use crate::settings::{EndpointId, RemoteEndpointSettings};

/// The registry file — the CLI's own resolver, so the two clients cannot
/// disagree about which file is the deck list (it honours
/// `DOT_AGENT_DECK_REMOTES` exactly as `connect` does).
pub fn remotes_path() -> PathBuf {
    dot_agent_deck::remote::default_remotes_path()
}

/// Every deck in the registry at `path` that the desktop can represent, in file
/// order.
///
/// A row it cannot represent is **skipped and logged, never refused**: the file
/// is the CLI's too, and a row the CLI accepts — a `kubernetes` entry, a host
/// alias with a character the desktop's ssh validation refuses, a relative key
/// path — must not hide every other deck. The skipped row stays in the file
/// untouched, since every desktop edit names a row by id and the desktop never
/// holds this one's. A second row claiming an id already seen is skipped the
/// same way, so the webview never holds two rows with one id.
pub fn load_rows(path: &Path) -> Result<Vec<RemoteEndpointSettings>, RemoteConfigError> {
    let file = RemotesFile::load(path)?;
    let mut rows: Vec<RemoteEndpointSettings> = Vec::with_capacity(file.remotes.len());
    for (index, entry) in file.remotes.iter().enumerate() {
        match row_from_entry(entry) {
            Ok(row) if rows.iter().any(|seen| seen.id == row.id) => eprintln!(
                "desktop decks: skipping row {} of {}: its id is already used by an earlier row",
                index + 1,
                path.display()
            ),
            Ok(row) => rows.push(row),
            // The row number rather than its name: the name is free text from
            // a file the CLI accepted anything into.
            Err(reason) => eprintln!(
                "desktop decks: skipping row {} of {}: {reason}",
                index + 1,
                path.display()
            ),
        }
    }
    Ok(rows)
}

/// One registry row as a desktop row, or why it cannot be one.
///
/// Every field goes through the same validating newtype a settings form
/// applies, so a hand-edited `remotes.toml` cannot smuggle past what
/// `desktop.toml` would have refused.
pub fn row_from_entry(entry: &RemoteEntry) -> Result<RemoteEndpointSettings, String> {
    // The ssh half through the main crate's one conversion (issue #2663), so
    // `remote test` refuses exactly the rows this app cannot represent.
    let destination = deck_list::ssh_destination(entry)?;
    let invalid = |field: &str, error: &dyn std::fmt::Display| format!("its {field} is {error}");
    Ok(RemoteEndpointSettings {
        host: destination.host().clone(),
        id: EndpointId::parse(&deck_list::deck_id(entry)).map_err(|error| invalid("id", &error))?,
        identity: destination.key().cloned(),
        jump: destination.jump().cloned(),
        // A name written before the slug rule is not refused: the deck is
        // still shown, by its address, and can be renamed (issue #1426). The
        // row then carries the name's digest, never the name, so a rename can
        // tell that name from another refused one written since.
        name: DeckName::parse(&entry.name).ok(),
        name_digest: DeckName::parse(&entry.name)
            .is_err()
            .then(|| NameDigest::of(&entry.name)),
        port: SshPort::parse(destination.port()).map_err(|error| invalid("port", &error))?,
        socket: entry
            .socket
            .as_deref()
            .map(RemoteSocketPath::parse)
            .transpose()
            .map_err(|error| invalid("socket", &error))?,
        user: destination.user().cloned(),
    })
}

/// A new registry row for a deck the desktop added.
///
/// Carries everything an older CLI requires of a row — `type`, `version`,
/// `added_at` — with [`deck_list::UNMANAGED_VERSION`] as the version, since no
/// binary was installed by `remote add`. The name is the row's own when it
/// carries one no row in `taken` and no deck in `in_clusters` holds (issue
/// #1426, PRD #2662 M9b), and otherwise derived from the host (and user) and
/// unique among both. A row added without a name gets the name derived for
/// it before decks in clusters existed unless a deck in a cluster holds that
/// name, in which case the derivation's next free one. [`apply`] refuses a
/// chosen name that is taken before it gets here; the migration's legacy
/// rows carry none.
fn new_entry(
    row: &RemoteEndpointSettings,
    taken: &[RemoteEntry],
    in_clusters: &[String],
) -> RemoteEntry {
    let user = row.user.as_ref().map(SshUser::as_str);
    let (host, user_field) = deck_list::host_fields(row.host.as_str(), user);
    let is_taken = |name: &str| {
        taken.iter().any(|entry| entry.name == name) || in_clusters.iter().any(|held| held == name)
    };
    let name = match &row.name {
        Some(name) if !is_taken(name.as_str()) => name.as_str().to_string(),
        _ => deck_list::derive_deck_name(row.host.as_str(), user, is_taken),
    };
    RemoteEntry {
        name,
        kind: "ssh".to_string(),
        host,
        port: row.port.get(),
        key: row.identity.as_ref().map(|key| key.as_str().to_string()),
        version: deck_list::UNMANAGED_VERSION.to_string(),
        added_at: deck_list::timestamp_now(),
        upgraded_at: None,
        last_connected: None,
        id: Some(row.id.as_str().to_string()),
        user: user_field,
        jump_host: row.jump.as_ref().map(|jump| jump.as_str().to_string()),
        socket: row
            .socket
            .as_ref()
            .map(|socket| socket.as_str().to_string()),
        install: None,
        binary: None,
        platform: None,
        windows_binary: None,
    }
}

/// Write onto `entry` the fields that differ between `before` and `after` —
/// or, with no `before`, every desktop field of `after`.
///
/// Field by field rather than row by row, so a `remote upgrade` or a hand edit
/// of a field the desktop did not touch survives the desktop's save of another.
/// The CLI-only fields (`version`, `added_at`, …) are never written, and
/// neither is `name`: a rename is its own edit ([`rename`]), so a window whose
/// list predates one cannot write the old name back.
fn apply_fields(
    entry: &mut RemoteEntry,
    before: Option<&RemoteEndpointSettings>,
    after: &RemoteEndpointSettings,
) {
    let changed = |same: bool| before.is_none() || !same;
    let before_host = before.map(|row| &row.host);
    let before_user = before.map(|row| &row.user);
    let host_changed = changed(before_host == Some(&after.host));
    let user_changed = changed(before_user == Some(&after.user));
    if host_changed || user_changed {
        let (current_user, current_host) = deck_list::login_and_host(entry);
        let host = if host_changed {
            after.host.as_str().to_string()
        } else {
            current_host.to_string()
        };
        let user = if user_changed {
            after.user.as_ref().map(|user| user.as_str().to_string())
        } else {
            current_user.map(str::to_string)
        };
        let (host, user) = deck_list::host_fields(&host, user.as_deref());
        entry.host = host;
        entry.user = user;
    }
    if changed(before.map(|row| row.port) == Some(after.port)) {
        entry.port = after.port.get();
    }
    if changed(before.map(|row| &row.identity) == Some(&after.identity)) {
        entry.key = after.identity.as_ref().map(|key| key.as_str().to_string());
    }
    if changed(before.map(|row| &row.jump) == Some(&after.jump)) {
        entry.jump_host = after.jump.as_ref().map(|jump| jump.as_str().to_string());
    }
    if changed(before.map(|row| &row.socket) == Some(&after.socket)) {
        entry.socket = after
            .socket
            .as_ref()
            .map(|socket| socket.as_str().to_string());
    }
}

/// One change the user made to the deck list, as the registry receives it.
///
/// An update and a removal carry the row **as the base held it**, not just its
/// id: the id alone does not say the row on disk is still that deck (see
/// [`apply`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeckEdit {
    Add(RemoteEndpointSettings),
    Update {
        before: RemoteEndpointSettings,
        after: RemoteEndpointSettings,
    },
    Remove(RemoteEndpointSettings),
}

/// Why [`apply`] published nothing.
#[derive(Debug)]
pub enum ApplyError {
    /// The registry could not be read, locked, or written.
    Config(RemoteConfigError),
    /// A row an update or a removal was aimed at is, on disk, no longer the
    /// deck the edit was made against — see [`apply`].
    Conflict,
    /// A deck being added carries a name another deck already has (issue
    /// #1426). Nothing from the save was published.
    DuplicateName { name: String },
}

impl From<RemoteConfigError> for ApplyError {
    fn from(error: RemoteConfigError) -> Self {
        Self::Config(error)
    }
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(error) => error.fmt(f),
            Self::Conflict => f.write_str(
                "a deck this save changes or removes is no longer the deck it was made against",
            ),
            // The rename's own sentence, so the add form and the rename form
            // say the same thing about the same problem.
            Self::DuplicateName { name } => {
                RenameDeckError::DuplicateName { name: name.clone() }.fmt(f)
            }
        }
    }
}

impl std::error::Error for ApplyError {}

/// What an update or a removal checks the row on disk against: the address
/// the base row reached — the same key [`deck_list::address_key`] computes for
/// a registry row, so a row loaded by [`row_from_entry`] matches its entry.
fn base_address(row: &RemoteEndpointSettings) -> (String, Option<String>, u16) {
    (
        row.host.as_str().to_ascii_lowercase(),
        row.user.as_ref().map(|user| user.as_str().to_string()),
        row.port.get(),
    )
}

/// What changed between the rows an edit was made against (`base`) and the
/// rows after it (`next`), matched by id. An unchanged row yields nothing, so
/// a save that only changed the theme touches no deck — and neither does one
/// whose rows differ only in their name, which a save never writes to an
/// existing deck ([`apply_fields`]).
pub fn edits(base: &[RemoteEndpointSettings], next: &[RemoteEndpointSettings]) -> Vec<DeckEdit> {
    let unnamed = |row: &RemoteEndpointSettings| RemoteEndpointSettings {
        name: None,
        name_digest: None,
        ..row.clone()
    };
    let mut out = Vec::new();
    for row in next {
        match base.iter().find(|old| old.id == row.id) {
            Some(old) if unnamed(old) == unnamed(row) => {}
            Some(old) => out.push(DeckEdit::Update {
                before: old.clone(),
                after: row.clone(),
            }),
            None => out.push(DeckEdit::Add(row.clone())),
        }
    }
    for old in base {
        if !next.iter().any(|row| row.id == old.id) {
            out.push(DeckEdit::Remove(old.clone()));
        }
    }
    out
}

/// Apply `edits` to the registry at `path` as **one** edit: every change lands
/// against one fresh read of the file, and all of them are published by one
/// rename or none is (issue #1350's review — a save used to publish each edit
/// separately, so a later one failing left the earlier ones on disk while the
/// save reported failure).
///
/// - **Add** appends a row — or, if a row with that id already exists (the
///   webview's base was older than the file), updates it instead of adding a
///   second. A name the row carries is used as the new deck's name, and one
///   another deck already has is [`ApplyError::DuplicateName`]; without one
///   the name is derived from the host, as it always was (issue #1426).
/// - **Update** changes only the fields the user changed; a row another writer
///   removed meanwhile stays removed.
/// - **Remove** drops the row and nothing else. It does not offer `remote
///   remove`'s cleanup of a binary the CLI installed on the host; that is a
///   follow-up, and dropping the row is what `remote remove` itself does.
///
/// # An id is not proof the row is still that deck
///
/// An update or a removal finds its row by id, then applies only if that row
/// still reaches the address the **base** row did (host, login, port —
/// [`base_address`]; for an update that is `before`'s, not the new values).
/// A row without an `id` answers to one derived from its name, so a `remote
/// remove prod` and `remote add prod <other host>` in a terminal hands the
/// old deck's id to an unrelated one (issue #1350's review); a save made
/// against the window's older list used to rewrite or delete that new deck.
/// Now any mismatch is [`ApplyError::Conflict`] and **nothing** from the save
/// is published — the batch is one transaction already — so the caller can
/// show the list as it is and let the user make the change again. A row
/// whose address was edited elsewhere (a hand edit, another window) reads the
/// same way; refusing that too is the price of not guessing which deck the
/// user meant.
///
/// No edits touch nothing — not even the lock — so a save that changed only
/// the theme never waits on a `remote add` in a terminal.
pub fn apply(path: &Path, edits: &[DeckEdit]) -> Result<(), ApplyError> {
    if edits.is_empty() {
        return Ok(());
    }
    deck_list::edit(path, |document| {
        // PRD #2662 M9b re-audit 2 R3: read under the lock a cluster deck's
        // registration takes, so a name registered after the form checked it
        // is still refused here. Read only when a row is added, the one edit
        // that gives a name: an update keeps its row's name and a removal
        // takes none, so neither waits on that file being readable.
        let mut in_clusters: Option<Vec<String>> = None;
        for edit in edits {
            let entries = document.entries()?;
            let position = |id: &EndpointId| {
                entries
                    .iter()
                    .position(|entry| DeckRef::Id(id.as_str()).matches(entry))
            };
            // The row `base` was made against, if it is still there — and a
            // conflict if its id now names a different deck.
            let target = |base: &RemoteEndpointSettings| match position(&base.id) {
                Some(index) if deck_list::address_key(&entries[index]) != base_address(base) => {
                    Err(ApplyError::Conflict)
                }
                found => Ok(found),
            };
            match edit {
                DeckEdit::Add(row) => match position(&row.id) {
                    Some(index) => {
                        let mut entry = entries[index].clone();
                        apply_fields(&mut entry, None, row);
                        document.replace(index, &entry)?;
                    }
                    None => {
                        if in_clusters.is_none() {
                            in_clusters = Some(
                                dot_agent_deck::cluster_link::registry::cluster_deck_names(path)?,
                            );
                        }
                        let in_clusters = in_clusters.as_deref().unwrap_or_default();
                        if let Some(name) = &row.name
                            && (entries.iter().any(|entry| entry.name == name.as_str())
                                || in_clusters.iter().any(|held| held == name.as_str()))
                        {
                            return Err(ApplyError::DuplicateName {
                                name: name.as_str().to_string(),
                            });
                        }
                        document.push(&new_entry(row, &entries, in_clusters))?
                    }
                },
                DeckEdit::Update { before, after } => {
                    if let Some(index) = target(before)? {
                        let mut entry = entries[index].clone();
                        apply_fields(&mut entry, Some(before), after);
                        if entry != entries[index] {
                            document.replace(index, &entry)?;
                        }
                    }
                }
                DeckEdit::Remove(base) => {
                    if let Some(index) = target(base)? {
                        document.remove(index);
                    }
                }
            }
        }
        Ok(())
    })
}

/// Rename `deck` — the row as the window showed it — to `name` through the
/// shared library's rename (issue #1426).
///
/// The library is the authority: it validates the name, refuses one another
/// deck has, and does it against a fresh read under the registry's lock. The
/// deck keeps its [`EndpointId`] — for a row the CLI added without an `id`
/// the library stores the id its old name derived — so the selection in
/// `desktop.toml`, and everything else keyed on the id, still names it.
/// Nothing about the address changes, so the fleet's per-deck keys (wire ids,
/// derived from the address) do not move either.
///
/// # The row must still be the deck the window showed
///
/// The row is found by `deck.id`, which for a row with no stored `id` is
/// derived from its name — so a `remote remove prod` and `remote add prod
/// <other host>` in a terminal hand the id to an unrelated deck, exactly the
/// case [`apply`] guards an update against. The rename applies only while the
/// row on disk still reaches `deck`'s address ([`base_address`]) **and** still
/// carries the name the window showed — so a rename made elsewhere since the
/// window loaded is not silently replaced either. Otherwise it is
/// [`RenameDeckError::Changed`] and nothing is written. `deck.name` is `None`
/// for a row whose stored name the rule refuses; such a row carries that
/// name's [`NameDigest`] instead, and matches while the stored name still has
/// that digest — not merely while it is still *a* name the rule refuses, which
/// would let a stale window replace another refused name written since (issue
/// #1426's review). A `None` name with no digest matches nothing.
pub fn rename(
    path: &Path,
    deck: &RemoteEndpointSettings,
    name: &str,
) -> Result<(), RenameDeckError> {
    deck_list::rename(path, DeckRef::Id(deck.id.as_str()), name, |entry| {
        deck_list::address_key(entry) == base_address(deck)
            && match &deck.name {
                Some(name) => entry.name == name.as_str(),
                None => deck.name_digest.as_ref() == Some(&NameDigest::of(&entry.name)),
            }
    })
    .map(drop)
}

/// Whether a refused [`rename`] means the window's deck list is no longer what
/// is on disk, so the window must be handed the list re-read from disk along
/// with the refusal (issue #1426's review): the row is no longer the deck the
/// window showed ([`RenameDeckError::Changed`]), or it is gone — removed in a
/// terminal since the window loaded ([`RenameDeckError::NotFound`]), which
/// would otherwise leave the removed row on screen.
pub fn refusal_shows_disk(error: &RenameDeckError) -> bool {
    matches!(error, RenameDeckError::Changed | RenameDeckError::NotFound)
}

/// The name a deck at `host` (and `user`) is given when it is added without
/// one — the default the add form pre-fills (issue #1426). The same
/// [`deck_list::derive_deck_name`] call [`new_entry`] makes, against the
/// registry as it is now.
pub fn default_name(
    path: &Path,
    host: &Hostname,
    user: Option<&SshUser>,
) -> Result<String, RemoteConfigError> {
    let taken = RemotesFile::load(path)?.remotes;
    // PRD #2662 M9b: a name a deck in a cluster has is taken too.
    let in_clusters = dot_agent_deck::cluster_link::registry::cluster_deck_names(path)?;
    Ok(deck_list::derive_deck_name(
        host.as_str(),
        user.map(SshUser::as_str),
        |name| {
            taken.iter().any(|entry| entry.name == name)
                || in_clusters.iter().any(|held| held == name)
        },
    ))
}

/// Why `name` cannot be a deck's name, in the words [`rename`] would refuse it
/// with — or `None` when it can (issue #1426).
///
/// For the add and rename forms to check a name while the user types, so the
/// webview holds no copy of the rule. `id` is the deck being renamed, whose
/// own current name is not a clash; `None` for a deck being added. A check,
/// not a reservation: the save or the rename checks again against the file
/// as it is then.
pub fn check_name(
    path: &Path,
    name: &str,
    id: Option<&EndpointId>,
) -> Result<Option<String>, RemoteConfigError> {
    if let Err(reason) = deck_list::validate_deck_name(name) {
        return Ok(Some(RenameDeckError::InvalidName(reason).to_string()));
    }
    let entries = RemotesFile::load(path)?.remotes;
    let clash = entries.iter().any(|entry| {
        entry.name == name && !id.is_some_and(|id| DeckRef::Id(id.as_str()).matches(entry))
    }) || dot_agent_deck::cluster_link::registry::name_holder(path, name)?
        == Some(dot_agent_deck::cluster_link::registry::NameHolder::ClusterDeck);
    Ok(clash.then(|| {
        RenameDeckError::DuplicateName {
            name: name.to_string(),
        }
        .to_string()
    }))
}

/// Merge the rows a pre-#1350 build kept in `desktop.toml` into the registry
/// at `path`, and return the selection remap the merge implies.
///
/// A row is the same deck as a registry row when their host, login and port
/// agree ([`deck_list::address_key`]) — so a deck the user configured in both
/// clients is not listed twice. Such a row is not re-added: the registry row
/// gains the desktop's id if it had none, and any desktop-only field it lacks
/// (jump host, socket, key) — also when it already answers to the legacy id,
/// explicitly or derived from its name; a registry row that already has an id of its own
/// keeps it, and the returned pair `(desktop id, registry id)` is how the
/// caller re-points a selection at it. Every other row is appended with a
/// derived name and [`deck_list::UNMANAGED_VERSION`].
///
/// **An id is not an address.** A registry row carrying the legacy row's id
/// counts as that row already migrated only when its address matches too.
/// When it does not — an unrelated deck happens to hold the id (issue #1350's
/// review: the legacy deck used to be skipped here, then deleted from
/// `desktop.toml`, and so lost from both) — the legacy deck is migrated as a
/// distinct deck under a fresh id ([`fresh_id`]), and the remap re-points a
/// selection of it there rather than at the unrelated deck.
///
/// **Idempotent**, which is what makes the two-file order crash-safe: running
/// this again after the registry was written but before `desktop.toml` was —
/// or at all — adds nothing, changes nothing and yields the same remap. A row
/// already migrated is found by id and address, or, after a collision, by its
/// address alone, where it now has an id of its own.
///
/// One residual is accepted: a crash between the two writes *and* an edit of
/// that deck's address in the registry before the next launch makes the retry
/// see an id match with a different address, which reads as a collision and
/// adds the legacy deck a second time. A duplicate the user can remove beats
/// the loss the id-only rule produced.
pub fn migrate(
    path: &Path,
    legacy: &[RemoteEndpointSettings],
) -> Result<Vec<(EndpointId, EndpointId)>, RemoteConfigError> {
    deck_list::edit(path, |document| {
        let in_clusters = dot_agent_deck::cluster_link::registry::cluster_deck_names(path)?;
        let mut remap = Vec::new();
        for row in legacy {
            let entries = document.entries()?;
            let mut candidate = new_entry(row, &entries, &in_clusters);
            let address = deck_list::address_key(&candidate);
            let holder = entries
                .iter()
                .position(|entry| deck_list::deck_id(entry) == row.id.as_str());
            if let Some(index) = holder
                && deck_list::address_key(&entries[index]) == address
            {
                // The same deck under the same id — migrated already, or a CLI
                // row whose derived id happens to be the legacy one. Either
                // way it still gains what only the legacy row carried (issue
                // #1350's review: this path used to skip before the fill, and
                // `desktop.toml` then lost those fields for good). Filling
                // only what is missing makes a retry write nothing.
                let mut entry = entries[index].clone();
                fill_missing(&mut entry, &candidate);
                if entry != entries[index] {
                    document.replace(index, &entry)?;
                }
                continue;
            }
            // Another deck holds this id: the legacy deck needs one of its own.
            let collides = holder.is_some();
            let Some(index) = entries
                .iter()
                .position(|entry| deck_list::address_key(entry) == address)
            else {
                if collides {
                    let id = fresh_id(&row.id, &entries);
                    candidate.id = Some(id.as_str().to_string());
                    remap.push((row.id.clone(), id));
                }
                document.push(&candidate)?;
                continue;
            };
            let mut entry = entries[index].clone();
            let has_own_id = entry
                .id
                .as_deref()
                .is_some_and(deck_list::is_usable_deck_id);
            if has_own_id {
                if let Ok(target) = EndpointId::parse(&deck_list::deck_id(&entry)) {
                    remap.push((row.id.clone(), target));
                }
            } else if collides {
                let id = fresh_id(&row.id, &entries);
                entry.id = Some(id.as_str().to_string());
                remap.push((row.id.clone(), id));
            } else {
                entry.id = Some(row.id.as_str().to_string());
            }
            fill_missing(&mut entry, &candidate);
            document.replace(index, &entry)?;
        }
        Ok(remap)
    })
}

/// Give `entry` each desktop-only connection field it lacks — key, jump host,
/// socket — from `legacy`. A value `entry` already has is never overwritten:
/// the registry row is the one both clients now edit.
fn fill_missing(entry: &mut RemoteEntry, legacy: &RemoteEntry) {
    if entry.key.is_none() {
        entry.key.clone_from(&legacy.key);
    }
    if entry.jump_host.is_none() {
        entry.jump_host.clone_from(&legacy.jump_host);
    }
    if entry.socket.is_none() {
        entry.socket.clone_from(&legacy.socket);
    }
}

/// An id no row in `entries` holds, derived from `base`: `base-2`, `base-3`, …
/// shortened to fit [`deck_list::MAX_DECK_ID_BYTES`]. Deterministic, so a test
/// can name it; uniqueness is what matters, and it is checked.
fn fresh_id(base: &EndpointId, entries: &[RemoteEntry]) -> EndpointId {
    (2u64..)
        .filter_map(|n| {
            let suffix = format!("-{n}");
            let stem = base.as_str();
            let keep = stem.len().min(deck_list::MAX_DECK_ID_BYTES - suffix.len());
            // An id is ASCII (`EndpointId::parse`), so any byte offset is a
            // character boundary.
            EndpointId::parse(&format!("{}{suffix}", &stem[..keep])).ok()
        })
        .find(|id| {
            !entries
                .iter()
                .any(|entry| deck_list::deck_id(entry) == id.as_str())
        })
        // Each suffix gives a different id, so the search fails only if
        // `entries` holds a row for every one of the `u64` suffixes.
        .expect("a deck list holds fewer rows than there are suffixes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::remote_tunnel::{HostAlias, KeyPath};

    fn row(id: &str, host: &str) -> RemoteEndpointSettings {
        RemoteEndpointSettings::new(
            EndpointId::parse(id).unwrap(),
            Hostname::parse(host).unwrap(),
        )
    }

    fn full_row(id: &str, host: &str) -> RemoteEndpointSettings {
        RemoteEndpointSettings {
            identity: Some(KeyPath::parse("~/.ssh/id_ed25519").unwrap()),
            jump: Some(HostAlias::parse("bastion").unwrap()),
            port: SshPort::parse(2222).unwrap(),
            socket: Some(RemoteSocketPath::parse("/run/user/1000/dad.sock").unwrap()),
            user: Some(SshUser::parse("dev").unwrap()),
            ..row(id, host)
        }
    }

    /// Scenario: The list of decks in clusters beside remotes.toml is malformed. The desktop still removes an SSH deck and changes another's port, edits that give no name; adding a deck or renaming one, which need that list to check the name, is refused with a message naming cluster-decks.toml, not remotes.toml, and remotes.toml keeps what the refused edits did not write.
    #[spec::spec("cluster/registry/011")]
    #[test]
    fn registry_011_a_malformed_cluster_file_blocks_only_the_edits_that_give_a_name() {
        use dot_agent_deck::cluster_link::registry::path_beside;
        let second = CLI_ROW
            .replace("\"prod\"", "\"bench\"")
            .replace("build.example.com", "bench.example.com");
        let (_dir, path) = registry(&format!("{CLI_ROW}\n{second}"));
        std::fs::write(
            path_beside(&path),
            "context = \"fabricated-secret \u{1b}[2J\n",
        )
        .unwrap();
        let rows = load_rows(&path).unwrap();
        assert_eq!(rows.len(), 2);

        apply(&path, &[DeckEdit::Remove(rows[0].clone())]).expect("a removal takes no name");
        let moved = RemoteEndpointSettings {
            port: SshPort::parse(2200).unwrap(),
            ..rows[1].clone()
        };
        apply(
            &path,
            &[DeckEdit::Update {
                before: rows[1].clone(),
                after: moved.clone(),
            }],
        )
        .expect("an address change keeps the deck's name");
        assert_eq!(load_rows(&path).unwrap(), std::slice::from_ref(&moved));

        let refused = |error: dot_agent_deck::remote::RemoteConfigError| {
            let error = crate::settings::deck_list_error(error);
            assert!(
                error.public().contains("cluster-decks.toml"),
                "{}",
                error.public()
            );
            assert!(
                !error.public().contains("remotes.toml"),
                "{}",
                error.public()
            );
            assert!(
                error.detail().contains("cluster decks file"),
                "{}",
                error.detail()
            );
            // Both are shown or logged.
            for text in [error.public(), error.detail()] {
                assert!(!text.contains("fabricated-secret"), "{text}");
                assert!(!text.contains('\u{1b}'), "{text}");
            }
        };
        match apply(
            &path,
            &[DeckEdit::Add(row("fedcba9876543210", "new.example"))],
        ) {
            Err(ApplyError::Config(error)) => refused(error),
            other => panic!("an add must check the name: {other:?}"),
        }
        match rename(&path, &moved, "renamed") {
            Err(RenameDeckError::Config(error)) => refused(error),
            other => panic!("a rename must check the name: {other:?}"),
        }
        assert_eq!(load_rows(&path).unwrap(), [moved]);
    }

    /// Scenario: The desktop's add form checked that the name team was free, and before the save a deck in a cluster named team is registered from a terminal. The save is refused with the duplicate-name message and writes nothing; a deck added without a name, on a host that would derive team, gets another name.
    #[spec::spec("cluster/registry/009")]
    #[test]
    fn registry_009_a_desktop_save_does_not_take_a_cluster_decks_name() {
        use dot_agent_deck::cluster_link::registry::{ClusterDecksFile, path_beside};
        let (_dir, path) = registry("");
        let mut clusters = ClusterDecksFile::default();
        clusters
            .decks
            .push(crate::cluster_decks::tests::deck("team", "abcdefgh"));
        clusters.save(&path_beside(&path)).unwrap();

        let named = RemoteEndpointSettings {
            name: Some(DeckName::parse("team").unwrap()),
            ..row("0123456789abcdef", "build.example.com")
        };
        assert!(matches!(
            apply(&path, &[DeckEdit::Add(named)]),
            Err(ApplyError::DuplicateName { name }) if name == "team"
        ));
        assert!(RemotesFile::load(&path).unwrap().remotes.is_empty());

        apply(&path, &[DeckEdit::Add(row("fedcba9876543210", "team"))]).unwrap();
        let names: Vec<_> = RemotesFile::load(&path)
            .unwrap()
            .remotes
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names.len(), 1);
        assert_ne!(names[0], "team", "a derived name skips the cluster deck's");
    }

    fn registry(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.toml");
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    const CLI_ROW: &str = "[[remotes]]\nname = \"prod\"\ntype = \"ssh\"\n\
        host = \"dev@build.example.com\"\nport = 2222\nversion = \"0.40.0\"\n\
        added_at = \"2026-01-01T00:00:00Z\"\n";

    #[test]
    fn a_cli_row_reads_as_a_desktop_row_with_a_derived_id() {
        let (_dir, path) = registry(CLI_ROW);
        let rows = load_rows(&path).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), "n-prod");
        assert_eq!(rows[0].host.as_str(), "build.example.com");
        assert_eq!(rows[0].user.as_ref().unwrap().as_str(), "dev");
        assert_eq!(rows[0].port.get(), 2222);
        assert_eq!(rows[0].socket, None);
    }

    #[test]
    fn a_row_the_desktop_cannot_represent_is_skipped_and_the_rest_still_load() {
        let (_dir, path) = registry(&format!(
            "{CLI_ROW}\n[[remotes]]\nname = \"k8s\"\ntype = \"kubernetes\"\nhost = \"c\"\n\
             port = 22\nversion = \"1.0.0\"\nadded_at = \"x\"\n\n\
             [[remotes]]\nname = \"rel\"\ntype = \"ssh\"\nhost = \"h\"\nport = 22\n\
             key = \"relative/key\"\nversion = \"1.0.0\"\nadded_at = \"x\"\n\n\
             [[remotes]]\nname = \"dup\"\ntype = \"ssh\"\nhost = \"h2\"\nport = 22\n\
             id = \"n-prod\"\nversion = \"1.0.0\"\nadded_at = \"x\"\n"
        ));
        let rows = load_rows(&path).unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["n-prod"]);
    }

    #[test]
    fn a_desktop_row_round_trips_through_the_registry() {
        let (_dir, path) = registry("");
        let added = full_row("0123456789abcdef", "build.example.com");
        apply(&path, &[DeckEdit::Add(added.clone())]).unwrap();

        // Added without a name, it reads back with the one derived for it.
        let named = RemoteEndpointSettings {
            name: Some(DeckName::parse("build.example.com").unwrap()),
            ..added
        };
        assert_eq!(load_rows(&path).unwrap(), [named]);
        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(entry.name, "build.example.com");
        assert_eq!(entry.host, "dev@build.example.com", "folded for older CLIs");
        assert_eq!(entry.user, None);
        assert_eq!(entry.key.as_deref(), Some("~/.ssh/id_ed25519"));
        assert_eq!(entry.version, deck_list::UNMANAGED_VERSION);
        assert!(chrono::DateTime::parse_from_rfc3339(&entry.added_at).is_ok());
    }

    #[test]
    fn a_login_containing_an_at_sign_is_stored_in_its_own_field() {
        let (_dir, path) = registry("");
        let added = RemoteEndpointSettings {
            user: Some(SshUser::parse("dev@REALM").unwrap()),
            ..row("abc", "h.example")
        };
        apply(&path, &[DeckEdit::Add(added.clone())]).unwrap();
        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(entry.host, "h.example");
        assert_eq!(entry.user.as_deref(), Some("dev@REALM"));
        let named = RemoteEndpointSettings {
            name: Some(DeckName::parse("h.example").unwrap()),
            ..added
        };
        assert_eq!(load_rows(&path).unwrap(), [named]);
    }

    /// Issue #1350's review: `load_rows` runs on startup and on every settings
    /// snapshot, so a FIFO at the registry path must come back as the ordinary
    /// "cannot read the deck list" error — which the snapshot logs and shows
    /// as no remote decks — instead of blocking the app.
    #[cfg(unix)]
    #[test]
    fn a_fifo_at_the_registry_path_is_an_error_not_a_hang() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remotes.toml");
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `c_path` is a valid NUL-terminated string that outlives the
        // call, and `mkfifo` only reads through it.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(load_rows(&path).map(|rows| rows.len()));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load_rows must return promptly on a FIFO");
        assert!(
            matches!(result, Err(RemoteConfigError::Io { .. })),
            "{result:?}"
        );
    }

    /// Issue #1350's review: `remote add dev@REALM@host` stores the UPN login
    /// folded into `host`, which the CLI's validation accepts (it splits at the
    /// last `@`, as ssh does). The desktop's conversion used to split at the
    /// first, read the host as `REALM@host`, refuse it and skip the deck.
    #[test]
    fn a_cli_added_deck_with_a_upn_login_is_shown_by_the_desktop() {
        let (_dir, path) = registry("");
        deck_list::add(
            &path,
            RemoteEntry {
                name: "upn".to_string(),
                kind: "ssh".to_string(),
                host: "dev@REALM@build.example.com".to_string(),
                port: 22,
                key: None,
                version: "0.43.0".to_string(),
                added_at: "2026-09-01T00:00:00Z".to_string(),
                upgraded_at: None,
                last_connected: None,
                id: None,
                user: None,
                jump_host: None,
                socket: None,
                install: None,
                binary: None,
                platform: None,
                windows_binary: None,
            },
        )
        .unwrap();

        let rows = load_rows(&path).unwrap();
        assert_eq!(rows.len(), 1, "the deck is not skipped");
        assert_eq!(rows[0].host.as_str(), "build.example.com");
        assert_eq!(rows[0].user.as_ref().unwrap().as_str(), "dev@REALM");

        // And an edit of another field from the desktop keeps the login.
        let mut after = rows[0].clone();
        after.port = SshPort::parse(2222).unwrap();
        apply(
            &path,
            &[DeckEdit::Update {
                before: rows[0].clone(),
                after: after.clone(),
            }],
        )
        .unwrap();
        assert_eq!(load_rows(&path).unwrap(), [after]);
    }

    /// The #828 stale-copy scenario, moved to the shared file: the app loads
    /// the list, `remote add` appends a deck from a terminal, and the app then
    /// saves an edit made against its old copy. The terminal's deck survives.
    #[test]
    fn a_save_does_not_clobber_a_deck_another_writer_added_after_the_load() {
        let (_dir, path) = registry(CLI_ROW);
        let loaded = load_rows(&path).unwrap();

        deck_list::add(
            &path,
            RemoteEntry {
                name: "added-in-a-terminal".to_string(),
                kind: "ssh".to_string(),
                host: "late.example".to_string(),
                port: 22,
                key: None,
                version: "0.43.0".to_string(),
                added_at: "2026-09-01T00:00:00Z".to_string(),
                upgraded_at: None,
                last_connected: None,
                id: None,
                user: None,
                jump_host: None,
                socket: None,
                install: None,
                binary: None,
                platform: None,
                windows_binary: None,
            },
        )
        .unwrap();

        let mut next = loaded.clone();
        next[0].socket = Some(RemoteSocketPath::parse("/run/user/1000/found.sock").unwrap());
        next.push(row("fedcba9876543210", "new.example"));
        apply(&path, &edits(&loaded, &next)).unwrap();

        let names: Vec<_> = RemotesFile::load(&path)
            .unwrap()
            .remotes
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["prod", "added-in-a-terminal", "new.example"]);
        let rows = load_rows(&path).unwrap();
        assert_eq!(
            rows[0].socket.as_ref().map(RemoteSocketPath::as_str),
            Some("/run/user/1000/found.sock")
        );
    }

    #[test]
    fn an_update_writes_only_the_fields_the_user_changed() {
        let (_dir, path) = registry(CLI_ROW);
        let before = load_rows(&path).unwrap().remove(0);
        // Another writer upgrades the deck and sets its socket.
        deck_list::update(&path, DeckRef::Name("prod"), |entry| {
            entry.version = "0.43.0".to_string();
            entry.socket = Some("/run/user/1000/other.sock".to_string());
            record_homebrew_install(entry);
        })
        .unwrap();

        let mut after = before.clone();
        after.jump = Some(HostAlias::parse("bastion").unwrap());
        apply(
            &path,
            &[DeckEdit::Update {
                before: before.clone(),
                after,
            }],
        )
        .unwrap();

        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(
            entry.socket.as_deref(),
            Some("/run/user/1000/other.sock"),
            "the other writer's socket stands"
        );
        assert_eq!(entry.version, "0.43.0");
        assert_eq!(entry.jump_host.as_deref(), Some("bastion"));
        assert_eq!(entry.host, "dev@build.example.com");
        assert_eq!(
            entry.remote_binary(),
            HOMEBREW_BINARY,
            "an edit that leaves the endpoint alone keeps the recorded install"
        );
    }

    const HOMEBREW_BINARY: &str = "/opt/homebrew/bin/dot-agent-deck";

    /// What `remote upgrade` records on a deck Homebrew installed (#1372).
    fn record_homebrew_install(entry: &mut RemoteEntry) {
        entry.install = Some(dot_agent_deck::remote::INSTALL_HOMEBREW.to_string());
        entry.binary = Some(HOMEBREW_BINARY.to_string().try_into().unwrap());
    }

    /// PR #1373's review: the recorded install belongs to the machine it was
    /// detected on. A desktop edit that points the deck at another host or
    /// login used to keep it, so `connect` and `remote doctor` ran the old
    /// host's Homebrew path on the new one and reported the binary missing.
    #[test]
    fn an_edit_that_moves_the_deck_forgets_the_old_hosts_install() {
        for (what, edit) in [
            (
                "host",
                (|row: &mut RemoteEndpointSettings| {
                    row.host = Hostname::parse("other.example.com").unwrap()
                }) as fn(&mut RemoteEndpointSettings),
            ),
            ("login", |row| {
                row.user = Some(SshUser::parse("ops").unwrap())
            }),
            ("port", |row| row.port = SshPort::DEFAULT),
        ] {
            let (_dir, path) = registry(CLI_ROW);
            deck_list::update(&path, DeckRef::Name("prod"), record_homebrew_install).unwrap();
            let before = load_rows(&path).unwrap().remove(0);
            let mut after = before.clone();
            edit(&mut after);
            apply(&path, &[DeckEdit::Update { before, after }]).unwrap();

            let entry = &RemotesFile::load(&path).unwrap().remotes[0];
            assert_eq!(
                entry.remote_binary(),
                dot_agent_deck::remote::REMOTE_INSTALL_PATH,
                "a {what} change still runs the old host's binary"
            );
            assert_eq!(entry.install, None, "{what}");
        }
    }

    /// Issue #1350's review: a CLI deck with no `id` answers to one derived
    /// from its name, so `remote remove prod` then `remote add prod` for a
    /// different host hands the old deck's id to the new one. A save made
    /// against the window's older list — an update, a removal, or both next to
    /// an unrelated add — must leave the new deck alone and publish nothing.
    #[test]
    fn a_stale_save_leaves_a_deck_re_added_under_the_same_name_alone() {
        let (_dir, path) = registry(CLI_ROW);
        let loaded = load_rows(&path).unwrap();
        let old = loaded[0].clone();
        assert_eq!(old.id.as_str(), "n-prod");

        deck_list::remove(&path, DeckRef::Name("prod")).unwrap();
        deck_list::add(
            &path,
            RemoteEntry {
                name: "prod".to_string(),
                kind: "ssh".to_string(),
                host: "ops@replacement.example".to_string(),
                port: 22,
                key: None,
                version: "0.43.0".to_string(),
                added_at: "2026-09-02T00:00:00Z".to_string(),
                upgraded_at: None,
                last_connected: None,
                id: None,
                user: None,
                jump_host: None,
                socket: None,
                install: None,
                binary: None,
                platform: None,
                windows_binary: None,
            },
        )
        .unwrap();
        let replaced = std::fs::read_to_string(&path).unwrap();

        let mut moved = old.clone();
        moved.jump = Some(HostAlias::parse("bastion").unwrap());
        moved.port = SshPort::parse(2200).unwrap();
        for stale in [
            vec![DeckEdit::Update {
                before: old.clone(),
                after: moved,
            }],
            vec![DeckEdit::Remove(old.clone())],
            vec![
                DeckEdit::Add(row("fedcba9876543210", "new.example")),
                DeckEdit::Remove(old.clone()),
            ],
        ] {
            let result = apply(&path, &stale);
            assert!(matches!(result, Err(ApplyError::Conflict)), "{result:?}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                replaced,
                "the stale save changed the file: {stale:?}"
            );
        }
        let rows = load_rows(&path).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host.as_str(), "replacement.example");
    }

    /// The same check reads a deck whose address another writer moved as a
    /// conflict: an edit of it made against the old address is not applied.
    #[test]
    fn an_update_against_an_address_moved_elsewhere_is_a_conflict() {
        let (_dir, path) = registry(CLI_ROW);
        let before = load_rows(&path).unwrap().remove(0);
        deck_list::update(&path, DeckRef::Name("prod"), |entry| entry.port = 2200).unwrap();
        let moved = std::fs::read_to_string(&path).unwrap();
        let mut after = before.clone();
        after.jump = Some(HostAlias::parse("bastion").unwrap());
        assert!(matches!(
            apply(&path, &[DeckEdit::Update { before, after }]),
            Err(ApplyError::Conflict)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), moved);
    }

    /// An update that itself changes the address is matched on the address it
    /// was made against, and lands.
    #[test]
    fn an_address_edit_matches_on_the_base_address() {
        let (_dir, path) = registry(CLI_ROW);
        let before = load_rows(&path).unwrap().remove(0);
        let mut after = before.clone();
        after.host = Hostname::parse("Moved.Example").unwrap();
        after.user = Some(SshUser::parse("ops").unwrap());
        after.port = SshPort::DEFAULT;
        apply(
            &path,
            &[DeckEdit::Update {
                before,
                after: after.clone(),
            }],
        )
        .unwrap();
        assert_eq!(load_rows(&path).unwrap(), [after]);
    }

    /// Issue #1350's review: one save's deck edits are one transaction. The
    /// second edit here is refused — another writer hand-edited the deck's host
    /// (into one ssh would misread), so the row is no longer at the address the
    /// update was made against — and the first edit, an add, must not be
    /// published either.
    #[test]
    fn a_batch_whose_later_edit_fails_publishes_none_of_it() {
        let (_dir, path) = registry(CLI_ROW);
        let before = load_rows(&path).unwrap().remove(0);
        let hand_edited = std::fs::read_to_string(&path)
            .unwrap()
            .replace("dev@build.example.com", "dev@bad host");
        std::fs::write(&path, &hand_edited).unwrap();

        let mut after = before.clone();
        after.user = Some(SshUser::parse("ops").unwrap());
        let result = apply(
            &path,
            &[
                DeckEdit::Add(row("fedcba9876543210", "new.example")),
                DeckEdit::Update { before, after },
            ],
        );
        assert!(matches!(result, Err(ApplyError::Conflict)), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            hand_edited,
            "the add before the failing edit was published"
        );
    }

    #[test]
    fn a_batch_lands_every_edit_in_one_write() {
        let (_dir, path) = registry(CLI_ROW);
        let prod = load_rows(&path).unwrap().remove(0);
        let mut moved = prod.clone();
        moved.port = SshPort::parse(2200).unwrap();
        apply(
            &path,
            &[
                DeckEdit::Add(row("aaaa", "a.example")),
                DeckEdit::Add(row("bbbb", "b.example")),
                DeckEdit::Update {
                    before: prod,
                    after: moved,
                },
                DeckEdit::Remove(row("aaaa", "a.example")),
            ],
        )
        .unwrap();
        let rows = load_rows(&path).unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["n-prod", "bbbb"]);
        assert_eq!(rows[0].port.get(), 2200);
    }

    #[test]
    fn edits_name_exactly_what_changed() {
        let a = row("aaaa", "a.example");
        let b = row("bbbb", "b.example");
        let mut b2 = b.clone();
        b2.port = SshPort::parse(2022).unwrap();
        let c = row("cccc", "c.example");
        assert_eq!(edits(&[a.clone(), b.clone()], &[a.clone(), b.clone()]), []);
        assert_eq!(
            edits(&[a.clone(), b.clone()], &[b2.clone(), c.clone()]),
            [
                DeckEdit::Update {
                    before: b,
                    after: b2
                },
                DeckEdit::Add(c),
                DeckEdit::Remove(a),
            ]
        );
    }

    #[test]
    fn removing_a_deck_drops_only_that_row() {
        let (_dir, path) = registry(CLI_ROW);
        apply(&path, &[DeckEdit::Add(row("abcd", "other.example"))]).unwrap();
        let prod = load_rows(&path).unwrap().remove(0);
        apply(&path, &[DeckEdit::Remove(prod)]).unwrap();
        let ids: Vec<_> = load_rows(&path)
            .unwrap()
            .into_iter()
            .map(|row| row.id.as_str().to_string())
            .collect();
        assert_eq!(ids, ["abcd"]);
    }

    #[test]
    fn migration_merges_a_deck_present_in_both_lists_by_address() {
        let (_dir, path) = registry(CLI_ROW);
        // Same host (in another case), same login, same port as the CLI row.
        let legacy = [
            full_row("0123456789abcdef", "Build.Example.com"),
            row("1111222233334444", "fresh.example"),
        ];
        let remap = migrate(&path, &legacy).unwrap();
        assert_eq!(
            remap,
            [],
            "the CLI row had no id, so it takes the desktop's"
        );

        let entries = RemotesFile::load(&path).unwrap().remotes;
        assert_eq!(entries.len(), 2, "no duplicate: {entries:?}");
        assert_eq!(entries[0].name, "prod");
        assert_eq!(entries[0].id.as_deref(), Some("0123456789abcdef"));
        assert_eq!(entries[0].jump_host.as_deref(), Some("bastion"));
        assert_eq!(entries[0].version, "0.40.0", "the CLI's fields stand");
        assert_eq!(entries[1].name, "fresh.example");
        assert_eq!(entries[1].version, deck_list::UNMANAGED_VERSION);

        // Idempotent: a second run (a crash before desktop.toml was rewritten)
        // adds nothing and changes nothing.
        let after_first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(migrate(&path, &legacy).unwrap(), []);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after_first);
    }

    /// Issue #1350's review: a CLI row `prod` with no id answers to the
    /// derived id `n-prod`, so a legacy row `n-prod` at the same address is
    /// the same deck — and the fields only the legacy row carried must still
    /// reach the registry, since `desktop.toml` loses them next. The registry
    /// row's own values stand, and a retry writes nothing.
    #[test]
    fn migration_into_a_row_answering_to_the_legacy_id_keeps_legacy_only_fields() {
        let (_dir, path) = registry(&format!("{CLI_ROW}key = \"~/.ssh/cli_key\"\n"));
        let legacy = [RemoteEndpointSettings {
            identity: Some(KeyPath::parse("~/.ssh/legacy_key").unwrap()),
            jump: Some(HostAlias::parse("bastion").unwrap()),
            port: SshPort::parse(2222).unwrap(),
            user: Some(SshUser::parse("dev").unwrap()),
            ..row("n-prod", "build.example.com")
        }];
        assert_eq!(migrate(&path, &legacy).unwrap(), []);

        let entries = RemotesFile::load(&path).unwrap().remotes;
        assert_eq!(entries.len(), 1, "no duplicate: {entries:?}");
        assert_eq!(entries[0].jump_host.as_deref(), Some("bastion"));
        assert_eq!(
            entries[0].key.as_deref(),
            Some("~/.ssh/cli_key"),
            "the registry row's own value is never overwritten"
        );
        assert_eq!(entries[0].socket, None);
        assert_eq!(deck_list::deck_id(&entries[0]), "n-prod");

        let after_first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(migrate(&path, &legacy).unwrap(), []);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            after_first,
            "the retry wrote"
        );
    }

    #[test]
    fn migration_remaps_a_deck_whose_registry_row_already_has_an_id() {
        let (_dir, path) = registry(&format!("{CLI_ROW}id = \"cli-own-id\"\n"));
        let legacy = [full_row("0123456789abcdef", "build.example.com")];
        let remap = migrate(&path, &legacy).unwrap();
        assert_eq!(
            remap,
            [(
                EndpointId::parse("0123456789abcdef").unwrap(),
                EndpointId::parse("cli-own-id").unwrap()
            )]
        );
        assert_eq!(RemotesFile::load(&path).unwrap().remotes.len(), 1);
        assert_eq!(migrate(&path, &legacy).unwrap(), remap, "idempotent");
    }

    /// Issue #1350's review: a registry row that merely shares a legacy deck's
    /// id — a different address — is not that deck. The legacy deck used to be
    /// skipped, then deleted from `desktop.toml`, so it was in neither list and
    /// a selection of it pointed at the unrelated deck.
    #[test]
    fn migration_keeps_a_legacy_deck_whose_id_an_unrelated_deck_holds() {
        let (_dir, path) = registry(
            "[[remotes]]\nname = \"other\"\ntype = \"ssh\"\nhost = \"other.example\"\n\
             port = 22\nversion = \"0.40.0\"\nadded_at = \"x\"\nid = \"0123456789abcdef\"\n",
        );
        let legacy = [full_row("0123456789abcdef", "legacy.example")];
        let remap = migrate(&path, &legacy).unwrap();
        let fresh = EndpointId::parse("0123456789abcdef-2").unwrap();
        assert_eq!(
            remap,
            [(
                EndpointId::parse("0123456789abcdef").unwrap(),
                fresh.clone()
            )]
        );

        let rows = load_rows(&path).unwrap();
        assert_eq!(rows.len(), 2, "both decks are kept: {rows:?}");
        assert_eq!(rows[0].host.as_str(), "other.example");
        assert_eq!(rows[0].id.as_str(), "0123456789abcdef");
        assert_eq!(rows[1].host.as_str(), "legacy.example");
        assert_eq!(rows[1].id, fresh);
        assert_eq!(
            rows[1].jump.as_ref().map(HostAlias::as_str),
            Some("bastion")
        );

        // Idempotent: the retry after a crash before desktop.toml was rewritten
        // adds nothing, writes nothing, and re-points the selection the same way.
        let after_first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(migrate(&path, &legacy).unwrap(), remap);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after_first);
    }

    /// The same collision, where the legacy deck's address matches a CLI row
    /// with no id: it takes a fresh id rather than the one the unrelated deck
    /// holds, so the list never has two rows with one id.
    #[test]
    fn migration_merging_into_a_cli_row_does_not_reuse_a_colliding_id() {
        let (_dir, path) = registry(&format!(
            "{CLI_ROW}\n[[remotes]]\nname = \"other\"\ntype = \"ssh\"\n\
             host = \"other.example\"\nport = 22\nversion = \"0.40.0\"\nadded_at = \"x\"\n\
             id = \"0123456789abcdef\"\n"
        ));
        let legacy = [full_row("0123456789abcdef", "build.example.com")];
        let remap = migrate(&path, &legacy).unwrap();
        let fresh = EndpointId::parse("0123456789abcdef-2").unwrap();
        assert_eq!(
            remap,
            [(
                EndpointId::parse("0123456789abcdef").unwrap(),
                fresh.clone()
            )]
        );
        let ids: Vec<_> = load_rows(&path)
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(ids, [fresh, EndpointId::parse("0123456789abcdef").unwrap()]);
        let after_first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(migrate(&path, &legacy).unwrap(), remap, "idempotent");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after_first);
    }

    #[test]
    fn a_fresh_id_fits_and_is_unused() {
        let taken = |ids: &[&str]| -> Vec<RemoteEntry> {
            ids.iter()
                .map(|id| RemoteEntry {
                    name: format!("n{id}"),
                    kind: "ssh".to_string(),
                    host: "h".to_string(),
                    port: 22,
                    key: None,
                    version: "1".to_string(),
                    added_at: "x".to_string(),
                    upgraded_at: None,
                    last_connected: None,
                    id: Some(id.to_string()),
                    user: None,
                    jump_host: None,
                    socket: None,
                    install: None,
                    binary: None,
                    platform: None,
                    windows_binary: None,
                })
                .collect()
        };
        let base = EndpointId::parse("abc").unwrap();
        assert_eq!(fresh_id(&base, &taken(&["abc"])).as_str(), "abc-2");
        assert_eq!(fresh_id(&base, &taken(&["abc", "abc-2"])).as_str(), "abc-3");
        let long = EndpointId::parse(&"a".repeat(64)).unwrap();
        let id = fresh_id(&long, &taken(&[long.as_str()]));
        assert_eq!(id.as_str().len(), 64);
        assert!(id.as_str().ends_with("-2"), "{id:?}");
    }

    #[test]
    fn migration_does_not_merge_decks_that_differ_in_login_or_port() {
        let (_dir, path) = registry(CLI_ROW);
        let other_user = RemoteEndpointSettings {
            user: Some(SshUser::parse("ops").unwrap()),
            ..full_row("aaaa", "build.example.com")
        };
        let other_port = RemoteEndpointSettings {
            port: SshPort::DEFAULT,
            ..full_row("bbbb", "build.example.com")
        };
        migrate(&path, &[other_user, other_port]).unwrap();
        let names: Vec<_> = RemotesFile::load(&path)
            .unwrap()
            .remotes
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(
            names,
            ["prod", "build.example.com", "dev-build.example.com"]
        );
    }

    /// The library's id rule and the desktop's `EndpointId::parse` must agree,
    /// or a derived id could be one the desktop refuses.
    #[test]
    fn the_shared_id_rule_agrees_with_endpoint_id() {
        let long = "a".repeat(65);
        for raw in [
            "abc",
            "A-b_9",
            "",
            "local",
            "LOCAL",
            "all",
            "All",
            "has space",
            "a.b",
            "é",
            &long,
            "0123456789abcdef",
        ] {
            assert_eq!(
                deck_list::is_usable_deck_id(raw),
                EndpointId::parse(raw).is_ok(),
                "{raw:?}"
            );
        }
    }

    // -- names (issue #1426) ------------------------------------------------

    fn named(id: &str, host: &str, name: &str) -> RemoteEndpointSettings {
        RemoteEndpointSettings {
            name: Some(DeckName::parse(name).unwrap()),
            ..row(id, host)
        }
    }

    #[test]
    fn a_deck_added_with_a_name_is_stored_under_it() {
        let (_dir, path) = registry("");
        apply(&path, &[DeckEdit::Add(named("abc", "h.example", "lab"))]).unwrap();

        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(entry.name, "lab");
        assert_eq!(
            load_rows(&path).unwrap(),
            [named("abc", "h.example", "lab")]
        );
    }

    #[test]
    fn a_deck_added_under_a_taken_name_is_refused_and_nothing_is_written() {
        let (_dir, path) = registry(CLI_ROW);
        let before = std::fs::read_to_string(&path).unwrap();

        let error = apply(
            &path,
            &[
                DeckEdit::Add(row("first", "one.example")),
                DeckEdit::Add(named("second", "two.example", "prod")),
            ],
        )
        .unwrap_err();

        assert!(
            matches!(&error, ApplyError::DuplicateName { name } if name == "prod"),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "A daemon named 'prod' already exists.");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "the batch is one transaction: the first add is not published either"
        );
    }

    /// Scenario: a window whose list predates a rename saves an unrelated
    /// change. The save carries the old name for that deck, and it must not
    /// rename the deck back: a save never writes a name to an existing deck.
    #[test]
    fn a_save_never_renames_an_existing_deck() {
        let (_dir, path) = registry(CLI_ROW);
        let loaded = load_rows(&path).unwrap();
        rename(&path, &loaded[0], "production").unwrap();

        let stale = loaded.clone();
        let mut changed = loaded.clone();
        changed[0].name = Some(DeckName::parse("something-else").unwrap());
        assert_eq!(
            edits(&stale, &changed),
            [],
            "a name-only difference is no edit"
        );

        changed[0].port = SshPort::parse(2200).unwrap();
        apply(&path, &edits(&stale, &changed)).unwrap();
        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(entry.name, "production");
        assert_eq!(entry.port, 2200);
    }

    /// Scenario: `remote add prod` wrote a row with no `id`, so the desktop
    /// knows the deck as `n-prod`. Renaming it from the desktop keeps that id,
    /// so the same row is found by the same id afterwards.
    #[test]
    fn renaming_a_cli_deck_keeps_its_id() {
        let (_dir, path) = registry(CLI_ROW);
        let before = load_rows(&path).unwrap();
        assert_eq!(before[0].id.as_str(), "n-prod");

        rename(&path, &before[0], "production").unwrap();

        let after = load_rows(&path).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, before[0].id);
        assert_eq!(
            after[0].name.as_ref().map(DeckName::as_str),
            Some("production")
        );
        assert_eq!(
            RemoteEndpointSettings {
                name: None,
                ..after[0].clone()
            },
            RemoteEndpointSettings {
                name: None,
                ..before[0].clone()
            },
            "nothing but the name moved"
        );
    }

    /// Scenario: the window loaded `prod`, a CLI row with no `id`, so it knows
    /// the deck as `n-prod`. In a terminal `prod` is removed and a new `prod`
    /// added at another host, which also answers to `n-prod`. Renaming from
    /// the stale window is refused and writes nothing: it must not rename the
    /// new deck.
    #[test]
    fn a_stale_rename_does_not_rename_a_deck_re_added_under_the_same_name() {
        let (_dir, path) = registry(CLI_ROW);
        let shown = load_rows(&path).unwrap().remove(0);
        assert_eq!(shown.id.as_str(), "n-prod");

        let replacement = CLI_ROW.replace("build.example.com", "other.example.com");
        assert_ne!(replacement, CLI_ROW);
        std::fs::write(&path, &replacement).unwrap();
        assert_eq!(
            load_rows(&path).unwrap()[0].id,
            shown.id,
            "the id is reused"
        );

        let error = rename(&path, &shown, "production").unwrap_err();

        assert!(matches!(error, RenameDeckError::Changed), "{error:?}");
        assert_eq!(
            error.to_string(),
            "That daemon changed since this window loaded it, so it was not renamed. It is \
             shown as it is now; try again."
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
    }

    /// Scenario: the window loaded `prod`; meanwhile it was renamed to
    /// `staging` elsewhere. Renaming it from the window to `production` is
    /// refused, so the other rename is not silently replaced.
    #[test]
    fn a_stale_rename_does_not_replace_a_rename_made_elsewhere() {
        let (_dir, path) = registry(CLI_ROW);
        let shown = load_rows(&path).unwrap().remove(0);
        rename(&path, &shown, "staging").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let error = rename(&path, &shown, "production").unwrap_err();

        assert!(matches!(error, RenameDeckError::Changed), "{error:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let fresh = load_rows(&path).unwrap().remove(0);
        rename(&path, &fresh, "production").unwrap();
        assert_eq!(
            load_rows(&path).unwrap()[0]
                .name
                .as_ref()
                .map(DeckName::as_str),
            Some("production"),
            "the row as it is now renames"
        );
    }

    /// Scenario: a row written before the naming rule is called `my deck`.
    /// The desktop shows it by its address (no name) under a hashed `h-…` id;
    /// renaming it to `legacy` works through that id, and the desktop then
    /// shows it by the new name under the same id.
    #[test]
    fn a_deck_whose_stored_name_breaks_the_rule_can_be_renamed() {
        let (_dir, path) = registry(&CLI_ROW.replace("\"prod\"", "\"my deck\""));
        let shown = load_rows(&path).unwrap().remove(0);
        assert!(shown.id.as_str().starts_with("h-"), "{}", shown.id.as_str());
        assert_eq!(shown.name, None, "shown by its address");

        rename(&path, &shown, "legacy").unwrap();

        let after = load_rows(&path).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, shown.id, "the same id");
        assert_eq!(after[0].name.as_ref().map(DeckName::as_str), Some("legacy"));
    }

    /// Scenario: a row with an `id` of its own is called `my deck`, a name
    /// the rule refuses, so the window shows it by its address. Elsewhere its
    /// name changes to `other deck` — also refused — keeping the id and the
    /// address. Renaming from the stale window is refused and writes nothing:
    /// "both names are refused" is not "it is the name the window showed".
    #[test]
    fn a_stale_rename_does_not_replace_another_refused_name() {
        let with_id = CLI_ROW
            .replace("\"prod\"", "\"my deck\"")
            .replace("type = ", "id = \"deck-1\"\ntype = ");
        let (_dir, path) = registry(&with_id);
        let shown = load_rows(&path).unwrap().remove(0);
        assert_eq!(shown.id.as_str(), "deck-1");
        assert_eq!(shown.name, None, "shown by its address");
        assert_eq!(shown.name_digest, Some(NameDigest::of("my deck")));

        let renamed_elsewhere = with_id.replace("\"my deck\"", "\"other deck\"");
        std::fs::write(&path, &renamed_elsewhere).unwrap();
        let now = load_rows(&path).unwrap().remove(0);
        assert_eq!(
            (&now.id, base_address(&now)),
            (&shown.id, base_address(&shown))
        );

        let error = rename(&path, &shown, "legacy").unwrap_err();

        assert!(matches!(error, RenameDeckError::Changed), "{error:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), renamed_elsewhere);
        rename(&path, &now, "legacy").unwrap();
        assert_eq!(
            load_rows(&path).unwrap()[0]
                .name
                .as_ref()
                .map(DeckName::as_str),
            Some("legacy"),
            "the row as it is now renames"
        );
    }

    /// Scenario: the window shows `prod`; in a terminal `remote remove prod`
    /// takes it out of the deck list. Renaming it from the window is refused
    /// with "no longer listed", writes nothing, and — like a deck
    /// that changed — is a refusal after which the window is handed the list
    /// as it is on disk, so the removed row does not stay on screen.
    #[test]
    fn a_rename_of_a_deck_removed_elsewhere_shows_the_list_on_disk() {
        let (_dir, path) = registry(CLI_ROW);
        let shown = load_rows(&path).unwrap().remove(0);
        std::fs::write(&path, "").unwrap();

        let error = rename(&path, &shown, "production").unwrap_err();

        assert!(matches!(error, RenameDeckError::NotFound), "{error:?}");
        assert_eq!(error.to_string(), "That daemon is no longer listed.");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert!(
            refusal_shows_disk(&error),
            "a removed deck must reload the list"
        );
        // The control: a deck that changed already reloads; a refusal about
        // the name itself leaves the list alone.
        assert!(refusal_shows_disk(&RenameDeckError::Changed));
        assert!(!refusal_shows_disk(&RenameDeckError::DuplicateName {
            name: "staging".into()
        }));
    }

    #[test]
    fn a_refused_rename_says_why_in_the_library_s_words() {
        let (_dir, path) = registry(&format!(
            "{CLI_ROW}\n[[remotes]]\nname = \"staging\"\ntype = \"ssh\"\nhost = \"s.example\"\n\
             port = 22\nversion = \"0.40.0\"\nadded_at = \"2026-01-01T00:00:00Z\"\n"
        ));
        let prod = load_rows(&path).unwrap().remove(0);
        assert_eq!(prod.id.as_str(), "n-prod");

        let duplicate = rename(&path, &prod, "staging").unwrap_err();
        assert_eq!(
            duplicate.to_string(),
            "A daemon named 'staging' already exists."
        );
        let invalid = rename(&path, &prod, "my deck").unwrap_err();
        assert!(
            invalid.to_string().starts_with("Invalid daemon name: "),
            "{invalid}"
        );
        let gone = rename(&path, &row("n-gone", "gone.example"), "x").unwrap_err();
        assert_eq!(gone.to_string(), "That daemon is no longer listed.");
    }

    #[test]
    fn a_name_is_checked_by_the_library_s_rule_against_the_list_as_it_is() {
        let (_dir, path) = registry(CLI_ROW);
        let prod = EndpointId::parse("n-prod").unwrap();

        assert_eq!(check_name(&path, "lab", None).unwrap(), None);
        assert_eq!(
            check_name(&path, "prod", None).unwrap().as_deref(),
            Some("A daemon named 'prod' already exists.")
        );
        assert_eq!(
            check_name(&path, "prod", Some(&prod)).unwrap(),
            None,
            "a deck's own name is no clash when renaming it"
        );
        let invalid = check_name(&path, "-lab", None).unwrap().expect("refused");
        assert_eq!(
            invalid,
            RenameDeckError::InvalidName(deck_list::DeckNameError::BadStart).to_string()
        );
        let error = rename(&path, &load_rows(&path).unwrap()[0], "-lab").unwrap_err();
        assert_eq!(invalid, error.to_string(), "the check and the rename agree");
    }

    #[test]
    fn the_default_name_is_the_one_a_nameless_add_gets() {
        let (_dir, path) = registry(CLI_ROW);
        let host = Hostname::parse("prod").unwrap();
        let user = SshUser::parse("ops").unwrap();

        let default = default_name(&path, &host, Some(&user)).unwrap();
        assert_eq!(
            default, "ops-prod",
            "`prod` is taken, so the login is added"
        );

        let added = RemoteEndpointSettings {
            user: Some(user),
            ..row("abc", "prod")
        };
        apply(&path, &[DeckEdit::Add(added)]).unwrap();
        assert_eq!(RemotesFile::load(&path).unwrap().remotes[1].name, default);
    }

    /// A row `remote add` wrote for a Windows host (PRD #164): its recorded
    /// platform and the deck binary the host's `where` found.
    const WINDOWS_CLI_ROW: &str = "[[remotes]]\nname = \"prod\"\ntype = \"ssh\"\n\
        host = \"dev@build.example.com\"\nport = 2222\nversion = \"0.40.0\"\n\
        added_at = \"2026-01-01T00:00:00Z\"\nplatform = \"windows-amd64\"\n\
        windows_binary = 'C:\\Users\\dev\\scoop\\shims\\dot-agent-deck.exe'\n";

    /// The registry's one row's `platform` and `windows_binary`.
    fn windows_keys(path: &Path) -> (Option<String>, Option<String>) {
        let entry = RemotesFile::load(path).unwrap().remotes.remove(0);
        (
            entry.platform,
            entry
                .windows_binary
                .map(|binary| binary.as_str().to_string()),
        )
    }

    fn recorded_windows_keys() -> (Option<String>, Option<String>) {
        (
            Some("windows-amd64".to_string()),
            Some(r"C:\Users\dev\scoop\shims\dot-agent-deck.exe".to_string()),
        )
    }

    /// PRD #164: the desktop edits a field of a Windows-host deck that is not
    /// part of its address (its ssh key) and renames it, and the row keeps the platform and the deck binary
    /// `remote add` recorded, neither of which the desktop shows.
    #[test]
    fn an_edit_and_a_rename_keep_a_windows_rows_platform_and_binary() {
        let (_dir, path) = registry(WINDOWS_CLI_ROW);
        assert_eq!(windows_keys(&path), recorded_windows_keys());

        let before = load_rows(&path).unwrap().remove(0);
        let mut after = before.clone();
        after.identity = Some(KeyPath::parse("~/.ssh/windows_key").unwrap());
        apply(
            &path,
            &[DeckEdit::Update {
                before,
                after: after.clone(),
            }],
        )
        .unwrap();
        assert_eq!(
            RemotesFile::load(&path).unwrap().remotes[0].key.as_deref(),
            Some("~/.ssh/windows_key")
        );
        assert_eq!(
            windows_keys(&path),
            recorded_windows_keys(),
            "after the edit"
        );

        let shown = load_rows(&path).unwrap().remove(0);
        rename(&path, &shown, "production").unwrap();
        assert_eq!(
            RemotesFile::load(&path).unwrap().remotes[0].name,
            "production"
        );
        assert_eq!(
            windows_keys(&path),
            recorded_windows_keys(),
            "after the rename"
        );
    }

    /// PRD #164: moving a Windows-host deck to another host from the desktop
    /// drops the recorded platform and deck binary with it, since the new host
    /// may be another operating system; `remote test` learns it again.
    #[test]
    fn moving_a_windows_row_to_another_host_drops_its_platform_and_binary() {
        let (_dir, path) = registry(WINDOWS_CLI_ROW);
        let before = load_rows(&path).unwrap().remove(0);
        let mut after = before.clone();
        after.host = Hostname::parse("other.example.com").unwrap();
        apply(&path, &[DeckEdit::Update { before, after }]).unwrap();
        let entry = &RemotesFile::load(&path).unwrap().remotes[0];
        assert_eq!(entry.host, "dev@other.example.com");
        assert_eq!(windows_keys(&path), (None, None));
    }
}

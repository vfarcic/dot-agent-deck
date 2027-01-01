//! PRD #2662 M9a (design section 3): what a deck in a cluster keeps in its
//! state directory so that its agents outlive a restart of its process.
//!
//! - [`FORMAT_FILE`] holds the one format number for everything here, as
//!   JSON (`{"format": 1}`). A daemon that finds a higher number stops before
//!   it writes anything ([`check`]).
//! - [`MAP_FILE`], owner-only, is the actor map: one [`SavedAgent`] for each
//!   agent the deck runs, written before Substrate is asked for its actor
//!   and removed once the agent is closed. A map that cannot be read stops
//!   the daemon, rather than leave its actors unaccounted for.
//! - [`LOCK_FILE`] is held while the daemon runs, so two processes never
//!   adopt the same agents.
//!
//! The map also keeps the id the deck's agent ids belong to, and the next
//! agent id: every daemon process of the deck names that id beside its own
//! process id ([`ClusterState::agent_ids`],
//! [`crate::daemon_protocol::AttachResponse::agent_ids`]), and never hands
//! out an agent id an earlier process gave. So a client that binds its
//! agents to that id finds each agent id still naming the agent it named
//! after a restart, and keeps the agent's pane.
//!
//! On start ([`ClusterState::open`]), an entry whose agent never reported
//! starting is a failed start, whose actor is deleted and which stays listed
//! until a person closes it ([`SavedAgent::failed`]); every other entry is
//! adopted: registered again under its own id and pane, its link attached
//! anew, its agent never started again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// The file holding the format number.
pub const FORMAT_FILE: &str = "cluster-state-format";

/// The actor map.
pub const MAP_FILE: &str = "actor-map.json";

/// The lock a running daemon holds.
pub const LOCK_FILE: &str = "cluster-state.lock";

/// The format this build writes and reads.
pub const FORMAT: u32 = 1;

/// Why a daemon stops at a format newer than its own.
pub const NEWER: &str =
    "This deck's saved state was written by a newer DOT Deck. Upgrade the deck again.";

/// Where a saved agent's host is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedHost {
    /// A Substrate actor, by its name in the deck's atespace.
    Actor { name: String },
    /// In an `e2e` build: a direct agent host on this machine
    /// ([`crate::agent_link::direct`]), by its directory, the address it
    /// listens on and its process.
    Direct {
        dir: PathBuf,
        addr: String,
        pid: u32,
    },
}

/// One agent of the deck, as the actor map keeps it, by its session key: a
/// restart of its pane gives the agent on the same host a new id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedAgent {
    /// The agent's id in the registry, which it keeps.
    pub agent_id: String,
    /// The capability its deck commands present
    /// ([`crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY`]).
    pub capability: String,
    /// What it was started with: the parts of the start a new registration
    /// needs.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub rows: u16,
    pub cols: u16,
    /// The environment its sandbox was started with
    /// ([`crate::agent_pty::remote_pane_env`]): the deck's own variables,
    /// placeholders and git settings, never a value the sandbox did not get.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub tab_membership: Option<crate::agent_pty::TabMembership>,
    #[serde(default)]
    pub agent_type: Option<crate::event::AgentType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authoring_kind: Option<crate::authoring_seeds::AuthoringKind>,
    /// The work it serves, which its adoption goes on serving: the new
    /// daemon's work journal marks the attempt before it interrupted.
    #[serde(default)]
    pub work_id: Option<crate::work_journal::WorkId>,
    /// Where its host is, and the key its link attaches with.
    pub host: SavedHost,
    pub session_key: String,
    /// The host process's identity, read at the first attach: a host that
    /// restarted lost the agent.
    #[serde(default)]
    pub boot_id: Option<String>,
    /// The generation running on the host.
    pub generation: u32,
    /// Whether its host was ever reached. Until then the actor may not
    /// exist, or exist only half made: a start that never got this far is a
    /// failed one, and its actor is deleted.
    #[serde(default)]
    pub started: bool,
    /// Why its actor could not be deleted when its session ended (security
    /// audit of M9a part 2, finding 6). Such an agent is never adopted: each
    /// daemon start deletes it again until that works, and the Substrate
    /// settings name it meanwhile ([`ClusterState::not_deleted`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_deleted: Option<String>,
    /// Its session ended and the deck began deleting its actor (re-audit of
    /// M9a part 2, R2). Written before the deletion is asked for, so it does
    /// not depend on the write of [`Self::not_deleted`]'s reason after a
    /// deletion fails: an agent so marked is never adopted, and each daemon
    /// start deletes it again until that is confirmed, as one with a reason.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closing: bool,
    /// PRD #2662 M9h: it never started, and is listed with why until a person
    /// closes it, whichever daemon process runs by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<FailedStart>,
    /// PRD #2662 M9h: the start from a repository the deck prepared for it
    /// ([`super::repository::PreparedRepositoryStart::prepared`]), kept as
    /// long as the agent is listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The repository its host cloned, with the branch and the folder the
    /// agent starts in (review of M9a part 2, finding 4): an adopted agent's
    /// pane restart starts there again, in the clone the host kept. Its URL
    /// holds no credential ([`crate::substrate::repository`] refuses one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<crate::agent_link::frame::Checkout>,
    /// PRD #2662 M9f: what it was approved as, for one from a repository: the
    /// next daemon process runs it again only while that is
    /// ([`super::repository_runs::may_run_again`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<super::repository::ApprovedStart>,
    /// PRD #2662 M9g: the size its sandbox was made with, and who named it.
    #[serde(default)]
    pub size: super::sizes::AgentSize,
    /// The sites a person allowed for this agent alone, as they are in force
    /// (review of M9a part 2, finding 7): an adopted agent's next network
    /// change is written with them, so its actor keeps reaching them. Host
    /// names and patterns, never a credential.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    /// PRD #2662 M9c: what the running agent was started to sign in with:
    /// for each credential its host and the Secret's name, never a value. A
    /// later daemon process writes the agent's policy with these, whatever
    /// the deck's credentials list says by then, until the agent starts
    /// again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credentials: super::credentials::Access,
    /// How the agent last said it stands, shown again once it is adopted
    /// (review of M9a part 2, finding 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SavedStatus>,
    /// The ids of the messages for this agent it has not confirmed (queued,
    /// or taken and not confirmed): they are not sent again after a restart,
    /// and the clients name them (review of M9a part 2, finding 7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed: Vec<String>,
}

/// PRD #2662 M9h: why a [`SavedAgent`] never started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedStart {
    /// The reason its pane and its card gave, with nothing in it that looks
    /// like a credential.
    pub why: String,
    /// The cluster had no room for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_room: bool,
    /// Its host is gone: nothing of it is left but this entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_gone: bool,
}

/// PRD #2662 M9a: how an agent last said it stands, as the actor map keeps
/// it: its session, its kind and its status, never what it was doing (no
/// tool, prompt or detail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedStatus {
    pub session_id: String,
    pub agent_type: crate::event::AgentType,
    pub event_type: crate::event::EventType,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// PRD #2662 M9h: which provider limit stopped it, while one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<SavedBlock>,
}

/// PRD #2662 M9h: a provider's limit an agent waits on. The provider's own
/// message is not kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBlock {
    pub kind: crate::quota_block::BlockedKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
}

/// PRD #2662 M9a (final review, finding 3): the next revision of a card
/// status to save, taken where the deck folds the report it shows, so saves
/// that finish out of order are put back in that order
/// ([`crate::agent_link::remote_pty::RemoteLaunch::save_status`]).
pub fn next_status_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
}

impl SavedStatus {
    /// What the map keeps of a card of `agent_type` in hook session
    /// `session_id` that shows `status` (re-review of M9a part 2, finding
    /// 1): the card's own standing, as the deck folded the agent's reports,
    /// kept as the one event that shows it again. Working of any kind is
    /// kept as `Thinking`, so the map is written when the standing changes,
    /// not at each tool the agent runs. A blocked card keeps which limit it
    /// waits on (`blocked`). `None` for a status this build does not know, and
    /// for a session id that is not plain ([`plain_session_id`]).
    pub fn of_card(
        session_id: &str,
        agent_type: &crate::event::AgentType,
        status: &crate::state::SessionStatus,
        blocked: Option<&crate::quota_block::BlockedReason>,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Option<Self> {
        use crate::event::EventType as E;
        use crate::state::SessionStatus as S;
        let blocked = blocked.filter(|_| *status == S::Blocked);
        let event_type = match status {
            S::Thinking | S::Working | S::Compacting => E::Thinking,
            S::WaitingForInput => E::WaitingForInput,
            S::Idle | S::Waiting => E::Idle,
            S::Error => E::Error,
            S::Blocked => E::QuotaBlocked,
            S::Unknown => return None,
        };
        if !plain_session_id(session_id) {
            return None;
        }
        Some(Self {
            session_id: session_id.to_string(),
            agent_type: agent_type.clone(),
            event_type,
            // The card counts a block from when it was reported.
            timestamp: blocked
                .and_then(|why| chrono::DateTime::from_timestamp_millis(why.detected_at_ms))
                .unwrap_or(timestamp),
            blocked: blocked.map(|why| SavedBlock {
                kind: why.kind,
                resets_at_ms: why.resets_at_ms,
            }),
        })
    }

    /// Whether `other` says the same of the agent: then the map is not
    /// written again.
    pub fn same_standing(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.agent_type == other.agent_type
            && self.event_type == other.event_type
            && self.blocked == other.blocked
    }

    /// The event that shows it again for the agent `agent_id` in `pane_id`,
    /// as its own report would: the event's other fields are their defaults.
    pub fn event(&self, pane_id: &str, agent_id: &str) -> Option<crate::event::AgentEvent> {
        use crate::quota_block as quota;
        let mut metadata = std::collections::HashMap::new();
        if let Some(block) = &self.blocked {
            let now = chrono::Utc::now().timestamp_millis();
            metadata.insert(
                quota::QUOTA_BLOCKED_KIND_METADATA_KEY,
                block.kind.as_wire().to_string(),
            );
            if let Some(at) = block
                .resets_at_ms
                .filter(|at| quota::reset_at_is_plausible(*at, now))
            {
                metadata.insert(
                    quota::QUOTA_BLOCKED_RESETS_AT_MS_METADATA_KEY,
                    at.to_string(),
                );
            }
        }
        serde_json::from_value(serde_json::json!({
            "session_id": self.session_id,
            "agent_type": self.agent_type,
            "event_type": self.event_type,
            "timestamp": self.timestamp,
            "pane_id": pane_id,
            "agent_id": agent_id,
            "metadata": metadata,
        }))
        .ok()
    }
}

/// The longest session id the map keeps.
const SESSION_ID_MAX: usize = 128;

/// Whether `id`, which the agent's hook report supplies, has the shape of a
/// session id the map may keep (re-audit of M9a part 2, R3): at most
/// [`SESSION_ID_MAX`] letters, digits and `-`, `_`, `.`, `:`, the characters
/// of the UUIDs and prefixed ids the supported agents report, and no known
/// token ([`super::repository::holds_credential`]). A status with any other
/// is not saved.
fn plain_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= SESSION_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && !super::repository::holds_credential(id)
}

/// What [`MAP_FILE`] holds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Map {
    format: u32,
    /// The id the deck's agent ids belong to: the first daemon process's
    /// own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_ids: Option<String>,
    /// The lowest agent id no process of the deck has handed out.
    #[serde(default)]
    next_agent_id: u64,
    agents: Vec<SavedAgent>,
}

/// Whether the state in `dir` may be used by this build, read before
/// anything is written there: `Err` holds why the daemon stops.
pub fn check(dir: &Path) -> Result<(), String> {
    match read_trusted(&dir.join(FORMAT_FILE)) {
        Ok(bytes) => {
            let format = parse_format(&bytes).ok_or_else(|| {
                format!(
                    "This deck's saved state cannot be read: {FORMAT_FILE} in {} holds no format \
                     number. It was not started.",
                    dir.display()
                )
            })?;
            if format > u64::from(FORMAT) {
                return Err(NEWER.into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "This deck's saved state cannot be read: {}: {e}. It was not started.",
                dir.join(FORMAT_FILE).display()
            ));
        }
    }
    read_map(dir).map(|_| ())
}

/// The format number in `bytes`: the `format` of the JSON object the deck
/// writes.
fn parse_format(bytes: &[u8]) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    value.get("format")?.as_u64()
}

/// Where the actor map cannot be parsed and why, without its words: serde's
/// own message repeats the value it refused, which may be a credential put
/// in the wrong field (audit F2 of the combined M9c).
pub(crate) fn parse_error(e: &serde_json::Error) -> String {
    use serde_json::error::Category;
    let what = match e.classify() {
        Category::Syntax => "it is not valid JSON",
        Category::Eof => "it ends early",
        Category::Data => "a field holds a value of the wrong kind or an unknown name",
        Category::Io => "it could not be read",
    };
    format!("{what}, at line {} column {}", e.line(), e.column())
}

fn read_map(dir: &Path) -> Result<Map, String> {
    let path = dir.join(MAP_FILE);
    match read_trusted(&path) {
        Ok(bytes) => {
            let mut map: Map = serde_json::from_slice(&bytes).map_err(|e| {
                format!(
                    "This deck's actor map {} cannot be read ({}), so the agents it lists \
                     cannot be found again. It was not started: restore the file, or move it \
                     away to start without them, and delete their actors yourself.",
                    path.display(),
                    parse_error(&e)
                )
            })?;
            if map.format > FORMAT {
                return Err(NEWER.into());
            }
            // Re-audit of M9a part 2, R1: the clients show the ids; anything
            // not shaped as an inbox message id is dropped. Recheck 6 of M9a,
            // F2: and only the most recent are kept.
            for agent in &mut map.agents {
                agent
                    .unconfirmed
                    .retain(|id| crate::inbox::is_valid_message_id(id));
                agent.unconfirmed = crate::agent_pty::newest(&agent.unconfirmed).to_vec();
                // A grant whose host or Secret reference has a shape the
                // deck never makes is not given again. Only the shape is
                // checked: the map is trusted, owner-only state.
                agent
                    .credentials
                    .retain(super::credentials::Grant::is_sound);
            }
            Ok(map)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::default()),
        Err(e) => Err(format!(
            "This deck's actor map {} cannot be read: {e}. It was not started.",
            path.display()
        )),
    }
}

/// Read the deck's own file at `path` (re-audit of M9a part 2, R1): opened
/// without following a symlink, it must be a regular file this process's
/// user owns that no other user can write. Anything else is refused, as an
/// unreadable file is: the map says which actors the deck deletes, and the
/// state directory being owner-only now says nothing of a file put there
/// before it was. On Windows the owner and the DACL answer the same questions
/// ([`crate::platform::fsperm::refuse_untrusted_file`]).
pub(crate) fn read_trusted(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    crate::platform::fsperm::set_open_without_following(&mut options);
    let opened = options.open(path);
    // `O_NOFOLLOW` refuses a symlink with `ELOOP`, which is said as such. On
    // Windows the link itself opens, and is refused below.
    #[cfg(unix)]
    let opened = opened.map_err(|e| {
        if e.raw_os_error() == Some(libc::ELOOP) {
            return std::io::Error::new(std::io::ErrorKind::InvalidData, "it is a symlink");
        }
        e
    });
    let mut file = opened?;
    #[cfg(windows)]
    crate::platform::fsperm::refuse_untrusted_file(&file)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "it is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != crate::platform::paths::current_uid() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("it is owned by uid {}, not this deck's", metadata.uid()),
            ));
        }
        if metadata.mode() & 0o022 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "another user can write it",
            ));
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Refuse a state directory another user owns (re-audit of M9a part 2, R1):
/// [`crate::platform::fsperm::ensure_owner_only_dir`] makes it owner-only,
/// which a daemon running as root does to anyone's directory.
#[cfg(unix)]
fn refuse_foreign_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(dir)
        .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
    let ours = crate::platform::paths::current_uid();
    if metadata.uid() != ours {
        return Err(format!(
            "{}: it is owned by uid {}, not this deck's (uid {ours}), so its saved state cannot              be trusted. It was not started.",
            dir.display(),
            metadata.uid()
        ));
    }
    Ok(())
}

/// The deck's saved state while its daemon runs.
#[derive(Debug)]
pub struct ClusterState {
    dir: PathBuf,
    agent_ids: String,
    next_agent_id: AtomicU64,
    agents: Mutex<BTreeMap<String, SavedAgent>>,
    /// The session keys of the agents this process is deleting now: marked
    /// [`SavedAgent::closing`], and not yet a problem to show.
    deleting: Mutex<BTreeSet<String>>,
    /// Why this process kept the host of an agent whose session ended on its
    /// own (final audit of M9a, F1): it could not record that the agent was
    /// closing. Not written: the map on disk is left as it was.
    kept: Mutex<BTreeMap<String, String>>,
    /// The unconfirmed message ids of each agent this process adopted (re-review
    /// of M9a part 2, finding 2), with the generation adopted: kept in the
    /// map, whatever this process's inbox holds, as long as that run of the
    /// agent lasts. The clients naming them is no sign that a person read
    /// them, so a later restart names them again. Oldest first, at most
    /// [`crate::agent_pty::UNCONFIRMED_CAP`], the most recent; dropped when
    /// the agent is forgotten, and ignored once a newer run of it starts.
    adopted: Mutex<BTreeMap<String, (u32, Vec<String>)>>,
    /// Whether the map was missing at this start, though the deck had run
    /// before: somebody moved it away, or it was lost.
    map_missing: bool,
    /// Held for the daemon's life.
    _lock: std::fs::File,
}

/// PRD #2662 M9a: what a person is told when a close is refused because the
/// actor map could not record that the agent is closing
/// ([`ClusterState::closing`]).
pub fn close_not_recorded(error: &std::io::Error) -> String {
    format!(
        "The agent was not closed: the deck could not record that it is closing ({error}). It is kept as it was; close it again to retry."
    )
}

impl ClusterState {
    /// Check the state in `dir` ([`check`]), take its lock, write the format
    /// number when there is none yet, and read the map. A deck with no
    /// [`Self::agent_ids`] yet takes this process's own id for it.
    pub fn open(dir: &Path) -> Result<Arc<Self>, String> {
        Self::open_as(dir, || {
            crate::daemon_protocol::try_daemon_instance_id().map(str::to_string)
        })
    }

    /// [`Self::open`], with `own_id` for this process's id.
    pub fn open_as(
        dir: &Path,
        own_id: impl FnOnce() -> Result<String, &'static str>,
    ) -> Result<Arc<Self>, String> {
        // Owner-only, and not a symlink, before anything in it is read or
        // written: the map holds link session keys and pane capabilities.
        #[cfg(unix)]
        {
            crate::platform::fsperm::ensure_owner_only_dir(dir)
                .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
            refuse_foreign_dir(dir)?;
        }
        // One handle checks the folder and makes it private.
        #[cfg(windows)]
        std::fs::create_dir_all(dir)
            .map_err(|e| e.to_string())
            .and_then(|()| crate::platform::fsperm::make_own_dir_private(dir))
            .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        // Early, so a newer deck's state is refused without waiting for the
        // lock; and again once it is held, which is the check that counts:
        // another process may have moved the format while this one waited.
        check(dir)?;
        let lock = lock(&dir.join(LOCK_FILE))?;
        check(dir)?;
        let ran_before = dir.join(FORMAT_FILE).exists();
        let map_missing = ran_before && !dir.join(MAP_FILE).exists();
        if !ran_before {
            write_owner_only(
                dir,
                &dir.join(FORMAT_FILE),
                serde_json::json!({ "format": FORMAT })
                    .to_string()
                    .as_bytes(),
            )
            .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        }
        let map = read_map(dir)?;
        let next_agent_id = map
            .agents
            .iter()
            .filter_map(|agent| agent.agent_id.parse::<u64>().ok())
            .map(|n| n.saturating_add(1))
            .fold(map.next_agent_id.max(1), u64::max);
        let fresh = map.agent_ids.is_none();
        let agent_ids = match map.agent_ids {
            Some(id) => id,
            None => own_id().map_err(|why| format!("{why}. It was not started."))?,
        };
        let state = Arc::new(Self {
            dir: dir.to_path_buf(),
            agent_ids,
            next_agent_id: AtomicU64::new(next_agent_id),
            agents: Mutex::new(
                map.agents
                    .into_iter()
                    .map(|agent| (agent.session_key.clone(), agent))
                    .collect(),
            ),
            deleting: Mutex::default(),
            kept: Mutex::default(),
            adopted: Mutex::default(),
            map_missing,
            _lock: lock,
        });
        if fresh {
            let agents = state.lock_agents();
            state
                .write(&agents)
                .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        }
        Ok(state)
    }

    /// PRD #2662 M9e: the directory the state is in, which holds the
    /// removal's note ([`crate::substrate::removal::MARKER_FILE`]).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether the map was missing when this process started, though the deck
    /// had run before: the deck may have agents it does not list.
    pub fn map_missing(&self) -> bool {
        self.map_missing
    }

    /// The id this deck's agent ids belong to, which every daemon process of
    /// the deck names its agents with: the first process's own id.
    pub fn agent_ids(&self) -> &str {
        &self.agent_ids
    }

    /// The lowest agent id no process of this deck has handed out.
    pub fn next_agent_id(&self) -> u64 {
        self.next_agent_id.load(Ordering::SeqCst)
    }

    /// Note that agent id `id` was handed out, on disk before this returns
    /// when it moves [`Self::next_agent_id`]. An error leaves
    /// [`Self::next_agent_id`] where it was, and the id must not be used: the
    /// next daemon process could hand it out again.
    pub fn note_agent_id(&self, id: &str) -> std::io::Result<()> {
        let Some(next) = id.parse::<u64>().ok().map(|n| n.saturating_add(1)) else {
            return Ok(());
        };
        let agents = self.lock_agents();
        let before = self.next_agent_id();
        if before >= next {
            return Ok(());
        }
        self.next_agent_id.store(next, Ordering::SeqCst);
        self.write(&agents)
            .inspect_err(|_| self.next_agent_id.store(before, Ordering::SeqCst))
    }

    fn lock_agents(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, SavedAgent>> {
        self.agents.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every agent the map holds.
    pub fn agents(&self) -> Vec<SavedAgent> {
        self.lock_agents().values().cloned().collect()
    }

    /// The names of the sandboxes in the map, an agent's that is closing
    /// included.
    pub fn actors(&self) -> std::collections::BTreeSet<String> {
        let agents = self.lock_agents();
        let names = agents.values().filter_map(|agent| match &agent.host {
            SavedHost::Actor { name } => Some(name.clone()),
            SavedHost::Direct { .. } => None,
        });
        names.collect()
    }

    /// Keep `agent`, replacing any entry of its session key, on disk before
    /// this returns.
    pub fn save(&self, agent: SavedAgent) -> std::io::Result<()> {
        let mut agents = self.lock_agents();
        agents.insert(agent.session_key.clone(), agent);
        self.write(&agents)
    }

    /// Change the entry of `session_key`, if there is one.
    /// An error leaves the entry as it was.
    pub fn update(
        &self,
        session_key: &str,
        change: impl FnOnce(&mut SavedAgent),
    ) -> std::io::Result<()> {
        let mut agents = self.lock_agents();
        let Some(agent) = agents.get_mut(session_key) else {
            return Ok(());
        };
        let before = agent.clone();
        change(agent);
        if *agent == before {
            return Ok(());
        }
        let written = self.write(&agents);
        if written.is_err() {
            agents.insert(session_key.to_string(), before);
        }
        written
    }

    /// Forget the agent of `session_key`: it was closed and its actor
    /// deleted. The prepared start it came from goes with the last agent of
    /// it. An error keeps the entry.
    pub fn forget(&self, session_key: &str) -> std::io::Result<()> {
        // Recheck 5 of M9a, P3: the agent is gone, and so are its messages.
        self.drop_unconfirmed(session_key);
        let mut agents = self.lock_agents();
        let Some(agent) = agents.remove(session_key) else {
            return Ok(());
        };
        if let Err(e) = self.write(&agents) {
            agents.insert(session_key.to_string(), agent);
            return Err(e);
        }
        #[cfg(unix)]
        super::repository_runs::agent_gone(self.dir(), &agent, agents.values());
        Ok(())
    }

    /// `session_key`'s agent is about to be closed and its host ended
    /// (re-audit of M9a part 2, R2): mark it [`SavedAgent::closing`] first,
    /// so a later daemon start deletes it rather than adopting it even when
    /// what [`Self::ended`] writes is lost. A write that fails leaves the
    /// agent as it was, unmarked, and says why: the close is then refused
    /// (the orchestrator's 2026-12-17 decision), and a later one tries again.
    /// `Ok` for an agent the map does not hold, or already marked.
    pub fn closing(&self, session_key: &str) -> std::io::Result<()> {
        let mut agents = self.lock_agents();
        let Some(agent) = agents.get_mut(session_key) else {
            return Ok(());
        };
        if !agent.closing {
            agent.closing = true;
            if let Err(e) = self.write(&agents) {
                if let Some(agent) = agents.get_mut(session_key) {
                    agent.closing = false;
                }
                return Err(e);
            }
        }
        self.lock_deleting().insert(session_key.to_string());
        self.lock_kept().remove(session_key);
        Ok(())
    }

    /// A person closes `session_key`'s agent: [`Self::closing`], and in the
    /// same write the end of its [`SavedAgent::failed`], so a deck that stops
    /// from here on does not list it again. One whose host is gone is
    /// forgotten.
    pub fn close(&self, session_key: &str) -> std::io::Result<()> {
        let failed = {
            let agents = self.lock_agents();
            agents.get(session_key).and_then(|kept| kept.failed.clone())
        };
        let Some(failed) = failed else {
            return self.closing(session_key);
        };
        if failed.host_gone {
            return self.forget(session_key);
        }
        self.update(session_key, |kept| {
            kept.failed = None;
            kept.closing = true;
        })?;
        self.closing(session_key)
    }

    /// `session_key`'s agent did not start, for `why`, `no_room` when the
    /// cluster had none for it: it stays in the map,
    /// on disk before its host is ended, until [`Self::close`]. Nothing for
    /// one being closed, or whose reason is kept already.
    pub fn start_failed(&self, session_key: &str, why: &str, no_room: bool) -> std::io::Result<()> {
        self.update(session_key, |kept| {
            if !kept.closing && kept.failed.is_none() {
                kept.failed = Some(FailedStart {
                    why: why.to_string(),
                    no_room,
                    ..FailedStart::default()
                });
            }
        })
    }

    /// Whether the map can be written now: written again as it is (PRD #2662
    /// M9b).
    pub fn check_writable(&self) -> std::io::Result<()> {
        self.write(&self.lock_agents())
    }

    /// `session_key`'s agent ended without being closed, and its host, which
    /// may hold its work, was kept (PRD #2662 M9b), or [`Self::closing`]
    /// failed (final audit of M9a, F1), with `why`: shown by
    /// [`Self::not_deleted`] until a close records it. Not on disk: the entry
    /// there is a running agent's, so the next daemon process, of this
    /// version or an earlier one, adopts the agent if it can reach it.
    pub fn kept(&self, session_key: &str, why: String) {
        self.lock_kept().insert(session_key.to_string(), why);
    }

    fn lock_kept(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The session of `session_key`'s agent ended and `done` says whether
    /// its host was ended with it: forget the agent once it was (one that
    /// never started stays, its host gone, until [`Self::close`]), and keep it
    /// with the reason otherwise, for the next daemon start to end it. A
    /// failed write keeps the entry as [`Self::closing`] left it, in memory
    /// with the reason too, so this process names it and the next start
    /// deletes it rather than adopting it.
    pub fn ended(&self, session_key: &str, done: &Result<(), String>) {
        let kept = match done {
            Ok(()) if self.agent_failed(session_key) => self.update(session_key, |kept| {
                if let Some(failed) = &mut kept.failed {
                    failed.host_gone = true;
                }
                kept.not_deleted = None;
            }),
            Ok(()) => self.forget(session_key),
            Err(why) => {
                let mut agents = self.lock_agents();
                match agents.get_mut(session_key) {
                    Some(agent) => {
                        agent.not_deleted = Some(why.clone());
                        self.write(&agents)
                    }
                    None => Ok(()),
                }
            }
        };
        self.lock_deleting().remove(session_key);
        // Kept at first, then closed: what is shown is how the close went.
        self.lock_kept().remove(session_key);
        if let Err(e) = kept {
            tracing::warn!(error = %e, "cluster state: the actor map could not be written");
        }
    }

    fn agent_failed(&self, session_key: &str) -> bool {
        self.lock_agents()
            .get(session_key)
            .is_some_and(|kept| kept.failed.is_some())
    }

    /// Generation `generation` of `session_key`'s agent was adopted with
    /// `ids` unconfirmed, oldest first: keep them in the map as long as that
    /// run lasts, the most recent [`crate::agent_pty::UNCONFIRMED_CAP`].
    pub fn hold_unconfirmed(&self, session_key: &str, generation: u32, ids: &[String]) {
        if !ids.is_empty() {
            self.lock_adopted().insert(
                session_key.to_string(),
                (generation, crate::agent_pty::newest(ids).to_vec()),
            );
        }
    }

    /// Recheck 6 of M9a, R2 and R3: keep `current`, the ids of the messages
    /// this process's inbox holds unconfirmed for generation `generation` of
    /// agent `agent_id`, oldest first, as the map's unconfirmed messages of
    /// `session_key`'s agent, after those its adopted run had not confirmed
    /// before, at most [`crate::agent_pty::UNCONFIRMED_CAP`], the most recent.
    /// Nothing is written once the map names another agent or generation
    /// there: a count read before a pane restart does not reach the run
    /// after it.
    pub fn keep_unconfirmed(
        &self,
        session_key: &str,
        agent_id: &str,
        generation: u32,
        current: Vec<String>,
    ) -> std::io::Result<()> {
        let mut ids = self.adopted_unconfirmed(session_key, generation);
        for id in current {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let ids = crate::agent_pty::newest(&ids).to_vec();
        self.update(session_key, |kept| {
            if kept.agent_id == agent_id && kept.generation == generation {
                kept.unconfirmed = ids;
            }
        })
    }

    /// A new run of `session_key`'s agent started, or the agent was
    /// forgotten: the messages the adopted run had not confirmed are not
    /// kept for it any more (recheck 5 of M9a, F2 and P3).
    pub fn drop_unconfirmed(&self, session_key: &str) {
        self.lock_adopted().remove(session_key);
    }

    /// The ids [`Self::hold_unconfirmed`] keeps for generation `generation`
    /// of `session_key`'s agent; none for another generation.
    pub fn adopted_unconfirmed(&self, session_key: &str, generation: u32) -> Vec<String> {
        self.lock_adopted()
            .get(session_key)
            .filter(|(adopted, _)| *adopted == generation)
            .map(|(_, ids)| ids.clone())
            .unwrap_or_default()
    }

    fn lock_adopted(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (u32, Vec<String>)>> {
        self.adopted.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_deleting(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.deleting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The agents whose actor was to be deleted and may still be there, but
    /// for the ones being deleted now: deleted again every hour
    /// ([`super::tidy`]).
    pub fn left_to_delete(&self) -> Vec<SavedAgent> {
        let deleting = self.lock_deleting().clone();
        let agents = self.lock_agents();
        let left = agents.values().filter(|agent| {
            !agent.failed.as_ref().is_some_and(|failed| failed.host_gone)
                && !deleting.contains(&agent.session_key)
                && (agent.closing || agent.not_deleted.is_some())
        });
        left.cloned().collect()
    }

    /// What a person is shown of the agents whose actor could not be
    /// deleted: one sentence each.
    pub fn not_deleted(&self) -> Vec<String> {
        let deleting = self.lock_deleting().clone();
        let kept = self.lock_kept().clone();
        self.lock_agents()
            .values()
            .filter(|agent| !agent.failed.as_ref().is_some_and(|failed| failed.host_gone))
            .filter_map(|agent| {
                let sandbox = match &agent.host {
                    SavedHost::Actor { name } => format!("the sandbox {name}"),
                    #[allow(unreachable_patterns)]
                    _ => "the host".to_string(),
                };
                if let Some(why) = kept.get(&agent.session_key) {
                    return Some(format!(
                        "agent {} ended, but {sandbox} was kept: {why}. \
                         Close the agent to delete it.",
                        agent.agent_id
                    ));
                }
                let why = match agent.not_deleted.as_deref() {
                    Some(why) => why,
                    None if agent.closing && !deleting.contains(&agent.session_key) => {
                        "its deletion was not confirmed"
                    }
                    None => return None,
                };
                let what = if agent.failed.is_some() {
                    "did not start"
                } else {
                    "was closed"
                };
                Some(format!(
                    "agent {} {what}, but {sandbox} could not be deleted: {why}. \
                     DOT Deck tries again within the hour.",
                    agent.agent_id
                ))
            })
            .collect()
    }

    fn write(&self, agents: &BTreeMap<String, SavedAgent>) -> std::io::Result<()> {
        let map = Map {
            format: FORMAT,
            agent_ids: Some(self.agent_ids.clone()),
            next_agent_id: self.next_agent_id(),
            agents: agents.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&map).map_err(std::io::Error::other)?;
        write_owner_only(&self.dir, &self.dir.join(MAP_FILE), &bytes)
    }
}

/// Write `bytes` to `path` in `dir` whole or not at all, readable by its owner
/// only, through a temporary file created exclusively, under a random name
/// ([`crate::agent_hook_config::write_atomic_owner_only`]).
pub(crate) fn write_owner_only(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::agent_hook_config::write_atomic_owner_only(dir, path, bytes)
}

/// Take the lock at `path`, waiting a little for a daemon that is exiting.
/// The lock file is opened without following a symlink, must be a regular
/// file, and is made owner-only.
fn lock(path: &Path) -> Result<std::fs::File, String> {
    let refused = |e: std::io::Error| format!("{}: {e}. It was not started.", path.display());
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    // 0o600 on Unix; on Windows the `WRITE_DAC` the owner-only DACL below is
    // set through, with the read and write the lock needs.
    crate::platform::fsperm::set_create_mode_owner_only_readable(&mut options);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    // A link opens as itself, which is no regular file.
    #[cfg(windows)]
    crate::platform::fsperm::set_open_without_following(&mut options);
    let file = options.open(path).map_err(refused)?;
    if !file.metadata().map_err(refused)?.is_file() {
        return Err(refused(std::io::Error::other("not a regular file")));
    }
    crate::platform::fsperm::set_file_owner_only(&file).map_err(refused)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(
                    "Another DOT Deck process is using this deck's saved state. It was not started."
                        .into(),
                );
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("{}: {e}. It was not started.", path.display()));
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use spec::spec;

    pub(in crate::substrate) fn agent(id: &str) -> SavedAgent {
        SavedAgent {
            agent_id: id.into(),
            capability: "cap".into(),
            command: Some("widget-agent".into()),
            cwd: None,
            display_name: None,
            rows: 24,
            cols: 80,
            env: Vec::new(),
            tab_membership: None,
            agent_type: None,
            authoring_kind: None,
            work_id: None,
            host: SavedHost::Actor {
                name: format!("d1-p{id}-c"),
            },
            session_key: id.repeat(64),
            boot_id: None,
            generation: 1,
            started: false,
            not_deleted: None,
            closing: false,
            failed: None,
            run: None,
            checkout: None,
            approved: None,
            size: Default::default(),
            allowed: Vec::new(),
            credentials: Vec::new(),
            status: None,
            unconfirmed: Vec::new(),
        }
    }

    /// Scenario: A deck saves two agents, marks one started and forgets the other, then a second process opens the same state. It reads the started one back as written, the map is readable only by its owner, and the format file holds this build's number.
    #[spec("substrate/restart/006")]
    #[test]
    fn restart_006_the_actor_map_is_read_back_as_written() {
        let dir = tempfile::tempdir().unwrap();
        {
            let state = ClusterState::open(dir.path()).unwrap();
            state.save(agent("1")).unwrap();
            state.save(agent("2")).unwrap();
            state.update(&"1".repeat(64), |a| a.started = true).unwrap();
            state.forget(&"2".repeat(64)).unwrap();
        }
        let state = ClusterState::open(dir.path()).unwrap();
        let mut want = agent("1");
        want.started = true;
        assert_eq!(state.agents(), vec![want]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(MAP_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        assert_eq!(
            parse_format(&std::fs::read(dir.path().join(FORMAT_FILE)).unwrap()),
            Some(u64::from(FORMAT))
        );
    }

    /// Scenario: A deck saves an agent of each kind with what it signs in with, beside grants the deck never makes: a credential sent to another host, one for a host no policy names, and a token in place of a Secret's name. The next process reads back every grant the deck made and none of the others.
    #[spec("substrate/creds/022")]
    #[test]
    fn creds_022_only_grants_the_deck_could_have_made_are_read_back() {
        use super::super::credential_list::listed;
        use super::super::credentials::{Credential, Grant, granted};
        use crate::event::AgentType;
        let list = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("claude-subscription", "s/claude/token"),
            ("openai", "s/openai/api-key"),
            ("git:github.com", "s/github"),
            ("git:gitlab.example.com", "s/gitlab"),
            ("custom:x.example.com", "s/own/key,env=MODELS_KEY"),
        ]);
        let token = format!("sk-ant-{}", "fake0token1".repeat(10));
        let custom = |env: &str| {
            Credential::Custom(super::super::credential_list::Custom {
                env: env.into(),
                header: "authorization".into(),
                prefix: "Bearer ".into(),
            })
        };
        let never = [
            (Credential::AnthropicKey, "evil.example.com", "s/a/b"),
            (Credential::GitToken, "github.com", "s/github/token"),
            (Credential::GitBasic, "*.example.com", "s/github/basic"),
            (Credential::OpenAiKey, "api.openai.com", token.as_str()),
            (custom("MODELS_KEY"), "*.example.com", "s/own/key"),
            (custom("PATH"), "x.example.com", "s/own/key"),
        ]
        .map(|(credential, host, secret)| Grant {
            credential,
            host: host.into(),
            secret: secret.into(),
        });
        for kind in [AgentType::ClaudeCode, AgentType::OpenCode, AgentType::Codex] {
            let made = granted(Some(&kind), &list);
            let dir = tempfile::tempdir().unwrap();
            let mut saved = agent("1");
            saved.credentials = made.iter().chain(&never).cloned().collect();
            ClusterState::open(dir.path()).unwrap().save(saved).unwrap();
            let state = ClusterState::open(dir.path()).unwrap();
            assert_eq!(state.agents()[0].credentials, made, "{kind:?}");
        }
    }

    /// A credential put by mistake where the actor map names a credential's
    /// kind, its host or its Secret is refused with where the map is wrong,
    /// and none of the refused value is repeated (audit F2 of the combined
    /// M9c).
    #[test]
    fn a_malformed_saved_credential_is_refused_without_its_value() {
        let token = format!("sk-ant-api03-{}", "Fk7x2m9q4w".repeat(8));
        for field in ["credential", "host", "secret"] {
            let dir = tempfile::tempdir().unwrap();
            ClusterState::open(dir.path())
                .unwrap()
                .save(agent("1"))
                .unwrap();
            let path = dir.path().join(MAP_FILE);
            let mut map: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let mut grant = serde_json::json!({
                "credential": "anthropic_key",
                "host": "api.anthropic.com",
                "secret": "s/anthropic/api-key",
            });
            grant[field] = if field == "credential" {
                serde_json::json!(token)
            } else {
                serde_json::json!({"value": token})
            };
            map["agents"][0]["credentials"] = serde_json::json!([grant]);
            write_owner_only(dir.path(), &path, map.to_string().as_bytes()).unwrap();
            std::fs::remove_file(dir.path().join(LOCK_FILE)).unwrap();
            let refused = check(dir.path()).unwrap_err();
            assert!(refused.contains("actor map"), "{field}: {refused}");
            assert!(refused.contains("line 1 column"), "{field}: {refused}");
            assert!(!refused.contains("sk-ant"), "{field}: {refused}");
            assert!(!refused.contains("Fk7x2m9q4w"), "{field}: {refused}");
        }
    }

    /// Scenario: The format file holds a number above this build's, then this build's number without the object the deck writes, then text that is not JSON; last, the actor map is cut in half. Each time the state is refused with the reason, before the lock or anything else is written.
    #[spec("substrate/restart/007")]
    #[test]
    fn restart_007_a_newer_format_or_a_cut_map_is_refused_before_writing() {
        for (format, reason) in [
            (serde_json::json!({"format": FORMAT + 1}).to_string(), NEWER),
            (FORMAT.to_string(), "holds no format number"),
            ("not JSON".to_string(), "holds no format number"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            // As a deck writes it: owner-only on Unix and, on Windows, with a
            // protected owner-only DACL, which the state directory being made
            // owner-only when it is opened leaves alone.
            write_owner_only(dir.path(), &dir.path().join(FORMAT_FILE), format.as_bytes()).unwrap();
            let refused = ClusterState::open(dir.path()).unwrap_err();
            assert!(refused.contains(reason), "{format}: {refused}");
            assert!(!dir.path().join(LOCK_FILE).exists());
        }
        let dir = tempfile::tempdir().unwrap();
        ClusterState::open(dir.path())
            .unwrap()
            .save(agent("1"))
            .unwrap();
        let map = std::fs::read(dir.path().join(MAP_FILE)).unwrap();
        std::fs::write(dir.path().join(MAP_FILE), &map[..map.len() / 2]).unwrap();
        std::fs::remove_file(dir.path().join(LOCK_FILE)).unwrap();
        let refused = check(dir.path()).unwrap_err();
        assert!(refused.contains("actor map"), "{refused}");
        assert!(!dir.path().join(LOCK_FILE).exists());
    }

    /// Scenario: A cluster deck's first daemon process opens its saved state, names its agents with its own id and hands out agent ids 1 to 3; the next process, opening the same state, names its agents with the first process's id and hands out 4 next, even though no saved agent holds an id past 1. Agent ids a client holds so keep naming the agents they named.
    #[spec("substrate/restart/012")]
    #[test]
    fn restart_012_agent_ids_outlive_the_daemon_process() {
        let dir = crate::test_temp::tempdir().unwrap();
        let first = ClusterState::open_as(dir.path(), || Ok("first-process".into())).unwrap();
        assert_eq!(first.agent_ids(), "first-process");
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        registry.set_cluster_state(Arc::clone(&first));
        let ids: Vec<String> = (0..3)
            .map(|_| registry.reserve_spawn_for_test(None).0)
            .collect();
        assert_eq!(ids, ["1", "2", "3"]);
        first.save(agent("1")).unwrap();
        drop(registry);
        drop(first);

        let next = ClusterState::open_as(dir.path(), || Ok("next-process".into())).unwrap();
        assert_eq!(
            next.agent_ids(),
            "first-process",
            "the first process's id is kept"
        );
        assert_eq!(next.next_agent_id(), 4);
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        registry.set_cluster_state(Arc::clone(&next));
        assert_eq!(registry.reserve_spawn_for_test(None).0, "4");
    }

    /// Scenario: The deck's state directory is a symlink, so opening its saved state is refused and nothing is written where it points; a directory others may enter is made owner-only; a map left readable by others becomes owner-only on the next write; a symlink planted at the old fixed temporary name, or at the lock's name, is never written through.
    #[cfg(unix)]
    #[spec("substrate/restart/014")]
    #[test]
    fn restart_014_the_saved_state_is_kept_private() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let own = || Ok::<_, &'static str>("p".to_string());

        let root = crate::test_temp::tempdir().unwrap();
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let linked = root.path().join("linked");
        symlink(&elsewhere, &linked).unwrap();
        assert!(ClusterState::open_as(&linked, own).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

        let dir = root.path().join("state");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        std::fs::write(dir.join(MAP_FILE), r#"{"format":1,"agents":[]}"#).unwrap();
        std::fs::set_permissions(dir.join(MAP_FILE), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let target = root.path().join("target");
        std::fs::write(&target, "untouched").unwrap();
        symlink(&target, dir.join("actor-map.tmp")).unwrap();
        let state = ClusterState::open_as(&dir, own).unwrap();
        state.save(agent("1")).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(MAP_FILE)), 0o600);
        assert_eq!(mode(&dir.join(FORMAT_FILE)), 0o600);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        drop(state);

        let locked = root.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        symlink(&target, locked.join(LOCK_FILE)).unwrap();
        assert!(ClusterState::open_as(&locked, own).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
    }

    /// Scenario: One daemon process holds the deck's saved state while another waits for it, having found the format it reads. Before the first lets go, the volume's format number moves past this build's. The waiting process, once it holds the lock, reads the number again and stops with the newer-state message instead of writing or adopting.
    #[spec("substrate/restart/015")]
    #[test]
    fn restart_015_the_format_is_checked_again_once_the_lock_is_held() {
        let dir = crate::test_temp::tempdir().unwrap();
        let first = ClusterState::open_as(dir.path(), || Ok("first".into())).unwrap();
        let path = dir.path().to_path_buf();
        let waiting = std::thread::spawn(move || {
            ClusterState::open_as(&path, || Ok("next".into())).map(drop)
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        let format = dir.path().join(FORMAT_FILE);
        std::fs::write(
            &format,
            serde_json::json!({ "format": FORMAT + 1 }).to_string(),
        )
        .unwrap();
        drop(first);
        assert_eq!(waiting.join().unwrap(), Err(NEWER.to_string()));
    }

    /// Scenario: An agent is adopted with twenty unconfirmed messages; the deck keeps the sixteen most recent for it. They are dropped once a new run of the agent starts, and an agent forgotten after its close keeps none.
    #[spec("substrate/restart/047")]
    #[test]
    fn restart_047_adopted_ids_are_capped_and_dropped_with_their_run() {
        let dir = crate::test_temp::tempdir().unwrap();
        let state = ClusterState::open_as(dir.path(), || Ok("p".into())).unwrap();
        let key = agent("1").session_key;
        state.save(agent("1")).unwrap();
        let ids: Vec<String> = (0..20).map(|n| format!("m-k3xzq2ab-{n:016x}")).collect();
        let generation = agent("1").generation;
        state.hold_unconfirmed(&key, generation, &ids);
        assert_eq!(
            state.adopted_unconfirmed(&key, generation),
            ids[20 - crate::agent_pty::UNCONFIRMED_CAP..]
        );
        assert!(state.adopted_unconfirmed(&key, generation + 1).is_empty());
        state.drop_unconfirmed(&key);
        assert!(state.adopted_unconfirmed(&key, generation).is_empty());
        state.hold_unconfirmed(&key, generation, &ids[..2]);
        state.forget(&key).unwrap();
        assert!(state.adopted_unconfirmed(&key, generation).is_empty());
        assert!(state.agents().is_empty());
    }

    /// Scenario: An agent is taken back with sixteen messages it had not confirmed, and one more is posted to it that it does not confirm either. The deck's saved state keeps the newest sixteen, the new one included and the oldest dropped. A saved state holding twenty is read back as its newest sixteen, and one at the cap keeps all of them.
    #[spec("substrate/restart/050")]
    #[test]
    fn restart_050_the_newest_sixteen_messages_are_kept_across_restarts() {
        use crate::agent_pty::UNCONFIRMED_CAP;
        let dir = crate::test_temp::tempdir().unwrap();
        let id = |n: u64| format!("m-k3xzq2ab-{n:016x}");
        let state = ClusterState::open_as(dir.path(), || Ok("p".into())).unwrap();
        let saved = agent("1");
        let key = saved.session_key.clone();
        state.save(saved.clone()).unwrap();
        let old: Vec<String> = (0..16).map(id).collect();
        state.hold_unconfirmed(&key, saved.generation, &old);
        let newer = id(99);
        state
            .keep_unconfirmed(&key, &saved.agent_id, saved.generation, vec![newer.clone()])
            .unwrap();
        let kept = state.agents()[0].unconfirmed.clone();
        assert_eq!(kept.len(), UNCONFIRMED_CAP);
        assert_eq!(kept.last(), Some(&newer), "the newest is kept: {kept:?}");
        assert!(!kept.contains(&id(0)), "the oldest gives way: {kept:?}");
        assert_eq!(kept[..15], old[1..]);

        let twenty: Vec<String> = (0..20).map(id).collect();
        state
            .update(&key, |a| a.unconfirmed = twenty.clone())
            .unwrap();
        let at_cap: Vec<String> = (100..116).map(id).collect();
        let other = SavedAgent {
            session_key: "c".repeat(64),
            unconfirmed: at_cap.clone(),
            ..agent("2")
        };
        state.save(other.clone()).unwrap();
        drop(state);
        let state = ClusterState::open_as(dir.path(), || Ok("q".into())).unwrap();
        let read = |key: &str| {
            state
                .agents()
                .into_iter()
                .find(|a| a.session_key == key)
                .unwrap()
                .unconfirmed
        };
        assert_eq!(read(&key), twenty[4..]);
        assert_eq!(read(&other.session_key), at_cap);
    }

    /// Scenario: A cluster deck's state directory stops taking writes. Handing out an agent id fails and leaves the saved high-water mark where it was, and changing a saved agent fails and leaves its entry as it was; once the directory takes writes again, the same id is handed out, not one past it.
    #[cfg(unix)]
    #[spec("substrate/restart/029")]
    #[test]
    fn restart_029_an_agent_id_the_map_cannot_keep_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::test_temp::tempdir().unwrap();
        let state = ClusterState::open_as(dir.path(), || Ok("p".into())).unwrap();
        state.save(agent("1")).unwrap();
        let registry = crate::agent_pty::AgentPtyRegistry::new();
        registry.set_cluster_state(Arc::clone(&state));
        let next = state.next_agent_id();
        let cwd = crate::test_temp::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = registry.reserve_spawn_in_for_test(cwd.path());
        let changed = state.update(&agent("1").session_key, |kept| kept.generation = 9);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = refused.expect_err("the id is not handed out").to_string();
        assert!(error.contains("actor map could not be written"), "{error}");
        assert_eq!(state.next_agent_id(), next);
        assert!(changed.is_err());
        assert_eq!(state.agents(), vec![agent("1")]);
        assert_eq!(
            registry.reserve_spawn_in_for_test(cwd.path()).unwrap(),
            next.to_string()
        );
    }

    /// Scenario: A deck's state folder is made owner-only, but an actor map or format file left in it before then is a symlink, or one another user can write, or a folder; the deck refuses to start rather than trust it. A map whose unconfirmed message ids include text that is not an inbox id (a terminal escape, a sentence) is read with those dropped and the real id kept, so only real ids reach the agent's pane.
    #[cfg(unix)]
    #[spec("substrate/restart/030")]
    #[test]
    fn restart_030_a_map_the_deck_cannot_trust_is_refused_and_odd_ids_are_dropped() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let own = || Ok::<_, &'static str>("p".to_string());
        let root = crate::test_temp::tempdir().unwrap();
        let map = r#"{"format":1,"agents":[]}"#;

        let linked = root.path().join("linked");
        std::fs::create_dir(&linked).unwrap();
        let planted = root.path().join("planted.json");
        std::fs::write(&planted, map).unwrap();
        symlink(&planted, linked.join(MAP_FILE)).unwrap();
        let why = ClusterState::open_as(&linked, own).unwrap_err();
        assert!(why.contains("symlink"), "{why}");

        let writable = root.path().join("writable");
        std::fs::create_dir(&writable).unwrap();
        std::fs::write(writable.join(MAP_FILE), map).unwrap();
        std::fs::set_permissions(
            writable.join(MAP_FILE),
            std::fs::Permissions::from_mode(0o666),
        )
        .unwrap();
        let why = ClusterState::open_as(&writable, own).unwrap_err();
        assert!(why.contains("another user can write it"), "{why}");

        let format = root.path().join("format");
        std::fs::create_dir(&format).unwrap();
        symlink(&planted, format.join(FORMAT_FILE)).unwrap();
        assert!(ClusterState::open_as(&format, own).is_err());

        let folder = root.path().join("folder");
        std::fs::create_dir_all(folder.join(MAP_FILE)).unwrap();
        let why = ClusterState::open_as(&folder, own).unwrap_err();
        assert!(why.contains("not a regular file"), "{why}");

        let dir = root.path().join("state");
        let state = ClusterState::open_as(&dir, own).unwrap();
        let real = "m-abcdefgh-0123456789abcdef";
        let mut saved = agent("1");
        saved.unconfirmed = vec![
            real.to_string(),
            "\u{1b}]0;owned\u{7}".to_string(),
            "not a message".to_string(),
        ];
        state.save(saved).unwrap();
        drop(state);
        let state = ClusterState::open_as(&dir, own).unwrap();
        assert_eq!(state.agents()[0].unconfirmed, [real]);
    }

    /// The Windows half of `restart_030`: a saved state somebody else could
    /// have written or pointed elsewhere is refused there too, and the deck's
    /// own is read back.
    #[cfg(windows)]
    #[test]
    fn a_map_another_windows_user_could_have_put_there_is_refused() {
        use crate::platform::fsperm::{grant_users, junction};
        let own = || Ok::<_, &'static str>("p".to_string());
        let root = crate::test_temp::tempdir().unwrap();
        let map = br#"{"format":1,"agents":[]}"#;
        let state = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            write_owner_only(&dir, &dir.join(MAP_FILE), map).unwrap();
            dir
        };

        let private = state("private");
        drop(ClusterState::open_as(&private, own).expect("the deck's own state"));
        drop(ClusterState::open_as(&private, own).expect("and again"));

        // Another user can read it: refused on neither platform.
        let readable = state("readable");
        grant_users(&readable.join(MAP_FILE), "(R)");
        drop(ClusterState::open_as(&readable, own).expect("readable is not writable"));

        for (name, file) in [("map", MAP_FILE), ("format", FORMAT_FILE)] {
            let writable = state(name);
            if file == FORMAT_FILE {
                write_owner_only(&writable, &writable.join(file), br#"{"format":1}"#).unwrap();
            }
            grant_users(&writable.join(file), "(M)");
            let why = ClusterState::open_as(&writable, own).unwrap_err();
            assert!(why.contains("can be changed by"), "{file}: {why}");
        }

        // A junction needs no privilege to create, unlike a symlink.
        let target = state("target");
        for file in [MAP_FILE, FORMAT_FILE, LOCK_FILE] {
            let linked = root.path().join(format!("linked-{file}"));
            std::fs::create_dir(&linked).unwrap();
            junction(&linked.join(file), &target);
            assert!(ClusterState::open_as(&linked, own).is_err(), "{file}");
        }
        let linked = root.path().join("linked-symlink");
        std::fs::create_dir(&linked).unwrap();
        // Refused to a user without the right to create symlinks.
        if std::os::windows::fs::symlink_file(target.join(MAP_FILE), linked.join(MAP_FILE)).is_ok()
        {
            let why = ClusterState::open_as(&linked, own).unwrap_err();
            assert!(why.contains("symlink"), "{why}");
        }

        let folder = root.path().join("folder");
        junction(&folder, &target);
        let why = ClusterState::open_as(&folder, own).unwrap_err();
        assert!(why.contains("link"), "{why}");
        assert!(!target.join(LOCK_FILE).exists(), "nothing written through");
    }

    /// Scenario: A person closes a running agent while the cluster is unreachable and the deck's state volume turns read-only. The deck marks the agent closing before it asks for the deletion; the deletion fails and the reason cannot be written, but this process still names the agent as a problem. The next daemon start finds the mark: it deletes the agent's sandbox again rather than adopting it, names it until that works, and forgets it once it does.
    #[cfg(unix)]
    #[spec("substrate/restart/031")]
    #[test]
    fn restart_031_a_close_whose_deletion_was_not_confirmed_is_deleted_not_adopted() {
        use std::os::unix::fs::PermissionsExt;
        let own = || Ok::<_, &'static str>("p".to_string());
        let root = crate::test_temp::tempdir().unwrap();
        let dir = root.path().join("state");
        let state = ClusterState::open_as(&dir, own).unwrap();
        let mut running = agent("1");
        running.started = true;
        state.save(running.clone()).unwrap();

        state.closing(&running.session_key).unwrap();
        assert!(
            state.not_deleted().is_empty(),
            "not a problem while it is being deleted"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        state.ended(
            &running.session_key,
            &Err("the cluster is unreachable".into()),
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let named = state.not_deleted();
        assert_eq!(named.len(), 1);
        assert!(named[0].contains("the cluster is unreachable"), "{named:?}");
        drop(state);

        let next = ClusterState::open_as(&dir, own).unwrap();
        let named = next.not_deleted();
        assert_eq!(named.len(), 1);
        assert!(
            named[0].contains("its deletion was not confirmed"),
            "{named:?}"
        );
        let (mut removed, mut adopted) = (Vec::new(), Vec::new());
        crate::agent_pty::adopt_or_remove(
            &next,
            |saved| {
                removed.push(saved.agent_id.clone());
                Err("still unreachable".into())
            },
            |saved| {
                adopted.push(saved.agent_id.clone());
                Ok(saved.agent_id.clone())
            },
        );
        assert_eq!(
            (removed.as_slice(), adopted.as_slice()),
            (["1".to_string()].as_slice(), [].as_slice())
        );
        assert!(next.not_deleted()[0].contains("still unreachable"));
        crate::agent_pty::adopt_or_remove(&next, |_| Ok(()), |_| panic!("never adopted"));
        assert!(next.agents().is_empty());
    }

    /// Scenario: The deck saves how an agent's card stands with the agent's session id. A UUID or a prefixed id is kept with the status; one that holds a token-shaped value, a control character or a space, or is far too long, makes the deck save no status at all, so a credential in that field never reaches the volume.
    #[spec("substrate/restart/032")]
    #[test]
    fn restart_032_a_status_is_saved_only_with_a_plain_session_id() {
        let of = |session_id: &str| {
            SavedStatus::of_card(
                session_id,
                &crate::event::AgentType::ClaudeCode,
                &crate::state::SessionStatus::Idle,
                None,
                chrono::Utc::now(),
            )
        };
        for kept in [
            "0b0f3c1e-7d3a-4a5b-9c1d-2e3f4a5b6c7d",
            "ses_4Fh2kQ9",
            "a.b:c",
        ] {
            assert_eq!(of(kept).map(|s| s.session_id).as_deref(), Some(kept));
        }
        let token = format!("ghp_{}", "x".repeat(40));
        for refused in [
            token.clone(),
            format!("session.{token}"),
            "a\u{1b}[2J".to_string(),
            "two words".to_string(),
            String::new(),
            "x".repeat(129),
        ] {
            assert!(of(&refused).is_none(), "{refused:?}");
        }
    }
}

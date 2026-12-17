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
//! starting is a failed start, whose actor is deleted; every other entry is
//! adopted: registered again under its own id and pane, its link attached
//! anew, its agent never started again.

use std::collections::BTreeMap;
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
    /// The repository its host cloned, with the branch and the folder the
    /// agent starts in (review of M9a part 2, finding 4): an adopted agent's
    /// pane restart starts there again, in the clone the host kept. Its URL
    /// holds no credential ([`crate::substrate::repository`] refuses one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<crate::agent_link::frame::Checkout>,
    /// The sites a person allowed for this agent alone, as they are in force
    /// (review of M9a part 2, finding 7): an adopted agent's next network
    /// change is written with them, so its actor keeps reaching them. Host
    /// names and patterns, never a credential.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    /// How the agent last said it stands, shown again once it is adopted
    /// (review of M9a part 2, finding 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<SavedStatus>,
    /// The ids of the messages for this agent it has not confirmed (queued,
    /// or taken and not confirmed): they are not sent again after a restart,
    /// and its pane names them (review of M9a part 2, finding 7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed: Vec<String>,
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
}

impl SavedStatus {
    /// What the map keeps of `event`: working of any kind is kept as
    /// `Thinking`, so the map is written when the agent's standing changes,
    /// not at each tool it runs. `None` for an event that says nothing of
    /// how the agent stands, or that the deck cannot show again without its
    /// detail.
    pub fn of(event: &crate::event::AgentEvent) -> Option<Self> {
        use crate::event::EventType as E;
        let event_type = match &event.event_type {
            E::ToolStart
            | E::ToolEnd
            | E::Thinking
            | E::Compacting
            | E::SubagentStart
            | E::SubagentStop => E::Thinking,
            kept @ (E::WaitingForInput | E::PermissionRequest | E::Idle | E::Error) => kept.clone(),
            _ => return None,
        };
        Some(Self {
            session_id: event.session_id.clone(),
            agent_type: event.agent_type.clone(),
            event_type,
            timestamp: event.timestamp,
        })
    }

    /// Whether `other` says the same of the agent: then the map is not
    /// written again.
    pub fn same_standing(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.agent_type == other.agent_type
            && self.event_type == other.event_type
    }

    /// The event that shows it again for the agent `agent_id` in `pane_id`,
    /// as its own report would: the event's other fields are their defaults.
    pub fn event(&self, pane_id: &str, agent_id: &str) -> Option<crate::event::AgentEvent> {
        serde_json::from_value(serde_json::json!({
            "session_id": self.session_id,
            "agent_type": self.agent_type,
            "event_type": self.event_type,
            "timestamp": self.timestamp,
            "pane_id": pane_id,
            "agent_id": agent_id,
        }))
        .ok()
    }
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
    match std::fs::read(dir.join(FORMAT_FILE)) {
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

/// The format number in `bytes`: a JSON object's `format`, or a bare number.
fn parse_format(bytes: &[u8]) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    value
        .get("format")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.as_u64())
}

fn read_map(dir: &Path) -> Result<Map, String> {
    let path = dir.join(MAP_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let map: Map = serde_json::from_slice(&bytes).map_err(|e| {
                format!(
                    "This deck's actor map {} cannot be read ({e}), so the agents it lists \
                     cannot be found again. It was not started: restore the file, or move it \
                     away to start without them, and delete their actors yourself.",
                    path.display()
                )
            })?;
            if map.format > FORMAT {
                return Err(NEWER.into());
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

/// The deck's saved state while its daemon runs.
#[derive(Debug)]
pub struct ClusterState {
    dir: PathBuf,
    agent_ids: String,
    next_agent_id: AtomicU64,
    agents: Mutex<BTreeMap<String, SavedAgent>>,
    /// Held for the daemon's life.
    _lock: std::fs::File,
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
        crate::platform::fsperm::ensure_owner_only_dir(dir)
            .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        // Early, so a newer deck's state is refused without waiting for the
        // lock; and again once it is held, which is the check that counts:
        // another process may have moved the format while this one waited.
        check(dir)?;
        let lock = lock(&dir.join(LOCK_FILE))?;
        check(dir)?;
        if !dir.join(FORMAT_FILE).exists() {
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
    /// deleted. An error keeps the entry.
    pub fn forget(&self, session_key: &str) -> std::io::Result<()> {
        let mut agents = self.lock_agents();
        let Some(agent) = agents.remove(session_key) else {
            return Ok(());
        };
        let written = self.write(&agents);
        if written.is_err() {
            agents.insert(session_key.to_string(), agent);
        }
        written
    }

    /// The session of `session_key`'s agent ended and `done` says whether
    /// its host was ended with it: forget the agent once it was, and keep it
    /// with the reason otherwise, for the next daemon start to end it.
    pub fn ended(&self, session_key: &str, done: &Result<(), String>) {
        let kept = match done {
            Ok(()) => self.forget(session_key),
            Err(why) => self.update(session_key, |kept| kept.not_deleted = Some(why.clone())),
        };
        if let Err(e) = kept {
            tracing::warn!(error = %e, "cluster state: the actor map could not be written");
        }
    }

    /// What a person is shown of the agents whose actor could not be
    /// deleted: one sentence each.
    pub fn not_deleted(&self) -> Vec<String> {
        self.lock_agents()
            .values()
            .filter_map(|agent| {
                let why = agent.not_deleted.as_deref()?;
                let sandbox = match &agent.host {
                    SavedHost::Actor { name } => format!("the sandbox {name}"),
                    #[allow(unreachable_patterns)]
                    _ => "the host".to_string(),
                };
                Some(format!(
                    "agent {} was closed, but {sandbox} could not be deleted: {why}. \
                     DOT Deck tries again each time it starts.",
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
/// only, through a temporary file freshly made under a name nobody can
/// guess ([`crate::agent_hook_config::write_atomic_owner_only`]).
fn write_owner_only(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::agent_hook_config::write_atomic_owner_only(dir, path, bytes)
}

/// Take the lock at `path`, waiting a little for a daemon that is exiting.
/// The lock file is opened without following a symlink, must be a regular
/// file, and is made owner-only.
fn lock(path: &Path) -> Result<std::fs::File, String> {
    let refused = |e: std::io::Error| format!("{}: {e}. It was not started.", path.display());
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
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
mod tests {
    use super::*;
    use spec::spec;

    fn agent(id: &str) -> SavedAgent {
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
            work_id: None,
            host: SavedHost::Actor {
                name: format!("d1-p{id}-c"),
            },
            session_key: id.repeat(64),
            boot_id: None,
            generation: 1,
            started: false,
            not_deleted: None,
            checkout: None,
            allowed: Vec::new(),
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

    /// Scenario: The format file holds a number above this build's, as an object and as a bare number; then the actor map is cut in half. Each time the state is refused with the reason, before the lock or anything else is written.
    #[spec("substrate/restart/007")]
    #[test]
    fn restart_007_a_newer_format_or_a_cut_map_is_refused_before_writing() {
        for format in [
            serde_json::json!({"format": FORMAT + 1}).to_string(),
            (FORMAT + 1).to_string(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(FORMAT_FILE), &format).unwrap();
            assert_eq!(ClusterState::open(dir.path()).unwrap_err(), NEWER);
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
}

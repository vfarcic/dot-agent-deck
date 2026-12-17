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
//! On start ([`ClusterState::open`]), an entry whose agent never reported
//! starting is a failed start, whose actor is deleted; every other entry is
//! adopted: registered again under its own id and pane, its link attached
//! anew, its agent never started again.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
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
    Direct { dir: PathBuf, addr: String, pid: u32 },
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
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub tab_membership: Option<crate::agent_pty::TabMembership>,
    #[serde(default)]
    pub agent_type: Option<crate::event::AgentType>,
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
}

/// What [`MAP_FILE`] holds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Map {
    format: u32,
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
    agents: Mutex<BTreeMap<String, SavedAgent>>,
    /// Held for the daemon's life.
    _lock: std::fs::File,
}

impl ClusterState {
    /// Check the state in `dir` ([`check`]), take its lock, write the format
    /// number when there is none yet, and read the map.
    pub fn open(dir: &Path) -> Result<Arc<Self>, String> {
        check(dir)?;
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        let lock = lock(&dir.join(LOCK_FILE))?;
        if !dir.join(FORMAT_FILE).exists() {
            write_owner_only(
                &dir.join(FORMAT_FILE),
                serde_json::json!({ "format": FORMAT }).to_string().as_bytes(),
            )
            .map_err(|e| format!("{}: {e}. It was not started.", dir.display()))?;
        }
        let map = read_map(dir)?;
        Ok(Arc::new(Self {
            dir: dir.to_path_buf(),
            agents: Mutex::new(
                map.agents
                    .into_iter()
                    .map(|agent| (agent.session_key.clone(), agent))
                    .collect(),
            ),
            _lock: lock,
        }))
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
    pub fn update(&self, session_key: &str, change: impl FnOnce(&mut SavedAgent)) {
        let mut agents = self.lock_agents();
        let Some(agent) = agents.get_mut(session_key) else {
            return;
        };
        let before = agent.clone();
        change(agent);
        if *agent == before {
            return;
        }
        if let Err(e) = self.write(&agents) {
            tracing::warn!(error = %e, "cluster state: the actor map could not be written");
        }
    }

    /// Forget the agent of `session_key`: it was closed and its actor
    /// deleted.
    pub fn forget(&self, session_key: &str) {
        let mut agents = self.lock_agents();
        if agents.remove(session_key).is_none() {
            return;
        }
        if let Err(e) = self.write(&agents) {
            tracing::warn!(error = %e, "cluster state: the actor map could not be written");
        }
    }

    fn write(&self, agents: &BTreeMap<String, SavedAgent>) -> std::io::Result<()> {
        let map = Map {
            format: FORMAT,
            agents: agents.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&map).map_err(std::io::Error::other)?;
        write_owner_only(&self.dir.join(MAP_FILE), &bytes)
    }
}

/// Write `bytes` to `path` whole or not at all, readable by its owner only.
fn write_owner_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

/// Take the lock at `path`, waiting a little for a daemon that is exiting.
fn lock(path: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("{}: {e}. It was not started.", path.display()))?;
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
            host: SavedHost::Actor {
                name: format!("d1-p{id}-c"),
            },
            session_key: id.repeat(64),
            boot_id: None,
            generation: 1,
            started: false,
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
            state.update(&"1".repeat(64), |a| a.started = true);
            state.forget(&"2".repeat(64));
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
}

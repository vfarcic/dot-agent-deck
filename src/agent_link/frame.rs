//! PRD #2662 M2: the agent link's frames, and their wire codec.
//!
//! Each frame is one binary WebSocket message: `[type u8][flags u8][body]`.
//! Integers are big-endian. A sequenced frame's body starts with its `seq`
//! (`u64`). The rare control frames carry JSON; the hot ones (`IN`, `OUT`,
//! `RESIZE`, `ACK`) are binary.
//!
//! Flag bit 0 ([`FLAG_OPTIONAL`]) marks a frame a receiver may drop when it
//! does not know the type, instead of failing the link: how a later link
//! version adds a frame an older peer can ignore.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// The link protocol version this build speaks; a peer that speaks another is
/// refused. Separate from the TUI↔daemon `PROTOCOL_VERSION`: an agent image's
/// deck need not be the daemon's build, only speak this link version.
pub const LINK_VERSION: u32 = 1;

/// The largest frame either side accepts, header included. `OUT` and `IN`
/// chunks are far smaller; this bounds a hostile or broken peer.
pub const MAX_FRAME_BYTES: usize = 4 << 20;

/// The most one relayed hook connection may carry: its `EVENT{hook}` frame,
/// base64 and JSON and header included, then still fits in
/// [`MAX_FRAME_BYTES`] (1 KiB of headroom for the rest). The host refuses a
/// longer connection whole rather than keep a frame the daemon cannot read.
/// About 3 MiB; a status hook is a few KiB.
pub const MAX_HOOK_BYTES: usize = (MAX_FRAME_BYTES - 1024) / 4 * 3;

/// A frame whose type the receiver does not know may be dropped.
pub const FLAG_OPTIONAL: u8 = 0b0000_0001;

const T_HELLO: u8 = 1;
const T_ATTACH: u8 = 2;
const T_START: u8 = 3;
const T_IN: u8 = 4;
const T_SIGNAL: u8 = 5;
const T_RESIZE: u8 = 6;
const T_OUT: u8 = 7;
const T_EVENT: u8 = 8;
const T_ACK: u8 = 9;
const T_HOOK_REPLY: u8 = 10;
const T_PROCS: u8 = 11;
const T_PROCS_REPLY: u8 = 12;
const T_ERROR: u8 = 13;
const T_INPUT_DONE: u8 = 14;
const T_CONN_OPEN: u8 = 15;
const T_CONN_DATA: u8 = 16;
const T_CONN_EOF: u8 = 17;
const T_CONN_CLOSE: u8 = 18;
const T_MAIL: u8 = 19;
const T_MODE: u8 = 20;
const T_MODE_REPLY: u8 = 21;
const T_INPUT_DISCARDED: u8 = 22;
const T_NET_BLOCKED: u8 = 23;
const T_NET_ALLOW: u8 = 24;
const T_REPOSITORY: u8 = 25;
const T_REPOSITORY_REPLY: u8 = 26;
const T_RING_KEYS: u8 = 27;
const T_RING_KEYS_REPLY: u8 = 28;

/// The most of a logical connection's bytes one [`Sequenced::ConnData`]
/// carries.
pub const CONN_CHUNK: usize = 32 << 10;

/// What a logical connection is the far end of, inside the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ConnKind {
    /// The host's hook socket: newline-delimited hook messages.
    Hook = 1,
    /// The host's agent attach endpoint: the attach protocol's frames.
    Attach = 2,
}

impl ConnKind {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(ConnKind::Hook),
            2 => Some(ConnKind::Attach),
            _ => None,
        }
    }
}

/// One frame of the link, either direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Host→daemon, the host's first frame on a connection (after the
    /// daemon's [`Attach`] proved the session key).
    Hello(Hello),
    /// Daemon→host, the daemon's first frame on a connection.
    Attach(Attach),
    /// A frame of the direction's single ordered log, numbered by `seq`.
    Seq(u64, Sequenced),
    /// Daemon→host: the pane's size. Not sequenced: the latest wins, and the
    /// daemon sends it again after every attach.
    Resize { rows: u16, cols: u16 },
    /// Both: everything up to and including this `seq` was applied.
    Ack(u64),
    /// Daemon→host: bytes the daemon's hook socket answered a relayed hook
    /// connection with; `fin` once the daemon closed it. Best effort.
    HookReply {
        conn: u32,
        fin: bool,
        bytes: Vec<u8>,
    },
    /// Daemon→host: list the actor's processes.
    Procs { req: u32 },
    /// Host→daemon: the answer to [`Frame::Procs`].
    ProcsReply(ProcsReply),
    /// Either: the link cannot go on; the sender closes after it.
    Error(LinkError),
    /// Host→daemon, optional: how many bytes of
    /// `IN` the host is done with since it started, counted once each is
    /// written to the agent's terminal or discarded with a generation that
    /// ended. The daemon keeps at most a window of keystrokes past it.
    InputDone(u64),
    /// Host→daemon, optional: how many of the bytes
    /// [`Frame::InputDone`] counts were discarded with a generation that
    /// ended rather than written. Sent ahead of the `InputDone` that first
    /// counts them, so the daemon never reads a discard as a write (review
    /// Q8).
    InputDiscarded(u64),
    /// Daemon→host, optional: read the running
    /// generation's terminal mode now ([`ModeAsk`]).
    Mode(ModeAsk),
    /// Host→daemon, optional: the answer to [`Frame::Mode`].
    ModeReply(ModeReply),
    /// Daemon→host, optional: whether a key binding of the running
    /// generation's Codex acts on the doorbell's line, question `req`.
    RingKeys { req: u32 },
    /// Host→daemon, optional: the answer to [`Frame::RingKeys`].
    RingKeysReply(RingKeysReply),
    /// Host→daemon, optional (PRD #2662 M5a): the names the agent looked up
    /// that its network refused, as the host's DNS stub counted them since
    /// it started — the whole table each time, so a lost frame is made good
    /// by the next.
    NetBlocked(NetBlocked),
    /// Daemon→host, optional (PRD #2662 M5a): what the agent may reach now,
    /// the whole list each time, in place of the one the start or an earlier
    /// frame gave, unless that one is newer ([`ListStamp`]). The host counts refusals against it.
    NetAllow(NetAllow),
    /// Daemon→host, optional (PRD #2662 M9f): a question about a repository
    /// ([`Hello::reads_repositories`]).
    Repository(RepositoryAsk),
    /// Host→daemon, optional: the answer to [`Frame::Repository`].
    RepositoryReply(RepositoryReply),
}

/// PRD #2662 M9f: a question to the host about a repository
/// ([`Frame::Repository`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryAsk {
    pub req: u32,
    /// What git on the host is given beside the host's own environment.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    pub question: RepositoryQuestion,
}

/// What to read of a repository, with nothing checked out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryQuestion {
    pub url: String,
    /// The default branch when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// A commit an earlier question to the same host resolved, to read again;
    /// the branch's newest when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The folder the agents start in, refused when a link is on its path;
    /// the repository's top when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub wanted: WantedFiles,
}

/// Which files of a repository to list. A name is one or more whole parts of
/// a path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WantedFiles {
    /// A file or folder of one of these names, in any folder…
    pub anywhere: Vec<String>,
    /// …unless it is one of these, or inside it.
    #[serde(default)]
    pub except: Vec<String>,
    /// A folder that directly holds one of these is a plugin…
    pub plugin_markers: Vec<String>,
    /// …and these are the parts of it to list.
    pub plugin_parts: Vec<String>,
    /// Files and folders by their path from the repository's top.
    pub paths: Vec<String>,
}

impl WantedFiles {
    /// Which of `paths` it names, [`Self::paths`] aside. Both ends choose by
    /// it: the host what to list, the daemon what of the list is one agent's.
    pub fn select<'a>(
        &self,
        paths: impl Iterator<Item = &'a String> + Clone,
    ) -> std::collections::BTreeSet<&'a str> {
        let slashed = |names: &[String]| -> Vec<String> {
            names.iter().map(|name| format!("/{name}/")).collect()
        };
        let (names, except) = (slashed(&self.anywhere), slashed(&self.except));
        let markers = slashed(&self.plugin_markers);
        let mut plugins = std::collections::BTreeSet::new();
        for path in paths.clone() {
            let whole = format!("/{path}/");
            for marker in &markers {
                plugins.extend(
                    whole
                        .match_indices(marker)
                        .map(|(at, _)| whole[..=at].to_string()),
                );
            }
        }
        paths
            .filter(|path| {
                let whole = format!("/{path}/");
                // A name inside an excepted folder is one all the same: an
                // agent started there reads it.
                names.iter().any(|name| {
                    let mut at = whole.match_indices(name).map(|(at, _)| at);
                    at.any(|at| !except.iter().any(|e| whole[at..].starts_with(e)))
                }) || plugins.iter().any(|folder| {
                    whole
                        .strip_prefix(folder)
                        .is_some_and(|inside| self.plugin_parts.iter().any(|p| is_in(inside, p)))
                })
            })
            .map(String::as_str)
            .collect()
    }
}

/// Whether `path` is `part` or inside it.
pub fn is_in(path: &str, part: &str) -> bool {
    path.strip_prefix(part)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// What a repository holds at one commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryContents {
    #[serde(default)]
    pub branch: Option<String>,
    pub commit: String,
    /// The id of all it holds: git's own for the commit's top folder.
    pub tree: String,
    /// The project file at the repository's top, when it has one.
    #[serde(default)]
    pub config: Option<String>,
    /// The wanted files, by path, each with what it holds: the SHA-256 of its
    /// bytes, or where a link leads that leaves the repository.
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, String>,
}

/// The answer to a [`RepositoryAsk`]: the contents, or why there are none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryReply {
    pub req: u32,
    #[serde(default)]
    pub contents: Option<RepositoryContents>,
    #[serde(default)]
    pub error: Option<String>,
}

/// PRD #2662 M5a: the host's table of refused names ([`Frame::NetBlocked`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetBlocked {
    pub hosts: Vec<BlockedHost>,
}

/// One refused name: how many times, and when last (Unix seconds, the
/// host's clock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedHost {
    pub name: String,
    pub count: u32,
    pub last: u64,
}

/// Unix seconds now, the unit of [`BlockedHost::last`]: the host stamps a
/// refusal with it and the TUI says how long ago it was. It is here rather
/// than in `agent_host`, which is Unix only, because the TUI also builds for
/// Windows.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// PRD #2662 M5a: the agent's allow list ([`Frame::NetAllow`]), and where it
/// stands among the lists the host is given.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetAllow {
    pub hosts: Vec<String>,
    #[serde(default)]
    pub stamp: ListStamp,
}

/// The order of the allow lists a session gives its host (audit A15-1). A
/// [`Frame::NetAllow`] is not sequenced with the log, so it can reach the
/// host on the other side of a [`Sequenced::Start`] than it was sent on; the
/// host keeps the list with the later stamp. Compared by generation, then by
/// revision, which goes on counting across generations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ListStamp {
    /// The generation of the last start given a list when this one was made.
    pub generation: u32,
    /// How many times the session's list in force had been set.
    pub revision: u64,
}

/// PRD #2662 M3: the daemon's question for the doorbell's input-mode
/// evidence ([`Frame::Mode`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeAsk {
    /// Numbered by the daemon; the reply names it, and the daemon dates the
    /// reply by when it sent this, never by the host's clock.
    pub req: u32,
}

/// The host's answer to a [`ModeAsk`]: the terminal mode of the running
/// generation's PTY, read from the host's own PTY master with `tcgetattr`
/// when the ask was handled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeReply {
    pub req: u32,
    /// The generation that runs, `None` when none does (then nothing else
    /// is read).
    #[serde(default)]
    pub generation: Option<u32>,
    /// `ICANON` and `ECHO` as read; `None` when the read failed.
    #[serde(default)]
    pub icanon: Option<bool>,
    #[serde(default)]
    pub echo: Option<bool>,
}

/// PRD #2662 M9f: the host's answer to a [`Frame::RingKeys`], from the
/// command, the environment and the files of the generation it runs
/// ([`crate::composer_probe::ring_keys`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingKeysReply {
    pub req: u32,
    /// The generation that runs, `None` when none does.
    #[serde(default)]
    pub generation: Option<u32>,
    pub keys: RingKeys,
}

/// [`RingKeysReply::keys`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "found", rename_all = "snake_case")]
pub enum RingKeys {
    /// No binding acts on the line.
    Clear,
    /// This one does, by the names of Codex's own keymap.
    Bound {
        context: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
    Unreadable,
}

/// The frames of a direction's ordered log. Host→daemon: `Out` and `Event`.
/// Daemon→host: `Start`, `In` and `Signal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sequenced {
    /// Start generation `spec.generation` of the agent.
    Start(Box<StartSpec>),
    /// Keystrokes for the running generation.
    In(Vec<u8>),
    /// Send `signo` to the process group of generation `generation`.
    Signal { generation: u32, signo: i32 },
    /// Terminal output of generation `generation`.
    Out { generation: u32, bytes: Vec<u8> },
    /// Everything else the host reports, in order with the output.
    Event(Event),
    /// Host→daemon: while generation `generation`
    /// ran and a daemon was attached, the agent opened connection `conn`
    /// (numbered by the host, once per host process) to the host's `kind`
    /// endpoint.
    ConnOpen {
        conn: u32,
        kind: ConnKind,
        generation: u32,
    },
    /// Either way: bytes of connection `conn`, in order.
    ConnData { conn: u32, bytes: Vec<u8> },
    /// Either way: the sender sends no more on `conn` (a half-close); it
    /// still reads.
    ConnEof { conn: u32 },
    /// Either way: `conn` is over, whatever was in flight (a cancel, a
    /// refusal, a connection that ended without its half-closes).
    ConnClose { conn: u32 },
    /// The deck's mail receipts ([`Mail`]).
    Mail(Mail),
}

/// PRD #2662 M3: what the two ends tell each other about the deck's mail to
/// an agent in the host. The receipt records themselves are the agent's,
/// written to the host's spool by the deck's own one-shot receivers; the
/// daemon checks every one it is carried against the caps it issued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mail {
    /// Daemon→host: attempt `(msg, a, e)` of generation `generation` was
    /// issued these caps (hex), for the agent's one-shot receiver to read.
    Caps {
        generation: u32,
        msg: String,
        a: u32,
        e: u32,
        handed: String,
        commit: String,
    },
    /// Daemon→host: the attempt is revoked; its receiver must not hand it
    /// over.
    Revoke {
        generation: u32,
        msg: String,
        a: u32,
        e: u32,
    },
    /// Daemon→host: the attempt's evidence was reclaimed; its spool files
    /// go.
    Remove {
        generation: u32,
        msg: String,
        a: u32,
        e: u32,
    },
    /// Host→daemon: a receipt record the agent published in generation
    /// `generation`'s spool.
    Record {
        generation: u32,
        msg: String,
        a: u32,
        e: u32,
        stage: crate::inbox_receipt::RecordStage,
        cap: String,
    },
    /// Host→daemon, right after a hook connection's
    /// [`Sequenced::ConnOpen`]: the process that opened it and its
    /// ancestry as the host read it at the accept, nearest first, and the
    /// running agent's own process.
    Peer {
        conn: u32,
        #[serde(default)]
        root: Option<u32>,
        #[serde(default)]
        chain: Vec<PeerProc>,
        /// Whether it is of a Claude Code nested in the agent's own, as the
        /// host decided from the whole of its process table
        /// ([`crate::daemon::prompt_from_nested_agent`]). With no answer a
        /// prompt of its takes no waiting message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nested: Option<bool>,
    },
    /// Daemon→host: send every receipt record the agent published so far
    /// in `generation`'s spool, then [`Mail::Synced`] with the same `n`.
    Sync { generation: u32, n: u32 },
    /// Host→daemon: every record published in `generation`'s spool before
    /// [`Mail::Sync`] `n` reached the host was sent ahead of this.
    Synced { generation: u32, n: u32 },
    /// Daemon→host: message `msg` whole, too long for the agent's
    /// hand-overs, to keep in the [`Event::Started`] `copies` directory as
    /// `inbox-message-<msg>.md` before anything the daemon sent after it
    /// reaches the agent.
    Copy {
        generation: u32,
        msg: String,
        text: String,
    },
    /// Host→daemon: what became of [`Mail::Copy`] `msg` of generation
    /// `generation`: `ok` once the copy is written whole under its name,
    /// `false` when it could not be. The daemon names a copy to the agent
    /// only once it is told it is there (review Q9).
    Copied {
        generation: u32,
        msg: String,
        ok: bool,
    },
}

/// One process of a hook connection's ancestry ([`Mail::Peer`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerProc {
    pub pid: u32,
    pub ppid: u32,
    /// Its executable, when it could be read.
    #[serde(default)]
    pub exe: Option<String>,
    /// PRD #2662 M4 (review A5-2): when it started, as the host's process
    /// table counts it ([`ProcInfo::start_ticks`]), read at the accept, so
    /// the daemon tells this process from a later one given the same pid.
    /// A host that cannot say omits it, and the daemon then takes the
    /// connection for a command, not the deck's own waiter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ticks: Option<u64>,
    /// Whether it is an OpenCode 2 private server
    /// ([`crate::opencode_mode::is_private_server`]), which is one receiver
    /// with the client above it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub opencode_server: bool,
}

/// What a `MAIL` entry other than a peer's evidence or a copy weighs in the
/// log ([`Sequenced::weight`]): every receipt record weighs this, whatever
/// it says, so a bound on records is a whole number of them only when it is
/// a multiple of this (review SF-R2-2).
pub const MAIL_WEIGHT: usize = 192;

impl Sequenced {
    /// The bytes this entry holds, which the log's bounds count.
    pub fn weight(&self) -> usize {
        match self {
            Sequenced::In(bytes) | Sequenced::Out { bytes, .. } => bytes.len() + 16,
            Sequenced::Event(Event::Hook { data, .. }) => data.len() + 32,
            Sequenced::ConnData { bytes, .. } => bytes.len() + 16,
            // The executables' paths are counted too (re-audit N1): they
            // are the part of the evidence whose length the agent decides.
            Sequenced::Mail(Mail::Peer { chain, .. }) => {
                64 + chain
                    .iter()
                    .map(|p| 96 + p.exe.as_ref().map_or(0, String::len))
                    .sum::<usize>()
            }
            Sequenced::Mail(Mail::Copy { text, .. }) => text.len() + MAIL_WEIGHT,
            Sequenced::Mail(_) => MAIL_WEIGHT,
            _ => 64,
        }
    }

    /// An upper bound on the bytes this entry's frame takes on the wire,
    /// header included. Exact for the JSON bodies, whose escaping can make
    /// them several times their text ([`Sequenced::Start`],
    /// [`Sequenced::Event`], [`Sequenced::Mail`]); the byte bodies add their
    /// small fixed fields.
    pub fn frame_len(&self) -> usize {
        // Type and flags, the seq, and room for a body's fixed fields.
        const HEADER: usize = 2 + 8 + 16;
        let json = |value: Result<Vec<u8>, serde_json::Error>| {
            value.map_or(usize::MAX, |bytes| HEADER + bytes.len())
        };
        match self {
            Sequenced::In(bytes)
            | Sequenced::Out { bytes, .. }
            | Sequenced::ConnData { bytes, .. } => HEADER + bytes.len(),
            Sequenced::Start(spec) => json(serde_json::to_vec(spec)),
            Sequenced::Event(event) => json(serde_json::to_vec(event)),
            Sequenced::Mail(mail) => json(serde_json::to_vec(mail)),
            _ => HEADER,
        }
    }

    /// Whether this entry is part of a logical connection.
    pub fn is_conn(&self) -> bool {
        matches!(
            self,
            Sequenced::ConnOpen { .. }
                | Sequenced::ConnData { .. }
                | Sequenced::ConnEof { .. }
                | Sequenced::ConnClose { .. }
        )
    }
}

/// What the host's state is, as its [`Hello`] reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    /// No agent was ever started (the host booted empty).
    Empty,
    /// A generation is running.
    Running,
    /// The last generation exited.
    Exited,
}

/// The host's greeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub link: u32,
    pub host_version: String,
    /// Random per host process: a different one means the host restarted
    /// and its logs are new.
    pub boot_id: String,
    pub state: HostState,
    /// The latest generation started, 0 before any.
    pub generation: u32,
    /// The oldest `seq` still in the host's outbound log, 0 when empty.
    pub out_head: u64,
    /// The newest `seq` the host has assigned, 0 before any.
    pub out_tail: u64,
    /// The newest daemon→host `seq` the host applied: the daemon replays
    /// from the one after it.
    pub in_applied: u64,
    /// PRD #2662 M9a: the host's counts of the daemons' keystrokes, since it
    /// started: what a new daemon process adopting it continues from. Absent
    /// from a host older than adoption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<HostInput>,
    /// PRD #2662 M9b: whether `generation`'s agent ever had a process: not
    /// while its project is being checked out, nor when its start failed.
    /// Absent from a host built before this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<bool>,
    /// PRD #2662 M9f: whether the host answers [`Frame::Repository`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads_repositories: bool,
}

/// PRD #2662 M9a: keystroke bytes the host admitted, the ones it is done
/// with (written to the agent's terminal, or discarded with a generation),
/// and how many of those it discarded, each since the host started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInput {
    pub admitted: u64,
    pub done: u64,
    pub discarded: u64,
}

/// The daemon's greeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attach {
    pub link: u32,
    pub daemon_version: String,
    /// The session key, hex: the first attach claims the host with it, and
    /// every later one must present the same.
    pub session_key: String,
    /// The newest host→daemon `seq` the daemon applied: the host replays
    /// from the one after it.
    pub out_acked: u64,
    /// PRD #2662 M9a: this is a new daemon process adopting the host after
    /// the one that started it went: the host ends the command connections
    /// the old one served and drops their frames, since nobody is left to
    /// answer them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adopt: bool,
}

/// What generation of the agent to start, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartSpec {
    pub generation: u32,
    #[serde(default)]
    pub agent_type: Option<String>,
    /// The command line, run as the daemon runs a local pane's: through the
    /// shell when it needs one. `None` starts the shell.
    #[serde(default)]
    pub command: Option<String>,
    /// The shell for the `-c` wrap and the no-command case; the host's own
    /// default when `None`.
    #[serde(default)]
    pub shell: Option<String>,
    /// The working directory inside the host. `None` is the host's work
    /// directory.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The agent's environment overlay. The host adds its own endpoints
    /// (`DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_EXE`, `HOME`), which win.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    pub rows: u16,
    pub cols: u16,
    /// The pane's tab membership, as the daemon records it; carried for the
    /// host's own records, not acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<serde_json::Value>,
    /// PRD #2662 M5a: the host patterns the agent's network allows, for the
    /// host's DNS stub to tell a refused name from one the network merely
    /// does not know. Empty off a cluster.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// The revision of `allow` ([`Self::allow_stamp`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub allow_revision: u64,
    /// PRD #2662 M5b: the repository to clone for the agent before it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<Checkout>,
}

/// PRD #2662 M5b: a repository for the agent's host to clone before it starts
/// the agent ([`StartSpec::checkout`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The folder under the host's work directory.
    pub name: String,
    /// The HTTPS URL to clone, with no credential in it.
    pub url: String,
    /// The branch to clone it on; `None` for the repository's default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The folder inside the repository to start the agent in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    /// PRD #2662 M9f: the commit to put the branch at, which the deck
    /// approved; the branch's newest when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// PRD #2662 M9f: the branches the host creates in the repository before
    /// the agent starts, which does not start without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_branches: Option<NewBranches>,
}

/// PRD #2662 M9f: branches a team's agent needs, to be created all at once or
/// not at all ([`Checkout::new_branches`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewBranches {
    /// What names the run in the message of the commit each of its branches
    /// starts with, so a host that asks again finds them to be its own.
    pub run: String,
    pub names: Vec<String>,
    /// The branch of the run they start from, for a role that joins it.
    /// Absent for the orchestrator, whose branches start the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl StartSpec {
    /// Where `allow` stands among the lists the host is given.
    pub fn allow_stamp(&self) -> ListStamp {
        ListStamp {
            generation: self.generation,
            revision: self.allow_revision,
        }
    }
}

/// The host's reports, in the outbound log beside the output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// One relayed hook connection's bytes (base64), read until its EOF.
    Hook {
        conn: u32,
        data: String,
        /// The generation the host admitted the connection for (review
        /// SF1); `None` for a connection made before any generation started. The daemon drops a hook whose generation
        /// is not the one it runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u32>,
    },
    /// Generation `generation` started.
    Started {
        generation: u32,
        #[serde(default)]
        pid: Option<u32>,
        #[serde(default)]
        cwd: Option<String>,
        /// The directory, in the agent's own home, where the host keeps the
        /// copies of long messages the daemon sends it ([`Mail::Copy`]).
        /// `None` from a host that keeps none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        copies: Option<String>,
    },
    /// Generation `generation` ended: the last thing the daemon sees of it.
    Exited {
        generation: u32,
        #[serde(default)]
        code: Option<u32>,
        #[serde(default)]
        signal: Option<String>,
        #[serde(default)]
        error: Option<String>,
    },
    /// The host's outbound log overflowed while nobody acked it: the
    /// entries numbered `lost_from..=lost_to` were dropped.
    Gap { lost_from: u64, lost_to: u64 },
}

impl Event {
    /// A hook event carrying `bytes`.
    #[cfg(test)]
    pub fn hook(conn: u32, bytes: &[u8]) -> Self {
        Self::hook_of(conn, bytes, None)
    }

    /// [`Self::hook`] for a connection admitted for `generation`.
    pub fn hook_of(conn: u32, bytes: &[u8], generation: Option<u32>) -> Self {
        Event::Hook {
            conn,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            generation,
        }
    }

    /// A hook event's bytes; `None` for another event or bad base64.
    pub fn hook_bytes(&self) -> Option<Vec<u8>> {
        match self {
            Event::Hook { data, .. } => base64::engine::general_purpose::STANDARD.decode(data).ok(),
            _ => None,
        }
    }
}

/// One process in the actor, as `/proc` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: i32,
    pub sid: i32,
    pub state: String,
    pub comm: String,
    pub start_ticks: u64,
    pub cpu_ticks: u64,
}

/// The answer to a [`Frame::Procs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcsReply {
    pub req: u32,
    pub procs: Vec<ProcInfo>,
    /// The running generation's process group, `None` when none runs.
    #[serde(default)]
    pub agent_pgid: Option<i32>,
    /// PRD #2662 M4: the host's own pid, so the daemon's sleep check scopes
    /// to the host's descendants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pid: Option<u32>,
    /// PRD #2662 M4 (review A5-2): the host's descendants in `procs` that
    /// run the deck's own binary as the host reads it now (the same file
    /// as the host's own executable or the one the agent's hooks run), so
    /// a deck waiter that `exec`s something else is no longer one. `None`
    /// from a host that cannot tell (no `/proc`), and the daemon then exempts
    /// no waiter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_pids: Option<Vec<u32>>,
    /// PRD #2662 M9i: what the sandbox uses. `None` from a host that cannot
    /// tell, as one with no `/proc` or an older one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<HostUse>,
}

/// PRD #2662 M9i: what the sandbox uses, as its `/proc` counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostUse {
    /// The bytes it uses, without the files the system only keeps at hand.
    pub memory: u64,
    /// The hundredths of a second its processors have worked since it started.
    pub cpu_ticks: u64,
}

/// Why the link ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkError {
    pub code: String,
    pub message: String,
}

impl LinkError {
    /// The attach presented a session key other than the one that claimed
    /// the host.
    pub const UNAUTHORIZED: &'static str = "unauthorized";
    /// The two sides share no link version.
    pub const INCOMPATIBLE: &'static str = "incompatible";
    /// The peer sent something the protocol does not allow there.
    pub const PROTOCOL: &'static str = "protocol";

    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

/// A frame that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("empty frame")]
    Empty,
    #[error("frame of {0} bytes is over the {MAX_FRAME_BYTES}-byte limit")]
    TooLarge(usize),
    #[error("frame type {0} is unknown and not optional")]
    UnknownType(u8),
    #[error("frame type {0} is truncated")]
    Truncated(u8),
    #[error("frame type {ty} has a bad body: {why}")]
    BadBody { ty: u8, why: String },
}

impl Frame {
    /// The frame as one WebSocket message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Frame::Hello(hello) => json_frame(&mut out, T_HELLO, hello),
            Frame::Attach(attach) => json_frame(&mut out, T_ATTACH, attach),
            Frame::Seq(seq, body) => {
                let ty = match body {
                    Sequenced::Start(_) => T_START,
                    Sequenced::In(_) => T_IN,
                    Sequenced::Signal { .. } => T_SIGNAL,
                    Sequenced::Out { .. } => T_OUT,
                    Sequenced::Event(_) => T_EVENT,
                    Sequenced::ConnOpen { .. } => T_CONN_OPEN,
                    Sequenced::ConnData { .. } => T_CONN_DATA,
                    Sequenced::ConnEof { .. } => T_CONN_EOF,
                    Sequenced::ConnClose { .. } => T_CONN_CLOSE,
                    Sequenced::Mail(_) => T_MAIL,
                };
                out.extend_from_slice(&[ty, 0]);
                out.extend_from_slice(&seq.to_be_bytes());
                match body {
                    Sequenced::Start(spec) => {
                        out.extend_from_slice(&serde_json::to_vec(spec).expect("spec serializes"))
                    }
                    Sequenced::In(bytes) => out.extend_from_slice(bytes),
                    Sequenced::Signal { generation, signo } => {
                        out.extend_from_slice(&generation.to_be_bytes());
                        out.extend_from_slice(&signo.to_be_bytes());
                    }
                    Sequenced::Out { generation, bytes } => {
                        out.extend_from_slice(&generation.to_be_bytes());
                        out.extend_from_slice(bytes);
                    }
                    Sequenced::Event(event) => {
                        out.extend_from_slice(&serde_json::to_vec(event).expect("event serializes"))
                    }
                    Sequenced::ConnOpen {
                        conn,
                        kind,
                        generation,
                    } => {
                        out.extend_from_slice(&conn.to_be_bytes());
                        out.push(*kind as u8);
                        out.extend_from_slice(&generation.to_be_bytes());
                    }
                    Sequenced::ConnData { conn, bytes } => {
                        out.extend_from_slice(&conn.to_be_bytes());
                        out.extend_from_slice(bytes);
                    }
                    Sequenced::ConnEof { conn } | Sequenced::ConnClose { conn } => {
                        out.extend_from_slice(&conn.to_be_bytes());
                    }
                    Sequenced::Mail(mail) => {
                        out.extend_from_slice(&serde_json::to_vec(mail).expect("mail serializes"))
                    }
                }
            }
            Frame::Resize { rows, cols } => {
                out.extend_from_slice(&[T_RESIZE, 0]);
                out.extend_from_slice(&rows.to_be_bytes());
                out.extend_from_slice(&cols.to_be_bytes());
            }
            Frame::Ack(seq) => {
                out.extend_from_slice(&[T_ACK, 0]);
                out.extend_from_slice(&seq.to_be_bytes());
            }
            Frame::HookReply { conn, fin, bytes } => {
                out.extend_from_slice(&[T_HOOK_REPLY, 0]);
                out.extend_from_slice(&conn.to_be_bytes());
                out.push(u8::from(*fin));
                out.extend_from_slice(bytes);
            }
            Frame::Procs { req } => {
                out.extend_from_slice(&[T_PROCS, 0]);
                out.extend_from_slice(&req.to_be_bytes());
            }
            Frame::ProcsReply(reply) => json_frame(&mut out, T_PROCS_REPLY, reply),
            Frame::Error(error) => json_frame(&mut out, T_ERROR, error),
            Frame::InputDone(bytes) => {
                out.extend_from_slice(&[T_INPUT_DONE, FLAG_OPTIONAL]);
                out.extend_from_slice(&bytes.to_be_bytes());
            }
            Frame::InputDiscarded(bytes) => {
                // Optional: a daemon before it drops it.
                out.extend_from_slice(&[T_INPUT_DISCARDED, FLAG_OPTIONAL]);
                out.extend_from_slice(&bytes.to_be_bytes());
            }
            // Optional both ways: a peer that does not know them drops them,
            // and the daemon then has no evidence and does not type.
            Frame::Mode(ask) => optional_json_frame(&mut out, T_MODE, ask),
            Frame::ModeReply(reply) => optional_json_frame(&mut out, T_MODE_REPLY, reply),
            // Optional both ways: with no answer the daemon does not ring.
            Frame::RingKeys { req } => optional_json_frame(&mut out, T_RING_KEYS, req),
            Frame::RingKeysReply(reply) => optional_json_frame(&mut out, T_RING_KEYS_REPLY, reply),
            // Optional both ways (PRD #2662 M5a): a peer that does not know
            // them drops them, and the deck shows no blocked hosts.
            Frame::NetBlocked(table) => optional_json_frame(&mut out, T_NET_BLOCKED, table),
            Frame::NetAllow(allow) => optional_json_frame(&mut out, T_NET_ALLOW, allow),
            Frame::Repository(ask) => optional_json_frame(&mut out, T_REPOSITORY, ask),
            Frame::RepositoryReply(reply) => {
                optional_json_frame(&mut out, T_REPOSITORY_REPLY, reply)
            }
        }
        out
    }

    /// Read one message. `Ok(None)` is an optional frame of a type this
    /// build does not know, which the caller drops.
    pub fn decode(bytes: &[u8]) -> Result<Option<Frame>, FrameError> {
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(FrameError::TooLarge(bytes.len()));
        }
        let [ty, flags, body @ ..] = bytes else {
            return Err(if bytes.is_empty() {
                FrameError::Empty
            } else {
                FrameError::Truncated(bytes[0])
            });
        };
        let ty = *ty;
        let frame = match ty {
            T_HELLO => Frame::Hello(json_body(ty, body)?),
            T_ATTACH => Frame::Attach(json_body(ty, body)?),
            T_START | T_IN | T_SIGNAL | T_OUT | T_EVENT | T_CONN_OPEN | T_CONN_DATA
            | T_CONN_EOF | T_CONN_CLOSE | T_MAIL => {
                let (seq, rest) = split_u64(ty, body)?;
                let seq_body = match ty {
                    T_START => Sequenced::Start(json_body(ty, rest)?),
                    T_IN => Sequenced::In(rest.to_vec()),
                    T_SIGNAL => {
                        let (generation, rest) = split_u32(ty, rest)?;
                        let signo: [u8; 4] =
                            rest.try_into().map_err(|_| FrameError::Truncated(ty))?;
                        Sequenced::Signal {
                            generation,
                            signo: i32::from_be_bytes(signo),
                        }
                    }
                    T_OUT => {
                        let (generation, rest) = split_u32(ty, rest)?;
                        Sequenced::Out {
                            generation,
                            bytes: rest.to_vec(),
                        }
                    }
                    T_CONN_OPEN => {
                        let (conn, rest) = split_u32(ty, rest)?;
                        let [kind, rest @ ..] = rest else {
                            return Err(FrameError::Truncated(ty));
                        };
                        let kind = ConnKind::from_u8(*kind).ok_or_else(|| FrameError::BadBody {
                            ty,
                            why: format!("unknown connection kind {kind}"),
                        })?;
                        let generation: [u8; 4] =
                            rest.try_into().map_err(|_| FrameError::Truncated(ty))?;
                        Sequenced::ConnOpen {
                            conn,
                            kind,
                            generation: u32::from_be_bytes(generation),
                        }
                    }
                    T_CONN_DATA => {
                        let (conn, rest) = split_u32(ty, rest)?;
                        Sequenced::ConnData {
                            conn,
                            bytes: rest.to_vec(),
                        }
                    }
                    T_CONN_EOF | T_CONN_CLOSE => {
                        let conn: [u8; 4] =
                            rest.try_into().map_err(|_| FrameError::Truncated(ty))?;
                        let conn = u32::from_be_bytes(conn);
                        if ty == T_CONN_EOF {
                            Sequenced::ConnEof { conn }
                        } else {
                            Sequenced::ConnClose { conn }
                        }
                    }
                    T_MAIL => Sequenced::Mail(json_body(ty, rest)?),
                    _ => Sequenced::Event(json_body(ty, rest)?),
                };
                Frame::Seq(seq, seq_body)
            }
            T_RESIZE => {
                let [r0, r1, c0, c1] = body else {
                    return Err(FrameError::Truncated(ty));
                };
                Frame::Resize {
                    rows: u16::from_be_bytes([*r0, *r1]),
                    cols: u16::from_be_bytes([*c0, *c1]),
                }
            }
            T_ACK => {
                let (seq, rest) = split_u64(ty, body)?;
                if !rest.is_empty() {
                    return Err(FrameError::BadBody {
                        ty,
                        why: "trailing bytes".into(),
                    });
                }
                Frame::Ack(seq)
            }
            T_HOOK_REPLY => {
                let (conn, rest) = split_u32(ty, body)?;
                let [fin, bytes @ ..] = rest else {
                    return Err(FrameError::Truncated(ty));
                };
                Frame::HookReply {
                    conn,
                    fin: *fin != 0,
                    bytes: bytes.to_vec(),
                }
            }
            T_PROCS => {
                let req: [u8; 4] = body.try_into().map_err(|_| FrameError::Truncated(ty))?;
                Frame::Procs {
                    req: u32::from_be_bytes(req),
                }
            }
            T_PROCS_REPLY => Frame::ProcsReply(json_body(ty, body)?),
            T_INPUT_DONE => {
                let (bytes, rest) = split_u64(ty, body)?;
                if !rest.is_empty() {
                    return Err(FrameError::BadBody {
                        ty,
                        why: "trailing bytes".into(),
                    });
                }
                Frame::InputDone(bytes)
            }
            T_INPUT_DISCARDED => {
                let (bytes, rest) = split_u64(ty, body)?;
                if !rest.is_empty() {
                    return Err(FrameError::BadBody {
                        ty,
                        why: "trailing bytes".into(),
                    });
                }
                Frame::InputDiscarded(bytes)
            }
            T_ERROR => Frame::Error(json_body(ty, body)?),
            T_MODE => Frame::Mode(json_body(ty, body)?),
            T_MODE_REPLY => Frame::ModeReply(json_body(ty, body)?),
            T_RING_KEYS => Frame::RingKeys {
                req: json_body(ty, body)?,
            },
            T_RING_KEYS_REPLY => Frame::RingKeysReply(json_body(ty, body)?),
            T_NET_BLOCKED => Frame::NetBlocked(json_body(ty, body)?),
            T_NET_ALLOW => Frame::NetAllow(json_body(ty, body)?),
            T_REPOSITORY => Frame::Repository(json_body(ty, body)?),
            T_REPOSITORY_REPLY => Frame::RepositoryReply(json_body(ty, body)?),
            unknown if flags & FLAG_OPTIONAL != 0 => {
                tracing::debug!(
                    ty = unknown,
                    "agent link: dropping an optional frame of an unknown type"
                );
                return Ok(None);
            }
            unknown => return Err(FrameError::UnknownType(unknown)),
        };
        Ok(Some(frame))
    }
}

fn json_frame(out: &mut Vec<u8>, ty: u8, body: &impl Serialize) {
    out.extend_from_slice(&[ty, 0]);
    out.extend_from_slice(&serde_json::to_vec(body).expect("a link body serializes"));
}

fn optional_json_frame(out: &mut Vec<u8>, ty: u8, body: &impl Serialize) {
    out.extend_from_slice(&[ty, FLAG_OPTIONAL]);
    out.extend_from_slice(&serde_json::to_vec(body).expect("a link body serializes"));
}

fn json_body<T: for<'de> Deserialize<'de>>(ty: u8, body: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(body).map_err(|e| FrameError::BadBody {
        ty,
        why: e.to_string(),
    })
}

fn split_u64(ty: u8, body: &[u8]) -> Result<(u64, &[u8]), FrameError> {
    let (head, rest) = body.split_at_checked(8).ok_or(FrameError::Truncated(ty))?;
    Ok((u64::from_be_bytes(head.try_into().expect("8 bytes")), rest))
}

fn split_u32(ty: u8, body: &[u8]) -> Result<(u32, &[u8]), FrameError> {
    let (head, rest) = body.split_at_checked(4).ok_or(FrameError::Truncated(ty))?;
    Ok((u32::from_be_bytes(head.try_into().expect("4 bytes")), rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn every_frame() -> Vec<Frame> {
        vec![
            Frame::Hello(Hello {
                link: 1,
                host_version: "1.2.3".into(),
                boot_id: "b".into(),
                state: HostState::Running,
                generation: 2,
                out_head: 5,
                out_tail: 9,
                in_applied: 4,
                input: Some(HostInput {
                    admitted: 10,
                    done: 8,
                    discarded: 1,
                }),
                ran: Some(true),
                reads_repositories: true,
            }),
            Frame::Attach(Attach {
                link: 1,
                daemon_version: "1.2.3".into(),
                session_key: "ab".repeat(32),
                out_acked: 7,
                adopt: true,
            }),
            Frame::Seq(
                1,
                Sequenced::Start(Box::new(StartSpec {
                    generation: 1,
                    agent_type: Some("claude".into()),
                    command: Some("claude --model haiku".into()),
                    shell: None,
                    cwd: Some("/deck/work".into()),
                    env: vec![("A".into(), "b".into())],
                    rows: 24,
                    cols: 80,
                    role: None,
                    allow: Vec::new(),
                    allow_revision: 0,
                    checkout: None,
                })),
            ),
            Frame::Seq(2, Sequenced::In(b"ls\r".to_vec())),
            Frame::Seq(
                3,
                Sequenced::Signal {
                    generation: 1,
                    signo: 15,
                },
            ),
            Frame::Seq(
                u64::MAX,
                Sequenced::Out {
                    generation: 3,
                    bytes: vec![0, 255, 27, b'['],
                },
            ),
            Frame::Seq(4, Sequenced::Event(Event::hook(9, b"{\"x\":1}\n"))),
            Frame::Seq(
                5,
                Sequenced::Event(Event::Exited {
                    generation: 1,
                    code: Some(0),
                    signal: None,
                    error: None,
                }),
            ),
            Frame::Seq(
                6,
                Sequenced::Event(Event::Gap {
                    lost_from: 1,
                    lost_to: 3,
                }),
            ),
            Frame::Resize {
                rows: 50,
                cols: 200,
            },
            Frame::Ack(42),
            Frame::HookReply {
                conn: 3,
                fin: true,
                bytes: b"ok\n".to_vec(),
            },
            Frame::Procs { req: 8 },
            Frame::ProcsReply(ProcsReply {
                req: 8,
                procs: vec![ProcInfo {
                    pid: 10,
                    ppid: 1,
                    pgid: 10,
                    sid: 10,
                    state: "S".into(),
                    comm: "claude".into(),
                    start_ticks: 100,
                    cpu_ticks: 3,
                }],
                agent_pgid: Some(10),
                host_pid: Some(1),
                deck_pids: Some(vec![10]),
                usage: Some(HostUse {
                    memory: 1 << 30,
                    cpu_ticks: 700,
                }),
            }),
            Frame::Error(LinkError::new(LinkError::UNAUTHORIZED, "wrong key")),
            Frame::NetBlocked(NetBlocked {
                hosts: vec![BlockedHost {
                    name: "pypi.org".into(),
                    count: 3,
                    last: 1_800_000_000,
                }],
            }),
            Frame::Repository(RepositoryAsk {
                req: 4,
                env: vec![("K".into(), "v".into())],
                question: RepositoryQuestion {
                    url: "https://example.test/a/b".into(),
                    branch: Some("main".into()),
                    commit: None,
                    folder: Some("ci".into()),
                    wanted: WantedFiles {
                        anywhere: vec![".mcp.json".into()],
                        ..Default::default()
                    },
                },
            }),
            Frame::RepositoryReply(RepositoryReply {
                req: 4,
                contents: Some(RepositoryContents {
                    branch: Some("main".into()),
                    commit: "c".into(),
                    tree: "t".into(),
                    config: Some("x".into()),
                    files: [(".mcp.json".to_string(), "h".to_string())].into(),
                }),
                error: None,
            }),
            Frame::NetAllow(NetAllow {
                hosts: vec!["pypi.org".into()],
                stamp: ListStamp {
                    generation: 2,
                    revision: 7,
                },
            }),
            Frame::InputDone(1 << 40),
            Frame::InputDiscarded(1 << 33),
            Frame::Mode(ModeAsk { req: 9 }),
            Frame::RingKeys { req: 11 },
            Frame::RingKeysReply(RingKeysReply {
                req: 11,
                generation: Some(2),
                keys: RingKeys::Bound {
                    context: "list".into(),
                    action: Some("accept".into()),
                },
            }),
            Frame::ModeReply(ModeReply {
                req: 9,
                generation: Some(2),
                icanon: Some(false),
                echo: Some(true),
            }),
            Frame::ModeReply(ModeReply {
                req: 10,
                generation: None,
                icanon: None,
                echo: None,
            }),
            Frame::Seq(
                7,
                Sequenced::ConnOpen {
                    conn: 3,
                    kind: ConnKind::Attach,
                    generation: 2,
                },
            ),
            Frame::Seq(
                8,
                Sequenced::ConnData {
                    conn: 3,
                    bytes: vec![0, 1, 255, b'\n'],
                },
            ),
            Frame::Seq(9, Sequenced::ConnEof { conn: 3 }),
            Frame::Seq(10, Sequenced::ConnClose { conn: u32::MAX }),
            Frame::Seq(
                11,
                Sequenced::Mail(Mail::Caps {
                    generation: 2,
                    msg: "m-abcdefgh-0123456789abcdef".into(),
                    a: 1,
                    e: 1,
                    handed: "aa".repeat(16),
                    commit: "bb".repeat(16),
                }),
            ),
            Frame::Seq(
                12,
                Sequenced::Mail(Mail::Record {
                    generation: 2,
                    msg: "m".into(),
                    a: 1,
                    e: 2,
                    stage: crate::inbox_receipt::RecordStage::Committed,
                    cap: "cc".repeat(16),
                }),
            ),
            Frame::Seq(
                13,
                Sequenced::Mail(Mail::Peer {
                    conn: 4,
                    root: Some(10),
                    chain: vec![PeerProc {
                        pid: 12,
                        ppid: 10,
                        exe: Some("/bin/sh".into()),
                        start_ticks: Some(4242),
                        opencode_server: false,
                    }],
                    nested: Some(true),
                }),
            ),
            Frame::Seq(
                14,
                Sequenced::Mail(Mail::Sync {
                    generation: 2,
                    n: 7,
                }),
            ),
            Frame::Seq(
                15,
                Sequenced::Mail(Mail::Synced {
                    generation: 2,
                    n: 7,
                }),
            ),
            Frame::Seq(
                16,
                Sequenced::Mail(Mail::Copy {
                    generation: 2,
                    msg: "m-abc-0123".into(),
                    text: "the whole message\n".into(),
                }),
            ),
        ]
    }

    /// Every frame type reads back as the frame that was written.
    #[test]
    fn every_frame_round_trips() {
        for frame in every_frame() {
            let bytes = frame.encode();
            assert_eq!(
                Frame::decode(&bytes).expect("decodes"),
                Some(frame.clone()),
                "{frame:?}"
            );
        }
    }

    /// A frame cut short anywhere is an error, never a different frame and
    /// never a panic.
    #[test]
    fn a_truncated_frame_is_an_error() {
        for frame in every_frame() {
            let bytes = frame.encode();
            for len in 0..bytes.len() {
                let cut = &bytes[..len];
                // A JSON or byte-payload body can be legitimately shorter, so
                // only require that a cut never decodes as a frame of another
                // type or panics.
                if let Ok(Some(decoded)) = Frame::decode(cut) {
                    assert_eq!(
                        std::mem::discriminant(&decoded),
                        std::mem::discriminant(&frame)
                    );
                }
            }
        }
        assert_eq!(Frame::decode(&[]), Err(FrameError::Empty));
        assert_eq!(
            Frame::decode(&[T_ACK, 0, 1]),
            Err(FrameError::Truncated(T_ACK))
        );
    }

    /// The mode question and its answer are sent optional, so a peer that
    /// does not know them drops them; the daemon then has no answer, and its
    /// doorbell does not type.
    #[test]
    fn mode_frames_are_optional_on_the_wire() {
        let ask = Frame::Mode(ModeAsk { req: 1 }).encode();
        assert_eq!((ask[0], ask[1] & FLAG_OPTIONAL), (T_MODE, FLAG_OPTIONAL));
        let reply = Frame::ModeReply(ModeReply {
            req: 1,
            generation: None,
            icanon: None,
            echo: None,
        })
        .encode();
        assert_eq!(
            (reply[0], reply[1] & FLAG_OPTIONAL),
            (T_MODE_REPLY, FLAG_OPTIONAL)
        );
    }

    /// Scenario: Write an agent's placement with no blocked hosts and with one, and read it back. With none the field is left out and reads back as none; with one the card's line names the host.
    #[spec("substrate/net/003")]
    #[test]
    fn net_003_a_placement_names_its_blocked_hosts() {
        let mut placement = crate::agent_pty::PlacementView::default();
        let plain = serde_json::to_value(&placement).unwrap();
        assert!(plain.get("blocked").is_none());
        placement.blocked = Some(vec![crate::agent_pty::BlockedView {
            host: "pypi.org".into(),
            count: 1,
            last: 7,
            background: false,
        }]);
        let with = serde_json::to_value(&placement).unwrap();
        assert_eq!(with["blocked"][0]["host"], "pypi.org");
        let back: crate::agent_pty::PlacementView = serde_json::from_value(plain).unwrap();
        assert_eq!(back.blocked, None);
        assert_eq!(
            placement.blocked_line().as_deref(),
            Some("Blocked: pypi.org")
        );
    }

    /// An unknown type is dropped when the sender marked it optional, and
    /// fails the link otherwise.
    #[test]
    fn an_unknown_type_is_dropped_only_when_optional() {
        assert_eq!(Frame::decode(&[200, FLAG_OPTIONAL, 1, 2]), Ok(None));
        assert_eq!(
            Frame::decode(&[200, 0, 1, 2]),
            Err(FrameError::UnknownType(200))
        );
    }

    /// A frame over the limit is refused before its body is read.
    #[test]
    fn an_oversized_frame_is_refused() {
        let big = vec![T_IN; MAX_FRAME_BYTES + 1];
        assert_eq!(
            Frame::decode(&big),
            Err(FrameError::TooLarge(MAX_FRAME_BYTES + 1))
        );
    }

    /// The largest hook a relayed connection may carry still fits in one
    /// frame the receiving end reads back, and a hook one byte over it
    /// does not need to (the host refuses it).
    #[test]
    fn the_largest_hook_fits_in_a_frame() {
        let frame = Frame::Seq(
            u64::MAX,
            Sequenced::Event(Event::hook(u32::MAX, &vec![0xff; MAX_HOOK_BYTES])),
        );
        let encoded = frame.encode();
        assert!(
            encoded.len() <= MAX_FRAME_BYTES,
            "{} > {MAX_FRAME_BYTES}",
            encoded.len()
        );
        assert_eq!(Frame::decode(&encoded).unwrap(), Some(frame));
        // 3 MiB raw, as a hook connection may have read, does not fit.
        let three_mib = Frame::Seq(1, Sequenced::Event(Event::hook(1, &vec![0; 3 << 20])));
        assert!(three_mib.encode().len() > MAX_FRAME_BYTES);
        const { assert!(MAX_HOOK_BYTES < 3 << 20) };
    }

    /// A hook event's bytes survive the base64 body, binary included.
    #[test]
    fn hook_bytes_round_trip() {
        let raw = [0u8, 10, 255, b'{'];
        assert_eq!(Event::hook(1, &raw).hook_bytes(), Some(raw.to_vec()));
    }
}

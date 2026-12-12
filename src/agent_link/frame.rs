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

/// The link protocol version this build speaks. Separate from the
/// TUI↔daemon `PROTOCOL_VERSION`: an agent image's deck need not be the
/// daemon's build, only speak an overlapping link version.
///
/// - 1: the first link.
/// - 2: the host reports the keystrokes it is done with
///   ([`Frame::InputDone`]), and the daemon keeps at most a window of them
///   outstanding. A version-1 peer drops the frame (it is optional) and the
///   daemon sends without the window.
/// - 3: the host carries the agent's own connections to the deck — its hook
///   socket's and its agent attach endpoint's — as logical connections
///   ([`Sequenced::ConnOpen`] and the frames after it), full duplex, so the
///   deck's commands work from inside the host. A version-2 peer's hooks
///   still travel as [`Event::Hook`], status only.
/// - 4: the deck's mail reaches an agent in the host with its receipts
///   ([`Sequenced::Mail`]): the daemon mirrors an attempt's caps, revokes and
///   removals into a receipt spool the host keeps beside the agent, the host
///   carries back each receipt record the agent publishes there and who
///   opened each hook connection. A version-3 peer is sent none of it, and
///   its agent's mail verbs stay refused. The daemon also asks the host for
///   the running generation's terminal mode ([`Frame::Mode`]), which the
///   deck's doorbell needs before it types into the agent: a version-3 peer
///   is never asked, so the doorbell does not type into its agent.
///
/// PRD #2662 M4 added [`ProcsReply::host_pid`] without a bump: an optional
/// field of a link-version-1 frame's JSON body, which an older host omits
/// (the daemon then keeps its agent awake) and an older daemon ignores. It
/// added [`ProcsReply::deck_pids`] and [`PeerProc::start_ticks`] the same
/// way (review A5-2): without them the daemon exempts no inbox waiter from
/// its sleep check, so the agent stays awake while one is parked.
pub const LINK_VERSION: u32 = 4;

/// The first link version whose host sends [`Frame::InputDone`].
pub const INPUT_DONE_LINK_VERSION: u32 = 2;

/// The first link version that carries logical connections
/// ([`Sequenced::ConnOpen`]): the deck's commands from inside the host.
pub const COMMANDS_LINK_VERSION: u32 = 3;

/// The first link version that carries the deck's mail with its receipts
/// ([`Sequenced::Mail`]).
pub const MAIL_LINK_VERSION: u32 = 4;

/// The first link version whose host answers [`Frame::Mode`].
pub const MODE_LINK_VERSION: u32 = 4;

/// The first link version a host must speak to run an orchestration role:
/// the deck's commands ([`COMMANDS_LINK_VERSION`]), its mail with receipts
/// ([`MAIL_LINK_VERSION`]) and the doorbell's terminal mode
/// ([`MODE_LINK_VERSION`]). An older host is refused before the role starts.
pub const ROLE_LINK_VERSION: u32 = 4;
const _: () = assert!(
    ROLE_LINK_VERSION >= COMMANDS_LINK_VERSION
        && ROLE_LINK_VERSION >= MAIL_LINK_VERSION
        && ROLE_LINK_VERSION >= MODE_LINK_VERSION
);

/// The oldest link version this build still speaks.
pub const MIN_LINK_VERSION: u32 = 1;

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
const T_WORK: u8 = 25;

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
    /// PRD #2662 M5b: the host asks for the bundle of the checkout its
    /// `START` named ([`Checkout::bundle`]): the daemon sends its bytes and
    /// half-closes. Opened only for a `START` that says there is one, so a
    /// daemon that does not know the kind never meets it.
    BundleIn = 3,
    /// PRD #2662 M5b: the host's answer to [`Frame::Work`]: one line of JSON
    /// ([`Returned`]), then the bundle it announces, then its end. Opened
    /// only for an ask, so a daemon that does not know the kind never meets
    /// it.
    BundleOut = 4,
}

impl ConnKind {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(ConnKind::Hook),
            2 => Some(ConnKind::Attach),
            3 => Some(ConnKind::BundleIn),
            4 => Some(ConnKind::BundleOut),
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
    /// Host→daemon, link version 2 and up, optional: how many bytes of
    /// `IN` the host is done with since it started, counted once each is
    /// written to the agent's terminal or discarded with a generation that
    /// ended. The daemon keeps at most a window of keystrokes past it.
    InputDone(u64),
    /// Host→daemon, link version 4 and up, optional: how many of the bytes
    /// [`Frame::InputDone`] counts were discarded with a generation that
    /// ended rather than written. Sent ahead of the `InputDone` that first
    /// counts them, so the daemon never reads a discard as a write (review
    /// Q8). A daemon that does not know it drops it.
    InputDiscarded(u64),
    /// Daemon→host, link version 4 and up, optional: read the running
    /// generation's terminal mode now ([`ModeAsk`]).
    Mode(ModeAsk),
    /// Host→daemon, optional: the answer to [`Frame::Mode`].
    ModeReply(ModeReply),
    /// Host→daemon, optional (PRD #2662 M5a): the names the agent looked up
    /// that its network refused, as the host's DNS stub counted them since
    /// it started — the whole table each time, so a lost frame is made good
    /// by the next. A daemon that does not know it drops it, and shows no
    /// blocked hosts.
    NetBlocked(NetBlocked),
    /// Daemon→host, optional (PRD #2662 M5a): what the agent may reach now,
    /// the whole list each time, in place of the one the start or an earlier
    /// frame gave, unless that one is newer ([`ListStamp`]). The host counts refusals against it; a host that does not
    /// know it drops it.
    NetAllow(NetAllow),
    /// Daemon→host, optional (PRD #2662 M5b): send back the agent's work on
    /// its project ([`WorkAsk`]), over a [`ConnKind::BundleOut`] connection.
    /// Sent only to a host that checked the project out
    /// ([`FEATURE_CHECKOUT`]). It may be lost with the link; the daemon asks
    /// again.
    Work(WorkAsk),
}

/// PRD #2662 M5b: the daemon's ask for the agent's work ([`Frame::Work`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkAsk {
    /// Numbered by the daemon; the answer names it. A later ask replaces an
    /// earlier one the host has not finished answering.
    pub req: u32,
    /// The commits the deck's repository has already: the one the checkout
    /// was made from, and what earlier answers brought.
    pub have: Vec<String>,
    /// The largest bundle the deck takes, in bytes.
    pub max: u64,
}

/// PRD #2662 M5b: what comes back, ahead of its bundle
/// ([`ConnKind::BundleOut`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Returned {
    /// The ask it answers.
    pub req: u32,
    /// Why nothing comes back; the rest is empty then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The commit of each of the project's local branches now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<ReturnedBranch>,
    /// The commit checked out when no branch is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detached: Option<String>,
    /// The changes not committed yet, untracked files included, as a commit
    /// on top of the one checked out; `None` when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<String>,
    /// The uncommitted changes were left out: with them the bundle is past
    /// [`WorkAsk::max`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncommitted_too_large: bool,
    /// The bytes of the bundle that follows, holding whatever the commits
    /// above need beside [`WorkAsk::have`]; `None` when that is nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<u64>,
}

/// One of [`Returned::branches`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnedBranch {
    pub name: String,
    pub commit: String,
}

/// The refs a [`Returned`]'s bundle names its commits by: each branch under
/// [`BUNDLE_BRANCHES`].
pub const BUNDLE_BRANCHES: &str = "refs/work/heads/";
/// [`Returned::detached`], in the bundle.
pub const BUNDLE_DETACHED: &str = "refs/work/detached";
/// [`Returned::uncommitted`], in the bundle.
pub const BUNDLE_UNCOMMITTED: &str = "refs/work/uncommitted";

impl Returned {
    /// Each commit that comes back, under the name the bundle has for it.
    pub fn refs(&self) -> Vec<(String, &str)> {
        let branches = self
            .branches
            .iter()
            .map(|b| (format!("{BUNDLE_BRANCHES}{}", b.name), b.commit.as_str()));
        let detached = self
            .detached
            .as_deref()
            .map(|c| (BUNDLE_DETACHED.into(), c));
        let uncommitted = self
            .uncommitted
            .as_deref()
            .map(|c| (BUNDLE_UNCOMMITTED.into(), c));
        branches.chain(detached).chain(uncommitted).collect()
    }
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
    /// Also report the arguments of the generation's first process (the
    /// e2e build's stand-in editor check); `false` in a production deck.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub argv: bool,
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
    /// The generation's first process's arguments, when asked and readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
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
    /// Host→daemon, link version 3 and up: while generation `generation`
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
    /// Link version 4 and up: the deck's mail receipts ([`Mail`]).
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
    /// Optional and additive within link version 4: an older host, or one
    /// that cannot say, omits it, and the daemon then takes the connection
    /// for a command, not the deck's own waiter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ticks: Option<u64>,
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
    pub min_link: u32,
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
    /// PRD #2662 M5b: what this host does beyond its link version, by name
    /// ([`FEATURE_CHECKOUT`]). Empty for a host from before there were any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// PRD #2662 M5b: the host checks out the project a `START` names
/// ([`StartSpec::checkout`]) before it starts the agent, and sends the
/// agent's work on it back when asked ([`Frame::Work`]).
pub const FEATURE_CHECKOUT: &str = "checkout";

/// What this build's agent host does ([`Hello::features`]).
pub fn host_features() -> Vec<String> {
    vec![FEATURE_CHECKOUT.to_string()]
}

/// The daemon's greeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attach {
    pub link: u32,
    pub min_link: u32,
    pub daemon_version: String,
    /// The session key, hex: the first attach claims the host with it, and
    /// every later one must present the same.
    pub session_key: String,
    /// The newest host→daemon `seq` the daemon applied: the host replays
    /// from the one after it.
    pub out_acked: u64,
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
    /// does not know. Optional and additive within link version 4: an older
    /// host ignores it and reports no blocked names; empty off a cluster.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// The revision of `allow` ([`Self::allow_stamp`]); as optional and
    /// additive as the list.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub allow_revision: u64,
    /// PRD #2662 M5b: the project to give the agent before it starts. The
    /// daemon sends it only to a host whose [`Hello::features`] names
    /// [`FEATURE_CHECKOUT`]; an older host would ignore it and start the
    /// agent in an empty folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<Checkout>,
}

/// PRD #2662 M5b: a project for the agent's host to check out before it
/// starts the agent ([`StartSpec::checkout`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The folder under the host's work directory.
    pub name: String,
    /// The remote to clone, over HTTPS and with no credential in it; `None`
    /// when everything is in the bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The commit to check out.
    pub commit: String,
    /// The branch to check it out on; `None` for a detached HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// How many bytes of git bundle the daemon holds for this checkout (the
    /// commits the remote does not have); `None` when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<u64>,
    /// The folder inside the project to start the agent in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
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
        /// SF1); `None` from an older host, or for a connection made before
        /// any generation started. The daemon drops a hook whose generation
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
    /// to the host's descendants. Optional and additive on a link-v1 frame
    /// (no [`LINK_VERSION`] bump): an older host omits it, and the daemon
    /// then keeps its agent awake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pid: Option<u32>,
    /// PRD #2662 M4 (review A5-2): the host's descendants in `procs` that
    /// run the deck's own binary as the host reads it now (the same file
    /// as the host's own executable or the one the agent's hooks run), so
    /// a deck waiter that `exec`s something else is no longer one. Optional
    /// and additive within link version 4: `None` from an older host or one
    /// that cannot tell (no `/proc`), and the daemon then exempts no waiter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_pids: Option<Vec<u32>>,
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

/// The link versions both sides speak, or `None`: the newest version in the
/// overlap of `[ours_min, ours]` and `[theirs_min, theirs]`.
pub fn negotiate(ours: u32, ours_min: u32, theirs: u32, theirs_min: u32) -> Option<u32> {
    let top = ours.min(theirs);
    (top >= ours_min.max(theirs_min)).then_some(top)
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
                // Optional: a version-1 daemon drops it.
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
            // Optional both ways (PRD #2662 M5a): a peer that does not know
            // them drops them, and the deck shows no blocked hosts.
            Frame::NetBlocked(table) => optional_json_frame(&mut out, T_NET_BLOCKED, table),
            Frame::NetAllow(allow) => optional_json_frame(&mut out, T_NET_ALLOW, allow),
            Frame::Work(ask) => optional_json_frame(&mut out, T_WORK, ask),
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
            T_NET_BLOCKED => Frame::NetBlocked(json_body(ty, body)?),
            T_NET_ALLOW => Frame::NetAllow(json_body(ty, body)?),
            T_WORK => Frame::Work(json_body(ty, body)?),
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
                min_link: 1,
                host_version: "1.2.3".into(),
                boot_id: "b".into(),
                state: HostState::Running,
                generation: 2,
                out_head: 5,
                out_tail: 9,
                in_applied: 4,
                features: vec![FEATURE_CHECKOUT.into()],
            }),
            Frame::Attach(Attach {
                link: 1,
                min_link: 1,
                daemon_version: "1.2.3".into(),
                session_key: "ab".repeat(32),
                out_acked: 7,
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
            }),
            Frame::Error(LinkError::new(LinkError::UNAUTHORIZED, "wrong key")),
            Frame::InputDone(1 << 40),
            Frame::InputDiscarded(1 << 33),
            Frame::Mode(ModeAsk { req: 9, argv: true }),
            Frame::ModeReply(ModeReply {
                req: 9,
                generation: Some(2),
                icanon: Some(false),
                echo: Some(true),
                argv: Some(vec!["python3".into(), "/x/stand-in.py".into()]),
            }),
            Frame::ModeReply(ModeReply {
                req: 10,
                generation: None,
                icanon: None,
                echo: None,
                argv: None,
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
                    }],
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

    /// `INPUT_DONE` is sent optional, so a version-1 peer, which does not
    /// know the type, drops it rather than failing the link.
    #[test]
    fn input_done_is_optional_on_the_wire() {
        let bytes = Frame::InputDone(7).encode();
        assert_eq!(bytes[0], T_INPUT_DONE);
        assert_eq!(bytes[1] & FLAG_OPTIONAL, FLAG_OPTIONAL);
    }

    /// The mode question and its answer are sent optional, so a peer that
    /// does not know them drops them; the daemon then has no answer, and its
    /// doorbell does not type.
    #[test]
    fn mode_frames_are_optional_on_the_wire() {
        let ask = Frame::Mode(ModeAsk {
            req: 1,
            argv: false,
        })
        .encode();
        assert_eq!((ask[0], ask[1] & FLAG_OPTIONAL), (T_MODE, FLAG_OPTIONAL));
        let reply = Frame::ModeReply(ModeReply {
            req: 1,
            generation: None,
            icanon: None,
            echo: None,
            argv: None,
        })
        .encode();
        assert_eq!(
            (reply[0], reply[1] & FLAG_OPTIONAL),
            (T_MODE_REPLY, FLAG_OPTIONAL)
        );
    }

    /// Scenario: Encode the blocked-names frame and the allow frame, decode them back, and decode them again as a reader that knows neither type would see them; decode a start that carries an allow list as an older host's start, and the agent's placement with and without blocked hosts as an older client reads it. The frames round-trip, an older reader drops them instead of failing the link, an older host's start ignores the allow list, and an older client reads a placement with no blocked hosts as before.
    #[spec("substrate/net/003")]
    #[test]
    fn net_003_network_frames_are_optional_and_fields_additive() {
        let table = Frame::NetBlocked(NetBlocked {
            hosts: vec![BlockedHost {
                name: "pypi.org".into(),
                count: 3,
                last: 1_800_000_000,
            }],
        });
        let allow = Frame::NetAllow(NetAllow {
            hosts: vec!["pypi.org".into()],
            stamp: ListStamp {
                generation: 2,
                revision: 7,
            },
        });
        for (frame, ty) in [(table, T_NET_BLOCKED), (allow, T_NET_ALLOW)] {
            let bytes = frame.encode();
            assert_eq!((bytes[0], bytes[1] & FLAG_OPTIONAL), (ty, FLAG_OPTIONAL));
            assert_eq!(Frame::decode(&bytes), Ok(Some(frame.clone())));
            // A reader that does not know the type: the same bytes under a
            // type number nothing uses are dropped, not an error.
            let mut unknown = bytes.clone();
            unknown[0] = 250;
            assert_eq!(Frame::decode(&unknown), Ok(None), "{frame:?}");
        }
        assert_eq!((T_NET_BLOCKED, T_NET_ALLOW), (23, 24));
        assert_eq!(LINK_VERSION, 4, "additive within link version 4");

        // START's allow list: omitted when empty, ignored by an older host
        // (its StartSpec has no such field; serde skips it), absent from an
        // older daemon's start.
        let spec = StartSpec {
            generation: 1,
            agent_type: None,
            command: Some("claude".into()),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            allow: vec!["registry.npmjs.org".into()],
            allow_revision: 3,
            checkout: None,
        };
        let json = serde_json::to_value(&spec).unwrap();
        assert_eq!(json["allow"][0], "registry.npmjs.org");
        assert_eq!(json["allow_revision"], 3);
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OlderStart {
            generation: u32,
            command: Option<String>,
            rows: u16,
            cols: u16,
        }
        let older: OlderStart = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(older.command.as_deref(), Some("claude"));
        let mut without = json;
        without.as_object_mut().unwrap().remove("allow");
        let read: StartSpec = serde_json::from_value(without).unwrap();
        assert!(read.allow.is_empty());
        let empty = StartSpec {
            allow: Vec::new(),
            allow_revision: 0,
            checkout: None,
            ..spec
        };
        assert!(serde_json::to_value(&empty).unwrap().get("allow").is_none());

        // The placement: no blocked hosts is no field, as an older daemon
        // sends it; blocked hosts are a field an older client skips.
        let mut placement = crate::agent_pty::PlacementView::starting_in_substrate();
        let plain = serde_json::to_value(&placement).unwrap();
        assert!(plain.get("blocked").is_none());
        placement.blocked = Some(vec![crate::agent_pty::BlockedView {
            host: "pypi.org".into(),
            count: 1,
            last: 7,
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

    /// The newest common version, or none.
    #[test]
    fn versions_negotiate_to_the_newest_in_the_overlap() {
        assert_eq!(negotiate(1, 1, 1, 1), Some(1));
        assert_eq!(negotiate(3, 1, 2, 2), Some(2));
        assert_eq!(negotiate(1, 1, 3, 2), None);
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

    /// Scenario: Read a process list and a connection opener's ancestry from a host that predates the waiter's identity, and write ones that carry it. The older host's words read as "cannot say" (no deck binary named, no start times), and a host that cannot say writes exactly what an older host would, so either side of the link reads the other within link version 4.
    #[spec("substrate/sleep/029")]
    #[test]
    fn sleep_029_the_waiters_identity_is_additive_on_the_link() {
        let older_reply = r#"{"req":3,"procs":[],"agent_pgid":10,"host_pid":1}"#;
        let reply: ProcsReply = serde_json::from_str(older_reply).unwrap();
        assert_eq!(reply.deck_pids, None);
        assert_eq!(serde_json::to_string(&reply).unwrap(), older_reply);
        let newer = ProcsReply {
            deck_pids: Some(vec![61]),
            ..reply
        };
        let encoded = serde_json::to_value(&newer).unwrap();
        assert_eq!(encoded["deck_pids"], serde_json::json!([61]));
        assert_eq!(
            serde_json::from_value::<ProcsReply>(encoded).unwrap(),
            newer
        );

        let older_proc = r#"{"pid":61,"ppid":60,"exe":"/usr/local/bin/dot-agent-deck"}"#;
        let proc: PeerProc = serde_json::from_str(older_proc).unwrap();
        assert_eq!(proc.start_ticks, None);
        assert_eq!(serde_json::to_string(&proc).unwrap(), older_proc);
        let stamped = PeerProc {
            start_ticks: Some(12345),
            ..proc
        };
        let encoded = serde_json::to_value(&stamped).unwrap();
        assert_eq!(encoded["start_ticks"], 12345);
        assert_eq!(
            serde_json::from_value::<PeerProc>(encoded).unwrap(),
            stamped
        );
    }
}

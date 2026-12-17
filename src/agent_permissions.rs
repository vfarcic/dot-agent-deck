//! PRD #1886 part B: the one-time "Let agents stop the deck?" confirmation.
//!
//! The design is `docs/develop/agent-control-plane.md`, section 7; the section
//! numbers below are that page's.
//!
//! An agent in a deck pane that asks to stop the deck it runs in
//! (`StopDaemon`, or the `KIND_SHUTDOWN` frame) is refused until the person
//! answers one question, in the TUI or the desktop app, and afterwards as they
//! answered (7.1, 7.2). The answer is stored once, permanently, in the
//! daemon's own state root under this deck's client endpoint (7.5), and only a
//! client-only request, [`crate::daemon_protocol::AttachRequest::AnswerAgentPermission`],
//! writes it.
//!
//! - [`AgentPermissions`]: one daemon's pending request, its in-memory answer
//!   and the store it was built with. Held by the daemon's registry, so an
//!   in-process test daemon has its own.
//! - [`PermissionStore`]: `<state>/agent-permissions/answers.json`, keyed by
//!   the client endpoint, written whole under an exclusive lock.
//! - The words: what the person sees ([`TITLE`], [`BODY`], …) and what an
//!   agent is told ([`STOP_PENDING`], …), the same in both clients.
//!
//! This is cooperative containment (design 2.5): a same-user process can edit
//! the answers file or signal the daemon, which nothing here stops.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::control_plane::{AgentPermission, CallerClass, PermissionKey};
use crate::event::BroadcastMsg;
use crate::platform::trusted_dir::TrustedDir;

/// The question's title (design 7.3), the same in both clients.
pub const TITLE: &str = "Let agents stop the deck?";

/// The fixed warning under the labels (design 7.3).
pub const BODY: &str = "Stopping the deck stops every agent it runs. DOT Deck now leaves this to you, in the TUI, the desktop app or a terminal outside the deck, unless you let agents do it too. DOT Deck remembers your answer and won't ask again.";

/// The first choice, and the default focus.
pub const KEEP_LABEL: &str = "Keep it to me";

/// The second choice.
pub const ALLOW_LABEL: &str = "Let agents stop the deck";

/// The most characters of the asking pane's name shown (design 7.3).
pub const PANE_NAME_BUDGET: usize = 64;

/// The most characters of the asking pane's folder shown (design 7.3).
pub const FOLDER_BUDGET: usize = 96;

/// The most agents recorded as waiting for one request's answer (design 7.2,
/// the trust hub's bound). Past it, a caller is refused as usual and not told
/// the answer.
pub const MAX_WAITING_CALLERS_PER_PERMISSION: usize = 64;

/// The refusal while the question is open and a current client is attached
/// to ask it (design 7.3).
pub const STOP_PENDING: &str = "Refused: stopping the deck you run in is left to the person unless they let agents do it, and DOT Deck has asked them in the TUI or the desktop app they have open. You will get a deck message with their answer; nothing was stopped.";

/// The refusal while the question is open and no current client is attached
/// to ask it.
pub const STOP_PENDING_UNATTACHED: &str = "Refused: stopping the deck you run in is left to the person unless they let agents do it. DOT Deck will ask them the next time the TUI or the desktop app is open; you will get a deck message with their answer. Nothing was stopped.";

/// The refusal once the person kept stopping the deck to themselves.
pub const STOP_KEPT: &str = "Refused: the person keeps stopping the deck to themselves. Ask them to stop it from the TUI, the desktop app or a terminal outside the deck.";

/// The deck notice a waiting agent gets when the person let agents stop it.
pub const STOP_ALLOW_NOTICE: &str =
    "The person let agents stop the deck. Run the stop again if you still need it.";

/// The deck notice a waiting agent gets when the person kept it to themselves.
pub const STOP_KEEP_NOTICE: &str = "The person keeps stopping the deck to themselves, so the deck was not stopped. Ask them to stop it if it still needs stopping.";

/// The subject of both notices.
pub const NOTICE_SUBJECT: &str = "Stopping the deck";

/// What a pending request's pane is called when the daemon could not tell
/// which pane asked.
pub const UNKNOWN_PANE: &str = "unknown";

/// The asking pane's name as every surface shows it: one line, no control,
/// bidi or invisible formatting characters, at most [`PANE_NAME_BUDGET`]
/// characters (design 7.3, finding 7). A name the budget cuts ends with `…`
/// within the budget, so it cannot read as a different, whole name (PR #2733).
pub fn pane_label(raw: &str) -> String {
    budget_label(raw, PANE_NAME_BUDGET)
}

/// The asking pane's folder, as [`pane_label`] with [`FOLDER_BUDGET`].
pub fn folder_label(raw: &str) -> String {
    budget_label(raw, FOLDER_BUDGET)
}

/// [`crate::untrusted_text::label_line`] with `budget`, where a label the
/// budget cuts keeps `budget - 1` characters and ends with `…`. A label that
/// fits is unchanged, so applying it again changes nothing. Only the stop
/// question's labels take it: `label_line` itself is shared with released
/// surfaces that cut without a mark.
fn budget_label(raw: &str, budget: usize) -> String {
    let clean = crate::untrusted_text::label_line(raw, budget.saturating_add(1));
    if clean.chars().count() <= budget {
        return clean;
    }
    let mut cut: String = clean.chars().take(budget.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// One pending question (design 7.5's `AgentPermissionRequest`), as a client
/// shows it. `pane_name` and `folder` are already through [`pane_label`] and
/// [`folder_label`]; a client applies them again ([`Self::sanitized`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermissionRequest {
    /// Random, minted per request; an answer must name it.
    pub request_id: String,
    pub key: PermissionKey,
    /// The pane that first asked (`DOT_AGENT_DECK_PANE_ID`), empty when the
    /// daemon could not tell.
    #[serde(default)]
    pub pane_id: String,
    #[serde(default)]
    pub pane_name: String,
    #[serde(default)]
    pub folder: String,
    /// RFC 3339.
    #[serde(default)]
    pub asked_at: String,
}

/// The most characters of a request id a client keeps.
const MAX_REQUEST_ID_CHARS: usize = 64;

/// The most pending requests a client keeps from one reply, whatever a daemon
/// sends (this build raises at most one per key).
pub const MAX_REQUESTS_SHOWN: usize = 8;

impl AgentPermissionRequest {
    /// The request as a client keeps it: every label through the label policy
    /// again, since the daemon may be older, newer or remote (finding 7).
    pub fn sanitized(mut self) -> Self {
        self.request_id = crate::untrusted_text::label_line(&self.request_id, MAX_REQUEST_ID_CHARS);
        self.pane_id = pane_label(&self.pane_id);
        self.pane_name = pane_label(&self.pane_name);
        self.folder = folder_label(&self.folder);
        self.asked_at = crate::untrusted_text::label_line(&self.asked_at, 40);
        self
    }
}

/// The reply field of `AnswerAgentPermission` (design 7.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermissionAnswer {
    pub allowed: bool,
    pub already_answered: bool,
}

/// What the daemon's permissions are now: what a broadcast carries, and what
/// the `Hello` reply's fields hold. `revision` moves on every change, so a
/// client that receives two states out of order keeps the newer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPermissionState {
    pub revision: u64,
    #[serde(default)]
    pub permissions: Vec<AgentPermission>,
    #[serde(default)]
    pub requests: Vec<AgentPermissionRequest>,
}

impl AgentPermissionState {
    /// The state as a client keeps it ([`AgentPermissionRequest::sanitized`]).
    pub fn sanitized(mut self) -> Self {
        self.requests.truncate(MAX_REQUESTS_SHOWN);
        self.requests = self
            .requests
            .into_iter()
            .map(AgentPermissionRequest::sanitized)
            .collect();
        self
    }
}

// ---------------------------------------------------------------------------
// The store (design 7.5).
// ---------------------------------------------------------------------------

const STORE_DIR: &str = "agent-permissions";
const STORE_FILE: &str = "answers.json";
const LOCK_FILE: &str = "answers.lock";
const STORE_VERSION: u32 = 1;

/// One stored answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAnswer {
    pub allowed: bool,
    #[serde(default)]
    pub answered_at: String,
    #[serde(default)]
    pub answered_in: String,
    #[serde(default)]
    pub request_id: String,
}

/// The file's shape. Every deck's entries are kept as they were read, so a
/// write for this deck leaves the others byte for byte as their values.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    #[serde(default)]
    decks: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
}

/// What [`PermissionStore::insert_if_unanswered`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inserted {
    /// The answer is now stored, durably.
    Stored(StoredAnswer),
    /// This deck already had an answer for the key; nothing was written.
    Already(StoredAnswer),
}

/// `<state>/agent-permissions/answers.json`, this deck's entries only.
#[derive(Debug, Clone)]
pub struct PermissionStore {
    state_dir: PathBuf,
    /// The deck's client endpoint as bound (design 7.5, finding 3).
    deck: String,
}

impl PermissionStore {
    /// The store of the deck whose client endpoint is `deck`, in the daemon's
    /// resolved state root `state_dir`.
    pub fn new(state_dir: PathBuf, deck: String) -> Self {
        Self { state_dir, deck }
    }

    /// The key this deck's answers are kept under: the client endpoint's
    /// canonical path, or the path as given where it cannot be resolved (a
    /// Windows pipe name).
    pub fn deck_key(client_endpoint: &Path) -> String {
        // A pipe name has no links to resolve, and resolving it would open the
        // pipe: the daemon's first client would be the daemon itself.
        if cfg!(windows) {
            return client_endpoint.to_string_lossy().into_owned();
        }
        std::fs::canonicalize(client_endpoint)
            .unwrap_or_else(|_| client_endpoint.to_path_buf())
            .to_string_lossy()
            .into_owned()
    }

    /// The file's path, for messages.
    pub fn file_path(&self) -> PathBuf {
        self.state_dir.join(STORE_DIR).join(STORE_FILE)
    }

    fn dir(&self, create: bool) -> io::Result<Option<TrustedDir>> {
        if create {
            std::fs::create_dir_all(&self.state_dir)?;
        } else if !self.state_dir.join(STORE_DIR).exists() {
            return Ok(None);
        }
        let anchor = TrustedDir::anchor(&self.state_dir)?;
        Ok(Some(anchor.child(STORE_DIR, create)?))
    }

    /// This deck's stored answer for `key`. A missing store is unanswered; an
    /// unreadable or unparsable one is an error, which every caller treats as
    /// unanswered, never as allowed.
    pub fn read(&self, key: PermissionKey) -> io::Result<Option<StoredAnswer>> {
        let Some(dir) = self.dir(false)? else {
            return Ok(None);
        };
        self.entry(&read_file(&dir)?, key)
    }

    /// This deck's entry for `key`. A value of the wrong shape is an error,
    /// not unanswered: read as unanswered it would be overwritten by the next
    /// answer, and whatever it meant would be lost (review finding R14).
    fn entry(&self, file: &StoreFile, key: PermissionKey) -> io::Result<Option<StoredAnswer>> {
        let Some(value) = file
            .decks
            .get(&self.deck)
            .and_then(|entries| entries.get(key.as_str()))
        else {
            return Ok(None);
        };
        serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("this deck's {} answer is not readable: {e}", key.as_str()),
                )
            })
    }

    /// Store `answer` for `key` unless this deck already has one: under the
    /// store's exclusive lock, re-read the file, insert only when unanswered,
    /// and replace the file whole (owner-only temporary file, `fsync`, rename,
    /// directory `fsync`). A file that cannot be read or parsed is not
    /// overwritten, since it may hold other decks' answers.
    pub fn insert_if_unanswered(
        &self,
        key: PermissionKey,
        answer: StoredAnswer,
    ) -> io::Result<Inserted> {
        let dir = self.dir(true)?.ok_or_else(|| {
            io::Error::other("the agent permissions directory could not be created")
        })?;
        let _lock = crate::project_trust::lock_named(&dir, LOCK_FILE)?;
        let mut file = read_file(&dir)?;
        if let Some(stored) = self.entry(&file, key)? {
            return Ok(Inserted::Already(stored));
        }
        file.version = STORE_VERSION;
        file.decks.entry(self.deck.clone()).or_default().insert(
            key.as_str().to_string(),
            serde_json::to_value(&answer).map_err(io::Error::other)?,
        );
        let text = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
        crate::project_trust::write_replacing(&dir, STORE_FILE, &text)?;
        Ok(Inserted::Stored(answer))
    }
}

fn read_file(dir: &TrustedDir) -> io::Result<StoreFile> {
    let Some(text) = crate::project_trust::read_bounded(dir, STORE_FILE)? else {
        return Ok(StoreFile::default());
    };
    let file: StoreFile =
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if file.version != STORE_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "the agent permissions file has format version {}, this build reads {STORE_VERSION}",
                file.version
            ),
        ));
    }
    Ok(file)
}

// ---------------------------------------------------------------------------
// The hub (design 7.2, 7.5).
// ---------------------------------------------------------------------------

/// An agent waiting for the answer: told once, while it still holds its pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiter {
    pub pane_id: String,
    pub agent_id: String,
}

#[derive(Debug)]
struct Pending {
    request: AgentPermissionRequest,
    waiting: Vec<Waiter>,
}

#[derive(Debug, Default)]
struct Inner {
    store: Option<PermissionStore>,
    tx: Option<broadcast::Sender<BroadcastMsg>>,
    /// The in-memory answer for `stop-deck`: what an agent's stop is decided
    /// from, changed only after a durable write (design 7.5 step 4).
    allowed: Option<bool>,
    pending: Option<Pending>,
    revision: u64,
}

impl Inner {
    fn state(&self) -> AgentPermissionState {
        AgentPermissionState {
            revision: self.revision,
            permissions: self
                .allowed
                .map(|allowed| {
                    vec![AgentPermission {
                        key: PermissionKey::StopDeck,
                        allowed,
                    }]
                })
                .unwrap_or_default(),
            requests: self
                .pending
                .iter()
                .map(|pending| pending.request.clone())
                .collect(),
        }
    }

    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(tx) = &self.tx {
            let _ = tx.send(BroadcastMsg::AgentPermissions(self.state()));
        }
    }
}

/// What an agent's stop of the deck comes to (design 7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopDecision {
    /// The person let agents stop the deck: served as before this PR.
    Serve,
    /// Refused with this text; nothing stops.
    Refuse(String),
}

/// What [`AgentPermissions::answer`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerOutcome {
    /// Settled now: stored, or already stored (`already_answered`).
    Settled(AgentPermissionAnswer),
    /// The request id names no open question for the key; carries the stored
    /// answer when there is one.
    NotOpen(Option<bool>),
    /// The store could not be read or written; nothing changed.
    Failed(String),
}

/// One daemon's permissions: the pending request, the in-memory answer, the
/// store and how many current clients can ask.
#[derive(Debug, Default)]
pub struct AgentPermissions {
    inner: Mutex<Inner>,
    askers: AtomicUsize,
}

/// Counts one event subscription that asked for the question (a current TUI
/// or desktop app) for as long as it lives.
pub struct AskerGuard<'a>(&'a AtomicUsize);

impl Drop for AskerGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AgentPermissions {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `daemon serve` (and an in-process daemon): answers are kept in
    /// `store`, and changes are broadcast on `tx`. Reads this deck's stored
    /// answer once; an unreadable store reads as unanswered, never as
    /// allowed, and is not rewritten.
    pub fn install(&self, store: PermissionStore, tx: broadcast::Sender<BroadcastMsg>) {
        let stored = match store.read(PermissionKey::StopDeck) {
            Ok(stored) => stored.map(|a| a.allowed),
            Err(error) => {
                tracing::warn!(
                    file = %store.file_path().display(),
                    %error,
                    "agent permissions: the answers file cannot be read, so an agent's stop of \
                     the deck asks the person again"
                );
                None
            }
        };
        let mut inner = self.inner();
        inner.store = Some(store);
        inner.tx = Some(tx);
        inner.allowed = stored;
    }

    /// Whether [`Self::install`] ran.
    pub fn is_installed(&self) -> bool {
        self.inner().store.is_some()
    }

    /// The current state, for a `Hello` or snapshot reply.
    pub fn state(&self) -> AgentPermissionState {
        self.inner().state()
    }

    /// A current client opened an event subscription that can ask.
    pub fn asker(&self) -> AskerGuard<'_> {
        self.askers.fetch_add(1, Ordering::SeqCst);
        AskerGuard(&self.askers)
    }

    fn has_askers(&self) -> bool {
        self.askers.load(Ordering::SeqCst) > 0
    }

    /// Decide an agent caller's stop of the deck (design 7.1, 7.2). An
    /// `Unverified` caller never raises or joins a request. `asker` is the
    /// pane that asked, its name, folder and current agent, looked up by the
    /// caller before this takes the hub's lock.
    pub fn decide_stop(&self, caller: &CallerClass, asker: Option<Asker>) -> StopDecision {
        let mut inner = self.inner();
        match inner.allowed {
            Some(true) => return StopDecision::Serve,
            Some(false) if !matches!(caller, CallerClass::Unverified { .. }) => {
                return StopDecision::Refuse(STOP_KEPT.to_string());
            }
            _ => {}
        }
        if matches!(caller, CallerClass::Unverified { .. }) || !caller.is_agent() {
            return StopDecision::Refuse(
                crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT.to_string(),
            );
        }
        let asker = asker.unwrap_or_default();
        if inner.pending.is_none() {
            inner.pending = Some(Pending {
                request: AgentPermissionRequest {
                    request_id: new_request_id(),
                    key: PermissionKey::StopDeck,
                    pane_id: pane_label(&asker.pane_id),
                    pane_name: pane_label(if asker.pane_name.is_empty() {
                        UNKNOWN_PANE
                    } else {
                        &asker.pane_name
                    }),
                    folder: folder_label(&asker.folder),
                    asked_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                },
                waiting: Vec::new(),
            });
        }
        if let (Some(pending), Some(agent_id)) = (inner.pending.as_mut(), asker.agent_id) {
            record_waiter(
                &mut pending.waiting,
                Waiter {
                    pane_id: asker.pane_id,
                    agent_id,
                },
            );
        }
        // Every attempt is announced, not only the first: a client whose
        // person dismissed the question (Esc) shows it again when an agent
        // asks again (design 7.2 step 4).
        inner.changed();
        drop(inner);
        StopDecision::Refuse(
            if self.has_askers() {
                STOP_PENDING
            } else {
                STOP_PENDING_UNATTACHED
            }
            .to_string(),
        )
    }

    /// A person's answer (design 7.5): settled only for the open request
    /// `request_id` names, and only through the store. Blocking: it reads and
    /// writes a file under the hub's lock. The waiting agents' notices are
    /// returned, to post once the store is durable and the lock released.
    pub fn answer(
        &self,
        request_id: &str,
        key: PermissionKey,
        allow: bool,
        answered_in: &str,
    ) -> (AnswerOutcome, Vec<(Waiter, bool)>) {
        let mut inner = self.inner();
        let open = inner
            .pending
            .as_ref()
            .is_some_and(|p| p.request.request_id == request_id && p.request.key == key);
        if !open {
            let stored = inner
                .store
                .as_ref()
                .and_then(|store| store.read(key).ok().flatten())
                .map(|a| a.allowed)
                .or(inner.allowed);
            return (AnswerOutcome::NotOpen(stored), Vec::new());
        }
        let Some(store) = inner.store.clone() else {
            return (
                AnswerOutcome::Failed(
                    "this deck keeps no answers (it was started without a state directory)".into(),
                ),
                Vec::new(),
            );
        };
        let answer = StoredAnswer {
            allowed: allow,
            answered_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            answered_in: crate::untrusted_text::label_line(answered_in, 16),
            request_id: request_id.to_string(),
        };
        let (allowed, already_answered) = match store.insert_if_unanswered(key, answer) {
            Ok(Inserted::Stored(stored)) => (stored.allowed, false),
            Ok(Inserted::Already(stored)) => (stored.allowed, true),
            Err(error) => {
                tracing::warn!(
                    file = %store.file_path().display(),
                    %error,
                    "agent permissions: the answer could not be stored, so nothing changed"
                );
                return (
                    AnswerOutcome::Failed(format!(
                        "the answer could not be stored in {}: {error}; nothing was changed",
                        store.file_path().display()
                    )),
                    Vec::new(),
                );
            }
        };
        // Step 4: only after the durable write.
        inner.allowed = Some(allowed);
        let waiting = inner.pending.take().map(|p| p.waiting).unwrap_or_default();
        inner.changed();
        (
            AnswerOutcome::Settled(AgentPermissionAnswer {
                allowed,
                already_answered,
            }),
            waiting.into_iter().map(|w| (w, allowed)).collect(),
        )
    }
}

/// Who asked, looked up from the registry before the hub's lock is taken.
#[derive(Debug, Clone, Default)]
pub struct Asker {
    pub pane_id: String,
    pub pane_name: String,
    pub folder: String,
    /// The agent that holds the pane now, when one does: the waiter's identity
    /// (pane and agent generation).
    pub agent_id: Option<String>,
}

impl Asker {
    /// The asking pane's record, looked up in `registry`.
    pub fn of(caller: &CallerClass, registry: &crate::agent_pty::AgentPtyRegistry) -> Option<Self> {
        let CallerClass::AgentPane {
            pane_id: Some(pane_id),
        } = caller
        else {
            return None;
        };
        let record = registry
            .agent_records()
            .into_iter()
            .find(|r| r.pane_id_env.as_deref() == Some(pane_id.as_str()));
        Some(Asker {
            pane_id: pane_id.clone(),
            pane_name: record
                .as_ref()
                .and_then(|r| r.display_name.clone())
                .unwrap_or_else(|| pane_id.clone()),
            folder: record.and_then(|r| r.cwd).unwrap_or_default(),
            agent_id: registry.pane_current_agent_id(pane_id),
        })
    }
}

/// Record `waiter` once per pane and agent, up to the bound.
fn record_waiter(waiting: &mut Vec<Waiter>, waiter: Waiter) {
    if waiting.contains(&waiter) || waiting.len() >= MAX_WAITING_CALLERS_PER_PERMISSION {
        return;
    }
    waiting.push(waiter);
}

fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // A clock-derived id still names one request per daemon run.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The deck notice an agent waiting for the answer is sent.
pub fn notice_text(allowed: bool) -> &'static str {
    if allowed {
        STOP_ALLOW_NOTICE
    } else {
        STOP_KEEP_NOTICE
    }
}

/// How many times a notice an inbox refused is tried again, a second apart.
const NOTICE_RETRIES: u32 = 30;

/// Post each waiting agent its notice, while it still holds its pane. Off the
/// caller's thread: a post may write the message body to disk, and an inbox
/// that is full for now is tried again.
pub fn post_notices(
    registry: std::sync::Weak<crate::agent_pty::AgentPtyRegistry>,
    notices: Vec<(Waiter, bool)>,
) {
    if notices.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let mut left = notices;
        for attempt in 0..=NOTICE_RETRIES {
            let Some(registry) = registry.upgrade() else {
                return;
            };
            left.retain(|(waiter, allowed)| {
                if registry.pane_current_agent_id(&waiter.pane_id).as_deref()
                    != Some(waiter.agent_id.as_str())
                {
                    return false;
                }
                let to = crate::inbox::Recipient::bound(&waiter.pane_id, &waiter.agent_id);
                match crate::inbox_hub::post_notice_to_live(
                    &registry,
                    to,
                    NOTICE_SUBJECT,
                    notice_text(*allowed),
                ) {
                    Ok(_) => false,
                    Err(error) => {
                        tracing::info!(
                            pane_id = %crate::config_validation::escape_id_for_log(&waiter.pane_id),
                            %error,
                            attempt,
                            "agent permissions: a waiting agent's inbox refused the answer"
                        );
                        true
                    }
                }
            });
            drop(registry);
            if left.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path, deck: &str) -> PermissionStore {
        PermissionStore::new(dir.to_path_buf(), deck.to_string())
    }

    fn answer(allowed: bool) -> StoredAnswer {
        StoredAnswer {
            allowed,
            answered_at: "2026-12-08T00:00:00Z".into(),
            answered_in: "tui".into(),
            request_id: "r1".into(),
        }
    }

    fn agent(pane: &str) -> CallerClass {
        CallerClass::AgentPane {
            pane_id: Some(pane.into()),
        }
    }

    fn asker(pane: &str, agent_id: &str) -> Option<Asker> {
        Some(Asker {
            pane_id: pane.into(),
            pane_name: pane.into(),
            folder: "/work".into(),
            agent_id: Some(agent_id.into()),
        })
    }

    #[test]
    fn a_missing_store_is_unanswered_and_the_first_insert_wins() {
        let dir = crate::test_temp::tempdir().unwrap();
        let s = store(dir.path(), "/run/a.sock");
        assert_eq!(s.read(PermissionKey::StopDeck).unwrap(), None);
        assert_eq!(
            s.insert_if_unanswered(PermissionKey::StopDeck, answer(false))
                .unwrap(),
            Inserted::Stored(answer(false))
        );
        assert_eq!(
            s.insert_if_unanswered(PermissionKey::StopDeck, answer(true))
                .unwrap(),
            Inserted::Already(answer(false))
        );
        assert_eq!(
            s.read(PermissionKey::StopDeck).unwrap(),
            Some(answer(false))
        );
    }

    #[test]
    fn decks_on_one_state_root_keep_their_own_answers() {
        let dir = crate::test_temp::tempdir().unwrap();
        let a = store(dir.path(), "/run/a.sock");
        let b = store(dir.path(), "/run/b.sock");
        b.insert_if_unanswered(PermissionKey::StopDeck, answer(true))
            .unwrap();
        assert_eq!(a.read(PermissionKey::StopDeck).unwrap(), None);
        a.insert_if_unanswered(PermissionKey::StopDeck, answer(false))
            .unwrap();
        assert_eq!(
            b.read(PermissionKey::StopDeck).unwrap().map(|a| a.allowed),
            Some(true)
        );
        let text = std::fs::read_to_string(dir.path().join(STORE_DIR).join(STORE_FILE)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["decks"]["/run/a.sock"]["stop-deck"]["allowed"], false);
        assert_eq!(json["decks"]["/run/b.sock"]["stop-deck"]["allowed"], true);
    }

    #[test]
    fn a_corrupt_store_is_an_error_and_is_never_overwritten() {
        let dir = crate::test_temp::tempdir().unwrap();
        let s = store(dir.path(), "/run/a.sock");
        s.insert_if_unanswered(PermissionKey::StopDeck, answer(false))
            .unwrap();
        let path = s.file_path();
        std::fs::write(&path, b"not json\n").unwrap();
        assert!(s.read(PermissionKey::StopDeck).is_err());
        assert!(
            s.insert_if_unanswered(PermissionKey::StopDeck, answer(true))
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"not json\n");
    }

    #[test]
    fn a_wrong_shaped_answer_is_an_error_and_is_never_overwritten() {
        // R14: this deck's entry is present but not an answer. Reading it as
        // unanswered would let the next answer replace it.
        let dir = crate::test_temp::tempdir().unwrap();
        let s = store(dir.path(), "/run/a.sock");
        s.insert_if_unanswered(PermissionKey::StopDeck, answer(false))
            .unwrap();
        let path = s.file_path();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&text).unwrap();
        file["decks"]["/run/a.sock"]["stop-deck"] = serde_json::json!("yes please");
        let wrong = serde_json::to_string_pretty(&file).unwrap();
        std::fs::write(&path, &wrong).unwrap();
        assert!(s.read(PermissionKey::StopDeck).is_err());
        assert!(
            s.insert_if_unanswered(PermissionKey::StopDeck, answer(true))
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), wrong);
        // Another deck's entries are its own business.
        let other = store(dir.path(), "/run/b.sock");
        assert_eq!(other.read(PermissionKey::StopDeck).unwrap(), None);
    }

    #[test]
    fn a_directory_in_place_of_the_file_fails_the_answer() {
        let dir = crate::test_temp::tempdir().unwrap();
        let s = store(dir.path(), "/run/a.sock");
        std::fs::create_dir_all(s.file_path()).unwrap();
        assert!(s.read(PermissionKey::StopDeck).is_err());
        assert!(
            s.insert_if_unanswered(PermissionKey::StopDeck, answer(true))
                .is_err()
        );
        assert!(s.file_path().is_dir());
    }

    fn installed(dir: &Path) -> (AgentPermissions, broadcast::Receiver<BroadcastMsg>) {
        let (tx, rx) = broadcast::channel(16);
        let hub = AgentPermissions::default();
        hub.install(store(dir, "/run/deck.sock"), tx);
        (hub, rx)
    }

    #[test]
    fn many_askers_share_one_request_and_at_most_sixty_four_wait() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (hub, _rx) = installed(dir.path());
        for index in 0..100 {
            let pane = format!("p{index}");
            assert_eq!(
                hub.decide_stop(&agent(&pane), asker(&pane, "a1")),
                StopDecision::Refuse(STOP_PENDING_UNATTACHED.into())
            );
            // A repeat from the same generation takes no second slot.
            hub.decide_stop(&agent(&pane), asker(&pane, "a1"));
        }
        assert_eq!(hub.state().requests.len(), 1);
        assert_eq!(hub.state().requests[0].pane_id, "p0");
        let id = hub.state().requests[0].request_id.clone();
        let (outcome, notices) = hub.answer(&id, PermissionKey::StopDeck, false, "tui");
        assert_eq!(
            outcome,
            AnswerOutcome::Settled(AgentPermissionAnswer {
                allowed: false,
                already_answered: false
            })
        );
        assert_eq!(notices.len(), MAX_WAITING_CALLERS_PER_PERMISSION);
        assert!(hub.state().requests.is_empty());
        assert_eq!(
            hub.decide_stop(&agent("p1"), asker("p1", "a1")),
            StopDecision::Refuse(STOP_KEPT.into())
        );
    }

    #[test]
    fn an_unverified_caller_never_raises_and_an_attached_client_changes_the_text() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (hub, _rx) = installed(dir.path());
        let unverified = CallerClass::Unverified {
            why: crate::control_plane::UnverifiedReason::PeerGone,
        };
        assert_eq!(
            hub.decide_stop(&unverified, None),
            StopDecision::Refuse(crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT.into())
        );
        assert!(hub.state().requests.is_empty());
        let _asker = hub.asker();
        assert_eq!(
            hub.decide_stop(&agent("p"), asker("p", "a")),
            StopDecision::Refuse(STOP_PENDING.into())
        );
    }

    #[test]
    fn a_stale_or_wrong_answer_changes_nothing_and_allow_serves() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (hub, mut rx) = installed(dir.path());
        hub.decide_stop(&agent("p"), asker("p", "a"));
        assert!(matches!(
            rx.try_recv(),
            Ok(BroadcastMsg::AgentPermissions(_))
        ));
        let (outcome, _) = hub.answer("not-the-id", PermissionKey::StopDeck, true, "tui");
        assert_eq!(outcome, AnswerOutcome::NotOpen(None));
        let id = hub.state().requests[0].request_id.clone();
        let (outcome, notices) = hub.answer(&id, PermissionKey::StopDeck, true, "desktop");
        assert!(matches!(outcome, AnswerOutcome::Settled(_)));
        assert_eq!(notices.len(), 1);
        let (replay, _) = hub.answer(&id, PermissionKey::StopDeck, false, "tui");
        assert_eq!(replay, AnswerOutcome::NotOpen(Some(true)));
        assert_eq!(hub.decide_stop(&agent("p"), None), StopDecision::Serve);
        // Survives a new hub on the same store.
        let (again, _) = installed(dir.path());
        assert_eq!(again.decide_stop(&agent("p"), None), StopDecision::Serve);
        assert_eq!(
            again.state().permissions,
            vec![AgentPermission {
                key: PermissionKey::StopDeck,
                allowed: true
            }]
        );
    }

    #[test]
    fn a_failed_write_grants_nothing_and_keeps_the_request() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (hub, _rx) = installed(dir.path());
        hub.decide_stop(&agent("p"), asker("p", "a"));
        let path = dir.path().join(STORE_DIR).join(STORE_FILE);
        std::fs::create_dir_all(&path).unwrap();
        let id = hub.state().requests[0].request_id.clone();
        let (outcome, notices) = hub.answer(&id, PermissionKey::StopDeck, true, "tui");
        assert!(matches!(outcome, AnswerOutcome::Failed(_)), "{outcome:?}");
        assert!(notices.is_empty());
        assert_eq!(hub.state().requests[0].request_id, id);
        assert!(hub.state().permissions.is_empty());
        assert_eq!(
            hub.decide_stop(&agent("p"), asker("p", "a")),
            StopDecision::Refuse(STOP_PENDING_UNATTACHED.into())
        );
    }

    #[test]
    fn labels_are_single_line_bounded_and_keep_markup_literal() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/agent-permission-labels.json"
        ))
        .unwrap();
        let raw = fixture["folder_prefix"].as_str().unwrap();
        let long = format!("{raw}{}", "x".repeat(4096));
        let shown = folder_label(&long);
        let clean = fixture["clean_folder_prefix"].as_str().unwrap();
        assert!(shown.starts_with(clean));
        assert_eq!(shown.chars().count(), FOLDER_BUDGET);
        assert_eq!(
            pane_label(fixture["pane_raw"].as_str().unwrap()),
            fixture["clean_pane"].as_str().unwrap()
        );
        assert_eq!(fixture["title"], TITLE);
        assert_eq!(fixture["body"], BODY);
        assert_eq!(fixture["keep"], KEEP_LABEL);
        assert_eq!(fixture["allow"], ALLOW_LABEL);
        assert_eq!(fixture["pane_budget"], PANE_NAME_BUDGET);
        assert_eq!(fixture["folder_budget"], FOLDER_BUDGET);
    }

    /// PR #2733: a label its budget cuts ends with `…` within the budget, one
    /// that fits is unchanged, and applying the rule again changes nothing
    /// (the client applies it to what the daemon already labelled). The
    /// desktop reads the same cases.
    #[test]
    fn a_label_cut_by_its_budget_ends_with_an_ellipsis() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/agent-permission-labels.json"
        ))
        .unwrap();
        let cases = fixture["budget_cases"].as_array().unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            let what = case["what"].as_str().unwrap();
            let raw = case["raw"].as_str().unwrap();
            let expected = case["shown"].as_str().unwrap();
            let (label, budget): (fn(&str) -> String, usize) = match case["kind"].as_str().unwrap()
            {
                "pane" => (pane_label, PANE_NAME_BUDGET),
                "folder" => (folder_label, FOLDER_BUDGET),
                other => panic!("unknown kind {other}"),
            };
            let shown = label(raw);
            assert_eq!(shown, expected, "{what}");
            assert!(shown.chars().count() <= budget, "{what}");
            assert_eq!(label(&shown), shown, "{what}: applied twice");
        }
    }
}

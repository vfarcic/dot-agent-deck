//! PRD #2662 M9e: removing a deck from its cluster, the deck's half
//! ([`crate::daemon_protocol::AttachRequest::RemoveDeck`]).
//!
//! The deck holds the right to delete its sandboxes and its user normally
//! does not, so the deck deletes them before the client uninstalls it. Once
//! a removal starts, the deck notes it on its volume and starts nothing
//! again: no new agent, no dispatch, and no sandbox or template for a start
//! that was already under way ([`begin_create`] refuses it). It then ends its
//! agents and deletes everything of its own left in its atespace, sleeping agents and
//! the templates with the snapshots they own included, and answers what is
//! left and why ([`DeckRemoval`]).
//!
//! **What another deck made stays.** Each deck has an atespace of its own,
//! but nothing in Substrate enforces that. A sandbox this deck did not make
//! ([`Own`], the test of the hourly look too) is kept and named, and while
//! one is there every template is kept, since it may need one
//! ([`DeckRemoval::kept`]). That does not hold the removal up: it is complete
//! once nothing of this deck's own is left.
//!
//! **A create that got no answer counts as left.** Each create is noted on
//! the deck's volume before it is sent ([`UNANSWERED_FILE`]) and the note is
//! taken away only when Substrate answers it. A call that ran out of time, a
//! connection that broke and a start that was cancelled leave the note, and
//! so does a restart. A time limit that passed and a list that came back
//! empty do not prove that the object will not appear, so the note stays
//! until the object is listed and deleted, or until the atespace itself is
//! gone ([`Listing::Absent`]), and the removal says it is incomplete
//! meanwhile: the client keeps the install. Pressing Remove again carries on
//! from wherever the last one stopped, and so does the deck after a restart
//! ([`marked`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cluster_deck_cli::{Target, hidden_words, outside_name, shell_quote, shown_value};
use crate::deck_list::{HIDDEN_CREDENTIAL, hide_credentials};

/// The file on the deck's volume that says it is being removed. Written once
/// and never taken away: there is no way back from a removal.
pub const MARKER_FILE: &str = "deck-removal";

/// The file on the deck's volume that lists the creates not yet answered
/// ([`Pending`]), written before each is sent.
pub const UNANSWERED_FILE: &str = "unanswered-creates.json";

/// The file on the deck's volume that says the deck has asked Substrate to
/// create something in its atespace at least once. Written before the first
/// create and never taken away.
pub const CREATED_FILE: &str = "created-in-atespace";

/// How long a removal waits for the creates already under way to be
/// answered before it reports them as left.
pub const CREATE_WAIT: Duration = Duration::from_secs(60);

/// What a start is refused with once the deck is being removed.
pub const BEING_REMOVED: &str = "This deck is being removed: it starts no agent and no dispatch. \
     Nothing was started.";

/// What a client shows of a deck that is being removed.
pub const BEING_REMOVED_STATE: &str = "Being removed";

/// What a create makes in the atespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CreateKind {
    /// A sandbox.
    Actor,
    /// An actor template, with the snapshot it owns.
    Template,
}

impl CreateKind {
    /// Its name in `kubectl ate`.
    fn resource(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::Template => "actor-template",
        }
    }

    /// How a person reads it, before its name.
    fn noun(self) -> &'static str {
        match self {
            Self::Actor => "the sandbox",
            Self::Template => "the template",
        }
    }
}

/// A create that was sent and has no answer yet.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Pending {
    pub kind: CreateKind,
    pub name: String,
}

impl Pending {
    pub fn actor(name: &str) -> Self {
        Self {
            kind: CreateKind::Actor,
            name: name.to_string(),
        }
    }

    pub fn template(name: &str) -> Self {
        Self {
            kind: CreateKind::Template,
            name: name.to_string(),
        }
    }
}

/// The gate between the starts that create sandboxes and templates and a
/// removal: one lock over both, so a create either began before the removal
/// (and is waited for) or is refused.
struct Gate {
    removing: bool,
    /// The deck's state directory, once the deck has one
    /// ([`init`]); without one nothing is noted on a volume.
    dir: Option<PathBuf>,
    /// Creates under way, one entry each: two starts from one image and size
    /// create the same template, and each is answered on its own.
    creating: Vec<Pending>,
    /// Creates that ended without Substrate's answer, this process's and
    /// those noted by an earlier one, one entry each.
    unanswered: Vec<Pending>,
    /// Why the note an earlier process left could not be read: no create is
    /// sent, which would write over it, and no removal is complete.
    unreadable: Option<String>,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    removing: false,
    dir: None,
    creating: Vec::new(),
    unanswered: Vec::new(),
    unreadable: None,
});

/// Woken each time a create ends.
static ANSWERED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Hold the gate, as a slow disk under a note does, until the answer is
/// dropped.
#[cfg(all(test, unix))]
pub(super) fn hold_the_gate() -> std::sync::mpsc::Sender<()> {
    let (held, is_held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _gate = gate();
        let _ = held.send(());
        let _ = released.recv();
    });
    is_held.recv().unwrap();
    release
}

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Take one entry equal to `pending` out of `list`; whether there was one.
fn take_one(list: &mut Vec<Pending>, pending: &Pending) -> bool {
    let at = list.iter().position(|p| p == pending);
    at.map(|at| list.remove(at)).is_some()
}

impl Gate {
    /// Every create without an answer, one entry each, in order.
    fn open_creates(&self) -> Vec<Pending> {
        let mut all: Vec<Pending> = self
            .creating
            .iter()
            .chain(&self.unanswered)
            .cloned()
            .collect();
        all.sort();
        all
    }

    /// Note on the volume every create under way or unanswered.
    fn save(&self) -> std::io::Result<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(&self.open_creates()).map_err(std::io::Error::other)?;
        crate::agent_hook_config::write_atomic_owner_only(dir, &dir.join(UNANSWERED_FILE), &bytes)
    }
}

/// The deck's state is in `dir`: note creates there from now on, and take
/// back the ones an earlier process left unanswered, which a create under
/// way when it stopped is too. A note that cannot be read is an error, and
/// the deck then sends no create and completes no removal until it can be:
/// it would otherwise forget a create that may still appear.
pub fn init(dir: &Path) -> Result<(), String> {
    let path = dir.join(UNANSWERED_FILE);
    let earlier: Result<Vec<Pending>, String> = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "{} could not be read ({})",
                path.display(),
                crate::substrate::cluster_state::parse_error(&e)
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    };
    let mut gate = gate();
    gate.dir = Some(dir.to_path_buf());
    match earlier {
        Ok(earlier) => {
            gate.unanswered.extend(earlier);
            Ok(())
        }
        Err(why) => {
            gate.unreadable = Some(why.clone());
            Err(why)
        }
    }
}

/// Whether this deck is being removed.
pub fn is_removing() -> bool {
    gate().removing
}

/// [`is_removing`] for one that asks again and again and must not stand
/// still: `false` while another holds the lock, which is held over a write to
/// the deck's volume.
#[cfg(unix)]
pub(super) fn is_seen_removing() -> bool {
    match GATE.try_lock() {
        Ok(gate) => gate.removing,
        Err(std::sync::TryLockError::Poisoned(gate)) => gate.into_inner().removing,
        Err(std::sync::TryLockError::WouldBlock) => false,
    }
}

/// Whether the deck has never asked Substrate to create anything in its
/// atespace, as its volume says: nothing in the atespace can be its work.
/// A deck with no state directory is never sure of it.
pub fn never_created() -> bool {
    let gate = gate();
    match &gate.dir {
        Some(dir) => {
            gate.creating.is_empty()
                && gate.unanswered.is_empty()
                && gate.unreadable.is_none()
                && !dir.join(CREATED_FILE).exists()
        }
        None => false,
    }
}

/// A create under way. [`Self::answered`] once Substrate answered it,
/// whatever the answer; dropped without that, the create stays unanswered.
#[derive(Debug)]
pub struct CreateGuard {
    pending: Pending,
    answered: bool,
}

impl CreateGuard {
    /// Substrate answered the create: it made the object, or refused it.
    pub fn answered(mut self) {
        self.answered = true;
    }
}

impl Drop for CreateGuard {
    fn drop(&mut self) {
        let mut gate = gate();
        take_one(&mut gate.creating, &self.pending);
        if !self.answered {
            gate.unanswered.push(self.pending.clone());
        }
        if let Err(e) = gate.save() {
            tracing::warn!(name = %self.pending.name, "the deck could not note on its volume how a create ended: {e}");
        }
        drop(gate);
        ANSWERED.notify_waiters();
    }
}

/// Note that `pending` is about to be asked for, or refuse it when the deck
/// is being removed. The note is on the deck's volume before this returns,
/// and a note that cannot be written refuses the create. Hold the guard
/// until the create is answered.
pub fn begin_create(pending: Pending) -> Result<CreateGuard, String> {
    let mut gate = gate();
    if gate.removing {
        return Err(BEING_REMOVED.to_string());
    }
    if let Some(why) = &gate.unreadable {
        return Err(format!(
            "the deck's note of the creates Substrate has not answered: {why}. Nothing was started."
        ));
    }
    if let Some(dir) = &gate.dir
        && !dir.join(CREATED_FILE).exists()
    {
        crate::agent_hook_config::write_atomic_owner_only(dir, &dir.join(CREATED_FILE), b"1\n")
            .map_err(|e| {
                format!("the deck could not note on its volume that it creates in its atespace ({e}). Nothing was started.")
            })?;
    }
    gate.creating.push(pending.clone());
    if let Err(e) = gate.save() {
        take_one(&mut gate.creating, &pending);
        return Err(format!(
            "the deck could not note on its volume the create of {} ({e}). Nothing was started.",
            outside_name(&pending.name)
        ));
    }
    Ok(CreateGuard {
        pending,
        answered: false,
    })
}

/// `settled` are answered after all: listed and deleted, by a removal or by
/// the hourly look ([`super::tidy`]), or in an atespace that is gone. Each
/// settles one create: of two with one name, the second can still make the
/// object again.
pub(crate) fn settle_answered(settled: &[Pending]) {
    let mut gate = gate();
    let mut changed = false;
    for pending in settled {
        changed |= take_one(&mut gate.unanswered, pending);
    }
    if !changed {
        return;
    }
    if let Err(e) = gate.save() {
        tracing::warn!("the deck could not note on its volume the creates now settled: {e}");
    }
}

/// Whether the deck whose state is in `dir` was being removed when it last
/// ran.
pub fn marked(dir: &Path) -> bool {
    dir.join(MARKER_FILE).exists()
}

/// Begin the removal of the deck whose state is in `dir`: write the note on
/// its volume, then refuse every new start. A note that cannot be written
/// stops the removal before anything is deleted.
pub fn begin(dir: &Path) -> Result<(), String> {
    if !marked(dir) {
        crate::agent_hook_config::write_atomic_owner_only(
            dir,
            &dir.join(MARKER_FILE),
            b"{\"removing\":true}\n",
        )
        .map_err(|e| {
            format!(
                "Nothing was removed: the deck could not note on its volume that it is being removed ({e})."
            )
        })?;
    }
    gate().removing = true;
    Ok(())
}

/// The deck, restarted, found its note: it goes on refusing starts.
pub fn resume() {
    gate().removing = true;
}

/// Wait up to `limit` for the creates under way to be answered; then every
/// create without an answer: still under way, or ended without one.
async fn wait_for_creates(limit: Duration) -> Vec<Pending> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        // Registered before the set is read, so an answer in between wakes it.
        let answered = ANSWERED.notified();
        let creating = !gate().creating.is_empty();
        if !creating || tokio::time::Instant::now() >= deadline {
            return unanswered();
        }
        let _ = tokio::time::timeout_at(deadline, answered).await;
    }
}

/// One removal sweep runs at a time in this daemon, whoever asked for it: a
/// client, another one, or the restart of a deck that was being removed.
static SWEEPING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The one removal sweep under way. [`sweep`] takes it, and the creates it
/// counts are read while it is held: two sweeps that read them together
/// would both count one deleted object, and settle two creates with it.
pub struct SweepTurn(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

/// Wait until no other removal sweep runs, then take the turn.
pub async fn sweep_turn() -> SweepTurn {
    SweepTurn(SWEEPING.lock().await)
}

impl SweepTurn {
    /// [`wait_for_creates`], once no other sweep can settle what it finds.
    pub async fn wait_for_creates(&self, limit: Duration) -> Vec<Pending> {
        wait_for_creates(limit).await
    }

    /// [`unanswered`], once no other sweep can settle what it finds.
    pub fn unanswered(&self) -> Vec<Pending> {
        unanswered()
    }
}

/// Every create without an answer now, one entry each.
fn unanswered() -> Vec<Pending> {
    gate().open_creates()
}

/// One thing a removal could not delete, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    /// What it is, such as `the sandbox dot-agent-deck-k7m2q4xa-2-…`.
    pub what: String,
    /// Why it is left, in the deck's or Substrate's words.
    pub why: String,
    /// The command a Substrate owner can run to delete it, when there is one.
    /// It names no cluster, which the deck cannot know as the client does:
    /// [`DeckRemoval::render`] adds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// What a removal did: [`Self::complete`] once nothing of the deck's own is
/// left in the atespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckRemoval {
    /// The atespace the deck's sandboxes were in.
    pub atespace: String,
    /// How many sandboxes and templates this request deleted.
    pub deleted: u32,
    /// What is left, each with its reason. Empty when nothing the deck made
    /// is left and no create of it is unanswered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Left>,
    /// What the deck did not make, or another deck's sandbox may need, and so
    /// did not delete. It does not make the removal incomplete.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<Left>,
}

impl DeckRemoval {
    /// Whether nothing of the deck's own is left: the client may uninstall it.
    pub fn complete(&self) -> bool {
        self.left.is_empty()
    }

    /// One line for a person: done, or how much is left.
    pub fn headline(&self) -> String {
        match self.left.len() {
            0 if !self.kept.is_empty() => format!(
                "The deck deleted its agents ({} in all) and left the sandboxes it did not make, with the agent templates.",
                self.deleted
            ),
            0 => format!(
                "The deck deleted its agents and templates ({} in all); nothing it made is left in its atespace.",
                self.deleted
            ),
            1 => "Removal is incomplete: 1 thing is left. Remove again to carry on.".to_string(),
            n => format!("Removal is incomplete: {n} things are left. Remove again to carry on."),
        }
    }

    /// The headline, then each thing left with its reason and command, and
    /// what to do with a part a command hides. What the deck list hides is
    /// hidden here too: the deck that answered may be an older one, which
    /// sent the names as Substrate has them. Each command
    /// in it is pointed at the cluster of `target`, the deck that was
    /// removed ([`Target::pointed`]).
    pub fn render(&self, target: &Target) -> String {
        let mut text = format!("{}{}", self.headline(), listed(&self.left, target));
        if let Some(kept) = self.render_kept(target) {
            text.push_str(&format!("\n{kept}"));
        }
        text
    }

    /// What the deck did not delete because it is not its own, why, and what
    /// a person does next; `None` when there is nothing.
    pub fn render_kept(&self, target: &Target) -> Option<String> {
        (!self.kept.is_empty()).then(|| {
            format!(
                "Still in {}, because this deck did not make it:{}\n{KEPT_NEXT}",
                outside_name(&self.atespace),
                listed(&self.kept, target)
            )
        })
    }
}

/// What a person does about what a removal kept. The rest is with the steps
/// it names ([`crate::cluster_deck_cli::owner::remove_commands`]).
const KEPT_NEXT: &str = "If another deck uses a sandbox above, leave them all. The Substrate owner's commands say which steps to leave out then, and what to delete if nothing uses them.";

/// Each of `left` on a line with its reason and command, and what to do with
/// a part a command hides.
fn listed(left: &[Left], target: &Target) -> String {
    let mut text = String::new();
    let mut hidden = false;
    for left in left {
        text.push_str(&format!(
            "\n- {}: {}",
            hide_credentials(&left.what),
            target.pointed(&left.why)
        ));
        if let Some(command) = &left.command {
            let command = target.pointed(command);
            hidden |= command.contains(HIDDEN_CREDENTIAL);
            text.push_str(&format!("\n  {command}"));
        }
    }
    if hidden {
        text.push_str(&format!("\n{}", hidden_words()));
    }
    text
}

/// How a deck tells its own sandboxes from another's in its atespace, for a
/// removal and for the hourly look ([`super::tidy`]).
#[derive(Debug, Clone, Default)]
pub struct Own {
    /// What the name of each sandbox it makes starts with
    /// ([`super::actors::owner_prefix`]).
    pub prefix: String,
    /// The sandboxes its actor map holds, whatever their names.
    pub known: BTreeSet<String>,
}

impl Own {
    /// Whether the deck made the sandbox `name`.
    pub fn made(&self, name: &str) -> bool {
        self.known.contains(name) || name.starts_with(&self.prefix)
    }
}

/// Why a list of the atespace came back without names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The atespace does not exist, so nothing is in it and nothing can be
    /// created in it.
    Absent,
    /// The list failed, for this reason.
    Failed(String),
}

/// Why a deletion did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteError {
    /// Substrate is busy with the object, such as with a deletion already
    /// under way, or did not answer: asked again until a time limit.
    Busy(String),
    /// Substrate refused it, for this reason.
    Refused(String),
}

/// What a removal needs of the atespace: Substrate's control API, or a
/// test's stand-in.
#[allow(async_fn_in_trait)]
pub trait Atespace {
    /// The names of every actor in it, sleeping ones included.
    async fn actors(&mut self) -> Result<Vec<String>, Listing>;
    /// Delete the actor `name`; one already gone is not an error.
    async fn delete_actor(&mut self, name: &str) -> Result<(), DeleteError>;
    /// The names of the actors that are a listed template's warm-up, which
    /// Substrate made; none where nothing makes them.
    async fn warm_ups(&mut self) -> Result<BTreeSet<String>, Listing> {
        Ok(BTreeSet::new())
    }
    /// The names of every actor template in it.
    async fn templates(&mut self) -> Result<Vec<String>, Listing>;
    /// Delete the template `name` and the snapshot it owns; one already gone
    /// is not an error.
    async fn delete_template(&mut self, name: &str) -> Result<(), DeleteError>;
}

/// How long a removal goes on listing and deleting while Substrate is busy
/// with what it deletes, and how often it lists.
#[derive(Debug, Clone, Copy)]
pub struct Settle {
    pub limit: Duration,
    pub poll: Duration,
}

/// A removal's [`Settle`]: a deletion takes Substrate well under a second,
/// and one the deck's close of an agent started may still be running.
pub const SETTLE: Settle = Settle {
    limit: Duration::from_secs(60),
    poll: Duration::from_secs(1),
};

/// A name as one word of a shown command, hidden when the deck list would
/// hide it. What the deck itself deletes and looks up is the name as it is.
fn word(name: &str) -> String {
    shell_quote(&shown_value(name))
}

/// The command a Substrate owner runs to delete `kind` (`actor`,
/// `actor-template`) `name` in `atespace`, as it is shown.
pub fn owner_delete(kind: &str, name: &str, atespace: &str) -> String {
    format!(
        "kubectl ate delete {kind} {} -a {}",
        word(name),
        word(atespace)
    )
}

/// The command that lists every `resource` in `atespace`, as it is shown.
pub(crate) fn owner_list(resource: &str, atespace: &str) -> String {
    format!("kubectl ate get {resource} -a {}", word(atespace))
}

/// The object `name` of `kind`, left for the reason `why`, with the command
/// that deletes it.
fn object_left(kind: CreateKind, name: &str, atespace: &str, why: &str) -> Left {
    Left {
        what: format!("{} {}", kind.noun(), outside_name(name)),
        why: hide_credentials(why),
        command: Some(owner_delete(kind.resource(), name, atespace)),
    }
}

/// What a removal answers when the deck could not reach Substrate's control
/// API, for the reason `why`: all of `atespace` is left.
#[cfg(unix)]
pub(crate) fn unreachable(atespace: String, why: &str) -> DeckRemoval {
    DeckRemoval {
        left: vec![Left {
            what: format!("the sandboxes in {}", outside_name(&atespace)),
            why: format!(
                "the deck could not reach Substrate's control API: {}",
                hide_credentials(why)
            ),
            command: Some(owner_list("actors", &atespace)),
        }],
        kept: Vec::new(),
        atespace,
        deleted: 0,
    }
}

/// What is left of a create that has no answer and whose object is not
/// listed.
fn unanswered_left(pending: &Pending, atespace: &str) -> Left {
    Left {
        what: format!("{} {}", pending.kind.noun(), outside_name(&pending.name)),
        why: format!(
            "Substrate never answered whether it created it, so it may still appear. Remove again deletes it once it is listed. Or a Substrate owner deletes the atespace with `kubectl ate delete atespace {}`, which Substrate refuses while anything is in it, and Remove again then finishes",
            word(atespace)
        ),
        command: Some(format!(
            "kubectl ate get {} {} -a {}",
            pending.kind.resource(),
            word(&pending.name),
            word(atespace)
        )),
    }
}

/// Delete everything in `atespace` but what another deck made ([`Own`]): the
/// actors, then the templates, which Substrate keeps while an actor uses
/// them, and which all stay while another deck's actor is there. An object counts as deleted
/// only once a listing no longer shows it. `unanswered` are the creates with
/// no answer, one entry each: each is left until its object is listed and
/// deleted, once for each entry, or the atespace is gone. A deck that never created anything there
/// ([`never_created`]) is done when the atespace cannot be listed.
pub async fn sweep(
    _turn: &SweepTurn,
    space: &mut impl Atespace,
    atespace: &str,
    own: &Own,
    unanswered: &[Pending],
) -> DeckRemoval {
    sweep_within(space, atespace, own, unanswered, SETTLE).await
}

/// [`sweep`] within `settle`.
async fn sweep_within(
    space: &mut impl Atespace,
    atespace: &str,
    own: &Own,
    unanswered: &[Pending],
    settle: Settle,
) -> DeckRemoval {
    let unreadable = gate().unreadable.clone();
    let mut removal = DeckRemoval {
        atespace: atespace.to_string(),
        deleted: 0,
        left: Vec::new(),
        kept: Vec::new(),
    };
    let mut gone = false;
    let mut settled = Vec::new();
    for kind in [CreateKind::Actor, CreateKind::Template] {
        // By name, with how many creates of it have no answer.
        let mut waiting: std::collections::BTreeMap<&Pending, usize> = Default::default();
        for pending in unanswered.iter().filter(|p| p.kind == kind) {
            *waiting.entry(pending).or_default() += 1;
        }
        // Another deck's sandbox keeps every template, also one a create of
        // this deck's may still make.
        if kind == CreateKind::Template && !removal.kept.is_empty() {
            if !matches!(space.templates().await, Ok(listed) if listed.is_empty()) {
                removal.kept.push(templates_kept(atespace));
            }
            continue;
        }
        // A sandbox that could not be deleted keeps its template.
        if !removal.left.is_empty() {
            removal
                .left
                .extend(waiting.keys().map(|p| unanswered_left(p, atespace)));
            continue;
        }
        match empty(space, kind, atespace, own, settle).await {
            Emptied::Absent => {
                gone = true;
                settle_all(unanswered);
                removal.left.clear();
                removal.kept.clear();
                break;
            }
            Emptied::Unlisted(_)
                if kind == CreateKind::Actor && unanswered.is_empty() && never_created() =>
            {
                break;
            }
            Emptied::Unlisted(why) => {
                let (what, list) = match kind {
                    CreateKind::Actor => ("sandboxes", "actors"),
                    CreateKind::Template => ("templates", "actor-templates"),
                };
                removal.left.push(Left {
                    what: format!("the {what} in {}", outside_name(atespace)),
                    why: format!("they could not be listed: {}", hide_credentials(&why)),
                    command: Some(owner_list(list, atespace)),
                });
                removal
                    .left
                    .extend(waiting.keys().map(|p| unanswered_left(p, atespace)));
            }
            Emptied::Done {
                deleted,
                left,
                seen,
                others,
            } => {
                removal.kept.extend(others_kept(&others, atespace));
                removal.deleted += u32::try_from(deleted.len()).unwrap_or(u32::MAX);
                settled.extend(deleted.iter().map(|name| Pending {
                    kind,
                    name: name.clone(),
                }));
                removal.left.extend(left);
                for (pending, creates) in waiting {
                    // One object deleted settles one create.
                    if !seen.contains(&pending.name) || creates > 1 {
                        removal.left.push(unanswered_left(pending, atespace));
                    }
                }
            }
        }
    }
    if !gone {
        settle_answered(&settled);
        if let Some(why) = unreadable {
            removal.left.push(Left {
                what: "the deck's note of the creates Substrate has not answered".to_string(),
                why: format!(
                    "{}, so a sandbox it noted may still appear",
                    hide_credentials(&why)
                ),
                command: Some(owner_list("actors", atespace)),
            });
        }
    }
    removal
}

/// What emptying the atespace of one kind of object came to.
enum Emptied {
    /// The atespace does not exist.
    Absent,
    /// It could not be listed, for this reason.
    Unlisted(String),
    /// `deleted` were listed, deleted, and then no longer listed; `left`
    /// could not be deleted; `seen` is every name a listing showed; `others`
    /// are another deck's, which were not asked to go.
    Done {
        deleted: BTreeSet<String>,
        left: Vec<Left>,
        seen: BTreeSet<String>,
        others: BTreeSet<String>,
    },
}

/// How many of another deck's sandboxes a removal and the hourly look name.
pub(super) const SHOWN: usize = 5;

/// The sandboxes `others`, which another deck made, as a removal names them.
fn others_kept(others: &BTreeSet<String>, atespace: &str) -> Vec<Left> {
    let why = "another deck may use it";
    let mut kept: Vec<Left> = others
        .iter()
        .take(SHOWN)
        .map(|name| object_left(CreateKind::Actor, name, atespace, why))
        .collect();
    if others.len() > SHOWN {
        kept.push(Left {
            what: format!("{} more sandboxes", others.len() - SHOWN),
            why: "another deck may use them; list them all with".to_string(),
            command: Some(owner_list("actors", atespace)),
        });
    }
    kept
}

/// The templates of `atespace`, which stay with another deck's sandboxes.
fn templates_kept(atespace: &str) -> Left {
    Left {
        what: "the agent templates".to_string(),
        why: format!(
            "a sandbox above may need one. `kubectl ate delete actor-template <name> -a {}` deletes one; list them with",
            word(atespace)
        ),
        command: Some(owner_list("actor-templates", atespace)),
    }
}

/// List and delete every `kind` in `atespace`, but another deck's sandboxes
/// ([`Own`]) and, beside one, the templates' warm-ups, until a listing shows none,
/// or shows only what Substrate refused to delete, or `settle`'s limit is
/// reached while Substrate is still busy with some.
async fn empty(
    space: &mut impl Atespace,
    kind: CreateKind,
    atespace: &str,
    own: &Own,
    settle: Settle,
) -> Emptied {
    let deadline = tokio::time::Instant::now() + settle.limit;
    let mut seen = BTreeSet::new();
    let mut asked: BTreeSet<String> = BTreeSet::new();
    let mut refused: Vec<(String, String)> = Vec::new();
    let mut busy: std::collections::BTreeMap<String, String> = Default::default();
    loop {
        let listed = match kind {
            CreateKind::Actor => actors_and_others(space, own).await,
            CreateKind::Template => space
                .templates()
                .await
                .map(|names| (names.into_iter().collect(), BTreeSet::new())),
        };
        let (listed, others): (BTreeSet<String>, BTreeSet<String>) = match listed {
            Ok(listed) => listed,
            Err(Listing::Absent) => return Emptied::Absent,
            Err(Listing::Failed(why)) if seen.is_empty() => return Emptied::Unlisted(why),
            Err(Listing::Failed(why)) => {
                // Listed before: what is not known to be gone is left.
                let mut left = left_of(kind, atespace, &refused);
                for name in asked
                    .iter()
                    .filter(|n| !refused.iter().any(|(r, _)| r == *n))
                {
                    left.push(object_left(
                        kind,
                        name,
                        atespace,
                        &format!("it was being deleted, and the list that would show it gone failed: {why}"),
                    ));
                }
                return Emptied::Done {
                    deleted: BTreeSet::new(),
                    left,
                    seen,
                    others: BTreeSet::new(),
                };
            }
        };
        seen.extend(listed.iter().cloned());
        let remaining: Vec<&String> = listed
            .iter()
            .filter(|n| !refused.iter().any(|(r, _)| r == *n))
            .collect();
        if remaining.is_empty() {
            let deleted = asked
                .iter()
                .filter(|n| !listed.contains(*n))
                .cloned()
                .collect();
            return Emptied::Done {
                deleted,
                left: left_of(kind, atespace, &refused),
                seen,
                others,
            };
        }
        if tokio::time::Instant::now() >= deadline {
            let mut left = left_of(kind, atespace, &refused);
            for name in remaining {
                let why = match busy.get(name) {
                    Some(why) => format!(
                        "Substrate was still busy with it after {} seconds: {why}",
                        settle.limit.as_secs()
                    ),
                    None => format!(
                        "it was still listed {} seconds after it was deleted",
                        settle.limit.as_secs()
                    ),
                };
                left.push(object_left(kind, name, atespace, &why));
            }
            let deleted = asked
                .iter()
                .filter(|n| !listed.contains(*n))
                .cloned()
                .collect();
            return Emptied::Done {
                deleted,
                left,
                seen,
                others,
            };
        }
        let mut waiting = false;
        for name in remaining {
            let deleted = match kind {
                CreateKind::Actor => space.delete_actor(name).await,
                CreateKind::Template => space.delete_template(name).await,
            };
            asked.insert(name.clone());
            match deleted {
                Ok(()) => {
                    busy.remove(name);
                    waiting = true;
                }
                Err(DeleteError::Busy(why)) => {
                    busy.insert(name.clone(), why);
                    waiting = true;
                }
                Err(DeleteError::Refused(why)) => refused.push((name.clone(), why)),
            }
        }
        if !waiting {
            continue;
        }
        // Each deletion is checked by the next listing.
        tokio::time::sleep(
            settle
                .poll
                .min(deadline.saturating_duration_since(tokio::time::Instant::now())),
        )
        .await;
    }
}

/// The actors a removal deletes, and the ones another deck made. A template's
/// warm-up goes with its template, so beside another deck's actor, which
/// keeps the templates, it is neither.
async fn actors_and_others(
    space: &mut impl Atespace,
    own: &Own,
) -> Result<(BTreeSet<String>, BTreeSet<String>), Listing> {
    let listed = space.actors().await?.into_iter();
    let (mut going, rest): (BTreeSet<String>, BTreeSet<String>) =
        listed.partition(|name| own.made(name));
    if rest.is_empty() {
        return Ok((going, rest));
    }
    let warm_ups = space.warm_ups().await?;
    let (warm, others): (BTreeSet<String>, BTreeSet<String>) =
        rest.into_iter().partition(|name| warm_ups.contains(name));
    if others.is_empty() {
        going.extend(warm);
    }
    Ok((going, others))
}

/// What is left of `refused`, each with its reason and the owner's command.
fn left_of(kind: CreateKind, atespace: &str, refused: &[(String, String)]) -> Vec<Left> {
    refused
        .iter()
        .map(|(name, why)| object_left(kind, name, atespace, why))
        .collect()
}

/// The atespace is gone: nothing is in it, so every unanswered create is
/// settled.
fn settle_all(unanswered: &[Pending]) {
    settle_answered(unanswered);
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;
    use std::collections::BTreeMap;

    /// A stand-in atespace: actors and templates by name, each with the
    /// reason its deletion fails, if it does.
    #[derive(Default)]
    struct Space {
        actors: BTreeMap<String, Option<String>>,
        templates: BTreeMap<String, Option<String>>,
        list_fails: Option<Listing>,
        /// Actors that appear at the next listing after the first.
        late: Vec<String>,
        /// Templates that appear at the second listing too.
        late_templates: Vec<String>,
        listed: u32,
        /// Actors whose next deletion Substrate answers as busy, since
        /// another one is under way; that one ends with the next listing.
        busy_once: BTreeSet<String>,
    }

    impl Atespace for Space {
        async fn actors(&mut self) -> Result<Vec<String>, Listing> {
            if let Some(why) = &self.list_fails {
                return Err(why.clone());
            }
            self.listed += 1;
            if self.listed > 1 {
                for late in self.late.drain(..) {
                    self.actors.insert(late, None);
                }
            }
            Ok(self.actors.keys().cloned().collect())
        }
        async fn delete_actor(&mut self, name: &str) -> Result<(), DeleteError> {
            if self.busy_once.remove(name) {
                return Err(DeleteError::Busy(
                    "Aborted: another operation is in progress for this actor".into(),
                ));
            }
            match self.actors.get(name).cloned().flatten() {
                Some(why) => Err(DeleteError::Refused(why)),
                None => {
                    self.actors.remove(name);
                    Ok(())
                }
            }
        }
        async fn warm_ups(&mut self) -> Result<BTreeSet<String>, Listing> {
            let templates = self.templates.keys();
            Ok(templates.map(|name| format!("warm-up-of-{name}")).collect())
        }
        async fn templates(&mut self) -> Result<Vec<String>, Listing> {
            if let Some(why) = &self.list_fails {
                return Err(why.clone());
            }
            if self.listed > 1 {
                for late in self.late_templates.drain(..) {
                    self.templates.insert(late, None);
                }
            }
            Ok(self.templates.keys().cloned().collect())
        }
        async fn delete_template(&mut self, name: &str) -> Result<(), DeleteError> {
            match self.templates.get(name).cloned().flatten() {
                Some(why) => Err(DeleteError::Refused(why)),
                None => {
                    self.templates.remove(name);
                    Ok(())
                }
            }
        }
    }

    /// The gate as a new process finds it. Each test runs in a process of
    /// its own under nextest; this keeps one that does not from leaking its
    /// state into the next.
    fn fresh_gate() {
        *gate() = Gate {
            removing: false,
            dir: None,
            creating: Vec::new(),
            unanswered: Vec::new(),
            unreadable: None,
        };
    }

    /// [`sweep`], listing again at once.
    async fn quick(space: &mut Space, atespace: &str, unanswered: &[Pending]) -> DeckRemoval {
        let settle = Settle {
            limit: Duration::from_millis(200),
            poll: Duration::from_millis(1),
        };
        sweep_within(space, atespace, &Own::default(), unanswered, settle).await
    }

    /// Scenario: A deck is removed whose atespace also holds two sandboxes of another deck, a template and its warm-up. The deck's own agents go, listed under its prefix or only in its actor map; the other deck's sandboxes, the template and the warm-up stay. The removal is complete, also with a template create that was never answered, and says what it kept, why, the command for each and what to do next. Once the other sandboxes are gone, removing again deletes the rest.
    #[spec("substrate/removal/001")]
    #[tokio::test]
    async fn removal_001_another_decks_sandboxes_and_every_template_stay() {
        let mut s = space(
            &[
                ("dabc-p1-x", None),
                ("old-name", None),
                ("dxyz-p1-x", None),
                ("dxyz-p2-x", None),
                ("warm-up-of-t-1", None),
            ],
            &["t-1"],
        );
        let own = Own {
            prefix: "dabc-".into(),
            known: ["old-name".to_string()].into(),
        };
        let settle = Settle {
            limit: Duration::from_millis(200),
            poll: Duration::from_millis(1),
        };
        let pending = [Pending::template("t-2")];
        let removal = sweep_within(&mut s, "ns-a", &own, &pending, settle).await;
        let stay: Vec<&String> = s.actors.keys().collect();
        assert_eq!(stay, ["dxyz-p1-x", "dxyz-p2-x", "warm-up-of-t-1"]);
        assert!(s.templates.contains_key("t-1"));
        assert!(removal.complete(), "{removal:?}");
        assert_eq!(removal.deleted, 2);
        let said = removal.render(&target("prod"));
        assert!(!said.contains("nothing it made is left"), "{said}");
        for part in [
            "the sandbox dxyz-p1-x: another deck may use it",
            "delete actor dxyz-p2-x -a ns-a",
            "the agent templates: a sandbox above may need one",
            "leave them all",
        ] {
            assert!(said.contains(part), "{part:?} in {said}");
        }
        assert!(!said.contains("warm-up-of-t-1"), "{said}");

        s.actors.retain(|name, _| !name.starts_with("dxyz-"));
        let again = sweep_within(&mut s, "ns-a", &own, &[], settle).await;
        assert!(again.complete() && again.kept.is_empty(), "{again:?}");
        assert!(s.actors.is_empty() && s.templates.is_empty());
    }

    /// Scenario: While another deck's sandbox is in the atespace, Substrate refuses to delete one of the removed deck's own. The removal is incomplete and names both, each with its reason.
    #[spec("substrate/removal/002")]
    #[tokio::test]
    async fn removal_002_an_own_sandbox_that_stays_still_holds_the_removal_up() {
        let mut s = space(&[("dabc-p1-x", Some("no")), ("dxyz-p1-x", None)], &["t-1"]);
        let own = Own {
            prefix: "dabc-".into(),
            known: BTreeSet::new(),
        };
        let settle = Settle {
            limit: Duration::from_millis(200),
            poll: Duration::from_millis(1),
        };
        let removal = sweep_within(&mut s, "ns-a", &own, &[], settle).await;
        assert!(!removal.complete());
        assert_eq!(removal.left.len(), 1, "{removal:?}");
        assert!(removal.left[0].what.contains("dabc-p1-x"));
        assert!(removal.kept[0].what.contains("dxyz-p1-x"));
        assert_eq!(s.actors.len(), 2);
        assert!(s.templates.contains_key("t-1"));
    }

    fn space(actors: &[(&str, Option<&str>)], templates: &[&str]) -> Space {
        Space {
            actors: actors
                .iter()
                .map(|(n, why)| (n.to_string(), why.map(str::to_string)))
                .collect(),
            templates: templates.iter().map(|n| (n.to_string(), None)).collect(),
            ..Space::default()
        }
    }

    /// A working and a sleeping agent, and their template, are all deleted,
    /// and the removal is complete.
    #[tokio::test]
    async fn an_atespace_is_emptied() {
        let mut s = space(&[("a-1", None), ("a-2-sleeping", None)], &["t-1"]);
        let removal = quick(&mut s, "dot-agent-deck-k7m2q4xa", &[]).await;
        assert!(removal.complete(), "{removal:?}");
        assert_eq!(removal.deleted, 3);
        assert!(s.actors.is_empty() && s.templates.is_empty());
        assert!(removal.headline().contains("nothing it made is left"));
    }

    /// A deletion Substrate refuses is left with its reason and the owner's
    /// command, and the templates stay; Remove again finishes it.
    #[tokio::test]
    async fn a_refused_deletion_is_left_and_remove_again_finishes() {
        let mut s = space(
            &[("a-1", Some("permission denied")), ("a-2", None)],
            &["t-1"],
        );
        let first = quick(&mut s, "ns-a", &[]).await;
        assert!(!first.complete());
        assert_eq!(first.left.len(), 1, "{first:?}");
        assert_eq!(first.left[0].why, "permission denied");
        assert_eq!(
            first.left[0].command.as_deref(),
            Some("kubectl ate delete actor a-1 -a ns-a")
        );
        assert!(s.templates.contains_key("t-1"), "the template stays");
        s.actors.insert("a-1".into(), None);
        let again = quick(&mut s, "ns-a", &[]).await;
        assert!(again.complete(), "{again:?}");
        assert!(s.actors.is_empty() && s.templates.is_empty());
    }

    /// A name shaped like a token is in no answer, whichever way its object
    /// is left: refused, still busy, never answered, in an atespace that
    /// cannot be listed or a deck that cannot reach Substrate. Its commands
    /// say what to put in.
    #[tokio::test]
    async fn a_name_shaped_like_a_token_is_never_shown() {
        const NAME: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let target = target("kind-dot");
        let mut answers = Vec::new();
        let mut s = space(&[(NAME, Some("glpat-aaaaaaaaaaaaaaaaaaaa is in use"))], &[]);
        let pending = [Pending::actor(NAME), Pending::template(NAME)];
        answers.push(quick(&mut s, "ns-a", &pending).await);
        answers.push(quick(&mut space(&[], &[]), NAME, &pending).await);
        let mut s = space(&[], &[]);
        s.list_fails = Some(Listing::Failed(format!("no {NAME}")));
        answers.push(quick(&mut s, NAME, &pending).await);
        struct Busy;
        impl Atespace for Busy {
            async fn actors(&mut self) -> Result<Vec<String>, Listing> {
                Ok(vec![NAME.into()])
            }
            async fn delete_actor(&mut self, name: &str) -> Result<(), DeleteError> {
                Err(DeleteError::Busy(format!("{name} is busy")))
            }
            async fn templates(&mut self) -> Result<Vec<String>, Listing> {
                Ok(Vec::new())
            }
            async fn delete_template(&mut self, _: &str) -> Result<(), DeleteError> {
                Ok(())
            }
        }
        let settle = Settle {
            limit: Duration::from_millis(20),
            poll: Duration::from_millis(5),
        };
        answers.push(sweep_within(&mut Busy, "ns-a", &Own::default(), &[], settle).await);
        #[cfg(unix)]
        answers.push(unreachable(NAME.into(), &format!("{NAME}: refused")));
        for answer in answers {
            assert!(!answer.complete(), "{answer:?}");
            let left = serde_json::to_string(&answer.left).unwrap();
            for text in [answer.render(&target), left] {
                assert!(!text.contains("glpat") && !text.contains("aaaa"), "{text}");
                assert!(text.contains(HIDDEN_CREDENTIAL), "{text}");
            }
            assert!(
                answer.render(&target).ends_with(&hidden_words()),
                "{answer:?}"
            );
        }
        let plain = quick(&mut space(&[("a-1", Some("no"))], &[]), "ns-a", &[]).await;
        assert!(
            !plain.render(&target).contains("put in the value"),
            "{plain:?}"
        );
    }

    fn target(context: &str) -> Target {
        Target {
            kubeconfig: Some("/home/dev/prod config".into()),
            context: context.into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        }
    }

    /// Every command shown for what is left, the one inside a reason
    /// included, names the deck's saved cluster; what the deck answers names
    /// none. A saved context that is hidden says what to put in.
    #[tokio::test]
    async fn every_shown_command_names_the_decks_cluster() {
        let pending = [Pending::template("t-late")];
        let mut s = space(&[("a-1", Some("no"))], &[]);
        let mut left = quick(&mut s, "ns-a", &pending).await;
        let mut s = space(&[], &[]);
        s.list_fails = Some(Listing::Failed("no".into()));
        left.left.extend(quick(&mut s, "ns-a", &[]).await.left);
        assert!(
            !serde_json::to_string(&left).unwrap().contains("--context"),
            "{left:?}"
        );
        let text = left.render(&target("prod-east"));
        let flags = "--kubeconfig '/home/dev/prod config' --context prod-east";
        for command in [
            "delete actor a-1 -a ns-a",
            "delete atespace ns-a",
            "get actor-template t-late -a ns-a",
            "get actors -a ns-a",
        ] {
            let command = format!("kubectl ate {flags} {command}");
            assert!(text.contains(&command), "{command}:\n{text}");
        }
        assert_eq!(
            text.matches("kubectl ate ").count(),
            text.matches(flags).count(),
            "{text}"
        );
        assert!(!text.contains("put in the value"), "{text}");

        let text = left.render(&target("prod:glpat-aaaaaaaaaaaaaaaaaaaa"));
        assert!(!text.contains("glpat"), "{text}");
        assert!(
            text.contains(&format!("--context '{HIDDEN_CREDENTIAL}' delete actor a-1"))
                && text.ends_with(&hidden_words()),
            "{text}"
        );
    }

    /// A create with no answer counts as left even when the list is empty,
    /// and so does a template's; once its object is listed it is deleted,
    /// and the create is settled.
    #[tokio::test]
    async fn an_unanswered_create_is_left_until_its_object_is_deleted() {
        let mut s = space(&[], &[]);
        s.late = vec!["a-late".into()];
        s.late_templates = vec!["t-late".into()];
        let pending = [Pending::actor("a-late"), Pending::template("t-late")];
        let first = quick(&mut s, "ns-a", &pending).await;
        assert!(!first.complete(), "an empty list proves nothing");
        assert_eq!(first.left.len(), 2, "{first:?}");
        assert!(first.left[0].why.contains("never answered"), "{first:?}");
        assert_eq!(
            first.left[0].command.as_deref(),
            Some("kubectl ate get actor a-late -a ns-a")
        );
        let again = quick(&mut s, "ns-a", &pending).await;
        assert!(again.complete(), "{again:?}");
        assert_eq!(
            again.deleted, 2,
            "the late sandbox and template are deleted"
        );
    }

    /// An atespace that is gone holds nothing, so an unanswered create in
    /// it is settled and the removal is complete.
    #[tokio::test]
    async fn an_atespace_that_is_gone_settles_every_unanswered_create() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        drop(begin_create(Pending::actor("a-lost")).unwrap());
        assert_eq!(unanswered(), vec![Pending::actor("a-lost")]);
        let mut s = space(&[], &[]);
        s.list_fails = Some(Listing::Absent);
        let removal = quick(&mut s, "ns-a", &unanswered()).await;
        assert!(removal.complete(), "{removal:?}");
        assert!(unanswered().is_empty());
    }

    /// Settling a create the deck has no note of writes nothing to its volume;
    /// settling one it has does.
    #[test]
    fn a_settled_create_that_was_not_noted_writes_nothing() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        drop(begin_create(Pending::actor("a-lost")).unwrap());
        let note = dir.path().join(UNANSWERED_FILE);
        std::fs::remove_file(&note).unwrap();
        settle_answered(&[Pending::actor("a-other")]);
        assert!(!note.exists(), "nothing changed");
        settle_answered(&[Pending::actor("a-other"), Pending::actor("a-lost")]);
        assert_eq!(std::fs::read(&note).unwrap(), b"[]");
        fresh_gate();
    }

    /// Two starts create one template at once. The first one's answer leaves
    /// the second's create noted, in memory and on the volume, and a restart
    /// finds it; two that both go unanswered are both found.
    #[test]
    fn two_creates_of_one_name_are_accounted_for_separately() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let noted = || -> Vec<Pending> {
            serde_json::from_slice(&std::fs::read(dir.path().join(UNANSWERED_FILE)).unwrap())
                .unwrap()
        };
        let template = Pending::template("t-shared");
        let first = begin_create(template.clone()).unwrap();
        let second = begin_create(template.clone()).unwrap();
        assert_eq!(noted(), vec![template.clone(); 2]);
        first.answered();
        assert_eq!(unanswered(), vec![template.clone()]);
        assert_eq!(noted(), vec![template.clone()], "the second is under way");
        drop(second);
        assert_eq!(noted(), vec![template.clone()], "and got no answer");
        drop(begin_create(template.clone()).unwrap());
        assert_eq!(noted(), vec![template.clone(); 2]);
        // The next process.
        fresh_gate();
        init(dir.path()).unwrap();
        assert_eq!(unanswered(), vec![template; 2]);
        fresh_gate();
    }

    /// Of two unanswered creates of one template, one is settled each time
    /// the template is listed and deleted: the second can still make it.
    #[tokio::test]
    async fn one_deleted_template_settles_one_of_two_creates() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let template = Pending::template("t-shared");
        for _ in 0..2 {
            drop(begin_create(template.clone()).unwrap());
        }
        let mut s = space(&[], &["t-shared"]);
        let removal = quick(&mut s, "ns-a", &unanswered()).await;
        assert_eq!(removal.deleted, 1);
        assert_eq!(removal.left.len(), 1, "{removal:?}");
        assert_eq!(unanswered(), vec![template]);
        let mut s = space(&[], &["t-shared"]);
        let removal = quick(&mut s, "ns-a", &unanswered()).await;
        assert!(removal.complete(), "{removal:?}");
        assert!(unanswered().is_empty());
        fresh_gate();
    }

    /// Two removals asked for at once, over an atespace that shows one
    /// object for two unanswered creates of it, settle one create between
    /// them: the second sweep starts once the first has ended, and does not
    /// count the first one's deletion again.
    #[tokio::test]
    async fn two_overlapping_removals_settle_one_create_with_one_object() {
        /// The atespace both see. Each answer lets the other sweep run, and
        /// a deletion of what is gone succeeds, as Substrate's does.
        struct Shared(std::rc::Rc<std::cell::RefCell<Space>>);
        impl Atespace for Shared {
            async fn actors(&mut self) -> Result<Vec<String>, Listing> {
                tokio::task::yield_now().await;
                Ok(self.0.borrow().actors.keys().cloned().collect())
            }
            async fn delete_actor(&mut self, _: &str) -> Result<(), DeleteError> {
                Ok(())
            }
            async fn templates(&mut self) -> Result<Vec<String>, Listing> {
                let listed = self.0.borrow().templates.keys().cloned().collect();
                tokio::task::yield_now().await;
                Ok(listed)
            }
            async fn delete_template(&mut self, name: &str) -> Result<(), DeleteError> {
                tokio::task::yield_now().await;
                self.0.borrow_mut().templates.remove(name);
                Ok(())
            }
        }
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        let template = Pending::template("t-shared");
        for _ in 0..2 {
            drop(begin_create(template.clone()).unwrap());
        }
        let shown = std::rc::Rc::new(std::cell::RefCell::new(space(&[], &["t-shared"])));
        let removal = || {
            let mut space = Shared(shown.clone());
            async move {
                let turn = sweep_turn().await;
                let creates = turn.wait_for_creates(CREATE_WAIT).await;
                sweep(&turn, &mut space, "ns-a", &Own::default(), &creates).await
            }
        };
        let (first, second) = tokio::join!(removal(), removal());
        assert_eq!(
            first.deleted + second.deleted,
            1,
            "one object was deleted: {first:?} {second:?}"
        );
        assert!(!first.complete() && !second.complete(), "{second:?}");
        assert_eq!(
            unanswered(),
            vec![template],
            "the other create can still make it"
        );
        fresh_gate();
    }

    /// A sandbox whose deletion Substrate is still running, started by the
    /// close of its agent, is asked again and counted once a listing no
    /// longer shows it: the removal is complete.
    #[tokio::test]
    async fn a_deletion_already_under_way_is_waited_for() {
        let mut s = space(&[("a-work", None), ("a-sleep", None)], &["t-1"]);
        s.busy_once = ["a-work".to_string(), "a-sleep".to_string()].into();
        let removal = quick(&mut s, "ns-a", &[]).await;
        assert!(removal.complete(), "{removal:?}");
        assert_eq!(removal.deleted, 3);
        assert!(s.actors.is_empty() && s.templates.is_empty());
    }

    /// A sandbox Substrate stays busy with past the time limit is left with
    /// Substrate's words, and its template stays.
    #[tokio::test]
    async fn a_deletion_busy_past_the_limit_is_left() {
        struct Stuck(Space);
        impl Atespace for Stuck {
            async fn actors(&mut self) -> Result<Vec<String>, Listing> {
                self.0.actors().await
            }
            async fn delete_actor(&mut self, _: &str) -> Result<(), DeleteError> {
                Err(DeleteError::Busy("Aborted: in progress".into()))
            }
            async fn templates(&mut self) -> Result<Vec<String>, Listing> {
                self.0.templates().await
            }
            async fn delete_template(&mut self, name: &str) -> Result<(), DeleteError> {
                self.0.delete_template(name).await
            }
        }
        let mut s = Stuck(space(&[("a-1", None)], &["t-1"]));
        let settle = Settle {
            limit: Duration::from_millis(50),
            poll: Duration::from_millis(5),
        };
        let removal = sweep_within(&mut s, "ns-a", &Own::default(), &[], settle).await;
        assert!(!removal.complete());
        assert_eq!(removal.left.len(), 1, "{removal:?}");
        assert!(
            removal.left[0].why.contains("still busy with it"),
            "{removal:?}"
        );
        assert!(s.0.templates.contains_key("t-1"));
    }

    /// A list that fails leaves the atespace unchecked.
    #[tokio::test]
    async fn a_failed_list_is_not_complete() {
        let mut s = space(&[], &[]);
        s.list_fails = Some(Listing::Failed("unavailable".into()));
        let removal = quick(&mut s, "ns-a", &[]).await;
        assert!(!removal.complete());
        assert!(
            removal.left[0]
                .why
                .contains("could not be listed: unavailable")
        );
    }

    /// The marker survives in the state directory, and a removal begun
    /// refuses every create after it; a create begun before it is waited
    /// for, and reported when it stays unanswered. After a restart the note
    /// closes the gate again.
    #[tokio::test]
    async fn the_gate_refuses_creates_once_removing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!marked(dir.path()));
        let before = begin_create(Pending::actor("a-before")).unwrap();
        begin(dir.path()).unwrap();
        assert!(marked(dir.path()) && is_removing());
        assert_eq!(
            begin_create(Pending::actor("a-after")).unwrap_err(),
            BEING_REMOVED
        );
        assert_eq!(
            begin_create(Pending::template("t-after")).unwrap_err(),
            BEING_REMOVED,
            "a template is refused too"
        );
        let waiting = wait_for_creates(Duration::from_millis(50)).await;
        assert_eq!(waiting, vec![Pending::actor("a-before")]);
        let answered = tokio::spawn(wait_for_creates(Duration::from_secs(5)));
        before.answered();
        assert!(answered.await.unwrap().is_empty());

        // A restart: a new process starts with the gate open, finds the note
        // and refuses again, before any agent of the deck comes back.
        gate().removing = false;
        begin_create(Pending::actor("a-restarted"))
            .unwrap()
            .answered();
        assert!(marked(dir.path()));
        resume();
        assert_eq!(
            begin_create(Pending::actor("a-restarted")).unwrap_err(),
            BEING_REMOVED
        );
        // Begun again, the note is kept as it was.
        begin(dir.path()).unwrap();
        assert!(wait_for_creates(Duration::from_millis(10)).await.is_empty());
        gate().removing = false;
    }

    /// A create noted on the volume and never answered, whether its call
    /// ran out of time or the process stopped during it, is unanswered
    /// again after a restart; one answered is not, and a removal waits for
    /// neither.
    #[tokio::test]
    async fn an_unanswered_create_survives_a_restart() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        // Its call ran out of time: the guard is dropped without an answer.
        drop(begin_create(Pending::actor("a-timed-out")).unwrap());
        begin_create(Pending::actor("a-answered"))
            .unwrap()
            .answered();
        // The process stops while this one is under way.
        let under_way = begin_create(Pending::template("t-under-way")).unwrap();
        std::mem::forget(under_way);
        let noted = std::fs::read_to_string(dir.path().join(UNANSWERED_FILE)).unwrap();
        assert!(
            noted.contains("a-timed-out") && noted.contains("t-under-way"),
            "{noted}"
        );
        assert!(!noted.contains("a-answered"), "{noted}");

        // A new process.
        fresh_gate();
        init(dir.path()).unwrap();
        assert_eq!(
            wait_for_creates(Duration::from_millis(10)).await,
            vec![
                Pending::actor("a-timed-out"),
                Pending::template("t-under-way")
            ]
        );
        let mut s = space(&[], &[]);
        let removal = quick(&mut s, "ns-a", &unanswered()).await;
        assert!(!removal.complete(), "{removal:?}");
        assert!(!never_created());
    }

    /// A deck that never created anything in its atespace is done when the
    /// atespace cannot be listed, as before the Substrate owner's step; one
    /// that did create is not.
    #[tokio::test]
    async fn a_deck_that_never_created_anything_is_done_without_a_list() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        assert!(never_created());
        let mut s = space(&[], &[]);
        s.list_fails = Some(Listing::Failed("PermissionDenied".into()));
        let removal = quick(&mut s, "ns-a", &[]).await;
        assert!(removal.complete(), "{removal:?}");

        begin_create(Pending::actor("a-1")).unwrap().answered();
        assert!(!never_created());
        let removal = quick(&mut s, "ns-a", &[]).await;
        assert!(!removal.complete(), "it may hold work: {removal:?}");
        assert!(dir.path().join(CREATED_FILE).exists());
    }

    /// A note that cannot be read sends no create, which would write over
    /// it, and leaves every removal incomplete until the atespace is gone.
    #[tokio::test]
    async fn an_unreadable_note_refuses_creates_and_keeps_removal_incomplete() {
        fresh_gate();
        let dir = tempfile::tempdir().unwrap();
        let token = format!("ghp_{}", "Fk7x2m9q4w".repeat(4).get(..36).unwrap());
        std::fs::write(dir.path().join(UNANSWERED_FILE), format!("[\"{token}")).unwrap();
        let why = init(dir.path()).unwrap_err();
        assert!(!why.contains("ghp_"), "{why}");
        assert!(begin_create(Pending::actor("a-1")).is_err());
        let mut s = space(&[], &[]);
        let removal = quick(&mut s, "ns-a", &[]).await;
        assert!(!removal.complete(), "{removal:?}");
        s.list_fails = Some(Listing::Absent);
        assert!(quick(&mut s, "ns-a", &[]).await.complete());
    }
}

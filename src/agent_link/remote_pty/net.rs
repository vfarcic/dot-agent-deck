//! PRD #2662 M5a: what a remote agent may reach on the network, and the
//! names its host reported its network refused.
//!
//! The allow list a start gives the host ([`NetState::allow_list`]) is what
//! its actor's egress policy grants: the list that policy was written from,
//! its role's `network` and the hosts a person allowed for this agent alone,
//! each kept apart so a restart under a narrower role network withdraws the
//! role's hosts without touching the others ([`NetState::begin_role`]). The
//! blocked names are the host's last table
//! ([`crate::agent_link::frame::Frame::NetBlocked`]), less every name the
//! allow list now covers. The host is told the list in force after a write
//! ([`Notifier`]), but not while a restart is unsettled: a host told of a
//! refused restart's role would stop reporting the sites that role named
//! (review R15-1).
//!
//! One writer per agent (review R14-1, R14-3, R14-4, audit A13-1..A13-4).
//! Every change to an agent's network is a message on its queue: an allow
//! for it alone, the deck's settings at a revision, a restart's role
//! network and the put-back of a refused restart, a catch-up to the deck's
//! latest settings. One task ([`NetState::start_writer`]) takes them and is
//! what writes the agent's policy and records what is in force. It writes
//! from what is in force and the messages it took, checks the result against
//! the policy's rule limit, writes it, and only then records it (audit
//! A10-3): a refused write leaves in force what was there, and its messages
//! are answered with why.
//!
//! Once the writer was told of a change to the deck's network settings, a
//! policy it makes from then on ([`NetState::target`]) names no deck host the
//! newest settings do not allow (review R19-1, audit A18-4): older settings
//! are used only less the hosts taken out since
//! ([`crate::substrate::egress::narrowed`]). That holds for a restart, for
//! its put-back, and for what follows a write that was not confirmed, which
//! is made from the newest settings too (review R19-2). It does not hold for
//! a write already under way when the change arrives: that one is finished,
//! retries included, with the settings it was made from, and the change is
//! written after it (audit A19-3).
//!
//! A restart's role and the deck's settings it read are in force before the
//! restart is settled, so the agent's own inputs are kept beside what is in
//! force (`Inner::settled`): the role the running agent was started with and
//! the deck settings written for it. Both records hold what was written; a
//! deck change that was not is kept apart (`Inner::missed`, review R16-2).
//! A refused restart's put-back carries nothing of its own (audit A14-1):
//! the writer makes the policy again from that role, the deck's newest
//! settings when they fit it and the agent's hosts as they are when it
//! writes, so a deck allow written meanwhile stays.
//!
//! The writer starts once the agent's host is ready (for Substrate, once the
//! start made its actor) and ends when its session ends; until it starts,
//! what is asked waits in the queue, and a pane that closes drops it. Its
//! writes go through the agent's [`NetworkPolicy`], which for Substrate
//! writes to the actor its start made and does not make one.
//!
//! A change asked for by a person or a restart is checked when it is asked
//! for: the check is of the policy the writer would write for it, made by
//! the function the writer uses ([`NetState::target`]) from what is in
//! force, being written and queued (audit A13-2). An allow asked for during
//! a restart is also checked in the policy that restart's put-back would
//! write (review R14-3), and no change takes the room of the deck change
//! being saved (audit A11-3).
//!
//! A deck change the agent missed holds up no restart (review R16-1). A
//! restart's policy is written with the deck's newest settings when they
//! fit its role, and otherwise with what those leave of the ones in force,
//! the card saying which change is missing. A restart under a role that names
//! no host the agent's own does not, and a put-back, fall back further, to as
//! much of the agent's own deck settings as fits, so neither is refused for
//! the limit (audit A18-3).
//!
//! What the deck asked for and could not put in force shows on the agent's
//! card ([`NetState::note`]): a deck change the agent missed, until a write of
//! that revision or a later one succeeds (audit A12-1, A13-3), and a refused
//! restart whose network could not be put back, while the role or the deck's
//! settings in force are not the agent's own (audit A12-2, A13-4, A14-3).
//! That network is owed until it is back (Qodo 4897902694): the writer tries
//! again by itself, and any other change written meanwhile is made from the
//! agent's own role and credentials, never from the refused restart's.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, oneshot};

use crate::agent_link::frame::{ListStamp, NetAllow, NetBlocked};
use crate::agent_link::transport::BoxFuture;
use crate::agent_pty::BlockedView;
use crate::substrate::credentials::Access;
use crate::substrate::settings::NetworkSettings;

/// What one policy write changes: the hosts allowed for the agent alone
/// (the whole list, as it is to stand), and, when they changed, the deck's
/// network settings, the role's `network` and what the agent signs in with.
/// A `None` keeps what the writer has in force.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyChange {
    pub agent: Vec<String>,
    pub deck: Option<NetworkSettings>,
    pub role: Option<Vec<String>>,
    /// A restart as another kind of agent (Qodo 4896924938).
    pub access: Option<Access>,
}

/// Why a policy write did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// Nothing was written: the policy in force is the one before.
    Refused(String),
    /// The write's answer was lost and what came of it could not be read:
    /// the policy in force is the one before or the one written (Qodo
    /// 4896924959).
    Unconfirmed(String),
}

impl From<String> for WriteError {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Unconfirmed(why) => f.write_str(why),
        }
    }
}

/// What rewrites the agent's egress policy (the actor's, through
/// Substrate's control API).
pub trait NetworkPolicy: Send + Sync {
    /// Whether `change` makes a policy Substrate takes, without writing it;
    /// `Err` names why not.
    fn check(&self, change: &PolicyChange) -> Result<(), String>;

    /// Write the policy `change` makes. It is checked first, and what the
    /// writer keeps in force changes only once the write succeeded, so a
    /// refusal changes nothing; after [`WriteError::Unconfirmed`] the caller
    /// writes again. Answers the host patterns the agent may now reach.
    fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, WriteError>>;

    /// The deck's network settings the policy in force was written from,
    /// read once when the agent's network is set ([`NetState::set`]).
    fn deck_in_force(&self) -> Option<NetworkSettings>;

    /// What the agent signs in with under the policy in force, read with
    /// [`Self::deck_in_force`]; `None` when this writer keeps none.
    fn access_in_force(&self) -> Option<Access> {
        None
    }
}

/// The deck change being saved, if any, read while a change is checked
/// (audit A11-3).
pub type InFlight<'a> = &'a (dyn Fn() -> Option<NetworkSettings> + Sync);

/// Told after each write, so the clients show the agent again: with the
/// allow list in force, which the agent's host is to have, or with `None`
/// after a refused write and while a restart is unsettled (review R15-1).
/// The put-back of a refused restart settles it either way, so the host then
/// gets the list in force; a restart that goes ahead gives the host its list
/// with the next generation's start. Each list carries the stamp that orders
/// it among the others and the starts' (audit A15-1).
pub type Notifier = Arc<dyn Fn(Option<NetAllow>) + Send + Sync>;

/// Why a change was not written: its pane closed first.
pub const CLOSED: &str = "the agent's pane closed before its network was written";

/// The outcome of one change asked of an agent's writer.
pub struct Pending(oneshot::Receiver<Result<(), String>>);

impl Pending {
    /// `Some(Ok(()))` once the change is in force, `Some(Err(why))` once its
    /// write was refused, `None` when the pane closed before it was written.
    pub async fn outcome(self) -> Option<Result<(), String>> {
        self.0.await.ok()
    }

    fn settled(outcome: Result<(), String>) -> Self {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(outcome);
        Self(rx)
    }
}

/// One message on an agent's queue.
#[derive(Clone)]
enum Op {
    /// Allow this host for the agent alone.
    Agent(String),
    /// The deck's settings as saved at this revision; `host` is the one a
    /// deck allow added (an agent with no writer adds it to its list).
    Deck {
        revision: u64,
        network: NetworkSettings,
        host: Option<String>,
    },
    /// A restart's role network, with the deck's settings it read and what
    /// the agent it starts signs in with (`None` keeps that).
    Role {
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
        access: Option<Access>,
    },
    /// A refused restart: the agent's own inputs ([`Inner::settled`]) as
    /// they are when this is written.
    PutBack,
    /// The agent's network, written again with the deck's newest settings: an
    /// earlier write was not confirmed ([`Inner::unconfirmed`]).
    Rewrite,
}

impl Op {
    /// A restart's change and its put-back are written on their own, so each
    /// has its own outcome. So is a catch-up: it was not checked when it was
    /// queued, so one that does not fit fails no checked change with it
    /// (review R15-2).
    fn alone(&self) -> bool {
        matches!(
            self,
            Op::Role { .. } | Op::PutBack | Op::Rewrite | Op::Deck { host: None, .. }
        )
    }

    /// The deck's settings this message brings, with their revision.
    fn deck(&self) -> Option<(u64, &NetworkSettings)> {
        match self {
            Op::Deck {
                revision, network, ..
            } => Some((*revision, network)),
            Op::Role { deck, .. } => deck.as_ref().map(|(revision, deck)| (*revision, deck)),
            Op::Agent(_) | Op::PutBack | Op::Rewrite => None,
        }
    }
}

/// What a policy is written from beside the agent's own hosts.
#[derive(Debug, Clone, Default)]
struct Inputs {
    /// The role's `network`.
    role: Vec<String>,
    /// The deck's settings (`None` while not known), and their revision.
    deck: Option<NetworkSettings>,
    revision: u64,
    /// What the agent signs in with (`None` when the writer keeps none).
    access: Option<Access>,
}

impl Inputs {
    /// The deck's settings, with their revision.
    fn deck(&self) -> Option<(u64, &NetworkSettings)> {
        self.deck.as_ref().map(|deck| (self.revision, deck))
    }

    fn set_deck(&mut self, revision: u64, deck: &NetworkSettings) {
        self.revision = revision;
        self.deck = Some(deck.clone());
    }

    /// Whether both name the same role hosts, deck settings and sign-in.
    fn same(&self, other: &Inputs) -> bool {
        self.role == other.role && self.deck == other.deck && self.access == other.access
    }
}

struct Queued {
    op: Op,
    reply: Option<oneshot::Sender<Result<(), String>>>,
}

/// A deck change the agent does not have, and why.
#[derive(Debug, Clone)]
struct Missed {
    revision: u64,
    network: NetworkSettings,
    why: String,
}

/// What in force and some messages make, and the write that makes it.
struct Target {
    inputs: Inputs,
    change: PolicyChange,
    /// The deck's newest settings, when they were tried and the write goes
    /// without them because they do not fit.
    passed: Option<Missed>,
}

impl Target {
    /// The write, naming what it keeps as well as what it changes.
    fn whole(&self) -> PolicyChange {
        PolicyChange {
            agent: self.change.agent.clone(),
            deck: self.inputs.deck.clone(),
            role: Some(self.inputs.role.clone()),
            access: self.inputs.access.clone(),
        }
    }
}

/// One agent's network, as the daemon keeps it.
#[derive(Default)]
pub struct NetState {
    inner: Mutex<Inner>,
    policy: Mutex<Option<Arc<dyn NetworkPolicy>>>,
    notifier: Mutex<Option<Notifier>>,
    /// Something was queued, or the session ended.
    wake: Notify,
    /// The session ended: a write under way is let go.
    closing: Notify,
}

#[derive(Default)]
struct Inner {
    /// The list the policy in force was written from (with a writer), or
    /// the hosts allowed on the deck since (without one).
    base: Vec<String>,
    /// The role's `network` and the deck's settings in force.
    in_force: Inputs,
    /// The agent's own: the role's `network` the running agent was started
    /// with, and the newest deck settings written for it that fit that role.
    /// A restart's are in force instead while it is unsettled, and after a
    /// put-back that failed; otherwise this is what is in force. With the
    /// agent's hosts they make a policy that fits, so a put-back does.
    settled: Inputs,
    /// The generation whose start took the last list ([`Self::list_stamp`]),
    /// and how many times the list in force was set.
    generation: u32,
    list_revision: u64,
    /// A restart's network is in force, and the restart neither went ahead
    /// nor was put back.
    restarting: bool,
    /// Hosts a person allowed for this agent alone, in force.
    agent: Vec<String>,
    /// The host's last table.
    reported: BTreeMap<String, BlockedView>,
    /// `reported`, less what the allow list covers.
    blocked: BTreeMap<String, BlockedView>,
    queue: VecDeque<Queued>,
    /// The batch the writer is writing: taken off the queue and not in
    /// force yet, so a check counts it as it counts the queue.
    writing: Vec<Op>,
    closed: bool,
    /// The deck's newest settings this agent was told of, written or not
    /// ([`Self::newest`]).
    newest: Option<(u64, NetworkSettings)>,
    /// The newest deck change that was asked of the agent and not written
    /// (audit A12-1): shown while it is not in force.
    missed: Option<Missed>,
    /// Why a refused restart's put-back failed (audit A12-2), until a write
    /// has put the agent's own network back or a later restart went ahead.
    put_back: Option<String>,
    /// Why the last write that could not be confirmed was not (Qodo
    /// 4896924959): the actor may have its policy instead of the one in
    /// force here, so the writer writes again until a write succeeds.
    unconfirmed: Option<String>,
}

impl Inner {
    /// Where the list in force stands among the lists its host is given.
    fn list_stamp(&self) -> ListStamp {
        ListStamp {
            generation: self.generation,
            revision: self.list_revision,
        }
    }

    /// Whether a refused restart's network still has to be put back: its
    /// put-back failed, and no later restart is under way. Until it is, every
    /// policy made starts with the put-back ([`NetState::target`]), and the
    /// writer makes one by itself (Qodo 4897902694).
    fn owes_put_back(&self) -> bool {
        self.put_back.is_some() && !self.restarting
    }

    /// The deck change the agent does not have, if any.
    fn missing(&self) -> Option<&Missed> {
        let in_force = &self.in_force;
        self.missed.as_ref().filter(|missed| {
            missed.revision > in_force.revision
                || (missed.revision == in_force.revision
                    && in_force
                        .deck
                        .as_ref()
                        .is_some_and(|deck| *deck != missed.network))
        })
    }

    /// The deck's newest settings this agent knows of, with their revision.
    /// A policy made once they are known names no deck host they do not allow
    /// (review R19-1, audit A18-4); one already being written may (audit
    /// A19-3).
    fn newest(&self) -> Option<(u64, NetworkSettings)> {
        let in_force = self.in_force.deck().map(|(at, deck)| (at, deck.clone()));
        match &self.newest {
            Some(told) if in_force.as_ref().is_none_or(|(at, _)| told.0 >= *at) => {
                Some(told.clone())
            }
            _ => in_force,
        }
    }

    /// The deck's settings `deck` were saved at `revision`.
    fn note_newest(&mut self, revision: u64, deck: &NetworkSettings) {
        if self.newest().is_none_or(|(at, _)| revision >= at) {
            self.newest = Some((revision, deck.clone()));
        }
    }

    /// What a policy is made from, to make later ones from without writing
    /// anything ([`NetState::fits`]).
    fn model(&self) -> Inner {
        Inner {
            in_force: self.in_force.clone(),
            settled: self.settled.clone(),
            restarting: self.restarting,
            agent: self.agent.clone(),
            newest: self.newest.clone(),
            missed: self.missed.clone(),
            put_back: self.put_back.clone(),
            ..Inner::default()
        }
    }

    fn miss(&mut self, missed: Missed) {
        if self
            .missed
            .as_ref()
            .is_none_or(|known| known.revision <= missed.revision)
        {
            self.missed = Some(missed);
        }
    }
}

impl std::fmt::Debug for NetState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetState").finish_non_exhaustive()
    }
}

/// A restart's role network, written and not yet settled
/// ([`NetState::begin_role`]). Kept ([`Self::keep`]) when the restart goes
/// ahead, undone ([`Self::undo`]) when it is refused; dropped without either,
/// it is undone without waiting.
pub struct RoleChange {
    net: Arc<NetState>,
    settled: bool,
}

impl RoleChange {
    /// The restart went ahead: its network is now the agent's own.
    pub fn keep(mut self) {
        self.settled = true;
        let mut inner = self.net.lock();
        inner.settled = inner.in_force.clone();
        inner.restarting = false;
        inner.put_back = None;
    }

    /// The restart was refused: the policy is written again from the role
    /// the running agent was started with and the deck's newest settings, or
    /// what they leave of older ones (review R13-2, R16-1, audit A14-1). A
    /// write that fails leaves the restart's network in force until the
    /// writer's next one; the card says so ([`NetState::note`]) and the reason
    /// is answered.
    pub async fn undo(mut self) -> Result<(), String> {
        self.settled = true;
        match self.net.put_back().outcome().await {
            Some(outcome) => outcome,
            // The pane closed: nothing runs under the network to put back.
            None => Ok(()),
        }
    }
}

impl Drop for RoleChange {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.net.put_back();
        }
    }
}

impl NetState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The start's list, its role's `network`, and what writes the policy.
    pub fn set(
        &self,
        base: Vec<String>,
        role: Vec<String>,
        policy: Option<Arc<dyn NetworkPolicy>>,
    ) {
        {
            let mut inner = self.lock();
            inner.base = base;
            inner.in_force.role = role;
            inner.in_force.deck = policy.as_ref().and_then(|p| p.deck_in_force());
            inner.in_force.access = policy.as_ref().and_then(|p| p.access_in_force());
            inner.settled = inner.in_force.clone();
            inner.list_revision += 1;
        }
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// What is told of each change ([`Notifier`]).
    pub fn set_notifier(&self, notifier: Notifier) {
        *self.notifier.lock().unwrap_or_else(|e| e.into_inner()) = Some(notifier);
    }

    fn notify(&self, list: Option<NetAllow>) {
        let notifier = self
            .notifier
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notifier) = notifier {
            notifier(list);
        }
    }

    /// The deck network revision whose settings are in force.
    pub fn deck_revision(&self) -> u64 {
        self.lock().in_force.revision
    }

    /// The placement read the deck's settings at or after `revision`.
    pub fn note_deck_revision(&self, revision: u64) {
        let mut guard = self.lock();
        let inner = &mut *guard;
        for inputs in [&mut inner.in_force, &mut inner.settled] {
            inputs.revision = inputs.revision.max(revision);
        }
    }

    /// What the policy grants.
    pub fn allow_list(&self) -> Vec<String> {
        Self::list(&self.lock())
    }

    /// The list `generation`'s start hands the host. A list the host is told
    /// from now on is stamped with that generation.
    pub fn start_list(&self, generation: u32) -> NetAllow {
        let mut inner = self.lock();
        inner.generation = generation;
        NetAllow {
            hosts: Self::list(&inner),
            stamp: inner.list_stamp(),
        }
    }

    fn list(inner: &Inner) -> Vec<String> {
        let mut list: Vec<String> = inner
            .base
            .iter()
            .chain(&inner.in_force.role)
            .chain(&inner.agent)
            .cloned()
            .collect();
        list.sort();
        list.dedup();
        list
    }

    /// What the running agent was started to sign in with: its environment
    /// holds these placeholders, whatever a refused restart left in force.
    pub fn access(&self) -> Option<Access> {
        self.lock().settled.access.clone()
    }

    /// The hosts allowed for this agent alone.
    pub fn agent_hosts(&self) -> Vec<String> {
        self.lock().agent.clone()
    }

    /// The host's table, less what the allow list covers. Answers whether
    /// what the clients show changed.
    pub fn set_blocked(&self, table: NetBlocked) -> bool {
        // A name that is not a DNS name is not shown: the host reads names
        // from answers the agent's network gave.
        let mut hosts = table.hosts;
        hosts.retain(|h| is_dns_name(&h.name));
        // The host keeps at most this many, but the table comes from inside
        // the sandbox, so the deck holds it to that itself: each client is
        // sent this list on every change.
        hosts.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.name.cmp(&b.name)));
        hosts.truncate(MAX_BLOCKED);
        let mut inner = self.lock();
        inner.reported = hosts
            .into_iter()
            .map(|h| {
                (
                    h.name.clone(),
                    BlockedView {
                        host: h.name,
                        count: h.count,
                        last: h.last,
                    },
                )
            })
            .collect();
        Self::refresh_blocked(&mut inner)
    }

    /// Make the blocked hosts again from the host's last table and the allow
    /// list: one the list no longer covers (a refused restart's, put back)
    /// shows again. Answers whether they changed.
    fn refresh_blocked(inner: &mut Inner) -> bool {
        let allow = Self::list(inner);
        let next: BTreeMap<String, BlockedView> = inner
            .reported
            .iter()
            .filter(|(name, _)| !crate::substrate::egress::allowed_by(&allow, name))
            .map(|(name, view)| (name.clone(), view.clone()))
            .collect();
        let changed = next != inner.blocked;
        inner.blocked = next;
        changed
    }

    /// The blocked hosts, the most recent first; `None` when there are none.
    pub fn blocked(&self) -> Option<Vec<BlockedView>> {
        let inner = self.lock();
        if inner.blocked.is_empty() {
            return None;
        }
        let mut list: Vec<BlockedView> = inner.blocked.values().cloned().collect();
        list.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.host.cmp(&b.host)));
        Some(list)
    }

    /// Audit A12-1, A12-2: what the deck asked of this agent's network and
    /// could not put in force, as both clients show it; `None` when nothing.
    pub fn note(&self) -> Option<String> {
        let inner = self.lock();
        let put_back = inner
            .put_back
            .as_ref()
            .filter(|_| !inner.in_force.same(&inner.settled))
            .map(|why| {
                format!(
                    "A restart was refused, and the network this agent had could not be put \
                     back ({why}), so it may still reach what the refused restart allowed. The \
                     deck tries again until the cluster takes it."
                )
            });
        let missed = inner.missing().map(|Missed { revision, why, .. }| {
            format!(
                "The deck's network changed (change {revision}) and this agent's network \
                     was not updated ({why}). The deck tries again when a site is next allowed \
                     on the deck, when another agent starts and when this agent restarts; allow \
                     a host for this agent to reach it now."
            )
        });
        let unconfirmed = inner.unconfirmed.as_ref().map(|why| {
            format!(
                "The cluster did not confirm the last change to this agent's network ({why}), so \
                 the agent may be able to reach a site that is not allowed, or not yet reach one \
                 that is. The deck writes the network again until the cluster confirms it."
            )
        });
        let notes: Vec<String> = [put_back, missed, unconfirmed]
            .into_iter()
            .flatten()
            .collect();
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    /// Whether the deck's network settings `deck` make a policy this agent's
    /// writer takes, with what is in force and queued for it; nothing is
    /// written or queued. The preflight of a deck allow, before the settings
    /// are saved. An agent with no writer always fits, and so does one whose
    /// pane closed.
    pub fn check(&self, deck: &NetworkSettings) -> Result<(), String> {
        let Some(policy) = self.policy() else {
            return Ok(());
        };
        let candidate = Op::Deck {
            revision: u64::MAX,
            network: deck.clone(),
            host: None,
        };
        let inner = self.lock();
        if inner.closed {
            return Ok(());
        }
        Self::fits(&inner, policy.as_ref(), &candidate, None)
    }

    /// Whether the writer would take `op`: the policy it makes for it, after
    /// the messages before it, fits ([`Self::target`]), and leaves the deck
    /// change being saved (`in_flight`) its room. Each message before it is
    /// taken as the writer takes it, so what is asked about is the state `op`
    /// is written from: one that does not fit changes nothing, and one that
    /// is written can become the agent's own (audit A18-3).
    ///
    /// With a restart not settled, an allow is also checked in the policy the
    /// put-back would write; after a put-back that failed, the policy made for
    /// the allow is that one. A restart itself is not: the
    /// put-back of one always has a policy that fits ([`Self::target`]).
    fn fits(
        inner: &Inner,
        policy: &dyn NetworkPolicy,
        op: &Op,
        in_flight: Option<&NetworkSettings>,
    ) -> Result<(), String> {
        let mut model = inner.model();
        for queued in Self::pending(inner) {
            let target = Self::target(&model, Some(policy), [queued]);
            match policy.check(&target.whole()) {
                Ok(()) => Self::put_in_force(&mut model, Some(policy), [queued], target, None),
                Err(why) => Self::note_refused(&mut model, [queued], &why),
            }
        }
        let before = Self::target(&model, Some(policy), []).whole();
        let target = Self::target(&model, Some(policy), [op]);
        let after = target.whole();
        // A deck change is taken whole or refused.
        if let (Op::Deck { .. }, Some(missed)) = (op, target.passed) {
            return Err(missed.why);
        }
        Self::takes(policy, &before, &after, in_flight)?;
        if !model.restarting || matches!(op, Op::Role { .. }) {
            return Ok(());
        }
        // The put-back keeps the deck settings it would have had without
        // `op`, or `op`'s own, so it withdraws neither.
        let before = Self::target(&model, Some(policy), [&Op::PutBack]).whole();
        let after = PolicyChange {
            agent: after.agent,
            deck: match op {
                Op::Deck { network, .. } => Some(network.clone()),
                _ => before.deck.clone(),
            },
            role: before.role.clone(),
            access: before.access.clone(),
        };
        Self::takes(policy, &before, &after, in_flight)
    }

    /// Whether `after` fits, and the deck settings being saved still do with
    /// it if they did with `before`.
    fn takes(
        policy: &dyn NetworkPolicy,
        before: &PolicyChange,
        after: &PolicyChange,
        in_flight: Option<&NetworkSettings>,
    ) -> Result<(), String> {
        policy.check(after)?;
        let Some(network) = in_flight else {
            return Ok(());
        };
        let with = |change: &PolicyChange| {
            policy.check(&PolicyChange {
                deck: Some(network.clone()),
                ..change.clone()
            })
        };
        with(after).or_else(|why| with(before).map_or(Ok(()), |()| Err(why)))
    }

    /// What is not in force yet, in order: the batch being written, then
    /// the queue.
    fn pending(inner: &Inner) -> impl Iterator<Item = &Op> {
        inner
            .writing
            .iter()
            .chain(inner.queue.iter().map(|q| &q.op))
    }

    /// What in force and `ops`, in order, make: the policy the writer writes
    /// for them, and the one [`Self::fits`] checks (`policy` says what fits;
    /// with none, everything does).
    ///
    /// While a refused restart's network is still to be put back
    /// ([`Inner::owes_put_back`]), the put-back comes first, whatever `ops`
    /// are, so no write keeps that restart's role or credentials (Qodo
    /// 4897902694).
    ///
    /// The deck's part is its newest settings when they fit, and otherwise
    /// what is left of the settings in force once every host the newest do
    /// not allow is taken out ([`crate::substrate::egress::narrowed`]). No
    /// older settings are taken as they were, so what is made here names no
    /// host the newest known then took out of the deck's network (review
    /// R19-1, audit A18-4), and an unconfirmed write is followed by the newest
    /// (review R19-2). For the agent's own role, or a narrower one, what is
    /// left of its own settings follows, and then as much of them as fits, so
    /// a restart that adds no host and a put-back are not refused for the rule
    /// limit.
    fn target<'a>(
        inner: &Inner,
        policy: Option<&dyn NetworkPolicy>,
        ops: impl IntoIterator<Item = &'a Op>,
    ) -> Target {
        use crate::substrate::egress::{allowed_by, as_much_as_fits, narrowed};
        type Deck = Option<(u64, NetworkSettings)>;
        let mut inputs = inner.in_force.clone();
        let mut newest = inner.newest();
        let settled = &inner.settled;
        let mut passed = None;
        let mut change = PolicyChange {
            agent: inner.agent.clone(),
            ..PolicyChange::default()
        };
        let owed = inner.owes_put_back().then_some(&Op::PutBack);
        for op in owed.into_iter().chain(ops) {
            if let Some((revision, network)) = op.deck()
                && newest.as_ref().is_none_or(|(at, _)| revision >= *at)
            {
                newest = Some((revision, network.clone()));
            }
            // The deck's settings `deck`, less what the newest took out.
            let left = |deck: Option<(u64, &NetworkSettings)>| -> Deck {
                let (revision, deck) = deck?;
                Some((
                    revision,
                    match &newest {
                        Some((_, newest)) => narrowed(deck, newest),
                        None => deck.clone(),
                    },
                ))
            };
            let in_force = left(inputs.deck());
            // The deck settings to try, and whether the agent's own follow.
            let (decks, own): ([Deck; 2], bool) = match op {
                Op::Agent(host) => {
                    if !change.agent.contains(host) {
                        change.agent.push(host.clone());
                    }
                    ([in_force, None], false)
                }
                Op::Deck {
                    revision, network, ..
                } if *revision >= inputs.revision => {
                    ([left(Some((*revision, network))), in_force], false)
                }
                Op::Deck { .. } => ([in_force, None], false),
                Op::Rewrite => {
                    change.role = Some(inputs.role.clone());
                    change.access.clone_from(&inputs.access);
                    change.deck.clone_from(&inputs.deck);
                    ([newest.clone(), in_force], false)
                }
                Op::Role { role, access, .. } => {
                    if access.is_some() {
                        inputs.access.clone_from(access);
                    }
                    inputs.role.clone_from(role);
                    change.role = Some(role.clone());
                    change.access.clone_from(&inputs.access);
                    change.deck.clone_from(&inputs.deck);
                    let own = role.iter().all(|host| allowed_by(&settled.role, host));
                    ([newest.clone(), in_force], own)
                }
                Op::PutBack => {
                    inputs.role.clone_from(&settled.role);
                    inputs.access.clone_from(&settled.access);
                    change.role = Some(settled.role.clone());
                    change.access.clone_from(&settled.access);
                    change.deck.clone_from(&inputs.deck);
                    ([newest.clone(), in_force], true)
                }
            };
            let refusal = |network: &NetworkSettings| {
                policy?
                    .check(&PolicyChange {
                        agent: change.agent.clone(),
                        deck: Some(network.clone()),
                        role: Some(inputs.role.clone()),
                        access: inputs.access.clone(),
                    })
                    .err()
            };
            let mut decks: Vec<(u64, NetworkSettings)> = decks.into_iter().flatten().collect();
            let fits = |network: &NetworkSettings| refusal(network).is_none();
            let mut taken = decks.iter().position(|(_, network)| fits(network));
            if taken.is_none()
                && own
                && let Some((revision, network)) = left(settled.deck())
            {
                taken = Some(decks.len());
                decks.push((revision, as_much_as_fits(&network, fits)));
            }
            // None fits: the write is refused, naming the newest.
            let taken = taken.unwrap_or(0);
            if taken > 0
                && let Some((revision, network)) = &newest
                && let Some(why) = refusal(&decks[0].1)
            {
                passed = Some(Missed {
                    revision: *revision,
                    network: network.clone(),
                    why,
                });
            }
            if let Some((revision, network)) = decks.into_iter().nth(taken) {
                let asked = matches!(op, Op::Deck { .. });
                if asked || inputs.deck.as_ref() != Some(&network) {
                    change.deck = Some(network.clone());
                }
                inputs.set_deck(revision, &network);
            }
            // The newest settings are in after all; a message that did not
            // bring them leaves what was said of them (review R20-3).
            if inputs.deck() == newest.as_ref().map(|(at, deck)| (*at, deck)) {
                passed = None;
            }
        }
        Target {
            inputs,
            change,
            passed,
        }
    }

    /// `target`, which `ops` made, is in force: written, with `granted` the
    /// list the writer answered, or with no writer.
    fn put_in_force<'a>(
        inner: &mut Inner,
        policy: Option<&dyn NetworkPolicy>,
        ops: impl IntoIterator<Item = &'a Op>,
        target: Target,
        granted: Option<Vec<String>>,
    ) {
        // `target` then holds the put-back too ([`Self::target`]).
        let owed = inner.owes_put_back();
        inner.agent = target.change.agent;
        inner.in_force = target.inputs;
        inner.list_revision += 1;
        inner.unconfirmed = None;
        let whole = target.passed.is_none();
        if let Some(missed) = target.passed {
            inner.miss(missed);
        }
        let written = granted.is_some();
        if let Some(list) = granted {
            inner.base = list;
        }
        let mut deck_asked = false;
        for op in ops {
            match op {
                Op::Agent(_) | Op::Rewrite => {}
                Op::Deck { host, .. } => {
                    deck_asked = true;
                    if let Some(host) = host
                        && !written
                        && !inner.base.contains(host)
                    {
                        inner.base.push(host.clone());
                    }
                }
                Op::Role { .. } => inner.restarting = true,
                Op::PutBack => {
                    inner.restarting = false;
                    inner.put_back = None;
                }
            }
        }
        // A restart written over it keeps it owed until that one goes ahead:
        // refused, its own put-back is what puts the agent's network back.
        if owed && !inner.restarting {
            inner.put_back = None;
        }
        // Read here, not when the write began: a restart that went ahead
        // meanwhile settled ([`RoleChange::keep`]).
        if !inner.restarting && inner.put_back.is_none() {
            inner.settled = inner.in_force.clone();
        } else if deck_asked
            && whole
            && let Some((revision, network)) = inner.in_force.deck()
        {
            // A deck change written while a restart's role is in force is
            // the agent's own too, when it fits the agent's own role.
            let own = PolicyChange {
                agent: inner.agent.clone(),
                deck: Some(network.clone()),
                role: Some(inner.settled.role.clone()),
                access: inner.settled.access.clone(),
            };
            if policy.is_none_or(|policy| policy.check(&own).is_ok()) {
                let network = network.clone();
                inner.settled.set_deck(revision, &network);
            }
        }
        if inner.in_force.same(&inner.settled) {
            inner.put_back = None;
        }
        Self::refresh_blocked(inner);
    }

    /// The write of `ops` was refused with `why`: what was in force still
    /// is.
    fn note_refused<'a>(inner: &mut Inner, ops: impl IntoIterator<Item = &'a Op>, why: &str) {
        for op in ops {
            match op {
                Op::Deck {
                    revision, network, ..
                } if *revision > inner.in_force.revision => inner.miss(Missed {
                    revision: *revision,
                    network: network.clone(),
                    why: why.to_string(),
                }),
                Op::PutBack => {
                    inner.put_back = Some(why.to_string());
                    inner.restarting = false;
                }
                _ => {}
            }
        }
    }

    /// The allow list for the agent's host, unless a restart is unsettled
    /// ([`Notifier`]).
    fn list_for_host(inner: &Inner) -> Option<NetAllow> {
        (!inner.restarting).then(|| NetAllow {
            hosts: Self::list(inner),
            stamp: inner.list_stamp(),
        })
    }

    /// Queue `op` for the writer, checked first when `in_flight` is given
    /// ([`Self::fits`]); a refusal queues nothing. With no writer it is in
    /// force at once.
    fn submit(&self, op: Op, in_flight: Option<InFlight<'_>>) -> Result<Pending, String> {
        let policy = self.policy();
        let mut inner = self.lock();
        if inner.closed {
            return Ok(Pending(oneshot::channel().1));
        }
        // Noted before the check: the settings were saved whether or not this
        // change is taken.
        if let Some((revision, network)) = op.deck() {
            inner.note_newest(revision, network);
        }
        let Some(policy) = policy else {
            let target = Self::target(&inner, None, [&op]);
            Self::put_in_force(&mut inner, None, [&op], target, None);
            let list = Self::list_for_host(&inner);
            drop(inner);
            self.notify(list);
            return Ok(Pending::settled(Ok(())));
        };
        if let Some(in_flight) = in_flight {
            Self::fits(&inner, policy.as_ref(), &op, in_flight().as_ref())?;
        }
        let (reply, pending) = oneshot::channel();
        inner.queue.push_back(Queued {
            op,
            reply: Some(reply),
        });
        drop(inner);
        self.wake.notify_one();
        Ok(Pending(pending))
    }

    /// Allow `host` (a validated pattern) for this agent alone. Refused at
    /// once when it does not fit ([`Self::fits`]); otherwise its outcome.
    pub fn allow_for_agent(&self, host: &str, in_flight: InFlight<'_>) -> Result<Pending, String> {
        self.submit(Op::Agent(host.to_string()), Some(in_flight))
    }

    /// The deck's network settings are now `deck`, saved at `revision` by a
    /// deck allow of `host` (checked by [`Self::check`] before it saved).
    /// A write that fails is shown on the card until a write of this
    /// revision or a later one succeeds.
    pub fn push_deck(&self, revision: u64, deck: NetworkSettings, host: Option<&str>) -> Pending {
        let op = Op::Deck {
            revision,
            network: deck,
            host: host.map(str::to_string),
        };
        self.submit(op, None)
            .unwrap_or_else(|why| Pending::settled(Err(why)))
    }

    /// Audit A11-2, A12-1: the deck's settings `deck`, saved at `revision`,
    /// are queued for an agent whose settings in force are older and that
    /// has nothing that new queued: one placed from settings read before a
    /// save, or one a deck change missed. An agent with no writer notes the
    /// revision.
    pub fn catch_up(&self, revision: u64, deck: &NetworkSettings) {
        if self.policy().is_none() {
            self.note_deck_revision(revision);
            return;
        }
        let behind = {
            let inner = self.lock();
            inner.in_force.revision < revision
                && !Self::pending(&inner).any(|op| match op {
                    Op::Deck { revision: at, .. }
                    | Op::Role {
                        deck: Some((at, _)),
                        ..
                    } => *at >= revision,
                    _ => false,
                })
        };
        if behind {
            let _ = self.push_deck(revision, deck.clone(), None);
        }
    }

    /// Review R12-1, R13-2: a restart's role `network`, with the deck's
    /// settings `deck` read at their revision (superseded when newer ones
    /// are in force or queued, and left out, the card saying so, when the
    /// agent missed them and they do not fit the role). Checked first
    /// ([`Self::fits`]); then written on its own, and answered once it is.
    /// `access` is what the agent it starts signs in with, `None` keeping
    /// what the policy has (Qodo 4896924938). Answers the change, which the
    /// restart keeps or undoes.
    pub async fn begin_restart(
        self: &Arc<Self>,
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
        access: Option<Access>,
        in_flight: InFlight<'_>,
    ) -> Result<RoleChange, String> {
        let pending = self.submit(Op::Role { role, deck, access }, Some(in_flight))?;
        // Made before the wait: a caller that stops waiting puts back what
        // the queued message goes on to write.
        let mut change = RoleChange {
            net: Arc::clone(self),
            settled: false,
        };
        let why = match pending.outcome().await {
            Some(Ok(())) => return Ok(change),
            Some(Err(why)) => why,
            None => CLOSED.to_string(),
        };
        change.settled = true;
        Err(why)
    }

    /// Unit tests: [`Self::begin_restart`] as the same kind of agent.
    #[cfg(test)]
    pub async fn begin_role(
        self: &Arc<Self>,
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
        in_flight: InFlight<'_>,
    ) -> Result<RoleChange, String> {
        self.begin_restart(role, deck, None, in_flight).await
    }

    /// Queue the put-back of a refused restart ([`RoleChange::undo`]).
    fn put_back(&self) -> Pending {
        self.submit(Op::PutBack, None)
            .unwrap_or_else(|why| Pending::settled(Err(why)))
    }

    /// Start the writer, on the runtime this is called on: the agent's host
    /// is ready. It runs until [`Self::close`].
    pub fn start_writer(self: &Arc<Self>) {
        tokio::spawn(Arc::clone(self).write_loop());
    }

    async fn write_loop(self: Arc<Self>) {
        // How long until a policy that is unconfirmed, or still to be put
        // back, is written again.
        let mut retry = REWRITE_FIRST;
        loop {
            let mut due = false;
            let batch = loop {
                let woken = self.wake.notified();
                let again = {
                    let mut inner = self.lock();
                    if inner.closed {
                        return;
                    }
                    if let Some(first) = inner.queue.pop_front() {
                        let mut batch = vec![first];
                        while !batch[0].op.alone()
                            && inner.queue.front().is_some_and(|q| !q.op.alone())
                        {
                            batch.extend(inner.queue.pop_front());
                        }
                        inner.writing = batch.iter().map(|q| q.op.clone()).collect();
                        break batch;
                    }
                    // A refused restart's put-back is tried again whether it
                    // was refused or not confirmed (Qodo 4897902694).
                    let again = if inner.owes_put_back() {
                        Some(Op::PutBack)
                    } else {
                        inner.unconfirmed.as_ref().map(|_| Op::Rewrite)
                    };
                    match &again {
                        None => retry = REWRITE_FIRST,
                        Some(op) if due => {
                            inner.writing = vec![op.clone()];
                            let op = op.clone();
                            break vec![Queued { op, reply: None }];
                        }
                        Some(_) => {}
                    }
                    again.is_some()
                };
                if again {
                    tokio::select! {
                        () = woken => {}
                        () = tokio::time::sleep(retry) => {
                            due = true;
                            retry = (retry * 2).min(REWRITE_LAST);
                        }
                    }
                } else {
                    woken.await;
                }
            };
            if !self.write(batch).await {
                return;
            }
        }
    }

    /// Write what in force and `batch` make, and record the outcome.
    /// Answers `false` when the session ended meanwhile.
    async fn write(&self, batch: Vec<Queued>) -> bool {
        let Some(policy) = self.policy() else {
            return false;
        };
        let (target, idle) = {
            let inner = self.lock();
            let target = Self::target(&inner, Some(policy.as_ref()), batch.iter().map(|q| &q.op));
            // A deck change that does not fit and takes nothing out leaves the
            // policy as it is, so it is not written again.
            let idle = matches!(batch[0].op, Op::Deck { host: None, .. })
                && inner.unconfirmed.is_none()
                && target.inputs.same(&inner.in_force);
            (target, idle)
        };
        // Why the deck's newest settings were left out, for who asked for
        // them.
        let passed = target.passed.as_ref().map(|missed| missed.why.clone());
        let written = if let (true, Some(why)) = (idle, &passed) {
            Err(WriteError::Refused(why.clone()))
        } else {
            let closing = self.closing.notified();
            tokio::pin!(closing);
            closing.as_mut().enable();
            if self.lock().closed {
                return false;
            }
            tokio::select! {
                written = policy.apply(target.change.clone()) => written,
                () = &mut closing => return false,
            }
        };
        let (outcome, list) = {
            let mut inner = self.lock();
            inner.writing.clear();
            let ops = batch.iter().map(|q| &q.op);
            match written {
                Ok(granted) => {
                    Self::put_in_force(
                        &mut inner,
                        Some(policy.as_ref()),
                        ops,
                        target,
                        Some(granted),
                    );
                    (Ok(()), Self::list_for_host(&inner))
                }
                Err(failed) => {
                    let why = failed.to_string();
                    if matches!(failed, WriteError::Unconfirmed(_)) {
                        inner.unconfirmed = Some(why.clone());
                    }
                    let put_back = matches!(batch[0].op, Op::PutBack);
                    Self::note_refused(&mut inner, ops, &why);
                    let list = if put_back {
                        Self::list_for_host(&inner)
                    } else {
                        None
                    };
                    (Err(why), list)
                }
            }
        };
        for queued in batch {
            if let Some(reply) = queued.reply {
                let outcome = match (&passed, &queued.op) {
                    (Some(why), Op::Deck { .. }) => Err(why.clone()),
                    _ => outcome.clone(),
                };
                let _ = reply.send(outcome);
            }
        }
        self.notify(list);
        true
    }

    /// The agent's session ended: the writer stops, a write under way is
    /// let go, and what is queued is dropped (its changes answer `None`).
    pub fn close(&self) {
        let queued = {
            let mut inner = self.lock();
            inner.closed = true;
            std::mem::take(&mut inner.queue)
        };
        drop(queued);
        self.wake.notify_one();
        self.closing.notify_waiters();
    }

    /// The policy writer, when this agent has one (an actor's).
    pub fn policy(&self) -> Option<Arc<dyn NetworkPolicy>> {
        self.policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Unit tests: allow `host` for this agent alone (no `deck`), or for the
    /// deck, whose network settings are now `deck`, and wait for the write.
    #[cfg(test)]
    pub async fn allow(&self, host: &str, deck: Option<NetworkSettings>) -> Result<(), String> {
        let pending = match deck {
            None => self.allow_for_agent(host, &|| None)?,
            Some(deck) => self.push_deck(self.deck_revision(), deck, Some(host)),
        };
        pending
            .outcome()
            .await
            .unwrap_or_else(|| Err(CLOSED.into()))
    }

    /// Unit tests: a restart's role `network` (with the deck's settings
    /// `deck`), kept once written. Answers the role's `network` it replaced.
    #[cfg(test)]
    pub async fn set_role(
        self: &Arc<Self>,
        role: Vec<String>,
        deck: Option<NetworkSettings>,
    ) -> Result<Vec<String>, String> {
        let previous = self.lock().in_force.role.clone();
        let revision = self.deck_revision();
        self.begin_role(role, deck.map(|deck| (revision, deck)), &|| None)
            .await?
            .keep();
        Ok(previous)
    }
}

/// How long after an unconfirmed write, or a put-back that failed, the policy
/// is written again, doubling to [`REWRITE_LAST`] while the cluster does not
/// take it.
const REWRITE_FIRST: std::time::Duration = std::time::Duration::from_secs(2);
const REWRITE_LAST: std::time::Duration = std::time::Duration::from_secs(60);

/// The most refused names kept for one agent, the most recent: as many as
/// the deck's own agent host keeps (its DNS stub's `MAX_NAMES`).
const MAX_BLOCKED: usize = 256;

/// Whether `name` reads as a DNS name: letters, digits, hyphens, underscores
/// and dots, at most 253 characters.
fn is_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

/// Unit tests elsewhere in the crate: a policy writer that keeps what it was
/// last written in memory and refuses a list past a rule limit, and a launch
/// over a transport that never connects.
#[cfg(test)]
pub(crate) mod test_policy {
    use super::*;

    /// What a [`Recorder`] holds in force.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct InForce {
        pub deck: Vec<String>,
        pub role: Vec<String>,
        pub agent: Vec<String>,
    }

    impl InForce {
        /// The policy's rules: one per distinct host, as Substrate counts.
        pub fn rules(&self) -> std::collections::BTreeSet<&str> {
            self.deck
                .iter()
                .chain(&self.role)
                .chain(&self.agent)
                .map(String::as_str)
                .collect()
        }
    }

    /// What a [`Recorder`]'s next write does instead of being written.
    #[derive(Debug)]
    pub enum Step {
        /// Refused with this reason.
        Refuse(String),
        /// Waits until the notify is notified, then is written.
        Stall(Arc<tokio::sync::Notify>),
        /// Written, and its answer is lost.
        LoseReply,
        /// Not written, and its answer is lost.
        LoseWrite,
    }

    /// A [`NetworkPolicy`] that writes to memory. Its rule count is the
    /// distinct hosts of the deck, the role and the agent. Its writes take
    /// the [`Step`]s in `script` in turn, and are written once it is empty.
    #[derive(Debug, Default)]
    pub struct Recorder {
        pub limit: Option<usize>,
        pub in_force: Mutex<InForce>,
        pub writes: Mutex<Vec<PolicyChange>>,
        /// What each write made, in order.
        pub written: Mutex<Vec<InForce>>,
        pub script: Mutex<std::collections::VecDeque<Step>>,
        /// What the agent signs in with, when the test keeps it.
        pub access: Mutex<Option<Access>>,
        /// Why every write is refused for now, if it is.
        pub down: Mutex<Option<String>>,
    }

    impl Recorder {
        pub fn new(deck: &[&str], role: &[&str], limit: Option<usize>) -> Self {
            Self {
                limit,
                in_force: Mutex::new(InForce {
                    deck: deck.iter().map(|h| h.to_string()).collect(),
                    role: role.iter().map(|h| h.to_string()).collect(),
                    agent: Vec::new(),
                }),
                writes: Mutex::new(Vec::new()),
                written: Mutex::new(Vec::new()),
                script: Mutex::new(std::collections::VecDeque::new()),
                access: Mutex::new(None),
                down: Mutex::new(None),
            }
        }

        /// The next write takes `step`, after those already scripted.
        pub fn then(&self, step: Step) {
            self.script.lock().unwrap().push_back(step);
        }

        pub fn in_force(&self) -> InForce {
            self.in_force.lock().unwrap().clone()
        }

        fn candidate(&self, change: &PolicyChange) -> Result<InForce, String> {
            let now = self.in_force();
            let deck = match &change.deck {
                Some(settings) => crate::substrate::egress::parse_patterns(
                    settings.allow.as_deref().unwrap_or(""),
                )?,
                None => now.deck,
            };
            let next = InForce {
                deck,
                role: change.role.clone().unwrap_or(now.role),
                agent: change.agent.clone(),
            };
            let rules = next.rules().len();
            match self.limit {
                Some(limit) if rules > limit => Err(format!(
                    "the agent's network would need {rules} rules, more than {limit}"
                )),
                _ => Ok(next),
            }
        }
    }

    impl NetworkPolicy for Recorder {
        fn check(&self, change: &PolicyChange) -> Result<(), String> {
            self.candidate(change).map(|_| ())
        }

        fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, WriteError>> {
            Box::pin(async move {
                if let Some(why) = self.down.lock().unwrap().clone() {
                    return Err(WriteError::Refused(why));
                }
                let step = self.script.lock().unwrap().pop_front();
                match step {
                    Some(Step::LoseWrite) => {
                        return Err(WriteError::Unconfirmed("the connection broke".into()));
                    }
                    Some(Step::Refuse(why)) => return Err(WriteError::Refused(why)),
                    Some(Step::Stall(ref release)) => release.notified().await,
                    Some(Step::LoseReply) | None => {}
                }
                let next = self.candidate(&change)?;
                if let Some(access) = &change.access {
                    *self.access.lock().unwrap() = Some(access.clone());
                }
                self.writes.lock().unwrap().push(change);
                self.written.lock().unwrap().push(next.clone());
                let granted: Vec<String> = next.deck.iter().chain(&next.role).cloned().collect();
                *self.in_force.lock().unwrap() = next;
                if matches!(step, Some(Step::LoseReply)) {
                    return Err(WriteError::Unconfirmed("the connection broke".into()));
                }
                Ok(granted)
            })
        }

        fn deck_in_force(&self) -> Option<NetworkSettings> {
            Some(NetworkSettings {
                allow: Some(self.in_force().deck.join(",")),
                defaults: None,
            })
        }

        fn access_in_force(&self) -> Option<Access> {
            self.access.lock().unwrap().clone()
        }
    }

    /// A transport whose dial never answers: a launch over it is published
    /// without reaching any host.
    #[derive(Debug)]
    pub struct NoHost;

    impl crate::agent_link::transport::LinkTransport for NoHost {
        fn dial(
            &self,
        ) -> BoxFuture<'_, std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>> {
            Box::pin(std::future::pending())
        }

        fn describe(&self) -> String {
            "test host with no connection".into()
        }
    }

    /// A transport whose host is not ready until `release` is notified (an
    /// actor still being made), and whose dial never answers.
    #[derive(Debug)]
    pub struct Starting(pub Arc<tokio::sync::Notify>);

    impl crate::agent_link::transport::LinkTransport for Starting {
        fn prepare(&self) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async move {
                self.0.notified().await;
                Ok(())
            })
        }

        fn dial(
            &self,
        ) -> BoxFuture<'_, std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>> {
            Box::pin(std::future::pending())
        }

        fn describe(&self) -> String {
            "test host still starting".into()
        }
    }

    /// A launch in an actor over [`NoHost`], whose policy `recorder` writes,
    /// started from the deck's `deck` and the role's `role`.
    pub fn launch(
        recorder: &Arc<Recorder>,
        deck: &[&str],
        role: &[&str],
    ) -> crate::agent_link::remote_pty::RemoteLaunch {
        launch_over(Arc::new(NoHost), recorder, deck, role)
    }

    /// [`launch`], over a host that is ready once `release` is notified.
    pub fn starting(
        recorder: &Arc<Recorder>,
        release: &Arc<tokio::sync::Notify>,
    ) -> crate::agent_link::remote_pty::RemoteLaunch {
        launch_over(Arc::new(Starting(Arc::clone(release))), recorder, &[], &[])
    }

    fn launch_over(
        transport: Arc<dyn crate::agent_link::transport::LinkTransport>,
        recorder: &Arc<Recorder>,
        deck: &[&str],
        role: &[&str],
    ) -> crate::agent_link::remote_pty::RemoteLaunch {
        let base: Vec<String> = deck.iter().chain(role).map(|h| h.to_string()).collect();
        crate::agent_link::remote_pty::RemoteLaunch::new(transport, false, None, Box::new(|| {}))
            .in_actor("test-atespace".into(), "test-actor".into())
            .with_network(
                base,
                role.iter().map(|h| h.to_string()).collect(),
                Some(Arc::clone(recorder) as Arc<dyn NetworkPolicy>),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::frame::BlockedHost;
    use spec::spec;

    fn table(names: &[(&str, u64)]) -> NetBlocked {
        NetBlocked {
            hosts: names
                .iter()
                .map(|(name, last)| BlockedHost {
                    name: name.to_string(),
                    count: 2,
                    last: *last,
                })
                .collect(),
        }
    }

    /// Scenario: the host reports refused names for an agent whose start allowed `*.github.com` (PRD #2662 M5a). What both clients show is the table less what the allow list covers and less any name that is not a DNS name, the most recent first; allowing a host for the agent clears it and the names under a wildcard, and its own hosts join the next start's list; allowing one for the deck clears it without making it the agent's own.
    #[spec("substrate/net/005")]
    #[tokio::test]
    async fn net_005_the_blocked_table_both_clients_read() {
        let net = NetState::default();
        net.set(vec!["*.github.com".into()], Vec::new(), None);
        assert!(net.blocked().is_none());
        assert!(net.set_blocked(table(&[
            ("pypi.org", 10),
            ("api.github.com", 30),
            ("docs.example.com", 20),
            ("evil\u{202e}.com", 40),
            ("", 50),
            ("files.pythonhosted.org", 5),
        ])));
        let shown: Vec<String> = net.blocked().unwrap().into_iter().map(|b| b.host).collect();
        assert_eq!(
            shown,
            ["docs.example.com", "pypi.org", "files.pythonhosted.org"],
            "the covered name and the two that are not DNS names are dropped, newest first"
        );
        assert!(
            !net.set_blocked(table(&[
                ("pypi.org", 10),
                ("docs.example.com", 20),
                ("files.pythonhosted.org", 5),
            ])),
            "the same table again changes nothing the clients show"
        );

        net.allow("pypi.org", None).await.unwrap();
        assert_eq!(net.agent_hosts(), ["pypi.org"]);
        assert_eq!(net.allow_list(), ["*.github.com", "pypi.org"]);
        let shown: Vec<String> = net.blocked().unwrap().into_iter().map(|b| b.host).collect();
        assert_eq!(shown, ["docs.example.com", "files.pythonhosted.org"]);

        let deck = crate::substrate::settings::NetworkSettings::default();
        net.allow("*.pythonhosted.org", Some(deck.clone()))
            .await
            .unwrap();
        assert_eq!(
            net.agent_hosts(),
            ["pypi.org"],
            "a deck allow is not the agent's own"
        );
        net.allow("docs.example.com", Some(deck)).await.unwrap();
        assert!(net.blocked().is_none(), "every blocked name is now allowed");
    }

    /// Scenario: a misbehaving agent host reports a table of 5000 refused names, far past the 256 the deck's own host keeps (Qodo 4896924983). The deck keeps, and shows both clients, only the 256 most recent, and allowing one of them does not bring an older one back.
    #[spec("substrate/net/005")]
    #[tokio::test]
    async fn net_005_an_oversized_table_is_capped() {
        let net = NetState::default();
        net.set(Vec::new(), Vec::new(), None);
        let names: Vec<String> = (0..5000).map(|i| format!("n{i}.example.com")).collect();
        let rows: Vec<(&str, u64)> = names.iter().map(String::as_str).zip(0u64..).collect();
        net.set_blocked(table(&rows));
        let shown = net.blocked().unwrap();
        assert_eq!(shown.len(), 256);
        assert_eq!(shown[0].host, "n4999.example.com", "the most recent first");
        assert_eq!(shown[255].host, "n4744.example.com");
        net.allow("n4999.example.com", None).await.unwrap();
        assert_eq!(net.blocked().unwrap().len(), 255);
    }
}

#[cfg(test)]
mod refused_tests {
    use super::*;
    use crate::agent_link::frame::BlockedHost;
    use crate::substrate::settings::NetworkSettings;
    use spec::spec;

    /// A policy writer standing in for Substrate's control API: it refuses
    /// every write with `refusal`, or accepts it and answers the list the
    /// change grants (`granted` plus the agent's hosts).
    struct Writer {
        refusal: Option<String>,
        granted: Vec<String>,
        writes: Mutex<Vec<PolicyChange>>,
    }

    impl NetworkPolicy for Writer {
        fn check(&self, _change: &PolicyChange) -> Result<(), String> {
            match &self.refusal {
                Some(why) => Err(why.clone()),
                None => Ok(()),
            }
        }

        fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, WriteError>> {
            Box::pin(async move {
                self.writes.lock().unwrap().push(change.clone());
                match &self.refusal {
                    Some(why) => Err(WriteError::Refused(why.clone())),
                    None => {
                        let mut list = self.granted.clone();
                        list.extend(change.role.clone().unwrap_or_default());
                        list.extend(change.agent);
                        Ok(list)
                    }
                }
            })
        }

        fn deck_in_force(&self) -> Option<NetworkSettings> {
            None
        }
    }

    fn blocked(net: &NetState) -> Vec<String> {
        net.blocked()
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.host)
            .collect()
    }

    /// Scenario: a person allows pypi.org for an agent whose policy writer refuses the write, as Substrate's control API refuses a 257th rule or a failed update (PRD #2662 M5a, audit A10-3). The allow answers the writer's reason, and nothing changed: pypi.org is still blocked on the card, not in the agent's own hosts or the list its host is told, and a later allow with a writer that accepts records only what was written.
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_refused_allow_changes_nothing() {
        let refusing = Arc::new(Writer {
            refusal: Some("the agent's network names 257 hosts, more than the 256 Substrate takes in one policy".into()),
            granted: vec!["github.com".into()],
            writes: Mutex::new(Vec::new()),
        });
        let net = Arc::new(NetState::default());
        net.set(
            vec!["github.com".into()],
            Vec::new(),
            Some(refusing.clone() as Arc<dyn NetworkPolicy>),
        );
        net.start_writer();
        net.set_blocked(NetBlocked {
            hosts: vec![BlockedHost {
                name: "pypi.org".into(),
                count: 3,
                last: 10,
            }],
        });
        let before = net.allow_list();

        let why = net.allow("pypi.org", None).await.unwrap_err();
        assert!(why.contains("257 hosts"), "the writer's reason: {why}");
        assert_eq!(blocked(&net), ["pypi.org"], "still blocked on the card");
        assert!(net.agent_hosts().is_empty(), "not the agent's own host");
        assert_eq!(net.allow_list(), before, "the host is told nothing new");

        let deck = NetworkSettings {
            allow: Some("pypi.org".into()),
            defaults: None,
        };
        let why = net.allow("pypi.org", Some(deck.clone())).await.unwrap_err();
        assert!(why.contains("257 hosts"), "{why}");
        assert_eq!(blocked(&net), ["pypi.org"], "a refused deck allow too");
        assert_eq!(net.allow_list(), before);
        assert!(
            net.check(&deck).is_err(),
            "the deck's preflight asks the writer, and hears its refusal"
        );

        let accepting = Arc::new(Writer {
            refusal: None,
            granted: vec!["github.com".into()],
            writes: Mutex::new(Vec::new()),
        });
        net.set(
            vec!["github.com".into()],
            Vec::new(),
            Some(accepting.clone() as Arc<dyn NetworkPolicy>),
        );
        net.allow("pypi.org", None).await.unwrap();
        assert!(net.blocked().is_none(), "allowed once written");
        assert_eq!(net.agent_hosts(), ["pypi.org"]);
        assert_eq!(net.allow_list(), ["github.com", "pypi.org"]);
        let written = accepting.writes.lock().unwrap().clone();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].agent, ["pypi.org"], "only what was asked");
        assert!(written[0].deck.is_none() && written[0].role.is_none());
    }

    /// Scenario: a role restarted on its reused actor under a newly approved `network` (PRD #2662 M5a, audit A10-2). The policy is rewritten from the new list, so a host the role no longer names is gone from what the agent may reach and a new one is added, while a host a person allowed for the agent alone stays; a writer that refuses the new list leaves the old one in force and answers why.
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_restart_applies_the_role_network_it_was_approved_with() {
        let writer = Arc::new(Writer {
            refusal: None,
            granted: vec!["github.com".into()],
            writes: Mutex::new(Vec::new()),
        });
        let net = Arc::new(NetState::default());
        net.start_writer();
        net.set(
            vec![
                "drop.example.com".into(),
                "github.com".into(),
                "keep.example.com".into(),
            ],
            vec!["drop.example.com".into(), "keep.example.com".into()],
            Some(writer.clone() as Arc<dyn NetworkPolicy>),
        );
        net.allow("pypi.org", None).await.unwrap();

        net.set_role(
            vec!["keep.example.com".into(), "add.example.com".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            net.allow_list(),
            [
                "add.example.com",
                "github.com",
                "keep.example.com",
                "pypi.org"
            ],
            "the removed host is withdrawn, the new one added, the agent's own kept"
        );
        let last = writer.writes.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            last.role.as_deref(),
            Some(
                &[
                    "keep.example.com".to_string(),
                    "add.example.com".to_string()
                ][..]
            )
        );
        assert_eq!(last.agent, ["pypi.org"], "the agent's own grants travel");

        let refusing = Arc::new(Writer {
            refusal: Some("the agent's network was not updated: unavailable".into()),
            granted: Vec::new(),
            writes: Mutex::new(Vec::new()),
        });
        let before = net.allow_list();
        net.set(
            before.clone(),
            vec!["keep.example.com".into(), "add.example.com".into()],
            Some(refusing as Arc<dyn NetworkPolicy>),
        );
        let why = net.set_role(Vec::new(), None).await.unwrap_err();
        assert!(why.contains("not updated"), "{why}");
        assert_eq!(net.allow_list(), before, "the old list stays in force");

        // An agent with no policy writer (the direct host) keeps its role's
        // hosts apart from the rest, so a narrowing withdraws them too.
        let direct = Arc::new(NetState::default());
        direct.set(Vec::new(), vec!["drop.example.com".into()], None);
        direct
            .allow("deck.example.com", Some(NetworkSettings::default()))
            .await
            .unwrap();
        direct
            .set_role(vec!["add.example.com".into()], None)
            .await
            .unwrap();
        assert_eq!(direct.allow_list(), ["add.example.com", "deck.example.com"]);
    }
}

#[cfg(test)]
mod writer_tests {
    use super::test_policy::{Recorder, Step};
    use super::*;
    use spec::spec;

    fn deck(hosts: &str) -> NetworkSettings {
        NetworkSettings {
            allow: Some(hosts.into()),
            defaults: None,
        }
    }

    /// Scenario: the deck's network change 2 (`x.example.com`, `y.example.com`) reaches an agent first and the cluster refuses its write; change 1 (`x.example.com`) reaches it afterwards and is written. The agent has `x.example.com`, and its card still says change 2 did not reach it, with the cluster's reason; once change 2 is written, the note is gone. (Audit A13-3, review R14-4.)
    #[spec("substrate/net/010")]
    #[tokio::test]
    async fn net_010_an_older_success_never_clears_a_newer_failure() {
        let recorder = Arc::new(Recorder::new(&[], &[], None));
        recorder.then(Step::Refuse("the control API is unavailable".into()));
        let net = Arc::new(NetState::default());
        net.set(
            Vec::new(),
            Vec::new(),
            Some(Arc::clone(&recorder) as Arc<dyn NetworkPolicy>),
        );
        net.start_writer();
        let both = deck("x.example.com,y.example.com");
        let refused = net
            .push_deck(2, both.clone(), Some("y.example.com"))
            .outcome()
            .await;
        assert!(matches!(refused, Some(Err(_))), "{refused:?}");
        let written = net
            .push_deck(1, deck("x.example.com"), Some("x.example.com"))
            .outcome()
            .await;
        assert_eq!(written, Some(Ok(())));
        assert_eq!(recorder.in_force().deck, ["x.example.com"]);
        let note = net.note().expect("change 2 is still missing");
        assert!(
            note.contains("change 2") && note.contains("unavailable"),
            "{note}"
        );
        let written = net.push_deck(2, both, None).outcome().await;
        assert_eq!(written, Some(Ok(())));
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    fn writer(recorder: &Arc<Recorder>, role: &[&str]) -> Arc<NetState> {
        let net = Arc::new(NetState::default());
        net.set(
            Vec::new(),
            role.iter().map(|h| h.to_string()).collect(),
            Some(Arc::clone(recorder) as Arc<dyn NetworkPolicy>),
        );
        net.start_writer();
        net
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(tokio::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Scenario: an agent's policy has room for one more rule, and the deck's change 1 (`h.example.com`) is being written to it, the cluster slow to answer. An allow of `k.example.com` for that agent alone, asked for meanwhile, is refused at once, because the write under way takes the room; once the write finishes, the agent has `h.example.com` and nothing else. (Audit A13-2, review R14-3.)
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_write_under_way_keeps_its_room() {
        let recorder = Arc::new(Recorder::new(&[], &["r.example.com"], Some(2)));
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let net = writer(&recorder, &["r.example.com"]);
        let change = net.push_deck(1, deck("h.example.com"), Some("h.example.com"));
        until("the deck change is being written", || {
            !net.lock().writing.is_empty()
        })
        .await;
        let refused = net.allow_for_agent("k.example.com", &|| None);
        assert!(refused.is_err(), "the allow for the agent no longer fits");
        release.notify_one();
        assert_eq!(change.outcome().await, Some(Ok(())));
        let in_force = recorder.in_force();
        assert_eq!(in_force.deck, ["h.example.com"]);
        assert!(in_force.agent.is_empty(), "{in_force:?}");
    }

    /// Scenario: an agent's policy has room for two more rules. The deck's change 2 (`h1.example.com`) is queued for it behind a slow write of change 1 (`h0.example.com`); a second deck allow checks `h1.example.com` and `h2.example.com` against it (and is then refused by another agent, so nothing of it is kept); then a person allows `m.example.com` and `n.example.com` for this agent alone. `m.example.com` fits and `n.example.com` is refused, so change 2 still fits when it is written, and the agent ends with `h1.example.com` and `m.example.com`. (Audit A13-2, review R14-3.)
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_refused_deck_check_leaves_a_queued_change_its_room() {
        let recorder = Arc::new(Recorder::new(&[], &["r.example.com"], Some(3)));
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let net = writer(&recorder, &["r.example.com"]);
        let blocker = net.push_deck(1, deck("h0.example.com"), None);
        until("an earlier write holds the writer", || {
            !net.lock().writing.is_empty()
        })
        .await;
        let change = net.push_deck(2, deck("h1.example.com"), Some("h1.example.com"));
        assert!(
            net.check(&deck("h1.example.com,h2.example.com")).is_ok(),
            "the second deck allow fits this agent"
        );
        let m = net
            .allow_for_agent("m.example.com", &|| None)
            .expect("m fits beside change 2");
        assert!(
            net.allow_for_agent("n.example.com", &|| None).is_err(),
            "n would take change 2's room"
        );
        release.notify_one();
        assert_eq!(blocker.outcome().await, Some(Ok(())));
        assert_eq!(change.outcome().await, Some(Ok(())));
        assert_eq!(m.outcome().await, Some(Ok(())));
        let in_force = recorder.in_force();
        assert_eq!(in_force.deck, ["h1.example.com"]);
        assert_eq!(in_force.agent, ["m.example.com"]);
    }

    /// Scenario: an agent started under a role with two hosts restarts under a role with none, and the narrower role is written but the restart is not settled. A deck allow of two hosts, which fits the narrower role and not the one the running agent was started with, is refused; one host, which fits both, passes. The restart is then refused, and the started role is back in force with room for that host. (Audit A13-2, review R14-3.)
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_deck_check_during_a_restart_fits_the_started_role_too() {
        let started = ["r1.example.com", "r2.example.com"];
        let recorder = Arc::new(Recorder::new(&[], &started, Some(3)));
        let net = writer(&recorder, &started);
        let change = net
            .begin_role(Vec::new(), None, &|| None)
            .await
            .expect("the narrower role is written");
        assert!(recorder.in_force().role.is_empty());
        assert!(
            net.check(&deck("x.example.com,y.example.com")).is_err(),
            "two hosts do not fit the role the running agent was started with"
        );
        assert!(net.check(&deck("x.example.com")).is_ok());
        change.undo().await.expect("the started role is put back");
        assert_eq!(recorder.in_force().role, started);
        assert!(net.check(&deck("x.example.com")).is_ok());
    }

    /// Scenario: the deck's settings an agent runs under name `gone.example.com`, which the person then removed; a deck allow of `x.example.com` saves change 1, and before it is queued for the agent a restart of its role reads change 1 and writes it with `new.example.com`. The allow's change 1 then reaches the agent and is written, and the restart is refused. Put back, the agent has the role it was started with and still has change 1: `x.example.com` stays allowed and `gone.example.com` is not allowed again. (Audit A14-1.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_put_back_keeps_a_deck_allow_written_meanwhile() {
        let recorder = Arc::new(Recorder::new(
            &["gone.example.com"],
            &["old.example.com"],
            None,
        ));
        let net = writer(&recorder, &["old.example.com"]);
        let change = net
            .begin_role(
                vec!["new.example.com".into()],
                Some((1, deck("x.example.com"))),
                &|| None,
            )
            .await
            .expect("the restart's network is written");
        let allowed = net
            .push_deck(1, deck("x.example.com"), Some("x.example.com"))
            .outcome()
            .await;
        assert_eq!(allowed, Some(Ok(())), "the deck allow answers success");
        change.undo().await.expect("the started role is put back");
        let in_force = recorder.in_force();
        assert_eq!(in_force.role, ["old.example.com"]);
        assert_eq!(in_force.deck, ["x.example.com"], "change 1 stays");
        assert_eq!(net.deck_revision(), 1);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// Scenario: a person allows `x.example.com` for one agent, and the cluster writes it but its answer is lost, so the person is told it was not allowed (Qodo 4896924959). The card says the change was not confirmed, and the deck writes the agent's network again without being asked, which takes the host the person was told is not allowed away, and the note with it. A refused restart whose put-back loses its answer is put back again too, rather than left under the restart's role.
    #[spec("substrate/net/012")]
    #[tokio::test(start_paused = true)]
    async fn net_012_an_unconfirmed_write_is_written_again() {
        let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
        let net = writer(&recorder, &["old.example.com"]);
        recorder.then(Step::LoseReply);
        let refused = net
            .allow("x.example.com", None)
            .await
            .expect_err("not confirmed, so not reported as allowed");
        assert!(refused.contains("the connection broke"), "{refused}");
        assert_eq!(recorder.in_force().agent, ["x.example.com"]);
        assert!(net.allow_list().iter().all(|host| host != "x.example.com"));
        let note = net.note().unwrap_or_default();
        assert!(note.contains("did not confirm"), "{note:?}");
        until("the network in force is written again", || {
            recorder.in_force().agent.is_empty() && net.note().is_none()
        })
        .await;

        let change = net
            .begin_role(vec!["new.example.com".into()], None, &|| None)
            .await
            .expect("the restart's network is written");
        recorder.then(Step::Refuse("the cluster is not answering".into()));
        recorder.then(Step::LoseReply);
        assert!(net.allow("y.example.com", None).await.is_err());
        change
            .undo()
            .await
            .expect_err("the put-back is not confirmed");
        assert!(net.note().is_some_and(|note| note.contains("put back")));
        until("the put-back is written again", || net.note().is_none()).await;
        assert_eq!(recorder.in_force().role, ["old.example.com"]);
        assert_eq!(net.allow_list(), ["old.example.com"]);
    }

    /// Scenario: an agent's policy has room for three rules and its role takes one. While a slow write of an allow of `a1.example.com` holds the writer, `a2.example.com` is allowed for the agent, which fits, and another agent's start queues the deck's change 2 for it, whose two hosts do not. `a2.example.com` is written; only change 2 is refused, and the card says so. (Review R15-2.)
    #[spec("substrate/net/010")]
    #[tokio::test]
    async fn net_010_a_catch_up_that_does_not_fit_takes_no_allow_with_it() {
        let recorder = Arc::new(Recorder::new(&[], &["r.example.com"], Some(3)));
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let net = writer(&recorder, &["r.example.com"]);
        let first = net.allow_for_agent("a1.example.com", &|| None).unwrap();
        until("the first allow is being written", || {
            !net.lock().writing.is_empty()
        })
        .await;
        let second = net.allow_for_agent("a2.example.com", &|| None).unwrap();
        net.catch_up(2, &deck("d1.example.com,d2.example.com"));
        release.notify_one();
        assert_eq!(first.outcome().await, Some(Ok(())));
        assert_eq!(second.outcome().await, Some(Ok(())), "it fits on its own");
        until("change 2 is refused", || net.note().is_some()).await;
        assert_eq!(
            recorder.in_force().agent,
            ["a1.example.com", "a2.example.com"]
        );
        assert!(recorder.in_force().deck.is_empty());
        assert!(net.note().unwrap().contains("change 2"));
    }

    /// Scenario: an agent looks up `x.example.com`, which its network refuses, and its host reports it. Its role is restarted under a network that names `x.example.com`, and the restart is refused after that was written. The network it was started with is put back, its host still has the name on its table, the card still shows it, and the next refused lookup is counted. (Review R15-1, audit A14-2.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_refused_restart_leaves_the_host_reporting_its_blocked_sites() {
        let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
        let net = writer(&recorder, &["old.example.com"]);
        let host = Arc::new(crate::agent_host::dns::NetWatch::default());
        host.set_allow(net.start_list(1));
        let told = Arc::clone(&host);
        net.set_notifier(Arc::new(move |list| {
            if let Some(list) = list {
                told.set_allow(list);
            }
        }));
        assert!(host.refused("x.example.com", 10));
        net.set_blocked(host.snapshot());

        let change = net
            .begin_role(vec!["x.example.com".into()], None, &|| None)
            .await
            .unwrap();
        change.undo().await.unwrap();
        assert_eq!(recorder.in_force().role, ["old.example.com"]);
        assert_eq!(host.allow_list(), net.allow_list());
        let shown = |net: &NetState| -> Vec<(String, u32)> {
            net.blocked()
                .unwrap_or_default()
                .into_iter()
                .map(|b| (b.host, b.count))
                .collect()
        };
        assert_eq!(shown(&net), [("x.example.com".to_string(), 1)]);
        assert!(
            host.refused("x.example.com", 20),
            "the next refused lookup is counted"
        );
        net.set_blocked(host.snapshot());
        assert_eq!(shown(&net), [("x.example.com".to_string(), 2)]);
    }

    /// Scenario: an agent's policy has room for two rules and its role takes both. Its role is restarted under one host, and before the restart is settled another agent's start queues the deck's change 2 for it, whose two hosts fit neither role. The restart is refused: the role the agent was started with is put back, as change 2 was never asked of a role it fits, and the card says change 2 is missing. (Audit A14-1.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_deck_change_that_does_not_fit_never_holds_up_a_put_back() {
        let started = ["r1.example.com", "r2.example.com"];
        let recorder = Arc::new(Recorder::new(&[], &started, Some(2)));
        let net = writer(&recorder, &started);
        let change = net
            .begin_role(vec!["r1.example.com".into()], None, &|| None)
            .await
            .unwrap();
        net.catch_up(2, &deck("d1.example.com,d2.example.com"));
        change.undo().await.expect("the started role fits");
        assert_eq!(recorder.in_force().role, started);
        assert!(recorder.in_force().deck.is_empty());
        let note = net.note().expect("change 2 is missing");
        assert!(
            note.contains("change 2") && !note.contains("put back"),
            "{note}"
        );
    }

    /// Scenario: the caller of a restart stops waiting while the restart's role network is being written, the cluster slow to answer. Once it is written, the role the running agent was started with is put back. (Audit of fix 4, cancelled role submit.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_restart_nobody_waits_for_is_put_back() {
        let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let net = writer(&recorder, &["old.example.com"]);
        let restart = {
            let net = Arc::clone(&net);
            tokio::spawn(async move {
                net.begin_role(vec!["new.example.com".into()], None, &|| None)
                    .await
                    .map(RoleChange::keep)
            })
        };
        until("the role is being written", || {
            !net.lock().writing.is_empty()
        })
        .await;
        restart.abort();
        assert!(restart.await.unwrap_err().is_cancelled());
        release.notify_one();
        until("both are written", || {
            recorder.writes.lock().unwrap().len() == 2
        })
        .await;
        assert_eq!(recorder.in_force().role, ["old.example.com"]);
    }

    /// Scenario: an agent's role takes both rules its policy has room for, and the deck's change 1 (`d1.example.com`) reaches it as a catch-up that does not fit, so its card says change 1 is missing. Its role is then narrowed to one host, which fits beside change 1: the restart's network is written with both. The restart is refused, and the role the agent was started with is put back without change 1, which the card again says is missing. Restarts under no host, and under the same role, go ahead too. (Review R16-1.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_missed_deck_change_never_refuses_a_narrowing_restart() {
        let started = ["r1.example.com", "r2.example.com"];
        let recorder = Arc::new(Recorder::new(&[], &started, Some(2)));
        let net = writer(&recorder, &started);
        let missing = |why: &str| {
            let note = net.note().unwrap_or_default();
            assert!(
                note.contains("change 1") && !note.contains("put back"),
                "{why}: {note:?}"
            );
        };
        net.catch_up(1, &deck("d1.example.com"));
        until("change 1 is refused", || net.note().is_some()).await;
        missing("the catch-up did not fit");

        let change = net
            .begin_role(
                vec!["r1.example.com".into()],
                Some((1, deck("d1.example.com"))),
                &|| None,
            )
            .await
            .expect("a narrowing restart is not refused");
        assert_eq!(recorder.in_force().role, ["r1.example.com"]);
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        assert!(net.note().is_none(), "{:?}", net.note());
        change.undo().await.expect("the started role is put back");
        assert_eq!(recorder.in_force().role, started);
        assert!(recorder.in_force().deck.is_empty());
        missing("put back without change 1");

        let same = started.iter().map(|h| h.to_string()).collect();
        net.begin_role(same, Some((1, deck("d1.example.com"))), &|| None)
            .await
            .expect("the same role again is not refused")
            .keep();
        assert!(recorder.in_force().deck.is_empty());
        missing("the same role leaves no room for change 1");

        net.begin_role(Vec::new(), Some((1, deck("d1.example.com"))), &|| None)
            .await
            .expect("a role with no host is not refused")
            .keep();
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// Scenario: an agent's policy has room for two rules and its role takes one. The cluster refuses the write of the deck's change 1 (`d1.example.com`), and a person then allows `a1.example.com` for that agent alone, which takes the last rule. Its role is restarted under no host, which makes room for both, and the restart is refused: the role the agent was started with and `a1.example.com` are put back, the card says change 1 is missing, and the role can still be restarted under no host. (Review R16-2.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_an_allow_after_a_missed_deck_change_never_wedges_a_restart() {
        let recorder = Arc::new(Recorder::new(&[], &["r1.example.com"], Some(2)));
        recorder.then(Step::Refuse("the control API is unavailable".into()));
        let net = writer(&recorder, &["r1.example.com"]);
        let missed = net
            .push_deck(1, deck("d1.example.com"), Some("d1.example.com"))
            .outcome()
            .await;
        assert!(matches!(missed, Some(Err(_))), "{missed:?}");
        let allowed = net.allow_for_agent("a1.example.com", &|| None).unwrap();
        assert_eq!(allowed.outcome().await, Some(Ok(())));

        let change = net
            .begin_role(Vec::new(), Some((1, deck("d1.example.com"))), &|| None)
            .await
            .expect("a narrowing restart is not refused");
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        change.undo().await.expect("the started role is put back");
        let in_force = recorder.in_force();
        assert_eq!(in_force.role, ["r1.example.com"]);
        assert_eq!(in_force.agent, ["a1.example.com"]);
        assert!(in_force.deck.is_empty(), "{in_force:?}");
        let note = net.note().unwrap_or_default();
        assert!(note.contains("change 1"), "{note:?}");

        net.begin_role(Vec::new(), Some((1, deck("d1.example.com"))), &|| None)
            .await
            .expect("nor is the next one")
            .keep();
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// Scenario: an agent's policy has room for two rules and its role takes one. The deck's change 1 (`d1.example.com`), which fits, is queued for it behind a slow write, and its role is restarted under two other hosts, which leave change 1 no room. The restart is refused, and change 1 is written. (Review R16-1.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_wider_role_never_withdraws_a_queued_deck_change() {
        let recorder = Arc::new(Recorder::new(&[], &["r1.example.com"], Some(2)));
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let net = writer(&recorder, &["r1.example.com"]);
        let change = net.push_deck(1, deck("d1.example.com"), Some("d1.example.com"));
        until("the deck change is being written", || {
            !net.lock().writing.is_empty()
        })
        .await;
        let wider = vec!["r2.example.com".into(), "r3.example.com".into()];
        let restart = net.begin_role(wider, Some((1, deck("d1.example.com"))), &|| None);
        let refused = tokio::time::timeout(std::time::Duration::from_secs(10), restart)
            .await
            .expect("refused at once, not queued");
        assert!(refused.is_err(), "the role leaves change 1 no room");
        release.notify_one();
        assert_eq!(change.outcome().await, Some(Ok(())));
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        assert_eq!(recorder.in_force().role, ["r1.example.com"]);
    }

    /// Scenario: an agent whose policy takes two rules, its role one of them, is still starting when another agent's start queues the deck's change 1 for it, whose two hosts do not fit. A person allows `a1.example.com` for that agent meanwhile. The allow is taken, as change 1 will not be written, and once the agent is ready it has `a1.example.com` and its card says change 1 is missing. (Review of fix 5, nit 1.)
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_a_queued_deck_change_that_cannot_fit_takes_no_room() {
        let recorder = Arc::new(Recorder::new(&[], &["r1.example.com"], Some(2)));
        let net = Arc::new(NetState::default());
        net.set(
            Vec::new(),
            vec!["r1.example.com".into()],
            Some(Arc::clone(&recorder) as Arc<dyn NetworkPolicy>),
        );
        net.catch_up(1, &deck("d1.example.com,d2.example.com"));
        let allowed = net
            .allow_for_agent("a1.example.com", &|| None)
            .expect("it fits without change 1");
        net.start_writer();
        assert_eq!(allowed.outcome().await, Some(Ok(())));
        assert_eq!(recorder.in_force().agent, ["a1.example.com"]);
        assert!(net.note().unwrap_or_default().contains("change 1"));
    }

    /// Scenario: an agent's role takes both rules its policy has room for, and a deck allow being saved names `d1.example.com`, for which it has no room. Its role is restarted under the same hosts and under one of them; neither is refused for the deck allow, whose room they do not take. With the narrower role in force the deck allow fits, and an allow of `a1.example.com` for the agent alone, which would take its room, is refused. (Audit A11-3, review R16-1.)
    #[spec("substrate/net/007")]
    #[tokio::test]
    async fn net_007_only_a_change_that_takes_a_saved_allows_room_is_refused() {
        let started = ["r1.example.com", "r2.example.com"];
        let recorder = Arc::new(Recorder::new(&[], &started, Some(2)));
        let net = writer(&recorder, &started);
        let saving = || Some(deck("d1.example.com"));
        for role in [&started[..], &started[..1]] {
            net.begin_role(role.iter().map(|h| h.to_string()).collect(), None, &saving)
                .await
                .expect("it takes no room from the deck allow")
                .keep();
        }
        assert!(net.allow_for_agent("a1.example.com", &saving).is_err());
        assert!(net.allow_for_agent("a1.example.com", &|| None).is_ok());
    }

    /// Whether any write from the `from`th on let the agent reach `host`
    /// through the deck's list.
    fn deck_had(recorder: &Recorder, from: usize, host: &str) -> bool {
        recorder.written.lock().unwrap()[from..]
            .iter()
            .any(|written| written.deck.iter().any(|h| h == host))
    }

    fn written(recorder: &Recorder) -> usize {
        recorder.written.lock().unwrap().len()
    }

    async fn idle(net: &NetState) {
        until("the writer is idle", || {
            let inner = net.lock();
            inner.queue.is_empty()
                && inner.writing.is_empty()
                && inner.unconfirmed.is_none()
                && (inner.put_back.is_none() || inner.restarting)
        })
        .await;
    }

    /// Scenario: an agent's policy has room for two rules, its role takes one, and the deck's network names `gone.example.com`. Its role is restarted under no host, and while the restart is unsettled the person replaces the deck's list with two other sites, which fit the restart's role and not the agent's own. The restart is refused, or its put-back fails and the role is restarted again: either way the agent's own role is written with the sites both deck lists share, so `gone.example.com` is never written again, and the card says the deck's newest list is missing. The same holds when `gone.example.com` was a change the agent missed. (Review R19-1, audit A18-4.)
    #[spec("substrate/net/014")]
    #[tokio::test]
    async fn net_014_a_put_back_never_writes_a_site_taken_out_of_the_deck() {
        let gone = "gone.example.com";
        let newest = || deck("a.example.com,b.example.com");
        for put_back_fails in [false, true] {
            for missed in [false, true] {
                let what = format!("put-back fails: {put_back_fails}, missed first: {missed}");
                let before: &[&str] = if missed { &[] } else { &[gone] };
                let recorder = Arc::new(Recorder::new(before, &["r1.example.com"], Some(2)));
                let net = writer(&recorder, &["r1.example.com"]);
                if missed {
                    recorder.then(Step::Refuse("the control API is unavailable".into()));
                    let refused = net.push_deck(1, deck(gone), Some(gone)).outcome().await;
                    assert!(matches!(refused, Some(Err(_))), "{what}: {refused:?}");
                }
                let change = net
                    .begin_role(Vec::new(), Some((1, deck(gone))), &|| None)
                    .await
                    .expect("a narrowing restart goes ahead");
                let from = if put_back_fails {
                    recorder.then(Step::Refuse("the control API is unavailable".into()));
                    change.undo().await.expect_err("the put-back is refused");
                    let from = written(&recorder);
                    net.catch_up(2, &newest());
                    idle(&net).await;
                    net.begin_role(vec!["r1.example.com".into()], Some((2, newest())), &|| None)
                        .await
                        .unwrap_or_else(|why| panic!("{what}: its own role is refused: {why}"))
                        .keep();
                    from
                } else {
                    let from = written(&recorder);
                    net.catch_up(2, &newest());
                    idle(&net).await;
                    assert_eq!(
                        recorder.in_force().deck,
                        ["a.example.com", "b.example.com"],
                        "{what}"
                    );
                    change.undo().await.expect("the started role is put back");
                    from
                };
                assert_eq!(recorder.in_force().role, ["r1.example.com"], "{what}");
                assert!(!deck_had(&recorder, from, gone), "{what}: granted again");
                assert!(recorder.in_force().deck.is_empty(), "{what}");
                let note = net.note().unwrap_or_default();
                assert!(note.contains("change 2"), "{what}: {note:?}");
            }
        }
    }

    /// Scenario: an agent's policy has room for two rules and its role takes one; the deck's list names `gone.example.com`. The person replaces the deck's list by hand with two other sites, which do not fit beside the role. The agent loses `gone.example.com` at once, though it does not get the two, and the card says which change is missing. (Audit A18-4.)
    #[spec("substrate/net/014")]
    #[tokio::test]
    async fn net_014_a_deck_list_that_does_not_fit_still_takes_its_removals() {
        let recorder = Arc::new(Recorder::new(
            &["gone.example.com"],
            &["r1.example.com"],
            Some(2),
        ));
        let net = writer(&recorder, &["r1.example.com"]);
        net.catch_up(1, &deck("a.example.com,b.example.com"));
        until("change 1 is recorded as missing", || net.note().is_some()).await;
        idle(&net).await;
        assert!(
            recorder.in_force().deck.is_empty(),
            "{:?}",
            recorder.in_force()
        );
        assert!(!net.allow_list().contains(&"gone.example.com".to_string()));
        assert!(net.note().unwrap().contains("change 1"));
    }

    /// Scenario: an agent's policy has room for two rules and its role takes one. Change 1 of the deck's network names two sites, which do not fit, and a person allows `a1.example.com` for the agent. Made into one policy in either order, the two leave change 1 reported as missing; a later change 2, which fits, then clears that when it comes last and not when it comes first. (Review R20-3.)
    #[spec("substrate/net/014")]
    #[test]
    fn net_014_a_change_left_out_is_reported_whatever_follows_it() {
        let recorder = Recorder::new(&[], &["r1.example.com"], Some(2));
        let change = |revision: u64, hosts: &str| Op::Deck {
            revision,
            network: deck(hosts),
            host: None,
        };
        let allow = || Op::Agent("a1.example.com".into());
        let wide = || change(1, "d1.example.com,d2.example.com");
        let passed = |ops: &[Op]| {
            let mut inner = Inner::default();
            inner.in_force.role = vec!["r1.example.com".into()];
            inner.in_force.deck = Some(deck(""));
            inner.settled = inner.in_force.clone();
            NetState::target(&inner, Some(&recorder), ops)
                .passed
                .map(|missed| missed.revision)
        };
        assert_eq!(passed(&[wide()]), Some(1));
        assert_eq!(passed(&[allow(), wide()]), Some(1));
        assert_eq!(passed(&[wide(), allow()]), Some(1));
        assert_eq!(passed(&[wide(), change(2, "d1.example.com")]), None);
        assert_eq!(passed(&[change(2, "d1.example.com"), wide()]), None);
        assert_eq!(passed(&[allow()]), None);
    }

    /// Scenario: the person takes `kept.example.com` out of the deck's network; the cluster takes the change and its answer is lost. The deck writes the agent's network again from the settings as they stand, so the site stays out, the card's notes go, and no write puts the site back. (Review R19-2.)
    #[spec("substrate/net/014")]
    #[tokio::test(start_paused = true)]
    async fn net_014_a_removal_whose_reply_is_lost_is_not_undone() {
        let recorder = Arc::new(Recorder::new(&["kept.example.com"], &[], None));
        let net = writer(&recorder, &[]);
        recorder.then(Step::LoseReply);
        net.catch_up(1, &deck(""));
        until("the reply is lost", || net.lock().unconfirmed.is_some()).await;
        assert!(recorder.in_force().deck.is_empty(), "the cluster took it");
        idle(&net).await;
        assert!(written(&recorder) >= 2, "written again");
        assert!(!deck_had(&recorder, 0, "kept.example.com"), "granted again");
        assert!(recorder.in_force().deck.is_empty());
        assert_eq!(net.deck_revision(), 1);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// Scenario: a restart's role network is written and its answer is lost, so the restart is refused. The deck writes the agent's network again, from the role the running agent was started with, which goes back in force, and the note goes. (Review R19-7.)
    #[spec("substrate/net/012")]
    #[tokio::test(start_paused = true)]
    async fn net_012_a_restart_whose_reply_is_lost_leaves_the_started_role() {
        let recorder = Arc::new(Recorder::new(
            &["d1.example.com"],
            &["old.example.com"],
            None,
        ));
        let net = writer(&recorder, &["old.example.com"]);
        recorder.then(Step::LoseReply);
        assert!(
            net.begin_role(vec!["new.example.com".into()], None, &|| None)
                .await
                .is_err()
        );
        assert_eq!(recorder.in_force().role, ["new.example.com"]);
        idle(&net).await;
        assert_eq!(recorder.in_force().role, ["old.example.com"]);
        assert_eq!(recorder.in_force().deck, ["d1.example.com"]);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// Scenario: an agent's policy has room for two rules and its role takes one. Its role was restarted under no host, the restart was refused and its put-back failed. While the deck's change 1 (`d1.example.com`) is being written to it, a hand edit of the settings adds `d2.example.com`, which reaches it as a catch-up, and the person allows `d2.example.com` for that agent alone, which would leave its own role no room beside change 1 and is refused. Once the writer is done, its role is restarted under its own host and is not refused for the limit, and change 1 stays. (Audit A18-3.)
    #[spec("substrate/net/008")]
    #[tokio::test]
    async fn net_008_a_queued_settings_edit_never_wedges_the_agents_own_role() {
        let recorder = Arc::new(Recorder::new(&[], &["r1.example.com"], Some(2)));
        let net = writer(&recorder, &["r1.example.com"]);
        let change = net.begin_role(Vec::new(), None, &|| None).await.unwrap();
        recorder.then(Step::Refuse("the control API is unavailable".into()));
        change.undo().await.expect_err("the put-back is refused");

        let first = deck("d1.example.com");
        assert!(net.check(&first).is_ok());
        let release = Arc::new(tokio::sync::Notify::new());
        recorder.then(Step::Stall(Arc::clone(&release)));
        let allowed = net.push_deck(1, first, Some("d1.example.com"));
        until("change 1 is being written", || {
            !net.lock().writing.is_empty()
        })
        .await;
        let both = deck("d1.example.com,d2.example.com");
        net.catch_up(2, &both);
        let for_agent = net.allow_for_agent("d2.example.com", &|| None);
        release.notify_one();
        assert_eq!(allowed.outcome().await, Some(Ok(())));
        assert!(for_agent.is_err(), "it would take the room of change 1");
        idle(&net).await;
        net.begin_role(vec!["r1.example.com".into()], Some((2, both)), &|| None)
            .await
            .expect("its own role is never refused for the limit")
            .keep();
        let in_force = recorder.in_force();
        assert_eq!(in_force.role, ["r1.example.com"]);
        assert_eq!(in_force.deck, ["d1.example.com"], "change 1 stays");
        assert!(net.note().unwrap_or_default().contains("change 2"));
    }

    /// Scenario: an agent runs as Claude Code under the role's `old.example.com`. Its role is restarted as Codex under `new.example.com`, the restart is refused after its write, and the put-back fails: the cluster refuses it, or its answer is lost (Qodo 4897902694). Before the deck tries again, a site is allowed, for that agent or on the deck. The write that allows it also gives the agent its own role and credentials back, the card says nothing any more, and no later write brings the refused restart's back.
    #[spec("substrate/net/008")]
    #[tokio::test(start_paused = true)]
    async fn net_008_an_allow_after_a_failed_put_back_keeps_nothing_of_the_refused_restart() {
        use crate::event::AgentType;
        let settings = crate::substrate::settings::SubstrateSettings {
            anthropic_key_secret: Some("s/anthropic/api-key".into()),
            openai_key_secret: Some("s/openai/api-key".into()),
            ..Default::default()
        };
        let claude = Access::of(Some(&AgentType::ClaudeCode), &settings);
        let codex = Access::of(Some(&AgentType::Codex), &settings);
        assert_ne!(claude, codex);
        for (what, step, on_the_deck) in [
            ("refused", Step::Refuse("unavailable".into()), false),
            ("refused", Step::Refuse("unavailable".into()), true),
            ("lost", Step::LoseWrite, false),
            ("lost", Step::LoseWrite, true),
        ] {
            let what = format!("{what}, on the deck: {on_the_deck}");
            let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
            *recorder.access.lock().unwrap() = Some(claude.clone());
            let net = writer(&recorder, &["old.example.com"]);
            let change = net
                .begin_restart(
                    vec!["new.example.com".into()],
                    None,
                    Some(codex.clone()),
                    &|| None,
                )
                .await
                .expect("the restart's network is written");
            recorder.then(step);
            change.undo().await.expect_err("the put-back fails");
            assert_eq!(recorder.in_force().role, ["new.example.com"], "{what}");

            let deck = on_the_deck.then(|| deck("x.example.com"));
            net.allow("x.example.com", deck).await.expect("allowed");
            let as_started = |when: &str| {
                let now = recorder.in_force();
                assert_eq!(now.role, ["old.example.com"], "{what}, {when}");
                let access = recorder.access.lock().unwrap().clone();
                assert_eq!(access.as_ref(), Some(&claude), "{what}, {when}");
                assert!(now.rules().contains("x.example.com"), "{what}, {when}");
                assert!(net.note().is_none(), "{what}, {when}: {:?}", net.note());
                assert!(!net.allow_list().contains(&"new.example.com".to_string()));
            };
            as_started("once allowed");
            tokio::time::sleep(REWRITE_LAST * 3).await;
            as_started("later");
            net.close();
        }
    }

    /// Scenario: a refused restart's put-back is refused by the cluster, and nothing else is asked of the agent (Qodo 4897902694). The deck writes the network the agent was started with again by itself until the cluster takes it, and the card's note goes.
    #[spec("substrate/net/008")]
    #[tokio::test(start_paused = true)]
    async fn net_008_a_refused_put_back_is_tried_again() {
        let recorder = Arc::new(Recorder::new(&[], &["old.example.com"], None));
        let net = writer(&recorder, &["old.example.com"]);
        let change = net
            .begin_role(vec!["new.example.com".into()], None, &|| None)
            .await
            .unwrap();
        for _ in 0..3 {
            recorder.then(Step::Refuse("the control API is unavailable".into()));
        }
        change.undo().await.expect_err("the put-back is refused");
        assert!(net.note().is_some_and(|note| note.contains("put back")));
        tokio::time::sleep(REWRITE_LAST).await;
        assert_eq!(recorder.in_force().role, ["old.example.com"]);
        assert!(net.note().is_none(), "{:?}", net.note());
    }

    /// A small fixed-seed generator (xorshift), so a failing sequence runs
    /// again the same.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }

        fn one_in(&mut self, sides: u64) -> bool {
            self.roll(sides) == 0
        }
    }

    /// What the cluster does with the next write.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Next {
        Takes,
        Refuses,
        LosesReply,
    }

    /// One agent whose policy takes four rules, driven at random, and what
    /// was approved for it.
    struct Driven {
        dice: Dice,
        recorder: Arc<Recorder>,
        net: Arc<NetState>,
        /// The role the running agent was started with, and a restart's
        /// while it is not settled (or could not be put back).
        started: Vec<String>,
        restarted: Option<Vec<String>>,
        /// The deck's settings after each change, the first before any.
        decks: Vec<Vec<String>>,
        /// The hosts a checked deck allow was told were written, less those
        /// taken out of the deck's settings since.
        promised: Vec<String>,
        granted: Vec<String>,
        /// How many of the recorder's writes [`Self::settle`] has seen.
        seen: usize,
        done: Vec<String>,
    }

    impl Driven {
        fn new(seed: u64) -> Self {
            let started = ["r0.example.com", "r1.example.com", "r2.example.com"];
            let recorder = Arc::new(Recorder::new(&[], &started, Some(4)));
            Self {
                dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
                net: writer(&recorder, &started),
                recorder,
                started: started.iter().map(|h| h.to_string()).collect(),
                restarted: None,
                decks: vec![Vec::new()],
                promised: Vec::new(),
                granted: Vec::new(),
                seen: 0,
                done: vec![format!("seed {seed}")],
            }
        }

        fn newest(&self) -> (u64, NetworkSettings) {
            let revision = self.decks.len() - 1;
            (revision as u64, deck(&self.decks[revision].join(",")))
        }

        /// The next write is refused one time in eight, and as often taken
        /// with its answer lost.
        fn roll_cluster(&mut self) -> Next {
            match self.dice.roll(8) {
                0 => {
                    self.recorder.then(Step::Refuse("unavailable".into()));
                    Next::Refuses
                }
                1 => {
                    self.recorder.then(Step::LoseReply);
                    Next::LosesReply
                }
                _ => Next::Takes,
            }
        }

        /// Every queued write is done and confirmed, and what is in force is
        /// approved and fits.
        async fn settle(&mut self) {
            idle(&self.net).await;
            self.recorder.script.lock().unwrap().clear();
            let now = self.recorder.in_force();
            let done = &self.done;
            let newest = self.decks.last().unwrap();
            for written in &self.recorder.written.lock().unwrap()[self.seen..] {
                assert!(
                    written.deck.iter().all(|host| newest.contains(host)),
                    "{written:?} has a host the deck's newest settings {newest:?} do not, after \
                     {done:#?}"
                );
            }
            self.seen = written(&self.recorder);
            assert!(now.rules().len() <= 4, "{now:?} after {done:#?}");
            assert!(
                now.role == self.started || Some(&now.role) == self.restarted.as_ref(),
                "{now:?} is neither {:?} nor {:?} after {done:#?}",
                self.started,
                self.restarted
            );
            assert_eq!(now.agent, self.granted, "after {done:#?}");
            assert!(
                self.promised.iter().all(|host| now.deck.contains(host)),
                "{now:?} lost one of {:?} after {done:#?}",
                self.promised
            );
            assert!(
                now.deck == *newest || self.net.note().is_some(),
                "{now:?} lacks the newest deck change and the card does not say so, after {done:#?}"
            );
        }

        async fn allow_for_agent(&mut self) {
            let host = format!("a{}.example.com", self.dice.roll(3));
            let cluster = self.roll_cluster();
            let outcome = match self.net.allow_for_agent(&host, &|| None) {
                Ok(pending) => pending.outcome().await.unwrap(),
                Err(why) => Err(why),
            };
            self.done
                .push(format!("agent {host}, cluster {cluster:?}: {outcome:?}"));
            if outcome.is_ok() && !self.granted.contains(&host) {
                self.granted.push(host);
            }
            self.settle().await;
        }

        /// A deck allow checked against this agent, or any other change of
        /// the deck's settings (sites added, taken out or replaced), which
        /// only catches it up.
        async fn change_deck(&mut self) {
            let mut next = self.decks.last().unwrap().clone();
            let free: Vec<String> = (0..6)
                .map(|n| format!("d{n}.example.com"))
                .filter(|host| !next.contains(host))
                .collect();
            let checked = self.dice.one_in(2);
            if checked {
                next.push(free[self.dice.roll(free.len() as u64) as usize].clone());
                next.sort();
            } else {
                next = (0..6)
                    .map(|n| format!("d{n}.example.com"))
                    .filter(|_| self.dice.one_in(3))
                    .collect();
            }
            if next.len() > 4 {
                return;
            }
            let settings = deck(&next.join(","));
            if checked && self.net.check(&settings).is_err() {
                self.done.push(format!("deck {next:?}: refused"));
                return;
            }
            self.decks.push(next.clone());
            self.promised.retain(|host| next.contains(host));
            let revision = self.decks.len() as u64 - 1;
            let cluster = self.roll_cluster();
            if checked {
                let outcome = self
                    .net
                    .push_deck(revision, settings, next.last().map(String::as_str))
                    .outcome()
                    .await
                    .unwrap();
                self.done
                    .push(format!("deck {next:?}, cluster {cluster:?}: {outcome:?}"));
                assert!(
                    outcome.is_ok() || cluster != Next::Takes,
                    "it was checked: {:#?}",
                    self.done
                );
                if outcome.is_ok() {
                    self.promised = next;
                }
            } else {
                self.net.catch_up(revision, &settings);
                self.done
                    .push(format!("catch up {next:?}, cluster {cluster:?}"));
            }
            self.settle().await;
        }

        async fn restart(&mut self) {
            let role: Vec<String> = (0..4)
                .map(|n| format!("r{n}.example.com"))
                .filter(|_| self.dice.one_in(2))
                .collect();
            let narrower = role.iter().all(|h| self.started.contains(h));
            let cluster = self.roll_cluster();
            let begun = self
                .net
                .begin_role(role.clone(), Some(self.newest()), &|| None)
                .await;
            self.done.push(format!(
                "restart {role:?}, cluster {cluster:?}: {:?}",
                begun.as_ref().map(|_| ()).map_err(|why| why.clone())
            ));
            let change = match begun {
                Ok(change) => change,
                Err(_) => {
                    assert!(
                        cluster != Next::Takes || !narrower,
                        "a narrowing restart was refused: {:#?}",
                        self.done
                    );
                    return self.settle().await;
                }
            };
            self.restarted = Some(role.clone());
            self.settle().await;
            for _ in 0..self.dice.roll(3) {
                if self.dice.one_in(2) {
                    self.allow_for_agent().await;
                } else {
                    self.change_deck().await;
                }
            }
            if self.dice.one_in(2) {
                change.keep();
                self.done.push("kept".into());
                self.started = role;
                self.restarted = None;
            } else {
                let cluster = self.roll_cluster();
                let undone = change.undo().await;
                self.done
                    .push(format!("undo, cluster {cluster:?}: {undone:?}"));
                assert!(
                    undone.is_ok() || cluster != Next::Takes,
                    "a put-back was refused for the limit: {:#?}",
                    self.done
                );
                // One that failed is written again until it is confirmed,
                // and an allow asked for before that does not stop it.
                self.restarted = None;
                if undone.is_err() && self.dice.one_in(2) {
                    return self.allow_for_agent().await;
                }
            }
            self.settle().await;
        }
    }

    /// Scenario: one agent whose policy takes four rules gets 300 random sequences of allows for it alone, deck allows it was checked against, settings edits that add, take out and replace sites, and role restarts that go ahead or are refused, the cluster refusing one write in eight and losing its answer to another. After every step the policy written fits and holds the started (or the restart's) role and exactly the hosts allowed for the agent; no write holds a site the deck's newest settings do not name; a deck allow that answered success is withdrawn only by taking its site out of the settings; the card says so whenever the newest deck change is missing; and no restart under fewer hosts, and no put-back, is ever refused for the rule limit. (Review R16-1, R16-2, R19-1, R19-2, audit A18-3, A18-4.)
    #[spec("substrate/net/008")]
    #[tokio::test(start_paused = true)]
    async fn net_008_random_changes_at_the_rule_limit_never_wedge_a_restart() {
        for seed in 1..=300 {
            let mut agent = Driven::new(seed);
            for _ in 0..25 {
                match agent.dice.roll(3) {
                    0 => agent.allow_for_agent().await,
                    1 => agent.change_deck().await,
                    _ => agent.restart().await,
                }
            }
            agent.net.close();
        }
    }
}

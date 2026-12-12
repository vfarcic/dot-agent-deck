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
//! allow list now covers.
//!
//! One writer per agent (review R14-1, R14-3, R14-4, audit A13-1..A13-4).
//! Every change to an agent's network is a message on its queue: an allow
//! for it alone, the deck's settings at a revision, a restart's role
//! network and the put-back of a refused restart, a catch-up to the deck's
//! latest settings. One task ([`NetState::start_writer`]) takes them and is
//! what writes the agent's policy and records what is in force. It writes
//! from what is in force and the messages it took (a deck revision is
//! superseded by a newer one), checks the result against the policy's rule
//! limit, writes it, and only then records it (audit A10-3): a refused write
//! leaves in force what was there, and its messages are answered with why.
//!
//! The writer starts once the agent's host is ready (for Substrate, once the
//! start made its actor) and ends when its session ends; until it starts,
//! what is asked waits in the queue, and a pane that closes drops it. Its
//! writes go through the agent's [`NetworkPolicy`], which for Substrate
//! writes to the actor its start made and does not make one.
//!
//! A change asked for by a person or a restart is checked when it is asked
//! for, against what is in force, being written and queued (audit A13-2),
//! the deck change being saved (audit A11-3), and the role the running
//! agent was started with, which a refused restart puts back (review R14-3).
//!
//! What the deck asked for and could not put in force shows on the agent's
//! card ([`NetState::note`]): a deck change the agent missed, until a write of
//! that revision or a later one succeeds (audit A12-1, A13-3), and a refused
//! restart whose network could not be put back, while the role in force is
//! not the one the running agent was started with (audit A12-2, A13-4).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, oneshot};

use crate::agent_link::frame::NetBlocked;
use crate::agent_link::transport::BoxFuture;
use crate::agent_pty::BlockedView;
use crate::substrate::settings::NetworkSettings;

/// What one policy write changes: the hosts allowed for the agent alone
/// (the whole list, as it is to stand), and, when they changed, the deck's
/// network settings and the role's `network`. A `None` keeps what the
/// writer has in force.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyChange {
    pub agent: Vec<String>,
    pub deck: Option<NetworkSettings>,
    pub role: Option<Vec<String>>,
}

/// What rewrites the agent's egress policy (the actor's, through
/// Substrate's control API).
pub trait NetworkPolicy: Send + Sync {
    /// Whether `change` makes a policy Substrate takes, without writing it;
    /// `Err` names why not.
    fn check(&self, change: &PolicyChange) -> Result<(), String>;

    /// Write the policy `change` makes. It is checked first, and what the
    /// writer keeps in force changes only once the write succeeded, so a
    /// refusal changes nothing. Answers the host patterns the agent may now
    /// reach.
    fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, String>>;

    /// The deck's network settings the policy in force was written from,
    /// which a refused restart puts back (review R13-2).
    fn deck_in_force(&self) -> Option<NetworkSettings>;
}

/// The deck change being saved, if any, read while a change is checked
/// (audit A11-3).
pub type InFlight<'a> = &'a (dyn Fn() -> Option<NetworkSettings> + Sync);

/// Told, after a change was put in force or refused, the hosts the allow
/// list gained (none when it gained nothing), so the agent's host hears of
/// them and the clients show the agent again.
pub type Notifier = Arc<dyn Fn(Vec<String>) + Send + Sync>;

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
    /// A restart's role network, with the deck's settings it read.
    Role {
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
    },
    /// A refused restart: the role the running agent was started with, and
    /// the deck's settings it had before, when the restart wrote others.
    PutBack {
        role: Vec<String>,
        deck: Option<Restore>,
    },
}

impl Op {
    /// A restart's change and its put-back are written on their own, so a
    /// put-back restores only what that restart changed.
    fn alone(&self) -> bool {
        matches!(self, Op::Role { .. } | Op::PutBack { .. })
    }
}

/// The deck's settings a restart's write replaced: put back while the
/// revision it wrote (`written`) is still the one in force.
#[derive(Debug, Clone)]
struct Restore {
    written: u64,
    revision: u64,
    network: NetworkSettings,
}

struct Queued {
    op: Op,
    reply: Option<oneshot::Sender<Result<(), String>>>,
}

/// What in force and some messages make.
struct Target {
    agent: Vec<String>,
    role: Option<Vec<String>>,
    deck: Option<(u64, NetworkSettings)>,
    deck_hosts: Vec<String>,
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
    /// The role's `network` in force.
    role: Vec<String>,
    /// Hosts a person allowed for this agent alone, in force.
    agent: Vec<String>,
    blocked: BTreeMap<String, BlockedView>,
    /// The deck network revision whose settings are in force.
    deck_revision: u64,
    /// The role's `network` the running agent was started with.
    started_role: Vec<String>,
    queue: VecDeque<Queued>,
    /// The batch the writer is writing: taken off the queue and not in
    /// force yet, so a check counts it as it counts the queue.
    writing: Vec<Op>,
    closed: bool,
    /// What a put-back of the last restart's write restores of the deck.
    restore: Option<Restore>,
    /// The newest deck revision whose write failed, and why (audit A12-1):
    /// shown while the revision in force is older, which a put-back can
    /// make it again (audit A13-4).
    missed: Option<(u64, String)>,
    /// Why a refused restart's put-back failed (audit A12-2).
    put_back: Option<String>,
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
    restore: Option<Restore>,
    settled: bool,
}

impl RoleChange {
    /// The restart went ahead: the new network stays, and it is the one the
    /// running agent was started with.
    pub fn keep(mut self) {
        self.settled = true;
        let mut inner = self.net.lock();
        inner.started_role = inner.role.clone();
        inner.put_back = None;
    }

    /// The restart was refused: the role the running agent was started with
    /// is written again, and the deck's settings it had when the restart
    /// wrote others (review R13-2). A write that fails leaves the restart's
    /// network in force; the card says so ([`NetState::note`]) and the
    /// reason is answered.
    pub async fn undo(mut self) -> Result<(), String> {
        self.settled = true;
        match self.net.put_back(self.restore.take()).outcome().await {
            Some(outcome) => outcome,
            // The pane closed: nothing runs under the network to put back.
            None => Ok(()),
        }
    }
}

impl Drop for RoleChange {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.net.put_back(self.restore.take());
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
            inner.started_role = role.clone();
            inner.role = role;
        }
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// What is told of each change ([`Notifier`]).
    pub fn set_notifier(&self, notifier: Notifier) {
        *self.notifier.lock().unwrap_or_else(|e| e.into_inner()) = Some(notifier);
    }

    fn notify(&self, added: Vec<String>) {
        let notifier = self
            .notifier
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notifier) = notifier {
            notifier(added);
        }
    }

    /// The deck network revision whose settings are in force.
    pub fn deck_revision(&self) -> u64 {
        self.lock().deck_revision
    }

    /// The placement read the deck's settings at or after `revision`.
    pub fn note_deck_revision(&self, revision: u64) {
        let mut inner = self.lock();
        inner.deck_revision = inner.deck_revision.max(revision);
    }

    /// The list a start hands the host: what the policy grants.
    pub fn allow_list(&self) -> Vec<String> {
        Self::list(&self.lock())
    }

    fn list(inner: &Inner) -> Vec<String> {
        let mut list: Vec<String> = inner
            .base
            .iter()
            .chain(&inner.role)
            .chain(&inner.agent)
            .cloned()
            .collect();
        list.sort();
        list.dedup();
        list
    }

    /// The hosts allowed for this agent alone.
    pub fn agent_hosts(&self) -> Vec<String> {
        self.lock().agent.clone()
    }

    /// The host's table, less what the allow list covers. Answers whether
    /// what the clients show changed.
    pub fn set_blocked(&self, table: NetBlocked) -> bool {
        let mut inner = self.lock();
        let allow = Self::list(&inner);
        let next: BTreeMap<String, BlockedView> = table
            .hosts
            .into_iter()
            // A name that is not a DNS name is not shown: the host reads
            // names from answers the agent's network gave.
            .filter(|h| is_dns_name(&h.name))
            .filter(|h| !crate::substrate::egress::allowed_by(&allow, &h.name))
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
            .filter(|_| inner.role != inner.started_role)
            .map(|why| {
                format!(
                    "A restart was refused, and the network this agent was started with could \
                     not be put back ({why}): it may reach what the refused restart's role \
                     names until its role is restarted again."
                )
            });
        let missed = inner
            .missed
            .as_ref()
            .filter(|(revision, _)| *revision > inner.deck_revision)
            .map(|(revision, why)| {
                format!(
                    "The deck's network changed (change {revision}) and this agent's network \
                     was not updated ({why}). The deck tries again when a site is next allowed \
                     on the deck, when another agent starts and when this agent restarts; allow \
                     a host for this agent to reach it now."
                )
            });
        match (put_back, missed) {
            (None, None) => None,
            (Some(one), None) | (None, Some(one)) => Some(one),
            (Some(first), Some(second)) => Some(format!("{first} {second}")),
        }
    }

    /// Whether the deck's network settings `deck` make a policy this agent's
    /// writer takes, with what is in force and queued for it; nothing is
    /// written or queued. The preflight of a deck allow, before the settings
    /// are saved. An agent with no writer always fits.
    pub fn check(&self, deck: &NetworkSettings) -> Result<(), String> {
        let Some(policy) = self.policy() else {
            return Ok(());
        };
        let candidate = Op::Deck {
            revision: u64::MAX,
            network: deck.clone(),
            host: None,
        };
        Self::fits(&self.lock(), policy.as_ref(), Some(&candidate), None)
    }

    /// Whether what is in force, the messages queued and `extra` make a
    /// policy the writer takes, with the role the running agent was started
    /// with as well as the one they put in force, and with the deck change
    /// being saved (`in_flight`) as well as the deck settings they put in
    /// force.
    fn fits(
        inner: &Inner,
        policy: &dyn NetworkPolicy,
        extra: Option<&Op>,
        in_flight: Option<&NetworkSettings>,
    ) -> Result<(), String> {
        let target = Self::target(inner, Self::pending(inner).chain(extra));
        let role = target.role.as_ref().unwrap_or(&inner.role);
        let mut roles = vec![target.role.clone()];
        if *role != inner.started_role {
            roles.push(Some(inner.started_role.clone()));
        }
        let mut decks = vec![target.deck.map(|(_, network)| network)];
        if let Some(network) = in_flight {
            decks.push(Some(network.clone()));
        }
        for role in &roles {
            for deck in &decks {
                policy.check(&PolicyChange {
                    agent: target.agent.clone(),
                    deck: deck.clone(),
                    role: role.clone(),
                })?;
            }
        }
        Ok(())
    }

    /// What is not in force yet, in order: the batch being written, then
    /// the queue.
    fn pending(inner: &Inner) -> impl Iterator<Item = &Op> {
        inner
            .writing
            .iter()
            .chain(inner.queue.iter().map(|q| &q.op))
    }

    /// What in force and `ops`, in order, make: a deck revision older than
    /// the newest seen is superseded, and a put-back's deck settings apply
    /// only while the revision its restart wrote is still the newest.
    fn target<'a>(inner: &Inner, ops: impl IntoIterator<Item = &'a Op>) -> Target {
        let mut target = Target {
            agent: inner.agent.clone(),
            role: None,
            deck: None,
            deck_hosts: Vec::new(),
        };
        let mut revision = inner.deck_revision;
        let mut deck = |target: &mut Target, at: u64, network: &NetworkSettings| {
            if at >= revision {
                revision = at;
                target.deck = Some((at, network.clone()));
            }
        };
        for op in ops {
            match op {
                Op::Agent(host) => {
                    if !target.agent.contains(host) {
                        target.agent.push(host.clone());
                    }
                }
                Op::Deck {
                    revision: at,
                    network,
                    host,
                } => {
                    deck(&mut target, *at, network);
                    target.deck_hosts.extend(host.clone());
                }
                Op::Role { role, deck: read } => {
                    target.role = Some(role.clone());
                    if let Some((at, network)) = read {
                        deck(&mut target, *at, network);
                    }
                }
                Op::PutBack { role, deck: before } => {
                    target.role = Some(role.clone());
                    if let Some(before) = before {
                        let newest = target.deck.as_ref().map_or(inner.deck_revision, |d| d.0);
                        if newest == before.written {
                            target.deck = Some((before.revision, before.network.clone()));
                        }
                    }
                }
            }
        }
        target
    }

    /// `target` is in force: written, with `granted` the list the writer
    /// answered, or with no writer.
    fn put_in_force(inner: &mut Inner, target: Target, granted: Option<Vec<String>>) {
        inner.agent = target.agent;
        if let Some(role) = target.role {
            inner.role = role;
        }
        if let Some((revision, _)) = target.deck {
            inner.deck_revision = revision;
        }
        match granted {
            Some(list) => inner.base = list,
            None => {
                for host in target.deck_hosts {
                    if !inner.base.contains(&host) {
                        inner.base.push(host);
                    }
                }
            }
        }
        if inner.role == inner.started_role {
            inner.put_back = None;
        }
        let allow = Self::list(inner);
        inner
            .blocked
            .retain(|name, _| !crate::substrate::egress::allowed_by(&allow, name));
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
        let Some(policy) = policy else {
            let before = Self::list(&inner);
            let target = Self::target(&inner, [&op]);
            Self::put_in_force(&mut inner, target, None);
            let added = added(&before, &Self::list(&inner));
            drop(inner);
            self.notify(added);
            return Ok(Pending::settled(Ok(())));
        };
        if let Some(in_flight) = in_flight {
            Self::fits(&inner, policy.as_ref(), Some(&op), in_flight().as_ref())?;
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
            inner.deck_revision < revision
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
    /// are in force or queued). Checked first ([`Self::fits`]); then written
    /// on its own, and answered once it is. Answers the change, which the
    /// restart keeps or undoes.
    pub async fn begin_role(
        self: &Arc<Self>,
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
        in_flight: InFlight<'_>,
    ) -> Result<RoleChange, String> {
        let pending = self.submit(Op::Role { role, deck }, Some(in_flight))?;
        match pending.outcome().await {
            Some(Ok(())) => Ok(RoleChange {
                net: Arc::clone(self),
                restore: self.lock().restore.take(),
                settled: false,
            }),
            Some(Err(why)) => Err(why),
            None => Err(CLOSED.to_string()),
        }
    }

    /// Queue the put-back of a refused restart ([`RoleChange::undo`]).
    fn put_back(&self, deck: Option<Restore>) -> Pending {
        let role = self.lock().started_role.clone();
        self.submit(Op::PutBack { role, deck }, None)
            .unwrap_or_else(|why| Pending::settled(Err(why)))
    }

    /// Start the writer, on the runtime this is called on: the agent's host
    /// is ready. It runs until [`Self::close`].
    pub fn start_writer(self: &Arc<Self>) {
        tokio::spawn(Arc::clone(self).write_loop());
    }

    async fn write_loop(self: Arc<Self>) {
        loop {
            let batch = loop {
                let woken = self.wake.notified();
                {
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
                }
                woken.await;
            };
            if !self.write(batch).await {
                return;
            }
        }
    }

    /// Write what in force and `batch` make, and record the outcome.
    /// Answers `false` when the session ended meanwhile.
    async fn write(&self, batch: Vec<Queued>) -> bool {
        let policy = self.policy();
        let (target, change, restore, before) = {
            let inner = self.lock();
            let target = Self::target(&inner, batch.iter().map(|q| &q.op));
            let restore = match (&batch[0].op, &target.deck, &policy) {
                (Op::Role { .. }, Some((written, _)), Some(policy)) => {
                    policy.deck_in_force().map(|network| Restore {
                        written: *written,
                        revision: inner.deck_revision,
                        network,
                    })
                }
                _ => None,
            };
            let change = PolicyChange {
                agent: target.agent.clone(),
                deck: target.deck.as_ref().map(|(_, network)| network.clone()),
                role: target.role.clone(),
            };
            (target, change, restore, Self::list(&inner))
        };
        let written = match &policy {
            None => Ok(None),
            Some(policy) => {
                let closing = self.closing.notified();
                tokio::pin!(closing);
                closing.as_mut().enable();
                if self.lock().closed {
                    return false;
                }
                tokio::select! {
                    written = policy.apply(change) => written.map(Some),
                    () = &mut closing => return false,
                }
            }
        };
        let (outcome, added) = {
            let mut inner = self.lock();
            inner.writing.clear();
            match written {
                Ok(granted) => {
                    if matches!(batch[0].op, Op::Role { .. }) {
                        inner.restore = restore;
                    }
                    Self::put_in_force(&mut inner, target, granted);
                    (Ok(()), added(&before, &Self::list(&inner)))
                }
                Err(why) => {
                    for queued in &batch {
                        match &queued.op {
                            Op::Deck { revision, .. }
                                if *revision > inner.deck_revision
                                    && inner.missed.as_ref().is_none_or(|(m, _)| m <= revision) =>
                            {
                                inner.missed = Some((*revision, why.clone()));
                            }
                            Op::PutBack { .. } => inner.put_back = Some(why.clone()),
                            _ => {}
                        }
                    }
                    (Err(why), Vec::new())
                }
            }
        };
        for queued in batch {
            if let Some(reply) = queued.reply {
                let _ = reply.send(outcome.clone());
            }
        }
        self.notify(added);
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
        let previous = self.lock().role.clone();
        let revision = self.deck_revision();
        self.begin_role(role, deck.map(|deck| (revision, deck)), &|| None)
            .await?
            .keep();
        Ok(previous)
    }
}

/// The entries of `after` that `before` does not have.
fn added(before: &[String], after: &[String]) -> Vec<String> {
    after
        .iter()
        .filter(|host| !before.contains(host))
        .cloned()
        .collect()
}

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

    /// What a [`Recorder`]'s next write does instead of being written.
    #[derive(Debug)]
    pub enum Step {
        /// Written, as with no step.
        Write,
        /// Refused with this reason.
        Refuse(String),
        /// Waits until the notify is notified, then is written.
        Stall(Arc<tokio::sync::Notify>),
    }

    /// A [`NetworkPolicy`] that writes to memory. Its rule count is the
    /// deck's, the role's and the agent's hosts added up. Its writes take
    /// the [`Step`]s in `script` in turn, and are written once it is empty.
    #[derive(Debug, Default)]
    pub struct Recorder {
        pub limit: Option<usize>,
        pub in_force: Mutex<InForce>,
        pub writes: Mutex<Vec<PolicyChange>>,
        pub script: Mutex<std::collections::VecDeque<Step>>,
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
                script: Mutex::new(std::collections::VecDeque::new()),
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
            let rules = next.deck.len() + next.role.len() + next.agent.len();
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

        fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, String>> {
            Box::pin(async move {
                let step = self.script.lock().unwrap().pop_front();
                match step {
                    Some(Step::Refuse(why)) => return Err(why),
                    Some(Step::Stall(release)) => release.notified().await,
                    Some(Step::Write) | None => {}
                }
                let next = self.candidate(&change)?;
                self.writes.lock().unwrap().push(change);
                let granted: Vec<String> = next.deck.iter().chain(&next.role).cloned().collect();
                *self.in_force.lock().unwrap() = next;
                Ok(granted)
            })
        }

        fn deck_in_force(&self) -> Option<NetworkSettings> {
            Some(NetworkSettings {
                allow: Some(self.in_force().deck.join(",")),
                defaults: None,
            })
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

        fn apply(&self, change: PolicyChange) -> BoxFuture<'_, Result<Vec<String>, String>> {
            Box::pin(async move {
                self.writes.lock().unwrap().push(change.clone());
                match &self.refusal {
                    Some(why) => Err(why.clone()),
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
}

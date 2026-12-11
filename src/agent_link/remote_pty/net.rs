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
//! Audit A10-3: a change is written to the policy first and recorded only
//! once the write succeeded, so a refused allow (a list past Substrate's rule
//! limit, a control API that said no) leaves the host blocked on the card and
//! the grants as they were.
//!
//! Audit A11-2/A12-3, review R13-1: the deck's network settings reach an
//! agent in the order the deck saved them, by revision
//! ([`crate::substrate::deck_network::DeckNetwork`]): a write of an older
//! revision than the one in force is dropped. The order is kept here, per
//! agent, so nothing deck-wide is held while an agent's policy is written.
//! Audit A11-3: a deck allow's settings, checked against this agent before
//! they were saved, are reserved ([`NetState::reserve`]) until they are
//! written, so no other write takes the room they were checked for.
//!
//! Audit A12-1, A12-2: what the deck asked for and could not put in force is
//! shown on the agent's card ([`NetState::note`]): a deck change the agent
//! missed (tried again at the deck's next change, the next start and the
//! agent's restart), or a refused restart whose network could not be put
//! back.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

/// One agent's network, as the daemon keeps it.
#[derive(Default)]
pub struct NetState {
    inner: Mutex<Inner>,
    policy: Mutex<Option<Arc<dyn NetworkPolicy>>>,
    /// One change at a time, from its policy write to its record, so two
    /// allows at once cannot each write a list without the other's host.
    /// Per agent: a slow write holds up only this agent's next one.
    writes: Arc<tokio::sync::Mutex<()>>,
    /// A catch-up to the deck's latest network is under way
    /// ([`Self::begin_catch_up`]).
    catching_up: AtomicBool,
}

#[derive(Default)]
struct Inner {
    /// The list the policy in force was written from (with a writer), or
    /// the hosts allowed on the deck since (without one).
    base: Vec<String>,
    /// The role's `network` in force.
    role: Vec<String>,
    /// Hosts a person allowed for this agent alone.
    agent: Vec<String>,
    blocked: BTreeMap<String, BlockedView>,
    /// The deck network revision whose settings are in force, at least.
    deck_revision: u64,
    /// A deck allow's settings, checked against this agent before they were
    /// saved and not written yet (audit A11-3).
    reserved: Option<NetworkSettings>,
    /// The agent's hosts and role `network` a write under way puts in force.
    writing: Option<(Vec<String>, Option<Vec<String>>)>,
    /// Why the deck's latest network is not in force (audit A12-1).
    missed_deck: Option<String>,
    /// Why a refused restart's network is still in force (audit A12-2).
    not_put_back: Option<String>,
}

impl std::fmt::Debug for NetState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetState").finish_non_exhaustive()
    }
}

/// Clears [`Inner::writing`] when its write ends, however it ends.
struct Writing<'a>(&'a NetState);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.0.lock().writing = None;
    }
}

/// A restart's role network, written and not yet settled
/// ([`NetState::begin_role`]): no other write reaches the agent until it is
/// kept ([`Self::keep`]) or undone ([`Self::undo`]).
pub struct RoleChange {
    net: Arc<NetState>,
    _write: tokio::sync::OwnedMutexGuard<()>,
    undo: Undo,
}

/// What [`RoleChange::undo`] puts back.
struct Undo {
    role: Vec<String>,
    /// The deck's settings in force before, when the change wrote new ones.
    deck: Option<NetworkSettings>,
    deck_revision: u64,
    blocked: BTreeMap<String, BlockedView>,
}

impl RoleChange {
    /// The restart went ahead: the new network stays.
    pub fn keep(self) {}

    /// The restart was refused: the policy the running agent was started
    /// with is written again, its deck settings included (review R13-2). A
    /// write that fails leaves the new network in force; the card says so
    /// ([`NetState::note`]) and the reason is answered.
    pub async fn undo(self) -> Result<(), String> {
        let net = &self.net;
        let undo = self.undo;
        let granted = match net.policy() {
            Some(policy) => match policy
                .apply(PolicyChange {
                    agent: net.agent_hosts(),
                    deck: undo.deck.clone(),
                    role: Some(undo.role.clone()),
                })
                .await
            {
                Ok(list) => Some(list),
                Err(why) => {
                    net.lock().not_put_back = Some(format!(
                        "A restart was refused, and the network this agent was started with \
                         could not be put back ({why}): it may reach what the refused restart's \
                         role names until its role is restarted again."
                    ));
                    return Err(why);
                }
            },
            None => None,
        };
        let mut inner = net.lock();
        if let Some(list) = granted {
            inner.base = list;
        }
        inner.role = undo.role;
        inner.deck_revision = undo.deck_revision;
        for (host, view) in undo.blocked {
            inner.blocked.entry(host).or_insert(view);
        }
        Ok(())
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
            inner.role = role;
        }
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// The deck network revision whose settings are in force, at least.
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
        let inner = self.lock();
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
        let allow = self.allow_list();
        let mut inner = self.lock();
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
        match (&inner.not_put_back, &inner.missed_deck) {
            (None, None) => None,
            (Some(one), None) | (None, Some(one)) => Some(one.clone()),
            (Some(first), Some(second)) => Some(format!("{first} {second}")),
        }
    }

    /// Whether the deck's network settings `deck` still make a policy this
    /// agent's writer takes, with the agent's own hosts and its role's
    /// (those of a write under way, when there is one); nothing is written.
    /// An agent with no writer always fits.
    pub fn check(&self, deck: &NetworkSettings) -> Result<(), String> {
        let Some(policy) = self.policy() else {
            return Ok(());
        };
        let inner = self.lock();
        Self::check_deck_locked(&inner, policy.as_ref(), deck)
    }

    fn check_deck_locked(
        inner: &Inner,
        policy: &dyn NetworkPolicy,
        deck: &NetworkSettings,
    ) -> Result<(), String> {
        let (agent, role) = match &inner.writing {
            Some((agent, role)) => (agent.clone(), role.clone()),
            None => (inner.agent.clone(), None),
        };
        policy.check(&PolicyChange {
            agent,
            deck: Some(deck.clone()),
            role,
        })
    }

    /// Audit A11-3: [`Self::check`], and when `deck` fits, it is reserved
    /// until a deck write settles it ([`Self::release`]): a write for the
    /// agent alone, or of its role's network, that would leave no room for it
    /// is refused meanwhile.
    pub fn reserve(&self, deck: &NetworkSettings) -> Result<(), String> {
        let Some(policy) = self.policy() else {
            return Ok(());
        };
        let mut inner = self.lock();
        Self::check_deck_locked(&inner, policy.as_ref(), deck)?;
        inner.reserved = Some(deck.clone());
        Ok(())
    }

    /// The reservation of `deck` is settled: written, refused, or not saved.
    pub fn release(&self, deck: &NetworkSettings) {
        let mut inner = self.lock();
        if inner.reserved.as_ref() == Some(deck) {
            inner.reserved = None;
        }
    }

    /// `change` is about to be written: refused when it leaves no room for
    /// the deck settings reserved ([`Self::reserve`]) (unless it writes
    /// those settings), and otherwise counted by a reservation made while it
    /// is written.
    fn begin(
        &self,
        policy: &dyn NetworkPolicy,
        change: &PolicyChange,
    ) -> Result<Writing<'_>, String> {
        let mut inner = self.lock();
        if let Some(reserved) = inner.reserved.clone()
            && change.deck.as_ref() != Some(&reserved)
        {
            policy
                .check(&PolicyChange {
                    deck: Some(reserved),
                    ..change.clone()
                })
                .map_err(|why| {
                    format!("{why}, counting the deck's network change being written to this agent")
                })?;
        }
        inner.writing = Some((change.agent.clone(), change.role.clone()));
        Ok(Writing(self))
    }

    /// Write `change` through [`Self::begin`].
    async fn write(
        &self,
        policy: &dyn NetworkPolicy,
        change: PolicyChange,
    ) -> Result<Vec<String>, String> {
        let writing = self.begin(policy, &change)?;
        let applied = policy.apply(change).await;
        drop(writing);
        applied
    }

    /// Clear the blocked names the allow list now covers.
    fn forget_allowed(&self) {
        let allow = self.allow_list();
        self.lock()
            .blocked
            .retain(|name, _| !crate::substrate::egress::allowed_by(&allow, name));
    }

    /// A deck write of revision `revision` failed with `why`.
    fn missed(&self, revision: u64, why: &str) {
        self.lock().missed_deck = Some(format!(
            "The deck's network changed (change {revision}) and this agent's network was not \
             updated ({why}). The deck tries again at its next network change, the next agent \
             start and this agent's restart; allow a host for this agent to reach it now."
        ));
    }

    /// Allow `host` (a validated pattern): for this agent alone (no `deck`),
    /// or for the deck, whose network settings are now `deck`. The policy is
    /// written first; only once it was are the grant recorded and the
    /// blocked names it covers cleared. Answers why the policy was not
    /// written, having changed nothing.
    pub async fn allow(&self, host: &str, deck: Option<NetworkSettings>) -> Result<(), String> {
        let revision = self.deck_revision();
        self.allow_at(host, deck.map(|deck| (revision, deck))).await
    }

    /// [`Self::allow`] for the deck, with the revision `deck` was saved at
    /// (audit A11-2): a revision older than the one in force is dropped, as
    /// newer settings are in force already.
    pub async fn allow_at(
        &self,
        host: &str,
        deck: Option<(u64, NetworkSettings)>,
    ) -> Result<(), String> {
        let _write = self.writes.lock().await;
        let for_agent = deck.is_none();
        if let Some((revision, network)) = &deck
            && *revision < self.deck_revision()
        {
            self.release(network);
            self.forget_allowed();
            return Ok(());
        }
        let mut agent = self.agent_hosts();
        if for_agent && !agent.iter().any(|h| h == host) {
            agent.push(host.to_string());
        }
        let granted = match self.policy() {
            Some(policy) => {
                let change = PolicyChange {
                    agent: agent.clone(),
                    deck: deck.as_ref().map(|(_, network)| network.clone()),
                    role: None,
                };
                let applied = self.write(policy.as_ref(), change).await;
                if let Some((revision, network)) = &deck {
                    self.release(network);
                    if let Err(why) = &applied {
                        self.missed(*revision, why);
                    }
                }
                Some(applied?)
            }
            None => None,
        };
        let mut inner = self.lock();
        inner.agent = agent;
        match granted {
            Some(list) => inner.base = list,
            None if !for_agent && !inner.base.iter().any(|h| h == host) => {
                inner.base.push(host.to_string());
            }
            None => {}
        }
        if let Some((revision, _)) = deck {
            inner.deck_revision = inner.deck_revision.max(revision);
            inner.missed_deck = None;
        }
        let pattern = [host.to_string()];
        inner
            .blocked
            .retain(|name, _| !crate::substrate::egress::allowed_by(&pattern, name));
        Ok(())
    }

    /// Audit A10-2: put the role's newly approved `network` in force (a
    /// restart on the same host), with the deck's network settings `deck`
    /// when they were read again. The policy is rewritten from it and the
    /// agent's own hosts, so a host the role no longer names is withdrawn
    /// and a new one added; a refused write leaves the old list in force and
    /// answers why. Answers the role's `network` it replaced.
    pub async fn set_role(
        &self,
        role: Vec<String>,
        deck: Option<NetworkSettings>,
    ) -> Result<Vec<String>, String> {
        let revision = self.deck_revision();
        let (_write, undo) = self
            .write_role(role, deck.map(|deck| (revision, deck)))
            .await?;
        Ok(undo.role)
    }

    /// Review R12-1, R13-2: [`Self::set_role`] for a restart, with the
    /// revision `deck` was read at (dropped when newer settings are in
    /// force). Answers the change, which holds this agent's writes until the
    /// restart keeps or undoes it.
    pub async fn begin_role(
        self: &Arc<Self>,
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
    ) -> Result<RoleChange, String> {
        let (write, undo) = self.write_role(role, deck).await?;
        Ok(RoleChange {
            net: Arc::clone(self),
            _write: write,
            undo,
        })
    }

    async fn write_role(
        &self,
        role: Vec<String>,
        deck: Option<(u64, NetworkSettings)>,
    ) -> Result<(tokio::sync::OwnedMutexGuard<()>, Undo), String> {
        let write = Arc::clone(&self.writes).lock_owned().await;
        let deck = deck.filter(|(revision, _)| *revision >= self.deck_revision());
        let policy = self.policy();
        let (deck_revision, blocked) = {
            let inner = self.lock();
            (inner.deck_revision, inner.blocked.clone())
        };
        let previous_deck = match (&deck, &policy) {
            (Some(_), Some(policy)) => policy.deck_in_force(),
            _ => None,
        };
        let granted = match &policy {
            Some(policy) => {
                let change = PolicyChange {
                    agent: self.agent_hosts(),
                    deck: deck.as_ref().map(|(_, network)| network.clone()),
                    role: Some(role.clone()),
                };
                let applied = self.write(policy.as_ref(), change).await;
                Some(applied?)
            }
            None => None,
        };
        let previous = {
            let mut inner = self.lock();
            if let Some(list) = granted {
                inner.base = list;
            }
            if let Some((revision, _)) = &deck {
                inner.deck_revision = inner.deck_revision.max(*revision);
                inner.missed_deck = None;
            }
            inner.not_put_back = None;
            std::mem::replace(&mut inner.role, role)
        };
        self.forget_allowed();
        Ok((
            write,
            Undo {
                role: previous,
                deck: previous_deck,
                deck_revision,
                blocked,
            },
        ))
    }

    /// Audit A11-2: put the deck's network settings `deck`, saved at
    /// `revision`, in force: a catch-up of an agent whose placement read
    /// older ones, or that missed a deck change. The policy is rewritten from
    /// them, the role's `network` and the agent's own hosts; a refused write
    /// changes nothing, is shown on the card, and answers why. Settings no
    /// newer than the ones in force are dropped. An agent with no writer
    /// keeps what it has.
    pub async fn set_deck(&self, revision: u64, deck: NetworkSettings) -> Result<(), String> {
        let _write = self.writes.lock().await;
        if revision <= self.deck_revision() {
            return Ok(());
        }
        let Some(policy) = self.policy() else {
            self.note_deck_revision(revision);
            return Ok(());
        };
        let change = PolicyChange {
            agent: self.agent_hosts(),
            deck: Some(deck),
            role: None,
        };
        let applied = self.write(policy.as_ref(), change).await;
        let granted = applied.inspect_err(|why| self.missed(revision, why))?;
        {
            let mut inner = self.lock();
            inner.base = granted;
            inner.deck_revision = inner.deck_revision.max(revision);
            inner.missed_deck = None;
        }
        self.forget_allowed();
        Ok(())
    }

    /// Whether a catch-up may start: `false` while one is under way. The
    /// one that starts calls [`Self::end_catch_up`] when it ends.
    pub fn begin_catch_up(&self) -> bool {
        !self.catching_up.swap(true, Ordering::SeqCst)
    }

    /// The catch-up [`Self::begin_catch_up`] let start ended.
    pub fn end_catch_up(&self) {
        self.catching_up.store(false, Ordering::SeqCst);
    }

    /// The policy writer, when this agent has one (an actor's).
    pub fn policy(&self) -> Option<Arc<dyn NetworkPolicy>> {
        self.policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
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

    /// A launch in an actor over [`NoHost`], whose policy `recorder` writes,
    /// started from the deck's `deck` and the role's `role`.
    pub fn launch(
        recorder: &Arc<Recorder>,
        deck: &[&str],
        role: &[&str],
    ) -> crate::agent_link::remote_pty::RemoteLaunch {
        let base: Vec<String> = deck.iter().chain(role).map(|h| h.to_string()).collect();
        crate::agent_link::remote_pty::RemoteLaunch::new(
            Arc::new(NoHost),
            false,
            None,
            Box::new(|| {}),
        )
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
        fn check(&self, change: &PolicyChange) -> Result<(), String> {
            self.writes.lock().unwrap().push(change.clone());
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
        let net = NetState::default();
        net.set(
            vec!["github.com".into()],
            Vec::new(),
            Some(refusing.clone() as Arc<dyn NetworkPolicy>),
        );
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
        let net = NetState::default();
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
        let direct = NetState::default();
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

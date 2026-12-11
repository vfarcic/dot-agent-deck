//! PRD #2662 M5a: what a remote agent may reach on the network, and the
//! names its host reported its network refused.
//!
//! The allow list a start gives the host ([`NetState::allow_list`]) is the
//! one its actor's egress policy was written from, plus the hosts a person
//! allowed for this agent since ([`NetState::allow`]). The blocked names are
//! the host's last table ([`crate::agent_link::frame::Frame::NetBlocked`]),
//! less every name the allow list now covers, so an allowed host leaves the
//! agent's card at once rather than at the host's next report.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::agent_link::frame::NetBlocked;
use crate::agent_link::transport::BoxFuture;
use crate::agent_pty::BlockedView;

/// What rewrites the agent's egress policy (the actor's, through
/// Substrate's control API) after a person allowed a host.
pub trait NetworkPolicy: Send + Sync {
    /// Write the policy with `agent` (every host allowed for this agent
    /// alone) and, when `deck` is given, the deck's network settings as they
    /// now stand in place of those the start read.
    fn apply(
        &self,
        agent: Vec<String>,
        deck: Option<crate::substrate::settings::NetworkSettings>,
    ) -> BoxFuture<'_, Result<(), String>>;
}

/// One agent's network, as the daemon keeps it.
#[derive(Default)]
pub struct NetState {
    inner: Mutex<Inner>,
    policy: Mutex<Option<Arc<dyn NetworkPolicy>>>,
}

#[derive(Default)]
struct Inner {
    /// The list the start's policy was written from.
    base: Vec<String>,
    /// Hosts a person allowed for this agent since.
    agent: Vec<String>,
    blocked: BTreeMap<String, BlockedView>,
}

impl std::fmt::Debug for NetState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetState").finish_non_exhaustive()
    }
}

impl NetState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The start's list, and what writes the policy.
    pub fn set(&self, base: Vec<String>, policy: Option<Arc<dyn NetworkPolicy>>) {
        self.lock().base = base;
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// The list a start hands the host: the base and the agent's own hosts.
    pub fn allow_list(&self) -> Vec<String> {
        let inner = self.lock();
        let mut list: Vec<String> = inner.base.iter().chain(&inner.agent).cloned().collect();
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

    /// Allow `host` (a pattern): for this agent alone (`for_agent`), added
    /// to its own hosts, or for the deck, added to the start's list; every
    /// blocked name it covers is cleared. Answers the agent's own hosts.
    pub fn allow(&self, host: &str, for_agent: bool) -> Vec<String> {
        let mut inner = self.lock();
        let list = if for_agent {
            &mut inner.agent
        } else {
            &mut inner.base
        };
        if !list.iter().any(|h| h == host) {
            list.push(host.to_string());
        }
        let pattern = [host.to_string()];
        inner
            .blocked
            .retain(|name, _| !crate::substrate::egress::allowed_by(&pattern, name));
        inner.agent.clone()
    }

    /// The policy writer, when this agent has one (an actor's).
    pub fn policy(&self) -> Option<Arc<dyn NetworkPolicy>> {
        self.policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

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

/// Whether `name` reads as a DNS name: letters, digits, hyphens, underscores
/// and dots, at most 253 characters.
fn is_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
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
    #[test]
    fn net_005_the_blocked_table_both_clients_read() {
        let net = NetState::default();
        net.set(vec!["*.github.com".into()], None);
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

        assert_eq!(net.allow("pypi.org", true), ["pypi.org"]);
        assert_eq!(net.allow_list(), ["*.github.com", "pypi.org"]);
        let shown: Vec<String> = net.blocked().unwrap().into_iter().map(|b| b.host).collect();
        assert_eq!(shown, ["docs.example.com", "files.pythonhosted.org"]);

        assert_eq!(net.allow("*.pythonhosted.org", false), ["pypi.org"]);
        assert_eq!(
            net.agent_hosts(),
            ["pypi.org"],
            "a deck allow is not the agent's own"
        );
        net.allow("docs.example.com", false);
        assert!(net.blocked().is_none(), "every blocked name is now allowed");
    }
}

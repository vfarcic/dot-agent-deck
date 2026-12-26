//! An agent telling the deck that it waits for the user
//! (`dot-agent-deck waiting`), and what ends that wait.
//!
//! A question written as plain text ends a turn like finished work does, so
//! the deck knows of it only if the agent says so. Two things read it: the
//! notice to the agent that dispatched a waiting unit
//! ([`crate::unit_waiting`]), and what counts as an idle on-demand instance
//! ([`crate::idle_instances`]).
//!
//! **The wire is [`crate::event::DaemonMessage::CardPublish`]**, named for the
//! agent cards that carried this until issue #3013 removed them. The message
//! and its capability ([`crate::event::AGENT_CARD`]) keep their names and
//! shape so that a CLI and a daemon of different releases still understand
//! each other: an older CLI sends a whole card, of which this build reads the
//! status, summary and question texts, and an older daemon takes what this
//! build sends as a card with a status and a summary.
//!
//! A wait ends when the agent starts its next turn
//! ([`AgentWaits::note_turn_started`]), when the user opens the agent
//! ([`agent_opened`]), or when the agent reports another status.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::agent_pty::AgentPtyRegistry;

/// The longest question the CLI sends, in characters: what a daemon that
/// still has agent cards accepts as a card's summary.
pub const MAX_QUESTION_CHARS: usize = 300;

/// The most characters of an agent's words a wait keeps.
const MAX_WAIT_TEXT_CHARS: usize = 2_000;

/// The status an agent reports for itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    #[default]
    Working,
    Waiting,
    Done,
    Failed,
}

impl ReportStatus {
    pub fn parse(raw: &str) -> Option<ReportStatus> {
        match raw {
            "working" => Some(ReportStatus::Working),
            "waiting" => Some(ReportStatus::Waiting),
            "done" => Some(ReportStatus::Done),
            "failed" => Some(ReportStatus::Failed),
            _ => None,
        }
    }
}

/// One question of an older CLI's card; its other members are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportQuestion {
    #[serde(default)]
    pub text: String,
}

/// What an agent reports. Members this build does not read (an older CLI's
/// card fields and actions) are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ReportStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<ReportQuestion>,
}

impl AgentReport {
    /// The report `dot-agent-deck waiting` sends for `question`: one line,
    /// cut to [`MAX_QUESTION_CHARS`].
    pub fn waiting(question: &str) -> AgentReport {
        AgentReport {
            status: Some(ReportStatus::Waiting),
            summary: Some(one_line(question)),
            questions: Vec::new(),
        }
    }

    /// Its summary and question texts, joined.
    pub(crate) fn text(&self) -> String {
        let mut text = self.summary.clone().unwrap_or_default();
        for question in &self.questions {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&question.text);
        }
        text.chars().take(MAX_WAIT_TEXT_CHARS).collect()
    }
}

/// `text` on one line, control characters and runs of whitespace each read as
/// one space, cut to [`MAX_QUESTION_CHARS`] with an ellipsis.
fn one_line(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_QUESTION_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(MAX_QUESTION_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// An agent's outstanding wait for the user ([`AgentWaits::outstanding_waiting`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutstandingWait {
    /// The number of the report that said so.
    pub publish: u64,
    /// What it said, as the agent wrote it: untrusted.
    pub text: String,
}

/// A pane's wait.
struct Wait {
    /// The registry agent id that reported it.
    agent_id: String,
    outstanding: OutstandingWait,
    reported_at: DateTime<Utc>,
}

#[derive(Default)]
struct Inner {
    /// By pane id: at most one wait a pane, its latest agent's.
    waits: HashMap<String, Wait>,
    reports: u64,
}

/// The waits agents reported. In memory only.
#[derive(Default)]
pub struct AgentWaits {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for AgentWaits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentWaits").finish_non_exhaustive()
    }
}

impl AgentWaits {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Store what `agent_id` in `pane_id` reported, replacing its last
    /// report. Answers the report's number, and whether it starts a wait: its
    /// status is `waiting` and no wait of the same agent was outstanding. A
    /// `waiting` report repeated while the last one still waits is the same
    /// wait.
    pub fn publish(&self, pane_id: &str, agent_id: &str, report: &AgentReport) -> (u64, bool) {
        let mut inner = self.lock();
        inner.reports += 1;
        let publish = inner.reports;
        let was_waiting = inner
            .waits
            .get(pane_id)
            .is_some_and(|wait| wait.agent_id == agent_id);
        if report.status != Some(ReportStatus::Waiting) {
            inner.waits.remove(pane_id);
            return (publish, false);
        }
        inner.waits.insert(
            pane_id.to_string(),
            Wait {
                agent_id: agent_id.to_string(),
                outstanding: OutstandingWait {
                    publish,
                    text: report.text(),
                },
                reported_at: Utc::now(),
            },
        );
        (publish, !was_waiting)
    }

    /// Forget the waits of panes `live` answers false for.
    fn retain(&self, live: impl Fn(&str, &str) -> bool) {
        self.lock()
            .waits
            .retain(|pane, wait| live(pane, &wait.agent_id));
    }

    /// The wait of the generation `agent_id` in `pane_id`, while nothing has
    /// ended it.
    pub fn outstanding_waiting(&self, pane_id: &str, agent_id: &str) -> Option<OutstandingWait> {
        self.lock()
            .waits
            .get(pane_id)
            .filter(|wait| wait.agent_id == agent_id)
            .map(|wait| wait.outstanding.clone())
    }

    /// End the wait of `agent_id` in `pane_id`, when it was reported before
    /// `reported_before` (any wait with `None`). Whether there was one.
    fn end(&self, pane_id: &str, agent_id: &str, reported_before: Option<DateTime<Utc>>) -> bool {
        let mut inner = self.lock();
        let ends = inner.waits.get(pane_id).is_some_and(|wait| {
            wait.agent_id == agent_id && reported_before.is_none_or(|at| wait.reported_at < at)
        });
        if ends {
            inner.waits.remove(pane_id);
        }
        ends
    }

    /// Issue #2454: the agent `agent_id` in `pane_id` started its next turn
    /// at `turn_began_at` (the daemon's clock), which ends a wait it reported
    /// before then; one reported since belongs to this turn and stays. Called
    /// by the daemon's hook ingest under the state lock, so it takes only the
    /// store's own lock.
    pub fn note_turn_started(&self, pane_id: &str, agent_id: &str, turn_began_at: DateTime<Utc>) {
        if self.end(pane_id, agent_id, Some(turn_began_at)) {
            tracing::debug!(
                pane_id,
                agent_id,
                "the agent started working again; it no longer waits for the user"
            );
        }
    }
}

/// Issue #2454: the user opened the agent in `pane_id` in a client, which ends
/// its wait. `agent_id` is the generation the client showed, when it knows
/// one; nothing changes when the pane's current agent is another, or the pane
/// has none.
pub fn agent_opened(registry: &AgentPtyRegistry, pane_id: &str, agent_id: Option<&str>) {
    let Some(current) = registry.pane_current_agent_id(pane_id) else {
        return;
    };
    if agent_id.is_some_and(|named| named != current) {
        return;
    }
    if registry.agent_waits().end(pane_id, &current, None) {
        tracing::debug!(
            pane_id,
            agent_id = %current,
            "the user opened the agent; it no longer waits for the user"
        );
    }
}

/// Store a report the hook socket admitted for `agent_id` in `pane_id`, and
/// answer the reply.
pub fn publish(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    report: &AgentReport,
) -> crate::event::CardPublishReply {
    let waits = registry.agent_waits();
    waits.retain(|pane, agent| registry.pane_current_agent_id(pane).as_deref() == Some(agent));
    let (number, starts_wait) = waits.publish(pane_id, agent_id, report);
    // Issue #2896: a member of a dispatched unit that says it waits for the
    // user; its dispatcher is told once the wait has lasted.
    if starts_wait {
        crate::unit_waiting::open_reported_wait(registry, pane_id, agent_id, number);
    }
    crate::event::CardPublishReply {
        accepted: true,
        key: Some(format!("{pane_id}/{agent_id}")),
        revision: Some(number),
        code: None,
        message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(json: &str) -> AgentReport {
        serde_json::from_str(json).unwrap()
    }

    /// Issue #3013: a CLI from a release with agent cards still reports a
    /// wait: this build reads the status, summary and question texts of the
    /// card it sends and ignores the rest.
    #[test]
    fn an_older_clis_whole_card_reads_as_a_wait() {
        let waits = AgentWaits::default();
        let card = report(
            r##"{"status": "waiting", "summary": "PR is ready.",
                "fields": [{"name": "pull-request", "value": "#123"}],
                "questions": [{"id": "base", "text": "Which base branch?",
                               "options": [{"id": "main", "label": "main"}]}],
                "actions": [{"name": "merge"}]}"##,
        );
        let (publish, starts) = waits.publish("p", "a", &card);
        assert!(starts);
        assert_eq!(
            waits.outstanding_waiting("p", "a"),
            Some(OutstandingWait {
                publish,
                text: "PR is ready. Which base branch?".into(),
            })
        );
    }

    /// Issue #3013: what this build's CLI sends stays inside what a daemon
    /// with agent cards accepts: a status and a one-line summary within its
    /// limit, and no other member (it refuses unknown ones).
    #[test]
    fn a_question_is_sent_as_a_card_an_older_daemon_accepts() {
        let sent = serde_json::to_value(AgentReport::waiting("Which\n  base\tbranch?")).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"status": "waiting", "summary": "Which base branch?"})
        );
        let long = AgentReport::waiting(&"é".repeat(MAX_QUESTION_CHARS + 50));
        assert_eq!(
            long.summary.unwrap().chars().count(),
            MAX_QUESTION_CHARS,
            "cut to the limit"
        );
    }

    /// Issue #2454: the user opening the agent ends its wait, with or without
    /// the agent's id; another generation's open, or an unknown pane's, does
    /// not.
    #[test]
    fn opening_the_agent_ends_its_wait() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let agent = registry.insert_idle_member_for_test("p1", "team-1", true);
        let waiting = AgentReport::waiting("Merge it?");
        let waits = || registry.agent_waits().outstanding_waiting("p1", &agent);
        assert!(publish(&registry, "p1", &agent, &waiting).accepted);
        agent_opened(&registry, "p1", Some("not-the-agent"));
        agent_opened(&registry, "no-such-pane", None);
        assert!(waits().is_some());
        agent_opened(&registry, "p1", Some(&agent));
        assert!(waits().is_none());
        publish(&registry, "p1", &agent, &waiting);
        assert!(waits().is_some(), "a newer report waits again");
        agent_opened(&registry, "p1", None);
        assert!(waits().is_none());
    }

    /// A report for another agent of the pane replaces the last one's wait,
    /// and a pane whose agent is gone keeps none.
    #[test]
    fn a_wait_belongs_to_one_agent_generation() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let agent = registry.insert_idle_member_for_test("p1", "team-1", true);
        let waits = registry.agent_waits();
        let waiting = AgentReport::waiting("Merge it?");
        waits.publish("gone", "7", &waiting);
        assert!(waits.publish("p1", "old", &waiting).1);
        assert!(
            waits.publish("p1", &agent, &waiting).1,
            "a new agent's wait"
        );
        assert!(waits.outstanding_waiting("p1", "old").is_none());
        publish(&registry, "p1", &agent, &waiting);
        assert!(waits.outstanding_waiting("gone", "7").is_none());
        assert!(waits.outstanding_waiting("p1", &agent).is_some());
    }
}

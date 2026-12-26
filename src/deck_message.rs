//! Posting a message of the deck's own to one agent generation's inbox, and
//! reading back what became of it. The Fleet view's requests, presses and
//! messages go this way ([`crate::fleet_view_store`]), and so does a typed
//! press the deck could not type ([`crate::typed_delivery_daemon`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::agent_pty::AgentPtyRegistry;

/// The delivery state of a text that is in the agent's inbox and not yet
/// confirmed by the agent.
const DELIVERY_QUEUED: &str = "queued";

/// Map an inbox message state to a delivery state. `attention` is what
/// the inbox asks the user to decide about that message, if anything
/// (`InboxCardNotices.attention`, joined by message id): a message still in
/// flight that the inbox flags is `uncertain`, with the flag as its detail
/// (none for the plain `uncertain` flag, which the state already says), so
/// a client never shows a delivery the inbox warns about as merely queued.
pub(crate) fn delivery_state(
    state: crate::inbox::StateName,
    undeliverable_reason: Option<crate::inbox::UndeliverableReason>,
    attention: Option<crate::inbox_display::AttentionKind>,
) -> (String, Option<String>) {
    use crate::inbox::StateName;
    use crate::inbox_display::AttentionKind;
    match state {
        StateName::Queued | StateName::Fetched | StateName::Claimed => match attention {
            None => (DELIVERY_QUEUED.into(), None),
            Some(AttentionKind::Uncertain) => ("uncertain".into(), None),
            Some(kind) => (
                "uncertain".into(),
                serde_json::to_value(kind)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string)),
            ),
        },
        StateName::Acknowledged => ("delivered".into(), None),
        StateName::Undeliverable => (
            "not_delivered".into(),
            undeliverable_reason
                .and_then(|r| serde_json::to_value(r).ok())
                .and_then(|v| v.as_str().map(str::to_string)),
        ),
    }
}

/// The inbox state of every message in the inboxes of the `(pane, agent)`
/// generations in `wanted`, by message id, as a Fleet view's control
/// reports a delivery: [`delivery_state`] with the inbox's
/// attention flags joined in.
pub(crate) fn inbox_delivery_states(
    registry: &Arc<AgentPtyRegistry>,
    wanted: &HashSet<(String, String)>,
) -> HashMap<String, (String, Option<String>)> {
    let inbox = registry.inbox();
    let mut attention = HashMap::new();
    for (pane, agent) in wanted {
        for item in inbox.summary(pane, agent).notices.attention {
            attention.insert(item.message_id, item.kind);
        }
    }
    let panes: HashSet<&String> = wanted.iter().map(|(p, _)| p).collect();
    let mut states = HashMap::new();
    for pane in panes {
        for summary in inbox.list(pane) {
            let id = summary.id.to_string();
            let flag = attention.get(&id).copied();
            states.insert(
                id,
                delivery_state(summary.state, summary.undeliverable_reason, flag),
            );
        }
    }
    states
}

/// Post `body` to the inbox of the agent generation in
/// `pane_id`, bound to `agent_id`, through the same steps the attach
/// `post-message` verb takes: refused unless that generation still holds the
/// pane, and checked again under the inbox's lock right before it goes in.
pub(crate) fn post_message(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    reason: &str,
    subject: String,
    body: String,
) -> Result<String, String> {
    let prepared = prepare_message(registry, pane_id, agent_id, reason, subject, body)?;
    match commit_message(registry, prepared) {
        Ok(posted) => Ok(posted.finish(registry)),
        Err(refused) => Err(refused.why),
    }
}

/// Issue #2736 (third review, auditor S4): a message checked and with
/// its body saved ([`prepare_message`]), not yet posted. Dropping it
/// posts nothing and removes the body it saved.
#[derive(Debug)]
pub(crate) struct PreparedMessage {
    pane_id: String,
    live: String,
    to: crate::inbox::Recipient,
    content: crate::inbox::Content,
    spill: crate::inbox_hub::MintedSpill,
}

/// The first half of [`post_message`]: everything up to the post
/// itself, including saving a long body to the agent's working directory,
/// which may be slow. Issue #2736 (third review, auditor S4): a caller that
/// posts inside a turn other operations wait for prepares before taking it,
/// and posts with [`commit_message`] inside it.
pub(crate) fn prepare_message(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    reason: &str,
    subject: String,
    body: String,
) -> Result<PreparedMessage, String> {
    let Some(live) = registry
        .pane_current_agent_id(pane_id)
        .filter(|live| live == agent_id)
    else {
        return Err(format!(
            "the agent in pane {pane_id} is no longer running; nothing was sent"
        ));
    };
    let mut content = crate::inbox::Content {
        from: crate::inbox::Sender::Deck {
            reason: reason.to_string(),
        },
        subject,
        body,
        body_trust: crate::inbox::BodyTrust::Trusted,
        spill_path: None,
        id: None,
        preface: None,
        provenance: None,
    };
    let to = crate::inbox::Recipient::bound(pane_id, live.clone());
    registry
        .inbox()
        .admit_direct(&to, &content)
        .map_err(|e| format!("the deck's inbox did not take the message: {e}"))?;
    let dirs = crate::inbox_hub::spill_dirs(registry, pane_id, Some(live.as_str()));
    let deck = registry.inbox().deck();
    let spill = crate::inbox_hub::off_the_executor(|| {
        crate::inbox_hub::retain_full_body_minted(&deck, pane_id, &mut content, &dirs)
    })
    .map_err(|e| format!("the deck's inbox did not take the message: {e}"))?;
    Ok(PreparedMessage {
        pane_id: pane_id.to_string(),
        live,
        to,
        content,
        spill,
    })
}

/// Issue #2736 (fourth review, auditor S1): a message the inbox took
/// ([`commit_message`]), with the file work and the hand-over to the
/// agent's receipt receivers still to do ([`Self::finish`]), outside any
/// turn the commit ran in.
#[must_use = "the inbox took the message; finish it to hand it over"]
#[derive(Debug)]
pub(crate) struct PostedMessage {
    id: String,
    to: crate::inbox::Recipient,
    spilled: bool,
}

impl PostedMessage {
    /// The inbox message's id.
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// Record the body it saved, and hand it to the agent's receipt
    /// receivers ([`crate::inbox_hub::InboxHub::finish_owned_post`]): file
    /// work, so never inside a turn other operations wait for. The inbox
    /// message's id.
    pub(crate) fn finish(self, registry: &Arc<AgentPtyRegistry>) -> String {
        registry.inbox().finish_owned_post(&self.to, self.spilled);
        self.id
    }
}

/// Issue #2736 (fourth review, auditor S1): the inbox did not take a
/// message: why, and the body saved for it, which its holder drops (removing
/// the file) once it has left any turn it holds.
#[derive(Debug)]
pub(crate) struct CommitRefused {
    pub(crate) why: String,
    /// Held for its drop, which removes the file.
    pub(crate) _spill: crate::inbox_hub::MintedSpill,
}

/// The second half of [`post_message`]: post `prepared`, refused unless
/// the generation it was prepared for still holds its pane, checked again
/// under the inbox's lock right before it goes in. Issue #2736 (fourth
/// review, auditor S1): it writes no file and hands nothing over: the
/// message goes in and its saved body is owned in memory, in one section of
/// the inbox's lock, and the rest is [`PostedMessage::finish`]'s.
pub(crate) fn commit_message(
    registry: &Arc<AgentPtyRegistry>,
    prepared: PreparedMessage,
) -> Result<PostedMessage, CommitRefused> {
    let PreparedMessage {
        pane_id,
        live,
        to,
        content,
        mut spill,
    } = prepared;
    let spilled = spill.path().is_some();
    let still_live = || registry.pane_current_agent_id(&pane_id).as_deref() == Some(live.as_str());
    match registry
        .inbox()
        .post_direct_owning_where(&to, content, &mut spill, &still_live)
    {
        Ok(id) => Ok(PostedMessage {
            id: id.to_string(),
            to,
            spilled,
        }),
        Err(e) => Err(CommitRefused {
            why: format!("the deck's inbox did not take the message: {e}"),
            _spill: spill,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Greptile (PRD #2374 review): a card delivery the inbox flags for the
    /// user reads `uncertain`, with the flag as its detail, not `queued`; a
    /// settled message keeps its final state whatever was flagged earlier.
    #[test]
    fn a_delivery_the_inbox_flags_is_uncertain_not_queued() {
        use crate::inbox::{StateName, UndeliverableReason};
        use crate::inbox_display::AttentionKind;
        let s = |state: &str, detail: Option<&str>| (state.to_string(), detail.map(str::to_string));
        for state in [StateName::Queued, StateName::Fetched, StateName::Claimed] {
            assert_eq!(delivery_state(state, None, None), s("queued", None));
            assert_eq!(
                delivery_state(state, None, Some(AttentionKind::Uncertain)),
                s("uncertain", None)
            );
            assert_eq!(
                delivery_state(state, None, Some(AttentionKind::OutOfAttempts)),
                s("uncertain", Some("out_of_attempts"))
            );
            assert_eq!(
                delivery_state(state, None, Some(AttentionKind::NotStarted)),
                s("uncertain", Some("not_started"))
            );
            assert_eq!(
                delivery_state(state, None, Some(AttentionKind::HeldLong)),
                s("uncertain", Some("held_long"))
            );
        }
        assert_eq!(
            delivery_state(
                StateName::Acknowledged,
                None,
                Some(AttentionKind::Uncertain)
            ),
            s("delivered", None)
        );
        assert_eq!(
            delivery_state(
                StateName::Undeliverable,
                Some(UndeliverableReason::AgentExited),
                Some(AttentionKind::OutOfAttempts)
            ),
            s("not_delivered", Some("agent_exited"))
        );
    }
}

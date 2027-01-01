//! Issue #1965 Part 2: an orchestration role whose agent has exited, and what
//! the deck saw of how it ended.
//!
//! A role whose command dies at spawn (a launcher that fails, a missing
//! binary, an extension that does not load) leaves its daemon entry behind,
//! exited but not closed. `ListAgents` lists only live agents, so both clients
//! used to lose the role: the TUI drew a `No agent` placeholder titled with a
//! truncated synthetic pane id, which selecting deleted as stale, and the
//! desktop drew nothing. The daemon now reports each such role beside the live
//! records ([`crate::daemon_protocol::AttachResponse::ended_roles`]) with how
//! its pane ended and the last lines it showed, and both clients render it in
//! the words below, which `tests/fixtures/ended-role.json` pins to the
//! desktop's copy (CLAUDE.md rule 22).
//!
//! The deck observes its own child and the pane's terminal, never the agent
//! below them (the PRD #1666 part 3 rule [`PaneTermination`] follows), so the
//! words say the role's *command* exited, not that the agent did.

use crate::inbox_display::PaneTermination;

/// One orchestration role whose pane's agent exited on its own and whose pane
/// nobody has closed or handed to a successor yet.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EndedRole {
    /// The pane's `DOT_AGENT_DECK_PANE_ID`, the id the orchestration surfaced
    /// the role under.
    pub pane_id: String,
    /// The exited generation's agent id.
    pub agent_id: String,
    /// The role's position in the orchestration's `roles` list.
    pub role_index: usize,
    /// The role's `name`, as the daemon registered it.
    #[serde(default)]
    pub role_name: String,
    /// The orchestration instance the role belongs to
    /// ([`crate::agent_pty::TabMembership::Orchestration`]'s `orchestration_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_id: Option<String>,
    /// The orchestration's name and display title, so a client that has no
    /// live role of it left can still head a group for it.
    #[serde(default)]
    pub orchestration_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    /// How the pane ended, as the deck observed it. `None` while the pane's
    /// reader has not settled it yet, which a later listing fills in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<PaneTermination>,
    /// The last non-blank lines the pane's screen showed, oldest first, at most
    /// [`MAX_LAST_OUTPUT_LINES`]. Untrusted text from the pane: a client
    /// sanitises it before display ([`EndedRole::sanitized`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_output: Vec<String>,
    /// PRD #2662 M3: where the role's agent ran, when that was not on the
    /// deck's machine, so its ended card keeps the mark its live card wore:
    /// [`crate::agent_pty::LinkView::Failed`] (`Substrate · link lost`) when
    /// the deck lost the link for good, and
    /// [`crate::agent_pty::LinkView::Connected`] (`Substrate`) when the role
    /// ended any other way ([`placement_at_end`]). `None` for a local role,
    /// and from a daemon that predates it.
    ///
    /// Additive, so no `PROTOCOL_VERSION` bump: a client predating it ignores
    /// the field, and shows the ended card unmarked as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::agent_pty::PlacementView>,
}

impl EndedRole {
    /// PRD #2662 M9h: this role as a client lists an agent, for its pane to be
    /// shown and closed like a live one's.
    pub(crate) fn record(self) -> crate::agent_pty::AgentRecord {
        crate::agent_pty::AgentRecord {
            pane_id_env: Some(self.pane_id),
            display_name: Some(self.role_name.clone()).filter(|name| !name.is_empty()),
            tab_membership: Some(crate::agent_pty::TabMembership::Orchestration {
                name: self.orchestration_name,
                role_index: self.role_index,
                role_name: self.role_name,
                is_start_role: false,
                orchestration_cwd: None,
                display_title: self.display_title,
                orchestration_id: self.orchestration_id,
            }),
            placement: self.placement,
            ..crate::agent_pty::AgentRecord::of_id(self.agent_id)
        }
    }
}

/// PRD #2662 M3: the placement an ended role's card shows, from its agent's
/// placement when its pane ended. The link word says why the role ended,
/// not how the link was at that instant: `link lost` only when the deck lost
/// the link for good (which ends the agent), and no word otherwise. `None`
/// for a local agent. The actor's names stay out: the badge does not read
/// them.
pub fn placement_at_end(
    view: Option<crate::agent_pty::PlacementView>,
) -> Option<crate::agent_pty::PlacementView> {
    use crate::agent_pty::LinkView;
    view.map(|view| crate::agent_pty::PlacementView {
        link: match view.link {
            LinkView::Failed => LinkView::Failed,
            // PRD #2662 M9a: and `start failed`, with its reason, when the
            // agent never started.
            LinkView::StartFailed => LinkView::StartFailed,
            _ => LinkView::Connected,
        },
        start_error: view
            .start_error
            .filter(|_| view.link == LinkView::StartFailed),
        start_again: view.start_again,
        lost: view.lost,
        out_of_memory: view.out_of_memory,
        ..Default::default()
    })
}

/// How many of the pane's last screen lines an [`EndedRole`] carries.
pub const MAX_LAST_OUTPUT_LINES: usize = crate::pane_screen_text::MAX_REPORTED_ROWS;

/// Longest single line of [`EndedRole::last_output`] a client displays, in
/// bytes, the cut marker included.
pub const MAX_LAST_OUTPUT_LINE_BYTES: usize = 240;

/// The status a client shows for an ended role, where a live role shows its
/// agent's status.
pub const STATUS: &str = "Exited";
/// The label in front of [`EndedRole::last_output`].
pub const LAST_OUTPUT: &str = "Last output";
/// Why the role ended, for a command the deck saw exit with `{code}`.
pub const REASON_COMMAND_EXITED: &str = "its command exited (code {code})";
/// Why the role ended, for a pane whose output ended while the deck could not
/// see its command exit.
pub const REASON_CONNECTION_ENDED: &str = "the deck's connection to its pane ended";
/// Why the role ended, when the deck cannot say how.
pub const REASON_UNKNOWN: &str = "its pane ended";
/// Why the role ended, for a Substrate agent whose link the deck lost for
/// good (its host restarted, its sandbox went, the deck could not take it
/// back after a restart): the `Substrate · link lost` its card wears, said
/// as a reason. Its last output keeps the specific cause.
pub const REASON_LINK_LOST: &str = "its Substrate link was lost";
/// One line naming the role and why it ended: `{role}` and `{reason}`.
pub const HEADLINE: &str = "{role} exited: {reason}";
/// [`HEADLINE`] for a role the deck lost ([`REASON_LINK_LOST`]): the deck
/// lost the agent's link, so it cannot say how the agent's command ended,
/// and the headline does not say it exited.
pub const HEADLINE_LINK_LOST: &str = "{role} ended: {reason}";

impl EndedRole {
    /// Why the role ended, in the words both clients show.
    ///
    /// PRD #2662 M9a (Qodo 27): a role whose Substrate link was lost reads
    /// [`REASON_LINK_LOST`]. The deck lost the agent's link, so it cannot
    /// report how the agent's command ended; the exit code its pane ended
    /// with is the one the deck gave the pane as it closed it. Worded from
    /// the fields already on the wire, so a client older than these words
    /// shows that exit code instead.
    ///
    /// PRD #2662 M9h: one that never started says why, as an agent's card does,
    /// and so does (M9i) one whose sandbox ended.
    pub fn reason(&self) -> String {
        if let Some(why) = self.own_words() {
            return why;
        }
        if self.link_lost() {
            return REASON_LINK_LOST.to_string();
        }
        reason_words(self.termination.as_ref())
    }

    /// `<role> exited: <reason>`, or `<role> ended: <reason>` for a role the
    /// deck lost.
    pub fn headline(&self) -> String {
        if let Some(why) = self.own_words() {
            return format!("{}: {why}", self.role_name);
        }
        let template = if self.link_lost() {
            HEADLINE_LINK_LOST
        } else {
            HEADLINE
        };
        template
            .replace("{role}", &self.role_name)
            .replace("{reason}", &self.reason())
    }

    /// Why this role never started, or how its sandbox ended with it, as an
    /// agent's card says it.
    fn own_words(&self) -> Option<String> {
        let placement = self.placement.as_ref()?;
        let lost = || placement.lost.as_ref().and_then(|_| placement.kept_line());
        placement.start_failed_line().or_else(lost)
    }

    /// Whether the deck lost this role's Substrate link for good, as its
    /// `Substrate · link lost` mark says ([`placement_at_end`]).
    fn link_lost(&self) -> bool {
        self.placement
            .as_ref()
            .is_some_and(|placement| placement.link == crate::agent_pty::LinkView::Failed)
    }

    /// This record with every producer-supplied string made safe for one line
    /// of a terminal or a tile: control, bidi and invisible characters
    /// stripped, the role name bounded like a display name, and at most
    /// [`MAX_LAST_OUTPUT_LINES`] output lines of at most
    /// [`MAX_LAST_OUTPUT_LINE_BYTES`] each. Lines left empty are dropped.
    pub fn sanitized(mut self) -> Self {
        self.role_name = crate::untrusted_text::label_line(
            &self.role_name,
            crate::agent_pty::DISPLAY_NAME_MAX_LEN,
        );
        self.orchestration_name = crate::untrusted_text::label_line(
            &self.orchestration_name,
            crate::agent_pty::DISPLAY_NAME_MAX_LEN,
        );
        self.display_title = self
            .display_title
            .take()
            .map(|title| {
                crate::untrusted_text::label_line(&title, crate::agent_pty::DISPLAY_NAME_MAX_LEN)
            })
            .filter(|title| !title.is_empty());
        let lines = std::mem::take(&mut self.last_output);
        let skip = lines.len().saturating_sub(MAX_LAST_OUTPUT_LINES);
        self.last_output = lines
            .into_iter()
            .skip(skip)
            .map(|line| {
                let line: String = line
                    .chars()
                    .filter(|c| !crate::untrusted_text::is_invisible_format_char(*c))
                    .collect();
                crate::untrusted_text::display_line(&line, MAX_LAST_OUTPUT_LINE_BYTES)
                    .trim()
                    .to_string()
            })
            .filter(|line| !line.is_empty())
            .collect();
        self
    }
}

/// [`EndedRole::reason`] for a termination the deck may not have settled yet.
pub fn reason_words(termination: Option<&PaneTermination>) -> String {
    match termination {
        Some(PaneTermination::PaneCommandExited { code, .. }) => {
            REASON_COMMAND_EXITED.replace("{code}", &code.to_string())
        }
        Some(PaneTermination::ConnectionEnded { .. }) => REASON_CONNECTION_ENDED.to_string(),
        Some(PaneTermination::Replaced | PaneTermination::Closed | PaneTermination::Unknown)
        | None => REASON_UNKNOWN.to_string(),
    }
}

/// What the deck keeps on an exited generation's registry entry for
/// [`EndedRole`]: settled once, by the pane's reader, after its EOF.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneEnding {
    /// How the pane ended.
    pub termination: Option<PaneTermination>,
    /// The pane's last screen lines.
    pub last_output: Vec<String>,
    /// PRD #2662 M3: where its agent ran, as [`placement_at_end`] reads it
    /// when the pane ended.
    pub placement: Option<crate::agent_pty::PlacementView>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox_display::TerminationSource;
    use spec::spec;

    fn role(termination: Option<PaneTermination>) -> EndedRole {
        EndedRole {
            pane_id: "7".into(),
            agent_id: "3".into(),
            role_index: 1,
            role_name: "reviewer".into(),
            orchestration_id: Some("orch-1".into()),
            orchestration_name: "mixed".into(),
            display_title: None,
            termination,
            last_output: Vec::new(),
            placement: None,
        }
    }

    #[test]
    fn the_reason_names_the_exit_code_the_deck_saw() {
        let ended = role(Some(PaneTermination::PaneCommandExited {
            code: 1,
            reported_by: TerminationSource::Deck,
        }));
        assert_eq!(ended.reason(), "its command exited (code 1)");
        assert_eq!(
            ended.headline(),
            "reviewer exited: its command exited (code 1)"
        );
        assert_eq!(
            role(Some(PaneTermination::ConnectionEnded {
                read_end: "eof".into()
            }))
            .reason(),
            REASON_CONNECTION_ENDED
        );
        assert_eq!(role(None).reason(), REASON_UNKNOWN);
        assert_eq!(
            role(Some(PaneTermination::Unknown)).reason(),
            REASON_UNKNOWN
        );
    }

    #[test]
    fn sanitized_strips_controls_and_keeps_the_last_lines() {
        let mut ended = role(None);
        ended.role_name = "rev\u{202e}iewer\n".into();
        ended.last_output = (0..10)
            .map(|i| format!("line {i}\u{1b}[31m"))
            .chain(["   ".to_string(), "x".repeat(1000)])
            .collect();
        let clean = ended.sanitized();
        assert_eq!(clean.role_name, "reviewer");
        assert!(clean.last_output.len() <= MAX_LAST_OUTPUT_LINES);
        assert!(
            clean
                .last_output
                .iter()
                .all(|l| !l.contains('\u{1b}') && l.len() <= MAX_LAST_OUTPUT_LINE_BYTES)
        );
        assert!(clean.last_output.last().unwrap().ends_with('…'));
        assert!(!clean.last_output.iter().any(|l| l.trim().is_empty()));
    }

    /// The broadcast is tagged `role_ended`, round-trips, and a client that
    /// does not know the tag reads it as `Unknown` instead of failing.
    #[test]
    fn the_role_ended_broadcast_is_additive_on_the_wire() {
        let msg =
            crate::event::BroadcastMsg::RoleEnded(role(Some(PaneTermination::PaneCommandExited {
                code: 7,
                reported_by: TerminationSource::Deck,
            })));
        let wire = serde_json::to_value(&msg).unwrap();
        assert_eq!(wire["kind"], "role_ended");
        let back: crate::event::BroadcastMsg = serde_json::from_value(wire).unwrap();
        assert!(
            matches!(back, crate::event::BroadcastMsg::RoleEnded(r) if r.role_name == "reviewer")
        );
        let unknown: crate::event::BroadcastMsg =
            serde_json::from_value(serde_json::json!({"kind": "role_ended_v2", "x": 1})).unwrap();
        assert!(matches!(unknown, crate::event::BroadcastMsg::Unknown));
    }

    /// PRD #2662 M3: an ended Substrate role keeps its mark: `link lost`
    /// only when the deck lost the link for good, plain `Substrate` for any
    /// other end, and none for a local role.
    #[test]
    fn an_ended_role_keeps_its_substrate_mark_and_says_link_lost_only_for_a_lost_link() {
        use crate::agent_pty::{LinkView, PlacementView};
        let substrate = |link| PlacementView {
            link,
            wake_error: None,
            ..PlacementView::default()
        };
        let badge = |link| placement_at_end(Some(substrate(link))).map(|p| p.badge());
        assert_eq!(
            badge(LinkView::Failed).as_deref(),
            Some("Substrate · link lost")
        );
        for other in [
            LinkView::Starting,
            LinkView::Connected,
            LinkView::Reconnecting,
            LinkView::Unknown,
        ] {
            assert_eq!(
                badge(other).as_deref(),
                Some("Substrate"),
                "{other:?} ends unmarked by a link word"
            );
        }
        assert_eq!(placement_at_end(None), None);
    }

    /// PRD #2662 M9a (Qodo 27): a role whose Substrate link was lost says so
    /// in its reason and headline, though its pane's command exited as the
    /// deck let it go; a Substrate role that ended any other way, a start
    /// that failed for good and a local role keep their command's words.
    #[test]
    fn a_role_whose_substrate_link_was_lost_says_so_not_that_its_command_exited() {
        use crate::agent_pty::{LinkView, PlacementView};
        let exited = || {
            Some(PaneTermination::PaneCommandExited {
                code: 1,
                reported_by: TerminationSource::Deck,
            })
        };
        let at = |link| {
            let mut ended = role(exited());
            ended.placement = placement_at_end(Some(PlacementView {
                link,
                ..PlacementView::default()
            }));
            ended
        };
        let lost = at(LinkView::Failed);
        assert_eq!(lost.reason(), "its Substrate link was lost");
        assert_eq!(
            lost.headline(),
            "reviewer ended: its Substrate link was lost"
        );
        let mut unsettled = lost.clone();
        unsettled.termination = None;
        assert_eq!(unsettled.reason(), REASON_LINK_LOST);
        for other in [LinkView::Connected, LinkView::StartFailed] {
            let ended = at(other);
            assert_eq!(ended.reason(), "its command exited (code 1)", "{other:?}");
            assert_eq!(
                ended.headline(),
                "reviewer exited: its command exited (code 1)",
                "{other:?}"
            );
        }
        assert_eq!(role(exited()).reason(), "its command exited (code 1)");
    }

    /// Scenario: A team's coder is stopped at its memory limit. Where its card and the desktop's row say how a role ended, both say the sentence for it, without the marks around text from outside the deck, and not that its command exited or its link was lost.
    #[spec("substrate/memory/008")]
    #[test]
    fn memory_008_a_role_whose_sandbox_ended_says_how() {
        use crate::agent_pty::{LinkView, PlacementView};
        let mut ended = role(None);
        ended.placement = placement_at_end(Some(PlacementView {
            link: LinkView::Failed,
            lost: Some(format!(
                "Ended: its sandbox failed. Substrate says: {}. What it had not pushed is lost.",
                crate::untrusted_text::mark_substrate_text("the disk is gone")
            )),
            ..PlacementView::default()
        }));
        let said = "Ended: its sandbox failed. Substrate says: the disk is gone. What it had not \
                    pushed is lost.";
        assert_eq!(ended.reason(), said);
        assert_eq!(ended.headline(), format!("reviewer: {said}"));
    }

    /// PRD #2662 M3: the ended role's placement rides the record additively:
    /// absent for a local role, read back when present, and a record from a
    /// daemon that predates it reads as local.
    #[test]
    fn an_ended_roles_placement_is_additive_on_the_wire() {
        let local = serde_json::to_value(role(None)).unwrap();
        assert!(local.get("placement").is_none(), "{local}");
        let mut lost = role(None);
        lost.placement = placement_at_end(Some(crate::agent_pty::PlacementView {
            link: crate::agent_pty::LinkView::Failed,
            ..crate::agent_pty::PlacementView::default()
        }));
        let wire = serde_json::to_value(&lost).unwrap();
        assert_eq!(wire["placement"]["link"], "failed", "{wire}");
        let back: EndedRole = serde_json::from_value(wire).unwrap();
        assert_eq!(back, lost);
        let old: EndedRole = serde_json::from_value(local).unwrap();
        assert_eq!(old.placement, None);
    }

    /// The words are the ones the desktop reads from the shared fixture.
    #[test]
    fn the_words_match_the_shared_fixture() {
        let words: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/ended-role.json")).unwrap();
        assert_eq!(words["status"], STATUS);
        assert_eq!(words["lastOutput"], LAST_OUTPUT);
        assert_eq!(words["headline"], HEADLINE);
        assert_eq!(
            words["reasons"]["pane_command_exited"],
            REASON_COMMAND_EXITED
        );
        assert_eq!(
            words["reasons"]["connection_ended"],
            REASON_CONNECTION_ENDED
        );
        assert_eq!(words["reasons"]["unknown"], REASON_UNKNOWN);
        assert_eq!(words["reasons"]["link_lost"], REASON_LINK_LOST);
        assert_eq!(words["headlineLinkLost"], HEADLINE_LINK_LOST);
    }
}

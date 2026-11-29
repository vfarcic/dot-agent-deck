//! PRD #2557: the `dot-agent-deck fleet` command group — `catalog` and
//! `send`.
//!
//! `catalog` prints the fleet view's component catalog from this binary
//! ([`crate::fleet_view::catalog_text`]) and needs no daemon. `send` runs
//! inside a dispatcher's pane and sends its view over the hook socket,
//! authenticated by the pane's hook capability token, and only after the
//! daemon confirms on the same connection that it stores fleet views
//! ([`crate::event::FLEET_VIEW`]), as `card publish` does.
//!
//! Exit codes, as `card publish`'s: 0 done; 1 refused, invalid input or
//! failed (the message names a stable `[code]`, and a refused view lists
//! every reason); 2 the running daemon does not support fleet views; 3 no
//! deck daemon is running.

use std::io::Read;

use crate::agent_cards_cli::{
    CODE_NO_DAEMON, CODE_NOT_IN_PANE, CODE_UNCONFIRMED, CODE_UNSUPPORTED, pane_identity,
};
use crate::close_cli::{EXIT_DAEMON_TOO_OLD, EXIT_OK, EXIT_REFUSED, EXIT_UNREACHABLE};
use crate::roles_cli::CliOutput;

/// The code `fleet send` names when the view could not be read.
pub const CODE_VIEW_UNREADABLE: &str = "view_unreadable";

fn error(sentence: impl std::fmt::Display, code: &str, exit: u8) -> CliOutput {
    CliOutput {
        stdout: String::new(),
        stderr: format!("Error: {sentence} [{code}]\n"),
        code: exit,
    }
}

fn ok(stdout: String) -> CliOutput {
    CliOutput {
        stdout,
        stderr: String::new(),
        code: EXIT_OK,
    }
}

/// `fleet catalog`: the catalog text, or with `json` its machine-readable
/// form. Reads nothing but this binary.
pub fn run_catalog(json: bool) -> CliOutput {
    if json {
        match serde_json::to_string_pretty(&crate::fleet_view::catalog_json()) {
            Ok(text) => ok(format!("{text}\n")),
            Err(e) => error(
                format!("the catalog could not be printed: {e}"),
                "failed",
                EXIT_REFUSED,
            ),
        }
    } else {
        let mut text = crate::fleet_view::catalog_text();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        ok(text)
    }
}

/// What `fleet send` prints and exits with for the gated send's outcome.
pub fn send_output(sent: crate::hook::Gated) -> CliOutput {
    use crate::hook::Gated;
    let line = match sent {
        Gated::NotConfirmed {
            refusal: Some((code, message)),
            ..
        } => {
            return error(
                format!("the daemon did not accept this fleet view: {message}"),
                &code,
                EXIT_REFUSED,
            );
        }
        Gated::NotConfirmed { why, .. } if why == crate::hook::GATED_NO_DAEMON => {
            return error(
                "no deck daemon is running.",
                CODE_NO_DAEMON,
                EXIT_UNREACHABLE,
            );
        }
        Gated::NotConfirmed { .. } => {
            return error(
                "the running deck daemon does not support fleet views; upgrade it to send one.",
                CODE_UNSUPPORTED,
                EXIT_DAEMON_TOO_OLD,
            );
        }
        Gated::Unconfirmed(why) => {
            return error(
                format!("the deck daemon did not confirm this fleet view was accepted ({why})"),
                CODE_UNCONFIRMED,
                EXIT_REFUSED,
            );
        }
        Gated::Reply(line) => line,
    };
    let Ok(reply) = serde_json::from_str::<crate::event::FleetViewSendReply>(line.trim()) else {
        return error(
            "the deck daemon's answer could not be read",
            CODE_UNCONFIRMED,
            EXIT_REFUSED,
        );
    };
    if !reply.accepted {
        let code = reply.code.unwrap_or_else(|| "refused".to_string());
        let message = reply.message.unwrap_or_default();
        let mut out = error(message, &code, EXIT_REFUSED);
        for reason in &reply.reasons {
            out.stderr.push_str(&format!("  - {reason}\n"));
        }
        return out;
    }
    ok(format!(
        "Fleet view accepted (revision {}).\n",
        reply.revision.unwrap_or_default()
    ))
}

/// `fleet send --file <path|->`: read the view and send it from this pane.
pub fn run_send(file: &str, stdin: impl Read) -> CliOutput {
    let Some(identity) = pane_identity() else {
        return error(
            "fleet send runs inside a dot-agent-deck pane; DOT_AGENT_DECK_PANE_ID is not set.",
            CODE_NOT_IN_PANE,
            EXIT_REFUSED,
        );
    };
    let view = match crate::bounded_read::read_task_input(file, stdin) {
        Ok(view) => view,
        Err(e) => return error(e, CODE_VIEW_UNREADABLE, EXIT_REFUSED),
    };
    if view.len() > crate::fleet_view::MAX_VIEW_BYTES {
        return error(
            format!(
                "the view is {} KiB; at most {} KiB is accepted",
                view.len().div_ceil(1024),
                crate::fleet_view::MAX_VIEW_BYTES / 1024
            ),
            crate::fleet_view_store::CODE_VIEW_INVALID,
            EXIT_REFUSED,
        );
    }
    let request = crate::event::FleetViewSendRequest {
        pane_id: identity.pane_id,
        agent_id: identity.agent_id,
        token: identity.token,
        fleet_view: view,
        timestamp: chrono::Utc::now(),
    };
    send_output(crate::hook::send_fleet_view(&request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::Gated;

    #[test]
    fn the_catalog_names_every_component_and_needs_no_daemon() {
        let out = run_catalog(false);
        assert_eq!(out.code, EXIT_OK);
        for c in crate::fleet_view::COMPONENTS {
            assert!(out.stdout.contains(c.name), "{}", c.name);
        }
        let json = run_catalog(true);
        assert_eq!(json.code, EXIT_OK);
        let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(value["catalog_id"], crate::fleet_view::CATALOG_ID);
    }

    #[test]
    fn an_accepted_view_prints_its_revision() {
        let out = send_output(Gated::Reply(
            r#"{"accepted":true,"revision":4}"#.to_string(),
        ));
        assert_eq!(out.code, EXIT_OK);
        assert_eq!(out.stdout, "Fleet view accepted (revision 4).\n");
    }

    #[test]
    fn a_refusal_prints_every_reason_on_its_own_line() {
        let reply = crate::event::FleetViewSendReply::refused(
            crate::fleet_view_store::CODE_VIEW_INVALID,
            "the fleet view was not accepted",
            vec!["component `a`: one".into(), "component `b`: two".into()],
        );
        let out = send_output(Gated::Reply(serde_json::to_string(&reply).unwrap()));
        assert_eq!(out.code, EXIT_REFUSED);
        assert!(out.stderr.contains("[view_invalid]"), "{}", out.stderr);
        assert!(out.stderr.lines().any(|l| l.contains("`a`: one")));
        assert!(out.stderr.lines().any(|l| l.contains("`b`: two")));
    }

    #[test]
    fn the_exit_codes_follow_card_publish() {
        let none = send_output(Gated::NotConfirmed {
            refusal: None,
            why: crate::hook::GATED_NO_DAEMON,
        });
        assert_eq!(none.code, EXIT_UNREACHABLE);
        let old = send_output(Gated::NotConfirmed {
            refusal: None,
            why: "the daemon did not name the verb",
        });
        assert_eq!(old.code, EXIT_DAEMON_TOO_OLD);
        let refused = send_output(Gated::NotConfirmed {
            refusal: Some(("missing_token".into(), "no token".into())),
            why: "refused",
        });
        assert_eq!(refused.code, EXIT_REFUSED);
        assert!(refused.stderr.contains("[missing_token]"));
        let lost = send_output(Gated::Unconfirmed("no answer"));
        assert_eq!(lost.code, EXIT_REFUSED);
        let garbled = send_output(Gated::Reply("not json".into()));
        assert_eq!(garbled.code, EXIT_REFUSED);
    }
}

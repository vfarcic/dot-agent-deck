//! Issue #929: the `dot-agent-deck instance` command group — `list` and
//! `close` — which an on-demand orchestration's orchestrator runs from its own
//! pane to see the instances its delegates started and to close one it no
//! longer needs. The deck never closes an instance on its own.
//!
//! Both send one [`crate::event::InstanceRequest`] over the hook socket,
//! authenticated by the pane's hook capability token, and only after the
//! daemon confirms on the same connection that it serves instances
//! ([`crate::event::ON_DEMAND_INSTANCES`]): a daemon that predates them is
//! sent nothing, and the command fails with an upgrade message rather than
//! reading a silent connection as success.
//!
//! Exit codes, shared by both: 0 done; 1 refused or failed (the message names
//! a stable `[code]`); 2 the running daemon does not support instances; 3 no
//! deck daemon is running.

use crate::agent_cards_cli::{
    CODE_NO_DAEMON, CODE_NOT_IN_PANE, CODE_UNCONFIRMED, CODE_UNSUPPORTED, pane_identity,
};
use crate::close_cli::{EXIT_DAEMON_TOO_OLD, EXIT_OK, EXIT_REFUSED, EXIT_UNREACHABLE};
use crate::event::{InstanceAction, InstanceEntry, InstanceReply, InstanceRequest};
use crate::hook::Gated;
use crate::roles_cli::CliOutput;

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

/// `instance list [--json]`: the instances of the caller's orchestration.
pub fn run_list(json: bool) -> CliOutput {
    match send(InstanceAction::List, "instance list") {
        Ok(reply) => list_output(&reply.instances, json),
        Err(out) => out,
    }
}

/// `instance close <name>`: close one instance of the caller's orchestration.
pub fn run_close(name: &str) -> CliOutput {
    match send(
        InstanceAction::Close {
            name: name.to_string(),
        },
        "instance close",
    ) {
        Ok(reply) => ok(format!(
            "Closed instance {}\n",
            escape(reply.closed.as_deref().unwrap_or(name))
        )),
        Err(out) => out,
    }
}

fn send(action: InstanceAction, verb: &str) -> Result<InstanceReply, CliOutput> {
    let Some(identity) = pane_identity() else {
        return Err(error(
            format!(
                "{verb} runs inside an orchestrator's dot-agent-deck pane; \
                 DOT_AGENT_DECK_PANE_ID is not set."
            ),
            CODE_NOT_IN_PANE,
            EXIT_REFUSED,
        ));
    };
    let request = InstanceRequest {
        pane_id: identity.pane_id,
        agent_id: identity.agent_id,
        token: identity.token,
        action,
        timestamp: chrono::Utc::now(),
    };
    // Audit A5: while the deck's automatic restore is still bringing the
    // orchestration's agents back, the daemon answers at once that it is,
    // rather than hold the connection; ask again until it has, or until
    // `RESTORING_RETRY_WAIT` has passed, when that answer is printed.
    let deadline = std::time::Instant::now() + RESTORING_RETRY_WAIT;
    loop {
        let sent = crate::hook::send_instance_request(&request);
        if is_restoring(&sent) && std::time::Instant::now() + RESTORING_RETRY_INTERVAL < deadline {
            std::thread::sleep(RESTORING_RETRY_INTERVAL);
            continue;
        }
        return reply_of(sent, verb);
    }
}

/// How long `instance list` and `instance close` keep asking while the
/// daemon answers [`crate::state::on_demand::instance_code::RESTORING`].
const RESTORING_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long they wait between two such asks.
const RESTORING_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether `sent` is the daemon's answer that its automatic restore is still
/// bringing the orchestration's agents back.
fn is_restoring(sent: &Gated) -> bool {
    let Gated::Reply(line) = sent else {
        return false;
    };
    serde_json::from_str::<InstanceReply>(line.trim()).is_ok_and(|reply| {
        !reply.ok
            && reply.code.as_deref() == Some(crate::state::on_demand::instance_code::RESTORING)
    })
}

/// What a gated send's outcome means for `verb`: the daemon's accepted
/// answer, or the output to print instead.
pub fn reply_of(sent: Gated, verb: &str) -> Result<InstanceReply, CliOutput> {
    let line = match sent {
        Gated::NotConfirmed {
            refusal: Some((code, message)),
            ..
        } => {
            return Err(error(
                format!("the daemon refused `{verb}`: {message}"),
                &code,
                EXIT_REFUSED,
            ));
        }
        Gated::NotConfirmed { why, .. } if why == crate::hook::GATED_NO_DAEMON => {
            return Err(error(
                "no deck daemon is running.",
                CODE_NO_DAEMON,
                EXIT_UNREACHABLE,
            ));
        }
        Gated::NotConfirmed { .. } => {
            return Err(error(
                format!(
                    "the running deck daemon predates on-demand instances, so `{verb}` was not \
                     sent; replace the daemon with the current release to use it."
                ),
                CODE_UNSUPPORTED,
                EXIT_DAEMON_TOO_OLD,
            ));
        }
        Gated::Unconfirmed(why) => {
            return Err(error(
                format!("the deck daemon did not confirm `{verb}` ({why}); check before retrying"),
                CODE_UNCONFIRMED,
                EXIT_REFUSED,
            ));
        }
        Gated::Reply(line) => line,
    };
    let Ok(reply) = serde_json::from_str::<InstanceReply>(line.trim()) else {
        return Err(error(
            "the deck daemon's answer could not be read",
            CODE_UNCONFIRMED,
            EXIT_REFUSED,
        ));
    };
    if !reply.ok {
        let code = reply.code.unwrap_or_else(|| "refused".to_string());
        let message = reply.message.unwrap_or_default();
        return Err(error(escape(&message), &code, EXIT_REFUSED));
    }
    Ok(reply)
}

/// Review (PR #2778, Qodo "Plain delegates now wait 60 s on silence"):
/// whether a `delegate --to <to>` sent from this pane may start on-demand
/// instances before the daemon answers it, so the CLI waits the longer
/// [`crate::hook::ON_DEMAND_DELEGATE_REPLY_TIMEOUT`] and reports silence as
/// unconfirmed. The daemon advertising on-demand orchestrations is not enough:
/// that is daemon-wide. So the caller's own orchestration is asked, with one
/// `instance list` ([`targets_may_start_instances`] reads the answer). Asked
/// only once the daemon advertises the capability.
pub fn delegate_may_start_instances(to: &[String]) -> bool {
    let Some(identity) = pane_identity() else {
        // The daemon could not be asked which orchestration this is; keep
        // the wait that cannot cut an on-demand start short.
        return true;
    };
    let request = InstanceRequest {
        pane_id: identity.pane_id,
        agent_id: identity.agent_id,
        token: identity.token,
        action: InstanceAction::List,
        timestamp: chrono::Utc::now(),
    };
    targets_may_start_instances(&crate::hook::send_instance_request(&request), to)
}

/// [`delegate_may_start_instances`]' reading of the daemon's answer to
/// `instance list`. `false` when the caller's orchestration starts no
/// instances (it is not on-demand, or the caller is not its orchestrator), or
/// when every target is an open instance's name, which a delegate routes to
/// as it is. `true` when a target is a role name of an on-demand
/// orchestration, and whenever the answer does not settle it (the restore is
/// still running, the list is too long, no answer), where a cut-short wait
/// would read an on-demand start as silence.
pub fn targets_may_start_instances(sent: &Gated, to: &[String]) -> bool {
    use crate::state::on_demand::instance_code::{NOT_ON_DEMAND, NOT_ORCHESTRATOR};
    let starts_none = |code: Option<&str>| matches!(code, Some(NOT_ON_DEMAND | NOT_ORCHESTRATOR));
    match sent {
        Gated::NotConfirmed {
            refusal: Some((code, _)),
            ..
        } => !starts_none(Some(code.as_str())),
        Gated::NotConfirmed { .. } | Gated::Unconfirmed(_) => true,
        Gated::Reply(line) => match serde_json::from_str::<InstanceReply>(line.trim()) {
            Ok(reply) if reply.ok => !to
                .iter()
                .all(|target| reply.instances.iter().any(|i| &i.name == target)),
            Ok(reply) => !starts_none(reply.code.as_deref()),
            Err(_) => true,
        },
    }
}

/// The listing: a JSON array, or a table with one line per instance, name
/// first.
pub fn list_output(instances: &[InstanceEntry], json: bool) -> CliOutput {
    if json {
        return match serde_json::to_string_pretty(instances) {
            Ok(text) => ok(format!("{text}\n")),
            Err(e) => error(
                format!("the listing could not be printed: {e}"),
                "failed",
                EXIT_REFUSED,
            ),
        };
    }
    if instances.is_empty() {
        return ok("No instances are open in this orchestration.\n".to_string());
    }
    let rows: Vec<[String; 3]> = instances
        .iter()
        .map(|i| {
            [
                escape(&i.name),
                escape(&i.role),
                i.state.as_str().to_string(),
            ]
        })
        .collect();
    let width = |col: usize, header: &str| {
        rows.iter()
            .map(|row| row[col].chars().count())
            .chain(std::iter::once(header.len()))
            .max()
            .unwrap_or(0)
    };
    let (name_w, role_w) = (width(0, "NAME"), width(1, "ROLE"));
    let mut out = format!("{:name_w$}  {:role_w$}  STATE\n", "NAME", "ROLE");
    for [name, role, state] in rows {
        out.push_str(&format!("{name:name_w$}  {role:role_w$}  {state}\n"));
    }
    ok(out)
}

fn escape(text: &str) -> String {
    crate::untrusted_text::escape_control_and_bidi(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::InstanceState;

    /// Review (PR #2778, Qodo "Plain delegates now wait 60 s on silence"): a
    /// delegate from an orchestration that is not on-demand, or to instances
    /// that are all open already, starts nothing, so it keeps the ordinary
    /// wait; a role name in an on-demand orchestration, or an answer that
    /// does not settle it, gets the longer one.
    #[test]
    fn only_an_on_demand_role_target_waits_for_instance_starts() {
        use crate::state::on_demand::instance_code;
        let to = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let refused = |code: &str| {
            Gated::Reply(serde_json::to_string(&InstanceReply::refused(code, "no")).unwrap())
        };
        assert!(!targets_may_start_instances(
            &refused(instance_code::NOT_ON_DEMAND),
            &to(&["coder"])
        ));
        assert!(!targets_may_start_instances(
            &refused(instance_code::NOT_ORCHESTRATOR),
            &to(&["coder"])
        ));
        assert!(!targets_may_start_instances(
            &Gated::NotConfirmed {
                refusal: Some((instance_code::NOT_ON_DEMAND.to_string(), "no".to_string())),
                why: "refused",
            },
            &to(&["coder"])
        ));
        let listed = Gated::Reply(
            serde_json::to_string(&InstanceReply {
                ok: true,
                instances: vec![InstanceEntry {
                    name: "coder-1".to_string(),
                    role: "coder".to_string(),
                    state: InstanceState::Busy,
                    pane_id: None,
                }],
                ..Default::default()
            })
            .unwrap(),
        );
        assert!(!targets_may_start_instances(&listed, &to(&["coder-1"])));
        assert!(targets_may_start_instances(&listed, &to(&["coder"])));
        assert!(targets_may_start_instances(
            &listed,
            &to(&["coder-1", "reviewer"])
        ));
        assert!(targets_may_start_instances(
            &refused(instance_code::RESTORING),
            &to(&["coder"])
        ));
        assert!(targets_may_start_instances(
            &Gated::Unconfirmed("timed out"),
            &to(&["coder"])
        ));
        assert!(targets_may_start_instances(
            &Gated::Reply("not json".to_string()),
            &to(&["coder"])
        ));
    }

    /// Audit A5: only the daemon's `restoring` refusal is asked again; any
    /// other answer, or no answer, is final.
    #[test]
    fn only_a_restoring_answer_is_asked_again() {
        let restoring = serde_json::to_string(&InstanceReply::refused(
            crate::state::on_demand::instance_code::RESTORING,
            "the deck is still bringing back reviewer-1 after its restart",
        ))
        .unwrap();
        assert!(is_restoring(&Gated::Reply(restoring.clone())));
        let unknown = serde_json::to_string(&InstanceReply::refused(
            crate::state::on_demand::instance_code::UNKNOWN_INSTANCE,
            "no such instance",
        ))
        .unwrap();
        assert!(!is_restoring(&Gated::Reply(unknown)));
        let listed = serde_json::to_string(&InstanceReply {
            ok: true,
            ..Default::default()
        })
        .unwrap();
        assert!(!is_restoring(&Gated::Reply(listed)));
        assert!(!is_restoring(&Gated::Unconfirmed(
            "no answer within the wait"
        )));
        // Once the wait is over, the answer is printed with its code.
        let printed = reply_of(Gated::Reply(restoring), "instance list").unwrap_err();
        assert!(printed.stderr.contains("[restoring]"), "{}", printed.stderr);
    }

    fn entry(name: &str, state: InstanceState) -> InstanceEntry {
        InstanceEntry {
            name: name.to_string(),
            role: "reviewer".to_string(),
            state,
            pane_id: Some("p".to_string()),
        }
    }

    #[test]
    fn the_table_puts_the_name_first_and_says_busy_or_idle() {
        let out = list_output(
            &[
                entry("reviewer-1", InstanceState::Busy),
                entry("reviewer-12", InstanceState::Idle),
            ],
            false,
        );
        assert_eq!(out.code, EXIT_OK);
        let lines: Vec<Vec<&str>> = out
            .stdout
            .lines()
            .map(|line| line.split_whitespace().collect())
            .collect();
        assert_eq!(lines[0], ["NAME", "ROLE", "STATE"]);
        assert_eq!(lines[1], ["reviewer-1", "reviewer", "busy"]);
        assert_eq!(lines[2], ["reviewer-12", "reviewer", "idle"]);
    }

    #[test]
    fn the_json_listing_is_an_array_of_name_role_and_state() {
        let out = list_output(&[entry("reviewer-1", InstanceState::Idle)], true);
        let value: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(value[0]["name"], "reviewer-1");
        assert_eq!(value[0]["role"], "reviewer");
        assert_eq!(value[0]["state"], "idle");
        let empty = list_output(&[], true);
        assert_eq!(empty.stdout.trim(), "[]");
    }

    #[test]
    fn a_daemon_that_does_not_confirm_instances_is_an_upgrade_failure() {
        let Err(out) = reply_of(
            Gated::NotConfirmed {
                refusal: None,
                why: "the daemon did not name the verb",
            },
            "instance list",
        ) else {
            panic!("an older daemon is never a success");
        };
        assert_eq!(out.code, EXIT_DAEMON_TOO_OLD);
        assert!(out.stderr.contains("replace the daemon"), "{}", out.stderr);
    }

    #[test]
    fn a_refused_request_exits_nonzero_with_the_daemons_sentence() {
        let line = serde_json::to_string(&InstanceReply::refused(
            "unknown_instance",
            "no instance named `reviewer-99`",
        ))
        .unwrap();
        let Err(out) = reply_of(Gated::Reply(line), "instance close") else {
            panic!("a refusal is not a success");
        };
        assert_eq!(out.code, EXIT_REFUSED);
        assert!(out.stderr.contains("reviewer-99"), "{}", out.stderr);
        assert!(out.stderr.contains("[unknown_instance]"), "{}", out.stderr);
    }
}

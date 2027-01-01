//! `dot-agent-deck waiting`: an agent tells the deck that it stopped to ask
//! the user something ([`crate::agent_waiting`]).
//!
//! It runs inside an agent's pane and goes over the hook socket,
//! authenticated by the pane's hook capability token, and only after the
//! daemon confirms on the same connection that it takes the message.
//!
//! `card publish` is the same command as releases with agent cards spelled
//! it. It stays, hidden, because a daemon from such a release tells the
//! agents it starts to run it (issue #3013).
//!
//! Exit codes: 0 done; 1 refused, invalid input or failed (the message names
//! a stable `[code]`; `unanswered` means the daemon was late and nothing was
//! sent, so the command can be run again); 2 the running daemon does not support this; 3 no deck
//! daemon is running.

use crate::agent_waiting::{AgentReport, ReportStatus};
use crate::close_cli::{EXIT_DAEMON_TOO_OLD, EXIT_OK, EXIT_REFUSED, EXIT_UNREACHABLE};
use crate::pane_cli::{
    CODE_NO_DAEMON, CODE_NOT_IN_PANE, CODE_UNANSWERED, CODE_UNCONFIRMED, CODE_UNSUPPORTED,
    UNANSWERED, pane_identity,
};
use crate::roles_cli::CliOutput;

/// `waiting` with no question.
pub const CODE_QUESTION_EMPTY: &str = "question_empty";
/// A `card publish` whose status or `--file` cannot be read as a report.
pub const CODE_REPORT_INVALID: &str = "report_invalid";

/// The largest `card publish --file`, as releases with agent cards had it.
const MAX_REPORT_BYTES: usize = 64 * 1024;

fn error(sentence: impl std::fmt::Display, code: &str, exit: u8) -> CliOutput {
    CliOutput {
        stdout: String::new(),
        stderr: format!("Error: {sentence} [{code}]\n"),
        code: exit,
    }
}

fn ok(stdout: &str) -> CliOutput {
    CliOutput {
        stdout: stdout.to_string(),
        stderr: String::new(),
        code: EXIT_OK,
    }
}

/// `dot-agent-deck waiting <QUESTION>`.
pub fn run_waiting(question: &str) -> CliOutput {
    let report = AgentReport::waiting(question);
    if report.summary.as_deref().is_none_or(str::is_empty) {
        return error(
            "say what you are asking the user.",
            CODE_QUESTION_EMPTY,
            EXIT_REFUSED,
        );
    }
    send(report)
}

/// The hidden `card publish`: a `waiting` status is [`run_waiting`] with the
/// summary as the question, and any other says the agent no longer waits.
pub fn run_card_publish(status: Option<&str>, summary: Option<&str>) -> CliOutput {
    let Some(status) = status.map_or(Some(ReportStatus::default()), ReportStatus::parse) else {
        return invalid("the status is not working, waiting, done or failed");
    };
    publish(status, summary.unwrap_or_default())
}

/// `card publish --clear`: an empty report, which ends a wait here and, on a
/// daemon that still has agent cards, removes the agent's card.
pub fn run_card_clear() -> CliOutput {
    send(AgentReport::default())
}

fn invalid(why: impl std::fmt::Display) -> CliOutput {
    error(
        format_args!("the report is not valid: {why}."),
        CODE_REPORT_INVALID,
        EXIT_REFUSED,
    )
}

fn publish(status: ReportStatus, question: &str) -> CliOutput {
    if status == ReportStatus::Waiting {
        return send(AgentReport::waiting(if question.trim().is_empty() {
            "The agent is waiting for you."
        } else {
            question
        }));
    }
    send(AgentReport {
        status: Some(status),
        ..AgentReport::default()
    })
}

/// `card publish --file`: the status, and the summary and question texts as
/// one question, of the report in `path` (`-` for stdin); the rest of the card
/// is ignored.
pub fn run_card_publish_file(path: &str, format: Option<&str>) -> CliOutput {
    let text = match read_report(path, std::io::stdin()) {
        Ok(text) => text,
        Err(e) => return invalid(e),
    };
    let toml = format.map_or_else(|| path.ends_with(".toml"), |f| f == "toml");
    match parse_report(&text, toml) {
        Ok(report) => publish(report.status.unwrap_or_default(), &report.text()),
        Err(e) => invalid(e),
    }
}

/// The report's text: bounded, and from a regular file or stdin only.
fn read_report(path: &str, stdin: impl std::io::Read) -> Result<String, String> {
    let text = crate::bounded_read::read_task_input(path, stdin)?;
    if text.len() > MAX_REPORT_BYTES {
        return Err(format!("it is larger than {MAX_REPORT_BYTES} bytes"));
    }
    Ok(text)
}

fn parse_report(text: &str, toml: bool) -> Result<AgentReport, String> {
    if toml {
        toml::from_str(text).map_err(|e| e.message().to_string())
    } else {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }
}

fn send(report: AgentReport) -> CliOutput {
    let Some(pane) = pane_identity() else {
        return error(
            "this command runs inside an agent's pane in the deck.",
            CODE_NOT_IN_PANE,
            EXIT_REFUSED,
        );
    };
    output(crate::hook::send_card_publish(
        &crate::event::CardPublishRequest {
            pane_id: pane.pane_id,
            agent_id: pane.agent_id,
            token: pane.token,
            report,
            timestamp: chrono::Utc::now(),
        },
    ))
}

/// What the command prints and exits with for the gated send's outcome.
fn output(sent: crate::hook::Gated) -> CliOutput {
    use crate::hook::Gated;
    let refused = |message: &str, code: &str| {
        error(
            format!("the daemon did not take this: {message}"),
            code,
            EXIT_REFUSED,
        )
    };
    let line = match sent {
        Gated::NotConfirmed {
            refusal: Some((code, message)),
            ..
        } => return refused(&message, &code),
        Gated::NotConfirmed { why, .. } if why == crate::hook::GATED_NO_ANSWER => {
            return error(UNANSWERED, CODE_UNANSWERED, EXIT_REFUSED);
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
                "the running deck daemon does not support this; upgrade it.",
                CODE_UNSUPPORTED,
                EXIT_DAEMON_TOO_OLD,
            );
        }
        Gated::Unconfirmed(why) => {
            return error(
                format!("the deck daemon did not confirm this ({why})"),
                CODE_UNCONFIRMED,
                EXIT_REFUSED,
            );
        }
        Gated::Reply(line) => line,
    };
    match serde_json::from_str::<crate::event::CardPublishReply>(line.trim()) {
        Ok(reply) if reply.accepted => ok("Told the deck.\n"),
        Ok(reply) => refused(
            reply.message.as_deref().unwrap_or_default(),
            reply.code.as_deref().unwrap_or("refused"),
        ),
        Err(_) => error(
            "the deck daemon's answer could not be read",
            CODE_UNCONFIRMED,
            EXIT_REFUSED,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook::Gated;

    #[test]
    fn outcomes_map_to_exit_codes() {
        let not_confirmed = |refusal, why| output(Gated::NotConfirmed { refusal, why });
        assert_eq!(
            not_confirmed(None, crate::hook::GATED_NO_DAEMON).code,
            EXIT_UNREACHABLE
        );
        assert_eq!(not_confirmed(None, "old").code, EXIT_DAEMON_TOO_OLD);
        // A daemon that is late is not one that is too old.
        let late = not_confirmed(None, crate::hook::GATED_NO_ANSWER);
        assert_eq!(late.code, EXIT_REFUSED);
        assert!(late.stderr.contains("[unanswered]"), "{}", late.stderr);
        assert!(late.stderr.contains("nothing was sent"), "{}", late.stderr);
        let refused = not_confirmed(Some(("missing_token".into(), "no token".into())), "refused");
        assert_eq!(refused.code, EXIT_REFUSED);
        assert!(refused.stderr.contains("[missing_token]"));
        assert_eq!(output(Gated::Unconfirmed("lost")).code, EXIT_REFUSED);
        assert_eq!(output(Gated::Reply("not json".into())).code, EXIT_REFUSED);
        let accepted = output(Gated::Reply(
            r#"{"accepted":true,"key":"p/1","revision":2}"#.into(),
        ));
        assert_eq!(accepted.code, EXIT_OK);
    }

    /// Issue #3013: a report file written for a release with agent cards
    /// still reads, in either format, as whether the agent waits.
    #[test]
    fn a_whole_card_in_a_file_reads_as_a_wait() {
        let json = r##"{"status":"waiting","summary":"PR is ready","fields":[{"name":"pull-request","value":"#123"}]}"##;
        let toml = "status = 'waiting'\nsummary = 'PR is ready'\n[[actions]]\nname = 'merge'\n";
        for (text, is_toml) in [(json, false), (toml, true)] {
            let report = parse_report(text, is_toml).unwrap();
            assert_eq!(report.status, Some(ReportStatus::Waiting));
            assert_eq!(report.summary.as_deref(), Some("PR is ready"));
        }
        assert!(parse_report("status =", true).is_err());
    }

    #[test]
    fn a_report_that_cannot_be_read_is_refused_before_anything_is_sent() {
        let out = run_card_publish(Some("waitng"), Some("Delete it?"));
        assert_eq!(out.code, EXIT_REFUSED);
        assert!(out.stderr.contains("[report_invalid]"), "{}", out.stderr);

        let big = "x".repeat(MAX_REPORT_BYTES + 1);
        assert!(read_report("-", big.as_bytes()).is_err());
        assert!(read_report("-", &big.as_bytes()[1..]).is_ok());
        let dir = crate::test_temp::tempdir().unwrap();
        assert!(read_report(dir.path().to_str().unwrap(), std::io::empty()).is_err());
    }

    /// An empty report is what a daemon with agent cards clears a card on.
    #[test]
    fn the_cleared_report_is_empty_on_the_wire() {
        assert_eq!(
            serde_json::to_string(&AgentReport::default()).unwrap(),
            "{}"
        );
    }

    #[test]
    fn an_empty_question_is_refused_before_anything_is_sent() {
        let out = run_waiting(" \n ");
        assert_eq!(out.code, EXIT_REFUSED);
        assert!(out.stderr.contains("[question_empty]"), "{}", out.stderr);
    }
}

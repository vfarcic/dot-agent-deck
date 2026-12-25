//! Whether a deck in a cluster is ready, from its own connection check run in
//! its pod, and the lines both clients show until it is.
//!
//! Until every line passes, the deck's section shows the ones that do not.
//! When what is missing is the Substrate owner's step (the atespace and its
//! role, the router's allow-list, the grant for the credential Secrets), it
//! says so first and shows the command that prints that step's commands,
//! since the deck can do nothing about it itself.

use serde::{Deserialize, Serialize};

use crate::cluster_link::registry::ClusterDeckEntry;
use crate::substrate::check::{PieceId, PieceState, SubstrateTestReport};
use crate::untrusted_text::escape_control_and_bidi;

/// What a deck waiting only for its Substrate owner says.
pub const WAITING_FOR_OWNER: &str = "Waiting for the Substrate owner's step";

/// One line of the check that does not pass yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadinessLine {
    /// The check's own name for it, such as "Atespace".
    pub title: String,
    pub state: PieceState,
    /// What the deck found, escaped.
    pub message: String,
    /// What to do about it, escaped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

/// Where a deck stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "readiness")]
pub enum Readiness {
    /// Every line of its check passes.
    Ready,
    /// Some do not.
    Waiting {
        /// Whether the Substrate owner's step is what is missing: one of its
        /// pieces does not pass, and every piece that fails is one of its.
        owner_step: bool,
        lines: Vec<ReadinessLine>,
    },
    /// The check could not be asked, and why.
    Unchecked { why: String },
}

/// The pieces the Substrate owner's step settles.
fn owner_settles(id: PieceId) -> bool {
    matches!(
        id,
        PieceId::Atespace | PieceId::Router | PieceId::Credentials
    )
}

/// A piece that passes: information counts as passing (and so does a state
/// from a newer deck, read as information); a warning, a failure or a piece
/// that was not checked does not.
fn passes(state: PieceState) -> bool {
    matches!(
        state,
        PieceState::Pass | PieceState::Info | PieceState::Unknown
    )
}

/// What the deck or its connection said, as a screen shows it: what the deck
/// list hides is hidden, and the rest is escaped.
fn shown(said: &str) -> String {
    escape_control_and_bidi(&crate::deck_list::hide_credentials(said))
}

/// The deck's readiness from its check's report. `deck` is its registry row,
/// whose cluster the commands in the report are pointed at
/// ([`SubstrateTestReport::for_cluster`]).
pub fn readiness(report: &SubstrateTestReport, deck: Option<&ClusterDeckEntry>) -> Readiness {
    let pointed = deck.map(|deck| report.for_cluster(&super::manage::target_of(deck)));
    let report = pointed.as_ref().unwrap_or(report);
    let waiting: Vec<_> = report
        .pieces
        .iter()
        .filter(|piece| !passes(piece.state))
        .collect();
    if waiting.is_empty() {
        return Readiness::Ready;
    }
    Readiness::Waiting {
        owner_step: waiting.iter().any(|piece| owner_settles(piece.id))
            && waiting
                .iter()
                .filter(|piece| piece.state == PieceState::Fail)
                .all(|piece| owner_settles(piece.id)),
        lines: waiting
            .into_iter()
            .map(|piece| ReadinessLine {
                title: piece.id.label().to_string(),
                state: piece.state,
                message: shown(&piece.message),
                remedy: piece.remedy.as_deref().map(shown),
            })
            .collect(),
    }
}

impl Readiness {
    /// The one line a deck's section leads with.
    pub fn headline(&self) -> String {
        match self {
            Readiness::Ready => "Ready".to_string(),
            Readiness::Waiting {
                owner_step: true, ..
            } => WAITING_FOR_OWNER.to_string(),
            Readiness::Waiting { lines, .. } => match lines.len() {
                1 => "Not ready: 1 check does not pass".to_string(),
                n => format!("Not ready: {n} checks do not pass"),
            },
            Readiness::Unchecked { why } => {
                format!("Not checked: {}", shown(why))
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Readiness::Ready)
    }
}

/// The command that prints the Substrate owner's step for `deck`, which the
/// user runs, or hands to whoever owns Substrate, as it is shown
/// ([`crate::cluster_deck_cli::Target::shown`]).
pub fn owner_command(deck: &ClusterDeckEntry) -> String {
    super::manage::target_of(deck).owner_command()
}

/// What a deck's section says while the owner's step is missing: who does it,
/// and the command that prints it ([`owner_command`]), last so it can be
/// copied to its end.
pub fn owner_step_words(deck: &ClusterDeckEntry) -> String {
    let note = super::manage::target_of(deck)
        .hidden_note()
        .map(|note| format!(" ({})", note.trim_end_matches('.')))
        .unwrap_or_default();
    format!(
        "A Substrate owner runs the commands this prints, then the deck checks again on its own{note}: {}",
        owner_command(deck)
    )
}

/// Ask `deck`'s own connection check through its link, as a client that is
/// not attached to it does (the CLI after `remote add`, a settings screen
/// that just installed it), and read its readiness.
pub async fn check(deck: &ClusterDeckEntry) -> Readiness {
    use crate::cluster_link::connection::ClusterConnection;
    use crate::daemon_client::{DaemonClient, GatedQuery};
    let connection = match ClusterConnection::open(deck).await {
        Ok(connection) => connection,
        Err(e) => return Readiness::Unchecked { why: e.to_string() },
    };
    let client = DaemonClient::new(connection.address().to_path_buf()).with_protocol_gate();
    let timeout = crate::substrate::TEST_TIMEOUT;
    let answer = tokio::time::timeout(timeout, client.test_substrate_connection()).await;
    drop(connection);
    match answer {
        Ok(Ok(GatedQuery::Answered(report))) => readiness(&report, Some(deck)),
        Ok(Ok(GatedQuery::Unsupported)) => Readiness::Unchecked {
            why: "the deck does not run the connection check".into(),
        },
        Ok(Err(e)) => Readiness::Unchecked { why: e.to_string() },
        Err(_) => Readiness::Unchecked {
            why: format!(
                "its connection check did not answer within {} seconds",
                timeout.as_secs()
            ),
        },
    }
}

/// The text the CLI prints for `readiness` of `deck`: the headline, each
/// line that does not pass, and the owner's command when that step is what
/// is missing.
pub fn render(readiness: &Readiness, deck: &ClusterDeckEntry) -> String {
    let mut text = format!("Readiness: {}\n", readiness.headline());
    if let Readiness::Waiting { owner_step, lines } = readiness {
        for line in lines {
            let mark = crate::substrate::piece_mark(line.state);
            text.push_str(&format!("[{mark}] {}: {}\n", line.title, line.message));
            if let Some(remedy) = &line.remedy {
                text.push_str(&format!("       → {remedy}\n"));
            }
        }
        if *owner_step {
            text.push_str(&owner_step_words(deck));
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::check::CheckPiece;

    fn piece(id: PieceId, state: PieceState, message: &str) -> CheckPiece {
        serde_json::from_value(serde_json::json!({
            "id": id.as_str(), "state": state, "message": message, "remedy": "do \u{1b}[2Jit"
        }))
        .unwrap()
    }

    fn report(pieces: Vec<CheckPiece>) -> SubstrateTestReport {
        SubstrateTestReport::from_pieces("dot-agent-deck-k7m2q4xa".into(), pieces)
    }

    #[test]
    fn a_deck_whose_every_line_passes_is_ready() {
        let ready = readiness(
            &report(vec![
                piece(PieceId::Settings, PieceState::Pass, "fine"),
                piece(PieceId::RouterScope, PieceState::Info, "a note"),
            ]),
            None,
        );
        assert_eq!(ready, Readiness::Ready);
        assert_eq!(ready.headline(), "Ready");
    }

    #[test]
    fn a_missing_atespace_waits_for_the_owner_and_shows_only_what_does_not_pass() {
        let waiting = readiness(
            &report(vec![
                piece(PieceId::Settings, PieceState::Pass, "fine"),
                piece(PieceId::Atespace, PieceState::Fail, "There is no atespace"),
                piece(
                    PieceId::CertificateRequests,
                    PieceState::Warn,
                    "may request",
                ),
            ]),
            None,
        );
        let Readiness::Waiting { owner_step, lines } = &waiting else {
            panic!("{waiting:?}");
        };
        assert!(owner_step);
        let titles: Vec<&str> = lines.iter().map(|l| l.title.as_str()).collect();
        assert_eq!(titles, vec!["Atespace", "Certificate requests"]);
        assert_eq!(waiting.headline(), WAITING_FOR_OWNER);
        assert!(!lines[0].remedy.as_ref().unwrap().contains('\u{1b}'));
    }

    #[test]
    fn a_problem_the_owner_cannot_settle_counts_the_checks() {
        let waiting = readiness(
            &report(vec![piece(
                PieceId::ControlApi,
                PieceState::Fail,
                "no answer",
            )]),
            None,
        );
        assert_eq!(waiting.headline(), "Not ready: 1 check does not pass");
        // The router fails too, but the owner's step would not make it ready.
        let waiting = readiness(
            &report(vec![
                piece(PieceId::ControlApi, PieceState::Fail, "no answer"),
                piece(PieceId::Router, PieceState::Fail, "no answer"),
            ]),
            None,
        );
        assert_eq!(waiting.headline(), "Not ready: 2 checks do not pass");
    }

    /// A token the deck's check, or the connection to it, repeats is hidden.
    #[test]
    fn what_the_check_said_hides_what_the_deck_list_hides() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let report = SubstrateTestReport {
            ok: false,
            atespace: "deck-abcdefgh".into(),
            pieces: vec![piece(
                PieceId::Router,
                PieceState::Fail,
                &format!("no Secret {TOKEN}"),
            )],
        };
        let Readiness::Waiting { lines, .. } = readiness(&report, None) else {
            panic!("it does not pass");
        };
        assert_eq!(
            lines[0].message,
            format!("no Secret {}", crate::deck_list::HIDDEN_CREDENTIAL)
        );
        let unchecked = Readiness::Unchecked {
            why: format!("no context {TOKEN}"),
        };
        assert!(!unchecked.headline().contains("glpat"));
    }

    #[test]
    fn the_owner_command_names_the_deck_s_cluster() {
        let deck = ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: Some("/home/u/my kube".into()),
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        };
        assert_eq!(
            owner_command(&deck),
            "dot-agent-deck cluster-deck owner-commands --kubeconfig '/home/u/my kube' --context kind-dot --namespace team-a --name team-deck"
        );
    }

    /// A context the registry accepted may still hold a direction mark; the
    /// words a screen shows escape it, as the readiness lines are escaped.
    #[test]
    fn the_owner_s_words_escape_what_the_registry_holds() {
        let deck = ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: Some("/home/u/\u{202e}kube".into()),
            context: "kind\u{202e}dot".into(),
            namespace: "team-a".into(),
        };
        let words = owner_step_words(&deck);
        assert!(!words.contains('\u{202e}'), "{words:?}");
        assert!(words.contains("owner-commands"), "{words}");
        assert!(!words.contains("put in the value"), "{words}");
    }

    /// A name the deck list hides is hidden in the owner's words, which say
    /// to put in the saved one.
    #[test]
    fn the_owner_s_words_hide_what_the_deck_list_hides() {
        let deck = ClusterDeckEntry {
            name: "demo.glpat-aaaaaaaaaaaaaaaaaaaa".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
        };
        let words = owner_step_words(&deck);
        assert!(!words.contains("glpat-"), "{words}");
        assert!(
            words.contains("put in the value you saved for this deck")
                && words.ends_with("--name '(hidden: it looks like a credential)'"),
            "{words}"
        );
    }

    /// The deck's own answer names no cluster: its lines, the message and the
    /// remedy alike, name the one the deck was registered with, and say what
    /// to put in for a context the deck list hides.
    #[test]
    fn a_readiness_line_s_commands_name_the_deck_s_cluster() {
        use crate::substrate::check::{AtespaceFinding, atespace_piece, control_failure};
        use crate::substrate::control::ControlError;
        let deck = |context: &str| ClusterDeckEntry {
            name: "team-deck".into(),
            id: "k7m2q4xa".into(),
            kubeconfig: Some("/home/dev/prod-config".into()),
            context: context.into(),
            namespace: "team-a".into(),
        };
        let leftover =
            "could not delete it; delete it with `kubectl ate delete actor-template probe -a ns-a`";
        let report = report(vec![
            control_failure(&ControlError::Unauthenticated("no".into()), "h:1"),
            atespace_piece(
                "ns-a",
                "deck",
                &AtespaceFinding::Failed(ControlError::NotFound("no".into())),
            ),
            atespace_piece(
                "ns-a",
                "deck",
                &AtespaceFinding::Failed(ControlError::Other(leftover.into())),
            ),
        ]);
        let text = render(
            &readiness(&report, Some(&deck("prod-east"))),
            &deck("prod-east"),
        );
        let flags = "--kubeconfig /home/dev/prod-config --context prod-east";
        for command in [
            format!("kubectl {flags} --namespace team-a describe pod"),
            format!("kubectl ate {flags} create atespace ns-a"),
            format!("kubectl ate {flags} delete actor-template probe -a ns-a"),
        ] {
            assert!(text.contains(&command), "{command}:\n{text}");
        }
        assert!(!text.contains("put in the value"), "{text}");

        let hidden = deck("prod:glpat-aaaaaaaaaaaaaaaaaaaa");
        let Readiness::Waiting { lines, .. } = readiness(&report, Some(&hidden)) else {
            panic!("it does not pass");
        };
        for said in [
            lines[0].remedy.as_ref().unwrap(),
            lines[1].remedy.as_ref().unwrap(),
            &lines[2].message,
        ] {
            assert!(!said.contains("glpat"), "{said}");
            assert!(
                said.contains("--context '(hidden: it looks like a credential)'")
                    && said.ends_with(&crate::cluster_deck_cli::hidden_words()),
                "{said}"
            );
        }
        assert!(
            !lines[1].message.contains("put in the value"),
            "no command: {lines:?}"
        );
    }
}

//! What the commands an agent runs in its own pane share (`waiting`, `fleet
//! send`, `instance`): the pane's identity, and the codes their messages name.

/// The code a refusal names when no deck daemon is running.
pub const CODE_NO_DAEMON: &str = "no_daemon";
/// The code a refusal names when the running daemon does not support the
/// command.
pub const CODE_UNSUPPORTED: &str = "unsupported";
/// The command ran outside a deck pane.
pub const CODE_NOT_IN_PANE: &str = "not_in_pane";
/// The daemon took the request and its answer never arrived.
pub const CODE_UNCONFIRMED: &str = "unconfirmed";

/// The daemon did not say in time whether it supports the command, so nothing
/// was sent ([`crate::hook::GATED_NO_ANSWER`]).
pub const CODE_UNANSWERED: &str = "unanswered";

/// What a command says with [`CODE_UNANSWERED`].
pub const UNANSWERED: &str = "the deck daemon did not answer in time, so nothing was sent. It may \
     be busy: try again. If this keeps happening, the daemon may be older than this \
     dot-agent-deck and need an upgrade.";

/// The pane identity a command sends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneIdentity {
    pub pane_id: String,
    pub agent_id: Option<String>,
    pub token: Option<String>,
}

/// The pane identity from this process's environment, `None` outside a deck
/// pane.
pub fn pane_identity() -> Option<PaneIdentity> {
    let read = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    Some(PaneIdentity {
        pane_id: read(crate::agent_pty::DOT_AGENT_DECK_PANE_ID)?,
        agent_id: read(crate::agent_pty::DOT_AGENT_DECK_AGENT_ID),
        token: crate::hook_provenance::token_from_env(),
    })
}

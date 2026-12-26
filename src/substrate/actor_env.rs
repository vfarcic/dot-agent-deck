//! PRD #2662 M5a (audit A18-1): the environment an agent in Substrate is
//! started with.
//!
//! It is an allow-list: a variable is sent to the sandbox because the deck
//! put it there, and not otherwise ([`for_actor`]). A pane's environment can
//! hold anything the deck's does, and no list of what a credential looks like
//! is complete, so what the deck does not know stays here. The deck's own
//! variables are named one by one, with the value the deck gives them where it
//! is fixed.

use super::credentials;

/// The environment variables the agent's TLS clients read a CA bundle from:
/// in a sandbox, the gateway's ([`TRUST_BUNDLE_FILE`]).
pub const TRUST_ENV: &[&str] = &["NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE", "GIT_SSL_CAINFO"];

/// Where the gateway's CA bundle is in an actor.
pub const TRUST_BUNDLE_FILE: &str = "/run/ate/egress-trust-bundle/trust-bundle.pem";

/// The deck's own control variables an agent in a sandbox needs: who it is,
/// and the work and telemetry run its reports belong to. Not its endpoints,
/// which its host sets, nor any other `DOT_AGENT_DECK_*`.
const CONTROL: &[&str] = &[
    crate::agent_pty::DOT_AGENT_DECK_PANE_ID,
    crate::agent_pty::DOT_AGENT_DECK_AGENT_ID,
    crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY,
    crate::work_journal::ENV_WORK_ID,
    crate::telemetry::shim::RUN_ID_ENV,
];

/// The settings of agent CLIs the deck starts them with, with their values:
/// each registered agent's status switch, and Claude Code's prompt
/// suggestions turned off.
fn launch_settings() -> impl Iterator<Item = (&'static str, &'static str)> {
    crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.status_osc7501)
        .filter_map(|osc| osc.enable_env)
        .chain([(
            crate::unattended_pane::CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION,
            "false",
        )])
}

/// Whether `name=value` is one the deck itself put in a sandbox's
/// environment. git's entries are apart ([`credentials::deck_git_config`]).
fn decks_own(name: &str, value: &str) -> bool {
    CONTROL.contains(&name)
        || (TRUST_ENV.contains(&name) && value == TRUST_BUNDLE_FILE)
        || credentials::holds_placeholder(name, value)
        || launch_settings().any(|own| own == (name, value))
}

/// Whether the deck or its agent host sets `name` in a sandbox, so that no
/// credential can be given there.
pub(super) fn is_decks_own(name: &str) -> bool {
    name.starts_with("DOT_AGENT_DECK_")
        || name.starts_with("GIT_CONFIG_")
        || TRUST_ENV.contains(&name)
        || ["HOME", "PATH", "SHELL", "TERM"].contains(&name)
        || launch_settings().any(|(own, _)| own == name)
}

/// What of `env`, a pane's environment, its agent is started with in a
/// sandbox: the deck's own variables.
pub fn for_actor(env: &[(String, String)]) -> Vec<(String, String)> {
    let mut sent: Vec<(String, String)> = env
        .iter()
        .filter(|(name, value)| decks_own(name, value))
        .cloned()
        .collect();
    sent.extend(credentials::deck_git_config(env));
    sent
}

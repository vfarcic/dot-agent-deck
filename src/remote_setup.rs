//! Issue #2663: `dot-agent-deck remote setup` — start the agent that installs
//! the deck on another machine and registers it here, from a terminal. With
//! `--cluster` (PRD #2662 M9d) it starts the agent that installs the deck in a
//! Kubernetes cluster instead
//! ([`crate::authoring_seeds::AuthoringKind::AddClusterDeck`]), in the same
//! place, for the user's kubeconfig.
//!
//! It is the CLI's door to the same briefed agent the desktop's **Add a deck**
//! button and New agent chip start
//! ([`crate::authoring_seeds::AuthoringKind::AddDeck`]): a pane on THIS
//! machine's daemon, in `$HOME`, where the user's ssh keys and ssh config are.
//! It never starts a daemon of its own: an agent in a daemon nobody is
//! watching is an agent nobody can answer.

use crate::authoring_seeds::AuthoringKind;
use crate::daemon_client::{ClientError, DaemonClient, GatedQuery, StartAgentOptions};
use crate::new_agent_options::NewAgentOptions;

/// The name the started agent's card carries.
pub const DISPLAY_NAME: &str = "add a deck";

/// Which command `remote setup` starts, or why it starts none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentChoice {
    /// Start this command.
    Start(String),
    /// Several agents are installed and nothing says which: their labels.
    Several(Vec<String>),
    /// No supported agent was detected.
    None,
}

/// Choose the command: `--command` when given, else the daemon host's
/// `default_command`, else the one installed agent. Several installed agents,
/// or none, choose nothing — the caller asks for `--command` instead of
/// guessing, the same rule the desktop's **Add a deck** button follows before
/// it shows its picker.
pub fn choose_agent(explicit: Option<&str>, options: Option<&NewAgentOptions>) -> AgentChoice {
    if let Some(command) = explicit.map(str::trim).filter(|c| !c.is_empty()) {
        return AgentChoice::Start(command.to_string());
    }
    let Some(options) = options else {
        return AgentChoice::None;
    };
    if let Some(command) = options
        .default_command
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        return AgentChoice::Start(command.to_string());
    }
    let installed: Vec<(&str, Option<&str>)> = options
        .installed_agents
        .iter()
        .filter_map(|id| {
            options
                .agents
                .iter()
                .find(|agent| &agent.id == id)
                .map(|agent| {
                    (
                        agent.display_name.as_str(),
                        agent.default_command.as_deref(),
                    )
                })
        })
        .collect();
    match installed.as_slice() {
        [] => AgentChoice::None,
        [(_, Some(command))] => AgentChoice::Start((*command).to_string()),
        [(label, None)] => AgentChoice::Several(vec![(*label).to_string()]),
        several => AgentChoice::Several(
            several
                .iter()
                .map(|(label, _)| (*label).to_string())
                .collect(),
        ),
    }
}

/// What `remote setup` printed and how it exits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

impl SetupOutput {
    fn failed(message: String) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("{message}\n"),
            success: false,
        }
    }
}

/// A pane id for the started agent: `setup-` and this process's id and the
/// time, which only has to be unique among the daemon's live panes.
fn mint_pane_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("setup-{}-{nanos:x}", std::process::id())
}

/// What `remote setup` says that depends on which deck the agent adds.
struct Words {
    /// The command, as a retry hint names it.
    again: &'static str,
    /// "the agent that adds a deck…", for a sentence.
    agent: &'static str,
    /// What the agent asks for, after "it asks for".
    asks: &'static str,
    /// How to add the deck without an agent.
    by_hand: &'static str,
}

fn words(kind: AuthoringKind) -> Words {
    match kind {
        AuthoringKind::AddClusterDeck => Words {
            again: "dot-agent-deck remote setup --cluster",
            agent: "the agent that adds a deck in a Kubernetes cluster",
            asks: "the cluster, the namespace and name for the deck, the credentials its agents \
                   need and their size, and before each command that changes the cluster",
            by_hand: "set it up by hand with the steps in `dot-agent-deck docs remote-kubernetes`",
        },
        _ => Words {
            again: "dot-agent-deck remote setup",
            agent: "the agent that adds a deck",
            asks: "the machine's address, the user to log in as and a name for the deck",
            by_hand: "add the deck by hand with `dot-agent-deck remote add <name> <user@host>`",
        },
    }
}

/// Run `remote setup` against `client`, the local daemon, starting the agent of
/// `kind` ([`AuthoringKind::AddDeck`] or [`AuthoringKind::AddClusterDeck`]) in
/// `home`.
/// `socket` is the daemon's address, named when no daemon answers there.
pub async fn run(
    client: &DaemonClient,
    socket: &std::path::Path,
    explicit: Option<&str>,
    home: &str,
    kind: AuthoringKind,
) -> SetupOutput {
    let socket = socket.display();
    let Words {
        again,
        agent,
        asks,
        by_hand,
    } = words(kind);
    let options = match client.new_agent_options().await {
        Ok(GatedQuery::Answered(options)) => Some(options),
        Ok(GatedQuery::Unsupported) => None,
        Err(error) if nothing_listens(&error) => {
            return SetupOutput::failed(format!(
                "No daemon is running on this machine ({socket}: {error}), so no agent was \
                 started. Start one first: open the TUI (`dot-agent-deck`), or the desktop app \
                 and press Start daemon, or run `dot-agent-deck daemon serve`; then run \
                 `{again}` again."
            ));
        }
        Err(error) => {
            return SetupOutput::failed(format!(
                "The daemon on this machine ({socket}) could not answer which agents it can \
                 start ({error}), so no agent was started. Try `{again}` again in a moment."
            ));
        }
    };
    let advertised = options
        .as_ref()
        .is_some_and(|o| o.authoring_kinds.iter().any(|k| k == kind.as_str()));
    if !advertised {
        return SetupOutput::failed(format!(
            "The daemon running on this machine is too old to start {agent}, so nothing was \
             started. Upgrade it onto this build with `dot-agent-deck daemon restart`, then run \
             `{again}` again."
        ));
    }
    let command = match choose_agent(explicit, options.as_ref()) {
        AgentChoice::Start(command) => command,
        AgentChoice::Several(labels) => {
            return SetupOutput::failed(format!(
                "Several agents are installed here ({}), and no `default_command` is set, so \
                 nothing was started. Say which to use with `--command`, for example \
                 `{again} --command claude`.",
                labels.join(", ")
            ));
        }
        AgentChoice::None => {
            return SetupOutput::failed(format!(
                "No supported agent is installed on this machine, so nothing was started. Install \
                 one (see `dot-agent-deck docs installation`), or name the command that starts \
                 yours with `--command` (a launcher such as `devbox run claude` is not detected), \
                 or {by_hand}."
            ));
        }
    };
    let pane_id = mint_pane_id();
    let opts = StartAgentOptions {
        agent_type: crate::event::AgentType::from_command(Some(command.as_str())),
        command: Some(command.clone()),
        cwd: Some(home.to_string()),
        display_name: Some(DISPLAY_NAME.to_string()),
        rows: 24,
        cols: 80,
        env: vec![(
            crate::agent_pty::DOT_AGENT_DECK_PANE_ID.to_string(),
            pane_id.clone(),
        )],
        ..Default::default()
    };
    match client.start_form_authoring_agent(opts, kind).await {
        Ok(GatedQuery::Answered(start))
            if stopped_at_launch(client, &start.agent_id, &pane_id, LAUNCH_SETTLE).await =>
        {
            SetupOutput::failed(format!(
                "Started `{command}` in {home} to add a deck, but the agent stopped as soon as it \
                 started, so there is no \"{DISPLAY_NAME}\" agent to open on the dashboard. Run \
                 `{command}` in a terminal in {home} to see why, or name another agent with \
                 `--command`."
            ))
        }
        Ok(GatedQuery::Answered(_)) => SetupOutput {
            stdout: format!(
                "Started an agent (`{command}`) to add a deck, in a new pane on this machine's \
                 daemon, in {home}.\nOpen it on the dashboard: in the TUI (`dot-agent-deck`) it is \
                 the card named \"{DISPLAY_NAME}\", and in the desktop app it is on the \
                 Dashboard. Answer its questions there: it asks for {asks}.\n"
            ),
            stderr: String::new(),
            success: true,
        },
        Ok(GatedQuery::Unsupported) => SetupOutput::failed(
            "The daemon running on this machine cannot start a briefed agent, so nothing was \
             started. Upgrade it onto this build with `dot-agent-deck daemon restart`."
                .to_string(),
        ),
        Err(ClientError::Server(error)) => SetupOutput::failed(format!(
            "The daemon refused to start the agent ({error}); nothing was started."
        )),
        Err(error) if nothing_listens(&error) => SetupOutput::failed(format!(
            "The daemon on this machine stopped answering before the start was sent ({error}); \
             nothing was started. Start it again, then run `{again}` again."
        )),
        Err(error) => SetupOutput::failed(format!(
            "The start of {agent} could not be confirmed ({error}): the \
             daemon may have started it. Check the Dashboard, or run `dot-agent-deck list`, for \
             a card named \"{DISPLAY_NAME}\" before you retry, so you do not start a second one."
        )),
    }
}

/// How long `remote setup` watches the agent it started before it reports it
/// started (reported 2026-12-07). A command that fails as it launches (a
/// launcher that works only inside a project, such as `devbox run agent` in
/// HOME, or one the daemon's PATH lacks) can outlive the daemon's acceptance of
/// the start by a moment, longer behind a slow login shell; the daemon drops an
/// exited agent from its own listing at once, so a watch of a few seconds tells
/// it apart from an agent that is running.
const LAUNCH_SETTLE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the agent this start made (`agent_id`, launched with `pane_id`) is
/// seen gone from the daemon's listing within `settle`. Only a listing the
/// daemon answered can say so: a failed read is retried, and a read that does
/// not answer by the deadline ends the watch, which then reports nothing seen,
/// as the start itself was accepted. A record under the same id with another
/// pane id is another agent (a restarted daemon numbering from the start).
async fn stopped_at_launch(
    client: &DaemonClient,
    agent_id: &str,
    pane_id: &str,
    settle: std::time::Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + settle;
    let ours = |record: &crate::agent_pty::AgentRecord| {
        record.id == agent_id
            && record
                .pane_id_env
                .as_deref()
                .is_none_or(|listed| listed == pane_id)
    };
    loop {
        match tokio::time::timeout_at(deadline, client.list_agents()).await {
            Err(_) => return false,
            Ok(Ok(records)) if !records.iter().any(ours) => return true,
            Ok(_) => {}
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        tokio::time::sleep((deadline - now).min(std::time::Duration::from_millis(200))).await;
    }
}

/// Whether `error` means nothing answered at the attach socket, so no request
/// reached a daemon. A daemon that answered with an error, or a connection that
/// broke after a request was sent, is not this: the daemon is running, and for
/// a start it may have acted.
fn nothing_listens(error: &ClientError) -> bool {
    match error {
        ClientError::SocketMissing(_) => true,
        ClientError::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_agent_options::AgentOption;

    fn options(default_command: Option<&str>, installed: &[&str]) -> NewAgentOptions {
        NewAgentOptions {
            default_command: default_command.map(str::to_string),
            default_dir: None,
            agents: crate::new_agent_options::registry_agents(),
            authoring_kinds: vec!["add-deck".to_string()],
            last_command: None,
            installed_agents: installed.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    /// Issue #2663: `--command` wins, then `default_command`, then the one
    /// installed agent; several or none choose nothing.
    #[test]
    fn remote_setup_chooses_the_agent_the_way_the_desktop_button_does() {
        let several = options(None, &["claude", "codex"]);
        assert_eq!(
            choose_agent(Some(" devbox run claude "), Some(&several)),
            AgentChoice::Start("devbox run claude".to_string())
        );
        assert_eq!(
            choose_agent(None, Some(&options(Some("devbox run agent"), &["claude"]))),
            AgentChoice::Start("devbox run agent".to_string())
        );
        assert_eq!(
            choose_agent(None, Some(&options(None, &["codex"]))),
            AgentChoice::Start("codex".to_string())
        );
        let AgentChoice::Several(labels) = choose_agent(None, Some(&several)) else {
            panic!("several installed agents choose nothing");
        };
        assert_eq!(labels.len(), 2);
        assert_eq!(
            choose_agent(None, Some(&options(None, &[]))),
            AgentChoice::None
        );
        assert_eq!(choose_agent(None, None), AgentChoice::None);
        // An installed id the registry does not list is not offered.
        let unknown = NewAgentOptions {
            agents: vec![AgentOption {
                id: "claude".to_string(),
                display_name: "Claude Code".to_string(),
                default_command: Some("claude".to_string()),
            }],
            ..options(None, &["mystery"])
        };
        assert_eq!(choose_agent(None, Some(&unknown)), AgentChoice::None);
    }

    #[test]
    fn the_minted_pane_id_is_one_the_daemon_accepts() {
        assert!(crate::agent_pty::is_valid_pane_id_env(&mint_pane_id()));
    }
}

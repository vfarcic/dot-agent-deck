//! PRD #1790 (PR C): telling a person, while an agent runs, that it will not
//! come back after a restart because it was started outside the deck's
//! launcher.
//!
//! A restore resumes an agent through the deck's `PATH` launch shim
//! ([`crate::telemetry::shim`]). A launch that goes around the shim — the
//! agent started by its full path, a script that replaces `PATH`, or one that
//! puts a directory holding the real agent in front of the shim's — runs
//! fine, and fails only at the restart. This module is how the deck notices
//! such a launch while the agent runs, so it can say so on the agent's card.
//!
//! # The evidence, and why it is this launch's own
//!
//! 1. **The shim leaves a mark** ([`LAUNCH_MARK_ENV`]) in the environment of
//!    the program it runs, for a call that starts a conversation (a version
//!    or help query, or a managing subcommand such as Codex's `app-server`,
//!    is not a launch: [`crate::agent_registry::ResumeSpec::inspects`]). The
//!    mark names the programs the shim passed, tagged with a fingerprint of
//!    the pane's hook capability token
//!    ([`crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY`]). The token
//!    is minted for every spawn, so a mark inherited from another pane,
//!    another daemon or an earlier spawn names another tag and counts for
//!    nothing here — unlike the shim's own hop guard
//!    ([`crate::telemetry::shim::GUARD_ENV`]), which an outer process can
//!    hand down stale. The fingerprint, not the token, goes in the mark, so
//!    the mark is no second copy of the secret.
//! 2. **The agent's own hook reports it** ([`LAUNCH_LINE_KEY`]). A hook runs
//!    as the agent's child and inherits its environment, so the hook of an
//!    agent the shim started finds its own program in the mark under its own
//!    pane's tag; one started around the shim does not. The hook adds the
//!    key only in a deck pane (it holds a token) and only for an agent the
//!    deck can resume; an older hook binary adds none.
//! 3. **The daemon decides each agent launch in a spawn** ([`LaunchCheck`]),
//!    on the first report of the agent the spawn was started as, attested to
//!    that spawn's token — a report that arrives before the spawn's record is
//!    published included. It expects a mark only of an ordinary spawn whose
//!    `PATH` it put the installed shim first on ([`LaunchCheck::for_spawn`]);
//!    a restore or a Start over (whose own confirmation is the check), an
//!    agent that outlived the daemon that spawned it (the next daemon holds
//!    no record of it), Windows and a daemon whose shim install failed expect
//!    nothing, and so warn of nothing. A report with no key (an older hook binary) decides nothing
//!    either: no warning is preferred to a wrong one.
//!
//! # What it cannot see
//!
//! A wrapper that drops the arguments it is given still reaches the shim, so
//! its launch is marked, and only the restore finds out. Neither does a
//! wrapper that changes the agent's home or configuration folder raise a
//! warning (decision D7): a failed restore names it instead. An agent whose
//! hooks do not run, or whose hooks do not inherit its environment, reports
//! nothing to judge.

use std::path::Path;

use crate::event::AgentType;

/// The mark the shim leaves on the program it runs:
/// `<fingerprint>:<program>[:<program>…]`.
pub const LAUNCH_MARK_ENV: &str = "DOT_AGENT_DECK_LAUNCH_MARK";

/// Set (`1`) by the daemon on a spawn it prepared no telemetry run for: the
/// shim then adds nothing to the program it runs and only leaves its mark.
/// Set blank on a spawn with a run, so a value inherited from elsewhere does
/// not switch a run's additions off.
pub const SHIM_PASSTHROUGH_ENV: &str = "DOT_AGENT_DECK_SHIM_PASSTHROUGH";

/// The hook-line key a hook adds: `true` when its agent's launch carries this
/// pane's mark for its program, `false` when it does not. It describes the
/// sender's launch, not the event, so it is not a field of
/// [`crate::event::AgentEvent`]; an older daemon ignores it.
pub const LAUNCH_LINE_KEY: &str = "launch_shimmed";

/// The usual reason ([`crate::agent_pty::AgentRecord::restore_warning`]).
pub const OUTSIDE_LAUNCHER_REASON: &str = "it was started outside the deck's launcher.";

/// The reason when there is no launcher to start it through
/// ([`crate::telemetry::shim::is_missing`]).
pub const LAUNCHER_MISSING_REASON: &str = "the deck's launcher could not be set up or was removed; the deck's log says more. Restart the deck to set it up again.";

/// What both clients put in front of the reason.
pub const RESTORE_WARNING_LEAD: &str = "Won't come back after a restart:";

/// The sentence both clients show for `reason`.
pub fn restore_warning_text(reason: &str) -> String {
    format!("{RESTORE_WARNING_LEAD} {reason}")
}

/// What an agent's card shows of its launch's restore warning `stored` (the
/// daemon's decision, [`LaunchCheck::warning`]) while `reporting` is the agent
/// that last reported in its pane (`None`: not known). Nothing while that
/// agent is one the deck cannot resume: a warning is about a resumable
/// agent's launch, and a pane where such an agent reports now runs another
/// one, the next in a shell or a child of the warned agent, which the deck
/// cannot tell apart (journal/restore/138, 166). The decision itself stays,
/// so the warning is back as soon as the warned agent reports again.
pub fn card_warning<'a>(reporting: Option<&AgentType>, stored: Option<&'a str>) -> Option<&'a str> {
    match reporting {
        Some(agent) if *agent != AgentType::None && resume_program(agent).is_none() => None,
        _ => stored,
    }
}

/// The card-journal key a client holds an agent's restore warning under, on
/// an entry of its own that nobody sends ([`crate::state::SessionState::restore_warning`]):
/// state rather than history, like the inbox entry.
pub const RESTORE_WARNING_METADATA_KEY: &str = "restore_warning_card";

/// The most bytes of a reason a client shows: today's is under a hundred.
pub const MAX_RESTORE_WARNING_BYTES: usize = 256;

/// The display copy of a reason the daemon sent: one line, controls and bidi
/// marks stripped, clamped to [`MAX_RESTORE_WARNING_BYTES`]; `None` when
/// nothing is left.
pub fn display_reason(raw: &str) -> Option<String> {
    let line = crate::untrusted_text::display_line(raw, MAX_RESTORE_WARNING_BYTES);
    (!line.trim().is_empty()).then_some(line)
}

/// The most programs one mark names: far more than agents starting agents
/// need, and a bound on what the environment carries.
const MAX_MARK_PROGRAMS: usize = 16;

/// The fingerprint a mark is tagged with for the hook token `token`.
fn fingerprint(token: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(format!("dot-agent-deck launch mark\0{token}").as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// The program the deck resumes `agent` through, `None` for an agent it
/// cannot resume.
pub fn resume_program(agent: &AgentType) -> Option<&'static str> {
    crate::agent_registry::spec(agent)
        .resume
        .map(|resume| resume.program)
}

/// The programs `mark` names under `token`'s fingerprint, empty for a mark
/// of another tag or none.
fn marked_programs<'a>(mark: Option<&'a str>, token: &str) -> Vec<&'a str> {
    let Some((tag, programs)) = mark.and_then(|m| m.split_once(':')) else {
        return Vec::new();
    };
    if tag != fingerprint(token) {
        return Vec::new();
    }
    programs.split(':').filter(|p| !p.is_empty()).collect()
}

/// The shim's side: the mark to leave on the program `name`, called with
/// `args`, in a pane whose hook token is `token`, where the environment
/// already holds `existing`. `None` leaves the environment as it is: no
/// token (not a deck pane), a program the deck cannot resume, or a call that
/// starts no conversation.
pub fn shim_mark(
    name: &str,
    args: &[std::ffi::OsString],
    token: Option<&str>,
    existing: Option<&str>,
) -> Option<String> {
    let token = token.map(str::trim).filter(|t| !t.is_empty())?;
    let resume = crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.resume)
        .find(|resume| resume.program == name)?;
    if resume.inspects(args) {
        return None;
    }
    let mut programs = marked_programs(existing, token);
    if !programs.contains(&name) {
        if programs.len() >= MAX_MARK_PROGRAMS {
            programs.remove(0);
        }
        programs.push(name);
    }
    Some(format!("{}:{}", fingerprint(token), programs.join(":")))
}

/// The hook's side: whether the launch of `agent` carries the mark `mark`
/// for its program under `token`'s fingerprint. `None` — say nothing — with
/// no token, or for an agent the deck cannot resume.
pub fn launch_evidence(agent: &AgentType, token: Option<&str>, mark: Option<&str>) -> Option<bool> {
    let token = token.map(str::trim).filter(|t| !t.is_empty())?;
    let program = resume_program(agent)?;
    Some(marked_programs(mark, token).contains(&program))
}

/// Add [`LAUNCH_LINE_KEY`] to the hook line `map` of an event `agent`
/// reports, read from this process's environment ([`launch_evidence`]).
pub fn stamp_hook_line(map: &mut serde_json::Map<String, serde_json::Value>, agent: &AgentType) {
    let mark = std::env::var(LAUNCH_MARK_ENV).ok();
    if let Some(shimmed) = launch_evidence(
        agent,
        crate::hook_provenance::token_from_env().as_deref(),
        mark.as_deref(),
    ) {
        map.insert(
            LAUNCH_LINE_KEY.to_string(),
            serde_json::Value::Bool(shimmed),
        );
    }
}

/// The daemon's side: what a raw hook line says of its sender's launch.
/// `None` for a line without the key (an older hook binary), or with a value
/// that is not a boolean.
pub fn launch_from_line(line: &str) -> Option<bool> {
    let serde_json::Value::Object(map) = serde_json::from_str::<serde_json::Value>(line).ok()?
    else {
        return None;
    };
    map.get(LAUNCH_LINE_KEY)?.as_bool()
}

/// Where a report stands in the life of the agent process that sent it, as
/// far as its event says ([`LaunchBoundary::of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchBoundary {
    /// The agent process started: a `SessionStart` that is not the same
    /// process's `/clear`, nor a start the deck's wrapper sent for the card.
    /// Its report decides the launch afresh.
    Started,
    /// The agent process ended: a `SessionEnd` that is not the same process's
    /// `/clear`. The launch's decision goes with it.
    Ended,
    /// A report naming the conversation it belongs to
    /// ([`crate::event::agent_session`]), as Pi's and OpenCode's do, standing
    /// for that id's digest. These agents report no start or end of their
    /// own process — Pi reports its start and its shutdown as `finished`,
    /// like a turn end — so a conversation other than the one the launch was
    /// decided under is the next launch. Within one process the evidence is
    /// that process's own, so a new conversation there decides the same.
    Conversation(u64),
    /// Any other report, a conversation reset by `/clear` among them: within
    /// the launch.
    Within,
}

impl LaunchBoundary {
    /// The boundary `event` marks. A subagent's report never marks one, nor
    /// does Claude Code's `/clear`, which ends a conversation and starts the
    /// next in the same process ([`crate::event::CLEAR_SESSION_START_METADATA_KEY`],
    /// [`crate::event::CLEAR_SESSION_END_METADATA_KEY`]), nor the start the
    /// deck's wrapper sends to surface the card
    /// ([`crate::event::AgentEvent::is_wrapper_session_start`]), which can
    /// arrive after the agent's own first report.
    pub fn of(event: &crate::event::AgentEvent) -> Self {
        use crate::event::{
            CLEAR_SESSION_END_METADATA_KEY, CLEAR_SESSION_START_METADATA_KEY,
            CLEAR_SESSION_START_METADATA_VALUE, EventType,
        };
        if event.is_from_subagent() {
            return Self::Within;
        }
        let cleared = |key: &str| {
            event.metadata.get(key).map(String::as_str) == Some(CLEAR_SESSION_START_METADATA_VALUE)
        };
        match event.event_type {
            EventType::SessionStart
                if !cleared(CLEAR_SESSION_START_METADATA_KEY)
                    && !event.is_wrapper_session_start() =>
            {
                Self::Started
            }
            EventType::SessionEnd if !cleared(CLEAR_SESSION_END_METADATA_KEY) => Self::Ended,
            EventType::SessionStart | EventType::SessionEnd => Self::Within,
            _ => crate::event::agent_session(event)
                .map(|id| Self::Conversation(conversation_digest(id)))
                .unwrap_or(Self::Within),
        }
    }
}

/// The digest [`LaunchBoundary::Conversation`] carries for conversation `id`:
/// held in the daemon's memory only, so any stable hash does.
fn conversation_digest(id: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// What the daemon expects of the agent launches in one spawn, and what it
/// decided of the current one. A spawn is a pane's PTY: a shell in it can run
/// one agent after another, and each launch is decided on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LaunchCheck {
    /// Nothing is expected: no warning, whatever the agent reports.
    #[default]
    Unchecked,
    /// An ordinary spawn with the shim first on its `PATH`, with no agent
    /// launch decided: the next report that carries evidence decides.
    Awaiting,
    /// The current launch, decided.
    Decided {
        /// The reason the agent will not come back; `None` for a launch the
        /// shim saw.
        warning: Option<String>,
        /// The digest of the conversation the launch was decided under, once
        /// a report named one ([`LaunchBoundary::Conversation`]).
        conversation: Option<u64>,
    },
}

impl LaunchCheck {
    /// The check for a spawn whose environment overlay is `env`, started by
    /// a daemon whose own `PATH` is `daemon_path` and whose installed shim
    /// directory is `shim_dir`. [`Self::Awaiting`] only for an ordinary
    /// spawn — no restore's resume or Start over's fresh-start request —
    /// whose `PATH` begins with the shim directory; [`Self::Unchecked`]
    /// without an installed shim.
    pub fn for_spawn(
        env: &[(String, String)],
        daemon_path: Option<&str>,
        shim_dir: Option<&Path>,
    ) -> Self {
        let Some(shim) = shim_dir.and_then(Path::to_str) else {
            // A deck that could not install its shim says so on the card; one
            // that never tries has nothing to say.
            return if crate::telemetry::shim::could_not_install() {
                Self::Awaiting
            } else {
                Self::Unchecked
            };
        };
        let value = |key: &str| {
            env.iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        let requested = [
            crate::telemetry::shim::RESUME_TOKEN_ENV,
            crate::telemetry::shim::FRESH_TOKEN_ENV,
        ]
        .iter()
        .any(|key| value(key).is_some_and(|v| !v.is_empty()));
        let path = value("PATH").or(daemon_path);
        let shim_first = path.is_some_and(|p| crate::telemetry::shim::leads(shim, p));
        if requested || !shim_first {
            Self::Unchecked
        } else {
            Self::Awaiting
        }
    }

    /// [`Self::for_spawn`] for a pane started as `agent_type` with
    /// `command`: [`Self::Unchecked`] for a plain shell started without an
    /// agent ([`crate::auto_restore::plain_shell`]), as the deck restores such
    /// a pane as a shell and the docs say it is not warned, whatever is then
    /// run in it.
    pub fn for_pane(
        agent_type: Option<&AgentType>,
        command: Option<&str>,
        env: &[(String, String)],
        daemon_path: Option<&str>,
        shim_dir: Option<&Path>,
    ) -> Self {
        if agent_type.is_none_or(|agent| *agent == AgentType::None)
            && crate::auto_restore::plain_shell(command)
        {
            return Self::Unchecked;
        }
        Self::for_spawn(env, daemon_path, shim_dir)
    }

    /// Take a report of the agent `reported`, from the spawn started as
    /// `spawned_as` (`None`: not said), carrying `shimmed` ([`launch_from_line`])
    /// and standing at `boundary` of its launch. Answers whether clients must
    /// hear of it: a launch was decided, or its warning changed or ended.
    ///
    /// Only an agent the deck can resume moves the check, and only the one the
    /// spawn was started as when it said: another agent it starts reports
    /// under the same pane. A report of an agent the deck cannot resume leaves
    /// the decision as it is, since nothing in it tells the next agent in the
    /// pane from a child of the decided one ([`card_warning`] is what its card
    /// shows). A launch is
    /// decided by its first report carrying evidence, again by its [`LaunchBoundary::Started`] report — a new
    /// process in the same pane — or by a report of another conversation than
    /// the one it was decided under ([`LaunchBoundary::Conversation`]), and
    /// forgotten at its [`LaunchBoundary::Ended`] one; a conversation reset in
    /// the same process changes nothing.
    pub fn observe(
        &mut self,
        spawned_as: Option<&AgentType>,
        reported: &AgentType,
        shimmed: Option<bool>,
        boundary: LaunchBoundary,
    ) -> bool {
        // A report of an agent the deck cannot resume decides nothing and
        // ends nothing (journal/restore/166): it reaches this as `Within`
        // whether it is the next agent in the pane or a child of the agent
        // the launch was decided for, which still runs. Its card hides the
        // warning while it is the one reporting instead ([`card_warning`]).
        if *self == Self::Unchecked
            || resume_program(reported).is_none()
            || spawned_as.is_some_and(|s| s != reported)
        {
            return false;
        }
        let before = std::mem::replace(self, Self::Awaiting);
        let (decided, conversation) = match &before {
            Self::Decided {
                warning,
                conversation,
            } => (Some(warning.clone()), *conversation),
            _ => (None, None),
        };
        let reported_conversation = match boundary {
            LaunchBoundary::Conversation(id) => Some(id),
            _ => None,
        };
        // A report of another conversation than the decided one is the next
        // launch; the first conversation named is adopted by the launch.
        let next_launch = match boundary {
            LaunchBoundary::Started => true,
            LaunchBoundary::Conversation(id) => conversation.is_some_and(|c| c != id),
            LaunchBoundary::Ended | LaunchBoundary::Within => false,
        };
        *self = match (boundary, decided, shimmed) {
            (LaunchBoundary::Ended, _, _) => Self::Awaiting,
            (_, Some(warning), _) if !next_launch => Self::Decided {
                warning,
                conversation: conversation.or(reported_conversation),
            },
            (_, _, None) => Self::Awaiting,
            (_, _, Some(shimmed)) => Self::Decided {
                warning: (!shimmed).then(|| {
                    let missing =
                        resume_program(reported).is_some_and(crate::telemetry::shim::is_missing);
                    if missing {
                        LAUNCHER_MISSING_REASON
                    } else {
                        OUTSIDE_LAUNCHER_REASON
                    }
                    .to_string()
                }),
                conversation: reported_conversation,
            },
        };
        match (before.shown(), self.shown()) {
            (before, after) if before == after => false,
            (_, Some(_)) => true,
            (before, None) => before.flatten().is_some(),
        }
    }

    /// What clients are told of the current launch: `None` while undecided,
    /// else its warning.
    fn shown(&self) -> Option<Option<&str>> {
        match self {
            Self::Decided { warning, .. } => Some(warning.as_deref()),
            _ => None,
        }
    }

    /// Whether the current launch is decided.
    pub fn is_decided(&self) -> bool {
        self.shown().is_some()
    }

    /// The reason the agent will not come back after a restart, if decided so.
    pub fn warning(&self) -> Option<&str> {
        self.shown().flatten()
    }
}

/// A decided [`LaunchCheck`], as the daemon broadcasts it
/// ([`crate::event::BroadcastMsg::RestoreWarning`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RestoreWarningNotice {
    /// The pane the agent runs in (its `DOT_AGENT_DECK_PANE_ID`).
    pub pane_id: String,
    /// The agent's registry id.
    pub agent_id: String,
    /// The reason it will not come back after a restart; `None` for an agent
    /// whose launch the shim saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_warning: Option<String>,
    /// The daemon's order of this decision among its registry's launch
    /// decisions, so persisting them out of order cannot let an older one
    /// overwrite a newer one ([`crate::work_tracking::WorkTracker::launch_decided`]).
    /// Daemon-local: never on the wire, so a client reads `0`.
    #[serde(skip)]
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// Scenario: the shim marks a conversation launch of Claude Code under the pane's token, and the hook of that launch reads it back as shimmed; a hook in another pane, or with no mark, reads not shimmed.
    #[test]
    fn a_mark_is_read_back_only_under_its_own_token() {
        let mark = shim_mark("claude", &os(&["--model", "x"]), Some("tok-a"), None).unwrap();
        assert!(
            !mark.contains("tok-a"),
            "the mark carries no copy of the token"
        );
        assert_eq!(
            launch_evidence(&AgentType::ClaudeCode, Some("tok-a"), Some(&mark)),
            Some(true)
        );
        assert_eq!(
            launch_evidence(&AgentType::ClaudeCode, Some("tok-b"), Some(&mark)),
            Some(false),
            "a mark inherited from another pane is not this launch's"
        );
        assert_eq!(
            launch_evidence(&AgentType::ClaudeCode, Some("tok-a"), None),
            Some(false)
        );
        assert_eq!(
            launch_evidence(&AgentType::Codex, Some("tok-a"), Some(&mark)),
            Some(false),
            "a mark names the program it was left for"
        );
    }

    /// Scenario: a version query, a help query and Codex's app-server probe pass through the shim without leaving a mark, and a pane without a token or a program the deck cannot resume gets none either.
    #[test]
    fn a_probe_or_an_unresumable_program_leaves_no_mark() {
        for (program, args) in [
            ("claude", vec!["--version"]),
            ("claude", vec!["--help"]),
            ("codex", vec!["app-server"]),
        ] {
            assert_eq!(
                shim_mark(program, &os(&args), Some("tok"), None),
                None,
                "{program} {args:?}"
            );
        }
        assert_eq!(shim_mark("claude", &[], None, None), None);
        assert_eq!(shim_mark("claude", &[], Some("  "), None), None);
        assert_eq!(shim_mark("some-agent", &[], Some("tok"), None), None);
        assert_eq!(launch_evidence(&AgentType::None, Some("tok"), None), None);
        assert_eq!(launch_evidence(&AgentType::ClaudeCode, None, None), None);
    }

    /// Scenario: a second program shimmed in the same pane is added to the mark, and a stale mark of another tag is replaced rather than extended.
    #[test]
    fn marks_accumulate_under_one_tag_and_replace_another() {
        let first = shim_mark("claude", &[], Some("tok"), None).unwrap();
        let both = shim_mark("codex", &[], Some("tok"), Some(&first)).unwrap();
        assert_eq!(
            launch_evidence(&AgentType::ClaudeCode, Some("tok"), Some(&both)),
            Some(true)
        );
        assert_eq!(
            launch_evidence(&AgentType::Codex, Some("tok"), Some(&both)),
            Some(true)
        );
        let stale = shim_mark("codex", &[], Some("old"), None).unwrap();
        let fresh = shim_mark("claude", &[], Some("tok"), Some(&stale)).unwrap();
        assert_eq!(
            launch_evidence(&AgentType::Codex, Some("tok"), Some(&fresh)),
            Some(false)
        );
    }

    /// Scenario: the daemon reads the launch key off a raw hook line; a line from an older hook binary, or with a non-boolean value, says nothing.
    #[test]
    fn the_line_key_round_trips() {
        assert_eq!(launch_from_line(r#"{"launch_shimmed":true}"#), Some(true));
        assert_eq!(launch_from_line(r#"{"launch_shimmed":false}"#), Some(false));
        assert_eq!(launch_from_line(r#"{"session_id":"s"}"#), None);
        assert_eq!(launch_from_line(r#"{"launch_shimmed":"no"}"#), None);
        assert_eq!(launch_from_line("not json"), None);
    }

    #[cfg(unix)]
    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Scenario: only an ordinary spawn with the installed shim first on its PATH awaits a mark; a restore or a Start over, a PATH without the shim, and a daemon with no shim installed expect nothing.
    #[cfg(unix)]
    #[test]
    fn only_an_ordinary_shimmed_spawn_awaits_a_mark() {
        let shim = Path::new("/state/telemetry/bin");
        let first = env(&[("PATH", "/state/telemetry/bin:/usr/bin")]);
        assert_eq!(
            LaunchCheck::for_spawn(&first, None, Some(shim)),
            LaunchCheck::Awaiting
        );
        assert_eq!(
            LaunchCheck::for_spawn(&[], Some("/state/telemetry/bin:/bin"), Some(shim)),
            LaunchCheck::Awaiting,
            "the daemon's own PATH when the spawn sets none"
        );
        assert_eq!(
            LaunchCheck::for_spawn(&env(&[("PATH", "/usr/bin")]), None, Some(shim)),
            LaunchCheck::Unchecked
        );
        assert_eq!(
            LaunchCheck::for_spawn(&first, None, None),
            LaunchCheck::Unchecked,
            "a failed shim install"
        );
        for key in [
            crate::telemetry::shim::RESUME_TOKEN_ENV,
            crate::telemetry::shim::FRESH_TOKEN_ENV,
        ] {
            let mut requested = first.clone();
            requested.push((key.to_string(), "tok".to_string()));
            assert_eq!(
                LaunchCheck::for_spawn(&requested, None, Some(shim)),
                LaunchCheck::Unchecked,
                "{key}"
            );
        }
    }

    /// Scenario: a pane started as a plain shell without an agent (no command, or only a shell's name) is not checked, so an agent later run in it by full path is never warned; a shell running a script, and a pane started as an agent, are checked as an ordinary spawn.
    #[cfg(unix)]
    #[test]
    fn a_plain_shell_pane_is_not_checked() {
        let shim = Path::new("/state/telemetry/bin");
        let first = env(&[("PATH", "/state/telemetry/bin:/usr/bin")]);
        let claude = AgentType::ClaudeCode;
        let check = |agent: Option<&AgentType>, command: Option<&str>| {
            LaunchCheck::for_pane(agent, command, &first, None, Some(shim))
        };
        for command in [None, Some(""), Some("bash"), Some("/bin/sh")] {
            for agent in [None, Some(&AgentType::None)] {
                let mut plain = check(agent, command);
                assert_eq!(plain, LaunchCheck::Unchecked, "{agent:?} {command:?}");
                assert!(
                    !plain.observe(agent, &claude, Some(false), LaunchBoundary::Started),
                    "an agent run in a plain shell decides nothing"
                );
                assert_eq!(plain.warning(), None);
            }
        }
        assert_eq!(
            check(None, Some("exec /bin/sh ./launch.sh")),
            LaunchCheck::Awaiting,
            "a shell running a script is an agent pane"
        );
        assert_eq!(check(Some(&claude), Some("claude")), LaunchCheck::Awaiting);
        assert_eq!(
            check(Some(&claude), None),
            LaunchCheck::Awaiting,
            "a pane started as an agent is checked whatever its command"
        );
    }

    /// Scenario: the deck could not install its launcher. An agent starts all the same, and its first report without a mark gives the warning that names the launcher rather than the way the agent was started.
    #[test]
    fn a_launcher_that_could_not_be_installed_is_what_the_warning_names() {
        crate::telemetry::shim::record_missing();
        let claude = AgentType::ClaudeCode;
        let mut check = LaunchCheck::for_spawn(&[], Some("/usr/bin"), None);
        assert_eq!(check, LaunchCheck::Awaiting);
        assert!(check.observe(Some(&claude), &claude, Some(false), LaunchBoundary::Started));
        assert_eq!(check.warning(), Some(LAUNCHER_MISSING_REASON));
    }

    /// Scenario: an awaiting check is decided by the first report of the spawned agent that carries evidence: unshimmed warns, shimmed does not, and later reports of the same launch change neither. A report without the key, of another agent type, or of an agent the deck cannot resume decides nothing.
    #[test]
    fn the_first_evidence_of_the_spawned_agent_decides() {
        let within = LaunchBoundary::Within;
        let claude = AgentType::ClaudeCode;
        let mut check = LaunchCheck::Awaiting;
        assert!(!check.observe(Some(&claude), &claude, None, within));
        assert!(!check.observe(Some(&claude), &AgentType::Codex, Some(false), within));
        {
            use crate::agent_registry::without_resume_for_test::stand_in;
            let _cannot_resume = stand_in(AgentType::OpenCode);
            assert!(!check.observe(None, &AgentType::OpenCode, Some(false), within));
        }
        assert_eq!(check, LaunchCheck::Awaiting);
        assert!(check.observe(Some(&claude), &claude, Some(false), within));
        assert_eq!(check.warning(), Some(OUTSIDE_LAUNCHER_REASON));
        assert!(!check.observe(Some(&claude), &claude, Some(true), within));
        assert_eq!(check.warning(), Some(OUTSIDE_LAUNCHER_REASON));

        let mut shimmed = LaunchCheck::Awaiting;
        assert!(shimmed.observe(None, &claude, Some(true), within));
        assert_eq!(shimmed.warning(), None);
        assert!(!shimmed.observe(None, &claude, Some(false), within));
        assert_eq!(shimmed.warning(), None);

        let mut unchecked = LaunchCheck::Unchecked;
        for boundary in [within, LaunchBoundary::Started, LaunchBoundary::Ended] {
            assert!(!unchecked.observe(None, &claude, Some(false), boundary));
        }
        assert_eq!(unchecked.warning(), None);
    }

    /// Scenario: in one shell pane, an agent started by its full path is warned, its exit clears the warning, and the next one started by name is not warned; the reverse order warns the second launch. Another launch's evidence through the same process's reports changes nothing until a new start.
    #[test]
    fn each_agent_launch_in_a_pane_is_decided_on_its_own() {
        use LaunchBoundary::{Ended, Started, Within};
        let claude = AgentType::ClaudeCode;
        let mut check = LaunchCheck::Awaiting;
        assert!(check.observe(None, &claude, Some(false), Started));
        assert_eq!(check.warning(), Some(OUTSIDE_LAUNCHER_REASON));
        assert!(
            !check.observe(None, &claude, Some(false), Started),
            "the same evidence again changes nothing"
        );
        assert!(
            check.observe(None, &claude, Some(false), Ended),
            "the exit clears"
        );
        assert_eq!(check, LaunchCheck::Awaiting);
        assert!(check.observe(None, &claude, Some(true), Started));
        assert!(check.is_decided() && check.warning().is_none());
        assert!(
            !check.observe(None, &claude, Some(true), Ended),
            "an unwarned exit has nothing to clear"
        );
        assert!(check.observe(None, &claude, Some(false), Started));
        assert_eq!(check.warning(), Some(OUTSIDE_LAUNCHER_REASON));
        assert!(
            check.observe(None, &claude, Some(true), Started),
            "a new launch without an exit report is decided afresh"
        );
        assert_eq!(check.warning(), None);
        assert!(!check.observe(None, &claude, Some(false), Within));
        assert_eq!(check.warning(), None);
        assert!(
            !check.observe(Some(&AgentType::Codex), &claude, Some(false), Ended),
            "another agent's end is not this launch's"
        );
        assert!(check.is_decided() && check.warning().is_none());
    }

    /// Scenario: Claude Code's `/clear` sends an end and a start for a new conversation from the same process; neither is a launch boundary, so a warning survives it, while a plain end or start is one, and a subagent's report never is.
    #[test]
    fn a_conversation_reset_is_not_a_launch_boundary() {
        use crate::event::{
            AgentEvent, CLEAR_SESSION_END_METADATA_KEY, CLEAR_SESSION_START_METADATA_KEY,
            EventType, SUBAGENT_ID_METADATA_KEY,
        };
        let event = |event_type: EventType, meta: &[(&str, &str)]| {
            let mut event: AgentEvent = serde_json::from_value(serde_json::json!({
                "session_id": "s",
                "agent_type": "claude_code",
                "event_type": "unknown",
                "timestamp": chrono::Utc::now(),
            }))
            .unwrap();
            event.event_type = event_type;
            for (k, v) in meta {
                event.metadata.insert(k.to_string(), v.to_string());
            }
            event
        };
        let of = |e: EventType, meta: &[(&str, &str)]| LaunchBoundary::of(&event(e, meta));
        assert_eq!(of(EventType::SessionStart, &[]), LaunchBoundary::Started);
        assert_eq!(of(EventType::SessionEnd, &[]), LaunchBoundary::Ended);
        assert_eq!(
            of(
                EventType::SessionStart,
                &[(CLEAR_SESSION_START_METADATA_KEY, "clear")]
            ),
            LaunchBoundary::Within
        );
        assert_eq!(
            of(
                EventType::SessionEnd,
                &[(CLEAR_SESSION_END_METADATA_KEY, "clear")]
            ),
            LaunchBoundary::Within
        );
        assert_eq!(
            of(
                EventType::SessionEnd,
                &[(CLEAR_SESSION_END_METADATA_KEY, "other")]
            ),
            LaunchBoundary::Ended
        );
        assert_eq!(of(EventType::Idle, &[]), LaunchBoundary::Within);
        assert_eq!(
            of(
                EventType::SessionStart,
                &[(SUBAGENT_ID_METADATA_KEY, "sub")]
            ),
            LaunchBoundary::Within
        );

        let claude = AgentType::ClaudeCode;
        let mut check = LaunchCheck::Decided {
            warning: Some(OUTSIDE_LAUNCHER_REASON.to_string()),
            conversation: None,
        };
        let end = of(
            EventType::SessionEnd,
            &[(CLEAR_SESSION_END_METADATA_KEY, "clear")],
        );
        let start = of(
            EventType::SessionStart,
            &[(CLEAR_SESSION_START_METADATA_KEY, "clear")],
        );
        assert!(!check.observe(None, &claude, Some(false), end));
        assert!(!check.observe(None, &claude, Some(false), start));
        assert_eq!(check.warning(), Some(OUTSIDE_LAUNCHER_REASON));
    }

    /// Scenario: the sentence both clients show is the lead followed by the reason.
    #[test]
    fn the_sentence_both_clients_show() {
        assert_eq!(
            restore_warning_text(OUTSIDE_LAUNCHER_REASON),
            "Won't come back after a restart: it was started outside the deck's launcher."
        );
    }

    /// Scenario: read the desktop's copy of the lead out of its source and find it equal to the TUI's, so the two clients cannot drift apart (CLAUDE.md rule 22).
    #[test]
    fn the_desktop_tile_uses_the_same_lead() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/desktop/src/lib/restoreWarning.ts"
        );
        let source = std::fs::read_to_string(path).expect("the desktop's restore warning words");
        let declared = format!("export const RESTORE_WARNING_LEAD = {RESTORE_WARNING_LEAD:?};");
        assert!(
            source.contains(&declared),
            "{path} must declare `{declared}`"
        );
    }

    /// Scenario: a reason the daemon sent is shown as one clean line, and a blank one is no warning.
    #[test]
    fn a_reason_is_shown_as_one_clean_line() {
        assert_eq!(
            display_reason(OUTSIDE_LAUNCHER_REASON).as_deref(),
            Some(OUTSIDE_LAUNCHER_REASON)
        );
        assert_eq!(display_reason("   "), None);
        let shown = display_reason("one\nline\u{202e}").unwrap();
        assert!(
            !shown.contains('\n') && !shown.contains('\u{202e}'),
            "{shown:?}"
        );
    }
}

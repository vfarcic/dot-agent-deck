//! PRD #2662 M9f: what a person is shown before anything starts from a
//! repository, as both clients draw it (CLAUDE.md rule 22): the TUI's New
//! agent form (`src/ui_repository_form.rs`) and the desktop app's.
//!
//! Every text of the repository's arrives cleaned by the deck, and is escaped
//! once more here, since the deck may be on another machine.

use serde::Serialize;

use super::repository::{RepositoryRole, RepositoryStart, RepositoryTrust, ResolvedRepository};
use crate::untrusted_text::visible as escaped;

/// While the deck reads the repository.
pub const READING_NOTE: &str = "The deck reads it in a sandbox of its own, which can take a few \
     minutes the first time.";

/// While a start that waits is opened.
pub const OPENING: &str = "Asking the deck what would start…";

/// The titles of the review, and of the wait for it.
pub const REVIEW_TITLE: &str = "Review what starts";
pub const WAITING_TITLE: &str = "Approval waiting";

/// Why a review is shown again when it was answered.
pub const LOOK_AGAIN: &str = "It is not what was approved any more: look at it again. Nothing was \
     started.";

/// What pressing **Start** approves.
pub const APPROVES: &str = "Start approves this on this deck, for later starts too. The deck asks \
     again when something that decides what its agents may do changes.";

/// What it does for a start that is trusted already.
pub const APPROVED: &str = "Already approved on this deck: Start starts it.";

/// What **Approve** does for a start an agent asked for.
pub const APPROVE_ONLY: &str = "An agent asked to start this. Approve approves it on this deck, \
     for later starts too, and tells the agent, which starts it when it tries again.";

/// What **Revoke trust** does.
pub const REVOKE: &str = "Revoke trust: agents that run now carry on, and nothing new starts from \
     this repository until a person starts it again.";

/// Above what changed without asking.
pub const NEWS_LEAD: &str = "Changed since the last start, without asking:";

/// What a deck too old to review a repository says.
pub const TOO_OLD: &str = "this deck is too old to show what a repository would start: upgrade \
     the deck. Nothing was started.";

/// The sentence after trust in `url` was taken back.
pub fn revoked(url: &str) -> String {
    format!(
        "Trust in {} was revoked. Agents that run now carry on. Nothing new starts from it until \
         a person starts it again.",
        escaped(url)
    )
}

/// The sentence after what an agent asked for was approved.
pub fn approved(name: &str) -> String {
    format!(
        "Approved {}. The agent that asked was told, and starts it when it tries again.",
        escaped(name)
    )
}

/// The sentence after it was denied.
pub fn denied(name: &str) -> String {
    format!(
        "Denied {}. The agent that asked was told, and the deck will not ask about it again \
         until the repository changes or the deck restarts.",
        escaped(name)
    )
}

/// The sentence when it was answered, or replaced, while its review was open.
pub fn settled(name: &str) -> String {
    format!(
        "{} no longer waits: it was answered in another client, or another request took its \
         place.",
        escaped(name)
    )
}

/// Whether a start asks, as its review marks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    New,
    Trusted,
    Changed,
}

/// A line with a label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
}

/// One role, or the one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Role {
    pub title: String,
    pub facts: Vec<Fact>,
}

/// One start as a person is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Review {
    /// The team's name; absent for a single agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    pub facts: Vec<Fact>,
    pub mark: Mark,
    /// What the mark means, in a sentence.
    pub state: &'static str,
    /// What changed, each a line, under `state`.
    pub changes: Vec<String>,
    pub roles: Vec<Role>,
    /// Whether there is trust to take back.
    pub can_revoke: bool,
}

/// What is shown of `start`, one of those `of` found.
pub fn review(of: &ResolvedRepository, start: &RepositoryStart) -> Review {
    let mut facts = vec![fact("Repository", &of.url)];
    if let Some(branch) = &of.branch {
        facts.push(fact("Branch", branch));
    }
    facts.push(fact("Commit", &of.commit));
    facts.push(fact(
        "Folder",
        start.folder.as_deref().unwrap_or("the repository's top"),
    ));
    if start.on_demand {
        facts.push(fact(
            "Workers",
            "start when the orchestrator gives them a task",
        ));
    }
    let (mark, state, changes) = match &start.trust {
        RepositoryTrust::Trusted { news } if news.is_empty() => (
            Mark::Trusted,
            "Trusted: a person approved it, and nothing it was approved for changed.",
            Vec::new(),
        ),
        RepositoryTrust::Trusted { news } => (Mark::Trusted, NEWS_LEAD, news.clone()),
        RepositoryTrust::New => (
            Mark::New,
            "New: no person has approved it on this deck.",
            Vec::new(),
        ),
        RepositoryTrust::Changed { changes } => (
            Mark::Changed,
            "Changed since a person approved it:",
            changes.clone(),
        ),
        RepositoryTrust::Unknown => (
            Mark::Changed,
            "This deck asks a person to approve it.",
            Vec::new(),
        ),
    };
    Review {
        team: start.orchestration.as_deref().map(escaped),
        facts,
        mark,
        state,
        changes: changes.iter().map(|line| escaped(line)).collect(),
        roles: start.roles.iter().map(role).collect(),
        can_revoke: mark != Mark::New,
    }
}

fn fact(label: &'static str, value: &str) -> Fact {
    Fact {
        label,
        value: escaped(value),
    }
}

fn role(role: &RepositoryRole) -> Role {
    let title = match (role.name.is_empty(), role.start) {
        (true, _) => "The agent".to_string(),
        (_, true) => format!("Role {}, the orchestrator", escaped(&role.name)),
        (_, false) => format!("Role {}", escaped(&role.name)),
    };
    let agent = if role.agent.is_empty() {
        "not one DOT Deck knows"
    } else {
        crate::agent_registry::display_name_of(&role.agent)
    };
    let mut facts = vec![fact("Agent", agent), fact("Command", &role.command)];
    if let Some(description) = &role.description {
        facts.push(fact("Description", description));
    }
    if role.credentials.is_empty() {
        facts.push(fact("Credentials", "none"));
    }
    facts.extend(role.credentials.iter().map(|c| fact("Credential", c)));
    if !role.files.is_empty() {
        facts.push(fact("Permissions from", &role.files.join(", ")));
    }
    if let Some(why) = &role.any_change {
        facts.push(fact("Asks again", why));
    }
    Role { title, facts }
}

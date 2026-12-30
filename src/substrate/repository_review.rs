//! PRD #2662 M9f: what a person is shown before anything starts from a
//! repository, as both clients draw it (CLAUDE.md rule 22): the TUI's New
//! agent form (`src/ui_repository_form.rs`) and the desktop app's.
//!
//! The names in it arrive as they are, since a client names them back to the
//! deck, so every text goes through the deck's guard here ([`escaped`]).

use serde::Serialize;

use super::repository::{
    RepositoryRole, RepositoryStart, RepositoryTrust, ResolvedRepository, guarded,
};
use super::settings::SizeSettings;
use super::sizes::{self, Given, GivenBy};
use super::team_branches;
use crate::project_config::BranchPatterns;
use crate::untrusted_text::visible;

/// `text` as it is drawn: what looks like a credential hidden, and what would
/// not be seen written out.
fn escaped(text: &str) -> String {
    visible(&guarded(text))
}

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

/// Above the form that starts an agent again that was stopped at its memory
/// limit: what it `{had}`, and the `{memory}` the form is filled in with.
pub const STOPPED_NOTE: &str = "It was stopped at {had}. Suggested: {memory}.";

/// What **Start** also does when it starts again what did not start, a team or
/// one agent, or (`stopped`) an agent that was stopped at its memory limit.
pub fn replaces(team: bool, stopped: bool) -> &'static str {
    match (team, stopped) {
        (true, _) => "The team that did not start is closed, with its sandboxes.",
        (false, false) => "The agent that did not start is closed.",
        (false, true) => {
            "The agent that was stopped is closed. Its sandbox holds nothing you can still get at."
        }
    }
}

/// What **Revoke trust** does.
pub const REVOKE: &str = "Revoke trust: agents that run now carry on, and nothing new starts from \
     this repository until a person starts it again.";

/// What `{run}` in a branch's name is.
const RUN_NOTE: &str = ", where {run} is new for every start";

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

/// The sentence after what an agent asked for was denied. An approval says
/// nothing.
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

/// What opens the names of the team's branches, for this start alone.
pub const ADVANCED: &str = "Advanced";

/// The labels of the two patterns there.
pub const BASE_BRANCH: &str = "Base branch";
pub const WORKER_BRANCHES: &str = "Worker branches";

/// What they take, above them.
pub const BRANCHES_NOTE: &str = "How this start names the team's branches in the repository. \
     {run} is new for every start and must be in both; {role} is the worker's name and must be in \
     the second; {orchestration} is the team's name. The project file sets them for every start, \
     under [orchestrations.branches].";

/// `start` with its team's branches named by these patterns, or why they
/// cannot be.
pub fn with_branches(
    start: &RepositoryStart,
    base: &str,
    role: &str,
) -> Result<RepositoryStart, String> {
    let team = start.team().ok_or("only a team has branches")?;
    let patterns = BranchPatterns {
        base: base.trim().to_string(),
        role: role.trim().to_string(),
    };
    team_branches::preview(&team, &patterns)?;
    Ok(RepositoryStart {
        branches: Some(patterns),
        ..start.clone()
    })
}

/// `found` with a sandbox of the size a person typed for each agent of its
/// starts, or why the deck does not take it.
pub fn all_with_size(
    mut found: ResolvedRepository,
    size: &SizeSettings,
) -> Result<ResolvedRepository, String> {
    let size = sizes::checked(size)?;
    let by = GivenBy::Person;
    let given = (size != SizeSettings::default()).then_some(Given { size, by });
    for start in &mut found.starts {
        start.give(given.as_ref());
    }
    Ok(found)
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
    // The names are the deck's to refuse; a client that cannot make them out
    // says why instead.
    let branches = start
        .team()
        .zip(start.branches.as_ref())
        .map(|(team, patterns)| team_branches::preview(&team, patterns));
    let mut workers = Vec::new();
    match branches {
        Some(Ok(named)) => {
            facts.push(fact(BASE_BRANCH, &format!("{}{RUN_NOTE}", named.base)));
            workers = named.workers;
        }
        Some(Err(why)) => facts.push(fact(BASE_BRANCH, &why)),
        None => {}
    }
    let mut workers = workers.into_iter().map(|(_, branch)| branch);
    let mut roles: Vec<Role> = start.roles.iter().map(role).collect();
    for (shown, _) in roles
        .iter_mut()
        .zip(&start.roles)
        .filter(|(_, role)| !role.start)
    {
        if let Some(branch) = workers.next() {
            let each = match start.on_demand {
                true => ", and one more for each worker after the first",
                false => "",
            };
            shown.facts.push(fact("Branch", &format!("{branch}{each}")));
        }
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
        roles,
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
    let size = role.size.words();
    if !size.is_empty() {
        facts.push(fact("Size", &size));
    }
    if let Some(image) = role.size.image_words() {
        facts.push(fact("Image", &image));
    }
    // What a person approves, although this start runs another.
    let runs = role.size.image.as_ref().map(|image| &image.value);
    if let Some(named) = role
        .project_image
        .as_ref()
        .filter(|named| runs != Some(*named))
    {
        let named =
            format!("{named} (not run by this start, but approved with it: agents may use it)");
        facts.push(fact("Image in the project file", &named));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substrate::repository::HIDDEN;
    use spec::spec;

    /// Scenario: A repository's default branch, a team and its role are named like an address with a user name and a password, percent-escaped. The review a person reads hides them in each place it shows one, and the start it is of still has the names as they are.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_the_review_hides_a_name_that_holds_who_signs_in() {
        let name = "https%3A%2F%2Falice%3As3cret%40git.example.com/acme";
        let role = |start| RepositoryRole {
            name: name.into(),
            start,
            agent: String::new(),
            command: "claude".into(),
            description: None,
            credentials: Vec::new(),
            files: Vec::new(),
            any_change: None,
            size: Default::default(),
            project_image: None,
        };
        let start = RepositoryStart {
            orchestration: Some(name.into()),
            roles: vec![role(true), role(false)],
            ..RepositoryStart::default()
        };
        let of = ResolvedRepository {
            url: "https://github.com/acme/widgets".into(),
            branch: Some(name.into()),
            commit: "a".repeat(40),
            starts: Vec::new(),
        };
        let shown = review(&of, &start);
        let said = serde_json::to_string(&shown).unwrap();
        assert!(!said.contains("s3cret"), "{said}");
        let branch = shown.facts.iter().find(|fact| fact.label == "Branch");
        assert!(branch.unwrap().value.contains(HIDDEN), "{said}");
        assert!(shown.team.unwrap().contains(HIDDEN), "{said}");
        assert!(shown.roles[0].title.contains(HIDDEN), "{said}");
        assert!(!denied(name).contains("s3cret"));
        assert_eq!(start.orchestration.as_deref(), Some(name));
    }

    /// Scenario: A team is named like an address with a user name and a password, percent-escaped two and three times over, or so often that the deck gives up, with a quote in the password. What a person reads hides the whole name, and a name that is only escaped is shown as it is.
    #[spec("substrate/trust/019")]
    #[test]
    fn trust_019_who_signs_in_is_hidden_however_often_it_is_escaped() {
        for name in [
            "https%253A%252F%252Falice%253As3cret%2540git.example.invalid/team/widgets",
            "https%25253A%25252F%25252Falice%25253As3cret%252540git.example.invalid/team",
            "https%253A%252F%252Falice%253As3cret'pass%2540git.example.invalid/team",
            "https%252525253A%252525252F%252525252Falice'%2525253As3cret'%2525252540git.example.invalid",
        ] {
            let said = denied(name);
            assert!(!said.contains("s3cret") && said.contains(HIDDEN), "{said}");
            assert!(!said.contains("git.example.invalid"), "{said}");
        }
        let plain = "docs%252Fguide";
        assert!(denied(plain).contains(plain));
    }
}

#![cfg(all(feature = "e2e", target_os = "linux"))]

//! A person starts a team from a repository in the TUI of a cluster deck: the
//! review of what would run, what starts after it, what is asked again, and a
//! start an agent asked for. The agents are on direct agent hosts and the
//! repository behind a git shim.
dot_agent_deck_test_harness::link!();

#[path = "support/directory_repository.rs"]
mod directory;

use common::TuiDeck;
use directory::review;
use dot_agent_deck::daemon_protocol::AttachRequest;
use serde_json::{Value, json};
use spec::spec;

const URL: &str = "https://github.com/acme/widgets";

/// A deck in a cluster and the folder of [`URL`]'s files, which holds a team
/// of a lead told `prompt` and a coder running `coder`.
struct Repository {
    deck: TuiDeck,
    files: tempfile::TempDir,
}

impl Repository {
    fn new() -> Self {
        let deck = TuiDeck::builder()
            .with_pty_size(140, 45)
            .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
            .with_env("PATH", directory::path(None))
            .without_agent_credentials()
            .launch_with_fixture("minimal");
        deck.wait_for_string("No active agents");
        let repository = Self {
            deck,
            files: common::harness_tempdir().unwrap(),
        };
        for role in ["lead", "coder"] {
            let script = format!("echo {role}-IS-UP\nexec cat\n");
            std::fs::write(repository.files.path().join(format!("{role}.sh")), script).unwrap();
        }
        repository.holds("sh coder.sh", "Plan it.");
        repository
    }

    fn holds(&self, coder: &str, prompt: &str) {
        let config = format!(
            r#"[[orchestrations]]
name = "checkout"
[[orchestrations.roles]]
name = "lead"
start = true
agent = "pi"
command = "sh lead.sh"
prompt_template = "{prompt}"
[[orchestrations.roles]]
name = "coder"
agent = "pi"
command = "{coder}"
"#
        );
        std::fs::write(self.files.path().join(".dot-agent-deck.toml"), config).unwrap();
        directory::serve_as(self.files.path(), URL);
    }

    /// Whether a branch is in the way of those a team's start makes.
    fn blocks(&self, blocks: bool) {
        let served = common::harness_temp_root().join("directory-repository/served");
        let repository = std::fs::read_dir(served).unwrap().next().unwrap().unwrap();
        let git = |args: &[&str]| {
            let out = common::fixture_git(&repository.path(), self.files.path())
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        match blocks {
            true => git(&["branch", "deck"]),
            false => git(&["branch", "-D", "deck"]),
        }
    }

    /// The review of the team, read to its end.
    fn reviewed(&self) -> String {
        review::review_team(&self.deck, URL, "Fix the build.");
        let first = self.deck.snapshot_grid();
        review::read_to_the_end(&self.deck);
        first + &self.deck.snapshot_grid()
    }

    fn asked(&self, body: Value) -> Value {
        let body: AttachRequest = serde_json::from_value(body).unwrap();
        let socket = self.deck.attach_socket_path();
        serde_json::to_value(common::attach_request_on(socket, &body).unwrap()).unwrap()
    }

    fn roles(&self) -> Vec<String> {
        let listed = self.asked(json!({"op":"list-agents"}));
        let agents = listed["agent_records"].as_array().unwrap().iter();
        agents
            .filter_map(|a| a["tab_membership"]["role_name"].as_str())
            .map(String::from)
            .collect()
    }
}

fn assert_holds(text: &str, wanted: &[&str]) {
    for one in wanted {
        assert!(text.contains(one), "{one:?} is not in:\n{text}");
    }
}

/// Scenario: On a cluster deck in the TUI, press Ctrl+N, name a repository, choose a team of it with a task, and press Enter. The review shows both roles with their commands, the commit, and that no person approved it, and nothing runs yet. Press `s`: the team's tab opens and shows what the lead prints, and what the coder prints once its card is selected.
#[spec("substrate/trust/016")]
#[test]
fn trust_016_a_person_starts_a_team_from_its_review() {
    let repository = Repository::new();
    let shown = repository.reviewed();
    assert_holds(
        &shown,
        &["New:", "sh lead.sh", "sh coder.sh", "Commit", "Start"],
    );
    assert!(repository.roles().is_empty(), "nothing runs before Start");
    repository.deck.send_keys(b"s");
    repository.deck.wait_for_string("lead-IS-UP");
    // The tab shows one role's pane; the second card is the coder's.
    repository.deck.send_keys(b"\x042");
    repository.deck.wait_for_string("coder-IS-UP");
    let mut roles = repository.roles();
    roles.sort();
    assert_eq!(roles, ["coder", "lead"]);
}

/// Scenario: A person starts a team with a task in the TUI, and it does not start, as a branch is in the way. Its orchestrator's card says why and `t: Start again`; `t` opens New agent filled in with the repository, the team and the task, and the review says that the team that did not start is closed. With the branch gone, Start runs the team in a new tab, and its old one is gone.
#[spec("substrate/start/026")]
#[test]
fn start_026_a_person_starts_a_failed_team_again_from_its_card() {
    let repository = Repository::new();
    let deck = &repository.deck;
    repository.blocks(true);
    repository.reviewed();
    deck.send_keys(b"s");
    deck.wait_for_string("Did not start:");
    deck.wait_for_string("t: Start again");
    deck.send_keys(b"\x041");
    deck.send_keys(b"t");
    deck.wait_until_grid("the filled-in form", |grid| {
        ["New Agent", URL, "Fix the build."]
            .iter()
            .all(|shown| grid.contains(shown))
    });
    repository.blocks(false);
    // The keyboard is on the last field, so Enter reviews.
    deck.send_keys(b"\r");
    deck.wait_for_string("Commit:");
    review::read_to_the_end(deck);
    deck.wait_for_string("The team that did not start is closed, with its sandboxes.");
    deck.send_keys(b"s");
    deck.wait_for_string("lead-IS-UP");
    deck.wait_for_absence("Did not start:");
    let mut roles = repository.roles();
    roles.sort();
    assert_eq!(roles, ["coder", "lead"]);
}

/// Scenario: A person approved a team. Its lead's prompt changes: the review says so as a change that does not ask again, with Revoke trust, and pressing `r` says that running work carries on, and leaves the team new. The person approves it again, and its coder's command changes to one that is more than words: the review says what changed since the approval.
#[spec("substrate/trust/017")]
#[test]
fn trust_017_the_review_shows_what_changed_and_revokes() {
    let repository = Repository::new();
    let deck = &repository.deck;
    let approve = || directory::approve(deck.attach_socket_path(), URL, "checkout");
    approve();
    repository.holds("sh coder.sh", "Plan it, then review it.");
    let shown = repository.reviewed();
    assert_holds(
        &shown,
        &["without asking", "role lead's prompt", "Revoke trust"],
    );
    deck.send_keys(b"r");
    deck.wait_for_string("was revoked");
    deck.wait_for_string("New:");
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Review what starts");
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Repository:");

    approve();
    repository.holds("sh coder.sh; true", "Plan it, then review it.");
    let shown = repository.reviewed();
    assert_holds(&shown, &["Changed since", "role coder's command"]);
    assert!(repository.roles().is_empty(), "nothing was started");
}

/// Scenario: An agent on a cluster deck asks to start a team no person approved, and is refused. The dashboard counts one waiting approval and opens nothing. Press `p`: the same review opens, with Approve and Deny. Press `a`: nothing starts, nothing waits any longer, and a notice in the agent's inbox tells it the team is approved.
#[spec("substrate/trust/018")]
#[test]
fn trust_018_an_agents_start_waits_until_a_person_opens_it() {
    let repository = Repository::new();
    let deck = &repository.deck;
    let own = common::harness_tempdir().unwrap();
    std::fs::write(own.path().join("readme.txt"), "The agent's own.\n").unwrap();
    let own = directory::serve(own.path(), None);
    directory::ask_as_an_agent(deck.attach_socket_path(), &own, URL, "checkout");
    deck.wait_for_string("1 approval waiting");
    assert!(!deck.snapshot_grid().contains("Approval waiting"));

    deck.send_keys(b"p");
    deck.wait_for_string("Approval waiting");
    deck.wait_for_string("Role lead");
    review::read_to_the_end(deck);
    assert_holds(&deck.snapshot_grid(), &["Approve", "Deny"]);
    deck.send_keys(b"a");
    deck.wait_for_absence("Approval waiting");
    deck.wait_for_absence("1 approval waiting");
    assert!(repository.roles().is_empty(), "the agent starts it itself");
    let mail = repository.asked(json!({"op":"list-inbox","pane_id":"planner","bodies":true}));
    assert_holds(&mail.to_string(), &["approved", URL]);
}

/// Scenario: On a cluster deck in the TUI, press Ctrl+N, name a repository, choose "a dispatcher" under Start and give its command, then start it from its review. Its pane opens, the deck lists it as a dispatcher, and its first message tells it to dispatch from that repository with sizes, and nothing of worktrees.
#[spec("substrate/dispatch/005")]
#[test]
fn dispatch_005_a_person_starts_a_dispatcher() {
    let repository = Repository::new();
    let deck = &repository.deck;
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    deck.send_keys(format!("{URL}\t\t\t").as_bytes());
    deck.send_keys(b"\x1b[D"); // Left, from one agent to the last choice.
    deck.wait_for_string("a dispatcher, which starts work you ask it to");
    deck.send_keys(b"\t\t\t\t\t\x15sh lead.sh\r");
    review::start(deck);
    deck.wait_for_string("lead-IS-UP");
    let listed = repository.asked(json!({"op":"list-agents"}));
    let agent = &listed["agent_records"][0];
    assert_eq!(agent["authoring_kind"], "dispatcher", "{listed}");
    let pane = &agent["pane_id_env"];
    let mail = repository.asked(json!({"op":"list-inbox","pane_id":pane,"bodies":true}));
    let told = mail.to_string();
    assert_holds(
        &told,
        &[
            "dispatch <name> --repo <url>",
            "--memory",
            &format!("repository: {URL}"),
        ],
    );
    assert!(!told.contains("git worktree"), "{told}");
}

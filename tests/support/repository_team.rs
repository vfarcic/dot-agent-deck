//! A team from a repository on a cluster deck: its project file, and its
//! start as a client makes it. Its roles are shells that run what is typed
//! into them, so each one uses the deck's real CLI in its own sandbox.

use crate::repository::{LIMIT, reading, request, runtime};
use dot_agent_deck::daemon_client::DaemonClient;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// The repository's file that each role runs: it says at which commit its
/// clone is, then runs each line typed into it. In a file, so that the roles'
/// command is a plain one and not every commit asks again.
pub const ROLE: &str = "role.sh";
pub const ROLE_SCRIPT: &str = r#"stty -echo
printf "AT:%s\n" "$(git rev-parse HEAD)"
while IFS= read -r line; do eval "$line"; done
"#;

/// The project file of a team of a lead, a coder told `prompt`, and `more`.
pub fn project_file(prompt: &str, more: &str) -> String {
    format!(
        r#"[[orchestrations]]
name = "feature"
[[orchestrations.roles]]
name = "lead"
start = true
agent = "pi"
command = "sh {ROLE}"
[[orchestrations.roles]]
name = "coder"
clear = false
agent = "pi"
command = "sh {ROLE}"
prompt_template = "{prompt}"
{more}"#
    )
}

/// The one team `repository` has now.
pub fn found(socket: &Path, repository: &Value) -> Value {
    let reply = reading(
        socket,
        json!({"op":"resolve-repository","repository":repository}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let found = reply["resolved_repository"].clone();
    assert_eq!(found["starts"].as_array().unwrap().len(), 1, "{found}");
    found
}

/// Prepare the team as `found` shows it, with a person's approval or without:
/// what is not trusted then is answered with the team to review.
pub fn prepare(socket: &Path, repository: &Value, found: &Value, approve: bool) -> Value {
    let revision = &found["starts"][0]["revision"];
    reading(
        socket,
        json!({"op":"prepare-repository-orchestration","repository":repository,
            "commit":found["commit"],"digest":found["starts"][0]["digest"],
            "orchestration":"feature","task":"Fix the build.","approve":approve.then_some(revision)}),
    )
}

/// Start `role` of the team `prepared`, as the pane of its name.
pub fn start(socket: &Path, repository: &Value, prepared: &Value, role: &str) -> Value {
    let lead = role == "lead";
    let mut repository = repository.clone();
    repository["prepared"] = prepared["prepared"].clone();
    request(
        socket,
        json!({"op":"start-agent","repository":repository,"rows":40,"cols":160,
            "env":[["DOT_AGENT_DECK_PANE_ID",role]],
            "tab_membership":{"kind":"orchestration","name":"feature",
                "role_index":if lead {0} else {1},"role_name":role,"is_start_role":lead,
                "orchestration_id":"repository-team","orchestration_cwd":prepared["project_dir"]}}),
    )
}

pub fn messages(socket: &Path, pane: &str) -> Vec<Value> {
    let reply = request(
        socket,
        json!({"op":"list-inbox","pane_id":pane,"bodies":true}),
    );
    reply["inbox_messages"].as_array().unwrap().clone()
}

/// The pane of an agent, attached, with what it showed.
pub struct Pane {
    runtime: tokio::runtime::Runtime,
    attached: dot_agent_deck::daemon_client::AttachConnection,
    seen: String,
}

impl Pane {
    pub fn of(socket: &Path, id: &str) -> Self {
        let runtime = runtime();
        let attached = runtime
            .block_on(DaemonClient::new(socket.to_path_buf()).attach(id))
            .expect("attach");
        Self {
            runtime,
            attached,
            seen: String::new(),
        }
    }

    /// Read on until the pane shows `mark`.
    pub fn shows(&mut self, mark: &str, limit: Duration) {
        let (attached, seen) = (&mut self.attached, &mut self.seen);
        self.runtime.block_on(async {
            let read = tokio::time::timeout(limit, async {
                while !seen.contains(mark) {
                    match attached.next_output().await.unwrap() {
                        Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                        None => panic!("the pane ended before {mark:?}:\n{seen}"),
                    }
                }
            });
            if read.await.is_err() {
                panic!("the pane never showed {mark:?}:\n{seen}");
            }
        });
    }

    /// Run `line` in the role's shell, which has to succeed; `mark` names
    /// this call.
    pub fn runs(&mut self, line: &str, mark: &str) {
        let typed = format!("{line}; printf 'DONE-%s:%s\\n' {mark} \"$?\"\n");
        self.runtime
            .block_on(self.attached.write_input(typed.as_bytes()))
            .unwrap();
        self.shows(&format!("DONE-{mark}:0"), LIMIT);
    }
}

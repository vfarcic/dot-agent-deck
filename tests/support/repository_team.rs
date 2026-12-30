//! A team from a repository on a cluster deck: its project file, and its
//! start as a client makes it. Its roles are shells that run what is typed
//! into them, so each one uses the deck's real CLI in its own sandbox.

use crate::repository::{LIMIT, reading, request, runtime, wait};
use dot_agent_deck::daemon_client::DaemonClient;
use dot_agent_deck::substrate::repository::LeftBranches;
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
    start_as(socket, repository, prepared, role, "repository-team")
}

/// [`start`], as the team `id`.
pub fn start_as(
    socket: &Path,
    repository: &Value,
    prepared: &Value,
    role: &str,
    id: &str,
) -> Value {
    let lead = role == "lead";
    let mut repository = repository.clone();
    repository["prepared"] = prepared["prepared"].clone();
    request(
        socket,
        json!({"op":"start-agent","repository":repository,"rows":40,"cols":160,
            "env":[["DOT_AGENT_DECK_PANE_ID",role]],
            "tab_membership":{"kind":"orchestration","name":"feature",
                "role_index":if lead {0} else {1},"role_name":role,"is_start_role":lead,
                "orchestration_id":id,"orchestration_cwd":prepared["project_dir"]}}),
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

    /// Read on until the pane of an agent that ended has no more, and say
    /// what it showed.
    #[allow(dead_code)]
    pub fn until_its_end(&mut self, limit: Duration) -> &str {
        let (attached, seen) = (&mut self.attached, &mut self.seen);
        let read = async {
            while let Some(bytes) = attached.next_output().await.unwrap() {
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        };
        self.runtime
            .block_on(async { tokio::time::timeout(limit, read).await })
            .expect("the pane goes on");
        seen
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

/// `project` with a coder that starts fresh for every task.
pub fn clearing(project: &str) -> String {
    project.replace("clear = false", "clear = true")
}

/// Every text in `message`, one after the other.
fn texts(message: &Value) -> String {
    match message {
        Value::String(text) => format!("{text}\n"),
        Value::Array(all) => all.iter().map(texts).collect(),
        Value::Object(all) => all.values().map(texts).collect(),
        _ => String::new(),
    }
}

/// Each `bash` block of `text` that names git, as one command line that fails
/// when one of its lines does.
fn blocks(text: &str) -> Vec<String> {
    let blocks = text.split("```bash\n").skip(1);
    let blocks = blocks.map(|rest| rest.split("```").next().unwrap());
    blocks
        .filter(|block| block.contains("git "))
        .map(|block| {
            let lines = block.lines().map(|line| format!("{{ {line}; }}"));
            lines.collect::<Vec<_>>().join(" && ")
        })
        .collect()
}

/// The command in backticks in `text` that starts with `start`.
fn command<'a>(text: &'a str, start: &str) -> &'a str {
    let mut all = text.split('`');
    all.find(|part| part.starts_with(start))
        .unwrap_or_else(|| panic!("no {start:?} in\n{text}"))
}

/// Two tasks of the running team, its coder a [`clearing`] one, each handed
/// over by the commands its messages give, typed into the panes; then the
/// close question's list of branches, and its command. An agent starts within
/// `starts`, and `git` runs in the repository.
pub fn hands_over(socket: &Path, starts: Duration, git: &dyn Fn(&[&str]) -> String) {
    let pane = |of: &str| {
        let records = crate::common::agent_records_on(socket).into_iter();
        let mut of = records.filter(|record| record.pane_id_env.as_deref() == Some(of));
        let mut pane = Pane::of(socket, &of.next().expect("the pane's agent").id);
        pane.shows("AT:", starts);
        pane
    };
    let mut lead = pane("lead");
    let told = texts(&json!(messages(socket, "lead")));
    let on_base = command(&told, "git fetch origin && git switch");
    lead.runs(on_base, "ON-BASE");
    let push = command(&told, "git push origin deck/");
    let base = push.rsplit(' ').next().unwrap();
    let run = base.strip_suffix("/base").unwrap();
    let own = format!("{run}/coder");
    let made = || {
        let all = format!("refs/heads/{run}");
        let refs = git(&["for-each-ref", "--format=%(refname:short)", &all]);
        refs.lines().map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(made(), [base, &own]);

    for round in ["ONE", "TWO"] {
        let save = |file: &str| {
            let file = format!("{file}-{round}");
            format!("echo {round} > {file} && git add {file} && git commit -qm {file}")
        };
        let plan = format!("{} && {push}", save("plan"));
        lead.runs(&plan, &format!("PLAN-{round}"));
        let delegate = format!("delegate --to coder --task 'TASK-{round}'");
        let deck = |line: &str| format!("\"$DOT_AGENT_DECK_EXE\" {line}");
        lead.runs(&deck(&delegate), &format!("GIVEN-{round}"));
        let task = || {
            let mail = messages(socket, "coder").into_iter();
            let mut mail = mail.map(|m| (m["id"].as_str().unwrap().to_string(), texts(&m)));
            mail.find(|(_, text)| text.contains(&format!("TASK-{round}")))
        };
        assert!(wait(|| task().is_some()));
        let (task, text) = task().unwrap();
        let [before, after] = &blocks(&text)[..] else {
            panic!("a block before the work and one after it:\n{text}");
        };
        let mut coder = pane("coder");
        coder.runs(before, &format!("BEFORE-{round}"));
        let there = match round {
            "ONE" => "test -f plan-ONE && echo mine > left-over",
            _ => "test -f plan-TWO && test -f left-over && ! git ls-files | grep left-over",
        };
        coder.runs(there, &format!("THERE-{round}"));
        let work = format!("{} && {after}", save("work"));
        coder.runs(&work, &format!("AFTER-{round}"));
        let done = format!("work-done --task-id {task} --task 'It is written.'");
        coder.runs(&deck(&done), &format!("REPORTED-{round}"));
        let report = || {
            let mut mail = messages(socket, "lead").into_iter();
            mail.find(|m| m["provenance"]["task_id"] == task.as_str())
        };
        assert!(wait(|| report().is_some()));
        let report = texts(&report().unwrap());
        let merge = command(&report, "git fetch origin && git merge");
        lead.runs(merge, &format!("MERGED-{round}"));
        let merged = git(&["show", &format!("{base}:work-{round}")]);
        assert_eq!(merged.trim(), round);
        assert_eq!(made(), [base, &own], "the coder's branch is there again");
        if round == "ONE" {
            let delete = command(&report, "git push origin --delete");
            lead.runs(delete, "DELETED");
            assert_eq!(made(), [base]);
        }
    }

    let left = request(
        socket,
        json!({"op":"dispatch-worktree-close-preview","pane_ids":["lead","coder"]}),
    );
    let left: LeftBranches = serde_json::from_value(left["left_branches"].clone()).unwrap();
    assert_eq!(left.branches, [base, &own]);
    // One that is gone already stops nothing.
    lead.runs(
        &format!("git push origin --delete refs/heads/{own}"),
        "GONE",
    );
    let delete = left.delete_command().join("").replace('\\', "");
    lead.runs(&delete, "CLEANED");
    assert!(made().is_empty(), "{:?}", made());
}

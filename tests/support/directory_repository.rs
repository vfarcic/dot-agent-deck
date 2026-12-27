//! A test's directory as a git repository, for a cluster deck, which starts
//! agents from a repository only. A start that names a folder of the test's
//! is made as a client makes it: the folder's files are committed to a
//! repository of its own, which the deck reads, a person approves, and the
//! agent or the team's role starts from. A git shim replaces the transport
//! for [`HOST`] alone; everything else is the real binaries.
#![allow(dead_code)] // each test binary uses its own part

#[path = "repository_review.rs"]
pub mod review;

use crate::common;
use dot_agent_deck::daemon_protocol::AttachRequest;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Where the repositories are, as the deck is told.
const HOST: &str = "https://directory.example.test";

/// The shim's folder, in the process's own temp root, which is removed as the
/// process ends.
fn shim() -> &'static Path {
    static SHIM: OnceLock<PathBuf> = OnceLock::new();
    SHIM.get_or_init(|| {
        let bin = common::harness_temp_root().join("directory-repository");
        std::fs::create_dir_all(bin.join("served")).unwrap();
        let found = std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let git = String::from_utf8(found.stdout).unwrap();
        let script = format!(
            "#!/bin/sh\nwhile [ -e {held} ]; do sleep 0.1; done\n\
             GIT_ALLOW_PROTOCOL=file:https exec {git} -c protocol.file.allow=always -c include.path={urls} \"$@\"\n",
            held = quoted(&bin.join("held")),
            git = shlex::try_quote(git.trim()).unwrap(),
            urls = quoted(&bin.join("urls")),
        );
        std::fs::write(
            bin.join("urls"),
            instead(&format!("{}/", bin.join("served").display()), &format!("{HOST}/")),
        )
        .unwrap();
        std::fs::write(bin.join("git"), script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    })
}

fn quoted(path: &Path) -> String {
    shlex::try_quote(&path.to_string_lossy())
        .unwrap()
        .into_owned()
}

fn instead(path: &str, url: &str) -> String {
    format!("[url \"file://{path}\"]\n\tinsteadOf = {url}\n")
}

/// While `true`, a reading of a repository does not end.
pub fn hold(held: bool) {
    let file = shim().join("held");
    match held {
        true => std::fs::write(file, "").unwrap(),
        false => std::fs::remove_file(file).unwrap(),
    }
}

/// [`serve`], with the deck told `url` for it, one of a forge that takes any
/// spelling, which a clone asks for with `.git`.
pub fn serve_as(dir: &Path, url: &str) {
    let served = serve(dir, None);
    let repo = shim()
        .join("served")
        .join(served.rsplit('/').next().unwrap());
    let urls = shim().join("urls");
    let line = instead(&repo.to_string_lossy(), &format!("{url}.git"));
    let known = std::fs::read_to_string(&urls).unwrap();
    if !known.contains(&line) {
        std::fs::write(urls, known + &line).unwrap();
    }
}

/// `PATH` for a deck that starts from the test's folders, `first` ahead of it.
pub fn path(first: Option<&Path>) -> String {
    let first = first.map_or(String::new(), |dir| format!("{}:", dir.display()));
    format!(
        "{first}{}:{}",
        shim().display(),
        std::env::var("PATH").unwrap()
    )
}

/// Commit the files directly in `dir` to its repository, with `config` as its
/// project file when there is one, and say where that repository is.
pub fn serve(dir: &Path, config: Option<&str>) -> String {
    let name: String = dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let repo = shim().join("served").join(name.trim_matches('-'));
    let git = |args: &[&str]| {
        let out = common::fixture_git(&repo, shim())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        !out.stdout.is_empty()
    };
    if !repo.exists() {
        std::fs::create_dir(&repo).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "a repository"]);
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), repo.join(entry.file_name())).unwrap();
        }
    }
    if let Some(config) = config {
        std::fs::write(repo.join(".dot-agent-deck.toml"), config).unwrap();
    }
    git(&["add", "-A"]);
    if git(&["status", "--porcelain"]) {
        git(&["commit", "-q", "-m", "the folder as it is"]);
    }
    format!("{HOST}/{}", repo.file_name().unwrap().to_str().unwrap())
}

/// The project file of `dir`, with `role`'s command `command`: the tests name
/// the stand-in a role runs as they start it.
fn config_running(
    dir: &Path,
    team: &str,
    role: &str,
    command: &str,
    agent: Option<&str>,
) -> String {
    let text =
        std::fs::read_to_string(dir.join(".dot-agent-deck.toml")).expect("the team's project file");
    let mut config: toml::Table = toml::from_str(&text).unwrap();
    let role = config["orchestrations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|o| o["name"].as_str() == Some(team))
        .expect("the team is in the project file")["roles"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["name"].as_str() == Some(role))
        .expect("the role is in the project file");
    let role = role.as_table_mut().unwrap();
    role.insert("command".into(), command.into());
    if let Some(agent) = agent {
        // A project file names an agent by its command.
        let agent = agent.trim_end_matches("_code");
        role.insert("agent".into(), agent.into());
    }
    toml::to_string(&config).unwrap()
}

/// Have the deck prepare what `ask` names once a person approved it, and
/// answer what it prepared.
fn prepare(socket: &Path, ask: &Value, team: Option<&str>) -> Result<Value, Value> {
    let with = |op: &str, more: Value| {
        let mut body = ask.clone();
        body["op"] = json!(op);
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        request(socket, body)
    };
    let found = with("resolve-repository", json!({}));
    if found["ok"] != true {
        return Err(found);
    }
    let found = &found["resolved_repository"];
    let start = found["starts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|start| start["orchestration"].as_str() == team)
        .unwrap_or_else(|| panic!("{team:?} is in the repository: {found}"));
    let prepared = with(
        "prepare-repository-orchestration",
        json!({"commit":found["commit"],"digest":start["digest"],"orchestration":team,"approve":start["revision"]}),
    );
    match prepared["prepared_repository"].is_object() {
        true => Ok(prepared["prepared_repository"].clone()),
        false => Err(prepared),
    }
}

fn request(socket: &Path, body: Value) -> Value {
    let body: AttachRequest = serde_json::from_value(body).unwrap();
    serde_json::to_value(common::attach_request_on(socket, &body).unwrap()).unwrap()
}

/// The `start-agent` request `body`, whose `cwd` is a folder of the test's,
/// as one that starts from that folder's repository; the deck's refusal when
/// it does not prepare it. The roles of one orchestration share one run.
pub fn started_from(socket: &Path, mut body: Value) -> Result<Value, Value> {
    static RUNS: Mutex<Option<HashMap<String, (String, Value)>>> = Mutex::new(None);
    let fields = body.as_object_mut().unwrap();
    let dir = PathBuf::from(fields.remove("cwd").unwrap().as_str().unwrap());
    let kind = fields.get("tab_membership").map(|member| &member["kind"]);
    if kind.is_none_or(|kind| kind != "orchestration") {
        let mut ask = json!({"repository":{"url":serve(&dir, None)}});
        for key in ["command", "agent_type"] {
            if let Some(value) = fields.get(key) {
                ask[key] = value.clone();
            }
        }
        let prepared = prepare(socket, &ask, None)?;
        ask["repository"]["prepared"] = prepared["prepared"].clone();
        fields.insert("repository".into(), ask["repository"].clone());
        return Ok(body);
    }
    // The deck fills in what a role of the repository's runs.
    let command = fields.remove("command").unwrap();
    fields.remove("display_name");
    let agent = fields.remove("agent_type");
    let member = &fields["tab_membership"];
    let team = member["name"].as_str().unwrap().to_string();
    let role = member["role_name"].as_str().unwrap().to_string();
    let run = format!("{}\0{}", socket.display(), member["orchestration_id"]);
    let mut runs = RUNS.lock().unwrap();
    let runs = runs.get_or_insert_default();
    if !runs.contains_key(&run) {
        let config = config_running(
            &dir,
            &team,
            &role,
            command.as_str().unwrap(),
            agent.as_ref().and_then(Value::as_str),
        );
        let url = serve(&dir, Some(&config));
        let prepared = prepare(socket, &json!({"repository":{"url":url}}), Some(&team))?;
        runs.insert(run.clone(), (url, prepared));
    }
    let (url, prepared) = &runs[&run];
    fields.insert(
        "repository".into(),
        json!({"url":url,"prepared":prepared["prepared"]}),
    );
    fields["tab_membership"]["orchestration_cwd"] = prepared["project_dir"].clone();
    Ok(body)
}

/// [`started_from`], then the start itself: the first refusal, or its answer.
pub fn start(socket: &Path, body: Value) -> Value {
    match started_from(socket, body) {
        Ok(body) => request(socket, body),
        Err(refused) => refused,
    }
}

/// Approve `team` of `url` as a person does, starting nothing.
pub fn approve(socket: &Path, url: &str, team: &str) {
    prepare(socket, &json!({"repository":{"url":url}}), Some(team))
        .unwrap_or_else(|refused| panic!("{team} is approved: {refused}"));
}

/// What an agent runs to ask the deck, over its sandbox's own socket, to
/// prepare a team, and to print the deck's answer.
const ASK: &str = r#"
import json, os, socket, struct, sys
body = json.dumps(json.loads(sys.argv[1])).encode()
deck = socket.socket(socket.AF_UNIX)
deck.connect(os.environ["DOT_AGENT_DECK_ATTACH_SOCKET"])
deck.sendall(struct.pack(">BI", int(sys.argv[2]), len(body)) + body)
answer = deck.makefile("rb")
size = struct.unpack(">BI", answer.read(5))[1]
print("ANSWER " + answer.read(size).decode(), flush=True)
"#;

/// Start an agent from the repository `own`, which asks to start `team` of
/// `url`; answers the agent's id, once the deck answered it.
pub fn ask_as_an_agent(socket: &Path, own: &str, url: &str, team: &str) -> String {
    let resolved = request(
        socket,
        json!({"op":"resolve-repository","repository":{"url":url}}),
    );
    let found = &resolved["resolved_repository"];
    let start = found["starts"]
        .as_array()
        .and_then(|starts| starts.iter().find(|s| s["orchestration"] == team))
        .unwrap_or_else(|| panic!("{team} is in {url}: {resolved}"));
    let asked = json!({"op":"prepare-repository-orchestration","repository":{"url":url},
        "commit":found["commit"],"digest":start["digest"],"orchestration":team});
    let quote = |text: &str| shlex::try_quote(text).unwrap().into_owned();
    let script = format!(
        "python3 -c {} {} {}; exec cat",
        quote(ASK),
        quote(&asked.to_string()),
        dot_agent_deck::daemon_protocol::KIND_REQ
    );
    let command = format!("sh -c {}", quote(&script));
    let ask = json!({"repository":{"url":own},"command":command,"agent_type":"pi"});
    let prepared = prepare(socket, &ask, None).unwrap_or_else(|refused| panic!("{refused}"));
    let reply = request(
        socket,
        json!({"op":"start-agent","command":command,"agent_type":"pi","rows":24,"cols":100,
            "display_name":"planner","env":[["DOT_AGENT_DECK_PANE_ID","planner"]],
            "repository":{"url":own,"prepared":prepared["prepared"]}}),
    );
    assert_eq!(reply["ok"], true, "the agent that asks starts: {reply}");
    let id = reply["id"].as_str().unwrap().to_string();
    let screen = || String::from_utf8_lossy(&common::pane_snapshot_on(socket, &id)).into_owned();
    assert!(
        common::wait_until(std::time::Duration::from_secs(30), || screen()
            .contains("ANSWER ")),
        "the deck answers the agent: {}",
        screen()
    );
    id
}

/// Start an agent from the repository `url`, which dispatches `claude` from
/// there as `name`; a person approved that command before.
pub fn dispatch_as_an_agent(socket: &Path, url: &str, name: &str) {
    let script = format!(
        "\"$DOT_AGENT_DECK_EXE\" dispatch {name} --repo {url} --single --command claude \
         --task 'Retry the checkout.'; exec cat"
    );
    let command = format!("sh -c {}", shlex::try_quote(&script).unwrap());
    let ask = |command: &str| json!({"repository":{"url":url},"command":command});
    let run =
        |ask: Value| prepare(socket, &ask, None).unwrap_or_else(|refused| panic!("{refused}"));
    run(ask("claude"));
    let prepared = run(ask(&command));
    let reply = request(
        socket,
        json!({"op":"start-agent","command":command,"rows":24,"cols":100,
            "display_name":"planner","env":[["DOT_AGENT_DECK_PANE_ID","planner"]],
            "repository":{"url":url,"prepared":prepared["prepared"]}}),
    );
    assert_eq!(
        reply["ok"], true,
        "the agent that dispatches starts: {reply}"
    );
}

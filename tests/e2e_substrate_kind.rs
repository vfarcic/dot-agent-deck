#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662 M2: an agent in a real Substrate actor, on the developer KinD
//! cluster `scripts/substrate-kind.sh up` creates (docs/develop/substrate-kind.md),
//! from the deck's own agent image (`scripts/substrate-kind.sh image`).
//!
//! Without that cluster — `DAD_SUBSTRATE_KIND_KUBECONFIG` unset, as in CI —
//! or without the image in its env file, the test prints `SKIP:` and
//! returns, so lane 1 stays green without KinD; with
//! `DOT_AGENT_DECK_REQUIRE_REAL_E2E` set, it fails instead. The credential
//! probes use shell stand-ins and the image's Claude Code CLI against a stub
//! with fabricated credential values.

dot_agent_deck_test_harness::link!();

#[path = "support/directory_repository.rs"]
mod directory;
#[path = "support/substrate_kind.rs"]
mod substrate_kind;
#[path = "support/substrate_team.rs"]
mod team;

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/repository_team.rs"]
mod repository_team;

use directory::review;
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::LinkView;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use spec::spec;
use substrate_kind::*;

/// How long the first start may take: it builds the template's golden
/// snapshot and pulls the agent image onto a worker.
const FIRST_START: Duration = Duration::from_secs(300);

/// A Claude Code `UserPromptSubmit` hook's stdin, as the agent's hook sends
/// it.
const HOOK_PAYLOAD: &str = r#"{"session_id":"kind-001-hook","hook_event_name":"UserPromptSubmit","prompt":"probe","cwd":"/deck/work"}"#;

/// How long deleting the actor may take once the pane stopped.
const DELETED: Duration = Duration::from_secs(90);

/// The repository the stub git server serves, with a sentinel on `main`.
const STUB_REPOSITORY: &str = "https://github.com/dot-deck/fixture.git";
const STUB_ENV: &str = dot_agent_deck::substrate::egress::E2E_CREDENTIAL_STUB_ENV;
const NO_E2E_IMAGE: &str = "the KinD cluster's env file names no e2e agent image, which the stub git server needs (run scripts/substrate-kind.sh image --e2e)";

/// Give the deck the dummy git credential, and answer the stub that serves
/// [`STUB_REPOSITORY`] for it.
fn git_from_the_stub(cluster: &KindCluster) -> Result<String, String> {
    let (secret, stub) = kind_004_fixture(cluster)?;
    cluster.install_credentials(&[("git:github.com", secret)]);
    Ok(stub)
}

/// Start `script` as `pane`, of agent `kind`, from [`STUB_REPOSITORY`], once
/// a person approved it; answers the agent's id.
fn start_on(socket: &std::path::Path, pane: &str, kind: &str, script: &str) -> String {
    start_from(socket, STUB_REPOSITORY, pane, kind, script, &[])
}

/// [`start_on`], from `url` and with `env` in the pane's own variables.
fn start_from(
    socket: &std::path::Path,
    url: &str,
    pane: &str,
    kind: &str,
    script: &str,
    env: &[(&str, &str)],
) -> String {
    let command = format!("env sh -c {}", shlex::try_quote(script).unwrap());
    let mut body = serde_json::json!({"op":"start-agent","command":command,"agent_type":kind,
        "rows":24,"cols":160,"env":[["DOT_AGENT_DECK_PANE_ID",pane]],"repository":{"url":url}});
    let vars = body["env"].as_array_mut().unwrap();
    vars.extend(env.iter().map(|(k, v)| serde_json::json!([k, v])));
    let reply = repository::approve_and_start(socket, body);
    assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
    reply["id"].as_str().unwrap().into()
}

/// A fresh daemon on the host using only the cluster's dummy git credential.
fn repository_deck() -> Option<(KindCluster, repository::DeckProcess, DeckCleanup)> {
    common::dummy_credentials_only();
    let Some(cluster) = kind_cluster() else {
        skip_kind("repository scenarios need DAD_SUBSTRATE_KIND_KUBECONFIG");
        return None;
    };
    let Some(image) = cluster.e2e_image.clone() else {
        skip_kind(
            "repository scenarios need the KinD e2e agent image (run scripts/substrate-kind.sh image --e2e)",
        );
        return None;
    };
    let (secret, stub) = match kind_004_fixture(&cluster) {
        Ok(fixture) => fixture,
        Err(why) => {
            skip_kind(&why);
            return None;
        }
    };
    let mut deck = repository::DeckProcess::new();
    cluster.install_credentials(&[("git:github.com", secret)]);
    let (key, value) = cluster.deck_env();
    deck.with_env(key, value);
    deck.with_env("DOT_AGENT_DECK_E2E_CREDENTIAL_STUB", &stub);
    deck.with_env("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "2500");
    deck.with_env("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200");
    deck.spawn(true);
    deck.wait_ready();
    let cleanup = cluster.cleanup_deck(&deck.socket);
    let defaults = [
        ("image", image),
        ("size.cpu", "500m".into()),
        ("size.memory", "1Gi".into()),
    ];
    for (key, value) in defaults {
        let reply = repository::request(
            &deck.socket,
            serde_json::json!({"op":"set-substrate-setting","key":key,"value":value}),
        );
        assert_eq!(reply["ok"], true, "set {key}: {reply}");
    }
    Some((cluster, deck, cleanup))
}

fn start_repository_actor(deck: &repository::DeckProcess, pane: &str, script: &str) -> String {
    start_approved(deck, approved_repository_actor(deck, pane, script))
}

fn start_approved(deck: &repository::DeckProcess, body: serde_json::Value) -> String {
    let reply = repository::request(&deck.socket, body);
    assert_eq!(reply["ok"], true, "repository actor start: {reply}");
    reply["id"].as_str().unwrap().into()
}

/// Start agent `id` again as **Start again** does, with the size the deck gives
/// back: read what it was given, prepare that, close it, and start it in `pane`.
fn started_again(deck: &repository::DeckProcess, id: &str, pane: &str) -> String {
    let rt = repository::runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let was = repository::request(
        &deck.socket,
        serde_json::json!({"op":"read-start","agent_id":id}),
    );
    let was = &was["start_again"];
    assert_eq!(was["repository"]["url"], STUB_REPOSITORY, "{was}");
    let mut asked = serde_json::json!({"repository":was["repository"],
        "command":was["command"], "agent_type":"pi"});
    asked["op"] = "resolve-repository".into();
    let found = repository::reading(&deck.socket, asked.clone());
    let found = &found["resolved_repository"];
    asked["op"] = "prepare-repository-orchestration".into();
    asked["size"] = was["size"].clone();
    asked["commit"] = found["commit"].clone();
    asked["digest"] = found["starts"][0]["digest"].clone();
    asked["approve"] = found["starts"][0]["revision"].clone();
    let prepared = repository::reading(&deck.socket, asked);
    assert!(
        prepared["prepared_repository"].is_object(),
        "the start is prepared again: {prepared}"
    );
    rt.block_on(client.stop_agent(id)).unwrap();
    assert!(
        rt.block_on(client.list_agents())
            .unwrap()
            .iter()
            .all(|record| record.id != id),
        "the agent it replaces is closed"
    );
    let mut body = repository::start_request("", pane, STUB_REPOSITORY);
    body["command"] = was["command"].clone();
    body["repository"] = was["repository"].clone();
    body["repository"]["prepared"] = prepared["prepared_repository"]["prepared"].clone();
    body.as_object_mut().unwrap().remove("size");
    start_approved(deck, body)
}

/// The request that starts `script` as an agent, once a person approved it.
fn approved_repository_actor(
    deck: &repository::DeckProcess,
    pane: &str,
    script: &str,
) -> serde_json::Value {
    let command = format!("env sh -c {}", shlex::try_quote(script).unwrap());
    let mut body = repository::start_request(&command, pane, STUB_REPOSITORY);
    body["repository"]["branch"] = serde_json::json!("main");
    body["repository"]
        .as_object_mut()
        .unwrap()
        .remove("subdirectory");
    repository::approved(&deck.socket, body)
        .unwrap_or_else(|refused| panic!("repository actor start: {refused}"))
}

async fn repository_output(
    pane: &mut dot_agent_deck::daemon_client::AttachConnection,
    seen: &mut String,
    marker: &str,
) {
    tokio::time::timeout(FIRST_START, async {
        while !seen.contains(marker) {
            match pane.next_output().await.unwrap() {
                Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                None => panic!("actor pane ended before {marker:?}:\n{seen}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("actor pane never showed {marker:?}:\n{seen}"));
}

/// A branch of the stub's repository that is this run's own, made and moved
/// in the stub's pod.
struct Branch<'a> {
    cluster: &'a KindCluster,
    name: String,
}

impl<'a> Branch<'a> {
    fn new(cluster: &'a KindCluster) -> Self {
        let name = format!("kind38-{}", std::process::id());
        let branch = Self { cluster, name };
        branch.git(
            "git -C /tmp/git/fixture worktree add -q -b \"$0\" \"/tmp/git/$0\" main",
            &[],
        );
        branch
    }

    /// Run `script` in the stub's pod, `$0` the branch.
    fn run(&self, script: &str, args: &[&str]) -> std::process::Output {
        let identity = "export HOME=/tmp GIT_AUTHOR_NAME=T GIT_COMMITTER_NAME=T \
                        GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_EMAIL=t@example.invalid; ";
        std::process::Command::new(
            self.cluster
                .kubeconfig
                .parent()
                .unwrap()
                .join("bin/kubectl"),
        )
        .arg("--kubeconfig")
        .arg(&self.cluster.kubeconfig)
        .args(["--context", &self.cluster.context, "--request-timeout=30s"])
        .args([
            "-n",
            "dad-stub",
            "exec",
            "deployment/stub",
            "--",
            "sh",
            "-ec",
        ])
        .arg(format!("{identity}{script}"))
        .arg(&self.name)
        .args(args)
        .output()
        .expect("run kubectl")
    }

    fn git(&self, script: &str, args: &[&str]) -> String {
        let out = self.run(script, args);
        assert!(out.status.success(), "{script}: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Commit `text` as `file`, and say which commit that is.
    fn commit(&self, file: &str, text: &str) -> String {
        self.git(
            "cd \"/tmp/git/$0\"; mkdir -p \"$(dirname \"$1\")\"; printf %s \"$2\" > \"$1\"
             git add . && git commit -q -m team && git rev-parse HEAD",
            &[file, text],
        )
    }
}

impl Drop for Branch<'_> {
    fn drop(&mut self) {
        let out = self.run(
            // And what the teams' runs made there.
            "cd /tmp/git/fixture; git worktree remove --force \"/tmp/git/$0\"; git branch -q -D \"$0\"
             git for-each-ref --format='delete %(refname)' refs/heads/deck | git update-ref --stdin",
            &[],
        );
        if !out.status.success() {
            eprintln!("the stub keeps branch {}: {}", self.name, text(&out));
        }
    }
}

/// Scenario: On the developer KinD cluster, a person approves a team from a non-default branch of the stub's repository, and the branch moves on before the roles start: both roles' terminals show the approved commit. A changed prompt starts with a notice; an added role waits for a person, and so does a role whose settings were narrowed. The coder confirms one task and the daemon is killed and started again: its report reaches the lead once. The daemon is killed again with a second task unconfirmed, and the lead is told that one may not have arrived.
#[spec("substrate/kind/038")]
#[test]
fn kind_038_a_team_from_a_branch_keeps_its_commit_its_trust_and_its_tasks() {
    let Some((cluster, mut deck, _cleanup)) = repository_deck() else {
        return;
    };
    let socket = deck.socket.clone();
    let branch = Branch::new(&cluster);
    let from = serde_json::json!({
        "url":STUB_REPOSITORY,"branch":branch.name});
    const PROJECT: &str = ".dot-agent-deck.toml";
    const SETTINGS: &str = ".pi/settings.json";
    branch.commit(SETTINGS, r#"{"packages":["npm:one","npm:two"]}"#);
    branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let first = branch.commit(PROJECT, &repository_team::project_file("Write it.", ""));
    let shown = repository_team::found(&socket, &from);
    assert_eq!(shown["commit"], first.as_str());
    let reply = repository_team::prepare(&socket, &from, &shown, true);
    assert_eq!(reply["ok"], true, "{reply}");
    let prepared = &reply["prepared_repository"];

    branch.commit(
        PROJECT,
        &repository_team::project_file("Write it well.", ""),
    );
    let [lead, coder] = ["lead", "coder"].map(|role| {
        let reply = repository_team::start(&socket, &from, prepared, role);
        assert_eq!(reply["ok"], true, "{role}: {reply}");
        reply["id"].as_str().unwrap().to_string()
    });
    for agent in [&lead, &coder] {
        repository_team::Pane::of(&socket, agent).shows(&format!("AT:{first}"), FIRST_START);
    }

    let state = || repository_team::found(&socket, &from)["starts"][0]["trust"].clone();
    let trust = state();
    assert_eq!(trust["state"], "trusted", "{trust}");
    assert_eq!(trust["news"].as_array().unwrap().len(), 1, "{trust}");
    let role = "[[orchestrations.roles]]\nname = 'tester'\ncommand = 'pi'\n";
    branch.commit(
        PROJECT,
        &repository_team::project_file("Write it well.", role),
    );
    assert_eq!(state()["state"], "changed", "an added role waits");
    branch.commit(
        PROJECT,
        &repository_team::project_file("Write it well.", ""),
    );
    assert_eq!(state()["state"], "trusted");
    branch.commit(SETTINGS, r#"{"packages":["npm:one"]}"#);
    assert_eq!(state()["state"], "changed", "a narrowed role waits");

    let run = |agent: &str, line: &str, mark: &str| {
        let line = format!("\"$DOT_AGENT_DECK_EXE\" {line}");
        repository_team::Pane::of(&socket, agent).runs(&line, mark);
    };
    let about = |pane: &str, text: &str| {
        let mail = repository_team::messages(&socket, pane).into_iter();
        mail.filter(|m| m.to_string().contains(text))
            .map(|m| m["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    run(&lead, "delegate --to coder --task 'NUMBER-ONE'", "GIVEN");
    assert!(repository::wait(|| about("coder", "NUMBER-ONE").len() == 1));
    let task = about("coder", "NUMBER-ONE").remove(0);
    run(&coder, "inbox fetch", "TAKEN");
    run(&coder, &format!("ack {task}"), "CONFIRMED");
    deck.replace(libc::SIGKILL, true);
    let report = format!("work-done --task-id {task} --task 'WRITTEN-IT'");
    run(&coder, &report, "REPORTED");
    assert_eq!(about("lead", "WRITTEN-IT").len(), 1);

    run(&lead, "delegate --to coder --task 'NUMBER-TWO'", "AGAIN");
    deck.replace(libc::SIGKILL, true);
    assert_eq!(about("lead", "WRITTEN-IT").len(), 1, "reported once");
    let told = "a task may not have arrived";
    assert_eq!(
        about("lead", told).len(),
        1,
        "{:?}",
        repository_team::messages(&socket, "lead")
    );
}

/// Scenario: On the developer KinD cluster, a person approves a team from a non-default branch of the stub's repository, and the branch moves on: both roles start at the approved commit, each in a sandbox of its own. The lead and the coder hand two tasks over through the run's branches, by the commands their messages give. The coder starts fresh for each task and keeps its actor: its second task is fetched into the clone that still has the file its first one left. The close question's command then deletes the branches the run made.
#[spec("substrate/kind/058")]
#[test]
fn kind_058_a_team_hands_its_work_over_through_its_branches() {
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    let socket = &deck.socket;
    let branch = Branch::new(&cluster);
    let from = serde_json::json!({
        "url":STUB_REPOSITORY,"branch":branch.name});
    const PROJECT: &str = ".dot-agent-deck.toml";
    branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let project = repository_team::clearing(&repository_team::project_file("Write it.", ""));
    let first = branch.commit(PROJECT, &project);
    let shown = repository_team::found(socket, &from);
    let reply = repository_team::prepare(socket, &from, &shown, true);
    assert_eq!(reply["ok"], true, "{reply}");
    branch.commit("later.txt", "not approved");
    for role in ["lead", "coder"] {
        let reply = repository_team::start(socket, &from, &reply["prepared_repository"], role);
        assert_eq!(reply["ok"], true, "{role}: {reply}");
        let id = reply["id"].as_str().unwrap();
        let mut pane = repository_team::Pane::of(socket, id);
        pane.shows(&format!("AT:{first}"), FIRST_START);
        if role == "lead" {
            // The close question's command names the repository as a person
            // reaches it; here that address is the stub's, as the clone's is.
            let address = STUB_REPOSITORY.trim_end_matches(".git");
            pane.runs(
                &format!("git config url.\"$(git config remote.origin.url)\".insteadOf {address}"),
                "STUBBED",
            );
        }
    }
    let coder = actor_of(&cluster, socket, "coder");
    assert!(coder.is_some(), "the coder's actor");
    repository_team::hands_over(socket, FIRST_START, &|args| {
        branch.git("cd /tmp/git/fixture; exec git \"$@\"", args)
    });
    assert_eq!(actor_of(&cluster, socket, "coder"), coder, "the same actor");
}

/// Scenario: On the developer KinD cluster, a person approves a team whose coder has an image of its own. The lead runs in the deck's image, which has Antigravity, and the coder in its own, which does not, and Substrate made each from a template with that image. An agent a person then starts with an image the registry does not have does not start, and its pane says that Substrate could not start it, before the start's limit.
#[spec("substrate/kind/067")]
#[test]
fn kind_067_each_role_runs_in_its_own_image() {
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    let Some(own) = cluster.e2e_plain_image.clone() else {
        skip_kind(
            "a role with an image of its own needs a second one (run scripts/substrate-kind.sh image --e2e)",
        );
        return;
    };
    let deck_image = cluster.e2e_image.clone().unwrap();
    let socket = &deck.socket;
    let branch = Branch::new(&cluster);
    let from = serde_json::json!({
        "url":STUB_REPOSITORY,"branch":branch.name});
    branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let project = repository_team::project_file("Write it.", &format!("image = \"{own}\"\n"));
    let first = branch.commit(".dot-agent-deck.toml", &project);
    let shown = repository_team::found(socket, &from);
    let reply = repository_team::prepare(socket, &from, &shown, true);
    assert_eq!(reply["ok"], true, "{reply}");
    let rt = repository::runtime();
    for (role, image, has) in [("lead", &deck_image, ""), ("coder", &own, "! ")] {
        let reply = repository_team::start(socket, &from, &reply["prepared_repository"], role);
        assert_eq!(reply["ok"], true, "{role}: {reply}");
        let mut pane = repository_team::Pane::of(socket, reply["id"].as_str().unwrap());
        pane.shows(&format!("AT:{first}"), FIRST_START);
        pane.runs(&format!("{has}command -v agy"), "ITS-IMAGE");
        let actor = actor_of(&cluster, socket, role).unwrap();
        let template = rt.block_on(repository_actor_template(&cluster, &actor));
        assert_eq!(&template.containers[0].image, image, "{role}");
    }

    let (name, _) = own.split_once("@sha256:").unwrap();
    let command = format!("sh {}", repository_team::ROLE);
    let mut body = repository::start_request(&command, "missing", STUB_REPOSITORY);
    body["repository"] = from;
    body["size"] = serde_json::json!({"image":format!("{name}@sha256:{}", "0".repeat(64))});
    let asked = std::time::Instant::now();
    let reply = repository::approve_and_start(socket, body);
    assert_eq!(reply["ok"], true, "{reply}");
    let mut pane = repository_team::Pane::of(socket, reply["id"].as_str().unwrap());
    pane.shows("the agent's actor crashed while starting: ", FIRST_START);
    let said = pane.until_its_end(FIRST_START);
    println!("a missing image after {:?}: {said}", asked.elapsed());
    assert!(!said.contains("no reason given"), "{said}");
}

/// Run docker with `args` and `input`; what it printed.
fn docker(args: &[&str], input: &str) -> String {
    use std::{io::Write as _, process::Stdio};
    let mut child = std::process::Command::new("docker")
        .args(args)
        .env("DOCKER_BUILDKIT", "1")
        .env("BUILDX_BUILDER", "default")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "docker {args:?}: {}", text(&out));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Scenario: On the developer KinD cluster, a person starts an agent with an image that is not in its registry yet. It does not start, its pane says why, and Substrate gives up on warming its template up. Once the image is there, the person starts it again and it runs in that image.
#[spec("substrate/kind/068")]
#[test]
fn kind_068_an_agent_starts_once_its_image_is_there() {
    use dot_agent_deck::substrate::{actors, ateapi_v1 as api};
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    let Some(base) = cluster.e2e_plain_image.clone() else {
        skip_kind(
            "an image of its own is built from a second one (run scripts/substrate-kind.sh image --e2e)",
        );
        return;
    };
    // A digest the node has never had: it keeps an image under its digest,
    // whatever its name.
    let (named, _) = base.split_once("@sha256:").unwrap();
    let built = format!("{named}:late");
    let mark = format!("{}-{:?}", std::process::id(), std::time::SystemTime::now());
    let file = format!("FROM {base}\nRUN echo '{mark}' > /late-image\n");
    docker(&["build", "-t", &built, "-"], &file);
    docker(&["push", "--quiet", &built], "");
    let digests = "{{range .RepoDigests}}{{println .}}{{end}}";
    let digests = docker(&["inspect", "-f", digests, &built], "");
    let prefix = format!("{named}@");
    let digest = digests
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .unwrap();
    let late = format!("{}/dad-late-image", named.split_once('/').unwrap().0);
    let image = format!("{late}@{digest}");

    let socket = &deck.socket;
    let branch = Branch::new(&cluster);
    let first = branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let start = |pane: &str| {
        let command = format!("sh {}", repository_team::ROLE);
        let mut body = repository::start_request(&command, pane, STUB_REPOSITORY);
        body["repository"] = serde_json::json!({"url":STUB_REPOSITORY,"branch":branch.name});
        body["size"] = serde_json::json!({"image":image});
        let reply = repository::approve_and_start(socket, body);
        assert_eq!(reply["ok"], true, "{reply}");
        repository_team::Pane::of(socket, reply["id"].as_str().unwrap())
    };
    let mut pane = start("early");
    pane.shows("the agent's actor crashed while starting: ", FIRST_START);
    let said = pane.until_its_end(FIRST_START);
    assert!(said.contains(digest), "{said}");

    let rt = repository::runtime();
    let named = api::ObjectRef {
        atespace: cluster.atespace.clone(),
        name: actors::template_name(&image, 500, 1024 * 1024 * 1024),
    };
    let template = || rt.block_on(kind_template(&cluster, named.clone()));
    let warm_up = |template: &api::ActorTemplate| {
        let status = template.status.clone().unwrap_or_default();
        status.golden_snapshot_status.unwrap_or_default()
    };
    assert!(
        repository::wait_for(FIRST_START, || !warm_up(&template())
            .error_message
            .is_empty()),
        "its warm-up never failed"
    );
    let failed = template();
    println!("the warm-up: {}", warm_up(&failed).error_message);

    let tag = format!("{late}:dev");
    docker(&["tag", &built, &tag], "");
    docker(&["push", "--quiet", &tag], "");
    let mut pane = start("again");
    pane.shows(&format!("AT:{first}"), FIRST_START);
    pane.runs(&format!("grep -qF '{mark}' /late-image"), "ITS-IMAGE");
    // The same template, whose warm-up is not tried again.
    let after = template();
    assert_eq!(
        after.metadata.as_ref().unwrap().uid,
        failed.metadata.as_ref().unwrap().uid
    );
    assert!(!warm_up(&after).error_message.is_empty());
}

/// Scenario: On the developer KinD cluster, a person starts an agent from a branch of the stub's repository, and it dispatches another from there with one CPU and 2Gi. That one runs in an actor of its own with these limits, pushes to the branch it was given, and reports after the daemon was killed and started again. The dispatcher gets the report once, closes it by its name and is told the branch, and its actor is deleted.
#[spec("substrate/kind/047")]
#[test]
fn kind_047_an_agent_dispatches_another_that_reports_after_a_restart() {
    let Some((cluster, mut deck, _cleanup)) = repository_deck() else {
        return;
    };
    let socket = deck.socket.clone();
    let branch = Branch::new(&cluster);
    let first = branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let at = format!("AT:{first}");
    let command = format!("sh {}", repository_team::ROLE);
    let mut body = repository::start_request(&command, "boss", STUB_REPOSITORY);
    body["repository"] = serde_json::json!({"url":STUB_REPOSITORY,"branch":branch.name});
    body["authoring_kind"] = serde_json::json!("dispatcher");
    let reply = repository::approve_and_start(&socket, body);
    assert_eq!(reply["ok"], true, "{reply}");
    let boss = reply["id"].as_str().unwrap().to_string();
    repository_team::Pane::of(&socket, &boss).shows(&at, FIRST_START);
    let run = |agent: &str, line: &str, mark: &str| {
        repository_team::Pane::of(&socket, agent).runs(line, mark);
    };
    let told = |pane: &str, part: &str| {
        let mail = repository_team::messages(&socket, pane).into_iter();
        mail.map(|m| m["text"].as_str().unwrap_or_default().to_string())
            .filter(|text| text.contains(part))
            .collect::<Vec<_>>()
    };

    let from = format!("--repo {STUB_REPOSITORY} --branch {}", branch.name);
    let asks = format!("dispatch part {from} --single --task 'PART-47' --cpu 1 --memory 2Gi");
    run(&boss, &format!("\"$DOT_AGENT_DECK_EXE\" {asks}"), "SENT");
    assert!(
        repository::wait_for(FIRST_START, || !told("boss", "agent for 'part'").is_empty()),
        "{:?}\n{}",
        repository_team::messages(&socket, "boss"),
        deck.log()
    );
    let said = told("boss", "agent for 'part'").remove(0);
    let own = said.split_once("to the branch ").unwrap().1;
    let own = own.split_once(',').unwrap().0.to_string();
    assert!(own.starts_with("deck/part/"), "{said}");
    let listed = repository::request(&socket, serde_json::json!({"op":"list-agents"}));
    let mut agents = listed["agent_records"].as_array().unwrap().iter();
    let unit = agents.find(|agent| agent["id"] != boss.as_str()).unwrap();
    let [id, pane] = ["id", "pane_id_env"].map(|key| unit[key].as_str().unwrap());
    repository_team::Pane::of(&socket, id).shows(&at, FIRST_START);
    let actor = actor_of(&cluster, &socket, pane).unwrap();
    let limits = repository::runtime().block_on(repository_actor_limits(&cluster, &actor));
    assert_eq!(limits.cpu_millicores, 1000);
    assert_eq!(limits.memory_bytes, 2 * 1024 * 1024 * 1024);

    let work = format!(
        "git switch -q -c {own} && echo done > part && git add part && \
         git -c user.name=T -c user.email=t@example.invalid commit -qm part && \
         git push -qu origin {own}"
    );
    run(id, &work, "PUSHED");
    let pushed = branch.git("git -C /tmp/git/fixture show \"$1:part\"", &[&own]);
    assert_eq!(pushed, "done");
    deck.replace(libc::SIGKILL, true);
    let report = "\"$DOT_AGENT_DECK_EXE\" work-done --done --task 'PART-DONE'";
    run(id, report, "REPORTED");
    assert!(repository::wait(|| told("boss", "PART-DONE").len() == 1));
    let closes = format!("\"$DOT_AGENT_DECK_EXE\" close part > closed && grep -q {own} closed");
    run(&boss, &closes, "CLOSED");
    wait_deleted(&cluster, &actor, DELETED);
}

/// Scenario: On the developer KinD cluster, start an agent from the stub git server with one CPU and 2Gi, overriding the smaller deck default. Its terminal reads the committed sentinel, Substrate records the requested limits on the actor's template, and closing it deletes the actor; only the dummy git Secret is used.
#[spec("substrate/kind/036")]
#[test]
fn kind_036_repository_clone_uses_the_chosen_size_and_close_deletes_actor() {
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    let script =
        "stty -echo; printf 'CLONED:'; cat pushed.txt; printf 'KIND036-READY\\n'; exec cat";
    let id = start_repository_actor(&deck, "kind-036", script);
    let rt = repository::runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let mut attached = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(repository_output(&mut attached, &mut seen, "KIND036-READY"));
    assert!(
        seen.contains("CLONED:pushed"),
        "the actor must clone the stub repository:\n{seen}"
    );
    let actor = actor_of(&cluster, &deck.socket, "kind-036").unwrap();
    let limits = rt.block_on(repository_actor_limits(&cluster, &actor));
    assert_eq!(
        limits.cpu_millicores, 1000,
        "the per-start CPU overrides 500m"
    );
    assert_eq!(
        limits.memory_bytes,
        2 * 1024 * 1024 * 1024,
        "the per-start memory overrides 1Gi"
    );
    rt.block_on(client.stop_agent(&id)).unwrap();
    wait_deleted(&cluster, &actor, DELETED);
}

/// Scenario: Fill both KinD workers with shell agents started by this test, then start a third agent of the same size. Its attached terminal must show Substrate's plain no-room reason promptly, the deck lists it as a start that failed with that reason framed as Substrate's text, and its attach stream ends. Close one of the two and start the refused one again: the deck gives back what it was given and prepares the start, the one that failed is closed, and the new agent runs with the size the failed one had.
#[spec("substrate/kind/037")]
#[test]
fn kind_037_no_room_is_visible_and_the_failed_agent_is_removed() {
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    let rt = repository::runtime();
    let client = DaemonClient::new(deck.socket.clone());
    // The script's WorkerPool has two workers, each with a 3Gi ceiling.
    // Each 2Gi actor therefore occupies one worker; both belong to this test.
    // Reading a repository takes a worker too, so the third start is approved
    // while there is one.
    // All three run one command: a repository keeps one approval for each kind
    // of agent, so another command would take the third one's back.
    let script = "stty -echo; printf 'KIND037-FILLER-READY\\n'; exec cat";
    let third = approved_repository_actor(&deck, "kind-037-rejected", script);
    let mut fillers = Vec::new();
    let mut filler_ids = Vec::new();
    for pane in ["kind-037-fill-one", "kind-037-fill-two"] {
        let id = start_repository_actor(&deck, pane, script);
        let mut attached = rt.block_on(client.attach(&id)).unwrap();
        rt.block_on(repository_output(
            &mut attached,
            &mut String::new(),
            "KIND037-FILLER-READY",
        ));
        fillers.push(attached);
        filler_ids.push(id);
    }
    let rejected = start_approved(&deck, third);
    let mut pane = rt.block_on(client.attach(&rejected)).unwrap();
    let reason = "the cluster has no room for the agent: no worker has room for the actor";
    let mut seen = String::new();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !seen.contains(reason) {
                let bytes = pane
                    .next_output()
                    .await
                    .expect("read the rejected agent's terminal")
                    .unwrap_or_else(|| {
                        panic!("the pane ended without its no-room reason:\n{seen}")
                    });
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no placement refusal in the pane within 30s:\n{seen}"));
    });
    // A start that failed stays listed as failed, with its reason, until the
    // person closes its pane; it is never left pending. The pane shows a
    // person Substrate's plain words, while the record, which an agent can
    // read, keeps them framed as text from outside the deck.
    let listed = "the cluster has no room for the agent: \
                  [UNTRUSTED-SUBSTRATE-TEXT: no worker has room for the actor \
                  :END-UNTRUSTED-SUBSTRATE-TEXT]";
    let last = std::cell::RefCell::new(None);
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            let records = rt.block_on(client.list_agents()).unwrap();
            *last.borrow_mut() = Some(
                records
                    .iter()
                    .find(|record| record.id == rejected)
                    .map(|record| format!("{:?}", record.placement)),
            );
            records.iter().any(|record| {
                record.id == rejected
                    && record.placement.as_ref().is_some_and(|p| {
                        p.link == LinkView::StartFailed
                            && p.start_error.as_deref().is_some_and(|why| why == listed)
                    })
            })
        }),
        "a rejected start must end as failed with its framed reason rather than stay \
         pending; its last listed placement: {:?}",
        last.borrow()
    );
    // The deck ends the failed agent's attach stream, as it does for a start
    // the direct host refused (substrate/start/007).
    let stream_ended = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match pane.next_output().await {
                    Ok(Some(bytes)) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    Ok(None) => return true,
                    Err(error) => panic!("reading the refusal stream: {error}"),
                }
            }
        })
        .await
        .unwrap_or(false)
    });
    assert!(
        stream_ended,
        "the failed agent's attach stream must end within 20s:\n{seen}"
    );
    assert!(
        !seen.contains("UNTRUSTED-SUBSTRATE-TEXT"),
        "the pane shows a person the plain reason, without the frame:\n{seen}"
    );
    // Start again, once there is room: prepared, the failed one closed, started.
    let failed = rt.block_on(client.list_agents()).unwrap();
    let failed = failed.iter().find(|record| record.id == rejected).unwrap();
    assert!(failed.placement.as_ref().unwrap().start_again);
    let filler = fillers.remove(0);
    let actor = actor_of(&cluster, &deck.socket, "kind-037-fill-one").unwrap();
    drop(filler);
    rt.block_on(client.stop_agent(&filler_ids[0])).unwrap();
    wait_deleted(&cluster, &actor, DELETED);
    let again = started_again(&deck, &rejected, "kind-037-again");
    let mut attached = rt.block_on(client.attach(&again)).unwrap();
    rt.block_on(repository_output(
        &mut attached,
        &mut String::new(),
        "KIND037-FILLER-READY",
    ));
    let actor = actor_of(&cluster, &deck.socket, "kind-037-again").unwrap();
    let limits = rt.block_on(repository_actor_limits(&cluster, &actor));
    assert_eq!(limits.cpu_millicores, 1000, "it runs with its CPU");
    assert_eq!(limits.memory_bytes, 2 * 1024 * 1024 * 1024, "and memory");
    rt.block_on(client.stop_agent(&again)).unwrap();
    wait_deleted(&cluster, &actor, DELETED);
    eprintln!("KIND037 refusal={seen:?}; record_removed=true; stream_ended=true; runs_again=true");
}

/// What the deck lists of agent `id`'s sandbox.
fn placement_of(deck: &repository::DeckProcess, id: &str) -> serde_json::Value {
    let listed = repository::request(&deck.socket, serde_json::json!({"op":"list-agents"}));
    let agents = listed["agent_records"].as_array().unwrap().iter();
    let mut agents = agents.filter(|agent| agent["id"] == id);
    agents.next().unwrap()["placement"].clone()
}

/// Scenario: On the developer KinD cluster, an agent with 1Gi runs a command that holds 1300 MiB. Within a minute the deck lists it as out of memory, with what is lost and the offer to start it again; the deck is killed and started again, and still does. Started again as it is offered, with 2Gi, the same command finishes. Another of 2Gi is stopped the same way, and the 4Gi suggested for it are more than a worker of the cluster has: that start fails with the no-room reason, and can be started again.
#[spec("substrate/kind/059")]
#[test]
fn kind_059_an_agent_that_ran_out_of_memory_finishes_with_twice_as_much() {
    let Some((cluster, mut deck, _cleanup)) = repository_deck() else {
        return;
    };
    let rt = repository::runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let holds = |mib: u32| {
        format!(
            "stty -echo; head -c {mib}M /dev/zero | tail -c {mib}M | wc -c; \
             printf 'KIND059-FINISHED\\n'; exec cat"
        )
    };
    let stopped = |deck: &repository::DeckProcess, id: &str, had: &str, within: u64| {
        let began = std::time::Instant::now();
        let over = || placement_of(deck, id)["out_of_memory"] == true;
        let within = Duration::from_secs(within);
        assert!(
            common::wait_until(within, over),
            "{}",
            placement_of(deck, id)
        );
        let placement = placement_of(deck, id);
        let said = format!("Stopped: it used more than its {had} of memory.");
        let lost = placement["lost"].as_str().unwrap();
        assert!(lost.starts_with(&said), "{placement}");
        assert_eq!(placement["start_again"], true, "{placement}");
        eprintln!("KIND059 {had}: listed after {:?}", began.elapsed());
    };
    let start = |deck: &repository::DeckProcess, pane: &str, mib: u32, memory: &str| {
        let command = format!("env sh -c {}", shlex::try_quote(&holds(mib)).unwrap());
        let mut body = repository::start_request(&command, pane, STUB_REPOSITORY);
        body["repository"] = serde_json::json!({"url":STUB_REPOSITORY,"branch":"main"});
        body["size"] = serde_json::json!({"cpu":"1","memory":memory});
        start_approved(deck, repository::approved(&deck.socket, body).unwrap())
    };

    let first = start(&deck, "kind-059", 1300, "1Gi");
    // Its first start is in it, too.
    stopped(&deck, &first, "1Gi", 180);
    deck.replace(libc::SIGKILL, true);
    stopped(&deck, &first, "1Gi", 60);
    let actor = actor_of(&cluster, &deck.socket, "kind-059");
    let again = started_again(&deck, &first, "kind-059-again");
    if let Some(actor) = actor {
        wait_deleted(&cluster, &actor, DELETED);
    }
    let mut attached = rt.block_on(client.attach(&again)).unwrap();
    let mut seen = String::new();
    rt.block_on(repository_output(
        &mut attached,
        &mut seen,
        "KIND059-FINISHED",
    ));
    assert!(seen.contains(&(1300 * 1024 * 1024).to_string()), "{seen}");
    let actor = actor_of(&cluster, &deck.socket, "kind-059-again").unwrap();
    let limits = rt.block_on(repository_actor_limits(&cluster, &actor));
    assert_eq!(limits.memory_bytes, 2 * 1024 * 1024 * 1024);
    drop(attached);
    rt.block_on(client.stop_agent(&again)).unwrap();
    wait_deleted(&cluster, &actor, DELETED);

    let large = start(&deck, "kind-059-large", 2300, "2Gi");
    stopped(&deck, &large, "2Gi", 180);
    let too_large = started_again(&deck, &large, "kind-059-too-large");
    let failed = || placement_of(&deck, &too_large)["start_error"].is_string();
    assert!(common::wait_until(Duration::from_secs(60), failed));
    let placement = placement_of(&deck, &too_large);
    assert!(placement.to_string().contains("no room"), "{placement}");
    assert_eq!(placement["start_again"], true, "{placement}");
    rt.block_on(client.stop_agent(&too_large)).unwrap();
    // Substrate warms a template up in a sandbox of its own, which waits for
    // room for as long as the template of a size no worker has is there.
    let ate = |args: &[&str]| {
        let tool = cluster.kubeconfig.parent().unwrap().join("bin/kubectl-ate");
        let mut run = std::process::Command::new(tool);
        run.arg("--kubeconfig").arg(&cluster.kubeconfig).args(args);
        let out = run.output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    let templates = ate(&["get", "actor-template", "-a", &cluster.atespace]);
    let of_4gi = |name: &&str| name.contains("-c1000-m4096-");
    for template in templates.split_whitespace().filter(of_4gi) {
        ate(&[
            "delete",
            "actor-template",
            template,
            "-a",
            &cluster.atespace,
        ]);
    }
}

/// Scenario: On the developer KinD cluster, an agent with 2Gi works on. The deck lists what it uses: its limit is the size it was given, to the byte, and once the agent holds 600 MiB more, the use rises by that, to within a tenth, and its processors' share is named.
#[spec("substrate/kind/060")]
#[test]
fn kind_060_the_use_the_deck_shows_is_what_the_agent_holds() {
    let Some((cluster, deck, _cleanup)) = repository_deck() else {
        return;
    };
    // `tail` holds what it is given until its input ends.
    let script = "stty -echo; printf 'KIND060-READY\\n'; read go; \
                  (head -c 600M /dev/zero; read stop) | tail -c 600M | wc -c; exec cat";
    let id = start_repository_actor(&deck, "kind-060", script);
    let rt = repository::runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let mut attached = rt.block_on(client.attach(&id)).unwrap();
    rt.block_on(repository_output(
        &mut attached,
        &mut String::new(),
        "KIND060-READY",
    ));
    let read = || placement_of(&deck, &id)["usage"].clone();
    assert!(
        repository::wait(|| read()["cpu_millis"].is_u64()),
        "{}",
        read()
    );
    let before = read();
    let actor = actor_of(&cluster, &deck.socket, "kind-060").unwrap();
    let limits = rt.block_on(repository_actor_limits(&cluster, &actor));
    assert_eq!(before["memory_limit"], limits.memory_bytes, "{before}");
    let memory = |used: &serde_json::Value| used["memory"].as_u64().unwrap();
    rt.block_on(attached.write_input(b"go\n")).unwrap();
    let held = 600 * 1024 * 1024;
    let rise = || memory(&read()).saturating_sub(memory(&before));
    let near = |rise: u64| rise.abs_diff(held) <= held / 10;
    assert!(repository::wait(|| near(rise())), "{} of {held}", rise());
    eprintln!("KIND060 before={before} rise={} of {held}", rise());
    drop(attached);
    rt.block_on(client.stop_agent(&id)).unwrap();
    wait_deleted(&cluster, &actor, DELETED);
}

fn kind_replacement(signal: i32) {
    use dot_agent_deck::substrate::ateapi_v1::ActorState;
    {
        let Some((cluster, mut deck, _cleanup)) = repository_deck() else {
            return;
        };
        let sleeping = start_repository_actor(
            &deck,
            "kind-030-sleep",
            "stty -echo; printf 'SLEEP-READY\\n'; \"$DOT_AGENT_DECK_EXE\" agent-event --type finished; exec cat",
        );
        let script = r#"stty -echo
"$DOT_AGENT_DECK_EXE" agent-event --type running
printf 'WORK-READY\n'
while IFS= read -r line; do
    case "$line" in
        command) (printf 'COMMAND-STARTED\n'; "$DOT_AGENT_DECK_EXE" inbox fetch > "$HOME/command-output" 2>&1; printf 'COMMAND-EXIT:%s\n' "$?" > "$HOME/command-result"; cat "$HOME/command-output" "$HOME/command-result") & ;;
        counts) for word in before crossing after; do count=$(grep -c "^$word$" "$HOME/received" || true); printf 'COUNT:%s:%s\n' "$word" "$count"; done; test ! -f "$HOME/command-result" || cat "$HOME/command-result" ;;
        *) printf '%s\n' "$line" >> "$HOME/received"; printf 'APPLIED:%s\n' "$line" ;;
    esac
done"#;
        let working = start_repository_actor(&deck, "kind-030-work", script);
        let rt = repository::runtime();
        let client = DaemonClient::new(deck.socket.clone());
        let mut old = rt.block_on(client.attach(&working)).unwrap();
        let mut seen = String::new();
        rt.block_on(repository_output(&mut old, &mut seen, "WORK-READY"));
        let sleep_actor = actor_of(&cluster, &deck.socket, "kind-030-sleep").unwrap();
        let work_actor = actor_of(&cluster, &deck.socket, "kind-030-work").unwrap();
        assert!(
            common::wait_until(Duration::from_secs(60), || rt
                .block_on(actor_state(&cluster, &sleep_actor))
                == Some(ActorState::Suspended as i32)),
            "the idle actor must first sleep"
        );
        rt.block_on(old.write_input(b"before\ncommand\n")).unwrap();
        rt.block_on(repository_output(&mut old, &mut seen, "COMMAND-STARTED"));
        let _ = rt.block_on(old.write_input(b"crossing\n"));
        deck.replace(signal, true);
        drop(old);
        let records = repository::request(&deck.socket, serde_json::json!({"op":"list-agents"}));
        for id in [&working, &sleeping] {
            assert!(
                records["agent_records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["id"] == *id),
                "the same agent must survive replacement: {records}"
            );
        }
        assert_eq!(
            actor_of(&cluster, &deck.socket, "kind-030-work").as_deref(),
            Some(work_actor.as_str())
        );
        assert_eq!(
            rt.block_on(actor_state(&cluster, &sleep_actor)),
            Some(ActorState::Suspended as i32),
            "replacement must not wake the sleeping actor"
        );
        let mut new = rt.block_on(client.attach(&working)).unwrap();
        let mut output = String::new();
        // PRD #2662 M9a: the adoption was greeted once the deck reports it.
        assert!(
            repository::reported_restart(&deck.socket, &working).is_some(),
            "the deck reports the agent taken back"
        );
        rt.block_on(new.write_input(b"after\ncounts\n")).unwrap();
        rt.block_on(repository_output(&mut new, &mut output, "COUNT:after:1"));
        assert!(output.contains("COUNT:before:1"), "{output}");
        assert!(
            output.contains("COUNT:crossing:0") || output.contains("COUNT:crossing:1"),
            "input must arrive at most once: {output}"
        );
        // A redraw cannot prove whether an agent's command ran. This only
        // bounds the concurrent command; the held-RPC replay case is lower-level.
        rt.block_on(repository_output(&mut new, &mut output, "COMMAND-EXIT:"));
        for (id, actor) in [(&working, &work_actor), (&sleeping, &sleep_actor)] {
            rt.block_on(client.stop_agent(id)).unwrap();
            wait_deleted(&cluster, actor, DELETED);
        }
    }
}

/// Scenario: Start working and sleeping agents on KinD and replace the test daemon once with SIGTERM and once with SIGKILL while typing and a deck command are under way. Each replacement must keep those agents, an independent receipt file counts input at most once, the command ends, and the sleeping actor stays asleep.
#[spec("substrate/kind/030")]
#[test]
fn kind_030_daemon_replacement_preserves_working_and_sleeping_actors() {
    common::dummy_credentials_only();
    let failed: Vec<_> = [libc::SIGTERM, libc::SIGKILL]
        .into_iter()
        .filter(|&signal| std::panic::catch_unwind(|| kind_replacement(signal)).is_err())
        .collect();
    assert!(
        failed.is_empty(),
        "daemon replacement failed for signals {failed:?}; each case's failure is above"
    );
}

async fn repository_actor_limits(
    cluster: &KindCluster,
    actor: &str,
) -> dot_agent_deck::substrate::ateapi_v1::Resources {
    let template = repository_actor_template(cluster, actor).await;
    template.resources.unwrap().limits.unwrap()
}

/// The template Substrate made `actor` from.
async fn repository_actor_template(
    cluster: &KindCluster,
    actor: &str,
) -> dot_agent_deck::substrate::ateapi_v1::ActorTemplate {
    use dot_agent_deck::substrate::ateapi_v1 as api;
    let (mut client, bearer) = kind_control(cluster).await;
    let mut request = tonic::Request::new(api::GetActorRequest {
        actor: Some(api::ObjectRef {
            atespace: cluster.atespace.clone(),
            name: actor.into(),
        }),
    });
    request.metadata_mut().insert("authorization", bearer);
    let actor = client.get_actor(request).await.unwrap().into_inner();
    kind_template(cluster, actor.actor_template.unwrap()).await
}

/// The template `named`.
async fn kind_template(
    cluster: &KindCluster,
    named: dot_agent_deck::substrate::ateapi_v1::ObjectRef,
) -> dot_agent_deck::substrate::ateapi_v1::ActorTemplate {
    use dot_agent_deck::substrate::ateapi_v1 as api;
    let (mut client, bearer) = kind_control(cluster).await;
    let mut request = tonic::Request::new(api::GetActorTemplateRequest {
        actor_template: Some(named),
    });
    request.metadata_mut().insert("authorization", bearer);
    let answer = client.get_actor_template(request).await;
    answer.unwrap().into_inner()
}

/// A client of Substrate's control API, and the token its requests carry.
async fn kind_control(
    cluster: &KindCluster,
) -> (
    dot_agent_deck::substrate::ateapi_v1::control_client::ControlClient<tonic::transport::Channel>,
    tonic::metadata::MetadataValue<tonic::metadata::Ascii>,
) {
    use dot_agent_deck::substrate::{
        ateapi_v1 as api, cluster_deck::ClusterDeck, control::control_api_server_name,
    };
    use tonic::transport::{Certificate, ClientTlsConfig, Endpoint};
    let deck = ClusterDeck::load(cluster.deck_dir()).unwrap();
    let tls = ClientTlsConfig::new()
        .domain_name(control_api_server_name())
        .ca_certificate(Certificate::from_pem(deck.substrate_ca().unwrap()));
    let channel = Endpoint::from_shared(format!("https://{}", deck.install().control_api))
        .unwrap()
        .tls_config(tls)
        .unwrap()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .connect()
        .await
        .unwrap();
    let bearer = format!("Bearer {}", deck.control_api_token().unwrap());
    (
        api::control_client::ControlClient::new(channel),
        bearer.parse().unwrap(),
    )
}

fn text(out: &std::process::Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A KinD test that cannot run here prints `SKIP:` and returns; under
/// `DOT_AGENT_DECK_REQUIRE_REAL_E2E` it fails as unverified instead, so a run
/// meant to exercise the cluster cannot pass without one.
fn skip_kind(why: &str) {
    assert!(!common::require_real_e2e(), "UNVERIFIED: {why}");
    eprintln!("SKIP: [e2e] {why}");
}

/// Scenario: Run a cluster deck on KinD with the deck's agent image and start a shell agent from the stub git server's repository through Substrate's router. Its first line and echoed input reach the attached terminal, its authenticated status hook reaches the daemon from inside the sandbox, and the record names a connected actor. Stopping the agent deletes its actor; prints SKIP without the cluster or image.
#[spec("substrate/kind/001")]
#[test]
fn kind_001_a_shell_agent_runs_in_an_actor_and_stop_deletes_it() {
    // Audit L2-1: dummy credentials only; never the host's Claude token.
    common::dummy_credentials_only();
    // One 420-second budget across the waits, inside nextest's 480 seconds.
    // The fixture daemon lives 540 seconds, within the reaper's 900-second
    // ceiling and beyond nextest's termination window.
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let Some(cluster) = kind_cluster() else {
        return skip_kind(
            "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
        );
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip_kind(NO_E2E_IMAGE);
    };
    let stub = match git_from_the_stub(&cluster) {
        Ok(stub) => stub,
        Err(why) => return skip_kind(&why),
    };
    let log = DaemonLog::new("kind-001");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.push(cluster.deck_env());
    env.push((STUB_ENV, &stub));
    env.push(("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540"));
    let daemon = common::spawn_cluster_daemon_serve(&env);
    let _cleanup = cluster.cleanup_deck(&daemon.attach_socket);
    let events = daemon.subscribe_events();
    let cwd = daemon.home.clone();
    for (key, value) in settings(&image) {
        let set = daemon.run_deck_cli(&cwd, &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let client = DaemonClient::new(daemon.attach_socket.clone());
    // The hook runs as the agent's uid against the host's socket: its peer
    // check must see the agent's uid on the listener.
    let script = format!(
        "printf '%s' '{HOOK_PAYLOAD}' | /usr/local/bin/dot-agent-deck hook --agent claude-code; \
         printf 'kind-hook-exit-%s\\n' \"$?\"; \
         printf 'kind-ready-%s\\n' \"$((6*7))\"; exec cat"
    );
    let id = start_on(&daemon.attach_socket, "kind-001", "claude_code", &script);

    let mut attached = rt.block_on(client.attach(&id)).expect("attach");
    let mut seen = String::new();
    let start_deadline = Instant::now() + remaining(FIRST_START);
    rt.block_on(async {
        while !seen.contains("kind-ready-42") {
            let left = start_deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, attached.next_output()).await {
                Ok(Ok(Some(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(Ok(None)) => panic!("the pane ended before its first line: {seen:?}"),
                Ok(Err(e)) => panic!("reading the pane: {e}; so far: {seen:?}"),
                Err(_) => panic!(
                    "no first line from the agent in the actor within {}s: {seen:?}",
                    FIRST_START.as_secs()
                ),
            }
        }
    });

    // The hook client accepted the host's listener and the daemon received
    // the relayed status event.
    assert!(seen.contains("kind-hook-exit-0"), "{seen:?}");
    assert!(
        !seen.contains("refusing the daemon connection"),
        "the hook client refused the host's socket: {seen:?}"
    );
    let event = events.wait_for(
        |event| {
            event.pane_id.as_deref() == Some("kind-001")
                && event.event_type == dot_agent_deck::event::EventType::Thinking
        },
        remaining(Duration::from_secs(30)),
    );
    assert!(
        !event.is_unproven(),
        "the actor's hook must retain its pane capability"
    );

    let records = rt.block_on(client.list_agents()).expect("list");
    let record = records
        .iter()
        .find(|r| r.id == id)
        .expect("the agent is listed");
    let placement = record
        .placement
        .clone()
        .expect("the record has a placement");
    assert_eq!(placement.link, LinkView::Connected, "{placement:?}");
    // `d<deck id>-p<pane>-<claim>`: the deck's ownership prefix, the pane,
    // and the commitment the host checks the daemon's first attach against.
    let actor = actor_of(&cluster, &daemon.attach_socket, "kind-001")
        .expect("the deck's atespace holds the pane's actor");
    assert!(
        dot_agent_deck::agent_link::claim_in(&actor).is_some(),
        "{actor}"
    );
    assert_eq!(
        rt.block_on(actor_state(&cluster, &actor)),
        Some(dot_agent_deck::substrate::ateapi_v1::ActorState::Running as i32),
        "the actor runs while its agent does"
    );

    rt.block_on(attached.write_input(b"through-the-router\n"))
        .expect("type");
    rt.block_on(async {
        tokio::time::timeout(remaining(Duration::from_secs(30)), async {
            // `cat` echoes the line back; the PTY echoes it too.
            while seen.matches("through-the-router").count() < 2 {
                let bytes = attached
                    .next_output()
                    .await
                    .expect("read")
                    .unwrap_or_else(|| panic!("the pane ended: {seen:?}"));
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the typed line did not come back: {seen:?}"));
    });

    rt.block_on(client.stop_agent(&id)).expect("stop");
    wait_deleted(&cluster, &actor, remaining(DELETED));
}

/// Scenario: Start an idle shell worker in a real KinD actor with a hidden viewer, then leave it asleep for twenty seconds while checking the Control API and the deck's asleep badge. Post mail to wake it, fetch that mail once through its terminal and round-trip a typed line. After it sleeps again, stop it and check that deletion finishes without an observed return to Running; prints SKIP without the cluster or image.
#[spec("substrate/kind/003")]
#[test]
fn kind_003_suspension_survives_router_idle_mail_wakes_and_stop_deletes() {
    // Audit L2-1: dummy credentials only; never the host's Claude token.
    common::dummy_credentials_only();
    use dot_agent_deck::daemon_client::AttachConnection;
    use dot_agent_deck::inbox_hub::PostOrigin;
    use dot_agent_deck::substrate::ateapi_v1::ActorState;

    let Some(cluster) = kind_cluster() else {
        return skip_kind("no KinD Substrate cluster is configured");
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip_kind(NO_E2E_IMAGE);
    };
    let stub = match git_from_the_stub(&cluster) {
        Ok(stub) => stub,
        Err(why) => return skip_kind(&why),
    };
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let log = DaemonLog::new("kind-003");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.extend([
        cluster.deck_env(),
        (STUB_ENV, stub.as_str()),
        ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540"),
        ("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "2500"),
        ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
    ]);
    let daemon = common::spawn_cluster_daemon_serve(&env);
    let _cleanup = cluster.cleanup_deck(&daemon.attach_socket);
    for (key, value) in settings(&image) {
        let set = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }
    let script = r#"stty -echo
printf 'KIND-003-READY\n'
"$DOT_AGENT_DECK_EXE" agent-event --type finished
while IFS= read -r line; do
    case "$line" in
        fetch) "$DOT_AGENT_DECK_EXE" inbox fetch ;;
        *) printf 'ROUNDTRIP:%s\n' "$line" ;;
    esac
    "$DOT_AGENT_DECK_EXE" agent-event --type finished
done"#;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let id = start_on(&daemon.attach_socket, "kind-003", "pi", script);
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, (24, 120), false))
        .unwrap();
    let mut seen = String::new();
    let read = |attached: &mut AttachConnection, seen: &mut String, marker: &str, limit| {
        rt.block_on(async {
            tokio::time::timeout(limit, async {
                while !seen.contains(marker) {
                    let bytes = attached
                        .next_output()
                        .await
                        .unwrap()
                        .unwrap_or_else(|| panic!("pane ended before {marker:?}: {seen}"));
                    seen.push_str(&String::from_utf8_lossy(&bytes));
                }
            })
            .await
            .unwrap_or_else(|_| panic!("no {marker:?} in terminal: {seen}"));
        });
    };
    read(
        &mut hidden,
        &mut seen,
        "KIND-003-READY",
        remaining(FIRST_START),
    );
    let record = || {
        rt.block_on(client.list_agents())
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
    };
    let actor = actor_of(&cluster, &daemon.attach_socket, "kind-003").expect("its actor");
    let wait_asleep = || {
        assert!(
            common::wait_until(remaining(Duration::from_secs(60)), || {
                record()
                    .placement
                    .is_some_and(|p| p.link == LinkView::Asleep)
                    && rt.block_on(actor_state(&cluster, &actor))
                        == Some(ActorState::Suspended as i32)
            }),
            "the idle worker must suspend: {:?}, actor state {:?}",
            record().placement,
            rt.block_on(actor_state(&cluster, &actor))
        );
        assert_eq!(record().placement.unwrap().badge(), "Substrate · asleep");
    };
    wait_asleep();
    let next_sample = std::cell::Cell::new(Instant::now());
    assert!(
        !common::wait_until(Duration::from_secs(20), || {
            let now = Instant::now();
            if now < next_sample.get() {
                return false;
            }
            next_sample.set(now + Duration::from_millis(500));
            rt.block_on(actor_state(&cluster, &actor)) != Some(ActorState::Suspended as i32)
                || record().placement.unwrap().badge() != "Substrate · asleep"
        }),
        "the router must not wake an actor the deck holds asleep: {:?}, actor state {:?}",
        record().placement,
        rt.block_on(actor_state(&cluster, &actor))
    );

    let mail = "KIND-003-MAIL-8D4A";
    rt.block_on(client.post_message("kind-003", None, "wake", mail, None, PostOrigin::Seed))
        .unwrap();
    assert!(
        common::wait_until(remaining(Duration::from_secs(60)), || {
            rt.block_on(actor_state(&cluster, &actor)) == Some(ActorState::Running as i32)
                && record()
                    .placement
                    .is_some_and(|p| p.link == LinkView::Connected)
        }),
        "mail must resume the actor and reconnect the link: {:?}",
        record().placement
    );
    rt.block_on(hidden.write_input(b"fetch\n")).unwrap();
    read(&mut hidden, &mut seen, mail, remaining(team::LIMIT));
    rt.block_on(hidden.write_input(b"kind-003-after-wake\nfetch\nkind-003-barrier\n"))
        .unwrap();
    read(
        &mut hidden,
        &mut seen,
        "ROUNDTRIP:kind-003-barrier",
        remaining(team::LIMIT),
    );
    assert_eq!(
        seen.matches(mail).count(),
        1,
        "mail must appear once: {seen}"
    );
    assert_eq!(
        seen.matches("ROUNDTRIP:kind-003-after-wake").count(),
        1,
        "input must arrive once: {seen}"
    );
    wait_asleep();
    let stopping = Instant::now();
    rt.block_on(client.stop_agent(&id)).unwrap();
    assert!(
        stopping.elapsed() < Duration::from_secs(10),
        "stop while asleep must not wait for a wake"
    );
    assert!(
        common::wait_until(remaining(DELETED), || {
            match rt.block_on(actor_state(&cluster, &actor)) {
                None => true,
                Some(state) => {
                    assert_ne!(
                        state,
                        ActorState::Running as i32,
                        "stop must not resume the actor before deletion"
                    );
                    false
                }
            }
        }),
        "stop must delete the sleeping actor {actor}"
    );
}

/// The TUI of a deck in `cluster` that reads the repositories of `stub`, its
/// daemon's log and what closes its agents again.
fn tui_on(
    cluster: &KindCluster,
    name: &str,
    image: &str,
    stub: &str,
) -> (DaemonLog, common::TuiDeck, DeckCleanup) {
    let log = DaemonLog::new(name);
    let mut builder = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540");
    for (key, value) in log.env() {
        builder = builder.with_env(key, value);
    }
    let (dir, at) = cluster.deck_env();
    builder = builder
        .with_env(dir, at)
        .with_env(STUB_ENV, stub)
        .with_cluster_daemon();
    let deck = builder.launch_with_fixture("minimal");
    let cleanup = cluster.cleanup_deck(deck.attach_socket_path());
    deck.wait_for_string("No active agents");
    for (key, value) in settings(image) {
        let set = deck.run_deck_cli(deck.workdir(), &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }
    (log, deck, cleanup)
}

/// Scenario: In the TUI of a deck on KinD, open New agent, name the stub git server's repository, a branch and its team, and press Review. The deck reads the branch in a sandbox and the review shows both roles and that no person approved them. Press Start: the lead and the coder each run in a sandbox of their own, and their panes show the commit that was reviewed.
#[spec("substrate/kind/057")]
#[test]
fn kind_057_a_team_starts_from_its_review_in_sandboxes_of_its_own() {
    common::dummy_credentials_only();
    let Some(cluster) = kind_cluster() else {
        return skip_kind("no KinD Substrate cluster is configured");
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip_kind(NO_E2E_IMAGE);
    };
    let stub = match git_from_the_stub(&cluster) {
        Ok(stub) => stub,
        Err(why) => return skip_kind(&why),
    };
    let (_log, deck, _cleanup) = tui_on(&cluster, "kind-057", &image, &stub);
    let socket = deck.attach_socket_path();
    let branch = Branch::new(&cluster);
    branch.commit(repository_team::ROLE, repository_team::ROLE_SCRIPT);
    let file = repository_team::project_file("Say so.", "");
    let commit = branch.commit(".dot-agent-deck.toml", &file);

    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    review::type_team(&deck, STUB_REPOSITORY, &branch.name, "Fix the build.");
    deck.send_keys(b"\r");
    assert!(
        common::wait_until(FIRST_START, || deck.snapshot_grid().contains("Commit:")),
        "the deck reads the repository:\n{}",
        deck.snapshot_grid()
    );
    let shown = deck.snapshot_grid();
    assert!(shown.contains("New:"), "{shown}");
    assert!(team::records(&deck).is_empty(), "nothing runs before Start");
    review::start(&deck);

    for role in ["lead", "coder"] {
        let of = || {
            let mut records = team::records(&deck).into_iter();
            records.find(|r| r["tab_membership"]["role_name"] == role)
        };
        assert!(
            common::wait_until(FIRST_START, || of().is_some()),
            "{role} is started"
        );
        let record = of().unwrap();
        let id = record["id"].as_str().unwrap();
        team::wait_output(&deck, id, &format!("AT:{commit}"), FIRST_START);
        let pane = record["pane_id_env"].as_str().unwrap();
        assert!(actor_of(&cluster, socket, pane).is_some(), "{role}'s actor");
    }
}

/// Scenario: Attach the TUI to a team of two shells on KinD, from a branch of the stub git server's repository that a person approved, delegate tasks, and fetch the worker's reports, including after substantial terminal history. Clearing the worker preserves its actor and Substrate badge; stopping it deletes its actor, and fixture teardown also deletes the orchestrator's actor.
#[spec("substrate/kind/002")]
#[test]
fn kind_002_team_mail_badges_clear_and_actor_cleanup() {
    // Audit L2-1: dummy credentials only; never the host's Claude token.
    common::dummy_credentials_only();
    let Some(cluster) = kind_cluster() else {
        return skip_kind("no KinD Substrate cluster is configured");
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip_kind(NO_E2E_IMAGE);
    };
    let stub = match git_from_the_stub(&cluster) {
        Ok(stub) => stub,
        Err(why) => return skip_kind(&why),
    };
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let (_log, deck, cleanup) = tui_on(&cluster, "kind-002", &image, &stub);
    let command = team::shell_command();
    let branch = Branch::new(&cluster);
    branch.commit(".dot-agent-deck.toml", &team::project_file(&command, true));
    let from = serde_json::json!({"url":STUB_REPOSITORY,"branch":branch.name});
    let socket = deck.attach_socket_path();
    let shown = repository_team::found(socket, &from);
    let approved = repository::reading(
        socket,
        serde_json::json!({"op":"prepare-repository-orchestration","repository":from,
            "commit":shown["commit"],"digest":shown["starts"][0]["digest"],
            "orchestration":team::NAME,"approve":shown["starts"][0]["revision"]}),
    );
    assert_eq!(approved["ok"], true, "{approved}");
    let prepared = &approved["prepared_repository"];
    let start = |role: &str| team::start_prepared(&deck, role, &from, prepared);
    let orchestrator = start("orchestrator");
    team::wait_output(&deck, &orchestrator, "TEAM-READY:", remaining(FIRST_START));
    let worker = start("worker");
    team::wait_output(&deck, &worker, "TEAM-READY:", remaining(FIRST_START));
    let orchestrator_actor = actor_of(&cluster, deck.attach_socket_path(), "orchestrator")
        .expect("the orchestrator's actor");
    let actor = actor_of(&cluster, deck.attach_socket_path(), "worker").expect("its actor");
    let (col, row) = deck.wait_for_in_grid("substrate-team");
    deck.click(col, row);
    team::badge(&deck, "worker", &format!("TEAM-READY:{worker}"));
    team::badge(&deck, "orchestrator", &format!("TEAM-READY:{orchestrator}"));
    let mut current = worker;
    for marker in ["KIND-TEAM-FIRST-2662", "KIND-TEAM-CLEAR-2662"] {
        team::idle(&deck, &current);
        team::type_line(
            &deck,
            &orchestrator,
            &format!(
                "\"$DOT_AGENT_DECK_EXE\" delegate --to worker --task {marker}; printf 'DELEGATED-{marker}\\n'"
            ),
        );
        team::wait_output(
            &deck,
            &orchestrator,
            &format!("DELEGATED-{marker}"),
            remaining(FIRST_START),
        );
        assert!(
            common::wait_until(remaining(team::LIMIT), || {
                // Clear can retire the old worker before listing its
                // replacement; keep polling through that gap.
                team::records(&deck).iter().any(|record| {
                    record["pane_id_env"] == "worker"
                        && record["id"]
                            .as_str()
                            .is_some_and(|id| id != current.as_str())
                })
            }),
            "clear delegation must replace the worker generation"
        );
        current = team::role(&deck, "worker")["id"].as_str().unwrap().into();
        team::wait_output(
            &deck,
            &current,
            &format!("TEAM-READY:{current}"),
            remaining(team::LIMIT),
        );
        let task = team::messages(&deck, "worker")
            .into_iter()
            .find(|m| m.to_string().contains(marker))
            .expect("the delegate is queued for the worker");
        let task_id = task["id"].as_str().unwrap();
        team::type_line(
            &deck,
            &current,
            &format!(
                "\"$DOT_AGENT_DECK_EXE\" inbox fetch; \"$DOT_AGENT_DECK_EXE\" work-done --task-id {task_id} --task REPORT-{marker}"
            ),
        );
        team::wait_output(&deck, &current, marker, remaining(team::LIMIT));
        assert!(
            common::wait_until(remaining(team::LIMIT), || {
                team::messages(&deck, "orchestrator").iter().any(|m| {
                    m["provenance"]["task_id"] == task_id
                        && m.to_string().contains(&format!("REPORT-{marker}"))
                })
            }),
            "the worker's correlated work-done must arrive at the orchestrator"
        );
        if marker == "KIND-TEAM-CLEAR-2662" {
            // Exercise the second report with substantial terminal history.
            // Keep this setup attach alive through its output so a missing
            // report below cannot be mistaken for a failed history setup.
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let client = DaemonClient::new(deck.attach_socket_path().into());
                let mut attached = client.attach(&orchestrator).await.unwrap();
                attached
                    .write_input(b"printf '%524288s' ' '; printf '\\nKIND-TEAM-HISTORY-READY\\n'\n")
                    .await
                    .unwrap();
                let mut seen = String::new();
                tokio::time::timeout(remaining(team::LIMIT), async {
                    while !seen.contains("KIND-TEAM-HISTORY-READY") {
                        let bytes = attached
                            .next_output()
                            .await
                            .expect("read orchestrator history")
                            .expect("the orchestrator stays alive");
                        seen.push_str(&String::from_utf8_lossy(&bytes));
                    }
                })
                .await
                .expect("the orchestrator prints terminal history before fetching the report");
            });
        }
        team::type_line(&deck, &orchestrator, "\"$DOT_AGENT_DECK_EXE\" inbox fetch");
        team::wait_output(
            &deck,
            &orchestrator,
            &format!("REPORT-{marker}"),
            remaining(team::LIMIT),
        );
        assert_eq!(
            actor_of(&cluster, deck.attach_socket_path(), "worker"),
            Some(actor.clone()),
            "clear must reuse the actor"
        );
        // The fetched task scrolled the worker's start-up line out of its
        // pane; a line it prints now names it where the placement is checked.
        // The format and the id are apart in the typed text, so only the
        // shell's output matches.
        let shown = format!("KIND-WORKER-SHOWN:{current}");
        team::type_line(
            &deck,
            &current,
            "printf 'KIND-WORKER-SHOWN:%s\\n' \"$DOT_AGENT_DECK_AGENT_ID\"",
        );
        team::wait_output(&deck, &current, &shown, remaining(team::LIMIT));
        team::badge(&deck, "worker", &shown);
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(DaemonClient::new(deck.attach_socket_path().into()).stop_agent(&current))
        .unwrap();
    wait_deleted(&cluster, &actor, remaining(DELETED));
    drop(cleanup);
    drop(deck);
    wait_deleted(&cluster, &orchestrator_actor, Duration::from_secs(5));
}

/// What `kind/004` needs beyond the cluster and the image: the dummy Secret
/// and the stub upstream, from the env file.
fn kind_004_fixture(cluster: &KindCluster) -> Result<(String, String), String> {
    let vars = read_env(&cluster.env_file);
    let get = |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let secret = get("DAD_SUBSTRATE_KIND_DUMMY_SECRET")
        .ok_or("the KinD cluster's env file names no dummy Secret (run scripts/substrate-kind.sh secret --dummy)")?;
    let stub = get("DAD_SUBSTRATE_KIND_STUB").ok_or(
        "the KinD cluster's env file names no stub upstream (run scripts/substrate-kind.sh stub)",
    )?;
    Ok((secret, stub))
}

/// The stub's log lines for this run, as JSON.
fn stub_log(cluster: &KindCluster, nonce: &str) -> Vec<serde_json::Value> {
    let kubectl = cluster.kubeconfig.parent().unwrap().join("bin/kubectl");
    let out = std::process::Command::new(kubectl)
        .arg("--kubeconfig")
        .arg(&cluster.kubeconfig)
        .args([
            "--context",
            &cluster.context,
            "-n",
            "dad-stub",
            "logs",
            "deployment/stub",
        ])
        .output()
        .expect("run kubectl");
    assert!(out.status.success(), "the stub's log: {}", text(&out));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["url"].as_str().is_some_and(|u| u.contains(nonce)))
        .collect()
}

/// Scenario: Start an OpenCode shell stand-in in a KinD actor with dummy Secrets, a stub upstream, and curated registries off; its terminal shows the repository sentinel cloned through the injected git credential. Its environment contains only placeholders, while curl, git and `claude -p` reach the stub with the dummy credentials substituted. A refused pypi.org lookup appears in the blocked list, and allowing it clears the list and lets the terminal reach that host; prints SKIP without the cluster, image, dummy Secret or stub.
#[spec("substrate/kind/004")]
#[test]
fn kind_004_credentials_are_injected_and_a_blocked_host_can_be_allowed() {
    // Audit L2-1: dummy credentials only; never the host's Claude token.
    common::dummy_credentials_only();
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let skip = |why: &str| {
        assert!(!common::require_real_e2e(), "UNVERIFIED: {why}");
        eprintln!("SKIP: [e2e] {why}");
    };
    let Some(cluster) = kind_cluster() else {
        return skip(
            "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
        );
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip(
            "the KinD cluster's env file names no e2e agent image (run scripts/substrate-kind.sh image --e2e)",
        );
    };
    let (secret, stub) = match kind_004_fixture(&cluster) {
        Ok(f) => f,
        Err(why) => return skip(&why),
    };
    cluster.install_credentials(&[
        ("anthropic", format!("{secret}/anthropic")),
        ("openai", format!("{secret}/openai")),
        ("git:github.com", secret),
    ]);
    let log = DaemonLog::new("kind-004");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.push(cluster.deck_env());
    env.push(("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540"));
    env.push((
        dot_agent_deck::substrate::egress::E2E_CREDENTIAL_STUB_ENV,
        stub.as_str(),
    ));
    let daemon = common::spawn_cluster_daemon_serve(&env);
    let _cleanup = cluster.cleanup_deck(&daemon.attach_socket);
    let cwd = daemon.home.clone();
    let mut set: Vec<(&str, String)> = settings(&image);
    set.push(("network.defaults", "off".to_string()));
    for (key, value) in set {
        let out = daemon.run_deck_cli(&cwd, &["substrate", "set", key, &value]);
        assert!(out.status.success(), "set {key}: {}", text(&out));
    }

    let nonce = format!("kind4-{}", std::process::id());
    // Each probe prints a marker; the agent then runs each typed line.
    // The stub and the nonce are in the script: a pane's own variables stay
    // on this machine.
    let script = format!("S='{stub}'; N='{nonce}'\n")
        + r#"printf 'kind4-checkout-%s\n' "$(tr '\n' '-' < pushed.txt)"
printf 'kind4-strangers-%s\n' "${KIND4_STRANGER:-none}"
printf 'kind4-dummies-in-env-%s\n' "$(env | grep -c DUMMY-)"
for v in "ANTHROPIC_API_KEY=sk-ant-dad-placeholder-" "OPENAI_API_KEY=sk-dad-placeholder-" "GH_TOKEN=dad-placeholder-"; do
  name="${v%%=*}"; want="${v#*=}"; eval "got=\"\${$name}\""
  case "$got" in "$want"*) printf 'kind4-placeholder-%s\n' "$name" ;; esac
done
curl -s -o /dev/null -w 'kind4-anthropic-%{http_code}\n' -H "x-api-key: $ANTHROPIC_API_KEY" "http://api-anthropic-com.$S/$N/curl"
curl -s -o /dev/null -w 'kind4-openai-%{http_code}\n' -H "Authorization: Bearer $OPENAI_API_KEY" "http://api-openai-com.$S/$N/curl"
curl -s -o /dev/null -w 'kind4-gh-%{http_code}\n' -H "Authorization: token $GH_TOKEN" "http://api-github-com.$S/$N/curl"
GIT_TERMINAL_PROMPT=0 git -c "http.extraHeader=$(git config --get http.https://github.com/.extraheader)" ls-remote "http://github-com.$S/$N/repo.git" </dev/null >/dev/null 2>&1
printf 'kind4-git-done\n'
ANTHROPIC_BASE_URL="http://api-anthropic-com.$S/$N" timeout -k 5 60 claude -p 'say hi' </dev/null >"$HOME/kind4-claude.out" 2>&1
printf 'kind4-claude-done-%s\n' "$?"
printf 'kind4-claude-said: %s\n' "$(tail -c 300 "$HOME/kind4-claude.out" | tr -d '\r' | tr '\n' ' ')"
timeout -k 2 20 getent hosts pypi.org >/dev/null 2>&1; printf 'kind4-pypi-lookup-%s\n' "$?"
printf 'kind4-ready\n'
while IFS= read -r line; do sh -c "$line"; done
"#;
    let script_file = cwd.join("kind-004.sh");
    std::fs::write(&script_file, &script).unwrap();
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let id = start_from(
        &daemon.attach_socket,
        &format!("https://github.com/{nonce}/fixture"),
        "kind-004",
        "open_code",
        &script,
        &[("KIND4_STRANGER", "reached-the-sandbox")],
    );
    let mut attached = rt.block_on(client.attach(&id)).expect("attach");
    let mut seen = String::new();
    let read_until = |attached: &mut dot_agent_deck::daemon_client::AttachConnection,
                      marker: &str,
                      limit: Duration,
                      seen: &mut String| {
        let until = Instant::now() + limit;
        rt.block_on(async {
            while !seen.contains(marker) {
                let left = until.saturating_duration_since(Instant::now());
                match tokio::time::timeout(left, attached.next_output()).await {
                    Ok(Ok(Some(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    Ok(Ok(None)) => panic!("the pane ended before {marker}: {seen:?}"),
                    Ok(Err(e)) => panic!("reading the pane: {e}; so far: {seen:?}"),
                    Err(_) => panic!("no {marker} within {}s: {seen:?}", limit.as_secs()),
                }
            }
        });
    };
    read_until(
        &mut attached,
        "kind4-ready",
        remaining(FIRST_START),
        &mut seen,
    );

    assert!(
        seen.contains("kind4-checkout-pushed-"),
        "the agent starts in its clone: {seen}"
    );
    assert!(
        seen.contains("kind4-strangers-none"),
        "a variable no role names reached the sandbox: {seen}"
    );
    assert!(
        seen.contains("kind4-dummies-in-env-0"),
        "the actor holds no Secret value: {seen:?}"
    );
    for name in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GH_TOKEN"] {
        assert!(
            seen.contains(&format!("kind4-placeholder-{name}")),
            "{name} is a placeholder: {seen:?}"
        );
    }
    for probe in ["anthropic", "openai", "gh"] {
        assert!(
            seen.contains(&format!("kind4-{probe}-401")),
            "the {probe} probe reached the stub: {seen:?}"
        );
    }
    assert!(
        seen.contains("kind4-pypi-lookup-2"),
        "pypi.org does not resolve while the registries are off: {seen:?}"
    );

    let lines = stub_log(&cluster, &nonce);
    let header = |host: &str, url_part: &str, name: &str| -> Vec<String> {
        lines
            .iter()
            .filter(|l| l["host"].as_str().is_some_and(|h| h.starts_with(host)))
            .filter(|l| l["url"].as_str().is_some_and(|u| u.contains(url_part)))
            .filter_map(|l| l[name].as_str().map(str::to_string))
            .collect()
    };
    assert_eq!(
        header("api-anthropic-com.", "/curl", "x-api-key"),
        ["DUMMY-ANTHROPIC-INJECTED"],
        "{lines:?}"
    );
    assert_eq!(
        header("api-openai-com.", "/curl", "authorization"),
        ["Bearer DUMMY-OPENAI-INJECTED"],
        "{lines:?}"
    );
    assert_eq!(
        header("api-github-com.", "/curl", "authorization"),
        ["token DUMMY-GH-INJECTED"],
        "{lines:?}"
    );
    let git = header("github-com.", "/repo.git", "authorization");
    assert!(
        !git.is_empty() && git.iter().all(|v| v == "Basic RFVNTVktR0lULUlOSkVDVEVE"),
        "git's header: {lines:?}"
    );
    let clone = header("github-com.", "/fixture.git/", "authorization");
    assert!(
        clone.len() > 1 && clone.iter().all(|v| v == "Basic RFVNTVktR0lULUlOSkVDVEVE"),
        "the clone's header: {lines:?}"
    );
    let claude = header("api-anthropic-com.", "/v1/messages", "x-api-key");
    assert!(
        !claude.is_empty() && claude.iter().all(|v| v == "DUMMY-ANTHROPIC-INJECTED"),
        "claude's key: {lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.to_string().contains("dad-placeholder")),
        "no placeholder reached the stub: {lines:?}"
    );

    let blocked = |records: &[dot_agent_deck::agent_pty::AgentRecord]| -> Vec<String> {
        records
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.placement.as_ref())
            .and_then(|p| p.blocked.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.host)
            .collect()
    };
    let hosts = std::cell::RefCell::new(Vec::new());
    common::wait_until(remaining(Duration::from_secs(30)), || {
        *hosts.borrow_mut() = blocked(&rt.block_on(client.list_agents()).expect("list"));
        hosts.borrow().iter().any(|h| h == "pypi.org")
    });
    let hosts = hosts.into_inner();
    assert!(
        hosts.iter().any(|h| h == "pypi.org"),
        "the record lists pypi.org as blocked: {hosts:?}"
    );

    let allowed = rt
        .block_on(client.allow_substrate_host(
            Some(&id),
            "pypi.org",
            dot_agent_deck::daemon_protocol::AllowScope::Agent,
        ))
        .expect("the allow is answered");
    assert!(matches!(allowed, GatedQuery::Answered(_)), "{allowed:?}");
    let hosts = blocked(&rt.block_on(client.list_agents()).expect("list"));
    assert!(
        !hosts.iter().any(|h| h == "pypi.org"),
        "the allow clears it: {hosts:?}"
    );
    // The rewritten policy reaches the gateway; give it a few tries.
    rt.block_on(attached.write_input(
        b"for i in 1 2 3 4 5 6 7 8 9 10; do c=$(curl -s -o /dev/null -w '%{http_code}' https://pypi.org/simple/); [ \"$c\" = 200 ] && break; sleep 2; done; printf 'kind4-%s-%s\\n' pypi-after \"$c\"\n",
    ))
    .expect("type");
    read_until(
        &mut attached,
        "kind4-pypi-after-",
        remaining(Duration::from_secs(60)),
        &mut seen,
    );
    let mut tail = String::new();
    while !seen
        .split("kind4-pypi-after-")
        .nth(1)
        .is_some_and(|t| t.contains('\n'))
    {
        read_until(&mut attached, "\n", Duration::from_secs(5), &mut tail);
        seen.push_str(&tail);
        tail.clear();
    }
    assert!(
        seen.contains("kind4-pypi-after-200"),
        "the agent reaches pypi.org once allowed: {seen:?}"
    );

    let actor = actor_of(&cluster, &daemon.attach_socket, "kind-004").expect("its actor");
    rt.block_on(client.stop_agent(&id)).expect("stop");
    wait_deleted(&cluster, &actor, remaining(DELETED));
}

/// Starts `script` as an agent of `kind` in an actor and reads its pane until
/// `marker`; answers the agent's id, its actor and what the pane printed. The
/// fixture closes the agent if the caller panics before it stops it.
struct Kind005Agent {
    id: String,
    actor: String,
    seen: String,
}

#[allow(clippy::too_many_arguments)]
fn kind_005_start(
    rt: &tokio::runtime::Runtime,
    cluster: &KindCluster,
    client: &DaemonClient,
    socket: &std::path::Path,
    pane: &str,
    kind: &str,
    script: &str,
    marker: &str,
    limit: Duration,
) -> Kind005Agent {
    let id = start_on(socket, pane, kind, script);
    let mut attached = rt.block_on(client.attach(&id)).expect("attach");
    let mut seen = String::new();
    let until = Instant::now() + limit;
    rt.block_on(async {
        while !seen.contains(marker) {
            let left = until.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, attached.next_output()).await {
                Ok(Ok(Some(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(Ok(None)) => panic!("the pane ended before {marker}: {seen:?}"),
                Ok(Err(e)) => panic!("reading the pane: {e}; so far: {seen:?}"),
                Err(_) => panic!("no {marker} within {}s: {seen:?}", limit.as_secs()),
            }
        }
    });
    let actor = actor_of(cluster, socket, pane).expect("its actor");
    Kind005Agent { id, actor, seen }
}

/// Scenario: with dummy credentials and a stub upstream in KinD, install a deck with both a Claude subscription and an API key listed and check a Claude Code shell's placeholder-only environment and `claude -p` request, then check an OpenCode stand-in retains the API key. Start interactive Claude Code with the actor's seeded HOME and deck hooks, post an inbox task, and require its pane to show the stub's authentication error and its prompt hook to reach the deck. Both Claude modes must send the injected dummy Bearer token and OAuth beta without an API key; prints SKIP without the cluster, image, dummy Secret or stub.
#[spec("substrate/kind/005")]
#[test]
fn kind_005_claude_code_signs_in_with_a_subscription_token() {
    // Audit L2-1: dummy credentials only; never the host's Claude token.
    common::dummy_credentials_only();
    let deadline = Instant::now() + Duration::from_secs(480);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let Some(cluster) = kind_cluster() else {
        return skip_kind(
            "no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)",
        );
    };
    let Some(image) = cluster.e2e_image.clone() else {
        return skip_kind(NO_E2E_IMAGE);
    };
    let (secret, stub) = match kind_004_fixture(&cluster) {
        Ok(f) => f,
        Err(why) => return skip_kind(&why),
    };
    cluster.install_credentials(&[
        ("anthropic", format!("{secret}/anthropic")),
        ("claude-subscription", format!("{secret}/claude-token")),
        ("git:github.com", secret),
    ]);
    let log = DaemonLog::new("kind-005");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.push(cluster.deck_env());
    env.push(("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "600"));
    env.push((
        dot_agent_deck::substrate::egress::E2E_CREDENTIAL_STUB_ENV,
        stub.as_str(),
    ));
    let daemon = common::spawn_cluster_daemon_serve(&env);
    let _cleanup = cluster.cleanup_deck(&daemon.attach_socket);
    let cwd = daemon.home.clone();
    let mut set: Vec<(&str, String)> = settings(&image);
    set.push(("network.defaults", "off".to_string()));
    for (key, value) in set {
        let out = daemon.run_deck_cli(&cwd, &["substrate", "set", key, &value]);
        assert!(out.status.success(), "set {key}: {}", text(&out));
    }

    let nonce = format!("kind5-{}", std::process::id());
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let client = DaemonClient::new(daemon.attach_socket.clone());

    // Claude Code, on the subscription. The `claude -p` probe gets a home of
    // its own: the agent's home carries the deck's Claude Code hooks, whose
    // SessionStart `inbox wait` holds a session until the pane's first task
    // arrives, so the probe would never send its request. The placeholder
    // token comes from the agent's environment either way.
    let script = format!("S='{stub}'; N='{nonce}'\n")
        + r#"printf 'kind5-dummies-in-env-%s\n' "$(env | grep -c DUMMY-)"
case "$CLAUDE_CODE_OAUTH_TOKEN" in sk-ant-oat-dad-placeholder-*) printf 'kind5-oauth-placeholder\n' ;; esac
if [ -n "${ANTHROPIC_API_KEY+x}" ]; then printf 'kind5-api-key-set\n'; else printf 'kind5-api-key-unset\n'; fi
curl -s -o /dev/null -w 'kind5-bearer-%{http_code}\n' -H "Authorization: Bearer $CLAUDE_CODE_OAUTH_TOKEN" "http://api-anthropic-com.$S/$N/curl"
P="$(mktemp -d)"
HOME="$P" ANTHROPIC_BASE_URL="http://api-anthropic-com.$S/$N" timeout -k 5 60 claude -p 'say hi' </dev/null >"$HOME/kind5-claude.out" 2>&1
printf 'kind5-claude-done-%s\n' "$?"
printf 'kind5-claude-said: %s\n' "$(tail -c 300 "$HOME/kind5-claude.out" | tr -d '\r' | tr '\n' ' ')"
printf 'kind5-ready\n'
while IFS= read -r line; do sh -c "$line"; done
"#;
    let claude = kind_005_start(
        &rt,
        &cluster,
        &client,
        &daemon.attach_socket,
        "kind-005-claude",
        "claude_code",
        &script,
        "kind5-ready",
        remaining(FIRST_START),
    );
    let seen = &claude.seen;
    assert!(
        seen.contains("kind5-dummies-in-env-0"),
        "the actor holds no Secret value: {seen:?}"
    );
    assert!(
        seen.contains("kind5-oauth-placeholder"),
        "CLAUDE_CODE_OAUTH_TOKEN is the deck's placeholder: {seen:?}"
    );
    assert!(
        seen.contains("kind5-api-key-unset"),
        "Claude Code on a subscription holds no API key: {seen:?}"
    );
    assert!(
        seen.contains("kind5-bearer-401"),
        "the curl probe reached the stub: {seen:?}"
    );
    rt.block_on(client.stop_agent(&claude.id)).expect("stop");
    wait_deleted(&cluster, &claude.actor, remaining(DELETED));

    let lines = stub_log(&cluster, &nonce);
    let header = |url_part: &str, name: &str| -> Vec<Option<String>> {
        lines
            .iter()
            .filter(|l| {
                l["host"]
                    .as_str()
                    .is_some_and(|h| h.starts_with("api-anthropic-com."))
            })
            .filter(|l| l["url"].as_str().is_some_and(|u| u.contains(url_part)))
            .map(|l| l[name].as_str().map(str::to_string))
            .collect()
    };
    assert_eq!(
        header("/curl", "authorization"),
        [Some("Bearer DUMMY-CLAUDE-TOKEN-INJECTED".to_string())],
        "{lines:?}"
    );
    let bearer = header("/v1/messages", "authorization");
    assert!(
        !bearer.is_empty()
            && bearer
                .iter()
                .all(|v| v.as_deref() == Some("Bearer DUMMY-CLAUDE-TOKEN-INJECTED")),
        "claude's token: {lines:?}\nwhat the actor printed: {seen:?}"
    );
    assert!(
        header("/v1/messages", "x-api-key")
            .iter()
            .all(Option::is_none),
        "claude sent no API key: {lines:?}"
    );
    assert!(
        header("/v1/messages", "anthropic-beta")
            .iter()
            .all(|v| v.as_deref().is_some_and(|b| b.contains("oauth-2025-04-20"))),
        "claude sent its OAuth beta: {lines:?}"
    );

    // OpenCode, in the same deck, keeps the API key.
    let script = format!("S='{stub}'; N='{nonce}'\n")
        + r#"case "$ANTHROPIC_API_KEY" in sk-ant-dad-placeholder-*) printf 'kind5-key-placeholder\n' ;; esac
if [ -n "${CLAUDE_CODE_OAUTH_TOKEN+x}" ]; then printf 'kind5-oauth-set\n'; else printf 'kind5-oauth-unset\n'; fi
curl -s -o /dev/null -w 'kind5-key-%{http_code}\n' -H "x-api-key: $ANTHROPIC_API_KEY" "http://api-anthropic-com.$S/$N/opencode"
printf 'kind5-opencode-ready\n'
while IFS= read -r line; do sh -c "$line"; done
"#;
    let opencode = kind_005_start(
        &rt,
        &cluster,
        &client,
        &daemon.attach_socket,
        "kind-005-opencode",
        "open_code",
        &script,
        "kind5-opencode-ready",
        remaining(FIRST_START),
    );
    let seen = &opencode.seen;
    assert!(seen.contains("kind5-key-placeholder"), "{seen:?}");
    assert!(seen.contains("kind5-oauth-unset"), "{seen:?}");
    assert!(seen.contains("kind5-key-401"), "{seen:?}");
    rt.block_on(client.stop_agent(&opencode.id)).expect("stop");
    wait_deleted(&cluster, &opencode.actor, remaining(DELETED));
    let lines = stub_log(&cluster, &nonce);
    let key: Vec<_> = lines
        .iter()
        .filter(|l| l["url"].as_str().is_some_and(|u| u.contains("/opencode")))
        .map(|l| (l["x-api-key"].clone(), l["authorization"].clone()))
        .collect();
    assert_eq!(
        key,
        [(
            serde_json::json!("DUMMY-ANTHROPIC-INJECTED"),
            serde_json::Value::Null
        )],
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.to_string().contains("dad-placeholder")),
        "no placeholder reached the stub: {lines:?}"
    );

    // Keep the actor's seeded HOME: this is the pane's interactive agent,
    // including its seeded inbox and status hooks, rather than a nested -p
    // probe with a separate home. The stub refuses its turn without a model.
    let events = daemon.subscribe_events();
    let pane = "kind-005-interactive";
    let script = format!(
        "export ANTHROPIC_BASE_URL='http://api-anthropic-com.{stub}/{nonce}/interactive'\nexec claude --model claude-haiku-4-5-20251001 --allowedTools Bash Read Write"
    );
    let interactive = kind_005_start(
        &rt,
        &cluster,
        &client,
        &daemon.attach_socket,
        pane,
        "claude_code",
        &script,
        "Claude Code",
        remaining(FIRST_START),
    );
    assert!(
        common::wait_until_panes_settled(
            &daemon.attach_socket,
            std::slice::from_ref(&interactive.id),
            Duration::from_millis(1500),
            Duration::from_secs(8),
            remaining(Duration::from_secs(30)),
        ),
        "interactive Claude must settle at its prompt:\n{}",
        common::strip_ansi(&common::pane_snapshot_on(
            &daemon.attach_socket,
            &interactive.id
        ))
    );
    common::post_message_on(
        &daemon.attach_socket,
        pane,
        &interactive.id,
        "Reply KIND_SUBSCRIPTION_INTERACTIVE_OK and end your turn. Do not use tools.",
    )
    .expect("post a task to the interactive actor's inbox");
    assert!(
        common::wait_for_pane_text_on(
            &daemon.attach_socket,
            &interactive.id,
            "dot-agent-deck stub: not a provider",
            remaining(Duration::from_secs(60)),
        ),
        "the interactive pane must show the stub's authentication error:\n{}",
        common::strip_ansi(&common::pane_snapshot_on(
            &daemon.attach_socket,
            &interactive.id
        ))
    );
    let prompt = events.wait_for(
        |event| {
            event.pane_id.as_deref() == Some(pane)
                && event.event_type == dot_agent_deck::event::EventType::Thinking
        },
        remaining(Duration::from_secs(30)),
    );
    assert!(
        !prompt.is_unproven(),
        "the interactive actor's prompt hook must retain its pane capability"
    );
    rt.block_on(client.stop_agent(&interactive.id))
        .expect("stop");
    wait_deleted(&cluster, &interactive.actor, remaining(DELETED));

    let lines = stub_log(&cluster, &nonce);
    let requests: Vec<_> = lines
        .iter()
        .filter(|line| {
            line["url"]
                .as_str()
                .is_some_and(|url| url.contains("/interactive/v1/messages"))
        })
        .collect();
    assert!(
        !requests.is_empty(),
        "interactive Claude must make a model request to the stub: {lines:?}"
    );
    for request in requests {
        assert_eq!(
            request["authorization"].as_str(),
            Some("Bearer DUMMY-CLAUDE-TOKEN-INJECTED"),
            "interactive Claude's subscription token: {request:?}"
        );
        assert!(request["x-api-key"].is_null(), "{request:?}");
        assert!(
            request["anthropic-beta"]
                .as_str()
                .is_some_and(|beta| beta.contains("oauth-2025-04-20")),
            "interactive Claude's OAuth beta: {request:?}"
        );
    }
}

/// How long each step of a turn may take: the deck handing the task over, the
/// stub's reply coming back through the gateway, and the sleep after it.
const TURN_STEP: Duration = Duration::from_secs(90);

/// One agent's real program, in an actor of its own from the deck's image,
/// which takes its tasks by itself, against the stub's canned model replies.
struct RealAgent {
    cluster: KindCluster,
    // Before the daemon, so a failure is explained while it still answers.
    pane: &'static str,
    id: String,
    nonce: String,
    actor: String,
    events: common::EventSub,
    _cleanup: DeckCleanup,
    daemon: common::DaemonProc,
    _log: DaemonLog,
    rt: tokio::runtime::Runtime,
}

impl RealAgent {
    /// Start `command` as an agent of `kind`, given the stub's twin of `host`
    /// for this run, on a deck whose one model credential is `row`. `None`,
    /// said as a skip, without a cluster; anything else that is missing fails.
    fn start(
        pane: &'static str,
        kind: &str,
        row: (&str, &str),
        host: &str,
        command: impl Fn(&str) -> String,
    ) -> Option<Self> {
        // Dummy credentials only; never the host's own.
        common::dummy_credentials_only();
        let Some(cluster) = kind_cluster() else {
            skip_kind("no KinD Substrate cluster is configured");
            return None;
        };
        let image = cluster.e2e_image.clone().expect(NO_E2E_IMAGE);
        let (secret, stub) = kind_004_fixture(&cluster).unwrap_or_else(|why| panic!("{why}"));
        cluster.install_credentials(&[
            (row.0, format!("{secret}/{}", row.1)),
            ("git:github.com", secret),
        ]);
        let log = DaemonLog::new(pane);
        let log_env = log.env();
        let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        env.extend([
            cluster.deck_env(),
            (STUB_ENV, stub.as_str()),
            ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "840"),
            ("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "5000"),
            ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "500"),
        ]);
        let daemon = common::spawn_cluster_daemon_serve(&env);
        let _cleanup = cluster.cleanup_deck(&daemon.attach_socket);
        for (key, value) in settings(&image) {
            let set = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, &value]);
            assert!(set.status.success(), "set {key}: {}", text(&set));
        }
        let nonce = format!("{pane}-{}", std::process::id());
        let twin = dot_agent_deck::substrate::egress::stub_host(host, &stub);
        let events = daemon.subscribe_events();
        let reply = repository::approve_and_start(
            &daemon.attach_socket,
            serde_json::json!({"op":"start-agent","agent_type":kind,"rows":40,"cols":180,
                "command":command(&format!("http://{twin}/{nonce}/model")),
                "env":[["DOT_AGENT_DECK_PANE_ID",pane]],"repository":{"url":STUB_REPOSITORY}}),
        );
        assert_eq!(reply["ok"], true, "{pane} starts: {reply}");
        let actor = actor_of(&cluster, &daemon.attach_socket, pane).expect("its actor");
        Some(Self {
            pane,
            id: reply["id"].as_str().unwrap().into(),
            nonce,
            actor,
            events,
            _cleanup,
            daemon,
            _log: log,
            rt: tokio::runtime::Runtime::new().expect("runtime"),
            cluster,
        })
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::new(self.daemon.attach_socket.clone())
    }

    fn placement(&self) -> Option<dot_agent_deck::agent_pty::PlacementView> {
        let agents = self.rt.block_on(self.client().list_agents()).ok()?;
        agents.into_iter().find(|a| a.id == self.id)?.placement
    }

    fn asleep(&self) -> bool {
        use dot_agent_deck::substrate::ateapi_v1::ActorState;
        self.placement().is_some_and(|p| p.link == LinkView::Asleep)
            && self.rt.block_on(actor_state(&self.cluster, &self.actor))
                == Some(ActorState::Suspended as i32)
    }

    /// Its terminal as it reads now: a program may paint a word in pieces.
    fn screen(&self) -> String {
        let size = |n| std::num::NonZeroU16::new(n).unwrap();
        let mut screen = vt100::Parser::new(size(40), size(180), 0);
        screen.process(&common::pane_snapshot_on(
            &self.daemon.attach_socket,
            &self.id,
        ));
        screen.screen().contents()
    }

    /// Give it `task`, and wait for its request to the model, its status
    /// while it works and once the turn is over, its sleep, and `reply` in its
    /// pane.
    fn takes(&self, task: &str, reply: &str, first: bool) {
        let started = if first { FIRST_START } else { TURN_STEP };
        let since = chrono::Utc::now();
        common::post_message_on(
            &self.daemon.attach_socket,
            self.pane,
            &self.id,
            &format!("{task}: reply with one word and end your turn. Do not use tools."),
        )
        .expect("post the task");
        assert!(
            common::wait_until(started, || {
                let lines = stub_log(&self.cluster, &self.nonce);
                lines.iter().any(|l| {
                    l["tasks"]
                        .as_array()
                        .is_some_and(|tasks| tasks.iter().any(|t| t == task))
                })
            }),
            "{task} was not taken: no request to the model carries it"
        );
        use dot_agent_deck::event::EventType;
        let working = self.events.wait_for(
            |e| {
                e.pane_id.as_deref() == Some(self.pane)
                    && e.event_type == EventType::Thinking
                    && e.timestamp >= since
            },
            TURN_STEP,
        );
        assert!(!working.is_unproven(), "its report keeps its capability");
        self.events.wait_for(
            |e| {
                e.pane_id.as_deref() == Some(self.pane)
                    && e.event_type == EventType::Idle
                    && e.timestamp >= working.timestamp
            },
            TURN_STEP,
        );
        assert!(
            common::wait_until(TURN_STEP, || self.asleep()),
            "after {task} it does not fall asleep"
        );
        assert!(
            common::wait_until(TURN_STEP, || self.screen().contains(reply)),
            "the pane does not show the model's reply to {task}"
        );
    }

    /// Two tasks, the second to a sleeping agent, with `header` as the
    /// gateway injected it on each request to the model; then its deletion.
    fn takes_two_tasks(&self, header: (&str, &str)) {
        self.takes("KIND-TASK-ONE", "KIND-TURN-DONE", true);
        self.takes("KIND-TASK-TWO", "KIND-SECOND-DONE", false);
        let lines = stub_log(&self.cluster, &self.nonce);
        let model: Vec<_> = lines.iter().filter(|l| !l["tasks"].is_null()).collect();
        for line in &model {
            assert_eq!(line[header.0].as_str(), Some(header.1), "{line}");
        }
        // Each request repeats the turns before it.
        for task in ["KIND-TASK-ONE", "KIND-TASK-TWO"] {
            let turns = model.iter().filter_map(|l| l["given"][task].as_u64());
            assert_eq!(turns.max(), Some(1), "{task} is given once: {model:?}");
        }
        assert!(
            !lines
                .iter()
                .any(|l| l.to_string().contains("dad-placeholder")),
            "a placeholder reached the stub: {lines:?}"
        );
        // For the lists of `egress::background_hosts`: `--no-capture` shows it.
        eprintln!("{} blocked hosts: {:?}", self.pane, self.blocked());
        self.rt
            .block_on(self.client().stop_agent(&self.id))
            .expect("stop");
        wait_deleted(&self.cluster, &self.actor, DELETED);
    }

    /// The blocked hosts, each with whether the card leaves it out.
    fn blocked(&self) -> Vec<(String, bool)> {
        let hosts = self.placement().and_then(|p| p.blocked).unwrap_or_default();
        hosts.into_iter().map(|b| (b.host, b.background)).collect()
    }
}

impl Drop for RealAgent {
    /// What a failure needs to be understood from one run.
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let socket = &self.daemon.attach_socket;
        eprintln!("---- {}: its record ----", self.pane);
        eprintln!("{:#?}", self.placement());
        eprintln!("blocked: {:?}", self.blocked());
        eprintln!("---- its pane ----");
        eprintln!("{}", self.screen());
        let raw = common::pane_snapshot_on(socket, &self.id);
        eprintln!("---- how what it wrote starts ----");
        eprintln!("{}", raw[..raw.len().min(3000)].escape_ascii());
        eprintln!("---- and how it ends ----");
        eprintln!("{}", raw[raw.len().saturating_sub(6000)..].escape_ascii());
        eprintln!("---- its cards and mail ----");
        let status = self
            .daemon
            .run_deck_cli(&self.daemon.home, &["daemon", "status", "--json"]);
        eprintln!("{}", text(&status));
        eprintln!("---- what the stub was asked ----");
        for line in stub_log(&self.cluster, &self.nonce) {
            eprintln!("{line}");
        }
        eprintln!("---- the last requests of anyone, should its run be missing above ----");
        for line in stub_log(&self.cluster, "").iter().rev().take(15) {
            eprintln!("{line}");
        }
    }
}

/// Scenario: On the developer KinD cluster, start the image's own Claude Code from the stub's repository with a dummy key, and post it a task as it starts. It takes the task by itself, the stub's canned model reply ends its turn and shows in its pane, and its card goes from working to idle to asleep. A second task wakes it and goes the same way with a reply of its own, and each task was given to it once.
#[spec("substrate/kind/062")]
#[test]
fn kind_062_claude_code_from_the_image_takes_two_tasks() {
    let Some(claude) = RealAgent::start(
        "kind-062",
        "claude_code",
        ("anthropic", "anthropic"),
        "api.anthropic.com",
        |url| format!("ANTHROPIC_BASE_URL='{url}' claude --model claude-haiku-4-5-20251001"),
    ) else {
        return;
    };
    claude.takes_two_tasks(("x-api-key", "DUMMY-ANTHROPIC-INJECTED"));
}

/// Scenario: On the developer KinD cluster, start the image's own Codex from the stub's repository with a dummy key, and post it a task as it starts. It takes the task by itself, the stub's canned model reply ends its turn and shows in its pane, and its card goes from working to idle to asleep; a second task wakes it and goes the same way with a reply of its own, and each was given to it once. Another sandbox then runs one command in Codex's own command sandbox and the test prints what came of it.
#[spec("substrate/kind/063")]
#[test]
fn kind_063_codex_from_the_image_takes_two_tasks() {
    let Some(codex) = RealAgent::start(
        "kind-063",
        "codex",
        ("openai", "openai"),
        "api.openai.com",
        |url| format!("codex -c 'openai_base_url=\"{url}/v1\"'"),
    ) else {
        return;
    };
    codex.takes_two_tasks(("authorization", "Bearer DUMMY-OPENAI-INJECTED"));
    // Reported only: whether Codex's own sandbox works inside gVisor.
    let sandboxed = kind_005_start(
        &codex.rt,
        &codex.cluster,
        &codex.client(),
        &codex.daemon.attach_socket,
        "kind-063-sandbox",
        "codex",
        r#"codex sandbox -- sh -c 'echo kind63-ran-in-it; touch /etc/kind63' 2>&1 | head -c 3000
printf 'kind63-done\n'
while IFS= read -r line; do sh -c "$line"; done"#,
        "kind63-done",
        FIRST_START,
    );
    eprintln!(
        "REPORT: codex's command sandbox inside gVisor:\n{}",
        common::strip_ansi(sandboxed.seen.as_bytes())
    );
    codex
        .rt
        .block_on(codex.client().stop_agent(&sandboxed.id))
        .expect("stop");
    wait_deleted(&codex.cluster, &sandboxed.actor, DELETED);
}

/// Scenario: On the developer KinD cluster, start the image's own OpenCode from the stub's repository with a dummy key, and post it a task as it starts. It takes the task by itself, the stub's canned model reply ends its turn and shows in its pane, and its card goes from working to idle to asleep. A second task wakes it and goes the same way with a reply of its own, and each task was given to it once.
#[spec("substrate/kind/064")]
#[test]
fn kind_064_opencode_from_the_image_takes_two_tasks() {
    let Some(opencode) = RealAgent::start(
        "kind-064",
        "open_code",
        ("anthropic", "anthropic"),
        "api.anthropic.com",
        |url| {
            let config = serde_json::json!({"model":"anthropic/claude-haiku-4-5",
                "providers":{"anthropic":{"settings":{"baseURL":format!("{url}/v1")}}}});
            format!("OPENCODE_CONFIG_CONTENT='{config}' opencode")
        },
    ) else {
        return;
    };
    opencode.takes_two_tasks(("x-api-key", "DUMMY-ANTHROPIC-INJECTED"));
}

/// Scenario: On the developer KinD cluster, start the image's own Pi from the stub's repository with a dummy key, and post it a task as it starts. It takes the task by itself, the stub's canned model reply ends its turn and shows in its pane, and its card goes from working to idle to asleep. A second task wakes it and goes the same way with a reply of its own, and each task was given to it once.
#[spec("substrate/kind/065")]
#[test]
fn kind_065_pi_from_the_image_takes_two_tasks() {
    let Some(pi) = RealAgent::start(
        "kind-065",
        "pi",
        ("anthropic", "anthropic"),
        "api.anthropic.com",
        |url| {
            // Pi takes another endpoint from this file alone.
            let models = serde_json::json!({"providers":{"anthropic":{"baseUrl":url}}});
            let script = format!(
                "printf %s '{models}' >\"$HOME/.pi/agent/models.json\" && exec pi --provider anthropic --model claude-haiku-4-5"
            );
            format!("env sh -c {}", shlex::try_quote(&script).unwrap())
        },
    ) else {
        return;
    };
    pi.takes_two_tasks(("x-api-key", "DUMMY-ANTHROPIC-INJECTED"));
}

/// Scenario: On the developer KinD cluster, start the e2e image's own Antigravity from the stub's repository with a dummy Gemini key from a `custom` credential, and post it a task as it starts. It takes the task by itself, the stub's canned model reply ends its turn and shows in its pane, and its card goes from working to idle to asleep. A second task wakes it and goes the same way with a reply of its own, and each task was given to it once.
#[spec("substrate/kind/066")]
#[test]
fn kind_066_antigravity_from_the_image_takes_two_tasks() {
    let Some(agy) = RealAgent::start(
        "kind-066",
        "antigravity",
        (
            "custom:generativelanguage.googleapis.com",
            "gemini,env=GEMINI_API_KEY,header=x-goog-api-key,prefix=",
        ),
        "generativelanguage.googleapis.com",
        |url| format!("GOOGLE_GEMINI_BASE_URL='{url}' agy"),
    ) else {
        return;
    };
    agy.takes_two_tasks(("x-goog-api-key", "DUMMY-GEMINI-INJECTED"));
}

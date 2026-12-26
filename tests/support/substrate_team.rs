//! Team fixtures that use each role's actual CLI and terminal, on a cluster deck.
#![allow(dead_code)] // each test binary uses its own part

use crate::{common, directory};
use dot_agent_deck::daemon_protocol::AttachRequest;
use serde_json::{Value, json};
use std::time::Duration;

pub const LIMIT: Duration = Duration::from_secs(30);

pub fn shell_command() -> String {
    let script = r#"stty -echo
printf 'TEAM-READY:%s\n' "$DOT_AGENT_DECK_AGENT_ID"
while IFS= read -r line; do eval "$line"; done"#;
    format!("exec sh -c {}", shlex::try_quote(script).unwrap())
}

/// The team's name.
pub const NAME: &str = "substrate-team";

pub fn project_file(worker: &str, clear: bool) -> String {
    format!(
        "[[orchestrations]]\nname='{NAME}'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nagent='claude'\nclear={clear}\ncommand={}\n",
        toml::Value::String(shell_command()),
        toml::Value::String(worker.into())
    )
}

pub fn configure(deck: &common::TuiDeck, worker: &str, clear: bool) {
    let file = deck.workdir().join(".dot-agent-deck.toml");
    std::fs::write(file, project_file(worker, clear)).unwrap();
}

pub fn request(deck: &common::TuiDeck, value: Value) -> Value {
    let req: AttachRequest = serde_json::from_value(value).unwrap();
    let reply = common::attach_request_on(deck.attach_socket_path(), &req).unwrap();
    assert!(reply.ok, "team request refused: {reply:?}");
    serde_json::to_value(reply).unwrap()
}

/// The start of `role`, from the folder its team's project file is in.
fn body(deck: &common::TuiDeck, role: &str, command: &str) -> Value {
    json!({"op":"start-agent", "command":command,
        "cwd":deck.workdir(),"display_name":role,"agent_type":"claude_code",
        "rows":50,"cols":220,"env":[["DOT_AGENT_DECK_PANE_ID",role]],
        "tab_membership":{"kind":"orchestration","name":NAME,
            "role_index":if role == "orchestrator" {0} else {1},
            "role_name":role,"is_start_role":role == "orchestrator",
            "orchestration_id":"substrate-team-instance","orchestration_cwd":deck.workdir()}
    })
}

pub fn start(deck: &common::TuiDeck, role: &str, command: &str) -> String {
    let reply = directory::start(deck.attach_socket_path(), body(deck, role, command));
    assert_eq!(reply["ok"], true, "{role}: {reply}");
    reply["id"].as_str().unwrap().into()
}

/// Start `role` of the run `prepared` from `repository`.
pub fn start_prepared(
    deck: &common::TuiDeck,
    role: &str,
    repository: &Value,
    prepared: &Value,
) -> String {
    let mut body = body(deck, role, "");
    let fields = body.as_object_mut().unwrap();
    // The deck fills in what a role of the repository's runs.
    for filled in ["command", "cwd", "display_name", "agent_type"] {
        fields.remove(filled);
    }
    let mut from = repository.clone();
    from["prepared"] = prepared["prepared"].clone();
    fields.insert("repository".into(), from);
    fields["tab_membership"]["orchestration_cwd"] = prepared["project_dir"].clone();
    request(deck, body)["id"].as_str().unwrap().into()
}

pub fn records(deck: &common::TuiDeck) -> Vec<Value> {
    request(deck, json!({"op":"list-agents"}))["agent_records"]
        .as_array()
        .unwrap()
        .clone()
}

pub fn role(deck: &common::TuiDeck, name: &str) -> Value {
    records(deck)
        .into_iter()
        .find(|r| r["pane_id_env"] == name)
        .unwrap_or_else(|| panic!("role {name} must be listed"))
}

pub fn messages(deck: &common::TuiDeck, pane: &str) -> Vec<Value> {
    request(
        deck,
        json!({"op":"list-inbox","pane_id":pane,"bodies":true}),
    )["inbox_messages"]
        .as_array()
        .unwrap()
        .clone()
}

/// Type `line` into a team shell ([`shell_command`]) and keep the attach open,
/// reading it, until the shell has taken the line. The shell runs a
/// `printf` of a mark unique to this call before `line`, so the mark in its
/// output means it read the line. The line is written once and never
/// retried: a lost line fails here instead of being typed twice.
///
/// The connection is held because the daemon reads an attach's input only
/// after replaying the pane's history to it. An attach dropped straight
/// after its write loses the line once that replay is large enough to fail
/// on the closed connection (substrate/kind/002).
pub fn type_line(deck: &common::TuiDeck, id: &str, line: &str) {
    static TYPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = TYPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // The format and its argument are apart in the typed text, so the mark
    // appears whole only in what the shell prints.
    let typed = format!("printf 'TEAM-TOOK-%s\\n' '{n:05}'; {line}");
    type_input_until(deck, id, &typed, &format!("TEAM-TOOK-{n:05}"), LIMIT);
}

/// Write `input` and a line break to an agent's terminal once, and keep the
/// attach open, reading it, until the agent's output shows `until`. For
/// input that is not a shell command, such as the line a gate reads before
/// it starts an agent; [`type_line`] says why the attach is held.
pub fn type_input_until(
    deck: &common::TuiDeck,
    id: &str,
    input: &str,
    until: &str,
    limit: Duration,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let client =
            dot_agent_deck::daemon_client::DaemonClient::new(deck.attach_socket_path().into());
        let mut attached = client.attach(id).await.unwrap();
        attached
            .write_input(format!("{input}\n").as_bytes())
            .await
            .unwrap();
        let mut seen = String::new();
        let read = tokio::time::timeout(limit, async {
            while !seen.contains(until) {
                match attached.next_output().await {
                    Ok(Some(bytes)) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    other => return Err(format!("{other:?}")),
                }
            }
            Ok(())
        })
        .await;
        match read {
            Ok(Ok(())) => {}
            Ok(Err(end)) => panic!(
                "pane {id} ended before showing {until:?} for {input:?}: {end}; last output {:?}",
                tail(&seen)
            ),
            Err(_) => panic!(
                "pane {id} did not show {until:?} for {input:?} within {limit:?}; last output {:?}",
                tail(&seen)
            ),
        }
    });
}

/// The end of a pane's output, for a failure message.
fn tail(text: &str) -> &str {
    let start = text.len().saturating_sub(2000);
    let start = (start..=text.len())
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(text.len());
    &text[start..]
}

pub fn wait_output(deck: &common::TuiDeck, id: &str, text: &str, limit: Duration) {
    assert!(
        common::wait_until(limit, || {
            String::from_utf8_lossy(&common::pane_snapshot_on(deck.attach_socket_path(), id))
                .contains(text)
        }),
        "pane must show {text:?}:\n{}",
        String::from_utf8_lossy(&common::pane_snapshot_on(deck.attach_socket_path(), id))
    );
}

pub fn idle(deck: &common::TuiDeck, id: &str) {
    type_line(
        deck,
        id,
        r#"printf '{"hook_event_name":"Stop","session_id":"team-%s","cwd":"%s","last_assistant_message":"team-idle"}' "$DOT_AGENT_DECK_AGENT_ID" "$PWD" | "$DOT_AGENT_DECK_EXE" hook --agent claude-code; printf 'TEAM-IDLE\n'"#,
    );
    wait_output(deck, id, "TEAM-IDLE", LIMIT);
}

/// Select `role`'s card, and wait until it and its pane say Substrate and the
/// pane shows `visible`.
pub fn badge(deck: &common::TuiDeck, role: &str, visible: &str) {
    let needle = format!("· {role}");
    let (col, row) = deck.wait_for_in_grid(&needle);
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_predicate_within(LIMIT, |grid| {
            grid.lines()
                .find(|line| line.contains(&needle))
                .is_some_and(|line| {
                    line.chars()
                        .take(74)
                        .collect::<String>()
                        .contains("Substrate")
                })
                && common::role_pane_border_title(grid, role)
                    .is_some_and(|title| title.contains("Substrate"))
                && common::role_pane_column(grid, role).is_some_and(|pane| pane.contains(visible))
        }),
        "{role} card and pane say Substrate, with {visible:?}:\n{}",
        deck.snapshot_grid()
    );
}

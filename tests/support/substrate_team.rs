//! Mixed-team fixtures that use each role's actual CLI and terminal.

use crate::common;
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

pub fn configure(deck: &common::TuiDeck, worker: &str, clear: bool) {
    std::fs::write(deck.workdir().join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname='substrate-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\nclear=false\nruns_in='local'\ncommand={}\n[[orchestrations.roles]]\nname='worker'\nagent='claude'\nclear={clear}\nruns_in='substrate'\ncommand={}\n",
        toml::Value::String(shell_command()), toml::Value::String(worker.into())
    )).unwrap();
    deck.approve_project_trust(deck.workdir());
}

pub fn request(deck: &common::TuiDeck, value: Value) -> Value {
    let req: AttachRequest = serde_json::from_value(value).unwrap();
    let reply = common::attach_request_on(deck.attach_socket_path(), &req).unwrap();
    assert!(reply.ok, "team request refused: {reply:?}");
    serde_json::to_value(reply).unwrap()
}

pub fn start(deck: &common::TuiDeck, role: &str, command: &str) -> String {
    request(
        deck,
        json!({"op":"start-agent", "command":command,
            "cwd":deck.workdir(),"display_name":role,"agent_type":"claude_code",
            "rows":50,"cols":220,"env":[["DOT_AGENT_DECK_PANE_ID",role]],
            "tab_membership":{"kind":"orchestration","name":"substrate-team",
                "role_index":if role == "orchestrator" {0} else {1},
                "role_name":role,"is_start_role":role == "orchestrator",
                "orchestration_id":"substrate-team-instance","orchestration_cwd":deck.workdir()}
        }),
    )["id"]
        .as_str()
        .unwrap()
        .into()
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

pub fn type_line(deck: &common::TuiDeck, id: &str, line: &str) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let client =
            dot_agent_deck::daemon_client::DaemonClient::new(deck.attach_socket_path().into());
        let mut attached = client.attach(id).await.unwrap();
        attached
            .write_input(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    });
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

pub fn badge(deck: &common::TuiDeck, role: &str, remote: bool, visible: &str) {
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
                        == remote
                })
                && common::role_pane_border_title(grid, role)
                    .is_some_and(|title| title.contains("Substrate") == remote)
                && common::role_pane_column(grid, role).is_some_and(|pane| pane.contains(visible))
        }),
        "{role} card and pane placement (Substrate={remote}) and {visible:?}:\n{}",
        deck.snapshot_grid()
    );
}

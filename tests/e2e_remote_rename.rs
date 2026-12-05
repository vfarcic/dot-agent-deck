#![cfg(feature = "e2e")]

//! A rename made by another client of the deck (the desktop app, or any
//! client sending `SetAgentLabel`) reaches a TUI that is already attached:
//! the card is retitled and the saved workspace follows it. The panes run
//! `sleep 600`; no agent and no credential.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::daemon_client::DaemonClient;
use spec::spec;

/// Create a plain dashboard pane running `command` through the new-pane flow,
/// as `e2e_session_save`'s `spawn_plain_pane` does.
fn spawn_plain_pane(deck: &TuiDeck, command: &str) {
    deck.send_keys(b"\x04"); // Ctrl+D toggles between PaneInput and Normal
    deck.send_keys(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // Space → confirm current dir → new-pane form
    deck.wait_for_string("No mode");
    deck.send_keys(b"\r"); // Mode → Name
    deck.send_keys(b"\r"); // Name (default) → Command
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r"); // submit
    deck.wait_for_string("[Command Mode Ctrl+D]");
}

/// Scenario: Start the TUI with its saved workspace redirected to a test-owned file and open a plain pane running `sleep 600`. Another client of the same deck renames that pane's agent through the daemon, as the desktop app's Rename does. The TUI's card shows the new name without any key being pressed, and the saved workspace holds the pane under that name.
#[spec("dashboard/rename/003")]
#[test]
fn rename_003_a_rename_from_another_client_retitles_the_card_and_is_saved() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");
    spawn_plain_pane(&deck, "sleep 600");
    deck.send_keys(b"\x04"); // back to the dashboard
    deck.wait_for_string("1 agent(s)");

    // Another client: list the deck's agents and relabel the one there is,
    // keeping its folder, as the desktop app's Rename does.
    let renamed = "renamed-elsewhere";
    let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let records = client.list_agents().await.expect("list the deck's agents");
        assert_eq!(records.len(), 1, "one pane was opened: {records:?}");
        let record = &records[0];
        client
            .set_agent_label(&record.id, Some(renamed.to_owned()), record.cwd.clone())
            .await
            .expect("relabel the agent through the daemon");
    });

    assert!(
        deck.wait_for_grid_string_within(renamed, Duration::from_secs(10)),
        "the attached TUI's card must show the name another client gave it"
    );
    assert!(
        common::wait_for_file_substr_count(
            &session_file,
            &format!("name = \"{renamed}\""),
            1,
            Duration::from_secs(10),
        ),
        "the saved workspace must hold the pane under the name another client gave it; \
         session.toml:\n{}",
        std::fs::read_to_string(&session_file).unwrap_or_default()
    );
}

/// Scenario: Start the TUI, then have another client of the same deck start a plain `sleep 600` agent under a name, as the desktop app's New agent does, so the TUI shows its card without ever opening its terminal. That client renames the agent and then clears the name; with no key pressed and the card never focused, the TUI's card shows the new name, and after the clear it no longer shows either name.
#[spec("dashboard/rename/005")]
#[test]
fn rename_005_a_rename_from_another_client_retitles_a_card_this_tui_never_opened() {
    use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
    use dot_agent_deck::daemon_client::StartAgentOptions;

    let deck = TuiDeck::builder().launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");
    let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cwd = Some(
        deck.workdir()
            .to_str()
            .expect("workdir is UTF-8")
            .to_string(),
    );
    let (initial, renamed) = ("elsewhere-initial-label", "elsewhere-renamed-label");
    let id = runtime
        .block_on(client.start_agent(StartAgentOptions {
            command: Some("sleep 600".into()),
            cwd: cwd.clone(),
            display_name: Some(initial.into()),
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), "elsewhere-card".into())],
            tab_membership: None,
            agent_type: None,
            seed: None,
        }))
        .expect("start an agent from another client");
    assert!(
        deck.wait_for_grid_string_within(initial, Duration::from_secs(10)),
        "the other client's agent must reach the dashboard as a card:\n{}",
        deck.snapshot_grid()
    );

    runtime
        .block_on(client.set_agent_label(&id, Some(renamed.into()), cwd.clone()))
        .expect("relabel the agent through the daemon");
    assert!(
        deck.wait_for_grid_string_within(renamed, Duration::from_secs(10)),
        "a card this TUI never opened must take the name another client gave it:\n{}",
        deck.snapshot_grid()
    );

    runtime
        .block_on(client.set_agent_label(&id, None, cwd))
        .expect("clear the agent's name through the daemon");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(10), |grid| {
            !grid.contains(renamed) && !grid.contains(initial)
        }),
        "a cleared name must take the card back to its default name:\n{}",
        deck.snapshot_grid()
    );
}

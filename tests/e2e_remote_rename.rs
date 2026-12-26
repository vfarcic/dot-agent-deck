#![cfg(feature = "e2e")]

//! A rename made by another client of the deck (the desktop app, or any
//! client sending `SetAgentLabel`) reaches a TUI that is already attached:
//! the card is retitled and the saved workspace follows it. A name cleared,
//! there or in the TUI itself, is saved cleared, and a label looked up before
//! its pane was reattached to a successor does not rename the successor's
//! pane. The panes run `sleep 600`; no agent and no credential.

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
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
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
            repository: None,
            size: None,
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

/// Open a plain dashboard pane named `name` running `sleep 600`, return to the
/// dashboard and wait for its card under that name and for the saved workspace
/// to hold it under that name.
fn open_named_pane(deck: &TuiDeck, session_file: &std::path::Path, name: &str) {
    deck.send_keys(b"\x04"); // Ctrl+D toggles between PaneInput and Normal
    deck.send_keys(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // Space → confirm current dir → new-pane form
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\r"); // Mode → Name
    deck.send_keys(&[0x7f; 64]); // Backspace past the default name (the folder's)
    deck.send_keys(name.as_bytes());
    deck.send_keys(b"\r"); // Name → Command
    deck.send_keys(b"sleep 600\r"); // submit
    deck.wait_for_string("[Command Mode Ctrl+D]");
    deck.send_keys(b"\x04"); // back to the dashboard
    deck.wait_for_string("1 agent(s)");
    assert!(
        deck.wait_for_grid_string_within(name, Duration::from_secs(10)),
        "the card must show the name it was opened under:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_for_file_substr_count(
            session_file,
            &format!("name = \"{name}\""),
            1,
            Duration::from_secs(10),
        ),
        "the saved workspace must hold the pane under its name; session.toml:\n{}",
        std::fs::read_to_string(session_file).unwrap_or_default()
    );
}

/// Wait until the saved workspace holds its one pane with no name and no
/// longer holds `gone` anywhere.
fn assert_saved_without_name(session_file: &std::path::Path, gone: &[&str]) {
    let saved_cleared = || {
        let saved = std::fs::read_to_string(session_file).unwrap_or_default();
        saved.contains("name = \"\"") && !gone.iter().any(|name| saved.contains(name))
    };
    assert!(
        common::wait_until(Duration::from_secs(10), saved_cleared),
        "a cleared name must be saved as no name, not as the name the pane had \
         before; session.toml:\n{}",
        std::fs::read_to_string(session_file).unwrap_or_default()
    );
}

/// Scenario: Start the TUI with its saved workspace redirected to a test-owned file and open a plain `sleep 600` pane named `person-name`. Another client of the same deck renames the agent to `remote-name`, which the card shows and the saved workspace holds, and then clears the name. The card shows neither name, and the saved workspace holds the pane with no name, so a later restore does not bring either name back.
#[spec("dashboard/rename/006")]
#[test]
fn rename_006_a_name_another_client_clears_is_saved_cleared() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");
    open_named_pane(&deck, &session_file, "person-name");

    let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let record = runtime.block_on(async {
        let mut records = client.list_agents().await.expect("list the deck's agents");
        assert_eq!(records.len(), 1, "one pane was opened: {records:?}");
        records.pop().unwrap()
    });
    runtime
        .block_on(client.set_agent_label(
            &record.id,
            Some("remote-name".into()),
            record.cwd.clone(),
        ))
        .expect("relabel the agent through the daemon");
    assert!(
        deck.wait_for_grid_string_within("remote-name", Duration::from_secs(10)),
        "the card must show the name another client gave it:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_for_file_substr_count(
            &session_file,
            "name = \"remote-name\"",
            1,
            Duration::from_secs(10),
        ),
        "the saved workspace must hold the new name; session.toml:\n{}",
        std::fs::read_to_string(&session_file).unwrap_or_default()
    );

    runtime
        .block_on(client.set_agent_label(&record.id, None, record.cwd.clone()))
        .expect("clear the agent's name through the daemon");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(10), |grid| {
            !grid.contains("person-name") && !grid.contains("remote-name")
        }),
        "a cleared name must take the card back to its default name:\n{}",
        deck.snapshot_grid()
    );
    assert_saved_without_name(&session_file, &["person-name", "remote-name"]);
}

/// Scenario: Start the TUI with its saved workspace redirected to a test-owned file and open a plain `sleep 600` pane named `person-name`, which the saved workspace holds. On the dashboard, select the card, press `r`, empty the rename field and press Enter. The card no longer shows the name, and the saved workspace holds the pane with no name, so a later restore does not bring the old name back.
#[spec("dashboard/rename/007")]
#[test]
fn rename_007_a_name_cleared_here_is_saved_cleared() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");
    open_named_pane(&deck, &session_file, "person-name");

    deck.send_keys(b"j"); // arm the selection
    deck.wait_for_string("\u{25b8}"); // ▸ — a card is highlighted
    deck.send_keys(b"r");
    deck.wait_for_string("Rename:");
    deck.send_keys(&[0x7f; 24]); // Backspace past the whole name
    deck.send_keys(b"\r");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(10), |grid| {
            !grid.contains("person-name")
        }),
        "a cleared name must take the card back to its default name:\n{}",
        deck.snapshot_grid()
    );
    assert_saved_without_name(&session_file, &["person-name"]);
}

/// Scenario: Start the TUI and its sandbox daemon, then open a pane through a second embedded pane controller on the same deck, as the TUI's own controller does. A label for that pane's agent is looked up, the agent is stopped and a successor is started on the same pane id, and the controller's own IO worker reattaches the pane to the successor. Committing the label looked up before the reattach is refused, and the pane keeps the name it had.
#[spec("dashboard/rename/008")]
#[test]
fn rename_008_a_label_looked_up_before_a_reattach_does_not_rename_the_successor() {
    use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
    use dot_agent_deck::daemon_client::StartAgentOptions;
    use dot_agent_deck::embedded_pane::{DaemonRename, EmbeddedPaneController};
    use dot_agent_deck::event::AgentLabelUpdate;
    use dot_agent_deck::pane::PaneController;

    let deck = TuiDeck::builder().launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let controller = EmbeddedPaneController::new(
        deck.attach_socket_path().to_path_buf(),
        runtime.handle().clone(),
    )
    .with_protocol_gate();
    let pane = controller
        .create_pane(
            Some("printf old-agent-ready; sleep 600"),
            Some(deck.workdir().to_str().expect("workdir is UTF-8")),
        )
        .expect("the pane opens");
    let client = DaemonClient::new(deck.attach_socket_path().to_path_buf()).with_protocol_gate();
    let listing = runtime
        .block_on(client.list_agents_detailed())
        .expect("the deck lists its agents");
    let old = listing
        .records
        .iter()
        .find(|r| r.pane_id_env.as_deref() == Some(pane.as_str()))
        .expect("the pane's agent is listed")
        .clone();
    let process = listing.incarnation.expect("the deck names its process");
    let label = AgentLabelUpdate {
        agent_id: old.id.clone(),
        pane_id: Some(pane.clone()),
        display_name: Some("old-stale-label".into()),
    };
    let found = controller
        .daemon_label_pane(&label, &process)
        .expect("the label's agent is attached here");
    assert!(common::wait_until(Duration::from_secs(5), || {
        controller.get_screen(&pane).is_some_and(|screen| {
            screen
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains("old-agent-ready")
        })
    }));

    runtime
        .block_on(client.stop_agent(&old.id))
        .expect("the old agent stops");
    let successor = runtime
        .block_on(client.start_agent(StartAgentOptions {
            repository: None,
            size: None,
            command: Some("printf successor-ready; sleep 600".into()),
            cwd: old.cwd.clone(),
            display_name: Some("successor-name".into()),
            rows: 24,
            cols: 80,
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), pane.clone())],
            tab_membership: None,
            agent_type: None,
            seed: None,
        }))
        .expect("the successor starts on the same pane id");
    let own_label = AgentLabelUpdate {
        agent_id: successor.clone(),
        pane_id: Some(pane.clone()),
        display_name: Some("successor-name".into()),
    };
    let reattached = common::wait_until(Duration::from_secs(10), || {
        controller.daemon_label_pane(&own_label, &process).is_some()
    });
    let title = |controller: &EmbeddedPaneController| {
        controller
            .list_panes()
            .expect("panes")
            .into_iter()
            .find(|p| p.pane_id == pane)
            .map(|p| p.title)
    };
    let before = title(&controller);
    let outcome =
        controller.rename_from_daemon(&found, &label, &process, label.display_name.as_deref());
    let after = title(&controller);
    controller.detach_all_streams();
    let _ = runtime.block_on(client.stop_agent(&successor));

    assert!(
        reattached,
        "the controller's IO worker did not reattach to the successor"
    );
    assert_eq!(
        outcome,
        DaemonRename::Refused,
        "the stale label's rename is refused"
    );
    assert_eq!(
        after, before,
        "a label looked up before the reattach retitled the successor's pane"
    );
}

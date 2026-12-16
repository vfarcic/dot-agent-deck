#![cfg(feature = "e2e")]

//! Synthetic PTY coverage of the daemon-owned Substrate connection form.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

fn row<'a>(grid: &'a str, key: &str) -> &'a str {
    grid.lines()
        .find(|line| line.split_whitespace().any(|word| word == key))
        .unwrap_or_else(|| panic!("the form must show the {key} row:\n{grid}"))
}

fn select_setting(deck: &TuiDeck, key: &str) {
    // The form fits in this PTY; allow a screenful of moves to find the label.
    for _ in 0..deck.snapshot_grid().lines().count() {
        let grid = deck.snapshot_grid();
        if row(&grid, key).contains('›') {
            return;
        }
        let selected = grid
            .lines()
            .find(|line| line.contains('›'))
            .unwrap_or_else(|| panic!("the form must show a selected setting:\n{grid}"));
        deck.send_keys(b"\x1b[B");
        deck.wait_until_grid("Down moves the selected setting", |grid| {
            !grid.lines().any(|line| line == selected)
        });
    }
    panic!("did not select {key}:\n{}", deck.snapshot_grid());
}

fn says_set(line: &str) -> bool {
    line.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "set")
}

fn settings(deck: &TuiDeck) -> serde_json::Value {
    let output = deck.run_deck_cli(deck.workdir(), &["substrate", "show", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("daemon settings JSON")
}

/// Scenario: Open Substrate connection from an empty dashboard, select settings by their visible labels, save an image pinned by digest, cancel an edit, and try a tag-only image and an invalid memory size. The form shows why the tag-only image was refused and preserves the saved value. Test the connection to see missing settings, a missing kubeconfig path with a remedy, skipped dependent pieces and router-scope information, then close the form and verify that the daemon saved only the accepted image.
#[spec("substrate/tui/001")]
#[test]
fn tui_001_substrate_form_edits_checks_and_returns_to_dashboard() {
    let deck = TuiDeck::builder()
        .with_pty_size(180, 55)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    // Control: the daemon is reachable and starts with no required settings.
    let initial = settings(&deck);
    let file = initial["file"].as_str().expect("daemon settings path");
    for key in ["control_api", "router", "image"] {
        let entry = initial["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == key)
            .unwrap();
        assert_eq!(entry["source"], "unset", "{initial:#}");
    }

    // Comma is free on the dashboard; the desktop Settings rail currently
    // has no keyboard chord to conflict with this command-mode shortcut.
    deck.send_keys(b",");
    deck.wait_for_string("Substrate connection");
    deck.wait_for_string("size.disk");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains(file),
        "show the daemon's settings path:\n{grid}"
    );
    for key in [
        "control_api",
        "router",
        "kubeconfig",
        "context",
        "token_file",
        "atespace",
        "image",
        "size.cpu",
        "size.memory",
        "size.disk",
    ] {
        let _ = row(&grid, key);
    }
    for key in ["control_api", "router", "image"] {
        let line = row(&grid, key);
        assert!(
            line.contains("unset") && line.contains("required"),
            "{key} must visibly say unset and required:\n{grid}"
        );
    }
    assert!(
        row(&grid, "size.memory").contains("4Gi") && row(&grid, "size.memory").contains("default"),
        "{grid}"
    );

    select_setting(&deck, "image");
    let pinned_image = concat!(
        "registry.example.test/agent:tui@sha256:",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    );
    let visible_image = "registry.example.test/agent:tui@sha256:";
    deck.send_keys(format!("\r{pinned_image}\r").as_bytes());
    deck.wait_until_grid("saved image is shown as set", |grid| {
        grid.lines()
            .any(|line| line.contains("image") && line.contains(visible_image) && says_set(line))
    });
    // Escape while editing cancels, keeping the form open and the old value.
    deck.send_keys(b"\r\x15cancelled-image\x1b");
    deck.wait_until_grid("cancel returns to the form", |grid| {
        grid.contains("Substrate connection")
            && !grid.contains("cancelled-image")
            && row(grid, "image").contains(visible_image)
    });
    assert_eq!(
        settings(&deck)["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == "image")
            .unwrap()["value"],
        pinned_image
    );

    // A tag alone must visibly explain the digest rule and keep the saved image.
    let before_refusal = std::fs::read_to_string(file).unwrap();
    let saved_settings = settings(&deck);
    deck.send_keys(b"\r\x15registry.example.test/agent:tag-only\r");
    deck.wait_until_grid("tag-only image is refused with pinning guidance", |grid| {
        grid.contains("image was not saved:")
            && grid.contains("is not pinned by digest")
            && grid.contains("@sha256:<digest>")
            && grid.contains("docker buildx imagetools inspect")
    });
    assert_eq!(settings(&deck), saved_settings);
    assert_eq!(std::fs::read_to_string(file).unwrap(), before_refusal);
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("image was not saved:");
    let grid = deck.snapshot_grid();
    assert!(
        row(&grid, "image").contains(visible_image) && says_set(row(&grid, "image")),
        "the refused edit must preserve the saved image row:\n{grid}"
    );

    select_setting(&deck, "size.memory");
    // Ctrl+u clears the inline buffer.
    deck.send_keys(b"\r\x15lots\r");
    let refusal = dot_agent_deck::substrate::settings::validate_value("size.memory", "lots")
        .expect_err("fixture is invalid");
    deck.wait_for_string(&refusal);
    // MD1 fix round 3: the deck's reason never repeats the value, and the
    // open edit still shows what was typed.
    assert!(!refusal.contains("lots"), "{refusal}");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("lots"),
        "the typed value stays in the edit:\n{grid}"
    );
    let current = settings(&deck);
    let memory = current["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "size.memory")
        .unwrap();
    assert_eq!(memory["value"], "4Gi", "{current:#}");
    assert_eq!(memory["source"], "default", "{current:#}");
    // Escape dismisses the refused edit, and t tests the connection.
    deck.send_keys(b"\x1b");
    deck.wait_for_absence(&refusal);
    deck.send_keys(b"t");
    deck.wait_for_string("The deck cannot use Substrate yet:");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("[FAIL] Settings: Not set: control_api, router."),
        "{grid}"
    );
    assert!(
        grid.contains("Set each one with"),
        "the remedy must be visible:\n{grid}"
    );
    let missing_path = deck.home_dir().join(".kube/config");
    for expected in [
        "[FAIL] Kubeconfig: there is no kubeconfig at",
        missing_path.to_str().unwrap(),
        "dot-agent-deck substrate set kubeconfig",
    ] {
        assert!(grid.contains(expected), "missing {expected:?}:\n{grid}");
    }
    for label in [
        "Cluster",
        "Control API",
        "Atespace",
        "Router identity",
        "Router",
    ] {
        assert!(
            grid.lines()
                .any(|line| line.contains("[skip]") && line.contains(&format!("{label}:"))),
            "{label} must be skipped:\n{grid}"
        );
    }
    assert!(grid.contains("[note] Router identity's reach:"), "{grid}");

    let stored = std::fs::read_to_string(file).expect("daemon wrote substrate.toml");
    let parsed = dot_agent_deck::substrate::settings::parse(&stored).unwrap();
    assert_eq!(parsed.image.as_deref(), Some(pinned_image));
    assert_eq!(parsed.size.memory, None);
    assert!(
        !stored.contains("cancelled-image") && !stored.contains("lots"),
        "{stored}"
    );
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Substrate connection");
    deck.wait_for_string("No active agents");
    // The entry is discoverable in dashboard help, even on a narrow footer.
    deck.send_keys(b"?");
    deck.wait_until_grid("help names the Substrate shortcut", |grid| {
        grid.lines()
            .any(|line| line.contains("Substrate") && line.contains(','))
    });
}

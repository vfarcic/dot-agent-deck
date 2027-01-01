#![cfg(feature = "e2e")]

//! Synthetic PTY coverage of the daemon-owned Substrate connection form, on a
//! deck whose cluster does not answer.

dot_agent_deck_test_harness::link!();

#[path = "../src/substrate/cluster_deck_files.rs"]
mod cluster_deck_files;

use common::TuiDeck;
use spec::spec;

/// Wait until the form is drawn with each of `rows`, a setting's name and
/// what its row says, and its last line, the hint. All of it together: a
/// frame reaches the screen in pieces, so one line is no sign that the rest
/// is drawn.
fn wait_for_form(deck: &TuiDeck, rows: &[(&str, &[&str])]) {
    deck.wait_until_grid(&format!("the whole form, with {rows:?}"), |grid| {
        ["Substrate connection", "t test the connection", "Esc close"]
            .iter()
            .all(|shown| grid.contains(shown))
            && rows.iter().all(|(key, says)| {
                row(grid, key).is_some_and(|line| says.iter().all(|text| line.contains(text)))
            })
    });
}

/// `key`'s row of the form, once it is drawn.
fn row<'a>(grid: &'a str, key: &str) -> Option<&'a str> {
    grid.lines()
        .find(|line| line.split_whitespace().any(|word| word == key))
}

/// Move the form's selection down from the setting `from`, selected now, to
/// `to`. Each step waits for the next setting by name: the form is centred,
/// so a longer description moves every row, and until a frame has arrived
/// whole the mark can stand beside another row's name.
fn select_setting(deck: &TuiDeck, from: &str, to: &str) {
    let settings = settings(deck);
    let keys: Vec<&str> = settings["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["key"].as_str().unwrap())
        .collect();
    let at = |key: &str| keys.iter().position(|k| *k == key).expect("a setting");
    for (step, key) in keys[at(from)..=at(to)].iter().enumerate() {
        if step > 0 {
            deck.send_keys(b"\x1b[B");
        }
        deck.wait_until_grid(&format!("{key} is selected"), |grid| {
            row(grid, key).is_some_and(|line| line.contains(&format!("› {key} ")))
        });
    }
}

/// Whether a row says the deck's own settings set it, and not the
/// installation.
fn says_set(line: &str) -> bool {
    !line.contains("set at install")
        && line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "set")
}

fn settings(deck: &TuiDeck) -> serde_json::Value {
    let output = deck.run_deck_cli(deck.workdir(), &["substrate", "show", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("daemon settings JSON")
}

/// Scenario: Open Substrate connection on the dashboard of a deck in a cluster, press Enter on a setting its installation fixed to open Change install settings and Escape back, select settings by their visible labels, save an image pinned by digest, cancel an edit, and try a tag-only image and an invalid memory size. The memory reads the installation's 4Gi as set, saved at the deck's first start. The form shows why the tag-only image was refused and preserves the saved value. Test the connection to see the control API and the router that do not answer with a remedy, the skipped atespace check and router-scope information, then close the form and verify that the daemon saved the accepted image and kept the first start's memory.
#[spec("substrate/tui/001")]
#[test]
fn tui_001_substrate_form_edits_checks_and_returns_to_dashboard() {
    let mounts = common::harness_tempdir().expect("the deck's mounts");
    cluster_deck_files::write(
        mounts.path(),
        &format!(
            "control_api = \"127.0.0.1:9\"\nrouter = \"127.0.0.1:9\"\natespace = \"deck-1\"\nkubernetes_api = \"https://127.0.0.1:9\"\n{}",
            cluster_deck_files::INSTALL_TAIL
        ),
    );
    let deck = TuiDeck::builder()
        .with_pty_size(180, 55)
        .with_cluster_daemon()
        .with_env(
            dot_agent_deck::substrate::cluster_deck::CLUSTER_DIR_ENV,
            mounts.path().to_str().expect("a UTF-8 temp path"),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    // Control: the daemon is reachable and starts with the installation's
    // values and no image.
    let initial = settings(&deck);
    let file = initial["file"].as_str().expect("daemon settings path");
    for (key, source) in [
        ("control_api", "installed"),
        ("router", "installed"),
        ("atespace", "installed"),
        ("image", "unset"),
    ] {
        let entry = initial["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == key)
            .unwrap();
        assert_eq!(entry["source"], source, "{initial:#}");
    }

    // Comma is free on the dashboard; the desktop Settings rail currently
    // has no keyboard chord to conflict with this command-mode shortcut.
    deck.send_keys(b",");
    // The first start saved the installation's size as the deck's own.
    wait_for_form(
        &deck,
        &[
            ("control_api", &["127.0.0.1:9", "set at install"]),
            ("router", &["127.0.0.1:9", "set at install"]),
            ("atespace", &["deck-1", "set at install"]),
            ("image", &["unset"]),
            ("size.cpu", &[]),
            ("size.memory", &["4Gi", "set"]),
        ],
    );
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains(file),
        "show the daemon's settings path:\n{grid}"
    );
    assert!(
        row(&grid, "image").is_some_and(|line| !line.contains("required")),
        "nothing is required:\n{grid}"
    );
    assert!(row(&grid, "size.memory").is_some_and(says_set), "{grid}");

    // PRD #2662 M9d: Enter on a setting the install fixed opens Change
    // install settings, and Escape comes back to the whole form.
    select_setting(&deck, "control_api", "router");
    deck.send_keys(b"\r");
    deck.wait_for_string("Change install settings");
    deck.wait_for_string("Ask an agent");
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("Escape returns to the whole form", |grid| {
        grid.contains("Substrate connection") && !grid.contains("Change install settings")
    });

    select_setting(&deck, "router", "image");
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
            && row(grid, "image").is_some_and(|line| line.contains(visible_image))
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
    deck.wait_until_grid("the refused edit leaves the saved image row", |grid| {
        !grid.contains("image was not saved:")
            && row(grid, "image").is_some_and(|line| line.contains(visible_image) && says_set(line))
    });

    select_setting(&deck, "image", "size.memory");
    // Ctrl+u clears the inline buffer.
    deck.send_keys(b"\r\x15lots\r");
    let refusal = dot_agent_deck::substrate::settings::validate_value("size.memory", "lots")
        .expect_err("fixture is invalid");
    // MD1 fix round 3: the deck's reason never repeats the value, and the
    // open edit still shows what was typed.
    assert!(!refusal.contains("lots"), "{refusal}");
    deck.wait_until_grid("the refusal, with the typed value in the edit", |grid| {
        grid.contains(&refusal) && grid.contains("lots")
    });
    let current = settings(&deck);
    let memory = current["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "size.memory")
        .unwrap();
    assert_eq!(memory["value"], "4Gi", "{current:#}");
    assert_eq!(memory["source"], "set", "{current:#}");
    // Escape dismisses the refused edit, and t tests the connection.
    deck.send_keys(b"\x1b");
    deck.wait_for_absence(&refusal);
    deck.send_keys(b"t");
    deck.wait_until_grid("the check's whole report", |grid| {
        [
            "The deck cannot use Substrate yet:",
            "[ok  ] Settings:",
            "[FAIL] Control API: The control API at 127.0.0.1:9 did not answer",
            "Check that Substrate's control API is running",
            "[skip] Atespace:",
            "[ok  ] Router identity:",
            "[FAIL] Router:",
            "[note] Router identity's reach:",
        ]
        .iter()
        .all(|shown| grid.contains(shown))
    });

    let stored = std::fs::read_to_string(file).expect("daemon wrote substrate.toml");
    let parsed = dot_agent_deck::substrate::settings::parse(&stored).unwrap();
    assert_eq!(parsed.image.as_deref(), Some(pinned_image));
    assert_eq!(
        parsed.size.memory.as_deref(),
        Some("4Gi"),
        "the size saved at the first start, not the refused one"
    );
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

/// Scenario: Start the TUI on a deck whose agents run in Substrate, with a schedules file on the computer. The button bar has no Schedules button and the help does not list it; pressing `s`, `S` or `Ctrl+s` opens nothing and the status line says the deck runs in a cluster and has no scheduled tasks. `schedule reload` from the deck's own shell is refused with the same sentence.
#[cfg(target_os = "linux")]
#[spec("cluster/schedules/003")]
#[test]
fn schedules_003_a_cluster_deck_offers_no_schedules() {
    let none = dot_agent_deck::substrate::cluster_deck::NO_SCHEDULES;
    let deck = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.wait_for_string("[Filter /]");
    assert!(!deck.snapshot_grid().contains("Schedules"));
    for key in [&b"s"[..], b"S", b"\x13"] {
        deck.send_keys(key);
        deck.wait_for_string(none);
        assert!(!deck.snapshot_grid().contains("Schedules"));
        // Any other key clears the line, so the next one is seen to say it.
        deck.send_keys(b"/\x1b");
        deck.wait_for_absence(none);
    }
    deck.send_keys(b"?");
    deck.wait_for_string("Filter agents");
    assert!(!deck.snapshot_grid().contains("Schedules manager"));
    let out = deck.run_deck_cli(deck.workdir(), &["schedule", "reload"]);
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains(none), "{said}");
}

//! L1 snapshots of the stop-deck question, including visible focus styling.

use dot_agent_deck::agent_permission_prompt::{Choice, render_to_buffer};
use dot_agent_deck::agent_permissions::AgentPermissionRequest;
use dot_agent_deck::control_plane::PermissionKey;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use spec::spec;

fn request(pane: &str, folder: &str) -> AgentPermissionRequest {
    AgentPermissionRequest {
        request_id: "render-stop-deck".into(),
        key: PermissionKey::StopDeck,
        pane_id: "render-pane".into(),
        pane_name: pane.into(),
        folder: folder.into(),
        asked_at: String::new(),
    }
}

fn shown(buffer: &Buffer) -> String {
    let rows = (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>();
    // Text alone cannot distinguish the two focus states. Snapshot the
    // highlighted cells too, and check their actual foreground and weight.
    let highlight = buffer
        .content
        .iter()
        .filter(|cell| cell.bg == Color::Yellow)
        .map(|cell| {
            assert_eq!(cell.fg, Color::Black);
            assert!(cell.modifier.contains(Modifier::BOLD));
            cell.symbol()
        })
        .collect::<String>();
    format!(
        "{}\nHighlighted (black on yellow, bold): {highlight}",
        rows.join("\n")
    )
}

/// Scenario: Draw the stop-deck question at a normal terminal width, first with the default Keep choice and then with Let agents focused. Both frames show the warning, pane, folder and keyboard hints, and the snapshot records which button is visibly highlighted.
#[spec("control-plane/consent-render/001")]
#[test]
fn control_plane_consent_render_001_default_and_allow_focus() {
    let request = request("coder", "/work/demo-project");
    let keep = shown(&render_to_buffer(&request, Choice::default(), 100, 24));
    assert!(keep.ends_with("[ Keep it to me ]"), "{keep}");
    insta::assert_snapshot!("stop_deck_keep", keep);
    let allow = shown(&render_to_buffer(&request, Choice::Allow, 100, 24));
    assert!(allow.ends_with("[ Let agents stop the deck ]"), "{allow}");
    insta::assert_snapshot!("stop_deck_allow", allow);
}

/// Scenario: Draw the question in a narrow terminal with the shared hostile pane and folder fixture and a folder near the wire limit. The labels stay quoted on single rows, control and direction characters disappear, and the warning, both choices and keyboard hints remain visible.
#[spec("control-plane/consent-render/002")]
#[test]
fn control_plane_consent_render_002_hostile_labels_at_narrow_width() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/agent-permission-labels.json")).unwrap();
    let folder = format!(
        "{}{}",
        fixture["folder_prefix"].as_str().unwrap(),
        "x".repeat(4000)
    );
    let screen = shown(&render_to_buffer(
        &request(fixture["pane_raw"].as_str().unwrap(), &folder),
        Choice::default(),
        60,
        30,
    ));
    for label in ["title", "keep", "allow"] {
        assert!(
            screen.contains(fixture[label].as_str().unwrap()),
            "{screen}"
        );
    }
    let compact = screen
        .lines()
        .map(|line| line.trim().trim_matches('│').trim())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        compact.contains(fixture["body"].as_str().unwrap()),
        "{screen}"
    );
    assert!(
        screen.contains("k keep it to me · a let agents · Esc decide later"),
        "{screen}"
    );
    for bad in ['\u{202e}', '\u{200b}', '\u{feff}', '\u{0085}'] {
        assert!(
            !screen.contains(bad),
            "unsafe label character {bad:?}:\n{screen}"
        );
    }
    for prefix in ["An agent in pane “", "Folder: “"] {
        let row = screen.lines().find(|line| line.contains(prefix)).unwrap();
        assert!(row.split_once(prefix).unwrap().1.contains('”'), "{row}");
    }
    insta::assert_snapshot!("stop_deck_hostile_narrow", screen);
}

/// Scenario: Draw the stop-deck question in terminals too short for the whole warning. Both choices and the keyboard hints keep their rows at every height; the warning is what gives way, cut with an ellipsis, and the pane row stays as long as there is room for it.
#[spec("control-plane/consent-render/003")]
#[test]
fn control_plane_consent_render_003_short_terminal_keeps_choices_and_hints() {
    let request = request("coder", "/work/demo-project");
    for height in [6u16, 7, 8, 10, 12, 14] {
        let screen = shown(&render_to_buffer(&request, Choice::default(), 80, height));
        assert!(
            screen.contains("[ Keep it to me ]"),
            "{height} rows:\n{screen}"
        );
        assert!(
            screen.contains("[ Let agents stop the deck ]"),
            "{height} rows:\n{screen}"
        );
        assert!(
            screen.contains("k keep it to me · a let agents · Esc decide later"),
            "{height} rows:\n{screen}"
        );
        assert!(
            screen.contains("An agent in pane “coder” asked to stop the deck."),
            "{height} rows:\n{screen}"
        );
    }
    let short = shown(&render_to_buffer(&request, Choice::default(), 80, 8));
    assert!(
        short.contains('…'),
        "the cut warning ends in an ellipsis:\n{short}"
    );
    insta::assert_snapshot!("stop_deck_short_terminal", short);
}

//! L1 snapshots of the stop-deck question, including visible focus styling.

use dot_agent_deck::agent_permission_prompt::{
    Choice, TOO_SMALL, render_to_buffer, render_to_buffer_answerable,
};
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
    // highlighted cells too, and check their colour and weight: the theme's
    // yellow behind the terminal's own background colour, which reads in a
    // light theme, whose yellow is dark, as in a dark one.
    let highlight = buffer
        .content
        .iter()
        .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
        .map(|cell| {
            assert_eq!((cell.fg, cell.bg), (Color::Yellow, Color::Reset));
            assert!(cell.modifier.contains(Modifier::BOLD));
            cell.symbol()
        })
        .collect::<String>();
    format!(
        "{}\nHighlighted (yellow reversed, bold): {highlight}",
        rows.join("\n")
    )
}

fn is_whole_or_ellipsized_label(label: &str, name: &str) -> bool {
    label == name
        || label
            .strip_suffix('…')
            .is_some_and(|prefix| !prefix.is_empty() && prefix != name && name.starts_with(prefix))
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

/// Scenario: Draw the question in a narrow terminal with the shared hostile pane and folder fixture and a folder near the wire limit. Cut labels end with an ellipsis inside their quotes, control and direction characters disappear, and the warning, both choices and keyboard hints remain visible.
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
        let label = row.split_once(prefix).unwrap().1.split_once('”').unwrap().0;
        assert!(
            label.ends_with('…'),
            "a cut hostile label must end with an ellipsis inside its quotes: {row}"
        );
        let clean_name = if prefix.starts_with("Folder:") {
            format!(
                "{}{}",
                fixture["clean_folder_prefix"].as_str().unwrap(),
                "x".repeat(4000)
            )
        } else {
            fixture["clean_pane"].as_str().unwrap().to_owned()
        };
        assert!(is_whole_or_ellipsized_label(label, &clean_name), "{row}");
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

/// Scenario: Draw the stop-deck question in terminals too small to show it whole, then at the smallest sizes that fit: the former show an enlarge notice without choices, and the latter show an answerable question. At every width from 32 to 60 columns, draw coder and a long pane name with a long folder: each label is whole or starts at its first character and ends with an ellipsis inside its quotes, and the choices remain visible.
#[spec("control-plane/consent-render/004")]
#[test]
fn control_plane_consent_render_004_too_small_shows_a_notice_and_is_not_answerable() {
    let short_request = request("coder", "/work/demo-project");
    for (width, height) in [(40u16, 3u16), (80, 5), (30, 40), (40, 7)] {
        let (buffer, answerable) =
            render_to_buffer_answerable(&short_request, Choice::default(), width, height);
        let screen = shown(&buffer);
        assert!(!answerable, "{width}x{height}:\n{screen}");
        // Wrapped at narrow widths: its first words are on the first row.
        assert!(
            screen.contains(TOO_SMALL) || screen.contains("Enlarge the terminal"),
            "{width}x{height}:\n{screen}"
        );
        assert!(!screen.contains("[ Keep it to me ]"), "{screen}");
        assert!(!screen.contains("[ Let agents stop the deck ]"), "{screen}");
    }
    for (width, height) in [(80u16, 6u16), (40, 8)] {
        let (buffer, answerable) =
            render_to_buffer_answerable(&short_request, Choice::default(), width, height);
        let screen = shown(&buffer);
        assert!(answerable, "{width}x{height}:\n{screen}");
        assert!(!screen.contains(TOO_SMALL), "{screen}");
        assert!(screen.contains("[ Keep it to me ]"), "{screen}");
        assert!(screen.contains("[ Let agents stop the deck ]"), "{screen}");
        assert!(screen.contains("Folder: “"), "{screen}");
        assert!(screen.contains("coder"), "{width}x{height}:\n{screen}");
    }
    let long_folder = format!("/work/{}", "demo-project-".repeat(20));
    let long_pane = format!("coder-{}", "agent-".repeat(20));
    let mut failures = Vec::new();
    for pane in ["coder", long_pane.as_str()] {
        let request = request(pane, &long_folder);
        for width in 32u16..=60 {
            let (buffer, answerable) =
                render_to_buffer_answerable(&request, Choice::default(), width, 16);
            let screen = shown(&buffer);
            assert!(answerable, "{width}x16:\n{screen}");
            assert!(
                screen.contains("[ Keep it to me ]"),
                "{width}x16:\n{screen}"
            );
            assert!(
                screen.contains("[ Let agents stop the deck ]"),
                "{width}x16:\n{screen}"
            );
            for (kind, name, prefixes) in [
                ("pane", pane, &["An agent in pane “", "Pane: “"][..]),
                ("folder", long_folder.as_str(), &["Folder: “"][..]),
            ] {
                let (row, label) = screen
                    .lines()
                    .find_map(|row| {
                        prefixes.iter().find_map(|prefix| {
                            let (_, rest) = row.split_once(prefix)?;
                            let (label, _) = rest.split_once('”')?;
                            Some((row, label))
                        })
                    })
                    .unwrap_or_else(|| panic!("missing quoted {kind} at {width}x16:\n{screen}"));
                if !is_whole_or_ellipsized_label(label, name) {
                    failures.push(format!(
                        "{width} columns: cut {kind} must end with an ellipsis inside its quotes: {row}"
                    ));
                }
                if row.contains("An agent in pane “") {
                    assert!(
                        row.contains(&format!("“{label}” asked to stop the deck.")),
                        "the label and ellipsis must leave room for the sentence: {row}"
                    );
                }
                if pane == "coder" && kind == "pane" && (row.contains("Pane: “") || width >= 52) {
                    assert_eq!(label, pane, "a label that fits stays whole: {row}");
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let (notice, _) = render_to_buffer_answerable(&short_request, Choice::default(), 40, 4);
    insta::assert_snapshot!("stop_deck_too_small", shown(&notice));
}

/// Scenario: Draw the stop-deck question for a pane name and a folder longer than their character budgets, at every width from 40 to 200 columns. Each label ends with exactly one ellipsis inside its quotes, whether the budget or the row's width cut it, and at a width that holds the budget-cut label whole it is drawn as the shared fixture says.
#[spec("control-plane/consent-render/005")]
#[test]
fn control_plane_consent_render_005_a_budget_cut_label_gets_one_ellipsis() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/agent-permission-labels.json")).unwrap();
    let cut = |kind: &str| {
        fixture["budget_cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| {
                c["kind"] == kind
                    && c["shown"].as_str().unwrap().ends_with('…')
                    && c["raw"].as_str().unwrap().is_ascii()
            })
            .map(|c| {
                (
                    c["raw"].as_str().unwrap().to_owned(),
                    c["shown"].as_str().unwrap().to_owned(),
                )
            })
            .unwrap()
    };
    let (pane_raw, pane_shown) = cut("pane");
    let (folder_raw, folder_shown) = cut("folder");
    let request = request(&pane_raw, &folder_raw);
    let mut whole = [false, false];
    for width in 40u16..=200 {
        let screen = shown(&render_to_buffer(&request, Choice::default(), width, 40));
        for (i, (prefixes, shown_label)) in [
            (&["An agent in pane “", "Pane: “"][..], &pane_shown),
            (&["Folder: “"][..], &folder_shown),
        ]
        .into_iter()
        .enumerate()
        {
            let Some(label) = screen.lines().find_map(|line| {
                prefixes
                    .iter()
                    .find_map(|p| line.split_once(p))
                    .and_then(|(_, rest)| rest.split_once('”'))
                    .map(|(label, _)| label.to_owned())
            }) else {
                assert!(screen.contains(TOO_SMALL), "{width}:\n{screen}");
                continue;
            };
            assert_eq!(
                label.matches('…').count(),
                1,
                "{width} columns: one ellipsis, at the end: {label:?}"
            );
            assert!(label.ends_with('…'), "{width}: {label:?}");
            assert!(
                shown_label.starts_with(label.trim_end_matches('…')),
                "{width}: {label:?}"
            );
            if label == *shown_label {
                whole[i] = true;
            }
        }
    }
    assert_eq!(
        whole,
        [true, true],
        "some width draws each budget-cut label whole"
    );
}

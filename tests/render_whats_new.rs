//! PRD #2905 — the TUI's What's new list, drawn from the shared selection in
//! `dot_agent_deck::whats_new`. L1: in-process `TestBackend` and `insta`, no
//! PTY. The entries are the fixture `tests/fixtures/whats-new-entries.toml`,
//! selected as a 2.0.0 that last saw 1.0.0.
//!
//! The spawned-binary path — the hint after an upgrade, its key, dismissing
//! it and reopening the list from Help — is `tests/e2e_whats_new.rs`.

use dot_agent_deck::ui::render_whats_new_list_to_buffer;
use dot_agent_deck::whats_new::{ReleaseNotes, Since, entries, select};
use spec::spec;

fn text(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area();
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn v(text: &str) -> semver::Version {
    semver::Version::parse(text).expect("a valid version")
}

/// The fixture's releases a 2.0.0 shows after 1.0.0: 2.0.0, then 1.5.0.
fn notes() -> Vec<ReleaseNotes> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/whats-new-entries.toml");
    let source = std::fs::read_to_string(&path).expect("read the fixture entries");
    let file = entries::parse(&source).expect("the fixture entries parse");
    select(&file, &Since::After(v("1.0.0")), &v("2.0.0"))
}

/// The index of the first row containing `needle`.
fn row_of(screen: &str, needle: &str) -> usize {
    screen
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no row contains {needle:?}:\n{screen}"))
}

fn row(screen: &str, needle: &str) -> String {
    screen
        .lines()
        .nth(row_of(screen, needle))
        .unwrap()
        .to_string()
}

/// Scenario: Draw the What's new list for 2.0.0 after 1.0.0 with the first
/// item selected. The 2.0.0 group comes before the 1.5.0 group; inside it the
/// new and changed items come first and the removals follow under their own
/// "Removed" heading, the tiled layout's removal naming its replacement. The
/// selected item is marked with `>`, the list says `a` asks your agent about
/// it and its close button reads `Dismiss`; selecting the first removal moves
/// the mark there.
#[spec("whats-new/list/001")]
#[test]
fn whats_new_list_001_groups_releases_and_sets_removals_apart() {
    let notes = notes();
    let screen = text(&render_whats_new_list_to_buffer(&notes, 0, 110, 30));
    insta::assert_snapshot!(screen);

    assert!(screen.contains("What's new"), "the list's title:\n{screen}");
    let newer = row_of(&screen, "v2.0.0");
    let older = row_of(&screen, "v1.5.0");
    assert!(newer < older, "the newest release comes first:\n{screen}");

    let renamed = row_of(&screen, "Agents can be renamed from their dashboard card.");
    let sidebar = row_of(
        &screen,
        "The orchestration sidebar shows each role's model.",
    );
    let removed = row_of(&screen, "Removed");
    let tiled = row_of(&screen, "The tiled layout is removed.");
    let legacy = row_of(&screen, "The legacy session file is no longer read.");
    assert!(
        newer < renamed && renamed < sidebar && sidebar < removed,
        "the 2.0.0 new and changed items come before the Removed heading:\n{screen}"
    );
    assert!(
        removed < tiled && tiled < legacy && legacy < older,
        "the 2.0.0 removals follow the Removed heading, before 1.5.0:\n{screen}"
    );
    assert!(
        row(&screen, "The tiled layout is removed.")
            .contains("Instead: Zoom the focused pane with z."),
        "a removal names its replacement on its row:\n{screen}"
    );
    assert!(
        row_of(&screen, "Schedules can run on a cron expression.") > older,
        "the 1.5.0 item is in its own group:\n{screen}"
    );

    assert!(
        row(&screen, "Agents can be renamed").contains('>'),
        "the selected item is marked:\n{screen}"
    );
    assert!(
        !row(&screen, "The tiled layout is removed.").contains('>'),
        "only the selected item is marked:\n{screen}"
    );
    assert!(
        screen.contains("a ask your agent"),
        "the list offers to ask your agent about the selected item:\n{screen}"
    );
    assert!(
        screen.contains("[Dismiss]") && !screen.contains("[Close]"),
        "the list's close button is `Dismiss`, the desktop's word for it:\n{screen}"
    );

    // The third item in display order is the first removal.
    let screen = text(&render_whats_new_list_to_buffer(&notes, 2, 110, 30));
    assert!(
        row(&screen, "The tiled layout is removed.").contains('>'),
        "selecting the first removal marks it:\n{screen}"
    );
    assert!(
        !row(&screen, "Agents can be renamed").contains('>'),
        "the mark moved off the first item:\n{screen}"
    );
}

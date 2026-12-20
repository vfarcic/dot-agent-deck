//! PRD #2905 — the TUI's What's new list, drawn from the shared selection in
//! `dot_agent_deck::whats_new`. L1: in-process `TestBackend` and `insta`, no
//! PTY. The entries are the fixture `tests/fixtures/whats-new-entries.toml`,
//! selected as a 2.0.0 that last saw 1.0.0.
//!
//! The spawned-binary path — the hint after an upgrade, its key, dismissing
//! it, reopening the list from Help and Ask your agent — is
//! `tests/e2e_whats_new.rs`.

use dot_agent_deck::ui::{render_whats_new_ask_form_to_buffer, render_whats_new_list_to_buffer};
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

/// The screen's words on one line, its box drawing gone, so a wrapped
/// sentence reads whole.
fn flat(screen: &str) -> String {
    screen
        .replace('\u{2502}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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

/// The list of `notes` as a 2.0.0 that last saw 1.0.0 draws it.
fn list(notes: &[ReleaseNotes], scroll: usize, width: u16, height: u16) -> String {
    text(&render_whats_new_list_to_buffer(
        notes,
        &Since::After(v("1.0.0")),
        &v("2.0.0"),
        scroll,
        width,
        height,
    ))
}

/// Scenario: Draw the What's new list for 2.0.0 after 1.0.0 on a screen it
/// fits. It is titled `What's new in DOT Deck` with `Since v1.0.0` below, the
/// desktop dialog's words. The 2.0.0 group comes before the 1.5.0 group;
/// inside it the removals come first, under "Removed", and the new and changed
/// items follow under a "New and changed" heading of their own, which 1.5.0,
/// with no removals, has too. Every item shows its docs command and a removal
/// what to use instead. The button row reads `[Ask your agent a] [Dismiss H]`, and
/// nothing offers to scroll.
#[spec("whats-new/list/001")]
#[test]
fn whats_new_list_001_groups_releases_with_removals_first() {
    let notes = notes();
    let screen = list(&notes, 0, 110, 36);
    insta::assert_snapshot!(screen);

    let title = row_of(&screen, "What's new in DOT Deck");
    assert_eq!(
        row_of(&screen, "Since v1.0.0"),
        title + 1,
        "the title and, below it, the version the list starts after:\n{screen}"
    );
    let newer = row_of(&screen, "v2.0.0");
    let older = row_of(&screen, "v1.5.0");
    assert!(newer < older, "the newest release comes first:\n{screen}");

    let renamed = row_of(&screen, "Agents can be renamed from their dashboard card.");
    let sidebar = row_of(
        &screen,
        "The orchestration sidebar shows each role's model.",
    );
    let removed = row_of(&screen, "Removed");
    let new_and_changed = row_of(&screen, "New and changed");
    let tiled = row_of(&screen, "The tiled layout is removed.");
    let legacy = row_of(&screen, "The legacy session file is no longer read.");
    assert!(
        newer < removed && removed < tiled && tiled < legacy && legacy < new_and_changed,
        "the 2.0.0 removals come first, under the Removed heading:\n{screen}"
    );
    assert!(
        new_and_changed < renamed && renamed < sidebar && sidebar < older,
        "the 2.0.0 new and changed items follow under their own heading, before 1.5.0:\n{screen}"
    );
    assert!(
        screen
            .lines()
            .nth(older + 1)
            .is_some_and(|line| line.contains("New and changed")),
        "a release with no removals still names its items' heading:\n{screen}"
    );
    assert_eq!(
        row_of(&screen, "Instead: Zoom the focused pane with z."),
        tiled + 1,
        "a removal names its replacement below it:\n{screen}"
    );
    assert!(
        row_of(&screen, "Schedules can run on a cron expression.") > older,
        "the 1.5.0 item is in its own group:\n{screen}"
    );

    assert_eq!(
        screen.matches("Docs: dot-agent-deck docs ").count(),
        5,
        "every item shows its docs command:\n{screen}"
    );
    assert!(
        screen.contains("a ask your agent \u{b7} Esc dismiss")
            && !screen.contains("scroll")
            && !screen.contains(" more "),
        "a list that fits offers no scrolling:\n{screen}"
    );
    let buttons = row(&screen, "[Ask your agent a]");
    assert!(
        buttons.contains("[Ask your agent a] [Dismiss H]") && !screen.contains("[Close]"),
        "one Ask your agent beside `Dismiss`, the desktop's word for it, each with its key:\n{screen}"
    );
    assert_eq!(
        screen.matches("Ask your agent").count(),
        1,
        "one Ask your agent for the whole list, none per item:\n{screen}"
    );
}

/// A range taller than a small screen: two releases of items too long for one
/// row, the last in the file a removal, which the list shows first.
fn long_notes() -> Vec<ReleaseNotes> {
    let item = |release: &str, n: usize, kind: &str| {
        format!(
            "[[release.entry]]\nkind = \"{kind}\"\ntext = \"Item {release}-{n} says at some length what is different \
             for the user after the upgrade, and where in the deck to find it, ending {release}-{n}-end.\"\npage = \"dashboard\"\n"
        )
    };
    let release = |version: &str, name: &str| {
        let items: String = (1..=4).map(|n| item(name, n, "new")).collect();
        format!(
            "[[release]]\nversion = \"{version}\"\n{items}{}instead = \"The other view.\"\n",
            item(name, 5, "removed")
        )
    };
    let source = format!("{}{}", release("2.0.0", "two"), release("1.5.0", "one"));
    let file = entries::parse(&source).expect("the long entries parse");
    select(&file, &Since::After(v("1.0.0")), &v("2.0.0"))
}

/// Scenario: Draw a two-release list of long items on a screen too short for
/// it. Every item on screen is wrapped whole, with no ellipsis; the bottom
/// border says how many rows are below, and the key line offers `j/k scroll`.
/// The newest release's removal is at the top, with nothing to scroll to reach
/// it. Scrolled down, it says how many are above too; scrolled past the end, it
/// stops at the last item and says only how many are above. Between them the
/// rows show every item to its last word.
#[spec("whats-new/list/003")]
#[test]
fn whats_new_list_003_a_long_list_wraps_every_item_and_scrolls() {
    let notes = long_notes();
    let top = list(&notes, 0, 90, 24);
    insta::assert_snapshot!("whats_new_list_003_top", top);
    let down = list(&notes, 12, 90, 24);
    insta::assert_snapshot!("whats_new_list_003_scrolled", down);
    let end = list(&notes, 10_000, 90, 24);

    for screen in [&top, &down, &end] {
        assert!(
            !screen.contains('\u{2026}'),
            "no item is cut short:\n{screen}"
        );
        assert!(
            screen.contains("j/k scroll \u{b7} a ask your agent"),
            "{screen}"
        );
        assert!(
            screen.contains("Since v1.0.0"),
            "the header stays:\n{screen}"
        );
    }
    assert!(
        top.contains('\u{2193}') && !top.contains('\u{2191}'),
        "{top}"
    );
    assert!(
        down.contains("\u{2191} 12 more \u{b7} \u{2193} "),
        "rows hidden both ways:\n{down}"
    );
    assert!(
        end.contains('\u{2191}') && !end.contains('\u{2193}'),
        "{end}"
    );
    assert!(
        top.contains("two-5-end.") && row_of(&top, "Removed") == row_of(&top, "v2.0.0") + 1,
        "the newest release's removal is on the first screen:\n{top}"
    );
    assert!(end.contains("one-4-end."), "the last item:\n{end}");

    let seen: String = (0..80).map(|scroll| list(&notes, scroll, 90, 24)).collect();
    for name in ["two", "one"] {
        for n in 1..=5 {
            let last = format!("{name}-{n}-end.");
            assert!(seen.contains(&last), "{last} is never on screen");
        }
    }
}

/// Scenario: Draw the New Agent form What's new's Ask your agent opens. Titled
/// `Ask your agent about what's new`, it says it starts an agent, which may
/// ask to trust its folder and to run the docs command, and shows one field,
/// Command, filled in, with Submit and Cancel: no directory, name or mode.
#[spec("whats-new/ask/004")]
#[test]
fn whats_new_ask_004_the_form_shows_only_the_command() {
    let screen = text(&render_whats_new_ask_form_to_buffer(
        "claude", true, 100, 24,
    ));
    insta::assert_snapshot!(screen);

    assert!(
        screen.contains("Ask your agent about what's new")
            && flat(&screen).contains(
                "Starts an agent to explain everything in this What's new list. If it asks, trust \
                 its folder and let it run `dot-agent-deck docs`."
            ),
        "the title and the lines below it say what the form is for and may ask:\n{screen}"
    );
    for absent in [
        "Dir:",
        "Name:",
        "Mode:",
        "dispatcher",
        "No mode",
        "schedule",
        "Tip:",
        "/home/user",
        "switch field",
    ] {
        assert!(
            !screen.contains(absent),
            "only Command is offered ({absent:?}):\n{screen}"
        );
    }
    assert!(row(&screen, "Command:").contains("claude"), "{screen}");
    assert!(
        screen.contains("[Submit]") && screen.contains("[Cancel]"),
        "{screen}"
    );
}

/// Scenario: Draw the same form in an 80-column terminal. Its lines wrap, and
/// what it starts, what the agent may ask, Command and both
/// buttons can all still be read.
#[spec("whats-new/ask/006")]
#[test]
fn whats_new_ask_006_the_form_reads_whole_at_80_columns() {
    let screen = text(&render_whats_new_ask_form_to_buffer("claude", true, 80, 24));
    insta::assert_snapshot!(screen);

    assert!(
        flat(&screen).contains(dot_agent_deck::whats_new::ASK_INTRO),
        "the intro is whole:\n{screen}"
    );
    assert!(row(&screen, "Command:").contains("claude"), "{screen}");
    assert!(
        screen.contains("[Submit]") && screen.contains("[Cancel]"),
        "{screen}"
    );
}

/// Scenario: Draw the same form when there is no folder to start in. It
/// says why the agent cannot start and offers Cancel, with no Submit and no
/// Enter key.
#[spec("whats-new/ask/005")]
#[test]
fn whats_new_ask_005_with_no_folder_the_form_says_so() {
    let screen = text(&render_whats_new_ask_form_to_buffer(
        "claude", false, 100, 24,
    ));
    insta::assert_snapshot!(screen);

    assert!(
        flat(&screen).contains(dot_agent_deck::whats_new::ASK_NO_FOLDER),
        "the form gives the reason:\n{screen}"
    );
    assert!(
        screen.contains("[Cancel]") && !screen.contains("[Submit]") && !screen.contains("Enter:"),
        "nothing offers to start it:\n{screen}"
    );
}

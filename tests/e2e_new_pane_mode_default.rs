#![cfg(feature = "e2e")]

//! L2 tests for issue #2895: the New Agent form's Mode row leads with
//! `dispatcher`, which the form preselects when the chosen directory is in a
//! git repository, and a plain agent (`No mode`) stays one keypress away.
//!
//! Driven through the real binary in a PTY (Ctrl+n → directory picker → the
//! form) and asserted on the rendered vt100 grid. The modal title is the
//! selection signal: it reads `New Agent — dispatcher mode` while `dispatcher`
//! is selected and a bare `New Agent` on `No mode`, whereas every chip renders
//! at every selection.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// The Mode row as the form draws it with no orchestration: `dispatcher`
/// first, then `No mode`, then `schedule`.
const MODE_ROW: &str = "[dispatcher] [No mode] [schedule]";

/// The title while `dispatcher` is selected.
const DISPATCHER_TITLE: &str = "New Agent \u{2014} dispatcher mode";

/// Open the form on the deck's own directory: Ctrl+n, then Space confirms the
/// directory the picker opened in.
fn open_form(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // Space → confirm the directory → the form
    deck.wait_for_string(MODE_ROW);
}

/// Scenario: launch the deck in a directory that is a git repository (the
/// harness makes every work dir one), press
/// Ctrl+n and confirm that directory. The form opens with `dispatcher` first
/// in the Mode row and selected (the title reads `New Agent — dispatcher
/// mode`); one Right selects `No mode`, the title drops the mode, and the
/// Command field is still there for a plain agent.
#[spec("prompt/new-pane/021")]
#[test]
fn new_pane_021_dispatcher_is_preselected_in_a_git_repository() {
    let deck = TuiDeck::launch_with_fixture("minimal");
    // The harness `git init`s every work dir, as a real project is; say so
    // rather than rely on it silently.
    assert!(
        deck.workdir().join(".git").is_dir(),
        "precondition: the fixture work dir is a git repository"
    );
    deck.wait_for_string("No active agents");

    open_form(&deck);
    deck.wait_for_string(DISPATCHER_TITLE);

    deck.send_keys(b"\x1b[C"); // Right → No mode
    deck.wait_for_absence(DISPATCHER_TITLE);
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains(" New Agent ") && !grid.contains("New Agent \u{2014}"),
        "one Right from dispatcher must select No mode, whose title names no mode.\nGrid:\n{grid}"
    );
    assert!(
        grid.contains("Command:"),
        "No mode keeps the Command field for a plain agent.\nGrid:\n{grid}"
    );
}

/// Scenario: launch the deck, remove the git repository the harness made of
/// its directory, press Ctrl+n and confirm that directory. The form opens on `No mode` (a bare `New Agent`
/// title) with `dispatcher` still first in the row, and one Left selects it.
#[spec("prompt/new-pane/022")]
#[test]
fn new_pane_022_no_mode_is_the_default_outside_a_git_repository() {
    let deck = TuiDeck::launch_with_fixture("minimal");
    // The harness `git init`s every work dir; take the repository away again.
    // The form decides its default when it opens, so this only has to happen
    // before Ctrl+n.
    std::fs::remove_dir_all(deck.workdir().join(".git"))
        .expect("remove the fixture's git repository");
    if dot_agent_deck::directory_listing::in_git_work_tree(deck.workdir()) {
        // A temp base inside a checkout cannot show the negative case.
        eprintln!(
            "SKIP: the fixture directory {} is inside a git work tree",
            deck.workdir().display()
        );
        return;
    }
    deck.wait_for_string("No active agents");

    open_form(&deck);
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("New Agent \u{2014}"),
        "outside a git repository the form must open on No mode.\nGrid:\n{grid}"
    );

    deck.send_keys(b"\x1b[D"); // Left → dispatcher
    deck.wait_for_string(DISPATCHER_TITLE);
}

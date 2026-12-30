//! The review of what a repository's start would run, driven in the TUI as a
//! person drives it.
#![allow(dead_code)] // each test binary uses its own part

use crate::common;

/// In the TUI: open New agent, name the repository `url` and a team of its,
/// with `task` for the orchestrator, and have it reviewed.
pub fn review_team(deck: &common::TuiDeck, url: &str, task: &str) {
    deck.send_keys(b"\x0e"); // Ctrl+N
    deck.wait_for_string("Repository:");
    type_team(deck, url, "", task);
    deck.send_keys(b"\r");
    is_up(deck);
}

/// Wait for the review: its title is up while the repository is read, too.
fn is_up(deck: &common::TuiDeck) {
    deck.wait_until_grid("the review", |grid| {
        grid.contains("Review what starts") && grid.contains("Commit:")
    });
}

/// Fill in the form that is up for a team of `url` on `branch`, which is its
/// default one when empty.
pub fn type_team(deck: &common::TuiDeck, url: &str, branch: &str, task: &str) {
    // Repository, Branch, Subdirectory, Start (a team), CPU, Memory, Image, Name, Task.
    deck.send_keys(format!("{url}\t{branch}\t\t").as_bytes());
    deck.send_keys(b"\x1b[C");
    deck.wait_for_string("Task:");
    deck.send_keys(format!("\t\t\t\t\t{task}").as_bytes());
    deck.wait_until_grid("the form holds the whole task", |grid| {
        task.is_empty() || grid.contains(task)
    });
}

/// Read the review that is up, to where it takes an answer.
pub fn read_to_the_end(deck: &common::TuiDeck) {
    let unread = || deck.snapshot_grid().contains("Read it to the end first");
    for _ in 0..20 {
        if unread() {
            deck.send_keys(b"\x1b[6~"); // PgDn
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }
        // A review takes no answer until it has been up a moment without a
        // key. Looked at again after it: the row that says to read on is drawn
        // last, so a screen half drawn does not have it yet.
        std::thread::sleep(std::time::Duration::from_millis(600));
        if !unread() {
            return;
        }
    }
    panic!(
        "the review never reached its end:\n{}",
        deck.snapshot_grid()
    );
}

/// Read the review that is up, and press Start in it.
pub fn start(deck: &common::TuiDeck) {
    is_up(deck);
    read_to_the_end(deck);
    deck.send_keys(b"s");
    deck.wait_for_absence("Review what starts");
}

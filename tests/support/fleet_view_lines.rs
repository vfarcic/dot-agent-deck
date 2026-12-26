//! The line the deck adds under a Fleet press or message, as the agent reads
//! it. Written out here rather than read from `fleet_view_store`, so a change
//! of the words is a change of these tests.
//!
//! Which one is added follows the view the dispatcher has: a page is updated
//! by section, a view without one is sent whole, and no line names the other
//! way's flag.
#![allow(dead_code)] // Each target sends a different subset.

/// Under a press on a button of a page.
pub const PRESS_PAGE: &str = "Before you do this, send the section holding this button again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --sections <path>, where the file holds that section's HTML. What you send replaces the whole section, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work, read the page again with dot-agent-deck fleet get, and send this section with the result together with every other section the outcome changed (where one of them holds another, only the outer one, with both changes); only then may you change or remove the button.";

/// Under a press on a button of a view without a page.
pub const PRESS_WHOLE_VIEW: &str = "Before you do this, send the whole view again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --file <path>. What you send replaces the whole view, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work and send the whole view again with the result; only then may you change or remove the button.";

/// Under a message to a dispatcher that has a page.
pub const MESSAGE_PAGE: &str = "Answer with dot-agent-deck fleet send --reply <text>, and update the sections it changes with dot-agent-deck fleet send --sections <path>.";

/// Under a message to a dispatcher whose view has no page, or that has no
/// view yet.
pub const MESSAGE_WHOLE_VIEW: &str = "Answer with dot-agent-deck fleet send --reply <text>, and if it changes the view, send the whole view again with dot-agent-deck fleet send --file <path>.";

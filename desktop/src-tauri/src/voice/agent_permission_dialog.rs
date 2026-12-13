//! Whether the "Let agents stop the deck?" question is on screen (PRD #1886).
//!
//! The dialog declares itself here when it opens and withdraws when it closes
//! ([`crate::agent_permission::desktop_declare_agent_permission_dialog`]), and
//! [`super::table::Requirement::AgentPermissionDialog`] reads it, so the two
//! spoken answers are callable exactly while the question is showing. A
//! declaration that is stale by the time an answer dispatches answers nothing:
//! the webview's action refuses when no question is showing.

use std::sync::atomic::{AtomicBool, Ordering};

static SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether the dialog last declared itself open.
pub fn shown() -> bool {
    SHOWN.load(Ordering::SeqCst)
}

/// Record whether the dialog is open.
pub fn declare(open: bool) {
    SHOWN.store(open, Ordering::SeqCst);
}

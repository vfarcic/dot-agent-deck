//! "Ask your agent" on a What's new item (PRD #2905): the agent both clients
//! start about the item, and the words it is started with.
//!
//! The TUI's list and the desktop app's dialog both offer the button, and
//! both start the local deck's default agent in the user's home folder seeded
//! with [`ask_seed`], so the same item gets the same question in either
//! client (CLAUDE.md rule 22).

use super::{Entry, EntryKind};

/// The prompt a new agent is started with when the user asks about `entry`.
///
/// It names the item, says what kind of change it is, carries what to use
/// instead for a removal that names it, and tells the agent to read the item's
/// page with `dot-agent-deck docs <page>` before explaining it. The entries
/// are the build's own, but every field is still kept to one line of printable
/// text: a control character becomes a space.
pub fn ask_seed(entry: &Entry) -> String {
    let kind = match entry.kind {
        EntryKind::New => "something new",
        EntryKind::Changed => "a change",
        EntryKind::Removed => "a removal",
    };
    let text = one_line(&entry.text);
    let page = one_line(&entry.page);
    let mut seed = format!(
        "Explain an item from DOT Deck's (dot-agent-deck) What's new list to me. It is {kind}: \"{text}\""
    );
    if let Some(instead) = entry.instead.as_deref() {
        seed.push_str(&format!(" What to use instead: \"{}\"", one_line(instead)));
    }
    seed.push_str(&format!(
        " First run `dot-agent-deck docs {page}` and read the page it prints, which covers this item. \
         Then tell me, from that page rather than from memory, what changed, how it affects the way I \
         use DOT Deck, and what, if anything, I need to do about it."
    ));
    seed
}

/// The command "Ask your agent" starts: the deck's configured
/// `default_command`, trimmed, or Claude Code's registry default when none is
/// configured. A blank command would start the deck's default shell, which
/// cannot act on a seed, so it is never the answer (the TUI's authoring
/// agents resolve their command the same way).
pub fn ask_command(default_command: Option<&str>) -> String {
    match default_command.map(str::trim) {
        Some(configured) if !configured.is_empty() => configured.to_string(),
        _ => crate::agent_registry::CLAUDE_CODE
            .default_command
            .unwrap_or("claude")
            .to_string(),
    }
}

/// `text` with every control character replaced by a space.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: EntryKind, text: &str, page: &str, instead: Option<&str>) -> Entry {
        Entry {
            kind,
            text: text.into(),
            page: page.into(),
            instead: instead.map(Into::into),
        }
    }

    /// Scenario: the seed for a removal that names what to use instead carries
    /// the item's text, its replacement and the `dot-agent-deck docs` command
    /// for its page, on one line.
    #[test]
    fn whats_new_ask_001_the_seed_names_the_item_its_replacement_and_its_page() {
        let seed = ask_seed(&entry(
            EntryKind::Removed,
            "The old filter syntax is removed.",
            "dashboard",
            Some("the search box's filter chips"),
        ));
        assert!(
            seed.contains("It is a removal: \"The old filter syntax is removed.\""),
            "{seed}"
        );
        assert!(
            seed.contains("What to use instead: \"the search box's filter chips\""),
            "{seed}"
        );
        assert!(seed.contains("`dot-agent-deck docs dashboard`"), "{seed}");
        assert!(!seed.contains('\n'), "{seed}");
    }

    /// Scenario: an entry whose text somehow carries control characters still
    /// seeds one line of printable text.
    #[test]
    fn whats_new_ask_002_the_seed_carries_no_control_characters() {
        let seed = ask_seed(&entry(EntryKind::New, "a\u{1b}[2Jb\nc", "p\u{7}", None));
        assert!(!seed.chars().any(char::is_control), "{seed:?}");
        assert!(seed.contains("a [2Jb c"), "{seed}");
        assert!(!seed.contains("instead"), "{seed}");
    }

    /// Scenario: with no configured default command, or a blank one, Ask your
    /// agent starts Claude Code; a configured one is used, trimmed.
    #[test]
    fn whats_new_ask_003_the_command_is_the_configured_default_or_claude() {
        assert_eq!(ask_command(None), "claude");
        assert_eq!(ask_command(Some("  ")), "claude");
        assert_eq!(ask_command(Some(" opencode ")), "opencode");
    }
}

//! Issue #2616: the grammar of GitHub owner and repository names, as pure
//! string predicates.
//!
//! Split out of [`crate::github_refs`] so the desktop crate can check a
//! commit address against the same grammar the deck checks references with,
//! without reaching into the module that parses card fields
//! (`xtask/linkage-check` rule 12 allows this module, not that one). It holds
//! these three functions and their tests, and nothing else: no I/O, no
//! project, no file.

/// A GitHub user or organisation name: 1–39 ASCII letters, digits and
/// hyphens, not starting with a hyphen.
pub fn is_github_owner(s: &str) -> bool {
    (1..=39).contains(&s.len())
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A GitHub repository name: 1–100 ASCII letters, digits, `-`, `_` and `.`,
/// other than `.` and `..`.
pub fn is_github_repo_name(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `owner/name` with both parts valid.
pub fn is_repo_slug(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(owner, name)| is_github_owner(owner) && is_github_repo_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_is_1_to_39_letters_digits_and_hyphens_not_led_by_a_hyphen() {
        assert!(is_github_owner("vfarcic"));
        assert!(is_github_owner("a-b-1"));
        assert!(is_github_owner(&"a".repeat(39)));
        assert!(!is_github_owner(""));
        assert!(!is_github_owner(&"a".repeat(40)));
        assert!(!is_github_owner("-lead"));
        assert!(!is_github_owner("has_underscore"));
        assert!(!is_github_owner("has.dot"));
        assert!(!is_github_owner("ünï"));
    }

    #[test]
    fn a_repo_name_is_1_to_100_of_letters_digits_hyphen_underscore_dot_but_not_a_dot_segment() {
        assert!(is_github_repo_name("dot-agent-deck"));
        assert!(is_github_repo_name("a_b.c-1"));
        assert!(is_github_repo_name(".github"));
        assert!(is_github_repo_name(&"r".repeat(100)));
        assert!(!is_github_repo_name(""));
        assert!(!is_github_repo_name(&"r".repeat(101)));
        assert!(!is_github_repo_name("."));
        assert!(!is_github_repo_name(".."));
        assert!(!is_github_repo_name("a/b"));
        assert!(!is_github_repo_name("a%2Fb"));
        assert!(!is_github_repo_name("ünï"));
    }

    #[test]
    fn a_slug_is_a_valid_owner_slash_a_valid_name() {
        assert!(is_repo_slug("vfarcic/dot-agent-deck"));
        assert!(!is_repo_slug("vfarcic"));
        assert!(!is_repo_slug("-x/dot-agent-deck"));
        assert!(!is_repo_slug("vfarcic/.."));
        assert!(!is_repo_slug("vfarcic/a/b"));
    }
}

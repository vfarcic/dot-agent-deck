//! The GitHub pages the app opens in the user's browser: an agent's pull
//! request, from its badge, and the issue, pull request or default branch CI a
//! Fleet view names, at the address the deck checked (issue #3015).
//!
//! The frontend applies the same rules before it asks (`pullRequest.ts`,
//! `checkedReferences.ts`); this is the check on what is handed over.

use dot_agent_deck::github_names::{is_github_owner, is_github_repo_name};
use dot_agent_deck::system_browser::{LAUNCH_GRACE, open_with_platform_opener};
use tauri::Url;

/// Opens `raw` in the user's browser, when it is one of the pages above.
/// Answers the sentence to show when nothing opened. Waits up to
/// [`LAUNCH_GRACE`] on the opener, so it is not for an async task's thread.
pub fn open(raw: &str) -> Option<String> {
    open_with(raw, |address| {
        open_with_platform_opener(address, LAUNCH_GRACE)
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
}

fn open_with(raw: &str, opener: impl FnOnce(&str) -> Result<(), String>) -> Option<String> {
    let Some(url) = page(raw) else {
        return Some(
            "Nothing was opened: only a pull request, an issue or a commit's checks on github.com open from here."
                .into(),
        );
    };
    opener(url.as_str())
        .err()
        .map(|error| format!("Your browser did not open {url}: {error}"))
}

/// The address of a page the app may open, or `None`.
fn page(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (is_pull_request_url(&url) || is_issue_url(&url) || is_commit_url(raw)).then_some(url)
}

/// Whether `url` is a pull request page the app may open: a
/// github.com address whose path starts `/<owner>/<repo>/pull/<number>` (see
/// [`is_numbered_github_page`] for what else passes). The daemon's URL comes
/// from `gh`, so this is a check rather than a filter.
fn is_pull_request_url(url: &Url) -> bool {
    is_numbered_github_page(url, "pull")
}

/// Issue #2418: whether `url` is an issue page the app may open —
/// the address of an issue an agent reported, as the daemon checked it with
/// `gh`. Exactly `https://github.com/<owner>/<repo>/issues/<number>`, the
/// number 1 or more with no leading zero, and at most a trailing `/` after
/// it: no other segment, no query and no fragment (not even an empty one).
/// An explicit `:443` is the default port, which URL parsing drops, so it
/// reads as the same address. The same rule as the frontend's `isIssueUrl`.
fn is_issue_url(url: &Url) -> bool {
    if !is_numbered_github_page(url, "issues") || url.query().is_some() || url.fragment().is_some()
    {
        return false;
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|parts| parts.collect())
        .unwrap_or_default();
    match segments.as_slice() {
        [_, _, _, number] | [_, _, _, number, ""] => !number.starts_with('0'),
        _ => false,
    }
}

/// Issue #2616: whether `raw` is the page of one commit the app may
/// open — the address the deck builds for a default branch's CI in a
/// fleet view (`reference_check`'s `https://github.com/<key>/commit/<oid>`),
/// where GitHub lists that commit's checks. Exactly
/// `https://github.com/<owner>/<repo>/commit/<7 to 64 lowercase hex digits>`:
/// no other segment, no trailing `/`, no query and no fragment, no login and
/// no port other than the default. The owner and repository must pass the
/// deck's own GitHub predicates ([`is_github_owner`], [`is_github_repo_name`]),
/// and the address must already be in the form parsing leaves it, apart from
/// the scheme's and host's case and an explicit `:443`: an encoded slash, a
/// non-ASCII name, a dot segment or a backslash is refused rather than
/// normalised into another page (audit of issue #2616, finding S4). It reads
/// the address as written for that reason, not a parsed [`Url`]. The same
/// rule as the frontend's `isCommitUrl`; `desktop/src/lib/commitUrlCases.json`
/// is the matrix both are tested against. Only the deck's checked address
/// reaches it; the webview never opens an address a view supplies.
fn is_commit_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
        || url.username() != ""
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    // The address as written, not as parsing repaired it.
    let Some(rest) = strip_prefix_ignore_ascii_case(raw, "https://github.com") else {
        return false;
    };
    let rest = strip_prefix_ignore_ascii_case(rest, ":443").unwrap_or(rest);
    if rest.contains('\\') || rest != url.path() {
        return false;
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|parts| parts.collect())
        .unwrap_or_default();
    matches!(
        segments.as_slice(),
        [owner, repo, "commit", oid]
            if is_github_owner(owner)
                && is_github_repo_name(repo)
                && (7..=64).contains(&oid.len())
                && oid.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    )
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

/// Whether `url`'s path starts `https://github.com/<owner>/<repo>/<section>/<number>`,
/// with no login, port other than the default, or other host. It checks that
/// prefix only: segments after the number, a query and a fragment pass, and
/// a caller wanting the page itself checks those (as [`is_issue_url`] does).
fn is_numbered_github_page(url: &Url, section: &str) -> bool {
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
    {
        return false;
    }
    if url.username() != "" || url.password().is_some() || url.port().is_some() {
        return false;
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|parts| parts.collect())
        .unwrap_or_default();
    matches!(
        segments.as_slice(),
        [owner, repo, kind, number, ..]
            if *kind == section && !owner.is_empty() && !repo.is_empty() && !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    fn url(value: &str) -> Url {
        Url::parse(value).expect("a test URL")
    }

    #[test]
    fn only_a_github_pull_request_opens_the_browser() {
        for good in [
            "https://github.com/vfarcic/dot-agent-deck/pull/1401",
            "https://github.com/o/r/pull/7/files",
        ] {
            assert!(is_pull_request_url(&url(good)), "{good}");
        }
        for bad in [
            "https://github.com/vfarcic/dot-agent-deck/issues/1401",
            "https://github.com/vfarcic/dot-agent-deck/pull/abc",
            "https://github.com/login",
            "https://github.com.evil.example/o/r/pull/1",
            "https://gist.github.com/o/r/pull/1",
            "http://github.com/o/r/pull/1",
            "https://user:pass@github.com/o/r/pull/1",
            "https://github.com:8443/o/r/pull/1",
            "javascript:alert(1)",
        ] {
            assert!(!is_pull_request_url(&url(bad)), "{bad}");
        }
    }

    /// Scenario: ask whether issue addresses may be opened. Only a github.com issue's own numbered page may, with at most a trailing slash, and an explicit :443 is the same address; a page under it, a query, a fragment, number 0 or a leading zero, a pull request page, another site, plain http, a login or another port may not.
    #[test]
    fn a_github_issue_opens_the_browser_too() {
        for good in [
            "https://github.com/vfarcic/dot-agent-deck/issues/2418",
            "https://github.com/o/r/issues/1",
            "https://github.com/o/r/issues/3/",
            "https://github.com:443/o/r/issues/3",
        ] {
            assert!(is_issue_url(&url(good)), "{good}");
        }
        for bad in [
            "https://github.com/o/r/issues/1/anything",
            "https://github.com/o/r/issues/1?return_to=https://example.com",
            "https://github.com/o/r/issues/1?",
            "https://github.com/o/r/issues/3#issuecomment-1",
            "https://github.com/o/r/issues/1#",
            "https://github.com/o/r/issues/0",
            "https://github.com/o/r/issues/01",
            "https://github.com/vfarcic/dot-agent-deck/pull/2418",
            "https://github.com/o/r/issues/abc",
            "https://github.com/o/r/issues",
            "https://github.com.evil.example/o/r/issues/1",
            "http://github.com/o/r/issues/1",
            "https://user:pass@github.com/o/r/issues/1",
            "https://github.com:8443/o/r/issues/1",
        ] {
            assert!(!is_issue_url(&url(bad)), "{bad}");
        }
    }

    /// Scenario: ask whether commit addresses may be opened. Every address in the matrix the webview's `isCommitUrl` is tested against gets the same answer here: a github.com commit page with a GitHub owner and repository name and a 7 to 64 digit lowercase hex id opens, with the host in any case and an explicit default port; an encoded slash, a non-ASCII name, a dot segment, a backslash, a login, another port, a query, a fragment or any other shape does not.
    #[test]
    fn a_default_branch_commit_opens_the_browser_too() {
        #[derive(Deserialize)]
        struct Cases {
            accept: Vec<String>,
            refuse: Vec<String>,
        }
        let cases: Cases =
            serde_json::from_str(include_str!("../../src/lib/commitUrlCases.json")).unwrap();
        assert!(!cases.accept.is_empty() && !cases.refuse.is_empty());
        for good in &cases.accept {
            assert!(is_commit_url(good), "should open: {good:?}");
        }
        for bad in &cases.refuse {
            assert!(!is_commit_url(bad), "should be refused: {bad:?}");
        }
    }

    /// Scenario: ask for a pull request, an issue, a commit page and addresses of other kinds. The three GitHub pages reach the system browser's opener as given; the others never do, and the user is told nothing was opened.
    #[test]
    fn only_a_checked_github_page_reaches_the_system_browser() {
        for good in [
            "https://github.com/o/r/pull/7",
            "https://github.com/o/r/issues/7",
            "https://github.com/o/r/commit/abcdef0",
        ] {
            let mut opened = Vec::new();
            let answer = open_with(good, |address| {
                opened.push(address.to_string());
                Ok(())
            });
            assert_eq!(answer, None, "{good}");
            assert_eq!(opened, [good]);
        }
        for bad in [
            "https://github.com/login",
            "https://github.com/o/r",
            "https://example.com/o/r/pull/7",
            "http://github.com/o/r/pull/7",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "--help",
            "",
        ] {
            let answer = open_with(bad, |address| panic!("opened {address}"));
            assert!(
                answer.is_some_and(|why| why.starts_with("Nothing was opened")),
                "{bad}"
            );
        }
    }

    /// Scenario: the system browser does not start. The answer says so and names the address, so the user can open it themselves.
    #[test]
    fn a_browser_that_does_not_start_is_reported_with_the_address() {
        let why = open_with("https://github.com/o/r/pull/7", |_| Err("no opener".into())).unwrap();
        assert!(
            why.contains("https://github.com/o/r/pull/7") && why.contains("no opener"),
            "{why}"
        );
    }
}

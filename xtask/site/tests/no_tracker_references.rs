use std::fs;
use std::path::Path;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;
use xtask_site::published_docs;

/// Published pages say what the deck does now; the history behind a feature
/// (its issue, pull request or PRD) belongs in `docs/develop/` or in git.
/// Each entry is `(slug, text)`: a hit on that page whose prose contains that
/// text is accepted. Keep it short and give each entry a reason. An entry that
/// no longer matches anything fails the test, so the list cannot go stale.
const ALLOWED: &[(&str, &str)] = &[];

/// The prose of a Markdown page as `(line, text)` pieces, parsed with the
/// same CommonMark parser the site uses, so what a user sees or types verbatim
/// is left out: fenced and indented code blocks (a four-backtick fence holding
/// a three-backtick example included), code spans of any backtick count (a PR
/// badge such as `#1234 ⊙ ✓` is an example, not a reference), link
/// destinations (an anchor such as `(page.md#2-steps)`) and raw HTML. Link text
/// stays, so `[#164](…)` is still caught.
fn prose(markdown: &str) -> Vec<(usize, String)> {
    let line_of = |offset: usize| markdown[..offset].matches('\n').count() + 1;
    let mut in_code_block = 0usize;
    let mut pieces = Vec::new();
    for (event, range) in Parser::new_ext(markdown, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code_block += 1,
            Event::End(TagEnd::CodeBlock) => in_code_block -= 1,
            Event::Text(text) if in_code_block == 0 => {
                pieces.push((line_of(range.start), text.into_string()));
            }
            _ => {}
        }
    }
    pieces
}

/// Every tracker reference in `markdown`'s prose: `#` followed by digits
/// (not part of a word) and the word PRD.
fn references(markdown: &str) -> Vec<(usize, String, String)> {
    let pattern = Regex::new(r"(?:^|[^\w/#])(#\d+)\b|\b(PRDs?)\b").unwrap();
    let mut hits = Vec::new();
    for (number, text) in prose(markdown) {
        for captures in pattern.captures_iter(&text) {
            let found = captures.get(1).or_else(|| captures.get(2)).unwrap();
            hits.push((number, found.as_str().to_string(), text.clone()));
        }
    }
    hits
}

fn check(pages: &[(&str, &str)], allowed: &[(&str, &str)]) -> Result<(), String> {
    let mut failures = Vec::new();
    let mut used = vec![false; allowed.len()];
    for (slug, body) in pages {
        for (line_number, found, line) in references(body) {
            let exception = allowed
                .iter()
                .position(|(page, text)| page == slug && line.contains(text));
            match exception {
                Some(index) => used[index] = true,
                None => failures.push(format!(
                    "{slug}:{line_number}: `{found}` in \"{}\"",
                    line.trim()
                )),
            }
        }
    }
    for (index, (page, text)) in allowed.iter().enumerate() {
        if !used[index] {
            failures.push(format!(
                "allowlist entry ({page:?}, {text:?}) matches nothing; remove it"
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Published pages carry tracker references:\n{}\n\
             A user page says what DOT Deck does now. Remove the issue, pull request \
             or PRD reference; move the history a maintainer needs to docs/develop/ \
             (CLAUDE.md rule 21). An example of what the user sees or types belongs \
             in an inline code span.",
            failures.join("\n")
        ))
    }
}

/// Scenario: Read every page the real publication manifest lists and scan its
/// prose. Any issue or pull request number written as `#1234` outside code, or
/// the word PRD, fails the fast gate unless the named allowlist accepts it.
#[test]
fn published_pages_carry_no_tracker_references() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let pages = published_docs::read(&docs).unwrap();
    let bodies: Vec<_> = pages
        .iter()
        .map(|page| {
            let path = published_docs::page_source(&docs, page).unwrap();
            (page.slug.as_str(), fs::read_to_string(path).unwrap())
        })
        .collect();
    let bodies: Vec<_> = bodies
        .iter()
        .map(|(slug, body)| (*slug, body.as_str()))
        .collect();
    check(&bodies, ALLOWED).unwrap();
}

/// Scenario: Give the guard in-memory pages with references in prose, link
/// text, code spans, fences and link anchors. Only the prose and link-text
/// hits fail; an allowlisted line passes and an unused entry fails.
#[test]
fn tracker_reference_guard_skips_code_and_anchors() {
    let page = "# Page\n\
                Fixed in #1234 for the PRD.\n\
                Not on Windows ([#164](https://example.test/issues/164)).\n\
                The badge reads `#1234 ⊙ ✓`, see [steps](other.md#2-steps).\n\
                ```sh\n\
                gh pr view #99 # PRD\n\
                ```\n\
                Entity &#123; and colour #fff and word a#1 stay.\n\
                \n\
                A doubled span ``a `#77` b`` is code.\n\
                \n\
                ````md\n\
                ```\n\
                #88 PRD\n\
                ```\n\
                ````\n\
                After the fence, #42 is prose.\n";
    let error = check(&[("example", page)], &[]).unwrap_err();
    for expected in [
        "example:2: `#1234`",
        "example:2: `PRD`",
        "example:3: `#164`",
        "example:17: `#42`",
        "docs/develop/",
    ] {
        assert!(error.contains(expected), "{error}");
    }
    for unexpected in [":4:", ":6:", ":8:", ":10:", ":14:", "#77", "#88", "#99"] {
        assert!(!error.contains(unexpected), "{error}");
    }
    let clean = "# Page\nThe badge reads `#1234`.\n";
    check(&[("example", clean)], &[]).unwrap();
    check(&[("example", "Says #7 here.\n")], &[("example", "Says")]).unwrap();
    let stale = check(&[("example", clean)], &[("example", "Says")]).unwrap_err();
    assert!(stale.contains("matches nothing"), "{stale}");
}

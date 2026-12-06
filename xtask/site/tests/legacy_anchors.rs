use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use xtask_site::{heading_anchors, published_docs};

const LEGACY_ANCHORS: &str = include_str!("fixtures/legacy-anchors.txt");

// Requiring the old page to stay published is intentional: a page-level
// redirect alone does not establish that its successor preserves each fragment.
fn check_legacy_anchors(
    fixture: &str,
    published_bodies: &BTreeMap<&str, &str>,
) -> Result<(), String> {
    let current: BTreeMap<_, _> = published_bodies
        .iter()
        .map(|(slug, body)| (*slug, heading_anchors(body)))
        .collect();
    let mut missing = Vec::new();
    for entry in fixture.lines().map(str::trim) {
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let (slug, anchor) = entry
            .split_once('#')
            .expect("legacy fixture entries must be <slug>#<anchor>");
        if !current
            .get(slug)
            .is_some_and(|anchors| anchors.contains(anchor))
        {
            missing.push(entry);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Missing legacy heading anchors:\n{}\n\
             Keep each old page in docs/published.toml with its Markdown file. \
             For a moved section, add a pointer heading with the original heading text \
             byte for byte (preserving duplicate suffixes such as -1), under \
             '## Sections that moved to other pages' (desktop/voice uses \
             '## Sections that moved to other voice pages'), followed by \
             'Moved to [<title>](<page>.md#<anchor>).'.",
            missing.join("\n")
        ))
    }
}

/// Scenario: Compare every published heading URL captured before the docs trim
/// with the current published pages. Each URL must retain its page and heading,
/// including headings that now point readers to another page.
#[test]
fn every_legacy_published_heading_anchor_still_exists() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let pages = published_docs::read(&docs).unwrap();
    let bodies: Vec<_> = pages
        .iter()
        .map(|page| {
            let path = published_docs::page_source(&docs, page).unwrap();
            (page.slug.as_str(), fs::read_to_string(path).unwrap())
        })
        .collect();
    let published_bodies = bodies
        .iter()
        .map(|(slug, body)| (*slug, body.as_str()))
        .collect();
    check_legacy_anchors(LEGACY_ANCHORS, &published_bodies).unwrap();
}

/// Scenario: Remove an ordinary heading and the second occurrence of a repeated
/// heading from an in-memory page. The guard reports both missing URLs, ignores
/// fenced examples and accepts the restored headings.
#[test]
fn legacy_anchor_check_reports_missing_headings_and_duplicate_suffixes() {
    let fixture = "# Example baseline\nexample#kept\nexample#removed\nexample#turn-it-on\nexample#turn-it-on-1\n";
    let truncated = "# Kept\n## Turn it on\n```md\n## Removed\n## Turn it on\n```\n";
    let error =
        check_legacy_anchors(fixture, &BTreeMap::from([("example", truncated)])).unwrap_err();
    let missing: BTreeSet<_> = error
        .lines()
        .filter(|line| line.starts_with("example#"))
        .collect();
    assert_eq!(
        missing,
        BTreeSet::from(["example#removed", "example#turn-it-on-1"])
    );
    assert!(error.contains("pointer heading"), "{error}");
    assert!(
        error.contains("Moved to [<title>](<page>.md#<anchor>)."),
        "{error}"
    );

    let restored = format!("{truncated}\n### Removed\n### Turn it on\n");
    check_legacy_anchors(fixture, &BTreeMap::from([("example", restored.as_str())])).unwrap();
}

/// Scenario: Unpublish an old page while retaining another page with identical
/// headings. The guard still reports every legacy URL on the unpublished page.
#[test]
fn legacy_anchor_check_rejects_an_unpublished_page() {
    let error = check_legacy_anchors(
        "old#turn-it-on\nold#turn-it-on-1\n",
        &BTreeMap::from([("successor", "# Turn it on\n## Turn it on\n")]),
    )
    .unwrap_err();
    assert!(
        error.contains("\nold#turn-it-on\nold#turn-it-on-1\n"),
        "{error}"
    );
    assert!(error.contains("docs/published.toml"), "{error}");
}

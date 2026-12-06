use std::fs;
use std::path::Path;

use xtask_site::{SiteConfig, build, published_docs};

// Measured 2026-12-06 after the second trim, which cut rather than split: the
// largest page, desktop/daemons.md, was about 7,300 approximate tokens; 44
// pages totalled about 177,200 tokens (rounding each page). The page and
// total caps leave about 9% and 11% room. When a page reaches its cap, cut
// repetition and implementation detail (into docs/develop/, CLAUDE.md rule
// 21) before splitting by user goal, preserving old anchors; do not simply
// raise the cap.
// The total is a growth budget, not a context-window fit.
const PAGE_TOKENS: usize = 8_000;
const TOTAL_TOKENS: usize = 200_000;
// The largest area bundle was orchestration: about 49,700 tokens including
// generated headers and page markers. Split an area when it outgrows this
// budget. The full corpus shares the total cap, with its generated overhead
// counted; the small llms.txt index shares the page cap.
const AREA_TOKENS: usize = 60_000;

/// Approximate tokens as UTF-8 bytes / 4, rounded up per document. This is a
/// deterministic growth proxy for these mostly English docs without adding a
/// tokenizer dependency; it is not an exact model-specific context estimate.
fn tokens(bytes: usize) -> usize {
    bytes.div_ceil(4)
}

fn over_budget(name: &str, bytes: usize, cap: usize) -> Option<String> {
    let size = tokens(bytes);
    (size > cap)
        .then(|| format!("{name}: {size} approximate tokens ({bytes} bytes), cap {cap} tokens"))
}

fn finish(failures: Vec<String>) -> Result<(), String> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Published docs exceed their token budget:\n{}\n\
             Trim implementation detail into docs/develop/ or split by user goal \
             (CLAUDE.md rule 21), preserving legacy URLs and anchors. \
             Split oversized area bundles; do not simply raise the caps.",
            failures.join("\n")
        ))
    }
}

fn check_pages(pages: &[(&str, usize)], page_cap: usize, total_cap: usize) -> Result<(), String> {
    let mut failures: Vec<_> = pages
        .iter()
        .filter_map(|(name, bytes)| over_budget(name, *bytes, page_cap))
        .collect();
    let total_tokens: usize = pages.iter().map(|(_, bytes)| tokens(*bytes)).sum();
    if total_tokens > total_cap {
        let total_bytes: usize = pages.iter().map(|(_, bytes)| bytes).sum();
        failures.push(format!(
            "published total: {total_tokens} approximate tokens ({total_bytes} bytes), \
             cap {total_cap} tokens"
        ));
    }
    finish(failures)
}

/// Scenario: Read the real publication manifest and its Markdown pages. Report
/// each oversized page and the combined size so docs growth fails the fast gate.
#[test]
fn the_real_published_pages_fit_the_token_budget() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let pages = published_docs::read(&docs).unwrap();
    let sizes: Vec<_> = pages
        .iter()
        .map(|page| {
            let source = published_docs::page_source(&docs, page).unwrap();
            (page.slug.as_str(), fs::read(source).unwrap().len())
        })
        .collect();
    check_pages(&sizes, PAGE_TOKENS, TOTAL_TOKENS).unwrap();
}

/// Scenario: Build the real site and measure the text an agent can fetch from
/// its index, full corpus and area bundles, including generated headers and
/// page markers. Each output must fit its corresponding token budget.
#[test]
fn the_real_llms_outputs_fit_the_token_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let site = build(&SiteConfig::from_workspace(&root)).unwrap();
    let mut failures = Vec::new();
    for (name, cap) in [("llms.txt", PAGE_TOKENS), ("llms-full.txt", TOTAL_TOKENS)] {
        let bytes = site.files.get(name).expect("site contains its LLM indexes");
        failures.extend(over_budget(name, bytes.len(), cap));
    }
    let mut areas = 0;
    for (name, bytes) in &site.files {
        if name.starts_with("llms-") && name.ends_with(".txt") && name != "llms-full.txt" {
            areas += 1;
            failures.extend(over_budget(name, bytes.len(), AREA_TOKENS));
        }
    }
    assert!(areas > 0, "site contains no area bundles");
    finish(failures).unwrap();
}

/// Scenario: Give the guard two oversized in-memory pages and a combined size
/// above the total cap. Its failure lists both pages, the total and the remedy;
/// exact-cap documents pass and partial tokens round up.
#[test]
fn token_budget_reports_every_oversized_page_and_total() {
    let error = check_pages(&[("first", 9), ("second", 13)], 2, 6).unwrap_err();
    for expected in [
        "first: 3 approximate tokens (9 bytes), cap 2 tokens",
        "second: 4 approximate tokens (13 bytes), cap 2 tokens",
        "published total: 7 approximate tokens (22 bytes), cap 6 tokens",
        "docs/develop/",
        "split by user goal",
        "preserving legacy URLs and anchors",
        "do not simply raise the caps",
    ] {
        assert!(error.contains(expected), "{error}");
    }
    check_pages(&[("first", 8), ("second", 8)], 2, 4).unwrap();
    check_pages(&[("first", 8), ("second", 8)], 2, 3).unwrap_err();
    check_pages(&[("first", 9)], 2, 100).unwrap_err();
    assert_eq!([tokens(0), tokens(1), tokens(4), tokens(5)], [0, 1, 1, 2]);
}

//! PRD #77 Decision 31 — `cargo xtask list-tests`.
//!
//! Emits a Markdown report of every synthetic-test delta between the
//! current branch and `origin/main`. Used by the orchestrator before
//! delegating release (per Decision 31) so the user agrees with the
//! synthetic-test inventory before the merge, and by PR reviewers as
//! a one-command answer to "which tests changed in this branch?".
//!
//! The four sections always print, even when empty (`_(none)_`), so
//! the report's structure is stable for downstream consumers (the
//! orchestrator pastes it verbatim).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use regex::Regex;

use xtask_docs::{CatalogEntry, DocsConfig, parse_catalog};

use crate::paths::slash_path;

/// One synthetic test as observed at a single git ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestEntry {
    pub spec_id: String,
    pub fn_name: String,
    /// Path relative to the repo root, e.g. `tests/e2e_hook_delivery.rs`.
    pub file: String,
    /// The inline modules the function sits in within `file`, joined with
    /// `::` (e.g. `tests::deeper`); empty at the file's top level. Two
    /// sibling modules can each hold a function of the same name.
    pub module_path: String,
    /// `/// Scenario:` doc comment with paragraph breaks preserved.
    /// Empty string when the test has no Scenario comment (linkage-check
    /// rule 7 catches this separately).
    pub scenario: String,
    /// Stable fingerprint of the test function body — token stream
    /// serialized to text. Two functions with identical bodies produce
    /// the same fingerprint, so a Same-id-different-fingerprint pair
    /// flags a body modification.
    pub body_fingerprint: String,
}

/// What changed about an existing `#[spec]` test between merge-base
/// and HEAD. At least one of `scenario_changed` or `body_changed` is
/// always true for modified entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModifiedRow {
    pub spec_id: String,
    pub fn_name: String,
    pub file: String,
    pub scenario_changed: bool,
    pub body_changed: bool,
}

/// One catalog entry whose prose body changed between refs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogProseRow {
    pub spec_id: String,
    /// Human-readable summary of which catalog fields changed
    /// (`headline`, `Asserts`, etc.).
    pub what_changed: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowlistChange {
    Added,
    Removed,
}

/// One allowlist line that was added or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowlistRow {
    pub spec_id: String,
    pub change: AllowlistChange,
    /// Inline comment on the allowlist line, if any (the `# foo` tail).
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Public entrypoint
// ---------------------------------------------------------------------------

/// Build the synthetic-test inventory report against `origin/main`.
/// `workspace_root` is the repo root (where the workspace `Cargo.toml`
/// lives). Returns the rendered Markdown.
pub fn run(workspace_root: &Path) -> Result<String, String> {
    let merge_base = git_merge_base()?;

    let base_tests = collect_tests_at_ref(&merge_base)?;
    let head_tests = collect_tests_on_disk(workspace_root)?;

    let base_catalog = parse_catalog_at_ref(workspace_root, &merge_base)?;
    let head_catalog = parse_catalog_on_disk(workspace_root)?;

    let base_allowlist = read_allowlist_at_ref(&merge_base)?;
    let head_allowlist = read_allowlist_on_disk(workspace_root)?;

    let created = compute_created(&base_tests, &head_tests);
    let modified = compute_modified(&base_tests, &head_tests);
    let catalog_delta = compute_catalog_prose_delta(&base_catalog, &head_catalog);
    let allowlist_delta = compute_allowlist_delta(&base_allowlist, &head_allowlist);

    Ok(render_markdown(
        &created,
        &modified,
        &catalog_delta,
        &allowlist_delta,
        &head_catalog,
    ))
}

// ---------------------------------------------------------------------------
// Pure helpers — covered by unit tests in this file
// ---------------------------------------------------------------------------

/// Every `#[spec]` test found at one ref, grouped by catalog id. An id
/// can carry more than one test (issue #2496), so each id maps to all of
/// them, sorted by `(file, module_path, fn_name)`.
pub type Inventory = BTreeMap<String, Vec<TestEntry>>;

/// The tests under one id at the base and at HEAD, paired with each other.
/// A base test and a HEAD test pair when they have the same file, module
/// path and function name; each base test pairs at most once. When that
/// leaves exactly one test unpaired on each side, those two pair as well,
/// but only if the id has a single test at each ref (as before issue
/// #2496), or the two share a file or a function name. That keeps a test
/// that moved file or was renamed compared rather than reported as new,
/// without pairing a deleted test with an unrelated new one under an id
/// several tests share.
fn pair_tests<'a>(
    base: &'a [TestEntry],
    head: &'a [TestEntry],
) -> (Vec<(&'a TestEntry, &'a TestEntry)>, Vec<&'a TestEntry>) {
    let same_test = |b: &TestEntry, h: &TestEntry| {
        b.file == h.file && b.module_path == h.module_path && b.fn_name == h.fn_name
    };
    let mut base_used = vec![false; base.len()];
    let mut pairs = Vec::new();
    let mut unpaired_head = Vec::new();
    for h in head {
        let found = base
            .iter()
            .enumerate()
            .find(|(i, b)| !base_used[*i] && same_test(b, h));
        match found {
            Some((i, b)) => {
                base_used[i] = true;
                pairs.push((b, h));
            }
            None => unpaired_head.push(h),
        }
    }
    let unpaired_base: Vec<&TestEntry> = base
        .iter()
        .zip(&base_used)
        .filter(|(_, used)| !**used)
        .map(|(b, _)| b)
        .collect();
    if let ([b], [h]) = (unpaired_base.as_slice(), unpaired_head.as_slice()) {
        let lone_on_both_sides = base.len() == 1 && head.len() == 1;
        if lone_on_both_sides || b.file == h.file || b.fn_name == h.fn_name {
            pairs.push((b, h));
            unpaired_head.clear();
        }
    }
    (pairs, unpaired_head)
}

/// HEAD tests with no counterpart at the base: every test under an id the
/// base does not have, plus a test added under an id the base already has.
/// Sorted by spec_id, then file and function name.
pub fn compute_created(base: &Inventory, head: &Inventory) -> Vec<TestEntry> {
    let mut out: Vec<TestEntry> = Vec::new();
    for (id, head_tests) in head {
        let base_tests = base.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let (_, unpaired) = pair_tests(base_tests, head_tests);
        out.extend(unpaired.into_iter().cloned());
    }
    out.sort_by(|a, b| (&a.spec_id, &a.file, &a.fn_name).cmp(&(&b.spec_id, &b.file, &b.fn_name)));
    out
}

/// Tests present at both refs, paired as [`pair_tests`] describes, where
/// either the function body or the Scenario doc comment differs. Sorted by
/// spec_id, then file and function name.
pub fn compute_modified(base: &Inventory, head: &Inventory) -> Vec<ModifiedRow> {
    let mut out: Vec<ModifiedRow> = Vec::new();
    for (id, head_tests) in head {
        let Some(base_tests) = base.get(id) else {
            continue;
        };
        let (pairs, _) = pair_tests(base_tests, head_tests);
        for (base_entry, head_entry) in pairs {
            let scenario_changed = base_entry.scenario != head_entry.scenario;
            let body_changed = base_entry.body_fingerprint != head_entry.body_fingerprint;
            if scenario_changed || body_changed {
                out.push(ModifiedRow {
                    spec_id: id.clone(),
                    fn_name: head_entry.fn_name.clone(),
                    file: head_entry.file.clone(),
                    scenario_changed,
                    body_changed,
                });
            }
        }
    }
    out.sort_by(|a, b| (&a.spec_id, &a.file, &a.fn_name).cmp(&(&b.spec_id, &b.file, &b.fn_name)));
    out
}

/// Catalog entries present in both refs whose prose body (any non-id
/// field) changed. Entries added or removed are NOT surfaced here —
/// those are captured by the test-side Created section (catalog adds
/// without a test trip the "catalog ID without test" rule 1 anyway).
pub fn compute_catalog_prose_delta(
    base: &BTreeMap<String, CatalogEntry>,
    head: &BTreeMap<String, CatalogEntry>,
) -> Vec<CatalogProseRow> {
    let mut out: Vec<CatalogProseRow> = Vec::new();
    for (id, head_entry) in head {
        let Some(base_entry) = base.get(id) else {
            continue;
        };
        let mut diffs: Vec<&str> = Vec::new();
        if base_entry.headline != head_entry.headline {
            diffs.push("headline");
        }
        if base_entry.layer != head_entry.layer {
            diffs.push("Layer");
        }
        if base_entry.agent != head_entry.agent {
            diffs.push("Agent");
        }
        if base_entry.asserts != head_entry.asserts {
            diffs.push("Asserts");
        }
        if base_entry.does_not_assert != head_entry.does_not_assert {
            diffs.push("Does not assert");
        }
        if base_entry.platform_coverage != head_entry.platform_coverage {
            diffs.push("Platform coverage");
        }
        if base_entry.cost_note != head_entry.cost_note {
            diffs.push("Cost note");
        }
        if diffs.is_empty() {
            continue;
        }
        out.push(CatalogProseRow {
            spec_id: id.clone(),
            what_changed: diffs.join(", "),
        });
    }
    out.sort_by(|a, b| a.spec_id.cmp(&b.spec_id));
    out
}

/// Lines added or removed in `xtask/linkage-check/m2.allowlist`. A
/// catalog ID promoted off the allowlist (because a test landed in
/// the branch) shows up as Removed; a new allowlist entry shows up as
/// Added.
pub fn compute_allowlist_delta(base: &str, head: &str) -> Vec<AllowlistRow> {
    let base_set: BTreeMap<String, Option<String>> = parse_allowlist(base);
    let head_set: BTreeMap<String, Option<String>> = parse_allowlist(head);

    let mut out: Vec<AllowlistRow> = Vec::new();
    for (id, reason) in &head_set {
        if !base_set.contains_key(id) {
            out.push(AllowlistRow {
                spec_id: id.clone(),
                change: AllowlistChange::Added,
                reason: reason.clone(),
            });
        }
    }
    for (id, reason) in &base_set {
        if !head_set.contains_key(id) {
            out.push(AllowlistRow {
                spec_id: id.clone(),
                change: AllowlistChange::Removed,
                reason: reason.clone(),
            });
        }
    }
    out.sort_by(|a, b| match a.spec_id.cmp(&b.spec_id) {
        std::cmp::Ordering::Equal => a.change.cmp(&b.change),
        other => other,
    });
    out
}

/// Parse an allowlist text body into `id -> Option<reason-comment>`.
/// Lines may have an inline `# foo` comment after the id; both halves
/// are preserved. Blank lines and full-line comments are ignored.
fn parse_allowlist(text: &str) -> BTreeMap<String, Option<String>> {
    let mut out: BTreeMap<String, Option<String>> = BTreeMap::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((id_part, comment_part)) = trimmed.split_once('#') {
            let id = id_part.trim().to_string();
            let reason = comment_part.trim().to_string();
            if !id.is_empty() {
                out.insert(
                    id,
                    if reason.is_empty() {
                        None
                    } else {
                        Some(reason)
                    },
                );
            }
        } else {
            out.insert(trimmed.to_string(), None);
        }
    }
    out
}

impl PartialOrd for AllowlistChange {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AllowlistChange {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn ordinal(c: &AllowlistChange) -> u8 {
            match c {
                AllowlistChange::Added => 0,
                AllowlistChange::Removed => 1,
            }
        }
        ordinal(self).cmp(&ordinal(other))
    }
}

// ---------------------------------------------------------------------------
// syn-based source parsing (testable via collect_tests_from_sources)
// ---------------------------------------------------------------------------

/// Parse a set of `(file_path, source_text)` pairs into the per-id
/// inventory. The path is preserved verbatim so it can be displayed
/// in the rendered report.
pub fn collect_tests_from_sources(sources: &[(String, String)]) -> Result<Inventory, String> {
    let mut out: Inventory = BTreeMap::new();
    for (path, source) in sources {
        let parsed = match syn::parse_file(source) {
            Ok(p) => p,
            Err(e) => return Err(format!("parse {path}: {e}")),
        };
        // PRD #83: recurse into inline `mod` blocks so `#[spec]` tests
        // that live inside `#[cfg(test)] mod tests { … }` (e.g. the
        // `tabs/selection/*` unit tests in `src/tab.rs`) are found, not
        // just top-level test fns in `tests/`. Mirrors the docs
        // generator's `collect_spec_tests_from_items` walk.
        collect_entries_from_items(&parsed.items, path, "", &mut out);
    }
    // The two refs read their files in different orders (`git ls-tree` at
    // the base, `read_dir` at HEAD), so sort each id's tests to make the
    // inventory independent of that order.
    for tests in out.values_mut() {
        tests.sort_by(|a, b| {
            (&a.file, &a.module_path, &a.fn_name).cmp(&(&b.file, &b.module_path, &b.fn_name))
        });
    }
    Ok(out)
}

/// Recurse through `items`, recording every `#[spec]`-annotated fn into
/// `out`. Items inside inline `Item::Mod { content: Some(_) }` are
/// walked the same way; external `mod foo;` declarations (no inline
/// body) are skipped — resolving them would need a separate file read.
fn collect_entries_from_items(
    items: &[syn::Item],
    path: &str,
    module_path: &str,
    out: &mut Inventory,
) {
    for item in items {
        match item {
            syn::Item::Fn(item_fn) => {
                if let Some(spec_id) = read_spec_attr(&item_fn.attrs) {
                    let fn_name = item_fn.sig.ident.to_string();
                    let scenario = read_scenario_doc(&item_fn.attrs).unwrap_or_default();
                    let body_fingerprint = fingerprint_block(&item_fn.block);
                    out.entry(spec_id.clone()).or_default().push(TestEntry {
                        spec_id,
                        fn_name,
                        file: path.to_string(),
                        module_path: module_path.to_string(),
                        scenario,
                        body_fingerprint,
                    });
                }
            }
            syn::Item::Mod(item_mod) => {
                if let Some((_, nested_items)) = &item_mod.content {
                    let name = item_mod.ident.to_string();
                    let nested_path = if module_path.is_empty() {
                        name
                    } else {
                        format!("{module_path}::{name}")
                    };
                    collect_entries_from_items(nested_items, path, &nested_path, out);
                }
            }
            _ => {}
        }
    }
}

fn read_spec_attr(attrs: &[syn::Attribute]) -> Option<String> {
    for attr in attrs {
        if !attr.path().is_ident("spec") {
            continue;
        }
        let parsed: Result<syn::LitStr, _> = attr.parse_args();
        if let Ok(lit) = parsed {
            return Some(lit.value());
        }
    }
    None
}

fn read_scenario_doc(attrs: &[syn::Attribute]) -> Option<String> {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| {
            let mv: syn::MetaNameValue = a.meta.require_name_value().ok().cloned()?;
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = mv.value
            {
                Some(s.value())
            } else {
                None
            }
        })
        .collect();
    let scenario_marker = Regex::new(r"(?i)^\s*scenario(?:\s*:|\s+|\s*$)").expect("scenario regex");
    let start = lines.iter().position(|l| scenario_marker.is_match(l))?;
    let first_line = scenario_marker
        .replace(&lines[start], "")
        .trim()
        .to_string();
    let mut current: Vec<String> = Vec::new();
    if !first_line.is_empty() {
        current.push(first_line);
    }
    for line in lines.iter().skip(start + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if scenario_marker.is_match(line) {
            break;
        }
        current.push(trimmed.to_string());
    }
    if current.is_empty() {
        None
    } else {
        Some(current.join(" "))
    }
}

fn fingerprint_block(block: &syn::Block) -> String {
    use quote_compat::quote_to_string;
    quote_to_string(block)
}

/// Minimal `quote!`-free token-to-string helper for fingerprinting.
/// `syn`'s `Block` doesn't expose its source bytes directly; we walk
/// the underlying token stream and serialize via `Display`. Two
/// functionally-identical bodies stringify identically; whitespace
/// only differences vanish (token tree is whitespace-insensitive).
mod quote_compat {
    use proc_macro2::TokenStream;
    use syn::__private::ToTokens;

    pub fn quote_to_string<T: ToTokens>(value: &T) -> String {
        let mut ts = TokenStream::new();
        value.to_tokens(&mut ts);
        ts.to_string()
    }
}

/// First sentence of a scenario doc comment, for the Created-row
/// `Scenario` column. Falls back to the whole scenario if there's no
/// `.` boundary.
pub fn first_sentence(scenario: &str) -> String {
    if scenario.is_empty() {
        return "(missing /// Scenario:)".to_string();
    }
    match scenario.find(". ") {
        Some(idx) => scenario[..idx + 1].to_string(),
        None => scenario.to_string(),
    }
}

/// Derive a one-word layer label from the spec id + catalog entry.
///
/// The catalog `Layer:` field is free prose after the token, e.g.
/// `L2 (re-sequenced from L1: ...)`. We must read the layer TOKEN that
/// immediately follows the marker (the first whitespace-delimited word),
/// NOT match `L1`/`L2` anywhere in the line — otherwise the `L1` inside a
/// parenthetical explanation would wrongly win over the real `L2` token.
pub fn layer_label(spec_id: &str, catalog_entry: Option<&CatalogEntry>) -> String {
    if let Some(entry) = catalog_entry
        && let Some(layer) = entry.layer.as_deref()
        && layer_token_is_l1(layer)
    {
        return "L1".to_string();
    }
    if spec_id.starts_with("chain-smoke/") {
        return "chain-smoke".to_string();
    }
    "L2 synthetic".to_string()
}

/// Whether the FIRST token of a catalog `Layer:` value is `L1` (case- and
/// surrounding-punctuation-insensitive), e.g. `L1`, `L1 (ratatui).`, `L1.`.
/// `L2 (re-sequenced from L1: ...)` → `false` (the leading token is `L2`).
fn layer_token_is_l1(layer: &str) -> bool {
    layer
        .split_whitespace()
        .next()
        .map(|tok| tok.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .is_some_and(|tok| tok.eq_ignore_ascii_case("l1"))
}

// ---------------------------------------------------------------------------
// Markdown rendering
// ---------------------------------------------------------------------------

pub fn render_markdown(
    created: &[TestEntry],
    modified: &[ModifiedRow],
    catalog_delta: &[CatalogProseRow],
    allowlist_delta: &[AllowlistRow],
    head_catalog: &BTreeMap<String, CatalogEntry>,
) -> String {
    let mut s = String::new();
    s.push_str("# Synthetic-test inventory\n\n");

    s.push_str("## Created in this branch\n\n");
    if created.is_empty() {
        s.push_str("_(none)_\n\n");
    } else {
        s.push_str("| Catalog ID | Layer | Function | File | Scenario |\n");
        s.push_str("|---|---|---|---|---|\n");
        for t in created {
            let layer = layer_label(&t.spec_id, head_catalog.get(&t.spec_id));
            s.push_str(&format!(
                "| {} | {} | `{}` | `{}` | {} |\n",
                t.spec_id,
                layer,
                t.fn_name,
                t.file,
                escape_table_cell(&first_sentence(&t.scenario)),
            ));
        }
        s.push('\n');
    }

    s.push_str("## Modified in this branch\n\n");
    if modified.is_empty() {
        s.push_str("_(none)_\n\n");
    } else {
        s.push_str("| Catalog ID | Function | File | What changed |\n");
        s.push_str("|---|---|---|---|\n");
        for m in modified {
            let mut what: Vec<&str> = Vec::new();
            if m.scenario_changed {
                what.push("Scenario");
            }
            if m.body_changed {
                what.push("body");
            }
            s.push_str(&format!(
                "| {} | `{}` | `{}` | {} |\n",
                m.spec_id,
                m.fn_name,
                m.file,
                what.join(", "),
            ));
        }
        s.push('\n');
    }

    s.push_str("## Catalog entries with prose changes\n\n");
    if catalog_delta.is_empty() {
        s.push_str("_(none)_\n\n");
    } else {
        s.push_str("| Catalog ID | What changed |\n");
        s.push_str("|---|---|\n");
        for c in catalog_delta {
            s.push_str(&format!(
                "| {} | {} |\n",
                c.spec_id,
                escape_table_cell(&c.what_changed),
            ));
        }
        s.push('\n');
    }

    s.push_str("## Linkage-allowlist deltas\n\n");
    if allowlist_delta.is_empty() {
        s.push_str("_(none)_\n");
    } else {
        s.push_str("| Catalog ID | Change | Reason |\n");
        s.push_str("|---|---|---|\n");
        for a in allowlist_delta {
            let change = match a.change {
                AllowlistChange::Added => "added",
                AllowlistChange::Removed => "removed",
            };
            let reason = a.reason.as_deref().unwrap_or("");
            s.push_str(&format!(
                "| {} | {} | {} |\n",
                a.spec_id,
                change,
                escape_table_cell(reason),
            ));
        }
    }

    s
}

fn escape_table_cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

// ---------------------------------------------------------------------------
// I/O — git + filesystem
// ---------------------------------------------------------------------------

fn git_merge_base() -> Result<String, String> {
    let out = Command::new("git")
        .args(["merge-base", "HEAD", "origin/main"])
        .output()
        .map_err(|e| format!("invoke git merge-base: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git merge-base HEAD origin/main failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() {
        return Err("git merge-base returned empty output".to_string());
    }
    Ok(sha)
}

fn git_show(reference: &str, path: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["show", &format!("{reference}:{path}")])
        .output()
        .map_err(|e| format!("invoke git show {reference}:{path}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git show {reference}:{path} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_ls_tree(reference: &str, path: &str) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .args(["ls-tree", "-r", "--name-only", reference, path])
        .output()
        .map_err(|e| format!("invoke git ls-tree {reference} {path}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-tree {reference} {path} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.to_string())
        .collect())
}

fn collect_tests_at_ref(reference: &str) -> Result<Inventory, String> {
    let mut sources: Vec<(String, String)> = Vec::new();
    for f in git_ls_tree(reference, "tests")? {
        if !f.ends_with(".rs") {
            continue;
        }
        // Skip the harness module itself — it carries no #[spec] but
        // is huge and slows the parse for no reason.
        if f == "tests/common/lib.rs" {
            continue;
        }
        let body = git_show(reference, &f)?;
        sources.push((f, body));
    }
    // src/ — PRD #83: the library crate can hold `#[spec]` tests too
    // (e.g. `src/tab.rs`). Only keep files that carry a `#[spec(` so a
    // ref's whole `src/` tree isn't syn-parsed, matching the on-disk and
    // docs-generator approach. (Scanning `src/` at BOTH refs keeps a
    // src-resident test that existed at merge-base out of the Created
    // section and into Modified, as expected.)
    let mut library = git_ls_tree(reference, "src")?;
    library.extend(git_ls_tree(reference, "crates")?);
    for f in library {
        if !f.ends_with(".rs") {
            continue;
        }
        let body = git_show(reference, &f)?;
        if !body.contains("#[spec(") {
            continue;
        }
        sources.push((f, body));
    }
    collect_tests_from_sources(&sources)
}

fn collect_tests_on_disk(root: &Path) -> Result<Inventory, String> {
    let mut sources: Vec<(String, String)> = Vec::new();
    // tests/ — parse every .rs (minus the huge spec-less harness module).
    let tests_dir = root.join("tests");
    walk_rs_files(&tests_dir, &mut |abs_path| {
        if abs_path.ends_with("common/lib.rs") {
            return Ok(());
        }
        let rel = rel_to_root(root, abs_path)?;
        let body = std::fs::read_to_string(abs_path)
            .map_err(|e| format!("read {}: {e}", abs_path.display()))?;
        sources.push((rel, body));
        Ok(())
    })?;
    // src/ — PRD #83: `#[spec]` tests also live in the library crate
    // (e.g. `src/tab.rs`). Pre-filter to files that actually carry a
    // `#[spec(` so we don't syn-parse the whole crate every run, matching
    // the docs generator's approach.
    // `crates/` the same way: its members keep their tests with their code.
    let mut library = |abs_path: &Path| {
        let body = std::fs::read_to_string(abs_path)
            .map_err(|e| format!("read {}: {e}", abs_path.display()))?;
        if !body.contains("#[spec(") {
            return Ok(());
        }
        let rel = rel_to_root(root, abs_path)?;
        sources.push((rel, body));
        Ok(())
    };
    walk_rs_files(&root.join("src"), &mut library)?;
    walk_rs_files(&root.join("crates"), &mut library)?;
    collect_tests_from_sources(&sources)
}

/// The repo-relative path of a walked file, spelled the way [`TestEntry::file`]
/// promises: `/`-separated on every platform.
///
/// `abs_path` comes out of [`walk_rs_files`], so its separators are the host's,
/// and `to_string_lossy` — what this used to end with — keeps them, so on
/// Windows the inventory tables printed `tests\e2e_foo.rs` (issue #831).
/// At the time this was display-only — [`compute_created`] and
/// [`compute_modified`] keyed on `spec_id` and compared only `scenario` and
/// `body_fingerprint`, never `file` — which is why this was cosmetic rather
/// than a wrong report. Since issue #2496 the pairing does read `file`, so a
/// separator that differed between the two sides could now unpair a test that
/// shares its id with another. It is
/// still worth fixing at the source: the same field is filled from
/// `git ls-tree` output on the base side ([`collect_tests_at_ref`]), which is
/// always forward-slashed, so one field had two producers that disagreed by
/// platform, and one added assertion on it would have gone red on
/// `build-windows`.
///
/// Normalising here, where the string is built, rather than at each print site
/// keeps the promise in one place. See [`slash_path`] for why it is a component
/// walk and not a `\` → `/` replacement.
fn rel_to_root(root: &Path, abs_path: &Path) -> Result<String, String> {
    let rel = abs_path
        .strip_prefix(root)
        .map_err(|e| format!("strip prefix {}: {e}", abs_path.display()))?;
    Ok(slash_path(rel))
}

fn walk_rs_files(
    dir: &Path,
    visit: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("read_dir {}: {e}", dir.display())),
    };
    for entry in rd {
        let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
        let p = entry.path();
        let meta = std::fs::symlink_metadata(&p)
            .map_err(|e| format!("symlink_metadata {}: {e}", p.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            walk_rs_files(&p, visit)?;
        } else if ft.is_file() && p.extension().and_then(|e| e.to_str()) == Some("rs") {
            visit(&p)?;
        }
    }
    Ok(())
}

fn parse_catalog_at_ref(
    workspace_root: &Path,
    reference: &str,
) -> Result<BTreeMap<String, CatalogEntry>, String> {
    // The catalog lives at `tests/CATALOG.md` (relocated out of the archived
    // PRD #77 file). On a base ref that predates the move the file is absent;
    // treat that like an empty catalog (mirrors `read_allowlist_at_ref`) so
    // the diff just shows the entries as added rather than failing.
    let catalog_rel = "tests/CATALOG.md";
    let body = match git_show(reference, catalog_rel) {
        Ok(s) => s,
        Err(_) => return Ok(BTreeMap::new()),
    };
    // parse_catalog wants a file path; stage the body in a tempfile.
    let tmp = tempfile_for_catalog(workspace_root, &body)?;
    let result = parse_catalog(&tmp);
    let _ = std::fs::remove_file(&tmp);
    result
}

fn parse_catalog_on_disk(workspace_root: &Path) -> Result<BTreeMap<String, CatalogEntry>, String> {
    let config = DocsConfig::from_workspace(workspace_root);
    parse_catalog(&config.catalog_path)
}

fn tempfile_for_catalog(workspace_root: &Path, body: &str) -> Result<PathBuf, String> {
    let dir = workspace_root.join("target");
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = dir.join(format!(
        "xtask-list-tests-catalog-{}-{nanos}.md",
        std::process::id()
    ));
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

fn read_allowlist_at_ref(reference: &str) -> Result<String, String> {
    let path = "xtask/linkage-check/m2.allowlist";
    // A branch where the allowlist was removed entirely would error
    // here, but the path is load-bearing so we treat the failure as
    // an empty allowlist rather than a fatal.
    match git_show(reference, path) {
        Ok(s) => Ok(s),
        Err(_) => Ok(String::new()),
    }
}

fn read_allowlist_on_disk(workspace_root: &Path) -> Result<String, String> {
    let path = workspace_root
        .join("xtask")
        .join("linkage-check")
        .join("m2.allowlist");
    match std::fs::read_to_string(&path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(spec_id: &str, fn_name: &str, scenario: &str, body: &str) -> TestEntry {
        TestEntry {
            spec_id: spec_id.to_string(),
            fn_name: fn_name.to_string(),
            file: format!("tests/e2e_{}.rs", spec_id.replace('/', "_")),
            module_path: String::new(),
            scenario: scenario.to_string(),
            body_fingerprint: body.to_string(),
        }
    }

    fn cat_entry(id: &str, headline: &str, asserts: &str) -> CatalogEntry {
        CatalogEntry {
            id: id.to_string(),
            headline: headline.to_string(),
            layer: Some("L2.".to_string()),
            agent: None,
            asserts: Some(asserts.to_string()),
            does_not_assert: None,
            platform_coverage: None,
            cost_note: None,
        }
    }

    #[test]
    fn created_section_lists_only_ids_new_in_head() {
        let mut base: Inventory = BTreeMap::new();
        base.insert(
            "hooks/delivery/001".to_string(),
            vec![entry("hooks/delivery/001", "delivery_001_x", "x", "body-a")],
        );
        let mut head: Inventory = base.clone();
        head.insert(
            "dashboard/pane/005".to_string(),
            vec![entry(
                "dashboard/pane/005",
                "pane_005_y",
                "Render a card",
                "body-b",
            )],
        );
        head.insert(
            "chain-smoke/claude/002".to_string(),
            vec![entry(
                "chain-smoke/claude/002",
                "claude_002_z",
                "Drive Claude end to end",
                "body-c",
            )],
        );

        let created = compute_created(&base, &head);
        // hooks/delivery/001 is in both → not Created.
        // Sorted by spec_id: chain-smoke/claude/002 comes before
        // dashboard/pane/005.
        assert_eq!(created.len(), 2);
        assert_eq!(created[0].spec_id, "chain-smoke/claude/002");
        assert_eq!(created[1].spec_id, "dashboard/pane/005");
    }

    #[test]
    fn modified_section_lists_ids_with_changed_body_or_scenario() {
        let mut base: Inventory = BTreeMap::new();
        base.insert(
            "hooks/delivery/001".to_string(),
            vec![entry(
                "hooks/delivery/001",
                "delivery_001_x",
                "Original.",
                "body-a",
            )],
        );
        base.insert(
            "hooks/delivery/002".to_string(),
            vec![entry(
                "hooks/delivery/002",
                "delivery_002_x",
                "Same.",
                "body-x",
            )],
        );
        base.insert(
            "hooks/delivery/003".to_string(),
            vec![entry(
                "hooks/delivery/003",
                "delivery_003_x",
                "Same.",
                "body-y",
            )],
        );

        let mut head: Inventory = base.clone();
        // Scenario change only.
        head.get_mut("hooks/delivery/001").unwrap()[0].scenario = "Updated narrative.".to_string();
        // Body change only.
        head.get_mut("hooks/delivery/002").unwrap()[0].body_fingerprint =
            "body-x-changed".to_string();
        // delivery/003 unchanged.

        let modified = compute_modified(&base, &head);
        assert_eq!(modified.len(), 2);
        assert_eq!(modified[0].spec_id, "hooks/delivery/001");
        assert!(modified[0].scenario_changed);
        assert!(!modified[0].body_changed);
        assert_eq!(modified[1].spec_id, "hooks/delivery/002");
        assert!(!modified[1].scenario_changed);
        assert!(modified[1].body_changed);
    }

    #[test]
    fn catalog_prose_delta_flags_changed_fields() {
        let mut base: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        base.insert(
            "hooks/delivery/001".to_string(),
            cat_entry(
                "hooks/delivery/001",
                "Old headline",
                "Asserts the old behavior",
            ),
        );
        base.insert(
            "dashboard/pane/004".to_string(),
            cat_entry("dashboard/pane/004", "Card title row", "Renders cleanly"),
        );

        let mut head: BTreeMap<String, CatalogEntry> = base.clone();
        // Change headline AND asserts on the first entry.
        head.get_mut("hooks/delivery/001").unwrap().headline = "New headline".to_string();
        head.get_mut("hooks/delivery/001").unwrap().asserts =
            Some("Asserts the new behavior".to_string());
        // dashboard/pane/004 unchanged.

        let delta = compute_catalog_prose_delta(&base, &head);
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].spec_id, "hooks/delivery/001");
        assert!(delta[0].what_changed.contains("headline"));
        assert!(delta[0].what_changed.contains("Asserts"));
    }

    #[test]
    fn allowlist_delta_lists_additions_and_removals() {
        let base = "\
            # comment line
            hooks/delivery/001
            hooks/delivery/002  # parked for M3
            dashboard/pane/005
        ";
        let head = "\
            # comment line
            hooks/delivery/002  # parked for M3
            dashboard/pane/006  # new entry M4
            chain-smoke/opencode/001  # blocked on deck plugin
        ";

        let delta = compute_allowlist_delta(base, head);
        let added: Vec<&AllowlistRow> = delta
            .iter()
            .filter(|r| matches!(r.change, AllowlistChange::Added))
            .collect();
        let removed: Vec<&AllowlistRow> = delta
            .iter()
            .filter(|r| matches!(r.change, AllowlistChange::Removed))
            .collect();
        // Added: chain-smoke/opencode/001, dashboard/pane/006 (sorted).
        assert_eq!(added.len(), 2);
        assert_eq!(added[0].spec_id, "chain-smoke/opencode/001");
        assert_eq!(added[0].reason.as_deref(), Some("blocked on deck plugin"));
        assert_eq!(added[1].spec_id, "dashboard/pane/006");
        // Removed: dashboard/pane/005, hooks/delivery/001 (sorted).
        assert_eq!(removed.len(), 2);
        assert_eq!(removed[0].spec_id, "dashboard/pane/005");
        assert_eq!(removed[1].spec_id, "hooks/delivery/001");
    }

    #[test]
    fn render_markdown_emits_none_for_empty_sections() {
        let empty_catalog: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        let report = render_markdown(&[], &[], &[], &[], &empty_catalog);
        assert!(report.starts_with("# Synthetic-test inventory"));
        assert!(report.contains("## Created in this branch\n\n_(none)_"));
        assert!(report.contains("## Modified in this branch\n\n_(none)_"));
        assert!(report.contains("## Catalog entries with prose changes\n\n_(none)_"));
        assert!(report.contains("## Linkage-allowlist deltas\n\n_(none)_"));
    }

    #[test]
    fn render_markdown_populates_created_table_with_layer_and_scenario() {
        let mut head_catalog: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        head_catalog.insert(
            "dashboard/pane/004".to_string(),
            CatalogEntry {
                id: "dashboard/pane/004".into(),
                headline: "Card title row".into(),
                layer: Some("L1 (ratatui TestBackend + insta).".into()),
                agent: None,
                asserts: None,
                does_not_assert: None,
                platform_coverage: None,
                cost_note: None,
            },
        );
        let created = vec![TestEntry {
            spec_id: "dashboard/pane/004".into(),
            fn_name: "pane_004_card_title_row".into(),
            file: "tests/render_dashboard.rs".into(),
            module_path: String::new(),
            scenario: "Render a single dashboard card. Pin it.".into(),
            body_fingerprint: "fp".into(),
        }];
        let report = render_markdown(&created, &[], &[], &[], &head_catalog);
        assert!(report.contains("| dashboard/pane/004 | L1 |"));
        assert!(report.contains("`pane_004_card_title_row`"));
        assert!(report.contains("Render a single dashboard card."));
    }

    /// Two files that each hold a test under one shared catalog id, as
    /// `tests/` really does (issue #2496: `inbox/doorbell/035` has three).
    fn shared_id_sources() -> Vec<(String, String)> {
        let a = r#"
            #[spec("inbox/doorbell/035")]
            #[test]
            /// Scenario: the first test under the shared id.
            fn doorbell_035_first() { let _ = 1; }
        "#;
        let b = r#"
            #[spec("inbox/doorbell/035")]
            #[test]
            /// Scenario: the second test under the shared id.
            fn doorbell_035_second() { let _ = 2; }
        "#;
        vec![
            ("tests/e2e_doorbell_a.rs".to_string(), a.to_string()),
            ("tests/e2e_doorbell_b.rs".to_string(), b.to_string()),
        ]
    }

    #[test]
    fn modified_ignores_untouched_tests_that_share_an_id_when_files_are_read_in_another_order() {
        // Issue #2496. The base side reads `git ls-tree` (sorted) and HEAD
        // reads `read_dir` (filesystem order), so the same unchanged files
        // can arrive in a different order on each side. Nothing changed, so
        // nothing is Modified, and nothing is Created either.
        let base_sources = shared_id_sources();
        let mut head_sources = base_sources.clone();
        head_sources.reverse();
        let base = collect_tests_from_sources(&base_sources).expect("parses");
        let head = collect_tests_from_sources(&head_sources).expect("parses");

        assert_eq!(compute_modified(&base, &head), Vec::<ModifiedRow>::new());
        assert_eq!(compute_created(&base, &head), Vec::<TestEntry>::new());
    }

    #[test]
    fn modified_names_the_one_changed_test_among_several_sharing_an_id() {
        // Issue #2496: with a shared id, a body change in one test is
        // reported against that test's function and file, and its untouched
        // sibling is not reported.
        let base_sources = shared_id_sources();
        let mut head_sources = base_sources.clone();
        head_sources[1].1 = head_sources[1].1.replace("let _ = 2;", "let _ = 3;");
        head_sources.reverse();
        let base = collect_tests_from_sources(&base_sources).expect("parses");
        let head = collect_tests_from_sources(&head_sources).expect("parses");

        let modified = compute_modified(&base, &head);
        assert_eq!(modified.len(), 1, "{modified:?}");
        assert_eq!(modified[0].spec_id, "inbox/doorbell/035");
        assert_eq!(modified[0].fn_name, "doorbell_035_second");
        assert_eq!(modified[0].file, "tests/e2e_doorbell_b.rs");
        assert!(modified[0].body_changed);
        assert!(!modified[0].scenario_changed);
    }

    #[test]
    fn created_lists_a_test_added_under_an_id_the_base_already_has() {
        // Issue #2496: pairing is per test, so a second test added under an
        // existing id is Created, and the untouched first one is not Modified.
        let base_sources = vec![shared_id_sources().remove(0)];
        let head_sources = shared_id_sources();
        let base = collect_tests_from_sources(&base_sources).expect("parses");
        let head = collect_tests_from_sources(&head_sources).expect("parses");

        let created = compute_created(&base, &head);
        assert_eq!(created.len(), 1, "{created:?}");
        assert_eq!(created[0].fn_name, "doorbell_035_second");
        assert_eq!(compute_modified(&base, &head), Vec::<ModifiedRow>::new());
    }

    #[test]
    fn a_lone_test_that_moved_file_is_compared_not_created() {
        // When an id has one test at each ref, they pair even if the file or
        // function name changed, as they did before issue #2496.
        let base_sources = vec![shared_id_sources().remove(0)];
        let mut head_sources = base_sources.clone();
        head_sources[0].0 = "tests/e2e_doorbell_moved.rs".to_string();
        head_sources[0].1 = head_sources[0].1.replace("let _ = 1;", "let _ = 9;");
        let base = collect_tests_from_sources(&base_sources).expect("parses");
        let head = collect_tests_from_sources(&head_sources).expect("parses");

        assert_eq!(compute_created(&base, &head), Vec::<TestEntry>::new());
        let modified = compute_modified(&base, &head);
        assert_eq!(modified.len(), 1, "{modified:?}");
        assert_eq!(modified[0].file, "tests/e2e_doorbell_moved.rs");
        assert!(modified[0].body_changed);
    }

    #[test]
    fn a_deleted_and_an_unrelated_added_test_under_a_shared_id_are_not_paired() {
        // A review finding on issue #2496's fix: with siblings under the id,
        // one test deleted and another added in a different file with a
        // different name are two changes, not one test that moved. The new
        // test is Created, and nothing is Modified.
        let base_sources = shared_id_sources();
        let mut head_sources = vec![base_sources[0].clone()];
        head_sources.push((
            "tests/e2e_doorbell_c.rs".to_string(),
            r#"
                #[spec("inbox/doorbell/035")]
                #[test]
                /// Scenario: an unrelated new test under the shared id.
                fn doorbell_035_third() { let _ = 4; }
            "#
            .to_string(),
        ));
        let base = collect_tests_from_sources(&base_sources).expect("parses");
        let head = collect_tests_from_sources(&head_sources).expect("parses");

        assert_eq!(compute_modified(&base, &head), Vec::<ModifiedRow>::new());
        let created = compute_created(&base, &head);
        assert_eq!(created.len(), 1, "{created:?}");
        assert_eq!(created[0].fn_name, "doorbell_035_third");
    }

    #[test]
    fn same_named_tests_in_sibling_inline_modules_are_told_apart() {
        // A review finding on issue #2496's fix: two inline modules in one
        // file can each hold a function of the same name under the same id.
        // An untouched one is not Modified, and one added beside them is
        // Created.
        let one = r#"
            mod a {
                #[spec("tabs/selection/009")]
                #[test]
                /// Scenario: the copy in module a.
                fn selection_009_x() { let _ = 1; }
            }
            mod b {
                #[spec("tabs/selection/009")]
                #[test]
                /// Scenario: the copy in module b.
                fn selection_009_x() { let _ = 2; }
            }
        "#;
        let two = format!(
            "{one}{}",
            r#"
            mod c {
                #[spec("tabs/selection/009")]
                #[test]
                /// Scenario: the copy in module c.
                fn selection_009_x() { let _ = 3; }
            }
        "#
        );
        let base = collect_tests_from_sources(&[("src/tab.rs".to_string(), one.to_string())])
            .expect("parses");
        let head = collect_tests_from_sources(&[("src/tab.rs".to_string(), two)]).expect("parses");

        assert_eq!(compute_modified(&base, &head), Vec::<ModifiedRow>::new());
        let created = compute_created(&base, &head);
        assert_eq!(created.len(), 1, "{created:?}");
        assert_eq!(created[0].module_path, "c");
    }

    #[test]
    fn collect_tests_from_sources_extracts_spec_id_and_scenario() {
        let src = r#"
            #[spec("hooks/delivery/001")]
            #[test]
            /// Scenario: A short, in-process check.
            fn delivery_001_x() {
                let x = 1 + 1;
                assert_eq!(x, 2);
            }
        "#;
        let sources = vec![("tests/e2e_x.rs".to_string(), src.to_string())];
        let map = collect_tests_from_sources(&sources).expect("parses");
        assert_eq!(map.len(), 1);
        let t = &map["hooks/delivery/001"][0];
        assert_eq!(t.fn_name, "delivery_001_x");
        assert_eq!(t.scenario, "A short, in-process check.");
        assert!(!t.body_fingerprint.is_empty());
    }

    #[test]
    fn collect_tests_from_sources_recurses_into_inline_modules() {
        // PRD #83: src-resident `#[spec]` tests live inside
        // `#[cfg(test)] mod tests { … }`. The inventory walker must
        // recurse into inline modules, not just scan top-level items —
        // otherwise `cargo xtask list-tests` silently omits them.
        let src = r#"
            #[spec("dashboard/pane/004")]
            #[test]
            /// Scenario: top-level test.
            fn pane_004_top() { let _ = 1; }

            #[cfg(test)]
            mod tests {
                #[spec("tabs/selection/001")]
                #[test]
                /// Scenario: nested in a test module.
                fn selection_001_nested() { let _ = 2; }

                mod deeper {
                    #[spec("tabs/selection/002")]
                    #[test]
                    /// Scenario: doubly nested.
                    fn selection_002_deep() { let _ = 3; }
                }
            }
        "#;
        let sources = vec![("src/tab.rs".to_string(), src.to_string())];
        let map = collect_tests_from_sources(&sources).expect("parses");
        assert_eq!(map.len(), 3);
        assert_eq!(map["dashboard/pane/004"][0].fn_name, "pane_004_top");
        assert_eq!(map["tabs/selection/001"][0].fn_name, "selection_001_nested");
        assert_eq!(map["tabs/selection/001"][0].file, "src/tab.rs");
        assert_eq!(map["tabs/selection/001"][0].module_path, "tests");
        assert_eq!(map["tabs/selection/002"][0].module_path, "tests::deeper");
        assert_eq!(map["dashboard/pane/004"][0].module_path, "");
        assert_eq!(map["tabs/selection/002"][0].fn_name, "selection_002_deep");
    }

    #[test]
    fn layer_label_picks_l1_chain_smoke_or_l2_synthetic() {
        let mut catalog: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        catalog.insert(
            "dashboard/pane/004".into(),
            CatalogEntry {
                id: "dashboard/pane/004".into(),
                headline: "x".into(),
                layer: Some("L1 (ratatui).".into()),
                agent: None,
                asserts: None,
                does_not_assert: None,
                platform_coverage: None,
                cost_note: None,
            },
        );
        assert_eq!(
            layer_label("dashboard/pane/004", catalog.get("dashboard/pane/004")),
            "L1"
        );
        assert_eq!(layer_label("chain-smoke/claude/001", None), "chain-smoke");
        assert_eq!(layer_label("hooks/delivery/001", None), "L2 synthetic");
    }

    #[test]
    fn layer_label_reads_first_token_not_parenthetical_l1() {
        // The leading token is `L2`; the `L1` inside the parenthetical prose
        // must NOT flip the label (regression for the substring-match bug).
        let entry = CatalogEntry {
            id: "prompt/new-pane/007".into(),
            headline: "x".into(),
            layer: Some(
                "L2 (re-sequenced from L1: no public L1 render seam, driven via PTY).".into(),
            ),
            agent: None,
            asserts: None,
            does_not_assert: None,
            platform_coverage: None,
            cost_note: None,
        };
        let mut catalog: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        catalog.insert("prompt/new-pane/007".into(), entry);
        assert_eq!(
            layer_label("prompt/new-pane/007", catalog.get("prompt/new-pane/007")),
            "L2 synthetic"
        );

        // First-token detection is robust to trailing punctuation / parens.
        assert!(layer_token_is_l1("L1"));
        assert!(layer_token_is_l1("L1 (ratatui TestBackend + insta)."));
        assert!(layer_token_is_l1("L1."));
        assert!(!layer_token_is_l1("L2 (re-sequenced from L1: ...)"));
        assert!(!layer_token_is_l1("L2 synthetic"));
        assert!(!layer_token_is_l1(""));
    }

    /// Issue #831: the repo-relative `file` string is `/`-separated even though
    /// the walk that produced it used the host's separator.
    ///
    /// Building a real tree in a tempdir is the whole point: the path under
    /// assertion is a **walked** one — `walk_rs_files` gets it from `read_dir`,
    /// so its separators are whatever the platform produced, and `\` on Windows
    /// is what `to_string_lossy` used to leak into the inventory table. The
    /// pre-existing parser tests feed a synthetic `"src/tab.rs"` literal that is
    /// forward-slashed before it ever reaches this code and is stored verbatim,
    /// so an assertion on the field there cannot fail on any platform — which
    /// is why the defect survived.
    ///
    /// Nested directories on purpose: a two-component path exercises one
    /// separator and a four-component one exercises three. Both walks are
    /// covered because `rel_to_root` is called from each.
    ///
    /// This host is Linux, so the exact-string assertions cannot *fail* here —
    /// `build-windows` is the only one of the three build jobs running native
    /// Windows path semantics, so it is what proves them, and no gate on a
    /// Linux host can. What this host does prove is the two
    /// platform-independent halves: the recorded string carries no native
    /// separator, and it still resolves to the very file the walk found.
    #[test]
    fn a_walked_path_is_recorded_with_forward_slashes() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let root = tmp.path();

        let tests_file = root.join("tests").join("nested").join("e2e_walked.rs");
        std::fs::create_dir_all(tests_file.parent().expect("has a parent")).expect("mkdir tests");
        std::fs::write(
            &tests_file,
            r#"
                #[spec("walked/tests/001")]
                #[test]
                /// Scenario: a test file the tests/ walk has to find.
                fn walked_001_from_tests() { let _ = 1; }
            "#,
        )
        .expect("write the tests/ fixture");

        let src_file = root.join("src").join("deep").join("nest").join("tab.rs");
        std::fs::create_dir_all(src_file.parent().expect("has a parent")).expect("mkdir src");
        std::fs::write(
            &src_file,
            r#"
                #[cfg(test)]
                mod tests {
                    #[spec("walked/src/001")]
                    #[test]
                    /// Scenario: a src file the src/ walk has to find.
                    fn walked_001_from_src() { let _ = 2; }
                }
            "#,
        )
        .expect("write the src/ fixture");

        let map = collect_tests_on_disk(root).expect("the fixture tree must be walkable");
        assert_eq!(map.len(), 2, "{map:#?}");

        // These two are the assertions that go red on Windows without the fix:
        // the walk hands `rel_to_root` `tests\nested\e2e_walked.rs` there.
        assert_eq!(
            map["walked/tests/001"][0].file,
            "tests/nested/e2e_walked.rs"
        );
        assert_eq!(map["walked/src/001"][0].file, "src/deep/nest/tab.rs");

        for (spec_id, walked) in [
            ("walked/tests/001", &tests_file),
            ("walked/src/001", &src_file),
        ] {
            let recorded = &map[spec_id][0].file;
            assert!(
                !recorded.contains(std::path::MAIN_SEPARATOR) || std::path::MAIN_SEPARATOR == '/',
                "{recorded} still carries the native separator"
            );
            // Separator-free is only half of it. The string also has to still
            // name the file the walk found, which is what makes it a path
            // rather than a shape — and what a caller who pastes it needs.
            assert_eq!(
                std::fs::canonicalize(root.join(recorded)).expect("the recorded path must resolve"),
                std::fs::canonicalize(walked).expect("the walked path must resolve"),
                "{recorded} does not round-trip to the file the walk found"
            );
        }
    }

    /// The normalisation is a component walk, not a `\` → `/` replacement —
    /// proven here against a real directory entry rather than the synthetic
    /// `Path` the `paths` module's own unit test uses.
    ///
    /// On Unix a backslash is a legal character **in a file name**, so this
    /// fixture is one file called `we\ird.rs` inside `tests/`, not a `we`
    /// directory. A `replace` would record `tests/we/ird.rs`, which resolves to
    /// nothing — so the round-trip is the assertion that catches it. Unix-only
    /// because on Windows those same bytes really are two components.
    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_walked_file_name_survives_as_itself() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let root = tmp.path();

        let odd = root.join("tests").join(r"we\ird.rs");
        std::fs::create_dir_all(odd.parent().expect("has a parent")).expect("mkdir tests");
        std::fs::write(
            &odd,
            r#"
                #[spec("walked/odd/001")]
                #[test]
                /// Scenario: a file whose name contains a backslash.
                fn odd_001_backslash_name() { let _ = 3; }
            "#,
        )
        .expect("write the odd-name fixture");

        let map = collect_tests_on_disk(root).expect("the fixture tree must be walkable");
        let recorded = &map["walked/odd/001"][0].file;
        assert_eq!(recorded, r"tests/we\ird.rs");
        assert_eq!(
            std::fs::canonicalize(root.join(recorded)).expect("the recorded path must resolve"),
            std::fs::canonicalize(&odd).expect("the walked path must resolve"),
        );
    }
}

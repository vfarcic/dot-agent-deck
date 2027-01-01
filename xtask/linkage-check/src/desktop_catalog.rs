//! Rule 22: the desktop's tests and `tests/CATALOG.md` name each other.
//!
//! # Why the catalog rules did not see them
//!
//! `catalog-id-has-a-test` and `annotation-names-a-catalog-id` read the
//! `## Test Case Catalog` sections and the `#[spec]` annotations under
//! `tests/` and `src/`. The desktop's entries are under other headings
//! (`## Desktop agent cards (webview)`, `## Desktop decks in clusters`) and
//! its tests under `desktop/`, so an entry and its test were each invisible:
//! taking `substrate/kind/056`'s entry out of the catalog left the check
//! green with the same counts (PRD #2662).
//!
//! # What it checks
//!
//! - A `#[spec("…")]` under `desktop/src-tauri/src`, and a catalog id that
//!   starts a string in a `*.test.ts(x)`, `*.spec.ts(x)` or `*.shot.ts` file
//!   under `desktop/` (which is how a vitest or Playwright title is written)
//!   or is listed in the brackets that end one (as driver titles do),
//!   has an entry: a `##### <id>` heading or a `- **<id>**` list item.
//! - A `##### <id>` heading outside the `## Test Case Catalog` sections has a
//!   test: one of the above, or a driver test whose title starts with the id's
//!   function-name form (`fleet_001` or `desktop_fleet_001` for
//!   `desktop/fleet/001`). A headline that starts with `Retired` needs none.
//!
//! # What it does not see
//!
//! It is a text scan. A title that builds its id (`journal/restore/$spec`)
//! reads as no id, a list item without a test is not reported, and nothing
//! here reads the test's own body or its Scenario comment.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::{CATALOG_PATH, catalog_headings, collect_test_rs_files, parse_catalog_ids, paths};

pub const NAME: &str = "desktop-tests-and-catalog-agree";
pub const SUMMARY: &str = "Every catalog ID that a desktop test names (a `#[spec]` under \
     `desktop/src-tauri/src`, or a vitest or Playwright title under `desktop/`) has an entry in \
     `tests/CATALOG.md`, and every `#####` entry outside its `## Test Case Catalog` sections has \
     such a test, a driver test named after it, or a headline that starts with `Retired`. A text \
     scan: a title that builds its ID from a variable reads as none.";

const ID: &str = r"[a-z][a-z0-9-]*/[a-z][a-z0-9-]*/\d{3}";

/// The desktop's test sources, as `(path shown, text)`.
struct Sources {
    rust: Vec<(String, String)>,
    web: Vec<(String, String)>,
}

pub fn run(root: &Path) -> Vec<String> {
    let catalog = match std::fs::read_to_string(paths::join_repo_relative(root, CATALOG_PATH)) {
        Ok(text) => text,
        Err(e) => return vec![format!("failed to read {CATALOG_PATH}: {e}")],
    };
    let desktop = root.join("desktop");
    let mut web = Vec::new();
    web_tests(&desktop, &mut web);
    web.sort();
    let sources = match (
        read(
            root,
            collect_test_rs_files(&desktop.join("src-tauri").join("src")),
        ),
        read(root, web),
    ) {
        (Ok(rust), Ok(web)) => Sources { rust, web },
        (Err(e), _) | (_, Err(e)) => return vec![e],
    };
    failures(&catalog, &sources)
}

fn read(root: &Path, files: Vec<PathBuf>) -> Result<Vec<(String, String)>, String> {
    files
        .into_iter()
        .map(|file| {
            let shown = paths::slash_path(file.strip_prefix(root).unwrap_or(&file));
            std::fs::read_to_string(&file)
                .map(|text| (shown.clone(), text))
                .map_err(|e| format!("failed to read {shown}: {e}"))
        })
        .collect()
}

/// The desktop's TypeScript tests under `dir`, installed and built trees left
/// out.
fn web_tests(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !matches!(name.as_str(), "node_modules" | "dist" | "src-tauri") {
                web_tests(&path, found);
            }
        } else if kind.is_file()
            && [".test.ts", ".test.tsx", ".spec.ts", ".spec.tsx", ".shot.ts"]
                .iter()
                .any(|end| name.ends_with(end))
        {
            found.push(path);
        }
    }
}

fn failures(catalog: &str, sources: &Sources) -> Vec<String> {
    // Reads as clean when nothing was read, so say that instead.
    if sources.rust.is_empty() || sources.web.is_empty() {
        return vec![
            "found no Rust source under desktop/src-tauri/src or no TypeScript test under \
             desktop/, so nothing was compared: did they move?"
                .to_string(),
        ];
    }
    let spec = Regex::new(&format!(r#"#\[(?:\w+::)*spec\("({ID})"\)\]"#)).expect("regex");
    let title = Regex::new(&format!(r#"["'`]({ID})\b"#)).expect("regex");
    let ending = Regex::new(&format!(r#"\(({ID}(?:, {ID})*)\)["'`]"#)).expect("regex");
    let driver = Regex::new(r#"["'`]([a-z][a-z0-9_]*_\d{3})(?:_\d+)?\b"#).expect("regex");
    let item = Regex::new(&format!(r"^- \*\*(?:Desktop catalog: )?({ID})\b")).expect("regex");

    let mut named: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut functions: BTreeSet<String> = BTreeSet::new();
    for (file, text) in &sources.rust {
        for caps in spec.captures_iter(&crate::strip_rust_comments(text)) {
            named.entry(caps[1].to_string()).or_default().insert(file);
        }
    }
    for (file, text) in &sources.web {
        for line in text.lines().filter(|line| !is_comment(line)) {
            for caps in title.captures_iter(line) {
                named.entry(caps[1].to_string()).or_default().insert(file);
            }
            for caps in ending.captures_iter(line) {
                for id in caps[1].split(", ") {
                    named.entry(id.to_string()).or_default().insert(file);
                }
            }
            for caps in driver.captures_iter(line) {
                functions.insert(caps[1].to_string());
            }
        }
    }

    let headings = catalog_headings(catalog);
    let mut entries: BTreeSet<&str> = headings.keys().map(String::as_str).collect();
    entries.extend(
        catalog
            .lines()
            .filter_map(|line| Some(item.captures(line)?.get(1)?.as_str())),
    );
    let mut out: Vec<String> = named
        .iter()
        .filter(|(id, _)| !entries.contains(id.as_str()))
        .map(|(id, files)| {
            let files = files.iter().copied().collect::<Vec<_>>().join(", ");
            format!("`{id}` is tested in {files} and has no entry in {CATALOG_PATH}")
        })
        .collect();

    // The other sections' entries; the rest are `catalog-id-has-a-test`'s.
    let elsewhere = parse_catalog_ids(catalog);
    for (id, at) in &headings {
        let mut parts = id.rsplitn(3, '/');
        let (number, sub, area) = (parts.next(), parts.next(), parts.next());
        let (Some(number), Some(sub), Some(area)) = (number, sub, area) else {
            continue;
        };
        let short = format!("{sub}_{number}").replace('-', "_");
        let long = format!("{area}_{short}").replace('-', "_");
        if elsewhere.contains(id)
            || named.contains_key(id)
            || functions.contains(&short)
            || functions.contains(&long)
            || at.iter().all(|h| h.headline.starts_with("Retired"))
        {
            continue;
        }
        out.push(format!(
            "{CATALOG_PATH}:{}: `{id}` has no test under desktop/ that names it: neither a \
             #[spec({id:?})], a test title that starts with it, nor a driver test `{short}`",
            at[0].line
        ));
    }
    out
}

fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("//") || line.starts_with('*') || line.starts_with("/*")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = "\
## Test Case Catalog
##### tabs/selection/001 — The Rust half, another rule's.
- **desktop/age/001** — vitest, listed under a Rust entry.
## Desktop decks in clusters
##### substrate/kind/056 — A desktop crate test.
##### desktop/manage/001 — A vitest one.
##### desktop/fleet/001 — A driver one.
##### desktop/panel/001 — Retired: the panel's open state.
";

    fn sources(rust: &str, web: &str) -> Sources {
        Sources {
            rust: vec![("desktop/src-tauri/src/kind.rs".into(), rust.into())],
            web: vec![("desktop/src/a.test.tsx".into(), web.into())],
        }
    }

    const RUST: &str = "#[spec::spec(\"substrate/kind/056\")]\nfn kind_056_x() {}\n";
    const WEB: &str = "it(\"desktop/manage/001: asks once\", f);\n\
                       it('desktop/age/001: the age', f);\n\
                       test(\"fleet_001_2 two daemons\", f);\n\
                       // \"desktop/other/001\" is only mentioned here\n";

    #[test]
    fn a_catalog_that_names_every_desktop_test_passes() {
        assert_eq!(failures(CATALOG, &sources(RUST, WEB)), Vec::<String>::new());
    }

    /// A driver title numbers the scenario and ends with the ids it covers.
    #[test]
    fn the_ids_that_end_a_driver_title_are_named_by_it() {
        let web = WEB
            .replace(
                "desktop/manage/001: asks once",
                "page_002 asks (desktop/manage/001, desktop/age/001)",
            )
            .replace("desktop/age/001: the age", "the age");
        assert_eq!(
            failures(CATALOG, &sources(RUST, &web)),
            Vec::<String>::new()
        );

        let unknown = web.replace("desktop/age/001)", "desktop/age/002)");
        let found = failures(CATALOG, &sources(RUST, &unknown));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("desktop/age/002"), "{found:?}");
    }

    /// The gap this rule closes: a desktop entry taken out of the catalog.
    #[test]
    fn a_desktop_test_without_an_entry_is_named_with_its_file() {
        for (gone, file) in [
            ("substrate/kind/056", "desktop/src-tauri/src/kind.rs"),
            ("desktop/manage/001", "desktop/src/a.test.tsx"),
            ("desktop/age/001", "desktop/src/a.test.tsx"),
        ] {
            let catalog: String = CATALOG
                .lines()
                .filter(|line| !line.contains(gone))
                .map(|line| format!("{line}\n"))
                .collect();
            let found = failures(&catalog, &sources(RUST, WEB));
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(
                found[0].contains(gone) && found[0].contains(file),
                "{found:?}"
            );
        }
    }

    #[test]
    fn a_desktop_entry_without_a_test_is_named_with_its_line() {
        for (rust, web, id, line) in [
            ("fn no_spec() {}", WEB.to_string(), "substrate/kind/056", 5),
            (
                RUST,
                WEB.replace("desktop/manage/001", "manage"),
                "desktop/manage/001",
                6,
            ),
            (
                RUST,
                WEB.replace("fleet_001", "fleet"),
                "desktop/fleet/001",
                7,
            ),
        ] {
            let found = failures(CATALOG, &sources(rust, &web));
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(
                found[0].contains(id) && found[0].contains(&format!("CATALOG.md:{line}:")),
                "{found:?}"
            );
        }
    }

    #[test]
    fn a_commented_out_annotation_is_no_test() {
        let rust = format!("// {}", RUST.replace('\n', "\n// "));
        let found = failures(CATALOG, &sources(&rust, WEB));
        assert!(found[0].contains("substrate/kind/056"), "{found:?}");
    }

    #[test]
    fn nothing_to_compare_is_a_finding() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("tests")).unwrap();
        std::fs::write(root.path().join("tests/CATALOG.md"), CATALOG).unwrap();
        let found = run(root.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("nothing was compared"), "{found:?}");
    }

    #[test]
    fn the_real_tree_is_clean() {
        let found = run(&crate::repo_root());
        assert!(found.is_empty(), "{}", found.join("\n"));
    }
}

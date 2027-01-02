//! The root `Cargo.toml`'s `test = [...]` list against the test files cargo
//! finds, `tests/*.rs` and `tests/<suite>/main.rs` (issue #3123).
//!
//! A test file whose `#![cfg(...)]` needs the `e2e` feature is listed there
//! with `required-features`, so a build without the feature leaves the target
//! out instead of compiling and linking an empty binary. That makes the list
//! able to stop tests in silence, in three ways, and this module fails each:
//!
//! - a gated file with no entry: it is built empty again, which is only waste;
//! - an entry asking for a feature the file does not need: cargo skips the
//!   target without a word in every command that lacks the feature, so the
//!   file's tests stop running with the gate green;
//! - an entry carrying another key, such as `test = false`, that takes the
//!   target out of a run.
//!
//! What a file needs is read by the same code as linkage-check rule 19
//! ([`crate::e2e_shard_selection::requires_feature`]). That code passes over
//! what it does not understand, so a gate written any other way than
//! [`GATE_FORMS`] is a failure of its own ([`unclear_gate`]). A platform is not a
//! feature: cargo has no way to leave a target out on one operating system, so
//! a `#![cfg(windows)]` file still builds an empty binary elsewhere.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::e2e_shard_selection::requires_feature;

/// The features a test file may be gated on. Each is one that some command in
/// `.cargo/config.toml` turns on; see `docs/develop/e2e-lanes.md`.
const FEATURES: [&str; 2] = ["e2e", "e2e-live"];

/// The keys an entry may hold. Any other changes what cargo does with the
/// target.
const KEYS: [&str; 3] = ["name", "path", "required-features"];

/// What to write, for a gate this module cannot compare with the list.
const GATE_FORMS: &str = "write the gate as `#![cfg(feature = \"e2e\")]` or \
     `#![cfg(all(feature = \"e2e\", feature = \"e2e-live\"))]`, with a platform as one more term \
     of the `all(...)`";

/// One entry of the list.
#[derive(Debug, Default)]
struct Entry {
    path: Option<String>,
    features: BTreeSet<String>,
    other_keys: Vec<String>,
}

/// The `test` entries of a manifest, written as an inline list or as
/// `[[test]]` tables.
fn entries(manifest: &str) -> Result<BTreeMap<String, Entry>, String> {
    let document: toml_edit::DocumentMut = manifest
        .parse()
        .map_err(|e| format!("Cargo.toml does not parse: {e}"))?;
    let Some(item) = document.get("test") else {
        return Ok(BTreeMap::new());
    };
    let tables: Vec<&dyn toml_edit::TableLike> = if let Some(tables) = item.as_array_of_tables() {
        tables
            .iter()
            .map(|t| t as &dyn toml_edit::TableLike)
            .collect()
    } else if let Some(list) = item.as_array() {
        list.iter()
            .filter_map(|v| v.as_inline_table())
            .map(|t| t as &dyn toml_edit::TableLike)
            .collect()
    } else {
        return Err("Cargo.toml: `test` is not a list of targets".into());
    };
    let mut out = BTreeMap::new();
    for table in tables {
        let name = table
            .get("name")
            .and_then(|n| n.as_str())
            .ok_or("Cargo.toml: a `test` entry has no name")?;
        let mut entry = Entry {
            path: table
                .get("path")
                .and_then(|p| p.as_str())
                .map(str::to_string),
            ..Entry::default()
        };
        if let Some(list) = table.get("required-features").and_then(|f| f.as_array()) {
            entry.features = list
                .iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect();
        }
        entry.other_keys = table
            .iter()
            .map(|(key, _)| key.to_string())
            .filter(|key| !KEYS.contains(&key.as_str()))
            .collect();
        if out.insert(name.to_string(), entry).is_some() {
            return Err(format!("Cargo.toml: two `test` entries are named `{name}`"));
        }
    }
    Ok(out)
}

type Terms = syn::punctuated::Punctuated<syn::Meta, syn::Token![,]>;

fn terms(list: &syn::MetaList) -> Option<Terms> {
    list.parse_args_with(Terms::parse_terminated).ok()
}

/// Whether `meta` names a feature anywhere, or cannot be read.
fn may_name_a_feature(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(_) => false,
        syn::Meta::NameValue(pair) => pair.path.is_ident("feature"),
        syn::Meta::List(list) => {
            terms(list).is_none_or(|terms| terms.iter().any(may_name_a_feature))
        }
    }
}

/// Why the file-level attribute `attr` may decide which features the file
/// needs in a way [`requires_feature`] does not read.
fn unclear_gate(attr: &syn::Attribute) -> Option<String> {
    if attr.path().is_ident("cfg_attr") {
        return may_name_a_feature(&attr.meta)
            .then(|| "has a `#![cfg_attr(...)]` that depends on a feature".into());
    }
    if !attr.path().is_ident("cfg") {
        return None;
    }
    let predicate = match &attr.meta {
        syn::Meta::List(list) => list.parse_args::<syn::Meta>().ok(),
        _ => None,
    };
    match predicate {
        Some(predicate) => unclear_predicate(&predicate),
        None => Some("has a `#![cfg(...)]` that cannot be read".into()),
    }
}

/// [`unclear_gate`] for one predicate. A feature may stand alone or in an
/// `all(...)`: `required-features` has no way to say `any` or `not`.
fn unclear_predicate(predicate: &syn::Meta) -> Option<String> {
    match predicate {
        syn::Meta::Path(_) => None,
        syn::Meta::NameValue(pair) => {
            let known = matches!(
                &pair.value,
                syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(s), .. })
                    if FEATURES.contains(&s.value().as_str())
            );
            (pair.path.is_ident("feature") && !known)
                .then(|| format!("is gated on a feature other than {FEATURES:?}"))
        }
        syn::Meta::List(list) if list.path.is_ident("all") => match terms(list) {
            Some(terms) => terms.iter().find_map(unclear_predicate),
            None => Some("has an `all(...)` in its `#![cfg(...)]` that cannot be read".into()),
        },
        syn::Meta::List(_) => may_name_a_feature(predicate).then(|| {
            "has a feature in its `#![cfg(...)]` that is neither alone nor in an `all(...)`".into()
        }),
    }
}

/// The features without which `source` compiles to nothing.
fn needed_features(name: &str, source: &str) -> Result<BTreeSet<String>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("tests/{name}.rs: {e}"))?;
    if let Some(why) = file.attrs.iter().find_map(unclear_gate) {
        return Err(format!("tests/{name}.rs {why}; {GATE_FORMS}"));
    }
    Ok(FEATURES
        .into_iter()
        .filter(|feature| requires_feature(&file.attrs, feature))
        .map(str::to_string)
        .collect())
}

/// The line the list should hold for a file.
fn line(name: &str, features: &BTreeSet<String>) -> String {
    let mut out = format!("{{ name = \"{}\", path = \"tests/{name}.rs\"", target(name));
    if !features.is_empty() {
        let quoted: Vec<String> = features.iter().map(|f| format!("\"{f}\"")).collect();
        out.push_str(&format!(", required-features = [{}]", quoted.join(", ")));
    }
    out.push_str(" },");
    out
}

/// Everything wrong with the list. `files` is what [`test_files`] returns.
fn findings(manifest: &str, files: &BTreeMap<String, String>) -> Vec<String> {
    let entries = match entries(manifest) {
        Ok(entries) => entries,
        Err(e) => return vec![e],
    };
    let mut out = Vec::new();
    for (name, source) in files {
        let needed = match needed_features(name, source) {
            Ok(needed) => needed,
            Err(e) => {
                out.push(e);
                continue;
            }
        };
        match entries.get(target(name)) {
            Some(entry) if entry.features != needed => out.push(format!(
                "tests/{name}.rs needs {needed:?} by its `#![cfg(...)]`, and its `test` entry in \
                 Cargo.toml asks for {:?}: cargo leaves the target out of every command without \
                 the features the entry asks for. The entry should read `{}`",
                entry.features,
                line(name, &needed)
            )),
            None if !needed.is_empty() => out.push(format!(
                "tests/{name}.rs is empty without {needed:?} and Cargo.toml's `test` list does \
                 not say so, so every build without them compiles and links an empty binary. \
                 Add `{}`",
                line(name, &needed)
            )),
            _ => {}
        }
    }
    for (name, entry) in &entries {
        let suite = format!("{name}/main");
        let file = match (files.contains_key(name), files.contains_key(&suite)) {
            (true, true) => {
                out.push(format!(
                    "tests/{name}.rs and tests/{suite}.rs are both the target `{name}`, and one \
                     entry builds one of them; rename one"
                ));
                continue;
            }
            (false, true) => &suite,
            (true, false) => name,
            (false, false) => {
                out.push(format!(
                    "Cargo.toml's `test` list names `{name}`, and there is no tests/{name}.rs \
                     and no tests/{suite}.rs"
                ));
                name
            }
        };
        if entry.path.as_deref() != Some(format!("tests/{file}.rs").as_str()) {
            out.push(format!(
                "Cargo.toml's `test` entry `{name}` needs `path = \"tests/{file}.rs\"`: the Nix \
                 build has no such file and cargo refuses an entry it cannot find by name"
            ));
        }
        if !entry.other_keys.is_empty() {
            out.push(format!(
                "Cargo.toml's `test` entry `{name}` sets {:?}, which can stop its tests from \
                 running; only {KEYS:?} are expected",
                entry.other_keys
            ));
        }
    }
    out
}

/// Cargo finds a test file that has no entry only while `autotests` is on, which
/// is its default.
fn autotests(manifest: &str) -> Option<bool> {
    manifest
        .parse::<toml_edit::DocumentMut>()
        .ok()?
        .get("package")?
        .get("autotests")?
        .as_bool()
}

/// The target cargo makes of a file, given as its path under `tests/` without
/// the `.rs`: `suite` for both `tests/suite.rs` and `tests/suite/main.rs`.
fn target(file: &str) -> &str {
    file.strip_suffix("/main").unwrap_or(file)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

/// Every file cargo's own discovery makes a target of, `tests/<name>.rs` and
/// `tests/<name>/main.rs`, as its path under `tests/` without the `.rs`. Like
/// cargo, it passes over names that begin with a dot.
fn test_files(root: &Path) -> BTreeMap<String, String> {
    let tests = root.join("tests");
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&tests).expect("list tests/") {
        let path = entry.expect("read a tests/ entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let file = if name.starts_with('.') {
            continue;
        } else if path.is_dir() {
            format!("{name}/main")
        } else if let Some(stem) = name.strip_suffix(".rs") {
            stem.to_string()
        } else {
            continue;
        };
        let path = tests.join(format!("{file}.rs"));
        if path.is_file() {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            out.insert(file, source);
        }
    }
    out
}

#[test]
fn every_gated_test_file_is_listed_with_the_features_it_needs() {
    let root = repo_root();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    let files = test_files(&root);
    let gated = files
        .iter()
        .filter(|(name, source)| needed_features(name, source).is_ok_and(|f| !f.is_empty()))
        .count();
    assert!(
        gated > 50 && files.len() > gated,
        "found {gated} gated files of {}: the scan is not reaching the suite",
        files.len()
    );
    assert_ne!(
        autotests(&manifest),
        Some(false),
        "with `autotests = false` cargo builds only the listed files"
    );
    let found = findings(&manifest, &files);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

mod planted {
    use super::*;

    fn check(manifest: &str, files: &[(&str, &str)]) -> Vec<String> {
        let files = files
            .iter()
            .map(|(n, s)| (n.to_string(), s.to_string()))
            .collect();
        findings(manifest, &files)
    }

    const LANE_1: &str = "#![cfg(all(feature = \"e2e\", unix))]\n";
    const LANE_2: &str = "#![cfg(all(feature = \"e2e\", feature = \"e2e-live\"))]\n";

    #[test]
    fn a_correct_list_passes_in_either_spelling() {
        let files = [("e2e_a", LANE_1), ("e2e_b", LANE_2), ("plain", "")];
        let inline = r#"test = [
  { name = "e2e_a", path = "tests/e2e_a.rs", required-features = ["e2e"] },
  { name = "e2e_b", path = "tests/e2e_b.rs", required-features = ["e2e", "e2e-live"] },
]"#;
        assert_eq!(check(inline, &files), Vec::<String>::new());
        let tables = r#"
[[test]]
name = "e2e_a"
path = "tests/e2e_a.rs"
required-features = ["e2e"]
[[test]]
name = "e2e_b"
path = "tests/e2e_b.rs"
required-features = ["e2e-live", "e2e"]
"#;
        assert_eq!(check(tables, &files), Vec::<String>::new());
    }

    #[test]
    fn a_gated_file_without_an_entry_is_reported_with_the_line_to_add() {
        let found = check("", &[("e2e_a", LANE_1)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains(
            r#"{ name = "e2e_a", path = "tests/e2e_a.rs", required-features = ["e2e"] },"#
        ));
    }

    #[test]
    fn an_entry_that_asks_for_too_much_or_too_little_is_reported() {
        let entry = |features: &str| {
            format!(
                "test = [{{ name = \"t\", path = \"tests/t.rs\", required-features = {features} }}]"
            )
        };
        for (source, features) in [
            (LANE_1, r#"["e2e", "e2e-live"]"#),
            (LANE_2, r#"["e2e"]"#),
            ("", r#"["e2e"]"#),
            ("#![cfg(unix)]\n", r#"["e2e"]"#),
        ] {
            let found = check(&entry(features), &[("t", source)]);
            assert_eq!(found.len(), 1, "{source} with {features}: {found:?}");
        }
    }

    /// Each of these can leave the file empty in a build that its entry allows,
    /// or cannot be compared with an entry at all.
    #[test]
    fn a_gate_that_cannot_be_compared_with_the_list_is_reported() {
        let listed = r#"test = [
  { name = "t", path = "tests/t.rs", required-features = ["e2e"] },
]"#;
        for gate in [
            r#"#![cfg_attr(not(feature = "e2e"), cfg(any()))]"#,
            r#"#![cfg_attr(unix, cfg(feature = "e2e"))]"#,
            r#"#![cfg_attr(unix, cfg_attr(feature = "e2e-live", allow(dead_code)))]"#,
            r#"#![cfg(feature = "e2e", unix)]"#,
            r#"#![cfg("e2e")]"#,
            "#![cfg]",
            r#"#![cfg(any(feature = "e2e", feature = "e2e-live"))]"#,
            r#"#![cfg(all(unix, not(feature = "e2e-live")))]"#,
            r#"#![cfg(all(unix, "e2e"))]"#,
            r#"#![cfg(feature = "another")]"#,
        ] {
            for source in [gate.to_string(), format!("{LANE_1}{gate}")] {
                for manifest in ["", listed] {
                    let found = check(manifest, &[("t", &source)]);
                    assert_eq!(found.len(), 1, "{source}: {found:?}");
                    assert!(found[0].contains("tests/t.rs"), "{source}: {found:?}");
                    assert!(found[0].contains(GATE_FORMS), "{source}: {found:?}");
                }
            }
        }
    }

    /// What says nothing about a feature is left alone.
    #[test]
    fn a_gate_without_a_feature_needs_no_entry() {
        for gate in [
            "#![cfg(unix)]",
            r#"#![cfg(any(windows, target_os = "linux"))]"#,
            r#"#![cfg(not(target_has_atomic = "64"))]"#,
            "#![cfg_attr(not(unix), allow(dead_code))]",
            "#![allow(clippy::all)]",
        ] {
            assert_eq!(check("", &[("t", gate)]), Vec::<String>::new(), "{gate}");
        }
    }

    /// Cargo also finds `tests/<suite>/main.rs`, as a target named `suite`.
    #[test]
    fn a_suite_in_a_directory_is_found_and_needs_the_same_entry() {
        let tree = tempfile::tempdir().unwrap();
        for (path, source) in [
            ("tests/suite/main.rs", LANE_1),
            ("tests/suite/part.rs", ""),
            ("tests/common/lib.rs", ""),
            ("tests/.hidden.rs", ""),
            ("tests/plain.rs", ""),
            ("tests/notes.md", ""),
        ] {
            let path = tree.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let files = test_files(tree.path());
        assert_eq!(files.keys().collect::<Vec<_>>(), ["plain", "suite/main"]);

        let suite = [("suite/main", LANE_1)];
        let found = check("", &suite);
        assert_eq!(found.len(), 1, "{found:?}");
        let entry =
            r#"{ name = "suite", path = "tests/suite/main.rs", required-features = ["e2e"] },"#;
        assert!(found[0].contains(entry), "{found:?}");
        assert_eq!(
            check(&format!("test = [{entry}]"), &suite),
            Vec::<String>::new()
        );
        let found = check(
            r#"test = [{ name = "suite", path = "tests/suite.rs", required-features = ["e2e"] }]"#,
            &suite,
        );
        assert!(found[0].contains("needs `path"), "{found:?}");
        let both = check(
            &format!("test = [{entry}]"),
            &[("suite", LANE_1), ("suite/main", LANE_1)],
        );
        assert!(
            both.iter().any(|f| f.contains("both the target `suite`")),
            "{both:?}"
        );
    }

    #[test]
    fn an_entry_without_its_file_its_path_or_with_another_key_is_reported() {
        let found = check(
            r#"test = [{ name = "gone", path = "tests/gone.rs" }]"#,
            &[("t", "")],
        );
        assert!(found[0].contains("no tests/gone.rs"), "{found:?}");
        let found = check(r#"test = [{ name = "t" }]"#, &[("t", "")]);
        assert!(found[0].contains("needs `path"), "{found:?}");
        let found = check(
            r#"test = [{ name = "t", path = "tests/t.rs", test = false }]"#,
            &[("t", "")],
        );
        assert!(found[0].contains("sets [\"test\"]"), "{found:?}");
    }
}

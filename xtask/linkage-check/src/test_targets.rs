//! Every test file cargo would find, `tests/*.rs` and `tests/<suite>/main.rs`, is
//! built exactly once and with the features it needs (issue #3123).
//!
//! `autotests` is off, so cargo builds what the root `Cargo.toml`'s `test = [...]`
//! list names and nothing else. A file is in that list, or it is a module of one
//! `tests/fast_*.rs`, a target that holds many files. Each way this could stop
//! tests in silence is a failure here:
//!
//! - a file in neither place. A `mod` line under a condition does not count as a
//!   place ([`merged_files`]);
//! - an entry asking for a feature the file does not need: cargo skips the
//!   target without a word in every command that lacks the feature;
//! - a merged file that needs a feature: its target is built without one, so the
//!   file is empty in the gate that is meant to run it;
//! - a `tests/fast_*.rs` that is not in the list itself, with all it names;
//! - an entry carrying another key, such as `test = false`, that takes the
//!   target out of a run;
//! - a merged file that starts its own binary again with `--exact <test>`: the
//!   test has a longer name there, libtest finds none by the short one and exits 0.
//!
//! A merged file also shares what runs before `main`, under nextest too, so the
//! files that link the harness are kept together and apart from the others.
//! What else a file may not share, `docs/develop/fast-tier-tests.md` says: that
//! matters only under plain `cargo test`, and nothing here looks for it.
//!
//! Files of one target include the same helpers, and [`unwatched_helpers`] keeps
//! `clippy::duplicate_mod` able to report one that a file includes twice.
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

/// The merged target whose files link the test harness. Its constructor changes the
/// environment of the whole process.
const HARNESS_ROOT: &str = "fast_harness";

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

/// The files the root of a merged target compiles in whatever the build: those
/// it names in a `mod name;`, with no attribute there or on the file. An `allow`
/// on the file would reach every file it names. `tests/fast_x/main.rs` names files beside itself, so it is no such root.
fn merged_files(root: &str, source: &str) -> Vec<String> {
    let plain = |attrs: &[syn::Attribute]| attrs.iter().all(|a| a.path().is_ident("doc"));
    match syn::parse_file(source) {
        Ok(file) if root.starts_with("fast_") && !root.contains('/') && plain(&file.attrs) => file
            .items
            .iter()
            .filter_map(|item| match item {
                syn::Item::Mod(m) if m.content.is_none() && plain(&m.attrs) => {
                    Some(m.ident.to_string())
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Why a file cannot be a module of `root`, if it cannot.
fn must_stand_alone(source: &str, needed: &BTreeSet<String>, root: &str) -> Option<&'static str> {
    // The comments name all of these freely.
    let code: Vec<&str> = source
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let has = |text: &str| code.iter().any(|line| line.contains(text));
    if !needed.is_empty() {
        Some("it needs a feature, and that target is built without one")
    } else if has("--exact") {
        Some("it runs its own binary again with `--exact`, which finds no test by the short name")
    } else if has("ctor!") || has("child_lifetime_bound.rs") {
        Some("it has a constructor, which would run for every test of that target")
    } else if has("link!(") != (root == HARNESS_ROOT) {
        Some("`fast_harness` holds the files that link the test harness, and only those")
    } else {
        None
    }
}

/// The shared files whose second inclusion in one file clippy would not report.
///
/// `clippy::duplicate_mod` leaves out the inclusions that allow it and reports two
/// or more others. So where files merged into `root` allow it for the file they
/// share, one has to include it without the `allow`, and on every platform.
fn unwatched_helpers(
    root: &str,
    merged: &[String],
    files: &BTreeMap<String, String>,
) -> Vec<String> {
    // By the path as written: whether one allows the lint, and whether one never does.
    let mut helpers: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for file in merged
        .iter()
        .filter_map(|name| syn::parse_file(files.get(name)?).ok())
    {
        for item in &file.items {
            let syn::Item::Mod(m) = item else { continue };
            let path = m.attrs.iter().find_map(|a| match &a.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    path,
                    value:
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(s),
                            ..
                        }),
                    ..
                }) if path.is_ident("path") => Some(s.value()),
                _ => None,
            });
            let Some(path) = path else { continue };
            let allowed = m.attrs.iter().any(|a| {
                matches!(&a.meta, syn::Meta::List(list) if list.path.is_ident("allow")
                    && list.tokens.to_string().contains("duplicate_mod"))
            });
            let mut attrs = file.attrs.iter().chain(&m.attrs);
            let everywhere = attrs.all(|a| !a.path().is_ident("cfg"));
            let helper = helpers.entry(path).or_default();
            helper.0 |= allowed;
            helper.1 |= everywhere && !allowed;
        }
    }
    helpers
        .into_iter()
        .filter(|(_, (allowed, watched))| *allowed && !watched)
        .map(|(path, _)| {
            format!(
                "every file of tests/{root}.rs that includes `{path}` on all platforms allows \
                 `clippy::duplicate_mod` there, so clippy misses a file that includes it twice; \
                 remove the `allow` in one file that has no `#![cfg(...)]`"
            )
        })
        .collect()
}

/// Everything wrong with the list. `files` is what [`test_files`] returns.
fn findings(manifest: &str, files: &BTreeMap<String, String>) -> Vec<String> {
    let entries = match entries(manifest) {
        Ok(entries) => entries,
        Err(e) => return vec![e],
    };
    let mut roots: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut out = Vec::new();
    // Only a listed root is built, so only its `mod` lines are a place.
    for (root, source) in files.iter().filter(|(r, _)| entries.contains_key(*r)) {
        let merged = merged_files(root, source);
        out.extend(unwatched_helpers(root, &merged, files));
        for name in merged {
            roots.entry(name).or_default().push(root);
        }
    }
    for (name, source) in files {
        let needed = match needed_features(name, source) {
            Ok(needed) => needed,
            Err(e) => {
                out.push(e);
                continue;
            }
        };
        let roots = roots.get(name).map_or(&[][..], Vec::as_slice);
        match (entries.get(target(name)), roots) {
            (Some(entry), []) if entry.features != needed => out.push(format!(
                "tests/{name}.rs needs {needed:?} by its `#![cfg(...)]`, and its `test` entry in \
                 Cargo.toml asks for {:?}: cargo leaves the target out of every command without \
                 the features the entry asks for. The entry should read `{}`",
                entry.features,
                line(name, &needed)
            )),
            (Some(_), []) => {}
            (None, [root]) => {
                if let Some(why) = must_stand_alone(source, &needed, root) {
                    out.push(format!(
                        "tests/{name}.rs cannot be a module of tests/{root}.rs: {why}. Move it, \
                         or add `{}` to Cargo.toml's `test` list instead",
                        line(name, &needed)
                    ));
                }
            }
            (None, []) => out.push(format!(
                "tests/{name}.rs is in no test target, so nothing builds or runs it. Add a plain \
                 `mod {name};`, with no attribute there or on the file, to the `tests/fast_*.rs` whose first lines fit \
                 it, or `{}` to Cargo.toml's `test` list",
                line(name, &needed)
            )),
            (entry, roots) => out.push(format!(
                "tests/{name}.rs is built more than once: by {roots:?}{}",
                entry.map_or("", |_| " and by its own entry in Cargo.toml")
            )),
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

/// Off, or cargo would also build each merged file on its own.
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
fn every_test_file_is_built_once_with_the_features_it_needs() {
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
    assert_eq!(
        autotests(&manifest),
        Some(false),
        "without `autotests = false` cargo also builds each merged file on its own"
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
        let files = [
            ("e2e_a", LANE_1),
            ("e2e_b", LANE_2),
            ("fast_x", "mod plain;"),
            ("plain", ""),
        ];
        let inline = r#"test = [
  { name = "e2e_a", path = "tests/e2e_a.rs", required-features = ["e2e"] },
  { name = "e2e_b", path = "tests/e2e_b.rs", required-features = ["e2e", "e2e-live"] },
  { name = "fast_x", path = "tests/fast_x.rs" },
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
[[test]]
name = "fast_x"
path = "tests/fast_x.rs"
"#;
        assert_eq!(check(tables, &files), Vec::<String>::new());
    }

    #[test]
    fn a_file_in_no_target_is_reported_with_the_line_to_add() {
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

    /// What says nothing about a feature is left alone, in either place.
    #[test]
    fn a_gate_without_a_feature_needs_none_in_its_entry() {
        let listed = r#"test = [{ name = "t", path = "tests/t.rs" }]"#;
        for gate in [
            "#![cfg(unix)]",
            r#"#![cfg(any(windows, target_os = "linux"))]"#,
            r#"#![cfg(not(target_has_atomic = "64"))]"#,
            r#"#![cfg(target_has_atomic = "8")]"#,
            r#"#![cfg(target_arch = "aarch64")]"#,
            "#![cfg(test)]",
            "#![cfg_attr(not(unix), allow(dead_code))]",
            "#![allow(clippy::all)]",
        ] {
            let alone = check(listed, &[("t", gate)]);
            assert_eq!(alone, Vec::<String>::new(), "{gate}");
            let merged = merged_into("fast_x", "mod t;", gate);
            assert_eq!(merged, Vec::<String>::new(), "{gate}");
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
        assert!(
            found.iter().any(|f| f.contains("no tests/gone.rs")),
            "{found:?}"
        );
        let found = check(r#"test = [{ name = "t" }]"#, &[("t", "")]);
        assert!(found[0].contains("needs `path"), "{found:?}");
        let found = check(
            r#"test = [{ name = "t", path = "tests/t.rs", test = false }]"#,
            &[("t", "")],
        );
        assert!(found[0].contains("sets [\"test\"]"), "{found:?}");
    }

    /// `t` with `source`, beside a target `root` with `lines`.
    fn merged_into(root: &str, lines: &str, source: &str) -> Vec<String> {
        let manifest = format!("test = [{{ name = \"{root}\", path = \"tests/{root}.rs\" }}]");
        check(&manifest, &[(root, lines), ("t", source)])
    }

    #[test]
    fn a_mod_line_that_may_not_build_the_file_is_no_place_for_it() {
        let plain = "//! What it holds.\n/// One.\nmod t;";
        assert_eq!(merged_into("fast_x", plain, ""), Vec::<String>::new());
        for lines in [
            "#[cfg(unix)]\nmod t;",
            "#[cfg_attr(unix, cfg(any()))]\nmod t;",
            "#[path = \"b.rs\"]\nmod t;",
            "#![cfg(unix)]\nmod t;",
            "#![allow(clippy::duplicate_mod)]\nmod t;",
            "#![cfg_attr(unix, cfg(any()))]\nmod t;",
            "mod off { mod t; }",
            "off! { mod t; }",
        ] {
            let found = merged_into("fast_x", lines, "");
            assert_eq!(found.len(), 1, "{lines}: {found:?}");
            assert!(
                found[0].contains("tests/t.rs is in no test target"),
                "{lines}: {found:?}"
            );
        }
        // These `mod` lines name other files, or are in no merged target.
        let entry = r#"test = [{ name = "fast_x", path = "tests/fast_x/main.rs" }]"#;
        let found = check(entry, &[("fast_x/main", "mod t;"), ("t", "")]);
        assert!(found[0].contains("in no test target"), "{found:?}");
        let found = merged_into("other", "mod t;", "");
        assert!(found[0].contains("in no test target"), "{found:?}");
    }

    #[test]
    fn a_file_merged_where_it_cannot_run_as_it_did_is_reported() {
        const LINKED: &str = "dot_agent_deck_test_harness::link!();";
        for (root, source) in [("fast_x", "// link!() --exact"), (HARNESS_ROOT, LINKED)] {
            let found = merged_into(root, "mod t;", source);
            assert_eq!(found, Vec::<String>::new());
        }
        for (root, source, wants) in [
            ("fast_x", LANE_1, "needs a feature"),
            ("fast_x", "const A: &str = \"--exact\";", "`--exact`"),
            ("fast_x", "ctor::declarative::ctor! {}", "constructor"),
            (
                "fast_x",
                "#[path = \"common/child_lifetime_bound.rs\"]\nmod b;",
                "constructor",
            ),
            ("fast_x", LINKED, "link the test harness"),
            (HARNESS_ROOT, "", "link the test harness"),
        ] {
            let found = merged_into(root, "mod t;", source);
            assert_eq!(found.len(), 1, "{source}: {found:?}");
            assert!(found[0].contains(wants), "{source}: {found:?}");
        }
    }

    /// Roots that name each other are built by no target, and rustc never sees them.
    #[test]
    fn a_group_that_no_listed_target_builds_is_reported() {
        let files = [
            ("fast_a", "mod fast_b;\nmod lost;"),
            ("fast_b", "mod fast_a;"),
            ("lost", "#[test]\nfn t() {}"),
        ];
        let found = check("", &files);
        assert_eq!(found.len(), 3, "{found:?}");
        for (name, _) in files {
            let wants = format!("tests/{name}.rs is in no test target");
            assert!(found.iter().any(|f| f.contains(&wants)), "{found:?}");
        }
    }

    #[test]
    fn a_shared_file_that_clippy_no_longer_watches_is_reported() {
        const PLAIN: &str = "#[path = \"../src/s.rs\"]\nmod s;";
        let allowed = format!("#[allow(clippy::duplicate_mod)]\n{PLAIN}");
        let on_unix = format!("#![cfg(unix)]\n{PLAIN}");
        let found = |a: &str, b: &str| {
            check(
                r#"test = [{ name = "fast_x", path = "tests/fast_x.rs" }]"#,
                &[("fast_x", "mod a;\nmod b;"), ("a", a), ("b", b)],
            )
        };
        for watched in [
            PLAIN,
            "#![allow(dead_code)]\n#[path = \"../src/s.rs\"]\nmod s;",
        ] {
            assert_eq!(found(&allowed, watched), Vec::<String>::new(), "{watched}");
        }
        for unwatched in [&allowed, &on_unix, &format!("#[cfg(unix)]\n{PLAIN}")] {
            let found = found(&allowed, unwatched);
            assert_eq!(found.len(), 1, "{unwatched}: {found:?}");
            assert!(found[0].contains("`../src/s.rs`"), "{found:?}");
        }
    }

    #[test]
    fn a_file_built_twice_is_reported() {
        let found = check(
            r#"test = [
  { name = "fast_x", path = "tests/fast_x.rs" },
  { name = "t", path = "tests/t.rs" },
]"#,
            &[("fast_x", "mod t;"), ("t", "")],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("more than once"), "{found:?}");
    }
}

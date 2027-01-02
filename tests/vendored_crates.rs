//! The deck builds against the patched crates in `vendor/`, not the registry's
//! (`vendor/<crate>/VENDORED.md`).
//!
//! `[patch.crates-io]` applies only while the version it supplies satisfies
//! what the dependents ask for. A bump that outgrows it, such as a Renovate PR,
//! makes cargo resolve the registry crate with only a warning, and what the
//! patch fixed is broken again: for crossterm, keys typed after a resize strand;
//! portable-pty's lacks a method the Windows build calls, so only that build
//! fails; with netwatch's, `phone-net` does not start on macOS. The lock file records which one cargo chose, so this reads it.

use std::path::Path;

fn read(path: &str) -> toml::Table {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    let text =
        std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {}: {e}", full.display()));
    text.parse()
        .unwrap_or_else(|e| panic!("parse {}: {e}", full.display()))
}

fn the_lock_resolves_to_the_vendored_copy_alone(name: &str) {
    let copy = format!("vendor/{name}");
    let manifest = read("Cargo.toml");
    let patch = manifest["patch"]["crates-io"][name]["path"].as_str();
    assert_eq!(
        patch,
        Some(copy.as_str()),
        "the root Cargo.toml's [patch.crates-io] entry moved"
    );

    let vendored = read(&format!("{copy}/Cargo.toml"));
    let vendored_version = vendored["package"]["version"].as_str().unwrap();

    let lock = read("Cargo.lock");
    let entries: Vec<&toml::Table> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p.as_table())
        .filter(|p| p["name"].as_str() == Some(name))
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "Cargo.lock has {} {name} entries; with the patch applied, every dependent \
         shares the vendored copy: {entries:?}",
        entries.len()
    );
    let entry = entries[0];
    assert!(
        !entry.contains_key("source"),
        "Cargo.lock's {name} comes from {:?}, not {copy}: the [patch.crates-io] entry no \
         longer applies. Re-apply the patch to the new version or drop it, as \
         {copy}/VENDORED.md says.",
        entry["source"]
    );
    assert_eq!(entry["version"].as_str(), Some(vendored_version));
}

#[test]
fn the_lock_resolves_crossterm_to_the_vendored_copy_alone() {
    the_lock_resolves_to_the_vendored_copy_alone("crossterm");
}

#[test]
fn the_lock_resolves_netwatch_to_the_vendored_copy_alone() {
    the_lock_resolves_to_the_vendored_copy_alone("netwatch");
}

#[test]
fn the_lock_resolves_portable_pty_to_the_vendored_copy_alone() {
    the_lock_resolves_to_the_vendored_copy_alone("portable-pty");
}

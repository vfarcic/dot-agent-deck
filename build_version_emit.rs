//! Emits `DAD_VERSION`, `DAD_BUILD_ID` and `DAD_REPO_ROOT` for the crate being
//! built. Compiled into the root package's build script and core's.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::build_version_resolve::{
    VersionSource, build_needs_git, escape_for_cargo_warning, git_watch_paths,
    is_single_line_directive_value, normalize_build_id, normalize_version, resolve_build_id,
    resolve_version,
};

/// `root` is the repository root, which is not core's manifest directory.
pub fn emit(root: &Path) {
    emit_rustc_env("DAD_REPO_ROOT", &root.to_string_lossy());

    // Both values are injectable from the build environment (issue #250), so
    // cargo has to watch them: without these, an injected value would be baked
    // in once and then silently go stale across rebuilds.
    println!("cargo:rerun-if-env-changed=DAD_VERSION");
    println!("cargo:rerun-if-env-changed=DAD_BUILD_ID");

    let injected_version = build_env("DAD_VERSION");
    let injected_build_id = build_env("DAD_BUILD_ID");

    // Resolution order (issue #250): injected env -> git tag -> CARGO_PKG_VERSION.
    // Git tags look like "v0.7.1" -> "0.7.1", "v0.25.0-alpha.0" -> "0.25.0-alpha.0";
    // an injected DAD_VERSION is validated the same way and falls through when
    // invalid, because `src/version.rs` parses it with `semver` and `.expect()`s.
    // The rejected value is rendered with `escape_for_cargo_warning`, never
    // interpolated raw: it failed validation precisely because it can be
    // anything, and `cargo:warning=` is parsed by the same line-oriented
    // protocol as every other directive.
    if let Some(raw) = injected_version.as_deref()
        && normalize_version(raw).is_none()
    {
        println!(
            "cargo:warning=DAD_VERSION=\"{}\" is not a valid SemVer version and was ignored \
             (`semver::Version::parse` grammar: an X.Y.Z core, an optional `v` prefix, an \
             optional `-<prerelease>` suffix, an optional `+<build>` suffix). Falling back to \
             the git tag / CARGO_PKG_VERSION.",
            escape_for_cargo_warning(raw)
        );
    }
    // A valid injection wins over the tag, so ask git for one only when
    // there is none (issue #2072: an injected build runs no git command).
    let tag = if injected_version
        .as_deref()
        .and_then(normalize_version)
        .is_some()
    {
        None
    } else {
        git_tag()
    };
    let version = resolve_version(
        injected_version.as_deref(),
        tag.as_deref(),
        env!("CARGO_PKG_VERSION"),
    );
    if version.source == VersionSource::Placeholder {
        println!(
            "cargo:warning=No version available: neither DAD_VERSION nor a git tag resolved, so \
             this build reports the CARGO_PKG_VERSION placeholder as `{}` (issues #250, #326). \
             The daemon upgrade offer, the upgrade notices and `remote add` treat it as a build \
             whose version is unknown: no upgrade is offered for it, and `remote add` / `remote \
             upgrade` need an explicit --version. Set DAD_VERSION=<x.y.z> in the build \
             environment, or build from a checkout with tags.",
            version.value
        );
    }
    emit_rustc_env("DAD_VERSION", &version.value);

    // Issue #2072: with both values injected, git cannot reach either one, so
    // ask it nothing and watch none of its files (see `build_needs_git`).
    let use_git = build_needs_git(version.source, injected_build_id.as_deref());

    // PRD #103 M1.0: emit a finer-grained build identifier alongside DAD_VERSION.
    // Shape: `<DAD_VERSION>-g<short-sha>[-dirty]`, falling back to
    // `<DAD_VERSION>-unknown` when git metadata is unavailable.
    let short_sha = if use_git { git_short_sha() } else { None };
    // Only ask git whether the tree is dirty when there is a sha to qualify;
    // without one the answer cannot reach the composed id anyway.
    let dirty = short_sha.is_some() && git_is_dirty();
    // An injected build id outside the bounded alphabet is ignored the same way
    // an invalid version is — it falls through to the composed / `-unknown`
    // value — and the warning escapes it, because an interior newline in this
    // value is exactly what used to inject a second `cargo:` directive.
    if let Some(raw) = injected_build_id.as_deref()
        && normalize_build_id(raw).is_none()
    {
        println!(
            "cargo:warning=DAD_BUILD_ID=\"{}\" was ignored: a build id must be a single line of \
             ASCII alphanumerics, `.`, `-`, `+` or `_` (the shape is \
             `<version>-g<short-sha>[-dirty]`). Falling back to the git-composed build id.",
            escape_for_cargo_warning(raw)
        );
    }
    let build_id = resolve_build_id(
        injected_build_id.as_deref(),
        &version.value,
        short_sha.as_deref(),
        dirty,
    );
    emit_rustc_env("DAD_BUILD_ID", &build_id);

    // Re-run when the checkout moves to another commit. `git_watch_names`
    // documents which file catches what, and `git_watch_paths` which of them
    // are watched: HEAD, its reflog, the index (a staged dirty/clean flip), the
    // branch's ref file, and where a branch lives that has neither a ref file nor
    // a reflog.
    //
    // In a git worktree, `.git` is a *file* containing
    // `gitdir: <main-repo>/.git/worktrees/<name>`, not a directory, so a literal
    // `.git/HEAD` points at nothing. `resolve_git_path` finds the real file
    // under `.git/worktrees/<name>/...`, or in the shared git directory for the
    // refs.
    if use_git {
        let head_ref = parse_head_ref_path();
        for path in git_watch_paths(head_ref.as_deref(), &resolve_git_path) {
            emit_rerun_if_changed_path(&path);
        }
    }
}

/// `cargo:rerun-if-changed` for a file path, under the same line-protocol
/// rule as every other directive this script emits.
pub fn emit_rerun_if_changed_path(path: &Path) {
    let path = path.to_string_lossy();
    assert!(
        is_single_line_directive_value(&path),
        "refusing to emit cargo:rerun-if-changed for \"{}\": not a single safe line",
        escape_for_cargo_warning(&path)
    );
    println!("cargo:rerun-if-changed={path}");
}

/// Emit `cargo:rustc-env=<name>=<value>` after a final line-protocol check.
///
/// Cargo reads build-script stdout line by line, so a value containing CR/LF
/// would let whoever supplied it append a second directive of their choosing
/// (`rustc-cfg`, `rustc-link-arg`, another `rustc-env`). Every value reaching
/// here has already been validated — `semver` for the version, the bounded
/// alphabet for the build id, Cargo itself for `CARGO_PKG_VERSION`, hex for the
/// short sha — so this is a backstop that only fires if a future edit adds an
/// unvalidated source. Failing the build loudly is the right outcome then:
/// emitting the value is the one thing we must not do.
fn emit_rustc_env(name: &str, value: &str) {
    assert!(
        is_single_line_directive_value(value),
        "refusing to emit cargo:rustc-env={name}: the value is not a single safe line (\"{}\")",
        escape_for_cargo_warning(value)
    );
    println!("cargo:rustc-env={name}={value}");
}

/// `relative` resolved through `git rev-parse --git-path`, or the literal
/// `.git/<relative>` when that fails; `None` when the result is not a single
/// safe directive line.
fn resolve_git_path(relative: &str) -> Option<PathBuf> {
    let resolved = Command::new("git")
        .args(["rev-parse", "--git-path", relative])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        })
        .filter(|s| !s.is_empty())
        // Same line-protocol rule as `emit_rustc_env`: a path is git-supplied,
        // so a CR/LF in it would open a second directive. Fall back to the
        // literal path rather than emitting it.
        .filter(|s| is_single_line_directive_value(s))
        .unwrap_or_else(|| format!(".git/{relative}"));
    if !is_single_line_directive_value(&resolved) {
        // Only reachable if `relative` itself is unsafe, which
        // `parse_head_ref_path` already rules out. Watching nothing is a
        // stale-build-id risk; emitting it is a directive-injection one.
        return None;
    }
    Some(PathBuf::from(resolved))
}

/// Read `name` from the build environment, treating unset, empty and
/// all-whitespace alike as "not injected" so `DAD_VERSION=` in a CI script
/// behaves like no injection at all rather than emitting a blank version.
fn build_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The raw `git describe --tags --abbrev=0` output for the build checkout, or
/// `None` when git is unavailable / this is not a repo / no tags are reachable.
/// Validation and the `v` strip happen in [`normalize_version`], which the
/// injected value goes through too.
fn git_tag() -> Option<String> {
    let output = Command::new("git")
        .args(["describe", "--tags", "--abbrev=0"])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let tag = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if tag.is_empty() { None } else { Some(tag) }
}

/// The short HEAD sha, or `None` when git metadata is unavailable. Any git
/// failure degrades to `None` rather than aborting the build, so tarball /
/// shallow-clone builds still produce a usable `DAD_BUILD_ID` (the
/// `-unknown` sentinel composed by [`resolve_build_id`]).
fn git_short_sha() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

/// Is the work tree dirty? `--no-optional-locks` (issue #2072): a plain
/// `git status` refreshes the index's stat cache and writes the index back,
/// and the index is one of the files this script watches, so every run made
/// the next `cargo` command see a changed index and rebuild the root crate.
fn git_is_dirty() -> bool {
    let Ok(output) = Command::new("git")
        .args(["--no-optional-locks", "status", "--porcelain"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    !output.stdout.is_empty()
}

/// Resolve the symbolic ref path HEAD points at (e.g. `refs/heads/main`)
/// via `git symbolic-ref -q HEAD`. Returns `None` on detached HEAD (the
/// existing HEAD watch already covers that case) or when git isn't
/// available.
///
/// We can't read `.git/HEAD` directly: in a worktree, `.git` is a *file*
/// containing `gitdir: ...`, not a directory, so the literal path
/// points at nothing. `git symbolic-ref` handles both layouts uniformly
/// and prints just the ref path (or fails silently with a non-zero exit
/// when HEAD is detached).
fn parse_head_ref_path() -> Option<String> {
    let output = Command::new("git")
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let ref_path = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if ref_path.is_empty() || !is_single_line_directive_value(&ref_path) {
        None
    } else {
        Some(ref_path)
    }
}

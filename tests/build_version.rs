//! Issue #250 — unit tests for the build-time `DAD_VERSION` / `DAD_BUILD_ID`
//! resolver.
//!
//! `cargo test` cannot reach code inside `build.rs`: the build script is
//! compiled as its own binary and this crate cannot import from it. So the
//! resolution logic lives in `build_version_resolve.rs` at the repo root,
//! which `build.rs` and this file both compile as an out-of-line module (a
//! module rather than an `include!` so rustfmt — which does not follow
//! `include!` — covers the shared file too). The functions take the env value
//! and the git output as parameters, so these tests never mutate the process
//! environment.
//!
//! The tests of the watch list (issue #3123) are the ones that run git:
//! which file git writes for a commit, a switch or a packed ref is the question,
//! so each makes a repository, takes the list a build would watch, changes the
//! repository, and compares.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../src/test_temp.rs"]
mod test_temp;

#[path = "../src/test_git.rs"]
mod test_git;

#[path = "../build_version_resolve.rs"]
mod build_version_resolve;

use build_version_resolve::{
    VersionSource, build_needs_git, escape_for_cargo_warning, git_watch_names, git_watch_paths,
    is_single_line_directive_value, normalize_build_id, normalize_version, ref_ancestor_dirs,
    resolve_build_id, resolve_version,
};

/// The `Cargo.toml` placeholder, i.e. what a source build wrongly reported
/// before this fix. Spelled out rather than read from `CARGO_PKG_VERSION` so
/// the expectations stay readable.
const PLACEHOLDER: &str = "0.1.0";

/// What a build reports when it falls through to [`PLACEHOLDER`]: the
/// placeholder marked as a build whose version is unknown (issue #326).
const PLACEHOLDER_REPORTED: &str = "0.1.0+unknown";

#[test]
fn version_resolution_prefers_injection_then_git_then_cargo_pkg_version() {
    // 1. A valid injected DAD_VERSION wins even when git has a usable tag.
    let r = resolve_version(Some("2.3.4"), Some("v1.0.0"), PLACEHOLDER);
    assert_eq!(r.value, "2.3.4");
    assert_eq!(r.source, VersionSource::Injected);

    // The injected value goes through the same `v`/`V` strip and whitespace
    // trim as a git tag.
    assert_eq!(
        resolve_version(Some(" v2.3.4\n"), Some("v1.0.0"), PLACEHOLDER).value,
        "2.3.4"
    );
    assert_eq!(
        resolve_version(Some("1.2.3-alpha.0"), None, PLACEHOLDER).value,
        "1.2.3-alpha.0",
        "a SemVer pre-release suffix is a legitimate injection (this project tags them)"
    );

    // 2. No injection -> the git tag, exactly as before this change.
    let r = resolve_version(None, Some("v1.0.0"), PLACEHOLDER);
    assert_eq!(r.value, "1.0.0");
    assert_eq!(r.source, VersionSource::Git);

    // An empty / blank injection is "not injected", not an empty version.
    let r = resolve_version(Some("   "), Some("v1.0.0"), PLACEHOLDER);
    assert_eq!(r.value, "1.0.0");
    assert_eq!(r.source, VersionSource::Git);

    // 3. Neither -> the CARGO_PKG_VERSION placeholder (build.rs warns here).
    let r = resolve_version(None, None, PLACEHOLDER);
    assert_eq!(r.value, PLACEHOLDER_REPORTED);
    assert_eq!(r.source, VersionSource::Placeholder);
}

#[test]
fn build_id_prefers_injection_then_composes_then_degrades_to_unknown() {
    // 1. An injected DAD_BUILD_ID wins, even with git metadata available — a
    //    packager's id has no format to conform to beyond the bounded
    //    single-line alphabet.
    assert_eq!(
        resolve_build_id(Some("1.2.3-nixpkgs"), "1.2.3", Some("abc1234"), true),
        "1.2.3-nixpkgs"
    );
    assert_eq!(
        resolve_build_id(Some("  1.2.3-nixpkgs  "), "1.2.3", None, false),
        "1.2.3-nixpkgs",
        "surrounding whitespace from a shell export is trimmed"
    );

    // 2. No injection -> `<version>-g<short-sha>[-dirty]` (PRD #103 M1.0).
    assert_eq!(
        resolve_build_id(None, "1.2.3", Some("abc1234"), false),
        "1.2.3-gabc1234"
    );
    assert_eq!(
        resolve_build_id(None, "1.2.3", Some("abc1234"), true),
        "1.2.3-gabc1234-dirty"
    );

    // 3. No injection and no git metadata -> `<version>-unknown`, today's
    //    degradation, pinned. The dirty flag cannot reach the composed id.
    assert_eq!(
        resolve_build_id(None, "1.2.3", None, false),
        "1.2.3-unknown"
    );
    assert_eq!(resolve_build_id(None, "1.2.3", None, true), "1.2.3-unknown");
    assert_eq!(
        resolve_build_id(Some(""), "1.2.3", Some(""), false),
        "1.2.3-unknown",
        "blank strings count as absent on both inputs"
    );
}

#[test]
fn invalid_injected_version_falls_through_instead_of_being_emitted() {
    // `src/version.rs` parses DAD_VERSION with `semver` and `.expect()`s, so
    // emitting any of these would panic the binary at startup. Each must fall
    // through to the next resolution step instead.
    for bad in [
        "1.2",            // not a X.Y.Z core
        "1.2.3.4",        // too many core fields
        "release-7",      // not numeric at all
        "v",              // bare prefix
        "",               // blank
        "1.2.x",          // non-numeric core field
        "01.2.3",         // SemVer forbids a leading zero in a core field
        "1.2.3-",         // empty pre-release
        "1.2.3-alpha..1", // empty pre-release identifier
        "1.2.3-alpha_1",  // `_` is not in the pre-release alphabet
        "1.2.3-01",       // leading zero in a numeric pre-release identifier
        "1.2.3 4.5.6",    // interior whitespace, not one version
        // A core field wider than the `u64` each is parsed into.
        "18446744073709551616.0.0",
    ] {
        let r = resolve_version(Some(bad), Some("v3.4.5"), PLACEHOLDER);
        assert_eq!(
            (r.value.as_str(), r.source),
            ("3.4.5", VersionSource::Git),
            "invalid injected DAD_VERSION {bad:?} must fall through to the git tag"
        );

        let r = resolve_version(Some(bad), None, PLACEHOLDER);
        assert_eq!(
            (r.value.as_str(), r.source),
            (PLACEHOLDER_REPORTED, VersionSource::Placeholder),
            "invalid injected DAD_VERSION {bad:?} with no git tag must fall through to the \
             CARGO_PKG_VERSION placeholder"
        );
    }

    // The same validation guards the git path, so a junk tag cannot be
    // emitted either.
    let r = resolve_version(None, Some("nightly"), PLACEHOLDER);
    assert_eq!(
        (r.value.as_str(), r.source),
        (PLACEHOLDER_REPORTED, VersionSource::Placeholder)
    );

    // Everything the resolver *does* accept must parse under the same
    // `semver` parser `src/version.rs` uses — and, symmetrically, everything
    // that parser accepts must be accepted here. A resolver stricter than the
    // parser is not "safe": it sends a *correctly* injected packager build
    // down the `0.1.0` placeholder path, which is the exact bug #250 fixes.
    // The last three cases are the ones a hand-rolled grammar got wrong:
    // SemVer build metadata, and a numeric pre-release wider than `u64`
    // (legal — a pre-release identifier is a string, not a number).
    for good in [
        "1.2.3",
        "v0.35.2",
        "0.25.0-alpha.0",
        "10.0.0-rc.1",
        "0.0.0",
        "1.2.3+meta",
        "1.2.3-alpha+meta",
        "1.2.3-99999999999999999999999",
    ] {
        let value =
            normalize_version(good).unwrap_or_else(|| panic!("{good:?} should be accepted"));
        semver::Version::parse(&value)
            .unwrap_or_else(|e| panic!("accepted {good:?} -> {value:?} must parse as semver: {e}"));
        assert_eq!(
            resolve_version(Some(good), None, PLACEHOLDER).source,
            VersionSource::Injected,
            "{good:?} is valid SemVer, so injecting it must win rather than degrade to the \
             placeholder"
        );
    }
}

/// FIX 1 (reviewer #1 / auditor #1): Cargo parses build-script stdout **line by
/// line**, so an interior newline in an emitted value promotes the rest of the
/// value into a second `cargo:` directive. `DAD_BUILD_ID='foo\ncargo:rustc-env=
/// INJECTED=yes'` used to set both variables.
#[test]
fn injected_build_id_with_a_line_break_cannot_inject_a_cargo_directive() {
    for hostile in [
        "foo\ncargo:rustc-env=INJECTED=yes",
        "foo\r\ncargo:rustc-cfg=feature=\"backdoor\"",
        "foo\rcargo:rustc-link-arg=-Wl,--wrap=main",
        "foo\ncargo:warning=spoofed",
        "1.2.3-g0000000\nrustc-env=X=y",
        "foo\u{1b}[2Jbar",     // terminal escape, no line break
        "foo\u{202e}rab",      // bidi override, no line break
        "two words",           // interior whitespace is not trimmed away
        "id\u{7f}",            // DEL
        "cargo:rustc-env=X=y", // inert on its own, but not a build id
        "\n",                  // whitespace-only after the newline
        "1.2.3;rm -rf /",      // outside the bounded alphabet
    ] {
        assert_eq!(
            normalize_build_id(hostile),
            None,
            "{hostile:?} must not be accepted as a build id"
        );
        // Rejection is a fall-through, exactly as if the variable were absent:
        // the composed git value, then `-unknown`.
        assert_eq!(
            resolve_build_id(Some(hostile), "1.2.3", Some("abc1234"), false),
            "1.2.3-gabc1234",
            "a rejected build id must fall through to the composed value"
        );
        assert_eq!(
            resolve_build_id(Some(hostile), "1.2.3", None, false),
            "1.2.3-unknown",
            "a rejected build id with no git metadata must fall through to `-unknown`"
        );
    }

    // The bounded alphabet still accepts every id a real packager writes.
    for ok in [
        "1.2.3-gabc1234",
        "1.2.3-gabc1234-dirty",
        "1.2.3-nixpkgs",
        "1.2.3-1ubuntu1",
        "1.2.3+build.7",
        "0.35.2_rc1",
    ] {
        assert_eq!(normalize_build_id(ok).as_deref(), Some(ok));
    }
}

/// FIX 1, version side: an injected `DAD_VERSION` carrying a newline must be
/// rejected (it is not valid SemVer) **and** must be safe to name in the
/// `cargo:warning=` that reports the rejection — `build.rs` renders it with
/// [`escape_for_cargo_warning`] rather than interpolating it raw, so the
/// rejected value cannot open a directive line of its own.
#[test]
fn rejected_version_is_safe_to_name_in_a_cargo_warning() {
    let hostile = "1.2\ncargo:rustc-env=INJECTED=yes";
    assert_eq!(normalize_version(hostile), None);
    assert_eq!(
        resolve_version(Some(hostile), Some("v3.4.5"), PLACEHOLDER).source,
        VersionSource::Git
    );

    let escaped = escape_for_cargo_warning(hostile);
    assert!(
        is_single_line_directive_value(&escaped),
        "the escaped form must be a single safe line, got {escaped:?}"
    );
    assert!(
        !escaped.contains('\n') && !escaped.contains('\r'),
        "the escaped form must not carry a real line break, got {escaped:?}"
    );
    assert!(
        escaped.contains("\\ncargo:rustc-env=INJECTED=yes"),
        "the value must still be legible to whoever reads the build log, got {escaped:?}"
    );

    // Control and bidi codepoints are escaped too, so a warning cannot clear
    // or reorder the terminal reading it.
    assert_eq!(escape_for_cargo_warning("a\u{1b}[2Jb"), "a\\u{1b}[2Jb");
    assert_eq!(escape_for_cargo_warning("a\u{202e}b"), "a\\u{202e}b");
    assert_eq!(
        escape_for_cargo_warning("plain-1.2.3"),
        "plain-1.2.3",
        "an ordinary value is left alone"
    );
}

/// The line-protocol predicate every emitted value passes through in
/// `build.rs`'s `emit_rustc_env`, pinned directly.
#[test]
fn line_protocol_check_rejects_control_characters() {
    assert!(is_single_line_directive_value("1.2.3-gabc1234"));
    assert!(is_single_line_directive_value("1.2.3+meta"));
    assert!(!is_single_line_directive_value("a\nb"));
    assert!(!is_single_line_directive_value("a\rb"));
    assert!(!is_single_line_directive_value("a\u{1b}b"));
    assert!(!is_single_line_directive_value("a\u{85}b"));
    assert!(!is_single_line_directive_value("a\u{0}b"));

    // Everything the resolver can emit passes it, on every path.
    for value in [
        resolve_version(Some("v1.2.3+meta"), None, PLACEHOLDER).value,
        resolve_version(None, Some("v0.35.2"), PLACEHOLDER).value,
        resolve_version(None, None, PLACEHOLDER).value,
        resolve_build_id(Some("1.2.3-nixpkgs"), "1.2.3", None, false),
        resolve_build_id(None, "1.2.3", Some("abc1234"), true),
        resolve_build_id(None, "1.2.3", None, false),
    ] {
        assert!(
            is_single_line_directive_value(&value),
            "{value:?} must be safe to emit as a cargo: directive value"
        );
    }
}

/// Issue #2072: git is skipped (no commands, no watched files) only when
/// neither value can come from it — a valid `DAD_BUILD_ID` injection AND a
/// version that came from a valid `DAD_VERSION` injection. Any other
/// combination keeps git, because a checkout can move the sha or the tag.
#[test]
fn git_is_needed_unless_both_values_are_validly_injected() {
    assert!(!build_needs_git(
        VersionSource::Injected,
        Some("1.2.3-gabc1234")
    ));
    // The build id still comes from git.
    assert!(build_needs_git(VersionSource::Injected, None));
    assert!(build_needs_git(VersionSource::Injected, Some("   ")));
    // An injected build id that fails validation falls through to git.
    assert!(build_needs_git(VersionSource::Injected, Some("bad\nid")));
    // The version still comes from a tag, or could once a tag is reachable.
    assert!(build_needs_git(VersionSource::Git, Some("1.2.3-gabc1234")));
    assert!(build_needs_git(
        VersionSource::Placeholder,
        Some("1.2.3-gabc1234")
    ));
}

/// Issues #2072 and #3123: the watched git files. `packed-refs`, which every
/// worktree shares, is watched only when nothing else would show the branch's
/// next commit; the branch ref comes last and only when HEAD is on a branch.
#[test]
fn git_watch_names_leave_out_a_packed_refs_that_does_not_matter() {
    let always = ["HEAD", "logs/HEAD", "index", "reftable/tables.list"];
    assert_eq!(git_watch_names(None, false), always);
    assert_eq!(
        git_watch_names(Some("refs/heads/main"), true),
        [&always[..], &["refs/heads/main"]].concat()
    );
    assert_eq!(
        git_watch_names(Some("refs/heads/main"), false),
        [&always[..], &["packed-refs", "refs/heads/main"]].concat()
    );
}

/// Issue #2072 (PR #2177 review): a nested branch whose loose ref file and its
/// own directory are both missing still gets a watch, on the nearest existing
/// ancestor. The candidates run nearest first and stop at the ref namespace,
/// never `refs/` or the git dir.
#[test]
fn ref_ancestor_dirs_run_nearest_first_and_stop_at_the_namespace() {
    assert_eq!(
        ref_ancestor_dirs("refs/heads/agent/team/x"),
        ["refs/heads/agent/team", "refs/heads/agent", "refs/heads"]
    );
    assert_eq!(ref_ancestor_dirs("refs/heads/main"), ["refs/heads"]);
    assert!(ref_ancestor_dirs("refs/heads").is_empty());
    assert!(ref_ancestor_dirs("HEAD").is_empty());
}

/// Throwaway repositories: `main`, with one commit tagged `v1.0.0`, and a
/// worktree linked to it on the branch `agent/linked`.
struct Repos {
    root: tempfile::TempDir,
}

impl Repos {
    /// With the `files` ref format, which keeps every ref in a file of its own
    /// or in `packed-refs`.
    fn new() -> Self {
        Self::init(&[]).expect("git init")
    }

    /// `None` when git refuses `options`.
    fn init(options: &[&str]) -> Option<Self> {
        let repos = Repos {
            root: test_temp::tempdir().expect("make the fixture's directory"),
        };
        std::fs::create_dir(repos.main()).expect("make the main checkout");
        std::fs::create_dir(repos.empty()).expect("make the empty directory");
        let template = format!("--template={}", repos.empty().display());
        let init = ["init", "-q", "-b", "main", template.as_str()];
        repos.try_git(&repos.main(), &[&init[..], options].concat())?;
        repos.commit(&repos.main(), "one");
        repos.git(&repos.main(), &["tag", "v1.0.0"]);
        let linked = repos.linked();
        let linked = linked.to_str().expect("a UTF-8 fixture path");
        repos.git(
            &repos.main(),
            &["worktree", "add", "-q", "-b", "agent/linked", linked],
        );
        repos.commit(&repos.linked(), "two");
        Some(repos)
    }

    fn main(&self) -> PathBuf {
        self.root.path().join("main")
    }

    fn linked(&self) -> PathBuf {
        self.root.path().join("linked")
    }

    /// A directory with nothing in it: no template and no hook.
    fn empty(&self) -> PathBuf {
        self.root.path().join("empty")
    }

    fn try_git(&self, at: &Path, args: &[&str]) -> Option<String> {
        let mut git = Command::new("git"); // linkage-check:allow-bare-git
        test_git::isolate(&mut git, self.root.path());
        let out = git
            .current_dir(at)
            .env("HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path())
            .env("GIT_CEILING_DIRECTORIES", self.root.path())
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@t.t")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@t.t")
            // No background gc: it would pack refs in the middle of a test.
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            // And no helper program, whatever the repository's own config says.
            .arg("-c")
            .arg(format!("core.hooksPath={}", self.empty().display()))
            .args(["-c", "core.fsmonitor=false"])
            .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("start git {args:?}: {e}"));
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn git(&self, at: &Path, args: &[&str]) -> String {
        self.try_git(at, args)
            .unwrap_or_else(|| panic!("git {args:?} failed in {}", at.display()))
    }

    /// Commit `text` as the content of the one tracked file.
    fn commit(&self, at: &Path, text: &str) {
        std::fs::write(at.join("file"), text).expect("write the tracked file");
        self.git(at, &["add", "file"]);
        self.git(at, &["commit", "-q", "-m", text]);
    }

    fn pack(&self) {
        self.git(&self.main(), &["pack-refs", "--all", "--prune"]);
    }

    /// The tag and the commit `build.rs` would put in the build id.
    fn id(&self, at: &Path) -> (Option<String>, Option<String>) {
        (
            self.try_git(at, &["describe", "--tags", "--abbrev=0"]),
            self.try_git(at, &["rev-parse", "--short", "HEAD"]),
        )
    }

    /// What a build in `at` watches, as `build.rs` works it out.
    fn watched(&self, at: &Path) -> Vec<PathBuf> {
        let head_ref = self.try_git(at, &["symbolic-ref", "-q", "HEAD"]);
        git_watch_paths(head_ref.as_deref(), &|name| {
            let path = self.try_git(at, &["rev-parse", "--git-path", name])?;
            Some(at.join(path))
        })
    }

    /// Run `change`, and say whether the next build in `at` runs `build.rs`
    /// again. Contents stand in for the timestamps cargo compares, so that two
    /// writes within one tick of the clock are told apart.
    fn reruns(&self, at: &Path, change: impl FnOnce()) -> bool {
        let watched = self.watched(at);
        assert!(
            !watched.is_empty(),
            "nothing is watched in {}",
            at.display()
        );
        for path in &watched {
            // cargo reruns the script on every build for a missing one.
            assert!(path.exists(), "watched and missing: {}", path.display());
        }
        let read = || -> Vec<BTreeMap<PathBuf, Vec<u8>>> {
            watched.iter().map(|path| contents(path)).collect()
        };
        let before = read();
        change();
        before != read()
    }

    /// `change` moves the build id, and the next build picks it up.
    #[track_caller]
    fn catches(&self, at: &Path, what: &str, change: impl FnOnce()) {
        let before = self.id(at);
        assert!(
            self.reruns(at, change),
            "{what}: build.rs does not run again"
        );
        assert_ne!(before, self.id(at), "{what}: the fixture moved nothing");
    }
}

/// Every file at or under `path`; empty when it is gone.
fn contents(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![path.to_path_buf()];
    while let Some(path) = todo.pop() {
        if let Ok(entries) = std::fs::read_dir(&path) {
            todo.extend(entries.map(|e| e.expect("list a git directory").path()));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.insert(path, bytes);
        }
    }
    out
}

#[test]
fn a_commit_and_an_amend_are_caught() {
    let r = Repos::new();
    for at in [r.main(), r.linked()] {
        r.catches(&at, "commit", || r.commit(&at, "commit"));
        r.catches(&at, "amend", || {
            r.git(&at, &["commit", "-q", "--amend", "-m", "amended"]);
        });
        r.catches(&at, "empty commit", || {
            r.git(&at, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        });
    }
}

#[test]
fn a_branch_switch_is_caught() {
    let r = Repos::new();
    r.git(&r.main(), &["branch", "older"]);
    r.commit(&r.main(), "newer");
    r.catches(&r.main(), "switch", || {
        r.git(&r.main(), &["checkout", "-q", "older"]);
    });
    r.catches(&r.linked(), "switch in a linked worktree", || {
        r.git(&r.linked(), &["checkout", "-q", "main"]);
    });
}

#[test]
fn a_detached_head_is_caught() {
    let r = Repos::new();
    for at in [r.main(), r.linked()] {
        r.commit(&at, "before");
        r.catches(&at, "detach at another commit", || {
            r.git(&at, &["checkout", "-q", "--detach", "HEAD~1"]);
        });
        r.catches(&at, "commit on a detached HEAD", || r.commit(&at, "after"));
    }
}

/// A ref file that git deletes when it packs the branch counts as changed, so
/// the next build runs `build.rs` once and watches where the branch is now.
#[test]
fn a_ref_that_is_packed_and_becomes_loose_again_is_caught() {
    let r = Repos::new();
    for at in [r.main(), r.linked()] {
        r.commit(&at, "loose");
        assert!(r.reruns(&at, || r.pack()), "packing the branch");
        r.catches(&at, "commit on a packed branch", || r.commit(&at, "again"));
        r.catches(&at, "commit, then packed, in one go", || {
            r.commit(&at, "and packed");
            r.pack();
        });
        r.catches(&at, "packed, loose and packed again in one go", || {
            r.commit(&at, "twice");
            r.pack();
        });
    }
}

/// With the reflog off, only the branch's own ref shows a commit.
#[test]
fn a_commit_without_a_reflog_is_caught() {
    let r = Repos::new();
    let at = r.main();
    r.git(
        &at,
        &["config", "--local", "core.logAllRefUpdates", "false"],
    );
    std::fs::remove_dir_all(at.join(".git/logs")).expect("remove the reflogs");
    r.catches(&at, "commit on a loose branch", || r.commit(&at, "loose"));
    r.pack();
    r.catches(&at, "commit on a packed branch", || r.commit(&at, "packed"));
}

/// The version comes from the newest tag HEAD can reach. A tag that arrives with
/// its commit is caught by the commit. One added to a commit already checked out
/// writes a file under `refs/tags/`, which is not watched.
#[test]
fn a_new_tag_is_caught_by_the_commit_that_brings_it() {
    let r = Repos::new();
    for (at, tag) in [(r.main(), "v2.0.0"), (r.linked(), "v3.0.0")] {
        r.commit(&at, "untagged");
        let older = r.id(&at).0;
        assert!(
            !r.reruns(&at, || {
                r.git(&at, &["tag", tag]);
            }),
            "a tag alone"
        );
        assert_ne!(older, r.id(&at).0, "the tag does move the version");
        r.catches(&at, "the next commit", || r.commit(&at, tag));
    }
}

/// A tag change that reaches only `packed-refs` is not caught on a packed branch
/// (issue #3123): that file is every worktree's, so watching it cost a recompile
/// whenever one of them deleted a packed branch. The next commit catches up.
#[test]
fn a_tag_change_in_packed_refs_is_caught_by_the_next_commit_only() {
    for checkout in [Repos::main, Repos::linked] {
        let r = Repos::new();
        let at = checkout(&r);
        let change = |what: &str, change: &dyn Fn()| {
            r.commit(&at, what);
            r.pack();
            let before = r.id(&at).0;
            assert!(!r.reruns(&at, change), "{what}");
            assert_ne!(before, r.id(&at).0, "{what}: the version does change");
            r.catches(&at, "the next commit", || r.commit(&at, "next"));
        };
        change("added and packed", &|| {
            r.git(&at, &["tag", "v2.0.0"]);
            r.pack();
        });
        // From the first commit to this one, where it is nearer than v2.0.0.
        let target = || r.git(&at, &["rev-parse", "v1.0.0"]);
        let old = target();
        change("moved and packed", &|| {
            r.git(&at, &["tag", "-f", "v1.0.0"]);
            r.pack();
        });
        assert_ne!(old, target(), "the tag did not move");
        change("deleted", &|| {
            r.git(&at, &["tag", "-d", "v1.0.0"]);
        });
    }
}

/// `HEAD` and its reflog are the worktree's own, the branch ref is in the shared
/// git directory, and neither moves with another worktree's work.
#[test]
fn a_linked_worktree_watches_its_own_head_and_not_the_other_worktrees() {
    let r = Repos::new();
    let shared = r.main().join(".git");
    let own = shared.join("worktrees").join("linked");
    let watched: Vec<PathBuf> = r
        .watched(&r.linked())
        .iter()
        .map(|path| path.canonicalize().expect("a watched path exists"))
        .collect();
    for path in [
        own.join("HEAD"),
        own.join("logs/HEAD"),
        shared.join("refs/heads/agent/linked"),
    ] {
        let path = path.canonicalize().expect("git made it");
        assert!(watched.contains(&path), "{path:?} is not in {watched:?}");
    }

    r.git(&r.main(), &["branch", "gone"]);
    r.pack();
    r.commit(&r.linked(), "loose again");
    assert!(
        !r.reruns(&r.linked(), || {
            r.commit(&r.main(), "elsewhere");
            r.git(&r.main(), &["branch", "-q", "-D", "gone"]);
        }),
        "a commit and a packed branch's deletion in the main checkout"
    );
}

/// The worktrees' `agent/…` branches share `packed-refs` and
/// `refs/heads/agent/`, and a packed branch has no ref file of its own to watch
/// instead: a sibling's work must still not reach this worktree's build
/// (issue #3123).
#[test]
fn a_packed_branch_is_not_disturbed_by_another_worktrees_branches() {
    let r = Repos::new();
    r.git(&r.main(), &["branch", "gone"]);
    r.pack();
    assert!(
        !r.reruns(&r.linked(), || {
            r.git(&r.main(), &["checkout", "-q", "-b", "agent/sibling"]);
            r.commit(&r.main(), "sibling");
            r.git(&r.main(), &["branch", "-q", "-D", "gone"]);
        }),
        "a sibling's branch, its commit and a packed branch's deletion"
    );
}

/// Git packs the branch while the list is being built, with the HEAD reflog
/// off. The list still holds the branch's file, which cargo then finds missing
/// and runs the script again.
#[test]
fn a_branch_packed_while_the_list_is_built_is_still_watched() {
    let dir = test_temp::tempdir().expect("make the git directory");
    let name = "refs/heads/main";
    let file = dir.path().join(name);
    std::fs::create_dir_all(file.parent().expect("its directory")).expect("make refs/heads");
    std::fs::write(&file, "").expect("write the ref file");
    let looks = std::cell::Cell::new(0);
    let paths = git_watch_paths(Some(name), &|asked| {
        if asked == name {
            looks.set(looks.get() + 1);
            if looks.get() == 2 {
                std::fs::remove_file(&file).expect("pack the branch");
            }
        }
        Some(dir.path().join(asked))
    });
    assert!(paths.contains(&file), "{paths:?}");
}

/// Staging moves the `-dirty` suffix, which the TUI's handshake compares
/// (PRD #103). An unstaged edit writes no git file, so it has never been caught.
#[test]
fn a_staged_edit_and_its_undoing_are_caught() {
    let r = Repos::new();
    for at in [r.main(), r.linked()] {
        assert!(
            !r.reruns(&at, || {
                std::fs::write(at.join("file"), "edited").expect("edit the tracked file");
            }),
            "an unstaged edit"
        );
        assert!(
            r.reruns(&at, || {
                r.git(&at, &["add", "file"]);
            }),
            "staging it"
        );
        assert!(
            r.reruns(&at, || {
                r.git(&at, &["checkout", "-q", "HEAD", "--", "file"]);
            }),
            "undoing it"
        );
    }
}

/// The `reftable` ref format has no file per branch and no `logs/HEAD`. Without
/// its table list, a commit that leaves the index alone would be missed. In a
/// linked worktree this depends on the HEAD reflog, which is on here: see
/// [`git_watch_paths`] for what is missed without it.
#[test]
fn a_commit_in_a_reftable_repository_is_caught() {
    let Some(r) = Repos::init(&["--ref-format=reftable"]) else {
        eprintln!("SKIP: this git has no `reftable` ref format");
        return;
    };
    for at in [r.main(), r.linked()] {
        r.catches(&at, "commit", || r.commit(&at, "commit"));
        r.catches(&at, "amend", || {
            r.git(&at, &["commit", "-q", "--amend", "-m", "amended"]);
        });
        r.catches(&at, "empty commit", || {
            r.git(&at, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        });
        r.catches(&at, "detach at another commit", || {
            r.git(&at, &["checkout", "-q", "--detach", "HEAD~1"]);
        });
    }
}

/// Set in the process that [`a_fixture_ignores_the_git_environment_it_inherits`]
/// starts.
const HOSTILE: &str = "DAD_TEST_BUILD_VERSION_HOSTILE_GIT";

/// A developer's exported git settings reach no fixture, and no fixture writes to
/// them (issue #3123). The test starts itself again with a `GIT_CONFIG`, a
/// template and a repository of its own in the environment, makes the fixture
/// there, and looks at what became of them.
#[test]
fn a_fixture_ignores_the_git_environment_it_inherits() {
    if std::env::var_os(HOSTILE).is_some() {
        let r = Repos::new();
        let at = r.main();
        r.git(
            &at,
            &["config", "--local", "core.logAllRefUpdates", "false"],
        );
        let config = std::fs::read_to_string(at.join(".git/config")).expect("its own config");
        assert!(config.contains("logAllRefUpdates"), "{config}");
        // `Repos::new` names a template of its own, which outranks the
        // variable, so only an `init` that names none shows that it is gone.
        r.git(r.root.path(), &["init", "-q", "plain"]);
        let plain = r.root.path().join("plain/.git");
        assert!(plain.is_dir(), "no repository of its own");
        assert!(!plain.join("sentinel").exists(), "the template was copied");
        assert!(
            at.join(".git/refs/heads/main").is_file(),
            "not a file per ref"
        );
        assert_eq!(r.git(&at, &["log", "-1", "--format=%s"]), "one");
        return;
    }

    let scratch = test_temp::tempdir().expect("make the sentinels' directory");
    let root = scratch.path();
    let config = root.join("sentinel-config");
    let template = root.join("sentinel-template");
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&template).expect("make the template");
    std::fs::write(template.join("sentinel"), "").expect("fill the template");
    std::fs::write(&config, "").expect("write the config");

    // What the two variables do to a git that has them: `isolate` comes first
    // here, so that this command cannot reach a real repository either.
    let control = |args: &[&str]| {
        let mut git = Command::new("git"); // linkage-check:allow-bare-git
        test_git::isolate(&mut git, root);
        let status = git
            .current_dir(root)
            .env("HOME", root)
            .env("GIT_CEILING_DIRECTORIES", root)
            .env("GIT_CONFIG", &config)
            .env("GIT_TEMPLATE_DIR", &template)
            .args(args)
            .status()
            .expect("start git");
        assert!(status.success(), "git {args:?}: {status}");
    };
    control(&["init", "-q", "elsewhere"]);
    control(&["config", "sentinel.reached", "true"]);
    assert!(elsewhere.join(".git/sentinel").is_file());
    let before = std::fs::read_to_string(&config).expect("read the config");
    assert!(before.contains("reached"), "{before}");
    let repository = contents(&elsewhere);

    let out = Command::new(std::env::current_exe().expect("this test binary"))
        .args([
            "a_fixture_ignores_the_git_environment_it_inherits",
            "--nocapture",
        ])
        .env(HOSTILE, "1")
        .env("GIT_CONFIG", &config)
        .env("GIT_TEMPLATE_DIR", &template)
        .env("GIT_DEFAULT_REF_FORMAT", "reftable")
        .env("GIT_DIR", elsewhere.join(".git"))
        .env("GIT_WORK_TREE", &elsewhere)
        .output()
        .expect("start this test again");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("1 passed"), "it ran no test: {stdout}");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
    assert_eq!(contents(&elsewhere), repository, "it wrote to GIT_DIR");
}

//! Test-write containment for every agent-config writer (PRD #1487).
//!
//! The deck writes into configuration files that belong to other programs:
//! Codex's `hooks.json` and `config.toml`, Claude Code's `settings.json`,
//! Devin's `config.json`, the OpenCode plugin and the Pi extension. In
//! production those live under the user's real home, which is the point. In a
//! test they must not: on 2026-10-03 fast-tier fixtures that spawned Codex
//! stand-ins without isolating `HOME` let the wrapper's automatic install
//! rewrite the operator's real `~/.codex/hooks.json`, and Codex then held every
//! start on its hook-review screen.
//!
//! [`ensure_config_write_allowed`] is the one check every writer calls before
//! it creates a directory, a temp file or a backup, renames over a
//! destination, or deletes one. It is inert for a user; in a test process it
//! refuses any destination that does not resolve inside an owned root.
//!
//! # When it is armed
//!
//! - **Explicitly**, by a non-empty [`MARKER_ENV`]. The owned root(s) are then
//!   [`ROOT_ENV`] and nothing else: an unset or empty root refuses every
//!   write. This is the contract a fixture spawning a child with a cleared
//!   environment hands that child.
//! - **Automatically in a test process**: in the lib target's own unit tests
//!   (`cfg(test)`), and in any process `cargo nextest` started or that inherited
//!   its environment — every integration-test binary under this repo's test
//!   aliases, and every child that did not clear its environment. Both `NEXTEST`
//!   and `NEXTEST_RUN_ID` must be non-empty: nextest sets the pair for every
//!   test it runs, while a stray `NEXTEST=1` left in a user's shell is one
//!   variable, and arming on it alone would refuse that user's real config
//!   writes (PRD #1487 review S4). When
//!   [`ROOT_ENV`] is unset there, the roots default to the places tests make
//!   scratch directories ([`default_test_roots`]); the user's home is not one
//!   of them.
//!
//! A child started with a cleared environment inherits neither signal, which is
//! why the e2e harness pins both variables into the environments it builds.
//!
//! # How a destination is judged
//!
//! The destination is made absolute, then its longest existing ancestor is
//! canonicalized — resolving every symlink and `..` the way the kernel will
//! when the writer opens it — and the components that do not exist yet are
//! appended. A missing component that is a `..`, or an entry that exists but
//! cannot be resolved (a dangling symlink), is refused rather than guessed at.
//! The result must lie under one canonicalized root.
//!
//! So must the destination's own directory entry: its parent resolved the same
//! way, with the final name appended unresolved. Every guarded writer acts on
//! that entry and not only on what it names — a temp file and a backup are
//! created beside it, a rename replaces it, a removal unlinks it — and none of
//! those follows a final symlink. Judging only the resolved destination let a
//! symlink outside the owned root that points inside it pass, and the publish
//! then renamed over the outside symlink (#1614).
//!
//! # What it is not
//!
//! Best-effort protection against **accidental** misconfiguration — a test
//! that forgot to isolate `HOME` — and not a sandbox (PRD #1487 audit A4). The
//! check judges the path when it is called; the writer then creates, renames
//! and removes by pathname. A fixture that swaps a directory on the path for a
//! symlink *between* the check and the write — a concurrent ancestor swap — is
//! outside what it guarantees. Nothing in the deck does that, and a test that
//! did would be attacking its own fixture.
//!
//! A refusal is logged at `warn!` with the destination and the reason, so a
//! write that did not happen is never silent.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Arms containment explicitly. Any non-empty value.
pub const MARKER_ENV: &str = "DOT_AGENT_DECK_TEST_CONFIG_WRITE";

/// The owned root(s) an armed writer may write under, separated like `PATH`.
pub const ROOT_ENV: &str = "DOT_AGENT_DECK_TEST_CONFIG_ROOT";

/// Refuse `dest` unless containment is unarmed or `dest` resolves inside an
/// owned root. Call it before the first side effect of a write — a
/// `create_dir_all`, a temp file, a backup, a rename or a removal.
pub(crate) fn ensure_config_write_allowed(dest: &Path) -> io::Result<()> {
    check_config_write(dest).inspect_err(|e| {
        tracing::warn!(
            destination = %dest.display(),
            reason = %e,
            "agent config write refused by test containment"
        );
    })
}

/// Whether [`ensure_config_write_allowed`] would let `dest` be written, without
/// its log line. For a side effect that is only worth taking when the write it
/// serves can happen — `agent_hook_config::lock_config`'s sidecar — and whose
/// absence is not itself a refusal to report.
pub(crate) fn config_write_allowed(dest: &Path) -> bool {
    check_config_write(dest).is_ok()
}

/// Whether the deck's file logger may open `log` (issues #1791, #1796): always
/// when containment is unarmed; in a test process only when `log` resolves
/// inside an owned root and is not the deck's default debug log, which sits in
/// the OS temp dir — itself a default root — and is shared by every deck on the
/// machine that runs with `DOT_AGENT_DECK_LOG=1`.
///
/// Why: a test run inherits `DOT_AGENT_DECK_LOG` from the shell that started
/// it — a developer's, or the deck pane's the tests were started in — and every
/// deck binary a test spawned without clearing its environment appended to that
/// real `deck.log`, where its lines read as the production daemon's own. A
/// user's process is not armed, and gets its log unchanged.
///
/// Says nothing when it refuses: it is asked before a logger exists, and the
/// processes asking include the wrapper, whose stderr is an agent's terminal.
pub fn log_write_allowed(log: &Path) -> bool {
    match armed_roots() {
        Ok(None) => true,
        Ok(Some(roots)) => check_within_roots(log, &roots).is_ok() && !is_default_debug_log(log),
        Err(_) => false,
    }
}

/// Whether `log` names the same file as the default debug log.
fn is_default_debug_log(log: &Path) -> bool {
    same_log(log, &crate::platform::paths::default_debug_log_path())
}

/// Whether `log` and `other` name one file: the same resolved path, or, where
/// both exist, the same file identity — so a hard link to `other` inside an
/// owned root counts as `other` (PR #1857 review). An `other` that cannot be
/// resolved is compared as spelled.
fn same_log(log: &Path, other: &Path) -> bool {
    let resolved_other = resolve_for_containment(other).unwrap_or_else(|_| other.to_path_buf());
    if resolve_for_containment(log).is_ok_and(|log| log == resolved_other) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (std::fs::metadata(log), std::fs::metadata(other)) {
            return (a.dev(), a.ino()) == (b.dev(), b.ino());
        }
    }
    false
}

/// [`ensure_config_write_allowed`] without the log line.
fn check_config_write(dest: &Path) -> io::Result<()> {
    let Some(roots) = armed_roots()? else {
        return Ok(());
    };
    check_within_roots(dest, &roots)
}

/// The armed half of [`check_config_write`], over explicit canonical `roots`.
/// Both where an open of `dest` lands and where its own directory entry lives
/// must be under one of them (#1614).
fn check_within_roots(dest: &Path, roots: &[PathBuf]) -> io::Result<()> {
    let resolved = resolve_for_containment(dest)?;
    let entry = resolve_entry(dest)?;
    let (outside, how) = if !within(&resolved, roots) {
        (resolved, "resolves to")
    } else if !within(&entry, roots) {
        (
            entry,
            "its directory entry, which a temp file, rename or removal acts on, is",
        )
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "refusing to write agent config at {} ({how} {}): this is a test process and \
             the path is outside its owned root ({}). Point HOME / CODEX_HOME / XDG_CONFIG_HOME \
             / PI_CODING_AGENT_DIR at a directory under {ROOT_ENV}.",
            dest.display(),
            outside.display(),
            roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ))
}

fn within(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

/// Where `dest`'s own directory entry lives: its parent resolved by
/// [`resolve_for_containment`], with the final name appended unresolved. It
/// differs from the resolved destination only when the final component is a
/// symlink. A path that does not end in a name (`/`, a trailing `..`) has no
/// such entry to replace, so it is judged by its resolution alone.
fn resolve_entry(dest: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(dest)?;
    match (absolute.parent(), absolute.components().next_back()) {
        (Some(parent), Some(Component::Normal(name))) => {
            Ok(resolve_for_containment(parent)?.join(name))
        }
        _ => resolve_for_containment(&absolute),
    }
}

/// `None` when containment is not armed; otherwise the canonical owned roots,
/// or an error when there is none to write under.
fn armed_roots() -> io::Result<Option<Vec<PathBuf>>> {
    let explicit = std::env::var_os(MARKER_ENV).is_some_and(|value| !value.is_empty());
    if !explicit && !running_under_test_runner() {
        return Ok(None);
    }
    let candidates: Vec<PathBuf> = match std::env::var_os(ROOT_ENV) {
        Some(value) => std::env::split_paths(&value)
            .filter(|root| !root.as_os_str().is_empty())
            .collect(),
        None if explicit => Vec::new(),
        None => default_test_roots(),
    };
    let roots = owned_roots(&candidates);
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to write agent config: this is a test process ({MARKER_ENV} or the \
                 test runner armed containment) and {ROOT_ENV} names no existing absolute \
                 directory to write under"
            ),
        ));
    }
    Ok(Some(roots))
}

/// The candidates that name an existing absolute directory, canonicalized. A
/// root that resolves to anything else — a file, say — contributes nothing:
/// containment under a file would admit a write to the file itself (PRD #1487,
/// Qodo 4202781000).
fn owned_roots(candidates: &[PathBuf]) -> Vec<PathBuf> {
    candidates
        .iter()
        .filter(|root| root.is_absolute())
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .filter(|root| root.is_dir())
        .collect()
}

/// Whether this process is a test: the lib's own unit-test binary, or a
/// process `cargo nextest` started (directly or as an ancestor whose
/// environment was inherited). nextest sets `NEXTEST` and `NEXTEST_RUN_ID` for
/// every test it runs, and nextest is what every test alias in
/// `.cargo/config.toml` runs. Both are required (review S4): `NEXTEST` alone is
/// a generic-looking name a user's shell can carry for unrelated reasons.
fn running_under_test_runner() -> bool {
    cfg!(test) || nextest_armed(|name| std::env::var_os(name))
}

/// The nextest half of [`running_under_test_runner`], over an environment
/// lookup so it can be tested without touching the process environment.
fn nextest_armed(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    set("NEXTEST") && set("NEXTEST_RUN_ID")
}

/// Where tests make scratch directories, used as the owned roots when a test
/// process is armed without [`ROOT_ENV`]: the harness's and `test_temp`'s
/// private base `/var/tmp/dad-e2e-<uid>`, a base moved with `DAD_E2E_TMPDIR`,
/// and the OS temp dir (the harness's last rung, and where a bare
/// `tempfile::tempdir()` lands).
pub fn default_test_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(unix)]
    roots.push(
        PathBuf::from("/var/tmp")
            .join(format!("dad-e2e-{}", crate::platform::paths::current_uid())),
    );
    if let Some(moved) = std::env::var_os("DAD_E2E_TMPDIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(moved));
    }
    roots.push(std::env::temp_dir());
    roots
}

/// How many times [`resolve_for_containment`] resolves an entry again when
/// another writer's rename got in the way — the entry missing and then
/// present between two looks, or on Windows an open of the file being replaced
/// denied, or resolved to where NTFS keeps the replaced file — before it
/// refuses the path. About a second at 5 ms a try, which
/// leaves room for a scanner holding the replaced file open a while.
const RESOLVE_RACE_RETRIES: u32 = 200;

/// Resolve `dest` the way the writer's own open will: canonicalize the longest
/// existing ancestor, then append what does not exist yet.
fn resolve_for_containment(dest: &Path) -> io::Result<PathBuf> {
    let refuse = |why: &str| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing to write agent config at {}: {why}",
                dest.display()
            ),
        )
    };
    let absolute = std::path::absolute(dest)?;
    let mut existing = absolute.as_path();
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let mut raced = 0;
    loop {
        match std::fs::canonicalize(existing) {
            // Windows only: resolving opens the entry and then asks the open
            // handle for its path. When another writer's rename replaced the
            // file in between, that handle is on the replaced file, which NTFS
            // has already moved to the volume's `$Extend\$Deleted`, and the
            // answer is that path — the form most `codex_trust_008` failures
            // took on a Windows runner. Resolve it again, a bounded number of
            // times; past that, the path is judged as resolved, outside every
            // owned root, and refused.
            Ok(canonical)
                if raced < RESOLVE_RACE_RETRIES && resolved_a_replaced_file(&canonical) =>
            {
                raced += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(canonical) => {
                let mut resolved = canonical;
                for name in missing.iter().rev() {
                    resolved.push(name);
                }
                return Ok(resolved);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(existing) {
                    // A dangling symlink. A writer would follow or replace it;
                    // neither is judged here.
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(refuse("an entry on the path exists but does not resolve"));
                    }
                    // Not a symlink, so it appeared between the two calls: a
                    // concurrent writer's rename landed there, as eight
                    // `codex_trust_008` writers did on a Windows runner.
                    // Resolve it again, a bounded number of times.
                    Ok(_) if raced < RESOLVE_RACE_RETRIES => {
                        raced += 1;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                    Ok(_) => {
                        return Err(refuse("an entry on the path exists but does not resolve"));
                    }
                    Err(_) => {}
                }
                match existing.components().next_back() {
                    Some(Component::Normal(name)) => missing.push(name),
                    _ => return Err(refuse("a missing component is `..` or `.`")),
                }
                existing = existing
                    .parent()
                    .ok_or_else(|| refuse("no ancestor of the path exists"))?;
            }
            // Windows only: resolving opens the entry, and an open of a file that
            // another writer's rename is replacing — the old file is
            // delete-pending until its last handle closes — fails with
            // ERROR_ACCESS_DENIED (or ERROR_SHARING_VIOLATION) where Unix
            // succeeds, as eight `codex_trust_008` writers met on a Windows
            // runner. Resolve it again, a bounded number of times; a denial that
            // persists is a real one and is refused below.
            Err(e) if raced < RESOLVE_RACE_RETRIES && replaced_while_opened(&e) => {
                raced += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(refuse(&format!("cannot resolve the path: {e}"))),
        }
    }
}

/// Whether `canonical`, a resolved path, is under a volume's `$Extend\$Deleted`,
/// where NTFS keeps a file that was deleted or renamed over while a handle to it
/// stays open. Always false elsewhere, where no path starts with a volume prefix.
fn resolved_a_replaced_file(canonical: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut components = canonical.components();
    let named = |c: Option<Component<'_>>, want: &str| matches!(c, Some(Component::Normal(name)) if name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(want)));
    matches!(components.next(), Some(Component::Prefix(_)))
        && matches!(components.next(), Some(Component::RootDir))
        && named(components.next(), "$Extend")
        && named(components.next(), "$Deleted")
}

/// Whether `e`, from opening an entry to resolve it, is what Windows reports
/// for a file that a concurrent rename is replacing. Always false elsewhere,
/// where that open does not fail.
fn replaced_while_opened(e: &io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && matches!(
            e.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        )
}

#[cfg(test)]
mod replaced_file_tests {
    use super::*;

    /// Scenario: the signs of another writer's rename landing mid-resolve — a
    /// path under a volume's `$Extend\$Deleted`, an open denied or refused for
    /// sharing — are retried on Windows only; on every other platform, and for
    /// any other path or error, nothing changes.
    #[test]
    fn only_windows_retries_a_resolve_a_concurrent_rename_got_in_the_way_of() {
        let deleted = Path::new(r"\\?\C:\$Extend\$Deleted\000B00000015954F3DDD691C");
        let lowercase = Path::new(r"\\?\C:\$extend\$deleted\000B00000015954F3DDD691C");
        assert_eq!(resolved_a_replaced_file(deleted), cfg!(windows));
        assert_eq!(resolved_a_replaced_file(lowercase), cfg!(windows));
        assert!(!resolved_a_replaced_file(Path::new(
            r"\\?\C:\Users\runner\AppData\Local\Temp\.tmp\config.toml"
        )));
        assert!(!resolved_a_replaced_file(Path::new("/$Extend/$Deleted/x")));
        assert!(!resolved_a_replaced_file(Path::new(r"\\?\C:\$Extend")));

        let denied = io::Error::from_raw_os_error(5);
        let sharing = io::Error::from_raw_os_error(32);
        assert_eq!(replaced_while_opened(&denied), cfg!(windows));
        assert_eq!(replaced_while_opened(&sharing), cfg!(windows));
        assert!(!replaced_while_opened(&io::Error::from_raw_os_error(2)));
        assert!(!replaced_while_opened(&io::Error::other("no os error")));
    }
}

// Unix-only: the tests need symlinks.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Scenario: in this unit-test process, which is a test process by
    /// construction, a log in a test scratch directory may be opened, while a
    /// log outside every owned root and the deck's default debug log are
    /// refused — and deciding creates nothing.
    #[test]
    fn a_test_process_opens_only_a_log_it_owns() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let owned = fixture.path().join("deck.log");
        assert!(
            log_write_allowed(&owned),
            "a scratch-dir log is the test's own"
        );
        assert!(
            !log_write_allowed(Path::new("/deck.log")),
            "outside every root"
        );
        assert!(
            !log_write_allowed(&crate::platform::paths::default_debug_log_path()),
            "the default debug log is shared by every deck on the machine"
        );
        assert!(!owned.exists(), "deciding the path must not create the log");
    }

    /// Scenario: a stand-in for the shared debug log exists in one directory;
    /// a hard link to it in another directory is the same log, and so is a
    /// symlink to it, while a separate file and a missing path are not.
    #[test]
    fn a_hard_link_to_the_shared_log_is_the_shared_log() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let root = std::fs::canonicalize(fixture.path()).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        std::fs::create_dir_all(root.join("owned")).unwrap();
        let shared = root.join("shared/dot-agent-deck.log");
        std::fs::write(&shared, b"").unwrap();
        std::fs::hard_link(&shared, root.join("owned/linked.log")).unwrap();
        std::os::unix::fs::symlink(&shared, root.join("owned/symlinked.log")).unwrap();
        std::fs::write(root.join("owned/own.log"), b"").unwrap();

        assert!(same_log(&root.join("owned/linked.log"), &shared));
        assert!(same_log(&root.join("owned/symlinked.log"), &shared));
        assert!(!same_log(&root.join("owned/own.log"), &shared));
        assert!(!same_log(&root.join("owned/missing.log"), &shared));
    }

    /// The lib's unit tests are armed by `cfg(test)` alone, and resolve a path
    /// through a symlink and `..` the way the kernel does.
    #[test]
    fn resolve_follows_symlinks_and_parent_components() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let root = std::fs::canonicalize(fixture.path()).unwrap();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), root.join("a/link")).unwrap();
        assert_eq!(
            resolve_for_containment(&root.join("a/b/../link/new/file")).unwrap(),
            root.join("outside/new/file")
        );
        assert!(resolve_for_containment(&root.join("a/missing/../file")).is_err());
        std::os::unix::fs::symlink(root.join("gone"), root.join("dangling")).unwrap();
        assert!(resolve_for_containment(&root.join("dangling/file")).is_err());
        assert!(running_under_test_runner());
    }

    /// Scenario: a destination symlink outside the owned root that points into
    /// it is refused, because a rename or temp file acts on the outside entry
    /// (#1614). A symlink inside the root that points inside it still passes,
    /// and one that points out of it is still refused.
    #[test]
    fn a_final_symlink_is_judged_by_its_own_entry_as_well_as_its_target() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let base = std::fs::canonicalize(fixture.path()).unwrap();
        let owned = base.join("owned");
        let outside = base.join("outside");
        std::fs::create_dir_all(&owned).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(owned.join("hooks.json"), "{}").unwrap();
        std::fs::write(outside.join("hooks.json"), "{}").unwrap();
        let roots = [owned.clone()];

        let inward = outside.join("inward.json");
        std::os::unix::fs::symlink(owned.join("hooks.json"), &inward).unwrap();
        let err = check_within_roots(&inward, &roots).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            err.to_string().contains("directory entry"),
            "the refusal names the entry: {err}"
        );

        let local = owned.join("local.json");
        std::os::unix::fs::symlink(owned.join("hooks.json"), &local).unwrap();
        check_within_roots(&local, &roots).expect("a symlink within the root");
        check_within_roots(&owned.join("hooks.json"), &roots).expect("a plain file");
        check_within_roots(&owned.join("new/hooks.json"), &roots).expect("a missing file");

        let outward = owned.join("outward.json");
        std::os::unix::fs::symlink(outside.join("hooks.json"), &outward).unwrap();
        assert!(check_within_roots(&outward, &roots).is_err());
        assert!(check_within_roots(&outside.join("hooks.json"), &roots).is_err());
    }

    /// Scenario: a root that names a file, a missing path or a relative path
    /// contributes no owned root; only an existing absolute directory does.
    #[test]
    fn only_existing_absolute_directories_are_roots() {
        let fixture = crate::test_temp::tempdir().unwrap();
        let dir = std::fs::canonicalize(fixture.path()).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "").unwrap();
        std::os::unix::fs::symlink(&file, dir.join("file-link")).unwrap();
        assert!(owned_roots(std::slice::from_ref(&file)).is_empty());
        assert!(owned_roots(&[dir.join("file-link")]).is_empty());
        assert!(owned_roots(&[dir.join("missing")]).is_empty());
        assert!(owned_roots(&[PathBuf::from("relative")]).is_empty());
        assert_eq!(owned_roots(&[file, dir.clone()]), vec![dir]);
    }

    /// Scenario: a stray `NEXTEST` alone does not arm containment; nextest's
    /// own pair does (PRD #1487 review S4).
    #[test]
    fn nextest_arms_only_with_its_run_id() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        assert!(!nextest_armed(env(&[("NEXTEST", "1")])));
        assert!(!nextest_armed(env(&[
            ("NEXTEST", "1"),
            ("NEXTEST_RUN_ID", "")
        ])));
        assert!(!nextest_armed(env(&[("NEXTEST_RUN_ID", "r")])));
        assert!(nextest_armed(env(&[
            ("NEXTEST", "1"),
            ("NEXTEST_RUN_ID", "r")
        ])));
    }
}

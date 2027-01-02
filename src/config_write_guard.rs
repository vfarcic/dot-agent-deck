//! Test-write containment for every agent-config writer (PRD #1487).
//!
//! The deck writes into configuration files that belong to other programs:
//! Codex's `hooks.json` and `config.toml`, Claude Code's `settings.json`,
//! the OpenCode plugin and the Pi extension. In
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
use std::path::{Component, Path, PathBuf, Prefix};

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
    let same_path = resolve_for_containment(log).is_ok_and(|log| log == resolved_other);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        same_path
            || matches!(
                (std::fs::metadata(log), std::fs::metadata(other)),
                (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino())
            )
    }
    #[cfg(not(unix))]
    {
        same_path
    }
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
    check_within_roots_with(dest, roots, &mut OnDisk)
}

/// [`check_within_roots`] over `fs`, which the tests replace to drive
/// [`resolve_with`]'s retries.
fn check_within_roots_with(
    dest: &Path,
    roots: &[PathBuf],
    fs: &mut impl ResolveFs,
) -> io::Result<()> {
    let resolved = resolve_with(dest, fs)?;
    let entry = resolve_entry_with(dest, fs)?;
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
fn resolve_entry_with(dest: &Path, fs: &mut impl ResolveFs) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(dest)?;
    match (absolute.parent(), absolute.components().next_back()) {
        (Some(parent), Some(Component::Normal(name))) => Ok(resolve_with(parent, fs)?.join(name)),
        _ => resolve_with(&absolute, fs),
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

/// Whether this process is a test: a unit-test binary of either crate, or a
/// process `cargo nextest` started (directly or as an ancestor whose
/// environment was inherited). nextest sets `NEXTEST` and `NEXTEST_RUN_ID` for
/// every test it runs, and nextest is what every test alias in
/// `.cargo/config.toml` runs. Both are required (review S4): `NEXTEST` alone is
/// a generic-looking name a user's shell can carry for unrelated reasons.
fn running_under_test_runner() -> bool {
    crate::unit_test_process::is_unit_test() || nextest_armed(|name| std::env::var_os(name))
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

/// How many times [`resolve_with`] resolves an entry again when another
/// writer's rename got in the way — the entry missing and then present between
/// two looks, or on Windows an open of the file being replaced denied, or
/// resolved to where NTFS keeps the replaced file — before it gives up. The
/// three share this one budget. At [`RESOLVE_RACE_PAUSE`] a try it is about a
/// second, which leaves room for a scanner holding the replaced file open a
/// while. The missing-then-present retry runs on every platform, so the budget
/// also bounds it on Unix: about a second per resolve, up from about 100 ms
/// when the budget was 20.
const RESOLVE_RACE_RETRIES: u32 = 200;

/// The pause between two of [`resolve_with`]'s tries.
const RESOLVE_RACE_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

/// What [`resolve_with`] asks of the file system and of the platform. [`OnDisk`]
/// is the real one; a test supplies its own to script a race, to force the
/// Windows classification on and to skip the pauses.
trait ResolveFs {
    fn canonicalize(&mut self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    /// Whether the entry at `path` itself, not followed, is a symlink.
    fn is_symlink(&mut self, path: &Path) -> io::Result<bool> {
        std::fs::symlink_metadata(path).map(|meta| meta.file_type().is_symlink())
    }

    fn pause(&mut self) {
        std::thread::sleep(RESOLVE_RACE_PAUSE);
    }

    fn resolved_a_replaced_file(&self, canonical: &Path) -> bool {
        resolved_a_replaced_file(canonical)
    }

    fn replaced_while_opened(&self, e: &io::Error) -> bool {
        replaced_while_opened(e)
    }
}

/// The file system itself, with this platform's classifications.
struct OnDisk;

impl ResolveFs for OnDisk {}

/// Resolve `dest` the way the writer's own open will: canonicalize the longest
/// existing ancestor, then append what does not exist yet.
fn resolve_for_containment(dest: &Path) -> io::Result<PathBuf> {
    resolve_with(dest, &mut OnDisk)
}

/// [`resolve_for_containment`] over `fs`.
fn resolve_with(dest: &Path, fs: &mut impl ResolveFs) -> io::Result<PathBuf> {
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
        match fs.canonicalize(existing) {
            // Windows: resolving opens the entry and then asks the open handle
            // for its path. When another writer's rename replaced the file in
            // between, that handle is on the replaced file, which NTFS has
            // already moved to the volume's `$Extend\$Deleted`, and the answer
            // is that path — the form most `codex_trust_008` failures took on a
            // Windows runner. Resolve it again, a bounded number of times; past
            // that, the path is returned as resolved and the containment check
            // judges it like any other, refusing it unless an owned root
            // contains it.
            Ok(canonical)
                if raced < RESOLVE_RACE_RETRIES && fs.resolved_a_replaced_file(&canonical) =>
            {
                raced += 1;
                fs.pause();
            }
            Ok(canonical) => {
                let mut resolved = canonical;
                for name in missing.iter().rev() {
                    resolved.push(name);
                }
                return Ok(resolved);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                match fs.is_symlink(existing) {
                    // A dangling symlink. A writer would follow or replace it;
                    // neither is judged here.
                    Ok(true) => {
                        return Err(refuse("an entry on the path exists but does not resolve"));
                    }
                    // Not a symlink, so it appeared between the two calls: a
                    // concurrent writer's rename landed there, as eight
                    // `codex_trust_008` writers did on a Windows runner.
                    // Resolve it again, a bounded number of times.
                    Ok(false) if raced < RESOLVE_RACE_RETRIES => {
                        raced += 1;
                        fs.pause();
                        continue;
                    }
                    Ok(false) => {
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
            // Windows: resolving opens the entry, and an open of a file that
            // another writer's rename is replacing — the old file is
            // delete-pending until its last handle closes — fails with
            // ERROR_ACCESS_DENIED (or ERROR_SHARING_VIOLATION) where Unix
            // succeeds, as eight `codex_trust_008` writers met on a Windows
            // runner. Resolve it again, a bounded number of times; a denial that
            // persists past that is refused below.
            Err(e) if raced < RESOLVE_RACE_RETRIES && fs.replaced_while_opened(&e) => {
                raced += 1;
                fs.pause();
            }
            Err(e) => return Err(refuse(&format!("cannot resolve the path: {e}"))),
        }
    }
}

/// Whether `canonical`, a resolved path, is under a local volume's
/// `$Extend\$Deleted`, where NTFS keeps a file that was deleted or renamed over
/// while a handle to it stays open. Returns false off Windows, by `cfg!`.
fn resolved_a_replaced_file(canonical: &Path) -> bool {
    cfg!(windows) && under_a_volumes_deleted_dir(canonical)
}

/// The path half of [`resolved_a_replaced_file`]: a prefix that
/// [`names_a_local_volume`], the root after it, then [`names_the_deleted_dir`].
/// The standard library yields a `Component::Prefix` on Windows alone, so off
/// Windows this returns false.
fn under_a_volumes_deleted_dir(path: &Path) -> bool {
    let mut components = path.components();
    matches!(components.next(), Some(Component::Prefix(prefix)) if names_a_local_volume(prefix.kind()))
        && matches!(components.next(), Some(Component::RootDir))
        && names_the_deleted_dir(components)
}

/// Whether `prefix` is a form that names a local volume, where on NTFS the
/// root's `$Extend` is the file system's own reserved directory: a drive
/// (`C:`), a verbatim drive (`\\?\C:`), or a verbatim volume GUID
/// (`\\?\Volume{…}`, in any letter case), the name of a volume mounted without
/// a drive letter. A share (`\\server\share` or
/// `\\?\UNC\server\share`), a device namespace (`\\.\…`) and any other
/// verbatim name do not count: a `$Extend\$Deleted` under a share root may be
/// an ordinary directory, and counting it would spend the whole retry budget on
/// every resolve of a path under it. A replaced file reached through one of
/// those prefixes is therefore not retried, and the containment check judges
/// the path as resolved. `Prefix` is a plain enum, so a test on any platform
/// covers this.
pub(crate) fn names_a_local_volume(prefix: Prefix<'_>) -> bool {
    match prefix {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => true,
        Prefix::Verbatim(name) => name.to_str().is_some_and(|name| {
            name.get(..7)
                .is_some_and(|head| head.eq_ignore_ascii_case("Volume{"))
        }),
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(_) => false,
    }
}

/// Whether the first two of `below_root`, the components after a volume's
/// root, are `$Extend` and `$Deleted` in any letter case — where NTFS keeps a
/// replaced file. It parses no path itself, so a test on any platform covers it.
fn names_the_deleted_dir<'a>(mut below_root: impl Iterator<Item = Component<'a>>) -> bool {
    let named = |c: Option<Component<'_>>, want: &str| matches!(c, Some(Component::Normal(name)) if name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(want)));
    named(below_root.next(), "$Extend") && named(below_root.next(), "$Deleted")
}

/// Whether `e`, from opening an entry to resolve it, is what Windows reports
/// for a file that a concurrent rename is replacing. Returns false off Windows,
/// by `cfg!`: that is a platform switch, not a finding that a resolve elsewhere
/// cannot meet a permission failure — one that does is refused without a retry.
fn replaced_while_opened(e: &io::Error) -> bool {
    cfg!(windows) && is_a_replace_denial_code(e)
}

/// The code half of [`replaced_while_opened`]: Windows' ERROR_ACCESS_DENIED (5)
/// or ERROR_SHARING_VIOLATION (32), compared as numbers on any platform.
fn is_a_replace_denial_code(e: &io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    matches!(
        e.raw_os_error(),
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
    )
}

#[cfg(test)]
mod replaced_file_tests {
    use super::*;
    use std::collections::HashMap;

    /// Scenario: classifier coverage. The signs of another writer's rename
    /// landing mid-resolve — a path under a local volume's `$Extend\$Deleted`,
    /// in the verbatim drive, ordinary drive or verbatim volume-GUID form and in
    /// any letter case, and an open denied or refused for sharing — are
    /// recognised on Windows; near misses, a share root's `$Extend\$Deleted`
    /// among them, are not, and off Windows both classifiers return false.
    #[test]
    fn the_classifiers_recognise_a_replace_on_windows_and_return_false_elsewhere() {
        for replaced in [
            r"\\?\C:\$Extend\$Deleted\000B00000015954F3DDD691C",
            r"\\?\C:\$extend\$deleted\000B00000015954F3DDD691C",
            r"\\?\C:\$Extend\$Deleted",
            r"C:\$Extend\$Deleted\x",
            r"c:\$EXTEND\$DELETED\x",
            r"D:\$eXtEnD\$dElEtEd\x",
            r"\\?\Volume{0f3b2c4d-1a2b-11ee-9f00-806e6f6e6963}\$Extend\$Deleted\x",
            r"\\?\VOLUME{0f3b2c4d-1a2b-11ee-9f00-806e6f6e6963}\$extend\$deleted\x",
        ] {
            assert_eq!(
                resolved_a_replaced_file(Path::new(replaced)),
                cfg!(windows),
                "{replaced}"
            );
        }
        for near_miss in [
            r"\\?\C:\Users\runner\AppData\Local\Temp\.tmp\config.toml",
            r"C:\Users\u\$Extend\$Deleted\x",
            r"C:\$Extend\$DeletedX\x",
            r"C:\$ExtendX\$Deleted\x",
            r"C:\$Extend\x",
            r"\\?\C:\$Extend",
            r"C:$Extend\$Deleted\x",
            r"\$Extend\$Deleted\x",
            "/$Extend/$Deleted/x",
            r"\\server\share\$Extend\$Deleted\x",
            r"\\?\UNC\server\share\$Extend\$Deleted\x",
            r"\\.\C:\$Extend\$Deleted\x",
            r"\\?\GLOBALROOT\$Extend\$Deleted\x",
            r"\\?\Volumes\$Extend\$Deleted\x",
        ] {
            assert!(
                !resolved_a_replaced_file(Path::new(near_miss)),
                "{near_miss}"
            );
        }

        let denied = io::Error::from_raw_os_error(5);
        let sharing = io::Error::from_raw_os_error(32);
        assert_eq!(replaced_while_opened(&denied), cfg!(windows));
        assert_eq!(replaced_while_opened(&sharing), cfg!(windows));
        assert!(!replaced_while_opened(&io::Error::from_raw_os_error(2)));
        assert!(!replaced_while_opened(&io::Error::other("no os error")));
    }

    /// Scenario: the component rule under the Windows path predicate, run on
    /// every platform — `$Extend` then `$Deleted` directly below the root, in
    /// any letter case, counts; the pair deeper down, a longer name or either
    /// name alone does not.
    #[test]
    fn the_deleted_dir_is_named_by_its_first_two_components_in_any_case() {
        let names = |parts: &[&str]| -> PathBuf { parts.iter().collect() };
        for counts in [
            names(&["$Extend", "$Deleted", "000B00000015954F3DDD691C"]),
            names(&["$extend", "$deleted", "x"]),
            names(&["$EXTEND", "$DELETED"]),
        ] {
            assert!(names_the_deleted_dir(counts.components()), "{counts:?}");
        }
        for near_miss in [
            names(&["Users", "u", "$Extend", "$Deleted", "x"]),
            names(&["$Extend", "$DeletedX", "x"]),
            names(&["$ExtendX", "$Deleted", "x"]),
            names(&["$Extend", "x"]),
            names(&["$Extend"]),
            names(&["$Deleted", "$Extend", "x"]),
        ] {
            assert!(
                !names_the_deleted_dir(near_miss.components()),
                "{near_miss:?}"
            );
        }
        assert!(is_a_replace_denial_code(&io::Error::from_raw_os_error(5)));
        assert!(is_a_replace_denial_code(&io::Error::from_raw_os_error(32)));
        assert!(!is_a_replace_denial_code(&io::Error::from_raw_os_error(2)));
    }

    /// Scenario: the prefix rule under the Windows path predicate, run on every
    /// platform — a drive, a verbatim drive and a verbatim volume GUID in any
    /// letter case name a local volume; a share in either form, a device
    /// namespace and any other verbatim name do not.
    #[test]
    fn only_a_drive_or_a_volume_guid_prefix_names_a_local_volume() {
        use std::ffi::OsStr;
        let os = OsStr::new;
        for local in [
            Prefix::Disk(b'C'),
            Prefix::VerbatimDisk(b'C'),
            Prefix::Verbatim(os("Volume{0f3b2c4d-1a2b-11ee-9f00-806e6f6e6963}")),
            Prefix::Verbatim(os("volume{0f3b2c4d-1a2b-11ee-9f00-806e6f6e6963}")),
        ] {
            assert!(names_a_local_volume(local), "{local:?}");
        }
        for not_local in [
            Prefix::UNC(os("server"), os("share")),
            Prefix::VerbatimUNC(os("server"), os("share")),
            Prefix::DeviceNS(os("C:")),
            Prefix::Verbatim(os("GLOBALROOT")),
            Prefix::Verbatim(os("Volumes")),
            Prefix::Verbatim(os("Volume")),
            Prefix::Verbatim(os("")),
        ] {
            assert!(!names_a_local_volume(not_local), "{not_local:?}");
        }
    }

    /// A [`ResolveFs`] whose `canonicalize` answers from a script, given the
    /// path and how many times that path has been asked for (from 1). Entries
    /// it reports missing exist as plain files, pauses take no time, and both
    /// classifiers are forced to their Windows answers.
    struct Scripted<F> {
        script: F,
        tries: HashMap<PathBuf, usize>,
        pauses: usize,
    }

    impl<F: FnMut(&Path, usize) -> io::Result<PathBuf>> Scripted<F> {
        fn new(script: F) -> Self {
            Self {
                script,
                tries: HashMap::new(),
                pauses: 0,
            }
        }

        fn tries(&self, path: &Path) -> usize {
            self.tries.get(path).copied().unwrap_or(0)
        }
    }

    impl<F: FnMut(&Path, usize) -> io::Result<PathBuf>> ResolveFs for Scripted<F> {
        fn canonicalize(&mut self, path: &Path) -> io::Result<PathBuf> {
            let tries = self.tries.entry(path.to_path_buf()).or_default();
            *tries += 1;
            let tries = *tries;
            assert!(tries <= 10_000, "the resolver does not stop retrying");
            (self.script)(path, tries)
        }

        fn is_symlink(&mut self, _: &Path) -> io::Result<bool> {
            Ok(false)
        }

        fn pause(&mut self) {
            self.pauses += 1;
        }

        /// The Windows rule with the volume prefix optional, since only
        /// Windows' path parser produces one.
        fn resolved_a_replaced_file(&self, canonical: &Path) -> bool {
            let mut components = canonical
                .components()
                .skip_while(|c| matches!(c, Component::Prefix(_)));
            matches!(components.next(), Some(Component::RootDir))
                && names_the_deleted_dir(components)
        }

        fn replaced_while_opened(&self, e: &io::Error) -> bool {
            is_a_replace_denial_code(e)
        }
    }

    fn absolute(path: &str) -> PathBuf {
        std::path::absolute(path).unwrap()
    }

    /// The owned root, the destination under it, a path where NTFS keeps a
    /// replaced file, and one outside the root.
    struct Paths {
        root: PathBuf,
        dest: PathBuf,
        deleted: PathBuf,
        outside: PathBuf,
    }

    fn paths() -> Paths {
        let root = absolute("/owned");
        Paths {
            dest: root.join("config.toml"),
            root,
            deleted: absolute("/$Extend/$Deleted/000B00000015954F3DDD691C"),
            outside: absolute("/elsewhere/config.toml"),
        }
    }

    /// Answers `root` for itself, and `dest` from `answer`.
    fn script(
        p: &Paths,
        mut answer: impl FnMut(usize) -> io::Result<PathBuf>,
    ) -> Scripted<impl FnMut(&Path, usize) -> io::Result<PathBuf>> {
        let (root, dest) = (p.root.clone(), p.dest.clone());
        Scripted::new(move |path: &Path, tries| {
            if path == root {
                Ok(root.clone())
            } else if path == dest {
                answer(tries)
            } else {
                panic!("unexpected resolve of {}", path.display())
            }
        })
    }

    fn denied() -> io::Error {
        io::Error::from_raw_os_error(5)
    }

    fn sharing() -> io::Error {
        io::Error::from_raw_os_error(32)
    }

    const BOUND: usize = RESOLVE_RACE_RETRIES as usize;

    /// Scenario: with the Windows classification forced on, an open denied and
    /// then refused for sharing while another writer replaces the destination,
    /// then resolving to the owned path, is retried and the write allowed.
    #[test]
    fn a_transient_denial_then_an_owned_path_is_allowed() {
        let p = paths();
        let mut fs = script(&p, |tries| match tries {
            1 => Err(denied()),
            2 => Err(sharing()),
            _ => Ok(p.dest.clone()),
        });
        check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect("the denial was transient");
        assert_eq!(fs.tries(&p.dest), 3);
        assert_eq!(fs.pauses, 2);
    }

    /// Scenario: with the Windows classification forced on, a resolve that
    /// twice lands on the replaced file under `$Extend\$Deleted`, then on the
    /// owned path, is retried and the write allowed.
    #[test]
    fn a_transient_deleted_path_then_an_owned_path_is_allowed() {
        let p = paths();
        let deleted = p.deleted.clone();
        let dest = p.dest.clone();
        let mut fs = script(&p, move |tries| {
            Ok(if tries <= 2 {
                deleted.clone()
            } else {
                dest.clone()
            })
        });
        check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect("the replaced file was transient");
        assert_eq!(fs.tries(&p.dest), 3);
        assert_eq!(fs.pauses, 2);
    }

    /// Scenario: with the Windows classification forced on, a denial and then
    /// a `$Deleted` path are retried, and the resolve then lands outside the
    /// owned root — which the containment check still refuses.
    #[test]
    fn a_transient_race_then_a_path_outside_the_root_is_refused() {
        let p = paths();
        let (deleted, outside) = (p.deleted.clone(), p.outside.clone());
        let mut fs = script(&p, move |tries| match tries {
            1 => Err(denied()),
            2 => Ok(deleted.clone()),
            _ => Ok(outside.clone()),
        });
        let err = check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect_err("the path resolved outside the owned root");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let message = err.to_string();
        assert!(
            message.contains(&format!("resolves to {}", p.outside.display()))
                && message.contains("outside its owned root"),
            "{message}"
        );
        assert_eq!(fs.tries(&p.dest), 3);
    }

    /// Scenario: with the Windows classification forced on, a denial that
    /// never clears is retried exactly the bound's number of times and then
    /// refused with the resolver's "cannot resolve" error.
    #[test]
    fn a_persistent_denial_is_refused_after_the_bound() {
        let p = paths();
        let mut fs = script(&p, |_| Err(denied()));
        let err = check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect_err("a denial that persists is a real one");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("cannot resolve the path"), "{err}");
        assert_eq!(fs.tries(&p.dest), BOUND + 1);
        assert_eq!(fs.pauses, BOUND);
    }

    /// Scenario: with the Windows classification forced on, a resolve that
    /// keeps landing under `$Extend\$Deleted` stops after the bound and is
    /// judged by the ordinary containment comparison: refused for a scratch
    /// root, allowed when an owned root is the volume's own root.
    #[test]
    fn a_persistent_deleted_path_falls_through_to_containment() {
        let p = paths();
        let deleted = p.deleted.clone();
        let mut fs = script(&p, move |_| Ok(deleted.clone()));
        let err = check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect_err("the replaced file is outside the scratch root");
        assert!(
            err.to_string()
                .contains(&format!("resolves to {}", p.deleted.display())),
            "{err}"
        );
        assert_eq!(fs.tries(&p.dest), BOUND + 1);
        assert_eq!(fs.pauses, BOUND);

        let deleted = p.deleted.clone();
        let mut fs = script(&p, move |_| Ok(deleted.clone()));
        check_within_roots_with(&p.dest, &[absolute("/")], &mut fs)
            .expect("a root at the volume's root contains the replaced file");
        assert_eq!(fs.tries(&p.dest), BOUND + 1);
    }

    /// Scenario: with the Windows classification forced on, an entry that is
    /// missing-then-present for a while and then denied spends one shared
    /// budget: the resolve stops after the bound in all, not after each kind's.
    #[test]
    fn a_missing_then_present_race_and_a_denial_share_one_budget() {
        let p = paths();
        let mut fs = script(&p, |tries| {
            if tries <= 120 {
                Err(io::ErrorKind::NotFound.into())
            } else {
                Err(denied())
            }
        });
        let err = check_within_roots_with(&p.dest, std::slice::from_ref(&p.root), &mut fs)
            .expect_err("the shared budget ran out");
        assert!(err.to_string().contains("cannot resolve the path"), "{err}");
        assert_eq!(fs.tries(&p.dest), BOUND + 1);
        assert_eq!(fs.pauses, BOUND);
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

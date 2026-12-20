//! The coordinator-context publish, under the conditions the happy path never
//! reaches (PRD #819 M4).
//!
//! PRD #819 names this file's subject as the risk most likely to ship unbuilt:
//! *"a resolve verb that calls the existing loader will pass a manual smoke test
//! and every functional assertion, while remaining unbounded, symlink-following
//! and blocking on the runtime"*. The same is true of the write. Every test here
//! passes trivially against a `create_dir_all` + `std::fs::write` pair in the
//! ordinary case, and every one of them fails against it in the case it covers.
//!
//! Six publish cases, from the PRD's own list, plus the generated-context bound:
//!
//! 1. a symlinked `.dot-agent-deck` directory component
//! 2. a destination symlink
//! 3. a permissive umask, and a permissive parent directory
//! 4. a partial-write failure leaving no observable half-written context
//! 5. stale-path replacement
//! 6. the resulting permission bits
//!
//! Issue #1233 gave each publish its own never-rewritten
//! `orchestrator-context-<32 hex>.md` (`publish_orchestrator_context`), and
//! issue #1395 retired the fixed `orchestrator-context.md` that was refreshed
//! beside it as a compatibility mirror. Nothing replaces an existing entry any
//! more, so cases 2 and 5 are now about the fixed-path entry an older deck left:
//! a link planted there is not followed, and a stale copy is never refreshed
//! with a new publish's bytes.
//!
//! **Fast tier, and deliberately not linked against `tests/common/`.** That
//! module pulls the whole PTY harness into another binary and duplicates its
//! executions; `tests/daemon_protocol.rs` established the alternative that
//! satisfies linkage-check rule 8 — `#[path]`-include the self-contained
//! `src/test_temp.rs`, whose `tempdir()` allocates under the harness root the
//! same way `common::harness_tempdir()` does, for one module and two extra
//! executions.

// Windows has no modes and no umask, but an access list says as much (PRD
// #2828): owner-only is a list that names the user alone and inherits nothing,
// and a parent every user may change is what a wide umask is on Unix. So the
// cases run on both, each with its platform's words for them, except those
// about particular mode bits, which have a Windows counterpart below them.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use dot_agent_deck::orchestrator_context::{
    CONTEXT_DIR_NAME, CONTEXT_FILE_NAME, CONTEXT_FILE_PREFIX, ContextPublishError,
    MAX_CONTEXT_BYTES, PublishedContext, publish_orchestrator_context,
};

// Issue #322 / linkage-check rule 8: the self-contained scratch-dir resolver,
// included by path rather than through `tests/common/`. Same reasoning as
// `tests/daemon_protocol.rs`.
#[path = "../src/test_temp.rs"]
mod test_temp;

#[path = "support/folder_links.rs"]
mod folder_links;
#[cfg(windows)]
use folder_links::windows_folders;
use folder_links::{identity_of, link_file, link_folder};

/// A canonical scratch project root.
///
/// Canonicalised because the harness temp base can itself sit behind a symlink
/// and every assertion here compares real paths.
fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = test_temp::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(dir.path()).expect("canonicalize the project root");
    (dir, root)
}

fn context_dir(project: &Path) -> PathBuf {
    project.join(CONTEXT_DIR_NAME)
}

/// The fixed name an older deck refreshed as a compatibility mirror (issue
/// #1233), retired by issue #1395.
fn fixed_path_file(project: &Path) -> PathBuf {
    context_dir(project).join(CONTEXT_FILE_NAME)
}

/// Whether `name` is a per-publish context file.
fn is_published_context_name(name: &str) -> bool {
    name.strip_prefix(CONTEXT_FILE_PREFIX)
        .and_then(|rest| rest.strip_suffix(".md"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The per-publish context files in `.dot-agent-deck`.
fn published_files(project: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(context_dir(project)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| is_published_context_name(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect()
}

/// A publish that must succeed.
fn publish(project: &Path, content: &str) -> PublishedContext {
    publish_orchestrator_context(project, content).expect("publish must succeed")
}

/// Nobody but the owner may do anything with the file `path`.
fn assert_file_owner_only(path: &Path) {
    #[cfg(unix)]
    assert_eq!(mode_of(path), 0o600, "{} is owner-only", path.display());
    #[cfg(windows)]
    windows_folders::assert_owner_only(path);
}

/// Nobody but the owner may do anything with the folder `path`.
fn assert_folder_owner_only(path: &Path) {
    #[cfg(unix)]
    assert_eq!(mode_of(path), 0o700, "{} is owner-only", path.display());
    #[cfg(windows)]
    windows_folders::assert_owner_only(path);
}

/// Run `create` in `project` where a file or folder created without a word
/// about permissions is everybody's: a zero umask and a 0777 parent, or on
/// Windows a parent whose entries all inherit that everybody may change them.
fn where_everything_is_created_open<T>(project: &Path, create: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    {
        // As permissive as a directory gets, so a mode inherited from the
        // parent would be visible as 0o777 rather than as a plausible 0o755.
        std::fs::set_permissions(project, std::fs::Permissions::from_mode(0o777))
            .expect("widen the project directory");
        // SAFETY: `umask(2)` is process-global and this test's process is its
        // own under nextest. It is restored below so a future in-process
        // harness change does not inherit it.
        let previous = unsafe { libc::umask(0) };
        let created = create();
        // SAFETY: same call, restoring what was read above.
        unsafe { libc::umask(previous) };
        created
    }
    #[cfg(windows)]
    {
        windows_folders::open_to_everyone(project);
        create()
    }
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// Everything in `.dot-agent-deck` other than the per-publish context files (and
/// the retired fixed name) — i.e. leftover temp files.
fn residue(project: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(context_dir(project)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != CONTEXT_FILE_NAME && !is_published_context_name(name))
        .collect()
}

/// Case 1. A `.dot-agent-deck` that is a symlink is refused, and nothing is
/// written through it.
///
/// This is the case the replaced `create_dir_all` + `std::fs::write` pair got
/// wrong in the most consequential way: `create_dir_all` is satisfied by a
/// symlink to an existing directory, and the write then lands wherever the link
/// points — carrying the task, the repository-supplied prompt template and the
/// role descriptions with it.
#[test]
fn a_symlinked_context_directory_is_refused_and_nothing_is_written_through_it() {
    let (_guard, project) = project();
    let (_elsewhere_guard, elsewhere) = self::project();
    link_folder(&elsewhere, &context_dir(&project));

    let err = publish_orchestrator_context(&project, "leaked?")
        .expect_err("a symlinked .dot-agent-deck must be refused");
    assert!(
        matches!(err, ContextPublishError::ContextDirIsSymlink),
        "expected ContextDirIsSymlink, got {err:?}"
    );
    let written: Vec<_> = std::fs::read_dir(&elsewhere)
        .expect("list the link target")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("orchestrator-context"))
        .collect();
    assert!(
        written.is_empty(),
        "nothing may be written through the link, but {} holds {written:?}",
        elsewhere.display()
    );
}

/// Create `.dot-agent-deck` the way the publish itself does — **explicitly**
/// owner-only, not under the ambient umask.
///
/// This is not tidiness. `mkdir` under a umask of `002` — the default on hosts
/// that give each user a private group, including the box this was written on —
/// produces `0o775`, which the publish **repairs to `0o755` on its way through**
/// (`a_group_or_world_writable_context_directory_is_repaired_and_published_into`).
/// A test whose subject is symlinks must not have its directory silently
/// re-permissioned underneath it by the host's umask, so it says the mode it
/// means.
fn create_context_dir_owner_only(project: &Path) {
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(context_dir(project))
    };
    // It inherits from the test's own folder, which no other ordinary account
    // may open.
    #[cfg(windows)]
    let created = std::fs::create_dir(context_dir(project));
    created.expect("create .dot-agent-deck owner-only");
}

/// Case 2. A symlink at the retired fixed path is neither followed nor written
/// through (issue #1395).
///
/// Before #1395 every publish renamed a mirror over that name, which replaced
/// a link rather than following it. Nothing writes the name now, and the
/// per-publish file has no existing entry to replace: its open is `create_new`
/// with `O_NOFOLLOW`. What stays to prove is that a link left there — by an
/// older deck's directory or by someone with write on it — leads nowhere: the
/// publish writes nothing through it, and the retention sweep, which removes a
/// regular file at that name whatever its age, removes no link and follows
/// none.
#[test]
fn a_symlink_at_the_retired_fixed_path_is_not_followed() {
    let (_guard, project) = project();
    let (_target_guard, target_root) = self::project();
    let target = target_root.join("precious.txt");
    std::fs::write(&target, "do not clobber me").expect("seed the link target");

    create_context_dir_owner_only(&project);
    link_file(&target, &fixed_path_file(&project));

    let published = publish(&project, "the new context");

    assert_eq!(
        std::fs::read_to_string(&target).expect("read the link target"),
        "do not clobber me",
        "the publish must not have written through the link"
    );
    assert!(
        std::fs::symlink_metadata(fixed_path_file(&project))
            .expect("stat the fixed path")
            .file_type()
            .is_symlink(),
        "the link is left as it was, neither replaced nor removed"
    );
    assert_eq!(
        std::fs::read_to_string(&published.path).expect("read the published context"),
        "the new context"
    );
}

/// Case 3 and case 6 together: a permissive umask and a permissive parent grant
/// nothing.
///
/// The mode is an argument to `mkdir(2)` and `open(2)`, so it is applied at
/// creation rather than by a later `chmod` — there is no window in which either
/// inode exists wider than owner-only. A umask can only *remove* bits, so
/// `0o700 & !umask` is owner-only or narrower whatever the process umask is; and
/// a parent directory's mode is not consulted for a new inode's mode at all.
///
/// `serial` is not needed and not used: `umask(2)` is per-process and nextest
/// runs one process per test.
#[test]
fn creation_is_owner_only_under_a_permissive_umask_and_a_permissive_parent() {
    let (_guard, project) = project();
    let published = where_everything_is_created_open(&project, || publish(&project, "owner only"));

    assert_folder_owner_only(&context_dir(&project));
    assert_file_owner_only(&published.path);
}

/// Case 4. A publish that fails part-way leaves the previous context byte-for-
/// byte intact and no half-written file anywhere.
///
/// This is what "a partial write must never be observable as a coordinator
/// context" actually means, and it is stronger than "the destination is not
/// truncated": the temp file the failed attempt created must be gone too, or the
/// next reader of that directory finds a stray artifact.
///
/// The failure is forced by making `.dot-agent-deck` unwritable, which fails the
/// temp-file create — the earliest failure with a previous context already on
/// disk. Running as root would defeat it (root ignores the mode), so the test
/// says so rather than passing vacuously.
#[test]
fn a_failed_publish_leaves_the_previous_context_intact_and_no_residue() {
    // SAFETY: `geteuid` reads the calling process's effective uid.
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        println!("SKIP: running as root, which ignores the directory mode this case relies on");
        return;
    }
    let (_guard, project) = project();
    let first = publish(&project, "the first context");
    assert!(
        residue(&project).is_empty(),
        "a clean publish leaves nothing"
    );

    #[cfg(unix)]
    std::fs::set_permissions(
        context_dir(&project),
        std::fs::Permissions::from_mode(0o500),
    )
    .expect("make .dot-agent-deck unwritable");
    // To create a file in it and a folder in it.
    #[cfg(windows)]
    windows_folders::icacls(
        &context_dir(&project),
        &["/deny", &format!("*{}:(WD,AD)", windows_folders::own_sid())],
    );

    let err = publish_orchestrator_context(&project, "the second context")
        .expect_err("a publish into an unwritable directory must fail");
    assert!(
        matches!(err, ContextPublishError::TempCreate(_)),
        "expected TempCreate, got {err:?}"
    );

    #[cfg(unix)]
    std::fs::set_permissions(
        context_dir(&project),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("restore .dot-agent-deck");
    #[cfg(windows)]
    windows_folders::icacls(
        &context_dir(&project),
        &["/remove:d", &format!("*{}", windows_folders::own_sid())],
    );
    assert_eq!(
        std::fs::read_to_string(&first.path).expect("read the context"),
        "the first context",
        "a failed publish must leave the previous context exactly as it was"
    );
    assert_eq!(
        published_files(&project),
        vec![first.path.clone()],
        "a failed publish must leave no second context file behind"
    );
    assert!(
        residue(&project).is_empty(),
        "a failed publish must leave no temp file behind, found {:?}",
        residue(&project)
    );
}

/// Issue #1233: two publishes get two files, and the second touches neither the
/// bytes nor the inode of the first.
///
/// This is the property the coordinator depends on: a launch prepared later in
/// the same project cannot replace the context an earlier coordinator's prompt
/// names.
#[test]
fn two_publishes_get_distinct_paths_and_neither_replaces_the_other() {
    let (_guard, project) = project();
    let a = publish(&project, "context A");
    let a_identity = identity_of(&a.path);
    let b = publish(&project, "context B");

    assert_ne!(a.path, b.path, "each publish needs a file of its own");
    for (published, content) in [(&a, "context A"), (&b, "context B")] {
        assert_eq!(
            published.path.parent(),
            Some(context_dir(&project).as_path())
        );
        assert!(
            is_published_context_name(&published.path.file_name().unwrap().to_string_lossy()),
            "unexpected name {}",
            published.path.display()
        );
        assert_eq!(
            std::fs::read_to_string(&published.path).expect("read a published context"),
            content
        );
        assert_file_owner_only(&published.path);
    }
    assert_eq!(
        identity_of(&a.path),
        a_identity,
        "the second publish must not have replaced the first file"
    );
    let mut on_disk = published_files(&project);
    on_disk.sort();
    let mut expected = vec![a.path.clone(), b.path.clone()];
    expected.sort();
    assert_eq!(on_disk, expected);
}

/// Case 5. A stale fixed-path copy is never refreshed with a new publish's
/// bytes (issue #1395).
///
/// An older deck left `orchestrator-context.md` holding some earlier launch's
/// brief. A publish now writes only its own file, so whatever still reads the
/// fixed name never gets the new brief mixed with — or in place of — that one:
/// the name is either gone (the publish's housekeeping removes it whatever
/// its age) or, should that removal fail, still exactly the stale bytes. And the publish leaves no temp file behind.
#[test]
fn a_stale_fixed_path_copy_is_never_refreshed() {
    let (_guard, project) = project();
    create_context_dir_owner_only(&project);
    let stale = "STALE".repeat(4096);
    std::fs::write(fixed_path_file(&project), &stale).expect("leave a stale copy");

    let published = publish(&project, "short");

    assert_eq!(
        std::fs::read_to_string(&published.path).expect("read the published context"),
        "short"
    );
    match std::fs::read_to_string(fixed_path_file(&project)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(left) => assert_eq!(left, stale, "the stale copy must not be rewritten"),
        Err(e) => panic!("read the fixed path: {e}"),
    }
    assert!(
        residue(&project).is_empty(),
        "found {:?}",
        residue(&project)
    );
}

/// The generated-context bound refuses rather than truncates, and refuses
/// **before** it touches anything.
///
/// Reached directly rather than through the daemon verb on purpose: the verb's
/// two input bounds (a 1 MiB task, a 1 MiB config) already imply a smaller
/// ceiling, so no request that survives them can reach this one. That makes the
/// bound a backstop rather than the operative gate today — see
/// `MAX_CONTEXT_BYTES`'s own doc — and a backstop that nothing exercises is a
/// backstop nobody notices going missing.
#[test]
fn a_context_past_the_bound_is_refused_and_the_previous_one_is_untouched() {
    let (_guard, project) = project();
    let good = publish(&project, "the good context");

    let oversized = "x".repeat(MAX_CONTEXT_BYTES + 1);
    let err = publish_orchestrator_context(&project, &oversized)
        .expect_err("a context past the bound must be refused");
    assert!(
        matches!(err, ContextPublishError::ContextTooLarge(n) if n == MAX_CONTEXT_BYTES + 1),
        "expected ContextTooLarge, got {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&good.path).expect("read the context"),
        "the good context",
        "the refusal must not have truncated or replaced the previous context"
    );
    assert_eq!(
        published_files(&project),
        vec![good.path.clone()],
        "the refusal must not have written a second file"
    );

    // Exactly at the bound is accepted, so the check is a bound rather than an
    // off-by-one that refuses legitimate input.
    let at_limit = "y".repeat(MAX_CONTEXT_BYTES);
    let at_limit = publish_orchestrator_context(&project, &at_limit)
        .expect("a context exactly at the bound must be accepted");
    assert_eq!(
        std::fs::metadata(&at_limit.path)
            .expect("stat the context")
            .len() as usize,
        MAX_CONTEXT_BYTES
    );
}

/// A `.dot-agent-deck` that is a regular file — not a directory and not a
/// symlink — is refused rather than clobbered.
///
/// `O_DIRECTORY` is what catches it, and it is worth its own case because
/// `create_dir` answers `AlreadyExists` for a regular file too: without the
/// directory check the publish would go on to try to create a temp file
/// *inside* it and report a confusing `TempCreate` instead.
#[test]
fn a_context_directory_that_is_a_regular_file_is_refused() {
    let (_guard, project) = project();
    std::fs::write(context_dir(&project), "not a directory").expect("seed the impostor");

    let err = publish_orchestrator_context(&project, "anything")
        .expect_err("a regular-file .dot-agent-deck must be refused");
    assert!(
        matches!(err, ContextPublishError::ContextDirUnusable(_)),
        "expected ContextDirUnusable, got {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(context_dir(&project)).expect("read the impostor"),
        "not a directory",
        "the impostor must be left exactly as it was"
    );
}

/// An existing `.dot-agent-deck` that is **acceptable** keeps whatever mode the
/// operator gave it.
///
/// The owner-only claim is about directories this code **creates**, and stating
/// it wider than that would be false: every `.dot-agent-deck` in every existing
/// checkout predates the rule, and publishing is not the operation that gets to
/// re-permission a directory somebody else made. `0o755` is what one looks like
/// under a default umask, and group/other *read* and *execute* are not what let
/// another account replace a directory entry — so this stays the accepted case
/// and the publish leaves it alone.
///
/// **What changed with PRD #819's audit is the boundary, not this side of it.**
/// The old version of this test pinned "an existing directory is accepted
/// whatever its mode", and its stated reasoning — whoever can write the parent
/// already controls `.dot-agent-deck.toml` — is true of the parent and does not
/// transfer to the child: a `.dot-agent-deck` can be group-writable while the
/// project root is not. So group/other **write** is taken away before anything is
/// written, which is
/// `a_group_or_world_writable_context_directory_is_repaired_and_published_into`'s
/// half of the pair. Keeping both halves is the point; either alone reads as the
/// whole rule — this one is what pins the repair to the WRITE bits, since a
/// repair that reached for `0o700` would fail here.
#[cfg(unix)]
#[test]
fn an_existing_acceptable_context_directory_keeps_its_mode() {
    let (_guard, project) = project();
    std::fs::create_dir(context_dir(&project)).expect("create .dot-agent-deck");
    std::fs::set_permissions(
        context_dir(&project),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("widen it the way an existing checkout would have it");

    let published =
        publish_orchestrator_context(&project, "into an existing directory").expect("publish");

    assert_eq!(
        mode_of(&context_dir(&project)),
        0o755,
        "an existing directory is left as the operator had it"
    );
    assert_eq!(
        mode_of(&published.path),
        0o600,
        "the FILE is still created owner-only, whatever the directory's mode"
    );
}

/// An existing `.dot-agent-deck` that group or other can **write** is
/// **repaired in place and published into** (issues #1047 §1, #329 §1).
///
/// PRD #819's audit finding stands: a file's mode does not protect its
/// **directory entry**, so another local account with write on that directory
/// can rename or replace an `orchestrator-context.md` published at `0o600`, and
/// the next coordinator then reads attacker-controlled instructions. What
/// changed is the remedy. Refusing meant the publish refused **the default Linux
/// configuration**: `mkdir` under `umask 002` — Debian/Ubuntu's default, for
/// hosts that give each user a private group — produces `0o775`, and #1047
/// enumerated four of four projects on the development machine at exactly that,
/// group-writable by a group whose only member is the owner. Every first-time
/// user on a stock install hit it in every repository they owned, with no way out
/// that did not involve leaving the app for a shell.
///
/// So the publish now does what its own error message had been telling the user
/// to do — `chmod go-w`, on the descriptor it already holds — and refuses only
/// when that cannot be done
/// (`the_repair_refuses_when_the_chmod_fails_or_the_mode_is_re_widened`, the
/// injected-seam half of this pair in `src/orchestrator_context.rs`).
///
/// **The exact target mode is asserted for each case, not merely "no write
/// bits", and that is #329's own "Care needed" warning made into a test.**
/// Tightening an existing directory is a behaviour change, and a shared box or a
/// CI checkout is where an over-broad one bites: `0o770` becomes `0o750`, so the
/// group keeps read and execute and only loses write. Repairing to `0o700`
/// instead would lock a shared group out of a directory it legitimately lists,
/// which is precisely the untested interaction that got this cut from #303's
/// release.
#[cfg(unix)]
#[test]
fn a_group_or_world_writable_context_directory_is_repaired_and_published_into() {
    for (mode, repaired) in [
        (0o775, 0o755),
        (0o777, 0o755),
        (0o707, 0o705),
        (0o770, 0o750),
        (0o772, 0o750),
    ] {
        let (_guard, project) = project();
        std::fs::create_dir(context_dir(&project)).expect("create .dot-agent-deck");
        std::fs::set_permissions(context_dir(&project), std::fs::Permissions::from_mode(mode))
            .expect("hand it out to group/other");

        let published = publish_orchestrator_context(&project, "into a repaired directory")
            .unwrap_or_else(|e| panic!("mode {mode:04o} must be repaired, not refused: {e:?}"));

        assert_eq!(
            mode_of(&context_dir(&project)),
            repaired,
            "mode {mode:04o}: the repair clears group/other WRITE and nothing else"
        );
        assert_eq!(
            std::fs::read_to_string(&published.path).expect("read the published context"),
            "into a repaired directory",
            "mode {mode:04o}: and the publish goes through"
        );
        assert_eq!(
            mode_of(&published.path),
            0o600,
            "mode {mode:04o}: the file is owner-only regardless"
        );
        assert!(
            residue(&project).is_empty(),
            "mode {mode:04o}: no temp file may be left behind: {:?}",
            residue(&project)
        );
    }
}

/// The whole reason #1047 was filed against *every* project on the machine: a
/// directory created the way `git checkout`, `mkdir` or an agent writing a task
/// file creates one — under the ambient `umask 002` — publishes without the user
/// touching anything.
///
/// `a_group_or_world_writable_context_directory_is_repaired_and_published_into`
/// sets the mode explicitly, which proves the repair but not that the *default*
/// configuration reaches it. This one never names a mode at all: it sets the
/// umask a stock Debian/Ubuntu box has and lets `create_dir` produce whatever
/// that produces, which is the exact shape the field report describes.
#[cfg(unix)]
#[test]
fn a_context_directory_left_by_a_stock_umask_002_host_publishes_without_intervention() {
    let (_guard, project) = project();
    // SAFETY: `umask(2)` swaps a per-process value; nextest runs one process per
    // test, so nothing else here observes it. Same reasoning as
    // `a_freshly_created_context_directory_satisfies_the_check_it_imposes`.
    let previous = unsafe { libc::umask(0o002) };
    let created = std::fs::create_dir(context_dir(&project));
    unsafe {
        libc::umask(previous);
    }
    created.expect("create .dot-agent-deck the way the ambient umask would");
    assert_eq!(
        mode_of(&context_dir(&project)),
        0o775,
        "the premise: a 002 umask produces exactly the mode #1047 measured on four of four projects"
    );

    let published = publish_orchestrator_context(&project, "a stock Linux box")
        .expect("the default Linux configuration must not be refused");

    assert_eq!(mode_of(&context_dir(&project)), 0o755);
    assert_eq!(mode_of(&published.path), 0o600);
}

/// A directory the publish **creates** is owner-only and therefore always passes
/// the check above — including under a permissive umask, which can only remove
/// bits.
///
/// Without this, the repair tests above would be consistent with a publish that
/// had to re-permission every directory it had just made.
#[test]
fn a_freshly_created_context_directory_satisfies_the_check_it_imposes() {
    let (_guard, project) = project();
    let published = where_everything_is_created_open(&project, || {
        publish_orchestrator_context(&project, "first publish in a fresh project")
    });
    let published = published.expect("a directory this publish creates must satisfy its own check");

    assert_folder_owner_only(&context_dir(&project));
    assert_file_owner_only(&published.path);
}

/// Windows' half of `an_existing_acceptable_context_directory_keeps_its_mode`:
/// a folder others may read but not change is left as it was found.
#[cfg(windows)]
#[test]
fn an_existing_context_folder_others_may_only_read_keeps_its_permissions() {
    let (_guard, project) = project();
    let dir = context_dir(&project);
    std::fs::create_dir(&dir).expect("create .dot-agent-deck");
    let everyone = format!("*{}:(OI)(CI)RX", windows_folders::EVERYONE);
    windows_folders::icacls(&dir, &["/grant", &everyone]);
    assert_eq!(windows_folders::other_writers(&dir), [], "the premise");
    let before = windows_folders::access(&dir);

    let published =
        publish_orchestrator_context(&project, "into an existing directory").expect("publish");

    assert_eq!(windows_folders::access(&dir), before);
    assert_file_owner_only(&published.path);
}

/// Windows' half of
/// `a_group_or_world_writable_context_directory_is_repaired_and_published_into`
/// and of the stock-umask case after it: in a project under `C:\`, every
/// signed-in user may change a folder that was created without a word about
/// permissions. Others lose that right, keep the right to read, and the context
/// is published.
#[cfg(windows)]
#[test]
fn a_context_folder_others_may_change_is_repaired_and_published_into() {
    for inherited in [true, false] {
        let (_guard, project) = project();
        let dir = context_dir(&project);
        if inherited {
            windows_folders::open_to_everyone(&project);
        }
        std::fs::create_dir(&dir).expect("create .dot-agent-deck");
        if !inherited {
            windows_folders::open_to_everyone(&dir);
        }
        assert_ne!(windows_folders::other_writers(&dir), [], "the premise");

        let published = publish_orchestrator_context(&project, "into a repaired directory")
            .unwrap_or_else(|e| panic!("inherited: {inherited}: refused: {e:?}"));

        assert_eq!(
            windows_folders::other_writers(&dir),
            [],
            "inherited: {inherited}: others may still replace what is published"
        );
        assert_ne!(
            windows_folders::other_readers(&dir),
            [],
            "inherited: {inherited}: others may no longer read the folder"
        );
        assert_eq!(
            std::fs::read_to_string(&published.path).expect("read the published context"),
            "into a repaired directory"
        );
        assert_file_owner_only(&published.path);
        assert!(residue(&project).is_empty(), "{:?}", residue(&project));
    }
}

/// A folder of another account is refused: its owner may give themselves any
/// right to it again, whatever it grants now. On Unix nobody but the owner can
/// take the write bits away, so the repair fails there.
#[cfg(windows)]
#[test]
fn a_context_folder_of_another_account_is_refused() {
    let (_guard, project) = project();
    let dir = context_dir(&project);
    std::fs::create_dir(&dir).expect("create .dot-agent-deck");
    // It takes an administrator to give a folder away, as it takes root.
    let other = format!("*{}", windows_folders::LOCAL_SERVICE);
    windows_folders::icacls(&dir, &["/setowner", &other]);

    let err = publish_orchestrator_context(&project, "for somebody else's folder")
        .expect_err("a folder of another account must be refused");

    let told = err.client_sentence(&dir);
    assert!(
        !told.contains("chmod"),
        "the advice is for another system: {told}"
    );
    assert!(published_files(&project).is_empty() && residue(&project).is_empty());
}

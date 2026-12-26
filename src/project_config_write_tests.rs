//! Issue #824: the pure-data tier of the role-command write
//! ([`super::set_role_commands`]) against real files in a private directory and
//! a private approval store.

use super::*;
use crate::project_config::CONFIG_FILE_NAME;
use crate::project_trust::{RoleChange, TrustStore};

/// A config shaped like this repository's own: comments above and between the
/// blocks, a commented-out alternative under a role, a same-line comment after
/// a `command`, a multi-line prompt, and a variant that `extends` the first
/// block and restates only some of its roles.
const FIXTURE: &str = r#"# Top comment about the file.
worker_response_timeout_minutes = 120

# THREE orchestrations, one workflow.
#
#   mixed      the default
#   anthropic  Claude everywhere

# Dogfood: mixed agents.
[[orchestrations]]
name = "mixed"
default = true

[[orchestrations.roles]]
name = "orchestrator"
command = "devbox run agent-orchestrator"
agent = "claude"
# command = "devbox run pi-big"   # pi (Opus, high thinking)
# agent = "pi"
start = true
prompt_template = """
You coordinate the team.

Delegate everything.
"""

[[orchestrations.roles]]
name = "coder"
command = "devbox run agent-coder"   # the coder's launcher
agent = "claude"
description = "Writes the code"

[[orchestrations.roles]]
name = "reviewer"
command = "devbox run agent-reviewer"
agent = "pi"
description = "Reviews the diff"

# Claude everywhere: restates only what differs.
[[orchestrations]]
name = "anthropic"
extends = "mixed"

[[orchestrations.roles]]
name = "orchestrator"
agent = "claude"

[[orchestrations.roles]]
name = "coder"
command = "devbox run claude-coder"  # anthropic's coder
agent = "claude"
"#;

struct Project {
    _root: tempfile::TempDir,
    dir: std::path::PathBuf,
    store: TrustStore,
}

impl Project {
    fn path(&self) -> std::path::PathBuf {
        self.dir.join(CONFIG_FILE_NAME)
    }

    fn bytes(&self) -> String {
        std::fs::read_to_string(self.path()).expect("read the config")
    }

    fn revision(&self) -> String {
        crate::project_resolve::config_revision(&self.bytes())
    }

    fn approve_all(&self) {
        crate::project_trust::approve_all(&self.store, &self.dir).expect("approve the fixture");
    }

    fn write(&self, orchestration: &str, edits: &[RoleCommandEdit]) -> Result<String, WriteError> {
        set_role_commands(
            &self.store,
            &self.dir,
            orchestration,
            &self.revision(),
            edits,
        )
    }

    fn check(&self, orchestration: &str) -> crate::project_trust::TrustCheck {
        let config = crate::project_resolve::read_project_config(&self.dir).expect("config reads");
        crate::project_trust::inspect_config(
            &self.store.load().expect("store loads"),
            &self.dir,
            &config,
            orchestration,
        )
        .expect("inspect")
    }

    fn resolved_role(&self, orchestration: &str, role: &str) -> (String, Option<String>) {
        let config = crate::project_resolve::read_project_config(&self.dir).expect("config reads");
        let orch = config
            .orchestrations
            .iter()
            .find(|o| o.name == orchestration)
            .expect("orchestration");
        let role = orch.roles.iter().find(|r| r.name == role).expect("role");
        (role.command.clone(), role.agent.clone())
    }
}

/// A project directory holding `text` as its config, with an approval store
/// of its own, every orchestration approved.
fn approved_project(text: &str) -> Project {
    let project = unapproved_project(text);
    project.approve_all();
    project
}

fn unapproved_project(text: &str) -> Project {
    let root = crate::test_temp::tempdir().expect("tempdir");
    let dir = root.path().join("proj");
    std::fs::create_dir(&dir).expect("project dir");
    let dir = std::fs::canonicalize(&dir).expect("canonical");
    std::fs::write(dir.join(CONFIG_FILE_NAME), text).expect("seed config");
    let store_dir = root.path().join("state");
    std::fs::create_dir(&store_dir).expect("state dir");
    Project {
        _root: root,
        dir,
        store: TrustStore::at(store_dir),
    }
}

fn edit(name: &str, command: &str) -> RoleCommandEdit {
    RoleCommandEdit {
        name: name.into(),
        command: command.into(),
        agent: None,
    }
}

/// The lines of `after` that differ from `before`, which must have as many.
fn changed_lines(before: &str, after: &str) -> Vec<(String, String)> {
    let (b, a): (Vec<_>, Vec<_>) = (before.lines().collect(), after.lines().collect());
    assert_eq!(
        b.len(),
        a.len(),
        "the write added or removed lines:\n{after}"
    );
    b.iter()
        .zip(a.iter())
        .filter(|(x, y)| x != y)
        .map(|(x, y)| (x.to_string(), y.to_string()))
        .collect()
}

#[test]
fn role_command_write_keeps_every_comment_and_blank_line() {
    let project = approved_project(FIXTURE);
    let revision = project
        .write("mixed", &[edit("coder", "claude --model opus")])
        .expect("write");
    let after = project.bytes();
    assert_eq!(
        changed_lines(FIXTURE, &after),
        vec![(
            r#"command = "devbox run agent-coder"   # the coder's launcher"#.to_string(),
            r#"command = "claude --model opus"   # the coder's launcher"#.to_string(),
        )],
        "exactly the one value changes, and its same-line comment survives"
    );
    assert_eq!(revision, crate::project_resolve::config_revision(&after));
    assert_eq!(
        project.resolved_role("mixed", "coder").0,
        "claude --model opus"
    );
}

#[test]
fn an_agent_sent_with_the_command_is_written_beside_it() {
    let project = approved_project(FIXTURE);
    project
        .write(
            "mixed",
            &[RoleCommandEdit {
                name: "reviewer".into(),
                command: "devbox run codex-reviewer".into(),
                agent: Some("codex".into()),
            }],
        )
        .expect("write");
    assert_eq!(
        changed_lines(FIXTURE, &project.bytes()),
        vec![
            (
                r#"command = "devbox run agent-reviewer""#.to_string(),
                r#"command = "devbox run codex-reviewer""#.to_string(),
            ),
            (
                r#"agent = "pi""#.to_string(),
                r#"agent = "codex""#.to_string()
            ),
        ]
    );
}

#[test]
fn a_write_into_an_extends_child_patch_entry_scopes_to_that_orchestration() {
    let project = approved_project(FIXTURE);
    project
        .write("anthropic", &[edit("coder", "claude --model sonnet")])
        .expect("write");
    assert_eq!(
        project.resolved_role("anthropic", "coder").0,
        "claude --model sonnet"
    );
    assert_eq!(
        project.resolved_role("mixed", "coder").0,
        "devbox run agent-coder",
        "the parent's command is not touched"
    );
    assert_eq!(
        changed_lines(FIXTURE, &project.bytes()),
        vec![(
            r#"command = "devbox run claude-coder"  # anthropic's coder"#.to_string(),
            r#"command = "claude --model sonnet"  # anthropic's coder"#.to_string(),
        )]
    );
}

#[test]
fn a_patch_entry_with_no_command_gets_one_added_in_its_own_block() {
    let project = approved_project(FIXTURE);
    project
        .write("anthropic", &[edit("orchestrator", "claude --model opus")])
        .expect("write");
    assert_eq!(
        project.resolved_role("anthropic", "orchestrator").0,
        "claude --model opus"
    );
    assert_eq!(
        project.resolved_role("mixed", "orchestrator").0,
        "devbox run agent-orchestrator"
    );
    let after = project.bytes();
    assert!(
        after.contains(
            "[[orchestrations.roles]]\nname = \"orchestrator\"\nagent = \"claude\"\ncommand = \"claude --model opus\"\n"
        ),
        "the key is added to the child's own entry:\n{after}"
    );
    // Everything else is as it was: removing the one added line gives the
    // original back.
    assert_eq!(
        after.replacen("command = \"claude --model opus\"\n", "", 1),
        FIXTURE
    );
}

#[test]
fn a_role_inherited_only_through_extends_is_refused_and_nothing_is_written() {
    let project = approved_project(FIXTURE);
    let err = project
        .write("anthropic", &[edit("reviewer", "claude")])
        .expect_err("refused");
    assert!(matches!(&err, WriteError::RoleNotInBlock(r) if r == "reviewer"));
    assert!(
        err.refusal().starts_with("role-not-in-block: reviewer"),
        "{}",
        err.refusal()
    );
    assert_eq!(project.bytes(), FIXTURE);
}

#[test]
fn a_refused_role_refuses_the_whole_request() {
    let project = approved_project(FIXTURE);
    let err = project
        .write(
            "anthropic",
            &[edit("coder", "claude"), edit("reviewer", "claude")],
        )
        .expect_err("refused");
    assert!(matches!(err, WriteError::RoleNotInBlock(_)));
    assert_eq!(project.bytes(), FIXTURE, "not even the coder's edit");
}

#[test]
fn a_stale_revision_is_refused_and_the_hand_edit_survives() {
    let project = approved_project(FIXTURE);
    let read = project.revision();
    let hand_edited = FIXTURE.replace("Writes the code", "Writes all the code");
    std::fs::write(project.path(), &hand_edited).expect("hand edit");
    let err = set_role_commands(
        &project.store,
        &project.dir,
        "mixed",
        &read,
        &[edit("coder", "claude")],
    )
    .expect_err("refused");
    assert!(matches!(err, WriteError::StaleRevision), "{err:?}");
    assert!(err.refusal().starts_with("stale-revision: "));
    assert_eq!(project.bytes(), hand_edited);
}

/// Issue #824 review. Scenario: the config is read at the revision the save
/// names, and then, while the new file is being staged beside it, the user
/// edits it in place by hand. The re-check just before the rename sees that
/// edit, so the save is refused as `stale-revision`, the hand edit survives
/// byte for byte, and no staging file is left beside it.
#[test]
fn a_hand_edit_after_the_read_and_before_the_rename_is_refused() {
    let project = approved_project(FIXTURE);
    let read = project.revision();
    let listing = |dir: &std::path::Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .expect("list the project")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        names.sort();
        names
    };
    let before = listing(&project.dir);
    let hand_edited = FIXTURE.replace("Writes the code", "Writes all the code");
    let edited_in_window = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let path = project.path();
        let hand_edited = hand_edited.clone();
        let edited_in_window = edited_in_window.clone();
        crate::config::on_next_staged_file(move |_staging| {
            // In place, as an editor that writes through the file does, so
            // the file's identity is the one the save read.
            std::fs::write(&path, &hand_edited).expect("hand edit");
            edited_in_window.set(true);
        });
    }
    let err = set_role_commands(
        &project.store,
        &project.dir,
        "mixed",
        &read,
        &[edit("coder", "claude")],
    )
    .expect_err("refused");
    assert!(
        edited_in_window.get(),
        "the hand edit landed after the read, while the new file was staged"
    );
    assert!(matches!(err, WriteError::StaleRevision), "{err:?}");
    assert!(err.refusal().starts_with("stale-revision: "));
    assert_eq!(project.bytes(), hand_edited, "the hand edit survives");
    assert_eq!(listing(&project.dir), before, "no staging file is left");
}

/// The names in `dir`, sorted.
#[cfg(unix)]
fn listing(dir: &std::path::Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("list the project")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    names.sort();
    names
}

/// Run `change` on the config while the save stages its replacement (after
/// the read and the first check, before the last check and the rename), then
/// save one role command and answer the save's result and whether `change`
/// ran in that window.
#[cfg(unix)]
fn save_with_change_while_staging(
    project: &Project,
    change: impl FnOnce(&std::path::Path) + 'static,
) -> (Result<String, WriteError>, bool) {
    let read = project.revision();
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let path = project.path();
        let ran = ran.clone();
        crate::config::on_next_staged_file(move |_staging| {
            change(&path);
            ran.set(true);
        });
    }
    let result = set_role_commands(
        &project.store,
        &project.dir,
        "mixed",
        &read,
        &[edit("coder", "claude")],
    );
    (result, ran.get())
}

/// Issue #824 audit A2. Scenario: while the save stages the new file, the
/// user restricts the config with `chmod 0600` and leaves its bytes alone.
/// The save is refused as `stale-revision` instead of publishing the mode it
/// read (`0644`), so the file keeps `0600` and its bytes, and no staging file
/// is left.
#[cfg(unix)]
#[test]
fn a_chmod_while_the_save_stages_is_refused_and_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    let project = approved_project(FIXTURE);
    std::fs::set_permissions(project.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let before = listing(&project.dir);
    let (result, ran) = save_with_change_while_staging(&project, |path| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    });
    assert!(ran, "the chmod landed while the new file was staged");
    let err = result.expect_err("refused");
    assert!(matches!(err, WriteError::StaleRevision), "{err:?}");
    assert!(err.refusal().starts_with("stale-revision: "));
    let mode = std::fs::metadata(project.path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the user's chmod is kept");
    assert_eq!(project.bytes(), FIXTURE);
    assert_eq!(listing(&project.dir), before, "no staging file is left");
}

/// Issue #824 audit A2. Scenario: while the save stages the new file, the
/// config is replaced by another file with the same bytes (written beside it
/// and renamed over it, as many editors save). The save is refused as
/// `stale-revision`, the file the user put there stays (same inode), and no
/// staging file is left.
#[cfg(unix)]
#[test]
fn an_identical_file_swapped_in_while_the_save_stages_is_refused_and_kept() {
    use std::os::unix::fs::MetadataExt as _;
    let project = approved_project(FIXTURE);
    let before = listing(&project.dir);
    let swapped_ino = std::rc::Rc::new(std::cell::Cell::new(0));
    let (result, ran) = {
        let swapped_ino = swapped_ino.clone();
        save_with_change_while_staging(&project, move |path| {
            let beside = path.with_file_name("editor-save.swp");
            std::fs::write(&beside, FIXTURE).expect("write the same bytes beside it");
            std::fs::rename(&beside, path).expect("swap it in");
            swapped_ino.set(std::fs::metadata(path).unwrap().ino());
        })
    };
    assert!(ran, "the swap landed while the new file was staged");
    let err = result.expect_err("refused");
    assert!(matches!(err, WriteError::StaleRevision), "{err:?}");
    assert_eq!(project.bytes(), FIXTURE);
    assert_eq!(
        std::fs::metadata(project.path()).unwrap().ino(),
        swapped_ino.get(),
        "the swapped-in file stays"
    );
    assert_eq!(listing(&project.dir), before, "no staging file is left");
}

/// Issue #824 audit A2. Scenario: while the save stages the new file, the
/// user gives the config a second hard link. The save is refused as
/// `stale-revision` rather than splitting the two names, both names still
/// hold the old bytes as one file, and no staging file is left.
#[cfg(unix)]
#[test]
fn a_hard_link_added_while_the_save_stages_is_refused_and_kept() {
    use std::os::unix::fs::MetadataExt as _;
    let project = approved_project(FIXTURE);
    let mut expected = listing(&project.dir);
    let twin = project.dir.join("twin.toml");
    let (result, ran) = {
        let twin = twin.clone();
        save_with_change_while_staging(&project, move |path| {
            std::fs::hard_link(path, &twin).expect("add a hard link");
        })
    };
    assert!(ran, "the link landed while the new file was staged");
    let err = result.expect_err("refused");
    assert!(matches!(err, WriteError::StaleRevision), "{err:?}");
    assert_eq!(project.bytes(), FIXTURE);
    let config = std::fs::metadata(project.path()).unwrap();
    assert_eq!(config.nlink(), 2);
    assert_eq!(config.ino(), std::fs::metadata(&twin).unwrap().ino());
    expected.push("twin.toml".into());
    expected.sort();
    assert_eq!(listing(&project.dir), expected, "no staging file is left");
}

/// Issue #824 audit A1. Scenario: the project's config has an access ACL
/// that denies its owning group what its mode's group bits (the ACL mask)
/// show. Saving a role command is refused with `config-write-failed` naming
/// the ACL and saying to edit the file by hand; the file keeps its bytes and
/// no staging file is left.
#[cfg(target_os = "linux")]
#[test]
fn a_config_with_an_access_acl_is_refused() {
    let project = approved_project(FIXTURE);
    if let Err(e) = crate::config::set_test_posix_acl(&project.path(), false) {
        if e.raw_os_error() == Some(libc::EOPNOTSUPP) {
            eprintln!(
                "SKIP: the test file system ({}) keeps no POSIX ACL: {e}",
                project.dir.display()
            );
            return;
        }
        panic!("set the config's ACL: {e}");
    }
    let before = listing(&project.dir);
    let err = project
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::WriteFailed(_)), "{err:?}");
    let refusal = err.refusal();
    assert!(refusal.starts_with("config-write-failed: "), "{refusal}");
    assert!(refusal.contains("access control list"), "{refusal}");
    assert!(refusal.contains("edit it by hand"), "{refusal}");
    assert_eq!(project.bytes(), FIXTURE);
    assert_eq!(listing(&project.dir), before, "no staging file is left");
}

#[test]
fn an_orchestration_that_is_not_approved_is_refused() {
    let never = unapproved_project(FIXTURE);
    let err = never
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("never approved");
    assert!(matches!(err, WriteError::NotApproved), "{err:?}");
    assert!(err.refusal().starts_with("not-approved: "));
    assert_eq!(never.bytes(), FIXTURE);

    let changed = approved_project(FIXTURE);
    let hand_edited = FIXTURE.replace("devbox run agent-reviewer", "pi");
    std::fs::write(changed.path(), &hand_edited).expect("hand edit");
    let err = changed
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("changed since approved");
    assert!(matches!(err, WriteError::NotApproved), "{err:?}");
    assert_eq!(changed.bytes(), hand_edited);
}

#[test]
fn a_write_makes_the_trust_inspection_report_changed() {
    let project = approved_project(FIXTURE);
    assert!(project.check("mixed").verdict.is_approved());
    project
        .write("mixed", &[edit("coder", "claude --model opus")])
        .expect("write");
    let check = project.check("mixed");
    assert_eq!(check.verdict.word(), "changed");
    assert_eq!(check.verdict.change_of("coder"), Some(RoleChange::Changed));
    assert_eq!(check.verdict.change_of("reviewer"), None);
    // The child inherits the parent's orchestrator but restates its coder,
    // so its text did not move.
    assert!(project.check("anthropic").verdict.is_approved());
}

#[test]
fn an_edit_that_changes_nothing_writes_nothing_and_keeps_the_approval() {
    let project = approved_project(FIXTURE);
    let before = std::fs::metadata(project.path())
        .unwrap()
        .modified()
        .unwrap();
    let revision = project
        .write("mixed", &[edit("coder", "devbox run agent-coder")])
        .expect("write");
    assert_eq!(revision, project.revision());
    assert_eq!(project.bytes(), FIXTURE);
    assert_eq!(
        std::fs::metadata(project.path())
            .unwrap()
            .modified()
            .unwrap(),
        before
    );
    assert!(project.check("mixed").verdict.is_approved());
}

#[cfg(unix)]
fn running_as_root() -> bool {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(unix)]
#[test]
fn a_read_only_file_reports_config_write_failed_and_stays_as_it_was() {
    use std::os::unix::fs::PermissionsExt as _;
    if running_as_root() {
        eprintln!("SKIP: root writes a read-only file");
        return;
    }
    let project = approved_project(FIXTURE);
    std::fs::set_permissions(project.path(), std::fs::Permissions::from_mode(0o444)).unwrap();
    let err = project
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::WriteFailed(_)), "{err:?}");
    assert!(err.refusal().starts_with("config-write-failed: "));
    assert_eq!(project.bytes(), FIXTURE);
}

#[cfg(unix)]
#[test]
fn a_read_only_folder_reports_config_write_failed_and_the_file_stays_as_it_was() {
    use std::os::unix::fs::PermissionsExt as _;
    if running_as_root() {
        eprintln!("SKIP: root writes into a read-only folder");
        return;
    }
    let project = approved_project(FIXTURE);
    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let outcome = project.write("mixed", &[edit("coder", "claude")]);
    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = outcome.expect_err("refused rather than written in place");
    assert!(matches!(err, WriteError::WriteFailed(_)), "{err:?}");
    assert_eq!(project.bytes(), FIXTURE);
    let names: Vec<_> = std::fs::read_dir(&project.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from(CONFIG_FILE_NAME)]);
}

/// The role-command editor saves into a project folder that the user's
/// private group can write, which is how the folders a Debian/Ubuntu
/// `umask 002` creates is left, and still refuses one every user, or a group
/// that is not private, can write.
/// Scenario: approve a project whose folder is `0775` with the user's private
/// group, change a role's command, and expect it written; then make the folder
/// `0777`, and then `0770` with another of the user's groups, and expect the
/// next change refused with the file left as it was.
#[cfg(unix)]
#[test]
fn a_project_folder_writable_only_by_the_private_group_is_saved_to() {
    use std::os::unix::fs::PermissionsExt as _;
    let project = approved_project(FIXTURE);
    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o775)).unwrap();
    match crate::config::give_folder_the_private_group(&project.dir) {
        Some(_) => {
            crate::config::give_file_the_group_new_files_get(&project.path());
            project
                .write("mixed", &[edit("coder", "claude --model opus")])
                .expect("a folder writable only by the user's private group is saved to");
            assert_eq!(
                project.resolved_role("mixed", "coder").0,
                "claude --model opus"
            );
        }
        None => eprintln!(
            "NOTE: this user has no private group, so a folder writable by one cannot be made \
             here; covered by config::tests::a_group_writable_folder_is_refused_unless_its_group_is_private"
        ),
    }

    // A save changes the commands, so the review is owed again before the next.
    project.approve_all();
    let before = project.bytes();
    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let err = project
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("a folder every user can write is refused");
    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(err, WriteError::WriteFailed(_)), "{err:?}");
    assert!(err.refusal().contains("other users"), "{}", err.refusal());
    assert_eq!(project.bytes(), before);

    std::fs::set_permissions(&project.dir, std::fs::Permissions::from_mode(0o770)).unwrap();
    match crate::config::give_folder_a_shared_group(&project.dir) {
        Some(gid) => {
            crate::config::give_file_the_group_new_files_get(&project.path());
            let err = project
                .write("mixed", &[edit("coder", "claude")])
                .expect_err("a folder a group that is not private can write is refused");
            assert!(err.refusal().contains("other users"), "{}", err.refusal());
            assert!(
                err.refusal()
                    .contains(&crate::platform::paths::group_label(gid)),
                "the refusal names the group: {}",
                err.refusal()
            );
            assert_eq!(project.bytes(), before);
        }
        None => eprintln!(
            "NOTE: this user has no group but their private one that chown accepts; the \
             shared-group case is covered by \
             config::tests::a_group_writable_folder_is_refused_unless_its_group_is_private"
        ),
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_config_is_refused_and_never_written_through() {
    let project = approved_project(FIXTURE);
    let target = project.dir.join("real-config.toml");
    std::fs::rename(project.path(), &target).unwrap();
    std::os::unix::fs::symlink(&target, project.path()).unwrap();
    let revision = crate::project_resolve::config_revision(FIXTURE);
    let err = set_role_commands(
        &project.store,
        &project.dir,
        "mixed",
        &revision,
        &[edit("coder", "claude")],
    )
    .expect_err("refused");
    assert!(matches!(err, WriteError::WriteFailed(_)), "{err:?}");
    assert!(err.refusal().starts_with("config-write-failed: "));
    assert!(
        std::fs::symlink_metadata(project.path())
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link is still a link"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), FIXTURE);
}

#[test]
fn an_unnamed_block_is_edited_under_the_name_its_trust_view_shows() {
    let text = "[[orchestrations]]\n\n[[orchestrations.roles]]\nname = \"a\"\ncommand = \"one\"\n\n[[orchestrations.roles]]\nname = \"b\"\ncommand = \"two\"\n";
    let project = approved_project(text);
    let name = project.check("proj").orchestration;
    assert_eq!(name, "proj");
    project.write(&name, &[edit("b", "three")]).expect("write");
    assert_eq!(project.resolved_role("proj", "b").0, "three");
}

#[test]
fn an_unknown_orchestration_or_role_is_refused() {
    let project = approved_project(FIXTURE);
    let err = project
        .write("nope", &[edit("coder", "claude")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::NoOrchestration), "{err:?}");
    assert!(err.refusal().starts_with("no-such-orchestration: "));

    let err = project
        .write("mixed", &[edit("auditor", "claude")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::Invalid(_)), "{err:?}");
    assert!(err.refusal().starts_with("invalid: "));
    assert_eq!(project.bytes(), FIXTURE);
}

#[test]
fn an_inline_roles_array_is_refused_as_a_hand_edit() {
    let text = "[[orchestrations]]\nname = \"o\"\nroles = [{ name = \"a\", command = \"one\" }, { name = \"b\", command = \"two\" }]\n";
    let project = approved_project(text);
    let err = project
        .write("o", &[edit("a", "three")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::Invalid(_)), "{err:?}");
    assert_eq!(project.bytes(), text);
}

#[test]
fn a_missing_or_malformed_config_is_unresolved() {
    let project = approved_project(FIXTURE);
    std::fs::write(project.path(), "[[orchestrations]\nname = ").unwrap();
    let err = project
        .write("mixed", &[edit("coder", "claude")])
        .expect_err("refused");
    assert!(matches!(err, WriteError::Unreadable), "{err:?}");
    assert!(err.refusal().starts_with("unresolved: "));
    assert!(
        !err.refusal().contains("orchestrations"),
        "no content quoted"
    );

    std::fs::remove_file(project.path()).unwrap();
    let err = set_role_commands(
        &project.store,
        &project.dir,
        "mixed",
        "fnv1a128-0",
        &[edit("coder", "claude")],
    )
    .expect_err("refused");
    assert!(matches!(err, WriteError::NoConfig), "{err:?}");
}

#[test]
fn malformed_requests_are_refused_before_any_file_is_read() {
    let ok = || edit("coder", "claude");
    let cases: Vec<(&str, &str, Vec<RoleCommandEdit>)> = vec![
        ("empty revision", "", vec![ok()]),
        ("no roles", "fnv1a128-0", vec![]),
        ("empty command", "fnv1a128-0", vec![edit("coder", "  ")]),
        ("NUL", "fnv1a128-0", vec![edit("coder", "a\0b")]),
        ("newline", "fnv1a128-0", vec![edit("coder", "a\nb")]),
        ("escape", "fnv1a128-0", vec![edit("coder", "a\x1bb")]),
        (
            "too long",
            "fnv1a128-0",
            vec![edit("coder", &"x".repeat(MAX_ROLE_COMMAND_BYTES + 1))],
        ),
        (
            "too many",
            "fnv1a128-0",
            (0..=MAX_ROLE_EDITS)
                .map(|i| edit(&format!("r{i}"), "c"))
                .collect(),
        ),
        ("duplicate", "fnv1a128-0", vec![ok(), ok()]),
        ("empty name", "fnv1a128-0", vec![edit("", "c")]),
        (
            "empty agent",
            "fnv1a128-0",
            vec![RoleCommandEdit {
                agent: Some(String::new()),
                ..ok()
            }],
        ),
    ];
    for (what, revision, edits) in cases {
        let err = validate_edits(revision, &edits).expect_err(what);
        assert!(matches!(err, WriteError::Invalid(_)), "{what}: {err:?}");
        assert!(err.refusal().starts_with("invalid: "), "{what}");
    }
    validate_edits("fnv1a128-0", &[edit("coder", "claude\t--model opus")])
        .expect("a tab is allowed");
    validate_edits(
        "fnv1a128-0",
        &[edit("coder", &"x".repeat(MAX_ROLE_COMMAND_BYTES))],
    )
    .expect("exactly the bound is allowed");
}

#[test]
fn a_command_that_needs_escaping_round_trips() {
    let project = approved_project(FIXTURE);
    let command = r#"sh -c 'echo "hi" \ there' # not a comment"#;
    project
        .write("mixed", &[edit("coder", command)])
        .expect("write");
    assert_eq!(project.resolved_role("mixed", "coder").0, command);
    assert!(project.bytes().contains("# the coder's launcher"));
}

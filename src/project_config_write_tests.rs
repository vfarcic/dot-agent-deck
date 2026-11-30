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

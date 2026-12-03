#![cfg(feature = "e2e")]
#![cfg(unix)]

//! Lane-1 coverage for editing approved project role commands through the
//! daemon, preserving the user's config text and exercising the next launch.

dot_agent_deck_test_harness::link!();

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::DaemonProc;
use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, KIND_REQ, KIND_RESP, PROTOCOL_VERSION,
};
use dot_agent_deck::project_trust::ProjectTrustView;
use serde_json::{Value, json};
use spec::spec;

const ORCHESTRATION: &str = "editable";
const OLD_COMMAND: &str = "sh -c 'printf old > role-commands-old-7c61.sentinel; exec cat'";
const NEW_COMMAND: &str = "sh -c 'printf updated > role-commands-new-7c61.sentinel; exec cat'";
const PROJECT_TOML: &str = r#"# Keep this project comment.
[[orchestrations]]
name = "editable"

# Keep this full-line comment above the role.
[[orchestrations.roles]]
name = "planner"
command = "sh -c 'printf old > role-commands-old-7c61.sentinel; exec cat'" # Keep this trailing comment.
start = true

# Keep the final blank line too.

"#;

fn project_at(root: &Path, text: &str) -> PathBuf {
    let project = root.join("role-command-project");
    std::fs::create_dir(&project).expect("create project");
    std::fs::write(project.join(".dot-agent-deck.toml"), text).expect("write project config");
    std::fs::canonicalize(project).expect("canonical project path")
}

// The shared raw-JSON helper is private. Like e2e_project_verbs, keep this
// additive verb's wire probe local so RED does not depend on its enum existing.
fn send_json(daemon: &DaemonProc, request: &Value) -> AttachResponse {
    let mut stream = std::os::unix::net::UnixStream::connect(&daemon.attach_socket)
        .expect("connect to daemon attach socket");
    let timeout = common::load_scaled(Duration::from_secs(10));
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    let payload = serde_json::to_vec(request).expect("serialize attach request");
    let mut header = [0_u8; 5];
    header[0] = KIND_REQ;
    header[1..].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    stream.write_all(&header).expect("write request header");
    stream.write_all(&payload).expect("write request payload");
    stream.flush().expect("flush request");
    stream
        .read_exact(&mut header)
        .expect("read response header");
    assert_eq!(header[0], KIND_RESP, "attach request receives a RESP frame");
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    let mut body = vec![0_u8; len];
    stream.read_exact(&mut body).expect("read response payload");
    serde_json::from_slice(&body).expect("decode daemon response")
}

fn trust_view(daemon: &DaemonProc, project: &Path, orchestration: &str) -> ProjectTrustView {
    let response = daemon
        .send_attach_request(&AttachRequest::ProjectTrustState {
            path: project.to_str().unwrap().into(),
            orchestration: orchestration.into(),
        })
        .expect("ProjectTrustState over attach socket");
    assert!(response.ok, "read project trust: {:?}", response.error);
    response.project_trust.expect("trust reply carries a view")
}

fn approve(daemon: &DaemonProc, project: &Path, view: &ProjectTrustView) -> ProjectTrustView {
    let response = daemon
        .send_attach_request(&AttachRequest::ApproveProjectTrust {
            path: project.to_str().unwrap().into(),
            orchestration: view.orchestration.clone(),
            digest: view.digest.clone(),
        })
        .expect("ApproveProjectTrust over attach socket");
    assert!(
        response.ok,
        "approve displayed digest: {:?}",
        response.error
    );
    let approved = response.project_trust.expect("approval carries a view");
    assert_eq!(approved.state, "approved");
    assert_eq!(approved.digest, view.digest);
    approved
}

fn edit(
    daemon: &DaemonProc,
    project: &Path,
    orchestration: &str,
    revision: &str,
) -> AttachResponse {
    send_json(
        daemon,
        &json!({
            "op": "set-project-role-commands",
            "path": project.to_str().unwrap(),
            "orchestration": orchestration,
            "expected_revision": revision,
            "roles": [{"name": "planner", "command": NEW_COMMAND}],
        }),
    )
}

/// Scenario: Approve a commented project config, edit its planner command over
/// the daemon socket, and check that only the command value changes and the
/// returned trust view needs approval again. Approve that new digest and start
/// the configured role, which must write the new command's sentinel file.
#[spec("project/role-commands/001")]
#[test]
fn role_commands_001_preserves_comments_and_launches_the_updated_command() {
    let daemon = common::spawn_daemon_serve_untrusted(None, "0", &[]);
    let workspace = common::harness_tempdir().expect("project sandbox");
    let project = project_at(workspace.path(), PROJECT_TOML);
    let config = project.join(".dot-agent-deck.toml");
    let initial = trust_view(&daemon, &project, ORCHESTRATION);
    assert_eq!(initial.state, "never_approved");
    let approved = approve(&daemon, &project, &initial);
    let revision = approved
        .config_revision
        .as_deref()
        .expect("config revision");

    let hello = send_json(
        &daemon,
        &json!({"op": "hello", "client_version": PROTOCOL_VERSION}),
    );
    assert!(hello.ok, "Hello succeeds: {:?}", hello.error);
    assert!(
        hello
            .capabilities
            .as_ref()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "project-role-commands")),
        "Hello must advertise project-role-commands; capabilities: {:?}",
        hello.capabilities
    );

    let response = edit(&daemon, &project, ORCHESTRATION, revision);
    assert!(
        response.ok,
        "editing approved role succeeds: {:?}",
        response.error
    );
    let changed = response.project_trust.expect("edit returns new trust view");
    assert_eq!(changed.state, "changed");
    let new_revision = changed
        .config_revision
        .as_deref()
        .expect("new config revision");
    assert_ne!(new_revision, revision);
    assert_ne!(changed.digest, approved.digest);
    let planner = changed
        .roles
        .iter()
        .find(|role| role.text.name == "planner")
        .expect("planner in trust view");
    assert_eq!(planner.text.command, NEW_COMMAND);
    assert_eq!(
        serde_json::to_value(planner.change).unwrap(),
        json!("changed")
    );
    let expected = PROJECT_TOML.replacen(OLD_COMMAND, NEW_COMMAND, 1);
    assert_eq!(
        std::fs::read(&config).unwrap(),
        expected.as_bytes(),
        "only the command value may change; comments, blank lines and order survive"
    );
    let reread = trust_view(&daemon, &project, ORCHESTRATION);
    assert_eq!(
        reread, changed,
        "edit returns the trust view of the actual new file"
    );
    let reapproved = approve(&daemon, &project, &changed);
    assert_eq!(reapproved.config_revision, changed.config_revision);

    let response = daemon
        .send_attach_request(&AttachRequest::PrepareWorkflow {
            path: project.to_str().unwrap().into(),
            orchestration: ORCHESTRATION.into(),
            task: String::new(),
            config_revision: Some(new_revision.into()),
        })
        .expect("prepare updated workflow");
    assert!(
        response.ok,
        "prepare reapproved config: {:?}",
        response.error
    );
    let prepared = response.workflow_prepared.expect("prepared workflow");
    let response = send_json(
        &daemon,
        &json!({
            "op": "start-prepared-agent",
            "prep_token": prepared.token,
            "cwd": project.to_str().unwrap(),
            "rows": 24,
            "cols": 80,
            "env": [["DOT_AGENT_DECK_PANE_ID", "role-commands-001-planner"]],
            "display_name": "planner",
            "use_configured_command": true,
            "tab_membership": {
                "kind": "orchestration",
                "name": ORCHESTRATION,
                "role_index": 0,
                "role_name": "planner",
                "is_start_role": true,
                "orchestration_cwd": project.to_str().unwrap(),
                "display_title": "Edited role command",
                "orchestration_id": "role-commands-001-run",
            },
        }),
    );
    assert!(
        response.ok,
        "start updated configured command: {:?}",
        response.error
    );
    common::wait_for_file_trimmed_eq(
        &project.join("role-commands-new-7c61.sentinel"),
        "updated",
        common::load_scaled(Duration::from_secs(10)),
    )
    .expect("updated configured command writes its sentinel");
    assert!(
        !project.join("role-commands-old-7c61.sentinel").exists(),
        "the old command must not run"
    );
}

/// Scenario: Try editing before approval, with a stale revision after approval,
/// and through a child orchestration whose planner is inherited without a local
/// role entry. Each refusal must carry its specific error code and leave the
/// project file byte-identical.
#[spec("project/role-commands/002")]
#[test]
fn role_commands_002_refusals_leave_the_project_file_byte_identical() {
    let daemon = common::spawn_daemon_serve_untrusted(None, "0", &[]);
    let workspace = common::harness_tempdir().expect("project sandbox");
    let original = format!(
        "{PROJECT_TOML}\n[[orchestrations]]\nname = \"inherited-only\"\nextends = \"editable\"\n"
    );
    let project = project_at(workspace.path(), &original);
    let config = project.join(".dot-agent-deck.toml");
    let initial = trust_view(&daemon, &project, ORCHESTRATION);
    assert_eq!(initial.state, "never_approved");
    let revision = initial
        .config_revision
        .as_deref()
        .expect("current revision");
    let unapproved = edit(&daemon, &project, ORCHESTRATION, revision);
    assert_eq!(
        std::fs::read(&config).unwrap(),
        original.as_bytes(),
        "unapproved refusal leaves bytes unchanged"
    );

    approve(&daemon, &project, &initial);
    let stale = edit(&daemon, &project, ORCHESTRATION, "wrong-revision-7c61");
    assert_eq!(
        std::fs::read(&config).unwrap(),
        original.as_bytes(),
        "stale refusal leaves bytes unchanged"
    );

    let child = trust_view(&daemon, &project, "inherited-only");
    assert!(
        child.roles.iter().any(|role| role.text.name == "planner"),
        "child must resolve the inherited planner"
    );
    let child = approve(&daemon, &project, &child);
    let inherited = edit(
        &daemon,
        &project,
        "inherited-only",
        child.config_revision.as_deref().expect("child revision"),
    );
    assert_eq!(
        std::fs::read(&config).unwrap(),
        original.as_bytes(),
        "inherited-role refusal leaves bytes unchanged"
    );

    let observations: Vec<_> = [
        ("not-approved:", unapproved),
        ("stale-revision:", stale),
        ("role-not-in-block:", inherited),
    ]
    .into_iter()
    .map(|(prefix, response)| {
        let matches = !response.ok
            && response
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with(prefix));
        (prefix, matches, response.error)
    })
    .collect();
    assert!(
        observations.iter().all(|(_, matches, _)| *matches),
        "each refusal must carry its specified error prefix: {observations:?}"
    );
}

#![cfg(all(feature = "e2e", unix))]

//! #2629: the launch half of restoring an Antigravity (`agy`) agent, against
//! the real daemon under an attached TUI, its installed launch shim and the
//! `agy` stand-in. The one-shot resume request a restore spawn carries is set
//! here by the launcher script itself; the daemon's whole restore is
//! `journal/restore/082`-`084` (`tests/e2e_agent_restore.rs`).

dot_agent_deck_test_harness::link!();
#[path = "support/work_journal.rs"]
mod journal;

use common::TuiDeck;
use dot_agent_deck::telemetry::shim;
use serde_json::{Value, json};
use spec::spec;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

const ID: &str = "0f1e2d3c-4b5a-4968-8776-a5b4c3d2e1f0";

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Keep the test's `PATH` through the daemon's login-shell capture, as
/// `tests/e2e_telemetry_export.rs` does.
fn launch_test_shell(root: &Path) -> std::path::PathBuf {
    let shell = root.join("fixture-shell");
    write_executable(
        &shell,
        "#!/bin/sh\nif [ \"$1\" = -ilc ]; then shift; exec /bin/sh -c \"$@\"; fi\nexec /bin/sh \"$@\"\n",
    );
    shell
}

/// Scenario: A pane runs a launcher script that first asks agy for its version and then starts it by name with a one-shot resume request, as a restore spawn carries one. The daemon's launch shim gives the agy stand-in `--conversation <id>` and an owner-only `--log-file` for the restore's confirmation in front of the script's own arguments and acknowledges both privately, the version call claims nothing, and the stand-in's first prompt hook, with no SessionStart as real agy sends on resume, shows on the card and is recorded under the requested conversation.
#[spec("journal/restore/080")]
#[test]
fn journal_restore_080_an_agy_started_by_a_script_resumes_through_the_shim() {
    let scratch = common::harness_tempdir().unwrap();
    let bin = scratch.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // The stand-in on PATH by name, behind the shim the deck puts first:
    // a lookup by name reaches the shim, never this directory directly.
    let stand_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/antigravity/agy");
    std::fs::copy(&stand_in, bin.join("agy")).unwrap();
    std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let token = shim::mint_token(now, 600).expect("OS randomness");
    let launcher = scratch.path().join("start-agy.sh");
    write_executable(
        &launcher,
        &format!(
            // Exported before both calls, as a restore spawn's environment
            // carries it: the version call must leave it for the real start.
            "#!/bin/sh\nexport {}=agy {}={ID} {}={token}\nagy --version >/dev/null\nexec agy --model gemini-4-hydrogen-low \"$@\"\n",
            shim::RESUME_AGENT_ENV,
            shim::RESUME_SESSION_ENV,
            shim::RESUME_TOKEN_ENV,
        ),
    );
    let deck = TuiDeck::builder()
        .without_agent_credentials()
        .with_pty_size(240, 50)
        .with_env("SHELL", launch_test_shell(scratch.path()).to_string_lossy())
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), common::path_with_binary_dir()),
        )
        // Telemetry on is what puts the shim on an ordinary spawn's PATH;
        // nothing listens on the discard port, and nothing here reads it.
        .with_env("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9")
        .with_env(
            "AGY_TEST_DECK_BIN",
            common::contained_deck_binary().display().to_string(),
        )
        .with_continue_session("", launcher.display().to_string())
        .launch_with_fixture("antigravity");
    deck.wait_for_string("[Command Mode Ctrl+D]");
    let launch = deck.workdir().join("launch.json");
    common::wait_for_file_contains(&launch, "argv");
    let record: Value = serde_json::from_slice(&std::fs::read(&launch).unwrap()).unwrap();
    let acks = deck
        .workdir()
        .join("state/telemetry")
        .join(shim::RESUME_ACKS_DIR);
    let log = acks.join(format!("{token}{}", shim::LOG_SUFFIX));
    assert_eq!(
        record["argv"],
        json!([
            "--conversation",
            ID,
            "--log-file",
            log,
            "--model",
            "gemini-4-hydrogen-low"
        ]),
        "the resume and the log it is confirmed from go in front of the script's own arguments: {record}"
    );
    assert_eq!(record["conversation"], ID);
    assert_eq!(record["shimmed"], "agy", "the launch went through the shim");
    assert_eq!(
        record["resume_request"],
        json!(["", "", ""]),
        "the request is taken out of the agent's environment"
    );
    let log_meta = std::fs::metadata(&log).unwrap();
    assert_eq!(
        std::fs::read_to_string(acks.join(&token)).unwrap(),
        format!(
            "agy\n{}\n0 {} {}\n",
            log.display(),
            log_meta.dev(),
            log_meta.ino()
        ),
        "the real start owns the acknowledgement, and names its log, not the version call"
    );
    let mode = log_meta.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the log is owner-only");
    assert!(
        !acks
            .join(format!("{token}{}", shim::REFUSED_SUFFIX))
            .exists()
    );
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    let request = deck.workdir().join("request-0.json");
    std::fs::write(
        request.with_extension("tmp"),
        json!([{"hook": "pre-invocation.json"}]).to_string(),
    )
    .unwrap();
    std::fs::rename(request.with_extension("tmp"), &request).unwrap();
    assert!(
        common::wait_for_path(&deck.workdir().join("replayed-0"), Duration::from_secs(15)),
        "stand-in never replayed its first prompt hook:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(15), |grid| {
            grid.contains("Thinking") && grid.contains("Run the shell command:")
        }),
        "the resumed agent's first prompt hook drives its card:\n{}",
        deck.snapshot_grid()
    );
    let state = deck.workdir().join("state");
    journal::wait_for(&state, "the resumed conversation", |lines| {
        lines
            .iter()
            .find(|line| line["kind"] == "attempt_session" && line["session"] == ID)
            .cloned()
    });
}

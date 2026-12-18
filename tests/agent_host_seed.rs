#![cfg(unix)]

//! PRD #2662 M2: `dot-agent-deck agent-host-seed`, the child a root agent
//! host seeds an agent's home through, run as the real binary.

use std::io::Write as _;
use std::process::{Command, Stdio};

use spec::spec;

#[path = "../src/test_temp.rs"]
mod test_temp;

dot_agent_deck_test_harness::link!();

fn seed(request: &serde_json::Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .arg("agent-host-seed")
        .env("HOME", request["home"].as_str().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs agent-host-seed");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Scenario: run `dot-agent-deck agent-host-seed` with a seed request on its
/// stdin for an empty home, then for a home whose `.claude.json` is a FIFO.
/// The first writes the deck's hooks and Claude Code's onboarding, trust and
/// key approval; the second fails at once, naming the file, and writes
/// nothing through it.
#[spec("substrate/host/004")]
#[test]
fn host_004_the_seeding_child_seeds_the_home_and_refuses_a_fifo() {
    let dir = test_temp::tempdir().expect("a scratch dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let key = "sk-ant-dad-placeholder-0123456789abcdef0123";
    let request = serde_json::json!({
        "home": home,
        "cwd": "/deck/work",
        "exe": "/usr/local/bin/dot-agent-deck",
        "api_key": key,
    });
    let out = seed(&request);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let settings = std::fs::read_to_string(home.join(".claude/settings.json")).unwrap();
    assert!(
        settings.contains("/usr/local/bin/dot-agent-deck"),
        "{settings}"
    );
    let seeded: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join(".claude.json")).unwrap()).unwrap();
    assert_eq!(seeded["hasCompletedOnboarding"], true);
    assert_eq!(
        seeded["projects"]["/deck/work"]["hasTrustDialogAccepted"],
        true
    );
    assert_eq!(
        seeded["customApiKeyResponses"]["approved"][0],
        &key[key.len() - 20..]
    );

    let planted = dir.path().join("planted");
    std::fs::create_dir(&planted).unwrap();
    let fifo = planted.join(".claude.json");
    let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: `mkfifo(3)` on a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let started = std::time::Instant::now();
    let out = seed(&serde_json::json!({
        "home": planted,
        "cwd": "/deck/work",
        "exe": "/usr/local/bin/dot-agent-deck",
        "api_key": null,
    }));
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not a regular file"), "{stderr}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

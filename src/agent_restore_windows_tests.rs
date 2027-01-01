//! What a restore on Windows takes for proof that an agent is gone, and which
//! folders it starts an agent in without being asked (PRD #2828).

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use super::*;
use crate::platform::proc::{AgentProcessGroup, process_start_of};

/// A name the deck could have given a job, which no job has.
const NO_JOB: &str = r"Global\dot-agent-deck-agent-00000000000000000000000000000000";

fn marker() -> claim::Marker {
    claim::Marker {
        from: AttemptId::parse("r-gone/1").unwrap(),
        to: None,
        pane: None,
        launch_nonce: None,
        pid: None,
        pid_start: None,
        job: None,
        boot: crate::launch_records::this_boot(),
        sessions: vec!["s".into()],
        unknown: false,
        kind: None,
    }
}

fn gone(marker: &claim::Marker) -> bool {
    marker_gone_within(marker, &[], Duration::ZERO)
}

/// A start that failed: the job's name went as its processes were told to end,
/// and the first of them still writes.
#[test]
fn a_fence_stays_while_the_first_process_of_a_failed_start_runs() {
    let me = std::process::id();
    let mut fence = marker();
    fence.job = Some(NO_JOB.into());
    (fence.pid, fence.pid_start) = (Some(me), process_start_of(me));
    assert!(!gone(&fence));
    fence.pid_start = Some(1);
    assert!(gone(&fence), "another process that got its number");
}

/// An agent that could not be given a job that proves anything is not known to
/// be gone until the computer is started again.
#[test]
fn a_fence_without_a_job_lifts_once_the_computer_restarted() {
    let mut fence = marker();
    assert!(fence.boot.is_some(), "Windows says when it started");
    assert!(!gone(&fence));
    fence.boot = Some("an earlier start".into());
    assert!(gone(&fence));
    fence.boot = None;
    assert!(!gone(&fence), "one from before the deck wrote it down");
}

/// A running program in a job as an agent's, and the launch record of it.
fn running_agent(state: &Path, attempt: &AttemptId) -> (Child, AgentProcessGroup) {
    let child = Command::new("ping.exe")
        .args(["-n", "61", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let group = AgentProcessGroup::ready().adopting(Some(child.id()));
    let record: LaunchRecord = serde_json::from_value(serde_json::json!({
        "v": crate::launch_records::SCHEMA_VERSION,
        "work": "w-abcdefgh-0000000000000001",
        "attempt": attempt,
        "command": "claude", "shell": null, "agent_type": null,
        "cwd": "C:\\", "name": null, "role": null,
        "orchestration": null, "orchestration_id": null, "ts_ms": 1,
        "pid": child.id(), "pid_start": process_start_of(child.id()),
        "job": group.held_by().expect("the job has a name"),
    }))
    .unwrap();
    crate::launch_records::write(state, &record).unwrap();
    (child, group)
}

/// The journal's hourly tidying asks about each agent that was brought back, and
/// holds every reader of the journal up meanwhile. An agent that runs is the
/// usual case and is answered at once; a restore does wait for one that ends.
#[test]
fn tidying_the_journal_does_not_wait_for_a_running_agent() {
    let state = crate::test_temp::tempdir().unwrap();
    let attempt = AttemptId::parse("r-back/1").unwrap();
    let (mut child, group) = running_agent(state.path(), &attempt);
    let is_gone = successor_gone_check(state.path());
    let asked = Instant::now();
    for _ in 0..4 {
        assert!(!is_gone(&attempt));
    }
    let took = asked.elapsed();
    assert!(took < ENDING_FOR, "it waited: {took:?}");
    drop(group);
    child.wait().unwrap();
    assert!(is_gone(&attempt));
}

/// No job outlives a start of the computer, so a job of the recorded name after
/// one is somebody else's, made since: another account can make it with an
/// access list that keeps the deck out (audit N2, PRD #2828). A changed boot
/// says the agent is gone before its job is asked about.
#[test]
fn a_job_of_the_same_name_after_a_restart_keeps_no_agent_out() {
    let state = crate::test_temp::tempdir().unwrap();
    let attempt = AttemptId::parse("r-again/1").unwrap();
    let (mut child, group) = running_agent(state.path(), &attempt);
    let mut record = crate::launch_records::read_to_restore(state.path())
        .unwrap()
        .records
        .remove(0);
    let not_now = |_: u32| -> crate::platform::proc::ProcessProbe {
        unreachable!("the job answers on Windows")
    };
    record.boot = crate::launch_records::this_boot();
    assert_eq!(
        crate::launch_records::process_gone_with(&record, not_now),
        Err(ProcessNotGone::StillRunning),
        "the same start of the computer"
    );
    record.boot = Some("an earlier start".into());
    assert_eq!(
        crate::launch_records::process_gone_with(&record, not_now),
        Ok(())
    );

    let mut fence = marker();
    fence.job.clone_from(&record.job);
    (fence.pid, fence.pid_start) = (record.pid, record.pid_start);
    assert!(!gone(&fence), "the same start of the computer");
    fence.boot = Some("an earlier start".into());
    assert!(gone(&fence));

    drop(group);
    child.kill().unwrap();
    child.wait().unwrap();
}

/// The deck starts nothing by itself where another account of the computer can
/// put something to run. The same folder is fine for a person's restore.
#[test]
fn a_folder_others_can_change_keeps_the_decks_own_restore_out() {
    let root = crate::test_temp::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let cwd = project.to_str().unwrap();
    assert_eq!(folder_refusal(cwd, None, false), None, "under the profile");

    let grant = |rights: &str| {
        let icacls = crate::platform::exe_lookup::system_program("icacls.exe").unwrap();
        let set = Command::new(icacls)
            .arg(&project)
            .args(["/grant:r", &format!("*S-1-5-11:(OI)(CI){rights}")])
            .output()
            .unwrap();
        assert!(set.status.success(), "{set:?}");
    };
    grant("RX");
    assert_eq!(folder_refusal(cwd, None, false), None, "others may read it");
    grant("M");
    assert_eq!(
        folder_refusal(cwd, None, false),
        Some(RestoreReason::FolderOpen)
    );
    let dir = verified_folder(cwd, None).expect("a person may start an agent there");
    let who = folder_open_to_others(&dir).unwrap();
    assert!(who.contains(r"\project` can be changed by"), "{who}");
    assert!(who.contains("S-1-5-11"), "{who}");
    assert!(who.contains("under Security"), "{who}");
}

/// PRD #2828: a folder on the network is refused as one, for a person's restore
/// as for the deck's own. The path leads back to a folder of this computer.
#[test]
fn a_folder_on_the_network_is_refused_as_one() {
    let root = crate::test_temp::tempdir().unwrap();
    let local = std::fs::canonicalize(root.path()).unwrap();
    let local = local.display().to_string();
    let (drive, rest) = local.trim_start_matches(r"\\?\").split_once(':').unwrap();
    let share = format!(r"\\localhost\{drive}${rest}");
    assert_eq!(
        verified_folder(&share, None).err(),
        Some(RestoreRefusal::FolderOnNetwork)
    );
    assert_eq!(
        folder_refusal(&share, None, false),
        Some(RestoreReason::FolderOnNetwork)
    );
    for of_a_team in [true, false] {
        assert_eq!(
            folder_nobody_restores_in(&share, of_a_team),
            Some(RestoreReason::FolderOnNetwork)
        );
    }
}

/// Issue #3108: Codex's own sandbox gives a made-up identifier Modify on the
/// folder it works in and records it in its home. No account has it, so the
/// deck still brings the agent back; the same entry without the record, or with
/// another account's beside it, keeps the restore out as before.
#[test]
fn codexs_own_sandbox_does_not_keep_the_decks_own_restore_out() {
    const SANDBOX: &str = "S-1-5-21-2391346014-4142345832-1157225024-1054383913";
    let root = crate::test_temp::tempdir().unwrap();
    let (project, home) = (root.path().join("project"), root.path().join("codex"));
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&home).unwrap();
    let cwd = project.to_str().unwrap();
    // `icacls` refuses an identifier that names no account; .NET stores it.
    let grant = |sid: &str| {
        let powershell =
            crate::platform::exe_lookup::system_program(r"WindowsPowerShell\v1.0\powershell.exe")
                .unwrap();
        let script = format!(
            "$ErrorActionPreference='Stop'; $d=[IO.DirectoryInfo]$env:DECK_TEST_FOLDER; \
             $s=$d.GetAccessControl('Access'); $s.AddAccessRule((New-Object \
             Security.AccessControl.FileSystemAccessRule([Security.Principal.SecurityIdentifier]\
             '{sid}','Modify','ContainerInherit,ObjectInherit','None','Allow'))); \
             $d.SetAccessControl($s)"
        );
        let set = Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("DECK_TEST_FOLDER", &project)
            .output()
            .unwrap();
        assert!(set.status.success(), "{set:?}");
    };
    let before = std::env::var_os("CODEX_HOME");
    // SAFETY: nextest runs each test in a process of its own, and the other
    // tests of this file pass whichever home is set.
    unsafe { std::env::set_var("CODEX_HOME", &home) };

    assert_eq!(folder_refusal(cwd, None, false), None, "the premise");
    grant(SANDBOX);
    let unrecorded = folder_refusal(cwd, None, false);
    let folder = std::fs::canonicalize(&project).unwrap();
    let key = folder.to_str().unwrap().trim_start_matches(r"\\?\");
    let key = key.replace('\\', "/").to_ascii_lowercase();
    let record = serde_json::json!({
        "workspace": "S-1-5-21-1-2-3-4",
        "readonly": "S-1-5-21-5-6-7-8",
        "workspace_by_cwd": { key: SANDBOX },
    });
    std::fs::write(home.join("cap_sid"), record.to_string()).unwrap();
    let recorded = folder_refusal(cwd, None, false);
    grant("S-1-5-11");
    let and_others = folder_refusal(cwd, None, false);

    // SAFETY: as above.
    unsafe {
        match before {
            Some(home) => std::env::set_var("CODEX_HOME", home),
            None => std::env::remove_var("CODEX_HOME"),
        }
    }
    assert_eq!(unrecorded, Some(RestoreReason::FolderOpen), "no record");
    // In a domain the entry stays refused, record or not.
    let in_a_domain = !crate::platform::fsperm::knows_every_account();
    assert_eq!(
        recorded,
        in_a_domain.then_some(RestoreReason::FolderOpen),
        "Codex's own sandbox"
    );
    assert_eq!(and_others, Some(RestoreReason::FolderOpen), "others too");
}

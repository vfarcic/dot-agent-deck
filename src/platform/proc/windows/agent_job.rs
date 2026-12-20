//! The name of an agent's job, by which a later daemon tells whether anything
//! of that agent still runs (PRD #2828).
//!
//! An agent's processes end with the last handle to its job
//! ([`super::AgentProcessGroup`]), and the name goes with that handle too. So
//! the job can be asked for by name: there is none once the processes were told
//! to end, whatever ended the daemon. The launch record keeps the name
//! ([`crate::launch_records::LaunchRecord::job`]), and only of a job that does
//! end its processes and holds the whole tree.
//!
//! The name is in `Global\`, because two daemons can run in different sessions
//! (one started at sign-in, one over ssh), and a name of one session reads as
//! missing in the other.

use std::io;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::{JOB_OBJECT_QUERY, JOB_OBJECT_TERMINATE};
use windows_sys::Win32::System::Threading::{
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use super::{OwnedHandle, TEARDOWN_EXIT_CODE, children_of, creation_time, open_process};
use crate::platform::fsperm;

const PREFIX: &str = r"Global\dot-agent-deck-agent-";

/// How often a job that is not empty yet is asked again.
const POLL: Duration = Duration::from_millis(25);

/// What is left of an agent's processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// None of them runs.
    Gone,
    /// At least one runs.
    Running,
    /// Windows did not say.
    Unknown,
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Whether `name` is one [`create`] gives.
fn is_ours(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|nonce| {
        nonce.len() == 32
            && nonce
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// Make a job with a name nobody else has, for this account alone.
pub(super) fn create() -> io::Result<(OwnedHandle, String)> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{PREFIX}{nonce}");
    let sid = crate::platform::paths::current_user_sid()?;
    let descriptor = fsperm::security_descriptor_from_sddl(&format!("O:{sid}D:P(A;;GA;;;{sid})"))?;
    let attributes = descriptor.security_attributes();
    let wide = wide(&name);
    // SAFETY: the attributes point at `descriptor`, which outlives the call,
    // and `wide` is NUL-terminated. Both the handle and the error are read
    // before anything else is called.
    let (job, existed) = unsafe {
        let job = CreateJobObjectW(&attributes, wide.as_ptr());
        (job, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = OwnedHandle(job);
    if existed {
        return Err(io::Error::other("another job has that name"));
    }
    Ok((job, name))
}

/// Whether each process `pid` has started is in `job`. `false` when that
/// cannot be told.
///
/// A process joins its job after it was started, so what it started before
/// that is outside. Asked right after the joining, this sees such a process
/// unless it ended already, having started another one in its turn.
pub(super) fn holds_children_of(job: &OwnedHandle, pid: u32) -> bool {
    children_of(pid).is_some_and(|children| {
        children.into_iter().all(|(child, started)| {
            match open_process(child, PROCESS_QUERY_LIMITED_INFORMATION) {
                // It ended meanwhile.
                Ok(None) => true,
                Ok(Some(process)) => {
                    creation_time(child) != Some(started) || in_job(process.0, job.0)
                }
                Err(_) => false,
            }
        })
    })
}

fn in_job(process: HANDLE, job: HANDLE) -> bool {
    let mut inside = 0;
    // SAFETY: both handles are open, and `inside` is written by the call.
    unsafe { IsProcessInJob(process, job, &mut inside) != 0 && inside != 0 }
}

/// Open the job `name`, or `None` when there is none.
fn open(name: &str, access: u32) -> io::Result<Option<OwnedHandle>> {
    let wide = wide(name);
    // SAFETY: `wide` is NUL-terminated; the handle is not inheritable.
    let job = unsafe { OpenJobObjectW(access, 0, wide.as_ptr()) };
    if !job.is_null() {
        return Ok(Some(OwnedHandle(job)));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
        Ok(None)
    } else {
        Err(error)
    }
}

/// How many processes run in `job`, those in a job nested in it included.
fn running_in(job: &OwnedHandle) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: `job` is open, and the struct is passed with its own size.
    let read = unsafe {
        QueryInformationJobObject(
            job.0,
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses)
}

/// Whether the process `pid`, started at `started`, runs. One that cannot be
/// opened is taken for another one that got its number: the deck may open the
/// agents of its own account.
fn runs(pid: u32, started: u64) -> bool {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let Ok(Some(process)) = open_process(pid, access) else {
        return false;
    };
    // SAFETY: `process` is open with the right to wait on it.
    creation_time(pid) == Some(started)
        && unsafe { WaitForSingleObject(process.0, 0) } == WAIT_TIMEOUT
}

/// What is left of the agent whose job is `name` and whose first process is
/// `first` (its pid and when it started).
///
/// No job of that name says that its processes were told to end, which is not
/// that they did: one may still finish what it was writing. So the first
/// process has to be gone as well. A daemon that is ending closes its handles
/// one after another, so this waits for at most `bound` before it answers
/// [`JobState::Running`].
pub fn job_state(name: &str, first: Option<(u32, u64)>, bound: Duration) -> JobState {
    if !is_ours(name) {
        return JobState::Unknown;
    }
    let deadline = Instant::now() + bound;
    loop {
        let running = open(name, JOB_OBJECT_QUERY).and_then(|job| match job {
            Some(job) => running_in(&job).map(|count| count > 0),
            None => Ok(false),
        });
        match running {
            Ok(false) if !first.is_some_and(|(pid, started)| runs(pid, started)) => {
                return JobState::Gone;
            }
            Ok(_) if Instant::now() >= deadline => return JobState::Running,
            Ok(_) => std::thread::sleep(POLL),
            Err(error) => {
                tracing::warn!(%error, "cannot tell whether an agent's processes are gone");
                return JobState::Unknown;
            }
        }
    }
}

/// End every process in the job `name`, and answer whether none of them, nor
/// `first`, runs any more within `bound`.
pub fn end_job(name: &str, first: Option<(u32, u64)>, bound: Duration) -> bool {
    if !is_ours(name) {
        return false;
    }
    match open(name, JOB_OBJECT_TERMINATE) {
        // SAFETY: the job is open with the right to end it.
        Ok(Some(job)) if unsafe { TerminateJobObject(job.0, TEARDOWN_EXIT_CODE) } == 0 => {
            let error = io::Error::last_os_error();
            tracing::warn!(%error, "cannot end an agent's processes");
            return false;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "cannot open an agent's job to end it");
            return false;
        }
    }
    job_state(name, first, bound) == JobState::Gone
}

#[cfg(test)]
mod tests {
    use super::super::{AgentProcessGroup, WrapJob, end_with_last_handle};
    use super::*;
    use std::process::{Child, Command, Stdio};

    const NOW: Duration = Duration::ZERO;
    const SOON: Duration = Duration::from_secs(10);

    /// A process that runs for half a minute.
    fn waits() -> Child {
        Command::new("ping.exe")
            .args(["-n", "31", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("start ping")
    }

    fn identity(child: &Child) -> (u32, u64) {
        (child.id(), creation_time(child.id()).expect("it runs"))
    }

    #[test]
    fn an_agent_is_gone_once_its_daemon_let_go_of_the_job() {
        let mut child = waits();
        let first = identity(&child);
        let group = AgentProcessGroup::adopt(Some(child.id()));
        let name = group.held_by().expect("the job has a name").to_string();
        assert_eq!(job_state(&name, Some(first), NOW), JobState::Running);

        drop(group);
        assert_eq!(job_state(&name, Some(first), SOON), JobState::Gone);
        child.wait().unwrap();
    }

    #[test]
    fn ending_the_job_leaves_nothing_of_the_agent() {
        let mut child = waits();
        let first = identity(&child);
        let group = AgentProcessGroup::adopt(Some(child.id()));
        let name = group.held_by().expect("the job has a name").to_string();
        assert!(end_job(&name, Some(first), SOON));
        child.wait().unwrap();
    }

    /// The daemon let go, but its agent's first process is still there: a
    /// process told to end may be writing for a moment.
    #[test]
    fn a_first_process_that_still_runs_is_not_gone() {
        let mut outside = waits();
        let first = identity(&outside);
        let name = format!("{PREFIX}{}", "0".repeat(32));
        assert_eq!(job_state(&name, Some(first), NOW), JobState::Running);
        let (pid, started) = first;
        assert_eq!(
            job_state(&name, Some((pid, started + 1)), NOW),
            JobState::Gone,
            "another process that got its number"
        );
        outside.kill().unwrap();
        outside.wait().unwrap();
        assert_eq!(job_state(&name, Some(first), NOW), JobState::Gone);
    }

    /// `wrap` puts itself and its agent in a job of its own inside the pane's.
    #[test]
    fn a_process_in_a_nested_job_counts() {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let mut child = waits();
        let group = AgentProcessGroup::adopt(Some(child.id()));
        let name = group.held_by().expect("the job has a name").to_string();
        // SAFETY: an unnamed job with the default descriptor.
        let inner = OwnedHandle(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
        end_with_last_handle(&inner, 0).unwrap();
        let process = open_process(
            child.id(),
            windows_sys::Win32::System::Threading::PROCESS_SET_QUOTA
                | windows_sys::Win32::System::Threading::PROCESS_TERMINATE,
        )
        .unwrap()
        .unwrap();
        // SAFETY: both handles are open.
        assert_ne!(
            unsafe { AssignProcessToJobObject(inner.0, process.0) },
            0,
            "{}",
            io::Error::last_os_error()
        );
        let inner = WrapJob(inner);
        assert_eq!(job_state(&name, None, NOW), JobState::Running);
        drop(inner);
        child.wait().unwrap();
        assert_eq!(job_state(&name, None, SOON), JobState::Gone);
    }

    /// What an agent started before it was in its job outlives the daemon, so
    /// such a job proves nothing and its name is not kept.
    #[test]
    fn a_job_that_missed_a_child_gives_no_name() {
        let mut parent = Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 31 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let deadline = Instant::now() + SOON;
        while children_of(parent.id()).is_none_or(|children| children.is_empty()) {
            assert!(Instant::now() < deadline, "cmd started nothing");
            std::thread::sleep(POLL);
        }
        let children = children_of(parent.id()).unwrap();
        let group = AgentProcessGroup::adopt(Some(parent.id()));
        assert_eq!(group.held_by(), None);
        drop(group);
        for (child, _) in children {
            let _ = super::super::force_kill_pid(child);
        }
        parent.wait().unwrap();
    }

    /// Without a job, or in one that does not end with the daemon, an agent can
    /// outlive it. Such a group gives no name, so the launch record has none.
    #[test]
    fn a_group_that_may_outlive_the_daemon_gives_no_name() {
        let no_job = AgentProcessGroup::adopt(None);
        assert!(no_job.job.is_none());
        assert_eq!(no_job.held_by(), None);

        let mut child = waits();
        let refused = AgentProcessGroup::adopt_into(
            Some(child.id()),
            Some(|_| Err(io::Error::other("no limit for this job"))),
        );
        assert!(refused.job.is_some(), "a pane's close still ends its tree");
        assert_eq!(refused.held_by(), None);
        drop(refused);
        assert!(
            child.try_wait().unwrap().is_none(),
            "it outlived the handle"
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_name_the_deck_did_not_give_says_nothing() {
        for name in ["", "Global\\other", &format!("{PREFIX}zz")] {
            assert_eq!(job_state(name, None, NOW), JobState::Unknown, "{name:?}");
            assert!(!end_job(name, None, NOW), "{name:?}");
        }
    }
}

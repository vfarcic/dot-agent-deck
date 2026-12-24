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
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation, OpenJobObjectW,
    QueryInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::{JOB_OBJECT_QUERY, JOB_OBJECT_TERMINATE};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, WaitForSingleObject,
};

use super::{
    OwnedHandle, STILL_ACTIVE, TEARDOWN_EXIT_CODE, children_of, creation_time, open_process,
};
use crate::platform::{fsperm, paths};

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
    let sid = paths::current_user_sid()?;
    // As on the deck's pipes: an elevated deck's job has a label that keeps the
    // same user's ordinary programs from ending its agents.
    let elevated = fsperm::runs_elevated()?;
    let descriptor = fsperm::security_descriptor_from_sddl(&fsperm::own_sddl(&sid, elevated))?;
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

/// Put what `pid` started before it was in `job` into the job as well, and what
/// those started. Whether each of them is in it now; `false` too when that
/// cannot be told.
///
/// A process in a job starts others in it, so this comes to an end. Asked right
/// after `pid` joined, it misses a process only when the one that started it
/// has ended already. The caller holds `pid` open.
pub(super) fn take_in_children_of(job: &OwnedHandle, pid: u32) -> bool {
    take_in(job, pid, children_of)
}

/// [`take_in_children_of`], with `children_of` to list a process's children.
///
/// The job ends whatever is in it, so no other program may get in by the
/// number of one that ended. Windows gives a number out again only once
/// nobody holds the process open, so each one stays open here until all are
/// in, and its children are its own whenever they are asked for. One that was
/// listed can end before it is opened, and what was opened then started at
/// another time.
fn take_in(
    job: &OwnedHandle,
    pid: u32,
    mut children_of: impl FnMut(u32) -> Option<Vec<(u32, u64)>>,
) -> bool {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE;
    let mut joined = vec![pid];
    let mut held = Vec::new();
    while let Some(parent) = joined.pop() {
        let Some(children) = children_of(parent) else {
            return false;
        };
        for (child, started) in children {
            let process = match open_process(child, access) {
                // It ended meanwhile.
                Ok(None) => continue,
                Ok(Some(process)) => process,
                Err(_) => return false,
            };
            if creation_time(child) != Some(started) || in_job(process.0, job.0) {
                continue;
            }
            // SAFETY: both handles are open, the process with the rights that
            // joining a job asks for.
            if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
                return false;
            }
            joined.push(child);
            held.push(process);
        }
    }
    true
}

fn in_job(process: HANDLE, job: HANDLE) -> bool {
    let mut inside = 0;
    // SAFETY: both handles are open, and `inside` is written by the call.
    unsafe { IsProcessInJob(process, job, &mut inside) != 0 && inside != 0 }
}

/// Open the job `name`, or `None` when there is none. Every account can see the
/// names that are in use, and take one that became free. So a job of another
/// account's says that ours is gone.
fn open(name: &str, access: u32) -> io::Result<Option<OwnedHandle>> {
    let wide = wide(name);
    // SAFETY: `wide` is NUL-terminated; the handle is not inheritable.
    let job = unsafe { OpenJobObjectW(access | READ_CONTROL, 0, wide.as_ptr()) };
    if !job.is_null() {
        let job = OwnedHandle(job);
        let ours = paths::current_user_sid()?;
        return Ok((fsperm::object_owner_sid(job.0)? == ours).then_some(job));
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

/// Whether the process `pid`, started at `started`, runs.
///
/// Windows reuses numbers, so the start time is read first, with the one right
/// every account's process grants: another start time says the agent's process
/// is gone, even where the deck may not wait on the process that has the number
/// now, such as a service's (review A, PRD #2828). The same start time is the
/// agent's own process, which is gone only once it is signalled: its exit code
/// is set as soon as it starts to end, while a thread of it may still finish a
/// write. Where the deck may not wait on it, as on one that runs as
/// administrator, the exit code still tells a process that runs; one that has
/// started to end is an error then, since the deck cannot see it finish.
fn runs(pid: u32, started: u64) -> io::Result<bool> {
    let Some(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)? else {
        return Ok(false);
    };
    // The open handle keeps the number on this process, so the start time read
    // through the number, and a second open, are this process's.
    let Some(now) = creation_time(pid) else {
        return Err(io::Error::other("cannot read when the process started"));
    };
    if now != started {
        return Ok(false);
    }
    match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        // SAFETY: `waitable` is open with the right to wait on it.
        Ok(Some(waitable)) => Ok(unsafe { WaitForSingleObject(waitable.0, 0) } == WAIT_TIMEOUT),
        Ok(None) => Ok(false),
        Err(denied) => {
            let mut code = 0;
            // SAFETY: `process` is open with query rights, and `code` outlives
            // the call.
            if unsafe { GetExitCodeProcess(process.0, &mut code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // A process that ended with the code `STILL_ACTIVE` reads as
            // running, which keeps the agent out rather than letting it in
            // twice.
            if code == STILL_ACTIVE {
                Ok(true)
            } else {
                Err(denied)
            }
        }
    }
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
        let running = open(name, JOB_OBJECT_QUERY).and_then(|job| {
            let in_job = job.map_or(Ok(0), |job| running_in(&job))?;
            Ok(in_job > 0 || first.map_or(Ok(false), |(pid, started)| runs(pid, started))?)
        });
        match running {
            Ok(false) => return JobState::Gone,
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
        let mut child = waits();
        let group = AgentProcessGroup::adopt(Some(child.id()));
        let name = group.held_by().expect("the job has a name").to_string();
        // SAFETY: an unnamed job with the default descriptor.
        let inner = OwnedHandle(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
        end_with_last_handle(&inner, 0).unwrap();
        let process = open_process(child.id(), PROCESS_SET_QUOTA | PROCESS_TERMINATE)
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

    /// A busy computer lets the agent start others before it is put in its job.
    /// They are put in too, so the job still proves that all of it is gone.
    #[test]
    fn what_the_agent_had_started_already_is_in_its_job() {
        let mut parent = Command::new("cmd.exe")
            // No quotes: Rust escapes them as `\"`, which cmd.exe does not read.
            .args([
                "/d",
                "/c",
                "cmd",
                "/d",
                "/c",
                "ping",
                "-n",
                "31",
                "127.0.0.1",
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let started_by = |pid| {
            let deadline = Instant::now() + SOON;
            loop {
                match children_of(pid).unwrap_or_default().first() {
                    Some(&child) => return child,
                    None => assert!(Instant::now() < deadline, "{pid} started nothing"),
                }
                std::thread::sleep(POLL);
            }
        };
        let inner = started_by(parent.id());
        let ping = started_by(inner.0);
        let group = AgentProcessGroup::ready().adopting(Some(parent.id()));
        let name = group.held_by().expect("it holds them all").to_string();
        assert_eq!(job_state(&name, None, NOW), JobState::Running);
        drop(group);
        for left in [inner, ping] {
            assert_eq!(job_state(&name, Some(left), SOON), JobState::Gone);
        }
        parent.wait().unwrap();
    }

    /// A pseudoconsole's side for programs, which counts the starts it is asked
    /// for.
    struct Slave {
        slave: Box<dyn portable_pty::SlavePty + Send>,
        /// It refuses the first so many.
        refuses: u32,
        /// It hands a program over only once that has ended, as a computer busy
        /// enough would.
        late: bool,
        asked: std::cell::Cell<u32>,
    }

    impl portable_pty::SlavePty for Slave {
        fn spawn_command(
            &self,
            cmd: portable_pty::CommandBuilder,
        ) -> anyhow::Result<Box<dyn portable_pty::Child + Send + Sync>> {
            self.asked.set(self.asked.get() + 1);
            if self.asked.get() <= self.refuses {
                anyhow::bail!("not in this job");
            }
            let mut child = self.slave.spawn_command(cmd)?;
            let deadline = Instant::now() + SOON;
            while self.late && child.try_wait()?.is_none() {
                assert!(Instant::now() < deadline, "the program does not end");
                std::thread::sleep(POLL);
            }
            Ok(child)
        }
    }

    /// The console to keep while its program runs, and [`Slave`] on it.
    fn pane(refuses: u32, late: bool) -> (Box<dyn portable_pty::MasterPty + Send>, Slave) {
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        let slave = Slave {
            slave: pair.slave,
            refuses,
            late,
            asked: std::cell::Cell::new(0),
        };
        (pair.master, slave)
    }

    fn command(argv: &[&str]) -> portable_pty::CommandBuilder {
        let mut command = portable_pty::CommandBuilder::new(argv[0]);
        command.args(&argv[1..]);
        command
    }

    /// An agent that starts a helper and ends before the deck gets to run again
    /// leaves nothing that connects the helper to it. The helper is in the job
    /// all the same, since the agent was from its first moment, and ends with it.
    #[test]
    fn a_helper_of_an_agent_that_ended_at_once_is_in_its_job() {
        let (_console, slave) = pane(0, true);
        let argv = "cmd.exe /d /c start /b ping.exe -n 31 127.0.0.1";
        let argv: Vec<&str> = argv.split(' ').collect();
        let (_, group) = AgentProcessGroup::ready()
            .start(&slave, command(&argv))
            .unwrap();
        assert_eq!(slave.asked.get(), 1);
        let name = group.held_by().expect("it holds them all").to_string();
        assert_eq!(job_state(&name, None, NOW), JobState::Running);
        drop(group);
        assert_eq!(job_state(&name, None, SOON), JobState::Gone);
    }

    /// Refused inside its job, an agent starts all the same, and its group no
    /// longer promises that the job holds all of it. The agent still runs when
    /// it is put in the job, so the group has one, whose name is what the
    /// promise would be.
    #[test]
    fn an_agent_refused_inside_its_job_starts_without_the_promise() {
        let (_console, slave) = pane(1, false);
        let (mut child, group) = AgentProcessGroup::ready()
            .start(&slave, command(&["ping.exe", "-n", "31", "127.0.0.1"]))
            .unwrap();
        let (in_a_job, held_by) = (group.job.is_some(), group.held_by().map(str::to_string));
        let runs = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(slave.asked.get(), 2);
        assert!(runs, "it ended by itself");
        assert!(in_a_job);
        assert_eq!(held_by, None);
    }

    /// A program that is not there is not the job's fault: it is tried once,
    /// and the group's caller gets that error.
    #[test]
    fn a_missing_program_is_tried_once() {
        let (_console, slave) = pane(0, false);
        let missing = r"C:\dot-agent-deck-no-such-folder\agent.exe";
        let Err(error) = AgentProcessGroup::ready().start(&slave, command(&[missing])) else {
            panic!("{missing} started");
        };
        assert_eq!(slave.asked.get(), 1, "{error}");
        assert!(error.to_string().contains("CreateProcessW"), "{error}");
    }

    /// A process that was put in the job can end before its children are asked
    /// for. Its number stays its own until then, so they are not another
    /// program's.
    #[test]
    fn a_process_taken_in_keeps_its_number_until_its_children_are_asked_for() {
        let (job, _name) = create().unwrap();
        let mut running = vec![waits(), waits()];
        let mut started: Vec<_> = running.iter().map(identity).collect();
        let this = std::process::id();
        let mut asked = Vec::new();
        let whole = take_in(&job, this, |pid| {
            if pid == this {
                return Some(started.clone());
            }
            // Nobody but the walk holds them after this.
            for mut child in running.drain(..) {
                child.kill().unwrap();
                child.wait().unwrap();
            }
            asked.push((pid, creation_time(pid).unwrap_or_default()));
            Some(Vec::new())
        });
        assert!(whole);
        started.sort_unstable();
        asked.sort_unstable();
        assert_eq!(asked, started);
    }

    /// The name became free, and somebody else took it.
    #[test]
    fn a_job_of_another_account_is_not_the_agents() {
        let name = format!("{PREFIX}{}", "1".repeat(32));
        let sid = paths::current_user_sid().unwrap();
        let wide = wide(&name);
        // Owned by the Administrators group, which an elevated program may set.
        if !fsperm::runs_elevated().unwrap() {
            return;
        }
        let descriptor =
            fsperm::security_descriptor_from_sddl(&format!("O:BAD:P(A;;GA;;;{sid})")).unwrap();
        // SAFETY: as in `create`.
        let job = unsafe { CreateJobObjectW(&descriptor.security_attributes(), wide.as_ptr()) };
        assert!(!job.is_null(), "{}", io::Error::last_os_error());
        let job = OwnedHandle(job);
        let mut child = waits();
        let process = open_process(child.id(), PROCESS_SET_QUOTA | PROCESS_TERMINATE);
        // SAFETY: both handles are open.
        let joined = unsafe { AssignProcessToJobObject(job.0, process.unwrap().unwrap().0) };
        assert_ne!(joined, 0, "{}", io::Error::last_os_error());
        assert_eq!(job_state(&name, None, NOW), JobState::Gone);
        assert!(end_job(&name, None, NOW), "nothing of ours is left");
        assert!(child.try_wait().unwrap().is_none(), "theirs was left alone");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Give `child`'s process the access list `sddl`, and drop this test
    /// process's privileges, with which an administrator can open any process.
    /// Each test has a process of its own, so no other one misses them.
    fn restrict(child: &Child, sddl: &str) {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
            TOKEN_ADJUST_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let list = fsperm::security_descriptor_from_sddl(sddl).unwrap();
        let mut token = std::ptr::null_mut();
        // SAFETY: `child` holds its process open with every right, `list`
        // outlives the calls, and `token` is written by the second one.
        unsafe {
            let set = SetKernelObjectSecurity(
                child.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                list.security_attributes().lpSecurityDescriptor,
            );
            assert_ne!(set, 0, "{}", io::Error::last_os_error());
            let opened = OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token);
            assert_ne!(opened, 0, "{}", io::Error::last_os_error());
            let token = OwnedHandle(token);
            let none = std::ptr::null_mut();
            let dropped =
                AdjustTokenPrivileges(token.0, 1, std::ptr::null(), 0, none, std::ptr::null_mut());
            assert_ne!(dropped, 0, "{}", io::Error::last_os_error());
        }
    }

    /// A process the deck may not look at is not called gone.
    #[test]
    fn a_first_process_that_cannot_be_opened_is_unknown() {
        let mut child = waits();
        let first = identity(&child);
        restrict(&child, "D:P");
        let name = format!("{PREFIX}{}", "2".repeat(32));
        assert_eq!(job_state(&name, Some(first), NOW), JobState::Unknown);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Windows reuses process numbers, and the one that has the agent's first
    /// process's number now may be a service's, which the deck may read but not
    /// wait on. Another start time says that the agent's process is gone; the
    /// same one, with the process running, that it runs (review A, PRD #2828).
    /// Once it has ended the deck cannot see it finish without waiting on it,
    /// so it cannot tell.
    #[test]
    fn a_first_process_the_deck_may_only_read_is_told_by_its_start() {
        let mut child = waits();
        let (pid, started) = identity(&child);
        let me = paths::current_user_sid().unwrap();
        restrict(&child, &format!("D:P(A;;0x1000;;;{me})"));
        let name = format!("{PREFIX}{}", "3".repeat(32));
        assert_eq!(
            job_state(&name, Some((pid, started + 1)), NOW),
            JobState::Gone,
            "another process got its number"
        );
        assert_eq!(
            job_state(&name, Some((pid, started)), NOW),
            JobState::Running
        );
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(
            job_state(&name, Some((pid, started)), NOW),
            JobState::Unknown
        );
    }

    /// As its pipes: an elevated deck's job is out of reach of the same user's
    /// ordinary programs.
    #[test]
    fn an_elevated_decks_job_has_a_high_integrity_label() {
        let (job, _) = create().unwrap();
        // Windows may add `AI`, which says the list was inherited in part.
        let label = fsperm::object_label(job.0).unwrap();
        let label = label.map(|label| label.replace("S:AI(", "S:("));
        assert_eq!(
            label.as_deref(),
            fsperm::runs_elevated()
                .unwrap()
                .then_some("S:(ML;;NWNRNX;;;HI)")
        );
    }

    /// Without a job, or in one that does not end with the daemon, an agent can
    /// outlive it. Such a group gives no name, so the launch record has none.
    #[test]
    fn a_group_that_may_outlive_the_daemon_gives_no_name() {
        let no_job = AgentProcessGroup::adopt(None);
        assert!(no_job.job.is_none());
        assert_eq!(no_job.held_by(), None);

        let mut child = waits();
        let refused =
            AgentProcessGroup::ready_with(Some(|_| Err(io::Error::other("no limit for this job"))))
                .adopting(Some(child.id()));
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

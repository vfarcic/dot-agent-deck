//! PRD #2662 M2: the actor's process list, for `PROCS`. Read from `/proc`,
//! which gVisor serves; the daemon uses it from M4 on to answer "is a
//! command still running?" for a remote pane. Empty where there is no
//! `/proc`.

use crate::agent_link::frame::{HostUse, ProcInfo};

/// Every process `/proc` lists.
pub fn list() -> Vec<ProcInfo> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut procs: Vec<ProcInfo> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            parse_stat(&stat)
        })
        .collect();
    procs.sort_by_key(|p| p.pid);
    procs
}

/// In an `e2e` build, in the host's state directory: a [`HostUse`] in JSON,
/// answered instead of the machine's own while the file exists.
pub const E2E_USE_FILE: &str = "e2e-use.json";

/// PRD #2662 M9i: what the sandbox uses now; `None` where `/proc` does not
/// say. `state` is the host's state directory.
pub fn usage(state: &std::path::Path) -> Option<HostUse> {
    #[cfg(feature = "e2e")]
    if let Ok(scripted) = std::fs::read(state.join(E2E_USE_FILE)) {
        return serde_json::from_slice(&scripted).ok();
    }
    let _ = state;
    let read = |file: &str| std::fs::read_to_string(file).ok();
    parse_usage(&read("/proc/meminfo")?, &read("/proc/stat")?)
}

/// [`usage`], from the two files' text. The processes' own times are not
/// summed: those of one that ended are in the total alone.
fn parse_usage(meminfo: &str, stat: &str) -> Option<HostUse> {
    let bytes = |name: &str| {
        let line = meminfo.lines().find_map(|l| l.strip_prefix(name))?;
        let kib = line.strip_prefix(':')?.trim().strip_suffix("kB")?.trim();
        kib.parse::<u64>().ok()?.checked_mul(1024)
    };
    let total = bytes("MemTotal")?;
    // Files in the memory's own file system cannot be given back; the rest of
    // the cache can.
    let given_back = bytes("Cached")?.saturating_sub(bytes("Shmem").unwrap_or(0));
    let free = bytes("MemFree")?.saturating_add(given_back);
    let times = stat.lines().next()?.strip_prefix("cpu ")?;
    let times = times.split_whitespace().map(str::parse::<u64>);
    // user, nice and system.
    let worked = times.take(3).collect::<Result<Vec<_>, _>>().ok()?;
    Some(HostUse {
        memory: total.saturating_sub(free),
        cpu_ticks: worked.into_iter().fold(0, u64::saturating_add),
    })
}

/// PRD #2662 M4 (review A5-2): when process `pid` started, in the unit of
/// [`ProcInfo::start_ticks`] (`/proc/<pid>/stat`'s `starttime`); `None` when
/// it is gone or there is no `/proc`, as on macOS, whose own start times
/// are in another unit and are never compared with a table's.
pub fn start_ticks_of(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        crate::platform::proc::process_start_of(pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// What `read` finds in `/proc`, read as `agent_uid` when the host runs as
/// root with one, on a thread of its own: the agent's processes are its own,
/// and root in an actor may not read another user's without
/// `CAP_SYS_PTRACE`. `None` when the agent's uid could not be taken.
pub(super) fn as_agent<T: Send + 'static>(
    agent_uid: Option<u32>,
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    // SAFETY: `geteuid(2)` has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    match agent_uid {
        Some(uid) if root && uid != 0 => std::thread::Builder::new()
            .name("agent-host-procs".into())
            .spawn(move || {
                super::mail::become_agent(Some(uid)).ok()?;
                Some(read())
            })
            .ok()?
            .join()
            .ok()?,
        _ => Some(read()),
    }
}

/// PRD #2662 M4 (review A5-2): which of the host's descendants in `procs`
/// run the deck's own binary now: the same file (device and inode) as one
/// of `deck_exes`, read through `/proc/<pid>/exe`, so a process that
/// `exec`s something else is no longer one. Read as the agent
/// ([`as_agent`]). `None` when it cannot tell: no `/proc` (macOS), no
/// deck binary to compare with, or the agent's uid could not be taken.
pub fn deck_pids(
    procs: &[ProcInfo],
    host_pid: u32,
    deck_exes: &[&std::path::Path],
    agent_uid: Option<u32>,
) -> Option<Vec<u32>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let identity =
            |path: &std::path::Path| std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()));
        let deck: Vec<(u64, u64)> = deck_exes.iter().filter_map(|p| identity(p)).collect();
        if deck.is_empty() {
            return None;
        }
        let under = descendants_of(procs, host_pid);
        let read = move || -> Vec<u32> {
            under
                .into_iter()
                .filter(|pid| {
                    identity(std::path::Path::new(&format!("/proc/{pid}/exe")))
                        .is_some_and(|id| deck.contains(&id))
                })
                .collect()
        };
        as_agent(agent_uid, read)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (procs, host_pid, deck_exes, agent_uid);
        None
    }
}

/// The pids in `procs` under `host_pid`, the host itself not counted, each
/// once whatever the table's parents say. Linux only, as [`deck_pids`]'s
/// reading is.
#[cfg(target_os = "linux")]
fn descendants_of(procs: &[ProcInfo], host_pid: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::with_capacity(procs.len());
    for p in procs.iter().filter(|p| p.pid != p.ppid) {
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let mut under = std::collections::HashSet::new();
    let mut next = vec![host_pid];
    while let Some(at) = next.pop() {
        for &child in children.get(&at).map(Vec::as_slice).unwrap_or_default() {
            if child != host_pid && under.insert(child) {
                next.push(child);
            }
        }
    }
    let mut under: Vec<u32> = under.into_iter().collect();
    under.sort_unstable();
    under
}

/// One `/proc/<pid>/stat` line. The command name sits in parentheses and
/// may hold spaces and parentheses itself, so the fields after it are found
/// from its last `)`.
pub fn parse_stat(stat: &str) -> Option<ProcInfo> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let pid = stat[..open].trim().parse().ok()?;
    let comm = stat.get(open + 1..close)?.to_string();
    let rest: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    // After `comm`: state(3) ppid(4) pgrp(5) session(6) … utime(14)
    // stime(15) … starttime(22), numbered as proc(5) numbers them.
    let field = |n: usize| rest.get(n - 3).copied();
    let utime: u64 = field(14)?.parse().ok()?;
    let stime: u64 = field(15)?.parse().ok()?;
    Some(ProcInfo {
        pid,
        comm,
        state: field(3)?.to_string(),
        ppid: field(4)?.parse().ok()?,
        pgid: field(5)?.parse().ok()?,
        sid: field(6)?.parse().ok()?,
        start_ticks: field(22)?.parse().ok()?,
        cpu_ticks: utime + stime,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: A sandbox of 8Gi holds 1Gi of its own memory, 512Mi in its memory's file system and 2Gi of files the system keeps at hand. What it uses is the first two; its processors' time is what they worked, without the time they waited.
    #[spec("substrate/memory/004")]
    #[test]
    fn memory_004_files_kept_at_hand_are_not_what_a_sandbox_uses() {
        let gib = 1024 * 1024;
        let meminfo = format!(
            "MemTotal:       {} kB\nMemFree:        {} kB\nCached:  {} kB\nShmem: {} kB\n",
            8 * gib,
            8 * gib - gib - gib / 2 - 2 * gib,
            2 * gib + gib / 2,
            gib / 2,
        );
        let stat = "cpu  300 20 80 9000 40 0 0 0 0 0\ncpu0 1 1 1 1\n";
        let used = parse_usage(&meminfo, stat).unwrap();
        assert_eq!(used.memory, 1536 * gib);
        assert_eq!(used.cpu_ticks, 400);
        assert_eq!(parse_usage("MemTotal: x", stat), None);
        assert_eq!(parse_usage(&meminfo, "intr 1"), None);
    }

    /// A command name holding spaces and parentheses does not shift the
    /// fields after it.
    #[test]
    fn a_stat_line_parses_past_an_awkward_name() {
        let line = "42 (my (odd) cmd) S 1 42 42 0 -1 4194560 100 0 0 0 7 3 0 0 20 0 1 0 12345 1000 10 18446744073709551615";
        let info = parse_stat(line).expect("parses");
        assert_eq!(info.pid, 42);
        assert_eq!(info.comm, "my (odd) cmd");
        assert_eq!(info.state, "S");
        assert_eq!(info.ppid, 1);
        assert_eq!(info.pgid, 42);
        assert_eq!(info.sid, 42);
        assert_eq!(info.cpu_ticks, 10);
        assert_eq!(info.start_ticks, 12345);
        assert!(parse_stat("garbage").is_none());
    }

    /// Scenario: The host is asked which of its descendants run the deck's binary (here `sh` stands in for it) while one child runs `sh` and another runs `sleep`. Only the `sh` child is named; once that child `exec`s `sleep` in place, it is no longer named, and the start the host reads for a process is the one its process table lists.
    #[cfg(target_os = "linux")]
    #[spec("substrate/sleep/028")]
    #[test]
    fn sleep_028_the_host_names_the_descendants_running_the_deck_binary_now() {
        use std::io::Write;
        let sh = std::path::Path::new("/bin/sh");
        let mut shell = std::process::Command::new(sh)
            .args(["-c", "read line; exec sleep 30"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("sh");
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let me = std::process::id();
        let named = || deck_pids(&list(), me, &[sh], None).expect("this host can tell");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !named().contains(&shell.id()) {
            assert!(std::time::Instant::now() < deadline, "{:?}", named());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!named().contains(&other.id()), "{:?}", named());
        assert!(
            !named().contains(&me),
            "the host itself is not its descendant"
        );
        let listed = list()
            .into_iter()
            .find(|p| p.pid == shell.id())
            .expect("listed");
        assert_eq!(start_ticks_of(shell.id()), Some(listed.start_ticks));

        // The same process, now running something else.
        shell.stdin.take().unwrap().write_all(b"go\n").unwrap();
        while named().contains(&shell.id()) {
            assert!(std::time::Instant::now() < deadline, "{:?}", named());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(start_ticks_of(shell.id()), Some(listed.start_ticks));
        assert_eq!(
            deck_pids(&list(), me, &[std::path::Path::new("/nonexistent")], None),
            None,
            "no deck binary to compare with"
        );
        let _ = shell.kill();
        let _ = other.kill();
        let _ = shell.wait();
        let _ = other.wait();
    }

    /// On Linux the list holds this test's own process.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_list_holds_this_process() {
        let me = std::process::id();
        assert!(list().iter().any(|p| p.pid == me));
    }
}

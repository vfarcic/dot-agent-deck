//! PRD #2662 M2: the actor's process list, for `PROCS`. Read from `/proc`,
//! which gVisor serves; the daemon uses it from M4 on to answer "is a
//! command still running?" for a remote pane. Empty where there is no
//! `/proc`.

use crate::agent_link::frame::ProcInfo;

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

    /// On Linux the list holds this test's own process.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_list_holds_this_process() {
        let me = std::process::id();
        assert!(list().iter().any(|p| p.pid == me));
    }
}

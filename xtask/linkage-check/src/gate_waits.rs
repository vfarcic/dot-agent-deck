//! Issue #3074: what a gate command waited for. A slow gate run used to say
//! only how long it took, so nothing told a queue for a build slot from a
//! machine short of memory. `affected-checks --run` now measures both around
//! each command, prints one line when a wait was worth naming, and records the
//! figures on the command's span (`docs/develop/gate-telemetry.md`).
//!
//! Two sources. The build gates (`scripts/rustc-gate.sh`,
//! `scripts/build-gate.sh`) append `<pool> <start> <end>`, in Unix seconds, to
//! the file `DAD_GATE_WAIT_LOG` names for each process that waited for a slot.
//! `/proc/pressure` says how long some task on the machine was stalled on CPU,
//! disk or memory; it covers every process, not only this command's.
//!
//! Measuring never fails a gate: whatever cannot be read counts as no wait.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::gate_telemetry::{SlotWaits, Stalls, Waits};

const WAIT_LOG_ENV: &str = "DAD_GATE_WAIT_LOG";

/// A wait or stall below this share of the command's time is not printed.
const WORTH_NAMING: f64 = 0.1;
/// Nor is anything about a command shorter than this.
const LONG_COMMAND: Duration = Duration::from_secs(60);

/// Measures one command, from [`Watch::start`] to [`Watch::finish`].
pub(crate) struct Watch {
    log: Option<PathBuf>,
    stalls: Option<Stalls>,
}

impl Watch {
    pub(crate) fn start() -> Self {
        Watch {
            log: create_log(&std::env::temp_dir()),
            stalls: read_stalls(Path::new("/proc/pressure")),
        }
    }

    /// Tells the build gates under `command` where to record their waits.
    pub(crate) fn instrument(&self, command: &mut Command) {
        if let Some(log) = &self.log {
            command.env(WAIT_LOG_ENV, log);
        }
    }

    pub(crate) fn finish(self) -> Waits {
        let text = self
            .log
            .as_deref()
            .and_then(|log| std::fs::read_to_string(log).ok())
            .unwrap_or_default();
        let after = read_stalls(Path::new("/proc/pressure"));
        Waits {
            compile_slot: slot_waits(&text, "rustc"),
            link_slot: slot_waits(&text, "link"),
            stalls: self.stalls.zip(after).map(|(before, after)| Stalls {
                cpu_ms: after.cpu_ms.saturating_sub(before.cpu_ms),
                io_ms: after.io_ms.saturating_sub(before.io_ms),
                memory_ms: after.memory_ms.saturating_sub(before.memory_ms),
            }),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(log) = &self.log {
            let _ = std::fs::remove_file(log);
        }
    }
}

/// A new empty file in `dir`. `create_new` refuses a path that already exists,
/// a symlink included, so nothing planted in a shared `/tmp` is written to.
fn create_log(dir: &Path) -> Option<PathBuf> {
    let pid = std::process::id();
    (0..100)
        .map(|n| dir.join(format!("dad-gate-waits-{pid}-{n}")))
        .find(|path| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .is_ok()
        })
}

/// The waits `pool` recorded in `log`, overlapping ones merged. A line that
/// does not parse is skipped.
fn slot_waits(log: &str, pool: &str) -> SlotWaits {
    let mut spans: Vec<(u64, u64)> = log
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            if fields.next()? != pool {
                return None;
            }
            let start = fields.next()?.parse().ok()?;
            let end: u64 = fields.next()?.parse().ok()?;
            (end >= start).then_some((start, end))
        })
        .collect();
    spans.sort_unstable();
    let mut seconds = 0;
    let mut covered = 0;
    for &(start, end) in &spans {
        seconds += end.saturating_sub(start.max(covered));
        covered = covered.max(end);
    }
    SlotWaits {
        count: spans.len(),
        wall_ms: seconds * 1000,
    }
}

/// The `some` totals under `dir`, or `None` where the kernel has none (not
/// Linux, or built without pressure stall information).
fn read_stalls(dir: &Path) -> Option<Stalls> {
    let total_ms = |resource: &str| -> Option<u64> {
        let text = std::fs::read_to_string(dir.join(resource)).ok()?;
        let some = text.lines().find(|l| l.starts_with("some "))?;
        let micros: u64 = some.split_once("total=")?.1.trim().parse().ok()?;
        Some(micros / 1000)
    };
    Some(Stalls {
        cpu_ms: total_ms("cpu")?,
        io_ms: total_ms("io")?,
        memory_ms: total_ms("memory")?,
    })
}

/// The line `--run` prints after a command, or `None` when the command was
/// short or waited for nothing worth naming.
pub(crate) fn summary(waits: &Waits, took: Duration) -> Option<String> {
    if took < LONG_COMMAND {
        return None;
    }
    let took_ms = took.as_millis() as u64;
    let named = |ms: u64| ms as f64 >= took_ms as f64 * WORTH_NAMING;
    let mut parts = Vec::new();
    for (slots, what) in [
        (waits.compile_slot, "a compile slot"),
        (waits.link_slot, "a link slot"),
    ] {
        if named(slots.wall_ms) {
            parts.push(format!("{}s waiting for {what}", slots.wall_ms / 1000));
        }
    }
    if let Some(stalls) = waits.stalls {
        for (ms, what) in [
            (stalls.memory_ms, "memory"),
            (stalls.io_ms, "disk"),
            (stalls.cpu_ms, "CPU"),
        ] {
            if named(ms) {
                parts.push(format!("{}s with the machine short of {what}", ms / 1000));
            }
        }
    }
    (!parts.is_empty()).then(|| {
        format!(
            "that took {}s, of which (overlapping) {}; docs/develop/build-gate.md",
            took_ms / 1000,
            parts.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_waits_count_once_and_other_pools_not_at_all() {
        let log = "rustc 100 160\nrustc 130 200\nlink 0 900\nrustc 300 310\n";
        assert_eq!(
            slot_waits(log, "rustc"),
            SlotWaits {
                count: 3,
                wall_ms: 110_000
            }
        );
        assert_eq!(slot_waits(log, "link").wall_ms, 900_000);
    }

    #[test]
    fn a_line_that_does_not_parse_is_skipped() {
        let log = "rustc 100\nrustc x y\nrustc 20 10\n\nrustc 5 6\n";
        assert_eq!(
            slot_waits(log, "rustc"),
            SlotWaits {
                count: 1,
                wall_ms: 1_000
            }
        );
        assert_eq!(slot_waits("", "rustc"), SlotWaits::default());
    }

    #[test]
    fn the_pressure_totals_are_read_from_the_some_line() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(read_stalls(dir.path()), None, "no pressure files");
        for (name, total) in [("cpu", 5_000), ("io", 7_999), ("memory", 0)] {
            let text = format!(
                "some avg10=0.00 avg60=0.00 avg300=0.00 total={total}\n\
                 full avg10=0.00 avg60=0.00 avg300=0.00 total=99000000\n"
            );
            std::fs::write(dir.path().join(name), text).expect("write a pressure file");
        }
        assert_eq!(
            read_stalls(dir.path()),
            Some(Stalls {
                cpu_ms: 5,
                io_ms: 7,
                memory_ms: 0
            })
        );
    }

    #[test]
    fn the_wait_log_reaches_the_command_and_is_removed_afterwards() {
        let watch = Watch::start();
        let log = watch.log.clone().expect("a wait log");
        let mut command = Command::new("true");
        watch.instrument(&mut command);
        let passed = command
            .get_envs()
            .any(|(k, v)| k == WAIT_LOG_ENV && v == Some(log.as_os_str()));
        assert!(passed, "the command must be told where to record its waits");
        std::fs::write(&log, "rustc 10 14\nlink 10 11\n").expect("write the log");
        let waits = watch.finish();
        assert_eq!(waits.compile_slot.wall_ms, 4_000);
        assert_eq!(waits.link_slot.wall_ms, 1_000);
        assert!(!log.exists(), "the wait log must not outlive the command");
    }

    #[test]
    fn the_summary_names_what_a_long_command_waited_for() {
        let waits = Waits {
            compile_slot: SlotWaits {
                count: 2,
                wall_ms: 300_000,
            },
            link_slot: SlotWaits {
                count: 9,
                wall_ms: 2_000,
            },
            stalls: Some(Stalls {
                cpu_ms: 1_000,
                io_ms: 0,
                memory_ms: 200_000,
            }),
        };
        let line = summary(&waits, Duration::from_secs(600)).expect("a line");
        assert!(line.contains("300s waiting for a compile slot"), "{line}");
        assert!(
            line.contains("200s with the machine short of memory"),
            "{line}"
        );
        assert!(
            !line.contains("link slot") && !line.contains("CPU"),
            "{line}"
        );
        assert_eq!(summary(&waits, Duration::from_secs(30)), None);
        assert_eq!(summary(&Waits::default(), Duration::from_secs(600)), None);
    }
}

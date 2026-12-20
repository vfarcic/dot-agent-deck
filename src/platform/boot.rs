//! Which start of this Windows computer is running, and since when (PRD #2828).
//!
//! Windows corrects the recorded time of the start whenever its clock is
//! changed, and keeps the sum of those corrections beside it. So the recorded
//! time is when the computer started by the clock as it is now, and without the
//! corrections it stays the same until the next start.

use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemTimeOfDayInformation,
};

/// `SYSTEM_TIMEOFDAY_INFORMATION`, which `windows-sys` gives without names.
/// Times are in units of 100 ns, since 1601.
#[repr(C)]
#[derive(Default)]
struct TimeOfDay {
    boot_time: i64,
    current_time: i64,
    time_zone_bias: i64,
    time_zone_id: u32,
    reserved: u32,
    boot_time_bias: u64,
    sleep_time_bias: u64,
}

/// From 1601 to 1970, in units of 100 ns.
const TO_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

/// One start of the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Boot {
    /// The same for as long as this start lasts, and another one after it.
    pub(crate) id: i64,
    /// When it was, in milliseconds since the Unix epoch, by the clock as it
    /// is now.
    pub(crate) at_ms: u64,
}

impl Boot {
    /// The start that is running, `None` when Windows does not say.
    pub(crate) fn current() -> Option<Self> {
        let mut info = TimeOfDay::default();
        // SAFETY: `info` is as large as the size passed, and the call writes
        // only into it.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemTimeOfDayInformation,
                (&raw mut info).cast(),
                std::mem::size_of::<TimeOfDay>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status < 0 {
            return None;
        }
        Self::of(info.boot_time, info.boot_time_bias)
    }

    fn of(boot_time: i64, bias: u64) -> Option<Self> {
        let since_epoch = boot_time.checked_sub(TO_UNIX_EPOCH)?;
        Some(Self {
            id: boot_time.wrapping_sub_unsigned(bias),
            at_ms: u64::try_from(since_epoch).ok()? / 10_000,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_start_is_one_start_and_lies_in_the_past() {
        let boot = Boot::current().expect("Windows says when it started");
        assert_eq!(Boot::current().map(|again| again.id), Some(boot.id));
        assert!(boot.at_ms < crate::launch_records::now_ms(), "{boot:?}");
        let a_year = 366 * 24 * 60 * 60 * 1000;
        assert!(
            boot.at_ms + a_year > crate::launch_records::now_ms(),
            "{boot:?}"
        );
    }

    /// The clock was put forward by an hour: Windows moved the recorded start
    /// along with it, and noted by how much.
    #[test]
    fn a_changed_clock_is_the_same_start_at_another_time() {
        let hour = 36_000_000_000;
        let before = Boot::of(TO_UNIX_EPOCH + 10_000, 0).unwrap();
        let after = Boot::of(TO_UNIX_EPOCH + 10_000 + hour, hour as u64).unwrap();
        assert_eq!(before.id, after.id);
        assert_eq!(before.at_ms, 1);
        assert_eq!(after.at_ms, 1 + 60 * 60 * 1000);
    }

    #[test]
    fn a_start_before_1970_is_no_answer() {
        assert_eq!(Boot::of(0, 0), None);
    }
}

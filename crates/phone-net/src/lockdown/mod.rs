//! One module for each system that has a lockdown: `prepare` and `confine`.
//! macOS gets `macos.rs` in step S2. Any other system refuses to run.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod seccomp;
#[cfg(target_os = "linux")]
pub(crate) use linux::{confine, prepare};

#[cfg(not(target_os = "linux"))]
mod unsupported {
    use std::os::fd::OwnedFd;

    use crate::{Applied, Layers, Refusal, Start};

    pub(crate) fn prepare() -> Result<OwnedFd, Refusal> {
        Err(Refusal::UnsupportedOs)
    }

    pub(crate) fn confine(_: &Start, _: Layers) -> Result<Applied, Refusal> {
        Err(Refusal::UnsupportedOs)
    }

    #[test]
    fn a_system_without_a_lockdown_is_refused() {
        assert_eq!(crate::prepare().unwrap_err(), Refusal::UnsupportedOs);
    }
}
#[cfg(not(target_os = "linux"))]
pub(crate) use unsupported::{confine, prepare};

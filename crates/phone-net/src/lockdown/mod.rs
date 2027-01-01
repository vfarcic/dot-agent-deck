//! One module for each system that has a lockdown: `prepare` and `confine`.
//! Any other system refuses to run.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod inherited;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod seccomp;
#[cfg(target_os = "linux")]
pub use linux::Layers;
#[cfg(target_os = "linux")]
pub(crate) use linux::{confine, prepare};
#[cfg(all(feature = "test-controls", target_os = "macos"))]
pub use macos::Check;
#[cfg(target_os = "macos")]
pub use macos::Layers;
#[cfg(target_os = "macos")]
pub(crate) use macos::{confine, prepare};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod unsupported {
    use std::os::fd::OwnedFd;

    use crate::{Applied, Refusal, Start};

    /// There is nothing to leave out.
    pub struct Layers;

    impl Layers {
        pub(crate) const ALL: Self = Self;
    }

    pub(crate) unsafe fn prepare() -> Result<(OwnedFd, OwnedFd), Refusal> {
        Err(Refusal::UnsupportedOs)
    }

    pub(crate) fn confine(_: &Start, _: Layers) -> Result<Applied, Refusal> {
        Err(Refusal::UnsupportedOs)
    }

    #[test]
    fn a_system_without_a_lockdown_is_refused() {
        // SAFETY: it does nothing here.
        let prepared = unsafe { crate::prepare() };
        assert_eq!(prepared.unwrap_err(), Refusal::UnsupportedOs);
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use unsupported::Layers;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) use unsupported::{confine, prepare};

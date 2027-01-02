//! One module for each system that has a lockdown: `prepare` and `confine`.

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

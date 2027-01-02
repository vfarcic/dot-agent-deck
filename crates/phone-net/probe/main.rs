//! The program the confinement tests start in the place of the deck's binary.
//! As `phone-net` it prepares and confines itself as the real process will,
//! then tries what the test asks for and answers one line for each attempt.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod attempts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod probe;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;

fn main() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    probe::main();
}

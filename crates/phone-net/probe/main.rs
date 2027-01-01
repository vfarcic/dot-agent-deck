//! The program the confinement tests start in the place of the deck's binary.
//! As `phone-net` it prepares and confines itself as the real process will,
//! then tries what the test asks for and answers one line for each attempt.

#[cfg(target_os = "linux")]
mod attempts;
#[cfg(target_os = "linux")]
mod probe;

fn main() {
    #[cfg(target_os = "linux")]
    probe::main();
}

//! `phone-net` as a program of its own, for the tests. The deck's binary does
//! the same under its hidden subcommand.

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() {
    // SAFETY: the process was started for this, and nothing ran before.
    unsafe { dot_agent_deck_phone_net::run() }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {
    dot_agent_deck_phone_net::Refusal::UnsupportedOs.exit()
}

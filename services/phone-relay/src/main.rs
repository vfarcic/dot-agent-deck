//! Runs the relay by hand: `cargo run -p dot-agent-deck-phone-relay [PORT]`.

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read;

    let port = match std::env::args().nth(1) {
        Some(port) => port.parse()?,
        None => 3340,
    };
    let relay = dot_agent_deck_phone_relay::Relay::start_at(port)?;
    println!("{}, for this computer only. Enter ends it.", relay.url());
    std::io::stdin().read_exact(&mut [0])?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {}

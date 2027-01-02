//! The relay itself: where it listens, and that it can be stopped and started.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

use dot_agent_deck_phone_relay::Relay;

fn answers(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
        return false;
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let request = b"GET /healthz HTTP/1.1\r\nHost: here\r\nConnection: close\r\n\r\n";
    stream.write_all(request).unwrap();
    let mut answer = [0; 12];
    stream.read_exact(&mut answer).unwrap();
    answer == *b"HTTP/1.1 200"
}

#[test]
fn it_stops_and_starts_again_at_the_same_port() {
    let relay = Relay::start().unwrap();
    let (port, url) = (relay.port(), relay.url());
    assert_eq!(url, format!("http://127.0.0.1:{port}"));
    assert!(answers(port));
    // Held open over the end, as a phone's connection would be.
    let mut held = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    held.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    drop(relay);
    assert!(!answers(port));
    assert!(matches!(held.read(&mut [0]), Ok(0) | Err(_)));
    let again = Relay::start_at(port).unwrap();
    assert_eq!(again.url(), url);
    assert!(answers(port));
}

/// An address of this computer that is not 127.0.0.1 is enough to show that
/// it does not listen at all of them.
#[cfg(target_os = "linux")]
#[test]
fn it_listens_at_one_address() {
    let relay = Relay::start().unwrap();
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, relay.port())).is_err());
    assert!(TcpStream::connect(("127.0.0.2", relay.port())).is_err());
}

#[test]
fn a_port_in_use_is_an_error() {
    let relay = Relay::start().unwrap();
    assert!(Relay::start_at(relay.port()).is_err());
}

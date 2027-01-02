//! A relay for the phone connections of DOT Deck (`dot-agent-deck`) that only
//! this computer can reach: it listens at `127.0.0.1`, without TLS. Tests start
//! it, and `cargo run -p dot-agent-deck-phone-relay` does by hand. Nothing
//! deploys it.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::thread::JoinHandle;

use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tokio::sync::oneshot;

/// A relay that runs until it is dropped. It has a thread and a runtime of its
/// own, so that it can be used from any test, with a runtime or without.
#[derive(Debug)]
pub struct Relay {
    port: u16,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Relay {
    /// Starts it at a port that the system picks.
    pub fn start() -> io::Result<Self> {
        Self::start_at(0)
    }

    /// Starts it at this port, such as the one of a relay that was dropped.
    /// It answers when this returns.
    pub fn start_at(port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (stop, stopped) = oneshot::channel();
        let (started, result) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("phone-relay".to_owned())
            .spawn(move || serve(listener, stopped, &started))?;
        let relay = Self {
            port,
            stop: Some(stop),
            thread: Some(thread),
        };
        // An error drops `relay`, which waits for the thread.
        result
            .recv()
            .unwrap_or_else(|_| Err(io::Error::other("the relay ended at once")))?;
        Ok(relay)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// As both sides have to name it.
    pub fn url(&self) -> String {
        format!("http://{}:{}", Ipv4Addr::LOCALHOST, self.port)
    }
}

/// Every connection through it breaks off, and the port is free again.
impl Drop for Relay {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(
    listener: TcpListener,
    stopped: oneshot::Receiver<()>,
    started: &std::sync::mpsc::Sender<io::Result<()>>,
) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let served = runtime.and_then(|runtime| {
        runtime.block_on(async {
            let mut config = ServerConfig::default();
            config.relay = Some(RelayConfig::from_http_listener(listener)?);
            let server = Server::spawn(config).await.map_err(io::Error::other)?;
            let _ = started.send(Ok(()));
            let _ = stopped.await;
            server.shutdown().await.map_err(io::Error::other)
        })
        // The runtime ends here, and with it whatever still runs on it.
    });
    if let Err(error) = served {
        // Nobody waits for it once the relay has started.
        let _ = started.send(Err(error));
    }
}

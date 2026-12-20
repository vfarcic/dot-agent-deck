//! PRD #2662 M9b: the client's side of the link, a local socket in front of
//! the forward.
//!
//! A client opens a deck in a cluster exactly as it opens a deck on this
//! computer: it connects to a local socket and speaks the deck's protocol.
//! The relay is that socket. Each connection to it is carried to the deck
//! through the current `kubectl port-forward`, inside TLS that presents this
//! computer's client certificate and accepts only the deck's. The socket is
//! owner-only, in a private directory, and is removed when the relay stops.
//!
//! A connection made while the forward is down is closed at once: the client
//! sees a connection that ended, and asks the [`super::connection`] why. A
//! connection carried through a forward ends when that forward does (it
//! exits, or is started again) and when the relay is dropped, so no carried
//! connection outlives the forward or the relay it went through.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::sync::watch;
use tokio_rustls::TlsConnector;

use super::kubectl::ForwardState;
use crate::platform::ipc::{IpcListener, IpcStream};

/// How long the TLS handshake with the deck may take.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// The local socket a client connects to, carrying each connection to one
/// deck. Stopped, and its socket removed, when dropped.
#[derive(Debug)]
pub struct Relay {
    address: PathBuf,
    task: tokio::task::JoinHandle<()>,
    /// Never sent on: dropping it with the relay ends every carried
    /// connection.
    _stop: watch::Sender<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.address);
    }
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh, unused address for a relay socket: in a private directory on
/// Unix, a per-user pipe name on Windows.
pub fn fresh_address() -> std::io::Result<PathBuf> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("link-{}-{n}", std::process::id());
    #[cfg(unix)]
    {
        let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            Some(runtime) => PathBuf::from(runtime)
                .join("dot-agent-deck")
                .join("cluster-links"),
            None => std::env::temp_dir().join(format!(
                "dot-agent-deck-cluster-links-{}",
                crate::platform::paths::current_uid()
            )),
        };
        let address = dir.join(format!("{name}.sock"));
        // Before anything is asked of the cluster.
        crate::platform::ipc::check_endpoint_len(&address)?;
        crate::platform::fsperm::ensure_owner_only_dir(&dir)?;
        Ok(address)
    }
    #[cfg(windows)]
    {
        Ok(PathBuf::from(format!(
            r"\\.\pipe\dot-agent-deck-cluster-{name}"
        )))
    }
}

impl Relay {
    /// Listen at `address` and carry each connection to the deck through
    /// the forward `forward` reports, with `tls` for deck `name`.
    pub fn start(
        address: PathBuf,
        forward: watch::Receiver<ForwardState>,
        tls: Arc<rustls::ClientConfig>,
        name: ServerName<'static>,
    ) -> std::io::Result<Self> {
        #[cfg(unix)]
        let listener = IpcListener::bind_in_owner_only_dir(&address)?;
        #[cfg(windows)]
        let listener = IpcListener::bind(&address)?;
        let connector = TlsConnector::from(tls);
        let (stop, stopped) = watch::channel(());
        let task = tokio::spawn(async move {
            loop {
                let local = match listener.accept().await {
                    Ok(local) => local,
                    Err(error) => {
                        tracing::warn!(%error, "the link's local socket could not accept a connection");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let port = match &*forward.borrow() {
                    ForwardState::Up { port } => Some(*port),
                    _ => None,
                };
                let Some(port) = port else {
                    drop(local);
                    continue;
                };
                let connector = connector.clone();
                let name = name.clone();
                let mut ended = forward.clone();
                ended.mark_unchanged();
                let mut stopped = stopped.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        () = carry(local, port, connector, name) => {}
                        // Any change of the forward is its end: an Up
                        // forward changes only when it exits or restarts.
                        _ = ended.changed() => {}
                        _ = stopped.changed() => {}
                    }
                });
            }
        });
        Ok(Self {
            address,
            task,
            _stop: stop,
        })
    }

    /// The address a client connects to.
    pub fn address(&self) -> &Path {
        &self.address
    }
}

async fn carry(
    mut local: IpcStream,
    port: u16,
    connector: TlsConnector,
    name: ServerName<'static>,
) {
    let tcp = match tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
        Ok(tcp) => tcp,
        Err(error) => {
            tracing::warn!(%error, port, "the forward to a deck in a cluster refused a connection");
            return;
        }
    };
    let mut tls = match tokio::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(name, tcp)).await
    {
        Ok(Ok(tls)) => tls,
        Ok(Err(error)) => {
            tracing::warn!(%error, "the deck in the cluster was refused, or refused this computer: its certificate is not the one this computer accepts");
            return;
        }
        Err(_) => {
            tracing::warn!("the deck in the cluster did not finish the TLS handshake in time");
            return;
        }
    };
    let _ = tokio::io::copy_bidirectional(&mut local, &mut tls).await;
}

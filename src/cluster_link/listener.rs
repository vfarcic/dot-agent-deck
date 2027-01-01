//! PRD #2662 M9b: the deck's side of the link, on loopback in its pod.
//!
//! [`LinkListener::bind`] reads the deck's half from [`super::LINK_DIR`],
//! makes its TLS, and only then binds the port, so the listener never exists
//! without its TLS. It binds a loopback address only: the pod is reached
//! through `kubectl port-forward`, which connects inside the pod's network
//! namespace, and nothing off the pod can reach the port.
//!
//! Each connection must finish the TLS handshake, with the one client
//! certificate the deck accepts, before anything else happens: only then is
//! it handed to the deck's own socket, which serves it as it serves a local
//! client. A connection without that certificate is closed with nothing read
//! from it and nothing passed on. The handshake has a time limit, and the
//! number of connections handshaking or passing data at once is capped, so
//! connections that never finish cannot hold the listener.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

use super::tls::{LinkIdentity, server_config};
use super::{ACCEPTED_CLIENT_FILE, SERVER_CERT_FILE, SERVER_KEY_FILE};

/// How long a connection has to finish its TLS handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many link connections may be open at once. Each client holds a few
/// (the dashboard's, one per open terminal), so this is far above a team's
/// use and bounds what a flood can hold.
pub const MAX_CONNECTIONS: usize = 256;

/// The deck's link listener, bound and ready to serve.
pub struct LinkListener {
    listener: TcpListener,
    acceptor: TlsAcceptor,
    deck_socket: PathBuf,
}

impl LinkListener {
    /// Read the deck's half of the link from `dir`, make its TLS, then bind
    /// `addr`, which must be a loopback address. Connections are handed to
    /// the deck's socket at `deck_socket`.
    pub async fn bind(addr: SocketAddr, dir: &Path, deck_socket: PathBuf) -> Result<Self, String> {
        if !addr.ip().is_loopback() {
            return Err(format!(
                "the link listens on the pod's loopback only, not on {}",
                addr.ip()
            ));
        }
        let read = |file: &str| {
            std::fs::read(dir.join(file))
                .map(zeroize::Zeroizing::new)
                .map_err(|e| format!("cannot read {}: {e}", dir.join(file).display()))
        };
        let identity = LinkIdentity::from_pem(
            &read(SERVER_CERT_FILE)?,
            &read(SERVER_KEY_FILE)?,
            &read(ACCEPTED_CLIENT_FILE)?,
        )
        .map_err(|e| format!("the deck's link in {}: {e}", dir.display()))?;
        let acceptor = TlsAcceptor::from(server_config(&identity)?);
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("cannot listen on {addr}: {e}"))?;
        Ok(Self {
            listener,
            acceptor,
            deck_socket,
        })
    }

    /// The address it is bound to.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serve connections until the future is dropped.
    pub async fn serve(self) {
        let limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        if let Ok(addr) = self.listener.local_addr() {
            info!(%addr, "the deck's link is listening");
        }
        loop {
            let Ok(permit) = Arc::clone(&limit).acquire_owned().await else {
                return;
            };
            let (tcp, peer) = match self.listener.accept().await {
                Ok(accepted) => accepted,
                Err(error) => {
                    warn!(%error, "the link could not accept a connection");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let acceptor = self.acceptor.clone();
            let deck_socket = self.deck_socket.clone();
            tokio::spawn(async move {
                let _permit = permit;
                serve_one(tcp, peer, acceptor, &deck_socket).await;
            });
        }
    }
}

async fn serve_one(
    tcp: tokio::net::TcpStream,
    peer: SocketAddr,
    acceptor: TlsAcceptor,
    deck_socket: &Path,
) {
    let mut tls = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(error)) => {
            warn!(%peer, %error, "a link connection was refused before its first frame");
            return;
        }
        Err(_) => {
            warn!(%peer, "a link connection did not finish its handshake in time");
            return;
        }
    };
    let mut deck = match crate::platform::ipc::IpcStream::connect(deck_socket).await {
        Ok(deck) => deck,
        Err(error) => {
            warn!(%error, "the link could not reach the deck's own socket");
            return;
        }
    };
    let _ = tokio::io::copy_bidirectional(&mut tls, &mut deck).await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tls::fixture::{Pair, certificate, pair};
    use super::*;
    use spec::spec;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A stand-in for the deck's socket that counts its connections and
    /// echoes what it reads.
    struct Deck {
        socket: PathBuf,
        connections: Arc<AtomicUsize>,
        _dir: tempfile::TempDir,
    }

    fn deck() -> Deck {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("deck.sock");
        let listener = crate::platform::ipc::IpcListener::bind(&socket).unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&connections);
        tokio::spawn(async move {
            while let Ok(mut stream) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Deck {
            socket,
            connections,
            _dir: dir,
        }
    }

    fn link_dir(pair: &Pair) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SERVER_CERT_FILE), &pair.deck.cert).unwrap();
        std::fs::write(dir.path().join(SERVER_KEY_FILE), &pair.deck.key).unwrap();
        std::fs::write(dir.path().join(ACCEPTED_CLIENT_FILE), &pair.client.cert).unwrap();
        dir
    }

    async fn listening(pair: &Pair, deck: &Deck) -> SocketAddr {
        let dir = link_dir(pair);
        let listener = LinkListener::bind(
            "127.0.0.1:0".parse().unwrap(),
            dir.path(),
            deck.socket.clone(),
        )
        .await
        .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(listener.serve());
        addr
    }

    fn connector(
        pair: &Pair,
    ) -> (
        tokio_rustls::TlsConnector,
        rustls::pki_types::ServerName<'static>,
    ) {
        let (config, name) =
            super::super::tls::client_config(&pair.client_identity(), "k7m2q4xa").unwrap();
        (tokio_rustls::TlsConnector::from(config), name)
    }

    /// Scenario: a client with the deck's client certificate connects to the link listener and sends bytes. They reach the deck's own socket and its answer comes back through the TLS.
    #[spec("cluster/link/001")]
    #[tokio::test]
    async fn link_001_the_client_certificate_reaches_the_deck() {
        let pair = pair("k7m2q4xa");
        let deck = deck();
        let addr = listening(&pair, &deck).await;
        let (connector, name) = connector(&pair);
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut tls = connector.connect(name, tcp).await.unwrap();
        tls.write_all(b"hello deck").await.unwrap();
        let mut back = [0u8; 10];
        tls.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"hello deck");
        assert_eq!(deck.connections.load(Ordering::SeqCst), 1);
    }

    /// Scenario: a client presents a certificate other than the one the deck accepts, and another presents none; each then writes a frame. Both handshakes fail, and the deck's own socket never receives a connection, so not a byte of either frame reaches it.
    #[spec("cluster/link/002")]
    #[tokio::test]
    async fn link_002_a_wrong_or_missing_certificate_is_refused_before_the_first_frame() {
        let pair = pair("k7m2q4xa");
        let deck = deck();
        let addr = listening(&pair, &deck).await;

        // Another client certificate, with the right deck pinned.
        let stranger = certificate(&["dot-agent-deck-client"]);
        let wrong = LinkIdentity::from_pem(
            stranger.cert.as_bytes(),
            stranger.key.as_bytes(),
            pair.deck.cert.as_bytes(),
        )
        .unwrap();
        let (config, name) = super::super::tls::client_config(&wrong, "k7m2q4xa").unwrap();
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let outcome = tokio_rustls::TlsConnector::from(config)
            .connect(name.clone(), tcp)
            .await;
        // TLS 1.3 may let the client finish before the deck's refusal reaches
        // it; then the refusal comes as the first read.
        if let Ok(mut tls) = outcome {
            let _ = tls.write_all(b"frame").await;
            let mut buf = [0u8; 8];
            assert!(matches!(tls.read(&mut buf).await, Err(_) | Ok(0)));
        }

        // No client certificate at all.
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(
                rustls::pki_types::pem::PemObject::from_pem_slice(pair.deck.cert.as_bytes())
                    .map(|c: rustls::pki_types::CertificateDer<'static>| c.to_vec())
                    .unwrap(),
            ))
            .unwrap();
        let anonymous = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        if let Ok(mut tls) = tokio_rustls::TlsConnector::from(Arc::new(anonymous))
            .connect(name, tcp)
            .await
        {
            let _ = tls.write_all(b"frame").await;
            let mut buf = [0u8; 8];
            assert!(matches!(tls.read(&mut buf).await, Err(_) | Ok(0)));
        }

        // Plain bytes, no TLS.
        let mut plain = tokio::net::TcpStream::connect(addr).await.unwrap();
        let _ = plain.write_all(b"{\"op\":\"hello\"}\n").await;
        let mut buf = [0u8; 8];
        let _ = tokio::time::timeout(Duration::from_secs(2), plain.read(&mut buf)).await;

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            deck.connections.load(Ordering::SeqCst),
            0,
            "nothing reached the deck"
        );
    }

    /// Scenario: the deck is asked to listen on an address other than loopback, and separately to listen with its key file missing. Each refuses with a reason naming the address or the file, and in the second case the port stays free: no listener exists without its TLS.
    #[spec("cluster/link/003")]
    #[tokio::test]
    async fn link_003_no_listener_off_loopback_or_without_its_tls() {
        let pair = pair("k7m2q4xa");
        let deck = deck();
        let dir = link_dir(&pair);
        let err = LinkListener::bind(
            "0.0.0.0:0".parse().unwrap(),
            dir.path(),
            deck.socket.clone(),
        )
        .await
        .err()
        .unwrap();
        assert!(err.contains("loopback only"), "{err}");

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = free.local_addr().unwrap();
        drop(free);
        std::fs::remove_file(dir.path().join(SERVER_KEY_FILE)).unwrap();
        let err = LinkListener::bind(addr, dir.path(), deck.socket.clone())
            .await
            .err()
            .unwrap();
        assert!(err.contains(SERVER_KEY_FILE), "{err}");
        assert!(
            tokio::net::TcpStream::connect(addr).await.is_err(),
            "nothing listens without its TLS"
        );
    }
}

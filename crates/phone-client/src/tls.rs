//! Both ends of the handshake.
//!
//! - TLS 1.3 and raw public keys (RFC 7250) only, so there is no certificate
//!   to parse, and no older version to fall back to.
//! - No resumption and no early data: each connection asks the phone's key.
//! - Each side proves that it has the private half of the key it shows.
//! - The key exchange is X25519 together with ML-KEM-768 and no other, so that
//!   a recorded session stays closed to a later quantum computer. To offer
//!   another is easy to add and hard to take back.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use dot_agent_deck_phone_contract::value::{Bytes, DeckKey, Point, SessionId};
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::aws_lc_rs::{default_provider, kx_group};
use rustls::crypto::{CryptoProvider, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime, alg_id};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{NoServerSessionStorage, ServerConfig};
use rustls::sign::{CertifiedKey, SigningKey, public_key_to_spki};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error,
    PeerMisbehaved, SignatureScheme, client, server, version,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::signer::{self, PhoneKeys, SessionKey};

/// The application protocol both sides name.
pub const PROTOCOL: &[u8] = b"dot-deck-phone";
/// A handshake that takes longer is given up.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

const SESSION_LABEL: &[u8] = b"dot-deck phone session v1";

/// A finished handshake.
#[derive(Debug)]
pub struct Connected<T> {
    pub stream: T,
    /// The same on both sides, new for each connection, and never sent. It
    /// names the connection and not the phone.
    pub session: SessionId,
}

/// The phone's side. The deck has to prove that it holds `deck`, the key in
/// the pairing code.
pub fn phone_config(deck: &DeckKey, keys: Arc<dyn PhoneKeys>) -> Result<ClientConfig, Error> {
    let provider = provider();
    let verifier = DeckVerifier {
        deck: public_key_to_spki(&alg_id::ED25519, deck.0),
        provider: provider.clone(),
    };
    let identity = Arc::new(certified(Arc::new(SessionKey(keys)))?);
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_cert_resolver(Arc::new(client::AlwaysResolvesClientRawPublicKeys::new(
            identity,
        )));
    config.alpn_protocols = vec![PROTOCOL.to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    config.enable_sni = false;
    Ok(config)
}

/// The deck's side. `key` is its Ed25519 key. Any phone that proves its key
/// gets through the handshake; what it may do is decided by the key that
/// [`accept`] hands on.
pub fn deck_config(key: Arc<dyn SigningKey>) -> Result<ServerConfig, Error> {
    let provider = provider();
    let verifier = PhoneVerifier {
        provider: provider.clone(),
    };
    let identity = Arc::new(certified(key)?);
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&version::TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_cert_resolver(Arc::new(server::AlwaysResolvesServerRawPublicKeys::new(
            identity,
        )));
    config.alpn_protocols = vec![PROTOCOL.to_vec()];
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.max_early_data_size = 0;
    Ok(config)
}

/// The public half of a deck's key, as it stands in the pairing code.
pub fn deck_public(key: &dyn SigningKey) -> Option<DeckKey> {
    let spki = key.public_key()?;
    let bare = Bytes(*spki.as_ref().last_chunk()?);
    (spki == public_key_to_spki(&alg_id::ED25519, bare.0)).then_some(bare)
}

/// Runs the phone's side of the handshake.
///
/// rustls calls the key where it stands and waits for it, and a key in
/// hardware can take its time, so this runs on a thread for blocking work.
/// It answers within [`HANDSHAKE_TIMEOUT`] also when the key does not. Neither
/// that nor dropping the future stops the thread, which ends with the key's
/// call.
pub async fn connect<S>(
    stream: S,
    config: Arc<ClientConfig>,
) -> io::Result<Connected<tokio_rustls::client::TlsStream<S>>>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    connect_within(HANDSHAKE_TIMEOUT, stream, config).await
}

pub(crate) async fn connect_within<S>(
    limit: Duration,
    stream: S,
    config: Arc<ClientConfig>,
) -> io::Result<Connected<tokio_rustls::client::TlsStream<S>>>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let runtime = tokio::runtime::Handle::current();
    let handshake = move || {
        runtime.block_on(async {
            // Not sent and not checked: the deck is known by its key.
            let name = ServerName::try_from("dot-deck").expect("a valid name");
            let connecting = TlsConnector::from(config).connect(name, stream);
            // This limit ends the thread when the deck is silent.
            tokio::time::timeout(limit, connecting).await
        })
    };
    // And this one the wait, when the key is: it holds the thread, where the
    // limit above cannot be looked at.
    let stream = tokio::time::timeout(limit, tokio::task::spawn_blocking(handshake))
        .await?
        .map_err(io::Error::other)???;
    let session = finished(stream.get_ref().1)?;
    Ok(Connected { stream, session })
}

/// Runs the deck's side of the handshake. The second value is the key that the
/// phone has just proved to hold, known to this deck or not.
pub async fn accept<S>(
    stream: S,
    config: Arc<ServerConfig>,
) -> io::Result<(Connected<tokio_rustls::server::TlsStream<S>>, Point)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    accept_within(HANDSHAKE_TIMEOUT, stream, config).await
}

pub(crate) async fn accept_within<S>(
    limit: Duration,
    stream: S,
    config: Arc<ServerConfig>,
) -> io::Result<(Connected<tokio_rustls::server::TlsStream<S>>, Point)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let accepting = TlsAcceptor::from(config).accept(stream);
    let stream = tokio::time::timeout(limit, accepting).await??;
    let connection = stream.get_ref().1;
    let session = finished(connection)?;
    let phone = connection
        .peer_certificates()
        .and_then(|keys| keys.first())
        .ok_or(Error::NoCertificatesPresented)
        .and_then(|key| phone_point(key))
        .map_err(io::Error::other)?;
    Ok((Connected { stream, session }, phone))
}

fn finished<D>(connection: &rustls::ConnectionCommon<D>) -> io::Result<SessionId> {
    // A side that names no protocol gets through rustls's own check.
    if connection.alpn_protocol() != Some(PROTOCOL) {
        return Err(io::Error::other("the other side speaks another protocol"));
    }
    connection
        .export_keying_material([0; 32], SESSION_LABEL, None)
        .map(Bytes)
        .map_err(io::Error::other)
}

/// Named here, because rustls picks no provider by itself when a build has
/// more than one. The one place that chooses it.
pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: vec![kx_group::X25519MLKEM768],
        ..default_provider()
    })
}

/// A raw public key where rustls holds certificates.
fn certified(key: Arc<dyn SigningKey>) -> Result<CertifiedKey, Error> {
    let public = key
        .public_key()
        .ok_or_else(|| Error::General("the key does not give its public half".into()))?;
    let public = CertificateDer::from(public.as_ref().to_vec());
    Ok(CertifiedKey::new(vec![public], key))
}

fn phone_point(key: &CertificateDer<'_>) -> Result<Point, Error> {
    key.last_chunk()
        .and_then(|bytes| Point::new(*bytes).ok())
        .filter(|point| signer::spki(point).as_ref() == key.as_ref())
        .ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))
}

/// The proof that the other side holds the private half of `key`: its
/// signature over this handshake, in the one scheme its kind of key has.
fn check_proof(
    provider: &CryptoProvider,
    only: SignatureScheme,
    message: &[u8],
    key: &CertificateDer<'_>,
    signed: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    if signed.scheme != only {
        return Err(PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into());
    }
    verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(key.as_ref()),
        signed,
        &provider.signature_verification_algorithms,
    )
}

fn no_tls12() -> Error {
    PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into()
}

#[derive(Debug)]
struct DeckVerifier {
    deck: SubjectPublicKeyInfoDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for DeckVerifier {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if key.as_ref() == self.deck.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _key: &CertificateDer<'_>,
        _signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check_proof(
            &self.provider,
            SignatureScheme::ED25519,
            message,
            key,
            signed,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct PhoneVerifier {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for PhoneVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        // Any phone: one that is not paired is told so inside the session.
        phone_point(key).map(|_| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _key: &CertificateDer<'_>,
        _signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check_proof(&self.provider, signer::SCHEME, message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![signer::SCHEME]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

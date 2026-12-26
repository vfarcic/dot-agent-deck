//! PRD #2662 M9b: the link's TLS, as each side configures it.
//!
//! Both sides speak TLS 1.3 only, and each accepts exactly one certificate:
//! the one `cluster-deck prepare` made for the other side, held in its own
//! Secret beside its own key. There is no certificate authority: a pinned
//! certificate is compared byte for byte, and the handshake's signature is
//! checked against it, so a certificate anyone else issued, however it is
//! signed, is refused. The deck asks for the client's certificate and refuses
//! a handshake without it, so a process in the pod's network namespace can
//! connect to the listener but cannot send it a frame.
//!
//! A key is held in memory only. [`LinkIdentity`]'s `Debug` prints no key
//! material, and nothing here writes one to a file or logs it.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme};

/// One side's half of the link: its certificate and key, and the one
/// certificate it accepts from the other side.
pub struct LinkIdentity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    accepted: CertificateDer<'static>,
}

impl std::fmt::Debug for LinkIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkIdentity").finish_non_exhaustive()
    }
}

/// The key is erased when the identity is dropped (PRD #2662 M9b audit L4).
/// That covers the identity's own copy. A TLS configuration built from it
/// ([`server_config`], [`client_config`]) is handed a copy of the key, which
/// the AWS-LC provider ([`provider`]) wraps in `Zeroizing` as it loads it, in
/// the rustls this tree pins (0.23.49), so that copy is erased once loaded.
/// The signing key AWS-LC builds from it, and the PEM parser's working
/// copies, are theirs and not covered here.
impl Drop for LinkIdentity {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.key.zeroize();
    }
}

impl LinkIdentity {
    /// Read one side's half from its PEM: `cert` and `key` its own, and
    /// `accepted` the other side's certificate. An error names which part is
    /// unusable, never its content.
    ///
    /// The key is parsed last (PRD #2662 M9b re-audit R2), so a parsed key
    /// exists only inside a constructed identity, whose [`Drop`] erases it:
    /// a certificate that fails to parse leaves no parsed key behind.
    pub fn from_pem(cert: &[u8], key: &[u8], accepted: &[u8]) -> Result<Self, String> {
        let cert = one_certificate(cert, "its certificate")?;
        let accepted = one_certificate(accepted, "the certificate it accepts")?;
        Ok(Self {
            cert,
            key: PrivateKeyDer::from_pem_slice(key)
                .map_err(|_| "its private key is not a PEM private key".to_string())?,
            accepted,
        })
    }
}

fn one_certificate(pem: &[u8], what: &str) -> Result<CertificateDer<'static>, String> {
    let mut certs = CertificateDer::pem_slice_iter(pem);
    match (certs.next(), certs.next()) {
        (Some(Ok(cert)), None) => Ok(cert),
        (None, _) => Err(format!("{what} holds no PEM certificate")),
        (Some(Err(_)), _) => Err(format!("{what} is not a PEM certificate")),
        (Some(Ok(_)), Some(_)) => Err(format!("{what} holds more than one certificate")),
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// The deck's side: present its certificate, and accept a client only with
/// the one certificate it was given.
pub fn server_config(identity: &LinkIdentity) -> Result<Arc<rustls::ServerConfig>, String> {
    let provider = provider();
    let verifier = Arc::new(PinnedClient {
        accepted: identity.accepted.clone(),
        algorithms: provider.signature_verification_algorithms,
    });
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS setup failed: {e}"))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert.clone()], identity.key.clone_key())
        .map_err(|e| format!("the deck's certificate and key cannot be used together: {e}"))?;
    Ok(Arc::new(config))
}

/// The client's side, for deck `deck_id`: present the client certificate,
/// and accept only the one deck certificate it was given, which must be
/// issued for that deck. Returns the configuration and the name to connect
/// with.
pub fn client_config(
    identity: &LinkIdentity,
    deck_id: &str,
) -> Result<(Arc<rustls::ClientConfig>, ServerName<'static>), String> {
    let name = ServerName::try_from(super::deck_server_name(deck_id))
        .map_err(|_| format!("{deck_id} is not a deck id"))?;
    let deck = webpki::EndEntityCert::try_from(&identity.accepted)
        .map_err(|_| "the deck certificate it accepts cannot be read".to_string())?;
    if deck.verify_is_valid_for_subject_name(&name).is_err() {
        return Err(format!(
            "the deck certificate it accepts is not for deck {deck_id}, so it would reach another deck"
        ));
    }
    let provider = provider();
    let verifier = Arc::new(PinnedServer {
        accepted: identity.accepted.clone(),
        algorithms: provider.signature_verification_algorithms,
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS setup failed: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert.clone()], identity.key.clone_key())
        .map_err(|e| format!("the client certificate and key cannot be used together: {e}"))?;
    Ok((Arc::new(config), name))
}

fn refused() -> TlsError {
    TlsError::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure)
}

/// Accepts exactly one client certificate.
#[derive(Debug)]
struct PinnedClient {
    accepted: CertificateDer<'static>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for PinnedClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        if end_entity.as_ref() == self.accepted.as_ref() {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(refused())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Accepts exactly one deck certificate.
#[derive(Debug)]
struct PinnedServer {
    accepted: CertificateDer<'static>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        // The name was checked against the pinned certificate once, when the
        // configuration was made; the deck must present that certificate.
        if end_entity.as_ref() == self.accepted.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(refused())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Test certificates: a deck's and a client's, as `prepare` makes them.
#[cfg(test)]
pub(crate) mod fixture {
    use super::LinkIdentity;

    /// One certificate and its key, PEM.
    pub(crate) struct Pem {
        pub(crate) cert: String,
        pub(crate) key: String,
    }

    /// A self-signed certificate for `names`.
    pub(crate) fn certificate(names: &[&str]) -> Pem {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(
            names.iter().map(|n| (*n).to_string()).collect::<Vec<_>>(),
        )
        .unwrap();
        let cert = params.self_signed(&key).unwrap();
        Pem {
            cert: pem("CERTIFICATE", cert.der()),
            key: pem("PRIVATE KEY", &key.serialize_der()),
        }
    }

    /// `der` as PEM: rcgen is built without its PEM feature.
    fn pem(label: &str, der: &[u8]) -> String {
        use base64::Engine as _;
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        let lines: Vec<&str> = body
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            lines.join("\n")
        )
    }

    /// A deck `id`'s pair of halves: (the deck's, the client's).
    pub(crate) struct Pair {
        pub(crate) deck: Pem,
        pub(crate) client: Pem,
    }

    pub(crate) fn pair(id: &str) -> Pair {
        Pair {
            deck: certificate(&[&super::super::deck_server_name(id)]),
            client: certificate(&["dot-agent-deck-client"]),
        }
    }

    impl Pair {
        pub(crate) fn client_identity(&self) -> LinkIdentity {
            LinkIdentity::from_pem(
                self.client.cert.as_bytes(),
                self.client.key.as_bytes(),
                self.deck.cert.as_bytes(),
            )
            .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{certificate, pair};
    use super::*;

    #[test]
    fn an_identity_says_which_part_is_unusable_and_never_prints_its_key() {
        let pem = certificate(&["dot-agent-deck-k7m2q4xa"]);
        let identity =
            LinkIdentity::from_pem(pem.cert.as_bytes(), pem.key.as_bytes(), pem.cert.as_bytes())
                .unwrap();
        let shown = format!("{identity:?}");
        assert!(!shown.contains("PRIVATE"), "{shown}");
        assert!(!shown.contains(&pem.key[30..60]), "{shown}");

        let err =
            LinkIdentity::from_pem(b"nope", pem.key.as_bytes(), pem.cert.as_bytes()).unwrap_err();
        assert_eq!(err, "its certificate holds no PEM certificate");
        let err =
            LinkIdentity::from_pem(pem.cert.as_bytes(), b"nope", pem.cert.as_bytes()).unwrap_err();
        assert_eq!(err, "its private key is not a PEM private key");
        let two = format!("{}{}", pem.cert, pem.cert);
        let err = LinkIdentity::from_pem(pem.cert.as_bytes(), pem.key.as_bytes(), two.as_bytes())
            .unwrap_err();
        assert_eq!(
            err,
            "the certificate it accepts holds more than one certificate"
        );
    }

    #[test]
    fn a_client_refuses_a_deck_certificate_issued_for_another_deck() {
        let pair = pair("k7m2q4xa");
        assert!(client_config(&pair.client_identity(), "k7m2q4xa").is_ok());
        let err = client_config(&pair.client_identity(), "abcdefgh").unwrap_err();
        assert!(err.contains("not for deck abcdefgh"), "{err}");
    }
}

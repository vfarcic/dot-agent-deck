//! Both ends of a phone's session, joined in memory.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use dot_agent_deck_phone_client::session::{self, SessionError};
use dot_agent_deck_phone_client::signer::{KeyError, PhoneKeys, WrongSignature, verify};
use dot_agent_deck_phone_client::test_keys::{SoftwareKeys, deck_key};
use dot_agent_deck_phone_client::tls::{
    Connected, accept, connect, deck_config, deck_public, phone_config,
};
use dot_agent_deck_phone_contract::message::{Hello, HelloAnswer, Platform, Request, write_answer};
use dot_agent_deck_phone_contract::refusal::{Code, Refusal};
use dot_agent_deck_phone_contract::signing::{AllowOnce, Pair, Send, Session};
use dot_agent_deck_phone_contract::value::{
    AgentToken, Bytes, Chars, Instance, List, Number, Point, QuestionId, Signature,
};
use dot_agent_deck_phone_contract::wire;
use rustls::NamedGroup;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::SupportedKxGroup;
use rustls::crypto::aws_lc_rs::kx_group;
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::{CertifiedKey, Signer, SigningKey, SingleCertAndKey};
use rustls::{
    AlertDescription, CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName,
    HandshakeKind, PeerIncompatible, ServerConfig, SignatureAlgorithm, SignatureScheme,
};
use spec::spec;
use tokio::io::DuplexStream;

type PhoneEnd = Connected<tokio_rustls::client::TlsStream<DuplexStream>>;
type DeckEnd = (
    Connected<tokio_rustls::server::TlsStream<DuplexStream>>,
    Point,
);

async fn join(
    phone: Arc<ClientConfig>,
    deck: Arc<ServerConfig>,
) -> (io::Result<PhoneEnd>, io::Result<DeckEnd>) {
    let (a, b) = tokio::io::duplex(64 * 1024);
    tokio::join!(connect(a, phone), accept(b, deck))
}

/// A deck and a phone that has scanned its code.
fn pair(keys: Arc<dyn PhoneKeys>) -> (ClientConfig, ServerConfig) {
    let deck = deck_key();
    let public = deck_public(&*deck).unwrap();
    (
        phone_config(&public, keys).unwrap(),
        deck_config(deck).unwrap(),
    )
}

fn software() -> Arc<SoftwareKeys> {
    Arc::new(SoftwareKeys::new())
}

/// The TLS error in `result`, or a panic when it connected.
fn tls_error<T>(result: io::Result<T>) -> rustls::Error {
    let Err(error) = result else {
        panic!("it connected");
    };
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .unwrap_or_else(|| panic!("not an error of TLS: {error:?}"))
        .clone()
}

/// Sends a byte each way, which also reads what follows a handshake.
async fn talk(phone: &mut PhoneEnd, deck: &mut DeckEnd) {
    let message = wire::encode(&"x", 10).unwrap();
    let deck = &mut deck.0.stream;
    session::write(deck, &message).await.unwrap();
    let read = session::read(&mut phone.stream, 10).await.unwrap();
    assert_eq!(read, b"\"x\"");
    session::write(&mut phone.stream, &message).await.unwrap();
    assert_eq!(session::read(deck, 10).await.unwrap(), b"\"x\"");
}

/// Keys that can only be asked to sign, as hardware offers them, and that
/// count how often they were.
#[derive(Debug)]
struct Outside {
    keys: SoftwareKeys,
    signed: AtomicUsize,
}

impl Outside {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            keys: SoftwareKeys::new(),
            signed: AtomicUsize::new(0),
        })
    }

    fn signed(&self) -> usize {
        self.signed.load(Ordering::SeqCst)
    }
}

impl PhoneKeys for Outside {
    fn session_public(&self) -> Point {
        self.keys.session_public()
    }

    fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError> {
        self.signed.fetch_add(1, Ordering::SeqCst);
        self.keys.sign_session(message)
    }

    fn approval_public(&self) -> Option<Point> {
        self.keys.approval_public()
    }

    fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError> {
        self.keys.sign_approval(message)
    }
}

/// Scenario: a phone whose key signs outside of the TLS library connects to a deck. Both ends compute the same session id, the deck learns which key it was, messages go both ways, and a second connection has another id. When the key fails, there is no connection.
#[spec("phone/session/001")]
#[tokio::test]
async fn session_001_a_key_outside_the_tls_library_connects() {
    let keys = Outside::new();
    let (phone, deck) = pair(keys.clone());
    let (phone, deck) = (Arc::new(phone), Arc::new(deck));
    let (a, b) = join(phone.clone(), deck.clone()).await;
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    assert_eq!(keys.signed(), 1);
    assert_eq!(a.session, b.0.session);
    assert_eq!(b.1, keys.session_public());
    talk(&mut a, &mut b).await;

    let (c, d) = join(phone, deck).await;
    let (c, d) = (c.unwrap(), d.unwrap());
    assert_eq!(c.session, d.0.session);
    assert_ne!(a.session, c.session);

    #[derive(Debug)]
    struct Broken(SoftwareKeys);
    impl PhoneKeys for Broken {
        fn session_public(&self) -> Point {
            self.0.session_public()
        }
        fn sign_session(&self, _message: &[u8]) -> Result<Signature, KeyError> {
            Err(KeyError("the key is gone".into()))
        }
        fn approval_public(&self) -> Option<Point> {
            None
        }
        fn sign_approval(&self, _message: &[u8]) -> Result<Signature, KeyError> {
            Err(KeyError("there is none".into()))
        }
    }
    let (phone, deck) = pair(Arc::new(Broken(SoftwareKeys::new())));
    let (a, b) = join(Arc::new(phone), Arc::new(deck)).await;
    assert!(tls_error(a).to_string().contains("the key is gone"));
    assert!(b.is_err());
}

/// Accepts whatever the other side shows, with or without a raw key.
#[derive(Debug)]
struct Anything {
    raw: bool,
}

const SCHEMES: [SignatureScheme; 2] = [
    SignatureScheme::ED25519,
    SignatureScheme::ECDSA_NISTP256_SHA256,
];

impl ServerCertVerifier for Anything {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SCHEMES.to_vec()
    }
    fn requires_raw_public_keys(&self) -> bool {
        self.raw
    }
}

impl ClientCertVerifier for Anything {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        SCHEMES.to_vec()
    }
    fn requires_raw_public_keys(&self) -> bool {
        self.raw
    }
}

/// What a side shows when it uses `key`: the bare key, in the place where a
/// certificate would be.
fn shown(key: Arc<dyn SigningKey>) -> Arc<CertifiedKey> {
    let public = CertificateDer::from(key.public_key().unwrap().as_ref().to_vec());
    Arc::new(CertifiedKey::new(vec![public], key))
}

/// Scenario: a phone connects to a deck with another key than the one in its code, a phone shows a key of the wrong kind, either side speaks only TLS 1.2 or another protocol, and either side is ready for early data. Each connection is refused, and no early data is sent or accepted. A phone that the deck does not know is reported with its own key.
#[spec("phone/session/002")]
#[tokio::test]
async fn session_002_wrong_keys_versions_and_early_data_are_refused() {
    let connect_with = async |phone: &ClientConfig, deck: &ServerConfig| {
        join(Arc::new(phone.clone()), Arc::new(deck.clone())).await
    };
    let keys = software();
    let (phone, deck) = pair(keys.clone());

    // Another deck.
    let other_deck = deck_config(deck_key()).unwrap();
    let (a, b) = connect_with(&phone, &other_deck).await;
    assert_eq!(
        tls_error(a),
        CertificateError::ApplicationVerificationFailure.into()
    );
    assert!(b.is_err());

    // Another phone: known by its own key, never by that of a paired one.
    let stranger = software();
    let (_, b) = {
        let mut phone = phone.clone();
        let (other, _) = pair(stranger.clone());
        phone.client_auth_cert_resolver = other.client_auth_cert_resolver;
        connect_with(&phone, &deck).await
    };
    let proved = b.unwrap().1;
    assert_eq!(proved, stranger.session_public());
    assert_ne!(proved, keys.session_public());

    // A phone key that is not P-256.
    let mut ed25519 = phone.clone();
    ed25519.client_auth_cert_resolver = Arc::new(
        rustls::client::AlwaysResolvesClientRawPublicKeys::new(shown(deck_key())),
    );
    let (_, b) = connect_with(&ed25519, &deck).await;
    assert_eq!(tls_error(b), rustls::Error::NoCertificatesPresented);

    // The same, by a phone that signs as if it had shown a P-256 key.
    let p256 = phone.client_auth_cert_resolver.resolve(&[], &SCHEMES);
    let mixed = CertifiedKey::new(shown(deck_key()).cert.clone(), p256.unwrap().key.clone());
    ed25519.client_auth_cert_resolver = Arc::new(
        rustls::client::AlwaysResolvesClientRawPublicKeys::new(Arc::new(mixed)),
    );
    let (_, b) = connect_with(&ed25519, &deck).await;
    assert_eq!(tls_error(b), CertificateError::BadEncoding.into());

    // TLS 1.2 only, on either side.
    let tls12 = &[&rustls::version::TLS12];
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let old_phone = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(tls12)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Anything { raw: false }))
        .with_no_client_auth();
    let (_, b) = connect_with(&old_phone, &deck).await;
    assert_eq!(
        tls_error(b),
        rustls::Error::PeerIncompatible(PeerIncompatible::Tls12NotOfferedOrEnabled)
    );
    let old_deck = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(tls12)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(SingleCertAndKey::from(shown(deck_key()))));
    let (a, b) = connect_with(&phone, &old_deck).await;
    assert!(a.is_err());
    assert!(matches!(
        tls_error(b),
        rustls::Error::PeerIncompatible(PeerIncompatible::Tls12NotOfferedOrEnabled)
    ));

    // Another application protocol, or none.
    for protocols in [vec![b"h2".to_vec()], vec![]] {
        let mut other = phone.clone();
        other.alpn_protocols = protocols.clone();
        let (_, b) = connect_with(&other, &deck).await;
        assert!(b.is_err(), "{protocols:?}");
        let mut other = deck.clone();
        other.alpn_protocols = protocols.clone();
        let (a, _) = connect_with(&phone, &other).await;
        assert!(a.is_err(), "{protocols:?}");
    }

    // Early data needs a ticket of an earlier session, so connect twice.
    let eager_phone = {
        let mut phone = phone.clone();
        phone.resumption = rustls::client::Resumption::in_memory_sessions(8);
        phone.enable_early_data = true;
        Arc::new(phone)
    };
    let eager_deck = {
        let mut deck = deck.clone();
        deck.session_storage = rustls::server::ServerSessionMemoryCache::new(8);
        deck.send_tls13_tickets = 2;
        deck.max_early_data_size = 1024;
        Arc::new(deck)
    };
    let second = async |phone: &Arc<ClientConfig>, deck: &Arc<ServerConfig>| {
        let (a, b) = join(phone.clone(), deck.clone()).await;
        talk(&mut a.unwrap(), &mut b.unwrap()).await;
        let mut again =
            rustls::ClientConnection::new(phone.clone(), ServerName::try_from("dot-deck").unwrap())
                .unwrap();
        again.early_data().is_some()
    };
    assert!(
        second(&eager_phone, &eager_deck).await,
        "without the two settings early data would be sent"
    );
    assert!(!second(&eager_phone, &Arc::new(deck)).await);
    assert!(!second(&Arc::new(phone), &eager_deck).await);
}

/// Scenario: on a program with a single thread, one phone's key does not finish signing until another phone has connected, for at most two seconds. The other connects in the meantime, and then the first one does.
#[spec("phone/session/003")]
#[tokio::test(flavor = "current_thread")]
async fn session_003_a_slow_key_holds_up_nobody_else() {
    #[derive(Debug)]
    struct Slow {
        keys: SoftwareKeys,
        asked: mpsc::SyncSender<()>,
        released: std::sync::Mutex<mpsc::Receiver<()>>,
        in_time: std::sync::atomic::AtomicBool,
    }
    impl PhoneKeys for Slow {
        fn session_public(&self) -> Point {
            self.keys.session_public()
        }
        fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.asked.send(()).unwrap();
            let released = self.released.lock().unwrap();
            let in_time = released.recv_timeout(Duration::from_secs(2)).is_ok();
            self.in_time.store(in_time, Ordering::SeqCst);
            self.keys.sign_session(message)
        }
        fn approval_public(&self) -> Option<Point> {
            self.keys.approval_public()
        }
        fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.keys.sign_approval(message)
        }
    }

    let (asked, was_asked) = mpsc::sync_channel(1);
    let (release, released) = mpsc::channel();
    let slow = Arc::new(Slow {
        keys: SoftwareKeys::new(),
        asked,
        released: std::sync::Mutex::new(released),
        in_time: false.into(),
    });
    let (phone, deck) = pair(slow.clone());
    let first = tokio::spawn(join(Arc::new(phone), Arc::new(deck)));
    while was_asked.try_recv().is_err() {
        assert!(!first.is_finished(), "it ended without asking the key");
        tokio::task::yield_now().await;
    }

    let (phone, deck) = pair(software());
    let (a, b) = join(Arc::new(phone), Arc::new(deck)).await;
    a.unwrap();
    b.unwrap();
    release.send(()).unwrap();

    let (a, b) = first.await.unwrap();
    a.unwrap();
    b.unwrap();
    assert!(
        slow.in_time.load(Ordering::SeqCst),
        "the second phone had to wait for the first one's key"
    );
}

/// Scenario: a phone that can show only a certificate connects to a deck, and a phone connects to a deck that can show only a certificate. Neither gets a connection, although everything else about them is right.
#[spec("phone/session/008")]
#[tokio::test]
async fn session_008_a_certificate_is_not_accepted() {
    let only_keys =
        rustls::Error::PeerIncompatible(PeerIncompatible::IncorrectCertificateTypeExtension);
    let (phone, deck) = pair(software());
    let deck_identity = deck_key();

    let mut certificate_phone = phone.clone();
    let identity = phone.client_auth_cert_resolver.resolve(&[], &SCHEMES);
    certificate_phone.client_auth_cert_resolver =
        Arc::new(SingleCertAndKey::from(identity.unwrap()));
    let (_, b) = join(Arc::new(certificate_phone), Arc::new(deck.clone())).await;
    assert_eq!(tls_error(b), only_keys);

    let mut phone = phone_config(&deck_public(&*deck_identity).unwrap(), software()).unwrap();
    let mut certificate_deck = deck;
    certificate_deck.cert_resolver = Arc::new(SingleCertAndKey::from(shown(deck_identity)));
    let (a, _) = join(Arc::new(phone.clone()), Arc::new(certificate_deck.clone())).await;
    assert!(a.is_err());

    // The phone's own check, with a deck that goes on regardless.
    phone
        .dangerous()
        .set_certificate_verifier(Arc::new(Anything { raw: false }));
    let (a, _) = join(Arc::new(phone), Arc::new(certificate_deck)).await;
    a.expect("only the phone's demand for a raw key had refused it");
}

/// Scenario: a phone connects twice with the same settings. Both are full handshakes and its key signs each time, also when the deck would hand out tickets, and when the phone would keep them.
#[spec("phone/session/009")]
#[tokio::test]
async fn session_009_each_connection_asks_the_key_again() {
    let keys = Outside::new();
    let (phone, deck) = pair(keys.clone());
    let keeping = {
        let mut phone = phone.clone();
        phone.resumption = rustls::client::Resumption::in_memory_sessions(8);
        phone
    };
    let handing_out = {
        let mut deck = deck.clone();
        deck.session_storage = rustls::server::ServerSessionMemoryCache::new(8);
        deck.send_tls13_tickets = 2;
        deck
    };
    let twice = async |phone: &ClientConfig, deck: &ServerConfig| {
        let (phone, deck) = (Arc::new(phone.clone()), Arc::new(deck.clone()));
        let before = keys.signed();
        let mut last = None;
        for _ in 0..2 {
            let (a, b) = join(phone.clone(), deck.clone()).await;
            let (mut a, mut b) = (a.unwrap(), b.unwrap());
            talk(&mut a, &mut b).await;
            last = a.stream.get_ref().1.handshake_kind();
        }
        (last.unwrap(), keys.signed() - before)
    };
    assert_eq!(
        twice(&keeping, &handing_out).await,
        (HandshakeKind::Resumed, 1),
        "this is what the settings prevent"
    );
    assert_eq!(twice(&phone, &deck).await, (HandshakeKind::Full, 2));
    assert_eq!(twice(&phone, &handing_out).await, (HandshakeKind::Full, 2));
    assert_eq!(twice(&keeping, &deck).await, (HandshakeKind::Full, 2));
}

/// Scenario: a phone shows the public key of a paired phone, which anyone may know, and signs with its own. The deck refuses the handshake.
#[spec("phone/session/010")]
#[tokio::test]
async fn session_010_a_phone_has_to_hold_the_key_it_shows() {
    #[derive(Debug)]
    struct Pretending {
        paired: Point,
        own: SoftwareKeys,
    }
    impl PhoneKeys for Pretending {
        fn session_public(&self) -> Point {
            self.paired
        }
        fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.own.sign_session(message)
        }
        fn approval_public(&self) -> Option<Point> {
            None
        }
        fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.own.sign_approval(message)
        }
    }
    let (phone, deck) = pair(Arc::new(Pretending {
        paired: software().session_public(),
        own: SoftwareKeys::new(),
    }));
    let (_, b) = join(Arc::new(phone), Arc::new(deck)).await;
    assert_eq!(
        tls_error(b),
        rustls::Error::InvalidCertificate(CertificateError::BadSignature)
    );
}

/// Scenario: a deck shows the public key that stands in the pairing code and signs with its own. The phone refuses the handshake, and the deck hears that the proof was wrong.
#[spec("phone/session/011")]
#[tokio::test]
async fn session_011_a_deck_has_to_hold_the_key_it_shows() {
    #[derive(Debug)]
    struct Pretending {
        real: Arc<dyn SigningKey>,
        own: Arc<dyn SigningKey>,
    }
    impl SigningKey for Pretending {
        fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
            self.own.choose_scheme(offered)
        }
        fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
            self.real.public_key()
        }
        fn algorithm(&self) -> SignatureAlgorithm {
            self.own.algorithm()
        }
    }
    let real = deck_key();
    let phone = phone_config(&deck_public(&*real).unwrap(), software()).unwrap();
    let deck = deck_config(Arc::new(Pretending {
        real,
        own: deck_key(),
    }))
    .unwrap();
    let (a, b) = join(Arc::new(phone), Arc::new(deck)).await;
    assert_eq!(
        tls_error(a),
        rustls::Error::InvalidCertificate(CertificateError::BadSignature)
    );
    assert_eq!(
        tls_error(b),
        rustls::Error::AlertReceived(AlertDescription::DecryptError)
    );
}

/// Scenario: a phone connects to a deck, and both agree on the key exchange that a quantum computer cannot undo. A phone without it, and a deck without it, which are right in everything else, get no connection.
#[spec("phone/session/014")]
#[tokio::test]
async fn session_014_only_the_hybrid_key_exchange_is_accepted() {
    let (phone, deck) = pair(software());
    let (a, b) = join(Arc::new(phone.clone()), Arc::new(deck.clone())).await;
    let (a, b) = (a.unwrap(), b.unwrap().0);
    let group = |used: Option<&'static dyn SupportedKxGroup>| used.unwrap().name();
    let phone_used = group(a.stream.get_ref().1.negotiated_key_exchange_group());
    let deck_used = group(b.stream.get_ref().1.negotiated_key_exchange_group());
    assert_eq!(phone_used, NamedGroup::X25519MLKEM768);
    assert_eq!(deck_used, NamedGroup::X25519MLKEM768);

    let mut older = rustls::crypto::aws_lc_rs::default_provider();
    older.kx_groups = vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];
    let older = Arc::new(older);
    let tls13 = &[&rustls::version::TLS13];

    let mut old_phone = ClientConfig::builder_with_provider(older.clone())
        .with_protocol_versions(tls13)
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Anything { raw: true }))
        .with_client_cert_resolver(phone.client_auth_cert_resolver.clone());
    old_phone.alpn_protocols = phone.alpn_protocols.clone();
    let (a, b) = join(Arc::new(old_phone.clone()), Arc::new(deck.clone())).await;
    assert!(a.is_err());
    assert_eq!(
        tls_error(b),
        rustls::Error::PeerIncompatible(PeerIncompatible::NoKxGroupsInCommon)
    );

    let mut old_deck = ServerConfig::builder_with_provider(older)
        .with_protocol_versions(tls13)
        .unwrap()
        .with_client_cert_verifier(Arc::new(Anything { raw: true }))
        .with_cert_resolver(deck.cert_resolver.clone());
    old_deck.alpn_protocols = deck.alpn_protocols.clone();
    let (a, b) = join(Arc::new(phone), Arc::new(old_deck.clone())).await;
    assert!(a.is_err());
    assert_eq!(
        tls_error(b),
        rustls::Error::PeerIncompatible(PeerIncompatible::NoKxGroupsInCommon)
    );

    // Nothing else is wrong with the two.
    let (a, b) = join(Arc::new(old_phone), Arc::new(old_deck)).await;
    a.unwrap();
    b.unwrap();
}

fn greeting() -> Hello {
    Hello {
        versions: List::new(vec![1]).unwrap(),
        app_version: Chars::new("0.53.0").unwrap(),
        platform: Platform::Ios,
    }
}

/// Says hello to a deck that answers with `answer`.
async fn hello_answered(
    answer: impl AsyncFnOnce(Number, Hello) -> Vec<u8>,
) -> Result<HelloAnswer, SessionError> {
    let (phone, deck) = pair(software());
    let (a, b) = join(Arc::new(phone), Arc::new(deck)).await;
    let (mut a, mut b) = (a.unwrap(), b.unwrap().0);
    let deck = async {
        let first = session::read(&mut b.stream, wire::MAX_FROM_STRANGER).await;
        let (id, Request::Hello(hello)) = Request::read(&first.unwrap()).unwrap() else {
            panic!("hello comes first");
        };
        let answer = answer(id, hello).await;
        session::write(&mut b.stream, &answer).await.unwrap();
    };
    let hello = greeting();
    tokio::join!(session::hello(&mut a.stream, &hello), deck).0
}

/// Scenario: a deck answers the phone's hello with a version the phone did not offer, in a form the phone could not read. The phone ends the session over the version. A version it offered is accepted, and a refusal is passed on.
#[spec("phone/session/012")]
#[tokio::test]
async fn session_012_a_version_that_was_not_offered_ends_the_session() {
    let other = hello_answered(async |id, _| {
        wire::encode(
            &serde_json::json!({"id": id, "ok": {"version": 2, "state": ["of", "another", "shape"]}}),
            wire::MAX_FROM_DECK,
        )
        .unwrap()
    })
    .await;
    assert!(
        matches!(other, Err(SessionError::VersionNotOffered(2))),
        "{other:?}"
    );
    // Also when everything else about the answer is right.
    let other = hello_answered(async |id, _| {
        write_answer(id, Ok(&HelloAnswer::PairingOpen { version: 2 })).unwrap()
    })
    .await;
    assert!(
        matches!(other, Err(SessionError::VersionNotOffered(2))),
        "{other:?}"
    );

    let offered = hello_answered(async |id, hello| {
        assert_eq!(*hello.versions, [1]);
        write_answer(id, Ok(&HelloAnswer::PairingOpen { version: 1 })).unwrap()
    })
    .await;
    assert!(matches!(
        offered,
        Ok(HelloAnswer::PairingOpen { version: 1 })
    ));

    let refused = hello_answered(async |id, _| {
        write_answer::<HelloAnswer>(id, Err(&Refusal::from(Code::NotPaired))).unwrap()
    })
    .await;
    assert!(matches!(
        refused,
        Err(SessionError::Refused(Refusal {
            code: Code::NotPaired,
            detail: None
        }))
    ));
}

/// The parts of a signed string, so that a test can change one at a time.
#[derive(Clone)]
struct Parts {
    version: u32,
    deck_key: Bytes<32>,
    instance: Instance,
    session: Bytes<32>,
    phone: Bytes<16>,
    generation: Number,
    challenge: Bytes<32>,
    agent: AgentToken,
    question: QuestionId,
    question_revision: Number,
    action_digest: Bytes<32>,
    action_number: Number,
    expires_at: Number,
}

impl Parts {
    fn new() -> Self {
        Self {
            version: 1,
            deck_key: Bytes([1; 32]),
            instance: Instance::new("a").unwrap(),
            session: Bytes([2; 32]),
            phone: Bytes([3; 16]),
            generation: 4.into(),
            challenge: Bytes([5; 32]),
            agent: AgentToken::new("b").unwrap(),
            question: QuestionId::new("c").unwrap(),
            question_revision: 6.into(),
            action_digest: Bytes([7; 32]),
            action_number: 8.into(),
            expires_at: 9.into(),
        }
    }

    fn session(&self) -> Session<'_> {
        Session {
            version: self.version,
            deck_key: &self.deck_key,
            instance: &self.instance,
            session: &self.session,
            phone: &self.phone,
            generation: self.generation,
        }
    }

    fn send(&self) -> Vec<u8> {
        Send {
            session: self.session(),
            challenge: &self.challenge,
        }
        .message()
    }

    fn allow_once(&self) -> Vec<u8> {
        AllowOnce {
            session: self.session(),
            agent: &self.agent,
            question: &self.question,
            question_revision: self.question_revision,
            action_digest: &self.action_digest,
            action_number: self.action_number,
            challenge: &self.challenge,
            expires_at: self.expires_at,
        }
        .message()
    }
}

/// Scenario: a phone signs for sending for five minutes and for allowing an action once. Neither signature is accepted for the other purpose, and each stops being right when any one of the values it covers changes.
#[spec("phone/contract/004")]
#[test]
fn contract_004_a_signature_serves_one_purpose_and_exact_values() {
    let keys = software();
    let key = keys.approval_public().unwrap();
    let parts = Parts::new();
    let send = keys.sign_approval(&parts.send()).unwrap();
    let allow = keys.sign_approval(&parts.allow_once()).unwrap();
    assert_eq!(verify(&key, &parts.send(), &send), Ok(()));
    assert_eq!(verify(&key, &parts.allow_once(), &allow), Ok(()));
    assert_eq!(
        verify(&key, &parts.allow_once(), &send),
        Err(WrongSignature)
    );
    assert_eq!(verify(&key, &parts.send(), &allow), Err(WrongSignature));

    type Change = fn(&mut Parts);
    let both: [Change; 7] = [
        |p| p.version = 2,
        |p| p.deck_key.0[31] ^= 1,
        |p| p.instance = Instance::new("z").unwrap(),
        |p| p.session.0[0] ^= 1,
        |p| p.phone.0[0] ^= 1,
        |p| p.generation = 5.into(),
        |p| p.challenge.0[31] ^= 1,
    ];
    let allow_only: [Change; 6] = [
        |p| p.agent = AgentToken::new("z").unwrap(),
        |p| p.question = QuestionId::new("z").unwrap(),
        |p| p.question_revision = 7.into(),
        |p| p.action_digest.0[0] ^= 1,
        |p| p.action_number = 9.into(),
        |p| p.expires_at = 10.into(),
    ];
    for (i, change) in both.iter().chain(&allow_only).enumerate() {
        let mut changed = parts.clone();
        change(&mut changed);
        let message = changed.allow_once();
        assert_eq!(verify(&key, &message, &allow), Err(WrongSignature), "{i}");
        if i < both.len() {
            let message = changed.send();
            assert_eq!(verify(&key, &message, &send), Err(WrongSignature), "{i}");
        }
    }
    // A text that moves from one field into the next.
    let mut moved = parts.clone();
    moved.agent = AgentToken::new("bc").unwrap();
    moved.question = QuestionId::new("d").unwrap();
    let signed = keys.sign_approval(&moved.allow_once()).unwrap();
    moved.agent = AgentToken::new("b").unwrap();
    moved.question = QuestionId::new("cd").unwrap();
    assert_eq!(
        verify(&key, &moved.allow_once(), &signed),
        Err(WrongSignature)
    );
}

/// Scenario: checks signatures with a public key that is not on the curve, and a right signature that is cut, has a byte too many, or is written as two bare numbers instead of DER. All are refused.
#[spec("phone/contract/010")]
#[test]
fn contract_010_points_off_the_curve_and_signatures_not_in_der_are_refused() {
    let keys = software();
    let key = keys.approval_public().unwrap();
    let signature = keys.sign_approval(b"message").unwrap();
    assert_eq!(verify(&key, b"message", &signature), Ok(()));
    assert_eq!(verify(&key, b"messagf", &signature), Err(WrongSignature));

    let mut off = *key.as_bytes();
    off[64] ^= 1;
    let off = Point::new(off).expect("the form alone is right");
    assert_eq!(verify(&off, b"message", &signature), Err(WrongSignature));

    let der = signature.as_bytes();
    let refused = |bytes: Vec<u8>| {
        let signature = Signature::new(bytes).unwrap();
        assert_eq!(verify(&key, b"message", &signature), Err(WrongSignature));
    };
    refused(der[..der.len() - 1].to_vec());
    if der.len() < Signature::MAX_BYTES {
        refused([der, &[0]].concat());
    }
    // r and s as 32 bytes each, which some interfaces call "raw".
    let r_length = usize::from(der[3]);
    let number = |bytes: &[u8]| {
        let mut out = vec![0; 32_usize.saturating_sub(bytes.len())];
        out.extend_from_slice(&bytes[bytes.len().saturating_sub(32)..]);
        out
    };
    let r = number(&der[4..4 + r_length]);
    let s = number(&der[6 + r_length..]);
    refused([r, s].concat());
}

/// Scenario: a phone pairs and signs its approval key into the session. The signature is refused when it was made by another key, for another session, for another deck, with another session key, or for another approval key.
#[spec("phone/contract/011")]
#[test]
fn contract_011_a_pairing_signature_belongs_to_one_session_and_its_keys() {
    let keys = software();
    let other = software();
    let session_key = keys.session_public();
    let approval_key = keys.approval_public().unwrap();
    let message = |deck: u8, session: u8, session_key: &Point, approval_key: &Point| {
        Pair {
            deck_key: &Bytes([deck; 32]),
            session: &Bytes([session; 32]),
            session_key,
            approval_key,
        }
        .message()
    };
    let right = message(1, 2, &session_key, &approval_key);
    let signature = keys.sign_approval(&right).unwrap();
    assert_eq!(verify(&approval_key, &right, &signature), Ok(()));

    let other_session = other.session_public();
    let other_approval = other.approval_public().unwrap();
    for (key, message) in [
        (&approval_key, message(3, 2, &session_key, &approval_key)),
        (&approval_key, message(1, 3, &session_key, &approval_key)),
        (&approval_key, message(1, 2, &other_session, &approval_key)),
        (&approval_key, message(1, 2, &session_key, &other_approval)),
        (&approval_key, message(1, 2, &approval_key, &session_key)),
        (&other_approval, right.clone()),
        (
            &other_approval,
            message(1, 2, &session_key, &other_approval),
        ),
    ] {
        assert_eq!(verify(key, &message, &signature), Err(WrongSignature));
    }
    let by_other = other.sign_approval(&right).unwrap();
    assert_eq!(
        verify(&approval_key, &right, &by_other),
        Err(WrongSignature)
    );
}

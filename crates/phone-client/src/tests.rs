//! What happens when the other side, or the key, never answers. The limits
//! are short here; the public functions pass the real ones.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use dot_agent_deck_phone_contract::message::{Hello, Platform};
use dot_agent_deck_phone_contract::value::{Chars, List, Point, Signature};
use spec::spec;
use tokio::io::AsyncReadExt as _;

use crate::session::{SessionError, hello_within};
use crate::signer::{KeyError, PhoneKeys};
use crate::test_keys::{SoftwareKeys, deck_key};
use crate::tls::{accept_within, connect_within, deck_config, deck_public, phone_config};

const LIMIT: Duration = Duration::from_millis(200);
/// Much longer than the limit, and what a wait without one runs into.
const TOO_LONG: Duration = Duration::from_secs(10);

/// Scenario: a phone connects to a deck that says nothing, a phone that says nothing connects to a deck, a phone's key never answers, and a deck goes silent after the handshake. Each wait ends with a timeout.
#[spec("phone/session/013")]
#[tokio::test]
async fn session_013_silence_ends_in_a_timeout() {
    /// Notes that it was asked, and answers once the other end of the channel
    /// is gone.
    #[derive(Debug)]
    struct Silent(SoftwareKeys, AtomicBool, Mutex<mpsc::Receiver<()>>);
    impl PhoneKeys for Silent {
        fn session_public(&self) -> Point {
            self.0.session_public()
        }
        fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.1.store(true, Ordering::SeqCst);
            let _ = self.2.lock().unwrap().recv();
            self.0.sign_session(message)
        }
        fn approval_public(&self) -> Option<Point> {
            self.0.approval_public()
        }
        fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError> {
            self.0.sign_approval(message)
        }
    }
    let key = deck_key();
    let public = deck_public(&*key).unwrap();
    let deck = Arc::new(deck_config(key).unwrap());
    let phone = Arc::new(phone_config(&public, Arc::new(SoftwareKeys::new())).unwrap());

    let (a, mut silent_deck) = tokio::io::duplex(64 * 1024);
    let connecting = connect_within(LIMIT, a, phone.clone());
    let result = tokio::time::timeout(TOO_LONG, connecting).await;
    let error = result.expect("a silent deck").err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    // The thread ends too and lets go of the connection.
    let mut sent = vec![];
    let end = tokio::time::timeout(TOO_LONG, silent_deck.read_to_end(&mut sent)).await;
    end.expect("the connection is still held").unwrap();

    let (_silent_phone, b) = tokio::io::duplex(64 * 1024);
    let accepting = accept_within(LIMIT, b, deck.clone());
    let result = tokio::time::timeout(TOO_LONG, accepting).await;
    let error = result.expect("a silent phone").err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);

    // On a busy machine the limit can pass before the key is asked, which
    // shows nothing about the key: then again with a longer one.
    let mut asked = false;
    for limit in [1, 5, 25].map(|times| LIMIT * times) {
        let (release, released) = mpsc::channel();
        let keys = Arc::new(Silent(
            SoftwareKeys::new(),
            AtomicBool::new(false),
            Mutex::new(released),
        ));
        let silent = Arc::new(phone_config(&public, keys.clone()).unwrap());
        let (a, b) = tokio::io::duplex(64 * 1024);
        let both = async {
            tokio::join!(
                connect_within(limit, a, silent),
                accept_within(limit, b, deck.clone())
            )
        };
        let result = tokio::time::timeout(TOO_LONG, both).await;
        asked = keys.1.load(Ordering::SeqCst);
        // Before anything can fail: the runtime waits for the key's thread.
        drop(release);
        let error = result.expect("a silent key").0.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        if asked {
            break;
        }
    }
    assert!(asked, "the handshake never got as far as the key");

    let (a, b) = tokio::io::duplex(64 * 1024);
    let (a, b) = tokio::join!(
        connect_within(TOO_LONG, a, phone),
        accept_within(TOO_LONG, b, deck)
    );
    let (mut a, _silent_deck) = (a.unwrap(), b.unwrap());
    let greeting = Hello {
        versions: List::new(vec![1]).unwrap(),
        app_version: Chars::new("0.53.0").unwrap(),
        platform: Platform::Ios,
    };
    let hello = hello_within(LIMIT, &mut a.stream, &greeting);
    let result = tokio::time::timeout(TOO_LONG, hello).await;
    let error = result.expect("a deck that does not answer hello").err();
    assert!(
        matches!(&error, Some(SessionError::Io(e)) if e.kind() == io::ErrorKind::TimedOut),
        "{error:?}"
    );
}

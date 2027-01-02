//! The phone's two keys, which stay where they are: in the phone's hardware,
//! if it has any.

use std::sync::Arc;

use dot_agent_deck_phone_contract::value::{Point, Signature};
use rustls::pki_types::{SubjectPublicKeyInfoDer, alg_id};
use rustls::sign::{Signer, SigningKey, public_key_to_spki};
use rustls::{SignatureAlgorithm, SignatureScheme};

/// The only scheme a phone signs with: ECDSA over P-256 with SHA-256.
pub(crate) const SCHEME: SignatureScheme = SignatureScheme::ECDSA_NISTP256_SHA256;

/// A key that could not be used, in the platform's words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the phone's key could not be used: {0}")]
pub struct KeyError(pub String);

/// The two P-256 keys a phone has for one deck.
///
/// Both `sign_*` take the message itself and hash it with SHA-256, and give an
/// ECDSA signature in DER. They may wait, for the hardware or for the person.
pub trait PhoneKeys: std::fmt::Debug + Send + Sync {
    /// The key that proves which phone this is, at every connection.
    fn session_public(&self) -> Point;
    fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError>;

    /// The key that asks the person at every signature. `None` on a phone that
    /// can only read.
    fn approval_public(&self) -> Option<Point>;
    fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError>;
}

/// The signature is not DER, not by this key, or not over this message, or the
/// key is not a point on the curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the signature is wrong")]
pub struct WrongSignature;

/// Checks a signature of the approval key. `message` is one of
/// [`dot_agent_deck_phone_contract::signing`], not its hash.
pub fn verify(key: &Point, message: &[u8], signature: &Signature) -> Result<(), WrongSignature> {
    let algorithms = crate::tls::provider().signature_verification_algorithms;
    let (_, algorithms) = algorithms
        .mapping
        .iter()
        .find(|(scheme, _)| *scheme == SCHEME)
        .ok_or(WrongSignature)?;
    algorithms[0]
        .verify_signature(key.as_bytes(), message, signature.as_bytes())
        .map_err(|_| WrongSignature)
}

/// [`PhoneKeys`]'s session key as rustls uses it.
#[derive(Debug, Clone)]
pub(crate) struct SessionKey(pub(crate) Arc<dyn PhoneKeys>);

impl SigningKey for SessionKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SCHEME)
            .then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        Some(spki(&self.0.session_public()))
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

impl Signer for SessionKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        match self.0.sign_session(message) {
            Ok(signature) => Ok(signature.as_bytes().to_vec()),
            Err(error) => Err(rustls::Error::General(error.to_string())),
        }
    }

    fn scheme(&self) -> SignatureScheme {
        SCHEME
    }
}

pub(crate) fn spki(point: &Point) -> SubjectPublicKeyInfoDer<'static> {
    public_key_to_spki(&alg_id::ECDSA_P256, point.as_bytes())
}

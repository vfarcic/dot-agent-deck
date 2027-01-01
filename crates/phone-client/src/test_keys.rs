//! Keys in software, for tests. They protect nothing: no hardware holds them
//! and nobody is asked before a signature.

use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};
use dot_agent_deck_phone_contract::value::{Point, Signature};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::sign::SigningKey;

use crate::signer::{KeyError, PhoneKeys};

#[derive(Debug)]
pub struct SoftwareKeys {
    session: EcdsaKeyPair,
    approval: EcdsaKeyPair,
}

impl SoftwareKeys {
    /// Two new keys.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            session: p256(),
            approval: p256(),
        }
    }
}

impl PhoneKeys for SoftwareKeys {
    fn session_public(&self) -> Point {
        point(&self.session)
    }

    fn sign_session(&self, message: &[u8]) -> Result<Signature, KeyError> {
        sign(&self.session, message)
    }

    fn approval_public(&self) -> Option<Point> {
        Some(point(&self.approval))
    }

    fn sign_approval(&self, message: &[u8]) -> Result<Signature, KeyError> {
        sign(&self.approval, message)
    }
}

/// A new Ed25519 key for a deck.
pub fn deck_key() -> Arc<dyn SigningKey> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("random bytes");
    rustls::crypto::aws_lc_rs::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(pkcs8.as_ref()))
        .expect("the key just made")
}

fn p256() -> EcdsaKeyPair {
    let random = SystemRandom::new();
    let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &random).expect("random bytes");
    EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref()).expect("the key just made")
}

fn point(key: &EcdsaKeyPair) -> Point {
    let bytes = key.public_key().as_ref().try_into();
    Point::new(bytes.expect("65 bytes")).expect("uncompressed")
}

fn sign(key: &EcdsaKeyPair, message: &[u8]) -> Result<Signature, KeyError> {
    let signature = key
        .sign(&SystemRandom::new(), message)
        .map_err(|error| KeyError(error.to_string()))?;
    Signature::new(signature.as_ref().to_vec()).map_err(|error| KeyError(error.to_string()))
}

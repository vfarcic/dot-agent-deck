//! The three strings that the phone's approval key signs.
//!
//! Each starts with a label of its own, so a signature made for one purpose
//! cannot stand for another, and each field carries its length, so no two sets
//! of fields make the same string. What is returned is the message: whoever
//! signs or verifies hashes it, so it must not be hashed before.

use crate::put;
use crate::value::{
    AgentToken, Challenge, DeckKey, Digest, Instance, Number, PhoneId, Point, QuestionId, SessionId,
};

/// The pairing: the approval key vouches for the session it was sent in.
#[derive(Debug, Clone, Copy)]
pub struct Pair<'a> {
    pub deck_key: &'a DeckKey,
    pub session: &'a SessionId,
    pub session_key: &'a Point,
    pub approval_key: &'a Point,
}

/// Which session of which phone a confirmation belongs to.
#[derive(Debug, Clone, Copy)]
pub struct Session<'a> {
    pub version: u32,
    pub deck_key: &'a DeckKey,
    pub instance: &'a Instance,
    pub session: &'a SessionId,
    pub phone: &'a PhoneId,
    pub generation: Number,
}

/// Sending for five minutes.
#[derive(Debug, Clone, Copy)]
pub struct Send<'a> {
    pub session: Session<'a>,
    pub challenge: &'a Challenge,
}

/// Allowing one action once.
#[derive(Debug, Clone, Copy)]
pub struct AllowOnce<'a> {
    pub session: Session<'a>,
    pub agent: &'a AgentToken,
    pub question: &'a QuestionId,
    pub question_revision: Number,
    /// On the phone, of the action it shows; in the deck, of the one it holds.
    /// Never the value the other side sent.
    pub action_digest: &'a Digest,
    pub action_number: Number,
    pub challenge: &'a Challenge,
    pub expires_at: Number,
}

impl Pair<'_> {
    pub fn message(&self) -> Vec<u8> {
        fields(&[
            b"dot-deck phone pair v1",
            &self.deck_key.0,
            &self.session.0,
            self.session_key.as_bytes(),
            self.approval_key.as_bytes(),
        ])
    }
}

impl Send<'_> {
    pub fn message(&self) -> Vec<u8> {
        let mut out = self
            .session
            .after(b"dot-deck phone send-for-five-minutes v1");
        put(&mut out, &self.challenge.0);
        out
    }
}

impl AllowOnce<'_> {
    pub fn message(&self) -> Vec<u8> {
        let mut out = self.session.after(b"dot-deck phone allow-once v1");
        put(&mut out, self.agent.as_str().as_bytes());
        put(&mut out, self.question.as_str().as_bytes());
        put(&mut out, &number(self.question_revision));
        put(&mut out, &self.action_digest.0);
        put(&mut out, &number(self.action_number));
        put(&mut out, &self.challenge.0);
        put(&mut out, &number(self.expires_at));
        out
    }
}

impl Session<'_> {
    fn after(&self, label: &[u8]) -> Vec<u8> {
        fields(&[
            label,
            &number(self.version.into()),
            &self.deck_key.0,
            self.instance.as_str().as_bytes(),
            &self.session.0,
            &self.phone.0,
            &number(self.generation),
        ])
    }
}

fn number(value: Number) -> [u8; 8] {
    value.get().to_be_bytes()
}

fn fields(fields: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        put(&mut out, field);
    }
    out
}

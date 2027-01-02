//! Why a request was refused.

use serde::{Deserialize, Serialize};

use crate::value::present;
use crate::version::{NoCommonVersion, Update};

macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Code {
            $($(#[$doc])* $name,)*
            /// A code this build does not know. Never sent.
            #[serde(other, skip_serializing)]
            Unknown,
        }

        impl Code {
            /// Every code that can be sent, for the app's test that each has
            /// words.
            pub const ALL: &[Code] = &[$(Code::$name,)*];
        }
    };
}

codes! {
    // The session.
    VersionUnsupported,
    TooLarge,
    TooManyRequests,
    UnknownRequest,
    RequestInvalid,
    DeckBusy,
    // Pairing.
    NotPaired,
    PairingClosed,
    CodeUsed,
    CodeWrong,
    PhoneLimit,
    Revoked,
    ExpiredUnused,
    PushUnavailable,
    // Permission to send.
    SendingOff,
    ReadingOnly,
    ConfirmationNeeded,
    ChallengeInvalid,
    SignatureWrong,
    // Freshness.
    DeckRestarted,
    ActionExpired,
    /// The same number with other content.
    ActionReused,
    /// An old number whose result is no longer kept.
    ActionUnknown,
    ActionStoreFull,
    // The target.
    AgentGone,
    Replaced,
    StaleView,
    ControlInvalid,
    QuestionGone,
    QuestionChanged,
    AnswerInProgress,
    AnswerInvalid,
    WholeActionUnknown,
    ActionDiffers,
    AnswerAtComputer,
    TextInvalid,
    TextIsCommand,
    QueueFull,
}

/// What a person's signature on a challenge stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Send,
    AllowOnce,
}

/// What some codes add.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detail {
    /// With `version_unsupported`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub deck_versions: Option<Vec<u32>>,
    /// With `version_unsupported`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub refused: Option<Vec<u32>>,
    /// With `version_unsupported`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub update: Option<Update>,
    /// With `confirmation_needed`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub purpose: Option<Purpose>,
}

/// A phone that is not paired gets the code alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: Code,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<Detail>,
}

impl From<Code> for Refusal {
    fn from(code: Code) -> Self {
        Self { code, detail: None }
    }
}

impl From<NoCommonVersion> for Refusal {
    fn from(none: NoCommonVersion) -> Self {
        Self {
            code: Code::VersionUnsupported,
            detail: Some(Detail {
                deck_versions: Some(none.deck_versions),
                refused: Some(none.refused),
                update: Some(none.update),
                purpose: None,
            }),
        }
    }
}

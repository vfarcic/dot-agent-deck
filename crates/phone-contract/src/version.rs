//! Which version of the contract a session speaks.

use serde::{Deserialize, Serialize};

/// The versions this build speaks.
pub const CONTRACT_VERSIONS: &[u32] = &[1];

/// Versions found insecure. A deck does not speak them, and names them when it
/// turns a phone away.
pub const INSECURE_VERSIONS: &[u32] = &[];

/// Who has to update before the two can talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    App,
    Deck,
}

/// The two have no version in common.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCommonVersion {
    pub deck_versions: Vec<u32>,
    pub refused: Vec<u32>,
    pub update: Update,
}

/// The highest version that the phone offers and the deck speaks. `insecure`
/// ones do not count, also when they are still in `deck`.
pub fn choose(phone: &[u32], deck: &[u32], insecure: &[u32]) -> Result<u32, NoCommonVersion> {
    let deck_versions: Vec<u32> = deck
        .iter()
        .copied()
        .filter(|version| !insecure.contains(version))
        .collect();
    let common = phone
        .iter()
        .copied()
        .filter(|version| deck_versions.contains(version))
        .max();
    common.ok_or_else(|| NoCommonVersion {
        update: if phone.iter().max() > deck_versions.iter().max() {
            Update::Deck
        } else {
            Update::App
        },
        deck_versions,
        refused: insecure.to_vec(),
    })
}

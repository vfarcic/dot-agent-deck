//! PRD #2662 M2: the daemon's side of "Run in: Substrate" — whether this deck
//! can offer it ([`offer`]), and what a `StartAgent` with
//! `runs_in = substrate` is refused for before anything starts
//! ([`refusal`]).
//!
//! The offer is `Some` when the settings name everything a start needs
//! ([`super::settings::REQUIRED`]), or, in an `e2e` build, when the direct
//! provisioner ([`crate::agent_link::direct`]) stands in for the cluster.
//! Both clients show the "Run in" row only for a daemon that advertises
//! [`crate::daemon_protocol::CAP_SUBSTRATE_AGENTS`] and answers an offer.

use serde::{Deserialize, Serialize};

use crate::daemon_protocol::RunsIn;

/// What [`crate::new_agent_options::NewAgentOptions::substrate`] carries: the
/// deck can start an agent in Substrate, with this image and size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateOffer {
    /// The image the agent's actor runs, as the settings name it. Absent for
    /// the e2e direct provisioner, which runs no image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The size each agent gets, as the person reads it (`2 CPU, 4Gi`).
    pub size: String,
    /// PRD #2662 M5c: where this deck's New agent places an agent unless the
    /// person chooses otherwise (`default_runs_in`). Both clients preselect it
    /// in **Run in** and mark it "(this deck's default)". **An additive
    /// optional field**: a daemon predating it omits it, and a client then
    /// preselects Local, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_runs_in: Option<RunsIn>,
}

/// What a client says when its deck's daemon does not advertise Substrate
/// agents by the time the start is sent (it was replaced by an older one
/// since the form opened). Both clients show this sentence.
pub const DAEMON_CANNOT: &str = "This deck's daemon cannot run agents in Substrate: restart it on \
     this version (dot-agent-deck daemon restart), then start the agent again. Nothing was started.";

/// The refusal on a daemon that has no remote backend.
pub const NOT_ON_THIS_PLATFORM: &str = "this deck's daemon cannot run agents in Substrate on \
     Windows. Nothing was started.";

/// Whether the deck can offer "Run in: Substrate" now. Blocking: it reads the
/// settings file, so the dispatch runs it on the new-agent query pool.
pub fn offer(deck: &super::cluster_deck::DeckKind) -> Option<SubstrateOffer> {
    if !cfg!(unix) {
        return None;
    }
    let loaded = super::settings::load_from(&super::settings::settings_path());
    #[cfg(all(unix, feature = "e2e"))]
    if crate::agent_link::direct::enabled() {
        let settings = loaded.unwrap_or_default();
        return Some(SubstrateOffer {
            image: None,
            size: "direct host".to_string(),
            default_runs_in: Some(super::settings::default_runs_in(&settings)),
        });
    }
    offer_for(&deck.settings(loaded.ok()?))
}

/// [`offer`]'s projection of `settings`, testable without a file.
pub fn offer_for(settings: &super::settings::SubstrateSettings) -> Option<SubstrateOffer> {
    if !settings.missing_required().is_empty() || !settings.problems().is_empty() {
        return None;
    }
    let resolved = super::settings::resolve(settings, "", None);
    Some(SubstrateOffer {
        image: resolved.image,
        size: size_label(resolved.cpu_millicores, resolved.memory_bytes),
        default_runs_in: Some(super::settings::default_runs_in(settings)),
    })
}

/// `2000` millicores and `4 GiB` as `2 CPU, 4Gi`.
pub fn size_label(cpu_millicores: i64, memory_bytes: i64) -> String {
    let cpu = if cpu_millicores % 1000 == 0 {
        format!("{}", cpu_millicores / 1000)
    } else {
        format!("{cpu_millicores}m")
    };
    let gib = 1i64 << 30;
    let mib = 1i64 << 20;
    let memory = if memory_bytes % gib == 0 {
        format!("{}Gi", memory_bytes / gib)
    } else {
        format!("{}Mi", memory_bytes / mib)
    };
    format!("{cpu} CPU, {memory}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_reads_as_cpu_and_memory() {
        assert_eq!(size_label(2000, 4 << 30), "2 CPU, 4Gi");
        assert_eq!(size_label(500, 512 << 20), "500m CPU, 512Mi");
    }

    #[test]
    fn an_incomplete_setup_offers_nothing_and_names_what_is_missing() {
        let settings = super::super::settings::parse("router = \"10.0.0.1:443\"\n").unwrap();
        assert_eq!(offer_for(&settings), None);
    }
}

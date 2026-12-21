//! PRD #2662 M9b: reaching a cluster deck.
//!
//! A cluster deck runs as a pod in a Kubernetes cluster. Nothing outside the
//! pod can reach it directly: it has no Service, and its only listener is on
//! the pod's loopback. Every connection is opened from the user's machine,
//! through `kubectl port-forward`, and is TLS 1.3 inside that forward, each
//! side accepting exactly the certificate `cluster-deck prepare` made for the
//! other.
//!
//! ```text
//! client (TUI, desktop, CLI)                                pod
//!   DaemonClient ── local socket ── relay ══ kubectl port-forward ══ link listener ── deck's socket
//!                                     └──────────── TLS 1.3, both certificates pinned ───┘
//! ```
//!
//! The protocol inside the TLS is the deck's own: the [link listener]
//! (`listener`) hands each verified connection to the deck's unix socket, and
//! the client side's [relay] (`relay`) hands the client a local socket, so
//! neither the protocol nor the unix socket changes.
//!
//! - [`tls`]: the two TLS configurations and the pinned verifiers.
//! - [`listener`]: the deck's side, on loopback in the pod.
//! - [`relay`]: the client's side, a local socket in front of the forward.
//! - [`kubectl`]: the forward and the client's key, through the user's
//!   `kubectl`.
//! - [`registry`]: `cluster-decks.toml`, the user's cluster decks.
//! - [`connection`]: the three together, as each client opens a deck.
//!
//! # What the chart and `prepare` provide
//!
//! The names below are the contract with the packaging half
//! (`charts/dot-agent-deck/`, `cluster-deck prepare`). For a deck with id
//! `<id>`, in its namespace:
//!
//! | Object | Holds |
//! | --- | --- |
//! | Secret [`server_secret_name`] | `tls.crt`, `tls.key`: the deck's certificate and key; `client.crt`: the one client certificate it accepts |
//! | Secret [`client_secret_name`] | `tls.crt`, `tls.key`: the client's certificate and key; `deck.crt`: the one deck certificate it accepts |
//! | StatefulSet [`workload_name`] | the deck's pod, labelled [`LABEL_NAME`] and [`LABEL_ID`] |
//!
//! The deck's certificate names [`deck_server_name`] as a DNS name, so a
//! client that reaches another deck refuses it. The pod mounts the server
//! Secret at [`LINK_DIR`] (the deck's container only; mode `0440`, owner root,
//! group the pod's `fsGroup`, which the deck's user reads it through) and runs
//! `daemon serve --cluster --link-listen 127.0.0.1:`[`LINK_PORT`]. The client
//! Secret is mounted nowhere: a client reads it with `kubectl get secret` into
//! memory on each connect, and never writes it to a file or an argument.

pub mod connection;
pub mod kubectl;
pub mod listener;
pub mod registry;
pub mod relay;
pub mod tls;

/// The loopback port the deck's link listener uses in its pod.
pub const LINK_PORT: u16 = 7432;

/// Where the pod mounts the deck's half of the link: [`SERVER_CERT_FILE`],
/// [`SERVER_KEY_FILE`] and [`ACCEPTED_CLIENT_FILE`].
pub const LINK_DIR: &str = "/run/dot-agent-deck/link";

/// The deck's certificate, PEM, in its Secret and in [`LINK_DIR`].
pub const SERVER_CERT_FILE: &str = "tls.crt";
/// The deck's private key, PEM (PKCS#8), in its Secret and in [`LINK_DIR`].
pub const SERVER_KEY_FILE: &str = "tls.key";
/// The one client certificate the deck accepts, PEM.
pub const ACCEPTED_CLIENT_FILE: &str = "client.crt";

/// The client's certificate, PEM, in the client Secret.
pub const CLIENT_CERT_KEY: &str = "tls.crt";
/// The client's private key, PEM (PKCS#8), in the client Secret.
pub const CLIENT_KEY_KEY: &str = "tls.key";
/// The one deck certificate the client accepts, PEM, in the client Secret.
pub const ACCEPTED_DECK_KEY: &str = "deck.crt";

/// The label every deck's StatefulSet carries, with the value
/// `dot-agent-deck`.
pub const LABEL_APP: &str = "app.kubernetes.io/name";
/// The value of [`LABEL_APP`] on a deck.
pub const LABEL_APP_VALUE: &str = "dot-agent-deck";
/// The label naming a deck's id.
pub const LABEL_ID: &str = "deck.devopstoolkit.ai/id";
/// The label naming a deck's name, as the user gave it at install.
pub const LABEL_NAME: &str = "deck.devopstoolkit.ai/name";

/// The workload, ServiceAccount and the prefix of every object of deck `id`.
pub fn workload_name(id: &str) -> String {
    format!("dot-agent-deck-{id}")
}

/// The Secret holding the deck's half of the link.
pub fn server_secret_name(id: &str) -> String {
    format!("{}-link-server", workload_name(id))
}

/// The Secret holding the client's half of the link.
pub fn client_secret_name(id: &str) -> String {
    format!("{}-link-client", workload_name(id))
}

/// The DNS name deck `id`'s certificate is issued for, and the name a client
/// checks it against.
pub fn deck_server_name(id: &str) -> String {
    workload_name(id)
}

/// Whether `id` is a deck id: eight characters of lower-case base-32
/// (`a`–`z`, `2`–`7`), as `prepare` draws it. A registry entry or a label
/// that holds anything else is refused before it reaches a command line.
pub fn is_deck_id(id: &str) -> bool {
    id.len() == 8
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// Register `entry` on this computer, beside the remotes file `remotes`:
/// look its id up by its name first unless `id_given`, open its link once to
/// check that it answers as a deck in a cluster, then record it. What
/// `remote add --kubernetes` does, and **Add** and **Install** in both
/// clients.
pub async fn add_deck(
    mut entry: registry::ClusterDeckEntry,
    id_given: bool,
    remotes: &std::path::Path,
) -> Result<registry::ClusterDeckEntry, String> {
    use crate::deck_list::shown_field;
    if !id_given {
        // Validated below, once the id is known.
        entry.id = "aaaaaaaa".into();
    }
    entry.validate()?;
    // A name already taken, or a deck list that cannot be read, is said
    // before the cluster is asked anything; `registry::add` checks again
    // under the list's lock.
    if registry::name_holder(remotes, &entry.name)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(format!(
            "a deck is already named {}: names are unique across remote decks and decks in clusters",
            shown_field(&entry.name)
        ));
    }
    if !id_given {
        entry.id = kubectl::Kubectl::for_deck(&entry)
            .deck_id_named(&entry.name)
            .await
            .map_err(|e| e.to_string())?;
    }
    let connection = connection::ClusterConnection::open(&entry)
        .await
        .map_err(|e| e.to_string())?;
    let client = crate::daemon_client::DaemonClient::new(connection.address().to_path_buf())
        .with_protocol_gate();
    match client.capabilities().await {
        Ok(caps) if caps.supports(crate::daemon_protocol::CAP_CLUSTER_DECK) => {}
        Ok(_) => {
            return Err(format!(
                "{} answered, but not as a deck in a cluster",
                shown_field(&entry.name)
            ));
        }
        Err(e) => {
            return Err(format!(
                "{} did not answer through the link: {e}",
                shown_field(&entry.name)
            ));
        }
    }
    drop(connection);
    registry::add(remotes, entry.clone())?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_carry_the_deck_id() {
        assert_eq!(workload_name("k7m2q4xa"), "dot-agent-deck-k7m2q4xa");
        assert_eq!(
            server_secret_name("k7m2q4xa"),
            "dot-agent-deck-k7m2q4xa-link-server"
        );
        assert_eq!(
            client_secret_name("k7m2q4xa"),
            "dot-agent-deck-k7m2q4xa-link-client"
        );
        assert_eq!(deck_server_name("k7m2q4xa"), "dot-agent-deck-k7m2q4xa");
    }

    #[test]
    fn a_deck_id_is_eight_base32_characters() {
        assert!(is_deck_id("k7m2q4xa"));
        for not in [
            "",
            "k7m2q4x",
            "k7m2q4xa1",
            "K7M2Q4XA",
            "k7m2q4x0",
            "k7m2q4x-",
            "k7m2q4x/",
        ] {
            assert!(!is_deck_id(not), "{not}");
        }
    }
}

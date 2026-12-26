//! PRD #2662 M9b: the link's keys, which `prepare` makes and stores in the
//! deck's two Secrets.
//!
//! The link is TLS 1.3 with no certificate authority: each side holds its own
//! self-signed certificate and key, and accepts exactly the other side's
//! certificate. So the deck's Secret holds the deck's certificate and key and
//! the client's certificate, and the client's Secret the reverse. The deck's
//! certificate names the deck's workload as its DNS name, so a client that
//! reaches another deck refuses it.
//!
//! | Secret | Keys |
//! | --- | --- |
//! | `dot-agent-deck-<id>-link-server`, mounted into the deck's container | `tls.crt`, `tls.key`, `client.crt` |
//! | `dot-agent-deck-<id>-link-client`, mounted nowhere: a client reads it with `kubectl` | `tls.crt`, `tls.key`, `deck.crt` |
//!
//! The keys exist in this process's memory and in the request piped to
//! `kubectl`, nowhere else. [`LinkKeys`]'s `Debug` prints none of them.

use serde_json::json;

use super::{LABEL_APP, LABEL_APP_VALUE, LABEL_ID, LABEL_NAME, Target, shell_quote};

// The Secrets' keys are the link's (`crate::cluster_link`), which reads them.
use crate::cluster_link::{
    ACCEPTED_CLIENT_FILE as ACCEPTED_CLIENT_KEY, ACCEPTED_DECK_KEY, CLIENT_CERT_KEY,
    CLIENT_KEY_KEY, SERVER_CERT_FILE as SERVER_CERT_KEY, SERVER_KEY_FILE as SERVER_KEY_KEY,
};

/// The name the client's certificate carries. Nothing checks it: the deck
/// accepts that one certificate, whatever it names.
const CLIENT_NAME: &str = "dot-agent-deck-client";

/// One certificate and its key, PEM.
struct Pem {
    cert: String,
    key: String,
}

/// A deck's pair of link keys.
pub struct LinkKeys {
    deck: Pem,
    client: Pem,
}

impl std::fmt::Debug for LinkKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkKeys").finish_non_exhaustive()
    }
}

fn certificate(name: &str) -> Result<Pem, String> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| format!("a link key could not be made: {e}"))?;
    let mut params = rcgen::CertificateParams::new(vec![name.to_string()])
        .map_err(|e| format!("a link certificate could not be made: {e}"))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, name);
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("a link certificate could not be made: {e}"))?;
    Ok(Pem {
        cert: pem("CERTIFICATE", cert.der()),
        key: pem("PRIVATE KEY", &key.serialize_der()),
    })
}

/// `der` as PEM with `label`: base64 in lines of 64.
fn pem(label: &str, der: &[u8]) -> String {
    use base64::Engine as _;
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut text = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        text.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        text.push('\n');
    }
    text.push_str(&format!("-----END {label}-----\n"));
    text
}

impl LinkKeys {
    /// New keys for deck `id`.
    pub fn new(id: &str) -> Result<Self, String> {
        Ok(Self {
            deck: certificate(&crate::cluster_link::deck_server_name(id))?,
            client: certificate(CLIENT_NAME)?,
        })
    }

    /// The `kubectl create -f -` request for both Secrets of `target`'s
    /// deck `id`: a List, as JSON. It holds the keys, so it goes to
    /// `kubectl`'s standard input and nowhere else.
    pub fn request(&self, target: &Target, id: &str) -> Vec<u8> {
        let secret = |name: String, data: serde_json::Value| {
            json!({
                "apiVersion": "v1",
                "kind": "Secret",
                "type": "Opaque",
                "metadata": {
                    "name": name,
                    "namespace": target.namespace,
                    "labels": {
                        LABEL_APP: LABEL_APP_VALUE,
                        LABEL_ID: id,
                        LABEL_NAME: target.name,
                        "app.kubernetes.io/component": "link",
                    },
                },
                "stringData": data,
            })
        };
        let list = json!({
            "apiVersion": "v1",
            "kind": "List",
            "items": [
                secret(super::server_secret_name(id), json!({
                    SERVER_CERT_KEY: self.deck.cert,
                    SERVER_KEY_KEY: self.deck.key,
                    ACCEPTED_CLIENT_KEY: self.client.cert,
                })),
                secret(super::client_secret_name(id), json!({
                    CLIENT_CERT_KEY: self.client.cert,
                    CLIENT_KEY_KEY: self.client.key,
                    ACCEPTED_DECK_KEY: self.deck.cert,
                })),
            ],
        });
        serde_json::to_vec(&list).expect("a JSON value encodes")
    }
}

/// kubectl's words for a cluster it could not reach.
const UNREACHABLE: [&str; 9] = [
    "Unable to connect to the server",
    "The connection to the server",
    "connection refused",
    "no such host",
    "i/o timeout",
    "dial tcp",
    "context deadline exceeded",
    "TLS handshake timeout",
    "x509:",
];

/// Why `kubectl` refused the request that held the link's keys, in the
/// deck's own words: the cause it recognises in what kubectl said (forbidden,
/// already exists, not found, unauthorized, unreachable), or none, and
/// kubectl's exit status. Nothing of what kubectl said is in it, since an
/// error about the request can quote any part of it and no pattern can tell
/// a piece of a key from other text; the words that are in it are this
/// function's and the `target`'s, which [`super::field`] checked.
pub fn refusal(code: Option<i32>, said: &str, target: &Target) -> String {
    let flags = target.cluster_flags();
    let target = target.shown();
    let ctx = shell_quote(&target.context);
    let ns = shell_quote(&target.namespace);
    let check = format!("kubectl {flags} get namespace {ns}");
    let cause = if said.contains("(Forbidden)") || said.contains(" is forbidden") {
        format!(
            "the cluster refused: forbidden. The user of context {ctx} may not create Secrets in namespace {ns}: ask for that permission (kubectl {flags} auth can-i create secrets --namespace {ns}), or have someone who has it run prepare"
        )
    } else if said.contains("(AlreadyExists)") || said.contains("already exists") {
        format!(
            "the cluster refused: one of the link's Secrets already exists in namespace {ns}, created since prepare looked. Run prepare again: it keeps the Secrets when both are there, and says what to do when one is missing"
        )
    } else if said.contains("(Unauthorized)") {
        format!(
            "the cluster refused: unauthorized. It did not accept kubectl's sign-in for context {ctx}: sign in again, then check with {check}"
        )
    } else if said.contains("(NotFound)") || said.contains("not found") {
        format!(
            "the cluster refused: not found. Namespace {ns} may have been deleted while prepare ran: run prepare again"
        )
    } else if UNREACHABLE.iter().any(|words| said.contains(words)) {
        format!(
            "kubectl could not reach the cluster of context {ctx}: check that it is up and that {check} answers"
        )
    } else {
        format!(
            "kubectl refused the request that holds the link's keys, and what kubectl said is not shown, since it may repeat them: check your access with kubectl {flags} auth can-i create secrets --namespace {ns}"
        )
    };
    let exit = match code {
        Some(code) => format!("kubectl exited with {code}"),
        None => "kubectl was stopped by a signal".to_string(),
    };
    format!("{cause} ({exit}).")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    fn target() -> Target {
        Target {
            kubeconfig: Some("/home/dev/prod config".into()),
            context: "kind-dev".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        }
    }

    /// The two Secrets pin each other's certificate, the deck's names the
    /// deck, and every key parses as the link reads it.
    #[test]
    fn the_two_secrets_pin_each_others_certificate() {
        let keys = LinkKeys::new("k7m2q4xa").unwrap();
        assert_eq!(format!("{keys:?}"), "LinkKeys { .. }");
        let request: serde_json::Value =
            serde_json::from_slice(&keys.request(&target(), "k7m2q4xa")).unwrap();
        let items = request["items"].as_array().unwrap();
        let (server, client) = (&items[0], &items[1]);
        assert_eq!(
            server["metadata"]["name"],
            "dot-agent-deck-k7m2q4xa-link-server"
        );
        assert_eq!(
            client["metadata"]["name"],
            "dot-agent-deck-k7m2q4xa-link-client"
        );
        for item in items {
            assert_eq!(item["metadata"]["namespace"], "team-a");
            assert_eq!(item["metadata"]["labels"][LABEL_ID], "k7m2q4xa");
            assert_eq!(item["metadata"]["labels"][LABEL_NAME], "team-deck");
        }
        let s = &server["stringData"];
        let c = &client["stringData"];
        assert_eq!(s[ACCEPTED_CLIENT_KEY], c[CLIENT_CERT_KEY]);
        assert_eq!(c[ACCEPTED_DECK_KEY], s[SERVER_CERT_KEY]);
        assert_ne!(s[SERVER_CERT_KEY], c[CLIENT_CERT_KEY]);
        for key in [&s[SERVER_KEY_KEY], &c[CLIENT_KEY_KEY]] {
            PrivateKeyDer::from_pem_slice(key.as_str().unwrap().as_bytes()).unwrap();
        }
        let deck = CertificateDer::from_pem_slice(s[SERVER_CERT_KEY].as_str().unwrap().as_bytes())
            .unwrap();
        let deck = webpki::EndEntityCert::try_from(&deck).unwrap();
        let name = rustls::pki_types::ServerName::try_from("dot-agent-deck-k7m2q4xa").unwrap();
        deck.verify_is_valid_for_subject_name(&name).unwrap();
        let other = rustls::pki_types::ServerName::try_from("dot-agent-deck-aaaaaaaa").unwrap();
        assert!(deck.verify_is_valid_for_subject_name(&other).is_err());
    }

    /// A refusal names its cause in the deck's words whatever kubectl's
    /// words around the cause are, so text from the request, a key's lines
    /// among them, changes nothing in it.
    #[test]
    fn a_refusal_is_told_in_the_decks_words_only() {
        let keys = LinkKeys::new("k7m2q4xa").unwrap();
        let request = String::from_utf8(keys.request(&target(), "k7m2q4xa")).unwrap();
        for (said, cause) in [
            (
                "Error from server (Forbidden): secrets is forbidden: User \"x\"",
                "forbidden",
            ),
            (
                "Error from server (AlreadyExists): secrets \"s\" already exists",
                "already exists",
            ),
            (
                "Error from server (NotFound): namespaces \"team-a\" not found",
                "not found",
            ),
            (
                "error: You must be logged in to the server (Unauthorized)",
                "unauthorized",
            ),
            (
                "Unable to connect to the server: dial tcp 10.0.0.1:443: i/o timeout",
                "could not reach",
            ),
            ("error: error validating data", "is not shown"),
        ] {
            let plain = refusal(Some(1), said, &target());
            assert!(
                plain.contains(cause) && plain.contains("kubectl exited with 1"),
                "{plain}"
            );
            assert_eq!(
                refusal(Some(1), &format!("{said} {request}"), &target()),
                plain
            );
            assert!(!plain.contains("PRIVATE") && !plain.contains("stringData"));
            assert_eq!(
                plain.matches("kubectl --").count(),
                plain
                    .matches("kubectl --kubeconfig '/home/dev/prod config' --context kind-dev ")
                    .count(),
                "{plain}"
            );
        }
        assert!(refusal(None, "", &target()).contains("stopped by a signal"));
    }
}

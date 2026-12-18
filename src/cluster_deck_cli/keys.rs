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

use super::{LABEL_APP, LABEL_APP_VALUE, LABEL_ID, LABEL_NAME, Target};

/// The deck's certificate, in the deck's Secret.
pub const SERVER_CERT_KEY: &str = "tls.crt";
/// The deck's private key (PKCS#8), in the deck's Secret.
pub const SERVER_KEY_KEY: &str = "tls.key";
/// The one client certificate the deck accepts, in the deck's Secret.
pub const ACCEPTED_CLIENT_KEY: &str = "client.crt";
/// The client's certificate, in the client's Secret.
pub const CLIENT_CERT_KEY: &str = "tls.crt";
/// The client's private key (PKCS#8), in the client's Secret.
pub const CLIENT_KEY_KEY: &str = "tls.key";
/// The one deck certificate the client accepts, in the client's Secret.
pub const ACCEPTED_DECK_KEY: &str = "deck.crt";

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
            deck: certificate(&super::workload_name(id))?,
            client: certificate(CLIENT_NAME)?,
        })
    }

    /// Every piece of key material, for a test or a filter that makes sure
    /// none of it is shown: both private keys, and the body lines of each.
    pub fn secrets(&self) -> Vec<String> {
        let mut secrets = vec![self.deck.key.clone(), self.client.key.clone()];
        for key in [&self.deck.key, &self.client.key] {
            secrets.extend(
                key.lines()
                    .filter(|line| !line.starts_with("-----") && line.len() >= 16)
                    .map(str::to_string),
            );
        }
        secrets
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

/// What `kubectl` said about the request that held `keys`, whole and before
/// anything is cut, or a sentence in its place when it may repeat any of the
/// request: a PEM marker, the request's `stringData`, a line of a key, or any
/// run of 24 or more base64 characters, which a key cut short still leaves.
/// A server's own refusal (`secrets is forbidden: User …`) holds none.
pub fn without_keys(text: &str, keys: &LinkKeys) -> String {
    let long_base64 = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '='))
        .any(|run| run.len() >= 24);
    if long_base64
        || ["BEGIN", "PRIVATE", "stringData"]
            .iter()
            .any(|marker| text.contains(marker))
        || keys.secrets().iter().any(|s| text.contains(s.as_str()))
    {
        return "kubectl refused the request that holds the link's keys; what it said is not \
                shown, since it may repeat them"
            .to_string();
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    fn target() -> Target {
        Target {
            kubeconfig: None,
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

    /// Text that repeats a key, or names one, is replaced; other text stays.
    #[test]
    fn kubectl_text_that_repeats_a_key_is_not_shown() {
        let keys = LinkKeys::new("k7m2q4xa").unwrap();
        let line = keys.secrets()[2].clone();
        for said in [
            format!("error: invalid object: {line}"),
            format!("error: cut at {}", &line[..30]),
            "-----BEGIN PRIVATE KEY-----".to_string(),
            r#"error: {"stringData":{"tls.crt":"…"#.to_string(),
        ] {
            let shown = without_keys(&said, &keys);
            assert!(
                !shown.contains(&line) && shown.contains("not shown"),
                "{shown}"
            );
        }
        let forbidden = "Error from server (Forbidden): secrets is forbidden: User \"system:serviceaccount:team-a:dot-agent-deck-k7m2q4xa\" cannot create resource \"secrets\" in API group \"\" in the namespace \"team-a\"";
        assert_eq!(without_keys(forbidden, &keys), forbidden);
    }
}

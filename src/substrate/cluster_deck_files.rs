//! The files a cluster deck's pod mounts, for tests: this crate's own and the
//! integration tests that run a cluster deck with no cluster. Included by
//! `#[path]`, so it names nothing by `crate::` (linkage-check rule 9).

use std::path::Path;

/// The install file's lines after the addresses and the atespace: the agent
/// image and the first default size, for a test that writes its own
/// addresses.
pub const INSTALL_TAIL: &str = concat!(
    "agent_image = \"ghcr.io/vfarcic/dot-agent-deck/agent@sha256:",
    "6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455\"\n",
    "default_size = { cpu = \"2\", memory = \"4Gi\" }\n",
);

/// The identity in the router certificate [`write`] makes.
pub const SPIFFE_ID: &str = "spiffe://cluster.local/ns/deck-1/sa/my-deck";

/// Write a cluster deck's files into `dir`, complete, with a certificate of
/// their own and `install` as the install file.
pub fn write(dir: &Path, install: &str) {
    let pem = |label: &str, der: &[u8]| {
        let body = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der);
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    };
    std::fs::create_dir_all(dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["deck.test".to_string()]).unwrap();
    params
        .subject_alt_names
        .push(rcgen::SanType::URI(SPIFFE_ID.try_into().unwrap()));
    let cert = params.self_signed(&key).unwrap();
    let cert = pem("CERTIFICATE", cert.der());
    let identity = format!("{}{cert}", pem("PRIVATE KEY", &key.serialize_der()));
    for (name, content) in [
        ("install.toml", install),
        ("substrate-ca.crt", &cert),
        ("control-api-token", "control-token\n"),
        ("router-identity.pem", &identity),
        ("kubernetes-ca.crt", &cert),
        ("kubernetes-token", "kubernetes-token\n"),
    ] {
        std::fs::write(dir.join(name), content).unwrap();
    }
}

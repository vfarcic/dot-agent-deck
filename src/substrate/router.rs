//! PRD #2662: reaching Substrate's router with the deck's router identity.
//!
//! The router's CONNECT-TLS listener takes TLS 1.3 with a client certificate
//! (the deck's [`RouterIdentity`]), verified
//! against the install's allowed SPIFFE IDs, and then an HTTP `CONNECT` naming
//! the actor in an `Ate-Target-Actor: <atespace>/<actor>` header. The
//! connection check sends one `CONNECT` for an actor that does not exist.
//! Substrate v1.0.1's router answers it `200` once it has accepted the
//! identity — it looks the actor up only when a request comes through the
//! tunnel, which the check never sends — so a `200` proves the identity was
//! accepted and the route to the router works, without starting anything.
//! That answer was measured against the pinned install
//! (`scripts/substrate-kind.sh`); any other answer proves neither and is
//! reported as it came.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::control::SYSTEM_NAMESPACE;

/// The DNS name on the router's certificate: its Service's.
pub fn router_server_name() -> String {
    format!("atenet-router.{SYSTEM_NAMESPACE}.svc")
}

/// A router client identity: the certificate chain and its private key.
pub struct RouterIdentity {
    /// DER certificates, leaf first.
    pub chain: Vec<Vec<u8>>,
    /// The PKCS#8 DER private key.
    pub key_pkcs8: Vec<u8>,
}

impl RouterIdentity {
    /// The SPIFFE ID the certificate carries, which Substrate's router
    /// decides by; `None` when it carries none.
    pub fn spiffe_id(&self) -> Option<String> {
        let leaf = rustls::pki_types::CertificateDer::from(self.chain.first()?.as_slice());
        let cert = webpki::EndEntityCert::try_from(&leaf).ok()?;
        let id = cert
            .valid_uri_names()
            .find(|uri| uri.starts_with("spiffe://"))?;
        Some(super::kube::clean(id, 300))
    }
}

impl std::fmt::Debug for RouterIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterIdentity")
            .field("certificates", &self.chain.len())
            .finish_non_exhaustive()
    }
}

/// The actor name the check asks the router for. It is never created.
pub const PROBE_ACTOR: &str = "dot-agent-deck-connection-check";

/// What Substrate v1.0.1's router answers the probe's `CONNECT` for an
/// actor that does not exist, once it has accepted the identity: it opens
/// the tunnel and looks the actor up only on a request through it. Measured
/// against the pinned KinD install.
pub const ACCEPTED_STATUS: u16 = 200;

/// How long the router probe may take, end to end.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// What the router said to the probe, classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterProbe {
    /// The router accepted the identity: it answered the probe's `CONNECT`
    /// with [`ACCEPTED_STATUS`]. `message` is that status's standard name.
    Accepted { status: u16, message: String },
    /// The router refused the identity, at the TLS handshake or with a 401
    /// or 403.
    IdentityRefused(String),
    /// Nothing answered at the address.
    Unreachable(String),
    /// TLS failed for a reason other than the identity: the router's
    /// certificate was not trusted, or the protocol did not match.
    Tls(String),
    /// The router answered something that does not prove it accepted the
    /// identity: not HTTP, or another status than [`ACCEPTED_STATUS`] (a
    /// 4xx other than 401/403, a 5xx).
    Unexpected(String),
}

/// A rustls client config for `server_name` trusting `ca_pem`, presenting
/// `identity` when given. TLS 1.3 only, as Substrate's own client.
pub fn tls_config(
    ca_pem: &[u8],
    identity: Option<&RouterIdentity>,
) -> Result<rustls::ClientConfig, String> {
    use rustls::pki_types::{
        CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, pem::PemObject as _,
    };
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca_pem) {
        let cert = cert.map_err(|_| "the cluster's CA bundle is not valid PEM".to_string())?;
        roots
            .add(cert)
            .map_err(|e| format!("the cluster's CA bundle holds an unusable certificate: {e}"))?;
    }
    if roots.is_empty() {
        return Err("the cluster's CA bundle holds no certificate".into());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS setup failed: {e}"))?
        .with_root_certificates(roots);
    Ok(match identity {
        Some(id) => builder
            .with_client_auth_cert(
                id.chain
                    .iter()
                    .map(|c| CertificateDer::from(c.clone()))
                    .collect(),
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_pkcs8.clone())),
            )
            .map_err(|e| format!("the router identity could not be used: {e}"))?,
        None => builder.with_no_client_auth(),
    })
}

/// Open TLS to the router at `address` and send the probe `CONNECT` for
/// [`PROBE_ACTOR`] in `atespace`.
pub async fn probe(
    address: &str,
    server_name: &str,
    config: rustls::ClientConfig,
    atespace: &str,
) -> RouterProbe {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        probe_inner(address, server_name, config, atespace),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => RouterProbe::Unreachable(format!(
            "the router at {address} did not answer within {}s",
            PROBE_TIMEOUT.as_secs()
        )),
    }
}

async fn probe_inner(
    address: &str,
    server_name: &str,
    config: rustls::ClientConfig,
    atespace: &str,
) -> RouterProbe {
    let tcp = match tokio::net::TcpStream::connect(address).await {
        Ok(tcp) => tcp,
        Err(e) => return RouterProbe::Unreachable(format!("{address} did not answer: {e}")),
    };
    let name = match rustls::pki_types::ServerName::try_from(server_name.to_string()) {
        Ok(name) => name,
        Err(_) => return RouterProbe::Tls(format!("{server_name} is not a server name")),
    };
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let mut tls = match connector.connect(name, tcp).await {
        Ok(tls) => tls,
        Err(e) => return classify_handshake_error(&e.to_string()),
    };
    let target = format!("{PROBE_ACTOR}:80");
    let request = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nAte-Target-Actor: {atespace}/{PROBE_ACTOR}\r\n\r\n"
    );
    if let Err(e) = tls.write_all(request.as_bytes()).await {
        // TLS 1.3 sends the server's verdict on the client certificate after
        // the handshake, so a refused identity surfaces on the first write
        // or read.
        return classify_tls_error(&e.to_string());
    }
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        match tls.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() >= 8192 || response_complete(&buf) {
                    break;
                }
            }
            Err(e) => {
                if buf.is_empty() {
                    return classify_tls_error(&e.to_string());
                }
                break;
            }
        }
    }
    if buf.is_empty() {
        return RouterProbe::IdentityRefused(
            "the router closed the connection without answering; it may not allow this identity"
                .into(),
        );
    }
    classify_response(&String::from_utf8_lossy(&buf))
}

/// Open a tunnel through the router at `address` to `port` of the actor
/// `actor` in `atespace`: TLS with `config` (the deck's router identity),
/// then `CONNECT`. The router answers `200` and the stream that follows
/// reaches the actor; anything else is an error naming the answer.
pub async fn connect_actor(
    address: &str,
    server_name: &str,
    config: Arc<rustls::ClientConfig>,
    atespace: &str,
    actor: &str,
    port: u16,
) -> std::io::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    use std::io::{Error, ErrorKind};
    let tcp = tokio::net::TcpStream::connect(address).await?;
    let _ = tcp.set_nodelay(true);
    let name = rustls::pki_types::ServerName::try_from(server_name.to_string())
        .map_err(|_| Error::other(format!("{server_name} is not a server name")))?;
    let mut tls = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await?;
    let target = format!("{actor}:{port}");
    let request = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nAte-Target-Actor: {atespace}/{actor}\r\n\r\n"
    );
    tls.write_all(request.as_bytes()).await?;
    // The head only, byte by byte: what follows it is the tunnel's.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 8192 {
            return Err(Error::other("the router's answer to CONNECT is too long"));
        }
        if tls.read(&mut byte).await? == 0 {
            return Err(Error::new(
                ErrorKind::UnexpectedEof,
                "the router closed the connection without answering CONNECT",
            ));
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(200) => Ok(tls),
        Some(status @ (401 | 403)) => Err(Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "the router refused this identity: it answered {}",
                named(status)
            ),
        )),
        Some(status) => Err(Error::other(format!(
            "the router answered CONNECT with {}",
            named(status)
        ))),
        None => Err(Error::other("the router's answer to CONNECT was not HTTP")),
    }
}

/// Whether `buf` holds a whole HTTP response head and, when it declares a
/// length, its body.
fn response_complete(buf: &[u8]) -> bool {
    let text = String::from_utf8_lossy(buf);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())?
    });
    match length {
        Some(n) => body.len() >= n,
        None => true,
    }
}

/// `status` with its standard name ([`super::kube::named_status`]).
fn named(status: u16) -> String {
    reqwest::StatusCode::from_u16(status)
        .map_or_else(|_| status.to_string(), super::kube::named_status)
}

/// Classify the router's answer to the probe. Pure. Only the status is
/// reported: the reason phrase and the body are whatever answered at that
/// address, in its own words.
pub fn classify_response(text: &str) -> RouterProbe {
    let status_line = text.lines().next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let (Some(proto), Some(code)) = (parts.next(), parts.next()) else {
        return RouterProbe::Unexpected("the router's answer was not HTTP".into());
    };
    let Ok(status) = code.parse::<u16>() else {
        return RouterProbe::Unexpected("the router's answer was not HTTP".into());
    };
    if !proto.starts_with("HTTP/") {
        return RouterProbe::Unexpected("the router's answer was not HTTP".into());
    }
    match status {
        ACCEPTED_STATUS => RouterProbe::Accepted {
            status,
            message: "OK".into(),
        },
        401 | 403 => RouterProbe::IdentityRefused(format!("the router answered {}", named(status))),
        _ => RouterProbe::Unexpected(format!(
            "it answered {}, where Substrate's router answers {ACCEPTED_STATUS} once it accepts the identity",
            named(status)
        )),
    }
}

/// Classify a failure during the TLS handshake. Pure. A TLS 1.3 server
/// judges the client certificate after the handshake, so a connection closed
/// *during* it is more likely something other than the router's CONNECT-TLS
/// listener at that address than a refused identity.
pub fn classify_handshake_error(text: &str) -> RouterProbe {
    let lower = text.to_ascii_lowercase();
    if lower.contains("connection reset") || lower.contains("broken pipe") || lower.contains("eof")
    {
        RouterProbe::Tls(format!(
            "the connection was closed during the TLS handshake ({}); the address may not be the router's CONNECT-TLS listener",
            super::kube::clean(text, 200)
        ))
    } else {
        classify_tls_error(text)
    }
}

/// Classify a TLS failure's text. Pure.
pub fn classify_tls_error(text: &str) -> RouterProbe {
    let lower = text.to_ascii_lowercase();
    let short: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
    if lower.contains("certificaterequired")
        || lower.contains("certificate required")
        || lower.contains("badcertificate")
        || lower.contains("bad certificate")
        || lower.contains("unknownca")
        || lower.contains("unknown ca")
        || lower.contains("accessdenied")
        || lower.contains("access denied")
        || lower.contains("certificateunknown")
    {
        RouterProbe::IdentityRefused(format!("the router refused this identity at TLS: {short}"))
    } else if lower.contains("invalid peer certificate") || lower.contains("unknownissuer") {
        RouterProbe::Tls(format!("the router's certificate was not trusted: {short}"))
    } else if lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("eof")
    {
        RouterProbe::IdentityRefused(format!(
            "the router closed the connection after the TLS handshake ({short}); it may not allow this identity, or the address may not be its CONNECT-TLS listener"
        ))
    } else {
        RouterProbe::Tls(format!("TLS to the router failed: {short}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: the router answers the probe with a sentinel in its reason phrase and its body, for a status that accepts, refuses and does not confirm the identity, and with a line that is not HTTP. The status is reported by its standard name, and no sentinel is.
    #[test]
    fn an_answer_is_reported_by_its_status_and_never_in_the_router_s_words() {
        for (head, says) in [
            ("HTTP/1.1 200", "OK"),
            ("HTTP/1.1 403", "403 (Forbidden)"),
            ("HTTP/1.1 502", "502 (Bad Gateway)"),
            ("HTTP/1.1 799", "799"),
            ("HTTP/1.1 SENTINEL", "not HTTP"),
            ("SENTINEL 200", "not HTTP"),
        ] {
            let answer = format!("{head} SENTINEL-REASON\r\nX: SENTINEL\r\n\r\nSENTINEL-BODY");
            let reported = format!("{:?}", classify_response(&answer));
            assert!(!reported.contains("SENTINEL"), "{reported}");
            assert!(reported.contains(says), "{reported}");
        }
    }
}

//! PRD #2662: a cluster deck's reads of the Kubernetes API (the one object
//! [`super::check`] reads there), on the `reqwest` client the crate already
//! has, and the bounded read of the files its pod mounts.
//!
//! A credential stays in memory: nothing here writes or logs one.

use std::path::Path;
use std::time::Duration;

/// How long one Kubernetes request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The largest file the deck reads of what its pod mounts.
pub const MAX_CREDENTIAL_BYTES: u64 = 1 << 20;

fn not_regular() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, "it is not a regular file")
}

fn too_large(max: u64) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("it is larger than {max} bytes"),
    )
}

/// The bytes of the regular file at `path`, at most `max` of them. Anything
/// else — a FIFO, a socket, a device, a directory — is refused before it is
/// opened, so a credential path cannot block the reader on a pipe nobody
/// writes, and a file larger than `max` is refused rather than read whole.
/// A missing file keeps [`std::io::ErrorKind::NotFound`].
pub fn read_regular_file(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    if meta.len() > max {
        return Err(too_large(max));
    }
    read_opened_regular_file(path, max)
}

/// Open `path` and read it when what was opened is a regular file of at
/// most `max` bytes. The path may have been replaced since
/// [`read_regular_file`] looked at it, so the type is checked on the opened
/// descriptor; on Unix the open does not block (`O_NONBLOCK`), so a FIFO
/// swapped in returns at once and is refused instead of waiting for a
/// writer. `O_NONBLOCK` changes nothing for a regular file's reads.
fn read_opened_regular_file(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    if meta.len() > max {
        return Err(too_large(max));
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(too_large(max));
    }
    Ok(bytes)
}

/// Why a Kubernetes request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KubeError {
    /// The object is not there (404).
    NotFound(String),
    /// Anything else, in words for a person.
    Other(String),
}

impl std::fmt::Display for KubeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::NotFound(text) | Self::Other(text)) = self;
        f.write_str(text)
    }
}

/// `text` without control characters, at most `max` characters: for a
/// string the cluster or a server answered, before it reaches a terminal.
pub(crate) fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// `url` as an address the deck's Kubernetes token may be sent to: HTTPS, with
/// a host, and no user, password, query or fragment. Why it is refused never
/// repeats it, since what is refused may hold a credential.
pub fn server_url(url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| "it is not a URL: give it as https://host:port".to_string())?;
    if parsed.scheme() != "https" || !parsed.has_host() {
        return Err("give it as https://host:port".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("it must not hold a user or a password".into());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("it must not hold a query or a fragment".into());
    }
    Ok(parsed)
}

/// A client for the Kubernetes API the deck runs in.
pub struct KubeClient {
    http: reqwest::Client,
    server: String,
    token: String,
}

impl KubeClient {
    /// A client for `server` ([`server_url`]) that trusts `ca_pem` and
    /// presents `token`, over HTTPS alone.
    pub fn new(server: &str, ca_pem: &[u8], token: String) -> Result<Self, String> {
        let server =
            server_url(server).map_err(|why| format!("the Kubernetes API's URL: {why}"))?;
        let server = server.as_str().trim_end_matches('/').to_string();
        let ca = reqwest::Certificate::from_pem_bundle(ca_pem)
            .map_err(|_| "the Kubernetes API's CA is not a PEM certificate".to_string())?;
        let http = reqwest::Client::builder()
            .tls_certs_only(ca)
            .https_only(true);
        Self::with(http, server, token)
    }

    fn with(http: reqwest::ClientBuilder, server: String, token: String) -> Result<Self, String> {
        // No redirect is followed: the token is for this server, not for
        // another a redirect names.
        let http = http
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("the Kubernetes API's TLS settings could not be used: {e}"))?;
        Ok(Self {
            http,
            server,
            token,
        })
    }

    /// GET `path`; `what` is what was read, for the error.
    pub async fn get(&self, path: &str, what: &str) -> Result<serde_json::Value, KubeError> {
        let resp = self
            .http
            .get(format!("{}{path}", self.server))
            .header("Accept", "application/json")
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| KubeError::Other(unanswered(&e, &self.server)))?;
        let status = resp.status();
        let body = resp.json::<serde_json::Value>().await;
        if status.is_success() {
            // A 200 that is not JSON is not the Kubernetes API: a proxy, a
            // login page or another service on that address.
            return body.map_err(|_| {
                KubeError::Other(format!(
                    "{what}: {} answered, but not as the Kubernetes API (its answer is not JSON)",
                    self.server
                ))
            });
        }
        let message = body
            .ok()
            .and_then(|body| body["message"].as_str().map(|m| clean(m, 300)))
            .unwrap_or_else(|| status.to_string());
        Err(match status.as_u16() {
            404 => KubeError::NotFound(format!("{what}: {message}")),
            _ => KubeError::Other(format!("{what}: {message}")),
        })
    }
}

/// Why `server` did not answer: the last of the failure's causes, which names
/// what went wrong rather than the request.
fn unanswered(error: &reqwest::Error, server: &str) -> String {
    let mut cause: &dyn std::error::Error = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    format!(
        "{server} did not answer: {}",
        clean(&cause.to_string(), 200)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_regular_file_of_a_bounded_size_is_read() {
        let dir = crate::test_temp::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "12345").unwrap();
        assert_eq!(read_regular_file(&file, 5).unwrap(), b"12345");
        let big = read_regular_file(&file, 4).unwrap_err();
        assert!(big.to_string().contains("larger than 4 bytes"), "{big}");
        let folder = read_regular_file(dir.path(), 5).unwrap_err();
        assert!(
            folder.to_string().contains("not a regular file"),
            "{folder}"
        );
        assert_eq!(
            read_regular_file(&dir.path().join("none"), 5)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    /// A named pipe given as a credential is refused before it is opened:
    /// opening one blocks until a writer comes, and none will.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_is_refused_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let fifo = dir.path().join("token");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let error = read_regular_file(&fifo, MAX_CREDENTIAL_BYTES).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    /// A path replaced by a named pipe after [`read_regular_file`] looked at
    /// it: the open does not wait for a writer, and the opened descriptor is
    /// refused as not a regular file.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_swapped_in_after_the_look_is_refused_without_blocking() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = crate::test_temp::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "a token").unwrap();
        // What read_regular_file saw: a regular file.
        assert!(std::fs::metadata(&path).unwrap().is_file());
        // The swap, between the look and the open.
        std::fs::remove_file(&path).unwrap();
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let opened = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_opened_regular_file(&opened, MAX_CREDENTIAL_BYTES));
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("opening the swapped-in pipe blocked waiting for a writer");
        let error = answer.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    /// A redirect is not followed: the token is not
    /// offered to a second origin, which never sees a request.
    #[tokio::test]
    async fn a_redirect_is_reported_and_not_followed() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        async fn serve(reply: String, hits: Arc<AtomicUsize>) -> std::net::SocketAddr {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut conn, _)) = listener.accept().await {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 4096];
                    let _ = conn.read(&mut buf).await;
                    let _ = conn.write_all(reply.as_bytes()).await;
                    let _ = conn.shutdown().await;
                }
            });
            addr
        }
        let second_hits = Arc::new(AtomicUsize::new(0));
        let second = serve(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
            second_hits.clone(),
        )
        .await;
        let first = serve(
            format!("HTTP/1.1 302 Found\r\nLocation: http://{second}/version\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            Arc::new(AtomicUsize::new(0)),
        )
        .await;
        let kube = KubeClient::with(
            reqwest::Client::builder(),
            format!("http://{first}"),
            "secret".into(),
        )
        .unwrap();
        let error = kube.get("/version", "reading").await.unwrap_err();
        assert!(error.to_string().contains("302"), "{error:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            second_hits.load(Ordering::SeqCst),
            0,
            "the redirect was followed"
        );
    }

    #[test]
    fn clean_strips_control_characters_and_bounds_the_length() {
        assert_eq!(clean("v1.3\u{1b}[31m0\n", 64), "v1.3[31m0");
        assert_eq!(clean(&"x".repeat(100), 10).len(), 10);
    }
}

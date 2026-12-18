//! PRD #2662 M2: the host's HTTP port. `GET /readyz` answers `200 ok` as
//! soon as the host listens (it boots empty, so it is ready at once: the
//! actor template's wakeup probe). `GET /v1/link` upgrades to the link's
//! WebSocket and hands it to [`Host::serve_admitted_link`].
//!
//! Every connection holds a pre-attach slot ([`Admission`]) until its
//! `ATTACH` is admitted or it ends, and at most [`PRE_AUTH_CONNECTIONS`] are
//! held at once: a new connection past that evicts the oldest still
//! unattached one. So connections that never authenticate cannot pile up in
//! the actor, a new one (a readiness probe, the daemon reconnecting) is
//! always given a slot, and the attached link, which holds none, is not
//! evicted.
//! Request headers must arrive within [`HEADER_WAIT`].

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{CONNECTION, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use super::{Host, LISTEN_ADDR_FILE, Listen};
use crate::agent_link::transport::{LINK_PATH, Metered, READY_PATH, ws_config};

/// How many connections may be held before their `ATTACH` at once.
pub const PRE_AUTH_CONNECTIONS: usize = 32;

/// How long a connection has to send its request headers.
pub const HEADER_WAIT: Duration = Duration::from_secs(10);

/// How long a refused connection is given to take its refusal before it
/// is dropped: a peer that does not read it does not keep its socket open.
pub const REFUSE_WAIT: Duration = Duration::from_secs(2);

/// A pre-attach slot's eviction: set once, and seen by every waiter from
/// then on, whenever it starts waiting.
#[derive(Default)]
pub struct Evicted {
    set: AtomicBool,
    changed: tokio::sync::Notify,
}

impl Evicted {
    fn set(&self) {
        self.set.store(true, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    /// Whether the slot was evicted.
    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }

    /// Resolves once the slot is evicted, at once if it already was.
    pub async fn wait(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            // Registered before the check, so a `set` between the two wakes it.
            changed.as_mut().enable();
            if self.is_set() {
                return;
            }
            changed.await;
        }
    }
}

/// The connections not yet past their `ATTACH`, oldest first.
pub struct Admission {
    cap: usize,
    inner: Mutex<AdmissionInner>,
}

#[derive(Default)]
struct AdmissionInner {
    next: u64,
    held: VecDeque<(u64, Arc<Evicted>)>,
}

/// One connection's pre-attach slot; dropped, it is given back.
pub struct PreAuth {
    admission: Arc<Admission>,
    id: u64,
    evicted: Arc<Evicted>,
}

impl Admission {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            inner: Mutex::new(AdmissionInner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AdmissionInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A slot for a new connection, evicting the oldest held one when every
    /// slot is taken.
    pub fn admit(self: &Arc<Self>) -> PreAuth {
        let evicted = Arc::new(Evicted::default());
        let mut inner = self.lock();
        while inner.held.len() >= self.cap {
            if let Some((_, oldest)) = inner.held.pop_front() {
                oldest.set();
            }
        }
        let id = inner.next;
        inner.next += 1;
        inner.held.push_back((id, Arc::clone(&evicted)));
        PreAuth {
            admission: Arc::clone(self),
            id,
            evicted,
        }
    }

    /// How many slots are held.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.lock().held.len()
    }
}

impl PreAuth {
    /// Resolves once a newer connection evicted this one, at once if one
    /// already did.
    pub async fn evicted(&self) {
        self.evicted.wait().await;
    }
}

impl Drop for PreAuth {
    fn drop(&mut self) {
        self.admission.lock().held.retain(|(id, _)| *id != self.id);
    }
}

/// Listen, record where, and serve every connection.
pub async fn serve_http(host: Arc<Host>) -> std::io::Result<()> {
    match host.options.listen.clone() {
        Listen::Tcp(addr) => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            let bound = listener.local_addr()?;
            write_listen_addr(&host, &format!("tcp:{bound}"))?;
            tracing::info!(%bound, "agent host: listening");
            loop {
                let (stream, _) = listener.accept().await?;
                let _ = stream.set_nodelay(true);
                tokio::spawn(serve_conn(Arc::clone(&host), stream));
            }
        }
        Listen::Unix(path) => {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let listener = tokio::net::UnixListener::bind(&path)?;
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
            write_listen_addr(&host, &format!("unix:{}", path.display()))?;
            tracing::info!(path = %path.display(), "agent host: listening");
            loop {
                let (stream, _) = listener.accept().await?;
                tokio::spawn(serve_conn(Arc::clone(&host), stream));
            }
        }
    }
}

/// Written whole and renamed into place, so a reader never sees half.
fn write_listen_addr(host: &Host, value: &str) -> std::io::Result<()> {
    let path = host.options.state.join(LISTEN_ADDR_FILE);
    let tmp = host.options.state.join(format!("{LISTEN_ADDR_FILE}.tmp"));
    std::fs::write(&tmp, value)?;
    std::fs::rename(tmp, path)
}

pub(super) async fn serve_conn<S>(host: Arc<Host>, stream: S)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let slot = host.admission.admit();
    let evicted = Arc::clone(&slot.evicted);
    // Watched for as long as this connection is served, the pending upgrade
    // included: an upgrade takes the slot when it answers `101`, but this
    // future runs until hyper has flushed that answer and handed the
    // connection over, so a peer that never reads the `101` is still
    // evicted. Once handed over, the link watches the slot it was given.
    let slot = Arc::new(Mutex::new(Some(slot)));
    let watch = async move { evicted.wait().await };
    let service =
        hyper::service::service_fn(move |req| route(Arc::clone(&host), Arc::clone(&slot), req));
    let conn = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(HEADER_WAIT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    tokio::select! {
        served = conn => {
            if let Err(e) = served {
                tracing::debug!(error = %e, "agent host: an HTTP connection ended");
            }
        }
        () = watch => {
            tracing::debug!("agent host: evicted an HTTP connection that never attached");
        }
    }
}

fn plain(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response
}

type Slot = Arc<Mutex<Option<PreAuth>>>;

async fn route(
    host: Arc<Host>,
    slot: Slot,
    req: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if req.method() != Method::GET {
        return Ok(plain(StatusCode::METHOD_NOT_ALLOWED, "GET only\n"));
    }
    match req.uri().path() {
        READY_PATH => Ok(plain(StatusCode::OK, "ok")),
        LINK_PATH => Ok(upgrade(host, slot, req)),
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found\n")),
    }
}

fn upgrade(host: Arc<Host>, slot: Slot, mut req: Request<Incoming>) -> Response<Full<Bytes>> {
    let wants_websocket = req
        .headers()
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let Some(key) = req.headers().get(SEC_WEBSOCKET_KEY).cloned() else {
        return plain(StatusCode::BAD_REQUEST, "a WebSocket upgrade is required\n");
    };
    if !wants_websocket {
        return plain(StatusCode::BAD_REQUEST, "a WebSocket upgrade is required\n");
    }
    if super::link_held_down(&host) {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "the link is held down\n");
    }
    let accept = derive_accept_key(key.as_bytes());
    let on_upgrade = hyper::upgrade::on(&mut req);
    let pre_auth = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    tokio::spawn(async move {
        let upgraded = match &pre_auth {
            // Evicted before the handoff: the connection is dropped by
            // `serve_conn`, and this task ends with it rather than waiting
            // on an upgrade that will not come.
            Some(slot) => tokio::select! {
                upgraded = on_upgrade => upgraded,
                () = slot.evicted() => {
                    tracing::debug!("agent host: evicted a connection while it upgraded");
                    return;
                }
            },
            None => on_upgrade.await,
        };
        match upgraded {
            Ok(upgraded) => {
                let ws = WebSocketStream::from_raw_socket(
                    Metered::new(TokioIo::new(upgraded)),
                    Role::Server,
                    Some(ws_config()),
                )
                .await;
                host.serve_admitted_link(ws, pre_auth).await;
            }
            Err(e) => tracing::debug!(error = %e, "agent host: the upgrade failed"),
        }
    });
    let mut response = plain(StatusCode::SWITCHING_PROTOCOLS, "");
    let headers = response.headers_mut();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    if let Ok(accept) = HeaderValue::from_str(&accept) {
        headers.insert(SEC_WEBSOCKET_ACCEPT, accept);
    }
    response
}

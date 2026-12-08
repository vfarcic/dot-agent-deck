//! PRD #2662 M2: the host's HTTP port. `GET /readyz` answers `200 ok` as
//! soon as the host listens (it boots empty, so it is ready at once: the
//! actor template's wakeup probe). `GET /v1/link` upgrades to the link's
//! WebSocket and hands it to [`Host::serve_link`].

use std::convert::Infallible;
use std::sync::Arc;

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
use crate::agent_link::transport::{LINK_PATH, READY_PATH, ws_config};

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

async fn serve_conn<S>(host: Arc<Host>, stream: S)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |req| route(Arc::clone(&host), req));
    if let Err(e) = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
    {
        tracing::debug!(error = %e, "agent host: an HTTP connection ended");
    }
}

fn plain(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response
}

async fn route(
    host: Arc<Host>,
    req: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if req.method() != Method::GET {
        return Ok(plain(StatusCode::METHOD_NOT_ALLOWED, "GET only\n"));
    }
    match req.uri().path() {
        READY_PATH => Ok(plain(StatusCode::OK, "ok")),
        LINK_PATH => Ok(upgrade(host, req)),
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found\n")),
    }
}

fn upgrade(host: Arc<Host>, mut req: Request<Incoming>) -> Response<Full<Bytes>> {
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
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let ws = WebSocketStream::from_raw_socket(
                    TokioIo::new(upgraded),
                    Role::Server,
                    Some(ws_config()),
                )
                .await;
                host.serve_link(ws).await;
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

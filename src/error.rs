use thiserror::Error;

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Another daemon answered a connect at an endpoint this one was to bind: the
/// source of that `AddrInUse`, which sets it apart from the ones that prove no
/// daemon (colliding paths, an endpoint that could not be probed).
#[derive(Debug, Error)]
#[error("{0}")]
pub struct LiveDaemon(pub String);

impl DaemonError {
    /// Whether the daemon did not start because another one is serving.
    pub fn is_live_daemon(&self) -> bool {
        matches!(self, Self::Io(e) if e.get_ref().is_some_and(|source| source.is::<LiveDaemon>()))
    }
}

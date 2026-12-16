//! PRD #2662 M5b: the daemon's end of the project an agent is given.
//!
//! The host asks for the bundle its `START` named over a logical connection
//! ([`ConnKind::BundleIn`]); [`Core::push_bundle`] answers it from the plan's
//! file, once for each generation and as one of the pane's connections
//! ([`Core::open_conn`]), so it ends with that connection or that generation.
//! The file is read by position, so a restart that asks again gets it whole.
//!
//! [`ConnKind::BundleIn`]: crate::agent_link::frame::ConnKind::BundleIn

use std::os::unix::fs::FileExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::Core;
use crate::agent_link::frame::{CONN_CHUNK, Sequenced};
use crate::substrate::work::CheckoutPlan;

/// How long one piece of a bundle waits for room in the log before the
/// daemon looks again at whether its generation still runs.
const ROOM_TICK: Duration = Duration::from_secs(5);

/// The project one agent is given.
pub(super) struct Project {
    pub(super) plan: CheckoutPlan,
    /// The newest generation whose host was sent the bundle: it is sent once
    /// to each.
    sent_to: AtomicU32,
}

impl Project {
    pub(super) fn new(plan: CheckoutPlan) -> Self {
        Self {
            plan,
            sent_to: AtomicU32::new(0),
        }
    }

    /// Whether `generation`'s host may be sent the bundle, which it then was:
    /// there is one, and it was not sent to that host before.
    pub(super) fn begin_sending(&self, generation: u32) -> bool {
        self.plan.bundle.is_some()
            && self.sent_to.fetch_max(generation, Ordering::SeqCst) < generation
    }
}

impl Core {
    /// Send `generation`'s bundle over the host's connection `conn` and
    /// half-close; whether all of it went. One piece is read at a time, and
    /// waits for room in the log, which comes as the host keeps the ones
    /// before it, so the bundle never fills the log ahead of a signal.
    /// Dropped to end it ([`Core::open_conn`]).
    pub(super) async fn push_bundle(&self, conn: u32, generation: u32) -> bool {
        let Some(project) = self.project.clone() else {
            return false;
        };
        let mut at = 0u64;
        loop {
            let reading = Arc::clone(&project);
            let read = tokio::task::spawn_blocking(move || {
                let file = reading.plan.bundle.as_ref()?;
                let mut bytes = vec![0u8; CONN_CHUNK];
                Some(file.read_at(&mut bytes, at).map(|n| {
                    bytes.truncate(n);
                    bytes
                }))
            })
            .await;
            let bytes = match read {
                Ok(Some(Ok(bytes))) => bytes,
                failed => {
                    tracing::warn!(
                        conn,
                        ?failed,
                        "agent link: the project's bundle could not be read"
                    );
                    return false;
                }
            };
            at += bytes.len() as u64;
            let last = bytes.is_empty();
            let body = if last {
                Sequenced::ConnEof { conn }
            } else {
                Sequenced::ConnData { conn, bytes }
            };
            if !self.push_for(generation, body).await {
                return false;
            }
            if last {
                return true;
            }
        }
    }

    /// Whether a generation's project is still being checked out on its
    /// host. Suspending the host then would cut the connection that carries
    /// it.
    pub(super) fn checking_out(&self) -> bool {
        self.lock_gens()
            .values()
            .any(|g| g.preparing && g.exit.is_none())
    }

    /// Push `body` once there is room, for as long as `generation` runs;
    /// whether it was pushed.
    async fn push_for(&self, generation: u32, body: Sequenced) -> bool {
        loop {
            let by = tokio::time::Instant::now() + ROOM_TICK;
            if self.end.push_waiting(body.clone(), by).await.is_some() {
                return true;
            }
            if self.exit_status(generation).is_some() {
                return false;
            }
        }
    }
}

//! PRD #2662 M5b: the daemon's end of an agent's project.
//!
//! The host asks for the bundle its `START` named over a logical connection
//! ([`ConnKind::BundleIn`]); [`Core::send_bundle`] answers it from the plan's
//! file. It is read by position, so a restart that asks again gets it whole.
//!
//! [`ConnKind::BundleIn`]: crate::agent_link::frame::ConnKind::BundleIn

use std::os::unix::fs::FileExt as _;
use std::sync::Arc;
use std::time::Duration;

use super::Core;
use crate::agent_link::frame::{CONN_CHUNK, Sequenced};

/// How long one piece of a bundle waits for room in the log before the
/// daemon looks again at whether its generation still runs.
const ROOM_TICK: Duration = Duration::from_secs(5);

impl Core {
    /// The host's `BundleIn` connection `conn`: send `generation`'s bundle
    /// over it and half-close, in the background. Each piece waits for room
    /// in the log, which comes as the host keeps the ones before it, so the
    /// bundle never fills the log ahead of a signal. A connection for a
    /// generation that is not the newest running one, or a pane without a
    /// bundle, is closed.
    pub(super) fn send_bundle(self: &Arc<Self>, conn: u32, generation: u32) {
        let plan = self
            .checkout
            .clone()
            .filter(|plan| plan.bundle.is_some() && self.identity_of(Some(generation)).is_some());
        let Some(plan) = plan else {
            tracing::warn!(
                conn,
                generation,
                "agent link: the host asked for a project the deck does not send it"
            );
            return self.tell_closed(conn);
        };
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let mut at = 0u64;
            loop {
                let reading = Arc::clone(&plan);
                let read = tokio::task::spawn_blocking(move || {
                    let file = reading.bundle.as_ref().expect("checked above");
                    let mut bytes = vec![0u8; CONN_CHUNK];
                    file.read_at(&mut bytes, at).map(|n| {
                        bytes.truncate(n);
                        bytes
                    })
                })
                .await;
                let bytes = match read {
                    Ok(Ok(bytes)) => bytes,
                    failed => {
                        tracing::warn!(
                            conn,
                            ?failed,
                            "agent link: the project's bundle could not be read"
                        );
                        return core.tell_closed(conn);
                    }
                };
                at += bytes.len() as u64;
                let last = bytes.is_empty();
                let body = if last {
                    Sequenced::ConnEof { conn }
                } else {
                    Sequenced::ConnData { conn, bytes }
                };
                if !core.push_for(generation, body).await || last {
                    return;
                }
            }
        });
    }

    /// Whether the newest generation's project is still being checked out on
    /// its host. Suspending the host then would cut the checkout's
    /// connections.
    pub(super) fn work_in_flight(&self) -> bool {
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

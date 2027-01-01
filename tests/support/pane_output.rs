//! What an attached pane writes, read so that a wait with a limit loses
//! nothing (PRD #2829).
//!
//! A frame comes as a header and then its bytes, and `read_frame` holds what
//! it has read of one. Dropping it at a time limit drops that part: the frame
//! is lost, and the next read takes its bytes for a header. So a task of its
//! own reads the frames, and a wait only takes what the task has read.

use std::time::Duration;

use dot_agent_deck::daemon_protocol::{
    KIND_GEOMETRY, KIND_STREAM_END, KIND_STREAM_OUT, KIND_STREAM_REJECT, read_frame,
};
use tokio::io::AsyncRead;
use tokio::sync::mpsc;

/// What a wait for a pane's next output came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Output(Vec<u8>),
    /// Nothing came in time. What comes later is not lost.
    Quiet,
    /// The stream is over, and why.
    Ended(String),
}

pub struct PaneOutput {
    frames: mpsc::UnboundedReceiver<Next>,
    reader: tokio::task::JoinHandle<()>,
}

impl PaneOutput {
    /// Read the frames of an attached pane from `rd`. Called on a runtime.
    pub fn read(mut rd: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let (tx, frames) = mpsc::unbounded_channel();
        let reader = tokio::spawn(async move {
            loop {
                let next = match read_frame(&mut rd).await {
                    Ok(Some((KIND_STREAM_OUT, bytes))) => Next::Output(bytes),
                    Ok(Some((KIND_GEOMETRY | KIND_STREAM_REJECT, _))) => continue,
                    Ok(Some((KIND_STREAM_END, why))) => Next::Ended(format!(
                        "the deck ended it: {:?}",
                        String::from_utf8_lossy(&why)
                    )),
                    Ok(Some((kind, _))) => Next::Ended(format!("a frame of kind {kind:#04x}")),
                    Ok(None) => Next::Ended("the connection closed".into()),
                    Err(why) => Next::Ended(format!("{why:?}")),
                };
                let over = matches!(next, Next::Ended(_));
                if tx.send(next).is_err() || over {
                    return;
                }
            }
        });
        Self { frames, reader }
    }

    /// The pane's next output, waiting for it up to `limit`.
    pub async fn next(&mut self, limit: Duration) -> Next {
        match tokio::time::timeout(limit, self.frames.recv()).await {
            Ok(Some(next)) => next,
            Ok(None) => Next::Ended("it had ended before".into()),
            Err(_) => Next::Quiet,
        }
    }
}

impl Drop for PaneOutput {
    fn drop(&mut self) {
        // It holds the connection's read half.
        self.reader.abort();
    }
}

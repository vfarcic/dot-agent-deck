//! What an attached pane writes, read so that a wait with a limit loses
//! nothing (PRD #2829).
//!
//! A frame comes as a header and then its bytes, and `read_frame` holds what
//! it has read of one. Dropping it at a time limit drops that part: the frame
//! is lost, and the next read takes its bytes for a header. So a task of its
//! own reads the frames, and a wait only takes what the task has read.

use std::time::{Duration, Instant};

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
    /// The stream is over, or the deck refused input, and why. Nothing is read
    /// after either.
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
                    Ok(Some((KIND_GEOMETRY, _))) => continue,
                    Ok(Some((KIND_STREAM_REJECT, why))) => Next::Ended(format!(
                        "the deck refused input: {:?}",
                        String::from_utf8_lossy(&why)
                    )),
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

    /// The pane's next output, waiting for it up to `limit`. With no time left
    /// it takes nothing, even where output is queued: a caller that waits for
    /// one thing among others would else run on for as long as the pane writes.
    pub async fn next(&mut self, limit: Duration) -> Next {
        if limit.is_zero() {
            return Next::Quiet;
        }
        match tokio::time::timeout(limit, self.frames.recv()).await {
            Ok(Some(next)) => next,
            Ok(None) => Next::Ended("it had ended before".into()),
            Err(_) => Next::Quiet,
        }
    }

    /// Wait up to `limit` for `text` in `shown`, to which the pane's output is
    /// added, and drop what comes before it and the text itself. What `shown`
    /// holds already is searched whatever the limit is.
    pub async fn wait_for(
        &mut self,
        shown: &mut String,
        text: &str,
        limit: Duration,
    ) -> Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(at) = shown.find(text) {
                shown.drain(..at + text.len());
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next(left).await {
                Next::Output(bytes) => shown.push_str(&String::from_utf8_lossy(&bytes)),
                other => {
                    return Err(format!(
                        "the pane never showed {text:?} ({other:?}); it shows {shown:?}"
                    ));
                }
            }
        }
    }
}

impl Drop for PaneOutput {
    fn drop(&mut self) {
        // It holds the connection's read half.
        self.reader.abort();
    }
}

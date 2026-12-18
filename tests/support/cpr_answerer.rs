//! A test-owned client that answers a pane's cursor position queries as the
//! desktop app's terminal does (xterm.js answers `CSI 6 n` and its `onData`
//! forwards the reply to the pane). Shared by the lane-2 real-Codex harness
//! (`codex_installed.rs`) and the lane-1 CPR stand-in tests
//! (`tests/e2e_inbox_redraw_wait.rs`, `inbox/probe/105`). It stands in for a
//! desktop; it is not the desktop's own answer path.
#![allow(dead_code)] // Each test file uses its own subset.

use std::time::Duration;

/// A client attached to a pane that answers every cursor position query
/// (`CSI 6 n`, `CSI ? 6 n`) in the pane's output with the cursor where its
/// own terminal model puts it, as the desktop app's terminal does. The TUI
/// answers none, so without this a TUI-attached deck is, for these queries,
/// headless. **Test-owned, and not C1 coverage**: it stands in for a
/// desktop; it is not the desktop's own answer path.
pub struct CprAnswerer {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    answered: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    replies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    streaming: std::sync::Arc<std::sync::atomic::AtomicBool>,
    size: std::sync::Arc<std::sync::Mutex<(u16, u16)>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CprAnswerer {
    /// Attach to `agent` on `socket` with a terminal model of `rows` ×
    /// `cols`, and answer cursor position queries from now on.
    pub fn attach(socket: &std::path::Path, agent: &str, rows: u16, cols: u16) -> Self {
        Self::attach_answering(socket, agent, rows, cols, &[])
    }

    /// [`Self::attach`], also answering each query in `fixed` with its reply.
    pub fn attach_answering(
        socket: &std::path::Path,
        agent: &str,
        rows: u16,
        cols: u16,
        fixed: &'static [(&'static [u8], &'static str)],
    ) -> Self {
        use dot_agent_deck::daemon_protocol::{
            AttachRequest, KIND_REQ, KIND_STREAM_IN, KIND_STREAM_OUT,
        };
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let mut stream =
            std::os::unix::net::UnixStream::connect(socket).expect("connect to the attach socket");
        let request = AttachRequest::AttachStream {
            id: agent.to_string(),
            rows: None,
            cols: None,
            geometry_updates: false,
            client_id: None,
            shown: None,
        };
        let payload = serde_json::to_vec(&request).unwrap();
        let mut header = [0u8; 5];
        header[0] = KIND_REQ;
        header[1..].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        stream.write_all(&header).unwrap();
        stream.write_all(&payload).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let answered = Arc::new(AtomicUsize::new(0));
        let replies = Arc::new(Mutex::new(Vec::new()));
        let replies_t = replies.clone();
        let streaming = Arc::new(AtomicBool::new(false));
        let streaming_t = streaming.clone();
        let size = Arc::new(Mutex::new((rows, cols)));
        let (stop_t, answered_t, size_t) = (stop.clone(), answered.clone(), size.clone());
        let thread = std::thread::spawn(move || {
            let mut writer = stream.try_clone().unwrap();
            let mut model = dot_agent_deck::vt_grid::parser(rows, cols, 0);
            let mut model_size = (rows, cols);
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 16384];
            let mut tail: Vec<u8> = Vec::new();
            while !stop_t.load(Ordering::Relaxed) {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
                while buf.len() >= 5 {
                    let len = u32::from_be_bytes(buf[1..5].try_into().unwrap()) as usize;
                    if buf.len() < 5 + len {
                        break;
                    }
                    let kind = buf[0];
                    let body: Vec<u8> = buf[5..5 + len].to_vec();
                    buf.drain(..5 + len);
                    if kind != KIND_STREAM_OUT {
                        continue;
                    }
                    streaming_t.store(true, Ordering::Relaxed);
                    let wanted = *size_t.lock().unwrap();
                    if wanted != model_size {
                        dot_agent_deck::vt_grid::set_size(model.screen_mut(), wanted.0, wanted.1);
                        model_size = wanted;
                    }
                    // Feed up to each query, answer it from the model's cursor.
                    // A query split across frames is found with the previous
                    // frame's last bytes (`tail`).
                    let mut joined = std::mem::take(&mut tail);
                    let fed_from = joined.len();
                    joined.extend_from_slice(&body);
                    let mut fed = fed_from;
                    let mut at = 0;
                    while let Some(found) = find_query(&joined[at..], fixed) {
                        let end = at + found.1;
                        if end > fed {
                            model.process(&joined[fed..end]);
                            fed = end;
                        }
                        let (row, col) = model.screen().cursor_position();
                        let reply = found
                            .2
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("\x1b[{};{}R", row + 1, col + 1));
                        let mut header = [0u8; 5];
                        header[0] = KIND_STREAM_IN;
                        header[1..].copy_from_slice(&(reply.len() as u32).to_be_bytes());
                        if writer.write_all(&header).is_err()
                            || writer.write_all(reply.as_bytes()).is_err()
                        {
                            return;
                        }
                        replies_t.lock().unwrap().push(reply);
                        answered_t.fetch_add(1, Ordering::Relaxed);
                        at = end;
                    }
                    if fed < joined.len() {
                        model.process(&joined[fed..]);
                    }
                    let keep = joined.len().saturating_sub(12).max(at);
                    tail = joined[keep..].to_vec();
                    // Bytes already fed must not be fed again: keep them only
                    // to find a split query, then skip them next time.
                    tail = if ends_in_query_prefix(&tail, fixed) {
                        tail
                    } else {
                        Vec::new()
                    };
                }
            }
        });
        Self {
            stop,
            answered,
            replies,
            streaming,
            size,
            thread: Some(thread),
        }
    }

    /// How many queries it has answered.
    pub fn answered(&self) -> usize {
        self.answered.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the pane's output has reached it.
    pub fn streaming(&self) -> bool {
        self.streaming.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The replies it has sent, in order.
    pub fn replies(&self) -> Vec<String> {
        self.replies.lock().unwrap().clone()
    }

    /// The pane's terminal is now `rows` × `cols`.
    pub fn resize(&self, rows: u16, cols: u16) {
        *self.size.lock().unwrap() = (rows, cols);
    }
}

impl Drop for CprAnswerer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const CPR_QUERIES: [&[u8]; 2] = [b"\x1b[6n", b"\x1b[?6n"];

/// The first query in `bytes`: its start, its end, and its fixed reply (a
/// cursor position query has none).
fn find_query(
    bytes: &[u8],
    fixed: &'static [(&'static [u8], &'static str)],
) -> Option<(usize, usize, Option<&'static str>)> {
    CPR_QUERIES
        .iter()
        .map(|query| (*query, None))
        .chain(fixed.iter().map(|(query, reply)| (*query, Some(*reply))))
        .filter_map(|(query, reply)| {
            let at = bytes.windows(query.len()).position(|w| w == query)?;
            Some((at, at + query.len(), reply))
        })
        .min_by_key(|(at, ..)| *at)
}

/// Whether `tail` ends with the start of a query, which the next frame may
/// complete.
fn ends_in_query_prefix(tail: &[u8], fixed: &[(&[u8], &str)]) -> bool {
    tail.iter().rposition(|b| *b == 0x1b).is_some_and(|i| {
        let rest = &tail[i..];
        CPR_QUERIES
            .iter()
            .copied()
            .chain(fixed.iter().map(|(query, _)| *query))
            .any(|query| query.len() > rest.len() && query.starts_with(rest))
    })
}

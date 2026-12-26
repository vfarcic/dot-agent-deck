#![cfg(all(feature = "e2e", unix))]

//! Synthetic attach-handler scheduling coverage: no agent or daemon process.

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;
#[path = "../src/test_temp.rs"]
mod test_temp;

use dot_agent_deck::agent_pty::AgentPtyRegistry;
use dot_agent_deck::daemon_protocol::{
    KIND_REQ, KIND_RESP, PROTOCOL_VERSION, read_frame, serve_attach, write_frame,
};
use dot_agent_deck::platform::ipc::{IpcListener, IpcStream};
use dot_agent_deck::request_origin::{Lookups, test_lookups};
use serde_json::{Value, json};
use spec::spec;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Progress {
    entered: bool,
    released: bool,
    replied_while_blocked: bool,
}

struct Probe {
    state: Mutex<Progress>,
    changed: Condvar,
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

static PROBE: Mutex<Option<Arc<Probe>>> = Mutex::new(None);

fn blocked_parent(_: u32) -> Option<u32> {
    let probe = PROBE.lock().unwrap().as_ref().unwrap().clone();
    // Taken in its own statement, so the `entered` lock is released before
    // this call blocks: every accepted connection runs a lookup (PRD #1886),
    // and the others must not wait on this one's lock.
    let entered = probe.entered.lock().unwrap().take();
    if let Some(entered) = entered {
        let mut state = probe.state.lock().unwrap();
        state.entered = true;
        probe.changed.notify_all();
        entered.send(()).unwrap();
        while !state.released {
            state = probe.changed.wait(state).unwrap();
        }
    }
    Some(1)
}

async fn request(stream: &mut IpcStream, body: Value) -> Value {
    write_frame(stream, KIND_REQ, &serde_json::to_vec(&body).unwrap())
        .await
        .unwrap();
    let (kind, body) = read_frame(stream).await.unwrap().expect("attach reply");
    assert_eq!(kind, KIND_RESP);
    serde_json::from_slice(&body).unwrap()
}

/// Scenario: On a single-worker attach server, a person's connection pauses inside the process-table lookup that places it when it is accepted (PRD #1886), with an identity-free Dismiss request queued behind it. A second client, connecting once that lookup is blocked, must receive its Hello reply while the lookup is still blocked; the same request with an immediate lookup is the control.
#[spec("journal/restore/216")]
#[tokio::test(flavor = "current_thread")]
async fn journal_restore_216_a_blocked_origin_lookup_does_not_stall_another_client() {
    child_lifetime_bound::arm();
    for blocked in [false, true] {
        let root = test_temp::tempdir().unwrap();
        let endpoint = root.path().join("origin-worker.sock");
        let listener = IpcListener::bind(&endpoint).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let probe = Arc::new(Probe {
            state: Mutex::new(Progress::default()),
            changed: Condvar::new(),
            entered: Mutex::new(Some(entered_tx)),
        });
        *PROBE.lock().unwrap() = Some(probe.clone());
        let _lookup = test_lookups::install(
            &registry,
            Lookups {
                session_of: |_| Some(1),
                parent_of: if blocked { blocked_parent } else { |_| Some(1) },
                ended: |_| false,
            },
        );
        let (events, _) = tokio::sync::broadcast::channel(16);
        let server = tokio::spawn(serve_attach(listener, registry.clone(), events));
        let mut guarded = IpcStream::connect(&endpoint).await.unwrap();
        let watchdog = blocked.then(|| {
            let probe = probe.clone();
            std::thread::spawn(move || {
                let state = probe.state.lock().unwrap();
                let (state, _) = probe
                    .changed
                    .wait_timeout_while(state, Duration::from_secs(10), |state| !state.entered)
                    .unwrap();
                // This timeout releases a deadlock; the assertion below is
                // event ordering, not a latency or throughput threshold.
                let (mut state, _) = probe
                    .changed
                    .wait_timeout_while(state, Duration::from_secs(3), |state| {
                        !state.replied_while_blocked
                    })
                    .unwrap();
                state.released = true;
                probe.changed.notify_all();
            })
        });
        let checking = tokio::spawn(async move {
            request(
                &mut guarded,
                json!({"op":"dismiss-interrupted", "all":true}),
            )
            .await
        });
        if blocked {
            tokio::time::timeout(Duration::from_secs(15), entered_rx)
                .await
                .expect("the guarded request must enter its origin check")
                .expect("the handler reached its ancestry lookup");
        }
        // PRD #1886: a connection is placed when it is accepted, so the second
        // client connects only once the guarded one's lookup is the one that
        // blocked, rather than racing it to the first lookup.
        let mut other = IpcStream::connect(&endpoint).await.unwrap();
        let hello = request(
            &mut other,
            json!({"op":"hello", "client_version":PROTOCOL_VERSION}),
        )
        .await;
        assert_eq!(hello["ok"], true, "another client receives Hello: {hello}");
        let progressed = {
            let mut state = probe.state.lock().unwrap();
            state.replied_while_blocked = !state.released;
            probe.changed.notify_all();
            state.replied_while_blocked
        };
        if let Some(watchdog) = watchdog {
            watchdog.join().unwrap();
        }
        assert!(
            checking.await.unwrap().is_object(),
            "the guarded request replies after its lookup finishes"
        );
        server.abort();
        *PROBE.lock().unwrap() = None;
        assert!(
            !blocked || progressed,
            "another client's Hello reply must arrive before the blocked origin lookup is released; the origin check stalled the current-thread runtime"
        );
    }
}

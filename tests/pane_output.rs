//! The reader the Windows pane tests watch a pane with
//! (`support/pane_output.rs`), on every system.

#[path = "support/pane_output.rs"]
mod pane_output;

use std::time::Duration;

use dot_agent_deck::daemon_protocol::{
    KIND_GEOMETRY, KIND_STREAM_END, KIND_STREAM_OUT, KIND_STREAM_REJECT, write_frame,
};
use pane_output::{Next, PaneOutput};
use tokio::io::AsyncWriteExt as _;

const LIMIT: Duration = Duration::from_secs(10);

/// A wait that ends between a frame's header and its bytes, which are written
/// one after the other, loses neither that frame nor the one behind it.
#[tokio::test]
async fn a_wait_that_ends_inside_a_frame_loses_nothing() {
    let (mut deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    let prompt = b"\x1b[4;1HPS C:\\> ";

    let mut header = vec![KIND_STREAM_OUT];
    header.extend((prompt.len() as u32).to_be_bytes());
    deck.write_all(&header).await.unwrap();
    assert_eq!(output.next(Duration::from_millis(50)).await, Next::Quiet);

    deck.write_all(prompt).await.unwrap();
    write_frame(&mut deck, KIND_STREAM_OUT, b"next")
        .await
        .unwrap();
    assert_eq!(output.next(LIMIT).await, Next::Output(prompt.to_vec()));
    assert_eq!(output.next(LIMIT).await, Next::Output(b"next".to_vec()));
}

/// A stream that is over says so, and is not taken for a quiet pane.
#[tokio::test]
async fn a_stream_that_is_over_is_not_a_quiet_one() {
    let (deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    drop(deck);
    for _ in 0..2 {
        let next = output.next(LIMIT).await;
        assert!(matches!(next, Next::Ended(_)), "{next:?}");
    }
}

/// Frames written just before the stream ends all come, in order, before the
/// end does.
#[tokio::test]
async fn frames_right_before_the_end_all_come_first() {
    let (mut deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    for bytes in [b"one", b"two", b"six"] {
        write_frame(&mut deck, KIND_STREAM_OUT, bytes)
            .await
            .unwrap();
    }
    write_frame(&mut deck, KIND_STREAM_END, b"timeout")
        .await
        .unwrap();
    drop(deck);
    for bytes in [b"one", b"two", b"six"] {
        assert_eq!(output.next(LIMIT).await, Next::Output(bytes.to_vec()));
    }
    let end = output.next(LIMIT).await;
    assert!(
        matches!(&end, Next::Ended(why) if why.contains("timeout")),
        "{end:?}"
    );
}

/// A payload cut short is the end of the stream, and is not shown as output.
#[tokio::test]
async fn a_payload_cut_short_is_an_end_and_not_output() {
    let (mut deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    deck.write_all(&[KIND_STREAM_OUT, 0, 0, 0, 9])
        .await
        .unwrap();
    deck.write_all(b"half").await.unwrap();
    drop(deck);
    let next = output.next(LIMIT).await;
    assert!(
        matches!(&next, Next::Ended(why) if why.contains("UnexpectedEof")),
        "{next:?}"
    );
}

/// A wait with no time left takes none of the output that is queued, so a pane
/// that keeps writing something else cannot hold it past its limit. What it
/// left is there for the next wait, and what is shown already is still found.
#[tokio::test]
async fn a_wait_ends_at_its_limit_whatever_is_queued() {
    let (mut deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    for bytes in ["first", "other", "other", "wanted"] {
        write_frame(&mut deck, KIND_STREAM_OUT, bytes.as_bytes())
            .await
            .unwrap();
    }
    let mut shown = String::new();
    output.wait_for(&mut shown, "first", LIMIT).await.unwrap();
    // Time for the reader to queue the rest.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let late = output.wait_for(&mut shown, "wanted", Duration::ZERO).await;
    assert!(
        matches!(&late, Err(why) if why.contains("Quiet")),
        "{late:?}"
    );
    assert_eq!(shown, "");
    assert_eq!(output.next(Duration::ZERO).await, Next::Quiet);

    output.wait_for(&mut shown, "other", LIMIT).await.unwrap();
    shown.push_str("already here");
    output
        .wait_for(&mut shown, "already", Duration::ZERO)
        .await
        .unwrap();
    output.wait_for(&mut shown, "wanted", LIMIT).await.unwrap();
}

/// Input the deck refused fails the wait with the deck's reason, whatever the
/// pane writes after it. A frame about the pane's size does not.
#[tokio::test]
async fn refused_input_ends_the_wait_with_the_reason() {
    let (mut deck, viewer) = tokio::io::duplex(1024);
    let mut output = PaneOutput::read(viewer);
    for (kind, bytes) in [
        (KIND_GEOMETRY, &b"size"[..]),
        (KIND_STREAM_OUT, b"before"),
        (KIND_STREAM_REJECT, b"history-only"),
        (KIND_STREAM_OUT, b"after"),
    ] {
        write_frame(&mut deck, kind, bytes).await.unwrap();
    }
    assert_eq!(output.next(LIMIT).await, Next::Output(b"before".to_vec()));
    let refused = output.wait_for(&mut String::new(), "after", LIMIT).await;
    assert!(
        matches!(&refused, Err(why) if why.contains("refused") && why.contains("history-only")),
        "{refused:?}"
    );
}

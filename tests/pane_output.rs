//! The reader the Windows pane tests watch a pane with
//! (`support/pane_output.rs`), on every system.

#[path = "support/pane_output.rs"]
mod pane_output;

use std::time::Duration;

use dot_agent_deck::daemon_protocol::{KIND_STREAM_END, KIND_STREAM_OUT, write_frame};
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

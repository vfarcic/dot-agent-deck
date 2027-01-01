# crossterm 0.29.0, patched

This directory is crossterm 0.29.0 as published on crates.io (upstream commit `36d95b26a26e64b0f8c12edfe11f410a6d56a812`), with code changes in three files, `src/event/source/unix/mio.rs`, `src/event.rs` and `src/event/sys/windows/parse.rs`, and one warning fix ("Checking it" lists the rest). The root `Cargo.toml` puts it in place of the registry crate with `[patch.crates-io]`, so both the deck and `ratatui-crossterm` build against it. It is excluded from the workspace, so the workspace's fmt and clippy gates do not run on it.

## What the patch fixes

Two ways input could sit unread in the terminal until the user typed something else: a key typed right after a terminal resize, and the end of a burst of input longer than one read (1,024 bytes) that was already waiting when the deck read it. The TUI looked frozen to those keys; the next keystroke released them, or for a long burst only the next 1,024 bytes of it.

The mio event source handles one batch of readiness events per `poll`. Upstream returned from inside that loop as soon as it met the SIGWINCH token, or as soon as the terminal token yielded one parsed event. Any token later in the same batch was never handled, and mio's readiness is edge-triggered (epoll `EPOLLET` on Linux, kqueue `EV_CLEAR` on macOS), so it was not reported again: unread terminal bytes stayed unread until new input raised a new edge, and a SIGWINCH queued behind input waited for the next resize. A batch holds both when a resize and a keystroke arrive while the event loop is busy, for example while it is drawing the frame for the resize before.

The patched loop handles every token in the batch first: for the terminal it makes one read that takes bytes; for a SIGWINCH it queues a `Resize` in the parser's event queue in batch order; then it returns the first queued event. The next call returns the rest before it polls again. An error from measuring the terminal or a waker interrupt is returned after the batch rather than in the middle of it, so input read in the same batch stays queued for the next call.

The long burst (PRD #2662, found when the KinD test `substrate/kind/033` stalled on a loaded machine): a read takes at most the buffer's 1,024 bytes, and upstream returned as soon as a read had parsed an event. When more than that was waiting, the rest raised no new edge, so it stayed unread. On a busy machine everything a test or an unbracketed paste sends can be waiting by the time the deck reads: the New agent form then held the first 1,024 bytes and never saw the rest of the command or the Enter after it.

So before each wait the loop asks the terminal, with `FIONREAD` (`unread_input`), whether it still holds bytes. When it does, the loop polls without waiting, which still reports a SIGWINCH or a waker, and then reads the terminal even if the batch does not name it. Nothing has to be remembered between calls: the kernel holds the answer, so returning early, with a resize, an error or a timeout, loses no input. Asking does not block, and when nothing is waiting the poll waits as upstream's did. When `FIONREAD` fails, bytes a read left behind wait for the next edge.

One read per batch is also the bound. The first version of this fix read on until the terminal was empty, and input that kept coming then held back the first event, and every resize, while the queue grew. Now the parser gains at most one read's worth of events before the first is returned. A paste longer than one read takes several, and the call can time out between them; the part already read stays in the parser, and the paste is delivered once, whole, when its end arrives.

The terminal descriptor is blocking, so nothing may read on to `WouldBlock`: the next read would wait for the user's next key. (A first version of this patch did, and the deck never drew its dashboard.) Upstream's `WouldBlock` arm stays in place but does not fire on a real terminal.

Unchanged on purpose: the read loop still has no break on `Ok(0)`. A hung-up terminal spins there as it did upstream, and the deck's hangup watchdog (`src/terminal_hangup.rs`) ends the TUI from another thread.

The unfinished paste (PRD #2662): a bracketed paste is one event, delivered when its end marker arrives, and upstream kept its text in the parser until then with no bound, so a paste whose end never came grew the deck's memory with everything typed or sent after it. Now a paste whose text passes `MAX_PASTE_BYTES` (8 MiB, in `src/event.rs`) is dropped where it stands: the buffer is let go, one `Event::PasteDropped` is queued, which the deck shows as a notice, and what follows is read past, without being kept, up to and including the paste's end marker. After it, input is parsed as before. A paste at or under the limit is delivered whole, as upstream does. What this does not change: while a paste's end has not come, the bytes after its start are the paste's, so typing goes into it. Upstream does that too, and nothing in the input says a paste was cut short.

## What the Windows patch fixes

Characters that never reached a Windows program (PRD #2828), all in `src/event/sys/windows/parse.rs`:

- **A character the keyboard layout does not have**, pasted into a console or typed as an Alt code, arrives as one record: the release of Alt, carrying the character. Upstream reports it as a key release, which programs ignore. Patched: a press.
- **A character outside the Basic Multilingual Plane**, such as most emoji, can arrive as its two UTF-16 halves, each pressed and released. Upstream takes the first half's release for the second half and drops both. Patched: releases of a half are ignored.
- **A character typed with AltGr**, such as `@` on a German keyboard, carries Ctrl and Alt. Upstream passes them on, which turns it into a shortcut. Patched: the two are removed when the record carries a printable character, which a Ctrl+Alt shortcut's record does not.
- **An escape character without a key.** The old console, pasting into an ssh session, puts `ESC[200~` and `ESC[201~` around the text as records that carry a character and no key code. Upstream looks up which character the key stands for, finds none and drops the escape character, so the rest of the mark reads as typed text. Patched: `KeyCode::Char('\u{1b}')`, which the Escape key never produces (that is `KeyCode::Esc`), so `src/terminal_input.rs` can tell the two apart.

`terminal_input`'s Windows test (`src/terminal_input_tests.rs`) covers the four through a real pseudoconsole. This part stays when the Unix patch is dropped, unless the release that fixes one fixes the other.

## Why a patched copy

- No crossterm release fixes the stranded input. 0.29.0 is the newest on crates.io, and crossterm's `master` still returns from inside the batch loop (checked 2026-10-25).
- The `use-dev-tty` event source uses level-triggered `poll(2)` and so does not strand input, but its `try_read` never polls when the timeout is zero, so `event::poll(Duration::ZERO)` returns `false` unless an event is already queued. The deck relies on zero-timeout polls to drain input bursts and detect pastes.
- The deck cannot work around it from outside: crossterm's event source and parser are private, and the stranded bytes only reach crossterm through a new readiness edge. The same holds for the unfinished paste: the deck sees nothing of it before its end.

## Checking it

`git diff --no-index --ignore-cr-at-eol` against the registry copy (`~/.cargo/registry/src/*/crossterm-0.29.0`) shows the whole change: in `src/event/source/unix/mio.rs`, the `try_read` loop, an `unread_input` function the loop asks before it waits, a `terminal_size` function the SIGWINCH arm measures through (the tests give it a size or a failure), the parser's `drop_oversized_paste` and `paste_end_matched` with the `dropping_paste` state they keep, and a test module at the end; in `src/event.rs`, `Event::PasteDropped` and `MAX_PASTE_BYTES`; in `src/event/sys/windows/parse.rs`, the four places marked "Patched"; in `src/terminal/sys/unix.rs`, the parentheses around a closure body in `window_size` removed, which current rustc's `unused_parens` lint reports — the registry crate's warnings are capped by cargo, and this path copy's are not, so it printed in every build of the deck; in `Cargo.toml`, the `[[example]]` entries removed (the examples, README, CHANGELOG and docs are not copied) and an empty `[workspace]` table added so cargo can run the crate on its own; a `Cargo.lock` for the crate's own tests, and a `.gitignore` for the target directory they write; and this file. The copy is stored with LF line endings, which the repository's `.gitattributes` requires; upstream's sources are CRLF.

The test module reproduces the batch cases on Linux, over a blocking socket as the stand-in terminal, and checks the exact events delivered, in order and once each: a key behind a SIGWINCH (upstream stranded it), a SIGWINCH behind a key (upstream lost it), a paste longer than two reads behind a SIGWINCH (an earlier version of this patch stranded its tail), a failed measurement with a key in the same batch (the key still arrives, after the error), a failed measurement between two reads of one burst (the rest still arrives), and a resize while input keeps coming (delivered after at most two reads' worth of keys). Three more tests cover long input: 1,069 keys waiting before the source reads all arrive with nothing written after (upstream delivered 1,024); two mebibytes sent without a pause give their first key while the sender is still sending, with less than one read's worth queued, and all arrive; and a paste whose end has not come does not hold the call past its timeout. Two parser tests cover the limit: a paste one byte over it is dropped with one event, its buffer let go, and a key after its end arrives; one at the limit, its end marker split between reads, is delivered whole. CI runs it in the `test` job, `--locked` to this directory's `Cargo.lock`, which pins the dev-dependencies the deck's lock does not carry. Run it by hand after changing this copy:

```sh
cargo test --locked --manifest-path vendor/crossterm/Cargo.toml --lib event::source::unix::mio::tests
```

CI runs that module and not upstream's whole suite: two of upstream's colour tests (`test_parse_ansi_fg`, `test_parse_ansi_bg`) read `NO_COLOR` while another test in the same process sets it, and failed in one of a dozen local runs of the suite.

The deck-level checks are `resize/sigwinch/004` (`tests/e2e_resize_input.rs`) for the resize and `substrate/pane/003` (`tests/e2e_substrate_agent.rs`) for the long burst, and `prompt/pane-input/045` (`tests/e2e_pane_input.rs`) for the paste over the limit, which lane 1 runs.

## Keeping it applied and audited

While this copy exists, two checks stand in for what the registry crate got for free:

- **That the patch applies.** `[patch.crates-io]` applies only while this copy's version satisfies what the dependents ask for. When it does not, after a crossterm bump for example, cargo uses the registry crate and only prints a warning. `tests/vendored_crates.rs` (in `cargo test-fast`) fails when `Cargo.lock`'s crossterm entry is not this copy, so a Renovate bump PR goes red until the patch is re-applied to the new version or dropped.
- **Advisories for the upstream version.** `cargo audit` skips lock entries without a crates.io source (checked in cargo-audit 0.22.2, which CI installed when this was written), so the ordinary scan no longer covers crossterm. `scripts/audit-vendored-upstream.sh`, which CI runs next to `cargo audit` (a step in the `security` job), audits a copy of `Cargo.lock` that gives this crate its crates.io source back. That checks RustSec's advisories against upstream crossterm 0.29.0. It does not authenticate this copy, and an advisory it reports has to be read against the patch: fix it here, take the upstream release and re-apply or drop the patch, or record why it does not apply.

The obligation that goes with the copy: when crossterm publishes a release or an advisory, read it against this directory, as nothing updates the copy on its own.

## Dropping it

When a crossterm release handles the whole readiness batch, goes back for input a full read left behind, and bounds an unfinished paste, delete this directory, the `[patch.crates-io]` entry, its entry in `tests/vendored_crates.rs` and the CI step that runs this crate's test, and keep `resize/sigwinch/004`, `substrate/pane/003` and `prompt/pane-input/045`, whose notice then needs the release's own signal in place of `Event::PasteDropped`. Before any crossterm bump, read the root `Cargo.toml` comment on the `crossterm` pin.

## License

MIT, as upstream; see `LICENSE`.

#![cfg(all(feature = "e2e", target_os = "linux"))]

//! What Claude Code draws around its empty input box must not hold a Fleet
//! press, and must never let one be typed over the user's text. Driven
//! through the real daemon, its composer probe and a native synthetic
//! composer, which draws the notices with the cells Claude Code 2.1.353 was
//! recorded drawing at 145 columns on 2026-12-19.
dot_agent_deck_test_harness::link!(then = live::native_entry);
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/live_segments.rs"]
mod live;

use live::{Fixture, WAIT};
use serde_json::{Value, json};
use spec::spec;
use std::fs;
use std::time::{Duration, Instant};

const PANE: &str = "live-segments";
const ENV: &[(&str, &str)] = &[("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000")];

/// The rows the synthetic composer draws its box on, counted from one: the
/// row above the upper rule, and the status row under the lower one.
const ABOVE_BOX: u16 = 24;
const STATUS_ROW: u16 = 28;

/// Claude Code's tip on the row above the box: one run, aligned right two
/// cells short of the edge, the words grey and the command lavender. It stays
/// for as long as the agent is idle. The cells are the recorded ones; the
/// command's word is another of the same length.
const TIP: &str = "talk with Claude out loud · /speak live";
const TIP_CELLS: &str =
    "\x1b[38;2;168;168;168mtalk with Claude out loud · \x1b[38;2;177;185;249m/speak live\x1b[0m";

/// What Claude Code 2.1.353 puts in the status row after a first Ctrl+C, in
/// grey from its third column (recorded at 24×80 on 2026-12-20; releases up
/// to 2.1.318 wrote `Press Ctrl-C again to exit`, which the fast tier's
/// `doorbell_036_every_exit_warning_claude_writes_is_refused` still draws).
/// The deck must not type while it shows: another Ctrl+C, or a key, acts on
/// it.
const EXIT_WARNING: &str = "ctrl+c again to exit";

/// How soon a press must be typed once its box can be read as empty.
const SOON: Duration = Duration::from_secs(12);

/// [`SOON`], longer on a loaded machine but always under what is left of the
/// composer check's 30-second pause when a test starts waiting, so waiting
/// the pause out never passes.
fn soon() -> Duration {
    common::load_scaled(SOON).min(Duration::from_secs(20))
}

fn fixture() -> Fixture {
    let f = Fixture::dispatcher("claude", ENV);
    f.hook_event("session_start");
    f.hook_event("idle");
    f
}

/// Write `cells` on `row` from `column`, the cursor left where it was.
fn draw(f: &Fixture, row: u16, column: usize, cells: &str) {
    f.emit(format!("\x1b7\x1b[{row};1H\x1b[2K\x1b[{row};{column}H{cells}\x1b8").as_bytes());
}

/// Draw the tip if the composer's last redraw cleared it, as Claude Code
/// draws it again with every frame.
fn keep_tip(f: &Fixture) {
    if !f.screen().contains(TIP) {
        draw(f, ABOVE_BOX, 140 - 2 - TIP.chars().count() + 1, TIP_CELLS);
    }
}

fn turns(f: &Fixture) -> Vec<String> {
    fs::read_to_string(f.path("turns"))
        .unwrap_or_default()
        .lines()
        .map(|s| {
            serde_json::from_str::<Value>(s).unwrap()["line"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// Submit a prompt as the user and let the agent come back idle: the deck
/// then has to check the box before it types into it.
fn submit_as_user(f: &Fixture) -> common::AttachInput {
    let mut human = f.connect();
    human.write("What the user asked first\r");
    assert!(
        common::wait_until(WAIT, || turns(f).len() == 1),
        "the user's prompt is submitted: {:?}; screen {}",
        turns(f),
        f.screen()
    );
    f.hook_event("thinking");
    f.hook_event("idle");
    human
}

fn send(f: &Fixture, text: &str) {
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"typed-press","request_id":"box-notice","press":{
            "kind":"fleet_message","dispatcher_pane_id":PANE,
            "expected_agent_id":f.agent,"text":text}}),
    );
    assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
    assert_eq!(reply["typed_press"]["route"], "typed", "{reply}");
}

/// Whether the press became a turn of its own.
fn typed(f: &Fixture, text: &str) -> bool {
    turns(f).iter().any(|t| t.starts_with(&format!("{text}\n")))
}

/// Nothing of the press reached the agent: not as a turn, not as keys.
fn nothing_typed(f: &Fixture, text: &str, when: &str) {
    assert_eq!(turns(f).len(), 1, "{when}: no turn is submitted");
    assert!(
        !String::from_utf8_lossy(&f.input()).contains(text),
        "{when}: no key of the press is typed; screen {}",
        f.screen()
    );
}

/// Run `check` for ten seconds: past four refused checks of the box, two
/// seconds apart, so into the schedule's own pause.
fn while_held(check: impl Fn()) {
    common::wait_until(Duration::from_secs(10), || {
        check();
        false
    });
}

/// The daemon's lines about the press and its checks of the box.
fn log(f: &Fixture) -> String {
    f.log_text()
        .lines()
        .filter(|l| {
            l.contains("admission decision")
                || l.contains("probe refused")
                || l.contains("doorbell tick probe")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scenario: The user submits a prompt, the agent goes idle with an empty box, and Claude Code's two-colour tip stays on the row above the box. A Fleet message sent then is typed as its own turn within seconds, instead of waiting two minutes for the inbox as a press the deck cannot check.
#[test]
#[spec("fleet-view/typed/027")]
fn typed_027_a_tip_above_an_empty_box_does_not_hold_a_press() {
    let f = fixture();
    let _human = submit_as_user(&f);
    keep_tip(&f);
    let text = "Typed under the tip";
    send(&f, text);
    assert!(
        common::wait_until(soon(), || {
            keep_tip(&f);
            typed(&f, text)
        }),
        "the box is empty, so the message must be typed within {:?} whatever tip is above it; turns {:?}; screen {}\nthe deck's checks:\n{}",
        soon(),
        turns(&f),
        f.screen(),
        log(&f)
    );
    assert_eq!(turns(&f).len(), 2, "typed once, as its own turn");
}

/// Scenario: The same tip shows while the user's unsent text is in the box. A Fleet message sent then is never typed, and the user's text stays as it was.
#[test]
#[spec("fleet-view/typed/027")]
fn typed_027_a_tip_above_the_users_text_never_lets_a_press_in() {
    let f = fixture();
    let mut human = submit_as_user(&f);
    let draft = "the user is still writing this";
    human.write(draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the user's text is in the box: {}",
        f.screen()
    );
    keep_tip(&f);
    let text = "Must not join the draft";
    send(&f, text);
    while_held(|| {
        keep_tip(&f);
        nothing_typed(&f, text, "the user's text is in the box");
    });
    assert!(
        f.screen().contains(draft),
        "the user's text is untouched: {}",
        f.screen()
    );
}

/// Scenario: A slash command list, two colours on its last row, is open above a box in which the user has typed only a slash. A Fleet message sent then is never typed while the list shows.
#[test]
#[spec("fleet-view/typed/027")]
fn typed_027_a_two_colour_list_above_the_box_never_lets_a_press_in() {
    let f = fixture();
    let mut human = submit_as_user(&f);
    human.write("/");
    assert!(
        common::wait_until(WAIT, || f
            .screen()
            .lines()
            .any(|l| l.starts_with('❯') && l.trim_end().ends_with('/'))),
        "the user's slash is in the box: {}",
        f.screen()
    );
    let keep_list = || {
        if !f.screen().contains("/advisor") {
            for (i, (name, about)) in [
                ("/add-dir", "Add a new working directory"),
                ("/advisor", "Let Claude consult a stronger model"),
            ]
            .iter()
            .enumerate()
            {
                draw(
                    &f,
                    ABOVE_BOX - 1 + i as u16,
                    5,
                    &format!(
                        "\x1b[38;2;177;185;249m{name}\x1b[38;2;168;168;168m                        {about}\x1b[0m"
                    ),
                );
            }
        }
    };
    keep_list();
    let text = "Must not complete the command";
    send(&f, text);
    while_held(|| {
        keep_list();
        nothing_typed(&f, text, "the command list is open");
    });
}

/// Scenario: Claude Code's exit warning shows under an empty box for longer than the deck's first checks, and a Fleet message sent meanwhile is not typed. Once the warning goes and the box can be read as empty, the message is typed as its own turn within seconds, not after the check's thirty-second pause.
#[test]
#[spec("fleet-view/typed/028")]
fn typed_028_a_held_press_is_typed_soon_after_its_box_can_be_read() {
    let f = fixture();
    let _human = submit_as_user(&f);
    let warn = || {
        if !f.screen().contains(EXIT_WARNING) {
            draw(
                &f,
                STATUS_ROW,
                3,
                &format!("\x1b[38;2;168;168;168m{EXIT_WARNING}\x1b[0m"),
            );
        }
    };
    // On screen before the press, or the deck's first check comes before it.
    assert!(
        common::wait_until(WAIT, || {
            warn();
            f.screen().contains(EXIT_WARNING)
        }),
        "the warning shows: {}",
        f.screen()
    );
    let text = "Typed once the warning is gone";
    send(&f, text);
    while_held(|| {
        warn();
        nothing_typed(&f, text, "the exit warning shows");
    });
    draw(&f, STATUS_ROW, 3, "? for shortcuts");
    assert!(
        !f.screen().contains(EXIT_WARNING),
        "the warning is gone: {}",
        f.screen()
    );
    let readable = Instant::now();
    assert!(
        common::wait_until(soon(), || typed(&f, text)),
        "the box has read as empty for {:?}, so the message must have been typed; turns {:?}; in the inbox {}; screen {}\nthe deck's checks:\n{}",
        readable.elapsed(),
        turns(&f),
        inbox_view::count_containing(&f.daemon.attach_socket, PANE, text),
        f.screen(),
        log(&f)
    );
    assert_eq!(turns(&f).len(), 2, "typed once, as its own turn");
}

/// Scenario: Claude Code's exit warning shows under an empty box while a Fleet message waits, long enough for several refused checks. The daemon's log says once, at the level it logs by default, that the check of the press's box was refused because of what the screen shows around the box, and the line holds nothing of the screen or of the message.
#[test]
#[spec("fleet-view/typed/028")]
fn typed_028_a_held_press_logs_why_its_check_was_refused_once() {
    const REFUSED: &str = "typed press: the check of its input box was refused";
    const WHY: &str =
        "the input box isn't shown, or a list, notice or warning around it may take keys";
    let f = fixture();
    let _human = submit_as_user(&f);
    let warn = || {
        if !f.screen().contains(EXIT_WARNING) {
            draw(&f, STATUS_ROW, 3, EXIT_WARNING);
        }
    };
    // On screen before the press, or the deck's first check comes before it.
    assert!(
        common::wait_until(WAIT, || {
            warn();
            f.screen().contains(EXIT_WARNING)
        }),
        "the warning shows: {}",
        f.screen()
    );
    let text = "Held with a reason";
    send(&f, text);
    while_held(|| {
        warn();
        nothing_typed(&f, text, "the exit warning shows");
    });
    let log = f.log_text();
    let said: Vec<&str> = log.lines().filter(|l| l.contains(REFUSED)).collect();
    assert_eq!(said.len(), 1, "said once for the reason: {said:#?}");
    assert!(said[0].contains(WHY), "the reason: {said:?}");
    assert!(said[0].contains(" INFO "), "at the default level: {said:?}");
    assert!(said[0].contains(" doorbell: "), "its target: {said:?}");
    for hidden in [EXIT_WARNING, text, "What the user asked first"] {
        assert!(!said[0].contains(hidden), "{hidden}: {said:?}");
    }
}

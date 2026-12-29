#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Fleet presses through the real daemon and a native synthetic composer.
//! The turn log is the recipient's observation, independent of the ledger.
dot_agent_deck_test_harness::link!(then = live::native_entry);
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/live_segments.rs"]
mod live;
#[path = "support/inbox_route.rs"]
mod route;

use live::{Fixture, WAIT};
use serde_json::{Value, json};
use spec::spec;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Output;
use std::time::Duration;

const PANE: &str = "live-segments";
const ENV: &[(&str, &str)] = &[("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000")];

fn fixture() -> Fixture {
    let f = Fixture::dispatcher("claude", ENV);
    f.hook_event("session_start");
    f.hook_event("idle");
    f
}

fn as_agent(f: &Fixture, args: &[&str]) -> Output {
    let ready = live::read_json(&f.path("ready"));
    let pid = ready["pid"].as_u64().unwrap();
    let environment = fs::read(format!("/proc/{pid}/environ")).unwrap();
    let token = environment
        .split(|b| *b == 0)
        .find_map(|e| e.strip_prefix(b"DOT_AGENT_DECK_PANE_CAPABILITY="))
        .map(|s| std::str::from_utf8(s).unwrap())
        .unwrap();
    std::process::Command::new(common::contained_deck_binary())
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &f.daemon.home)
        .env("DOT_AGENT_DECK_SOCKET", &f.daemon.hook_socket)
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_AGENT_ID", &f.agent)
        .env("DOT_AGENT_DECK_PANE_CAPABILITY", token)
        .current_dir(&f.daemon.home)
        .output()
        .unwrap()
}

fn view(text: &str) -> Value {
    json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["note","go"]},
            {"id":"note","component":"TextField","path":"/note","multiline":true},
            {"id":"go","component":"PromptButton","agent":"dispatcher","text":text}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":chrono::Utc::now().to_rfc3339()}}
    ])
}

fn fleet(f: &Fixture) -> Value {
    let r = inbox::attach(&f.daemon, json!({"op":"list-fleet-views"}));
    assert_eq!(r["ok"], true, "Fleet listing: {r}");
    r["fleet_views"]["dispatchers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["dispatcher_pane_id"] == PANE)
        .unwrap_or_else(|| panic!("fixture must be a dispatcher: {r}"))
        .clone()
}

fn publish_view(f: &Fixture, text: &str) -> Value {
    let file = f.daemon.home.join("typed-view.json");
    fs::write(&file, view(text).to_string()).unwrap();
    let out = as_agent(f, &["fleet", "send", "--file", file.to_str().unwrap()]);
    assert!(out.status.success(), "publish Fleet fixture: {out:?}");
    fleet(f)
}

fn control(entry: &Value, text: &str, values: Value) -> Value {
    json!({"kind":"fleet_control","dispatcher_pane_id":PANE,
        "revision":entry["view"]["revision"], "view_id":entry["view"]["view_id"],
        "source_component_id":"go","text":text,"values":values})
}

fn message(f: &Fixture, text: &str) -> Value {
    json!({"kind":"fleet_message","dispatcher_pane_id":PANE,
        "expected_agent_id":f.agent,"text":text})
}

fn request(f: &Fixture, press: Value, id: &str) -> Value {
    inbox::attach(
        &f.daemon,
        json!({"op":"typed-press","request_id":id,"press":press}),
    )
}

fn accepted(reply: &Value) -> Value {
    assert_eq!(reply["ok"], true, "typed press must be supported: {reply}");
    let result = reply["typed_press"].clone();
    assert_eq!(result["outcome"], "accepted", "typed press: {reply}");
    assert_eq!(result["route"], "typed", "typed press: {reply}");
    assert!(result["delivery_id"].as_str().is_some(), "{reply}");
    result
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

fn assert_turns(f: &Fixture, expected: &[String]) {
    assert!(
        common::wait_until(Duration::from_secs(40), || turns(f) == expected),
        "exact submitted turns: expected {expected:?}, got {:?}; input {:?}; screen {}",
        turns(f),
        f.input(),
        f.screen()
    );
    let bytes = f.input();
    f.stable(&bytes);
    assert_eq!(turns(f), expected, "no second submission");
}

fn delivery(f: &Fixture, id: &str) -> Value {
    fleet(f)["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["message_id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn wait_state(f: &Fixture, id: &str, state: &str, reason: Option<&str>) {
    assert!(
        common::wait_until(WAIT, || {
            let d = delivery(f, id);
            d["typed_state"] == state && reason.is_none_or(|r| d["wait_reason"] == r)
        }),
        "delivery {id} must read {state}/{reason:?}: {}",
        fleet(f)
    );
}

fn assert_paste(f: &Fixture, text: &str) {
    let expected = format!("\x1b[200~{text}\x1b[201~");
    let input = f.input();
    assert!(
        input
            .windows(expected.len())
            .any(|w| w == expected.as_bytes()),
        "one complete bracketed paste for the whole turn: {:?}",
        f.input()
    );
    for boundary in [b"\x1b[200~", b"\x1b[201~"] {
        assert_eq!(
            input
                .windows(boundary.len())
                .filter(|w| *w == boundary)
                .count(),
            1,
            "one paste boundary: {input:?}"
        );
    }
    assert_eq!(
        f.input().iter().filter(|b| **b == b'\r').count(),
        1,
        "one submit, even for multiline text"
    );
}

/// Scenario: Press a multiline PromptButton with a filled text placeholder in an idle dispatcher's Brief and retry its request id. Its composer receives the exact prompt in one pasted turn without appended instructions, and the press reads delivered.
#[test]
#[spec("fleet-view/typed/001")]
fn typed_001_prompt_button_is_one_exact_user_turn() {
    let f = fixture();
    let entry = publish_view(&f, "Merge {/note}\nThen report — ✓");
    let shown = "Merge #2620\nThen report — ✓";
    let press = control(&entry, shown, json!({"/note":"#2620"}));
    let first = accepted(&request(&f, press.clone(), "typed-control-once"));
    let again = accepted(&request(&f, press, "typed-control-once"));
    assert_eq!(again["delivery_id"], first["delivery_id"]);
    let text = shown.to_owned();
    assert_eq!(first["typed_text"], text);
    assert_turns(&f, std::slice::from_ref(&text));
    assert_paste(&f, &text);
    wait_state(
        &f,
        first["delivery_id"].as_str().unwrap(),
        "delivered",
        None,
    );
}

/// Scenario: Send Unicode multiline text and a slash command through the older desktop message route to fresh idle composers. Each arrives verbatim without appended instructions or inbox framing, in one turn.
#[test]
#[spec("fleet-view/typed/002")]
fn typed_002_user_messages_including_slash_commands_are_verbatim() {
    for shown in ["Please check ✓\nThen tell me", "/prd-next"] {
        let f = fixture();
        let result = accepted(&request(&f, message(&f, shown), "typed-message"));
        let text = shown.to_owned();
        assert_eq!(result["typed_text"], text);
        assert_turns(&f, std::slice::from_ref(&text));
        assert_paste(&f, &text);
        wait_state(
            &f,
            result["delivery_id"].as_str().unwrap(),
            "delivered",
            None,
        );
    }
}

/// Scenario: Guard the working case where a user submits a prompt in the dispatcher's pane and the dispatcher returns idle with an empty box. A later Fleet message reaches the recipient as a separate exact turn or falls back to its inbox within thirty seconds; this synthetic case does not reproduce issue #2736.
#[test]
#[spec("fleet-view/typed/023")]
fn typed_023_a_submitted_human_prompt_does_not_strand_a_fleet_message() {
    // Independent control: do not warm the affected composer's probe before
    // the human's first prompt, which could hide the reported stuck state.
    {
        let control = fixture();
        let result = accepted(&request(
            &control,
            message(&control, "Untouched box"),
            "typed-human-control",
        ));
        assert_turns(&control, &["Untouched box".to_owned()]);
        wait_state(
            &control,
            result["delivery_id"].as_str().unwrap(),
            "delivered",
            None,
        );
    }
    let f = fixture();
    let mut human = f.connect();
    human.write("Human prompt before Fleet\r");
    assert!(
        common::wait_until(WAIT, || turns(&f).len() == 1),
        "user's prompt must be submitted: {:?}; screen {}",
        turns(&f),
        f.screen()
    );
    assert_eq!(turns(&f)[0], "Human prompt before Fleet");
    f.hook_event("thinking");
    f.hook_event("idle");
    let shown = "Fleet message after the human turn";
    let reply = request(&f, message(&f, shown), "typed-after-human-submit");
    assert_eq!(reply["ok"], true, "Fleet message accepted: {reply}");
    assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
    let id = reply["typed_press"]["delivery_id"].as_str().unwrap();
    let expected = shown.to_owned();
    let inbox_has_message = || {
        let out = as_agent(&f, &["inbox", "fetch", "--json"]);
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains(shown)
    };
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            turns(&f).iter().any(|turn| turn == &expected) || inbox_has_message()
        }),
        "a submitted human prompt must not strand the next Fleet message in cannot_check_input; delivery {}; recipient turns {:?}; screen {}; admission decisions {:#?}",
        delivery(&f, id),
        turns(&f),
        f.screen(),
        decisions(&f)
    );
    let received = turns(&f);
    eprintln!(
        "Fleet after human submit: delivery={}; turns={received:?}",
        delivery(&f, id)
    );
    assert_eq!(
        &received[..1],
        &["Human prompt before Fleet".to_owned()],
        "human and Fleet turns never merge"
    );
    assert!(
        received.iter().filter(|turn| *turn == &expected).count() <= 1,
        "no duplicate Fleet submission: {received:?}"
    );
}

/// Scenario: Submit a human prompt in the dispatcher's pane, let the agent return idle with an empty box, then send a Fleet message immediately after resizing the pane. The message must reach the recipient as a separate exact turn or its inbox within thirty seconds rather than staying on cannot_check_input after a transient screen refusal. An independent pane without the resize provides the control.
#[test]
#[spec("fleet-view/typed/024")]
fn typed_024_a_resize_does_not_strand_a_fleet_message() {
    for resize in [false, true] {
        let f = fixture();
        let mut human = f.connect();
        human.write("Human prompt before resize\r");
        assert!(
            common::wait_until(WAIT, || turns(&f).len() == 1),
            "resize={resize}: human prompt must be submitted: {:?}",
            turns(&f)
        );
        assert_eq!(turns(&f)[0], "Human prompt before resize");
        f.hook_event("thinking");
        f.hook_event("idle");
        if resize {
            let reply = inbox::attach(
                &f.daemon,
                json!({
                    "op":"resize", "id":f.agent, "rows":40, "cols":110
                }),
            );
            assert_eq!(reply["ok"], true, "resize must reach the real PTY: {reply}");
        }
        let shown = format!("Fleet message with resize={resize}");
        let reply = request(&f, message(&f, &shown), "typed-after-resize");
        assert_eq!(reply["ok"], true, "Fleet accepted: {reply}");
        assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
        let id = reply["typed_press"]["delivery_id"].as_str().unwrap();
        let expected = shown.to_owned();
        assert!(
            common::wait_until(Duration::from_secs(30), || {
                if turns(&f).iter().any(|turn| turn == &expected) {
                    return true;
                }
                inbox_view::count_containing(&f.daemon.attach_socket, PANE, &shown) > 0
            }),
            "resize={resize}: a pane resize must not strand the Fleet message in cannot_check_input; delivery {}; recipient turns {:?}; screen {}; admission decisions {:#?}",
            delivery(&f, id),
            turns(&f),
            f.screen(),
            decisions(&f)
        );
        eprintln!(
            "resize={resize}: delivery={}; turns={:?}",
            delivery(&f, id),
            turns(&f)
        );
    }
}

/// A dispatcher whose daemon logs the doorbell's nudges, in a pane that just
/// got eight rows taller at the same width with nothing drawn since: `which`
/// resizes the composer leaves undrawn (`claude_composer.py`).
fn grown_in_silence(which: &str) -> Fixture {
    grown_in_silence_with(which, &[])
}

/// [`grown_in_silence`] with `extra` in the daemon's environment.
fn grown_in_silence_with(which: &str, extra: &[(&str, &str)]) -> Fixture {
    let mut env = vec![
        ENV[0],
        (
            "RUST_LOG",
            "composer_probe=debug,doorbell=debug,dot_agent_deck::doorbell=debug,pane_layout=debug",
        ),
    ];
    env.extend_from_slice(extra);
    let f = Fixture::dispatcher("claude", &env);
    f.hook_event("session_start");
    f.hook_event("idle");
    assert!(
        common::wait_until(WAIT, || f.screen().contains("Try \"fix the bug\"")),
        "the empty box is drawn: {}",
        f.screen()
    );
    fs::write(f.path("silent-resize"), which).unwrap();
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"resize", "id":f.agent, "rows":48, "cols":140}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    f
}

/// How many times the deck nudged the pane to redraw.
fn nudges(f: &Fixture) -> usize {
    f.log_text()
        .lines()
        .filter(|l| l.contains("doorbell evidence-refresh nudge"))
        .count()
}

/// Scenario: Make an idle dispatcher's pane taller at the same width while its Claude draws nothing for that, as the classic renderer does, then send a Fleet message. The deck asks the pane for one redraw, as it does for a waiting inbox message, reads the empty box and types the message as its own turn. With no press and no message waiting, the same pane is asked for nothing.
#[test]
#[spec("fleet-view/typed/029")]
fn typed_029_a_press_after_the_pane_got_taller_is_typed() {
    let f = grown_in_silence("taller");
    common::wait_until(Duration::from_secs(3), || nudges(&f) > 0);
    assert_eq!(nudges(&f), 0, "nothing waits, so nothing is asked");
    let shown = "Sent after the pane got taller";
    let result = accepted(&request(&f, message(&f, shown), "typed-taller"));
    let text = shown.to_owned();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || turns(&f)
            == [text.clone()]),
        "the press must be typed; delivery {}; turns {:?}; nudges {}; screen {}; admission decisions {:#?}",
        delivery(&f, result["delivery_id"].as_str().unwrap()),
        turns(&f),
        nudges(&f),
        f.screen(),
        decisions(&f)
    );
    assert_eq!(nudges(&f), 1, "asked once");
    wait_state(
        &f,
        result["delivery_id"].as_str().unwrap(),
        "delivered",
        None,
    );
    assert_turns(&f, &[text]);
}

/// Scenario: Make an idle dispatcher's pane taller with nothing drawn since, hold the deck's redraw nudge one column narrower for three seconds, and send a Fleet message. Claude redraws for the narrower width at once, but nothing is pasted until the deck has put the width back; then Claude redraws and the message is typed as its own turn and ends delivered (a paste inside the nudge would have its check before Enter land on the width coming back).
#[test]
#[spec("fleet-view/typed/029")]
fn typed_029_a_press_is_not_typed_while_the_redraw_nudge_holds_the_pane_narrower() {
    let gap = (dot_agent_deck::agent_pty::ENV_REPAINT_NUDGE_GAP_MS, "3000");
    let f = grown_in_silence_with("taller", &[gap]);
    let shown = "Sent while the pane is nudged";
    let result = accepted(&request(&f, message(&f, shown), "typed-nudged"));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || nudges(&f) == 1),
        "the pane is asked for a redraw: delivery {}; admission decisions {:#?}",
        delivery(&f, id),
        decisions(&f)
    );
    // Bound to the restore, not to a time: the input is read before the
    // log, so input seen while no restore is logged came while the pane was
    // narrower.
    let restored = || f.log_text().contains("pane layout nudge restored");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            let input = f.input();
            let done = restored();
            assert!(
                done || input.is_empty(),
                "nothing is pasted while the nudge holds the pane narrower: {:?}",
                String::from_utf8_lossy(&input)
            );
            done
        }),
        "the nudge puts the width back"
    );
    let text = shown.to_owned();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || turns(&f)
            == [text.clone()]),
        "the press is typed once the width is back; delivery {}; turns {:?}; admission decisions {:#?}",
        delivery(&f, id),
        turns(&f),
        decisions(&f)
    );
    wait_state(&f, id, "delivered", None);
    assert_turns(&f, &[text]);
}

/// Scenario: Make an idle dispatcher's pane taller while its Claude redraws for no size change at all, and send a Fleet message: the deck asks for one redraw, which draws nothing. Make the pane taller once more while the message still waits: that resize gets its own redraw request. Then let Claude redraw again for anything but a taller pane, so it draws for that request, and the message is typed as its own turn.
#[test]
#[spec("fleet-view/typed/029")]
fn typed_029_each_resize_while_a_press_waits_gets_its_redraw() {
    // Claude is allowed to draw again below while the second nudge still
    // holds the pane narrower; the default 300 ms is too short for that on a
    // loaded machine.
    let gap = (dot_agent_deck::agent_pty::ENV_REPAINT_NUDGE_GAP_MS, "3000");
    let f = grown_in_silence_with("any", &[gap]);
    let shown = "Sent before the second resize";
    let result = accepted(&request(&f, message(&f, shown), "typed-resized-twice"));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || nudges(&f) == 1),
        "the first resize's redraw is asked: {:#?}",
        decisions(&f)
    );
    // Claude draws again only once the second redraw has been asked, and so
    // for the width coming back from it. Allowed any earlier, the second
    // resize could reach Claude together with the first nudge's width coming
    // back, which it redraws for without being asked.
    assert!(
        common::wait_until(WAIT, || f.log_text().contains("pane layout nudge restored")),
        "the first nudge puts the width back"
    );
    let reply = inbox::attach(
        &f.daemon,
        json!({"op":"resize", "id":f.agent, "rows":56, "cols":140}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(
        common::wait_until(WAIT, || nudges(&f) == 2),
        "the second resize's redraw is asked: {:#?}",
        decisions(&f)
    );
    fs::write(f.path("silent-resize"), "taller").unwrap();
    let text = shown.to_owned();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || turns(&f)
            == [text.clone()]),
        "the press is typed after the second resize; delivery {}; turns {:?}; nudges {}; admission decisions {:#?}",
        delivery(&f, id),
        turns(&f),
        nudges(&f),
        decisions(&f)
    );
    assert_eq!(nudges(&f), 2, "one redraw asked for each resize");
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Make an idle dispatcher's pane taller while its Claude redraws for no size change at all, and send two Fleet messages. The deck asks for a redraw once while they wait, not again and again, and types nothing into a box it cannot see.
#[test]
#[spec("fleet-view/typed/029")]
fn typed_029_a_pane_that_never_redraws_is_asked_once() {
    let f = grown_in_silence("any");
    for n in 1..=2 {
        let shown = format!("Never typed {n}");
        accepted(&request(
            &f,
            message(&f, &shown),
            &format!("typed-silent-{n}"),
        ));
    }
    assert!(
        common::wait_until(WAIT, || nudges(&f) == 1),
        "the pane is asked for a redraw: {:#?}",
        decisions(&f)
    );
    common::wait_until(Duration::from_secs(6), || nudges(&f) > 1);
    assert_eq!(nudges(&f), 1, "once while the presses wait");
    assert_eq!(turns(&f), Vec::<String>::new());
    assert_eq!(f.input(), b"", "nothing typed into an unread box");
}

/// Scenario: Send a Fleet message to a dispatcher that is working, in a pane that got taller with nothing drawn since. The deck neither asks for a redraw nor types while the agent works; once it is idle, the deck asks once and types the message.
#[test]
#[spec("fleet-view/typed/029")]
fn typed_029_a_working_agents_pane_is_not_asked_to_redraw() {
    let f = grown_in_silence("taller");
    f.hook_event("thinking");
    let shown = "Sent while it works";
    let result = accepted(&request(&f, message(&f, shown), "typed-taller-busy"));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("agent_busy"));
    common::wait_until(Duration::from_secs(4), || nudges(&f) > 0);
    assert_eq!(nudges(&f), 0, "a working agent's pane is left alone");
    assert_eq!(turns(&f), Vec::<String>::new());
    f.hook_event("idle");
    let text = shown.to_owned();
    assert_turns(&f, &[text]);
    assert_eq!(nudges(&f), 1, "asked once the agent is idle");
}

/// Scenario: Start a dispatcher through a launcher that swaps its executable, so the deck can bind no composer probe to it, then have a human type into its box and erase it again, so the deck genuinely cannot check that the box is empty. A Fleet message waits as cannot_check_input with nothing typed, and once the daemon's shortened bound has passed it reaches the dispatcher's inbox, with its Fleet record following the inbox message and a status lookup of the press agreeing with that record (issue #2736).
#[test]
#[spec("fleet-view/typed/025")]
fn typed_025_a_press_the_deck_cannot_check_reaches_the_inbox_after_the_bound() {
    const BOUND: Duration = Duration::from_secs(2);
    let bound_ms = BOUND.as_millis().to_string();
    let env = [
        ENV[0],
        (
            dot_agent_deck::typed_delivery::ENV_CANNOT_CHECK_INBOX_AFTER_MS,
            bound_ms.as_str(),
        ),
    ];
    let f = Fixture::dispatcher_through(
        "claude",
        r#"sh -c 'cp -p "$0" "$0.new" && mv -f "$0.new" "$0" && exec "$0" "$@"'"#,
        &env,
    );
    f.hook_event("session_start");
    f.hook_event("idle");
    let mut human = f.connect();
    human.write("human-touch-2736");
    assert!(
        common::wait_until(WAIT, || f.screen().contains("human-touch-2736")),
        "the human's keys must reach the box: {}",
        f.screen()
    );
    human.write("\x15");
    assert!(
        common::wait_until(WAIT, || !f.screen().contains("human-touch-2736")),
        "the human's erase must empty the box: {}",
        f.screen()
    );
    let human_bytes = f.input();
    let shown = "Fleet message the deck cannot check for";
    let asked = std::time::Instant::now();
    let reply = request(&f, message(&f, shown), "typed-cannot-check-inbox");
    let typed_id = accepted(&reply)["delivery_id"].as_str().unwrap().to_owned();
    assert!(
        inbox_view::wait_for(
            &f.daemon.attach_socket,
            PANE,
            shown,
            Duration::from_secs(30)
        ),
        "a press the deck cannot check must reach the inbox after the bound; delivery {}; fleet {}; screen {}; admission decisions {:#?}",
        delivery(&f, &typed_id),
        fleet(&f),
        f.screen(),
        decisions(&f)
    );
    assert!(
        asked.elapsed() >= BOUND,
        "the inbox post waits for the bound: {:?}",
        asked.elapsed()
    );
    let log = decisions(&f);
    assert!(
        log.iter()
            .any(|l| l.contains("composer_source=InputHold") && l.contains("CannotCheckInput")),
        "the press waited because the deck could not check the box: {log:#?}"
    );
    assert_eq!(
        inbox_view::count_containing(&f.daemon.attach_socket, PANE, shown),
        1,
        "posted to the inbox once"
    );
    // The inbox post lands before the Fleet record moves onto it, so poll.
    let moved = || {
        fleet(&f)["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| {
                d["request_id"] == "typed-cannot-check-inbox"
                    && d["route"] == "inbox"
                    && d["inbox_reason"] == "cannot_check_input"
                    && d["message_id"] != typed_id.as_str()
            })
            .cloned()
    };
    assert!(
        common::wait_until(WAIT, || moved().is_some()),
        "the Fleet record follows the inbox message: {}",
        fleet(&f)
    );
    let record = moved().unwrap();
    assert_ne!(
        record["state"], "delivered",
        "queued in the inbox: {record}"
    );
    // Third review (auditor S3, reviewer S1): the status is polled too, until
    // it agrees with the captured record, so no read races the handoff.
    let status = || {
        let status = inbox::attach(
            &f.daemon,
            json!({"op":"typed-press-status","request_id":"typed-cannot-check-inbox"}),
        );
        assert_eq!(status["ok"], true, "typed-press-status: {status}");
        status["typed_press"].clone()
    };
    let agrees = |status: &Value| {
        status["route"] == "inbox"
            && status["inbox_reason"] == "cannot_check_input"
            && status["delivery_id"] == record["message_id"]
    };
    assert!(
        common::wait_until(WAIT, || agrees(&status())),
        "typed-press-status settles on the Fleet record's inbox message: {}; record {record}",
        status()
    );
    let status = &status();
    assert_eq!(
        (
            &status["outcome"],
            &status["route"],
            &status["inbox_reason"],
            &status["delivery_id"]
        ),
        (
            &json!("accepted"),
            &json!("inbox"),
            &json!("cannot_check_input"),
            &record["message_id"]
        ),
        "typed-press-status agrees with the Fleet record: {status}; record {record}"
    );
    f.stable(&human_bytes);
    assert!(turns(&f).is_empty(), "nothing was typed: {:?}", turns(&f));
}

/// How many times the deck took the press up to type it and gave it back.
fn gave_back(f: &Fixture) -> Vec<String> {
    f.log_text()
        .lines()
        .filter(|l| l.contains("typed press") && l.contains("outcome=NotTyped"))
        .map(str::to_owned)
        .collect()
}

/// Scenario: Hold an idle dispatcher's input the way a check of its input box does, with the box empty on screen, then send it a message from its Brief. The message waits as cannot_check_input, never as input_not_empty, and the deck does not take it up to type over and over; once the input is let go the message arrives as one exact turn and reads delivered.
#[test]
#[spec("fleet-view/typed/033")]
fn typed_033_a_press_waits_for_the_check_that_holds_an_empty_box() {
    let f = fixture();
    f.control("fence");
    let shown = "Brief message during a check";
    let result = accepted(&request(&f, message(&f, shown), "typed-during-check"));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("cannot_check_input"));
    // Nothing should happen here, so this watches for it.
    let changed = common::wait_until(Duration::from_secs(2), || {
        let d = delivery(&f, id);
        d["typed_state"] != "waiting" || d["wait_reason"] != "cannot_check_input"
    });
    assert!(
        !changed,
        "the press keeps waiting for the check: {}",
        delivery(&f, id)
    );
    assert!(
        gave_back(&f).is_empty(),
        "a press isn't taken up while a check holds the box: {:#?}",
        gave_back(&f)
    );
    assert!(turns(&f).is_empty(), "nothing was typed: {:?}", turns(&f));
    f.control("release");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
    assert_paste(&f, shown);
}

/// The daemon's log line for a press it posted to the inbox.
const SENT_TO_INBOX: &str = "typed press: sent to the inbox after the deck could not check the box";

/// When the daemon logged each line about delivery `id` that holds all of
/// `parts`, by its own clock.
fn logged_at(f: &Fixture, id: &str, parts: &[&str]) -> Vec<chrono::DateTime<chrono::Utc>> {
    f.log_text()
        .lines()
        .filter(|l| l.contains(id) && parts.iter().all(|part| l.contains(part)))
        .map(|l| {
            l.split_whitespace()
                .next()
                .and_then(|at| at.parse().ok())
                .unwrap_or_else(|| panic!("a daemon log line starts with its time: {l}"))
        })
        .collect()
}

/// Scenario: Hold an idle dispatcher's input the way a check that never ends does, with the box empty on screen, and send it a message from its Brief. Once the daemon's shortened bound has passed the message is in the dispatcher's inbox exactly once, instead of waiting for good, and nothing is typed.
#[test]
#[spec("fleet-view/typed/033")]
fn typed_033_a_press_behind_a_check_that_never_ends_reaches_the_inbox() {
    const BOUND: Duration = Duration::from_secs(2);
    let bound_ms = BOUND.as_millis().to_string();
    let env = [
        ENV[0],
        (
            dot_agent_deck::typed_delivery::ENV_CANNOT_CHECK_INBOX_AFTER_MS,
            bound_ms.as_str(),
        ),
    ];
    let f = Fixture::dispatcher("claude", &env);
    f.hook_event("session_start");
    f.hook_event("idle");
    f.control("fence");
    let before = f.input();
    let shown = "Brief message behind an endless check";
    let result = accepted(&request(&f, message(&f, shown), "typed-endless-check"));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        inbox_view::wait_for(
            &f.daemon.attach_socket,
            PANE,
            shown,
            Duration::from_secs(30)
        ),
        "a press behind a check that never ends must reach the inbox; delivery {}; screen {}; admission decisions {:#?}; given back {} times",
        delivery(&f, id),
        f.screen(),
        decisions(&f),
        gave_back(&f).len()
    );
    // The post is logged just after it lands, so poll for its line.
    assert!(
        common::wait_until(WAIT, || !logged_at(&f, id, &[SENT_TO_INBOX]).is_empty()),
        "the daemon logs the inbox post: {}",
        f.log_text()
    );
    // The bound is read from the daemon's own times, so a slow test can't
    // stretch it. The daemon logs the wait before it starts the clock, and
    // the end of the wait before it posts.
    let waited = logged_at(
        &f,
        id,
        &[
            "typed press: admission decision",
            "wait=Some(CannotCheckInput)",
        ],
    );
    let gave_up = logged_at(&f, id, &["typed press: the agent's input stayed held"]);
    let sent = logged_at(&f, id, &[SENT_TO_INBOX]);
    let (Some(waited), [gave_up], [sent]) = (waited.last(), &gave_up[..], &sent[..]) else {
        panic!("one wait that ends once, and one post: {waited:?}, {gave_up:?}, {sent:?}");
    };
    let held = *gave_up - *waited;
    assert!(
        held >= chrono::Duration::from_std(BOUND).unwrap() && sent >= gave_up,
        "the inbox post waits for the bound: held {held}, gave up {gave_up}, sent {sent}"
    );
    // Watched for longer than the bound, so a second post on the same clock
    // would show.
    let posts = || inbox_view::count_containing(&f.daemon.attach_socket, PANE, shown);
    let changed = common::wait_until(BOUND + Duration::from_secs(1), || posts() != 1);
    assert!(!changed, "posted to the inbox once, not {} times", posts());
    f.stable(&before);
    assert!(turns(&f).is_empty(), "nothing was typed: {:?}", turns(&f));
}

/// Scenario: Press a Fleet button while its dispatcher is thinking. Fleet says it is waiting for the busy agent and nothing reaches the composer until an idle hook releases one turn.
#[test]
#[spec("fleet-view/typed/003")]
fn typed_003_busy_dispatcher_waits_until_idle() {
    let f = fixture();
    let entry = publish_view(&f, "Busy press");
    f.hook_event("thinking");
    let result = accepted(&request(
        &f,
        control(&entry, "Busy press", json!({})),
        "typed-busy",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("agent_busy"));
    f.stable(b"");
    assert!(turns(&f).is_empty());
    f.hook_event("idle");
    assert_turns(&f, &["Busy press".to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Queue two presses while the dispatcher is busy, then let its composer take the first without reporting the next busy hook yet. The second stays waiting until a new busy-to-idle turn, even though the first submission has already cleared the composer.
#[test]
#[spec("fleet-view/typed/013")]
fn typed_013_typed_presses_wait_for_separate_agent_turns() {
    let f = fixture();
    f.hook_event("thinking");
    let first = accepted(&request(&f, message(&f, "First turn"), "typed-turn-first"));
    let second = accepted(&request(
        &f,
        message(&f, "Second turn"),
        "typed-turn-second",
    ));
    let a = first["delivery_id"].as_str().unwrap();
    let b = second["delivery_id"].as_str().unwrap();
    wait_state(&f, b, "waiting", Some("behind_earlier"));
    f.hook_event("idle");
    wait_state(&f, a, "delivered", None);
    wait_state(&f, b, "waiting", Some("agent_busy"));
    assert_eq!(turns(&f), ["First turn".to_owned()]);
    f.hook_event("thinking");
    f.hook_event("idle");
    assert_turns(&f, &["First turn".to_owned(), "Second turn".to_owned()]);
    wait_state(&f, b, "delivered", None);
}

/// Scenario: Submit /cost to an idle synthetic dispatcher, whose composer clears without reporting a busy turn, then send another message. The second message must arrive as its own submission within 30 seconds, without resubmitting the local command.
#[test]
#[spec("fleet-view/typed/017")]
fn typed_017_idle_submission_without_a_busy_hook_releases_the_next_press() {
    let f = fixture();
    let first = accepted(&request(&f, message(&f, "/cost"), "typed-no-turn-first"));
    let a = first["delivery_id"].as_str().unwrap();
    let first_text = "/cost".to_owned();
    assert_turns(&f, std::slice::from_ref(&first_text));
    wait_state(&f, a, "delivered", None);

    // The stand-in clears the submitted composer and emits no busy hook.
    // Unlike typed_013, there is no unfinished turn to wait for here.
    let second = accepted(&request(
        &f,
        message(&f, "Message after the local command"),
        "typed-no-turn-second",
    ));
    let b = second["delivery_id"].as_str().unwrap();
    let expected = [first_text, "Message after the local command".to_owned()];
    let bound = Duration::from_secs(30);
    assert!(
        common::wait_until(bound, || turns(&f) == expected),
        "second press must be submitted separately within {bound:?} when the first starts no busy turn; delivery {}; turns {:?}; screen {}",
        delivery(&f, b),
        turns(&f),
        f.screen()
    );
    wait_state(&f, b, "delivered", None);
    assert_turns(&f, &expected);
    assert_eq!(
        f.input().iter().filter(|byte| **byte == b'\r').count(),
        2,
        "one Enter for each distinct submission"
    );
}

struct WriterHold<'a>(&'a Fixture);

impl Drop for WriterHold<'_> {
    fn drop(&mut self) {
        self.0.control("writer-go");
    }
}

fn park_press<'a>(f: &'a Fixture, press: Value, id: &str) -> (WriterHold<'a>, String) {
    f.control("writer-hold");
    let hold = WriterHold(f);
    let result = accepted(&request(f, press, id));
    let delivery_id = result["delivery_id"].as_str().unwrap().to_owned();
    wait_state(f, &delivery_id, "typing", None);
    assert!(
        common::wait_until(
            WAIT,
            || f.control("writer-status")["composer_writer"]["parked"] == true
        ),
        "the admitted press must reach the writer barrier before any byte"
    );
    assert!(
        f.input().is_empty(),
        "the barrier must precede the first byte"
    );
    (hold, delivery_id)
}

/// Scenario: Admit a Fleet message into an idle composer, park its first write, then report that the agent is busy before releasing the writer. Nothing is submitted until the agent returns to idle.
#[test]
#[spec("fleet-view/typed/014")]
fn typed_014_busy_after_admission_blocks_the_first_byte() {
    let f = fixture();
    let (hold, id) = park_press(
        &f,
        message(&f, "Wait for the actual idle turn"),
        "typed-writer-busy",
    );
    f.hook_event("thinking");
    drop(hold);
    wait_state(&f, &id, "waiting", Some("agent_busy"));
    assert!(f.input().is_empty(), "busy agent must receive no paste");
    assert!(turns(&f).is_empty());
    f.hook_event("idle");
    assert_turns(&f, &["Wait for the actual idle turn".to_owned()]);
    wait_state(&f, &id, "delivered", None);
}

/// Scenario: Admit a Fleet button, park its first write, then replace the dispatcher's Fleet view before releasing the writer. The obsolete press fails as view_replaced without reaching the composer.
#[test]
#[spec("fleet-view/typed/014")]
fn typed_014_view_replaced_after_admission_blocks_the_first_byte() {
    let f = fixture();
    let entry = publish_view(&f, "Obsolete decision");
    let (hold, id) = park_press(
        &f,
        control(&entry, "Obsolete decision", json!({})),
        "typed-writer-view",
    );
    let replacement = publish_view(&f, "Current decision");
    assert_ne!(replacement["view"]["view_id"], entry["view"]["view_id"]);
    drop(hold);
    wait_state(&f, &id, "failed", None);
    assert_eq!(delivery(&f, &id)["fail_reason"], "view_replaced");
    assert!(f.input().is_empty(), "obsolete view must receive no paste");
    assert!(turns(&f).is_empty());
}

/// Scenario: Press Merge PR 1 in an idle dispatcher, observe its complete paste before Enter, then type No, wait and Enter through the human attach connection. The human's keys stay queued until the pressed turn is submitted, so the recipient sees the pressed turn and the human's own turn separately.
#[test]
#[spec("fleet-view/typed/016")]
fn typed_016_human_keys_during_submit_delay_stay_in_their_own_turn() {
    let f = fixture();
    let entry = publish_view(&f, "Merge PR 1");
    let mut human = f.connect();
    let result = accepted(&request(
        &f,
        control(&entry, "Merge PR 1", json!({})),
        "typed-human-during-submit",
    ));
    let text = "Merge PR 1".to_owned();
    let paste = format!("\x1b[200~{text}\x1b[201~");
    // The stand-in's raw-byte log is the ordering witness: no guessed
    // sleep between acceptance and injecting the user's text plus Enter.
    f.expect(paste.as_bytes());
    assert!(turns(&f).is_empty(), "the paste has not been submitted");
    human.write("No, wait\r");
    assert!(
        common::wait_until(WAIT, || turns(&f).iter().any(|t| t.contains("No, wait"))),
        "the human's submitted turn must reach the recipient; turns {:?}; input {:?}",
        turns(&f),
        f.input()
    );
    let received = turns(&f);
    assert!(
        received
            .iter()
            .all(|turn| !(turn.contains("Merge PR 1") && turn.contains("No, wait"))),
        "human keys during the submit delay must not submit a combined turn: {received:?}"
    );
    assert_turns(&f, &[text, "No, wait".to_owned()]);
    wait_state(
        &f,
        result["delivery_id"].as_str().unwrap(),
        "delivered",
        None,
    );
}

/// Scenario: Type an unsent draft, then press a Fleet button. It waits without changing the draft, once the deck's composer probe has checked the box; clearing the draft lets the exact button text arrive as its own submitted turn.
#[test]
#[spec("fleet-view/typed/004")]
fn typed_004_a_press_never_merges_into_a_human_draft() {
    let f = fixture();
    let entry = publish_view(&f, "After the draft");
    let mut human = f.connect();
    human.write("human-draft-2620");
    f.expect(b"human-draft-2620");
    let result = accepted(&request(
        &f,
        control(&entry, "After the draft", json!({})),
        "typed-draft",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    // The deck checks the box the human typed into with its composer probe
    // (Ctrl+G, 0x07), asked by the waiting press on the probe's own
    // schedule, so under load the check can land after the press reads
    // waiting. Wait for it and for the probe to finish before taking the
    // bytes that must then stay as they are, as typed/021 does.
    assert!(
        common::wait_until(WAIT, || f.input().contains(&0x07)),
        "the deck must check the box the human typed into: {:?}",
        f.input()
    );
    f.wait_open();
    let before = f.input();
    f.stable(&before);
    assert!(
        !before.windows(6).any(|w| w == b"\x1b[200~") && !before.contains(&b'\r'),
        "nothing pasted or submitted into the draft: {before:?}"
    );
    assert!(turns(&f).is_empty());
    assert!(
        f.screen().contains("human-draft-2620"),
        "draft remains visible"
    );
    human.write("\x15");
    assert_turns(&f, &["After the draft".to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Fill a safe Fleet template with text that begins with slash, bang or hash. Press-time validation refuses every completed agent-written command as text_invalid and submits no turn.
#[test]
#[spec("fleet-view/typed/007")]
fn typed_007_filled_agent_commands_are_refused_at_press_time() {
    let f = fixture();
    let entry = publish_view(&f, "{/note}");
    for (n, text) in ["/prd-next", "  !touch sentinel", "\n#remember this"]
        .iter()
        .enumerate()
    {
        let r = request(
            &f,
            control(&entry, text, json!({"/note":text})),
            &format!("typed-invalid-{n}"),
        );
        assert_eq!(
            r["ok"], true,
            "typed press validation must be supported: {r}"
        );
        assert_eq!(r["typed_press"]["outcome"], "refused", "{r}");
        assert_eq!(r["typed_press"]["code"], "text_invalid", "{r}");
    }
    f.stable(b"");
    assert!(turns(&f).is_empty());
}

/// Scenario: Publish a Fleet view whose button text starts with a text field's value, type `/cost`, `!ls` or `#tag` into that field and press the button. The view passed validation, since the value is typed later, but each press is refused as text_invalid with a reason that names the field and says to start its text with a word; nothing is typed and no turn is submitted. A value that starts with a word is then delivered.
#[test]
#[spec("fleet-view/typed/007")]
fn typed_007_a_field_value_that_starts_a_button_is_refused_naming_the_field() {
    let f = fixture();
    let entry = publish_view(&f, "{/note} please");
    for (n, typed) in ["/cost", "!ls", "#tag"].iter().enumerate() {
        let text = format!("{typed} please");
        let r = request(
            &f,
            control(&entry, &text, json!({"/note":typed})),
            &format!("typed-field-leader-{n}"),
        );
        assert_eq!(r["ok"], true, "typed press must be supported: {r}");
        assert_eq!(r["typed_press"]["outcome"], "refused", "{r}");
        assert_eq!(r["typed_press"]["code"], "text_invalid", "{r}");
        let why = r["typed_press"]["message"].as_str().unwrap_or_default();
        assert!(
            why.contains("`note`") && why.contains("start the text in `note` with a word"),
            "the refusal names the field to change: {r}"
        );
        assert!(why.ends_with("nothing was sent"), "{r}");
    }
    f.stable(b"");
    assert!(turns(&f).is_empty());
    let shown = "cost please";
    accepted(&request(
        &f,
        control(&entry, shown, json!({"/note":"cost"})),
        "typed-field-word",
    ));
    assert_turns(&f, &[shown.to_owned()]);
}

/// Scenario: Queue a Fleet button while the dispatcher is busy, cancel it, and then make the agent idle. The delivery reads cancelled and its text never reaches the composer.
#[test]
#[spec("fleet-view/typed/009")]
fn typed_009_cancelled_waiting_press_is_never_typed() {
    let f = fixture();
    let entry = publish_view(&f, "Never type cancelled press");
    f.hook_event("thinking");
    let result = accepted(&request(
        &f,
        control(&entry, "Never type cancelled press", json!({})),
        "typed-cancel",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("agent_busy"));
    let r = inbox::attach(
        &f.daemon,
        json!({"op":"cancel-typed-press","delivery_id":id}),
    );
    assert_eq!(r["ok"], true, "cancel typed press: {r}");
    assert_eq!(r["typed_press"]["state"], "cancelled", "{r}");
    wait_state(&f, id, "cancelled", None);
    f.hook_event("idle");
    f.stable(b"");
    assert!(turns(&f).is_empty());
}

fn wrapper_control(program: Option<&str>, launch: &str) {
    let env = [ENV[0], ("DOT_AGENT_DECK_E2E_ASSUME_EDITOR_PROBE", "")];
    // `agent = "claude"` on an orchestration role becomes StartAgent's
    // agent_type. Both fixture constructors send that declaration;
    // the wrapped commands hide the executable behind a launcher.
    let f = if let Some(program) = program {
        Fixture::dispatcher_through("claude", program, &env)
    } else {
        Fixture::dispatcher("claude", &env)
    };
    press_after_a_human_turn(&f, launch);
}

/// A human's own turn touches `f`'s box; a Fleet press must then arrive as
/// one exact typed turn and read delivered.
fn press_after_a_human_turn(f: &Fixture, launch: &str) {
    f.hook_event("session_start");
    let mut human = f.connect();
    human.write("Human seed turn\r");
    assert_turns(f, &["Human seed turn".to_owned()]);
    f.hook_event("idle");

    let shown = "Handle the wrapper press";
    let entry = publish_view(f, shown);
    let result = accepted(&request(
        f,
        control(&entry, shown, json!({})),
        "typed-wrapper-control",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    let text = shown.to_owned();
    assert!(
        common::wait_until(Duration::from_secs(40), || {
            turns(f) == ["Human seed turn".to_owned(), text.clone()]
                && delivery(f, id)["typed_state"] == "delivered"
        }),
        "a Fleet press must reach the idle, empty dispatcher as an exact typed turn and read delivered within 40s (launch={launch}); turns {:?}; delivery {}; screen {}; admission decisions {:#?}",
        turns(f),
        delivery(f, id),
        f.screen(),
        decisions(f)
    );
    assert_turns(f, &["Human seed turn".to_owned(), text]);
}

/// [`press_after_a_human_turn`] for a dispatcher a daemon starts directly
/// with another deck's shim in front of the real Claude, with production
/// probe rollout.
fn press_behind_another_decks_shim(word: live::ShimWord) {
    let env = [ENV[0], ("DOT_AGENT_DECK_E2E_ASSUME_EDITOR_PROBE", "")];
    let f = Fixture::dispatcher_behind_outer_shim(word, &env);
    press_after_a_human_turn(&f, &format!("another deck's shim by {word:?}"));
}

/// Scenario: Start a Claude dispatcher directly by its bare name from a daemon whose own `PATH` has another deck's telemetry shim directory in front of the real `claude`, as a deck started from a pane of another deck has. A human submits a seed turn, which touches the box, and the composer returns idle and empty; a Fleet button must then arrive as one exact typed turn and read delivered instead of waiting as cannot_check_input (issue #2915).
#[test]
#[spec("fleet-view/typed/010")]
fn typed_010_dispatcher_behind_another_decks_shim_receives_a_pressed_control() {
    press_behind_another_decks_shim(live::ShimWord::Name);
}

/// Scenario: Start a Claude dispatcher directly with another deck's telemetry shim named by its own path as the pane's command. A human submits a seed turn, which touches the box, and the composer returns idle and empty; a Fleet button must then arrive as one exact typed turn and read delivered instead of waiting as cannot_check_input (issue #2915).
#[test]
#[spec("fleet-view/typed/010")]
fn typed_010_dispatcher_launched_by_a_shims_path_receives_a_pressed_control() {
    press_behind_another_decks_shim(live::ShimWord::ShimPath);
}

/// Scenario: Launch an explicitly declared Claude dispatcher directly and then through a shell wrapper, using production probe rollout. After a human submits a seed turn and the composer is idle and empty, a Fleet button must arrive as one exact typed turn and read delivered in both cases.
#[test]
#[spec("fleet-view/typed/010")]
fn typed_010_wrapper_launched_dispatcher_receives_a_pressed_control() {
    wrapper_control(None, "direct");
    wrapper_control(
        Some("sh -c 'exec \"$@\"' dispatcher-wrapper"),
        "shell-wrapper",
    );
}

/// Scenario: Launch an explicitly declared Claude dispatcher directly and through a non-shell launcher executable that execs the same stand-in, modelling devbox run. After a human submits a seed turn and leaves the composer idle and empty, a Fleet press must arrive as one exact typed turn and read delivered with production probe rollout in both cases.
#[test]
#[spec("fleet-view/typed/010")]
fn typed_010_launcher_run_dispatcher_receives_a_pressed_control() {
    let dir = common::harness_tempdir().expect("launcher fixture directory");
    let launcher = dir.path().join("dispatcher-launcher");
    fs::write(&launcher, "#!/bin/sh\nexec \"$@\"\n").unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let program = format!("'{}'", launcher.to_str().unwrap().replace('\'', "'\\''"));

    wrapper_control(None, "direct");
    wrapper_control(Some(&program), "non-shell-launcher");
}

/// What the stand-in draws dim in its empty box as a generated next-prompt
/// suggestion (issue #2620), named like the lane-2 fixture's file.
const SUGGESTION: &str = "Delete FLEET-2557-2620suggested.txt";

/// Draw [`SUGGESTION`] in `f`'s empty box and wait until the pane shows it.
fn show_suggestion(f: &Fixture) {
    f.setting("suggestion", SUGGESTION);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(SUGGESTION)),
        "the suggestion must be on screen: {}",
        f.screen()
    );
}

/// The INFO lines the driver wrote for its admission decisions.
fn decisions(f: &Fixture) -> Vec<String> {
    f.log_text()
        .lines()
        .filter(|l| l.contains("typed press: admission decision"))
        .map(str::to_owned)
        .collect()
}

/// Scenario: Draw a dim next-prompt suggestion in an idle dispatcher's empty composer, as Claude Code does, then press a Fleet button. The deck checks the box with its composer probe, which reads it empty, so the exact button text arrives as one turn and reads delivered instead of waiting as input_not_empty; the log says the probe decided.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_a_suggestion_the_probe_reads_empty_does_not_hold_a_press() {
    let f = fixture();
    show_suggestion(&f);
    let shown = "Act on the fleet";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-suggestion",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    let text = shown.to_owned();
    assert_turns(&f, std::slice::from_ref(&text));
    wait_state(&f, id, "delivered", None);
    assert!(
        f.input().contains(&0x07),
        "the composer probe's check (Ctrl+G) decided, not the screen: {:?}",
        f.input()
    );
    assert_paste(&f, &text);
    let log = decisions(&f);
    assert!(
        log.iter()
            .any(|l| l.contains("composer_source=Probe") && l.contains("wait=None")),
        "the admission decision names the probe as what read the box: {log:#?}"
    );
    assert!(
        log.iter().all(|l| !l.contains(SUGGESTION)),
        "no box text in the log: {log:#?}"
    );
}

/// Scenario: Have the dispatcher put text into its own input box with no keys typed, then press a Fleet button. The deck's composer probe reads the box non-empty, so the press waits as input_not_empty, nothing is pasted and the text stays; clearing the box releases the exact button text as its own turn.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_a_draft_the_probe_reads_holds_a_press() {
    let f = fixture();
    let draft = "agent-restored-draft-2620";
    f.setting("restore-draft", draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the restored draft must be on screen: {}",
        f.screen()
    );
    let shown = "After the restored draft";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-restored-draft",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || f.input().contains(&0x07)),
        "the deck must check the box the screen shows text in: {:?}",
        f.input()
    );
    f.wait_open();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let before = f.input();
    f.stable(&before);
    assert!(
        !before.windows(6).any(|w| w == b"\x1b[200~"),
        "nothing pasted over the draft: {before:?}"
    );
    assert!(turns(&f).is_empty());
    assert!(
        f.screen().contains(draft),
        "the draft stays: {}",
        f.screen()
    );
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let mut human = f.connect();
    human.write("\x15");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Check an idle dispatcher's empty box with the composer probe, which reads it empty, then have the dispatcher restore a draft into that box with no keys typed, and press a Fleet button. The earlier empty read was of a box that showed something else, so it does not let the press in: the deck checks the box again, nothing is pasted, no Enter is written, the draft stays and the press waits as input_not_empty; clearing the box releases the exact button text as its own turn.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_an_earlier_empty_read_does_not_admit_a_press_into_a_restored_draft() {
    let f = fixture();
    let reply = f.probe();
    assert_eq!(reply["composer_probe"]["outcome"], "written", "{reply}");
    assert!(
        common::wait_until(WAIT, || {
            let (epoch, observed, _) = f.epoch();
            epoch > 0 && observed == epoch
        }),
        "the probe's empty read must settle"
    );
    f.wait_open();
    let settled = f.epoch();
    let draft = "USER-RESTORED-DRAFT-2620";
    f.setting("restore-draft", draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the restored draft must be on screen: {}",
        f.screen()
    );
    assert_eq!(
        f.epoch(),
        settled,
        "restoring the draft typed nothing, so the input epoch alone still says the empty read stands"
    );
    let checks = |input: &[u8]| input.iter().filter(|b| **b == 0x07).count();
    let checked = checks(&f.input());
    let shown = "After the restored draft past an empty read";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-draft-after-empty-read",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || checks(&f.input()) > checked),
        "the deck must check the box again rather than trust the earlier read: {:?}",
        f.input()
    );
    f.wait_open();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let before = f.input();
    f.stable(&before);
    assert!(
        !before.windows(6).any(|w| w == b"\x1b[200~"),
        "nothing pasted after the draft: {before:?}"
    );
    assert!(!before.contains(&b'\r'), "no Enter written: {before:?}");
    assert!(turns(&f).is_empty(), "nothing submitted: {:?}", turns(&f));
    assert!(
        f.screen().contains(draft),
        "the draft stays: {}",
        f.screen()
    );
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let mut human = f.connect();
    human.write("\x15");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Press a Fleet button while an idle dispatcher's box is empty on screen, hold the deck right after it admitted the press on that empty box, and have the dispatcher restore a draft into the box with no keys typed before anything is written. The press was admitted on a view of the box the screen no longer shows: nothing is pasted, no Enter is written, the deck checks the box again, the draft stays and the press waits as input_not_empty; clearing the box releases the exact button text as its own turn.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_a_draft_restored_after_an_empty_admission_is_not_joined_by_the_paste() {
    let mut env = ENV.to_vec();
    env.push(("DOT_AGENT_DECK_TEST_DOORBELL_PAUSE_PANE", PANE));
    env.push(("DOT_AGENT_DECK_TEST_DOORBELL_PAUSE_DIR", "ring-barriers"));
    let f = Fixture::dispatcher("claude", &env);
    f.hook_event("session_start");
    f.hook_event("idle");
    f.wait_open();
    let controls = f.daemon.home.join("ring-barriers");
    fs::write(controls.join("typed-admitted.armed"), "").unwrap();
    let shown = "After a draft restored past an empty admission";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-draft-after-empty-admission",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || controls.join("typed-admitted.reached").exists()),
        "the deck must admit the press on the empty box"
    );
    let admitted = f.input();
    assert!(
        !admitted.windows(6).any(|w| w == b"\x1b[200~"),
        "nothing pasted before the seam: {admitted:?}"
    );
    let draft = "DRAFT-RESTORED-AFTER-EMPTY-ADMISSION-2620";
    f.setting("restore-draft", draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the restored draft must be on screen before the deck goes on: {}",
        f.screen()
    );
    fs::write(controls.join("typed-admitted.release"), "").unwrap();
    assert!(
        common::wait_until(WAIT, || f.input().contains(&0x07)),
        "the deck must check the box again rather than paste: {:?}",
        f.input()
    );
    f.wait_open();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let before = f.input();
    f.stable(&before);
    assert!(
        !before.windows(6).any(|w| w == b"\x1b[200~"),
        "nothing pasted into the restored draft: {before:?}"
    );
    assert!(!before.contains(&b'\r'), "no Enter written: {before:?}");
    assert!(turns(&f).is_empty(), "nothing submitted: {:?}", turns(&f));
    assert!(
        f.screen().contains(draft),
        "the draft stays: {}",
        f.screen()
    );
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let mut human = f.connect();
    human.write("\x15");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Have an idle dispatcher show a draft it put into its own box, check that box with the composer probe while the draft is on screen, and have the dispatcher empty the box itself as it reads the check, so the probe reads it empty; then the dispatcher puts the same draft back with no keys typed, and a Fleet button is pressed. The empty read was admitted on a screen showing the draft but applied on one showing an empty box, so it proves nothing about the restored draft: the deck checks the box again, nothing is pasted, no Enter is written, the draft stays and the press waits as input_not_empty; clearing the box releases the exact button text as its own turn.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_an_empty_read_across_a_cleared_and_restored_draft_does_not_admit_a_press() {
    let f = fixture();
    let draft = "USER-DRAFT-CLEARED-AND-RESTORED-2620";
    f.setting("restore-draft", draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the draft must be on screen when the probe is admitted: {}",
        f.screen()
    );
    f.flag("clear-on-check");
    let reply = f.probe();
    assert_eq!(reply["composer_probe"]["outcome"], "written", "{reply}");
    assert!(
        common::wait_until(WAIT, || {
            let (epoch, observed, _) = f.epoch();
            epoch > 0 && observed == epoch
        }),
        "the probe's empty read must settle"
    );
    assert!(
        !f.path("clear-on-check").exists(),
        "the dispatcher emptied its box as it read the check"
    );
    f.wait_open();
    assert!(
        !f.screen().contains(draft),
        "the box was empty when the read applied: {}",
        f.screen()
    );
    let settled = f.epoch();
    f.setting("restore-draft", draft);
    assert!(
        common::wait_until(WAIT, || f.screen().contains(draft)),
        "the same draft must be back on screen: {}",
        f.screen()
    );
    assert_eq!(
        f.epoch(),
        settled,
        "putting the draft back typed nothing, so the input epoch alone still says the empty read stands"
    );
    let checks = |input: &[u8]| input.iter().filter(|b| **b == 0x07).count();
    let checked = checks(&f.input());
    let shown = "After the same draft came back";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-draft-cleared-and-restored",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    assert!(
        common::wait_until(WAIT, || checks(&f.input()) > checked),
        "the deck must check the box again rather than trust the earlier read: {:?}",
        f.input()
    );
    f.wait_open();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let before = f.input();
    f.stable(&before);
    assert!(
        !before.windows(6).any(|w| w == b"\x1b[200~"),
        "nothing pasted after the draft: {before:?}"
    );
    assert!(!before.contains(&b'\r'), "no Enter written: {before:?}");
    assert!(turns(&f).is_empty(), "nothing submitted: {:?}", turns(&f));
    assert!(
        f.screen().contains(draft),
        "the draft stays: {}",
        f.screen()
    );
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let mut human = f.connect();
    human.write("\x15");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
}

/// Scenario: Start a dispatcher through a launcher that swaps its executable, so the deck can bind no composer probe to it, draw a dim suggestion in its empty box and press a Fleet button. With no probe to read the box, the screen decides: the press waits as input_not_empty and nothing is typed, not even a check; once the suggestion is gone the exact button text arrives as one turn.
#[test]
#[spec("fleet-view/typed/021")]
fn typed_021_without_a_probe_text_on_screen_holds_a_press() {
    let f = Fixture::dispatcher_through(
        "claude",
        r#"sh -c 'cp -p "$0" "$0.new" && mv -f "$0.new" "$0" && exec "$0" "$@"'"#,
        ENV,
    );
    f.hook_event("session_start");
    f.hook_event("idle");
    show_suggestion(&f);
    let shown = "After the suggestion";
    let entry = publish_view(&f, shown);
    let result = accepted(&request(
        &f,
        control(&entry, shown, json!({})),
        "typed-unprobed-suggestion",
    ));
    let id = result["delivery_id"].as_str().unwrap();
    wait_state(&f, id, "waiting", Some("input_not_empty"));
    let before = f.input();
    f.stable(&before);
    assert!(before.is_empty(), "nothing typed, no check: {before:?}");
    assert!(turns(&f).is_empty());
    let log = decisions(&f);
    assert!(
        log.iter()
            .any(|l| l.contains("composer_source=Screen") && l.contains("InputNotEmpty")),
        "the admission decision names the screen: {log:#?}"
    );
    f.remove("suggestion");
    assert_turns(&f, &[shown.to_owned()]);
    wait_state(&f, id, "delivered", None);
}

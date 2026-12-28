//! What counts as a paste when the terminal does not say ([`super::gather`]),
//! and on Windows what a real console makes of one (PRD #2828).

use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

use super::gather::{Gatherer, LOCAL_PASTE_KEYS, REMOTE_PASTE_KEYS, WaitClock, pasted_text};

const PRESS: KeyEventKind = KeyEventKind::Press;
const RELEASE: KeyEventKind = KeyEventKind::Release;

/// The key a console reports for `c`.
fn code(c: char) -> KeyCode {
    match c {
        '\r' => KeyCode::Enter,
        '\t' => KeyCode::Tab,
        c => KeyCode::Char(c),
    }
}

fn key(code: KeyCode, kind: KeyEventKind) -> Event {
    Event::Key(KeyEvent::new_with_kind(code, KeyModifiers::NONE, kind))
}

/// What a console delivers for pasted `text`: each key released before the
/// next is pressed.
fn console_paste(text: &str) -> Vec<Event> {
    text.chars()
        .flat_map(|c| [key(code(c), PRESS), key(code(c), RELEASE)])
        .collect()
}

/// A person at a keyboard, and the events the deck's loop gets from it.
struct Keyboard {
    gatherer: Gatherer,
    now: Instant,
}

impl Keyboard {
    fn new(min_keys: usize) -> Self {
        Self {
            gatherer: Gatherer::new(min_keys),
            now: Instant::now(),
        }
    }

    fn local() -> Self {
        Self::new(LOCAL_PASTE_KEYS)
    }

    fn wait(&mut self, millis: u64) -> &mut Self {
        self.now += Duration::from_millis(millis);
        self
    }

    fn event(&mut self, event: Event) -> &mut Self {
        self.gatherer.push(event, self.now);
        self
    }

    /// Everything in one write of the console.
    fn batch(&mut self, events: impl IntoIterator<Item = Event>) -> &mut Self {
        for event in events {
            self.now += Duration::from_micros(20);
            self.event(event);
        }
        self
    }

    /// The events handed on by now, without key releases, which the loop
    /// ignores.
    fn handed_on(&mut self) -> Vec<Event> {
        self.gatherer.settle(self.now);
        std::iter::from_fn(|| self.gatherer.next())
            .filter(|event| !matches!(event, Event::Key(key) if key.kind == RELEASE))
            .collect()
    }

    /// The same once nothing more arrives.
    fn at_rest(&mut self) -> Vec<Event> {
        self.wait(200).handed_on()
    }
}

fn pressed(text: &str) -> Vec<Event> {
    text.chars().map(|c| key(code(c), PRESS)).collect()
}

fn paste(text: &str) -> Vec<Event> {
    vec![Event::Paste(text.to_string())]
}

#[test]
fn several_lines_arrive_as_one_paste_that_ends_without_an_enter() {
    for text in [
        "first\rsecond\rthird",
        "first\rsecond\r",
        "one whole line\r",
        "\r\rafter blank lines",
        "Grüße, ça va? €\r\t日本語 😀👍🏽\rend",
        "a\rb",
    ] {
        let got = Keyboard::local().batch(console_paste(text)).at_rest();
        assert_eq!(got, paste(text), "{text:?}");
    }
}

#[test]
fn a_large_paste_in_several_batches_stays_one_paste_in_its_order() {
    let text: String = (0..5_000).map(|n| format!("line {n}\r")).collect();
    let events = console_paste(&text);
    let mut keyboard = Keyboard::local();
    for batch in events.chunks(4_096) {
        keyboard.batch(batch.to_vec()).wait(30);
        keyboard.gatherer.settle(keyboard.now);
        assert!(!keyboard.gatherer.is_ready(), "handed on before its end");
    }
    assert_eq!(keyboard.at_rest(), paste(&text));
}

#[test]
fn typing_is_never_a_paste_however_fast() {
    // 25 keys a second, each held past the next one's press, and Enter right
    // after the last letter.
    let mut keyboard = Keyboard::local();
    let text = "git status\r";
    let mut previous = None;
    for c in text.chars() {
        keyboard.wait(34).event(key(code(c), PRESS));
        if let Some(previous) = previous.replace(c) {
            keyboard.wait(6).event(key(code(previous), RELEASE));
        }
    }
    assert_eq!(keyboard.at_rest(), pressed(text));

    // Two keys hit together, then Enter.
    let mut keyboard = Keyboard::local();
    keyboard.batch(pressed("ls")).wait(20).batch(pressed("\r"));
    assert_eq!(keyboard.at_rest(), pressed("ls\r"));
}

#[test]
fn a_held_key_is_never_a_paste() {
    for c in ['\r', 'x'] {
        let held = c.to_string().repeat(40);
        let mut keyboard = Keyboard::local();
        for press in pressed(&held) {
            keyboard.wait(30).event(press);
        }
        assert_eq!(keyboard.at_rest(), pressed(&held), "{c:?}");
    }
    // Not even when the machine stood still and they all come at once, with
    // what was typed before and after, and whether or not it was let go.
    for (before, c, after) in [
        ("", '\r', ""),
        ("", 'j', ""),
        ("", 'j', "\r"),
        ("ls", '\r', ""),
        ("hm", 'm', "\r"),
    ] {
        let held: String = std::iter::repeat_n(c, 12).collect();
        let mut burst = console_paste(before);
        burst.extend(pressed(&held));
        burst.push(key(code(c), RELEASE));
        burst.extend(console_paste(after));
        let typed = pressed(&format!("{before}{held}{after}"));
        assert_eq!(Keyboard::local().batch(burst).at_rest(), typed, "{typed:?}");
    }
    for held in ["\r".repeat(6), "j".repeat(40)] {
        let held = pressed(&held);
        assert_eq!(Keyboard::local().batch(held.clone()).at_rest(), held);
    }
}

/// A console presses a pasted character the keyboard layout lacks and never
/// releases it, so a double one looks like a held key.
#[test]
fn a_paste_the_keyboard_layout_cannot_type_stays_a_paste() {
    for text in ["hello\rcoffee", "日日日\r本本", "── tree ──\r"] {
        let got = Keyboard::local().batch(pressed(text)).at_rest();
        assert_eq!(got, paste(text), "{text:?}");
    }
}

/// Typed while the machine stood still, each key let go before the next: the
/// same events as a paste. A short command must still be sent, and half a
/// prompt must not.
#[test]
fn a_short_line_and_its_enter_are_sent_and_two_lines_are_a_paste() {
    for typed in ["ls\r", "y\r\r", "npm test\r"] {
        let got = Keyboard::local().batch(console_paste(typed)).at_rest();
        assert_eq!(got, pressed(typed), "{typed:?}");
    }
    for text in ["ls\rcd", "a\r\rb", "git status\r"] {
        let got = Keyboard::local().batch(console_paste(text)).at_rest();
        assert_eq!(got, paste(text), "{text:?}");
    }
}

/// Text copied from anywhere can hold control characters, which a console
/// turns into Escape, Backspace and shortcuts.
#[test]
fn control_keys_inside_a_paste_are_dropped() {
    let controls = || {
        let with_ctrl = |c, kind| {
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char(c),
                KeyModifiers::CONTROL,
                kind,
            ))
        };
        [
            key(KeyCode::Esc, PRESS),
            key(KeyCode::Esc, RELEASE),
            with_ctrl('w', PRESS),
            with_ctrl('w', RELEASE),
            key(KeyCode::Backspace, PRESS),
            key(KeyCode::Backspace, RELEASE),
        ]
    };
    let mut events = console_paste("one");
    events.extend(controls());
    events.extend(console_paste("\rtwo"));
    events.extend(controls());
    events.extend(console_paste("q"));
    assert_eq!(
        Keyboard::local().batch(events).at_rest(),
        paste("one\rtwoq")
    );

    // Pressed by hand after a paste, they count.
    let mut keyboard = Keyboard::local();
    keyboard.batch(console_paste("one\rtwo")).wait(20);
    keyboard.event(key(KeyCode::Esc, PRESS));
    let mut expected = paste("one\rtwo");
    expected.push(key(KeyCode::Esc, PRESS));
    assert_eq!(keyboard.at_rest(), expected);
}

/// A machine that stood still delivers what was typed meanwhile at once. Keys
/// that overlap were typed, whatever the time between them says.
#[test]
fn overlapping_keys_are_typing_even_when_they_arrive_together() {
    let typed = [
        key(code('l'), PRESS),
        key(code('s'), PRESS),
        key(code('l'), RELEASE),
        key(code('\r'), PRESS),
        key(code('s'), RELEASE),
        key(code('\r'), RELEASE),
    ];
    assert_eq!(Keyboard::local().batch(typed).at_rest(), pressed("ls\r"));
}

/// What the old console delivers for pasted `text` whose line breaks are line
/// feeds alone: Ctrl+Enter for each.
fn old_console_paste(text: &str) -> Vec<Event> {
    text.chars()
        .flat_map(|c| [PRESS, RELEASE].map(|kind| (c, kind)))
        .map(|(c, kind)| match c {
            '\n' => Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::CONTROL,
                kind,
            )),
            c => key(code(c), kind),
        })
        .collect()
}

#[test]
fn line_feeds_pasted_into_the_old_console_are_line_breaks() {
    for text in ["first line\nsecond line\nthird line", "a\nb", "a\n\nb\n"] {
        let got = Keyboard::local().batch(old_console_paste(text)).at_rest();
        assert_eq!(got, paste(&text.replace('\n', "\r")), "{text:?}");
    }

    // Pressed by hand, alone or held down, it stays the shortcut.
    let ctrl_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL));
    for presses in [1, 6] {
        let pressed = vec![ctrl_enter.clone(); presses];
        assert_eq!(Keyboard::local().batch(pressed.clone()).at_rest(), pressed);
    }
}

/// `text` as the old console marks it for ssh. A mark's characters come
/// without a key, its escape character included.
fn marked_paste(text: &str) -> Vec<Event> {
    console_paste(&format!("\x1b[200~{text}\x1b[201~"))
}

/// Over ssh the characters arrive in pieces of any size, with pauses.
#[test]
fn a_paste_the_old_console_marked_arrives_whole_over_ssh() {
    for text in ["a\rb", "x1\rx2\r", "ls\r", "tab\there [200 [201~ end", "x"] {
        for piece in [1, 2, 3, 5, 1000] {
            let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
            for events in marked_paste(text).chunks(piece) {
                keyboard.batch(events.to_vec()).wait(300);
                keyboard.gatherer.settle(keyboard.now);
            }
            assert_eq!(keyboard.at_rest(), paste(text), "{text:?} by {piece}");
            // Typing works as before after it.
            assert_eq!(keyboard.batch(pressed("\r")).at_rest(), pressed("\r"));
        }
    }
}

#[test]
fn a_marked_paste_keeps_its_place_and_drops_control_keys() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard
        .batch(pressed("hi"))
        .batch(marked_paste("one\rtwo"));
    let mut expected = pressed("hi");
    expected.extend(paste("one\rtwo"));
    assert_eq!(keyboard.at_rest(), expected);

    let mut events = marked_paste("one\rtwo");
    let bell = Event::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    events.splice(16..16, [bell, key(KeyCode::Backspace, PRESS)]);
    assert_eq!(keyboard.batch(events).at_rest(), paste("one\rtwo"));

    // Nothing pasted is nothing to hand on.
    assert_eq!(keyboard.batch(marked_paste("")).at_rest(), []);
}

/// The connection stalls in the middle: no line of what came is submitted.
#[test]
fn half_a_marked_paste_is_still_a_paste() {
    let whole = marked_paste("one\rtwo\rthree");
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard.batch(whole[..2 * "?[200~one\rtwo\r".len()].to_vec());
    assert_eq!(keyboard.wait(4_000).handed_on(), []);
    assert!(keyboard.gatherer.settles_in(keyboard.now).is_some());
    assert_eq!(keyboard.wait(2_000).handed_on(), paste("one\rtwo\r"));
    assert_eq!(keyboard.gatherer.settles_in(keyboard.now), None);
    // An end mark that comes after all types nothing.
    assert_eq!(keyboard.batch(console_paste("\x1b[201~")).at_rest(), []);
}

/// A session over ssh into which half a marked paste came before it stalled;
/// the half was handed on.
fn cut_short_after(half: &str) -> Keyboard {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard.batch(console_paste(&format!("\x1b[200~{half}")));
    assert_eq!(keyboard.wait(6_000).handed_on(), paste(half));
    keyboard
}

/// PR #2945 review: the rest of a paste the connection stalled in presses no
/// Enter behind the half already handed on, with its end mark or before it.
#[test]
fn the_rest_of_a_stalled_marked_paste_submits_nothing() {
    for rest in ["\rtwo", "\r", "o\r", "two\r"] {
        let end = console_paste(&format!("{rest}\x1b[201~"));
        assert_eq!(
            cut_short_after("one").batch(end).at_rest(),
            paste(rest),
            "{rest:?} with its end mark"
        );
    }
    for rest in ["\rtwo", "two\r", "\r\r\r"] {
        let mut keyboard = cut_short_after("one");
        let got = keyboard.wait(3_000).batch(console_paste(rest)).at_rest();
        assert_eq!(got, paste(rest), "{rest:?} before its end mark");
        assert_eq!(keyboard.batch(console_paste("\x1b[201~")).at_rest(), []);
    }
}

/// Line breaks alone are the rest of such a paste only when each key was let
/// go before the next: a held Enter still submits, and so do line breaks
/// pasted where nothing was cut short.
#[test]
fn a_held_enter_is_no_rest_of_a_stalled_paste() {
    let held = pressed("\r\r\r\r");
    let mut keyboard = cut_short_after("one");
    assert_eq!(keyboard.batch(held.clone()).at_rest(), held);

    // Over ssh each repeat can come with a release. The time between two
    // repeats then tells it from a paste.
    let mut keyboard = cut_short_after("one");
    let mut got = Vec::new();
    for _ in 0..4 {
        keyboard.wait(30).batch(console_paste("\r"));
        got.extend(keyboard.wait(10).handed_on());
    }
    got.extend(keyboard.at_rest());
    assert_eq!(got, held);

    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    let alone = keyboard.batch(console_paste(&"\r".repeat(30))).at_rest();
    assert_eq!(alone, pressed(&"\r".repeat(30)));
}

/// PR #2945 review: a paste whose end mark was lost is handed on when the next
/// one starts, as its own, and the next has its whole time.
#[test]
fn a_second_marked_paste_has_its_own_text_and_time() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard.batch(console_paste("\x1b[200~one"));
    // Kept open by a key every 4 s, up to 28 s.
    for _ in 0..7 {
        keyboard.wait(4_000).batch(console_paste("."));
    }
    keyboard.batch(console_paste("\x1b[200~two\r"));
    assert_eq!(keyboard.handed_on(), paste("one......."));
    assert_eq!(keyboard.wait(4_000).handed_on(), []);
    keyboard.batch(console_paste("three\x1b[201~"));
    assert_eq!(keyboard.at_rest(), paste("two\rthree"));
}

/// The machine stands still in the middle of a paste for longer than a paste
/// pauses: a line break that arrives alone after it still belongs to the text
/// behind it, and one pressed by hand after a paste still submits.
#[test]
fn the_rest_of_an_interrupted_paste_presses_no_enter() {
    let mut keyboard = Keyboard::local();
    keyboard.batch(console_paste("first line")).wait(60);
    keyboard.batch(console_paste("\r")).wait(20);
    keyboard.gatherer.settle(keyboard.now);
    keyboard.batch(console_paste("second line"));
    let mut expected = paste("first line");
    expected.extend(paste("\rsecond line"));
    assert_eq!(keyboard.at_rest(), expected);

    keyboard.batch(console_paste("\r"));
    assert_eq!(keyboard.wait(60).handed_on(), pressed("\r"));
}

/// A reader that wakes late does not make a pause in a paste, and one that
/// waited in vain does.
#[test]
fn a_reader_that_runs_late_splits_no_paste() {
    let mut clock = WaitClock::new();
    let mut gatherer = Gatherer::new(LOCAL_PASTE_KEYS);
    let wait = |gatherer: &Gatherer, clock: &WaitClock| {
        let idle = Duration::from_millis(50);
        gatherer
            .settles_in(clock.now())
            .map_or(idle, |due| due.min(idle))
    };
    for event in console_paste("a\rb") {
        let wait = wait(&gatherer, &clock);
        let at = clock.event(&event, wait, Duration::from_millis(80));
        gatherer.push(event, at);
        assert!(!gatherer.is_ready(), "a key was handed on alone");
    }
    for _ in 0..3 {
        let wait = wait(&gatherer, &clock);
        gatherer.settle(clock.silence(wait));
    }
    assert_eq!(gatherer.next(), Some(Event::Paste("a\rb".into())));

    let mut clock = WaitClock::new();
    let began = clock.now();
    let took = Duration::from_millis(3);
    let typed = key(code('a'), PRESS);
    let at = clock.event(&typed, Duration::from_millis(50), took);
    assert_eq!(at, began + took);
}

/// PR #2945 review: a mouse that moves the whole time does not hold what is
/// typed, so an Enter after it is one.
#[test]
fn a_moving_mouse_holds_no_typed_key() {
    let moved = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 1,
        row: 1,
        modifiers: KeyModifiers::NONE,
    });
    let step = Duration::from_micros(500);
    let mut clock = WaitClock::new();
    let mut gatherer = Gatherer::new(LOCAL_PASTE_KEYS);
    let mut arrives = |gatherer: &mut Gatherer, event: Event| {
        let idle = Duration::from_millis(50);
        let due = gatherer.settles_in(clock.now());
        let wait = due.map_or(idle, |due| due.min(idle));
        let at = if wait < step {
            // Nothing had come when the wait was over.
            gatherer.settle(clock.silence(wait));
            clock.event(&event, idle, step - wait)
        } else {
            clock.event(&event, wait, step)
        };
        gatherer.push(event, at);
    };
    for typed in pressed("fix the bug\r") {
        arrives(&mut gatherer, typed.clone());
        // 7 ms of movement.
        for _ in 0..14 {
            arrives(&mut gatherer, moved.clone());
        }
        let keys: Vec<_> = std::iter::from_fn(|| gatherer.next())
            .filter(|event| *event != moved)
            .collect();
        assert_eq!(keys, [typed]);
    }
}

/// Once the end mark has come, or none has for a minute, a delayed packet of
/// typed keys is typing again.
#[test]
fn a_stalled_marked_paste_does_not_change_typing_for_good() {
    let typed = pressed("ls\r");
    let mut ended = cut_short_after("one");
    ended.batch(console_paste("\x1b[201~"));
    assert_eq!(ended.batch(console_paste("ls\r")).at_rest(), typed);

    let mut given_up = cut_short_after("one");
    given_up.wait(61_000);
    assert_eq!(given_up.batch(console_paste("ls\r")).at_rest(), typed);
}

/// The keys right before an end mark are a paste even when no start mark was
/// seen, and right before a start mark they are typing.
#[test]
fn an_end_mark_makes_a_paste_of_the_keys_before_it() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    let end = console_paste("a\rb\x1b[201~");
    assert_eq!(keyboard.batch(end).at_rest(), paste("a\rb"));

    // The mark's own characters can come late.
    let end = console_paste("a\rb\x1b[201~");
    let (begun, rest) = end.split_at(8);
    keyboard.batch(begun.to_vec());
    assert_eq!(keyboard.wait(300).handed_on(), []);
    assert_eq!(keyboard.batch(rest.to_vec()).at_rest(), paste("a\rb"));

    let mut expected = pressed("a\rb");
    expected.extend(paste("x"));
    let start = console_paste("a\rb\x1b[200~x\x1b[201~");
    assert_eq!(keyboard.batch(start).at_rest(), expected);
}

/// With its end mark lost, a marked paste does not take in what is typed for as
/// long as someone types.
#[test]
fn a_lost_end_mark_does_not_swallow_typing_for_ever() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard.batch(console_paste("\x1b[200~one"));
    let escape = key(KeyCode::Esc, PRESS);
    let mut seconds = 0;
    while keyboard.handed_on().is_empty() {
        seconds += 1;
        assert!(seconds <= 31, "still swallowed after {seconds} s of typing");
        assert!(keyboard.gatherer.settles_in(keyboard.now).is_some());
        keyboard.wait(1_000).event(key(KeyCode::Char('x'), PRESS));
    }
    keyboard.at_rest();
    keyboard.event(escape.clone());
    assert_eq!(keyboard.handed_on(), [escape]);
}

/// Thrown away in the middle, the rest of it is still no typing.
#[test]
fn a_marked_paste_thrown_away_does_not_go_on_as_keys() {
    let whole = marked_paste("one\rtwo");
    let (first, rest) = whole.split_at(20);
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    keyboard.batch(first.to_vec());
    keyboard.gatherer.discard_held();
    assert_eq!(keyboard.batch(rest.to_vec()).at_rest(), paste("two"));
}

/// An escape character no mark follows is dropped, and the Escape key neither
/// waits nor begins a mark.
#[test]
fn what_is_no_mark_is_typing() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    for typed in ["[A", "x", "[20x"] {
        let got = keyboard
            .batch(console_paste(&format!("\x1b{typed}")))
            .at_rest();
        assert_eq!(got, pressed(typed), "{typed:?}");
    }
    let escape = key(KeyCode::Esc, PRESS);
    keyboard.event(escape.clone());
    assert_eq!(keyboard.handed_on(), [escape]);
    assert_eq!(keyboard.batch(pressed("[200~")).at_rest(), pressed("[200~"));
}

/// Over ssh one late packet can carry several typed keys.
#[test]
fn over_ssh_it_takes_more_keys_to_make_a_paste() {
    let mut keyboard = Keyboard::new(REMOTE_PASTE_KEYS);
    let typed = "ls\rcd src\r";
    assert_eq!(
        keyboard.batch(console_paste(typed)).at_rest(),
        pressed(typed)
    );
    let text = "a first line\rand a second one";
    assert_eq!(keyboard.batch(console_paste(text)).at_rest(), paste(text));
}

#[test]
fn a_typed_key_waits_only_a_few_milliseconds() {
    let mut keyboard = Keyboard::local();
    keyboard.batch(pressed("a"));
    assert!(keyboard.gatherer.settles_in(keyboard.now).unwrap() <= Duration::from_millis(6));
    assert_eq!(keyboard.wait(6).handed_on(), pressed("a"));
    assert_eq!(keyboard.gatherer.settles_in(keyboard.now), None);
}

/// The key that asked for the paste is let go while the paste arrives.
#[test]
fn the_release_of_the_paste_shortcut_does_not_spoil_the_paste() {
    let mut events = console_paste("one\rtwo");
    events.insert(6, key(code('v'), RELEASE));
    assert_eq!(Keyboard::local().batch(events).at_rest(), paste("one\rtwo"));
}

#[test]
fn a_shortcut_passes_at_once_and_after_what_was_typed_before_it() {
    let ctrl_w = Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    let shift_enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    for shortcut in [ctrl_w, shift_enter, key(KeyCode::Up, PRESS)] {
        let mut keyboard = Keyboard::local();
        keyboard.batch(pressed("a")).event(shortcut.clone());
        let mut expected = pressed("a");
        expected.push(shortcut);
        assert_eq!(keyboard.handed_on(), expected);
    }
}

/// Focus and size reports say nothing about the keys around them.
#[test]
fn a_focus_or_resize_report_does_not_split_a_paste() {
    let mut events = console_paste("one\rtwo");
    events.insert(5, Event::FocusGained);
    events.insert(9, Event::Resize(80, 24));
    let mut keyboard = Keyboard::local();
    keyboard.batch(events);
    assert_eq!(
        keyboard.handed_on(),
        [Event::FocusGained, Event::Resize(80, 24)]
    );
    assert_eq!(keyboard.at_rest(), paste("one\rtwo"));
}

#[test]
fn keys_held_back_can_be_thrown_away() {
    let mut keyboard = Keyboard::local();
    keyboard.batch(pressed("\r"));
    // The event loop is told which: the key may still be down, and its next
    // repeat is no new press.
    assert_eq!(keyboard.gatherer.discard_held(), pressed("\r"));
    assert_eq!(keyboard.at_rest(), []);
}

/// A console reports a line feed as Ctrl+J; alone it stays that shortcut.
#[test]
fn a_line_feed_inside_a_paste_is_part_of_it() {
    let line_feed = |kind| {
        let code = KeyCode::Char('j');
        Event::Key(KeyEvent::new_with_kind(code, KeyModifiers::CONTROL, kind))
    };
    let mut events = console_paste("one");
    events.extend([line_feed(PRESS), line_feed(RELEASE)]);
    events.extend(console_paste("two"));
    assert_eq!(
        pasted_text(&events, LOCAL_PASTE_KEYS).as_deref(),
        Some("one\ntwo")
    );

    let mut keyboard = Keyboard::local();
    keyboard.event(line_feed(PRESS));
    assert_eq!(keyboard.at_rest(), [line_feed(PRESS)]);
}

#[cfg(windows)]
mod console {
    use std::io::{Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

    use super::*;

    /// Set to the file the child writes its events to.
    const CHILD: &str = "DAD_TERMINAL_INPUT_EVENTS";
    /// Set when the child is to ignore Ctrl-Break, as the TUI does.
    const IGNORES_BREAK: &str = "DAD_TERMINAL_INPUT_IGNORES_BREAK";
    const LIMIT: Duration = Duration::from_secs(60);
    /// Longer than any pause inside a paste, with room for a loaded machine.
    const APART: Duration = Duration::from_millis(300);

    /// The child on the console: write down each event the deck's loop would
    /// get, until Ctrl+D.
    fn write_events_to(file: &Path) {
        let mut out = std::fs::File::create(file).unwrap();
        let mut note = |line: String| {
            out.write_all(format!("{line}\n").as_bytes()).unwrap();
        };
        let _ctrl_break = std::env::var_os(IGNORES_BREAK)
            .map(|_| crate::platform::tty_state::ignore_ctrl_break());
        crossterm::terminal::enable_raw_mode().unwrap();
        let _reading = crate::terminal_input::start();
        note("ready".into());
        let end = Instant::now() + LIMIT;
        while Instant::now() < end {
            if !crate::terminal_input::poll(Duration::from_millis(200)).unwrap() {
                continue;
            }
            match crate::terminal_input::read().unwrap() {
                Event::Paste(text) => note(format!("paste {text:?}")),
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    note(format!("key {:?} {:?}", key.code, key.modifiers));
                    if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('d') {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// This test program running `test` again as the child on a console of
    /// its own, whose keyboard this is.
    struct Console {
        child: Box<dyn Child + Send + Sync>,
        writer: Arc<Mutex<Box<dyn std::io::Write + Send>>>,
        events: PathBuf,
        _master: Box<dyn MasterPty + Send>,
        _scratch: tempfile::TempDir,
    }

    impl Console {
        fn running(test: &str, variables: &[(&str, &str)]) -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let events = scratch.path().join("events");
            let size = PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            };
            let pty = native_pty_system().openpty(size).unwrap();
            let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
            let test = format!("terminal_input::tests::console::{test}");
            command.args([test.as_str(), "--exact", "--nocapture"]);
            command.env(CHILD, &events);
            command.env_remove("SSH_CONNECTION");
            command.env_remove(IGNORES_BREAK);
            for (name, value) in variables {
                command.env(name, value);
            }
            let child = pty.slave.spawn_command(command).unwrap();
            drop(pty.slave);
            let mut output = pty.master.try_clone_reader().unwrap();
            let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
            let answers = Arc::clone(&writer);
            std::thread::spawn(move || {
                let mut seen = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n @ 1..) = output.read(&mut chunk) {
                    // A pseudoconsole asks where the cursor is, then goes on.
                    seen.extend_from_slice(&chunk[..n]);
                    if let Some(at) = seen.windows(4).position(|bytes| bytes == b"\x1b[6n") {
                        seen.drain(..at + 4);
                        let _ = answers.lock().unwrap().write_all(b"\x1b[1;1R");
                    }
                }
            });
            let console = Self {
                child,
                writer,
                events,
                _master: pty.master,
                _scratch: scratch,
            };
            console.events_when("start", |lines| !lines.is_empty());
            console
        }

        fn send(&self, text: &str) {
            let mut writer = self.writer.lock().unwrap();
            writer.write_all(text.as_bytes()).unwrap();
            writer.flush().unwrap();
        }

        /// The child's lines once `done` holds for them.
        fn events_when(&self, what: &str, done: impl Fn(&[String]) -> bool) -> Vec<String> {
            let end = Instant::now() + LIMIT;
            loop {
                let text = std::fs::read_to_string(&self.events).unwrap_or_default();
                let lines: Vec<String> = text.lines().map(str::to_string).collect();
                if done(&lines) {
                    return lines;
                }
                assert!(Instant::now() < end, "no {what}: {lines:#?}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            let _ = self.child.kill();
        }
    }

    /// The pastes among `lines`, joined: a loaded machine may split one.
    fn pasted(lines: &[String]) -> String {
        lines
            .iter()
            .filter_map(|line| line.strip_prefix("paste "))
            .map(|text| serde_json::from_str::<String>(text).unwrap())
            .collect()
    }

    /// The keys among `lines`, without the function key the answer about the
    /// cursor can look like.
    fn keys(lines: &[String]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|line| line.strip_prefix("key "))
            .filter(|key| !key.starts_with("F("))
            .collect()
    }

    /// PRD #2828: pasted text reaches the event loop whole through a real
    /// pseudoconsole, accents, emoji and tabs included, without an Enter for
    /// its line breaks; typed keys stay keys, and AltGr types its character.
    /// The vendored crossterm's Windows patch is what keeps the emoji, the
    /// characters no keyboard layout has, and AltGr.
    #[test]
    fn a_real_console_delivers_a_paste_whole_and_typing_as_keys() {
        if let Some(file) = std::env::var_os(CHILD) {
            return write_events_to(&PathBuf::from(file));
        }
        let console = Console::running(
            "a_real_console_delivers_a_paste_whole_and_typing_as_keys",
            &[],
        );
        let mixed = "Gr\u{fc}\u{df}e \u{20ac}\r\t\u{65e5}\u{672c} \u{1f600} end\r";
        let large: String = (0..300)
            .map(|n| format!("line {n} of a large one\r"))
            .collect();
        console.send(mixed);
        std::thread::sleep(APART);
        let (first, second) = large.split_at(large.len() / 2);
        console.send(first);
        std::thread::sleep(Duration::from_millis(10));
        console.send(second);
        let expected = format!("{mixed}{large}");
        let lines = console.events_when("whole paste", |lines| {
            pasted(lines).chars().count() >= expected.chars().count() || !keys(lines).is_empty()
        });
        assert_eq!(pasted(&lines), expected, "{lines:#?}");
        assert!(keys(&lines).is_empty(), "{lines:#?}");

        // A large paste again and again: a machine under load must not split
        // one so that part of it arrives as typed keys.
        let mut expected = expected;
        for _ in 0..10 {
            std::thread::sleep(APART);
            console.send(&large);
            expected.push_str(&large);
            let lines = console.events_when("whole large paste", |lines| {
                pasted(lines).chars().count() >= expected.chars().count() || !keys(lines).is_empty()
            });
            assert_eq!(pasted(&lines), expected, "{lines:#?}");
            assert!(keys(&lines).is_empty(), "{lines:#?}");
        }

        for typed in ["h", "i", "\r"] {
            console.send(typed);
            std::thread::sleep(APART);
        }
        // AltGr+Q on a German keyboard, as a terminal that knows keys sends
        // it: key, scan code, character, down, Right Alt and Left Ctrl.
        console.send("\x1b[81;16;64;1;9;1_\x1b[81;16;64;0;9;1_");
        std::thread::sleep(APART);
        console.send("\x04");
        let lines = console.events_when("end", |lines| {
            lines.last().is_some_and(|line| line.contains("CONTROL"))
        });
        assert_eq!(
            keys(&lines),
            [
                "Char('h') KeyModifiers(0x0)",
                "Char('i') KeyModifiers(0x0)",
                "Enter KeyModifiers(0x0)",
                "Char('@') KeyModifiers(0x0)",
                "Char('d') KeyModifiers(CONTROL)",
            ],
            "{lines:#?}"
        );
    }

    /// A key pressed and let go, as a terminal that knows keys sends it: its
    /// code, its scan code, its character and the keys held with it.
    fn stroke(key: u16, scan: u16, character: char, held: u16) -> String {
        let character = character as u32;
        [1, 0]
            .map(|down| format!("\x1b[{key};{scan};{character};{down};{held};1_"))
            .concat()
    }

    /// PRD #2828: what the old console makes of pasted text, through a real
    /// pseudoconsole. A line feed alone is Ctrl+Enter there. In an ssh session
    /// the console marks the paste with characters that belong to no key, and
    /// they arrive in pieces.
    #[test]
    fn a_paste_into_the_old_console_keeps_its_line_breaks_and_its_marks() {
        if let Some(file) = std::env::var_os(CHILD) {
            return write_events_to(&PathBuf::from(file));
        }
        let test = "a_paste_into_the_old_console_keeps_its_line_breaks_and_its_marks";
        const LEFT_CTRL: u16 = 8;
        let line_feed = stroke(13, 28, '\n', LEFT_CTRL);

        let console = Console::running(test, &[]);
        console.send(&format!("first line{line_feed}second line{line_feed}third"));
        let lines = console.events_when("paste", |lines| {
            pasted(lines).ends_with("third") || !keys(lines).is_empty()
        });
        assert_eq!(
            pasted(&lines),
            "first line\rsecond line\rthird",
            "{lines:#?}"
        );
        assert!(keys(&lines).is_empty(), "{lines:#?}");

        let console = Console::running(test, &[("SSH_CONNECTION", "192.0.2.1 1 192.0.2.2 22")]);
        let mark = |text: &str| text.chars().map(|c| stroke(0, 0, c, 0)).collect::<String>();
        for piece in [
            mark("\x1b"),
            mark("[20"),
            mark("0~") + "a",
            "\rb".into(),
            mark("\x1b[2"),
            mark("01~"),
        ] {
            console.send(&piece);
            std::thread::sleep(APART);
        }
        console.send("\r");
        let lines = console.events_when("Enter after the paste", |lines| {
            keys(lines).contains(&"Enter KeyModifiers(0x0)")
        });
        assert_eq!(pasted(&lines), "a\rb", "{lines:#?}");
        assert_eq!(keys(&lines), ["Enter KeyModifiers(0x0)"], "{lines:#?}");
    }

    /// PRD #2828: Ctrl-Break ends a program that does not ask to keep running,
    /// and the TUI asks.
    #[test]
    fn ctrl_break_ends_only_a_program_that_does_not_ignore_it() {
        if let Some(file) = std::env::var_os(CHILD) {
            return write_events_to(&PathBuf::from(file));
        }
        let test = "ctrl_break_ends_only_a_program_that_does_not_ignore_it";
        // The Cancel key with Left Ctrl down, which a console makes Ctrl-Break.
        let ctrl_break = "\x1b[3;70;3;1;8;1_\x1b[3;70;3;0;8;1_";

        let mut console = Console::running(test, &[]);
        console.send(ctrl_break);
        let end = Instant::now() + LIMIT;
        while console.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "Ctrl-Break did not reach the program");
            std::thread::sleep(Duration::from_millis(50));
        }

        let mut console = Console::running(test, &[(IGNORES_BREAK, "1")]);
        console.send(ctrl_break);
        std::thread::sleep(Duration::from_secs(1));
        assert!(console.child.try_wait().unwrap().is_none(), "it ended");
        console.send("a");
        console.events_when("key after Ctrl-Break", |lines| {
            keys(lines).contains(&"Char('a') KeyModifiers(0x0)")
        });
    }
}

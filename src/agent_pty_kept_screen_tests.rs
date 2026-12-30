//! What a viewer that attaches after a resize is shown (PRD #2829): the screen
//! where the console may not draw it again, and the modes everywhere. The bus
//! is the real one; what the console writes is what the one the desktop app
//! ships wrote for `cmd`.

use super::*;

/// `cmd`'s start on the shipped console, up to its first prompt.
const CMD: &[u8] = b"\x1b[?9001h\x1b[?1004h\x1b[?25l\x1b[2J\x1b[m\x1b[HMicrosoft Windows [Version 10.0.26100.34029]\r\n(c) Microsoft Corporation. All rights reserved.\r\n\r\nC:\\work>\x1b]0;cmd.exe\x07\x1b[?25h";

fn bus(keeps_screen: bool) -> AgentBus {
    let bus = AgentBus::new();
    bus.state.lock().unwrap().keeps_screen = keeps_screen;
    bus
}

fn resize(bus: &AgentBus, rows: u16, cols: u16) {
    bus.resize_and_clear(rows, cols, || Ok::<(), ()>(()))
        .expect("resize");
}

/// What a viewer of `rows` × `cols` that attaches now shows.
fn attached(bus: &AgentBus, rows: u16, cols: u16) -> vt100::Parser {
    let mut parser = crate::vt_grid::parser(rows, cols, 0);
    parser.process(&bus.state.lock().unwrap().snapshot());
    parser
}

/// Scenario: `cmd` prints its banner and prompt, the pane is resized, and a
/// viewer attaches. It shows both, with the cursor after the prompt, and what is
/// typed then goes on from there. Where the screen is not kept, as before, the
/// viewer is empty.
#[test]
fn a_viewer_attached_after_a_resize_shows_what_was_there() {
    let kept = bus(true);
    kept.push(CMD.to_vec());
    let before = attached(&kept, 24, 80).screen().contents();
    assert!(before.starts_with("Microsoft Windows [Version"), "{before}");
    for (rows, cols) in [(30, 100), (12, 60), (40, 132)] {
        resize(&kept, rows, cols);
        let shown = attached(&kept, rows, cols);
        assert_eq!(shown.screen().contents(), before, "{rows}x{cols}");
        assert_eq!(shown.screen().cursor_position(), (3, 8), "{rows}x{cols}");
    }
    kept.push(b"dir".to_vec());
    let shown = attached(&kept, 40, 132).screen().contents();
    assert!(shown.ends_with("C:\\work>dir"), "{shown}");

    let emptied = bus(false);
    emptied.push(CMD.to_vec());
    resize(&emptied, 30, 100);
    assert_eq!(attached(&emptied, 30, 100).screen().contents(), "");
}

/// Scenario: The same pane on a console that draws its screen again after a
/// resize, as Windows' own does. The viewer shows every line once.
#[test]
fn a_console_that_draws_its_screen_again_draws_over_the_kept_one() {
    let bus = bus(true);
    bus.push(CMD.to_vec());
    resize(&bus, 30, 100);
    let before = attached(&bus, 30, 100).screen().contents();
    bus.push(b"\x1b[?25l\x1b[HMicrosoft Windows [Version 10.0.26100.34029]\x1b[K\r\n(c) Microsoft Corporation. All rights reserved.\x1b[K\r\n\x1b[K\r\nC:\\work>\x1b[K\r\n\x1b[J\x1b[4;9H\x1b[?25h".to_vec());
    let shown = attached(&bus, 30, 100);
    assert_eq!(shown.screen().contents(), before);
    assert_eq!(shown.screen().cursor_position(), (3, 8));
}

/// Scenario: Claude Code turns bracketed paste on once, at its start, and the
/// pane is resized before a viewer attaches. On every system the viewer knows
/// the mode, so a paste of several lines is one paste.
#[test]
fn a_viewer_attached_after_a_resize_marks_a_paste() {
    for keeps_screen in [false, true] {
        let bus = bus(keeps_screen);
        bus.push(b"\x1b[?2004h\x1b[?1004h> ".to_vec());
        resize(&bus, 30, 100);
        assert!(attached(&bus, 30, 100).screen().bracketed_paste());
        bus.push(b"\x1b[?2004l".to_vec());
        assert!(!attached(&bus, 30, 100).screen().bracketed_paste());
        resize(&bus, 24, 80);
        assert!(!attached(&bus, 24, 80).screen().bracketed_paste());
    }
}

/// Scenario: After a resize the pane prints more than the replay holds. The
/// kept screen, whose place in the output is gone by then, is no longer
/// replayed in front of it.
#[test]
fn a_kept_screen_goes_with_the_output_it_belongs_to() {
    let bus = bus(true);
    bus.push(CMD.to_vec());
    resize(&bus, 30, 100);
    bus.push(b"a line of output\r\n".repeat(SCROLLBACK_CAP_BYTES / 18 + 2));
    let state = bus.state.lock().unwrap();
    assert!(state.ring_start_screen.is_empty());
    assert!(!String::from_utf8_lossy(&state.snapshot()).contains("Microsoft Windows"));
}

/// Scenario: A shell shows its prompt and a full-screen program starts. The
/// pane is resized, twice, a viewer attaches, and only then does the program
/// end. The viewer shows the program while it runs, and afterwards the shell's
/// lines, with the cursor and the colour the shell had.
#[test]
fn a_viewer_shows_the_shell_again_when_a_full_screen_program_ends() {
    let bus = bus(true);
    bus.push(CMD.to_vec());
    bus.push(b"\x1b[32m".to_vec());
    let shell = attached(&bus, 24, 80).screen().contents();
    bus.push(b"\x1b[?1049h\x1b[m\x1b[2J\x1b[5;3Hfull screen".to_vec());
    for (rows, cols) in [(30, 100), (40, 132)] {
        resize(&bus, rows, cols);
        let mut viewer = attached(&bus, rows, cols);
        assert!(viewer.screen().alternate_screen());
        assert_eq!(viewer.screen().contents().trim(), "full screen");
        assert_eq!(viewer.screen().cursor_position(), (4, 13));
        assert_eq!(viewer.screen().fgcolor(), vt100::Color::Default);

        viewer.process(b"\x1b[?1049l");
        assert!(!viewer.screen().alternate_screen());
        assert_eq!(viewer.screen().contents(), shell, "{rows}x{cols}");
        assert_eq!(viewer.screen().cursor_position(), (3, 8), "{rows}x{cols}");
        assert_eq!(viewer.screen().fgcolor(), vt100::Color::Idx(2));
    }
}

/// Scenario: As above, but the program has cleared its screen and drawn nothing
/// yet when the pane is resized. The shell is there when it ends, and nothing of
/// the shell shows before that.
#[test]
fn a_viewer_shows_the_shell_again_after_a_program_that_drew_nothing() {
    let bus = bus(true);
    bus.push(CMD.to_vec());
    let shell = attached(&bus, 24, 80).screen().contents();
    bus.push(b"\x1b[?1049h\x1b[2J\x1b[H".to_vec());
    resize(&bus, 30, 100);
    let mut viewer = attached(&bus, 30, 100);
    assert_eq!(viewer.screen().contents(), "");
    assert_eq!(viewer.screen().cursor_position(), (0, 0));
    viewer.process(b"\x1b[?1049l");
    assert_eq!(viewer.screen().contents(), shell);
    assert_eq!(viewer.screen().cursor_position(), (3, 8));
}

/// Scenario: A program clears its screen and selects red, and the pane is
/// resized before it prints. What it prints after a viewer attached is red there.
#[test]
fn a_viewer_attached_to_a_blank_screen_draws_in_the_active_colour() {
    let bus = bus(true);
    bus.push(b"\x1b[2J\x1b[H\x1b[31m".to_vec());
    resize(&bus, 30, 100);
    let mut viewer = attached(&bus, 30, 100);
    viewer.process(b"red");
    let cell = viewer.screen().cell(0, 0).unwrap();
    assert_eq!(
        (cell.contents(), cell.fgcolor()),
        ("r", vt100::Color::Idx(1))
    );
}

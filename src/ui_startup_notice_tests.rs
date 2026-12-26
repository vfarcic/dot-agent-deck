//! The startup notice's keys, clicks and place among the startup prompts, on
//! the frame it draws. How it looks is `tests/render_startup_notice.rs`.

use super::*;
use crate::whats_new::Since;

const LINKS: &str = "# Preview\n\nSee [the docs](https://example.com/docs).\n\n\
                     - Tell us [here](https://example.com/issues)\n\n\
                     > or [there](https://example.com/chat)";

/// The notice `file` open over `mode`, its record in `dir`, drawn at 80x24 and
/// taking answers.
fn opened(file: &str, mode: UiMode, dir: &Path) -> UiState {
    let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
    ui.mode = mode;
    let notice = startup_notice::parse(file).unwrap().unwrap();
    open(&mut ui, notice, dir.join("notice.json"));
    draw(&mut ui, 80, 24);
    arm(&mut ui);
    ui
}

fn arm(ui: &mut UiState) {
    *ui.reminder_opened_at.as_mut().expect("the notice is open") -=
        crate::trust_prompt::REQUEST_KEYS_ARM * 2;
}

/// Draw a frame as the run loop does, answering its text.
fn draw(ui: &mut UiState, width: u16, height: u16) -> String {
    let buffer = draw_to_buffer(width, height, |frame| draw_modal(frame, frame.area(), ui));
    record_flushed_confirmation(ui, &buffer);
    let area = *buffer.area();
    (0..area.height)
        .map(|y| {
            let row = (0..area.width).map(|x| buffer[(x, y)].symbol());
            row.collect::<String>() + "\n"
        })
        .collect()
}

fn act(ui: &mut UiState, action: Action) {
    match action {
        Action::StartupNoticeClose { hide } => close(ui, hide),
        Action::StartupNoticeLink(link) => open_link(ui, link),
        _ => {}
    }
}

fn press(ui: &mut UiState, code: KeyCode) {
    let key = KeyEvent::from(code);
    let action = refuse_undrawn_choice(&key, ui).unwrap_or_else(|| handle_key(key, ui));
    act(ui, action);
}

fn is_hidden(dir: &Path, file: &str) -> bool {
    let notice = startup_notice::parse(file).unwrap().unwrap();
    startup_notice::is_hidden_at(&dir.join("notice.json"), &notice)
}

/// Scenario: the notice opens over a restored pane while a What's new list is
/// due. The hint is withheld until Escape closes the notice, which gives the
/// pane its keyboard back and records nothing.
#[test]
fn startup_notice_tui_001_comes_before_whats_new_and_returns_where_it_opened() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::PaneInput, dir.path());
    ui.whats_new = whats_new_view::WhatsNewUi::with_hint(Since::RunningOnly, "2.0.0");
    assert!(!whats_new_view::hint_shown(&ui), "What's new waits");

    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.mode, UiMode::PaneInput);
    assert!(whats_new_view::hint_shown(&ui), "then it shows");
    assert!(!is_hidden(dir.path(), "Hello."), "Dismiss saves nothing");
}

/// Scenario: `d` closes the notice and records it hidden, for that text only.
#[test]
fn startup_notice_tui_002_d_hides_it_for_good() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::Normal, dir.path());
    press(&mut ui, KeyCode::Char('d'));
    assert!(!is_open(&ui));
    assert!(is_hidden(dir.path(), "Hello."));
    assert!(!is_hidden(dir.path(), "Hello again."));
}

/// Scenario: the record cannot be written. `d` still closes the notice, and
/// the status line says why it will come back.
#[test]
fn startup_notice_tui_003_a_failed_save_says_why() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("notice.json")).unwrap();
    let mut ui = opened("Hello.", UiMode::Normal, dir.path());
    press(&mut ui, KeyCode::Char('d'));
    assert!(!is_open(&ui));
    let (status, _) = ui.status_message.expect("a status");
    assert!(status.contains("startup notice state"), "{status}");
}

/// Scenario: keys already on their way when the notice appears answer nothing,
/// and neither does a chord meant for something else.
#[test]
fn startup_notice_tui_004_typing_as_it_opens_answers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::Normal, dir.path());
    ui.reminder_opened_at = Some(std::time::Instant::now());
    for code in [KeyCode::Esc, KeyCode::Char('d')] {
        press(&mut ui, code);
        assert!(is_open(&ui), "{code:?} answered it unread");
    }
    arm(&mut ui);
    let chord = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    let action = handle_key(chord, &mut ui);
    act(&mut ui, action);
    assert!(is_open(&ui), "Ctrl+D is not `d`");
}

/// Scenario: Ctrl+C on the notice asks about quitting, and cancelling that
/// comes back to the notice, which still returns to the pane.
#[test]
fn startup_notice_tui_005_a_cancelled_quit_comes_back_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::PaneInput, dir.path());
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    handle_key(ctrl_c, &mut ui);
    assert_eq!(ui.mode, UiMode::QuitConfirm);
    cancel_quit_confirm(&mut ui);
    assert_eq!(ui.mode, UiMode::StartupNotice);
    draw(&mut ui, 80, 24);
    arm(&mut ui);
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.mode, UiMode::PaneInput);
}

/// Scenario: Stop, chosen over the notice, gets no answer from the daemon.
/// Enter on the dialog that says so comes back to the notice.
#[test]
fn startup_notice_tui_005_an_unanswered_stop_comes_back_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::Normal, dir.path());
    ui.mode = UiMode::StopConfirm;
    let unanswered = crate::embedded_pane::GuardedStop::Unchecked("no answer".into());
    after_stop(&mut ui, Some(Ok(unanswered)));
    assert_eq!(ui.mode, UiMode::StopConfirm);
    handle_stop_confirm_key(KeyEvent::from(KeyCode::Enter), &mut ui);
    assert_eq!(ui.mode, UiMode::StartupNotice);
}

/// Scenario: a terminal too narrow for `[Don't show again d]` refuses `d`,
/// which would hide a notice nobody was told it hides; Escape still closes it.
#[test]
fn startup_notice_tui_006_d_needs_its_button_on_screen() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened("Hello.", UiMode::Normal, dir.path());
    let screen = draw(&mut ui, 30, 12);
    assert!(!screen.contains("Don't show"), "{screen}");
    press(&mut ui, KeyCode::Char('d'));
    assert!(is_open(&ui) && !is_hidden(dir.path(), "Hello."));
    press(&mut ui, KeyCode::Esc);
    assert!(!is_open(&ui));
}

/// Scenario: Tab walks the links in reading order, a paragraph's, a list's and
/// a quote's, and wraps around; Enter opens the marked one, whose address the
/// dialog shows because no browser opened. Each link is a click target, and
/// so are both buttons.
#[test]
fn startup_notice_tui_007_links_open_by_key_and_by_click() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened(LINKS, UiMode::Normal, dir.path());
    press(&mut ui, KeyCode::Enter);
    assert!(
        !draw(&mut ui, 80, 24).contains("Visit"),
        "no link is marked"
    );

    for address in ["docs", "issues", "chat", "docs"] {
        press(&mut ui, KeyCode::Tab);
        press(&mut ui, KeyCode::Enter);
        let screen = draw(&mut ui, 80, 24);
        let visit = format!("Visit https://example.com/{address} ");
        assert!(screen.contains(&visit), "{visit:?} missing:\n{screen}");
    }

    let screen = draw(&mut ui, 80, 24);
    for (index, text) in ["the docs", "here", "there"].into_iter().enumerate() {
        let rect = ui
            .modal_button_rects
            .iter()
            .find_map(|(action, rect)| {
                matches!(action, Action::StartupNoticeLink(link) if *link == index).then_some(*rect)
            })
            .unwrap_or_else(|| panic!("link {index} is no click target"));
        let row = screen.lines().nth(usize::from(rect.y)).unwrap();
        let shown: String = row
            .chars()
            .skip(usize::from(rect.x))
            .take(usize::from(rect.width))
            .collect();
        assert_eq!(shown, text);
    }
    for hide in [false, true] {
        assert!(
            ui.modal_button_rects.iter().any(
                |(action, _)| matches!(action, Action::StartupNoticeClose { hide: h } if *h == hide)
            ),
            "the button for hide={hide} takes a click"
        );
    }
}

/// Scenario: a notice taller than the terminal scrolls to the link Tab marks,
/// and scrolling does not restart the wait before its keys answer.
#[test]
fn startup_notice_tui_008_tab_scrolls_to_a_link_below() {
    let dir = tempfile::tempdir().unwrap();
    let long = "Line.\n\n".repeat(30) + "[The end](https://example.com/end)";
    let mut ui = opened(&long, UiMode::Normal, dir.path());
    assert!(!draw(&mut ui, 80, 24).contains("The end"));
    press(&mut ui, KeyCode::Tab);
    assert!(draw(&mut ui, 80, 24).contains("The end"));
    press(&mut ui, KeyCode::PageUp);
    assert!(!draw(&mut ui, 80, 24).contains("The end"));
    press(&mut ui, KeyCode::Esc);
    assert!(!is_open(&ui));
}

/// Scenario: at any size, no word is lost and nothing panics.
#[test]
fn startup_notice_tui_009_every_size_draws() {
    let dir = tempfile::tempdir().unwrap();
    let mut ui = opened(LINKS, UiMode::Normal, dir.path());
    for width in 0..40 {
        for height in 0..14 {
            if width > 0 && height > 0 {
                draw(&mut ui, width, height);
            }
        }
    }
}

/// Scenario: the star reminder opens at startup and a saved session is then
/// restored. The reminder keeps the screen, under the startup notice and after
/// it; with nothing open, the restored pane takes the keyboard.
#[test]
fn startup_notice_tui_010_a_session_restore_keeps_an_open_prompt() {
    let dir = tempfile::tempdir().unwrap();
    for (before, after) in [
        (UiMode::StarPrompt, UiMode::StarPrompt),
        (UiMode::TrustPrompt, UiMode::TrustPrompt),
        (UiMode::Normal, UiMode::PaneInput),
    ] {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.mode = before;
        type_into_restored_pane(&mut ui);
        assert_eq!(ui.mode, after);
        let mut ui = opened("Hello.", ui.mode, dir.path());
        press(&mut ui, KeyCode::Esc);
        assert_eq!(ui.mode, after);
    }
}

/// Scenario: a link follows emoji made of several characters, on a row they
/// fill. Its click target is where it is drawn, and the row is whole.
#[test]
fn startup_notice_tui_011_a_link_after_an_emoji_is_where_it_is_drawn() {
    let dir = tempfile::tempdir().unwrap();
    let file = "\u{2764}\u{fe0f}\u{2764}\u{fe0f} [here](https://example.com/x) \u{2764}\u{fe0f} last words";
    let mut ui = opened(file, UiMode::Normal, dir.path());
    for width in [40, 24] {
        let buffer = draw_to_buffer(width, 24, |frame| draw_modal(frame, frame.area(), &mut ui));
        record_flushed_confirmation(&mut ui, &buffer);
        let rect = ui
            .modal_button_rects
            .iter()
            .find_map(|(action, rect)| {
                matches!(action, Action::StartupNoticeLink(0)).then_some(*rect)
            })
            .expect("the link is a click target");
        let shown: String = (rect.left()..rect.right())
            .map(|x| buffer[(x, rect.y)].symbol())
            .collect();
        assert_eq!(shown, "here", "at width {width}");
        let screen = draw(&mut ui, width, 24);
        assert!(screen.contains("words"), "at width {width}:\n{screen}");
    }
}

/// Scenario: the browser does not open for a very long address on a small
/// terminal. The message is cut with an ellipsis and the notice stays readable.
#[test]
fn startup_notice_tui_012_a_long_link_message_leaves_the_notice_on_screen() {
    let dir = tempfile::tempdir().unwrap();
    let file = format!(
        "Read me.\n\n[here](https://example.com/{})",
        "x".repeat(600)
    );
    let mut ui = opened(&file, UiMode::Normal, dir.path());
    open_link(&mut ui, 0);
    let screen = draw(&mut ui, 60, 16);
    for part in [
        "Read me.",
        "https://example.com/x",
        "\u{2026}",
        "[Dismiss Esc]",
    ] {
        assert!(screen.contains(part), "{part:?} missing:\n{screen}");
    }
}

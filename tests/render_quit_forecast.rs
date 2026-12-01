//! PRD #1790 — L1 layout test for the quit dialog's restart forecast.
//!
//! Drives the production `render_quit_confirm` through
//! `render_quit_confirm_forecast_to_buffer` at terminal sizes where the
//! forecast's sentences are wider or taller than the dialog's usual 64×10 box.
//! Catalog ID `prompt/quit/007`.

use dot_agent_deck::interrupted_work::{
    ComesBack, FORECAST_CONVERSATION, FORECAST_NONE, FORECAST_START_OVER, RestoreReason,
};
use dot_agent_deck::ui::render_quit_confirm_forecast_to_buffer;
use spec::spec;

fn forecast() -> Vec<(String, ComesBack)> {
    vec![
        (
            "dispatch-user-path-verification".to_string(),
            ComesBack::start_over(RestoreReason::AgentCannotResume),
        ),
        ("Plan / architecture".to_string(), ComesBack::conversation()),
        (
            "moved-agent".to_string(),
            ComesBack::none(RestoreReason::FolderMoved),
        ),
    ]
}

fn sentences() -> Vec<String> {
    forecast()
        .iter()
        .zip([FORECAST_START_OVER, FORECAST_CONVERSATION, FORECAST_NONE])
        .map(|((label, _), words)| format!("{label} — {words}"))
        .collect()
}

/// The rendered rows of the popup, borders included, as strings.
fn popup_rows(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
    let area = buffer.area();
    let rows: Vec<String> = (0..area.height)
        .map(|y| (0..area.width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect();
    let top = rows
        .iter()
        .position(|row| row.contains('┌'))
        .expect("the quit dialog draws its top border");
    let bottom = rows
        .iter()
        .position(|row| row.contains('└'))
        .expect("the quit dialog draws its bottom border");
    rows[top..=bottom].to_vec()
}

/// Every row between the popup's top and bottom border starts and ends with
/// the side border, at the same columns as the corners: nothing drew over it.
fn assert_border_intact(rows: &[String]) {
    let top: Vec<char> = rows[0].chars().collect();
    let left = top.iter().position(|c| *c == '┌').unwrap();
    let right = top.iter().position(|c| *c == '┐').unwrap();
    for row in &rows[1..rows.len() - 1] {
        let cells: Vec<char> = row.chars().collect();
        assert_eq!(
            cells[left],
            '│',
            "left border overdrawn:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            cells[right],
            '│',
            "right border overdrawn:\n{}",
            rows.join("\n")
        );
    }
}

/// The popup's inside, whitespace removed, so a sentence wrapped over rows
/// still reads as one.
fn squeezed_inside(rows: &[String]) -> String {
    rows.iter()
        .filter_map(|row| row.split('│').nth(1))
        .flat_map(|inside| inside.chars().filter(|c| !c.is_whitespace()))
        .collect()
}

fn squeezed(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Scenario: Open the quit dialog with three agents' restart forecasts on
/// 140×30, 80×30 and 44×30 terminals. Every forecast sentence reads in full —
/// on one row at 140 columns, where the dialog widens to fit it, wrapped over
/// rows where it cannot — and the buttons and full key hint (where width permits) stay inside
/// the dialog's border. On an 80×18 terminal, too short for every row, the
/// forecast ends in `…` and the buttons and hint still sit inside the border.
#[spec("prompt/quit/007")]
#[test]
fn quit_007_forecast_reads_in_full_and_buttons_stay_inside_the_border() {
    for (width, height) in [(140, 30), (80, 30), (44, 30)] {
        let rows = popup_rows(&render_quit_confirm_forecast_to_buffer(
            1,
            &forecast(),
            width,
            height,
        ));
        assert_border_intact(&rows);
        let inside = squeezed_inside(&rows);
        for sentence in sentences() {
            assert!(
                inside.contains(&squeezed(&sentence)),
                "{width}x{height}: the quit dialog must show {sentence:?}:\n{}",
                rows.join("\n")
            );
        }
        if width == 140 {
            for sentence in sentences() {
                assert!(
                    rows.iter().any(|row| row.contains(&sentence)),
                    "with room to widen, {sentence:?} must sit on one row:\n{}",
                    rows.join("\n")
                );
            }
        }
        let n = rows.len();
        assert!(
            rows[n - 3].contains("[Detach] [Stop] [Cancel]"),
            "{}",
            rows.join("\n")
        );
        assert!(
            rows[n - 2].contains(if width >= 80 {
                "Up/Down: navigate  Enter: confirm  Esc: cancel"
            } else {
                "Up/Down: navigate"
            }),
            "{}",
            rows.join("\n")
        );
    }

    let rows = popup_rows(&render_quit_confirm_forecast_to_buffer(
        1,
        &forecast(),
        80,
        18,
    ));
    assert_border_intact(&rows);
    let n = rows.len();
    assert!(
        rows[n - 3].contains("[Detach] [Stop] [Cancel]"),
        "{}",
        rows.join("\n")
    );
    assert!(
        rows[n - 2].contains("Up/Down: navigate  Enter: confirm  Esc: cancel"),
        "{}",
        rows.join("\n")
    );
    assert!(
        rows[n - 4]
            .split('│')
            .nth(1)
            .is_some_and(|inside| inside.trim() == "…"),
        "a forecast too tall for the terminal ends in `…`:\n{}",
        rows.join("\n")
    );
    assert!(
        rows.iter()
            .any(|row| row.contains("Stop    — shut down agents and daemon")),
        "the choices stay on screen:\n{}",
        rows.join("\n")
    );
}

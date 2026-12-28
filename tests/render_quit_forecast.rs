//! PRD #1790 — L1 layout test for the quit dialog's restart forecast.
//!
//! Drives the production `render_quit_confirm` through
//! `render_quit_confirm_forecast_to_buffer` at terminal sizes where the
//! forecast's sentences are wider or taller than the dialog's usual 64×10 box.
//! Catalog IDs `prompt/quit/007`, and `prompt/quit/008` and `prompt/quit/009`
//! for the Stop dialog's refusal view (review R10).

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

/// Scenario: The daemon refuses Stop because one agent would not come back
/// after the restart. The Stop dialog, drawn on 140×30 and 80×24 terminals,
/// shows the daemon's refusal on one row, names the agent with `will not come
/// back`, shows how to stop anyway with `--force`, and keeps its border
/// intact. With thirty refused agents on an 80×18 terminal, OK and the
/// Enter/Escape hint stay visible below the list.
#[spec("prompt/quit/008")]
#[test]
fn quit_008_a_refused_stop_names_the_agent_and_the_force_route() {
    use dot_agent_deck::daemon_protocol::{StopDaemonRefusal, StopRefusalReason};
    use dot_agent_deck::ui::{STOP_ANYWAY_HINT, StopRefusalView, render_stop_refusal_to_buffer};
    let summary = "daemon has 1 managed agent(s) running; pass --force to terminate them";
    let refusal = StopDaemonRefusal {
        reason: StopRefusalReason::LiveAgents,
        roles: Vec::new(),
        agent_ids: vec!["7".to_string()],
        message: format!("{summary}\n"),
        summary: summary.to_string(),
        forecast: Vec::new(),
    };
    let names = std::collections::HashMap::from([("7".to_string(), "shell-074".to_string())]);
    let view = StopRefusalView::from_parts(&refusal, None, &names);
    for (width, height) in [(140, 30), (80, 24)] {
        let rows = popup_rows(&render_stop_refusal_to_buffer(&view, width, height));
        assert_border_intact(&rows);
        assert!(
            rows.iter().any(|row| row.contains(summary)),
            "{width}x{height}: the refusal reads on one row:\n{}",
            rows.join("\n")
        );
        let inside = squeezed_inside(&rows);
        for words in [
            format!("shell-074 — {FORECAST_NONE}"),
            STOP_ANYWAY_HINT.to_string(),
            "> OK".to_string(),
        ] {
            assert!(
                inside.contains(&squeezed(&words)),
                "{width}x{height}: the dialog must show {words:?}:\n{}",
                rows.join("\n")
            );
        }
    }

    let mut many = refusal;
    many.summary = "daemon has 30 managed agent(s) running; pass --force to terminate them".into();
    many.message = format!("{}\n", many.summary);
    many.agent_ids = (1..=30).map(|i| i.to_string()).collect();
    let names = many
        .agent_ids
        .iter()
        .map(|id| (id.clone(), format!("cannot-return-{id}")))
        .collect();
    let view = StopRefusalView::from_parts(&many, None, &names);
    let rows = popup_rows(&render_stop_refusal_to_buffer(&view, 80, 18));
    let inside = squeezed_inside(&rows);
    assert!(
        inside.contains(&squeezed("> OK"))
            && inside.contains(&squeezed(
                "Enter / Esc returns to the deck; nothing was stopped"
            )),
        "thirty refused agents must leave OK and its hint visible on a short terminal:\n{}",
        rows.join("\n")
    );
}

/// Scenario: The daemon is stuck and does not say whether a stop is safe, so
/// nothing is sent to it. The Stop dialog, drawn on 180×40, 80×24 and 44×20
/// terminals, shows that sentence and, to its last word, how to end such a
/// daemon with `daemon stop --force`, over as many rows as it needs, with OK
/// and an intact border.
#[spec("prompt/quit/009")]
#[test]
fn quit_009_a_stuck_daemon_shows_whole_how_to_end_it() {
    use dot_agent_deck::daemon_stop::{STOP_UNCHECKED, STOP_UNCHECKED_HINT};
    use dot_agent_deck::ui::{StopRefusalView, render_stop_refusal_to_buffer};
    for (width, height) in [(180, 40), (80, 24), (44, 20)] {
        let view = StopRefusalView::unchecked();
        let rows = popup_rows(&render_stop_refusal_to_buffer(&view, width, height));
        assert_border_intact(&rows);
        let inside = squeezed_inside(&rows);
        for words in [STOP_UNCHECKED, STOP_UNCHECKED_HINT, "> OK"] {
            assert!(
                inside.contains(&squeezed(words)),
                "{width}x{height}: the dialog must show {words:?}:\n{}",
                rows.join("\n")
            );
        }
    }
}

/// Scenario: Open Quit on an 80×14 terminal before its restart forecast arrives, then render the forecast. Neither Stop nor Cancel may occupy a cell of the Detach button the person was aiming at before the dialog widened.
#[spec("prompt/quit/007")]
#[test]
fn quit_007_an_arriving_forecast_cannot_put_stop_under_the_detach_target() {
    let before = render_quit_confirm_forecast_to_buffer(0, &[], 80, 14);
    let after = render_quit_confirm_forecast_to_buffer(0, &forecast(), 80, 14);
    let locate = |buffer: &ratatui::buffer::Buffer, needle: &str| {
        (0..buffer.area().height)
            .find_map(|y| {
                let row: String = (0..buffer.area().width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect();
                row.find(needle)
                    .map(|offset| (row[..offset].chars().count() as u16, y))
            })
            .unwrap_or_else(|| panic!("missing {needle:?}"))
    };
    let aimed = locate(&before, "[Detach]");
    for other in ["[Stop]", "[Cancel]"] {
        let now = locate(&after, other);
        let overlap = aimed.1 == now.1
            && aimed.0 < now.0 + other.len() as u16
            && now.0 < aimed.0 + "[Detach]".len() as u16;
        assert!(
            !overlap,
            "a click aimed at Detach at {aimed:?} can hit {other} at {now:?} after the forecast arrives; before:\n{}\nafter:\n{}",
            popup_rows(&before).join("\n"),
            popup_rows(&after).join("\n")
        );
    }
}

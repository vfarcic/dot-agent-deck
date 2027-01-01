//! L1 widget / layout snapshot tests for the dashboard renderer.
//!
//! Per PRD #77 Decision 2 these are in-process tests using ratatui's
//! `TestBackend` plus `insta` file snapshots. No subprocess, no PTY.
//! File-layout-mirrors-catalog (Decision 7): catalog IDs of the form
//! `dashboard/*/NNN` land in this file with function names
//! `<sub-area>_<NNN>_<short_suffix>` per Decision 17.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use dot_agent_deck::agent_pty::DISPLAY_NAME_MAX_LEN;
use dot_agent_deck::event::{AgentEvent, AgentType, DISPLAY_NAME_METADATA_KEY, EventType};
use dot_agent_deck::pane::RenameOutcome;
use dot_agent_deck::pull_request_info::{
    PullRequestChecks, PullRequestChecksState, PullRequestInfo, PullRequestReview, PullRequestState,
};
use dot_agent_deck::state::{
    ActiveTool, AppState, BlockedKind, BlockedReason, DashboardStats, SessionSnapshot,
    SessionState, SessionStatus,
};
use dot_agent_deck::tab::Tab;
use dot_agent_deck::terminal_widget::TerminalWidget;
use dot_agent_deck::ui::{
    CardDensityKind, UiMode, card_stats_border_label, mirror_saved_pane_name,
    render_card_for_mode_to_buffer, render_card_grid_to_buffer, render_card_to_buffer,
    render_card_with_declared_agent_to_buffer, render_config_gen_prompt_to_buffer,
    render_dashboard_cards_to_buffer, render_quit_confirm_to_buffer, render_star_prompt_to_buffer,
    render_stats_bar_to_buffer, render_stop_confirm_to_buffer, sync_and_derive_selection,
};
use dot_agent_deck::untrusted_text::MAX_TOOL_TEXT_BYTES;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::widgets::Widget;
use spec::spec;
use unicode_width::UnicodeWidthStr;

#[path = "../src/test_temp.rs"]
mod test_temp;

/// Issue #413: the instant every card fixture in this file is built against
/// and rendered at. The card seams take `now` instead of reading the clock, so
/// a card's `Last:` field is a pure function of the fixture's own timestamps —
/// a fixed calendar instant cannot drift as the test ages, and no delay between
/// building a fixture and drawing it can move a snapshot.
fn render_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_767_225_600, 0).expect("a valid fixed instant")
}

/// Stringify the rendered buffer — one line per row, with cells joined
/// into the symbol layer. `insta` then captures this representation, so
/// snapshot diffs read like the rendered card itself rather than as
/// opaque byte streams. Helper extracted only because it's slightly
/// awkward inline; the docs generator skip-lists it so it doesn't
/// appear in the .md Steps section.
fn buffer_to_text(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area();
    let mut out = String::with_capacity((area.width as usize + 1) * area.height as usize);
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

/// Scenario: Render a PR card at the widths where review, lifecycle, stats and
/// the entire badge stop fitting. Snapshot the rendered boundaries and every
/// lifecycle/review value, including unknown values displayed as question marks.
#[spec("dashboard/pane/016")]
#[test]
fn pane_016_pull_request_badge_at_roomy_and_narrow_widths() {
    let mut session = card_stats_session("/home/dev/api-svc");
    session.pull_request = Some(PullRequestInfo {
        number: 1234,
        url: "https://github.com/test-org/test-repo/pull/1234".into(),
        state: PullRequestState::Open,
        review: Some(PullRequestReview::ReviewRequired),
        checks: None,
    });
    for width in [80, 30] {
        let rendered = buffer_to_text(&render_card_to_buffer(
            &session,
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            true,
            width,
            CardDensityKind::Normal.rendered_height(),
        ));
        assert!(
            rendered.contains("#1234 ⊙ ◉"),
            "card must show its PR number, state and review at width {width}:\n{rendered}"
        );
        insta::assert_snapshot!(format!("pull_request_badge_width_{width}"), rendered);
    }
    let mut boundaries = String::new();
    for (width, badge, stats) in [
        (22, "#1234 ⊙ ◉", true),
        (21, "#1234 ⊙", true),
        (20, "#1234 ⊙", true),
        (19, "#1234", true),
        (18, "#1234", true),
        (17, "#1234 ⊙ ◉", false),
        (13, "#1234 ⊙ ◉", false),
        (12, "#1234 ⊙", false),
        (11, "#1234 ⊙", false),
        (10, "#1234", false),
        (9, "#1234", false),
        (8, "", false),
    ] {
        let rendered = buffer_to_text(&render_card_to_buffer(
            &session,
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            true,
            width,
            CardDensityKind::Normal.rendered_height(),
        ));
        let border = rendered.lines().last().unwrap();
        assert_eq!(
            border.contains("#1234"),
            !badge.is_empty(),
            "width {width}: {border}"
        );
        assert_eq!(
            border.contains('⊙'),
            badge.contains('⊙'),
            "width {width}: {border}"
        );
        assert_eq!(
            border.contains('◉'),
            badge.contains('◉'),
            "width {width}: {border}"
        );
        assert_eq!(border.contains("1h"), stats, "width {width}: {border}");
        boundaries.push_str(&format!("width {width}\n{rendered}\n"));
    }
    insta::assert_snapshot!("pull_request_badge_boundaries", boundaries);

    let mut values = String::new();
    for (state, state_glyph) in [
        (PullRequestState::Open, "⊙"),
        (PullRequestState::Draft, "◌"),
        (PullRequestState::Merged, "◆"),
        (PullRequestState::Closed, "⊘"),
        (PullRequestState::Unknown, "?"),
    ] {
        for (review, review_glyph) in [
            (None, ""),
            (Some(PullRequestReview::Approved), " ✓"),
            (Some(PullRequestReview::ChangesRequested), " ±"),
            (Some(PullRequestReview::ReviewRequired), " ◉"),
            (Some(PullRequestReview::Unknown), " ?"),
        ] {
            let pr = session.pull_request.as_mut().unwrap();
            pr.state = state;
            pr.review = review;
            let rendered = buffer_to_text(&render_card_to_buffer(
                &session,
                Some("api-svc"),
                Some(1),
                CardDensityKind::Normal,
                0,
                render_now(),
                true,
                80,
                CardDensityKind::Normal.rendered_height(),
            ));
            let border = rendered.lines().last().unwrap();
            let badge = format!(" #1234 {state_glyph}{review_glyph} ");
            assert!(border.contains(&badge), "{state:?}/{review:?}: {border}");
            values.push_str(&format!("{state:?}/{review:?}\n{border}\n"));
        }
    }
    insta::assert_snapshot!("pull_request_badge_states_and_reviews", values);
}

/// Scenario: Render a card whose pull request has CI checks and a review, for
/// every CI result, and then at the widths where each glyph stops fitting. The
/// CI mark sits between the state and the review, and the review alone is a
/// filled cell, so a passing CI and an approval never look alike.
#[spec("dashboard/pane/017")]
#[test]
fn pane_017_pull_request_badge_shows_ci_beside_the_review() {
    let mut session = card_stats_session("/home/dev/api-svc");
    let checks = |state| PullRequestChecks {
        state,
        passing: 24,
        failing: 1,
        pending: 0,
        skipped: 0,
    };
    session.pull_request = Some(PullRequestInfo {
        number: 1234,
        url: "https://github.com/test-org/test-repo/pull/1234".into(),
        state: PullRequestState::Open,
        review: Some(PullRequestReview::Approved),
        checks: Some(checks(PullRequestChecksState::Passing)),
    });
    let render = |session: &SessionState, width: u16| {
        render_card_to_buffer(
            session,
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            true,
            width,
            CardDensityKind::Normal.rendered_height(),
        )
    };

    let mut values = String::new();
    for (state, glyph, colour) in [
        (PullRequestChecksState::Passing, "✓", Color::Green),
        (PullRequestChecksState::Failing, "✗", Color::Red),
        (PullRequestChecksState::Pending, "●", Color::Yellow),
        (PullRequestChecksState::Unknown, "?", Color::DarkGray),
    ] {
        session.pull_request.as_mut().unwrap().checks = Some(checks(state));
        let buffer = render(&session, 80);
        let rendered = buffer_to_text(&buffer);
        let border = rendered.lines().last().unwrap();
        assert!(
            border.contains(&format!(" #1234 ⊙ {glyph} ✓ ")),
            "{state:?}: {border}"
        );
        // `┗ #1234 ⊙ ` puts the CI mark at column 10 and the review at 12.
        let y = buffer.area().height - 1;
        let ci = &buffer[(10, y)];
        let review = &buffer[(12, y)];
        assert_eq!((ci.symbol(), ci.fg), (glyph, colour), "{state:?}");
        assert!(
            !ci.modifier.contains(Modifier::REVERSED),
            "{state:?}: the CI mark is a bare glyph"
        );
        assert_eq!((review.symbol(), review.fg), ("✓", Color::Green));
        assert!(
            review.modifier.contains(Modifier::REVERSED),
            "{state:?}: the review is a filled cell"
        );
        values.push_str(&format!("{state:?}\n{border}\n"));
    }
    insta::assert_snapshot!("pull_request_badge_ci_states", values);

    // A PR with checks but no review decision shows the CI mark alone.
    session.pull_request.as_mut().unwrap().review = None;
    session.pull_request.as_mut().unwrap().checks = Some(checks(PullRequestChecksState::Failing));
    let border = buffer_to_text(&render(&session, 80));
    assert!(
        border.lines().last().unwrap().contains(" #1234 ⊙ ✗ ━"),
        "{border}"
    );

    // Narrowing drops the review, then the CI mark, then the state.
    session.pull_request.as_mut().unwrap().review = Some(PullRequestReview::ReviewRequired);
    session.pull_request.as_mut().unwrap().checks = Some(checks(PullRequestChecksState::Pending));
    let mut boundaries = String::new();
    for (width, badge, stats) in [
        (24, "#1234 ⊙ ● ◉", true),
        (23, "#1234 ⊙ ●", true),
        (22, "#1234 ⊙ ●", true),
        (21, "#1234 ⊙", true),
        (19, "#1234", true),
        (15, "#1234 ⊙ ● ◉", false),
        (14, "#1234 ⊙ ●", false),
        (12, "#1234 ⊙", false),
        (10, "#1234", false),
        (8, "", false),
    ] {
        let rendered = buffer_to_text(&render(&session, width));
        let border = rendered.lines().last().unwrap();
        let shown = border
            .trim_matches(|c| "┗┛━ ".contains(c))
            .split("  ")
            .next()
            .unwrap_or("");
        let shown = shown.split(" ━").next().unwrap_or("").trim();
        if badge.is_empty() {
            assert!(!border.contains("#1234"), "width {width}: {border}");
        } else {
            assert!(shown.starts_with(badge), "width {width}: {border}");
            assert_eq!(
                shown.chars().count(),
                badge.chars().count(),
                "width {width}: {border}"
            );
        }
        assert_eq!(border.contains("1h"), stats, "width {width}: {border}");
        boundaries.push_str(&format!("width {width}\n{rendered}\n"));
    }
    insta::assert_snapshot!("pull_request_badge_ci_boundaries", boundaries);
}

/// Scenario: Hydrate Idle cards with background commands and subagents, then render wide and narrow cards at a fixed clock. The visible line uses the shared singular/plural and elapsed vocabulary, omits zero kinds and invalid durations, and disappears without background work.
#[spec("status/background/004")]
#[test]
fn background_004_card_counts_elapsed_skew_and_narrow_layout() {
    let now = render_now();
    let cases = [
        (
            2,
            1,
            Some(now.timestamp_millis() - 11_520_000),
            "Background: 2 commands, 1 subagent · 3h 12m",
        ),
        (
            1,
            0,
            Some(now.timestamp_millis() - 240_000),
            "Background: 1 command · 4m",
        ),
        (
            0,
            1,
            Some(now.timestamp_millis() - 240_000),
            "Background: 1 subagent · 4m",
        ),
        (
            0,
            2,
            Some(now.timestamp_millis() + 30_000),
            "Background: 2 subagents · 0s",
        ),
        (
            1,
            0,
            Some(now.timestamp_millis() + 60_001),
            "Background: 1 command",
        ),
        (1, 0, Some(i64::MIN), "Background: 1 command"),
        (1, 0, None, "Background: 1 command"),
        (0, 0, None, ""),
    ];
    let mut visible_lines = Vec::new();
    for (commands, subagents, since_ms, expected) in cases {
        let snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
            "status": "Idle", "agent_type": "claude_code", "tool_count": 0,
            "last_activity_ms": now.timestamp_millis(),
            "background": {"commands": commands, "subagents": subagents, "since_ms": since_ms},
            "background_revision": 1,
        }))
        .unwrap();
        let mut state = AppState::default();
        state.register_pane("background-card".into());
        state.seed_hydrated_session("background-card".into(), None, None, None, Some(&snapshot));
        let session = state.sessions.values().next().unwrap();
        let rendered = buffer_to_text(&render_card_to_buffer(
            session,
            Some("background"),
            Some(1),
            CardDensityKind::Normal,
            0,
            now,
            false,
            80,
            CardDensityKind::Normal.rendered_height(),
        ));
        if commands == 2 && subagents == 1 {
            insta::assert_snapshot!("background_004_mixed_card", rendered);
        }
        let line = rendered
            .lines()
            .find(|line| line.contains("Background:"))
            .map(|line| line.trim_matches(['│', ' ']).to_string())
            .unwrap_or_else(|| "<none>".into());
        visible_lines.push(line);
        // Narrow geometry still allocates a row for the indicator and keeps
        // its count legible rather than dropping the row for lack of budget.
        let narrow = buffer_to_text(&render_card_to_buffer(
            session,
            Some("background"),
            Some(1),
            CardDensityKind::Normal,
            0,
            now,
            false,
            32,
            CardDensityKind::Normal.rendered_height(),
        ));
        if !expected.is_empty() {
            assert!(
                narrow.contains("Background:"),
                "narrow card lost its background row:\n{narrow}"
            );
        } else {
            assert!(
                !narrow.contains("Background:"),
                "zero counts must be hidden"
            );
        }
    }
    insta::assert_snapshot!(visible_lines.join("\n"), @"
    Background: 2 commands, 1 subagent · 3h 12m
    Background: 1 command · 4m
    Background: 1 subagent · 4m
    Background: 2 subagents · 0s
    Background: 1 command
    Background: 1 command
    Background: 1 command
    <none>
    ");
}

/// Scenario: Hydrate a Blocked card that also has background work and render it at Minimal density, whose one content row the Blocked reason takes. The reason keeps the row and the background line follows it on that row after ` · `, cut with `…` on a narrow card; an orphaned card does the same, and at Normal density the two stay on rows of their own.
#[spec("status/background/016")]
#[test]
fn background_016_minimal_card_keeps_background_beside_its_reason() {
    let now = render_now();
    let snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
        "status": "Blocked", "agent_type": "claude_code", "tool_count": 0,
        "last_activity_ms": now.timestamp_millis(),
        "blocked": {"kind": "usage_limit", "detected_at_ms": now.timestamp_millis()},
        "background": {"commands": 1, "subagents": 1, "since_ms": now.timestamp_millis() - 240_000},
        "background_revision": 1,
    }))
    .unwrap();
    let mut state = AppState::default();
    state.register_pane("background-card".into());
    state.seed_hydrated_session("background-card".into(), None, None, None, Some(&snapshot));
    let blocked = state.sessions.values().next().unwrap().clone();
    let render = |session: &SessionState, density: CardDensityKind, width: u16| {
        buffer_to_text(&render_card_to_buffer(
            session,
            Some("background"),
            Some(1),
            density,
            0,
            now,
            false,
            width,
            density.rendered_height(),
        ))
    };

    let minimal = render(&blocked, CardDensityKind::Minimal, 80);
    insta::assert_snapshot!("background_016_minimal_blocked_card", minimal);

    // Narrow: the reason is kept whole and the background part is cut.
    let narrow = render(&blocked, CardDensityKind::Minimal, 40);
    let row = narrow.lines().nth(1).unwrap().trim_matches(['│', ' ']);
    assert_eq!(row, "⚠ Usage limit reached · Background: 1…");

    // Orphaned (and not Blocked): the orphaned line shares its row the same way.
    let mut orphaned = blocked.clone();
    orphaned.status = SessionStatus::Idle;
    orphaned.blocked = None;
    orphaned.orchestration_orphaned = true;
    let row = render(&orphaned, CardDensityKind::Minimal, 120);
    let row = row.lines().nth(1).unwrap().trim_matches(['│', ' ']);
    assert_eq!(
        row,
        "Orphaned — delegation unavailable · Background: 1 command, 1 subagent · 4m"
    );

    // Normal has room for both rows, so each keeps its own.
    let normal = render(&blocked, CardDensityKind::Normal, 80);
    let rows: Vec<&str> = normal
        .lines()
        .map(|line| line.trim_matches(['│', ' ']))
        .collect();
    assert!(rows.contains(&"⚠ Usage limit reached"), "{normal}");
    assert!(
        rows.contains(&"Background: 1 command, 1 subagent · 4m"),
        "{normal}"
    );
}

/// Scenario: Hydrate an Error card whose message the deck could not deliver and which also has background work, and render it at Minimal density, whose one content row both want. The not-delivered notice keeps the row, as the desktop tile shows it ahead of the background line, and the background line follows it on that row after ` · `; at Normal density each keeps a row of its own.
#[spec("status/background/017")]
#[test]
fn background_017_minimal_card_keeps_the_delivery_notice_ahead_of_background() {
    let now = render_now();
    let notice = "Not delivered: review fixture (agent exited)";
    let snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
        "status": "Error", "agent_type": "claude_code", "tool_count": 0,
        "last_activity_ms": now.timestamp_millis(),
        "delivery_notice": notice,
        "background": {"commands": 1, "subagents": 1, "since_ms": now.timestamp_millis() - 240_000},
        "background_revision": 1,
    }))
    .unwrap();
    let mut state = AppState::default();
    state.register_pane("background-card".into());
    state.seed_hydrated_session("background-card".into(), None, None, None, Some(&snapshot));
    let card = state.sessions.values().next().unwrap().clone();
    assert_eq!(card.delivery_notice(), Some(notice), "the premise");
    let render = |density: CardDensityKind, width: u16| {
        buffer_to_text(&render_card_to_buffer(
            &card,
            Some("background"),
            Some(1),
            density,
            0,
            now,
            false,
            width,
            density.rendered_height(),
        ))
    };

    let minimal = render(CardDensityKind::Minimal, 120);
    let row = minimal.lines().nth(1).unwrap().trim_matches(['│', ' ']);
    assert_eq!(
        row,
        "Not delivered: review fixture (agent exited) · Background: 1 command, 1 subagent · 4m",
        "{minimal}"
    );

    // Narrow: the notice is kept whole and the background part is cut.
    let narrow = render(CardDensityKind::Minimal, 60);
    let row = narrow.lines().nth(1).unwrap().trim_matches(['│', ' ']);
    assert!(row.starts_with(notice), "{narrow}");

    let normal = render(CardDensityKind::Normal, 120);
    let rows: Vec<&str> = normal
        .lines()
        .map(|line| line.trim_matches(['│', ' ']))
        .collect();
    assert!(rows.contains(&notice), "{normal}");
    assert!(
        rows.contains(&"Background: 1 command, 1 subagent · 4m"),
        "{normal}"
    );
}

/// Scenario: Hydrate a card whose turn ended while a command it started in that turn still runs, and render it at Normal and Minimal density. The top border reads `Waiting` in a colour of its own — not Idle's, Working's or Needs Input's — with `Background: 1 command · 5m` beneath it, and at Minimal the one content row is that background line.
#[spec("status/waiting/004")]
#[test]
fn status_waiting_004_card_shows_waiting_above_its_background_line() {
    let now = render_now();
    // Issue #1757: the wire form a daemon sends, so this file compiles before
    // `SessionStatus::Waiting` and `BackgroundWork::awaited` exist.
    let snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
        "status": "Waiting", "agent_type": "claude_code", "tool_count": 0,
        "last_activity_ms": now.timestamp_millis(),
        "background": {"commands": 1, "subagents": 0, "since_ms": now.timestamp_millis() - 300_000, "awaited": 1},
        "background_revision": 1,
    }))
    .unwrap();
    let mut state = AppState::default();
    state.register_pane("waiting-card".into());
    state.seed_hydrated_session("waiting-card".into(), None, None, None, Some(&snapshot));
    let session = state.sessions.values().next().unwrap().clone();
    let render = |density: CardDensityKind, width: u16| {
        render_card_to_buffer(
            &session,
            Some("waiting"),
            Some(1),
            density,
            0,
            now,
            false,
            width,
            density.rendered_height(),
        )
    };

    let buffer = render(CardDensityKind::Normal, 80);
    let normal = buffer_to_text(&buffer);
    let top = normal.lines().next().unwrap();
    assert!(
        top.ends_with("● Waiting ┐"),
        "the status badge reads Waiting:\n{normal}"
    );
    let rows: Vec<&str> = normal
        .lines()
        .map(|line| line.trim_matches(['│', ' ']))
        .collect();
    assert!(
        rows.contains(&"Background: 1 command · 5m"),
        "the Background line stays under the Waiting status:\n{normal}"
    );
    // The badge's colour: the `W` of `Waiting` on the top border.
    let label_x = top
        .chars()
        .collect::<Vec<_>>()
        .windows(7)
        .position(|w| w.iter().collect::<String>() == "Waiting")
        .expect("Waiting on the top border") as u16;
    let colour = buffer[(label_x, 0)].fg;
    for other in [
        SessionStatus::Idle,
        SessionStatus::Working,
        SessionStatus::WaitingForInput,
    ] {
        assert_ne!(
            colour,
            dot_agent_deck::palette::status_color(&other),
            "Waiting needs a colour distinct from {other:?}"
        );
    }
    insta::assert_snapshot!("status_waiting_004_normal_card", normal);

    let minimal = buffer_to_text(&render(CardDensityKind::Minimal, 80));
    let lines: Vec<&str> = minimal.lines().collect();
    assert_eq!(lines.len(), 3, "a Minimal card is three rows:\n{minimal}");
    assert!(lines[0].ends_with("● Waiting ┐"), "{minimal}");
    assert_eq!(
        lines[1].trim_matches(['│', ' ']),
        "Background: 1 command · 5m",
        "at Minimal the one content row is the background line"
    );
    insta::assert_snapshot!("status_waiting_004_minimal_card", minimal);
}

/// Scenario: Render a Waiting card and an Idle card in the half of the blink cycle where an Idle card's status dot goes dark. The Idle card's dot blinks to say its work is done; the Waiting card's dot stays lit, because its work is not done yet.
#[spec("status/waiting/005")]
#[test]
fn status_waiting_005_waiting_card_dot_does_not_flash() {
    let now = render_now();
    let card_top = |status: &str, tick: u64| {
        let snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
            "status": status, "agent_type": "claude_code", "tool_count": 0,
            "last_activity_ms": now.timestamp_millis(),
            "background": {
                "commands": 1, "subagents": 0, "since_ms": now.timestamp_millis(),
                "awaited": u32::from(status == "Waiting"),
            },
            "background_revision": 1,
        }))
        .unwrap();
        let mut state = AppState::default();
        state.register_pane("flash-card".into());
        state.seed_hydrated_session("flash-card".into(), None, None, None, Some(&snapshot));
        let session = state.sessions.values().next().unwrap().clone();
        let rendered = buffer_to_text(&render_card_to_buffer(
            &session,
            Some("flash"),
            Some(1),
            CardDensityKind::Normal,
            tick,
            now,
            false,
            80,
            CardDensityKind::Normal.rendered_height(),
        ));
        rendered.lines().next().unwrap().to_string()
    };
    // Control: an Idle card's dot goes dark at tick 30.
    assert!(
        card_top("Idle", 30).ends_with("  Idle ┐"),
        "{}",
        card_top("Idle", 30)
    );
    for tick in [0, 30, 45] {
        let top = card_top("Waiting", tick);
        assert!(
            top.ends_with("● Waiting ┐"),
            "tick {tick}: a Waiting card's dot never blinks: {top}"
        );
    }
}

/// Scenario: Render a single dashboard card for a Working agent with a Read
/// tool and recent prompt into an 80-column, Normal-density L1 buffer, then
/// snapshot it. The title must carry the card number, display name, and status
/// badge, while the compact Last/Tools counters occupy the bottom border.
#[spec("dashboard/pane/004")]
#[test]
fn pane_004_card_title_row() {
    // PRD #77 catalog: dashboard/pane/004 — Card title row carries
    // card number, display name, and a status badge. Snapshot a single
    // Working session in Normal density. The session fixture is
    // inlined per M4.1 reviewer S1 (single-use test-data builder
    // doesn't need its own fn — keeping the test body
    // self-contained also reads as cleaner generated `.md` Steps).
    //
    // Both timestamps are the instant the card is rendered at, so the bottom
    // border reads `Last: 0s`. Issue #413: that instant is `render_now()`, handed
    // to the seam rather than read from the clock at render time, so the value
    // is `0s` however long the render takes — the 30s forward nudge #350 used to
    // bound the race is gone with the race.
    let now = render_now();
    let session = SessionState {
        reporting_agent: None,
        session_id: "sess-abc123".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some("/home/dev/example-project".to_string()),
        status: SessionStatus::Working,
        blocked: None,
        active_tool: Some(ActiveTool {
            name: "Read".to_string(),
            detail: Some("src/main.rs".to_string()),
        }),
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 7,
        last_user_prompt: Some("fix the login bug".to_string()),
        first_prompts: vec!["fix the login bug".to_string()],
        pane_id: Some("pane-1".to_string()),
        agent_id: Some("1".to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    // The 80-cell buffer leaves ample room for the full bottom-border stats
    // title. Height comes from the density tier itself so the snapshot's
    // geometry tracks the production layout module (no magic numbers).
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let buffer = render_card_to_buffer(
        &session,
        Some("example-coder"),
        Some(1),
        density,
        0,            // animation tick
        render_now(), // render instant
        false,        // not selected
        width,
        height,
    );
    insta::assert_snapshot!(buffer_to_text(&buffer));
}

/// Build a live card fixture whose stable values make the card-stats layout
/// assertions readable: one hour since activity, fourteen tools, one prompt,
/// and one active Read tool, measured against `render_now()` (issue #413).
fn card_stats_session(cwd: &str) -> SessionState {
    let now = render_now();
    SessionState {
        reporting_agent: None,
        session_id: "sess-card-stats".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some(cwd.to_string()),
        status: SessionStatus::Thinking,
        blocked: None,
        active_tool: Some(ActiveTool {
            name: "Read".to_string(),
            detail: Some("src/ui.rs".to_string()),
        }),
        started_at: now - chrono::Duration::hours(2),
        last_activity: now - chrono::Duration::hours(1),
        recent_events: VecDeque::new(),
        tool_count: 14,
        last_user_prompt: Some("move the stats into the border".to_string()),
        first_prompts: vec!["move the stats into the border".to_string()],
        pane_id: Some("pane-card-stats".to_string()),
        agent_id: Some("agent-card-stats".to_string()),
        display_name: Some("api-svc".to_string()),
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    }
}

/// Feed the daemon's existing record/resync seam before rendering the card.
/// No invented card-only inbox field: ListAgents already carries this data.
fn inbox_card_session(queued: usize, fetched: usize, acknowledged: bool) -> SessionState {
    inbox_card_session_with(queued, fetched, acknowledged, false)
}

fn inbox_card_session_with(
    queued: usize,
    fetched: usize,
    acknowledged: bool,
    wake_stalled: bool,
) -> SessionState {
    inbox_card_session_in(
        "/home/dev/api-svc",
        queued,
        fetched,
        acknowledged,
        wake_stalled,
    )
}

/// [`inbox_card_session_with`] for an agent working in `cwd`.
fn inbox_card_session_in(
    cwd: &str,
    queued: usize,
    fetched: usize,
    acknowledged: bool,
    wake_stalled: bool,
) -> SessionState {
    let session = card_stats_session(cwd);
    let record: dot_agent_deck::agent_pty::AgentRecord =
        serde_json::from_value(serde_json::json!({
            "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
            "live": session.live_snapshot(),
            "inbox": {
                "queued": queued, "fetched": fetched, "undeliverable": 0,
                "last_acked_at": acknowledged.then_some(render_now()),
                "wake": "doorbell", "component": null,
                "wake_stalled": wake_stalled
            }
        }))
        .expect("the daemon's existing AgentRecord wire shape");
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".to_string());
    state.sessions.insert(session.session_id.clone(), session);
    state.resync_after_event_gap(&[record]);
    state.sessions.remove("sess-card-stats").unwrap()
}

fn inbox_display_words() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/inbox-display.json")).unwrap()
}

/// Scenario: Refresh a card from daemon inbox summaries containing queued, fetched or both kinds of pending messages. All three renders must show the same envelope count and queued wording as the desktop.
#[spec("inbox/status/006")]
#[test]
fn status_006_card_counts_queued_and_fetched_messages() {
    let words = inbox_display_words();
    for (queued, fetched) in [(2, 0), (0, 2), (1, 1)] {
        let session = inbox_card_session(queued, fetched, false);
        let buffer = render_card_to_buffer(
            &session,
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            false,
            80,
            CardDensityKind::Normal.rendered_height(),
        );
        let rendered = buffer_to_text(&buffer);
        let badge = format!("{}2", words["glyph"].as_str().unwrap());
        assert!(
            rendered.contains(&badge),
            "pending inbox badge {badge} missing for {queued} queued + {fetched} fetched:\n{rendered}"
        );
        assert!(
            rendered.contains(words["queued"].as_str().unwrap()),
            "pending inbox must use the shared queued wording:\n{rendered}"
        );
    }
}

/// Scenario: The daemon reports that nothing has woken an agent for its one waiting message. Its card must say the message is waiting to wake and what to do, in the words the desktop uses, instead of only counting it as queued.
#[spec("inbox/status/012")]
#[test]
fn status_012_card_says_a_stalled_wake_and_what_to_do() {
    let words = inbox_display_words();
    // The deck says so only of an agent that is not working.
    let mut session = inbox_card_session_with(1, 0, false, true);
    session.status = SessionStatus::Idle;
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        80,
        CardDensityKind::Normal.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    let line = format!(
        "{}1 {}: {}",
        words["glyph"].as_str().unwrap(),
        words["wakeStalled"].as_str().unwrap(),
        words["wakeStalledHint"].as_str().unwrap()
    );
    assert!(
        rendered.contains(&line),
        "a stalled wake must say {line:?}:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);
}

/// A Normal card at 80 columns for an idle agent whose daemon summary has one
/// queued message, with `extra` merged into the summary.
fn inbox_hold_card(extra: serde_json::Value) -> String {
    let mut session = card_stats_session("/home/dev/api-svc");
    session.status = SessionStatus::Idle;
    let mut inbox = serde_json::json!({
        "queued": 1, "fetched": 0, "undeliverable": 0,
        "last_acked_at": null, "wake": "doorbell", "component": null
    });
    for (key, value) in extra.as_object().unwrap() {
        inbox[key] = value.clone();
    }
    let record: dot_agent_deck::agent_pty::AgentRecord =
        serde_json::from_value(serde_json::json!({
            "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
            "live": session.live_snapshot(), "inbox": inbox
        }))
        .expect("the daemon's AgentRecord wire shape with a wake hold");
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".to_string());
    state.sessions.insert(session.session_id.clone(), session);
    state.resync_after_event_gap(&[record]);
    let session = state.sessions.remove("sess-card-stats").unwrap();
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        80,
        CardDensityKind::Normal.rendered_height(),
    );
    buffer_to_text(&buffer)
}

/// Scenario: Render waiting messages with each doorbell hold, including needs-fetch, cannot-check and a busy agent that sent nothing (no-activity), and show its shared reason on the notice row. Unknown holds use the generic stalled words; standalone input warnings remain visible with no messages.
#[spec("inbox/status/030")]
#[test]
fn status_030_card_says_why_the_doorbell_holds() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let stalled_line = format!(
        "{glyph}1 {}: {}",
        words["wakeStalled"].as_str().unwrap(),
        words["wakeStalledHint"].as_str().unwrap()
    );
    for hold in [
        "possible_draft",
        "awaiting_prompt",
        "paste_open",
        "cannot_type",
        "not_taken",
        "uncertain_input",
        "dialog_during_ring",
        "needs_fetch",
        "cannot_check",
        "no_activity",
    ] {
        let extra = serde_json::json!({"wake_stalled": true, "wake_hold": hold});
        let rendered = if matches!(hold, "needs_fetch" | "cannot_check" | "no_activity") {
            probe_card_updates(&[(serde_json::json!({}), extra)]).remove(0)
        } else {
            inbox_hold_card(extra)
        };
        let line = format!("{glyph}1 {}", words["wakeHolds"][hold].as_str().unwrap());
        assert!(
            rendered.contains(&line),
            "{hold} must say {line:?}:\n{rendered}"
        );
        assert!(
            !rendered.contains(words["wakeStalled"].as_str().unwrap()),
            "{hold}: the stall's words never sit beside the hold's:\n{rendered}"
        );
        if hold == "possible_draft" {
            insta::assert_snapshot!(rendered);
        }
    }
    for hold in ["uncertain_input", "dialog_during_ring", "cannot_type"] {
        let rendered = inbox_hold_card(serde_json::json!({
            "queued": 0, "wake_hold": hold
        }));
        match words["wakeHoldsAlone"][hold].as_str() {
            Some(alone) => assert!(
                rendered.contains(alone),
                "{hold} with nothing waiting must say {alone:?}:\n{rendered}"
            ),
            None => assert!(
                !rendered.contains(words["wakeHolds"][hold].as_str().unwrap()),
                "{hold} says nothing with nothing waiting:\n{rendered}"
            ),
        }
    }
    for (extra, why) in [
        (
            serde_json::json!({"wake_hold": "a_newer_reason"}),
            "a reason this build does not know",
        ),
        (
            serde_json::json!({"wake_stalled": true}),
            "a daemon older than the field",
        ),
    ] {
        let rendered = inbox_hold_card(extra);
        assert!(
            rendered.contains(&stalled_line),
            "{why} must say {stalled_line:?}:\n{rendered}"
        );
    }
}

/// Scenario: Render an idle card whose daemon summary has two waiting messages, a held doorbell (`cannot_type`) and the daemon's agent notice about the way the agent runs. The notice row shows the agent notice and the status line keeps the queued words, as the desktop tile does; without the agent notice the row says why the doorbell holds and the line keeps only the count.
#[spec("inbox/status/035")]
#[test]
fn status_035_an_agent_notice_leaves_the_hold_its_line() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let notice = dot_agent_deck::agent_notice::OPENCODE_SHARED_SERVICE;
    let held = serde_json::json!({"queued": 2, "wake_hold": "cannot_type"});
    let mut with_notice = held.clone();
    with_notice["agent_notice"] =
        serde_json::json!({"kind": "opencode_shared_service", "text": notice});
    let queued_line = format!("{glyph}2 {}", words["queued"].as_str().unwrap());
    let hold_row = format!(
        "{glyph}2 {}",
        words["wakeHolds"]["cannot_type"].as_str().unwrap()
    );
    let rendered = probe_card_updates(&[(serde_json::json!({}), with_notice.clone())]).remove(0);
    assert!(
        rendered.contains(notice),
        "the notice row shows the agent notice:\n{rendered}"
    );
    assert!(
        rendered.contains(&queued_line),
        "the line keeps the hold's words, {queued_line:?}, not the bare count:\n{rendered}"
    );
    assert!(
        !rendered.contains(&hold_row),
        "the agent notice has the row:\n{rendered}"
    );
    // Control: the same hold without the agent notice keeps the row.
    let control = probe_card_updates(&[(serde_json::json!({}), held)]).remove(0);
    assert!(control.contains(&hold_row), "{control}");
    assert!(!control.contains(&queued_line), "{control}");
    insta::assert_snapshot!(inbox_hold_card(with_notice));
}

/// Feed real wire snapshots through one client's hydration path, preserving the
/// same card between updates so clearing a field must clear its visible copy.
fn probe_card_updates(updates: &[(serde_json::Value, serde_json::Value)]) -> Vec<String> {
    let mut session = card_stats_session("/home/dev/api-svc");
    session.status = SessionStatus::Idle;
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".into());
    state
        .sessions
        .insert(session.session_id.clone(), session.clone());
    updates
        .iter()
        .map(|(live_extra, inbox_extra)| {
            let mut live = serde_json::to_value(session.live_snapshot()).unwrap();
            for (key, value) in live_extra.as_object().unwrap() {
                live[key] = value.clone();
            }
            let mut inbox = serde_json::json!({
                "queued": 1, "fetched": 0, "undeliverable": 0,
                "wake": "doorbell", "component": null
            });
            for (key, value) in inbox_extra.as_object().unwrap() {
                inbox[key] = value.clone();
            }
            let record = serde_json::from_value(serde_json::json!({
                "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
                "live": live, "inbox": inbox
            }))
            .unwrap();
            state.resync_after_event_gap(&[record]);
            buffer_to_text(&render_card_to_buffer(
                &state.sessions["sess-card-stats"],
                Some("api-svc"),
                Some(1),
                CardDensityKind::Normal,
                0,
                render_now(),
                false,
                1800,
                CardDensityKind::Normal.rendered_height(),
            ))
            .lines()
            .map(|line| line.trim_matches(['│', ' ']))
            .filter(|line| {
                !line
                    .chars()
                    .all(|c| matches!(c, '─' | '┌' | '┐' | '└' | '┘'))
            })
            .collect::<Vec<_>>()
            .join("\n")
        })
        .collect()
}

/// Scenario: Render a card with one message waiting, held for each cause the shared words name, and then the card of a pane whose agent the deck does not know. Each card opens the row with the glyph, the count and the cause's own words, the "No agent" one included, and that one shows no such row once nothing is held.
#[spec("inbox/status/047")]
#[test]
fn status_047_every_cause_has_its_words_on_the_card() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    // The first words: a card row is narrower than most of the sentences.
    let opening = |cause: &str| -> String {
        let said = words["holdReasons"][cause].as_str().unwrap();
        format!(
            "{glyph}1 {}",
            said.split(' ').take(6).collect::<Vec<_>>().join(" ")
        )
    };
    for (cause, hold) in words["holdReasonHolds"].as_object().unwrap() {
        let rendered = probe_card_updates(&[(
            serde_json::json!({}),
            serde_json::json!({"wake_hold": hold, "hold_detail": {"cause": cause}}),
        )])
        .remove(0);
        assert!(rendered.contains(&opening(cause)), "{cause}:\n{rendered}");
    }

    let mut session = card_stats_session("/home/dev/api-svc");
    session.agent_type = dot_agent_deck::event::AgentType::None;
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".into());
    state
        .sessions
        .insert(session.session_id.clone(), session.clone());
    let mut card = |inbox: serde_json::Value| {
        let record = serde_json::from_value(serde_json::json!({
            "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
            "live": session.live_snapshot(), "inbox": inbox
        }))
        .unwrap();
        state.resync_after_event_gap(&[record]);
        buffer_to_text(&render_card_to_buffer(
            &state.sessions["sess-card-stats"],
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            false,
            100,
            CardDensityKind::Normal.rendered_height(),
        ))
    };
    let mail = |hold: serde_json::Value| {
        let mut inbox = serde_json::json!({"queued": 1, "fetched": 0, "undeliverable": 0,
            "wake": "doorbell", "component": null});
        inbox["wake_hold"] = hold;
        inbox["hold_detail"] = serde_json::json!({"cause": "unknown_agent"});
        inbox
    };
    let held = card(mail("cannot_type".into()));
    assert!(held.contains("No agent"), "precondition:\n{held}");
    assert!(held.contains(&opening("unknown_agent")), "{held}");
    let free = card(mail(serde_json::Value::Null));
    assert!(!free.contains(glyph), "{free}");
}

/// A card with one message waiting and its doorbell held because the agent
/// cannot be woken (`needs_fetch`, what a Codex that does not trust the deck's
/// hooks shows), rendered `width` columns wide at Normal density, as its lines
/// with the borders trimmed.
fn needs_fetch_card_rows(width: u16) -> Vec<String> {
    let mut session = card_stats_session("/home/dev/api-svc");
    session.status = SessionStatus::Idle;
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".into());
    state
        .sessions
        .insert(session.session_id.clone(), session.clone());
    let record = serde_json::from_value(serde_json::json!({
        "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
        "live": session.live_snapshot(),
        "inbox": {"queued": 1, "fetched": 0, "undeliverable": 0,
            "wake": "doorbell", "component": null,
            "wake_stalled": true, "wake_hold": "needs_fetch"}
    }))
    .unwrap();
    state.resync_after_event_gap(&[record]);
    buffer_to_text(&render_card_to_buffer(
        &state.sessions["sess-card-stats"],
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        width,
        CardDensityKind::Normal.rendered_height(),
    ))
    .lines()
    .map(|line| line.trim_matches(['│', ' ']).to_string())
    .collect()
}

/// Scenario: Render a card with one message waiting whose doorbell is held because the agent cannot be woken (`needs_fetch`, as for a Codex that does not trust the deck's hooks), as wide as a dashboard card and as a narrow one. On the dashboard card the hold line wraps over the card's empty rows, so both things to do, `inbox fetch` and reinstalling the deck integration, are on screen; on the narrow card it takes three rows and the last ends with `…` after a whole word.
#[spec("inbox/status/046")]
#[test]
fn status_046_the_held_codex_hint_wraps_on_the_card() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let line = format!(
        "{glyph}1 {}",
        words["wakeHolds"]["needs_fetch"].as_str().unwrap()
    );
    assert!(line.contains("reinstall the deck integration"), "{line}");

    let card = needs_fetch_card_rows(59);
    let first = card
        .iter()
        .position(|row| row.starts_with(&format!("{glyph}1 ")))
        .unwrap_or_else(|| panic!("the card has a hold row:\n{}", card.join("\n")));
    let rows: Vec<&str> = card[first..]
        .iter()
        .map(String::as_str)
        .take_while(|row| !row.is_empty() && !row.starts_with('└') && !row.starts_with("Prmt:"))
        .collect();
    assert_eq!(
        rows.join(" "),
        line,
        "the whole hint is on the dashboard card:\n{}",
        card.join("\n")
    );
    assert!(rows.len() > 1, "{}", card.join("\n"));
    insta::assert_snapshot!("held_codex_hint_dashboard_card", card.join("\n"));

    let narrow = needs_fetch_card_rows(34);
    let first = narrow
        .iter()
        .position(|row| row.starts_with(&format!("{glyph}1 ")))
        .unwrap_or_else(|| panic!("the narrow card has a hold row:\n{}", narrow.join("\n")));
    let rows: Vec<&str> = narrow[first..]
        .iter()
        .map(String::as_str)
        .take_while(|row| !row.is_empty() && !row.starts_with('└') && !row.starts_with("Prmt:"))
        .collect();
    assert_eq!(rows.len(), 3, "{}", narrow.join("\n"));
    let shown = rows.join(" ");
    let kept = shown.strip_suffix('…').unwrap_or_else(|| {
        panic!(
            "the narrow card cuts the hint with …:\n{}",
            narrow.join("\n")
        )
    });
    assert!(
        line.starts_with(&format!("{kept} ")),
        "the narrow card cuts the hint after a whole word, not inside one: {shown:?}"
    );
    insta::assert_snapshot!("held_codex_hint_narrow_card", narrow.join("\n"));
}

/// Scenario: Hydrate each held-typing cause into an idle or thinking card with no pending mail, then clear it on that same card. Its shared explanation must appear while held and disappear on the next snapshot.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_held_typing_is_visible_and_clears() {
    let words = inbox_display_words();
    let mut missing = Vec::new();
    let mut checking_line = String::new();
    for (cause, expected) in words["inputHeld"].as_object().unwrap() {
        for status in ["idle", "thinking"] {
            let frames = probe_card_updates(&[
                (
                    serde_json::json!({"status": status, "input_held": {
                        "generation": 9, "cause": cause, "held_ops": 2,
                        "held_bytes": 7, "since_ms": 1
                    }}),
                    serde_json::json!({"queued": 0}),
                ),
                (
                    serde_json::json!({"status": status}),
                    serde_json::json!({"queued": 0}),
                ),
            ]);
            let expected = expected.as_str().unwrap();
            if !frames[0].contains(expected) {
                missing.push(format!(
                    "{cause}/{status} must show {expected:?}:\n{}",
                    frames[0]
                ));
            }
            if cause == "checking" && status == "idle" {
                checking_line = frames[0]
                    .lines()
                    .find(|line| line.contains(expected))
                    .unwrap_or("")
                    .trim_matches(['│', ' '])
                    .to_string();
            }
            assert!(
                !frames[1].contains(expected),
                "clearing {cause} kept its words"
            );
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
    insta::assert_snapshot!(checking_line, @"input held: the deck is checking the input box; what you typed or answered will appear in a moment");
}

/// Scenario: Render both new holds and each cannot-check detail from a daemon snapshot, then replace the reason on the same card. Causes show distinct explanations and path remedies, while a stale detail never follows the new reason.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_hold_details_and_reason_replacement() {
    let words = inbox_display_words();
    let mut failures = Vec::new();
    let mut causes_seen = std::collections::HashSet::new();
    for cause in [
        "filesystem",
        "writable_directory",
        "foreign_owner",
        "acl",
        "export_file",
        "io",
    ] {
        let frames = probe_card_updates(&[
            (
                serde_json::json!({}),
                serde_json::json!({"wake_hold": "cannot_check", "hold_detail": {
                    "cause": cause, "path_component": "/safe/old-path", "filesystem": "overlayfs"
                }}),
            ),
            (
                serde_json::json!({}),
                serde_json::json!({"wake_hold": "needs_fetch"}),
            ),
            (serde_json::json!({}), serde_json::json!({})),
        ]);
        let explanation = frames[0]
            .lines()
            .find(|line| line.contains("/safe/old-path"));
        if let Some(explanation) = explanation {
            causes_seen.insert(explanation.to_string());
            if cause == "filesystem" {
                for required in [
                    "overlayfs",
                    "TMPDIR",
                    "CODEX_HOME",
                    "ext4",
                    "XFS",
                    "Btrfs",
                    "tmpfs",
                    "APFS",
                    "HFS+",
                ] {
                    if !frames[0].contains(required) {
                        failures.push(format!("filesystem remedy misses {required}"));
                    }
                }
            }
            if cause == "writable_directory" && !frames[0].contains("chmod g-w") {
                failures.push(
                    "owned writable directory must name chmod g-w without interpolating a command"
                        .into(),
                );
            }
        } else {
            failures.push(format!(
                "{cause} must display the refused path:\n{}",
                frames[0]
            ));
        }
        if !frames[1].contains(words["wakeHolds"]["needs_fetch"].as_str().unwrap()) {
            failures.push(format!(
                "{cause} -> needs_fetch lost its words:\n{}",
                frames[1]
            ));
        }
        assert!(
            !frames[1].contains("old-path"),
            "new reason inherited {cause}'s path"
        );
        assert!(
            !frames[2].contains("old-path"),
            "cleared reason retained its path"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(
        causes_seen.len(),
        6,
        "cannot-check causes need distinct explanations"
    );
}

/// Scenario: Render a card whose waiting message the deck cannot type for, because a Codex key binding uses a letter it types, and one held the same way for a cause this build does not know or none at all. The first names the binding and what to do, in the shared words after the glyph and count; the others keep today's words.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_a_key_binding_hold_says_what_to_change() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let card = |detail: serde_json::Value| {
        probe_card_updates(&[(
            serde_json::json!({}),
            serde_json::json!({"wake_hold": "cannot_type", "hold_detail": detail}),
        )])
        .remove(0)
    };
    let generic = format!(
        "{glyph}1 {}",
        words["wakeHolds"]["cannot_type"].as_str().unwrap()
    );
    for detail in [
        serde_json::Value::Null,
        serde_json::json!({"cause": "future_cause", "path_component": "do-not-inherit"}),
    ] {
        let rendered = card(detail);
        assert!(rendered.contains(&generic), "control:\n{rendered}");
        assert!(!rendered.contains("do-not-inherit"), "{rendered}");
    }
    let binding = "waiting: a Codex key binding uses a letter the deck types. Send it a prompt, or change the binding and restart Codex.";
    assert_eq!(words["holdReasons"]["key_binding"], binding);
    let rendered = card(serde_json::json!({"cause": "key_binding"}));
    assert!(
        rendered.contains(&format!("{glyph}1 {binding}")),
        "the card must name the key binding:\n{rendered}"
    );
    assert!(!rendered.contains(&generic), "{rendered}");
}

/// Scenario: Render a card whose waiting message the deck cannot type for on Windows, because Codex's console would hand it the notice as separate keys, or because Codex's key bindings can't be read. The card says which, in the shared words after the glyph and count.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_a_windows_codex_hold_says_why_nothing_is_typed() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let generic = words["wakeHolds"]["cannot_type"].as_str().unwrap();
    for cause in ["paste_as_keys", "bindings_unreadable"] {
        let rendered = probe_card_updates(&[(
            serde_json::json!({}),
            serde_json::json!({"wake_hold": "cannot_type", "hold_detail": {"cause": cause}}),
        )])
        .remove(0);
        let said = words["holdReasons"][cause].as_str().unwrap();
        assert!(
            rendered.contains(&format!("{glyph}1 {said}")),
            "{cause}:\n{rendered}"
        );
        assert!(!rendered.contains(generic), "{cause}:\n{rendered}");
    }
}

/// Scenario: Receive oversized path and wide-glyph filesystem text containing terminal controls, bidi overrides and shell punctuation through the wire. The card shows escaped text bounded to 256 source characters per field, with neither executable command markup nor the suffix beyond the bound.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_wire_details_are_bounded_and_escaped() {
    let path = format!(
        "/safe/\n\u{1b}\u{202e}$(touch sentinel);{}PATH_TAIL",
        "é".repeat(270)
    );
    let filesystem = format!("fs-\n\u{1b}\u{202e}{}FS_TAIL", "界".repeat(270));
    let frames = probe_card_updates(&[(
        serde_json::json!({}),
        serde_json::json!({
            "wake_hold": "cannot_check", "hold_detail": {
                "cause": "filesystem", "path_component": path, "filesystem": filesystem
            }
        }),
    )]);
    let rendered = &frames[0];
    for prefix in [
        "/safe/\\n\\u{1b}\\u{202e}$(touch sentinel);",
        "fs-\\n\\u{1b}\\u{202e}",
    ] {
        assert!(
            rendered.contains(prefix),
            "wire detail must be visibly escaped, not dropped: {prefix:?}\n{rendered}"
        );
    }
    for forbidden in ["PATH_TAIL", "FS_TAIL", "\u{1b}", "\u{202e}"] {
        assert!(
            !rendered.contains(forbidden),
            "unsafe or unbounded detail {forbidden:?}:\n{rendered}"
        );
    }
    // buffer_to_text includes the blank continuation cell after each double-width 界.
    // Remove that cell padding before comparing source-character bounds.
    let detail_text = rendered.replace("界 ", "界");
    for raw in [&path, &filesystem] {
        let escaped = |limit| {
            dot_agent_deck::untrusted_text::escape_control_and_bidi(
                &raw.chars().take(limit).collect::<String>(),
            )
        };
        assert!(
            detail_text.contains(&escaped(128)),
            "the detail was dropped or prematurely cut:\n{rendered}"
        );
        assert!(
            !detail_text.contains(&escaped(257)),
            "a wire field displayed more than 256 source characters:\n{rendered}"
        );
    }
    assert!(
        !rendered.contains("chmod g-w /safe/"),
        "path became a copy-paste command"
    );
}

/// Scenario: A cannot-check snapshot has no detail, or a detail cause from a newer daemon. Each card shows a generic explanation without attributing an unfamiliar cause's path to that reason.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_missing_or_unknown_detail_is_generic() {
    let words = inbox_display_words();
    for detail in [
        serde_json::Value::Null,
        serde_json::json!({"cause": "future_cause", "path_component": "do-not-inherit"}),
    ] {
        let frames = probe_card_updates(&[(
            serde_json::json!({}),
            serde_json::json!({
                "wake_hold": "cannot_check", "hold_detail": detail
            }),
        )]);
        assert!(
            frames[0].contains(words["wakeHolds"]["cannot_check"].as_str().unwrap()),
            "missing/unknown detail needs generic words:\n{}",
            frames[0]
        );
        assert!(!frames[0].contains("do-not-inherit"));
    }
}

/// Scenario: A new hold has no words in this staged build and its stalled bit is false. The rendered card must still use the documented generic waiting-to-wake fallback; once the hold has words it must show those instead.
#[spec("inbox/probe/017")]
#[test]
fn probe_017_wordless_holds_keep_the_generic_card_fallback() {
    for hold in [
        dot_agent_deck::inbox_display::WakeHold::NeedsFetch,
        dot_agent_deck::inbox_display::WakeHold::CannotCheck,
    ] {
        let name = serde_json::to_value(hold).unwrap();
        let rendered = probe_card_updates(&[(
            serde_json::json!({}),
            serde_json::json!({"wake_hold": name}),
        )])
        .remove(0);
        if hold.words().is_none() {
            assert!(
                rendered.contains("waiting to wake: send it a prompt"),
                "a wordless hold needs the generic fallback:\n{rendered}"
            );
        } else {
            assert!(
                rendered.contains(hold.words().unwrap()),
                "hold words must reach the card:\n{rendered}"
            );
        }
    }
}

/// PRD #1666 §6.5: a card whose daemon summary carries `notices` (the attention
/// items, the integration notice, failed receipts, paused hand-outs) beside
/// one fetched message, rendered at the Normal density's 80 columns.
fn inbox_notice_card(notices: serde_json::Value) -> String {
    let session = card_stats_session("/home/dev/api-svc");
    let mut inbox = serde_json::json!({
        "queued": 0, "fetched": 1, "undeliverable": 0,
        "last_acked_at": null, "wake": "native", "component": "opencode_plugin"
    });
    for (key, value) in notices.as_object().unwrap() {
        inbox[key] = value.clone();
    }
    let record: dot_agent_deck::agent_pty::AgentRecord =
        serde_json::from_value(serde_json::json!({
            "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
            "live": session.live_snapshot(), "inbox": inbox
        }))
        .expect("the daemon's AgentRecord wire shape with PRD #1666 card notices");
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".to_string());
    state.sessions.insert(session.session_id.clone(), session);
    state.resync_after_event_gap(&[record]);
    let session = state.sessions.remove("sess-card-stats").unwrap();
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        80,
        CardDensityKind::Normal.rendered_height(),
    );
    buffer_to_text(&buffer)
}

/// Scenario: Attach to a running agent whose daemon record says it bypassed the launcher, then to the same agent without that warning. The first card explains why it will not come back after a restart, and the second card has no warning.
#[spec("journal/restore/135")]
#[test]
fn journal_restore_135_running_card_shows_the_launch_warning_from_its_record() {
    let reason = "it was started outside the deck's launcher.";
    let mut frames = Vec::new();
    for warning in [None, Some(reason)] {
        let session = card_stats_session("/home/dev/api-svc");
        // Use the additive wire field, so the RED is missing visible words,
        // rather than a compile error before the coder adds the field.
        let record: dot_agent_deck::agent_pty::AgentRecord =
            serde_json::from_value(serde_json::json!({
                "id": "agent-card-stats", "pane_id_env": "pane-card-stats",
                "live": session.live_snapshot(), "restore_warning": warning
            }))
            .unwrap();
        let mut state = AppState::default();
        state.register_pane("pane-card-stats".to_string());
        state.sessions.insert(session.session_id.clone(), session);
        state.resync_after_event_gap(&[record]);
        let session = state.sessions.remove("sess-card-stats").unwrap();
        frames.push(buffer_to_text(&render_card_to_buffer(
            &session,
            Some("api-svc"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            false,
            120,
            CardDensityKind::Normal.rendered_height(),
        )));
    }
    // Leave the new snapshot pending for implementation/review. Running with
    // INSTA_FORCE_PASS=1 also reaches the semantic assertion below, without
    // accepting the snapshot or hiding the missing-warning regression.
    insta::assert_snapshot!(
        "running_card_launcher_warning",
        frames.join("\nwith warning:\n")
    );
    assert!(
        !frames[0].contains("Won't come back after a restart:"),
        "an ordinary card must have no warning:\n{}",
        frames[0]
    );
    let expected = format!("Won't come back after a restart: {reason}");
    assert!(
        frames[1].contains(&expected),
        "the running card must show {expected:?}:\n{}",
        frames[1]
    );
}

fn attention_item(id: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({"message_id": id, "revision": 4, "kind": kind,
        "from_label": "the orchestrator", "subject": "review the fixture"})
}

/// Scenario: The daemon's snapshot lists one deck message whose delivery is uncertain. The card says `delivery uncertain` in the words the desktop uses, instead of only counting it.
#[spec("inbox/status/013")]
#[test]
fn status_013_card_says_one_delivery_is_uncertain() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({
        "attention": [attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "uncertain")]
    }));
    let line = format!(
        "{} {}",
        words["glyph"].as_str().unwrap(),
        words["uncertain"].as_str().unwrap()
    );
    assert!(rendered.contains(&line), "{line:?} missing:\n{rendered}");
    let reason: String = words["uncertainReason"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    assert!(
        rendered.contains(&reason),
        "{reason:?} missing:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);
}

/// Scenario: Three deck messages on one card are uncertain, one of them out of attempts. The card counts them together as `3 deliveries uncertain`.
#[spec("inbox/status/014")]
#[test]
fn status_014_card_counts_several_uncertain_deliveries() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({
        "attention": [
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "uncertain"),
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b851", "uncertain"),
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b852", "out_of_attempts")
        ]
    }));
    let line = format!(
        "{} 3 {}",
        words["glyph"].as_str().unwrap(),
        words["uncertainMany"].as_str().unwrap()
    );
    assert!(rendered.contains(&line), "{line:?} missing:\n{rendered}");
}

/// Scenario: The daemon's snapshot lists one deck message whose delivery is uncertain and out of attempts, so its row offers Cancel alone. The card still says `delivery uncertain`, and its notice row says what running out of attempts means instead of offering Retry, in the words the desktop uses.
#[spec("inbox/status/026")]
#[test]
fn status_026_card_explains_a_delivery_out_of_attempts() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({
        "attention": [attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "out_of_attempts")]
    }));
    let line = format!(
        "{} {}",
        words["glyph"].as_str().unwrap(),
        words["uncertain"].as_str().unwrap()
    );
    assert!(rendered.contains(&line), "{line:?} missing:\n{rendered}");
    let reason: String = words["outOfAttempts"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    assert!(
        rendered.contains(&reason),
        "{reason:?} missing:\n{rendered}"
    );
    assert!(
        !rendered.contains("Retry"),
        "no Retry is offered:\n{rendered}"
    );
}

/// Scenario: A deck message has been held by the agent for an hour without a commit. The card shows the one-shot held-for-an-hour attention, not a failure.
#[spec("inbox/status/015")]
#[test]
fn status_015_card_shows_held_long_attention() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({
        "attention": [attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "held_long")]
    }));
    let head: String = words["heldLong"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    assert!(rendered.contains(&head), "{head:?} missing:\n{rendered}");
    assert!(
        !rendered.contains("Error"),
        "held_long is not a failure:\n{rendered}"
    );
}

/// Scenario: The agent's integration is out of date, or its CLI too old, or it has not connected yet. The card shows that notice in the words the desktop uses, under its directory.
#[spec("inbox/status/016")]
#[test]
fn status_016_card_shows_the_integration_notice() {
    let words = inbox_display_words();
    for (code, key) in [
        ("adapter_too_old", "adapterTooOld"),
        ("cli_too_old", "cliTooOld"),
        ("not_armed", "notArmed"),
    ] {
        let rendered = inbox_notice_card(serde_json::json!({ "integration": code }));
        let head: String = words[key].as_str().unwrap().chars().take(40).collect();
        assert!(
            rendered.contains(&head),
            "{code}: {head:?} missing:\n{rendered}"
        );
    }
}

/// Scenario: Hand-outs to the agent are paused because its evidence store is full. The card says deck messages are paused and how many delivered messages still wait.
#[spec("inbox/status/017")]
#[test]
fn status_017_card_shows_paused_hand_outs() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({ "evidence_paused": 7 }));
    let text = words["evidencePaused"]
        .as_str()
        .unwrap()
        .replace("{n}", "7");
    let head: String = text.chars().take(40).collect();
    assert!(rendered.contains(&head), "{head:?} missing:\n{rendered}");
}

/// Scenario: The deck cannot record message receipts for the agent. The card warns that messages may repeat, under its directory.
#[spec("inbox/status/018")]
#[test]
fn status_018_card_warns_that_messages_may_repeat() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({ "receipts_degraded": "disk full" }));
    let head: String = words["receiptsDegraded"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    assert!(rendered.contains(&head), "{head:?} missing:\n{rendered}");
}

/// Scenario: The deck refused the agent's own request for its waiting messages, while its hooks are also out of date. The card says messages can't reach this agent, why and to restart it from the deck, in the words the desktop tile uses, ahead of the hooks notice.
#[spec("inbox/status/027")]
#[test]
fn status_027_card_says_messages_cannot_reach_the_agent() {
    let words = inbox_display_words();
    let rendered = inbox_notice_card(serde_json::json!({
        "queued": 1,
        "admission_refused": "inbox_nested_agent",
        "integration": "hooks_too_old"
    }));
    let head = format!(
        "{}: its connection to the deck",
        words["admissionRefused"].as_str().unwrap()
    );
    assert!(rendered.contains(&head), "{head:?} missing:\n{rendered}");
    assert!(
        !rendered.contains(words["hooksTooOld"].as_str().unwrap()),
        "the refusal leads the hooks notice:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);
}

/// Scenario: The daemon's snapshot lists deck messages a Pi agent may not have received: one alone, two together, and one beside an uncertain delivery and a held-long one. The card says `may not have reached the agent` ahead of the queued count, with its count for two and the reason under it, never as an error, and an uncertain delivery still leads.
#[spec("inbox/status/023")]
#[test]
fn status_023_card_says_a_message_may_not_have_reached_the_agent() {
    let words = inbox_display_words();
    let glyph = words["glyph"].as_str().unwrap();
    let not_started = words["notStarted"].as_str().unwrap();
    let rendered = inbox_notice_card(serde_json::json!({
        "attention": [attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "not_started")]
    }));
    let line = format!("{glyph} {not_started}");
    assert!(rendered.contains(&line), "{line:?} missing:\n{rendered}");
    assert!(
        !rendered.contains(&format!("{glyph}1 {}", words["queued"].as_str().unwrap())),
        "it leads the queued count:\n{rendered}"
    );
    let reason: String = words["notStartedReason"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    assert!(
        rendered.contains(&reason),
        "{reason:?} missing:\n{rendered}"
    );
    assert!(
        !rendered.contains("Error"),
        "it is attention, not a failure:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);

    let two = inbox_notice_card(serde_json::json!({
        "attention": [
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "not_started"),
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b851", "not_started")
        ]
    }));
    let line = format!("{glyph} 2 {not_started}");
    assert!(two.contains(&line), "{line:?} missing:\n{two}");

    let mixed = inbox_notice_card(serde_json::json!({
        "attention": [
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b850", "uncertain"),
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b851", "not_started"),
            attention_item("m-k3xzq2ab-0f3c9a71d2e4b852", "held_long")
        ]
    }));
    let line = format!("{glyph} {}", words["uncertain"].as_str().unwrap());
    assert!(mixed.contains(&line), "{line:?} missing:\n{mixed}");
    assert!(
        !mixed.contains(not_started),
        "the uncertain delivery leads:\n{mixed}"
    );
}

/// Scenario: Render a pending-message card at the existing 20-column Compact snapshot budget. The envelope count must stay visible, at the right end of the Dir row, with Thinking in the top border, the title keeping every column the status leaves it, and the tools counter and both borders untouched.
#[spec("inbox/status/007")]
#[test]
fn status_007_narrow_card_keeps_inbox_status_and_stats() {
    let session = inbox_card_session(1, 1, false);
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Compact,
        0,
        render_now(),
        false,
        20,
        CardDensityKind::Compact.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("✉2"),
        "narrow card lost its inbox badge:\n{rendered}"
    );
    assert!(
        rendered.contains("Thinking"),
        "inbox badge displaced the status:\n{rendered}"
    );
    assert!(
        rendered.contains("14 tools"),
        "inbox badge displaced the tools counter:\n{rendered}"
    );
    for row in rendered.lines() {
        assert_eq!(
            UnicodeWidthStr::width(row),
            20,
            "narrow card overran its width:\n{rendered}"
        );
    }
    // Issue #2143: the count rides the Dir row, so the top border keeps the
    // status alone and the title all the columns the status leaves it.
    let rows: Vec<&str> = rendered.lines().collect();
    assert!(
        rows[1].ends_with("✉2 │"),
        "the count belongs at the right end of the Dir row:\n{rendered}"
    );
    assert!(
        !rows[0].contains('✉'),
        "the count must not cut the title row:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);
}

/// `session` with the Idle status, whose ` ● Idle ` top-border chip leaves a
/// long name room on a 40-column card.
fn idle(mut session: SessionState) -> SessionState {
    session.status = SessionStatus::Idle;
    session
}

/// The rows of `session`'s card, number 1 and named `name`, drawn `width`
/// columns wide at `density` and not selected.
fn inbox_card_rows(
    session: &SessionState,
    name: &str,
    density: CardDensityKind,
    width: u16,
) -> Vec<String> {
    let buffer = render_card_to_buffer(
        session,
        Some(name),
        Some(1),
        density,
        0,
        render_now(),
        false,
        width,
        density.rendered_height(),
    );
    buffer_to_text(&buffer)
        .lines()
        .map(str::to_string)
        .collect()
}

/// Scenario: Render a 40-column card for a worker named `reviewer` and one named `orchestrator`, each with no inbox line, with a delivered message and with two queued messages, at every density. The title row is the same in all three and the status chip carries no inbox line; the line sits at the right end of the Dir row, and no card gains or loses a row.
#[spec("inbox/status/037")]
#[test]
fn status_037_inbox_line_rides_the_dir_row_and_leaves_the_title_whole() {
    let names = [
        ("reviewer", "┌ 1 ClaudeCode · reviewer ───── ● Idle ┐"),
        ("orchestrator", "┌ 1 ClaudeCode · orchestrator ─ ● Idle ┐"),
    ];
    let lines = [
        ("delivered", "│Dir:  api-svc             ✉ delivered │"),
        ("queued", "│Dir:  api-svc               ✉2 queued │"),
    ];
    for density in [
        CardDensityKind::Minimal,
        CardDensityKind::Compact,
        CardDensityKind::Normal,
        CardDensityKind::Spacious,
    ] {
        for (name, title) in names {
            let bare = inbox_card_rows(&idle(inbox_card_session(0, 0, false)), name, density, 40);
            assert_eq!(bare[0], title, "{name} with no inbox line, {density:?}");
            for (line, dir_row) in lines {
                let session = match line {
                    "delivered" => inbox_card_session(0, 0, true),
                    _ => inbox_card_session(2, 0, false),
                };
                let rows = inbox_card_rows(&idle(session), name, density, 40);
                let drawn = rows.join("\n");
                assert_eq!(
                    rows[0], title,
                    "{name}, {line}, {density:?}: the inbox line must not touch the title row:\n{drawn}"
                );
                assert_eq!(
                    rows[1], dir_row,
                    "{name}, {line}, {density:?}: the line belongs at the right end of the Dir row:\n{drawn}"
                );
                assert_eq!(
                    rows.len(),
                    bare.len(),
                    "{name}, {line}, {density:?}: the card must keep its height:\n{drawn}"
                );
                assert_eq!(
                    rows[2..],
                    bare[2..],
                    "{name}, {line}, {density:?}: no row below the Dir row may change:\n{drawn}"
                );
            }
        }
    }
}

/// Scenario: Render a card whose directory name is longer than the Dir row's room beside a delivered message, at 40 columns, then the same card with two queued messages at 24, 18, 13 and 12 columns. The directory is cut with an ellipsis before the inbox line loses a word; as the card narrows the line gives its words for the bare count on the Dir row, then, when not even the count fits beside the Dir label, it stays in the top border as before, and where it never fitted it still shows nowhere.
#[spec("inbox/status/038")]
#[test]
fn status_038_dir_is_cut_before_the_inbox_line_and_the_line_degrades() {
    let cwd = "/home/dev/dot-agent-deck-worktree-name";
    let card = |session: SessionState, width: u16| {
        inbox_card_rows(&idle(session), "reviewer", CardDensityKind::Normal, width)
    };

    let rows = card(inbox_card_session_in(cwd, 0, 0, true, false), 40);
    assert_eq!(rows[0], "┌ 1 ClaudeCode · reviewer ───── ● Idle ┐");
    assert_eq!(
        rows[1],
        "│Dir:  dot-agent-deck-wor… ✉ delivered │",
        "the directory is what gives way, and keeps its label:\n{}",
        rows.join("\n")
    );

    // The full words, the bare count beside the label, the top border, and
    // where nothing ever fitted, nowhere.
    for (width, top, dir) in [
        (24, "┌ 1 ClaudeCode… ● Idle ┐", "│Dir:  dot-… ✉2 queued │"),
        (18, "┌ 1 Clau… ● Idle ┐", "│Dir:  dot-a… ✉2 │"),
        (13, "┌ ● Idle ✉2 ┐", "│Dir:  dot-…│"),
        (12, "┌ … ● Idle ┐", "│Dir:  dot…│"),
    ] {
        let rows = card(inbox_card_session_in(cwd, 2, 0, false, false), width);
        let drawn = rows.join("\n");
        assert_eq!(rows[0], top, "{width} columns:\n{drawn}");
        assert_eq!(rows[1], dir, "{width} columns:\n{drawn}");
        for row in &rows {
            assert_eq!(UnicodeWidthStr::width(row.as_str()), usize::from(width));
        }
    }
}

/// Scenario: Render a card with two queued messages where the inbox line has no Dir row to move to or no reason to: 80 columns wide, where the whole title fits beside it, in a Minimal card whose Blocked reason takes the Dir row's place at 40 columns, and as a placeholder card that has no agent. The first two keep the line in the top border exactly as before, with the title cut by it only in the Blocked card, and the placeholder draws no line.
#[spec("inbox/status/039")]
#[test]
fn status_039_inbox_line_stays_in_the_top_border_where_it_cannot_move() {
    let rows = inbox_card_rows(
        &idle(inbox_card_session(2, 0, false)),
        "reviewer",
        CardDensityKind::Normal,
        80,
    );
    assert_eq!(
        rows[0],
        "┌ 1 ClaudeCode · reviewer ─────────────────────────────────── ● Idle ✉2 queued ┐"
    );
    assert_eq!(
        rows[1],
        "│Dir:  api-svc                                                                 │"
    );

    let mut blocked = inbox_card_session(2, 0, false);
    blocked.status = SessionStatus::Blocked;
    blocked.blocked = Some(BlockedReason {
        kind: BlockedKind::CreditsDepleted,
        detected_at_ms: render_now().timestamp_millis(),
        detail: None,
        resets_at_ms: None,
    });
    let rows = inbox_card_rows(&blocked, "reviewer", CardDensityKind::Minimal, 40);
    let drawn = rows.join("\n");
    assert_eq!(
        rows[0], "┌ 1 ClaudeCode · … ● Blocked ✉2 queued ┐",
        "no Dir row, so the line cuts the title as it always did:\n{drawn}"
    );
    assert!(
        rows[1].starts_with("│⚠"),
        "the reason has the row:\n{drawn}"
    );
    assert!(!drawn.contains("Dir:"), "{drawn}");
    assert_eq!(drawn.matches('✉').count(), 1, "{drawn}");

    let mut placeholder = inbox_card_session(2, 0, false);
    placeholder.agent_type = AgentType::None;
    let rows = inbox_card_rows(&idle(placeholder), "reviewer", CardDensityKind::Normal, 40);
    let drawn = rows.join("\n");
    assert!(drawn.contains("No agent"), "{drawn}");
    assert!(
        !drawn.contains('✉'),
        "a card with no agent has no inbox:\n{drawn}"
    );
}

/// Scenario: Render a 40-column card with two queued messages whose directory is named `x✉ delivered`, one named like the line itself and one carrying each bidi formatting character, then the same card at 80 columns. Beside the line the directory text shows no envelope glyph and no bidi character, and the line is the only bold text on the Dir row; at 80 columns, where the line stays in the top border, the directory is drawn as it is.
#[spec("inbox/status/042")]
#[test]
fn status_042_the_directory_cannot_imitate_the_line_on_the_dir_row() {
    let card = |cwd: &str, width: u16| {
        let session = idle(inbox_card_session_in(cwd, 2, 0, false, false));
        let buffer = render_card_to_buffer(
            &session,
            Some("reviewer"),
            Some(1),
            CardDensityKind::Normal,
            0,
            render_now(),
            false,
            width,
            CardDensityKind::Normal.rendered_height(),
        );
        (buffer_to_text(&buffer), buffer)
    };

    // The real line is bold and nothing else on the row is: the label, the
    // directory and the padding are not.
    let (text, buffer) = card("/home/dev/api-svc", 40);
    assert_eq!(
        text.lines().nth(1),
        Some("│Dir:  api-svc               ✉2 queued │")
    );
    for x in 29..=37 {
        assert!(
            buffer[(x, 1)].modifier.contains(Modifier::BOLD),
            "column {x} of the line is not bold:\n{text}"
        );
    }
    for x in 1..=28 {
        assert!(
            !buffer[(x, 1)].modifier.contains(Modifier::BOLD),
            "column {x} of the label, directory or padding is bold:\n{text}"
        );
    }

    // A directory named like the line shows `?` where the glyph was.
    for (cwd, row) in [
        (
            "/home/dev/x✉ delivered",
            "│Dir:  x? delivered          ✉2 queued │",
        ),
        (
            "/home/dev/✉ delivered",
            "│Dir:  ? delivered           ✉2 queued │",
        ),
    ] {
        let (text, _) = card(cwd, 40);
        assert_eq!(text.lines().nth(1), Some(row), "{cwd}:\n{text}");
        assert_eq!(text.matches('✉').count(), 1, "{cwd}:\n{text}");
    }

    // Bidi formatting characters are dropped, not drawn.
    for bidi in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        let (text, _) = card(&format!("/home/dev/api{bidi}svc"), 40);
        assert_eq!(
            text.lines().nth(1),
            Some("│Dir:  apisvc                ✉2 queued │"),
            "U+{:04X}:\n{text}",
            bidi as u32
        );
        assert!(
            !text.contains(bidi),
            "U+{:04X} was drawn:\n{text}",
            bidi as u32
        );
    }

    // Where the line stays in the top border, the Dir row is as it was.
    let (text, _) = card("/home/dev/x✉ delivered", 80);
    let rows: Vec<&str> = text.lines().collect();
    assert!(rows[0].ends_with("● Idle ✉2 queued ┐"), "{text}");
    assert!(rows[1].starts_with("│Dir:  x✉ delivered "), "{text}");
}

/// Render one card that took the daemon's delivery-notice error event.
fn delivery_notice_card(notice: &str, width: u16) -> String {
    let session = card_stats_session("/home/dev/api-svc");
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".to_string());
    state.sessions.insert(session.session_id.clone(), session);
    state.apply_daemon_report_event(AgentEvent {
        session_id: "sess-card-stats".into(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::Error,
        tool_name: None,
        tool_detail: Some(notice.to_string()),
        cwd: None,
        timestamp: render_now(),
        user_prompt: None,
        metadata: HashMap::from([(
            dot_agent_deck::event::DELIVERY_NOTICE_METADATA_KEY.to_string(),
            notice.to_string(),
        )]),
        pane_id: Some("pane-card-stats".into()),
        agent_id: Some("agent-card-stats".into()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    });
    let session = state.sessions.get("sess-card-stats").unwrap();
    let buffer = render_card_to_buffer(
        session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        width,
        CardDensityKind::Normal.rendered_height(),
    );
    buffer_to_text(&buffer)
}

/// Scenario: A message waits for a worker whose pane then ends: its command exits with code 0, 7 or 23, the deck's connection to it ends, or the pane is replaced, closed or ends some unknown way. The real inbox hub's notice turns the card to Error and says how the pane ended, the exit code included, in the words the desktop's tile reads from the shared fixture.
#[spec("inbox/status/008")]
#[test]
fn status_008_card_shows_not_delivered_error_notice() {
    use dot_agent_deck::inbox::{Content, DeckId, InboxLimits, Recipient};
    use dot_agent_deck::inbox_hub::{ExitKind, InboxHub};

    let words = inbox_display_words();
    let not_delivered = words["notDelivered"].as_str().unwrap();
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/inbox-termination-cards.json")).unwrap();
    assert_eq!(cases.len(), 7, "every termination kind, three exit codes");
    let mut cards = String::new();
    let mut failures = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let termination = &case["termination"];
        let kind = termination["kind"].as_str().unwrap();
        // The desktop composes nothing: both clients print the daemon's
        // notice, and these are the words its tile is pinned against.
        let expected = format!(
            "{not_delivered}: {}",
            words["terminations"][kind]
                .as_str()
                .unwrap()
                .replace("{code}", &termination["code"].to_string())
        );
        let hub = InboxHub::new(
            DeckId::parse("k3xzq2ab").unwrap(),
            InboxLimits::default(),
            std::time::Duration::from_secs(30),
        );
        let notices = Arc::new(Mutex::new(Vec::new()));
        let told = Arc::clone(&notices);
        hub.set_card_notice_sink(Arc::new(move |notice| {
            told.lock().unwrap().push(notice.detail.to_string());
        }));
        hub.post_direct(
            Recipient::bound("pane-card-stats", "agent-card-stats"),
            Content::from_deck("test", "review fixture", "inspect the sentinel"),
        )
        .unwrap();
        hub.agent_exited_as(
            "pane-card-stats",
            "agent-card-stats",
            ExitKind::Natural,
            Some(serde_json::from_value(termination.clone()).unwrap()),
        );
        hub.post_owed_notices();
        let notices = notices.lock().unwrap();
        assert_eq!(
            notices.len(),
            1,
            "{name}: one notice for the waiting message"
        );
        let rendered = delivery_notice_card(&notices[0], 180);
        assert!(
            rendered.contains("Error"),
            "{name}: the card is not Error:\n{rendered}"
        );
        if !rendered.contains(&expected) {
            failures.push(format!("{name}: expected {expected:?} on\n{rendered}"));
        }
        // A card in a 120-column dashboard's two-column grid is about 60
        // columns wide: the notice wraps there, so the exit code and the rest
        // of it are still on the card (PR #2245 review).
        let narrow = delivery_notice_card(&notices[0], 60);
        let words_on_card = narrow
            .lines()
            .map(|row| row.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .collect::<Vec<_>>()
            .join(" ");
        if !words_on_card
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains(&expected)
        {
            failures.push(format!(
                "{name}: expected {expected:?} on the 60-column card\n{narrow}"
            ));
        }
        cards.push_str(&format!("=== {name} ===\n{rendered}\n{narrow}\n"));
    }
    assert!(
        failures.is_empty(),
        "the card does not say how the pane ended:\n{}",
        failures.join("\n")
    );
    insta::assert_snapshot!(cards);
}

/// Scenario: After a human prompt, the daemon broadcasts a deck-message prompt labelled with its subject. The card must render that envelope subject, while its user-prompt history still contains only the human's text.
#[spec("inbox/status/009")]
#[test]
fn status_009_card_labels_deck_subject_without_replacing_user_prompt() {
    let mut state = AppState::default();
    state.register_pane("pane-card-stats".to_string());
    let mut session = card_stats_session("/home/dev/api-svc");
    session.last_user_prompt = Some("inspect the human fixture".into());
    session.first_prompts = vec!["inspect the human fixture".into()];
    state.sessions.insert(session.session_id.clone(), session);
    state.apply_event(AgentEvent {
        session_id: "sess-card-stats".into(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::Thinking,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: render_now(),
        user_prompt: Some("✉ review fixture".into()),
        metadata: HashMap::from([(
            dot_agent_deck::inbox_prompt::DECK_MESSAGE_METADATA_KEY.to_string(),
            "1".into(),
        )]),
        pane_id: Some("pane-card-stats".into()),
        agent_id: Some("agent-card-stats".into()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    });
    let session = state.sessions.get("sess-card-stats").unwrap();
    let buffer = render_card_to_buffer(
        session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        80,
        CardDensityKind::Normal.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    let prompt = rendered.lines().find(|row| row.contains("Prmt:")).unwrap();
    assert!(
        prompt.contains("✉ review fixture"),
        "card prompt line must show the deck subject:\n{rendered}"
    );
    assert_eq!(
        session.last_user_prompt.as_deref(),
        Some("inspect the human fixture")
    );
    assert_eq!(session.first_prompts, ["inspect the human fixture"]);
    insta::assert_snapshot!(rendered);
}

/// Scenario: Refresh a card whose pending messages have been acknowledged. Its rendered inbox state must say delivered, using the same fixture as the desktop, and its pending envelope count must disappear.
#[spec("inbox/status/010")]
#[test]
fn status_010_card_uses_shared_delivered_word_after_ack() {
    let session = inbox_card_session(0, 0, true);
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Normal,
        0,
        render_now(),
        false,
        80,
        CardDensityKind::Normal.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    let words = inbox_display_words();
    assert!(
        rendered.contains(words["delivered"].as_str().unwrap()),
        "acknowledged inbox must say delivered, matching the desktop:\n{rendered}"
    );
    assert!(
        !rendered.contains("✉0"),
        "an empty inbox must not show a pending count:\n{rendered}"
    );
}

/// Scenario: Render an over-long directory in a narrow L1 card, then render a
/// multiline prompt in a 15-column card. Dir must use its full row and end in
/// an ellipsis, while the newline costs one cell and `abc def` fits without one.
#[spec("dashboard/pane/006")]
#[test]
fn pane_006_card_fields_and_full_width_ellipsized_dir() {
    let session = card_stats_session(
        "/home/dev/this-is-an-extremely-long-project-directory-name-that-needs-truncation",
    );
    let width = 50;
    let density = CardDensityKind::Normal;
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        width,
        density.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);

    for label in ["Dir:", "Last:", "Tools:", "Prmt:"] {
        assert!(
            rendered.contains(label),
            "card must retain the `{label}` field:\n{rendered}"
        );
    }
    let dir_row = rendered
        .lines()
        .find(|row| row.contains("Dir:"))
        .expect("rendered card must contain a Dir row");
    assert!(
        dir_row.ends_with("…│"),
        "Dir must use the full inner width and truncate with an ellipsis immediately before the right border:\n{rendered}"
    );

    insta::assert_snapshot!(rendered);

    let mut multiline_session = card_stats_session("/home/dev/api-svc");
    multiline_session.last_user_prompt = Some("abc\ndef".to_string());
    multiline_session.first_prompts = vec!["abc\ndef".to_string()];
    let multiline = buffer_to_text(&render_card_to_buffer(
        &multiline_session,
        Some("api-svc"),
        Some(1),
        CardDensityKind::Compact,
        0,
        render_now(),
        false,
        15,
        CardDensityKind::Compact.rendered_height(),
    ));
    assert!(
        multiline.contains("│Prmt: abc def│"),
        "a newline must be drawn and measured as one space, so the seven visible prompt cells fit without an ellipsis:\n{multiline}"
    );
}

/// Scenario: Render a comfortably wide live card and a wide placeholder card
/// in L1 buffers. Both must retain full Last/Tools counters in the bottom
/// border, with the live card snapshot proving they consume no content row.
#[spec("dashboard/card-stats/001")]
#[test]
fn card_stats_001_wide_card_places_full_stats_in_bottom_right_border() {
    let session = card_stats_session("/home/dev/api-svc");
    let width = 80;
    let density = CardDensityKind::Normal;
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        width,
        density.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    let rows: Vec<&str> = rendered.lines().collect();
    let bottom = rows.last().expect("card must have a bottom border");
    let inner = rows[1..rows.len() - 1].join("\n");

    assert!(
        bottom.contains(" Last: 1h  Tools: 14 "),
        "wide card bottom border must contain the full stats label:\n{rendered}"
    );
    let stats_column = bottom
        .find("Last: 1h")
        .expect("the full stats label was asserted above");
    assert!(
        stats_column > width as usize / 2,
        "stats label must be aligned to the right half of the bottom border:\n{rendered}"
    );
    assert!(
        !inner.contains("Last:") && !inner.contains("Tools:"),
        "stats must not consume a content row:\n{rendered}"
    );

    insta::assert_snapshot!(rendered);

    let placeholder = buffer_to_text(&placeholder_card(false));
    let placeholder_bottom = placeholder
        .lines()
        .last()
        .expect("placeholder card must have a bottom border");
    assert!(
        placeholder.contains("No agent"),
        "fixture must render the placeholder identity:\n{placeholder}"
    );
    assert!(
        placeholder_bottom.contains("Last:") && placeholder_bottom.contains("Tools: 0"),
        "placeholder cards must retain full Last/Tools counters in the bottom border:\n{placeholder}"
    );
}

/// Scenario: Reconnect a TUI to a daemon whose agent has been quiet for an hour: seed the card from the daemon's snapshot the way hydration does, then render it into an 80-column L1 buffer. The bottom border must read `Last: 1h`, not the `0s` a freshly minted placeholder shows. A snapshot from an older daemon that omits the instant, or one carrying an instant no timestamp can hold, still renders the placeholder's seconds-old readout.
#[spec("session/live/016")]
#[test]
fn live_016_reconnected_card_reads_how_long_the_agent_has_been_quiet() {
    // The real clock, not `render_now()`: hydration mints the placeholder card
    // with its own `Utc::now()`, which this test cannot inject. Issue #413: it is
    // read ONCE, and the snapshot's hour is counted back from it.
    let now = chrono::Utc::now();
    let quiet_for_an_hour = (now - chrono::Duration::hours(1)).timestamp_millis();
    let bottom_border_after_reconnect = |last_activity_ms: Option<i64>| {
        let snapshot = SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            startup_question: false,
            subagent_wait: None,
            status: SessionStatus::Idle,
            agent_type: Some(AgentType::ClaudeCode),
            active_tool: None,
            tool_count: 14,
            first_prompts: vec!["move the stats into the border".to_string()],
            last_user_prompt: Some("move the stats into the border".to_string()),
            live_target: None,
            last_activity_ms,
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: None,
            background_revision: None,
            input_held: None,
        };
        let mut state = AppState::default();
        state.register_pane("pane-reconnect".to_string());
        state.seed_hydrated_session(
            "pane-reconnect".to_string(),
            Some("/home/dev/api-svc".to_string()),
            Some(AgentType::ClaudeCode),
            Some("agent-reconnect".to_string()),
            Some(&snapshot),
        );
        let session = state
            .sessions
            .get("pane-pane-reconnect")
            .expect("hydration seeds the pane's card");
        let density = CardDensityKind::Normal;
        let rendered = buffer_to_text(&render_card_to_buffer(
            session,
            Some("api-svc"),
            Some(1),
            density,
            0,
            now,
            false,
            80,
            density.rendered_height(),
        ));
        rendered
            .lines()
            .last()
            .expect("card must have a bottom border")
            .to_string()
    };

    let bottom = bottom_border_after_reconnect(Some(quiet_for_an_hour));
    assert!(
        bottom.contains(" Last: 1h  Tools: 14 "),
        "a reconnected card must say how long the agent has been quiet, not reset to 0s:\n{bottom}"
    );

    for (case, last_activity_ms) in [
        ("an older daemon's snapshot without the instant", None),
        (
            "an instant outside what a timestamp can hold",
            Some(i64::MAX),
        ),
    ] {
        let bottom = bottom_border_after_reconnect(last_activity_ms);
        let elapsed = bottom
            .split(" Last: ")
            .nth(1)
            .and_then(|rest| rest.split("  Tools: ").next())
            .unwrap_or_else(|| panic!("{case}: the full stats label must render:\n{bottom}"));
        // The seconds form, not a pinned `0s`. The render itself reads no clock
        // (issue #413), and in the ordinary case the placeholder is minted after
        // `now` was read and clamps to `0s`. But the placeholder's instant comes
        // from hydration's own `Utc::now()`, which this test cannot inject, so a
        // backwards wall-clock step between the two reads would show as a few
        // seconds.
        assert!(
            elapsed.ends_with('s')
                && elapsed[..elapsed.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_digit()),
            "{case}: the card must keep the freshly minted placeholder's readout, got `{elapsed}`:\n{bottom}"
        );
    }
}

/// Scenario: Render a card at the narrowest realistic 20-column width. The
/// bottom-right stats title must use the `1h · 14 tools` fallback while both
/// bottom corner glyphs remain intact and no stats row appears in the content.
#[spec("dashboard/card-stats/002")]
#[test]
fn card_stats_002_narrow_card_degrades_label_without_overrunning_corners() {
    let session = card_stats_session("/home/dev/api-svc");
    let width = 20;
    let density = CardDensityKind::Compact;
    let buffer = render_card_to_buffer(
        &session,
        Some("api-svc"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        width,
        density.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    let rows: Vec<&str> = rendered.lines().collect();
    let bottom = rows.last().expect("card must have a bottom border");
    let inner = rows[1..rows.len() - 1].join("\n");

    assert!(
        bottom.starts_with('└') && bottom.ends_with('┘'),
        "narrow stats title must preserve both bottom corner glyphs:\n{rendered}"
    );
    assert!(
        bottom.contains(" 1h · 14 tools "),
        "18 usable columns must select the 15-column short stats form:\n{rendered}"
    );
    assert!(
        !inner.contains("Last:") && !inner.contains("Tools:"),
        "narrow stats must not fall back to a dedicated content row:\n{rendered}"
    );

    insta::assert_snapshot!(rendered);
}

/// Scenario: Render the same Normal-density fixture immediately below and
/// above the old 60-column inner-width breakpoint. Both real card renders must
/// expose the same field labels on the same rows.
#[spec("dashboard/card-stats/003")]
#[test]
fn card_stats_003_old_sixty_column_boundary_is_structurally_inert() {
    let session = card_stats_session("/home/dev/api-svc");
    let below_width = 61; // 59 inner columns
    let above_width = 63; // 61 inner columns
    let density = CardDensityKind::Normal;

    let render = |width| {
        buffer_to_text(&render_card_to_buffer(
            &session,
            Some("api-svc"),
            Some(1),
            density,
            0,
            render_now(),
            false,
            width,
            density.rendered_height(),
        ))
    };
    let below = render(below_width);
    let above = render(above_width);
    let labels = ["Dir:", "Prmt:", "Last:", "Tools:"];
    let label_rows = |rendered: &str| {
        labels
            .iter()
            .map(|label| {
                let row = rendered
                    .lines()
                    .position(|line| line.contains(label))
                    .unwrap_or_else(|| panic!("rendered card is missing `{label}`:\n{rendered}"));
                (*label, row)
            })
            .collect::<Vec<_>>()
    };
    let below_rows = label_rows(&below);
    let above_rows = label_rows(&above);

    assert_eq!(
        below_rows, above_rows,
        "field labels must retain the same row structure across the old 60-column boundary\nBELOW:\n{below}\nABOVE:\n{above}"
    );
}

/// Scenario: Pin both sides of the reference label's 9/15/21 transitions, then
/// sweep varied elapsed strings and tool counts across every relevant display
/// width. Every result must fit and equal the first, widest fitting form.
#[spec("dashboard/card-stats/004")]
#[test]
fn card_stats_004_label_ladder_transitions_at_display_width_boundaries() {
    let shortest = Some(" 2m · 14 ".to_string());
    let medium = Some(" 2m · 14 tools ".to_string());
    let full = Some(" Last: 2m  Tools: 14 ".to_string());

    for (lower, upper, wider) in [
        (8, 9, shortest.clone()),
        (14, 15, medium.clone()),
        (20, 21, full.clone()),
    ] {
        assert_ne!(
            card_stats_border_label(lower, "2m", 14),
            wider,
            "below the {lower}/{upper} transition boundary, width {lower} must not admit the wider form"
        );
        assert_eq!(
            card_stats_border_label(upper, "2m", 14),
            wider,
            "at the {lower}/{upper} transition boundary, width {upper} must admit the wider form"
        );
    }

    for usable_width in 0..=25 {
        let expected = match usable_width {
            0..=8 => None,
            9..=14 => Some(" 2m · 14 ".to_string()),
            15..=20 => Some(" 2m · 14 tools ".to_string()),
            _ => Some(" Last: 2m  Tools: 14 ".to_string()),
        };
        assert_eq!(
            card_stats_border_label(usable_width, "2m", 14),
            expected,
            "wrong degradation-ladder form at usable display width {usable_width}"
        );
    }

    for (last, tools) in [
        ("2m", 14),
        ("1h 5m", 1234),
        ("2m", 999_999),
        ("", 14),
        ("项目e\u{301}", 14),
    ] {
        let candidates = [
            format!(" Last: {last}  Tools: {tools} "),
            format!(" {last} · {tools} tools "),
            format!(" {last} · {tools} "),
        ];
        let max_candidate_width = candidates
            .iter()
            .map(|candidate| candidate.width())
            .max()
            .expect("the candidate list is non-empty");

        for usable_width in
            0..=u16::try_from(max_candidate_width + 2).expect("test labels fit in u16")
        {
            let actual = card_stats_border_label(usable_width, last, tools);
            if let Some(ref label) = actual {
                assert!(
                    label.width() <= usable_width as usize,
                    "selected form overruns width {usable_width} for last={last:?}, tools={tools}: {label:?}"
                );
            }
            let expected = candidates
                .iter()
                .find(|candidate| candidate.width() <= usable_width as usize)
                .cloned();
            assert_eq!(
                actual, expected,
                "selector must return the first (widest) fitting form at width {usable_width} for last={last:?}, tools={tools}"
            );
        }
    }
}

/// Color-aware sibling of [`buffer_to_text`]. `buffer_to_text` captures the
/// symbol layer ONLY, so it cannot detect a foreground/background color
/// change — exactly the kind of regression PRD #13 is about. This helper
/// run-length-encodes each row into `[fg/bg]"text"` segments so the snapshot
/// pins color: a cell painted with a hardcoded `White` shows up as `White`,
/// distinct from a palette-resolved `Black`. The fully-default terminal
/// background (Reset fg + Reset bg + whitespace) is dropped so the snapshots
/// stay focused on the styled glyphs rather than acres of empty margin.
fn buffer_to_color_text(buffer: &ratatui::buffer::Buffer) -> String {
    use std::fmt::Write as _;

    fn flush(line: &mut String, fg: Color, bg: Color, run: &str) {
        if run.trim().is_empty() && fg == Color::Reset && bg == Color::Reset {
            return;
        }
        let _ = write!(line, "[{fg:?}/{bg:?}]{run:?} ");
    }

    let area = buffer.area();
    let mut out = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        let mut run = String::new();
        let mut run_fg = buffer[(0, y)].fg;
        let mut run_bg = buffer[(0, y)].bg;
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            if cell.fg != run_fg || cell.bg != run_bg {
                flush(&mut line, run_fg, run_bg, &run);
                run.clear();
                run_fg = cell.fg;
                run_bg = cell.bg;
            }
            run.push_str(cell.symbol());
        }
        flush(&mut line, run_fg, run_bg, &run);
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Render the five PRD #13 overlay/prompt surfaces — stats bar, Quit and Stop
/// confirm dialogs, star prompt, config-generation prompt — into color-aware
/// buffers and return one `(label, buffer)` per surface. Both
/// `theme/contrast/001` and `theme/guard/001` drive these same seams; the
/// label is only used to point assertion failures at the offending surface.
fn overlay_buffers() -> Vec<(&'static str, ratatui::buffer::Buffer)> {
    // Representative status mix, 140 cells wide so the bar fits without
    // truncation (mirrors the prior contrast fixtures).
    let stats = DashboardStats {
        active: 6,
        working: 1,
        thinking: 1,
        waiting: 1,
        errors: 1,
        blocked: 0,
        awaiting: 0,
        idle: 1,
        compacting: 1,
        total_tools: 42,
    };
    vec![
        ("stats", render_stats_bar_to_buffer(&stats, 140, 1)),
        ("quit", render_quit_confirm_to_buffer(0, 80, 24)),
        ("stop", render_stop_confirm_to_buffer(0, 2, 80, 24)),
        ("star", render_star_prompt_to_buffer(80, 24)),
        ("config_gen", render_config_gen_prompt_to_buffer(0, 80, 24)),
    ]
}

/// Build a placeholder ("No agent") card fixture with a current activity time;
/// its compact Last/Tools counters use the same bottom-border path as live cards.
///
/// PRD #341 M4 made the selection accent mode-dependent, so the mode is passed
/// explicitly: `UiMode::Normal` — command mode, where the keyboard drives the deck
/// and the accent renders at full strength.
fn placeholder_card(selected: bool) -> ratatui::buffer::Buffer {
    let now = render_now();
    let placeholder = SessionState {
        reporting_agent: None,
        session_id: String::new(),
        agent_type: AgentType::None,
        cwd: None,
        status: SessionStatus::Idle,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: None,
        agent_id: None,
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let width: u16 = 40;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    render_card_for_mode_to_buffer(
        &placeholder,
        None,
        None,
        density,
        0,
        render_now(),
        selected,
        UiMode::Normal,
        width,
        height,
    )
}

/// Scenario: Render the five dot-agent-deck overlay/prompt surfaces — the stats
/// bar, the Quit and Stop confirm dialogs, the star prompt, and the
/// config-generation prompt — into color-aware buffers and assert that NO cell
/// carries an absolute `Color::Rgb(..)` foreground or background. Under the
/// PRD #13 terminal-relative model every overlay must paint its canvas with
/// `Color::Reset` (inheriting the terminal's own background) and use only
/// `Reset` / named-ANSI foregrounds, so any `Rgb` token in the color dump is a
/// reference-frame violation. A regression that reintroduced an absolute fill
/// (e.g. `bg(Color::Rgb(..))`) would surface as an `Rgb` token and fail here.
#[spec("theme/contrast/001")]
#[test]
fn contrast_001_overlays_reference_frame() {
    for (label, buf) in overlay_buffers() {
        let dump = buffer_to_color_text(&buf);
        assert!(
            !dump.contains("Rgb"),
            "overlay `{label}` emits an absolute Color::Rgb(..) — \
             terminal-relative surfaces must use Reset/ANSI only:\n{dump}"
        );
    }
}

/// Scenario: Render the five overlay seams plus a session card in both the
/// unselected and SELECTED states, in **command mode** (`UiMode::Normal`, where
/// the keyboard drives the deck), then assert two terminal-relative
/// properties. (a) NO rendered cell across any surface has a `Color::Rgb(..)`
/// background — backgrounds must be `Color::Reset` so the terminal's own
/// background shows through. (b) Selection is cued by a `▸ ` title prefix, a
/// border in the terminal's own foreground (`Color::Reset`), and a THICKER glyph
/// (`┃` where an unselected card draws `│`) — never an absolute background tint
/// and never a DIM. A regression that filled any surface with an absolute
/// background, or that let the selected border fall back to a fixed White/Black
/// or a low-contrast status colour, would fail one of these assertions (issue
/// #442).
#[spec("theme/guard/001")]
#[test]
fn guard_001_no_absolute_backgrounds() {
    // (a) No Color::Rgb(..) BACKGROUND on any cheaply-seamable surface. The
    //     color dump renders each cell as `[fg/bg]"text"`, so an Rgb background
    //     shows up as the `/Rgb(` token (Rgb in the bg position after the `/`).
    let unselected = placeholder_card(false);
    let selected = placeholder_card(true);
    let mut surfaces = overlay_buffers();
    surfaces.push(("card", unselected.clone()));
    surfaces.push(("card_selected", selected.clone()));
    for (label, buf) in &surfaces {
        let dump = buffer_to_color_text(buf);
        assert!(
            !dump.contains("/Rgb"),
            "surface `{label}` paints an absolute Color::Rgb(..) background — \
             backgrounds must be Color::Reset:\n{dump}"
        );
    }

    // (b) Selection is signalled by a `▸ ` title prefix, the terminal's own
    //     foreground on the border, and a THICKER glyph — all terminal-relative
    //     cues, NOT an absolute background fill. Read the left-border cell (at a
    //     mid-height row) of each card: the selected one must DIFFER from the
    //     unselected one, must be `Color::Reset` (which contrasts on any theme,
    //     unlike a fixed White/Black or a low-contrast status colour), must not
    //     be DIM, and must thicken. Issue #442; `mode/deck/001` owns the
    //     command-vs-PaneInput emphasis recipe.
    let border_cell = |buf: &ratatui::buffer::Buffer| {
        let y = buf.area().height / 2;
        let cell = &buf[(0, y)];
        (cell.fg, cell.modifier, cell.symbol().to_string())
    };
    let (unsel_fg, unsel_mod, unsel_sym) = border_cell(&unselected);
    let (sel_fg, sel_mod, sel_sym) = border_cell(&selected);
    assert_ne!(
        (sel_fg, sel_mod, sel_sym.clone()),
        (unsel_fg, unsel_mod, unsel_sym.clone()),
        "selected card border must differ from the unselected card border"
    );
    assert_eq!(
        sel_fg,
        Color::Reset,
        "the selected card's border must be the terminal's own foreground, so it \
         contrasts on light and dark alike — not an absolute tint, not a \
         low-contrast status colour (issue #442), got {sel_fg:?}"
    );
    assert!(
        !sel_mod.contains(Modifier::DIM),
        "the selected card's border must not be DIM, got {sel_mod:?}"
    );
    assert_eq!(
        (unsel_sym.as_str(), sel_sym.as_str()),
        ("│", "┃"),
        "selection must also thicken the border: unselected `│`, selected `┃`"
    );

    // The `▸ ` selection prefix appears only on the selected card's title row.
    assert!(
        buffer_to_text(&selected).contains('▸'),
        "selected card must carry the `▸ ` selection prefix in its title"
    );
    assert!(
        !buffer_to_text(&unselected).contains('▸'),
        "unselected card must NOT carry the `▸ ` selection prefix"
    );
}

/// Scenario: Read `src/app/ui.rs` from disk and assert it contains none of the
/// forbidden absolute-background patterns — `bg(Color::Rgb`,
/// `bg(palette.terminal_bg)`, `bg(palette.selected_bg)`, `bg(palette.tab_bar_bg)`.
/// This source lint guards the `render_frame` canvas/tab-bar fills, which paint
/// the whole window and aren't cheaply reachable through a render seam. Under
/// the PRD #13 terminal-relative model none of these absolute fills may remain.
/// Reintroducing any of the four patterns in `src/app/ui.rs` would fail this lint.
#[spec("theme/guard/002")]
#[test]
fn guard_002_no_absolute_bg_in_source() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app/ui.rs");
    let src = std::fs::read_to_string(path).expect("src/app/ui.rs should be readable");
    for forbidden in [
        "bg(Color::Rgb",
        "bg(palette.terminal_bg)",
        "bg(palette.selected_bg)",
        "bg(palette.tab_bar_bg)",
    ] {
        assert!(
            !src.contains(forbidden),
            "src/app/ui.rs still contains forbidden absolute-background pattern `{forbidden}` — \
             terminal-relative surfaces must use Color::Reset / Modifier::REVERSED"
        );
    }
}

/// Scenario: Render a single dashboard card for a live `AgentType::Pi` session
/// with NO display name (so the card title falls back to the
/// `<agent-type> · <session-id>` form) into a `TestBackend` buffer, then assert
/// the rendered card surface shows the Pi agent-type identity ("Pi") in its
/// title — proving a plain `pi` pane (`command = "pi"`) is rendered as a
/// first-class agent, not "No agent". The fixture's cwd basename and session id
/// carry no capital-`Pi`, so the only way "Pi ·" reaches the grid is via the
/// agent-type Display; the card must NOT show ClaudeCode / OpenCode / No agent.
#[spec("dashboard/pane/007")]
#[test]
fn pane_007_pi_card_shows_pi_identity() {
    // PRD #201 M2.2 (test-plan row 2): a Pi pane's card renders the Pi identity.
    // The `AgentType` Display impl prints "Pi" and `render_session_card`'s
    // no-display-name branch titles the card `<agent_type> · <id>`. The cwd
    // basename (`workspace`) and session id (`orch-01`) deliberately contain no
    // capital `Pi`, so the assertion pins the agent-type identity specifically
    // rather than an incidental substring.
    //
    // PRD #201 (Design Decision #8 reversed): the Pi surface ships visible by
    // default — it is NOT gated behind the experimental flag — so this test
    // touches no flag and expects the Pi identity to render unconditionally.
    //
    // Activity at the render instant keeps the compact bottom-border elapsed
    // value small; this identity test does not assert its exact value.
    let now = render_now();
    let session = SessionState {
        reporting_agent: None,
        session_id: "orch-01".to_string(),
        agent_type: AgentType::Pi,
        cwd: Some("/home/dev/workspace".to_string()),
        status: SessionStatus::Thinking,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: Some("orchestrate the release".to_string()),
        first_prompts: vec!["orchestrate the release".to_string()],
        pane_id: Some("pi-pane-1".to_string()),
        agent_id: Some("1".to_string()),
        // No friendly name → the title uses the `<agent_type> · <id>` form,
        // which is where the Pi identity surfaces.
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let buffer = render_card_to_buffer(
        &session,
        None, // no display name
        Some(1),
        density,
        0,            // animation tick
        render_now(), // render instant
        false,        // not selected
        width,
        height,
    );
    let text = buffer_to_text(&buffer);

    // The Pi agent-type identity surfaces in the card title (`Pi · orch-01`).
    assert!(
        text.contains("Pi · orch-01"),
        "a Pi pane's card title must show the Pi agent-type identity \
         (`Pi · orch-01`):\n{text}"
    );
    // ...and it must be Pi specifically — not another agent type or the
    // placeholder.
    for other in ["ClaudeCode", "OpenCode", "No agent"] {
        assert!(
            !text.contains(other),
            "a Pi pane's card must not show `{other}`:\n{text}"
        );
    }
}

/// Scenario: Render a live Codex session and friendly-named agent cards into color-aware buffers, retaining their agent badges. An Antigravity card must show the exact `Antigravity` badge in a uniform colour distinct from every existing agent and the unidentified placeholder.
#[spec("dashboard/pane/008")]
#[test]
fn pane_008_codex_card_shows_colored_identity_badge() {
    // This fixture feeds *both* snapshots below — the immediate one, and
    // `pane_008_named_agent_badges` via `session.clone()` in the loop further
    // down. Issue #413: both render at `render_now()`, the fixture's own
    // instant, so both read `Last: 0s` however much time the first snapshot's
    // assertions spend before the second renders.
    let now = render_now();
    let session = SessionState {
        reporting_agent: None,
        session_id: "wrapped-01".to_string(),
        agent_type: AgentType::Codex,
        cwd: Some("/home/dev/workspace".to_string()),
        status: SessionStatus::Thinking,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: Some("inspect the repository".to_string()),
        first_prompts: vec!["inspect the repository".to_string()],
        pane_id: Some("codex-pane-1".to_string()),
        agent_id: Some("1".to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let buffer = render_card_to_buffer(
        &session,
        None,
        Some(1),
        density,
        0,
        render_now(),
        false,
        width,
        height,
    );
    let text = buffer_to_text(&buffer);
    assert!(
        text.contains("Codex"),
        "a wrapped Codex pane must render the Codex identity:\n{text}"
    );

    let expected = dot_agent_deck::agent_registry::spec(&AgentType::Codex).badge_color;
    let mut colored_label_found = false;
    for y in 0..buffer.area().height {
        for x in 0..=buffer.area().width.saturating_sub(5) {
            let symbols: String = (x..x + 5).map(|cx| buffer[(cx, y)].symbol()).collect();
            if symbols == "Codex" {
                colored_label_found |= (x..x + 5).all(|cx| buffer[(cx, y)].fg == expected);
            }
        }
    }
    assert!(
        colored_label_found,
        "the rendered Codex identity must use registry badge color {expected:?}:\n{}",
        buffer_to_color_text(&buffer)
    );

    insta::assert_snapshot!(buffer_to_color_text(&buffer));

    let mut named_badges = String::new();
    for (agent_type, friendly_name) in [
        (AgentType::ClaudeCode, "friendly-claude"),
        (AgentType::OpenCode, "friendly-opencode"),
        (AgentType::Pi, "friendly-pi"),
        (AgentType::Codex, "friendly-codex"),
    ] {
        let mut named = session.clone();
        named.agent_type = agent_type.clone();
        named.display_name = Some(friendly_name.to_string());
        let named_buffer = render_card_to_buffer(
            &named,
            Some(friendly_name),
            Some(1),
            density,
            0,
            render_now(),
            false,
            width,
            height,
        );
        let label = dot_agent_deck::agent_registry::spec(&agent_type).label;
        let expected_color = dot_agent_deck::agent_registry::spec(&agent_type).badge_color;
        let text = buffer_to_text(&named_buffer);
        assert!(
            text.contains(label),
            "a named {agent_type:?} card must retain its registry agent-type badge alongside {friendly_name:?}:\n{text}"
        );
        let colored = (0..named_buffer.area().height).any(|y| {
            (0..=named_buffer
                .area()
                .width
                .saturating_sub(label.chars().count() as u16))
                .any(|x| {
                    let symbols: String = (x..x + label.chars().count() as u16)
                        .map(|cx| named_buffer[(cx, y)].symbol())
                        .collect();
                    symbols == label
                        && (x..x + label.chars().count() as u16)
                            .all(|cx| named_buffer[(cx, y)].fg == expected_color)
                })
        });
        assert!(
            colored,
            "the named {agent_type:?} card's `{label}` badge must use registry color {expected_color:?}:\n{}",
            buffer_to_color_text(&named_buffer)
        );
        named_badges.push_str(&format!(
            "== {agent_type:?} / {friendly_name} ==\n{}",
            buffer_to_color_text(&named_buffer)
        ));
    }
    insta::assert_snapshot!("pane_008_named_agent_badges", named_badges);

    let mut antigravity = session.clone();
    antigravity.agent_type = AgentType::Antigravity;
    antigravity.display_name = Some("friendly-agy".to_string());
    let antigravity_buffer = render_card_to_buffer(
        &antigravity,
        Some("friendly-agy"),
        Some(1),
        density,
        0,
        now,
        false,
        width,
        height,
    );
    let text = buffer_to_text(&antigravity_buffer);
    assert!(
        text.contains("friendly-agy") && text.contains("Antigravity"),
        "a named Antigravity card must show its friendly name and Antigravity badge:\n{text}"
    );
    let label_width = "Antigravity".len() as u16;
    let badge_start = (0..antigravity_buffer.area().height)
        .find_map(|y| {
            (0..=width.saturating_sub(label_width))
                .find(|&x| {
                    (x..x + label_width)
                        .map(|cx| antigravity_buffer[(cx, y)].symbol())
                        .collect::<String>()
                        == "Antigravity"
                })
                .map(|x| (x, y))
        })
        .expect("the Antigravity badge is rendered whole");
    let (badge_x, badge_y) = badge_start;
    let badge_colour = antigravity_buffer[badge_start].fg;
    assert!(
        (badge_x..badge_x + label_width)
            .all(|x| antigravity_buffer[(x, badge_y)].fg == badge_colour),
        "every Antigravity badge cell must use the same colour:\n{}",
        buffer_to_color_text(&antigravity_buffer)
    );
    for existing in [
        AgentType::ClaudeCode,
        AgentType::OpenCode,
        AgentType::Pi,
        AgentType::Codex,
        AgentType::None,
    ] {
        let mut control = session.clone();
        control.agent_type = existing.clone();
        let control_buffer = render_card_to_buffer(
            &control,
            None,
            Some(1),
            density,
            0,
            now,
            false,
            width,
            height,
        );
        let label = dot_agent_deck::agent_registry::spec(&existing).label;
        let label_width = label.len() as u16;
        let control_colour = (0..height).find_map(|y| {
            (0..=width.saturating_sub(label_width)).find_map(|x| {
                let text: String = (x..x + label_width)
                    .map(|cx| control_buffer[(cx, y)].symbol())
                    .collect();
                (text == label).then_some(control_buffer[(x, y)].fg)
            })
        });
        assert_ne!(
            Some(badge_colour),
            control_colour,
            "the rendered Antigravity badge must have its own colour, distinct from {existing:?}:\n{}",
            buffer_to_color_text(&antigravity_buffer)
        );
        assert!(
            control_colour.is_some(),
            "the {existing:?} control badge must be rendered"
        );
    }
}

/// Scenario: Aggregate a busy mixed deck (14 Claude Code + 8 Codex sessions) and
/// render its stats bar at 60 columns — the width the bar actually gets, since it
/// draws into the last row of the left dashboard column whenever panes are open.
/// The bar must spend that width on the status counts and the `tools` total, with
/// no per-agent-type breakdown: the breakdown used to consume ~30 columns here and
/// silently clip the `tools` total off the right edge. A second render with a
/// waiting agent must call that status "needs input" in the visible bar.
#[spec("dashboard/stats/001")]
#[test]
fn stats_001_narrow_bar_keeps_tools_total_and_omits_agent_breakdown() {
    let mut state = AppState::default();
    let panes = std::iter::repeat_n(AgentType::ClaudeCode, 14)
        .chain(std::iter::repeat_n(AgentType::Codex, 8))
        .enumerate();
    for (i, agent_type) in panes {
        let pane_id = format!("pane-{i:02}");
        state.register_pane(pane_id.clone());
        state.apply_event(AgentEvent {
            session_id: format!("mixed-{i:02}"),
            agent_type,
            event_type: EventType::SessionStart,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: Some(pane_id.clone()),
            agent_id: Some(format!("agent-{pane_id}")),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
    }

    let stats = state.aggregate_stats();
    assert_eq!(
        stats.active, 22,
        "all 22 mixed-agent sessions count as active"
    );

    let buffer = render_stats_bar_to_buffer(&stats, 60, 1);
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("22 active") && rendered.contains("tools"),
        "a narrow stats bar must still fit the active count AND the tools total:\n{rendered}"
    );
    assert!(
        !rendered.contains("ClaudeCode") && !rendered.contains("Codex"),
        "the stats bar must not spend its width on a per-agent-type breakdown \
         (every card already carries a registry-colored type badge):\n{rendered}"
    );

    let waiting_stats = DashboardStats {
        active: 1,
        waiting: 1,
        ..DashboardStats::default()
    };
    let waiting_bar = buffer_to_text(&render_stats_bar_to_buffer(&waiting_stats, 80, 1));
    assert!(
        waiting_bar.contains("1 needs input"),
        "waiting agent must be labeled like its card in the stats bar:\n{waiting_bar}"
    );
}

/// Scenario: Apply otherwise-identical live and history-only Codex session
/// events, then render their cards together through the dashboard `TestBackend`
/// seam. The history-only card must show a history marker and dim its numeric
/// input shortcut, while the live card keeps the normal writable affordance.
#[spec("dashboard/pane/009")]
#[test]
fn pane_009_history_only_card_marks_and_dims_input_affordance() {
    let session_from_event = |session_id: &str, pane_id: &str, writable: &str| {
        let event: AgentEvent = serde_json::from_value(serde_json::json!({
            "session_id": session_id,
            "agent_type": "codex",
            "event_type": "session_start",
            "timestamp": "2026-07-15T12:00:00Z",
            "pane_id": pane_id,
            "cwd": "/home/dev/workspace",
            "live_target": {
                "kind": if writable == "live" { "pty" } else { "process" },
                "writable": writable,
            }
        }))
        .expect("deserialize AgentEvent fixture");
        let mut state = AppState::default();
        state.apply_event(event);
        state
            .sessions
            .remove(session_id)
            .expect("SessionStart must create a dashboard session")
    };

    let live = session_from_event("live-01", "live-pane", "live");
    let history = session_from_event("resume-01", "resume-pane", "history-only");
    let width = 80;
    let density = CardDensityKind::Normal;
    let card_height = density.rendered_height();
    let buffer = render_dashboard_cards_to_buffer(
        &[(&live, None), (&history, None)],
        None,
        density,
        0,
        render_now(),
        width,
    );
    let text = buffer_to_text(&buffer);
    let lines: Vec<&str> = text.lines().collect();
    let live_card = lines[..card_height as usize].join("\n").to_lowercase();
    let history_card = lines[card_height as usize..].join("\n").to_lowercase();
    let live_shortcut_dimmed = buffer[(2, 0)].modifier.contains(Modifier::DIM);
    let history_shortcut_dimmed = buffer[(2, card_height)].modifier.contains(Modifier::DIM);

    insta::assert_snapshot!(
        format!(
            "live_has_history_marker: {}\nhistory_has_history_marker: {}\nlive_shortcut_dimmed: {live_shortcut_dimmed}\nhistory_shortcut_dimmed: {history_shortcut_dimmed}",
            live_card.contains("history"),
            history_card.contains("history"),
        ),
        @r"
    live_has_history_marker: false
    history_has_history_marker: true
    live_shortcut_dimmed: false
    history_shortcut_dimmed: true"
    );
}

// ---------------------------------------------------------------------------
// PRD #155 — centralized color palette (Option A). Border encodes STATUS in
// BOTH deck cards and embedded panes; the dedicated `selected` (`Color::Reset`
// since issue #442) and `focused` (Cyan) accent roles never reuse a status
// color. These tests read
// the resolved border color out of the rendered buffer (the observable
// end-state) so they survive the palette module's exact API — except
// `theme/guard/003`, which is a deliberate source lint.
// ---------------------------------------------------------------------------

/// Build a live (non-placeholder) session fixture carrying `status`. Used to
/// drive the deck-card border through `render_card_to_buffer` for every status
/// role. Its current activity time keeps the compact border value small; these
/// tests inspect only the border color, never the body.
fn palette_session(status: SessionStatus) -> SessionState {
    let now = render_now();
    SessionState {
        reporting_agent: None,
        session_id: "sess-palette".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some("/home/dev/example-project".to_string()),
        status,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: Some("do the thing".to_string()),
        first_prompts: vec!["do the thing".to_string()],
        pane_id: Some("pane-1".to_string()),
        agent_id: Some("1".to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    }
}

/// Scenario: Render a credits-depleted Blocked card and blocked stats bar,
/// checking the badge, reason, and error colour. At every density, a full
/// Blocked card keeps its credit reason and newest tool line visible. An
/// Orphaned+Blocked card keeps both status rows, its newest tool line, and the
/// `Prmt:` label on the first visible prompt at every density.
#[spec("status/badge/002")]
#[test]
fn status_badge_002_blocked_card_snapshot() {
    let mut session = palette_session(SessionStatus::Blocked);
    session.blocked = Some(BlockedReason {
        kind: BlockedKind::CreditsDepleted,
        detected_at_ms: render_now().timestamp_millis(),
        detail: Some("structured provider error: credits depleted".to_string()),
        resets_at_ms: None,
    });
    let density = CardDensityKind::Normal;
    let buffer = render_card_to_buffer(
        &session,
        Some("quota-worker"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        80,
        density.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("Blocked"),
        "missing Blocked badge:\n{rendered}"
    );
    assert!(
        rendered.contains("Credits"),
        "missing credits reason:\n{rendered}"
    );
    assert_eq!(border_style_at_mid(&buffer).0, Color::Red);
    insta::assert_snapshot!(rendered);

    let stats = DashboardStats {
        blocked: 1,
        ..DashboardStats::default()
    };
    let stats_buffer = render_stats_bar_to_buffer(&stats, 80, 1);
    let stats_text = buffer_to_text(&stats_buffer);
    let blocked_byte = stats_text
        .find("1 blocked")
        .unwrap_or_else(|| panic!("missing blocked stats segment:\n{stats_text}"));
    let blocked_x = stats_text[..blocked_byte].chars().count() as u16;
    for x in blocked_x..blocked_x + "1 blocked".len() as u16 {
        assert_eq!(
            stats_buffer[(x, 0)].fg,
            Color::Red,
            "blocked stats segment must use the error colour:\n{}",
            buffer_to_color_text(&stats_buffer)
        );
    }

    let mut full = filled_session();
    for density in [
        CardDensityKind::Normal,
        CardDensityKind::Spacious,
        CardDensityKind::Compact,
    ] {
        let render = |session: &SessionState| {
            buffer_to_text(&render_card_to_buffer(
                session,
                Some("quota-worker"),
                Some(1),
                density,
                0,
                render_now(),
                false,
                80,
                density.rendered_height(),
            ))
        };
        let control = render(&full);
        assert!(
            control.contains("Bash — cargo test"),
            "control card lost its last tool line at {density:?}:\n{control}"
        );
        full.status = SessionStatus::Blocked;
        full.blocked = session.blocked.clone();
        let blocked = render(&full);
        assert!(
            blocked.contains("Credits"),
            "Blocked card lost its reason at {density:?}:\n{blocked}"
        );
        if density != CardDensityKind::Compact {
            for tool in ["Read — src/main.rs", "Edit — src/ui.rs"] {
                assert!(
                    blocked.contains(tool),
                    "Blocked card clipped a tool line at {density:?}:\n{blocked}"
                );
            }
        }
        assert!(
            blocked.contains("Bash — cargo test"),
            "Blocked card clipped its last tool line at {density:?}:\n{blocked}"
        );

        full.orchestration_orphaned = true;
        let orphaned_blocked = render(&full);
        for status in ["Orphaned — delegation unavailable", "Credits"] {
            assert!(
                orphaned_blocked.contains(status),
                "Orphaned+Blocked card lost {status} at {density:?}:\n{orphaned_blocked}"
            );
        }
        assert!(
            orphaned_blocked.contains("Bash — cargo test"),
            "Orphaned+Blocked card clipped its newest tool at {density:?}:\n{orphaned_blocked}"
        );
        let first_visible_prompt = orphaned_blocked.lines().find(|row| {
            ["first prompt", "second prompt", "third prompt"]
                .iter()
                .any(|prompt| row.contains(prompt))
        });
        if density == CardDensityKind::Spacious {
            assert!(
                orphaned_blocked.contains("second prompt")
                    && orphaned_blocked.contains("third prompt"),
                "Spacious Orphaned+Blocked card must retain its two newest prompts:\n{orphaned_blocked}"
            );
        }
        if let Some(row) = first_visible_prompt {
            assert!(
                row.contains("Prmt: "),
                "first visible prompt lost its Prmt: label at {density:?}:\n{orphaned_blocked}"
            );
        }
        full.orchestration_orphaned = false;
        full.status = SessionStatus::Working;
        full.blocked = None;
    }
}

/// Scenario: Render a Blocked card whose provider supplies a reset two hours
/// and ten minutes after the fixed render clock. The card tells the user when
/// the usage limit resets, and a reset at either extreme of the range still
/// renders the reason, with no countdown.
#[spec("status/badge/003")]
#[test]
fn status_badge_003_blocked_card_shows_reset() {
    let mut session = palette_session(SessionStatus::Blocked);
    session.blocked = Some(BlockedReason {
        kind: BlockedKind::UsageLimit,
        detected_at_ms: render_now().timestamp_millis(),
        detail: None,
        resets_at_ms: Some(
            (render_now() + chrono::Duration::hours(2) + chrono::Duration::minutes(10))
                .timestamp_millis(),
        ),
    });
    let density = CardDensityKind::Normal;
    let buffer = render_card_to_buffer(
        &session,
        Some("quota-worker"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        80,
        density.rendered_height(),
    );
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("resets in 2h 10m"),
        "the blocked card omitted its provider reset:\n{rendered}"
    );

    // A reset no provider could have sent — the extremes a malformed snapshot
    // can carry — still renders the card, with the reason and no countdown.
    for extreme in [i64::MIN, i64::MAX] {
        session.blocked.as_mut().unwrap().resets_at_ms = Some(extreme);
        let buffer = render_card_to_buffer(
            &session,
            Some("quota-worker"),
            Some(1),
            density,
            0,
            render_now(),
            false,
            80,
            density.rendered_height(),
        );
        let rendered = buffer_to_text(&buffer);
        assert!(
            rendered.contains("Usage limit") && !rendered.contains("resets in"),
            "reset {extreme} must render the reason without a countdown:\n{rendered}"
        );
    }
}

/// Read the `(fg, modifier)` of a card/pane's left border at a mid-height row.
/// The `Borders::ALL` block paints the left edge (`│`, x=0) with the resolved
/// border style for every inner row, so a mid-height cell is the border color
/// regardless of title/content layout (same seam as `guard_001`).
fn border_style_at_mid(buffer: &ratatui::buffer::Buffer) -> (Color, Modifier) {
    let y = buffer.area().height / 2;
    let cell = &buffer[(0, y)];
    (cell.fg, cell.modifier)
}

/// Render a single deck card for a live agent in `status` (not selected, not
/// focused) and return its resolved border `(fg, modifier)`. The 80-cell width
/// leaves the border title ample room; height comes from the density tier so
/// geometry tracks the production layout module.
fn card_border_at_mid(status: SessionStatus) -> (Color, Modifier) {
    let session = palette_session(status);
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let buffer = render_card_to_buffer(
        &session,
        Some("example-agent"),
        Some(1),
        density,
        0,            // animation tick
        render_now(), // render instant
        false,        // not selected
        width,
        height,
    );
    border_style_at_mid(&buffer)
}

/// Render an embedded pane (`TerminalWidget`) and return its resolved border
/// `(fg, modifier)`. The outer 22×6 area gives a 20×4 inner area; the vt100
/// screen is sized to match so the 1:1 render contract holds (no size-mismatch
/// fallback). `status` is both carried in the pane title and threaded into the
/// widget via `TerminalWidget::with_status`, so the border resolves through the
/// centralized palette.
///
/// PRD #155 Option A: when the pane is neither selected nor focused, its border
/// encodes STATUS — the SAME role the deck card uses (`src/app/terminal_widget.rs`
/// resolves it from the centralized [`palette`]). With `status = None` the
/// widget keeps the legacy focus-only border (focused → Cyan, else dimmed).
///
/// Issue #88 follow-up: `input_active` is the `UiMode::PaneInput` bit. The Cyan
/// `focused` accent now requires it, so `focused=true, input_active=false`
/// (command mode) falls through to the status role and thickens the border
/// instead — read the glyph with [`border_glyph_at_mid`] to see that.
fn render_pane_border_buffer(
    status: Option<SessionStatus>,
    focused: bool,
    input_active: bool,
) -> ratatui::buffer::Buffer {
    let area = Rect {
        x: 0,
        y: 0,
        width: 22,
        height: 6,
    };
    // Inner area is 20×4; size the screen to match (no contract fallback).
    let parser = dot_agent_deck::vt_grid::parser(4, 20, 0);
    let parser = Arc::new(Mutex::new(parser));
    let title = match &status {
        Some(s) => format!("{s:?}"),
        None => "pane".to_string(),
    };
    let mut widget = TerminalWidget::new(parser, title, focused).with_input_active(input_active);
    if let Some(s) = status {
        widget = widget.with_status(s);
    }
    let mut buf = ratatui::buffer::Buffer::empty(area);
    widget.render(area, &mut buf);
    buf
}

/// Resolved `(fg, modifier)` of an embedded pane's border. See
/// [`render_pane_border_buffer`] for the fixture geometry.
fn pane_border_at_mid(
    status: Option<SessionStatus>,
    focused: bool,
    input_active: bool,
) -> (Color, Modifier) {
    border_style_at_mid(&render_pane_border_buffer(status, focused, input_active))
}

/// The border GLYPH at the same mid-height left-edge cell `border_style_at_mid`
/// samples. `BorderType::Plain` paints `│` there and `BorderType::Thick` paints
/// `┃`, so this is how a test tells the two border weights apart — the channel
/// that carries focus once colour is reserved for liveness (issue #88 follow-up).
fn border_glyph_at_mid(buffer: &ratatui::buffer::Buffer) -> String {
    let y = buffer.area().height / 2;
    buffer[(0, y)].symbol().to_string()
}

/// The seven status values in the centralized palette and the named-ANSI color each
/// must resolve to (PRD #155 locked plan): working=Green, thinking=Blue,
/// compacting=Blue (shares the thinking role), waiting=Magenta, error and
/// blocked=Red, idle=DarkGray. The single source of truth shared by the deck-card (T1) and
/// embedded-pane (T2) assertions.
///
/// Waiting left Yellow in issue #579: yellow measured 1.70:1 against a white
/// terminal background (1.07:1 when a terminal renders the badge's BOLD as the
/// bright variant), far under WCAG AA. Magenta was free — issue #442 had already
/// retired it as the selection accent — and is the only unclaimed slot that
/// clears AA on a light *and* a dark terminal. `theme/contrast/002` asserts the
/// ratios; these tests keep asserting identity, which is what makes the two
/// complementary rather than redundant.
fn status_role_colors() -> [(SessionStatus, Color); 7] {
    [
        (SessionStatus::Working, Color::Green),
        (SessionStatus::Thinking, Color::Blue),
        // Compacting is thinking-adjacent and shares the thinking/Blue role
        // (`palette::status_color` maps Compacting -> Blue) rather than
        // introducing a sixth status color — so it must render Blue in both the
        // deck card and the embedded pane, never an accent (Magenta/Cyan).
        (SessionStatus::Compacting, Color::Blue),
        (SessionStatus::WaitingForInput, Color::Magenta),
        (SessionStatus::Error, Color::Red),
        (SessionStatus::Blocked, Color::Red),
        (SessionStatus::Idle, Color::DarkGray),
    ]
}

/// Scenario: Render a deck card for each of the seven agent statuses
/// (working/thinking/compacting/waiting/error/blocked/idle), none selected or focused,
/// and assert the card's border color is the matching centralized status role —
/// working=Green, thinking=Blue, compacting=Blue (it shares the thinking role),
/// waiting=Magenta, error/blocked=Red, idle=DarkGray. Also assert each status border is a
/// status role and never an accent role (Reset=selected, Cyan=focused), so a
/// status can never collide with selection/focus. This pins PRD #155 Option A:
/// the deck-card border encodes status via the centralized palette roles.
#[spec("theme/palette/001")]
#[test]
fn palette_001_deck_card_border_is_status_role() {
    for (status, role) in status_role_colors() {
        let (fg, _modifier) = card_border_at_mid(status.clone());
        assert_eq!(
            fg, role,
            "deck card border for {status:?} must use the centralized status role color \
             {role:?}, got {fg:?}"
        );
        // A status role must never collide with an accent role: `Color::Reset`
        // (the terminal's own foreground) is `selected` since issue #442, Cyan
        // is `focused` (PRD #155 criterion #3). This catches a status (notably
        // Compacting) drifting onto an accent color.
        assert_ne!(
            fg,
            Color::Reset,
            "status {status:?} border must not reuse the `selected` accent (Color::Reset)"
        );
        assert_ne!(
            fg,
            Color::Cyan,
            "status {status:?} border must not reuse the `focused` accent (Cyan)"
        );
    }
}

/// Scenario: For each of the seven agent statuses
/// (working/thinking/compacting/waiting/error/blocked/idle), render the deck card AND an
/// embedded pane (neither selected nor focused) and assert the pane's border
/// color is the SAME as the deck card's for that status — and that both equal the
/// palette status role color. This is the consistency criterion: a given state
/// looks identical as a deck card and as an embedded pane, including compacting,
/// which shares the thinking/Blue role.
#[spec("theme/palette/002")]
#[test]
fn palette_002_pane_border_matches_deck_status_color() {
    for (status, role) in status_role_colors() {
        let card_fg = card_border_at_mid(status.clone()).0;
        let pane_fg = pane_border_at_mid(Some(status.clone()), false, true).0;
        assert_eq!(
            pane_fg, card_fg,
            "embedded pane border for {status:?} must match the deck card's status color \
             (deck={card_fg:?}, pane={pane_fg:?})"
        );
        assert_eq!(
            card_fg, role,
            "the shared status color for {status:?} must be the {role:?} palette role"
        );
    }
}

/// Scenario: Render a SELECTED deck card in **command mode** (`UiMode::Normal`)
/// for a Working agent and assert its border is the terminal's own foreground
/// (`Color::Reset`) rather than the working-status Green, carried together with
/// a thick `┃` glyph, `Modifier::BOLD` and the `▸ ` title marker — three cues,
/// none of which can be dimmed or camouflaged away. Also assert the border is
/// neither the waiting-status Magenta (which is what the retired selection
/// accent became in issue #579) nor the focused-pane Cyan. This pins
/// the issue #442 rule that a selected card must be visible whatever its agent
/// is doing (`mode/deck/001` owns the PaneInput half of the recipe).
#[spec("theme/palette/003")]
#[test]
fn palette_003_selected_card_border_is_terminal_fg_thick_marker() {
    let session = palette_session(SessionStatus::Working);
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let buffer = render_card_for_mode_to_buffer(
        &session,
        Some("example-agent"),
        Some(1),
        density,
        0,            // animation tick
        render_now(), // render instant
        true,         // SELECTED
        UiMode::Normal,
        width,
        height,
    );
    let (fg, modifier) = border_style_at_mid(&buffer);
    assert_eq!(
        fg,
        Color::Reset,
        "a selected card's border must be the terminal's own foreground, which \
         contrasts on light and dark alike, got {fg:?}"
    );
    assert_ne!(
        fg,
        Color::Green,
        "a selected card must not rest on its status colour — for idle that would \
         be DarkGray, invisible on a dark background (issue #442)"
    );
    assert!(
        modifier.contains(Modifier::BOLD),
        "command-mode selection must be BOLD, got {modifier:?}"
    );
    assert!(
        !modifier.contains(Modifier::DIM),
        "selection must never DIM a card (issue #442), got {modifier:?}"
    );
    assert_eq!(
        buffer[(0, buffer.area().height / 2)].symbol(),
        "┃",
        "selection must also be carried by a thick border glyph"
    );
    assert_ne!(
        fg,
        Color::Magenta,
        "selection must not reuse Magenta — issue #442 retired it as the selection \
         accent, and issue #579 reassigned it to the waiting status"
    );
    assert_ne!(
        fg,
        Color::Cyan,
        "a card border must not reuse the focused-pane cyan"
    );
    assert!(
        buffer_to_text(&buffer).contains('▸'),
        "selected card must carry the `▸ ` selection title marker"
    );
}

/// Scenario: Render a FOCUSED, LIVE (`UiMode::PaneInput`) embedded pane and
/// assert its border is the dedicated `focused` accent role — Color::Cyan — and
/// that this color is distinct from every status role
/// (green/blue/magenta/red/dark-gray) and from the `selected` accent
/// (`Color::Reset`, the terminal's own foreground). This pins the Option-A split
/// that keeps focus on its own accent, so status/selection/focus are provably
/// distinct. Then render a
/// pane that is focused AND live AND carries a real `Working` status and assert
/// its border is still Cyan (the focused accent), NOT Green (the Working status
/// color) — locking the precedence invariant that focus OVERRIDES a present
/// status color while the pane is accepting input. (The command-mode half of
/// that precedence — focused but NOT live — is `theme/palette/005`.)
#[spec("theme/palette/004")]
#[test]
fn palette_004_focused_pane_border_is_cyan_distinct() {
    let (fg, _modifier) = pane_border_at_mid(None, true, true);
    assert_eq!(
        fg,
        Color::Cyan,
        "focused pane border must use the `focused` role (Color::Cyan), got {fg:?}"
    );
    for collide in [
        Color::Green,
        Color::Blue,
        Color::Magenta,
        Color::Red,
        Color::DarkGray,
        Color::Reset,
    ] {
        assert_ne!(
            fg, collide,
            "the focused accent (cyan) must be distinct from the {collide:?} status/selection role"
        );
    }

    // PRECEDENCE: focus must win over a PRESENT status color. The case above
    // proves `focused -> Cyan` only when status is None; this constructs a pane
    // that is focused=true AND has a real `Working` status (whose own status
    // color is Green) and asserts the border still resolves to the focused
    // accent (Cyan), never the Working/Green status color — locking Option A's
    // "focused overrides status" rule in the unified border precedence.
    let (focused_with_status_fg, _modifier) =
        pane_border_at_mid(Some(SessionStatus::Working), true, true);
    assert_eq!(
        focused_with_status_fg,
        Color::Cyan,
        "a focused pane with a present `Working` status must still use the `focused` \
         accent (Color::Cyan), got {focused_with_status_fg:?}"
    );
    assert_ne!(
        focused_with_status_fg,
        Color::Green,
        "focus must OVERRIDE a present status: the border must not fall back to the \
         Working-status Green when the pane is focused"
    );
}

/// Scenario: Render the SAME focused embedded pane twice — once live
/// (`UiMode::PaneInput`, keystrokes reach it) and once in command mode
/// (`Ctrl+D` pressed, keys drive the deck) — and assert the two are visually
/// distinguishable. Live keeps the Cyan `focused` accent on a thin `│` border;
/// command mode drops the accent to the agent's own `Working`/Green status color
/// and thickens the border to `┃`, so colour reports whether keystrokes land
/// here while thickness still reports which pane is focused.
#[spec("theme/palette/005")]
#[test]
fn palette_005_command_mode_focused_pane_drops_cyan_accent() {
    let working = Some(SessionStatus::Working);

    // Live: unchanged from palette_004 — Cyan accent, thin border.
    let live = render_pane_border_buffer(working.clone(), true, true);
    let (live_fg, _) = border_style_at_mid(&live);
    assert_eq!(
        live_fg,
        Color::Cyan,
        "a focused pane that is ACCEPTING INPUT must keep the `focused` accent (Cyan), \
         got {live_fg:?}"
    );

    // Command mode: the accent is withheld, so the border reports what the
    // agent is DOING instead of falsely advertising "type here".
    let parked = render_pane_border_buffer(working.clone(), true, false);
    let (parked_fg, _) = border_style_at_mid(&parked);
    assert_eq!(
        parked_fg,
        Color::Green,
        "a focused pane in COMMAND MODE must fall through to its agent's status role \
         (Working=Green), got {parked_fg:?}"
    );
    assert_ne!(
        parked_fg,
        Color::Cyan,
        "command mode must NOT render the `focused` accent — that cyan border is the \
         signal that keystrokes reach the pane, and in command mode they do not"
    );

    // The two modes must be tellable apart at all — the whole point of the
    // change. A regression that reinstates the accent unconditionally trips here
    // even if the assertions above are somehow satisfied.
    assert_ne!(
        live_fg, parked_fg,
        "live and command mode must resolve to DIFFERENT border colors, both were {live_fg:?}"
    );

    // FOCUS SURVIVES: thickness takes over the job colour just gave up, so a
    // multi-pane orchestration tab still shows which pane `Ctrl+D` / `Enter` returns to.
    let live_glyph = border_glyph_at_mid(&live);
    let parked_glyph = border_glyph_at_mid(&parked);
    assert_eq!(
        live_glyph, "│",
        "a live focused pane keeps the thin (Plain) border, got {live_glyph:?}"
    );
    assert_eq!(
        parked_glyph, "┃",
        "a focused pane in command mode must thicken its border so focus stays legible \
         once the cyan accent is gone, got {parked_glyph:?}"
    );

    // An UNFOCUSED pane must not thicken in either mode — thickness means
    // "focused", so it has to stay exclusive to the focused pane.
    for input_active in [true, false] {
        let unfocused = render_pane_border_buffer(working.clone(), false, input_active);
        let glyph = border_glyph_at_mid(&unfocused);
        assert_eq!(
            glyph, "│",
            "an unfocused pane must keep the thin border (input_active={input_active}), \
             got {glyph:?}"
        );
    }
}

/// Scenario: For every agent status, and in BOTH command and PaneInput mode,
/// render the same deck card selected and unselected and compare the two
/// borders. A selected card must be visible whatever its agent is doing: its
/// border takes the terminal's OWN foreground (`Color::Reset`) — near-white on a
/// dark theme, near-black on a light one — thickens from `│` to `┃`, and never
/// carries `Modifier::DIM`. The control in the same loop is that an UNSELECTED
/// card is untouched and still reports its status role, so an idle agent keeps
/// receding. Guards issue #442 both ways: the selected card must not fade
/// (the original DIM-magenta report) and must not inherit the low-contrast
/// `palette::STATUS_IDLE` (DarkGray), which on a dark background left a selected
/// idle card as invisible as an unselected one however thick its border was.
#[spec("theme/palette/006")]
#[test]
fn palette_006_selection_is_visible_at_every_status() {
    let width: u16 = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();

    for (status, role) in status_role_colors() {
        for mode in [UiMode::Normal, UiMode::PaneInput] {
            let session = palette_session(status.clone());
            let render = |selected: bool| {
                render_card_for_mode_to_buffer(
                    &session,
                    Some("example-agent"),
                    Some(1),
                    density,
                    0,
                    render_now(),
                    selected,
                    mode,
                    width,
                    height,
                )
            };
            let unselected = render(false);
            let selected = render(true);
            let y = height / 2;
            let (unsel, sel) = (&unselected[(0, y)], &selected[(0, y)]);
            let context = format!("{status:?} in {mode:?}");

            // The reported symptom: a selected card whose border colour is the
            // status colour is only as visible as that status colour, and
            // `STATUS_IDLE` on a dark ground is barely visible at all. The
            // terminal's own foreground is the one colour guaranteed to contrast
            // with the terminal's own background, on either theme.
            assert_eq!(
                sel.fg,
                Color::Reset,
                "{context}: a selected card's border must use the terminal's own \
                 foreground so it contrasts on every theme, got {:?}",
                sel.fg
            );
            assert_ne!(
                sel.fg, role,
                "{context}: a selected border must not inherit the status colour — \
                 for idle that is DarkGray, which is invisible on a dark background \
                 no matter how thick the border is (issue #442)"
            );

            // CONTROL: selection changed, the resting state did not. An
            // unselected idle card must still recede exactly as before.
            assert_eq!(
                unsel.fg, role,
                "{context}: an UNSELECTED card must still report its status role"
            );
            assert_eq!(
                unsel.symbol(),
                "│",
                "{context}: an unselected card must keep the thin border"
            );

            assert_eq!(
                sel.symbol(),
                "┃",
                "{context}: selection must also thicken the border glyph"
            );
            assert!(
                !sel.modifier.contains(Modifier::DIM),
                "{context}: a selected border must never be DIM — that is what made \
                 it read as an idle card (issue #442), got {:?}",
                sel.style()
            );
        }
    }
}

/// Extract the source region of the top-level function whose signature contains
/// `signature` — from the signature to the start of the next top-level `fn` item.
/// The boundary is any column-0 `fn` / `pub fn` / `pub(crate) fn` (or any
/// `pub(...) fn`) declaration: requiring column 0 makes restricted-visibility
/// items like `pub(crate) fn` boundaries too (a missed `pub(crate) fn` between a
/// checked function and the next plain/`pub` fn would otherwise over-extend the
/// region), and it skips indented *nested* inner `fn`s so the region ends at this
/// function's sibling rather than terminating early at an inner helper.
/// Brace-counting is avoided on purpose: bodies here carry `format!` strings with
/// `{ }` placeholders that would skew a brace match. Panics with a clear message
/// if the anchor is missing so a rename surfaces as an explicit lint failure
/// rather than a silent skip.
fn fn_region<'a>(src: &'a str, signature: &str) -> &'a str {
    /// True if `s` begins (at column 0) with a top-level fn declaration:
    /// `fn `, `pub fn `, or any `pub(<vis>) fn ` (e.g. `pub(crate) fn `).
    fn is_top_level_fn_start(s: &str) -> bool {
        match s.strip_prefix("pub") {
            Some(after_pub) => {
                // `pub fn ...` (no visibility qualifier) or `pub(<vis>) fn ...`.
                let after_vis = match after_pub.strip_prefix('(') {
                    Some(inner) => match inner.find(')') {
                        Some(close) => &inner[close + 1..],
                        None => return false,
                    },
                    None => after_pub,
                };
                after_vis.starts_with(" fn ")
            }
            None => s.starts_with("fn "),
        }
    }

    let start = src
        .find(signature)
        .unwrap_or_else(|| panic!("source lint anchor `{signature}` not found"));
    let rest = &src[start..];
    // The first newline whose following line (column 0) starts a sibling fn ends
    // the region; that newline index is the region's exclusive upper bound.
    let next_fn = rest
        .match_indices('\n')
        .find(|&(i, _)| is_top_level_fn_start(&rest[i + 1..]))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    &rest[..next_fn]
}

// Unit-guard for `fn_region` itself (not a `#[spec]` catalog entry): the real
// `guard_003` anchors never sit next to a `pub(crate) fn` or contain a nested
// inner fn, so these boundary paths would otherwise go unexercised. Pins that the
// extracted region (a) reaches content *after* an indented nested inner fn rather
// than terminating early, and (b) stops at a following `pub(crate) fn` sibling
// rather than over-extending past it.
#[test]
fn fn_region_handles_nested_and_restricted_visibility_boundaries() {
    let src = concat!(
        "fn checked() {\n",
        "    fn inner() {\n",
        "        let _ = Color::Magenta;\n", // nested-fn body — must stay INSIDE
        "    }\n",
        "    let _ = Color::Green;\n", // after the nested fn — region must reach it
        "}\n",
        "pub(crate) fn sibling() {\n",
        "    let _ = Color::Yellow;\n", // pub(crate) sibling — must be OUTSIDE
        "}\n",
        "fn last() {}\n",
    );
    let region = fn_region(src, "fn checked");
    assert!(
        region.contains("Color::Magenta"),
        "region must include a nested inner fn's body:\n{region}"
    );
    assert!(
        region.contains("Color::Green"),
        "region must reach content after a nested inner fn (not terminate early):\n{region}"
    );
    assert!(
        !region.contains("Color::Yellow"),
        "region must stop at the following `pub(crate) fn` sibling, not over-extend:\n{region}"
    );
}

/// Scenario: Source-lint the deck-card render path (`src/app/ui.rs`) and the
/// embedded-pane render path (`src/app/terminal_widget.rs`): both must reference the
/// centralized `palette`, the deck-card status mapping (`status_style`) and
/// border resolver (`render_session_card`) must carry no inline status/accent
/// `Color::Green/Blue/Yellow/Red/Cyan` literals, the pane path must carry no
/// inline status `Color::Green/Blue/Yellow/Red` literal, and the stats bar
/// (`render_stats_bar`) must carry no inline status `Color::Green/Blue/Yellow/Red`
/// literal — its non-status `Cyan` (active-count) and `LightMagenta` (mode-label)
/// accents stay legal. This is the M4 tightening: the palette is the single
/// source of truth for every status color across all render paths.
#[spec("theme/guard/003")]
#[test]
fn guard_003_render_paths_use_palette_roles() {
    let ui_path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app/ui.rs");
    let pane_path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app/terminal_widget.rs");
    let ui = std::fs::read_to_string(ui_path).expect("src/app/ui.rs should be readable");
    let pane =
        std::fs::read_to_string(pane_path).expect("src/app/terminal_widget.rs should be readable");

    // (1) Both render paths reference the centralized palette (single source of
    //     truth), rather than carrying their own inline literals.
    assert!(
        ui.contains("palette"),
        "src/app/ui.rs must reference the centralized `palette` in its render paths"
    );
    assert!(
        pane.contains("palette"),
        "src/app/terminal_widget.rs (pane render path) must reference the centralized `palette`"
    );

    // (2) The deck-card status->color mapping carries no inline status/accent
    //     literals — every status color comes from the palette.
    let status_style = fn_region(&ui, "fn status_style");
    for lit in [
        "Color::Green",
        "Color::Blue",
        "Color::Yellow",
        "Color::Red",
        "Color::Cyan",
    ] {
        assert!(
            !status_style.contains(lit),
            "status_style still hardcodes inline `{lit}` — status colors must come from the palette"
        );
    }

    // (3) The deck-card border resolver carries no inline accent/status literal
    //     (notably the selection accent, formerly `Color::Cyan`).
    let card = fn_region(&ui, "fn render_session_card");
    for lit in [
        "Color::Cyan",
        "Color::Green",
        "Color::Blue",
        "Color::Yellow",
        "Color::Red",
        "Color::Magenta",
    ] {
        assert!(
            !card.contains(lit),
            "render_session_card still hardcodes inline `{lit}` — the border must resolve through the palette"
        );
    }

    // (4) The embedded-pane render path carries no inline status literal — the
    //     pane border's status colors must come from the palette (the
    //     consistency criterion mirrored from the deck card).
    for lit in ["Color::Green", "Color::Blue", "Color::Yellow", "Color::Red"] {
        assert!(
            !pane.contains(lit),
            "src/app/terminal_widget.rs still hardcodes inline `{lit}` — pane status colors must come from the palette"
        );
    }

    // (5) The stats bar's per-status segments carry no inline STATUS literal —
    //     every status color (working/thinking/compacting/waiting/error) routes
    //     through `palette::status_color`. Only the four status roles are
    //     checked here: `render_stats_bar` legitimately keeps the non-status
    //     `Color::Cyan` (active-count header) and `Color::LightMagenta`
    //     (mode label) accents, which are NOT status roles and must stay.
    let stats = fn_region(&ui, "fn render_stats_bar");
    for lit in ["Color::Green", "Color::Blue", "Color::Yellow", "Color::Red"] {
        assert!(
            !stats.contains(lit),
            "render_stats_bar still hardcodes inline `{lit}` — status segment colors must come from the palette"
        );
    }
}

/// Scenario: Build three dashboard session cards and a
/// `Tab::Dashboard` whose `selected_session_id` points at the
/// **second** card (`sess-beta`), then derive the highlighted index
/// via `ui::sync_and_derive_selection` and render the three cards
/// stacked into a `TestBackend` buffer with `insta`. The derived
/// index is 1 (not 0), so the snapshot shows the `▸` selection
/// marker and highlighted border on the second card while the first
/// and third stay unselected — proving the dashboard highlight
/// follows the stable selected session id (PRD #83 M3) rather than
/// defaulting to card 0.
#[spec("dashboard/pane/005")]
#[test]
fn pane_005_highlight_follows_selected_session_id() {
    // PRD #83 catalog: dashboard/pane/005 — the dashboard card
    // highlight must follow the per-tab `selected_session_id` (the M3
    // fix), not snap back to the top card. We render three cards and
    // point the selection at the 2nd, so a regression that ignored the
    // stable id (highlighting card 0) would visibly diff the snapshot.
    //
    // All sessions share one activity time, which is also the instant the
    // cards are rendered at (`render_now()`, issue #413), so every card's
    // bottom border reads `Last: 0s` in the snapshot.
    let now = render_now();
    let make = |sid: &str, pane: &str, name: &str, cwd: &str| SessionState {
        reporting_agent: None,
        session_id: sid.to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some(cwd.to_string()),
        status: SessionStatus::Working,
        blocked: None,
        active_tool: Some(ActiveTool {
            name: "Read".to_string(),
            detail: Some("src/main.rs".to_string()),
        }),
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 3,
        last_user_prompt: Some("do the thing".to_string()),
        first_prompts: vec!["do the thing".to_string()],
        pane_id: Some(pane.to_string()),
        agent_id: Some(name.to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let s1 = make("sess-alpha", "pane-1", "1", "/home/dev/alpha");
    let s2 = make("sess-beta", "pane-2", "2", "/home/dev/beta");
    let s3 = make("sess-gamma", "pane-3", "3", "/home/dev/gamma");

    // Render-order filtered list of (session_id, pane_id) pairs — the
    // shape `sync_and_derive_selection` resolves the selection against.
    let filtered: [(&str, Option<&str>); 3] = [
        ("sess-alpha", Some("pane-1")),
        ("sess-beta", Some("pane-2")),
        ("sess-gamma", Some("pane-3")),
    ];

    // Per-tab selection pinned to the 2nd card's session id. With no
    // focused pane, the derived index resolves purely from the stable
    // session id — and must be 1, not 0.
    let mut tab = Tab::Dashboard {
        selected_session_id: Some("sess-beta".to_string()),
        zoomed: false,
    };
    let selected_index = sync_and_derive_selection(&mut tab, None, &filtered, None)
        .expect("dashboard derives an index");
    assert_eq!(
        selected_index, 1,
        "selection must follow the stable session id to the 2nd card"
    );

    let cards: [(&SessionState, Option<&str>); 3] = [
        (&s1, Some("example-alpha")),
        (&s2, Some("example-beta")),
        (&s3, Some("example-gamma")),
    ];
    let buffer = render_dashboard_cards_to_buffer(
        &cards,
        // PRD #113: the renderer now takes an active/inactive `Option<usize>`;
        // `Some(idx)` paints the highlight on that card.
        Some(selected_index),
        CardDensityKind::Normal,
        0,            // animation tick
        render_now(), // render instant
        80,
    );
    insta::assert_snapshot!(buffer_to_text(&buffer));
}

/// Scenario: A pane is spawned (tagged placeholder card) and then a legacy hook
/// reports on it without an `agent_id`. The dashboard must still draw exactly
/// ONE card for that pane — before issue #398 the untagged event minted a second
/// session and the deck rendered two cards for the one pane.
#[spec("dashboard/pane/010")]
#[test]
fn pane_010_untagged_event_keeps_one_card_on_the_pane() {
    // Issue #398. The bug lived in `AppState::apply_event`, but what the user
    // actually saw was the card grid, so this drives the REAL state transition
    // and renders whatever it produces — rather than handing the renderer a
    // card list built by the test, which would assert nothing about the defect.
    const PANE: &str = "2";

    let mut state = AppState::default();
    state.register_pane(PANE.to_string());
    // The pane as it exists right after a daemon spawn: one tagged placeholder.
    state.insert_placeholder_session(
        PANE.to_string(),
        Some("/home/dev/worker".to_string()),
        Some(AgentType::ClaudeCode),
        Some("agent-42".to_string()),
    );

    // A pre-F9 / un-envied hook reports on the same pane, naming no generation.
    state.apply_event(AgentEvent {
        session_id: "legacy-hook-session".to_string(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::WaitingForInput,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: chrono::Utc::now(),
        user_prompt: None,
        metadata: HashMap::new(),
        pane_id: Some(PANE.to_string()),
        agent_id: None,
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    });

    // The card list the dashboard would build for this pane.
    let on_pane: Vec<&SessionState> = state
        .sessions
        .values()
        .filter(|s| s.pane_id.as_deref() == Some(PANE))
        .collect();
    assert_eq!(
        on_pane.len(),
        1,
        "one pane must yield one card; {} sessions claim pane {PANE}",
        on_pane.len()
    );

    // And the surviving card carries the status the hook reported, so the fix
    // suppressed a duplicate rather than suppressing the update itself.
    assert_eq!(
        on_pane[0].status,
        SessionStatus::WaitingForInput,
        "the single card must show the status the untagged hook reported"
    );

    let cards: [(&SessionState, Option<&str>); 1] = [(on_pane[0], Some("worker"))];
    let buffer = render_dashboard_cards_to_buffer(
        &cards,
        Some(0),
        CardDensityKind::Normal,
        0,
        render_now(),
        80,
    );
    let rendered = buffer_to_text(&buffer);
    // The status badge is per-card, so counting it counts cards — and keeps the
    // assertion readable without committing another snapshot file.
    assert_eq!(
        rendered.matches("Needs Input").count(),
        1,
        "exactly one card should render for the pane:\n{rendered}"
    );
}

/// Build one event-rich session fixture that fills `render_session_card`
/// to capacity at every density tier: three user prompts (Spacious shows 3,
/// Normal/Compact show the latest 1) and three `ToolStart` events
/// (Normal/Spacious show 3, Compact shows 1). With this fixture the rendered
/// card carries its maximum content lines on every tier, so any rows left
/// blank inside the border are reserved-but-unused — exactly what
/// `dashboard/density/004` asserts must not happen.
///
/// `last_activity = now` keeps the compact bottom-border elapsed value small;
/// these tests inspect only blank/non-blank rows, so its exact value is
/// irrelevant.
fn filled_session() -> SessionState {
    let now = render_now();
    let mut events: VecDeque<AgentEvent> = VecDeque::new();
    for prompt in ["first prompt", "second prompt", "third prompt"] {
        events.push_back(AgentEvent {
            session_id: "sess-fill".to_string(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::Thinking,
            tool_name: None,
            tool_detail: None,
            cwd: None,
            timestamp: now,
            user_prompt: Some(prompt.to_string()),
            metadata: HashMap::new(),
            pane_id: None,
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
    }
    for (name, detail) in [
        ("Read", "src/main.rs"),
        ("Edit", "src/ui.rs"),
        ("Bash", "cargo test"),
    ] {
        events.push_back(AgentEvent {
            session_id: "sess-fill".to_string(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some(name.to_string()),
            tool_detail: Some(detail.to_string()),
            cwd: None,
            timestamp: now,
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: None,
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
    }
    SessionState {
        reporting_agent: None,
        session_id: "sess-fill".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some("/home/dev/example-project".to_string()),
        status: SessionStatus::Working,
        blocked: None,
        active_tool: Some(ActiveTool {
            name: "Bash".to_string(),
            detail: Some("cargo test".to_string()),
        }),
        started_at: now,
        last_activity: now,
        recent_events: events,
        tool_count: 12,
        last_user_prompt: Some("third prompt".to_string()),
        first_prompts: vec!["first prompt".to_string()],
        pane_id: Some("pane-1".to_string()),
        agent_id: Some("1".to_string()),
        display_name: None,
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    }
}

/// Count inner card rows that are blank starting from the row directly above
/// the bottom border and scanning upward, stopping at the first row that
/// carries content. Inner columns only (`1..width-1`) so the left/right border
/// `│` glyphs are ignored. The result is the number of reserved-but-empty rows
/// the card holds below its real content — `0` means the reserved card height
/// equals the rendered content height. The mid-card blank separator line
/// (Normal/Spacious) is never counted because the scan stops at the tool line
/// rendered beneath it.
fn trailing_blank_inner_rows(buffer: &ratatui::buffer::Buffer) -> usize {
    let area = buffer.area();
    let (w, h) = (area.width, area.height);
    if h < 3 || w < 3 {
        return 0;
    }
    let mut count = 0usize;
    let mut y = h - 2; // last inner row (the one just above the bottom border)
    loop {
        let row_blank = (1..w - 1).all(|x| buffer[(x, y)].symbol().trim().is_empty());
        if row_blank {
            count += 1;
        } else {
            break;
        }
        if y == 1 {
            break;
        }
        y -= 1;
    }
    count
}

/// Scenario: Render a single fully-populated session card at each density tier
/// (Minimal, Compact, Normal, Spacious) in a wide 80-column viewport sized to the tier's
/// own `rendered_height`, then assert the card has zero trailing blank rows —
/// the row directly above the bottom border carries rendered content on every
/// tier. This locks in PRD #147's content-derived `card_height`: the reserved
/// height equals the lines `render_session_card` actually emits (5/8/10),
/// so no row is reserved-but-empty. Before #147 the heights were hardcoded
/// larger than the content (Compact 7 rows for 3 content lines, Normal 9 for 6,
/// Spacious 11 for 8), which would trip this assertion as trailing blank rows.
#[spec("dashboard/density/004")]
#[test]
fn density_004_no_trailing_blank_rows() {
    // PRD #147 M2: reserved card height must equal rendered content height, so
    // a card shows no empty rows below its content at any tier. The fixture
    // fills every tier to capacity (3 prompts + 3 tools); we render at width 80
    // with the stats in the bottom border at the tier's declared height, then
    // count trailing blank inner rows — which must be 0.
    let session = filled_session();
    let width: u16 = 80;
    for (density, label) in [
        (CardDensityKind::Minimal, "Minimal"),
        (CardDensityKind::Compact, "Compact"),
        (CardDensityKind::Normal, "Normal"),
        (CardDensityKind::Spacious, "Spacious"),
    ] {
        let height = density.rendered_height();
        let buffer = render_card_to_buffer(
            &session,
            Some("example-coder"),
            Some(1),
            density,
            0,            // animation tick
            render_now(), // render instant
            false,        // not selected
            width,
            height,
        );
        let trailing = trailing_blank_inner_rows(&buffer);
        assert_eq!(
            trailing,
            0,
            "{label} card reserves {trailing} blank row(s) below its content \
             (height={height}); reserved height must match rendered content:\n{}",
            buffer_to_text(&buffer)
        );
    }
}

/// Turn the fully-populated [`filled_session`] fixture into a long-idle one:
/// same 3 prompts and 3 tool calls, `Idle` status, and a `last_activity` an
/// hour in the past. This is exactly the state the removed ASCII-art overlay
/// used to `Clear` and paint over at Spacious density.
fn filled_idle_session() -> SessionState {
    SessionState {
        reporting_agent: None,
        status: SessionStatus::Idle,
        active_tool: None,
        last_activity: render_now() - chrono::Duration::hours(1),
        display_name: Some("example-coder".to_string()),
        ..filled_session()
    }
}

/// Scenario: Render a long-idle, fully-populated session card at Spacious
/// density at the flash-on tick and again at the flash-off tick, and render the
/// same session at Normal density for comparison. The Spacious card must keep
/// all of its ordinary content — three prompt lines, three tool lines, the dir
/// line and the title — and carry an `Idle` badge whose leading dot is inked at
/// tick 0 and blank at tick 30, exactly as Normal renders it.
#[spec("dashboard/density/005")]
#[test]
fn density_005_spacious_idle_shows_flashing_dot_over_card_content() {
    // Issue #519: Spacious used to be the ONE density where an idle card could
    // stop showing card content — `render_session_card` ran `Clear` over the
    // inner area and painted generated ASCII-art frames on top. That branch is
    // gone, so all three densities now share the flashing-dot indicator. This
    // pins the surviving behavior at the density that used to diverge; without
    // it the only Spacious assertion left is `density_004`'s trailing-blank-row
    // count, which a re-introduced full-area overlay would still satisfy.
    let session = filled_idle_session();
    let width: u16 = 80;
    let density = CardDensityKind::Spacious;

    let render_at = |tick: u64, density: CardDensityKind| {
        buffer_to_text(&render_card_to_buffer(
            &session,
            Some("example-coder"),
            Some(1),
            density,
            tick,
            render_now(),
            false, // not selected
            width,
            density.rendered_height(),
        ))
    };

    // `flash_dot` inks the dot for the first half of each 60-tick period and
    // blanks it for the second, so tick 0 and tick 30 straddle one flash.
    let flash_on = render_at(0, density);
    let flash_off = render_at(30, density);

    assert!(
        flash_on.contains("● Idle"),
        "Spacious idle card should ink the status dot at the flash-on tick:\n{flash_on}"
    );
    assert!(
        !flash_off.contains("● Idle") && flash_off.contains("Idle"),
        "Spacious idle card should blank the status dot at the flash-off tick, \
         keeping the Idle label:\n{flash_off}"
    );

    // The overlay used to Clear the inner area, so content presence — not just
    // the badge — is what distinguishes the fallback from a re-introduced art
    // pane. Spacious is the tier that shows the fixture at full capacity.
    for (label, rendered) in [("flash-on", &flash_on), ("flash-off", &flash_off)] {
        for needle in [
            "first prompt",
            "second prompt",
            "third prompt",
            "Read",
            "Edit",
            "Bash",
            "example-project",
            "example-coder",
        ] {
            assert!(
                rendered.contains(needle),
                "{label} Spacious idle card should still show {needle:?}:\n{rendered}"
            );
        }
    }

    // Same indicator as the densities that never had an art path, so the three
    // tiers cannot drift apart again.
    assert!(
        render_at(0, CardDensityKind::Normal).contains("● Idle"),
        "Normal density should render the same idle indicator as Spacious"
    );
    assert!(
        render_at(0, CardDensityKind::Compact).contains("● Idle"),
        "Compact density should render the same idle indicator as Spacious"
    );

    assert_eq!(
        flash_on.lines().count(),
        density.rendered_height() as usize,
        "the Spacious card should occupy exactly its declared height"
    );
    insta::assert_snapshot!(flash_on);
}

/// Replicate the renderer's tier selection using the public
/// `rendered_height` seam: pick the largest tier whose stacked card rows fit
/// in `avail`, falling back to Compact. For a width that holds one card column this is what
/// `src/app/ui.rs::choose_grid_layout` picks (issue #1568's Minimal tier included), so
/// the orchestration capacity test tracks the same selection the renderer uses
/// without depending on the private function.
fn pick_density(n_decks: usize, cols: usize, avail: u16) -> CardDensityKind {
    let rows = n_decks.div_ceil(cols.max(1)) as u16;
    for density in [
        CardDensityKind::Spacious,
        CardDensityKind::Normal,
        CardDensityKind::Compact,
        CardDensityKind::Minimal,
    ] {
        if rows * density.rendered_height() <= avail {
            return density;
        }
    }
    CardDensityKind::Compact
}

/// Scenario: Model the single-column orchestration deck card area (the ~34%
/// width column → one grid column) at a typical terminal where ~48 rows are
/// available for cards, and compute the renderer's own capacity
/// (`visible_rows = available / card_height`) for 7 decks; assert all 7 fit
/// without scrolling and that the 7th deck actually renders in the visible
/// slice, while a much larger deck count still engages scrolling. This locks in
/// PRD #147: with the content-derived Compact height of 5, 48 / 5 = 9 rows fit
/// so all 7 decks show. Before #147 the hardcoded Compact height of 7 fit only
/// 48 / 7 = 6 rows, dropping the 7th deck to a scroll — the regression this
/// test guards against.
#[spec("orchestration/layout/001")]
#[test]
fn layout_001_seven_decks_fit_single_column() {
    // PRD #147 M2: on the orchestration tab decks stack in one column and
    // density bottoms out at Compact. The renderer fits
    // `visible_rows = available_for_density / card_height` rows (src/app/ui.rs
    // ~7861); the rest scroll. We mirror that math through the public
    // `rendered_height` seam, then confirm it with a real card render.

    // Card-area rows available for cards (production: dashboard_area.height - 2,
    // i.e. a ~50-row card column).
    const AVAILABLE: u16 = 48;
    const COLS: usize = 1;
    const DECKS: usize = 7;

    let density = pick_density(DECKS, COLS, AVAILABLE);
    let card_height = density.rendered_height();
    let visible_rows = (AVAILABLE / card_height).max(1) as usize;

    // (1) Capacity: all 7 decks must fit in the single column with no scrolling.
    assert!(
        visible_rows >= DECKS,
        "all {DECKS} orchestration decks must fit without scrolling at \
         card-area height {AVAILABLE} (density={density:?}, card_height={card_height}); \
         only {visible_rows} fit"
    );

    // (2) Buffer proof: the orchestration renderer draws only the first
    //     `visible_rows` of the deck rows (src/app/ui.rs ~7871); render that visible
    //     slice as real cards and assert the 7th deck shows. If the cards were
    //     too tall to all fit, the 7th would be scrolled off and absent.
    let visible = visible_rows.min(DECKS);
    let session = filled_session();
    let names: Vec<String> = (1..=visible).map(|i| format!("deck-{i}")).collect();
    let cards: Vec<(&SessionState, Option<&str>)> =
        names.iter().map(|n| (&session, Some(n.as_str()))).collect();
    // PRD #113: `selected` is `Option<usize>`; this capacity test highlights
    // nothing, so pass `None` (the old out-of-range `usize::MAX` sentinel).
    let buffer = render_dashboard_cards_to_buffer(&cards, None, density, 0, render_now(), 64);
    let text = buffer_to_text(&buffer);
    assert!(
        text.contains("deck-7"),
        "the 7th orchestration deck must render in the visible card area \
         (rendered {visible} of {DECKS} decks):\n{text}"
    );

    // (3) Over-correction guard: a deck count well past the (now tighter)
    //     capacity must still engage scrolling — the fix right-sizes the cards,
    //     it does not remove scrolling for genuinely too-many decks.
    const MANY: usize = 20;
    let many_density = pick_density(MANY, COLS, AVAILABLE);
    let many_visible = (AVAILABLE / many_density.rendered_height()).max(1) as usize;
    assert!(
        many_visible < MANY,
        "with {MANY} decks scrolling must still engage (only {many_visible} fit)"
    );
}

/// The longest prefix of `s` that fits in `max` bytes without splitting a
/// character, computed by walking characters rather than by slicing bytes —
/// deliberately a different algorithm from the production truncator, so the
/// expectation is an independent statement of what a char-boundary cut is
/// rather than a restatement of the code under test.
///
/// Deliberately duplicated in `tests/mouse_dispatch.rs` rather than shared: see
/// the note there.
fn char_boundary_prefix(s: &str, max: usize) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if out.len() + ch.len_utf8() > max {
            break;
        }
        out.push(ch);
    }
    out
}

/// Expand `s` the way a ratatui buffer holds it: a double-width character
/// occupies two cells, and `buffer_to_text` joins the second (padding) cell in
/// as a space. Without this a sweep over wide characters would compare the
/// rendered title against a string the renderer never produces.
fn as_rendered_cells(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        out.push(ch);
        for _ in 1..ch.to_string().width().max(1) {
            out.push(' ');
        }
    }
    out
}

/// Scenario: A hook posts a session whose id is nine `α` characters, so byte 11
/// — where the card title cuts the id — falls inside a character. Render that
/// card between two healthy ones: the deck must draw all three cards with the
/// Unicode id cut on a character boundary, instead of panicking the render loop
/// and taking every other agent's card down with it. Repeated for 2-, 3- and
/// 4-byte characters at every offset that puts byte 11 mid-character.
#[spec("dashboard/pane/011")]
#[test]
fn pane_011_multibyte_session_id_renders_the_whole_deck() {
    // Issue #574. `&session.session_id[..11]` is a BYTE index, and `str`
    // indexing panics when it lands inside a character. The id is
    // producer-controlled — `apply_event` keys the session map on whatever the
    // hook socket sent, with no length, charset or boundary check anywhere in
    // between — so this drives the real state transition first and renders
    // whatever it produces, rather than hand-building the card list.
    //
    // The blast radius is the point: the slice runs inside the render loop, so
    // one bad id killed EVERY frame. That is why the assertion is made on a
    // three-card deck and not on the poisoned card alone.
    const POISONED_ID: &str = "ααααααααα"; // 9 chars x 2 bytes = 18; byte 11 is mid-char
    assert!(
        !POISONED_ID.is_char_boundary(11),
        "the fixture only reproduces the defect if byte 11 splits a character"
    );

    let mut state = AppState::default();
    state.register_pane("2".to_string());
    state.apply_event(AgentEvent {
        session_id: POISONED_ID.to_string(),
        agent_type: AgentType::ClaudeCode,
        event_type: EventType::WaitingForInput,
        tool_name: None,
        tool_detail: None,
        cwd: Some("/home/dev/worker".to_string()),
        timestamp: chrono::Utc::now(),
        user_prompt: None,
        metadata: HashMap::new(),
        pane_id: Some("2".to_string()),
        agent_id: None,
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    });
    let poisoned = state
        .sessions
        .get(POISONED_ID)
        .expect("apply_event keys the session map on the producer's id verbatim")
        .clone();

    // Two ordinary neighbours, so a panic in the middle card is visible as the
    // loss of cards that have nothing wrong with them.
    let mut healthy_a = poisoned.clone();
    healthy_a.session_id = "sess-alpha".to_string();
    healthy_a.pane_id = Some("1".to_string());
    let mut healthy_b = poisoned.clone();
    healthy_b.session_id = "sess-gamma".to_string();
    healthy_b.pane_id = Some("3".to_string());

    // No display name on the poisoned card: the id is what the title renders
    // only when the card has no friendlier label.
    let cards: [(&SessionState, Option<&str>); 3] = [
        (&healthy_a, Some("example-alpha")),
        (&poisoned, None),
        (&healthy_b, Some("example-gamma")),
    ];
    let rendered = buffer_to_text(&render_dashboard_cards_to_buffer(
        &cards,
        Some(0),
        CardDensityKind::Normal,
        0,
        render_now(),
        80,
    ));

    // One status badge per card, so counting badges counts surviving cards.
    assert_eq!(
        rendered.matches("Needs Input").count(),
        3,
        "one bad session id must not cost the other agents their cards:\n{rendered}"
    );
    let expected = format!(
        "{}…",
        as_rendered_cells(&char_boundary_prefix(POISONED_ID, 11))
    );
    assert!(
        rendered.contains(&expected),
        "the title must cut the id on a character boundary and mark the cut, expected `{expected}`:\n{rendered}"
    );
    assert!(
        rendered.contains("example-alpha") && rendered.contains("example-gamma"),
        "both neighbouring cards must still render their titles:\n{rendered}"
    );

    // Property sweep: every character width, at every ASCII offset that moves
    // the cut inside a character. `session_id` is arbitrary bytes from the
    // socket, so no single fixture proves the render is boundary-safe.
    for filler in ['α', 'あ', '𝄞', '😀'] {
        for pad in 0..4usize {
            let id: String = "x".repeat(pad) + &filler.to_string().repeat(12);
            let mut session = poisoned.clone();
            session.session_id = id.clone();
            let card = buffer_to_text(&render_card_to_buffer(
                &session,
                None,
                Some(1),
                CardDensityKind::Normal,
                0,
                render_now(),
                false,
                80,
                CardDensityKind::Normal.rendered_height(),
            ));
            let want = format!("{}…", as_rendered_cells(&char_boundary_prefix(&id, 11)));
            assert!(
                card.contains(&want),
                "id `{id}` must render as `{want}`:\n{card}"
            );
        }
    }
}

/// Scenario: A hook posts a `display_name` carrying an ESC sequence, a NUL, a
/// DEL, an embedded newline and a right-to-left override, and a second hook
/// posts a 400-character one. Render both cards between healthy neighbours: the
/// names stored on the sessions must come back scrubbed and length-clamped, no
/// planted character may reach a rendered cell anywhere in the deck, and each
/// neighbouring card must still draw its own title and status badge. Then drive
/// the two writers of `ui.display_names`, the title source that wins over the
/// session's own name: a rename carrying a bidi override is refused so the card
/// keeps the label it had, and a hostile name replayed from a saved
/// `session.toml` is refused the same way, while an ordinary name still renames
/// and still restores.
#[spec("dashboard/pane/012")]
#[test]
fn pane_012_hostile_display_name_cannot_corrupt_the_card() {
    // Issue #670. `display_name` arrives in `event.metadata` over the hook
    // socket — a surface every agent on the deck can post to — and used to be
    // stored behind nothing but an is-empty filter, then drawn straight into a
    // card title. So this drives the real `AppState::apply_event` transition
    // instead of hand-building a `SessionState`: the defect is in the INGEST,
    // and a fixture that assigned `display_name` directly would keep passing
    // with the bug still in place.
    //
    // The blast radius is why the assertions run over a four-card deck rather
    // than the poisoned card alone. An ESC that reaches a cell is written to
    // the real terminal on flush, where it repaints whatever it likes; a
    // U+202E reorders the text after it, which on a stacked deck means the
    // neighbouring cards' titles.

    // Listed literally so the assertion never consults the sanitizer it is
    // checking. One representative of each class: ESC (C0, and the one that
    // starts an ANSI sequence), NUL, CR and LF, DEL, and a right-to-left
    // override — the last of which `char::is_control` does NOT catch.
    const PLANTED: [char; 6] = ['\u{1b}', '\u{0}', '\r', '\n', '\u{7f}', '\u{202e}'];
    const HOSTILE_NAME: &str = "\u{1b}[31m dispatch\u{0}-\u{202e}670 \u{7f}\r\nsweep";
    // Issue #833: a name whose ONLY planted character is the bidi override, so
    // it isolates the half of the policy a byte-level control-character check
    // cannot reach.
    const BIDI_RENAME: &str = "worker\u{202e}reganam";

    let mut state = AppState::default();
    let mut post = |session_id: &str, pane_id: &str, name: &str| {
        state.register_pane(pane_id.to_string());
        let mut metadata = HashMap::new();
        metadata.insert(DISPLAY_NAME_METADATA_KEY.to_string(), name.to_string());
        state.apply_event(AgentEvent {
            session_id: session_id.to_string(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::WaitingForInput,
            tool_name: None,
            tool_detail: None,
            cwd: Some("/home/dev/worker".to_string()),
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata,
            pane_id: Some(pane_id.to_string()),
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
        state
            .sessions
            .get(session_id)
            .expect("apply_event keys the session map on the producer's id verbatim")
            .clone()
    };

    let healthy_a = post("sess-alpha", "1", "example-alpha");
    let hostile = post("sess-hostile", "2", HOSTILE_NAME);
    // Well past `DISPLAY_NAME_MAX_LEN`, and multi-byte so the clamp has to snap
    // back to a character boundary instead of slicing one in half.
    let overlong_raw = "μ".repeat(400);
    let overlong = post("sess-overlong", "3", &overlong_raw);
    let healthy_b = post("sess-gamma", "4", "example-gamma");

    // --- ingest ------------------------------------------------------------
    let stored = hostile
        .display_name
        .as_deref()
        .expect("a name with printable content survives as a name");
    // The printable payload of the ESC sequence stays, by design: `[31m` is
    // ordinary text once the ESC that would have made a terminal act on it is
    // gone. Stripping the payload too would mean parsing ANSI, and would eat
    // legitimate names containing brackets.
    assert_eq!(
        stored, "[31m dispatch-670 sweep",
        "the stored name must be the scrubbed, trimmed text"
    );
    assert!(
        !stored.chars().any(char::is_control),
        "no control character may survive ingest: {stored:?}"
    );
    for c in PLANTED {
        assert!(
            !stored.contains(c),
            "U+{:04X} survived ingest: {stored:?}",
            c as u32
        );
    }

    let clamped = overlong
        .display_name
        .as_deref()
        .expect("an over-long name is repaired, not dropped");
    assert!(
        clamped.len() <= DISPLAY_NAME_MAX_LEN,
        "the stored name must be clamped to the daemon's own ceiling MARKER \
         INCLUDED, so it stays a name that ceiling's own gate would accept if it \
         ever came back the other way (Greptile, PR #902), got {} bytes",
        clamped.len()
    );
    let body = clamped
        .strip_suffix('…')
        .expect("a clamped name is marked as cut");
    assert!(
        body.chars().all(|c| c == 'μ'),
        "the clamp must snap back to a character boundary: {body:?}"
    );
    assert!(
        overlong_raw.len() > DISPLAY_NAME_MAX_LEN,
        "the fixture only exercises the clamp if it exceeds the ceiling"
    );

    // --- render ------------------------------------------------------------
    // Through `render_card_grid_to_buffer` — the seam that runs the deck's own
    // `ui.display_names.get(id).or(session.display_name)` resolution — with no
    // entry in `ui.display_names` for any of the four. That is the live
    // scheduler-spawn case this metadata key exists to serve, and the only one
    // in which `SessionState.display_name` titles a card at all.
    let cards: [(&SessionState, Option<&str>); 4] = [
        (&healthy_a, None),
        (&hostile, None),
        (&overlong, None),
        (&healthy_b, None),
    ];
    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 80, 40);
    let rendered = buffer_to_text(&buffer);

    // One status badge per card, so counting badges counts surviving cards.
    assert_eq!(
        rendered.matches("Needs Input").count(),
        4,
        "one hostile display name must not cost the other agents their cards:\n{rendered}"
    );
    // Asserted over the CELLS, not over `buffer_to_text`'s joined form — that
    // helper separates rows with a real `\n`, so a planted newline would hide
    // inside the separators it adds.
    let area = *buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            for c in buffer[(x, y)].symbol().chars() {
                assert!(
                    !c.is_control() && !PLANTED.contains(&c),
                    "U+{:04X} reached cell ({x}, {y}), where a flush writes it to the real \
                     terminal:\n{rendered}",
                    c as u32
                );
            }
        }
    }
    assert!(
        rendered.contains("dispatch-670 sweep"),
        "the readable remainder of the name must still title its card:\n{rendered}"
    );
    assert!(
        rendered.contains("example-alpha") && rendered.contains("example-gamma"),
        "both neighbouring cards must still render their own titles:\n{rendered}"
    );

    // --- the map that actually WINS at render (issue #833) ------------------
    // Everything above holds only while `ui.display_names` has no entry for the
    // card: `render_card_grid` PREFERS that map and merely falls back to
    // `SessionState.display_name`. So #670's ingest scrub defends exactly one of
    // the title's two sources, and the other has two writers of its own — the
    // daemon's `list_agents` echo (`session/live/007`) and the rename the
    // dashboard dispatch loop mirrors from a `RenameOutcome`.
    //
    // The rename writer is gated rather than sanitized, because the label it
    // stores must stay byte-identical to what the controller put on `Pane.name`
    // and queued for the daemon (PRD #76 M2.11 fixup 5). `RenameOutcome::applied`
    // is the single canonical way that outcome is derived, so what it refuses
    // never reaches the map.
    assert_eq!(
        RenameOutcome::applied(HOSTILE_NAME),
        RenameOutcome::Rejected,
        "a rename carrying control bytes must be refused, not mirrored into \
         ui.display_names"
    );
    // A bidi override ALONE is the case the gate's byte-level `>= 0x20 && != 0x7f`
    // test cannot see: U+202E encodes as three UTF-8 bytes that are each well
    // above the ASCII control range, so it walks through a check written to keep
    // exactly this class of character off the card.
    assert_eq!(
        RenameOutcome::applied(BIDI_RENAME),
        RenameOutcome::Rejected,
        "a rename carrying a bidi override must be refused — it reorders the \
         title text that follows it on the card"
    );
    // Control: the gate must still ACCEPT an ordinary name, trimmed. Without
    // this the two assertions above would also pass with renaming broken outright.
    assert_eq!(
        RenameOutcome::applied("  café-агент-日本語  "),
        RenameOutcome::Applied("café-агент-日本語".to_string()),
        "an ordinary UTF-8 name must still be accepted and trimmed"
    );

    // Render altitude for that writer: mirror the outcome exactly as the
    // dashboard dispatch loop does (`apply_rename_outcome`'s three arms), then
    // draw. A refused rename leaves the label the card already had, and no cell
    // may carry a planted character.
    let mut mirrored = Some("example-beta".to_string());
    match RenameOutcome::applied(BIDI_RENAME) {
        RenameOutcome::Applied(name) => mirrored = Some(name),
        RenameOutcome::Cleared => mirrored = None,
        RenameOutcome::Rejected => {}
    }
    let renamed: [(&SessionState, Option<&str>); 4] = [
        (&healthy_a, None),
        (&hostile, mirrored.as_deref()),
        (&overlong, None),
        (&healthy_b, None),
    ];
    let (buffer, _) = render_card_grid_to_buffer(&renamed, Some(0), 0, render_now(), 80, 40);
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("example-beta"),
        "a refused rename must leave the card titled as it was:\n{rendered}"
    );
    let area = *buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            for c in buffer[(x, y)].symbol().chars() {
                assert!(
                    !c.is_control() && !PLANTED.contains(&c),
                    "U+{:04X} reached cell ({x}, {y}) through ui.display_names — the \
                     title source that WINS over the session's own name:\n{rendered}",
                    c as u32
                );
            }
        }
    }

    // --- the THIRD writer of that map: a restored `session.toml` ------------
    // Found by auditing whether the two writers #833 names are the whole set.
    // They are not. The four session-restore sites in `run_tui` replay
    // `SavedPane.name` through `PaneController::rename_pane` — which resolves
    // the SAME `RenameOutcome` asserted above and stores nothing on a
    // `Rejected` — and then inserted the RAW saved string into `ui.pane_names`
    // regardless, from which the dashboard loop copies it into
    // `ui.display_names`. Same field, same winning map, same render seam, and
    // gated by neither. `mirror_saved_pane_name` is now the one way that
    // mirror happens, so what the controller refuses cannot enter the map from
    // a file either.
    let mut pane_display_names: HashMap<String, String> = HashMap::new();
    let mut pane_names: HashMap<String, String> = HashMap::new();
    mirror_saved_pane_name(&mut pane_display_names, &mut pane_names, "2", HOSTILE_NAME);
    mirror_saved_pane_name(&mut pane_display_names, &mut pane_names, "3", BIDI_RENAME);
    assert!(
        pane_names.is_empty() && pane_display_names.is_empty(),
        "a saved name the controller refuses must not reach the display maps: \
         {pane_names:?}"
    );
    // A legitimate saved name still restores, trimmed to exactly what the
    // controller put on `Pane.name` — the control without which the two
    // assertions above would pass on a mirror that stores nothing at all.
    mirror_saved_pane_name(
        &mut pane_display_names,
        &mut pane_names,
        "2",
        "  example-beta  ",
    );
    assert_eq!(
        pane_names.get("2").map(String::as_str),
        Some("example-beta")
    );

    // Render altitude: the dashboard loop copies `ui.pane_names` into
    // `ui.display_names`, so a card whose saved name was refused falls back to
    // the session's own scrubbed name and no cell carries a planted character.
    let restored: [(&SessionState, Option<&str>); 4] = [
        (&healthy_a, None),
        (&hostile, pane_names.get("2").map(String::as_str)),
        (&overlong, pane_names.get("3").map(String::as_str)),
        (&healthy_b, None),
    ];
    let (buffer, _) = render_card_grid_to_buffer(&restored, Some(0), 0, render_now(), 80, 40);
    let rendered = buffer_to_text(&buffer);
    assert!(
        rendered.contains("example-beta"),
        "a legitimate saved name must still title its restored card:\n{rendered}"
    );
    let area = *buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            for c in buffer[(x, y)].symbol().chars() {
                assert!(
                    !c.is_control() && !PLANTED.contains(&c),
                    "U+{:04X} reached cell ({x}, {y}) through a restored \
                     `session.toml` name:\n{rendered}",
                    c as u32
                );
            }
        }
    }
}

/// Scenario: Render a neutral session with a declared Codex identity, then
/// render the same card after it reports ClaudeCode. The declaration must fill
/// only the initial `No agent` badge and yield to the observed agent identity.
#[spec("dashboard/pane/013")]
#[test]
fn pane_013_declared_agent_fallback_yields_to_observed_agent() {
    let now = render_now();
    let mut session = SessionState {
        reporting_agent: None,
        session_id: "declared-agent".to_string(),
        agent_type: AgentType::None,
        cwd: Some("/home/dev/workspace".to_string()),
        status: SessionStatus::Idle,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: Some("pane-declared-agent".to_string()),
        agent_id: Some("agent-declared-agent".to_string()),
        display_name: Some("reviewer".to_string()),
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    };
    let density = CardDensityKind::Normal;
    let render = |session: &SessionState, declared_agent_type: Option<&AgentType>| {
        buffer_to_text(&render_card_with_declared_agent_to_buffer(
            session,
            Some("reviewer"),
            Some(1),
            density,
            0,
            render_now(),
            false,
            UiMode::Normal,
            declared_agent_type,
            80,
            density.rendered_height(),
        ))
    };

    let declared = render(&session, Some(&AgentType::Codex));
    assert!(
        declared.contains("Codex · reviewer"),
        "an unidentified session must render its declared Codex badge:\n{declared}"
    );
    assert!(
        !declared.contains("No agent"),
        "a declared Codex pane must not retain the placeholder badge or status:\n{declared}"
    );

    session.agent_type = AgentType::ClaudeCode;
    let observed = render(&session, Some(&AgentType::Codex));
    assert!(
        observed.contains("ClaudeCode · reviewer"),
        "an observed ClaudeCode identity must override the Codex declaration:\n{observed}"
    );
    assert!(
        !observed.contains("Codex"),
        "a stale declaration must not relabel an agent that identified itself:\n{observed}"
    );

    session.agent_type = AgentType::None;
    let baseline = render(&session, None);
    assert!(
        baseline.contains("No agent"),
        "without an observation or declaration the pre-#308 placeholder remains:\n{baseline}"
    );
}

/// Scenario: A hook posts a `ToolStart` whose `tool_name` and `tool_detail`
/// carry an ESC sequence, a NUL, a CR/LF pair, a DEL and a right-to-left
/// override, and a second whose detail is 100 KiB long. Render all four cards:
/// the hostile card's tool line must draw its readable remainder with no
/// planted character in any cell anywhere in the deck, the over-long detail
/// must be stored clamped, and both neighbouring cards must keep their own
/// titles and status badges.
#[spec("dashboard/pane/014")]
#[test]
fn pane_014_hostile_tool_text_cannot_corrupt_the_card() {
    // Issue #833 gap 2. `tool_name` / `tool_detail` arrive on the hook socket —
    // the same surface `dashboard/pane/012` covers for `display_name` — and
    // `apply_event` stored them verbatim on both the session's `active_tool`
    // and the `recent_events` journal the card's tool line is drawn from. The
    // asymmetry that made this a gap rather than a design choice: the SAME two
    // strings arriving over the daemon's `list_agents` echo are scrubbed and
    // clamped at the wire boundary (`session/live/007`), so the live ingest was
    // the one unprotected half of one field's two routes.
    //
    // Drives the real `AppState::apply_event` transition rather than assigning
    // `active_tool` on a fixture, for the reason `pane_012` gives: the defect is
    // in the ingest, and a hand-built fixture would keep passing with it.
    const PLANTED: [char; 6] = ['\u{1b}', '\u{0}', '\r', '\n', '\u{7f}', '\u{202e}'];
    const HOSTILE_TOOL: &str = "Ba\u{1b}[31msh\u{0}";
    const HOSTILE_DETAIL: &str = "src/\u{202e}gnidaer\u{7f}\r\n rm -rf /";

    let mut state = AppState::default();
    let mut post = |session_id: &str, pane_id: &str, tool: &str, detail: &str| {
        state.register_pane(pane_id.to_string());
        state.apply_event(AgentEvent {
            session_id: session_id.to_string(),
            agent_type: AgentType::ClaudeCode,
            event_type: EventType::ToolStart,
            tool_name: Some(tool.to_string()),
            tool_detail: Some(detail.to_string()),
            cwd: Some("/home/dev/worker".to_string()),
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: HashMap::new(),
            pane_id: Some(pane_id.to_string()),
            agent_id: None,
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        });
        state
            .sessions
            .get(session_id)
            .expect("apply_event keys the session map on the producer's id verbatim")
            .clone()
    };

    let healthy_a = post("sess-alpha", "1", "Read", "example-alpha.rs");
    let hostile = post("sess-hostile", "2", HOSTILE_TOOL, HOSTILE_DETAIL);
    // Well past the wire boundary's own 64 KiB ceiling, and multi-byte so the
    // clamp has to snap back to a character boundary instead of slicing one.
    let overlong_raw = "μ".repeat(100_000);
    let overlong = post("sess-overlong", "3", "Edit", &overlong_raw);
    let healthy_b = post("sess-gamma", "4", "Grep", "example-gamma.rs");

    // --- ingest ------------------------------------------------------------
    let tool = hostile
        .active_tool
        .as_ref()
        .expect("a ToolStart with a name records an active tool");
    // The printable payload of the ESC sequence stays, by design and for the
    // same reason `pane_012` keeps `[31m`: once the ESC is gone the rest is
    // ordinary text, and stripping it would mean parsing ANSI.
    assert_eq!(
        tool.name, "Ba[31msh",
        "the stored tool name must be the scrubbed text"
    );
    assert_eq!(
        tool.detail.as_deref(),
        Some("src/gnidaer rm -rf /"),
        "the stored tool detail must be the scrubbed text"
    );
    for c in PLANTED {
        assert!(
            !tool.name.contains(c) && !tool.detail.as_deref().unwrap_or_default().contains(c),
            "U+{:04X} survived ingest: {:?} / {:?}",
            c as u32,
            tool.name,
            tool.detail
        );
    }
    let clamped = overlong
        .active_tool
        .as_ref()
        .and_then(|t| t.detail.as_deref())
        .expect("an over-long detail is repaired, not dropped");
    assert!(
        clamped.len() <= MAX_TOOL_TEXT_BYTES,
        "the stored detail must be clamped to the ingest ceiling MARKER \
         INCLUDED, matching the strict clamp the same two strings get on the \
         daemon-echo route (Greptile, PR #902), got {} bytes",
        clamped.len()
    );
    let body = clamped
        .strip_suffix('…')
        .expect("a clamped detail is marked as cut");
    assert!(
        body.chars().all(|c| c == 'μ'),
        "the clamp must snap back to a character boundary"
    );

    // --- render ------------------------------------------------------------
    let cards: [(&SessionState, Option<&str>); 4] = [
        (&healthy_a, Some("example-alpha")),
        (&hostile, Some("example-hostile")),
        (&overlong, Some("example-overlong")),
        (&healthy_b, Some("example-gamma")),
    ];
    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 80, 40);
    let rendered = buffer_to_text(&buffer);

    // One status badge per card, so counting badges counts surviving cards.
    assert_eq!(
        rendered.matches("Working").count(),
        4,
        "one hostile tool line must not cost the other agents their cards:\n{rendered}"
    );
    // Asserted over the CELLS, not over `buffer_to_text`'s joined form — that
    // helper separates rows with a real `\n`, so a planted newline would hide
    // inside the separators it adds.
    let area = *buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            for c in buffer[(x, y)].symbol().chars() {
                assert!(
                    !c.is_control() && !PLANTED.contains(&c),
                    "U+{:04X} reached cell ({x}, {y}), where a flush writes it to the real \
                     terminal:\n{rendered}",
                    c as u32
                );
            }
        }
    }
    assert!(
        rendered.contains("Ba[31msh — src/gnidaer rm -rf /"),
        "the readable remainder of the tool line must still render:\n{rendered}"
    );
    assert!(
        rendered.contains("Read — example-alpha.rs")
            && rendered.contains("Grep — example-gamma.rs"),
        "both neighbouring cards must still render their own tool lines:\n{rendered}"
    );
}

/// Scenario: Render a card whose display name is `项目目录管理` — six characters
/// but twelve terminal columns — into a 40-column Normal-density buffer, where
/// the title region is only 26 columns wide. The card's top border must show the
/// name cut short and marked with an `…` that is itself inside the budget, with
/// the `● Thinking` badge still whole beside it, instead of the full name
/// running over the badge and being bare-clipped at the right edge. An ASCII
/// name of the same character count renders untouched, and a name of eight
/// `❤️` — one column per `char`, two as drawn — is cut and marked the same way.
#[spec("dashboard/pane/015")]
#[test]
fn pane_015_wide_title_is_ellipsized_within_the_column_budget() {
    // Issue #357. `truncate_styled_segments` budgeted Unicode scalar values
    // while its caller's budget is a slice of the card rectangle — cells on one
    // row. `项目目录管理` is 6 scalars against 12 columns, so the whole title
    // (` 1 `, the `ClaudeCode` badge and ` · 项目目录管理 `) measured 23
    // "characters" inside a 26-cell budget and was returned untouched at 29
    // columns; ratatui then clipped the overhang at the right edge with no `…`,
    // so the card gave no sign it had shortened anything.
    //
    // 40 columns is chosen for what it leaves rather than as a round number: the
    // badge (` ● Thinking ` = 12 cells) and the two borders take 14, leaving 26
    // for the title — which the ASCII control fits and the CJK name does not.
    const WIDTH: u16 = 40;
    let density = CardDensityKind::Normal;

    let wide = buffer_to_text(&render_card_to_buffer(
        &card_stats_session("/home/dev/example-project"),
        Some("项目目录管理"),
        Some(1),
        density,
        0,            // animation tick
        render_now(), // render instant
        false,        // not selected
        WIDTH,
        density.rendered_height(),
    ));
    let title_row = wide.lines().next().expect("the card draws a top border");

    assert!(
        title_row.contains('…'),
        "a name too wide for the title region must be marked as cut:\n{wide}"
    );
    assert!(
        !title_row.contains('管') && !title_row.contains('理'),
        "the characters past the budget must be dropped, not drawn over the badge:\n{wide}"
    );
    // The badge is right-aligned on the same row, so an over-wide title shows up
    // as the badge losing cells to it.
    assert!(
        title_row.contains("● Thinking"),
        "the status badge must survive the title beside it:\n{wide}"
    );
    // Cells, not display columns: `buffer_to_text` joins a wide glyph's second
    // (padding) cell in as a space, so the row holds exactly one `char` per cell
    // and counting them is counting the card's width. A title that overran would
    // have had to take cells from the badge to fit.
    assert_eq!(
        title_row.chars().count(),
        WIDTH as usize,
        "the top border must occupy exactly the card's width:\n{wide}"
    );

    // The control: six ASCII characters are six columns, so the same card at the
    // same width draws the name whole and marks nothing. This is the property
    // that keeps every committed card snapshot from churning.
    let ascii = buffer_to_text(&render_card_to_buffer(
        &card_stats_session("/home/dev/example-project"),
        Some("abcdef"),
        Some(1),
        density,
        0,
        render_now(),
        false,
        WIDTH,
        density.rendered_height(),
    ));
    let ascii_title_row = ascii.lines().next().expect("the card draws a top border");
    assert!(
        ascii_title_row.contains("· abcdef") && !ascii_title_row.contains('…'),
        "an ASCII name inside the budget renders untouched:\n{ascii}"
    );

    // A name whose glyphs are grapheme CLUSTERS wider than their `char`s:
    // `❤️` is U+2764 + VARIATION SELECTOR-16, one column summed per `char` and
    // two as ratatui draws it. Eight of them are 16 columns, past what the
    // title's 26-cell region has left once the 16-cell prefix is paid for, so
    // the cut must be marked. Budgeting per `char` measured them at 8, passed
    // the title whole, and the badge was drawn over its tail — no `…`, no
    // border fill, the CJK symptom again, on input the char count had handled.
    let hearts = buffer_to_text(&render_card_to_buffer(
        &card_stats_session("/home/dev/example-project"),
        Some(&"❤\u{fe0f}".repeat(8)),
        Some(1),
        density,
        0,
        render_now(),
        false,
        WIDTH,
        density.rendered_height(),
    ));
    let hearts_title_row = hearts.lines().next().expect("the card draws a top border");
    assert!(
        hearts_title_row.contains('…') && hearts_title_row.contains("● Thinking"),
        "a name of VS16 emoji too wide for the title region must be marked as cut:\n{hearts}"
    );

    insta::assert_snapshot!(wide);
}

// ---------------------------------------------------------------------------
// dashboard/grid — the card grid's joint column/density layout (issue #588)
// ---------------------------------------------------------------------------

/// The seven roles of the orchestration that reported issue #588, in the order
/// its `.dot-agent-deck.toml` listed them. Positions 6 and 7 — `researcher` and
/// `documenter` — are the two that were never painted.
const REPORTED_ROLES: [&str; 7] = [
    "orchestrator",
    "developer",
    "tester",
    "reviewer",
    "releaser",
    "researcher",
    "documenter",
];

/// One live role card, active at `render_now()` — the instant the grid is
/// rendered at — so its bottom border reads `Last: 0s` (issue #413).
fn role_session(index: usize, role: &str) -> SessionState {
    let now = render_now();
    SessionState {
        reporting_agent: None,
        session_id: format!("sess-role-{index:02}"),
        agent_type: AgentType::ClaudeCode,
        cwd: Some("/home/dev/dot-agent-deck".to_string()),
        status: SessionStatus::Idle,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: Some(format!("pane-role-{index:02}")),
        agent_id: Some(format!("agent-role-{index:02}")),
        display_name: Some(role.to_string()),
        shell_synthetic_working: false,
        native_hooks_reported: false,
        last_native_hook_at: None,
        resting_compaction: None,
        orchestration_orphaned: false,
        subagent_wait: None,
        output_set_status: false,
        startup_question: None,
        pending_question: None,
        pull_request: None,
        pull_request_revision: 0,
        incarnation: Default::default(),
    }
}

fn reported_role_sessions() -> Vec<SessionState> {
    REPORTED_ROLES
        .iter()
        .enumerate()
        .map(|(i, role)| role_session(i, role))
        .collect()
}

fn as_cards(sessions: &[SessionState]) -> Vec<(&SessionState, Option<&str>)> {
    sessions
        .iter()
        .map(|s| (s, s.display_name.as_deref()))
        .collect()
}

/// How many cards the buffer actually shows: each card contributes exactly one
/// top-left corner — `┌`, or `┏` when it is selected and drawn thick.
///
/// Counted from the drawn cells rather than asked of the layout code, so every
/// assertion built on it is a statement about what reached the screen.
fn drawn_cards(rendered: &str) -> usize {
    rendered
        .lines()
        .map(|line| line.matches('┌').count() + line.matches('┏').count())
        .sum()
}

/// How many card columns the buffer shows, from the widest card row. Same
/// corner-counting witness as [`drawn_cards`], per row instead of in total.
fn drawn_columns(rendered: &str) -> usize {
    rendered
        .lines()
        .map(|line| line.matches('┌').count() + line.matches('┏').count())
        .max()
        .unwrap_or(0)
}

/// Scenario: Render the reported seven-role orchestration into a 90x27 deck —
/// too short for seven single-column cards at any density — and assert every one
/// of the seven role names is on screen. A 90x60 control deck, which already
/// fitted them before the fix, renders the same seven.
#[spec("dashboard/grid/001")]
#[test]
fn grid_001_short_deck_still_paints_every_role() {
    let sessions = reported_role_sessions();
    let cards = as_cards(&sessions);

    // The reported geometry. 27 rows less the title and stats-bar rows leaves
    // 25 for cards; seven single-column Compact cards need 7*5 = 35, so the old
    // width-only column choice sliced to the five rows that fit and painted
    // `orchestrator … releaser`, dropping `researcher` and `documenter`. Two
    // columns need only 7.div_ceil(2) * 5 = 20 rows, and 90 columns is two cards
    // of 45 — comfortably past MIN_CARD_W.
    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 90, 27);
    let rendered = buffer_to_text(&buffer);

    for role in REPORTED_ROLES {
        assert!(
            rendered.contains(role),
            "every role of a seven-role orchestration must be painted on a 90x27 deck; \
             `{role}` is missing:\n{rendered}"
        );
    }
    assert_eq!(
        drawn_cards(&rendered),
        REPORTED_ROLES.len(),
        "no card may be sliced off when a layout exists that fits them all:\n{rendered}"
    );
    assert_eq!(
        drawn_columns(&rendered),
        2,
        "fitting seven cards in 25 rows takes a second column:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);

    // Control: the same seven roles on a deck tall enough that one column always
    // fitted them. If this one failed too, the fixture — not the height — would
    // be what the assertion above is really measuring.
    let (tall_buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 90, 60);
    let tall = buffer_to_text(&tall_buffer);
    for role in REPORTED_ROLES {
        assert!(
            tall.contains(role),
            "control: a tall deck must still paint `{role}`:\n{tall}"
        );
    }
    assert_eq!(
        drawn_columns(&tall),
        1,
        "control: a deck that already fits one column must keep one column — \
         widening is only ever spent on completeness:\n{tall}"
    );
    assert_eq!(drawn_cards(&tall), REPORTED_ROLES.len());
}

/// Scenario: Sweep deck geometries from one column to an escalated two, and for
/// each compare `UiState::columns` — the value left/right card navigation reads
/// — against the number of card columns actually drawn in the buffer. Selection
/// movement and the rendered grid must never disagree about the column count.
#[spec("dashboard/grid/002")]
#[test]
fn grid_002_nav_columns_match_the_drawn_grid() {
    let sessions = reported_role_sessions();

    // (cards, width, height, what the case exercises)
    let cases: [(usize, u16, u16, &str); 6] = [
        (3, 90, 40, "narrow deck, everything fits in one column"),
        (
            7,
            90,
            60,
            "narrow deck, tall enough for seven single-column cards",
        ),
        (
            7,
            90,
            27,
            "narrow deck escalated to two columns to fit all seven",
        ),
        (7, 120, 27, "wide deck already at two columns"),
        (7, 200, 20, "three columns from width alone"),
        (
            7,
            90,
            12,
            "nothing fits — the grid stays sliced at one column",
        ),
    ];

    for (count, width, height, what) in cases {
        let cards = as_cards(&sessions[..count]);
        let (buffer, probe) =
            render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), width, height);
        let rendered = buffer_to_text(&buffer);
        assert_eq!(
            probe.nav_columns,
            drawn_columns(&rendered),
            "{what}: card navigation reads {} columns while {} were drawn at {width}x{height} \
             — arrow-key movement would step somewhere the user is not looking:\n{rendered}",
            probe.nav_columns,
            drawn_columns(&rendered),
        );
    }
}

/// Scenario: Render seven roles into a 90x12 deck, too small for them at any
/// column count the width allows, and assert the two cards that do fit are
/// accompanied by a `(↓5)` marker in the title. A hidden role must never be
/// silently indistinguishable from a role that failed to start.
#[spec("dashboard/grid/003")]
#[test]
fn grid_003_unavoidable_overflow_is_signalled() {
    let sessions = reported_role_sessions();
    let cards = as_cards(&sessions);

    // 12 rows less title and stats bar leaves 10: two Compact cards. Two columns
    // would need 7.div_ceil(2) * 5 = 20, so no layout 90 columns allows fits.
    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 90, 12);
    let rendered = buffer_to_text(&buffer);
    let title = rendered.lines().next().expect("a rendered title row");

    assert_eq!(
        drawn_cards(&rendered),
        2,
        "fixture must genuinely overflow — five of the seven cards unpainted — \
         or this test proves nothing:\n{rendered}"
    );
    assert!(
        title.contains("(↓5)"),
        "a sliced grid must count the cards it is not showing in its title:\n{title}"
    );
    assert!(
        title.contains("7 agent(s)"),
        "the title must still name the full role count:\n{title}"
    );
    assert_eq!(
        drawn_columns(&rendered),
        1,
        "when no layout fits, the deck keeps the columns it has always had — \
         narrowing every card buys nothing once completeness is out of reach:\n{rendered}"
    );
    insta::assert_snapshot!(rendered);

    // Scrolled to the bottom: the marker must flip to counting what is above.
    let (scrolled, _) = render_card_grid_to_buffer(&cards, Some(6), 0, render_now(), 90, 12);
    let scrolled_title = buffer_to_text(&scrolled)
        .lines()
        .next()
        .expect("a rendered title row")
        .to_string();
    assert!(
        scrolled_title.contains("(↑5)"),
        "selecting the last card scrolls five cards above the window, and the \
         title must say so:\n{scrolled_title}"
    );
}

// ---------------------------------------------------------------------------
// dashboard/density — the 3-row Minimal tier (issue #1568)
// ---------------------------------------------------------------------------

/// The height of every card in a SINGLE-COLUMN grid, top to bottom, read off
/// the drawn border corners: a card runs from a row whose first cell is a
/// top-left corner (`┌`, or `┏` when selected) to the next row whose first cell
/// is a bottom-left corner (`└` / `┗`). Measured from the buffer rather than
/// asked of the layout code, like [`drawn_cards`].
fn single_column_card_heights(rendered: &str) -> Vec<usize> {
    let mut heights = Vec::new();
    let mut top = None;
    for (y, line) in rendered.lines().enumerate() {
        match line.chars().next() {
            Some('┌' | '┏') => top = Some(y),
            Some('└' | '┗') => {
                if let Some(t) = top.take() {
                    heights.push(y - t + 1);
                }
            }
            _ => {}
        }
    }
    heights
}

/// The rendered card whose top border carries `name`, as its rows — so an
/// assertion can talk about one card of a grid without depending on where in
/// the buffer the layout put it.
fn card_rows<'a>(rendered: &'a str, name: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = rendered.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains(name))
        .unwrap_or_else(|| panic!("no card titled {name:?}:\n{rendered}"));
    let bottom = lines[top..]
        .iter()
        .position(|line| line.starts_with('└') || line.starts_with('┗'))
        .unwrap_or_else(|| panic!("card {name:?} has no bottom border:\n{rendered}"));
    lines[top..=top + bottom].to_vec()
}

/// Scenario: Render the seven-role orchestration into a 79-column deck — one
/// column, since 79 columns cannot hold two cards — that is 25 rows tall, too
/// short for seven 5-row Compact cards. Every card is drawn at 3 rows with its
/// name and status on the top border, its `Dir:` row, and `Last:` / `Tools:`
/// counters on the bottom border, and nothing scrolls. A 37-row control deck,
/// where Compact fits, still draws every card at Compact's 5 rows.
#[spec("dashboard/density/006")]
#[test]
fn density_006_minimal_cards_replace_scrolling_when_compact_cannot_fit() {
    let sessions = reported_role_sessions();
    let cards = as_cards(&sessions);

    // Control first: 37 rows leaves 35 for cards, exactly seven Compact cards.
    // The snapshot pins that a deck which fits at Compact renders exactly as it
    // did before the Minimal tier existed.
    let (control_buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 79, 37);
    let control = buffer_to_text(&control_buffer);
    assert_eq!(
        single_column_card_heights(&control),
        vec![5; REPORTED_ROLES.len()],
        "control: a deck that fits at Compact keeps its 5-row cards:\n{control}"
    );
    assert!(
        !control.lines().next().unwrap_or_default().contains('↓'),
        "control: nothing is hidden:\n{control}"
    );
    insta::assert_snapshot!("density_006_compact_control", control);

    // 25 rows leaves 23: seven Compact cards need 35, seven Minimal cards 21.
    let (buffer, probe) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 79, 25);
    let rendered = buffer_to_text(&buffer);
    let title = rendered.lines().next().expect("a rendered title row");

    assert_eq!(probe.nav_columns, 1, "79 columns holds one card column");
    assert_eq!(
        single_column_card_heights(&rendered),
        vec![3; REPORTED_ROLES.len()],
        "every card must be drawn, each at the 3-row Minimal height:\n{rendered}"
    );
    assert!(
        !title.contains('↓') && !title.contains('↑'),
        "Minimal replaces scrolling, so no card may be hidden:\n{title}"
    );
    for role in REPORTED_ROLES {
        let card = card_rows(&rendered, role);
        assert_eq!(
            card.len(),
            3,
            "{role}: a Minimal card is 3 rows:\n{rendered}"
        );
        assert!(
            card[0].contains("Idle"),
            "{role}: the top border keeps the status badge:\n{rendered}"
        );
        assert!(
            card[1].contains("Dir:  dot-agent-deck"),
            "{role}: the middle row is the Dir row:\n{rendered}"
        );
        assert!(
            card[2].contains("Last:") && card[2].contains("Tools:"),
            "{role}: the bottom border keeps its counters:\n{rendered}"
        );
    }
    insta::assert_snapshot!("density_006_minimal", rendered);
}

/// Scenario: Render the seven-role deck at the Minimal height with the second
/// role Blocked on depleted credits and the third orphaned. Each of those two
/// cards shows its status row where the `Dir:` row would be, because a 3-row
/// card has no spare row and the status matters more than the directory; the
/// other five cards keep their `Dir:` row.
#[spec("dashboard/density/007")]
#[test]
fn density_007_minimal_status_row_takes_the_dir_rows_place() {
    let mut sessions = reported_role_sessions();
    sessions[1].status = SessionStatus::Blocked;
    sessions[1].blocked = Some(BlockedReason {
        kind: BlockedKind::CreditsDepleted,
        detected_at_ms: render_now().timestamp_millis(),
        detail: None,
        resets_at_ms: None,
    });
    sessions[2].orchestration_orphaned = true;
    let cards = as_cards(&sessions);

    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 79, 25);
    let rendered = buffer_to_text(&buffer);
    assert_eq!(
        single_column_card_heights(&rendered),
        vec![3; REPORTED_ROLES.len()],
        "the fixture must land in the Minimal tier:\n{rendered}"
    );

    let blocked = card_rows(&rendered, REPORTED_ROLES[1]);
    assert!(
        blocked[0].contains("Blocked"),
        "the Blocked badge stays on the top border:\n{rendered}"
    );
    assert!(
        blocked[1].contains('⚠') && blocked[1].contains("Credits"),
        "a Minimal Blocked card shows its reason in the middle row:\n{rendered}"
    );
    assert!(
        !blocked[1].contains("Dir:"),
        "the Blocked reason takes the Dir row's place:\n{rendered}"
    );

    let orphaned = card_rows(&rendered, REPORTED_ROLES[2]);
    assert!(
        orphaned[1].contains("Orphaned — delegation unavailable"),
        "a Minimal orphaned card shows its status in the middle row:\n{rendered}"
    );
    assert!(
        !orphaned[1].contains("Dir:"),
        "the Orphaned row takes the Dir row's place:\n{rendered}"
    );

    for role in [0, 3, 4, 5, 6].map(|i| REPORTED_ROLES[i]) {
        assert!(
            card_rows(&rendered, role)[1].contains("Dir:"),
            "{role}: a card with no status row keeps its Dir row:\n{rendered}"
        );
    }
    insta::assert_snapshot!(rendered);
}

/// Scenario: Render the seven-role deck into a 79x20 deck, too short for seven
/// cards even at the 3-row Minimal height. The grid scrolls exactly as it did
/// before Minimal existed: three 5-row Compact cards are drawn and the title
/// counts the four below the window.
#[spec("dashboard/density/008")]
#[test]
fn density_008_a_deck_too_large_for_minimal_scrolls_at_compact() {
    let sessions = reported_role_sessions();
    let cards = as_cards(&sessions);

    // 20 rows leaves 18: seven Minimal cards need 21.
    let (buffer, _) = render_card_grid_to_buffer(&cards, Some(0), 0, render_now(), 79, 20);
    let rendered = buffer_to_text(&buffer);
    let title = rendered.lines().next().expect("a rendered title row");

    assert_eq!(
        single_column_card_heights(&rendered),
        vec![5; 3],
        "an overflowing deck keeps Compact's 5-row cards, three of which fit:\n{rendered}"
    );
    assert!(
        title.contains("(↓4)"),
        "the title counts the cards below the window:\n{title}"
    );
    insta::assert_snapshot!(rendered);
}

/// Scenario: Feed Inbox broadcasts through the real TUI subscriber, followed by ordinary tool events as ordered ingestion barriers. The rendered card must count a queued message once, keep that count when fetched, and replace it with delivered on acknowledgement without a ListAgents refresh.
#[spec("inbox/status/011")]
#[cfg(unix)]
#[test]
fn status_011_live_subscriber_updates_the_rendered_inbox_card() {
    use dot_agent_deck::daemon_client::DaemonClient;
    use dot_agent_deck::daemon_protocol::{
        AttachRequest, AttachResponse, KIND_EVENT, KIND_REQ, KIND_RESP, read_frame, write_frame,
    };
    use dot_agent_deck::event::BroadcastMsg;
    use dot_agent_deck::event_subscriber::{SubscriberConfig, run};
    use std::time::Duration;

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let root = test_temp::tempdir().unwrap();
        let socket = root.path().join("inbox.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let (send, mut batches) = tokio::sync::mpsc::unbounded_channel::<Vec<BroadcastMsg>>();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (kind, payload) = read_frame(&mut stream).await.unwrap().unwrap();
            assert_eq!(kind, KIND_REQ);
            let request = serde_json::from_slice::<AttachRequest>(&payload).unwrap();
            // The ordered first-subscription path probes capabilities before
            // subscribing. An old daemon advertises none and receives the plain
            // subscription on the next connection. Also accept the pre-probe
            // subscriber so this test keeps its rendered-card claim on either
            // side of that production change. The probe is also the protocol
            // check (PRD #1666 part 2), so it is answered on this build's
            // protocol, as any daemon a subscription may follow does.
            let request = if matches!(request, AttachRequest::Hello { .. }) {
                let hello = AttachResponse::hello(dot_agent_deck::daemon_protocol::PROTOCOL_VERSION);
                write_frame(&mut stream, KIND_RESP, &serde_json::to_vec(&hello).unwrap())
                    .await.unwrap();
                drop(stream);
                stream = listener.accept().await.unwrap().0;
                let (kind, payload) = read_frame(&mut stream).await.unwrap().unwrap();
                assert_eq!(kind, KIND_REQ);
                serde_json::from_slice::<AttachRequest>(&payload).unwrap()
            } else {
                request
            };
            assert!(matches!(
                request,
                AttachRequest::SubscribeEvents { .. }
            ));
            write_frame(&mut stream, KIND_RESP, &serde_json::to_vec(&AttachResponse::ok()).unwrap())
                .await.unwrap();
            while let Some(batch) = batches.recv().await {
                for event in batch {
                    write_frame(&mut stream, KIND_EVENT, &serde_json::to_vec(&event).unwrap())
                        .await.unwrap();
                }
            }
        });
        let mut app = AppState::default();
        app.register_pane("pane-card-stats".into());
        let session = card_stats_session("/home/dev/api-svc");
        app.sessions.insert(session.session_id.clone(), session);
        let state = Arc::new(tokio::sync::RwLock::new(app));
        let subscriber = tokio::spawn(run(DaemonClient::new(socket), state.clone(), SubscriberConfig::default()));
        for (index, (pane, message_state, expected)) in [
            ("foreign-pane", "queued", ""),
            ("pane-card-stats", "queued", "✉1"),
            ("pane-card-stats", "queued", "✉1"),
            ("pane-card-stats", "fetched", "✉1"),
            ("pane-card-stats", "acknowledged", "delivered"),
        ].into_iter().enumerate() {
            let barrier = format!("InboxBarrier{index}");
            let notice: BroadcastMsg = serde_json::from_value(serde_json::json!({
                "kind":"inbox", "pane_id":pane, "agent_id":"agent-card-stats",
                "message_id":"m-k3xzq2ab-0f3c9a71d2e4b850", "subject":"review fixture",
                "from_label":"the orchestrator", "state":message_state
            })).unwrap();
            let event = AgentEvent {
                session_id: "sess-card-stats".into(), agent_type: AgentType::ClaudeCode,
                event_type: EventType::ToolStart, tool_name: Some(barrier.clone()), tool_detail: None,
                cwd: None, timestamp: render_now() + chrono::Duration::seconds(index as i64),
                user_prompt: None, metadata: HashMap::new(), pane_id: Some("pane-card-stats".into()),
                agent_id: Some("agent-card-stats".into()), agent_version: None,
                schema_version: None, live_target: None,
                background: None,
                background_revision: None,
            };
            send.send(vec![notice, BroadcastMsg::Event(event)]).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if state.read().await.sessions["sess-card-stats"].active_tool.as_ref()
                        .is_some_and(|tool| tool.name == barrier) { break; }
                    tokio::task::yield_now().await;
                }
            }).await.expect("ordinary event after Inbox must be applied as an ingestion barrier");
            let app = state.read().await;
            let rendered = buffer_to_text(&render_card_to_buffer(
                &app.sessions["sess-card-stats"], Some("api-svc"), Some(1),
                CardDensityKind::Normal, 0, render_now(), false, 80,
                CardDensityKind::Normal.rendered_height(),
            ));
            if expected.is_empty() {
                assert!(!rendered.contains("✉1"), "foreign inbox notice changed this card:\n{rendered}");
            } else {
                assert!(rendered.contains(expected), "live Inbox {message_state} must render {expected} after its ingestion barrier:\n{rendered}");
                assert!(!rendered.contains("✉2"), "duplicate/transition counted twice:\n{rendered}");
            }
            if message_state == "acknowledged" {
                assert!(!rendered.contains("✉1"), "acknowledged message still pending:\n{rendered}");
            }
        }
        subscriber.abort();
        server.abort();
    });
}

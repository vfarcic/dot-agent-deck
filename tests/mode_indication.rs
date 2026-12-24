//! L1 coverage for the persistent current-mode indicators.
//!
//! These tests exercise the production `TerminalWidget` and bottom-bar render
//! paths in process. The frame-level hardware-cursor test uses a dedicated
//! TestBackend seam because `Frame::set_cursor_position` has no buffer cell to
//! inspect.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dot_agent_deck::agent_pty::PTY_RESIZE_DIM_MAX;
use dot_agent_deck::embedded_pane::EmbeddedPaneController;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::keybindings::KeybindingConfig;
use dot_agent_deck::state::{SessionState, SessionStatus};
use dot_agent_deck::terminal_widget::TerminalWidget;
use dot_agent_deck::ui::{
    BannerTier, COMMAND_BANNER_TTL, CardDensityKind, CommandBannerSignal, CommandBannerState,
    CommandBannerVisibility, ENTER_ALTERNATE_SCREEN, LEAVE_ALTERNATE_SCREEN, ReconcileSeamPane,
    SCROLL_NOTICE_MIN_SCREENFULS, SCROLL_NOTICE_SHORT, SCROLL_NOTICE_TEXT, SCROLL_SEAM_COLS,
    SCROLL_SEAM_ROWS, UiMode, command_banner_tier, observe_command_banner_key_burst,
    observe_dashboard_geometry, observe_focused_agent_key_scroll,
    observe_focused_agent_mouse_scroll, observe_focused_agent_without_scroll,
    observe_pane_input_scrollback_reconcile, observe_pane_input_without_focused_pane,
    observe_scroll_notice_lifecycle, observe_wheel_routing, render_button_bar_for_mode_to_buffer,
    render_button_bar_to_buffer, render_button_bar_with_bindings_to_buffer,
    render_card_for_mode_to_buffer, render_card_to_buffer, render_command_banner_pane_to_buffer,
    render_focused_pane_cursor_for_mode_to_position, synthetic_decstbm_repaint_stream,
    synthetic_scrollable_history_stream,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::Widget;
use spec::spec;

const COMMAND_CHIP: &str = " COMMAND ";
const TYPING_CHIP: &str = " TYPING ";

fn buffer_to_text(buffer: &Buffer) -> String {
    let area = buffer.area();
    rect_to_text(buffer, *area)
}

fn rect_to_text(buffer: &Buffer, rect: Rect) -> String {
    (0..rect.height)
        .map(|row| {
            (0..rect.width)
                .map(|col| buffer[(rect.x + col, rect.y + row)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn buffer_to_styled_text(buffer: &Buffer) -> String {
    fn flush(line: &mut String, style: ratatui::style::Style, run: &str) {
        if run.trim().is_empty() && style == ratatui::style::Style::default() {
            return;
        }
        let _ = write!(line, "[{style:?}]{run:?} ");
    }

    let area = buffer.area();
    let mut out = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        let mut run = String::new();
        let mut run_style = buffer[(0, y)].style();
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            if cell.style() != run_style {
                flush(&mut line, run_style, &run);
                run.clear();
                run_style = cell.style();
            }
            run.push_str(cell.symbol());
        }
        flush(&mut line, run_style, &run);
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn plainly_streamed_scroll_fixture() -> Vec<u8> {
    let minimum =
        SCROLL_NOTICE_MIN_SCREENFULS * u64::from(SCROLL_SEAM_ROWS) * u64::from(SCROLL_SEAM_COLS);
    let mut output = String::new();
    let mut line = 0_u64;
    while (output.len() as u64) < minimum {
        let _ = write!(&mut output, "plain streamed line {line:04}\r\n");
        line += 1;
    }
    output.into_bytes()
}

fn nonblank_rows(buffer: &Buffer) -> usize {
    let area = buffer.area();
    (area.y..area.y + area.height)
        .filter(|&y| (area.x..area.x + area.width).any(|x| buffer[(x, y)].symbol().trim() != ""))
        .count()
}

/// Issue #413: the instant the selected-card fixture is built against and
/// rendered at. The card seams take `now` instead of reading the clock, so the
/// card's `Last:` field is a pure function of the fixture's own timestamps.
fn render_now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_767_225_600, 0).expect("a valid fixed instant")
}

fn selected_card_fixture() -> SessionState {
    // `mode_deck_001_selected_card_styles` pins this fixture's rendered card
    // into a color/style-aware snapshot. Activity at the render instant keeps
    // its bottom border at `Last: 0s`; issue #413 made that exact, where the
    // 30s forward nudge #350 added only bounded the race.
    let now = render_now();
    SessionState {
        reporting_agent: None,
        session_id: "mode-card".to_string(),
        agent_type: AgentType::ClaudeCode,
        cwd: Some("/work/mode-card".to_string()),
        status: SessionStatus::Working,
        blocked: None,
        active_tool: None,
        started_at: now,
        last_activity: now,
        recent_events: VecDeque::new(),
        tool_count: 0,
        last_user_prompt: None,
        first_prompts: Vec::new(),
        pane_id: Some("pane-mode-card".to_string()),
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
    }
}

fn assert_no_rgb(buffer: &Buffer, context: &str) {
    let area = buffer.area();
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            assert!(
                !matches!(cell.fg, Color::Rgb(..)) && !matches!(cell.bg, Color::Rgb(..)),
                "{context} cell ({x}, {y}) must not carry an absolute RGB colour, got {:?}",
                cell.style()
            );
        }
    }
}

fn assert_mode_chip_at_origin(buffer: &Buffer, expected: &str, context: &str) {
    let actual = (0..expected.chars().count() as u16)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>();
    assert_eq!(
        actual, expected,
        "{context} must render the current-mode chip at the left edge"
    );

    let required = Modifier::REVERSED | Modifier::BOLD;
    for x in 0..expected.chars().count() as u16 {
        let cell = &buffer[(x, 0)];
        assert!(
            cell.modifier.contains(required),
            "{context} chip cell {x} must be REVERSED|BOLD, got {:?}",
            cell.style()
        );
        assert!(
            !matches!(cell.fg, Color::Rgb(..)) && !matches!(cell.bg, Color::Rgb(..)),
            "{context} chip cell {x} must not carry an absolute RGB colour, got {:?}",
            cell.style()
        );
    }
}

fn inner_rect(buffer: &Buffer) -> Rect {
    let area = buffer.area();
    Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    )
}

fn find_ascii_text(buffer: &Buffer, needle: &str) -> Option<(u16, u16)> {
    let chars = needle.chars().collect::<Vec<_>>();
    let area = buffer.area();
    if chars.len() > usize::from(area.width) {
        return None;
    }
    for y in area.y..area.y + area.height {
        for x in area.x..=area.x + area.width - chars.len() as u16 {
            if chars
                .iter()
                .enumerate()
                .all(|(offset, ch)| buffer[(x + offset as u16, y)].symbol() == ch.to_string())
            {
                return Some((x, y));
            }
        }
    }
    None
}

fn modifier_bounds(buffer: &Buffer, modifier: Modifier) -> Option<Rect> {
    let area = buffer.area();
    let mut min_x = u16::MAX;
    let mut min_y = u16::MAX;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut found = false;
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            if buffer[(x, y)].modifier.contains(modifier) {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    found.then(|| Rect::new(min_x, min_y, max_x - min_x + 1, max_y - min_y + 1))
}

fn assert_banner_within_inner_area(buffer: &Buffer, context: &str) -> Option<Rect> {
    let inner = inner_rect(buffer);
    let bounds = modifier_bounds(buffer, Modifier::REVERSED);
    if let Some(bounds) = bounds {
        assert!(
            bounds.x >= inner.x
                && bounds.y >= inner.y
                && bounds.x + bounds.width <= inner.x + inner.width
                && bounds.y + bounds.height <= inner.y + inner.height,
            "{context} banner {bounds:?} must stay within pane inner area {inner:?}"
        );
    }
    bounds
}

fn assert_command_inner_area_is_dimmed(buffer: &Buffer, context: &str) {
    let inner = inner_rect(buffer);
    for y in inner.y..inner.y + inner.height {
        for x in inner.x..inner.x + inner.width {
            let cell = &buffer[(x, y)];
            assert!(
                cell.modifier.contains(Modifier::DIM) || cell.modifier.contains(Modifier::REVERSED),
                "{context} inner cell ({x}, {y}) must remain DIM unless the REVERSED banner overlays it, got {:?}",
                cell.style()
            );
        }
    }
}

fn assert_inner_area_has_no_modifier(buffer: &Buffer, modifier: Modifier, context: &str) {
    let inner = inner_rect(buffer);
    for y in inner.y..inner.y + inner.height {
        for x in inner.x..inner.x + inner.width {
            let cell = &buffer[(x, y)];
            assert!(
                !cell.modifier.contains(modifier),
                "{context} inner cell ({x}, {y}) must not carry {modifier:?}, got {:?}",
                cell.style()
            );
        }
    }
}

fn render_cursor_widget(input_active: bool) -> Buffer {
    const SCREEN_ROWS: u16 = 3;
    const SCREEN_COLS: u16 = 8;
    const CURSOR_ROW: u16 = 1;
    const CURSOR_COL: u16 = 3;

    let mut parser = dot_agent_deck::vt_grid::parser(SCREEN_ROWS, SCREEN_COLS, 0);
    parser.process(b"\x1b[2;4H");
    assert_eq!(parser.screen().cursor_position(), (CURSOR_ROW, CURSOR_COL));

    let parser = Arc::new(Mutex::new(parser));
    let widget =
        TerminalWidget::new(parser, "pane".to_string(), true).with_input_active(input_active);
    let area = Rect::new(0, 0, SCREEN_COLS + 2, SCREEN_ROWS + 2);
    let mut buffer = Buffer::empty(area);
    widget.render(area, &mut buffer);
    buffer
}

/// Scenario: Render the same focused terminal screen twice with its vt100 cursor parked at a known cell. PaneInput must retain today's exact black-on-LightGreen bold block, while command mode must render no painted cursor styling of any kind.
#[spec("mode/cursor/001")]
#[test]
fn mode_cursor_001_painted_cursor_respects_input_active() {
    let live = render_cursor_widget(true);
    let live_cursor = &live[(4, 2)];
    assert_eq!(
        live_cursor.style(),
        Style::default()
            .fg(Color::Black)
            .bg(Color::LightGreen)
            .underline_color(Color::Reset)
            .add_modifier(Modifier::BOLD),
        "PaneInput must retain the exact painted block-cursor style"
    );

    let command = render_cursor_widget(false);
    let command_cursor = &command[(4, 2)];
    for (x, y) in [(3, 2), (5, 2), (4, 1), (4, 3)] {
        assert_eq!(
            command_cursor.style(),
            command[(x, y)].style(),
            "a focused pane in command mode must style the vt100 cursor cell exactly like neighbouring non-cursor cell ({x}, {y}); cursor={:?}, neighbour={:?}",
            command_cursor.style(),
            command[(x, y)].style()
        );
    }
    assert_eq!(
        command_cursor.modifier,
        Modifier::empty(),
        "a focused pane in command mode must render no painted cursor modifier; got {:?}",
        command_cursor.style()
    );
}

/// Scenario: Render the same focused pane through a complete TestBackend frame in PaneInput and command mode. The live frame must request a terminal cursor position, while the command-mode frame must leave the terminal cursor hidden.
#[spec("mode/cursor/002")]
#[test]
fn mode_cursor_002_terminal_cursor_hidden_in_command_mode() {
    let typing = render_focused_pane_cursor_for_mode_to_position(UiMode::PaneInput);
    let command = render_focused_pane_cursor_for_mode_to_position(UiMode::Normal);

    assert!(
        typing.is_some(),
        "a focused pane in PaneInput must request the terminal emulator cursor"
    );
    assert_eq!(
        command, None,
        "a focused pane in command mode must not call Frame::set_cursor_position"
    );
}

/// Scenario: Render the production bottom bar once in command mode and once in PaneInput. A left-anchored REVERSED|BOLD chip must name the current mode as COMMAND or TYPING without using an absolute RGB colour, and a snapshot pins both complete bars.
#[spec("mode/chip/001")]
#[test]
fn mode_chip_001_bottom_bar_names_current_mode() {
    let config = KeybindingConfig::default();
    let command = render_button_bar_for_mode_to_buffer(&config, UiMode::Normal, 200, 2);
    let typing = render_button_bar_for_mode_to_buffer(&config, UiMode::PaneInput, 200, 2);

    assert_mode_chip_at_origin(&command, COMMAND_CHIP, "command-mode bottom bar");
    assert_mode_chip_at_origin(&typing, TYPING_CHIP, "PaneInput bottom bar");

    insta::assert_snapshot!(
        "mode_chip_001_current_mode_bars",
        format!(
            "COMMAND MODE\n{}\n\nPANE INPUT\n{}",
            buffer_to_text(&command),
            buffer_to_text(&typing)
        )
    );
}

/// Scenario: Render the global-only bar, the context-rich Dashboard/Orchestration bar, and the PaneInput bar. Every context must keep the chip at the same left edge while retaining the destination-naming Ctrl+D button beside it.
#[spec("mode/chip/002")]
#[test]
fn mode_chip_002_is_universal_and_keeps_destination_button() {
    let config = KeybindingConfig::default();
    let dashboard = render_button_bar_for_mode_to_buffer(&config, UiMode::Normal, 200, 2);
    let global_only_bar = render_button_bar_to_buffer(200);
    // Dashboard and Orchestration share the production Cards bottom-bar path;
    // render it independently here so failures name both user-visible contexts.
    let orchestration = render_button_bar_with_bindings_to_buffer(&config, 200, 2);

    for (context, buffer) in [
        ("Dashboard", &dashboard),
        ("Global-only button bar", &global_only_bar),
        ("Orchestration tab", &orchestration),
    ] {
        assert_mode_chip_at_origin(buffer, COMMAND_CHIP, context);
        let text = buffer_to_text(buffer);
        assert!(
            text.contains("[Back to Pane d/Ctrl+D]"),
            "{context} must retain the destination button alongside the COMMAND chip\n{text}"
        );
    }

    let typing = render_button_bar_for_mode_to_buffer(&config, UiMode::PaneInput, 200, 2);
    assert_mode_chip_at_origin(&typing, TYPING_CHIP, "PaneInput on every tab");
    let typing_text = buffer_to_text(&typing);
    assert!(
        typing_text.contains("[Command Mode Ctrl+D]"),
        "PaneInput must retain the destination button alongside the TYPING chip\n{typing_text}"
    );
}

/// Scenario: Sweep every bottom-bar width from zero through 24 columns in command, PaneInput, Filter, and Rename modes, then render the command bar at the known wrapping widths. COMMAND and TYPING must appear symmetrically at the shared 10-column threshold without panics, and the rendered row count must exactly consume the rows reserved at 19, 40, 80, 120, and 200 columns.
#[spec("mode/chip/003")]
#[test]
fn mode_chip_003_narrow_threshold_is_symmetric_and_preserves_row_budget() {
    let config = KeybindingConfig::default();

    for width in 0..=24 {
        let mut rendered = Vec::new();
        for mode in [
            UiMode::Normal,
            UiMode::PaneInput,
            UiMode::Filter,
            UiMode::Rename,
        ] {
            let result = std::panic::catch_unwind(|| {
                render_button_bar_for_mode_to_buffer(&config, mode, width, 16)
            });
            assert!(
                result.is_ok(),
                "bottom-bar rendering must not panic in {mode:?} at width {width}"
            );
            rendered.push(result.expect("checked above"));
        }

        let command_present = find_ascii_text(&rendered[0], COMMAND_CHIP).is_some();
        let typing_present = find_ascii_text(&rendered[1], TYPING_CHIP).is_some();
        assert_eq!(
            command_present, typing_present,
            "COMMAND and TYPING chip visibility must be symmetric at width {width}"
        );
        assert_eq!(
            command_present,
            width >= 10,
            "both mode chips must be absent below the shared 10-column threshold and present at or above it (width {width})"
        );
    }

    for (width, reserved_rows) in [(19, 10), (40, 4), (80, 2), (120, 2), (200, 1)] {
        let tall_bar = render_button_bar_for_mode_to_buffer(&config, UiMode::Normal, width, 16);
        assert_eq!(
            nonblank_rows(&tall_bar),
            usize::from(reserved_rows),
            "the unconstrained {width}-column command bar must naturally render {reserved_rows} rows"
        );

        let reserved_bar =
            render_button_bar_for_mode_to_buffer(&config, UiMode::Normal, width, reserved_rows);
        assert_eq!(
            nonblank_rows(&reserved_bar),
            usize::from(reserved_rows),
            "the {width}-column command bar must render into every one of its {reserved_rows} reserved rows"
        );
    }
}

/// Scenario: Render a roomy focused pane with readable agent output in freshly-entered command mode, then render the same pane in PaneInput and as an unfocused command-mode pane. Only the focused command pane must keep its content while dimming the inner area and centring the large COMMAND MODE banner with its Ctrl+D subtitle; snapshots pin the command and typing states.
#[spec("mode/banner/001")]
#[test]
fn mode_banner_001_big_banner_dims_only_the_focused_command_pane() {
    const CONTENT: &[u8] = b"FOCUSED AGENT OUTPUT remains readable\r\nanother status line";
    const WIDTH: u16 = 66;
    const HEIGHT: u16 = 15;

    let command = render_command_banner_pane_to_buffer(
        UiMode::Normal,
        true,
        CommandBannerVisibility::Expanded,
        CONTENT,
        WIDTH,
        HEIGHT,
    );
    let typing = render_command_banner_pane_to_buffer(
        UiMode::PaneInput,
        true,
        CommandBannerVisibility::Expanded,
        CONTENT,
        WIDTH,
        HEIGHT,
    );
    let unfocused = render_command_banner_pane_to_buffer(
        UiMode::Normal,
        false,
        CommandBannerVisibility::Expanded,
        CONTENT,
        WIDTH,
        HEIGHT,
    );

    assert_eq!(
        command_banner_tier(WIDTH - 2, HEIGHT - 2),
        BannerTier::BlockCommandModeWithSubtitle,
        "roomy fixture must exercise the full block-letter tier"
    );
    let banner = assert_banner_within_inner_area(&command, "roomy command pane")
        .expect("fresh command mode must render a REVERSED block banner");
    let inner = inner_rect(&command);
    let left_margin = banner.x - inner.x;
    let right_margin = inner.x + inner.width - (banner.x + banner.width);
    let top_margin = banner.y - inner.y;
    let bottom_margin = inner.y + inner.height - (banner.y + banner.height);
    assert!(
        left_margin.abs_diff(right_margin) <= 1 && top_margin.abs_diff(bottom_margin) <= 1,
        "block banner must be centred in {inner:?}, got {banner:?} with margins left={left_margin}, right={right_margin}, top={top_margin}, bottom={bottom_margin}"
    );
    assert!(
        banner.width >= 40 && banner.height >= 5,
        "tier 1 must visibly occupy a block-letter region, got {banner:?}"
    );
    let (subtitle_x, subtitle_y) = find_ascii_text(&command, "Ctrl+D to type")
        .expect("tier 1 must render the Ctrl+D to type subtitle");
    assert_eq!(
        subtitle_x,
        inner.x + (inner.width - "Ctrl+D to type".len() as u16) / 2,
        "subtitle must be horizontally centred"
    );
    assert!(subtitle_y >= banner.y && subtitle_y < banner.y + banner.height);

    assert_command_inner_area_is_dimmed(&command, "focused command pane");
    let (content_x, content_y) = find_ascii_text(&command, "FOCUSED AGENT OUTPUT")
        .expect("dimming must leave the underlying agent output legible, not erase it");
    for x in content_x..content_x + "FOCUSED AGENT OUTPUT".len() as u16 {
        assert!(
            command[(x, content_y)].modifier.contains(Modifier::DIM),
            "underlying readable content cell ({x}, {content_y}) must carry DIM"
        );
    }
    assert_no_rgb(&command, "command banner");

    assert!(find_ascii_text(&typing, "FOCUSED AGENT OUTPUT").is_some());
    assert!(
        modifier_bounds(&typing, Modifier::REVERSED).is_none(),
        "PaneInput must never render the command banner"
    );
    assert_inner_area_has_no_modifier(&typing, Modifier::DIM, "PaneInput pane");

    assert!(find_ascii_text(&unfocused, "FOCUSED AGENT OUTPUT").is_some());
    assert!(
        modifier_bounds(&unfocused, Modifier::REVERSED).is_none(),
        "an unfocused command-mode pane must not render the banner"
    );
    assert_inner_area_has_no_modifier(&unfocused, Modifier::DIM, "unfocused command pane");

    insta::assert_snapshot!(
        "mode_banner_001_big_and_typing_states",
        format!(
            "COMMAND MODE\nPLAIN\n{}\nSTYLED\n{}\nPANE INPUT\nPLAIN\n{}\nSTYLED\n{}",
            buffer_to_text(&command),
            buffer_to_styled_text(&command),
            buffer_to_text(&typing),
            buffer_to_styled_text(&typing),
        )
    );
}

fn banner_tier_rank(tier: BannerTier) -> u8 {
    match tier {
        BannerTier::BlockCommandModeWithSubtitle => 1,
        BannerTier::BlockCommand => 2,
        BannerTier::SingleLineWithSubtitle => 3,
        BannerTier::SingleWord => 4,
        BannerTier::Omitted => 5,
    }
}

/// Scenario: Sweep command-banner inner-area dimensions from degenerate through roomy and ask the production pure selector which fallback tier fits. Every tier must own a reachable size band, every selected rendering must fit, and adding width or height must never degrade the choice.
#[spec("mode/banner/002")]
#[test]
fn mode_banner_002_narrow_fallback_ladder_is_monotonic_and_fits() {
    for (width, height, expected) in [
        (60, 7, BannerTier::BlockCommandModeWithSubtitle),
        (40, 5, BannerTier::BlockCommand),
        (31, 2, BannerTier::SingleLineWithSubtitle),
        (9, 2, BannerTier::SingleWord),
        (8, 2, BannerTier::Omitted),
    ] {
        assert_eq!(
            command_banner_tier(width, height),
            expected,
            "{width}x{height} must select its documented fallback band"
        );
    }

    for (width, height) in [(0, 0), (1, 1), (200, 1), (3, 200)] {
        assert_eq!(
            command_banner_tier(width, height),
            BannerTier::Omitted,
            "degenerate {width}x{height} inner area must safely omit the banner"
        );
    }

    for width in 0..=100 {
        for height in 0..=12 {
            let tier = command_banner_tier(width, height);
            let (rendered_width, rendered_height) = tier.rendered_size();
            assert!(
                rendered_width <= width && rendered_height <= height,
                "{tier:?} reports {rendered_width}x{rendered_height}, which does not fit the selected {width}x{height} inner area"
            );

            if width < 100 {
                let wider = command_banner_tier(width + 1, height);
                assert!(
                    banner_tier_rank(wider) <= banner_tier_rank(tier),
                    "widening {width}x{height} to {}x{height} degraded {tier:?} to {wider:?}",
                    width + 1
                );
            }
            if height < 12 {
                let taller = command_banner_tier(width, height + 1);
                assert!(
                    banner_tier_rank(taller) <= banner_tier_rank(tier),
                    "heightening {width}x{height} to {width}x{} degraded {tier:?} to {taller:?}",
                    height + 1
                );
            }
        }
    }
}

/// Scenario: Drive the command-banner state with an injected Instant through fresh entry, deterministic TTL expiry, bound actions, unbound printable keys, a bottom-bar click, leave, and re-entry. Bound actions, clicks, and expiry collapse the banner; an unbound printable holds or re-asserts it, and every fresh command-mode entry re-arms it.
#[spec("mode/banner/003")]
#[test]
fn mode_banner_003_decay_state_is_deterministic_and_rearms() {
    assert_eq!(COMMAND_BANNER_TTL, Duration::from_millis(2500));

    let epoch = Instant::now();
    let mut state = CommandBannerState::default();

    state.handle(CommandBannerSignal::EnterCommandMode, epoch);
    assert_eq!(
        state.visibility(epoch),
        CommandBannerVisibility::Expanded,
        "fresh command-mode entry must show the big banner"
    );
    assert_eq!(
        state.visibility(epoch + COMMAND_BANNER_TTL - Duration::from_millis(1)),
        CommandBannerVisibility::Expanded,
        "the banner must remain expanded while its entry Instant is younger than the TTL"
    );
    assert_eq!(
        state.visibility(epoch + COMMAND_BANNER_TTL),
        CommandBannerVisibility::Collapsed,
        "reaching the TTL must deterministically collapse and latch the banner without sleeping"
    );

    let bound_entry = epoch + Duration::from_secs(10);
    state.handle(CommandBannerSignal::EnterCommandMode, bound_entry);
    state.handle(
        CommandBannerSignal::CommandAction,
        bound_entry + Duration::from_millis(100),
    );
    assert_eq!(
        state.visibility(bound_entry + Duration::from_millis(100)),
        CommandBannerVisibility::Collapsed,
        "a key that resolved to a command-mode Action must collapse before the TTL"
    );

    let click_entry = epoch + Duration::from_secs(20);
    state.handle(CommandBannerSignal::EnterCommandMode, click_entry);
    state.handle(
        CommandBannerSignal::BottomBarClick,
        click_entry + Duration::from_millis(100),
    );
    assert_eq!(
        state.visibility(click_entry + Duration::from_millis(100)),
        CommandBannerVisibility::Collapsed,
        "a bottom-bar button click must collapse the banner"
    );

    let unbound_entry = epoch + Duration::from_secs(30);
    state.handle(CommandBannerSignal::EnterCommandMode, unbound_entry);
    state.handle(
        CommandBannerSignal::UnboundPrintable,
        unbound_entry + Duration::from_millis(100),
    );
    assert_eq!(
        state.visibility(unbound_entry + Duration::from_millis(100)),
        CommandBannerVisibility::Expanded,
        "an unbound printable before the TTL must hold the big signal"
    );

    state.handle(
        CommandBannerSignal::CommandAction,
        unbound_entry + Duration::from_millis(200),
    );
    assert_eq!(
        state.visibility(unbound_entry + Duration::from_millis(200)),
        CommandBannerVisibility::Collapsed,
    );
    state.handle(
        CommandBannerSignal::UnboundPrintable,
        unbound_entry + Duration::from_millis(300),
    );
    assert_eq!(
        state.visibility(unbound_entry + Duration::from_millis(300)),
        CommandBannerVisibility::Expanded,
        "an unbound printable after collapse must re-assert the big banner with a fresh clock"
    );

    state.handle(
        CommandBannerSignal::LeaveCommandMode,
        unbound_entry + Duration::from_millis(400),
    );
    assert_eq!(
        state.visibility(unbound_entry + Duration::from_millis(400)),
        CommandBannerVisibility::Hidden,
        "leaving command mode must clear the banner state"
    );
    let reentry = epoch + Duration::from_secs(40);
    state.handle(CommandBannerSignal::EnterCommandMode, reentry);
    assert_eq!(
        state.visibility(reentry),
        CommandBannerVisibility::Expanded,
        "each fresh command-mode entry must re-arm the big banner"
    );
}

/// Scenario: Render nonempty command panes at degenerate, oversized, degraded-banner, and collapsed-banner sizes. Every render must survive with the exact requested buffer dimensions; valid bordered panes must keep the banner inside the pane, retain DIM, and leave the persistent COMMAND chip as the collapsed signal, with a snapshot pinning all degraded states.
#[spec("mode/banner/004")]
#[test]
fn mode_banner_004_degraded_and_collapsed_states_never_escape_the_pane() {
    const CONTENT: &[u8] = b"small pane output";

    let oversized_render = EmbeddedPaneController::for_render_seam_with_focused_pane(
        "oversized-render",
        PTY_RESIZE_DIM_MAX + 1,
        40,
        CONTENT,
    );
    let oversized_render_size = dot_agent_deck::vt_grid::size(
        oversized_render
            .get_screen("oversized-render")
            .expect("the render seam must register its focused pane")
            .lock()
            .expect("the render seam screen lock must remain healthy")
            .screen(),
    );
    assert_eq!(
        oversized_render_size,
        (24, 80),
        "an oversized render-seam axis must use parser_init_dims' safe fallback"
    );

    let (oversized_scroll, _child_input) =
        EmbeddedPaneController::for_scroll_seam_with_focused_pane(
            "oversized-scroll",
            40,
            PTY_RESIZE_DIM_MAX + 1,
            CONTENT,
            false,
        );
    let oversized_scroll_size = dot_agent_deck::vt_grid::size(
        oversized_scroll
            .get_screen("oversized-scroll")
            .expect("the scroll seam must register its focused pane")
            .lock()
            .expect("the scroll seam screen lock must remain healthy")
            .screen(),
    );
    assert_eq!(
        oversized_scroll_size,
        (24, 80),
        "an oversized scroll-seam axis must use parser_init_dims' safe fallback"
    );

    let _second_child_input = oversized_scroll.add_scroll_seam_pane(
        "oversized-second",
        PTY_RESIZE_DIM_MAX + 1,
        40,
        CONTENT,
    );
    let oversized_second_size = dot_agent_deck::vt_grid::size(
        oversized_scroll
            .get_screen("oversized-second")
            .expect("the second-pane seam must register its pane")
            .lock()
            .expect("the second-pane seam screen lock must remain healthy")
            .screen(),
    );
    assert_eq!(
        oversized_second_size,
        (24, 80),
        "an oversized second-pane axis must use parser_init_dims' safe fallback"
    );

    for (width, height) in [(1, 1), (0, 0), (2, 2), (1, 40), (40, 1)] {
        let rendered = std::panic::catch_unwind(|| {
            render_command_banner_pane_to_buffer(
                UiMode::Normal,
                true,
                CommandBannerVisibility::Expanded,
                CONTENT,
                width,
                height,
            )
        });
        assert!(
            rendered.is_ok(),
            "nonempty pane rendering must not panic at degenerate or oversized {width}x{height} dimensions"
        );
        let buffer = rendered.expect("checked above");
        assert_eq!(
            (buffer.area().width, buffer.area().height),
            (width, height),
            "the renderer must return the exact requested {width}x{height} buffer"
        );
    }

    let cases = [
        ("BLOCK COMMAND", 40, 5, BannerTier::BlockCommand, true),
        (
            "SINGLE LINE",
            31,
            2,
            BannerTier::SingleLineWithSubtitle,
            true,
        ),
        ("SINGLE WORD", 9, 2, BannerTier::SingleWord, true),
        ("OMITTED", 8, 2, BannerTier::Omitted, false),
    ];
    let mut snapshot = String::new();

    for (label, inner_width, inner_height, expected_tier, expects_banner) in cases {
        assert_eq!(
            command_banner_tier(inner_width, inner_height),
            expected_tier,
            "{label} fixture must select the intended tier"
        );
        let width = inner_width + 2;
        let height = inner_height + 2;
        let rendered = std::panic::catch_unwind(|| {
            render_command_banner_pane_to_buffer(
                UiMode::Normal,
                true,
                CommandBannerVisibility::Expanded,
                CONTENT,
                width,
                height,
            )
        });
        assert!(
            rendered.is_ok(),
            "{label} banner must not panic in its small-but-valid {width}x{height} pane"
        );
        let buffer = rendered.expect("checked above");
        assert_eq!((buffer.area().width, buffer.area().height), (width, height));
        let bounds = assert_banner_within_inner_area(&buffer, label);
        assert_eq!(
            bounds.is_some(),
            expects_banner,
            "{label} must render a banner exactly when its tier is not Omitted"
        );
        assert_command_inner_area_is_dimmed(&buffer, label);
        assert_no_rgb(&buffer, label);

        match expected_tier {
            BannerTier::BlockCommand => {
                assert!(find_ascii_text(&buffer, "Ctrl+D to type").is_none());
                assert!(bounds.is_some_and(|rect| rect.height >= 5));
            }
            BannerTier::SingleLineWithSubtitle => {
                assert!(
                    find_ascii_text(&buffer, " COMMAND MODE — Ctrl+D to type ").is_some(),
                    "tier 3 must use the complete single reversed line"
                );
            }
            BannerTier::SingleWord => {
                assert!(
                    find_ascii_text(&buffer, " COMMAND ").is_some(),
                    "tier 4 must use the single reversed word"
                );
                assert!(find_ascii_text(&buffer, "MODE").is_none());
            }
            BannerTier::Omitted => {
                assert!(
                    find_ascii_text(&buffer, "COMMAND").is_none(),
                    "tier 5 must omit banner text while retaining DIM"
                );
            }
            BannerTier::BlockCommandModeWithSubtitle => {
                panic!("tier 1 is covered by mode/banner/001, not a degraded fixture")
            }
        }

        let _ = writeln!(
            snapshot,
            "{label} ({width}x{height})\nPLAIN\n{}\nSTYLED\n{}",
            buffer_to_text(&buffer),
            buffer_to_styled_text(&buffer)
        );
    }

    let collapsed = render_command_banner_pane_to_buffer(
        UiMode::Normal,
        true,
        CommandBannerVisibility::Collapsed,
        CONTENT,
        66,
        15,
    );
    assert!(
        modifier_bounds(&collapsed, Modifier::REVERSED).is_none(),
        "collapsed-after-decay pane must remove only the banner"
    );
    assert_command_inner_area_is_dimmed(&collapsed, "collapsed command pane");
    assert!(
        find_ascii_text(&collapsed, "small pane output").is_some(),
        "collapsed command pane must keep readable content"
    );

    let chip =
        render_button_bar_for_mode_to_buffer(&KeybindingConfig::default(), UiMode::Normal, 120, 2);
    assert_mode_chip_at_origin(&chip, COMMAND_CHIP, "collapsed command-mode frame");
    let _ = writeln!(
        snapshot,
        "COLLAPSED AFTER DECAY\nPLAIN\n{}\nSTYLED\n{}\nPERSISTENT CHIP\n{}",
        buffer_to_text(&collapsed),
        buffer_to_styled_text(&collapsed),
        buffer_to_text(&chip)
    );

    insta::assert_snapshot!("mode_banner_004_degraded_and_collapsed", snapshot);
}

/// Scenario: Feed five queued key bursts through the production per-key handler with a frame only before and after each burst. The two defect cases must observe their real intermediate modes and produce the opposite final banner states, while three controls pin ordinary bound, unbound-printable, and single-entry behavior.
#[spec("mode/banner/005")]
#[test]
fn mode_banner_005_same_drain_mode_edges_preserve_banner_semantics() {
    let config = KeybindingConfig::default();
    let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    // A bound command key that leaves the deck in command mode: zoom. (PRD
    // #312 removed `Ctrl+T`, the layout toggle this used to press.)
    let ctrl_z = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL);
    let printable = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);

    let cases = [
        (
            "double Ctrl+D round trip",
            UiMode::Normal,
            vec![ctrl_d, ctrl_d],
            vec![UiMode::PaneInput, UiMode::Normal],
            CommandBannerVisibility::Expanded,
            CommandBannerVisibility::Expanded,
        ),
        (
            "bound key immediately after PaneInput exits",
            UiMode::PaneInput,
            vec![ctrl_d, ctrl_z],
            vec![UiMode::Normal, UiMode::Normal],
            CommandBannerVisibility::Hidden,
            CommandBannerVisibility::Collapsed,
        ),
        (
            "single bound command key",
            UiMode::Normal,
            vec![ctrl_z],
            vec![UiMode::Normal],
            CommandBannerVisibility::Expanded,
            CommandBannerVisibility::Collapsed,
        ),
        (
            "unbound printable after a bound command key",
            UiMode::Normal,
            vec![ctrl_z, printable],
            vec![UiMode::Normal, UiMode::Normal],
            CommandBannerVisibility::Expanded,
            CommandBannerVisibility::Expanded,
        ),
        (
            "single entry from PaneInput",
            UiMode::PaneInput,
            vec![ctrl_d],
            vec![UiMode::Normal],
            CommandBannerVisibility::Hidden,
            CommandBannerVisibility::Expanded,
        ),
    ];

    for (context, initial_mode, keys, expected_modes, before, after) in cases {
        let observed = observe_command_banner_key_burst(&config, initial_mode, &keys);
        assert_eq!(
            observed.modes, expected_modes,
            "{context} must traverse the intended real modes"
        );
        assert_eq!(
            observed.visibility_before, before,
            "{context} must start from the banner state rendered before the drain"
        );
        assert_eq!(
            observed.visibility_after, after,
            "{context} must leave the first post-drain frame in the expected banner state"
        );
    }
}

/// Scenario: Render the same selected Dashboard card in command mode and PaneInput through the production card renderer. Both must keep the `▸ ` marker, a border in the terminal's own foreground, and a thick glyph; only the emphasis differs, command mode adding BOLD where PaneInput adds nothing. Neither may carry `Modifier::DIM`, since fading the selection is what made it read as an idle card; a colour-and-modifier-aware snapshot pins both states.
#[spec("mode/deck/001")]
#[test]
fn mode_deck_001_selected_card_accent_tracks_mode() {
    let session = selected_card_fixture();
    let width = 80;
    let density = CardDensityKind::Normal;
    let height = density.rendered_height();
    let command = render_card_for_mode_to_buffer(
        &session,
        Some("mode-card"),
        Some(1),
        density,
        0,
        render_now(),
        true,
        UiMode::Normal,
        width,
        height,
    );
    let typing = render_card_for_mode_to_buffer(
        &session,
        Some("mode-card"),
        Some(1),
        density,
        0,
        render_now(),
        true,
        UiMode::PaneInput,
        width,
        height,
    );
    let legacy = render_card_to_buffer(
        &session,
        Some("mode-card"),
        Some(1),
        density,
        0,
        render_now(),
        true,
        width,
        height,
    );

    assert_eq!(
        command, legacy,
        "command-mode selection must stay byte-identical to today's selected-card rendering"
    );

    let border_y = height / 2;
    let command_border = &command[(0, border_y)];
    let typing_border = &typing[(0, border_y)];

    // Issue #442: a SELECTED card's border is the terminal's own foreground in
    // BOTH modes — the one colour that contrasts on a light and a dark theme
    // alike. Resting on the status colour would make a selected idle card
    // (DarkGray) invisible on a dark background however thick its border was.
    for (label, cell) in [("command", command_border), ("PaneInput", typing_border)] {
        assert_eq!(
            cell.fg,
            Color::Reset,
            "{label}-mode selected card must use the terminal's own foreground, got {:?}",
            cell.fg
        );
        assert_eq!(
            cell.symbol(),
            "┃",
            "{label}-mode selected card must draw a THICK border, got {:?}",
            cell.symbol()
        );
        assert!(
            !cell.modifier.contains(Modifier::DIM),
            "{label}-mode selection must never be DIM — that is what made the \
             selected card read as an idle one (issue #442), got {:?}",
            cell.style()
        );
    }

    assert!(
        buffer_to_text(&command).contains("▸ "),
        "command mode must retain the selected-card title marker"
    );
    assert!(
        buffer_to_text(&typing).contains("▸ "),
        "PaneInput must retain the selected-card title marker"
    );

    // The mode still has to be legible, and it rides on emphasis alone now.
    assert_ne!(
        typing_border.style(),
        command_border.style(),
        "PaneInput selection must be visibly de-emphasised relative to command mode"
    );
    assert!(
        command_border.modifier.contains(Modifier::BOLD),
        "command mode drives the deck, so its selection carries BOLD, got {:?}",
        command_border.style()
    );
    assert!(
        !typing_border.modifier.contains(Modifier::BOLD),
        "PaneInput drives a pane, so its selection drops BOLD, got {:?}",
        typing_border.style()
    );
    assert_no_rgb(&command, "command-mode selected card");
    assert_no_rgb(&typing, "PaneInput selected card");

    insta::assert_snapshot!(
        "mode_deck_001_selected_card_styles",
        format!(
            "COMMAND MODE\n{}\nPANE INPUT\n{}",
            buffer_to_styled_text(&command),
            buffer_to_styled_text(&typing)
        )
    );
}

/// Scenario: Feed a focused pane ordinary newline output past the eight-screenful maturity bar so it holds real scrollback, then switch it to the alternate screen and press PageUp. The deck must not claim the pane has no scrollback: an alternate-screen pane is one whose history the deck cannot currently reach, not one that never had any, and leaving the alternate screen must show that history was there the whole time.
#[spec("mode/scroll/006")]
#[test]
fn mode_scroll_006_alternate_screen_pane_is_unreachable_not_empty() {
    let kb = KeybindingConfig::default();
    let page_up = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
    let minimum =
        SCROLL_NOTICE_MIN_SCREENFULS * u64::from(SCROLL_SEAM_ROWS) * u64::from(SCROLL_SEAM_COLS);

    let history = synthetic_scrollable_history_stream(SCROLL_SEAM_ROWS, SCROLL_SEAM_COLS);

    // Control: the identical history on the NORMAL screen. This is the case the
    // notice must already stay quiet on, and it is what makes the alternate-screen
    // red below attributable to the mode switch rather than to the fixture.
    let normal = observe_focused_agent_key_scroll(&kb, UiMode::Normal, page_up, &history, 0);
    assert!(
        normal.bytes_fed_since_spawn >= minimum,
        "control: the fixture must clear the maturity bar, or neither case can arm the notice: {normal:?}"
    );
    assert!(
        normal.scrollback_depth > 0,
        "control: ordinary newline output must leave real retained depth: {normal:?}"
    );
    assert!(
        !normal.notice_visible,
        "control: a pane with reachable history must never arm the notice: {normal:?}"
    );
    assert!(
        normal.scrollback_after > normal.scrollback_before,
        "control: PageUp must actually move the view back: {normal:?}"
    );

    // The defect: the same pane, now on the alternate screen. vt100 builds the
    // alternate grid with ZERO scrollback capacity and dispatches every scrollback
    // read and write to it while the mode is set, so the depth probe reads 0 no
    // matter how much the pane produced -- while `bytes_since_spawn` keeps counting
    // straight across the switch.
    let mut alternate = history.clone();
    alternate.extend_from_slice(ENTER_ALTERNATE_SCREEN);
    let observed = observe_focused_agent_key_scroll(&kb, UiMode::Normal, page_up, &alternate, 0);

    assert!(
        observed.bytes_fed_since_spawn >= minimum,
        "the alternate-screen pane must still be mature, or this proves nothing: {observed:?}"
    );
    // Greptile P2 on PR #897, and correct: without this the case is VACUOUS.
    // The whole point is that the depth probe reads zero *because* vt100 answers
    // it from the alternate grid. If `ESC[?1049h` ever stopped activating that
    // grid -- a vt100 change, or a typo in the constant -- this case would
    // silently degrade into a second copy of the normal-screen control and keep
    // passing, while exercising none of `facts.alternate_screen`. Pin the
    // precondition so that failure is loud instead.
    assert_eq!(
        observed.scrollback_depth, 0,
        "precondition: the alternate grid must be the one answering the depth probe, \
         or this case silently degrades into the normal-screen control and tests nothing. \
         The control measured {} on the same bytes: {observed:?}",
        normal.scrollback_depth
    );
    assert!(
        !observed.notice_visible,
        "an alternate-screen pane's history is UNREACHABLE, not absent -- the notice states \
         'this pane has no scrollback to move through', which is false here: the same bytes \
         left {} retained lines on the normal screen. Reporting the deck's own blind spot as a \
         property of the agent is the defect PRD #611 already fixed once for the parser-rebuild \
         path (src/embedded_pane.rs:3413). Observed: {observed:?}",
        normal.scrollback_depth
    );

    // And the history really is intact underneath: leaving the alternate screen
    // brings back exactly what the normal-screen control measured. This is what
    // makes "unreachable, not absent" a measured claim rather than an assertion.
    let mut round_trip = history.clone();
    round_trip.extend_from_slice(ENTER_ALTERNATE_SCREEN);
    round_trip.extend_from_slice(LEAVE_ALTERNATE_SCREEN);
    let restored = observe_focused_agent_key_scroll(&kb, UiMode::Normal, page_up, &round_trip, 0);
    assert_eq!(
        restored.scrollback_depth, normal.scrollback_depth,
        "leaving the alternate screen must restore the very depth the control measured, \
         proving the history was retained throughout: {restored:?}"
    );
    assert!(
        !restored.notice_visible,
        "a pane back on the normal screen must not carry a notice: {restored:?}"
    );
}

/// Scenario: Lay out a real Dashboard frame — deck cards on the left, one focused agent pane on the right — and send wheel events at real screen positions. A wheel inside the pane's content area must reach it carrying the exact pane-relative cell under the pointer; a wheel over a deck card, over the pane's own border, or anywhere else in the frame must be dropped without touching the child or the deck's view; and a sweep of every cell in the frame must never once hand the pane a coordinate the pointer was not at.
#[spec("mode/scroll/007")]
#[test]
fn mode_scroll_007_wheel_is_routed_by_pointer_and_never_clamped() {
    // The geometry is the production dashboard's own: `compute_frame_layout` →
    // `resize_panes_to_layout` → `render_frame`, with the rects read back out of
    // the very `UiState` fields the live mouse arm hit-tests. "Over the card
    // list" below therefore means cells the deck really painted cards into.
    let geometry = observe_dashboard_geometry(120, 40, 6);
    let pane_rect = geometry.focused_pane_rect.unwrap_or_else(|| {
        panic!("precondition: the dashboard frame must draw a focused agent pane: {geometry:?}")
    });
    assert!(
        !geometry.card_rects.is_empty(),
        "precondition: the dashboard frame must paint deck cards, or the card-list \
         case below tests nothing: {geometry:?}"
    );
    let inner = pane_content_rect(pane_rect);
    assert!(
        inner.width >= 3 && inner.height >= 3,
        "precondition: the pane needs a content area big enough to distinguish an \
         interior point from its edges: {geometry:?}"
    );
    assert!(
        geometry
            .card_rects
            .iter()
            .all(|card| rects_disjoint(*card, inner)),
        "precondition: no deck card may overlap the pane's content area, or 'over a \
         card' and 'over the pane' would not be different questions: {geometry:?}"
    );

    // (a) A wheel INSIDE the pane reaches it, carrying the cell under the
    // pointer. Deliberately an off-centre, asymmetric point: a centre point
    // would still match under an arithmetic slip that mirrors the axes.
    let (inside_col, inside_row) = (inner.x + 2, inner.y + 1);
    let expected = (2_u16, 1_u16);
    for (mode, mouse_mode_enabled, label) in [
        (
            UiMode::PaneInput,
            true,
            "PaneInput with child mouse reporting",
        ),
        (
            UiMode::PaneInput,
            false,
            "PaneInput without child mouse reporting",
        ),
        (
            UiMode::Normal,
            true,
            "command mode with child mouse reporting",
        ),
        (
            UiMode::Normal,
            false,
            "command mode without child mouse reporting",
        ),
    ] {
        let observed = observe_wheel_routing(
            mode,
            mouse_mode_enabled,
            true,
            Some(pane_rect),
            inside_col,
            inside_row,
        );
        assert_eq!(
            observed.delivered_coords,
            Some(expected),
            "{label}: a wheel inside the pane's content area must reach it with the \
             cell under the pointer, not merely reach it: {observed:?}"
        );
        if mode == UiMode::PaneInput && mouse_mode_enabled {
            // The child's own encoding is 1-based, so the bytes are the only
            // place a coordinate can still be wrong after the routing is right.
            assert_eq!(
                observed.forwarded_bytes,
                format!("\x1b[<64;{};{}M", expected.0 + 1, expected.1 + 1).into_bytes(),
                "{label}: the forwarded report must carry the pointer's own cell: {observed:?}"
            );
        } else {
            assert!(
                observed.forwarded_bytes.is_empty(),
                "{label}: the child must see nothing: {observed:?}"
            );
            assert!(
                observed.scrollback_after > observed.scrollback_before,
                "{label}: a delivered deck-owned wheel must move the deck's own view, \
                 or the 'did not move' assertions below prove nothing: {observed:?}"
            );
        }
    }

    // (b) A wheel over the CARD LIST does not reach the pane at all. Run in
    // PaneInput with child mouse reporting on — the cell where the old code
    // forwarded a fabricated coordinate to the agent — and in command mode,
    // where it silently moved a view the pointer was nowhere near.
    for (index, card) in geometry.card_rects.iter().enumerate() {
        for (col, row) in interesting_points(*card) {
            for (mode, mouse_mode_enabled) in [(UiMode::PaneInput, true), (UiMode::Normal, false)] {
                let observed = observe_wheel_routing(
                    mode,
                    mouse_mode_enabled,
                    true,
                    Some(pane_rect),
                    col,
                    row,
                );
                assert_eq!(
                    observed.delivered_coords, None,
                    "card {index} at ({col},{row}) in {mode:?}: a wheel over the deck's \
                     card list must not be routed to the agent pane on the right: {observed:?}"
                );
                assert!(
                    observed.forwarded_bytes.is_empty(),
                    "card {index} at ({col},{row}) in {mode:?}: the agent must receive \
                     nothing for a wheel the pointer aimed at a card: {observed:?}"
                );
                assert_eq!(
                    observed.scrollback_after, observed.scrollback_before,
                    "card {index} at ({col},{row}) in {mode:?}: the pane's view must not \
                     move either: {observed:?}"
                );
                assert!(
                    observed.scrollback_depth > 0,
                    "card {index} at ({col},{row}) in {mode:?}: the fixture must have \
                     history to move, or 'the view did not move' is vacuous: {observed:?}"
                );
            }
        }
    }

    // (c) No event is EVER forwarded with a clamped coordinate. Swept over every
    // cell of a whole frame rather than over chosen samples, because the defect
    // was precisely that an unconsidered region reached the child: sampling
    // would have to guess which region, and guessing is what missed it.
    //
    // A smaller frame keeps the sweep exhaustive and quick, and it needs no
    // knowledge of what the layout put where: it addresses every cell there is,
    // so the card list, the stats bar, the bottom bar, the pane's border and the
    // pane's content are all covered by construction rather than by aim.
    let swept = observe_dashboard_geometry(60, 20, 4);
    let swept_pane = swept
        .focused_pane_rect
        .expect("precondition: the swept frame must draw a focused agent pane too");
    let swept_inner = pane_content_rect(swept_pane);
    let mut delivered = 0_usize;
    for row in swept.frame.y..swept.frame.y + swept.frame.height {
        for col in swept.frame.x..swept.frame.x + swept.frame.width {
            // PaneInput + child mouse reporting is the only combination that can
            // put a coordinate on the wire at all, so it is the one to sweep.
            let observed =
                observe_wheel_routing(UiMode::PaneInput, true, true, Some(swept_pane), col, row);
            let in_content = col >= swept_inner.x
                && col < swept_inner.x + swept_inner.width
                && row >= swept_inner.y
                && row < swept_inner.y + swept_inner.height;
            if in_content {
                delivered += 1;
                let truth = (col - swept_inner.x, row - swept_inner.y);
                assert_eq!(
                    observed.delivered_coords,
                    Some(truth),
                    "({col},{row}) is inside the pane's content area and must be \
                     delivered as exactly that cell: {observed:?}"
                );
                assert_eq!(
                    observed.forwarded_bytes,
                    format!("\x1b[<64;{};{}M", truth.0 + 1, truth.1 + 1).into_bytes(),
                    "({col},{row}): the report on the wire must encode the pointer's own \
                     cell — this is the byte sequence the child acts on: {observed:?}"
                );
            } else {
                assert_eq!(
                    observed.delivered_coords, None,
                    "({col},{row}) is outside the pane's content area, so there is no \
                     pane-relative position to deliver — saturating to the nearest edge \
                     is the fabrication this test exists to forbid: {observed:?}"
                );
                assert!(
                    observed.forwarded_bytes.is_empty(),
                    "({col},{row}): nothing at all may reach the child from outside the \
                     pane: {observed:?}"
                );
            }
        }
    }
    assert_eq!(
        delivered,
        usize::from(swept_inner.width) * usize::from(swept_inner.height),
        "the sweep must have delivered to every cell of the content area and no other, \
         or it swept the wrong frame: {swept:?}"
    );

    // A frame that drew no pane has no rect to hit-test, and must drop the wheel
    // rather than fall back to the screen coordinates the deleted
    // `pane_relative_coords` returned for a `None` rect.
    let no_pane = observe_wheel_routing(UiMode::PaneInput, true, true, None, 5, 5);
    assert_eq!(
        no_pane.delivered_coords, None,
        "with no focused pane rect there is nothing to route to: {no_pane:?}"
    );
    assert!(
        no_pane.forwarded_bytes.is_empty(),
        "with no focused pane rect the child must see nothing: {no_pane:?}"
    );
}

/// A pane's content area: the outer rect minus its one-cell border. Derived here
/// independently of the production helper so the test pins the geometry rather
/// than agreeing with whatever the production side happens to compute.
fn pane_content_rect(rect: Rect) -> Rect {
    Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    }
}

fn rects_disjoint(a: Rect, b: Rect) -> bool {
    a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y
}

/// The corners and the centre of `rect` — the points most likely to expose an
/// off-by-one in a hit test, without paying for every cell of every card.
fn interesting_points(rect: Rect) -> Vec<(u16, u16)> {
    // Saturating: a zero-sized rect would otherwise underflow here and report a
    // panic where the real finding is that the layout painted nothing.
    let right = rect.x + rect.width.saturating_sub(1);
    let bottom = rect.y + rect.height.saturating_sub(1);
    vec![
        (rect.x, rect.y),
        (right, rect.y),
        (rect.x, bottom),
        (right, bottom),
        (rect.x + rect.width / 2, rect.y + rect.height / 2),
    ]
}

/// Scenario: Feed focused panes either substantial cursor-positioned repaint output, trivial fresh output, or ordinary streamed history, then send wheel-up across the command/PaneInput × child-mouse matrix or render without scrolling. A failed deck-owned scroll on a mature zero-depth pane must explain itself reactively, while child-owned scrolling, fresh panes, successful scrollback, and no-attempt frames remain notice-free.
#[spec("mode/scroll/001")]
#[test]
fn mode_scroll_001_mouse_wheel_routes_by_mode_and_child_mouse_state() {
    let repaint = synthetic_decstbm_repaint_stream(SCROLL_SEAM_ROWS, SCROLL_SEAM_COLS);
    let minimum =
        SCROLL_NOTICE_MIN_SCREENFULS * u64::from(SCROLL_SEAM_ROWS) * u64::from(SCROLL_SEAM_COLS);
    assert!(
        repaint.len() as u64 >= minimum,
        "the DECSTBM repaint fixture must feed at least eight live pane screenfuls"
    );

    for (mode, mouse_mode_enabled, should_forward, context) in [
        (
            UiMode::PaneInput,
            true,
            true,
            "PaneInput with child mouse reporting",
        ),
        (
            UiMode::PaneInput,
            false,
            false,
            "PaneInput without child mouse reporting",
        ),
        (
            UiMode::Normal,
            true,
            false,
            "command mode with child mouse reporting",
        ),
        (
            UiMode::Normal,
            false,
            false,
            "command mode without child mouse reporting",
        ),
    ] {
        let observed =
            observe_focused_agent_mouse_scroll(mode, mouse_mode_enabled, true, &repaint, 0, 3, 2);
        assert_eq!(
            observed.scrollback_depth, 0,
            "{context}: the cursor-positioned repaint must leave the live vt100 depth empty, not merely leave the view at offset zero: {observed:?}"
        );
        assert!(
            observed.bytes_fed_since_spawn >= minimum,
            "{context}: the mature-pane half of the trigger must use bytes since spawn: {observed:?}"
        );
        if should_forward {
            assert_eq!(
                observed.forwarded_bytes, b"\x1b[<64;4;3M",
                "{context} must forward exactly one wheel-up report to the child"
            );
            assert_eq!(
                observed.scrollback_after, observed.scrollback_before,
                "{context} must leave dot-agent-deck's scrollback at live output"
            );
            assert!(
                !observed.notice_visible,
                "{context} gives transcript ownership to the child and must not arm the deck's notice: {observed:?}"
            );
        } else {
            assert_eq!(
                observed.scrollback_after, observed.scrollback_before,
                "{context} must remain at live output when the real buffer depth is zero: {observed:?}"
            );
            assert!(
                observed.forwarded_bytes.is_empty(),
                "{context} must not emit mouse-protocol bytes to the child: {observed:?}"
            );
            assert!(
                observed.notice_visible,
                "{context} must arm the cannot-scroll notice after a deck-owned scroll finds zero live depth despite substantial output: {observed:?}"
            );
        }
    }

    let fresh = observe_focused_agent_mouse_scroll(UiMode::Normal, false, true, b"ready", 0, 3, 2);
    assert_eq!(fresh.scrollback_depth, 0, "fresh output has no history");
    assert!(
        fresh.bytes_fed_since_spawn < minimum,
        "the fresh-pane control must stay below the eight-screenful threshold"
    );
    assert!(
        !fresh.notice_visible,
        "a newly spawned pane with trivial output must not be accused of keeping no scrollback: {fresh:?}"
    );

    let streamed = plainly_streamed_scroll_fixture();
    let scrolled =
        observe_focused_agent_mouse_scroll(UiMode::Normal, false, true, &streamed, 0, 3, 2);
    assert!(
        scrolled.scrollback_depth > 0,
        "plain CRLF output must create real live parser history: {scrolled:?}"
    );
    assert!(
        scrolled.scrollback_after > scrolled.scrollback_before,
        "a non-empty buffer must scroll normally: {scrolled:?}"
    );
    assert!(
        !scrolled.notice_visible,
        "a scroll that lands must not arm the cannot-scroll notice: {scrolled:?}"
    );

    let no_attempt = observe_focused_agent_without_scroll(&repaint);
    assert_eq!(
        no_attempt.scrollback_depth, 0,
        "the no-attempt control must preserve the repaint fixture's zero live depth"
    );
    assert!(
        no_attempt.bytes_fed_since_spawn >= minimum,
        "the no-attempt control must still be a mature pane"
    );
    assert!(
        !no_attempt.notice_visible,
        "focusing and reconciling a mature zero-depth pane must not show a proactive notice: {no_attempt:?}"
    );
}

/// Scenario: In command mode, press default PageUp/PageDown and custom `[dashboard]` scroll bindings against panes with ordinary history and against a mature DECSTBM repaint stream with zero live depth. Successful keys still move only deck scrollback, while every claimed key that cannot land arms the same notice without writing to the child and retired defaults remain inert.
#[spec("mode/scroll/002")]
#[test]
fn mode_scroll_002_keyboard_scroll_is_semantic_and_remappable() {
    let default = KeybindingConfig::default();
    let page_up = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
    let page_down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
    let streamed = plainly_streamed_scroll_fixture();

    let up = observe_focused_agent_key_scroll(&default, UiMode::Normal, page_up, &streamed, 0);
    assert!(
        up.scrollback_after > up.scrollback_before,
        "default PageUp must scroll back through the focused agent pane: {up:?}"
    );
    assert!(
        up.forwarded_bytes.is_empty(),
        "command-mode PageUp must not emit bytes to the child: {up:?}"
    );

    let down = observe_focused_agent_key_scroll(&default, UiMode::Normal, page_down, &streamed, 6);
    assert!(
        down.scrollback_after < down.scrollback_before,
        "default PageDown must scroll toward live output in the focused agent pane: {down:?}"
    );
    assert!(
        down.forwarded_bytes.is_empty(),
        "command-mode PageDown must not emit bytes to the child: {down:?}"
    );

    let (remapped, warnings) = KeybindingConfig::from_toml_str(
        "[dashboard]\nscroll_pane_up = \"Alt+u\"\nscroll_pane_down = \"Alt+d\"\n",
    )
    .expect("focused-pane scroll remaps must parse");
    assert!(
        warnings.is_empty(),
        "focused-pane scroll keys must be registered semantic actions: {warnings:?}"
    );

    let old_up = observe_focused_agent_key_scroll(&remapped, UiMode::Normal, page_up, &streamed, 0);
    assert_eq!(
        old_up.scrollback_after, old_up.scrollback_before,
        "remapping scroll_pane_up must disable its PageUp default"
    );
    let remapped_up = observe_focused_agent_key_scroll(
        &remapped,
        UiMode::Normal,
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::ALT),
        &streamed,
        0,
    );
    assert!(
        remapped_up.scrollback_after > remapped_up.scrollback_before,
        "the custom scroll_pane_up binding must scroll the focused pane: {remapped_up:?}"
    );

    let old_down =
        observe_focused_agent_key_scroll(&remapped, UiMode::Normal, page_down, &streamed, 6);
    assert_eq!(
        old_down.scrollback_after, old_down.scrollback_before,
        "remapping scroll_pane_down must disable its PageDown default"
    );
    let remapped_down = observe_focused_agent_key_scroll(
        &remapped,
        UiMode::Normal,
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT),
        &streamed,
        6,
    );
    assert!(
        remapped_down.scrollback_after < remapped_down.scrollback_before,
        "the custom scroll_pane_down binding must scroll the focused pane: {remapped_down:?}"
    );
    assert!(
        remapped_up.forwarded_bytes.is_empty() && remapped_down.forwarded_bytes.is_empty(),
        "command-mode keyboard scrolling must never write to the child"
    );

    let repaint = synthetic_decstbm_repaint_stream(SCROLL_SEAM_ROWS, SCROLL_SEAM_COLS);
    for (bindings, key, context) in [
        (&default, page_up, "default PageUp"),
        (&default, page_down, "default PageDown"),
        (
            &remapped,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::ALT),
            "remapped scroll_pane_up",
        ),
    ] {
        let observed = observe_focused_agent_key_scroll(bindings, UiMode::Normal, key, &repaint, 0);
        assert_eq!(
            observed.scrollback_depth, 0,
            "{context} must see the repaint fixture's live zero-depth buffer: {observed:?}"
        );
        assert_eq!(
            observed.scrollback_after, observed.scrollback_before,
            "{context} cannot move an empty live buffer: {observed:?}"
        );
        assert!(
            observed.forwarded_bytes.is_empty(),
            "{context} must remain a deck-owned semantic action: {observed:?}"
        );
        assert!(
            observed.notice_visible,
            "{context} must arm the same cannot-scroll notice as the wheel path: {observed:?}"
        );
    }

    let retired = observe_focused_agent_key_scroll(&remapped, UiMode::Normal, page_up, &repaint, 0);
    assert!(
        !retired.notice_visible,
        "an old default retired by remapping did not attempt a scroll and must not arm the notice: {retired:?}"
    );
}

/// Scenario: Scroll one of two synthetic panes away from live output between consecutive frames, then enter PaneInput or remain in the current mode while optionally changing focus. A newly targeted PaneInput pane must snap back to live output, while an unchanged PaneInput target and command-mode pane must deliberately retain their offsets.
#[spec("mode/scroll/003")]
#[test]
fn mode_scroll_003_pane_input_target_change_snaps_scrollback_to_live_output() {
    let resumed_typing = observe_pane_input_scrollback_reconcile(
        UiMode::Normal,
        ReconcileSeamPane::First,
        Some((ReconcileSeamPane::First, 3)),
        UiMode::PaneInput,
        ReconcileSeamPane::First,
    );
    assert_eq!(
        (
            resumed_typing.first_before,
            resumed_typing.first_after,
            resumed_typing.second_before,
            resumed_typing.second_after,
        ),
        (3, 0, 0, 0),
        "entering PaneInput must snap the focused pane from verified scrollback to live output"
    );

    let unchanged_typing = observe_pane_input_scrollback_reconcile(
        UiMode::PaneInput,
        ReconcileSeamPane::First,
        Some((ReconcileSeamPane::First, 3)),
        UiMode::PaneInput,
        ReconcileSeamPane::First,
    );
    assert_eq!(
        (
            unchanged_typing.first_before,
            unchanged_typing.first_after,
            unchanged_typing.second_before,
            unchanged_typing.second_after,
        ),
        (3, 3, 0, 0),
        "an unchanged PaneInput target must retain its offset so PaneInput scrolling remains possible"
    );

    let newly_focused_typing = observe_pane_input_scrollback_reconcile(
        UiMode::PaneInput,
        ReconcileSeamPane::First,
        Some((ReconcileSeamPane::Second, 3)),
        UiMode::PaneInput,
        ReconcileSeamPane::Second,
    );
    assert_eq!(
        (
            newly_focused_typing.first_before,
            newly_focused_typing.first_after,
            newly_focused_typing.second_before,
            newly_focused_typing.second_after,
        ),
        (0, 0, 3, 0),
        "moving PaneInput focus must snap only the newly targeted pane to live output"
    );

    let unchanged_command = observe_pane_input_scrollback_reconcile(
        UiMode::Normal,
        ReconcileSeamPane::First,
        Some((ReconcileSeamPane::First, 3)),
        UiMode::Normal,
        ReconcileSeamPane::First,
    );
    assert_eq!(
        (
            unchanged_command.first_before,
            unchanged_command.first_after,
            unchanged_command.second_before,
            unchanged_command.second_after,
        ),
        (3, 3, 0, 0),
        "an unchanged command-mode pane must retain its offset so command-mode scrolling remains possible"
    );
}

/// Scenario: Render two consecutive no-focus frames from PaneInput and from an already-Normal mode using injected frame instants. The first frame must drop safely to command mode and expand its banner exactly once; one TTL later the second frame must remain Normal with a Collapsed banner, while equal instants keep it Expanded without re-entering.
#[spec("mode/scroll/004")]
#[test]
fn mode_scroll_004_pane_input_without_focus_settles_in_command_mode_once() {
    let epoch = Instant::now();
    let settled = observe_pane_input_without_focused_pane(
        UiMode::PaneInput,
        epoch,
        epoch + COMMAND_BANNER_TTL,
    );
    assert_eq!(
        (
            settled.mode_after_first_frame,
            settled.banner_after_first_frame,
            settled.mode_after_second_frame,
            settled.banner_after_second_frame,
        ),
        (
            UiMode::Normal,
            CommandBannerVisibility::Expanded,
            UiMode::Normal,
            CommandBannerVisibility::Collapsed,
        ),
        "PaneInput without focus must enter command mode once, then let the banner collapse at the TTL instead of re-stamping it every frame"
    );

    let same_instant = observe_pane_input_without_focused_pane(UiMode::PaneInput, epoch, epoch);
    assert_eq!(
        (
            same_instant.mode_after_first_frame,
            same_instant.banner_after_first_frame,
            same_instant.mode_after_second_frame,
            same_instant.banner_after_second_frame,
        ),
        (
            UiMode::Normal,
            CommandBannerVisibility::Expanded,
            UiMode::Normal,
            CommandBannerVisibility::Expanded,
        ),
        "without elapsed time the settled command banner must remain expanded across the second frame"
    );

    let already_normal =
        observe_pane_input_without_focused_pane(UiMode::Normal, epoch, epoch + COMMAND_BANNER_TTL);
    assert_eq!(
        (
            already_normal.mode_after_first_frame,
            already_normal.banner_after_first_frame,
            already_normal.mode_after_second_frame,
            already_normal.banner_after_second_frame,
        ),
        (
            settled.mode_after_first_frame,
            settled.banner_after_first_frame,
            settled.mode_after_second_frame,
            settled.banner_after_second_frame,
        ),
        "reconciling an already-Normal no-focus state must be idempotent"
    );
}

/// Scenario: Attempt failed scrolls across the notice's width boundaries, while compact and roomy command banners are live, and before moving focus between two panes, then exercise its TTL, refresh, and next-key lifecycle. The notice must choose only a fitting tier without crossing the pane frame, replace either banner cleanly while preserving command-mode dimming, remain on the pane that armed it, and dismiss without consuming the next action.
#[spec("mode/scroll/005")]
#[test]
fn mode_scroll_005_cannot_scroll_notice_renders_refreshes_and_dismisses_without_consuming_keys() {
    // PRD #611 (audit finding 2): DERIVED from the production strings rather
    // than transcribed from them. These were hardcoded 80/79/41/40 columns taken
    // from the then-current wording, so a reword moved the real boundary while
    // the assertions kept naming the old one — the boundary would have gone
    // silently unpinned, which is the single thing a boundary test exists to
    // prevent. The seam probes the same derived widths.
    const SHORT_NOTICE: &str = SCROLL_NOTICE_SHORT;
    let full_boundary_inner_width = SCROLL_NOTICE_TEXT.chars().count() as u16;
    let short_boundary_inner_width = SHORT_NOTICE.chars().count() as u16;

    let observed = observe_scroll_notice_lifecycle(Instant::now());
    assert!(
        observed.visible_after_first_scroll,
        "a failed scroll on a mature zero-depth pane must render the notice immediately: {observed:?}"
    );

    let text = buffer_to_text(&observed.first_render);
    assert_eq!(
        text.matches(SCROLL_NOTICE_TEXT).count(),
        1,
        "the exact notice may appear only once in the pane:\n{text}"
    );
    let lower = SCROLL_NOTICE_TEXT.to_ascii_lowercase();
    assert!(
        lower.contains("nothing to scroll") && lower.contains("scrollback"),
        "the notice must say what was actually observed: this pane has no scrollback and there is nothing to scroll"
    );
    assert!(
        !lower.contains("pageup") && !lower.contains("page up"),
        "the notice must not recommend PageUp because it fails on the same zero-depth buffer"
    );
    // PRD #611 (audit finding 2): the trigger counts bytes handed to the parser
    // before anything parses them, so `8 * rows * cols` of NULs, of cursor
    // control, or of a chunk the parser panicked on reaches the same state. Byte
    // volume cannot establish how an agent renders — and the bytes need not even
    // be the agent's own (it may be relaying a file or a web response), so an
    // asserted rendering model is a falsehood a third party can author in the
    // deck's own voice.
    assert!(
        !lower.contains("redraw") && !lower.contains("this agent"),
        "the notice must not assert the agent's rendering model as measured fact: {SCROLL_NOTICE_TEXT}"
    );
    let (notice_x, notice_y) = find_ascii_text(&observed.first_render, SCROLL_NOTICE_TEXT)
        .expect("the visible notice must be discoverable in the rendered pane");
    let inner = inner_rect(&observed.first_render);
    assert_eq!(
        (notice_x, notice_y),
        (
            inner.x
                + inner
                    .width
                    .saturating_sub(SCROLL_NOTICE_TEXT.chars().count() as u16)
                    / 2,
            inner.y + inner.height.saturating_sub(1) / 2,
        ),
        "the notice must use the command-banner centring idiom"
    );
    for offset in 0..SCROLL_NOTICE_TEXT.chars().count() as u16 {
        assert!(
            observed.first_render[(notice_x + offset, notice_y)]
                .modifier
                .contains(Modifier::REVERSED),
            "notice cell {offset} must use the command-banner REVERSED idiom"
        );
    }
    assert_eq!(
        modifier_bounds(&observed.first_render, Modifier::REVERSED)
            .expect("the notice must create a reversed banner run")
            .height,
        1,
        "the cannot-scroll notice must render on one line"
    );

    assert!(
        short_boundary_inner_width < full_boundary_inner_width,
        "the narrow tier must actually be narrower than the sentence it stands in for"
    );
    let tiers = &observed.render_tiers;
    let full_boundary_text = buffer_to_text(&tiers.full_boundary_render);
    assert_eq!(
        full_boundary_text.matches(SCROLL_NOTICE_TEXT).count(),
        1,
        "an inner pane exactly as wide as the sentence ({full_boundary_inner_width} columns) must render the full tier exactly once:\n{full_boundary_text}"
    );
    assert_eq!(
        find_ascii_text(&tiers.full_boundary_render, SCROLL_NOTICE_TEXT),
        Some((1, 3)),
        "the full sentence must fit exactly between the pane borders at its width boundary"
    );

    let below_full_text = buffer_to_text(&tiers.below_full_boundary_render);
    assert!(
        !below_full_text.contains(SCROLL_NOTICE_TEXT),
        "one column below the full boundary must not draw the overlong tier:\n{below_full_text}"
    );
    assert_eq!(
        below_full_text.matches(SHORT_NOTICE).count(),
        1,
        "one column below it must fall back to the short tier exactly once:\n{below_full_text}"
    );
    assert_eq!(
        find_ascii_text(&tiers.below_full_boundary_render, SHORT_NOTICE),
        Some((
            1 + (full_boundary_inner_width - 1 - short_boundary_inner_width) / 2,
            3
        )),
        "the short fallback must remain centred one column below the full-tier boundary"
    );

    let short_boundary_text = buffer_to_text(&tiers.short_boundary_render);
    assert_eq!(
        short_boundary_text.matches(SHORT_NOTICE).count(),
        1,
        "an inner pane exactly as wide as the short sentence ({short_boundary_inner_width} columns) must still render it complete:\n{short_boundary_text}"
    );
    assert_eq!(
        find_ascii_text(&tiers.short_boundary_render, SHORT_NOTICE),
        Some((1, 3)),
        "the short sentence must fit exactly between the borders at its width boundary"
    );
    let short_lower = SHORT_NOTICE.to_ascii_lowercase();
    assert!(
        !short_lower.contains("pageup") && !short_lower.contains("page up"),
        "the narrow tier must not offer PageUp on the same zero-depth pane"
    );

    let below_short_text = buffer_to_text(&tiers.below_short_boundary_render);
    assert!(
        !below_short_text.contains(SCROLL_NOTICE_TEXT) && !below_short_text.contains(SHORT_NOTICE),
        "one column below the short boundary must omit both notice tiers:\n{below_short_text}"
    );
    assert!(
        modifier_bounds(&tiers.below_short_boundary_render, Modifier::REVERSED).is_none(),
        "the omitted tier must not leave even a clipped reversed run in the frame"
    );
    let omitted_notice_row = 3;
    let omitted_right_border = short_boundary_inner_width;
    for x in [0, omitted_right_border] {
        assert_eq!(
            tiers.below_short_boundary_render[(x, omitted_notice_row)],
            tiers.below_short_control_render[(x, omitted_notice_row)],
            "omitting the notice must leave border cell ({x}, {omitted_notice_row}) untouched"
        );
    }
    for x in omitted_right_border + 1..tiers.below_short_boundary_render.area().width {
        assert_eq!(
            tiers.below_short_boundary_render[(x, omitted_notice_row)],
            tiers.below_short_control_render[(x, omitted_notice_row)],
            "omitting the notice must not spill into guard column {x} beyond the pane frame"
        );
    }

    let precedence = &observed.banner_precedence.render;
    let precedence_text = buffer_to_text(precedence);
    assert_eq!(
        precedence_text.matches(SCROLL_NOTICE_TEXT).count(),
        1,
        "when both transient messages are live, the complete notice must win:\n{precedence_text}"
    );
    assert!(
        !precedence_text.contains("COMMAND") && !precedence_text.contains("Ctrl+D to type"),
        "the notice must replace the single-line command banner rather than interleave with it:\n{precedence_text}"
    );
    let (precedence_x, precedence_y) = find_ascii_text(precedence, SCROLL_NOTICE_TEXT)
        .expect("the winning notice must be present as one intact sentence");
    assert_eq!(
        modifier_bounds(precedence, Modifier::REVERSED),
        Some(Rect::new(
            precedence_x,
            precedence_y,
            full_boundary_inner_width,
            1,
        )),
        "the final frame must contain only the notice's reversed run, with no banner remnants"
    );

    let block_precedence = &observed.banner_precedence.block_render;
    let block_precedence_text = buffer_to_text(block_precedence);
    assert_eq!(
        command_banner_tier(80, 7),
        BannerTier::BlockCommandModeWithSubtitle,
        "the roomy precedence fixture must exercise the richest block-banner tier"
    );
    assert_eq!(
        block_precedence_text.matches(SCROLL_NOTICE_TEXT).count(),
        1,
        "at the block tier, the complete notice must render exactly once:\n{block_precedence_text}"
    );
    assert!(
        !block_precedence_text.contains("COMMAND")
            && !block_precedence_text.contains("Ctrl+D to type"),
        "no textual block-banner remnant may survive anywhere around the notice:\n{block_precedence_text}"
    );
    let (block_notice_x, block_notice_y) = find_ascii_text(block_precedence, SCROLL_NOTICE_TEXT)
        .expect("the block-tier notice must be present as one intact sentence");
    assert_eq!(
        modifier_bounds(block_precedence, Modifier::REVERSED),
        Some(Rect::new(
            block_notice_x,
            block_notice_y,
            full_boundary_inner_width,
            1,
        )),
        "the block-tier frame's only reversed run must be the notice, with no block-letter rows surviving above or below it"
    );
    assert_command_inner_area_is_dimmed(
        block_precedence,
        "focused command pane behind the block-tier notice",
    );

    // PRD #312: only the focused pane is drawn, so the affinity is observed one
    // pane at a time — the notice is not handed to the pane focus moves to, and
    // it is still on the pane that armed it when focus comes back.
    let affinity = &observed.pane_affinity;
    let second_focused_text = buffer_to_text(&affinity.second_focused_render);
    let first_refocused_text = buffer_to_text(&affinity.first_refocused_render);
    assert_eq!(
        second_focused_text.matches(SCROLL_NOTICE_TEXT).count(),
        0,
        "the newly focused pane must not inherit another pane's notice:\n{second_focused_text}"
    );
    assert_eq!(
        first_refocused_text.matches(SCROLL_NOTICE_TEXT).count(),
        1,
        "when focus comes back, the notice must still be on the pane that armed it:\n{first_refocused_text}"
    );

    assert!(
        observed.visible_just_before_expiry,
        "the notice must remain visible immediately before the shared command-banner TTL"
    );
    assert!(
        !observed.visible_at_expiry,
        "the notice must clear exactly at COMMAND_BANNER_TTL ({COMMAND_BANNER_TTL:?})"
    );
    assert!(
        observed.visible_before_repeat && observed.visible_after_repeat,
        "a repeated failed scroll must refresh in place without a hide/reshow edge: {observed:?}"
    );
    assert_eq!(
        buffer_to_text(&observed.repeated_render)
            .matches(SCROLL_NOTICE_TEXT)
            .count(),
        1,
        "refreshing must not stack a second notice"
    );
    assert!(
        observed.visible_at_original_expiry,
        "refreshing halfway through must keep the notice visible past the original expiry"
    );
    assert!(
        !observed.visible_at_refreshed_expiry,
        "the refreshed notice must clear exactly one shared TTL after the repeat"
    );

    assert!(
        observed.visible_before_unbound_key && !observed.visible_after_unbound_key,
        "an unbound printable key must dismiss an armed notice: {observed:?}"
    );
    assert_eq!(
        observed.unbound_key_forwarded_bytes, b"x",
        "dismissing the notice must not consume the character meant for the focused agent"
    );
    assert_eq!(
        observed.unbound_mode_after_key,
        UiMode::PaneInput,
        "the ordinary character must follow the normal PaneInput handler"
    );
    assert!(
        observed.visible_before_bound_key && !observed.visible_after_bound_key,
        "a bound key must dismiss an armed notice too: {observed:?}"
    );
    assert!(
        observed.bound_key_forwarded_bytes.is_empty(),
        "the Ctrl+D binding normally changes deck mode rather than writing to the child"
    );
    assert_eq!(
        observed.bound_mode_after_key,
        UiMode::Normal,
        "the dismissing Ctrl+D must still reach its normal mode-transition handler"
    );
}

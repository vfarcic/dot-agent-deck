//! `inbox/doorbell/044`: the evidence state over a real Codex layout trace
//! (`src/evidence_state.rs`).
use std::path::PathBuf;

use dot_agent_deck::doorbell_screen::{CLAUDE_PROFILE, CODEX_PROFILE, ComposerText, ScreenProfile};
use dot_agent_deck::evidence_state::{
    AGREEMENT_TWINS_MAX, CleanBasis, EdgeReason, EvidenceState, EvidenceStatus,
};
use spec::spec;

/// A recorded Codex layout run: its bytes, where each PTY read ended, its
/// resizes and its screenshots.
struct Run {
    bytes: Vec<u8>,
    rows: u16,
    cols: u16,
    read_ends: Vec<usize>,
    edges: Vec<(usize, u16, u16)>,
    index: serde_json::Value,
}

fn run(stem: &str) -> Run {
    run_in("codex-inbox", stem)
}

fn run_in(dir: &str, stem: &str) -> Run {
    run_at(&format!("{dir}/r5wake"), stem)
}

/// A recorded run under `tests/fixtures/<dir>`.
fn run_at(dir: &str, stem: &str) -> Run {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(dir)
        .join(stem);
    let bytes = std::fs::read(format!("{}.bin", base.display())).unwrap();
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(format!("{}.json", base.display())).unwrap())
            .unwrap();
    let mut end = 0;
    let read_ends = index["read_lens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            end += v.as_u64().unwrap() as usize;
            end
        })
        .collect();
    let edges = index["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["off"].as_u64().unwrap() as usize,
                e["rows"].as_u64().unwrap() as u16,
                e["cols"].as_u64().unwrap() as u16,
            )
        })
        .collect();
    Run {
        rows: index["rows"].as_u64().unwrap() as u16,
        cols: index["cols"].as_u64().unwrap() as u16,
        bytes,
        read_ends,
        edges,
        index,
    }
}

impl Run {
    fn point(&self, name: &str) -> usize {
        self.index["points"][name].as_u64().unwrap() as usize
    }

    /// Push the bytes from `*pos` to `end` as the PTY reader did, read by
    /// read, a read cut where `end` falls inside it.
    fn feed(&self, state: &mut EvidenceState, pos: &mut usize, end: usize) {
        while *pos < end {
            let next = self
                .read_ends
                .iter()
                .copied()
                .find(|&e| e > *pos)
                .unwrap_or(end)
                .min(end);
            state.push(&self.bytes[*pos..next], |_| Vec::new());
            *pos = next;
        }
    }

    /// The first full-redraw marker at or after `from`, before `to`.
    fn marker_after(&self, from: usize, to: usize) -> Option<usize> {
        let marker = CODEX_PROFILE.redraw_marker;
        self.bytes[from..to]
            .windows(marker.len())
            .position(|w| w == marker)
            .map(|p| from + p)
    }
}

/// Scenario: Replay Codex 0.164.0's recorded start-up, ten resizes and ten one-column nudges through an evidence state, each edge at its recorded place in the stream and the bytes pushed read by read as the PTY returned them. The state turns Clean at start-up once the centred logo shows, every edge turns it Dirty, it is Clean again at each edge's screenshot five seconds later, and at least one nudge's first redraw after the restore, drawn for the narrower width, leaves it pending rather than Clean.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_layout_trace_through_the_evidence_state() {
    let run = run("codex-0.164.0-layout-start-50x200");
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), run.rows, run.cols);
    let mut pos = 0;
    run.feed(&mut state, &mut pos, run.point("empty"));
    assert!(
        matches!(state.status(), EvidenceStatus::Clean { .. }),
        "start-up: {:?}",
        state.status()
    );
    let mut cols = run.cols;
    let mut stale_first_redraws = 0;
    for (i, &(off, r, c)) in run.edges.iter().enumerate() {
        run.feed(&mut state, &mut pos, off);
        let reason = if c + 1 == cols {
            EdgeReason::NudgeShrink
        } else if cols + 1 == c {
            EdgeReason::NudgeRestore
        } else {
            EdgeReason::Resize
        };
        state.edge(reason, r, c);
        assert!(
            matches!(state.status(), EvidenceStatus::Dirty { .. }),
            "edge {i}"
        );
        cols = c;
        let next_edge = run.edges.get(i + 1).map(|e| e.0).unwrap_or(run.bytes.len());
        if reason == EdgeReason::NudgeRestore
            && let Some(first) = run.marker_after(off, next_edge)
        {
            // Through the first redraw after the restore, up to the next one.
            let second = run.marker_after(first + 1, next_edge).unwrap_or(next_edge);
            run.feed(&mut state, &mut pos, second);
            if matches!(state.status(), EvidenceStatus::Pending { .. }) {
                stale_first_redraws += 1;
            }
        }
    }
    run.feed(&mut state, &mut pos, run.bytes.len());
    assert!(matches!(state.status(), EvidenceStatus::Clean { .. }));
    assert!(
        stale_first_redraws >= 1,
        "no nudge's first redraw was drawn for the narrower width"
    );
}

/// Scenario: Replay the same recorded run, and at each edge's screenshot ask the evidence state whether it is Clean. Every one of the twenty edges (ten resizes, ten nudges) is Clean again by its screenshot.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_each_recorded_edge_ends_clean() {
    let run = run("codex-0.164.0-layout-start-50x200");
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), run.rows, run.cols);
    let mut pos = 0;
    let mut shots: Vec<(usize, String)> = run.index["points"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| {
            (k.starts_with("resize-") || k.starts_with("nudge-")) && !k.starts_with("mark:")
        })
        .map(|(k, v)| (v.as_u64().unwrap() as usize, k.clone()))
        .collect();
    shots.sort();
    assert_eq!(shots.len(), 20);
    let mut edges = run.edges.iter().peekable();
    for (shot, name) in shots {
        while let Some(&&(off, r, c)) = edges.peek() {
            if off >= shot {
                break;
            }
            run.feed(&mut state, &mut pos, off);
            state.edge(EdgeReason::Resize, r, c);
            edges.next();
        }
        run.feed(&mut state, &mut pos, shot);
        assert!(
            matches!(state.status(), EvidenceStatus::Clean { .. }),
            "{name}: {:?}",
            state.status()
        );
    }
}

/// Codex's full-redraw marker.
const CODEX_REDRAW: &str = "\x1b[?2026h\x1b[1;1H\x1b[J";

/// `text`, then written blanks up to `cols`: a row padded to the edge of a
/// terminal `cols` wide.
fn padded(text: &str, cols: u16) -> String {
    format!("{text}{}", " ".repeat(cols as usize - text.chars().count()))
}

/// The bytes of a Codex redraw up to its padded row, the row itself (drawn
/// for a terminal `cols` wide) and what follows it. Codex's recorded frames
/// follow the row with a cursor move to the next thing they draw.
type Frame = (String, String, String);

/// A Codex redraw for a terminal `cols` wide: a dialog's highlighted choice
/// (bold, inverse) padded to its edge, then the next choice.
fn codex_choice_parts(cols: u16) -> Frame {
    (
        format!("{CODEX_REDRAW}\x1b[2;3H\x1b[1mFolder access\x1b[0m\x1b[8;1H\x1b[1;7m"),
        padded("› 1. Trust and continue", cols),
        "\x1b[0m\x1b[9;3H2. Back".to_string(),
    )
}

/// A Codex redraw for a terminal `cols` wide: the dim row under a finished
/// turn, padded to its edge, then the composer's row.
fn codex_turn_parts(cols: u16) -> Frame {
    (
        format!("{CODEX_REDRAW}\x1b[12;1H\x1b[2m"),
        padded("  Worked for 3s • 7:03 PM", cols),
        "\x1b[0m\x1b[44;1H ".to_string(),
    )
}

/// A Codex 0.178.0 redraw for a terminal `cols` wide: the rule above its
/// input box, `─` across the width in one run as the recorded frames draw it
/// (`tests/fixtures/codex-inbox/nudged`), then the box's row.
fn codex_rule_parts(cols: u16) -> Frame {
    (
        format!("{CODEX_REDRAW}\x1b[42;1H\x1b[38;2;128;128;128;49m"),
        "─".repeat(cols as usize),
        "\x1b[39m\x1b[43;1H› \x1b[2mAsk Codex to do anything\x1b[0m".to_string(),
    )
}

/// A Codex redraw for a terminal `cols` wide in a pane 50 rows tall: its last
/// row, `⚠ 1 warning · f2 to view` aligned right and one written blank short
/// of the edge, then the cursor back in the input box.
fn codex_notice_parts(cols: u16) -> Frame {
    let notice = "⚠ 1 warning · f2 to view ";
    let left = "  ← for agents";
    let gap = cols as usize - left.chars().count() - notice.chars().count();
    (
        format!("{CODEX_REDRAW}\x1b[50;1H"),
        format!("{left}{}{notice}", " ".repeat(gap)),
        "\x1b[43;3H".to_string(),
    )
}

fn whole((head, row, tail): Frame) -> Vec<u8> {
    format!("{head}{row}{tail}").into_bytes()
}

fn codex_choice(cols: u16) -> Vec<u8> {
    whole(codex_choice_parts(cols))
}

fn codex_turn(cols: u16) -> Vec<u8> {
    whole(codex_turn_parts(cols))
}

/// A Codex start-up redraw for a terminal `drawn` columns wide: the logo's
/// top row at `drawn / 2 - 5`.
fn codex_logo(drawn: u16) -> Vec<u8> {
    format!("{CODEX_REDRAW}\x1b[17;{}H⣿⣿⣿⣿⣿⣿", drawn / 2 - 5 + 1).into_bytes()
}

/// A Claude Code redraw: the full-redraw marker and an empty composer
/// between two rules `rule` cells long.
fn claude_frame_parts(rule: u16) -> Frame {
    let rule = "─".repeat(rule as usize);
    (
        "\x1b[2J\x1b[H\x1b[20;1H".to_string(),
        rule.clone(),
        format!("\x1b[21;1H❯\u{a0}\x1b[22;1H{rule}\x1b[23;3Hstatus\x1b[21;3H"),
    )
}

fn claude_frame(rule: u16) -> Vec<u8> {
    whole(claude_frame_parts(rule))
}

fn clean(state: &EvidenceState) -> bool {
    matches!(state.status(), EvidenceStatus::Clean { .. })
}

/// Codex's profile with the agreement rule off (issue #2262), for the tests
/// of what Codex's width and pair witnesses alone decide: with it on, a
/// frame those witnesses refuse can still be Clean on agreement, and the
/// agreement tests below say when.
fn codex_witness_only() -> &'static ScreenProfile {
    static PROFILE: std::sync::OnceLock<ScreenProfile> = std::sync::OnceLock::new();
    PROFILE.get_or_init(|| ScreenProfile {
        agreement: false,
        ..CODEX_PROFILE
    })
}

fn pending_after_edge(state: &EvidenceState) -> bool {
    matches!(
        state.status(),
        EvidenceStatus::Pending {
            after_edge: Some(_),
            ..
        }
    )
}

/// Scenario: Shrink a Codex terminal and a Claude Code terminal, then push each agent's full redraw drawn for the old, wider width: a dialog's padded choice and Codex's padded turn row, and Claude Code's rule one cell longer than the new width (the 81-cell rule after an edge to 80). Each stays pending: a padded row drawn wider runs past the new edge. The redraw drawn for the width in force turns each Clean.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_redraw_for_a_wider_terminal_stays_pending() {
    for (stale, fresh) in [
        (codex_choice(200), codex_choice(180)),
        (codex_turn(200), codex_turn(180)),
        (codex_choice(181), codex_turn(180)),
    ] {
        let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 200);
        state.push(&codex_choice(200), |_| Vec::new());
        assert!(clean(&state), "the control at the spawn width");
        state.edge(EdgeReason::Resize, 50, 180);
        state.push(&stale, |_| Vec::new());
        assert!(pending_after_edge(&state), "{:?}", state.status());
        state.push(&fresh, |_| Vec::new());
        assert!(clean(&state), "{:?}", state.status());
    }
    let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 24, 81);
    state.push(&claude_frame(81), |_| Vec::new());
    assert!(clean(&state));
    state.edge(EdgeReason::Resize, 24, 80);
    state.push(&claude_frame(81), |_| Vec::new());
    assert!(pending_after_edge(&state), "{:?}", state.status());
    state.push(&claude_frame(80), |_| Vec::new());
    assert!(clean(&state));
}

/// Scenario: Codex's start-up logo sits at the same column for the two widths 2k and 2k + 1. Move a terminal from 201 to 200 columns (the even width), and another from 200 to 201 (the odd width), and push a logo drawn for each width: every one turns the state Clean on the pair witness (issue #2124), since it reads the same at either width. A terminal that has only ever been 200 or only ever 201 columns wide is Clean on its own logo as a width witness, and one moved from 200 to 198, a width that does not share the logo's column, refuses the 200-column logo on the witnesses alone (with the agreement rule off) and takes its own.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_logo_two_adjacent_widths_share_is_clean_on_the_pair_witness() {
    for (spawned, now) in [(201, 200), (200, 201)] {
        for drawn in [spawned, now] {
            let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, spawned);
            state.edge(EdgeReason::Resize, 50, now);
            state.push(&codex_logo(drawn), |_| Vec::new());
            assert!(
                clean(&state) && state.pair_held(),
                "{spawned} → {now}, drawn for {drawn}: {:?}",
                state.status()
            );
        }
    }
    for cols in [200, 201] {
        let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, cols);
        state.push(&codex_logo(cols), |_| Vec::new());
        assert!(clean(&state), "only ever {cols} wide");
        assert!(!state.pair_held(), "only ever {cols} wide");
    }
    let mut state = EvidenceState::new(Some(codex_witness_only()), 50, 200);
    state.edge(EdgeReason::Resize, 50, 198);
    state.push(&codex_logo(200), |_| Vec::new());
    assert!(pending_after_edge(&state));
    state.push(&codex_logo(198), |_| Vec::new());
    assert!(clean(&state));
    assert!(!state.pair_held());
}

/// Scenario: Reproduce issue #2124's pane: a Codex generation started at 180 columns whose pane went to 117, then 116, then 117 again, as an orchestration's layout can, and push Codex's start-up logo drawn for 117 columns. The state is Clean on the pair witness, where before it stayed pending until the agent's first prompt. The same holds with the pane left at 116 after 117.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_fresh_codex_at_117_columns_after_116_is_clean_on_its_logo() {
    for (path, now) in [([117, 116, 117], 117), ([116, 117, 116], 116)] {
        let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 180);
        for cols in path {
            state.edge(EdgeReason::Resize, 50, cols);
        }
        assert_eq!(state.widths(), (now, vec![116, 117, 180]));
        state.push(&codex_logo(now), |_| Vec::new());
        assert!(
            clean(&state) && state.pair_held(),
            "{path:?}: {:?}",
            state.status()
        );
    }
}

/// Scenario: With the terminal having had both 200 and 201 columns, push Codex's logo together with writes that a terminal 200 wide and one 201 wide would show differently: a character at column 200 (clamped into column 199 at 200 wide), a wide character from column 199 (which only the wider terminal fits there), a move past the edge followed by a move back, an erase to the end of the row and a character (Qodo's review of the first version, which only watched the last column), and text across 201 columns. Each stays pending, at 200 and at 201 columns, and so does a later logo that reads the same at both: the pair witness is spent until the next layout edge. A width witness, Codex's padded turn row drawn for the width in force, still turns it Clean.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_logo_that_reads_differently_at_the_two_widths_stays_pending() {
    let across = |cols: usize| format!("\x1b[30;1H{}", "x".repeat(cols));
    let writes = [
        "\x1b[30;201Hx".to_string(),
        "\x1b[30;200H\u{4e2d}".to_string(),
        "\x1b[30;201H\x1b[D\x1b[KX".to_string(),
        across(201),
    ];
    for (spawned, now) in [(201, 200), (200, 201)] {
        for write in &writes {
            let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, spawned);
            state.edge(EdgeReason::Resize, 50, now);
            let mut frame = codex_logo(now);
            frame.extend_from_slice(write.as_bytes());
            frame.extend_from_slice(b"\x1b[47;3H");
            state.push(&frame, |_| Vec::new());
            assert!(
                pending_after_edge(&state),
                "{spawned} → {now}, {write:?}: {:?}",
                state.status()
            );
            state.push(&codex_logo(now), |_| Vec::new());
            assert!(pending_after_edge(&state), "{spawned} → {now}, {write:?}");
            state.push(&codex_turn(now), |_| Vec::new());
            assert!(clean(&state) && !state.pair_held(), "{spawned} → {now}");
        }
    }
}

/// Scenario: Turn a 201-to-200-column Codex state Clean on its logo (the pair witness), push a write both widths show alike and see it stay Clean, then push a move past the edge, a move back, an erase to the end of the row and a character, which the two widths place in different columns: the state returns to pending, so a frame read there no longer stands. A second state, Clean on the logo the same way, gets Codex's padded turn row drawn for 200 columns, a width witness: it stays Clean, now on the width witness.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_clean_on_the_pair_witness_ends_when_the_readings_differ() {
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 201);
    state.edge(EdgeReason::Resize, 50, 200);
    state.push(&codex_logo(200), |_| Vec::new());
    assert!(clean(&state) && state.pair_held());
    state.push(b"\x1b[47;3Hhello", |_| Vec::new());
    assert!(
        clean(&state) && state.pair_held(),
        "a write both widths show alike"
    );
    state.push(b"\x1b[30;201H\x1b[D\x1b[KX\x1b[47;8H", |_| Vec::new());
    assert!(pending_after_edge(&state), "{:?}", state.status());
    assert!(!state.pair_held());
    assert!(state.clean_frame().is_none());

    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 201);
    state.edge(EdgeReason::Resize, 50, 200);
    state.push(&codex_logo(200), |_| Vec::new());
    assert!(clean(&state) && state.pair_held());
    state.push(&codex_turn(200), |_| Vec::new());
    assert!(clean(&state), "{:?}", state.status());
    assert!(!state.pair_held());
}

/// Scenario: Replay each of Codex 0.164.0's recorded redraws after an edge to an even width W (its ten resizes, to 160, 120, 100, 90, 180, 140, 110, 170, 130 and 200 columns, and its ten nudges' restores to 200), from the edge to the next one, through two evidence states that have both had W and W + 1: one now W columns wide, the width the redraw was drawn for, and one now W + 1 wide, reading the same bytes one column wider. Both end Clean on the pair witness, and every row reads the same in both.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_recorded_redraws_read_the_same_at_both_widths_of_the_pair() {
    let run = run("codex-0.164.0-layout-start-50x200");
    let mut seen = 0;
    for (i, &(off, rows, w)) in run.edges.iter().enumerate() {
        let end = run.edges.get(i + 1).map(|e| e.0).unwrap_or(run.bytes.len());
        // Edges to an even width only: each recorded nudge shrinks to 199
        // columns and is restored four bytes later.
        if w % 2 != 0 {
            continue;
        }
        let read = |spawned: u16, now: u16| {
            let mut state = EvidenceState::new(Some(&CODEX_PROFILE), rows, spawned);
            state.edge(EdgeReason::Resize, rows, now);
            let mut pos = off;
            run.feed(&mut state, &mut pos, end);
            assert!(
                clean(&state) && state.pair_held(),
                "resize to {w}, read at {now}: {:?}",
                state.status()
            );
            state.clean_frame().unwrap()
        };
        let (drawn, wider) = (read(w + 1, w), read(w, w + 1));
        for r in 0..rows {
            assert_eq!(
                drawn.text_from(r, 0),
                wider.text_from(r, 0),
                "resize to {w}, row {r}"
            );
        }
        seen += 1;
    }
    assert_eq!(seen, 20);
}

/// Scenario: Push redraws whose rows reach the right edge without being a witness: for Codex, read on its witnesses alone, plain text exactly as wide as the terminal, plain text padded to the edge, the dim turn row's words run to the edge with no padding, and a numbered choice padded to the edge but not highlighted; for Claude Code, a row of other characters across the width and a rule with one cell broken. Each leaves the state pending, and still pending after a carriage return or a cursor move ends the row; a real witness pushed after them turns it Clean.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_text_reaching_the_edge_is_not_a_witness() {
    let cols = 200;
    let mut state = EvidenceState::new(Some(codex_witness_only()), 50, cols);
    for row in [
        "x".repeat(cols as usize),
        padded("  hello", cols),
        format!(
            "\x1b[2m  Worked for {}\x1b[0m",
            "x".repeat(cols as usize - 13)
        ),
        padded("› 1. Trust and continue", cols),
    ] {
        state.push(format!("{CODEX_REDRAW}\x1b[5;1H{row}").as_bytes(), |_| {
            Vec::new()
        });
        assert!(
            matches!(state.status(), EvidenceStatus::Pending { .. }),
            "{row:?}"
        );
        // The row has ended once the cursor leaves it, so from here on only
        // the row's shape keeps it from being a witness.
        for tail in ["\r", "\x1b[45;1H"] {
            state.push(tail.as_bytes(), |_| Vec::new());
            assert!(
                matches!(state.status(), EvidenceStatus::Pending { .. }),
                "{row:?} then {tail:?}"
            );
        }
    }
    state.push(&codex_turn(cols), |_| Vec::new());
    assert!(clean(&state));

    let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 24, 80);
    let broken = format!("{}x{}", "─".repeat(40), "─".repeat(39));
    for row in ["=".repeat(80), broken] {
        state.push(format!("\x1b[2J\x1b[H\x1b[20;1H{row}").as_bytes(), |_| {
            Vec::new()
        });
        assert!(
            matches!(state.status(), EvidenceStatus::Pending { .. }),
            "{row:?}"
        );
        for tail in ["\r\n", "\x1b[22;1H"] {
            state.push(tail.as_bytes(), |_| Vec::new());
            assert!(
                matches!(state.status(), EvidenceStatus::Pending { .. }),
                "{row:?} then {tail:?}"
            );
        }
    }
    state.push(&claude_frame(80), |_| Vec::new());
    assert!(clean(&state));
}

/// The stale frames a shrink can leave behind, each with the profile, the
/// width the terminal had and the width it has now: Claude Code's rule one
/// cell and twenty cells too long, and Codex's choice and turn rows padded one
/// column and twenty columns too wide, read on Codex's witnesses alone
/// ([`codex_witness_only`]; the agreement rule's own stale-frame test is
/// `doorbell_044_agreement_ends_at_the_first_reading_that_differs`).
fn stale_frames() -> Vec<(&'static str, &'static ScreenProfile, u16, u16, Frame, Frame)> {
    let mut out: Vec<(&'static str, &'static ScreenProfile, u16, u16, Frame, Frame)> = Vec::new();
    for (old, new) in [(81, 80), (200, 180)] {
        out.push((
            "claude rule",
            &CLAUDE_PROFILE,
            old,
            new,
            claude_frame_parts(old),
            claude_frame_parts(new),
        ));
    }
    for (old, new) in [(181, 180), (200, 180)] {
        out.push((
            "codex choice",
            codex_witness_only(),
            old,
            new,
            codex_choice_parts(old),
            codex_choice_parts(new),
        ));
        out.push((
            "codex turn",
            codex_witness_only(),
            old,
            new,
            codex_turn_parts(old),
            codex_turn_parts(new),
        ));
        out.push((
            "codex rule",
            codex_witness_only(),
            old,
            new,
            codex_rule_parts(old),
            codex_rule_parts(new),
        ));
        out.push((
            "codex notice",
            codex_witness_only(),
            old,
            new,
            codex_notice_parts(old),
            codex_notice_parts(new),
        ));
    }
    out
}

/// A state of `profile` spawned `old` columns wide, Clean on its own frame,
/// then shrunk to `new`.
fn shrunk(
    profile: &'static ScreenProfile,
    rows: u16,
    old: u16,
    new: u16,
    own: &[u8],
) -> EvidenceState {
    let mut state = EvidenceState::new(Some(profile), rows, old);
    state.push(own, |_| Vec::new());
    assert!(clean(&state), "the control at the spawn width");
    state.edge(EdgeReason::Resize, rows, new);
    state
}

/// Push `chunks` in order, asserting after each push that the state is not
/// Clean and gives no clean frame.
fn never_clean<'a>(
    state: &mut EvidenceState,
    chunks: impl IntoIterator<Item = &'a [u8]>,
    what: &str,
) {
    for (i, chunk) in chunks.into_iter().enumerate() {
        state.push(chunk, |_| Vec::new());
        assert!(
            !clean(state) && state.clean_frame().is_none(),
            "{what}: Clean after push {i}: {:?}",
            state.status()
        );
    }
}

/// Scenario: Shrink a Claude Code terminal and a Codex terminal (read on Codex's witnesses alone), then push each agent's redraw drawn for the old, wider width with the PTY read cut right after the last cell that fits the new width: Claude Code's rule, and Codex's padded choice and turn rows, its rule above the input box and its notice at the end of the last row, one column and twenty columns too wide. At the cut the row looks exactly like the one drawn for the new width, but the state stays pending there, after the rest of the stale redraw arrives, and when the redraw is pushed one byte at a time or cut at any other single place. The redraw drawn for the width in force, pushed whole, one byte at a time or cut anywhere, turns it Clean.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_wider_row_cut_at_the_new_edge_is_never_clean() {
    let rows = 50;
    for (what, profile, old, new, stale, fresh) in stale_frames() {
        let own = match what {
            "claude rule" => claude_frame(old),
            _ => codex_choice(old),
        };
        let bytes = whole(stale.clone());
        let fits: String = stale.1.chars().take(new as usize).collect();
        let cut = stale.0.len() + fits.len();
        assert!(
            bytes.len() > cut && stale.1.chars().count() > new as usize,
            "{what} {old} → {new}: the stale row is wider than the new edge"
        );

        // The reviewers' cut: right after the last cell that fits.
        let mut state = shrunk(profile, rows, old, new, &own);
        never_clean(
            &mut state,
            [&bytes[..cut], &bytes[cut..]],
            &format!("{what} {old} → {new}, cut at the edge"),
        );
        assert!(pending_after_edge(&state), "{:?}", state.status());

        // One byte per push.
        let mut state = shrunk(profile, rows, old, new, &own);
        never_clean(
            &mut state,
            bytes.chunks(1),
            &format!("{what} {old} → {new}, a byte at a time"),
        );

        // Every other single cut.
        for at in 1..bytes.len() {
            let mut state = shrunk(profile, rows, old, new, &own);
            never_clean(
                &mut state,
                [&bytes[..at], &bytes[at..]],
                &format!("{what} {old} → {new}, cut at {at}"),
            );
        }

        // The redraw for the width in force, after the stale one: Clean however
        // it is cut.
        let fresh = whole(fresh);
        let mut state = shrunk(profile, rows, old, new, &own);
        state.push(&bytes, |_| Vec::new());
        state.push(&fresh, |_| Vec::new());
        assert!(clean(&state), "{what} {new}: {:?}", state.status());
        let mut state = shrunk(profile, rows, old, new, &own);
        state.push(&bytes, |_| Vec::new());
        for byte in fresh.chunks(1) {
            state.push(byte, |_| Vec::new());
        }
        assert!(clean(&state), "{what} {new}, a byte at a time");
        for at in 1..fresh.len() {
            let mut state = shrunk(profile, rows, old, new, &own);
            state.push(&bytes, |_| Vec::new());
            state.push(&fresh[..at], |_| Vec::new());
            state.push(&fresh[at..], |_| Vec::new());
            assert!(clean(&state), "{what} {new}, cut at {at}");
        }
    }
}

/// Scenario: Push a Codex choice row, turn row, rule and notice (read on Codex's witnesses alone) and a Claude Code rule drawn for the width in force, ending the push right after the row's last cell. The state stays pending until the next byte moves the cursor off the row, and turns Clean then.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_witness_row_counts_once_the_row_has_ended() {
    for (profile, (head, row, tail), cols) in [
        (codex_witness_only(), codex_choice_parts(180), 180),
        (codex_witness_only(), codex_turn_parts(180), 180),
        (codex_witness_only(), codex_rule_parts(180), 180),
        (codex_witness_only(), codex_notice_parts(180), 180),
        (&CLAUDE_PROFILE, claude_frame_parts(80), 80),
    ] {
        let mut state = EvidenceState::new(Some(profile), 50, cols);
        state.push(format!("{head}{row}").as_bytes(), |_| Vec::new());
        assert!(
            matches!(state.status(), EvidenceStatus::Pending { .. }),
            "{row:?}: {:?}",
            state.status()
        );
        assert!(state.clean_frame().is_none());
        state.push(tail.as_bytes(), |_| Vec::new());
        assert!(clean(&state), "{row:?}: {:?}", state.status());
    }
}

/// How a replay cuts the recorded bytes into pushes.
#[derive(Clone, Copy, Debug)]
enum Cuts {
    /// As the PTY returned them.
    Reads,
    /// One byte per push.
    Bytes,
    /// At pseudo-random places, from this seed.
    Random(u64),
}

/// Replay `stem` through an evidence state of `profile`, each edge at its
/// recorded place, the bytes cut into pushes by `cuts`, and assert that the
/// state is Clean at each of the twenty edges' screenshots.
fn each_edge_ends_clean(dir: &str, stem: &str, profile: &'static ScreenProfile, cuts: Cuts) {
    let run = run_in(dir, stem);
    let mut state = EvidenceState::new(Some(profile), run.rows, run.cols);
    let mut rng = match cuts {
        Cuts::Random(seed) => seed | 1,
        _ => 1,
    };
    let mut pos = 0;
    let mut feed = |state: &mut EvidenceState, pos: &mut usize, end: usize| match cuts {
        Cuts::Reads => run.feed(state, pos, end),
        Cuts::Bytes => {
            while *pos < end {
                state.push(&run.bytes[*pos..*pos + 1], |_| Vec::new());
                *pos += 1;
            }
        }
        Cuts::Random(_) => {
            while *pos < end {
                // xorshift64
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let next = (*pos + 1 + (rng % 512) as usize).min(end);
                state.push(&run.bytes[*pos..next], |_| Vec::new());
                *pos = next;
            }
        }
    };
    let mut shots: Vec<(usize, String)> = run.index["points"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.starts_with("resize-") || k.starts_with("nudge-"))
        .map(|(k, v)| (v.as_u64().unwrap() as usize, k.clone()))
        .collect();
    shots.sort();
    assert_eq!(shots.len(), 20, "{stem}");
    let mut edges = run.edges.iter().peekable();
    for (shot, name) in shots {
        while let Some(&&(off, r, c)) = edges.peek() {
            if off >= shot {
                break;
            }
            feed(&mut state, &mut pos, off);
            state.edge(EdgeReason::Resize, r, c);
            edges.next();
        }
        feed(&mut state, &mut pos, shot);
        assert!(
            matches!(state.status(), EvidenceStatus::Clean { .. }),
            "{stem} {name} ({cuts:?}): {:?}",
            state.status()
        );
    }
}

/// Replay `stem` read by read, one byte per push and cut at pseudo-random
/// places, and assert every edge Clean by its screenshot each time.
fn edges_end_clean_however_cut(dir: &str, stem: &str, profile: &'static ScreenProfile) {
    for cuts in [
        Cuts::Reads,
        Cuts::Bytes,
        Cuts::Random(0x5eed_1666),
        Cuts::Random(0xdead_beef),
    ] {
        each_edge_ends_clean(dir, stem, profile, cuts);
    }
}

/// Scenario: Replay Codex 0.164.0's recorded start-up run, with its ten resizes and ten nudges at their recorded places, through an evidence state three ways: read by read as the PTY returned the bytes, one byte per push, and cut at pseudo-random places. Every edge is Clean again by its screenshot, however the bytes were cut.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_0164_start_edges_end_clean_however_cut() {
    edges_end_clean_however_cut(
        "codex-inbox",
        "codex-0.164.0-layout-start-50x200",
        &CODEX_PROFILE,
    );
}

/// Scenario: Replay Codex 0.164.0's recorded run after a first prompt, with its ten resizes and ten nudges at their recorded places, read by read, one byte per push and cut at pseudo-random places. Every edge is Clean again by its screenshot, however the bytes were cut.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_0164_turn_edges_end_clean_however_cut() {
    edges_end_clean_however_cut(
        "codex-inbox",
        "codex-0.164.0-layout-turn-50x200",
        &CODEX_PROFILE,
    );
}

/// Scenario: Replay Codex 0.160.0's recorded start-up run, with its ten resizes and ten nudges at their recorded places, read by read, one byte per push and cut at pseudo-random places. Every edge is Clean again by its screenshot, however the bytes were cut.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_0160_start_edges_end_clean_however_cut() {
    edges_end_clean_however_cut(
        "codex-inbox",
        "codex-0.160.0-layout-start-50x200",
        &CODEX_PROFILE,
    );
}

/// Scenario: Replay Claude Code 2.1.310's recorded run, with its ten resizes and ten nudges at their recorded places, through an evidence state read by read, one byte per push and cut at pseudo-random places. Every edge is Clean again by its screenshot, however the bytes were cut.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_claude_2_1_310_edges_end_clean_however_cut() {
    edges_end_clean_however_cut(
        "claude-inbox",
        "claude-2.1.310-layout-50x200",
        &CLAUDE_PROFILE,
    );
}

/// What ConPTY sent for a whole launch on Windows Server 2025, in a pane of 30
/// rows by 110 columns (`tests/fixtures/claude-inbox/conpty/README.md`).
fn conpty(stem: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{stem}.bin"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

const CONPTY_CLAUDE: [&str; 2] = [
    "claude-inbox/conpty/claude-term",
    "claude-inbox/conpty/claude-wt",
];

/// Scenario: Read what ConPTY passed on when Claude Code 2.1.353 started in a Windows pane of 110 columns, where no line break follows a row that fills the pane. The deck takes the screen as drawn for the pane's size, and it shows the ready, empty input box a message can be typed into.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_claude_drawn_through_conpty_is_clean() {
    for stem in CONPTY_CLAUDE {
        let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 30, 110);
        state.push(&conpty(stem), |_| Vec::new());
        let frame = state.clean_frame().unwrap_or_else(|| {
            panic!(
                "{stem}: the deck does not take the screen as drawn for this size: {:?}",
                state.status()
            )
        });
        assert!(CLAUDE_PROFILE.empty_and_ready(&frame), "{stem}");
    }
}

/// Scenario: Feed the same Windows screens, drawn for 110 columns, to panes one and ten columns narrower, whole and one byte at a time. The deck never takes them as drawn for the narrower pane.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_claude_drawn_through_conpty_for_a_wider_pane_is_never_clean() {
    for stem in CONPTY_CLAUDE {
        let bytes = conpty(stem);
        for cols in [109, 100] {
            for size in [bytes.len(), 1] {
                let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 30, cols);
                for part in bytes.chunks(size) {
                    state.push(part, |_| Vec::new());
                    assert!(
                        state.clean_frame().is_none(),
                        "{stem} at {cols} columns, {size} bytes at a time"
                    );
                }
            }
        }
    }
}

/// Scenario: Read what ConPTY passed on when Codex 0.179.0 started in a Windows pane, up to its sign-in page. The deck takes the screen as drawn for the pane's size, and it shows the ready, empty input box.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_drawn_through_conpty_is_clean() {
    let bytes = conpty("codex-inbox/conpty/codex-signin");
    let page = b"\x1b[1;3HWelcome";
    let end = bytes.windows(page.len()).position(|w| w == page).unwrap();
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 30, 110);
    state.push(&bytes[..end], |_| Vec::new());
    let frame = state.clean_frame().expect("a frame drawn for this size");
    assert!(CODEX_PROFILE.empty_and_ready(&frame));
}

/// A pane on Windows Server 2025 through eight size changes or more, as ConPTY drew
/// it: its bytes, the stretches between the changes, and where each read
/// ended.
struct Resized {
    stem: &'static str,
    bytes: Vec<u8>,
    stretches: Vec<Stretch>,
    read_ends: Vec<usize>,
    /// Where a prompt was typed and where it was sent, if one was.
    prompt: Option<(usize, usize)>,
    /// Where Ctrl-U cleared the line that had been in the box, if it did.
    cleared: Option<usize>,
}

/// What a pane drew from one size change (or its start) to the next.
struct Stretch {
    /// `None` for the pane's start.
    reason: Option<EdgeReason>,
    from: usize,
    to: usize,
    rows: u16,
    cols: u16,
}

impl Resized {
    /// `tests/fixtures/<agent>-inbox/conpty/resize/<stem>`.
    fn read(stem: &'static str) -> Self {
        let agent = stem.split('-').next().unwrap();
        let base = format!("{agent}-inbox/conpty/resize/{stem}");
        let bytes = conpty(&base);
        let index = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("{base}.json"));
        let index: serde_json::Value =
            serde_json::from_slice(&std::fs::read(index).unwrap()).unwrap();
        let number = |value: &serde_json::Value| usize::try_from(value.as_u64().unwrap()).unwrap();
        let size = |value: &serde_json::Value| u16::try_from(number(value)).unwrap();
        let mut stretches = vec![Stretch {
            reason: None,
            from: 0,
            to: 0,
            rows: size(&index["rows"]),
            cols: size(&index["cols"]),
        }];
        let changes = index["changes"].as_array().unwrap();
        for (i, change) in changes.iter().enumerate() {
            let from = number(&change[0]);
            stretches.last_mut().unwrap().to = from;
            stretches.push(Stretch {
                // Each recording ends on the deck's own nudge.
                reason: Some(match changes.len() - i {
                    2 => EdgeReason::NudgeShrink,
                    1 => EdgeReason::NudgeRestore,
                    _ => EdgeReason::Resize,
                }),
                from,
                to: bytes.len(),
                rows: size(&change[1]),
                cols: size(&change[2]),
            });
        }
        let mut end = 0;
        let read_ends = index["reads"].as_array().unwrap().iter().map(|length| {
            end += number(length);
            end
        });
        let read_ends = read_ends.collect();
        assert_eq!(end, bytes.len(), "{stem}");
        Self {
            stem,
            bytes,
            stretches,
            read_ends,
            prompt: index["prompt"]
                .as_array()
                .map(|at| (number(&at[0]), number(&at[1]))),
            cleared: index.get("cleared").map(number),
        }
    }

    /// Push the bytes `from..to` at once. A parser that starts at a redraw in
    /// them is told whether the agent had hidden the cursor by then, as the
    /// daemon's is: Claude Code hides it once, at its start, and paints its own.
    fn push(&self, state: &mut EvidenceState, from: usize, to: usize) {
        state.push(&self.bytes[from..to], |at| {
            let before = &self.bytes[..from + at];
            let last = |pattern: &[u8]| before.windows(pattern.len()).rposition(|w| w == pattern);
            match last(b"\x1b[?25l") > last(b"\x1b[?25h") {
                true => b"\x1b[?25l".to_vec(),
                false => Vec::new(),
            }
        });
    }

    fn profile(&self) -> &'static ScreenProfile {
        match self.stem.starts_with("claude") {
            true => &CLAUDE_PROFILE,
            false => &CODEX_PROFILE,
        }
    }

    /// The state at the end of stretch `last`, or at the pane's start.
    fn state_after(&self, last: Option<usize>) -> EvidenceState {
        let start = &self.stretches[0];
        let mut state = EvidenceState::new(Some(self.profile()), start.rows, start.cols);
        for stretch in &self.stretches[..last.map_or(0, |last| last + 1)] {
            stretch.enter(&mut state);
            state.push(&self.bytes[stretch.from..stretch.to], |_| Vec::new());
        }
        state
    }
}

impl Stretch {
    fn enter(&self, state: &mut EvidenceState) {
        if let Some(reason) = self.reason {
            state.edge(reason, self.rows, self.cols);
        }
    }

    fn name(&self) -> String {
        format!("{}x{} from byte {}", self.rows, self.cols, self.from)
    }
}

/// Where each push of a stretch ends.
type Cut<'a> = dyn Fn(&Stretch) -> Vec<usize> + 'a;

/// Whether the deck takes the screen as drawn for the size in force.
fn taken(state: &EvidenceState) -> bool {
    matches!(state.status(), EvidenceStatus::Clean { .. })
}

/// Where the first `pattern` at or after `from` starts in `bytes`.
fn find(bytes: &[u8], pattern: &[u8], from: usize) -> usize {
    let found = bytes[from..]
        .windows(pattern.len())
        .position(|window| window == pattern);
    from + found.unwrap_or_else(|| panic!("no {:?} from {from}", pattern.escape_ascii()))
}

/// Scenario: Replay Claude Code and Codex in Windows panes through eight size changes, by one byte, seven bytes, the recorded reads and whole stretches. After each change the deck takes the screen once the agent has drawn it for the new size, at the same byte however the stream is cut, and keeps it until the next change. A Codex pane that got shorter is taken only after the deck's own nudge, and Codex's sign-in page, which has no input box, after no change at all.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_windows_pane_is_taken_once_redrawn_for_each_new_size() {
    const NEVER: usize = usize::MAX;
    let expected = [
        (
            "claude-empty",
            [2070, 7074, 11145, NEVER, 17629, 21866, 25425, 29425, 33423],
        ),
        (
            "claude-half",
            [1945, 6940, 11210, NEVER, 19587, 23808, 27153, 31121, 35103],
        ),
        (
            "codex-box",
            [1, 3096, 4550, NEVER, 5513, 7037, NEVER, 9462, 10757],
        ),
        (
            "codex-box-again",
            [1, 3080, 4534, NEVER, 5497, 7016, NEVER, 9223, 10682],
        ),
        (
            "codex-signin",
            [1, NEVER, NEVER, NEVER, NEVER, NEVER, NEVER, NEVER, NEVER],
        ),
    ];
    for (stem, expected) in expected {
        let pane = Resized::read(stem);
        assert_eq!(pane.stretches.len(), expected.len(), "{stem}");
        let fixed = |size: usize| {
            move |stretch: &Stretch| {
                (stretch.from..stretch.to)
                    .step_by(size)
                    .map(|at| (at + size).min(stretch.to))
                    .collect::<Vec<_>>()
            }
        };
        let reads = |stretch: &Stretch| {
            let mut ends = pane.read_ends.clone();
            ends.retain(|&end| end > stretch.from && end < stretch.to);
            if stretch.to > stretch.from {
                ends.push(stretch.to);
            }
            ends
        };
        let cuts: [(&str, &Cut); 4] = [
            ("one byte", &fixed(1)),
            ("seven bytes", &fixed(7)),
            ("a read", &reads),
            ("a stretch", &fixed(usize::MAX / 2)),
        ];
        for (cut, ends) in cuts {
            let mut state = pane.state_after(None);
            for (stretch, expected) in pane.stretches.iter().zip(expected) {
                let at = format!("{stem}, {cut} at a time, {}", stretch.name());
                stretch.enter(&mut state);
                let mut first = NEVER;
                let mut from = stretch.from;
                let ends = ends(stretch);
                for &end in &ends {
                    state.push(&pane.bytes[from..end], |_| Vec::new());
                    from = end;
                    if taken(&state) {
                        first = first.min(end);
                    } else {
                        assert_eq!(first, NEVER, "{at}: not taken any more at {end}");
                    }
                }
                let expected = ends.into_iter().find(|&end| end >= expected);
                assert_eq!(first, expected.unwrap_or(NEVER), "{at}");
                assert_eq!(state.clean_frame().is_some(), first != NEVER, "{at}");
                if let Some(frame) = state.clean_frame()
                    && stem.starts_with("codex-box")
                {
                    assert!(CODEX_PROFILE.empty_and_ready(&frame), "{at}");
                }
            }
        }
    }
}

const RESIZED: [&str; 5] = [
    "claude-empty",
    "claude-half",
    "codex-box",
    "codex-box-again",
    "codex-signin",
];

/// Scenario: Change the width of a Windows pane while what the agent drew for the old width is still on its way, at many places of the recorded stream. The deck takes no screen until everything drawn for the old width is through.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_windows_screen_on_its_way_through_a_width_change_is_not_taken() {
    for stem in RESIZED {
        let pane = Resized::read(stem);
        let mut tried = 0;
        for (i, pair) in pane.stretches.windows(2).enumerate() {
            let [before, after] = pair else {
                unreachable!()
            };
            if before.cols == after.cols {
                continue;
            }
            for place in (before.from..before.to).step_by(61) {
                tried += 1;
                let mut state = pane.state_after(i.checked_sub(1));
                before.enter(&mut state);
                state.push(&pane.bytes[before.from..place], |_| Vec::new());
                after.enter(&mut state);
                for at in place..before.to {
                    state.push(&pane.bytes[at..=at], |_| Vec::new());
                    assert!(
                        !taken(&state),
                        "{stem}: changed to {} at byte {place}, the old screen is taken at {at}",
                        after.name()
                    );
                }
            }
        }
        assert!(tried > 100, "{stem}: {tried} places");
    }
}

/// Scenario: Change the size of a Windows pane and read only the first thing Windows then draws, which is the agent's old screen cut or padded to the new size. The deck does not take it, for a change of width or of height, after any byte of it.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_the_old_screen_windows_redraws_by_itself_is_not_taken() {
    for stem in RESIZED {
        let pane = Resized::read(stem);
        let mut tried = 0;
        for (i, stretch) in pane.stretches.iter().enumerate().skip(1) {
            if stretch.from == stretch.to {
                continue;
            }
            tried += 1;
            let end = if stem.starts_with("claude") {
                find(&pane.bytes, b"\x1b[2J", stretch.from)
            } else {
                let first = find(&pane.bytes, b"\x1b[H", stretch.from);
                find(&pane.bytes, b"\x1b[H", first + 1)
            };
            assert!(end < stretch.to, "{stem}: {}", stretch.name());
            let mut state = pane.state_after(Some(i - 1));
            stretch.enter(&mut state);
            for at in stretch.from..end {
                state.push(&pane.bytes[at..=at], |_| Vec::new());
                assert!(
                    !taken(&state),
                    "{stem}: {}: the old screen is taken at byte {at}",
                    stretch.name()
                );
            }
        }
        assert_eq!(tried, 7, "{stem}");
    }
}

/// Scenario: Make a Windows pane narrower and clear its screen, then read Windows' redraw of Claude Code's old screen, whose lines fill the new width. The deck does not take it; it takes the screen Claude Code draws next.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_windows_redraw_of_the_old_screen_after_a_clear_is_not_taken() {
    let pane = Resized::read("claude-empty");
    let repaint = &pane.bytes[7160..9166];
    let rule = "─".repeat(110);
    assert!(String::from_utf8_lossy(repaint).contains(&rule));

    let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 30, 120);
    state.edge(EdgeReason::Resize, 30, 110);
    state.push(b"\x1b[2J\x1b[H", |_| Vec::new());
    for at in 0..repaint.len() {
        state.push(&repaint[at..=at], |_| Vec::new());
        assert!(!taken(&state), "the old screen is taken at byte {at}");
    }
    state.push(&pane.bytes[9201..11228], |_| Vec::new());
    assert!(
        state.clean_frame().is_some(),
        "Claude Code's own redraw is not taken: {:?}",
        state.status()
    );
}

/// Scenario: Replay Claude Code in Windows panes through their size changes: with nothing typed, with a line typed that Ctrl-U clears at the end, and with a prompt sent and answered between two rounds of changes. Once each change has settled, the deck reads the box as Claude Code draws it: ready and empty, or the typed line with the cursor right after it.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_claude_codes_box_in_a_windows_pane_is_read_after_each_size_change() {
    for (stem, stretches) in [("claude-empty", 9), ("claude-half", 9), ("claude-turn", 17)] {
        let pane = Resized::read(stem);
        assert_eq!(pane.stretches.len(), stretches, "{stem}");
        let start = &pane.stretches[0];
        let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), start.rows, start.cols);
        let mut prompts = 0;
        for stretch in &pane.stretches {
            stretch.enter(&mut state);
            if stretch.from == stretch.to {
                continue; // The next change follows at once.
            }
            let shown = |state: &EvidenceState, typed: Option<&str>| {
                let at = format!("{stem}, {}, typed {typed:?}", stretch.name());
                let frame = state
                    .clean_frame()
                    .unwrap_or_else(|| panic!("{at}: not taken: {:?}", state.status()));
                match typed {
                    None => assert!(CLAUDE_PROFILE.empty_and_ready(&frame), "{at}"),
                    Some(line) => assert_eq!(
                        CLAUDE_PROFILE.holds(&frame, line),
                        Some(ComposerText::Exact),
                        "{at}"
                    ),
                }
            };
            let mut from = stretch.from;
            if let Some((typed, sent)) = pane.prompt
                && (stretch.from..stretch.to).contains(&typed)
            {
                prompts += 1;
                pane.push(&mut state, from, typed);
                shown(&state, None);
                pane.push(&mut state, typed, sent);
                shown(&state, Some("hello there"));
                from = sent;
            }
            if let Some(cleared) = pane.cleared {
                let end = cleared.min(stretch.to);
                pane.push(&mut state, from, end);
                shown(&state, Some("half a line"));
                from = end;
            }
            if from < stretch.to {
                pane.push(&mut state, from, stretch.to);
                shown(&state, None);
            }
        }
        assert_eq!(prompts, usize::from(pane.prompt.is_some()), "{stem}");
    }
}

/// Scenario: Replay Codex without its notice in the last row, in a Windows pane through eight size changes, a prompt sent and answered, and eight more changes. The deck takes its screen at the start and never again after the first change, also not after the finished turn: without the notice nothing on the screen tells a new drawing from Windows' redraw of the old one, so a message waits.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_without_its_notice_in_a_windows_pane_is_not_taken_after_a_size_change() {
    let pane = Resized::read("codex-quiet");
    assert_eq!(pane.stretches.len(), 17);
    let (_, sent) = pane.prompt.expect("a finished turn");
    let turn = find(&pane.bytes, "Worked for".as_bytes(), sent);
    assert!(turn < pane.stretches[9].from, "a turn finished in between");

    let mut state = pane.state_after(None);
    pane.push(&mut state, 0, pane.stretches[0].to);
    let frame = state.clean_frame().expect("the start is taken");
    assert!(CODEX_PROFILE.empty_and_ready(&frame));
    for stretch in &pane.stretches[1..] {
        stretch.enter(&mut state);
        for at in stretch.from..stretch.to {
            pane.push(&mut state, at, at + 1);
            assert!(!taken(&state), "{}: taken at byte {at}", stretch.name());
        }
    }
}

/// Codex's screen for `size`, cut or padded to `shown`, as Windows repaints it.
/// `from_top` says which rows a shorter pane loses.
fn codex_repainted(size: (u16, u16), shown: (u16, u16), from_top: bool) -> Vec<u8> {
    let (rows, cols) = (usize::from(size.0), usize::from(size.1));
    let notice = "⚠ 1 warning · f2 to view ";
    let mut screen = vec![String::new(); rows];
    screen[1] = "  >_ OpenAI Codex (v0.179.0)".into();
    screen[rows - 4] = "› Ask Codex to do anything".into();
    screen[rows - 1] = "  ? for shortcuts".into();
    let gap = cols - screen[rows - 1].chars().count() - notice.chars().count();
    screen[rows - 1] += &format!("{}{notice}", " ".repeat(gap));

    let (rows, cols) = (usize::from(shown.0), usize::from(shown.1));
    let lost = screen.len().saturating_sub(rows);
    if from_top {
        screen.drain(..lost);
    } else {
        screen.truncate(rows);
    }
    screen.resize(rows, String::new());
    let rows: Vec<String> = screen
        .into_iter()
        .map(|row| {
            let mut row: String = row.chars().take(cols).collect();
            if row.chars().count() < cols {
                row += "\x1b[K";
            }
            row
        })
        .collect();
    format!("\x1b[H{}\x1b[2;3H", rows.join("\r\n")).into_bytes()
}

/// Scenario: Give the deck a Windows redraw of Codex's screen with its notice at the right end of the last row, drawn for six sizes and shown in panes of six sizes, the rows a shorter pane loses taken from either end. The deck takes it only where the pane has the size the screen was drawn for.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codexs_notice_is_a_sign_only_at_the_size_it_was_drawn_for() {
    let drawn = [
        (30, 120),
        (30, 110),
        (30, 109),
        (35, 110),
        (30, 160),
        (30, 220),
    ];
    let panes = [
        (30, 120),
        (30, 110),
        (30, 109),
        (35, 110),
        (30, 80),
        (60, 110),
    ];
    let mut agreed = 0;
    for size in drawn {
        for pane in panes {
            for from_top in [false, true] {
                // A pane whose size is the screen's had another one before.
                let before = if size == pane { (30, 100) } else { size };
                let mut state = EvidenceState::new(Some(&CODEX_PROFILE), before.0, before.1);
                state.edge(EdgeReason::Resize, pane.0, pane.1);
                state.push(&codex_repainted(size, pane, from_top), |_| Vec::new());
                assert_eq!(
                    state.clean_frame().is_some(),
                    size == pane,
                    "drawn for {size:?}, shown at {pane:?}, rows lost from the top: {from_top}"
                );
                agreed += usize::from(size == pane);
            }
        }
    }
    assert_eq!(agreed, 8);
}

/// Scenario: Start a Codex generation's evidence state at 180 columns and resize its pane to 117, then 116, then 117 again, as an orchestration's split can (the revcxact review's MEDIUM-2). The widths the state reports for a diagnosis line are the current 117 and every width it has had, 116 and 117 among them, which is what makes Codex's logo the pair witness rather than a width witness.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_the_state_reports_every_width_its_pane_has_had() {
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 180);
    assert_eq!(state.widths(), (180, vec![180]));
    for cols in [117, 116, 117] {
        state.edge(EdgeReason::Resize, 50, cols);
    }
    assert_eq!(state.widths(), (117, vec![116, 117, 180]));
}

/// A Codex frame with no witness: the composer's empty row and its
/// placeholder, the cursor after the prompt glyph.
fn codex_composer_only() -> Vec<u8> {
    format!("{CODEX_REDRAW}\x1b[20;1H› \x1b[2mAsk Codex to do anything\x1b[0m\x1b[20;3H")
        .into_bytes()
}

/// Scenario: Replay real Codex 0.169.0 before its first prompt in two panes under 32 rows, where it draws no logo, as the PTY read it: one 27 × 162 whose box was typed into (`x`) and cleared, then nudged to 161 columns and back, and one 24 × 80 nudged to 79 and back. Read on Codex's witnesses alone, neither state is ever Clean, the hold issue #2262 reported. With the agreement rule each is Clean on agreement once the replay ends, at the width in force with the other width read alike, and the frame shows Codex's empty composer with its placeholder.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_short_codex_with_no_witness_is_clean_on_agreement() {
    for stem in ["codex-0.169.0-touched-27x162", "codex-0.169.0-nudged-24x80"] {
        let run = run_at("codex-inbox/short-pane", stem);
        assert_eq!(run.edges.len(), 2, "{stem}: a nudge's shrink and restore");
        for agreement in [false, true] {
            let profile = if agreement {
                &CODEX_PROFILE
            } else {
                codex_witness_only()
            };
            let mut state = EvidenceState::new(Some(profile), run.rows, run.cols);
            let mut ever = false;
            let mut pos = 0;
            for (i, &(off, rows, cols)) in run.edges.iter().enumerate() {
                while pos < off {
                    let next = run
                        .read_ends
                        .iter()
                        .copied()
                        .find(|&e| e > pos)
                        .unwrap_or(off);
                    let next = next.min(off);
                    state.push(&run.bytes[pos..next], |_| Vec::new());
                    ever |= clean(&state);
                    pos = next;
                }
                let reason = if i == 0 {
                    EdgeReason::NudgeShrink
                } else {
                    EdgeReason::NudgeRestore
                };
                state.edge(reason, rows, cols);
            }
            let rest: Vec<usize> = run.read_ends.iter().copied().filter(|&e| e > pos).collect();
            for end in rest {
                state.push(&run.bytes[pos..end], |_| Vec::new());
                ever |= clean(&state);
                pos = end;
            }
            if !agreement {
                assert!(!ever, "{stem}: Clean on a witness: {:?}", state.status());
                continue;
            }
            assert_eq!(
                state.clean_basis(),
                Some(CleanBasis::Agreement),
                "{stem}: {:?}",
                state.status()
            );
            assert_eq!(state.widths(), (run.cols, vec![run.cols - 1, run.cols]));
            let frame = state.clean_frame().unwrap();
            assert!(
                CODEX_PROFILE.empty_and_ready(&frame) && CODEX_PROFILE.placeholder_empty(&frame),
                "{stem}: the empty composer with its placeholder"
            );
        }
    }
}

/// Scenario: Shrink Codex terminals from 181 and from 200 columns to 180, both widths now recorded at one row count, then push Codex's padded choice and turn rows drawn for the old width: whole, a byte at a time, and cut once at every byte. The push that reads the row differently at the two widths ends the agreement rule: right after the last cell that fits the new edge both widths still show the same screen, and the next byte, which wraps at the narrower width only, leaves the state not Clean with the frame read at the cut no longer standing; once the stale redraw is all in the state is pending, gives no frame, and any frame read on agreement earlier no longer stands. The redraw drawn for the width in force turns it Clean on its width witness.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_agreement_ends_at_the_first_reading_that_differs() {
    let rows = 50;
    for (old, new) in [(181, 180), (200, 180)] {
        for (what, stale, fresh) in [
            ("choice", codex_choice_parts(old), codex_choice(new)),
            ("turn", codex_turn_parts(old), codex_turn(new)),
        ] {
            let bytes = whole(stale.clone());
            let fits: String = stale.1.chars().take(new as usize).collect();
            let cut = stale.0.len() + fits.len();
            let shrunk = || shrunk(&CODEX_PROFILE, rows, old, new, &codex_choice(old));
            let ended = |state: &EvidenceState, how: &str| {
                assert!(
                    pending_after_edge(state) && state.clean_frame().is_none(),
                    "{what} {old} → {new}, {how}: {:?}",
                    state.status()
                );
            };

            let mut state = shrunk();
            state.push(&bytes, |_| Vec::new());
            ended(&state, "whole");

            // Right after the last cell that fits, a terminal of either width
            // shows the same screen, so a frame read there is the one on
            // screen; the next byte wraps at the narrower width only, which
            // ends the rule, and the frame read at the cut no longer stands.
            let mut state = shrunk();
            state.push(&bytes[..cut], |_| Vec::new());
            let mark = state.clean_frame_marked().map(|(_, mark)| mark);
            state.push(&bytes[cut..cut + 1], |_| Vec::new());
            assert!(
                !clean(&state) && mark.is_none_or(|mark| !state.frame_unchanged(mark)),
                "{what} {old} → {new}: Clean past the edge cut: {:?}",
                state.status()
            );
            state.push(&bytes[cut + 1..], |_| Vec::new());
            ended(&state, "cut at the edge");

            let mut state = shrunk();
            let mut marks = Vec::new();
            for byte in bytes.chunks(1) {
                state.push(byte, |_| Vec::new());
                marks.extend(state.clean_frame_marked().map(|(_, mark)| mark));
            }
            ended(&state, "a byte at a time");
            assert!(marks.iter().all(|&mark| !state.frame_unchanged(mark)));

            for at in 1..bytes.len() {
                let mut state = shrunk();
                state.push(&bytes[..at], |_| Vec::new());
                let mark = state.clean_frame_marked().map(|(_, mark)| mark);
                state.push(&bytes[at..], |_| Vec::new());
                ended(&state, &format!("cut at {at}"));
                assert!(mark.is_none_or(|mark| !state.frame_unchanged(mark)));
            }

            let mut state = shrunk();
            state.push(&bytes, |_| Vec::new());
            state.push(&fresh, |_| Vec::new());
            assert_eq!(state.clean_basis(), Some(CleanBasis::Witness), "{what}");
        }
    }
}

/// Scenario: Push a Codex frame with no witness, only its empty composer. It is Clean on agreement in a terminal that has only ever had one width, and in one that has had up to four other widths at one row count. It stays pending in one that has had five other widths, in one whose row count changed, and for Claude Code, whose profile does not opt in. In a terminal that has had 100 and 90 columns, a write past the narrower edge reads differently at the two widths and the frame stays pending. Codex's start-up logo drawn for 200 columns, read at 198 after 200, reads the same at both and is Clean on agreement, where the witnesses alone refuse it.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_agreement_needs_one_row_count_and_few_enough_widths() {
    let frame = codex_composer_only();
    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 24, 100);
    state.push(&frame, |_| Vec::new());
    assert_eq!(state.clean_basis(), Some(CleanBasis::Agreement));

    let widths = |others: &[u16]| {
        let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 24, 100);
        for &cols in others {
            state.edge(EdgeReason::Resize, 24, cols);
        }
        state.edge(EdgeReason::Resize, 24, 100);
        state.push(&frame, |_| Vec::new());
        state
    };
    let four: Vec<u16> = (96..96 + AGREEMENT_TWINS_MAX as u16).collect();
    assert_eq!(
        widths(&four).clean_basis(),
        Some(CleanBasis::Agreement),
        "{four:?}"
    );
    let five: Vec<u16> = (95..96 + AGREEMENT_TWINS_MAX as u16).collect();
    let state = widths(&five);
    assert!(pending_after_edge(&state), "{five:?}: {:?}", state.status());

    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 24, 100);
    state.edge(EdgeReason::Resize, 30, 100);
    state.edge(EdgeReason::Resize, 24, 100);
    state.push(&frame, |_| Vec::new());
    assert!(pending_after_edge(&state), "{:?}", state.status());

    let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 24, 100);
    state.push(&frame, |_| Vec::new());
    assert!(!clean(&state), "{:?}", state.status());

    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 24, 100);
    state.edge(EdgeReason::Resize, 24, 90);
    let mut past = frame.clone();
    past.extend_from_slice(b"\x1b[5;95Hx\x1b[20;3H");
    state.push(&past, |_| Vec::new());
    assert!(pending_after_edge(&state), "{:?}", state.status());

    let mut state = EvidenceState::new(Some(&CODEX_PROFILE), 50, 200);
    state.edge(EdgeReason::Resize, 50, 198);
    state.push(&codex_logo(200), |_| Vec::new());
    assert_eq!(state.clean_basis(), Some(CleanBasis::Agreement));
    assert!(!state.pair_held());
}

/// The recorded Codex 0.178.0 that answered the doorbell's nudge one size
/// change at a time (`tests/fixtures/codex-inbox/nudged`), and the offset
/// `point` names in it.
fn nudged_codex() -> (Run, impl Fn(&str) -> usize) {
    let run = run_at("codex-inbox/nudged", "codex-0.178.0-nudged-46x117");
    let points = run.index["points"].clone();
    (run, move |point: &str| {
        points[point].as_u64().unwrap() as usize
    })
}

/// Scenario: Replay real Codex 0.178.0 in a pane the deck resized to 46 × 117 before Codex wrote anything, as the PTY read it in a lane-2 run of `orchestration/remit/015` (issue #2940): that first resize from the spawn size, then the doorbell's nudge to 116 columns and back, which Codex answers one size change at a time, two seconds apart, with a redraw for 116 columns and then one for 117. The deck takes the first on what reads the same at both widths, agreement or Codex's logo; that ends when the second reads differently at 116, and the deck then takes the second on its width witness, the rules across the whole width and the notice at the right edge, however the stream is cut. The frame it takes last is Codex's empty input box.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_answering_a_nudge_is_taken_on_its_rule_and_notice() {
    let (run, at) = nudged_codex();
    let reasons = [
        EdgeReason::Resize,
        EdgeReason::NudgeShrink,
        EdgeReason::NudgeRestore,
    ];
    let reads = run.read_ends.clone();
    let every = |size: usize| {
        (size..run.bytes.len())
            .step_by(size)
            .chain([run.bytes.len()])
            .collect::<Vec<_>>()
    };
    for (cut, ends) in [
        ("a read", reads),
        ("a byte", every(1)),
        ("seven bytes", every(7)),
    ] {
        let mut state = EvidenceState::new(Some(&CODEX_PROFILE), run.rows, run.cols);
        let mut edges = run.edges.iter().zip(reasons).peekable();
        let mut from = 0;
        let mut basis_at_second_query = None;
        for end in ends {
            // Every edge at or before this read's end goes in at its offset.
            let mut pos = from;
            while let Some(&(&(off, rows, cols), reason)) = edges.peek() {
                if off > end {
                    break;
                }
                state.push(&run.bytes[pos..off], |_| Vec::new());
                state.edge(reason, rows, cols);
                pos = off;
                edges.next();
            }
            state.push(&run.bytes[pos..end], |_| Vec::new());
            from = end;
            if (at("second_query")..at("wide_redraw")).contains(&end) || end == at("wide_redraw") {
                basis_at_second_query = state.clean_basis();
            }
        }
        // The logo, which reads the same at both widths, or agreement.
        assert!(
            matches!(
                basis_at_second_query,
                Some(CleanBasis::Agreement | CleanBasis::Pair)
            ),
            "{cut}: the redraw for 116 columns, read at 117: {basis_at_second_query:?}"
        );
        assert_eq!(
            state.clean_basis(),
            Some(CleanBasis::Witness),
            "{cut}: {:?}",
            state.status()
        );
        assert_eq!(state.widths(), (117, vec![116, 117]));
        let frame = state.clean_frame().unwrap();
        assert!(
            CODEX_PROFILE.empty_and_ready(&frame),
            "{cut}: Codex's empty input box"
        );
    }
}

/// Scenario: Feed the redraw real Codex 0.178.0 drew for 117 columns, and the one it drew for 116 (`tests/fixtures/codex-inbox/nudged`), into terminals of other widths a byte at a time. Codex's width witness, its rules and its notice among it, shows after no byte at any width but the one each was drawn for; the 117-column redraw shows it at 117 once it is all in.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_codex_s_rule_and_notice_drawn_for_another_width_are_no_witness() {
    use dot_agent_deck::doorbell_screen::WidthsSeen;
    let (run, at) = nudged_codex();
    let wide = &run.bytes[at("wide_redraw")..];
    let narrow = &run.bytes[at("narrow_redraw")..at("second_query")];
    for (what, bytes, drawn) in [("117 columns", wide, 117u16), ("116 columns", narrow, 116)] {
        for cols in [100, 115, 116, 117, 118, 130] {
            // With both widths of the pair seen, the logo is no width witness.
            let seen = WidthsSeen::of([cols, cols ^ 1]);
            let size = |n: u16| std::num::NonZeroU16::new(n).unwrap();
            let mut parser = vt100::Parser::new(size(run.rows), size(cols), 0);
            for (i, &byte) in bytes.iter().enumerate() {
                parser.process(&[byte]);
                let shown = (CODEX_PROFILE.width_witness)(parser.screen(), &seen);
                assert!(
                    !shown || cols == drawn,
                    "drawn for {what}, read at {cols}: a witness after byte {i}"
                );
            }
            if cols == drawn && drawn == 117 {
                assert!(
                    (CODEX_PROFILE.width_witness)(parser.screen(), &seen),
                    "drawn for {what}, read at {cols}"
                );
            }
        }
    }
}

/// Scenario: Replay Claude Code in a Windows pane through its first size change, from 110 to 120 columns, with its redraw reaching Windows in two writes, the clear and then the screen, as tester-1's stand-in wrote it in `windows_restore_007` (PRD #2828). Windows draws the empty screen between them and then the screen from its top row by row, the shape of its own redraw of an old screen. After that change, which made the pane wider, the deck takes the screen, the same screen as when the redraw comes in one write. After a change to 109 columns, which made it narrower, the same two writes are not taken, since Windows' redraw of an old screen there can look drawn for the new width.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_windows_redraw_in_two_writes_is_taken_after_a_wider_change() {
    let pane = Resized::read("claude-empty");
    let mut wider_seen = false;
    let mut narrower_seen = false;
    for (i, stretch) in pane.stretches.iter().enumerate().skip(1) {
        let before = &pane.stretches[i - 1];
        if stretch.rows != before.rows || stretch.cols == before.cols {
            continue;
        }
        let wider = stretch.cols > before.cols;
        if (wider && wider_seen) || (!wider && narrower_seen) {
            continue;
        }
        let clear = find(&pane.bytes, b"\x1b[2J\x1b[H", stretch.from) + 7;
        assert!(clear < stretch.to, "{}", stretch.name());
        // Windows draws the empty screen, then the second write from its top.
        let blank = format!(
            "\x1b[H{}\x1b[K",
            "\x1b[K\r\n".repeat(usize::from(stretch.rows) - 1)
        );
        let mut split = pane.bytes[stretch.from..clear].to_vec();
        split.extend_from_slice(blank.as_bytes());
        split.extend_from_slice(b"\x1b[H");
        split.extend_from_slice(&pane.bytes[clear..stretch.to]);
        for read in [1, 7, split.len()] {
            let mut state = pane.state_after(Some(i - 1));
            stretch.enter(&mut state);
            for part in split.chunks(read) {
                state.push(part, |_| Vec::new());
            }
            assert_eq!(
                taken(&state),
                wider,
                "{}, reads of {read}: {:?}",
                stretch.name(),
                state.status()
            );
            if wider {
                // The screen the redraw in one write leaves.
                let mut whole = pane.state_after(Some(i - 1));
                stretch.enter(&mut whole);
                whole.push(&pane.bytes[stretch.from..stretch.to], |_| Vec::new());
                let (frame, one) = (state.clean_frame().unwrap(), whole.clean_frame().unwrap());
                assert!(
                    frame.cells == one.cells && frame.cursor == one.cursor,
                    "{}: not the screen the redraw in one write leaves",
                    stretch.name()
                );
            }
        }
        wider_seen |= wider;
        narrower_seen |= !wider;
    }
    assert!(wider_seen && narrower_seen);
}

/// The starts of Claude Code 2.1.353's classic renderer, which draws no
/// `ESC[2J ESC[H` (issue #2916): the one a user chooses, and the one Claude
/// falls back to, for one launch or until the user asks for full screen again.
const CLASSIC_STARTS: [&str; 5] = [
    "claude-2.1.353-classic-50x200",
    "claude-2.1.353-classic-fallback-24x80",
    "claude-2.1.353-classic-fallback-50x145",
    "claude-2.1.353-classic-fallback-50x200",
    "claude-2.1.353-classic-turned-off-24x80",
];
const CLASSIC_RESIZES: &str = "claude-2.1.353-classic-resizes-24x100";
/// The same resizes of the same release two days later, when Claude had begun
/// to redraw a screen its transcript fills in another way ([`tall_clear`]).
const TALL_RESIZES: &str = "claude-2.1.353-classic-tall-resizes-24x100";
const FULLSCREEN_START: &str = "claude-2.1.353-fullscreen-50x200";

/// One size change of a recorded Claude Code: its screenshot's name, the size
/// it changed to, and what Claude wrote after it, up to the screenshot.
struct Change<'a> {
    stem: &'a str,
    name: &'a str,
    rows: u16,
    cols: u16,
    bytes: &'a [u8],
}

impl Change<'_> {
    /// The text the input box holds at the screenshot: the resizes' last ones
    /// were recorded over an unsent draft.
    fn draft(&self) -> Option<&'static str> {
        self.name
            .starts_with("draft")
            .then_some("a draft the user has not sent")
    }

    /// Whether `state` reads the box as it is at the screenshot. In a pane
    /// narrower than the profile reads at all (80 columns nudged to 79) that
    /// is no empty box.
    fn read(&self, state: &EvidenceState) -> bool {
        state.clean_frame().is_some_and(|grid| match self.draft() {
            Some(draft) => {
                !CLAUDE_PROFILE.empty_and_ready(&grid)
                    && CLAUDE_PROFILE.holds(&grid, draft) == Some(ComposerText::Exact)
            }
            None => CLAUDE_PROFILE.empty_and_ready(&grid) == (self.cols >= CLAUDE_PROFILE.min_cols),
        })
    }
}

fn renderer_start(stem: &str) -> Run {
    run_at("claude-inbox/renderer-starts", stem)
}

/// The size changes of `run`, in order.
fn changes<'a>(stem: &'a str, run: &'a Run) -> Vec<Change<'a>> {
    let points = run.index["points"].as_object().unwrap();
    let mut marks: Vec<(usize, usize, &str)> = points
        .iter()
        .filter_map(|(mark, from)| {
            let name = mark.strip_prefix("mark:")?;
            Some((
                from.as_u64().unwrap() as usize,
                points[name].as_u64().unwrap() as usize,
                name,
            ))
        })
        .collect();
    marks.sort();
    assert_eq!(marks.len(), run.edges.len(), "{stem}");
    marks
        .into_iter()
        .zip(&run.edges)
        .map(|((from, to, name), &(off, rows, cols))| {
            assert_eq!(from, off, "{stem} {name}");
            Change {
                stem,
                name,
                rows,
                cols,
                bytes: &run.bytes[from..to],
            }
        })
        .collect()
}

/// How the classic renderer clears a terminal `rows` high before it redraws
/// it whole: home, one line erased and one line down for every row, home.
/// Each recorded classic redraw holds it once, for the size in force.
fn classic_clear(rows: u16) -> String {
    format!("\x1b[H{}\x1b[H", "\x1b[2K\x1b[1B".repeat(rows as usize))
}

/// How the classic renderer clears a terminal `rows` high that its transcript
/// fills, in the recording of 2026-12-22: up from the last row to the first,
/// every line erased with one line down between them, and up again.
fn tall_clear(rows: u16) -> String {
    let up = format!("\r\x1b[{}A", rows - 1);
    let erased = vec!["\x1b[2K"; rows as usize].join("\x1b[1B");
    format!("{up}{erased}{up}")
}

/// A recorded redraw cut where its `clear` starts: what came before, and the
/// clear with everything after it.
fn at_the_clear<'a>(change: &Change<'a>, clear: fn(u16) -> String) -> (&'a [u8], &'a [u8]) {
    let clear = clear(change.rows);
    let found: Vec<usize> = change
        .bytes
        .windows(clear.len())
        .enumerate()
        .filter_map(|(at, w)| (w == clear.as_bytes()).then_some(at))
        .collect();
    assert_eq!(found.len(), 1, "{} {}", change.stem, change.name);
    change.bytes.split_at(found[0])
}

/// The state of a Claude Code whose 24-row terminal, one column wider, has
/// just become `rows` × `cols`.
fn just_resized(rows: u16, cols: u16) -> EvidenceState {
    let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), 24, cols + 1);
    state.push(&claude_frame(cols + 1), |_| Vec::new());
    assert!(clean(&state), "the control before the size change");
    state.edge(EdgeReason::Resize, rows, cols);
    state
}

fn push_in(state: &mut EvidenceState, bytes: &[u8], at_most: usize) {
    for chunk in bytes.chunks(at_most) {
        state.push(chunk, |_| Vec::new());
    }
}

/// Replays every size change of the recording `stem`, its bytes cut as they
/// were read, a byte at a time and whole. Returns the redraws after which the
/// box is not read as it is, and the changes Claude drew nothing after.
fn replay_changes(stem: &str) -> (Vec<String>, Vec<String>) {
    let mut unread = Vec::new();
    let mut silent = Vec::new();
    let run = renderer_start(stem);
    for (cuts, at_most) in [
        ("as read", None),
        ("a byte at a time", Some(1)),
        ("whole", Some(usize::MAX)),
    ] {
        let mut state = EvidenceState::new(Some(&CLAUDE_PROFILE), run.rows, run.cols);
        let mut pos = 0;
        let mut cols = run.cols;
        for change in changes(stem, &run) {
            let from = change.bytes.as_ptr() as usize - run.bytes.as_ptr() as usize;
            run.feed(&mut state, &mut pos, from);
            let reason = if change.cols + 1 == cols {
                EdgeReason::NudgeShrink
            } else if cols + 1 == change.cols {
                EdgeReason::NudgeRestore
            } else {
                EdgeReason::Resize
            };
            cols = change.cols;
            state.edge(reason, change.rows, change.cols);
            assert!(!clean(&state), "{stem} {}: the edge", change.name);
            if change.bytes.is_empty() {
                silent.push(change.name.to_string());
                continue;
            }
            let end = from + change.bytes.len();
            match at_most {
                None => run.feed(&mut state, &mut pos, end),
                Some(at_most) => push_in(&mut state, change.bytes, at_most),
            }
            pos = end;
            if !change.read(&state) {
                unread.push(format!(
                    "{stem} {}, {cuts}: {:?}",
                    change.name,
                    state.status()
                ));
            }
        }
    }
    (unread, silent)
}

/// Scenario: Replay real Claude Code 2.1.353 in its classic renderer through size changes: one column narrower and back as the deck's own nudge does, for each way that renderer comes to be used, and, at 24×100, twenty columns narrower and six rows shorter and back, over a fresh screen, under a transcript taller than the terminal and with an unsent draft in the box. After each redraw, however the PTY reads cut it, the deck reads the screen again: the box empty and ready, or holding exactly the draft. The one change after which Claude draws nothing stays unread, and full screen is read again as before (issue #2916).
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_classic_claude_is_read_again_after_a_size_change() {
    let mut unread = Vec::new();
    let mut silent = Vec::new();
    for stem in CLASSIC_STARTS
        .into_iter()
        .chain([CLASSIC_RESIZES, FULLSCREEN_START])
    {
        let (not_read, not_drawn) = replay_changes(stem);
        unread.extend(not_read);
        silent.extend(not_drawn);
    }
    assert_eq!(silent, ["start-taller"; 3], "the premise");
    assert!(
        unread.is_empty(),
        "{} redrawn screens are not read again:\n{}",
        unread.len(),
        unread.join("\n")
    );
}

/// Scenario: Replay real Claude Code 2.1.353 in its classic renderer at 24×100, under a transcript taller than the terminal and then with an unsent draft in the box, through size changes: one column narrower and back, twenty narrower and back, and six rows shorter and back. This Claude clears the screen by moving up to its first row, not by going home, and after the return to 24 rows it writes three line breaks first. After each redraw, however the PTY reads cut it, the deck reads the screen again: the box empty and ready, or holding exactly the draft.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_classic_claude_filling_its_terminal_is_read_again_after_a_size_change() {
    let run = renderer_start(TALL_RESIZES);
    let all = changes(TALL_RESIZES, &run);
    let premise: Vec<(&str, u16, &[u8])> = all
        .iter()
        .map(|change| (change.name, change.rows, at_the_clear(change, tall_clear).0))
        .collect();
    let hide: &[u8] = b"\x1b[?25l";
    assert_eq!(
        premise,
        [
            ("long-nudged", 24, hide),
            ("long-restored", 24, hide),
            ("long-narrow", 24, hide),
            ("long-wide", 24, hide),
            ("long-shorter", 18, hide),
            ("long-taller", 24, b"\x1b[?25l\r\r\n\r\r\n\r\r\n"),
            ("long-after-nudged", 24, hide),
            ("long-after-restored", 24, hide),
            ("draft-nudged", 24, hide),
            ("draft-restored", 24, hide),
            ("draft-narrow", 24, hide),
            ("draft-wide", 24, hide),
        ],
        "the premise: what each redraw writes before its clear"
    );
    let (unread, silent) = replay_changes(TALL_RESIZES);
    assert!(silent.is_empty(), "the premise: {silent:?}");
    assert!(
        unread.is_empty(),
        "{} redrawn screens are not read again:\n{}",
        unread.len(),
        unread.join("\n")
    );
}

/// Scenario: Push each recorded redraw of the classic renderer, and of full screen, a byte at a time after the size change it answers, as if Claude had stopped at each byte. Until the box's lower line is drawn whole the deck reads no empty box, and a redraw that holds an unsent draft is at no byte read as an empty box, so the deck types into neither (issue #2916).
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_claude_redraw_that_stops_half_way_is_no_empty_box() {
    let mut wrong = Vec::new();
    for stem in CLASSIC_STARTS
        .into_iter()
        .chain([CLASSIC_RESIZES, TALL_RESIZES, FULLSCREEN_START])
    {
        let run = renderer_start(stem);
        for change in changes(stem, &run) {
            let rule = "─".repeat(change.cols as usize);
            let Some(last) = change
                .bytes
                .windows(rule.len())
                .rposition(|w| w == rule.as_bytes())
            else {
                assert_eq!(change.name, "start-taller");
                continue;
            };
            let whole_at = last + rule.len();
            let mut state = just_resized(change.rows, change.cols);
            for (i, byte) in change.bytes.iter().enumerate() {
                state.push(&[*byte], |_| Vec::new());
                let empty = state
                    .clean_frame()
                    .is_some_and(|grid| CLAUDE_PROFILE.empty_and_ready(&grid));
                if empty && (i < whole_at || change.draft().is_some()) {
                    wrong.push(format!(
                        "{stem} {}: an empty box at byte {i} of {}, its lower line whole at {whole_at}",
                        change.name,
                        change.bytes.len()
                    ));
                    break;
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The two ways the classic renderer clears the terminal, each with the
/// recording that has it and what that recording calls those screens.
type Clear = (&'static str, &'static str, fn(u16) -> String);
const CLEARS: [Clear; 2] = [
    (CLASSIC_RESIZES, "start", classic_clear),
    (TALL_RESIZES, "long", tall_clear),
];

/// What a classic Claude Code can write after a size change to 24×100 that is
/// not a whole redraw of that terminal, each built from recorded bytes: those
/// of `stem`, whose changes `screen` names and whose redraws `clear` starts.
fn no_whole_redraws(
    stem: &str,
    run: &Run,
    screen: &str,
    clear: fn(u16) -> String,
) -> Vec<(String, Vec<u8>)> {
    let all = changes(stem, run);
    let named = |name: &str| {
        let name = format!("{screen}-{name}");
        all.iter().find(|c| c.name == name).unwrap()
    };
    let (before, redraw) = at_the_clear(named("restored"), clear);
    let line = "\x1b[2K\x1b[1B".len();
    let first_line = clear(24).find("\x1b[2K").unwrap();
    let drawn = &redraw[clear(24).len()..];
    let mut out = vec![
        ("nothing".to_string(), Vec::new()),
        (
            "the line being typed and cleared, with no redraw".to_string(),
            {
                let start = renderer_start("claude-2.1.353-classic-50x200");
                start.bytes[start.point("empty")..start.point("cleared")].to_vec()
            },
        ),
        (
            "the clear, and nothing drawn".to_string(),
            [before, clear(24).as_bytes()].concat(),
        ),
        ("the redraw without its clear".to_string(), drawn.to_vec()),
        (
            "the redraw for a terminal one column narrower".to_string(),
            named("nudged").bytes.to_vec(),
        ),
        (
            "the redraw for a terminal twenty columns narrower".to_string(),
            named("narrow").bytes.to_vec(),
        ),
        (
            "the redraw for a terminal six rows shorter".to_string(),
            named("shorter").bytes.to_vec(),
        ),
    ];
    for short in [1, 12, 23] {
        out.push((
            format!("a clear {short} rows short"),
            [before, clear(24 - short).as_bytes(), drawn].concat(),
        ));
        // The size changed while Claude was clearing: what it wrote before
        // the change is the old size's, and the rest alone is no redraw.
        out.push((
            format!("the rest of a redraw whose clear had done {short} rows"),
            redraw[first_line + short as usize * line..].to_vec(),
        ));
    }
    out
}

/// Scenario: Change a Claude Code terminal's size to 24×100 and push what is not a whole classic redraw of that terminal: nothing, typing and clearing a line, the clear with nothing drawn after it, the redraw without its clear, the recorded redraws for a narrower and for a shorter terminal, a clear some rows short, and the rest of a redraw whose clear had begun before the change. However the PTY reads cut it, the screen stays unread, so the deck types nothing (issue #2916).
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_what_is_no_whole_classic_redraw_stays_unread() {
    for (stem, screen, clear) in CLEARS {
        let run = renderer_start(stem);
        for (what, bytes) in no_whole_redraws(stem, &run, screen, clear) {
            for at_most in [usize::MAX, 1, 7] {
                let mut state = just_resized(24, 100);
                never_clean(
                    &mut state,
                    bytes.chunks(at_most),
                    &format!("{stem}: {what}"),
                );
            }
        }
    }
}

/// Scenario: After each of those, push the classic renderer's recorded redraw for the terminal's own size: the deck reads the empty box again, however the PTY reads cut it. So an unfinished or outdated redraw delays the deck and does not stop it for good (issue #2916).
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_whole_classic_redraw_after_an_unfinished_one_is_read() {
    read_after_an_unfinished_redraw(CLEARS[0]);
}

/// Scenario: The same for the redraw that clears the screen by moving up to its first row: after each unfinished or outdated one, push the recorded redraw for the terminal's own size, and the deck reads the empty box again, however the PTY reads cut it.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_whole_redraw_filling_its_terminal_after_an_unfinished_one_is_read() {
    read_after_an_unfinished_redraw(CLEARS[1]);
}

/// Scenario: In a Windows pane that has just been resized, Claude Code begins a redraw, and Windows then repaints the old screen over it. Push the classic renderer's recorded redraw for that size, in each of the two ways it clears the terminal and with no further resize: the deck reads the empty box again, however the PTY reads cut it. A clear that leaves out a single row, or that erases one row alone, does not count, since the old screen can still show there.
#[spec("inbox/doorbell/044")]
#[test]
fn doorbell_044_a_classic_redraw_after_a_windows_repaint_is_read() {
    for (stem, screen, clear) in CLEARS {
        let run = renderer_start(stem);
        let all = changes(stem, &run);
        let name = format!("{screen}-restored");
        let whole = all.iter().find(|c| c.name == name).unwrap();
        let (before, redraw) = at_the_clear(whole, clear);
        let drawn = &redraw[clear(whole.rows).len()..];
        for at_most in [usize::MAX, 1, 7] {
            let what = format!("{stem}, pushes of at most {at_most}");
            // One column narrower than before, so the repaint counts.
            let repainted = || {
                let mut state = just_resized(whole.rows, whole.cols);
                let rows = vec!["the old screen\x1b[K"; whole.rows as usize].join("\r\n");
                let bytes = format!("\x1b[2J\x1b[H\x1b[H{rows}\x1b[1;1H");
                push_in(&mut state, bytes.as_bytes(), at_most);
                assert!(!clean(&state), "{what}: the repaint");
                state
            };
            for short in [
                clear(whole.rows - 1),
                "\x1b[H\x1b[2K\x1b[1B\x1b[H".to_string(),
            ] {
                never_clean(
                    &mut repainted(),
                    [before, short.as_bytes(), drawn].concat().chunks(at_most),
                    &format!("{what}: {short:?}"),
                );
            }
            let mut state = repainted();
            push_in(&mut state, whole.bytes, at_most);
            assert!(whole.read(&state), "{what}: {:?}", state.status());
        }
    }
}

/// Asserts that a whole recorded redraw is read after each of
/// [`no_whole_redraws`].
fn read_after_an_unfinished_redraw((stem, screen, clear): Clear) {
    let run = renderer_start(stem);
    let all = changes(stem, &run);
    let name = format!("{screen}-restored");
    let whole = all.iter().find(|c| c.name == name).unwrap();
    let mut unread = Vec::new();
    for (what, bytes) in no_whole_redraws(stem, &run, screen, clear) {
        for at_most in [usize::MAX, 1, 7] {
            let mut state = just_resized(whole.rows, whole.cols);
            push_in(&mut state, &bytes, at_most);
            push_in(&mut state, whole.bytes, at_most);
            if !whole.read(&state) {
                unread.push(format!(
                    "after {what}, pushes of at most {at_most}: {:?}",
                    state.status()
                ));
            }
        }
    }
    assert!(
        unread.is_empty(),
        "{} whole redraws are not read:\n{}",
        unread.len(),
        unread.join("\n")
    );
}

//! `inbox/doorbell/036`: the doorbell's screen profiles and the release
//! recogniser over raw captures of real launches (M1, M2), read through the
//! lossless grid (`src/doorbell_screen.rs`, `src/release_scanner.rs`).
use std::collections::HashMap;
use std::path::PathBuf;

use dot_agent_deck::doorbell_activation::{
    AGENT_FACTS, Activation, AgentFacts, Measurement, NoGo, RECORDED_RELEASES, facts_verdict,
};
use dot_agent_deck::doorbell_screen::{
    CLAUDE_PROFILE, CODEX_PROFILE, ComposerText, Dialog, Grid, PastedText, ScreenProfile,
    WidthsSeen, WithdrawalRefusal, codex_box_against, find_marker, strict_withdrawal,
};
use dot_agent_deck::event::AgentType;
use dot_agent_deck::release_scanner::{
    HEADER_RECOGNISERS, ReleaseScanner, ScanLatch, VERSION_CHARS_MAX, latch_byte_at_a_time,
};
use semver::Version;
use spec::spec;

#[path = "support/installed_release.rs"]
mod installed_release;

/// One recorded launch: the bytes, the sizes the PTY reader returned them in,
/// the stream offset of each named moment, and each resize.
struct Trace {
    bytes: Vec<u8>,
    rows: u16,
    cols: u16,
    read_lens: Vec<usize>,
    points: HashMap<String, usize>,
    edges: Vec<(usize, u16, u16)>,
    lines: Vec<String>,
}

fn fixture(stem: &str) -> Trace {
    // The stems carry release numbers, so the extension is appended, not set.
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let bytes = std::fs::read(base.join(format!("{stem}.bin"))).expect("fixture bytes");
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(base.join(format!("{stem}.json"))).expect("index"))
            .expect("index json");
    let num = |v: &serde_json::Value| v.as_u64().unwrap() as usize;
    Trace {
        rows: index["rows"].as_u64().unwrap() as u16,
        cols: index["cols"].as_u64().unwrap() as u16,
        read_lens: index["read_lens"]
            .as_array()
            .unwrap()
            .iter()
            .map(num)
            .collect(),
        points: index["points"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), num(v)))
            .collect(),
        edges: index["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    num(&e["off"]),
                    e["rows"].as_u64().unwrap() as u16,
                    e["cols"].as_u64().unwrap() as u16,
                )
            })
            .collect(),
        // A capture with no deck line in it lists none.
        lines: index["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| l.as_str().unwrap().to_string())
            .collect(),
        bytes,
    }
}

impl Trace {
    /// The screen after the first `end` bytes, every resize applied at its
    /// place in the stream.
    fn grid_upto(&self, end: usize) -> Grid {
        Grid::of(self.parser_upto(end).screen(), end as u64)
    }

    /// [`Self::grid_upto`]'s parser.
    fn parser_upto(&self, end: usize) -> vt100::Parser {
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(self.rows).unwrap(),
            std::num::NonZeroU16::new(self.cols).unwrap(),
            0,
        );
        let mut pos = 0;
        for &(off, rows, cols) in &self.edges {
            // A screen saved at an offset shares it with the next resize,
            // which came after it.
            if off >= end {
                break;
            }
            parser.process(&self.bytes[pos..off]);
            pos = off;
            parser.screen_mut().set_size(
                std::num::NonZeroU16::new(rows).unwrap(),
                std::num::NonZeroU16::new(cols).unwrap(),
            );
        }
        parser.process(&self.bytes[pos..end]);
        parser
    }

    /// Every width the terminal had in the first `end` bytes.
    fn widths_upto(&self, end: usize) -> WidthsSeen {
        WidthsSeen::of(
            std::iter::once(self.cols).chain(
                self.edges
                    .iter()
                    .take_while(|(off, _, _)| *off < end)
                    .map(|&(_, _, cols)| cols),
            ),
        )
    }

    /// Whether the screen after the first `end` bytes is `profile`'s width
    /// witness.
    fn witness_upto(&self, profile: &ScreenProfile, end: usize) -> bool {
        (profile.width_witness)(self.parser_upto(end).screen(), &self.widths_upto(end))
    }

    fn grid(&self, point: &str) -> Grid {
        self.grid_upto(self.points[point])
    }

    /// The geometry in force just before stream offset `end`.
    fn size_at(&self, end: usize) -> (u16, u16) {
        self.edges
            .iter()
            .take_while(|(off, _, _)| *off < end)
            .last()
            .map(|&(_, r, c)| (r, c))
            .unwrap_or((self.rows, self.cols))
    }

    /// The screens after each read the PTY returned, from `from` to `to`.
    fn reads_between(&self, from: usize, to: usize) -> Vec<Grid> {
        let mut out = Vec::new();
        let mut end = 0;
        for len in &self.read_lens {
            end += len;
            if end > from && end <= to {
                out.push(self.grid_upto(end));
            }
        }
        out
    }
}

impl Trace {
    /// This trace with each line's token respelled in today's
    /// `TOKEN_ALPHABET`, in the index and wherever the agent drew it: letter
    /// for letter, so every offset stands.
    fn with_tokens_of_today(mut self) -> Trace {
        use dot_agent_deck::doorbell_txn::TOKEN_ALPHABET;
        for line in &mut self.lines {
            let old = line.as_bytes()[..8].to_vec();
            assert_eq!((old[0], old[7]), (b'(', b')'), "{line}");
            let mut new = old.clone();
            for letter in &mut new[1..7] {
                if !TOKEN_ALPHABET.contains(letter) {
                    *letter = TOKEN_ALPHABET[usize::from(*letter - b'a') % TOKEN_ALPHABET.len()];
                }
            }
            let mut drawn = 0;
            for at in 0..self.bytes.len().saturating_sub(7) {
                if self.bytes[at..at + 8] == old[..] {
                    self.bytes[at..at + 8].copy_from_slice(&new);
                    drawn += 1;
                }
            }
            assert!(drawn > 0, "the agent drew {line} whole");
            line.replace_range(..8, std::str::from_utf8(&new).unwrap());
        }
        self
    }

    /// This trace with every geometry two columns wider: the agent's bytes
    /// replayed on a terminal it did not draw for.
    fn widened(&self) -> Trace {
        Trace {
            bytes: self.bytes.clone(),
            rows: self.rows,
            cols: self.cols + 2,
            read_lens: self.read_lens.clone(),
            points: self.points.clone(),
            edges: self.edges.iter().map(|&(o, r, c)| (o, r, c + 2)).collect(),
            lines: self.lines.clone(),
        }
    }
}

/// Whether `bytes`, parsed from a fresh terminal at `rows` × `cols` that has
/// had no other width, are `profile`'s width witness.
fn witness(profile: &ScreenProfile, bytes: &[u8], rows: u16, cols: u16) -> bool {
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(rows).unwrap(),
        std::num::NonZeroU16::new(cols).unwrap(),
        0,
    );
    parser.process(bytes);
    (profile.width_witness)(parser.screen(), &WidthsSeen::of([cols]))
}

fn latch_at_split(trace: &Trace) -> ScanLatch {
    let mut scanner = ReleaseScanner::new(trace.rows, trace.cols, HEADER_RECOGNISERS).unwrap();
    let mut pos = 0;
    for len in &trace.read_lens {
        scanner.feed(&trace.bytes[pos..pos + len]);
        pos += len;
    }
    scanner.latch().clone()
}

fn latched(trace: &Trace) -> (AgentType, Version) {
    match latch_at_split(trace) {
        ScanLatch::Latched { agent, release, .. } => (agent, release),
        other => panic!("expected a latched release, got {other:?}"),
    }
}

/// Scenario: Replay the recorded start-up of Codex 0.164.0, Codex 0.160.0 and Claude Code 2.1.310, 2.1.312, 2.1.317 and 2.1.318 through the release scanner at the PTY reader's recorded split, one byte at a time, and as one push. Each latches its own release every way.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_release_headers_latch_from_real_launches() {
    for (stem, agent, release) in [
        (
            "codex-inbox/r5wake/codex-0.164.0-start-update-50x200",
            AgentType::Codex,
            "0.164.0",
        ),
        (
            "codex-inbox/r5wake/codex-0.160.0-start-update-50x200",
            AgentType::Codex,
            "0.160.0",
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-composer-24x80",
            AgentType::Codex,
            "0.164.0",
        ),
        (
            "codex-inbox/r5wake/codex-0.160.0-composer-24x80",
            AgentType::Codex,
            "0.160.0",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.310-start-50x200",
            AgentType::ClaudeCode,
            "2.1.310",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.310-composer-24x80",
            AgentType::ClaudeCode,
            "2.1.310",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.312-start-50x200",
            AgentType::ClaudeCode,
            "2.1.312",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.312-composer-24x80",
            AgentType::ClaudeCode,
            "2.1.312",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.317-start-50x200",
            AgentType::ClaudeCode,
            "2.1.317",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.317-composer-24x80",
            AgentType::ClaudeCode,
            "2.1.317",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.318-start-50x200",
            AgentType::ClaudeCode,
            "2.1.318",
        ),
        (
            "claude-inbox/r5wake/claude-2.1.318-composer-24x80",
            AgentType::ClaudeCode,
            "2.1.318",
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-deck-tester-fresh-46x130",
            AgentType::Codex,
            "0.164.0",
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-deck-tester-respawn-46x130",
            AgentType::Codex,
            "0.164.0",
        ),
    ] {
        let trace = fixture(stem);
        assert_eq!(
            latched(&trace),
            (agent, Version::parse(release).unwrap()),
            "{stem}"
        );
        // Pseudo-random splits (a fixed LCG, so a failure reproduces).
        let mut seed: u64 = 0x1666_5a4e;
        for _ in 0..8 {
            let mut s = ReleaseScanner::new(trace.rows, trace.cols, HEADER_RECOGNISERS).unwrap();
            let mut pos = 0;
            while pos < trace.bytes.len() {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let len = 1 + (seed >> 33) as usize % 700;
                let end = (pos + len).min(trace.bytes.len());
                s.feed(&trace.bytes[pos..end]);
                pos = end;
            }
            assert_eq!(
                s.latch(),
                &latch_byte_at_a_time(&trace.bytes, trace.rows, trace.cols).unwrap(),
                "{stem}"
            );
        }
        let one_push = {
            let mut s = ReleaseScanner::new(trace.rows, trace.cols, HEADER_RECOGNISERS).unwrap();
            s.feed(&trace.bytes);
            s.latch().clone()
        };
        let reference = latch_byte_at_a_time(&trace.bytes, trace.rows, trace.cols).unwrap();
        assert_eq!(latch_at_split(&trace), reference, "{stem}");
        assert_eq!(one_push, reference, "{stem}");
    }
}

/// The size of the panes the screens under `conpty/` were saved in.
const CONPTY_SIZE: (u16, u16) = (30, 110);

/// What ConPTY sent for a whole launch on Windows Server 2025
/// (`tests/fixtures/claude-inbox/conpty/README.md`).
fn conpty(stem: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{stem}.bin"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

/// Scenario: Read the screens Claude Code 2.1.353 and Codex 0.179.0 drew in a Windows pane, as ConPTY passed them on. The release is read from each. Claude Code's empty box reads as ready and empty where it is drawn with `❯`, and Codex's does before its sign-in page covers it; the sign-in page, and Claude Code's box drawn with `>`, empty or holding a half-typed line, do not.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_screens_drawn_through_conpty() {
    let (rows, cols) = CONPTY_SIZE;
    let claude = (AgentType::ClaudeCode, "2.1.353");
    for (stem, (agent, version), ready) in [
        ("claude-inbox/conpty/claude-term", claude.clone(), true),
        ("claude-inbox/conpty/claude-wt", claude.clone(), true),
        ("claude-inbox/conpty/claude-idle", claude.clone(), false),
        ("claude-inbox/conpty/claude-half", claude, false),
        (
            "codex-inbox/conpty/codex-signin",
            (AgentType::Codex, "0.179.0"),
            false,
        ),
    ] {
        let bytes = conpty(stem);
        let mut scanner = ReleaseScanner::new(rows, cols, HEADER_RECOGNISERS).unwrap();
        scanner.feed(&bytes);
        let ScanLatch::Latched {
            agent: seen,
            release,
            ..
        } = scanner.latch()
        else {
            panic!("{stem}: {:?}", scanner.latch());
        };
        assert_eq!(
            (seen, release),
            (&agent, &Version::parse(version).unwrap()),
            "{stem}"
        );
        let profile = if agent == AgentType::Codex {
            &CODEX_PROFILE
        } else {
            &CLAUDE_PROFILE
        };
        let grid = Grid::parse(&bytes, rows, cols);
        assert_eq!((profile.ready)(&grid), ready, "{stem}: ready");
        assert_eq!(
            profile.empty_and_ready(&grid),
            ready,
            "{stem}: ready with an empty box"
        );
    }

    let codex = conpty("codex-inbox/conpty/codex-signin");
    let page = find_marker(&codex, b"\x1b[1;3HWelcome").expect("the sign-in page");
    assert!(CODEX_PROFILE.empty_and_ready(&Grid::parse(&codex[..page], rows, cols)));
}

fn latch_of(bytes: &[u8]) -> ScanLatch {
    let mut scanner = ReleaseScanner::new(24, 80, HEADER_RECOGNISERS).unwrap();
    scanner.feed(bytes);
    scanner.latch().clone()
}

/// The renderer start-ups of `tests/fixtures/claude-inbox/renderer-starts/`
/// (issue #2916), each as its file stem, with the row its header is drawn on
/// before anything is typed.
const RENDERER_STARTS: [(&str, u16); 6] = [
    ("claude-2.1.353-fullscreen-50x200", 1),
    ("claude-2.1.353-classic-50x200", 0),
    ("claude-2.1.353-classic-fallback-24x80", 3),
    ("claude-2.1.353-classic-fallback-50x145", 2),
    ("claude-2.1.353-classic-fallback-50x200", 2),
    ("claude-2.1.353-classic-turned-off-24x80", 3),
];

/// Claude Code's header text, and the first row of its logo with the header
/// beside it, as 2.1.353 draws them.
const CLAUDE_HEADER_TEXT: &str = "Claude Code v";
const CLAUDE_LOGO_ROW: &str = " ▐▛███▛█   Claude Code v";

fn renderer_start(stem: &str) -> Trace {
    fixture(&format!("claude-inbox/renderer-starts/{stem}"))
}

/// Scenario: Replay real start-ups of Claude Code 2.1.353 up to the empty composer, before anything is typed: full screen, the classic renderer the user chose, the one it falls back to for one launch under a notice that pushes its header down, at 24×80, 50×145 and 50×200, and the one it keeps, at 24×80 under the notice that full screen has been turned off here. Each latches 2.1.353 at the PTY reader's recorded split, one byte at a time and as one push, so the deck knows the release and can type into the pane (issue #2916).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_release_latches_under_every_renderer() {
    let want = Version::new(2, 1, 353);
    let mut unread = Vec::new();
    for (stem, row) in RENDERER_STARTS {
        let trace = renderer_start(stem);
        let empty = trace.points["empty"];
        let parser = trace.parser_upto(empty);
        let rows: Vec<String> = parser.screen().rows(0, trace.cols).collect();
        // The premise: which start-up this is and where its header stands.
        assert!(
            rows[row as usize].starts_with(CLAUDE_LOGO_ROW),
            "{stem}: {rows:#?}"
        );
        let above = rows[..row as usize].join(" ");
        assert_eq!(
            (
                above.contains("fullscreen renderer didn't finish"),
                above.contains("fullscreen renderer has repeatedly failed"),
            ),
            (stem.contains("fallback"), stem.contains("turned-off")),
            "{stem}: {rows:#?}"
        );
        let scanner = || ReleaseScanner::new(trace.rows, trace.cols, HEADER_RECOGNISERS).unwrap();
        let mut split = scanner();
        let mut pos = 0;
        for len in &trace.read_lens {
            if pos == empty {
                break;
            }
            split.feed(&trace.bytes[pos..pos + len]);
            pos += len;
        }
        assert_eq!(pos, empty, "{stem}: the point is a read boundary");
        let mut whole = scanner();
        whole.feed(&trace.bytes[..empty]);
        let bytewise = latch_byte_at_a_time(&trace.bytes[..empty], trace.rows, trace.cols).unwrap();
        for (way, latch) in [
            ("at the recorded split", split.latch()),
            ("as one push", whole.latch()),
            ("one byte at a time", &bytewise),
        ] {
            if !matches!(latch, ScanLatch::Latched { agent: AgentType::ClaudeCode, release, .. } if *release == want)
            {
                unread.push(format!("{stem} {way}: {latch:?}, header on row {row}"));
            }
        }
    }
    assert!(
        unread.is_empty(),
        "the release is on screen and the deck doesn't read it:\n{}",
        unread.join("\n")
    );
}

/// Scenario: Draw Claude Code's header text where a conversation or a file the agent prints has it, on every row of the screen: in a reply after its bullet, in tool output with the line's own label standing where the logo would, in a user's quoted prompt, alone at the header's own column, and whole with its logo but indented as a transcript indents it. None is read as a release. Drawn the same ways after a real fallback start-up, a quoted other release changes nothing about what was read there (issue #2916).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_quoted_claude_header_is_not_the_header() {
    let header = format!("{CLAUDE_HEADER_TEXT}2.1.999");
    let logo_row = format!("{CLAUDE_LOGO_ROW}2.1.999");
    let quoted = [
        ("a reply", format!("● {header}")),
        ("a labelled line of a reply", format!("● version: {header}")),
        (
            "a labelled line of tool output",
            format!("  version: {header}"),
        ),
        ("tool output", format!("  ⎿  {header}")),
        ("a user's prompt", format!("❯ {header}")),
        ("a quoted column", format!("{:11}{header}", "")),
        ("a table's row", format!("│ claude  │{header}")),
        ("the logo row in a reply", format!("  {logo_row}")),
        ("the logo row after a bullet", format!("● {logo_row}")),
        ("the logo row in tool output", format!("  ⎿  {logo_row}")),
        ("the logo row in a listed file", format!("     {logo_row}")),
    ];
    let mut latched = Vec::new();
    for (what, line) in &quoted {
        // Row 1 is where every full-screen start has the header itself, and
        // where the column alone has always been enough.
        for row in (0..24).filter(|row| *row != 1) {
            let latch = latch_of(format!("\x1b[{};1H{line}\r", row + 1).as_bytes());
            if latch != ScanLatch::Pending {
                latched.push(format!("{what}, row {row}: {latch:?}"));
            }
        }
    }
    assert!(
        latched.is_empty(),
        "text that isn't the agent's header was read as its release:\n{}",
        latched.join("\n")
    );
    for (stem, _) in RENDERER_STARTS {
        let trace = renderer_start(stem);
        let empty = &trace.bytes[..trace.points["empty"]];
        let scan = |bytes: &[&[u8]]| {
            let mut scanner =
                ReleaseScanner::new(trace.rows, trace.cols, HEADER_RECOGNISERS).unwrap();
            for part in bytes {
                scanner.feed(part);
            }
            scanner.latch().clone()
        };
        let alone = scan(&[empty]);
        for (what, line) in &quoted {
            let turn = format!("\x1b[7;1H{line}\r");
            assert_eq!(
                scan(&[empty, turn.as_bytes()]),
                alone,
                "{stem}: {what} changed the release read at start-up"
            );
        }
    }
}

/// Scenario: Read the same five real start-ups of Claude Code 2.1.353 through the screen profile, whichever renderer drew them: in the classic renderer's four the composer is empty and ready before anything is typed, with no dialog; in all five it holds exactly the deck's line once it is typed; and is empty and ready again after it is cleared. So a release read in the classic layout gives the deck a composer it can check (issue #2916).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_composer_is_read_under_every_renderer() {
    let p = &CLAUDE_PROFILE;
    for (stem, _) in RENDERER_STARTS {
        let trace = renderer_start(stem);
        // 2.1.353's full screen draws a coloured `/buddy` hint above the box
        // for a while after it starts, and the profile reads no notice in
        // it, so that capture is read once it has gone.
        let points: &[&str] = if stem.contains("fullscreen") {
            &["cleared"]
        } else {
            &["empty", "cleared"]
        };
        for &point in points {
            let grid = trace.grid(point);
            assert!((p.ready)(&grid), "{stem} {point}: not ready");
            assert!(p.empty_and_ready(&grid), "{stem} {point}: not empty");
            assert_eq!((p.dialog)(&grid), None, "{stem} {point}");
        }
        let typed = trace.grid("typed");
        assert_eq!(
            holds(p, &typed, &trace.lines[0]),
            Some(ComposerText::Exact),
            "{stem}: the typed line"
        );
        assert!(
            !p.empty_and_ready(&typed),
            "{stem}: a typed line is not empty"
        );
    }
}

/// What Claude Code 2.1.353's classic renderer wrote as a `SIGTERM` ended it
/// over an empty box (measured 2026-12-20 at 24×80), with the shell's prompt
/// after it: the cursor leaves the box and its frame stays on screen.
const CLASSIC_ENDED_BY_SIGTERM: &str = "\x1b[2D\x1b[3B\x1b[?1004l\x1b[>4m\x1b[<u\x1b[?2031l\x1b[?2004l\x1b(B\x0f\x1b[0m\x1b[?1016l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?7h\x1b[?25h\x1b7\x1b[r\x1b8\x1b]0;\x07\x1b[?2004hshell$ ";

/// The same after a `SIGKILL` (measured the same day): Claude writes nothing,
/// and the shell writes where the cursor was, inside the box.
const CLASSIC_ENDED_BY_SIGKILL: &str = "Killed\r\n\x1b[?2004hshell$ ";

/// Scenario: Start the real classic Claude Code 2.1.353 from its recordings up to the empty box, then end it with a signal, as measured: the box stays on the screen and a shell's prompt is under it or in it. The deck must not take the leftover box for an empty one it may type into, though its `Try "…"` placeholder still shows, because the shell would take the keys (PR #2918 audit, F1).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_box_left_by_an_ended_claude_is_not_empty() {
    use dot_agent_deck::doorbell_screen::frame;
    let p = &CLAUDE_PROFILE;
    let mut with_placeholder = 0;
    for (stem, _) in RENDERER_STARTS {
        if stem.contains("fullscreen") {
            // Full screen leaves the alternate screen, and its box with it.
            continue;
        }
        let trace = renderer_start(stem);
        let end = trace.points["empty"];
        let alive = trace.grid_upto(end);
        assert!(p.empty_and_ready(&alive), "{stem}: the premise");
        assert!(frame(p, &alive, 1, true, None).empty_and_ready(), "{stem}");
        let placeholder = p.placeholder_empty(&alive);
        with_placeholder += usize::from(placeholder);
        for (how, bytes) in [
            ("SIGTERM", CLASSIC_ENDED_BY_SIGTERM),
            ("SIGKILL", CLASSIC_ENDED_BY_SIGKILL),
        ] {
            let mut parser = trace.parser_upto(end);
            parser.process(bytes.as_bytes());
            let grid = Grid::of(parser.screen(), end as u64);
            let screen = parser.screen().contents();
            if how == "SIGTERM" {
                assert_eq!(
                    p.placeholder_empty(&grid),
                    placeholder,
                    "{stem}: the box is still drawn as it was\n{screen}"
                );
            }
            assert!(
                !p.empty_and_ready(&grid),
                "{stem} {how}: a shell takes the keys\n{screen}"
            );
            assert!(
                !frame(p, &grid, 1, true, None).empty_and_ready(),
                "{stem} {how}: a ring or a press would be typed into a shell\n{screen}"
            );
        }
    }
    assert!(
        with_placeholder > 0,
        "a recorded start shows the placeholder, the case the cursor has to decide"
    );
}

/// Scenario: Read what Windows passed on from real Claude Code 2.1.353 up to its empty box, which hides the terminal's cursor and paints its own, then have a shell write its prompt on the next line, as after a hard stop. The deck reads the box as empty and ready while Claude runs, and not once the shell's prompt is under it, though Claude's cursor is still painted there, because the shell would take the keys (PR #2945).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_box_left_by_an_ended_claude_in_a_windows_pane_is_not_empty() {
    let p = &CLAUDE_PROFILE;
    let folder =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-inbox/conpty");
    // The recording, the size it starts at, and its size changes.
    let mut runs = Vec::new();
    for stem in [
        "resize/claude-empty",
        "resize/claude-half",
        "resize/claude-turn",
    ] {
        let index = std::fs::read(folder.join(format!("{stem}.json"))).unwrap();
        let index: serde_json::Value = serde_json::from_slice(&index).unwrap();
        let number = |value: &serde_json::Value| value.as_u64().unwrap() as usize;
        let changes = index["changes"].as_array().unwrap().iter();
        let changes: Vec<[usize; 3]> = changes.map(|c| [0, 1, 2].map(|i| number(&c[i]))).collect();
        runs.push((
            stem,
            number(&index["rows"]),
            number(&index["cols"]),
            changes,
        ));
    }
    for (stem, rows, cols, changes) in runs {
        let bytes = std::fs::read(folder.join(format!("{stem}.bin"))).unwrap();
        let ended = |after: &str| {
            let size = |n: usize| std::num::NonZeroU16::new(n as u16).unwrap();
            let mut parser = vt100::Parser::new(size(rows), size(cols), 0);
            let mut from = 0;
            for &[at, rows, cols] in &changes {
                parser.process(&bytes[from..at]);
                parser.screen_mut().set_size(size(rows), size(cols));
                from = at;
            }
            parser.process(&bytes[from..]);
            parser.process(after.as_bytes());
            Grid::of(parser.screen(), 1)
        };
        let alive = ended("");
        assert!(alive.cursor_hidden, "{stem}: the premise");
        assert!(p.empty_and_ready(&alive), "{stem}: Claude's own box");
        for prompt in [
            "\r\n$ ",
            "\r\nuser@host MINGW64 ~\r\n$ ",
            "\r\n\r\nC:\\work>",
        ] {
            assert!(
                !p.empty_and_ready(&ended(prompt)),
                "{stem}: a shell takes the keys after {prompt:?}"
            );
        }
    }
}

/// Scenario: Read the indexed moments of the committed Claude Code and Codex captures, both Claude renderers included, leaving out the ones recorded on Windows (the `conpty` folders). Wherever the agent shows its own placeholder in a ready box with no dialog, the cursor stands at the start of that box, so the deck still reads the box as empty there; the one exception is a Codex moment recorded in the middle of a redraw.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_recorded_placeholder_always_has_the_cursor_in_its_box() {
    /// Codex's one moment recorded halfway through a redraw, the cursor
    /// hidden and on its way back to the box.
    const MID_REDRAW: (&str, &str) = ("codex-0.164.0-head-echo-staged-hooks-off-2", "after-04");
    use dot_agent_deck::doorbell_screen::frame;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (dir, p, least) in [
        ("claude-inbox", &CLAUDE_PROFILE, 250),
        ("codex-inbox", &CODEX_PROFILE, 20),
    ] {
        let mut stems = Vec::new();
        let mut dirs = vec![root.join(dir)];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    // Recorded on Windows, with no index of recorded moments
                    // (`doorbell_044_claude_drawn_through_conpty_is_clean`
                    // and the size changes beside it read those).
                    if !path.ends_with("conpty") {
                        dirs.push(path);
                    }
                } else if path.extension().is_some_and(|e| e == "bin") {
                    // Some of Codex's editor and status-line captures have
                    // no index of recorded moments.
                    let stem = path.with_extension("");
                    if !path.with_extension("json").exists() {
                        continue;
                    }
                    let stem = stem.strip_prefix(&root).unwrap().to_str().unwrap();
                    stems.push(stem.to_owned());
                }
            }
        }
        stems.sort();
        let mut read = 0;
        let mut refused = Vec::new();
        for stem in &stems {
            let trace = fixture(stem);
            let mut points: Vec<_> = trace.points.iter().collect();
            points.sort();
            // Points on one screen are read once.
            let mut grids: HashMap<usize, Grid> = HashMap::new();
            for (point, &end) in points {
                let grid = grids.entry(end).or_insert_with(|| trace.grid_upto(end));
                if grid.cols < p.min_cols
                    || (p.dialog)(grid).is_some()
                    || !(p.ready)(grid)
                    || !p.placeholder_empty(grid)
                {
                    continue;
                }
                if stem.ends_with(MID_REDRAW.0) && point == MID_REDRAW.1 {
                    assert!(!p.empty_and_ready(grid), "{stem} {point}: mid-redraw");
                    continue;
                }
                read += 1;
                if !p.empty_and_ready(grid) || !frame(p, grid, 1, true, None).empty_and_ready() {
                    refused.push(format!("{stem} {point}: cursor {:?}", grid.cursor));
                }
            }
        }
        assert!(refused.is_empty(), "{}", refused.join("\n"));
        assert!(read >= least, "{dir}: only {read} placeholder screens read");
    }
}

/// Scenario: Replay Claude Code 2.1.356 at 24×80 taking the deck's line with a long path in it. Its input box wraps the path right after a `/`, and the deck must still read exactly its own line there; after the Enter the box is empty and the prompt is in the transcript on the background 2.1.356 paints it, which confirms the submission without a prompt hook.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_356_line_wrapped_after_a_slash_is_read_whole() {
    let p = &CLAUDE_PROFILE;
    let trace = renderer_start("claude-2.1.356-long-path-24x80");
    let line = trace.lines[0].as_str();
    let typed = trace.grid("typed");
    let composer = (p.composer)(&typed).expect("the composer");
    assert!(
        typed.text_from(composer.prompt_row, 0).ends_with("run: /"),
        "premise: the first row ends right after a slash"
    );
    assert_eq!(p.holds(&typed, line), Some(ComposerText::Exact));
    assert!(!(p.transcript_user_line)(&typed, line));
    let submitted = trace.grid("submitted");
    assert!(p.empty_and_ready(&submitted));
    assert!((p.transcript_user_line)(&submitted, line));
}

/// Scenario: Replay Claude Code 2.1.356 at 50×200 after fifteen prompts a hook blocked have filled the screen, so the hook's notice, indented two columns, ends right above the coloured `/buddy` hint over the emptied box. The deck must read the box as empty and ready there; with a suggestion list's entry drawn on that row instead, the selected one or another, it must not.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_356_hint_under_a_hook_notice_leaves_the_box_empty() {
    let p = &CLAUDE_PROFILE;
    let trace = renderer_start("claude-2.1.356-hint-under-hook-notice-50x200");
    let end = trace.points["deleted-01"];
    let grid = trace.grid_upto(end);
    let hint = (p.composer)(&grid).expect("the composer").prompt_row - 2;
    assert_eq!(grid.text_from(hint, 0).trim(), "/buddy", "premise");
    assert!(
        grid.text_from(hint - 1, 0)
            .starts_with("  Original prompt: "),
        "premise: the hook's notice is right above the hint"
    );
    assert!(p.empty_and_ready(&grid));
    for entry in ["  ❯ /buddy-list  Show it", "    /buddy-list  Show it"] {
        let mut parser = trace.parser_upto(end);
        // One-based, so `hint` is the row above the hint.
        parser.process(format!("\x1b7\x1b[{hint};1H\x1b[2K{entry}\x1b8").as_bytes());
        let grid = Grid::of(parser.screen(), 1);
        assert_eq!(grid.text_from(hint - 1, 0).trim_end(), entry, "premise");
        assert!(!p.empty_and_ready(&grid), "{entry:?}");
    }
}

/// Scenario: Draw the warning Claude Code shows under its empty box after a first Ctrl+C or Ctrl+D in the row and column it draws it: `ctrl+c again to exit` and `ctrl+d again to exit` as 2.1.353 writes them, `Press Ctrl-C again to exit` as earlier releases do. On both renderers' recorded screens the deck must not type while one shows, because a key acts on it; the ordinary status row in the same place changes nothing (PR #2918 audit, F2).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_every_exit_warning_claude_writes_is_refused() {
    let p = &CLAUDE_PROFILE;
    let mut accepted = Vec::new();
    for (stem, _) in RENDERER_STARTS {
        let trace = renderer_start(stem);
        // As in `doorbell_036_claude_composer_is_read_under_every_renderer`.
        let point = if stem.contains("fullscreen") {
            "cleared"
        } else {
            "empty"
        };
        let end = trace.points[point];
        let box_row = (p.composer)(&trace.grid_upto(end)).unwrap().last_row;
        let under = |text: &str| {
            let mut parser = trace.parser_upto(end);
            // Two rows under the text, counted from one, at column 2.
            let row = box_row + 3;
            parser.process(format!("\x1b7\x1b[{row};1H\x1b[2K\x1b[{row};3H{text}\x1b8").as_bytes());
            Grid::of(parser.screen(), end as u64)
        };
        assert!(p.empty_and_ready(&under("? for shortcuts")), "{stem}");
        for warning in [
            "ctrl+c again to exit",
            "ctrl+d again to exit",
            "Press Ctrl-C again to exit",
        ] {
            let grid = under(warning);
            if (p.ready)(&grid) || p.empty_and_ready(&grid) {
                accepted.push(format!("{stem}: {warning}"));
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "the deck would type while a key ends the agent:\n{}",
        accepted.join("\n")
    );
}

/// Scenario: Feed header-like text in other shapes and positions: the Codex header one column off, without its `(v`, with a malformed pre-release or build tag, or unterminated, and Claude Code's header at another column or with a malformed tag. None latches; a Claude Code version written in pieces latches once, complete, without a conflict.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_release_recogniser_negatives() {
    let codex = |col: u16, text: &str| format!("\x1b[2;{}H{text}\r\n", col + 1).into_bytes();
    assert!(matches!(
        latch_of(&codex(5, "OpenAI Codex (v0.164.0)")),
        ScanLatch::Latched { .. }
    ));
    for bytes in [
        codex(4, "OpenAI Codex (v0.164.0)"),
        codex(6, "OpenAI Codex (v0.164.0)"),
        codex(5, "OpenAI Codex v0.164.0"),
        codex(5, "OpenAI Codex (v0.165.0-)"),
        codex(5, "OpenAI Codex (v0.165.0-alpha..1)"),
        codex(5, "OpenAI Codex (v0.165.0-alpha.01)"),
        codex(5, "OpenAI Codex (v0.165.0+)"),
        codex(5, "OpenAI Codex (v0.165.0-alpha_1)"),
        codex(5, "OpenAI Codex (v0.165.0-alpha.1"),
        codex(5, "OpenAI Codex (v0.164)"),
        codex(5, "OpenAI Codex (v0.164.0"),
        codex(5, "OpenAI codex (v0.164.0)"),
        b"\x1b[5;6HOpenAI Codex (v0.164.0)\r\n".to_vec(),
    ] {
        assert_eq!(
            latch_of(&bytes),
            ScanLatch::Pending,
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    let claude = |col: u16, text: &str| format!("\x1b[2;{}H{text}\r\n", col + 1).into_bytes();
    assert!(matches!(
        latch_of(&claude(11, "Claude Code v2.1.310")),
        ScanLatch::Latched { .. }
    ));
    for bytes in [
        claude(10, "Claude Code v2.1.310"),
        claude(11, "Claude Code  v2.1.310"),
        claude(11, "Claude Code v2.1.310-"),
        claude(11, "Claude Code v2.1.310-beta..2"),
        claude(11, "Claude Code v2.1.310+"),
        claude(11, "Claude Code v2.1.310-beta_2"),
        claude(11, "Claude Code 2.1.310"),
    ] {
        assert_eq!(
            latch_of(&bytes),
            ScanLatch::Pending,
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    // Written in pieces, the version's prefixes never latch (the cursor still
    // sits after the last digit), and the completed version latches once.
    let mut scanner = ReleaseScanner::new(24, 80, HEADER_RECOGNISERS).unwrap();
    scanner.feed(b"\x1b[2;12HClaude Code\x1b[24Gv2.1.3");
    assert_eq!(scanner.latch(), &ScanLatch::Pending);
    scanner.feed(b"10");
    assert_eq!(scanner.latch(), &ScanLatch::Pending);
    scanner.feed(b"\r");
    assert!(matches!(
        scanner.latch(),
        ScanLatch::Latched { release, .. } if *release == Version::new(2, 1, 310)
    ));
}

/// Scenario: Draw each agent's start-up header with a bare release, a pre-release (`-beta.1`, `-alpha.1`, `-rc.1`, and Codex's own `-alpha.17.1`), build metadata (`+abc`) and both (`-rc.1+abc`), and write a Claude Code pre-release in pieces. Each latches the whole SemVer version, tags included, at the header's completing byte, and a piece-written one only once complete (issue #2128). A version at the length cap latches; one character over it, or a tag run across a 500-column row, latches nothing.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_release_recogniser_latches_pre_releases_and_builds() {
    for version in [
        "0.164.0",
        "2.1.310",
        "2.1.330-beta.1",
        "0.172.0-alpha.1",
        "0.172.0-rc.1",
        "0.162.0-alpha.17.1",
        "2.1.330+abc",
        "0.172.0-rc.1+abc.2",
        "2.1.330-x-y.1",
    ] {
        let want = Version::parse(version).unwrap();
        for (agent, header) in [
            (
                AgentType::Codex,
                format!("\x1b[2;6HOpenAI Codex (v{version})\r\n"),
            ),
            (
                AgentType::ClaudeCode,
                format!("\x1b[2;12HClaude Code v{version}\r\n"),
            ),
        ] {
            let bytes = header.as_bytes();
            // The header completes at its terminator: `)` for Codex, the
            // carriage return that moves the cursor off Claude Code's.
            let completing = header.find(')').map_or(bytes.len() - 1, |i| i + 1) as u64;
            assert_eq!(
                latch_of(bytes),
                ScanLatch::Latched {
                    agent: agent.clone(),
                    release: want.clone(),
                    at: completing,
                },
                "{agent:?} {version}"
            );
            assert_eq!(
                latch_byte_at_a_time(bytes, 24, 80),
                Some(latch_of(bytes)),
                "{agent:?} {version}, a byte at a time"
            );
        }
    }
    // A version of exactly VERSION_CHARS_MAX characters latches; one more,
    // or a run of tag characters filling a wide row, latches nothing.
    let at_cap = format!("2.1.330-{}", "a".repeat(VERSION_CHARS_MAX - 8));
    let over_cap = format!("{at_cap}b");
    let wide = format!("0.1.0-{}", "a".repeat(400));
    let wide_latch = |header: String| {
        let mut scanner = ReleaseScanner::new(4, 500, HEADER_RECOGNISERS).unwrap();
        scanner.feed(header.as_bytes());
        scanner.latch().clone()
    };
    assert!(matches!(
        wide_latch(format!("\x1b[2;6HOpenAI Codex (v{at_cap})\r\n")),
        ScanLatch::Latched { release, .. } if release.to_string() == at_cap
    ));
    for version in [&over_cap, &wide] {
        for header in [
            format!("\x1b[2;6HOpenAI Codex (v{version})\r\n"),
            format!("\x1b[2;12HClaude Code v{version}\r\n"),
        ] {
            assert_eq!(wide_latch(header), ScanLatch::Pending, "{version}");
        }
    }
    let mut scanner = ReleaseScanner::new(24, 80, HEADER_RECOGNISERS).unwrap();
    for piece in ["\x1b[2;12HClaude Code\x1b[24Gv2.1.330", "-", "be", "ta.1"] {
        scanner.feed(piece.as_bytes());
        assert_eq!(scanner.latch(), &ScanLatch::Pending, "after {piece:?}");
    }
    scanner.feed(b"\r");
    assert!(matches!(
        scanner.latch(),
        ScanLatch::Latched { release, .. } if *release == Version::parse("2.1.330-beta.1").unwrap()
    ));
}

/// Scenario: Read the `--version` output a lane-2 measurement gets from an installed Claude Code or Codex: a bare release, a pre-release, a build tag and no version. Every SemVer release is usable, tagged or not; then the same versions are drawn in each agent's start-up header, and the deck's release scanner latches exactly the versions the measurements accept.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_installed_release_shape_follows_the_release_scanner() {
    use installed_release::{VersionShape, version_shape};
    let release = |v: &str| VersionShape::Release(v.to_string());
    for (program, output, expected) in [
        ("claude", "2.1.319 (Claude Code)\n", release("2.1.319")),
        (
            "claude",
            "2.1.320-beta.1 (Claude Code)\n",
            release("2.1.320-beta.1"),
        ),
        (
            "claude",
            "2.1.320+abc (Claude Code)\n",
            release("2.1.320+abc"),
        ),
        ("claude", "Claude Code 2.1.319\n", VersionShape::NoRelease),
        ("claude", "", VersionShape::NoRelease),
        ("codex", "codex-cli 0.164.0\n", release("0.164.0")),
        (
            "codex",
            "codex-cli 0.165.0-alpha.2\n",
            release("0.165.0-alpha.2"),
        ),
        ("codex", "codex-cli\n", VersionShape::NoRelease),
    ] {
        assert_eq!(
            version_shape(program, output),
            expected,
            "{program} --version printed {output:?}"
        );
    }
    // What a measurement accepts is exactly what the deck latches from the
    // same version in the agent's header: any SemVer release, tags included.
    for version in [
        "2.1.319",
        "0.164.0",
        "2.1.320-beta.1",
        "2.1.320+abc",
        "0.165.0-alpha.2",
        "2.1.320-rc.1+abc",
        "2.01.319",
        "2.1",
    ] {
        for (program, output, header) in [
            (
                "claude",
                format!("{version} (Claude Code)\n"),
                format!("\x1b[2;12HClaude Code v{version}\r\n"),
            ),
            (
                "codex",
                format!("codex-cli {version}\n"),
                format!("\x1b[2;6HOpenAI Codex (v{version})\r\n"),
            ),
        ] {
            let latched = match latch_of(header.as_bytes()) {
                ScanLatch::Latched { release, .. } => Some(release.to_string()),
                _ => None,
            };
            let accepted = match version_shape(program, &output) {
                VersionShape::Release(release) => Some(release),
                _ => None,
            };
            assert_eq!(
                accepted, latched,
                "{program} {version}: the measurement and the release scanner disagree"
            );
        }
    }
}

fn holds(profile: &ScreenProfile, grid: &Grid, line: &str) -> Option<ComposerText> {
    profile.holds(grid, line)
}

/// Scenario: Read the recorded Codex 0.164.0 and 0.160.0 composer sessions at the empty composer, after the deck's line was written, after its Enter, after the deletes, and for a prefix of the line still arriving; then draw a line naming the deck's absolute path wrapped over three rows as live Codex wraps it, once at a space and once right after a hyphen, and again wrapped right after a slash. The profile sees the empty ready composer with its placeholder, the exact line with the cursor after it, the submitted line as a transcript user message and not as composer text, the prefix as a prefix, the placeholder back after the deletes, and the wrapped line as exactly the deck's line.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_codex_composer_over_real_frames() {
    for stem in [
        "codex-inbox/r5wake/codex-0.164.0-composer-24x80",
        "codex-inbox/r5wake/codex-0.160.0-composer-24x80",
    ] {
        let trace = fixture(stem);
        let p = &CODEX_PROFILE;
        let empty = trace.grid("empty");
        assert!(p.empty_and_ready(&empty), "{stem}: empty");
        assert!(p.placeholder_empty(&empty), "{stem}: placeholder");
        let line = &trace.lines[0];
        let typed = trace.grid("typed-01");
        assert_eq!(
            holds(p, &typed, line),
            Some(ComposerText::Exact),
            "{stem}: typed"
        );
        assert!(!p.empty_and_ready(&typed));
        assert!(
            !(p.transcript_user_line)(&typed, line),
            "{stem}: composer text is not a user cell"
        );
        assert_eq!(strict_withdrawal(p, &typed, line), Ok(line.chars().count()));
        let after = trace.grid("after-01");
        assert!((p.transcript_user_line)(&after, line), "{stem}: user cell");
        assert_eq!(
            holds(p, &after, line),
            Some(ComposerText::Empty { placeholder: true })
        );
        assert_eq!(
            strict_withdrawal(p, &after, line),
            Err(WithdrawalRefusal::NotOwnedText)
        );
        let deleted = trace.grid("deleted-01");
        assert!(p.placeholder_empty(&deleted), "{stem}: deleted");
        // The line still arriving: the composer drawing its first 40
        // characters, the cursor after them.
        let empty_end = trace.points["empty"];
        let row = (p.composer)(&empty).unwrap().prompt_row;
        let mut bytes = trace.bytes[..empty_end].to_vec();
        bytes.extend_from_slice(
            format!("\x1b[{};3H\x1b[0m{}\x1b[K", row + 1, &line[..40]).as_bytes(),
        );
        let partial = Grid::parse(&bytes, trace.rows, trace.cols);
        assert_eq!(
            holds(p, &partial, line),
            Some(ComposerText::Prefix { chars: 40 }),
            "{stem}"
        );
        // The same prefix with the cursor moved off it is not a prefix.
        bytes.extend_from_slice(b"\x1b[1;1H");
        assert_eq!(
            holds(p, &Grid::parse(&bytes, trace.rows, trace.cols), line),
            Some(ComposerText::Other)
        );
        // Issue #1730: a line naming the deck's absolute path, wrapped over
        // three rows as live Codex 0.164.0 drew it (inbox/codex/009,
        // 2026-11-10): at a space, then right after a hyphen, with no space
        // there, each continuation at the composer's indent.
        let rows = [
            "(gavzpw) dot-agent-deck: message m-bcdgo54g-46917b8c190e9bb9 waiting, run:",
            "/var/tmp/dad-e2e-1000/dad-tests-3260328-",
            "xsMumn/deck-under-test/dot-agent-deck inbox fetch",
        ];
        let long = format!("{} {}{}", rows[0], rows[1], rows[2]);
        let mut bytes = trace.bytes[..empty_end].to_vec();
        bytes.extend_from_slice(
            format!(
                "\x1b[{};3H\x1b[0m{}\x1b[K\x1b[{};1H  {}\x1b[K\x1b[{};1H  {}\x1b[K\x1b[{};1H\x1b[K\x1b[{};{}H",
                row + 1,
                rows[0],
                row + 2,
                rows[1],
                row + 3,
                rows[2],
                row + 4,
                row + 3,
                3 + rows[2].chars().count(),
            )
            .as_bytes(),
        );
        let wrapped = Grid::parse(&bytes, trace.rows, trace.cols);
        assert_eq!(
            holds(p, &wrapped, &long),
            Some(ComposerText::Exact),
            "{stem}: a line wrapped after a hyphen is the line"
        );
        assert_eq!(
            strict_withdrawal(p, &wrapped, &long),
            Ok(long.chars().count())
        );
        // The same line wrapped right after a slash, as live Codex 0.164.0
        // drew `…/deck-under-test/` over `dot-agent-deck inbox fetch` in a
        // 140-column pane (inbox/probe/043, 2026-11-20): the row ends in `/`
        // and the next starts the binary's name, with no space between them.
        let rows = [
            "(gavzpw) dot-agent-deck: message m-bcdgo54g-46917b8c190e9bb9 waiting, run:",
            "/var/tmp/dad-e2e-1000/dad-tests-3260328-xsMumn/deck-under-test/",
            "dot-agent-deck inbox fetch",
        ];
        let long = format!("{} {}{}", rows[0], rows[1], rows[2]);
        let mut bytes = trace.bytes[..empty_end].to_vec();
        bytes.extend_from_slice(
            format!(
                "\x1b[{};3H\x1b[0m{}\x1b[K\x1b[{};1H  {}\x1b[K\x1b[{};1H  {}\x1b[K\x1b[{};1H\x1b[K\x1b[{};{}H",
                row + 1,
                rows[0],
                row + 2,
                rows[1],
                row + 3,
                rows[2],
                row + 4,
                row + 3,
                3 + rows[2].chars().count(),
            )
            .as_bytes(),
        );
        let wrapped = Grid::parse(&bytes, trace.rows, trace.cols);
        assert_eq!(
            holds(p, &wrapped, &long),
            Some(ComposerText::Exact),
            "{stem}: a line wrapped after a slash is the line"
        );
    }
}

/// Scenario: Replay the recorded Claude releases' composers and menu surfaces at every recorded size and palette; the main composer stays ready with warning phrases quoted in its transcript, while overview, menus, shell mode and exit warning refuse readiness. Compound-key captures reveal retained spaces and preserve the draft after blank Enter. Replay every Claude fixture at every recorded PTY read boundary with production parsing and recorded resizes, pinning each composer-bearing frame's ready and empty-ready decisions in the committed ledger.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_composer_over_real_frames() {
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        let trace = fixture(&format!(
            "claude-inbox/r5wake/claude-{release}-composer-24x80"
        ));
        let p = &CLAUDE_PROFILE;
        let empty = trace.grid("empty");
        assert!(p.empty_and_ready(&empty));
        assert!(p.placeholder_empty(&empty));
        let line = &trace.lines[0];
        let typed = trace.grid("typed-01");
        assert_eq!(holds(p, &typed, line), Some(ComposerText::Exact));
        assert!(!(p.transcript_user_line)(&typed, line));
        assert_eq!(strict_withdrawal(p, &typed, line), Ok(line.chars().count()));
        let after_cr = trace.reads_between(trace.points["mark:cr-1"], trace.points["after-01"]);
        assert!(
            after_cr.iter().any(|g| (p.transcript_user_line)(g, line)),
            "the submitted line is drawn as a user message"
        );
        let cleared = trace.grid("cleared-01");
        assert_eq!(
            holds(p, &cleared, line),
            Some(ComposerText::Empty { placeholder: false })
        );
        assert!(p.empty_and_ready(&cleared));
        assert!(
            !p.placeholder_empty(&cleared),
            "a blank composer is not the placeholder"
        );
    }
    for release in ["2.1.312", "2.1.317", "2.1.318"] {
        let keys = fixture(&format!(
            "claude-inbox/r5wake/claude-{release}-compound-keys-50x200"
        ));
        for (point, expected) in [("reviewer-reveal", "X  Z"), ("end", "X   Z")] {
            assert_eq!(
                (CLAUDE_PROFILE.composer)(&keys.grid(point)).unwrap().text,
                expected,
                "{release} {point}"
            );
        }
        let before = keys.grid("blank-enter-before");
        let after = keys.grid("blank-enter-after");
        assert_eq!(before.cursor, after.cursor, "{release}");
        assert_eq!(
            (CLAUDE_PROFILE.composer)(&before),
            (CLAUDE_PROFILE.composer)(&after),
            "{release}"
        );
    }

    let mut wrong_surfaces = Vec::new();
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        for set in [
            "50x200",
            "24x80",
            "40x120",
            "light-50x200",
            "truecolor-dark-50x200",
            "truecolor-light-50x200",
            "dark-ansi-50x200",
            "light-ansi-50x200",
            "dark-daltonized-50x200",
        ] {
            let trace = fixture(&format!("claude-inbox/r5wake/claude-{release}-menus-{set}"));
            for (point, expected) in [
                ("empty", true),
                ("transcript-quotation", true),
                ("overview", false),
                ("slash", false),
                ("at", false),
                ("bang", false),
                ("exit-warning", false),
            ] {
                let grid = trace.grid(point);
                let ready = (CLAUDE_PROFILE.ready)(&grid);
                let empty_and_ready = CLAUDE_PROFILE.empty_and_ready(&grid);
                eprintln!(
                    "Claude {release} {set} {point}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}"
                );
                if ready != expected || empty_and_ready != expected {
                    let failure = if expected {
                        "wrong refusal (availability)"
                    } else {
                        "wrong acceptance (safety)"
                    };
                    wrong_surfaces.push(format!(
                        "Claude {release} {set} {point}: {failure}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}\n{}",
                        trace.parser_upto(trace.points[point]).screen().contents()
                    ));
                }
            }
            let quotation = trace
                .parser_upto(trace.points["transcript-quotation"])
                .screen()
                .contents()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            for phrase in [
                "Your conversation moved to the background",
                "describe a task for a new session",
                "Press Ctrl-C again to exit",
            ] {
                assert!(
                    quotation.contains(phrase),
                    "missing real transcript quote {phrase:?}"
                );
            }
        }
    }
    assert!(
        wrong_surfaces.is_empty(),
        "Claude must recognise the main composer and refuse other input surfaces:\n{}",
        wrong_surfaces.join("\n\n")
    );
    assert_claude_corpus_decisions();
}

/// The surfaces of a menus capture and whether each must read as the empty
/// ready composer, as `doorbell_036_live_release_menu_frames` asks.
const CLAUDE_MENU_VERDICTS: [(&str, bool); 7] = [
    ("empty", true),
    ("transcript-quotation", true),
    ("overview", false),
    ("slash", false),
    ("at", false),
    ("bang", false),
    ("exit-warning", false),
];

/// Scenario: Replay Claude Code 2.1.353's menu captures at 50×200, in the indexed dark theme and in its three light palettes, at each surface the live test records. The empty box must read as empty and ready in each, although the light palettes draw the placeholder in one colour and not dim (indexed 240, truecolor 95,95,95, ANSI bright black); every other surface keeps its verdict (live runs of 2026-12-20 and 2026-12-21, PR #2918).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_353_light_placeholder_leaves_the_box_empty() {
    let p = &CLAUDE_PROFILE;
    let mut wrong = Vec::new();
    for set in [
        "50x200",
        "light-50x200",
        "truecolor-light-50x200",
        "light-ansi-50x200",
    ] {
        let trace = fixture(&format!("claude-inbox/r5wake/claude-2.1.353-menus-{set}"));
        for (point, expected) in CLAUDE_MENU_VERDICTS {
            let grid = trace.grid(point);
            let ready = (p.ready)(&grid);
            let empty_and_ready = p.empty_and_ready(&grid);
            if ready != expected || empty_and_ready != expected {
                wrong.push(format!(
                    "2.1.353 menus-{set} {point}: {}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}, holds {:?}\n{}",
                    if expected {
                        "wrong refusal (availability)"
                    } else {
                        "wrong acceptance (safety)"
                    },
                    holds(p, &grid, "\u{0}"),
                    trace.parser_upto(trace.points[point]).screen().contents()
                ));
            }
        }
        let empty = trace.grid("empty");
        if !p.placeholder_empty(&empty) {
            wrong.push(format!(
                "2.1.353 menus-{set} empty: its `Try \"…\"` placeholder is not read as the placeholder: holds {:?}",
                holds(p, &empty, "\u{0}")
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "Claude Code 2.1.353's empty box must read as empty in every theme recorded:\n{}",
        wrong.join("\n\n")
    );
}

/// Scenario: Replay Claude Code 2.1.357's menu capture at 50×200 in the dark-ansi theme, whose `/buddy` hint above the box is drawn in the terminal's own sixteen colours with `/` and `b` in the same one. The empty box and the one under a transcript that quotes the warnings must read as empty and ready; every other surface keeps its verdict (live run of 2026-12-24, PR #2945).
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_357_dark_ansi_hint_leaves_the_box_empty() {
    let p = &CLAUDE_PROFILE;
    let trace = fixture("claude-inbox/r5wake/claude-2.1.357-menus-dark-ansi-50x200");
    for (point, expected) in CLAUDE_MENU_VERDICTS {
        let grid = trace.grid(point);
        let read = ((p.ready)(&grid), p.empty_and_ready(&grid));
        assert_eq!(
            read,
            (expected, expected),
            "{point}:\n{}",
            trace.parser_upto(trace.points[point]).screen().contents()
        );
    }
}

/// Scenario: On Claude Code 2.1.353's recorded light-theme empty box, draw over the placeholder what the user could have typed: text in colour 240 and in a truecolor grey, and the placeholder's own words in colour 240, in the default colour and dim, each with the cursor at its end; those words in the default colour with the cursor moved back to their start; and move the cursor away from the real placeholder. None may read as the empty ready box, while the same words in colour 240 with the cursor at their start, the placeholder as the light theme draws it, do. Every placeholder committed for 2.1.310 to 2.1.318, and 2.1.353's dark one, must still read as empty, so a fix for the light theme cannot loosen what counts as typed text.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_coloured_text_in_the_claude_box_is_still_typed() {
    let p = &CLAUDE_PROFILE;
    let trace = fixture("claude-inbox/r5wake/claude-2.1.353-menus-light-50x200");
    let at = trace.points["empty"];
    let prompt = (p.composer)(&trace.grid("empty"))
        .expect("the recorded empty box")
        .prompt_row;
    // The recorded screen, then `extra`: the cursor starts where Claude Code
    // left it, at the start of the placeholder.
    let with = |extra: &str| {
        let mut bytes = trace.bytes[..at].to_vec();
        bytes.extend_from_slice(extra.as_bytes());
        Grid::parse(&bytes, trace.rows, trace.cols)
    };
    // Erase the box's text after `❯ ` and write `text` in `style`, leaving the
    // cursor after it.
    let typed = |style: &str, text: &str| {
        with(&format!("\x1b[{};3H\x1b[K{style}{text}\x1b[0m", prompt + 1))
    };
    let typed_line = "fix the lint errors";
    for (what, grid) in [
        ("colour 240", typed("\x1b[38;5;240m", typed_line)),
        (
            "truecolor grey",
            typed("\x1b[38;2;102;102;102m", typed_line),
        ),
    ] {
        assert_eq!(
            holds(p, &grid, typed_line),
            Some(ComposerText::Exact),
            "typed text in {what} is the line the user typed"
        );
        assert!(!p.empty_and_ready(&grid), "typed text in {what}");
    }
    let shaped = "Try \"fix lint errors\"";
    for (what, grid) in [
        ("colour 240", typed("\x1b[38;5;240m", shaped)),
        ("the default colour", typed("", shaped)),
        ("dim", typed("\x1b[2m", shaped)),
    ] {
        assert!(
            !p.empty_and_ready(&grid),
            "{shaped} in {what} with the cursor at its end is typed text: holds {:?}",
            holds(p, &grid, shaped)
        );
        // Dim is the placeholder's own style, which `placeholder_empty` reads
        // without the cursor; only the empty box is refused for it.
        if what != "dim" {
            assert!(!p.placeholder_empty(&grid), "{shaped} in {what}");
        }
    }
    // The placeholder's shape with the cursor back at its start, where Claude
    // Code keeps it on the placeholder: only the colour tells the two apart.
    let at_start = |style: &str| {
        with(&format!(
            "\x1b[{row};3H\x1b[K{style}{shaped}\x1b[0m\x1b[{row};3H",
            row = prompt + 1
        ))
    };
    let placeholder = at_start("\x1b[38;5;240m");
    assert!(
        p.empty_and_ready(&placeholder) && p.placeholder_empty(&placeholder),
        "{shaped} in colour 240 with the cursor at its start is the light theme's placeholder: holds {:?}",
        holds(p, &placeholder, shaped)
    );
    let typed_back = at_start("");
    assert!(
        !p.empty_and_ready(&typed_back) && !p.placeholder_empty(&typed_back),
        "{shaped} in the default colour with the cursor at its start is typed text: holds {:?}",
        holds(p, &typed_back, shaped)
    );
    let away = with("\x1b[1;1H");
    assert!(
        !p.empty_and_ready(&away),
        "the placeholder with the cursor away from the box: holds {:?}",
        holds(p, &away, "\u{0}")
    );
    // Every placeholder committed before 2.1.353, and 2.1.353's dark one.
    let mut stems: Vec<String> = ["2.1.310", "2.1.312", "2.1.317", "2.1.318"]
        .into_iter()
        .flat_map(|release| {
            [
                "24x80",
                "40x120",
                "50x200",
                "light-50x200",
                "truecolor-dark-50x200",
                "truecolor-light-50x200",
                "dark-ansi-50x200",
                "light-ansi-50x200",
                "dark-daltonized-50x200",
            ]
            .into_iter()
            .map(move |set| format!("claude-{release}-menus-{set}"))
            .chain(std::iter::once(format!("claude-{release}-composer-24x80")))
        })
        .collect();
    stems.push("claude-2.1.353-menus-50x200".into());
    for stem in stems {
        let grid = fixture(&format!("claude-inbox/r5wake/{stem}")).grid("empty");
        assert!(
            p.empty_and_ready(&grid) && p.placeholder_empty(&grid),
            "{stem}: the recorded placeholder reads as the empty box"
        );
    }
}

/// Scenario: Replay Claude Code 2.1.353's three light-palette menu captures at the surfaces where the user has typed into the box (`/` and `@`), and read the foreground of every character of the typed text. Each must be the terminal's default colour: only that colour tells text the user typed in the placeholder's shape, with the cursor at its start, from the tinted placeholder. The recordings are fixed, so this holds 2.1.353's colours only: a later release is checked once it has been recorded and added here.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_353_light_typed_text_keeps_the_default_colour() {
    let p = &CLAUDE_PROFILE;
    let mut wrong = Vec::new();
    for set in [
        "light-50x200",
        "truecolor-light-50x200",
        "light-ansi-50x200",
    ] {
        let trace = fixture(&format!("claude-inbox/r5wake/claude-2.1.353-menus-{set}"));
        for point in ["slash", "at"] {
            let composer = (p.composer)(&trace.grid(point))
                .unwrap_or_else(|| panic!("2.1.353 menus-{set} {point}: no composer"));
            assert!(
                !composer.text.is_empty(),
                "2.1.353 menus-{set} {point}: the typed text is read"
            );
            let parser = trace.parser_upto(trace.points[point]);
            let screen = parser.screen();
            let row = composer.prompt_row;
            let start = (0..trace.cols)
                .find(|&col| {
                    screen.cell(row, col).is_some_and(|c| {
                        c.contents() == composer.text.chars().next().unwrap().to_string()
                    }) && col >= 2
                })
                .unwrap_or_else(|| panic!("2.1.353 menus-{set} {point}: the text on its row"));
            for (offset, ch) in composer.text.chars().enumerate() {
                let cell = screen.cell(row, start + offset as u16).unwrap();
                if cell.fgcolor() != vt100::Color::Default {
                    wrong.push(format!(
                        "2.1.353 menus-{set} {point}: typed {ch:?} drawn in {:?}",
                        cell.fgcolor()
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "Claude Code 2.1.353 draws typed text in the default colour in every light palette, the one thing that tells it from the tinted placeholder:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Replay every committed menu capture of Claude Code 2.1.310, 2.1.312, 2.1.317 and 2.1.318 at its recorded size and palette, and read the foreground of the main composer's upper rule, the shell-mode glyph and the overview's prompt where each was drawn. Each must be the colour the live acquisition measured for that palette; the live test prints these for the installed release rather than asserting them, because the screen profile reads only which of rule and prompt is in the default colour.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_committed_claude_menu_captures_draw_the_recorded_palettes() {
    use vt100::Color::{Idx, Rgb};

    // The main composer's upper rule, the shell glyph and the overview's own
    // prompt glyph, as `doorbell_036_live_release_menu_frames` asserted them
    // on each recorded release before it measured the installed one.
    let indexed_dark = (Idx(244), Idx(211), Idx(246));
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        for (set, (rule, shell, overview)) in [
            ("24x80", indexed_dark),
            ("40x120", indexed_dark),
            ("50x200", indexed_dark),
            ("light-50x200", (Idx(245), Idx(199), Idx(241))),
            (
                "truecolor-dark-50x200",
                (Rgb(136, 136, 136), Rgb(253, 93, 177), Rgb(153, 153, 153)),
            ),
            (
                "truecolor-light-50x200",
                (Rgb(138, 138, 138), Rgb(255, 0, 135), Rgb(102, 102, 102)),
            ),
            ("dark-ansi-50x200", (Idx(7), Idx(13), Idx(7))),
            ("light-ansi-50x200", (Idx(7), Idx(5), Idx(8))),
            ("dark-daltonized-50x200", (Idx(244), Idx(75), Idx(246))),
        ] {
            let trace = fixture(&format!("claude-inbox/r5wake/claude-{release}-menus-{set}"));
            let rows = trace.rows;
            let foreground = |point: &str, row: u16| {
                trace
                    .parser_upto(trace.points[point])
                    .screen()
                    .cell(row, 0)
                    .unwrap()
                    .fgcolor()
            };
            assert_eq!(
                foreground("empty", rows - 4),
                rule,
                "{release} {set} main rule"
            );
            assert_eq!(
                foreground("bang", rows - 3),
                shell,
                "{release} {set} shell glyph"
            );
            assert_eq!(
                foreground("overview", rows - 3),
                overview,
                "{release} {set} overview prompt"
            );
        }
    }
}

/// Scenario: Read every committed capture index and measurement summary under `tests/fixtures/claude-inbox/` that names the release it was recorded on and its executable's SHA-256. Each must name the hash recorded here for that release's executable, and each of the seven recorded releases must be named somewhere.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_committed_claude_captures_name_their_recorded_executable() {
    // The recorded releases' executables, the first four as the recorders
    // under `tests/support/` pinned them until issue #2146.
    const RECORDED: [(&str, &str); 8] = [
        (
            "2.1.310",
            "b73676430af12f97316a798b8371f81d640f90a58bdcb8f3ce56a835bb47df56",
        ),
        (
            "2.1.312",
            "4f4178ce41d83e23341ebfbaecdbcf8ea6bf7baea0690025abe49eeec3a5d01d",
        ),
        (
            "2.1.317",
            "eb224419e344575faa4a1f39b290b649425a10cd5ee2ef1d003480cd9ae57eb0",
        ),
        (
            "2.1.318",
            "708c77b204db30086ff6f1ed34577bda03e1be74ced80557cbf7b54249ebf0bd",
        ),
        // Recorded after #2146, so never pinned: the recorder's own hash of
        // the installed executable it ran, which is the native one.
        (
            "2.1.353",
            "6c8bbf41f69362e84ab62bfc261cd6d191de8c8c004fe4c4a93774e4c08df399",
        ),
        (
            "2.1.355",
            "74c5538dddbdbacc701f55ada9b49f5b28790929678fcefe7e2e0c0331e48eb2",
        ),
        (
            "2.1.356",
            "556830751c7013615cc6a1effdffc6fa8b6f7e851ac618426c58cc319fff68bc",
        ),
        (
            "2.1.357",
            "13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62",
        ),
    ];
    fn walk(dir: &std::path::Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "json") {
                found.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-inbox"),
        &mut files,
    );
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for file in &files {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let (Some(release), Some(hash)) = (
            value["release"].as_str(),
            value["executable_sha256"]
                .as_str()
                .or(value["sha256"].as_str()),
        ) else {
            continue;
        };
        let pinned = RECORDED
            .iter()
            .find(|(recorded, _)| *recorded == release)
            .unwrap_or_else(|| {
                panic!(
                    "{}: a committed capture of {release}, a release with no recorded hash here",
                    file.display()
                )
            });
        assert_eq!(hash, pinned.1, "{}: {release}", file.display());
        *seen.entry(pinned.0).or_default() += 1;
    }
    for (release, _) in RECORDED {
        assert!(
            seen.get(release).is_some_and(|n| *n > 0),
            "no committed capture names {release}: {seen:?}"
        );
    }
    eprintln!("committed Claude Code captures per recorded executable: {seen:?}");
}

/// Scenario: Replay the history-recall captures of Claude Code 2.1.317 and 2.1.318 at 50×200 and 24×80: Up from the empty composer draws `─── History i/n` in place of the composer's upper rule over the recalled prompt, Ctrl+U on a recalled prompt draws the plain composer while Claude keeps its history position, and walking straight back to that cleared prompt draws a History rule over a blank box with the cursor at the indent. The profile reads no composer, no readiness and no empty box in any History-ruled frame, and the two releases draw the same rule and prompt rows after the first frame; were the label read as a rule, the blank-slot frame would be the empty ready composer.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_history_recall_frames_are_refused() {
    use dot_agent_deck::doorbell_screen::frame;
    let p = &CLAUDE_PROFILE;
    for size in ["50x200", "24x80"] {
        let mut drawn: Vec<Vec<(String, String, String)>> = Vec::new();
        for release in ["2.1.317", "2.1.318"] {
            let trace = fixture(&format!(
                "claude-inbox/r5wake/claude-{release}-history-{size}"
            ));
            // The upper-rule row and the prompt row of the last `❯` composer.
            let rows = |grid: &Grid| -> Option<(u16, String, String)> {
                let prompt = (1..grid.rows)
                    .rev()
                    .find(|&r| grid.cell(r, 0).is_some_and(|c| c.text == "❯"))?;
                Some((
                    prompt,
                    grid.text_from(prompt - 1, 0),
                    grid.text_from(prompt, 0)
                        .replace('\u{a0}', " ")
                        .trim_end()
                        .to_string(),
                ))
            };
            let mut names: Vec<(&String, &usize)> = trace
                .points
                .iter()
                .filter(|(name, _)| !name.starts_with("mark:"))
                .collect();
            names.sort_by_key(|&(name, at)| (*at, name.clone()));
            let mut seen = Vec::new();
            let mut history = 0;
            for (name, _) in names {
                let grid = trace.grid(name);
                let Some((prompt, rule, row)) = rows(&grid) else {
                    continue;
                };
                // The fresh composer's `Try "…"` placeholder is chosen at
                // random per launch, so the first frame is not compared.
                if name != "empty" {
                    seen.push((name.clone(), rule.clone(), row.clone()));
                }
                if !rule.starts_with("─── History ") {
                    continue;
                }
                history += 1;
                assert!(
                    (p.composer)(&grid).is_none() && !(p.ready)(&grid) && !p.empty_and_ready(&grid),
                    "{release} {size} {name}: a History-ruled frame must be refused"
                );
                assert!(
                    frame(p, &grid, 0, true, None).composer.is_none(),
                    "{release} {size} {name}: admission reads no composer under a History rule"
                );
                if row == "❯" {
                    assert_eq!(grid.cursor, (prompt, 2), "{release} {size} {name}");
                    let mut as_rule = grid.clone();
                    for cell in &mut as_rule.cells[prompt as usize - 1] {
                        cell.text = "─".to_string();
                    }
                    assert!(
                        p.empty_and_ready(&as_rule),
                        "{release} {size} {name}: with its label read as a rule, this blank box is the empty ready composer"
                    );
                }
            }
            let at = |point: &str| {
                seen.iter()
                    .find(|(name, ..)| name == point)
                    .map(|(_, rule, row)| (rule.clone(), row.clone()))
                    .unwrap_or_else(|| panic!("{release} {size}: no point {point}"))
            };
            let (rule, row) = at("up-1");
            assert!(
                rule.starts_with("─── History 6/6 "),
                "{release} {size} up-1 {rule:?}"
            );
            assert_eq!(row, "❯ HISTORYSIXfoxtrot");
            let (rule, row) = at("up-2");
            assert!(
                rule.starts_with("─── History 5/6 "),
                "{release} {size} up-2 {rule:?}"
            );
            assert_eq!(row, "❯ HISTORYFIVEecho");
            for blank in ["slot-down-1", "slot-up-2", "slot-down-3"] {
                let (rule, row) = at(blank);
                assert!(
                    rule.starts_with("─── History ") && row == "❯",
                    "{release} {size} {blank}: the slot walked back to after Ctrl+U {rule:?} {row:?}"
                );
            }
            assert!(
                !at("after-ctrl-u").0.contains("History"),
                "{release} {size}: Ctrl+U on a recalled prompt draws the plain composer (the history position is kept: the next Up recalls the next-older entry)"
            );
            assert!(p.empty_and_ready(&trace.grid("after-ctrl-u")));
            assert_eq!(
                history, 24,
                "{release} {size}: History-ruled points (24 in every committed capture)"
            );
            drawn.push(seen);
        }
        assert_eq!(
            drawn[0], drawn[1],
            "{size}: 2.1.317 and 2.1.318 draw the same rule and prompt rows at every point after the first"
        );
    }
}

/// Scenario: Replay the Q143b captures of real Claude Code 2.1.317 and 2.1.318 at 50×200 and 24×80, five trials for each release, size, case and press count: a recalled prompt cleared with one or four Ctrl+U presses, then the deck-shaped line typed in one write and a lone Enter, either straight away (the plain rule) or after Up and Down back onto the cleared slot (`History k/6`). The profile reads the plain-drawn state as empty and ready and the History-labelled one as no composer, reads the typed line as held exactly before the Enter, and each hook payload is the line alone, with the six seeded history entries recalled intact afterwards.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_claude_history_submit_replay() {
    use sha2::Digest;
    let p = &CLAUDE_PROFILE;
    let seeded = [
        "HISTORYSIXfoxtrot",
        "HISTORYFIVEecho",
        "HISTORYFOURdelta",
        "HISTORYTHREEcharlie",
        "HISTORYTWObravo",
        "HISTORYONEalpha",
    ];
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-inbox/history-recall-submit");
    let mut trials = 0;
    let mut rung = 0;
    for release in ["2.1.317", "2.1.318"] {
        let mut stems: Vec<String> = std::fs::read_dir(base.join(release))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
            .collect();
        stems.sort();
        for stem in stems {
            let name = format!("{release}/{stem}");
            let trace = fixture(&format!("claude-inbox/history-recall-submit/{name}"));
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(base.join(format!("{name}.json"))).unwrap())
                    .unwrap();
            assert_eq!(record["release"], release, "{name}");
            assert_eq!(
                trace.read_lens.iter().sum::<usize>(),
                trace.bytes.len(),
                "{name}"
            );
            assert_eq!(
                record["trace_sha256"].as_str().unwrap(),
                sha2::Sha256::digest(&trace.bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                "{name}"
            );
            trials += 1;
            let outcome = &record["outcome"];
            let line = outcome["line"].as_str().unwrap();
            let labelled = outcome["case"] == "labelled";
            // The plain-drawn state after Ctrl+U, blank or placeholder, is
            // the empty ready composer to the profile.
            assert!(
                p.empty_and_ready(&trace.grid("cleared")),
                "{name}: the plain-drawn cleared state reads empty and ready"
            );
            if outcome["reachable"] == false {
                assert_eq!(record["hook_prompts"], serde_json::json!([]), "{name}");
                continue;
            }
            rung += 1;
            let before = trace.grid("before-ring");
            if labelled {
                assert!(
                    (p.composer)(&before).is_none() && !p.empty_and_ready(&before),
                    "{name}: the History-labelled cleared slot is refused"
                );
            } else {
                assert!(p.empty_and_ready(&before), "{name}");
            }
            assert_eq!(
                p.holds(&trace.grid("typed"), line),
                Some(ComposerText::Exact),
                "{name}: the line held exactly before the Enter"
            );
            assert_eq!(
                record["hook_prompts"],
                serde_json::json!([line]),
                "{name}: one submission, the line alone"
            );
            assert!(p.empty_and_ready(&trace.grid("after-clear")), "{name}");
            assert_eq!(
                outcome["recalled"],
                serde_json::json!(seeded),
                "{name}: the history afterwards"
            );
        }
    }
    assert_eq!(
        trials, 80,
        "2 releases × 2 cases × 2 press counts × 2 sizes × 5 trials"
    );
    assert!(rung > 0);
}

/// Characterisation at recorded read boundaries, not at arbitrary byte splits.
/// The fixture name, one-based read number, byte offset and current geometry
/// identify each frame. Include every frame with a production composer,
/// including populated editors and other surfaces sharing the composer shape.
fn assert_claude_corpus_decisions() {
    use std::fmt::Write;

    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-inbox/r5wake");
    let mut stems: Vec<_> = std::fs::read_dir(&base)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "bin"))
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    stems.sort();
    assert!(!stems.is_empty(), "Claude corpus must not be empty");
    let mut actual = String::from(
        "# Production Grid at recorded PTY read boundaries; resizes apply before the next byte.\n\
         # Frame = fixture/read-number@end-offset:rowsxcols; columns = ready empty-and-ready.\n\
         # Characterisation of current production decisions, not an independent verdict per row; no claim about arbitrary splits or unknown screens.\n\
         # Update only with a reviewed recogniser change; name the moved frames in the PR or report.\n",
    );
    for stem in &stems {
        let trace = fixture(&format!("claude-inbox/r5wake/{stem}"));
        assert_eq!(
            trace.read_lens.iter().sum::<usize>(),
            trace.bytes.len(),
            "{stem}"
        );
        let mut parser = dot_agent_deck::vt_grid::parser(trace.rows, trace.cols, 0);
        let mut edges = trace.edges.iter().peekable();
        let mut offset = 0;
        for (read, len) in trace.read_lens.iter().enumerate() {
            let end = offset + len;
            while let Some(&&(at, rows, cols)) = edges.peek().filter(|edge| edge.0 < end) {
                assert!(at >= offset, "{stem}: resize edges must be ordered");
                parser.process(&trace.bytes[offset..at]);
                parser
                    .screen_mut()
                    .set_size(rows.try_into().unwrap(), cols.try_into().unwrap());
                offset = at;
                edges.next();
            }
            parser.process(&trace.bytes[offset..end]);
            offset = end;
            let grid = Grid::of(parser.screen(), end as u64);
            if (CLAUDE_PROFILE.composer)(&grid).is_some() {
                let decision = |ready| if ready { "ready" } else { "refused" };
                writeln!(
                    actual,
                    "{stem}/{}@{end}:{}x{} {} {}",
                    read + 1,
                    grid.rows,
                    grid.cols,
                    decision((CLAUDE_PROFILE.ready)(&grid)),
                    decision(CLAUDE_PROFILE.empty_and_ready(&grid))
                )
                .unwrap();
            }
        }
    }
    let expected = include_str!("fixtures/claude-inbox/r5wake/claude-ready.expectations.txt");
    if actual != expected {
        // A separate candidate never updates the oracle. Review its frame-level
        // diff before explicitly replacing the committed expectations.
        let artifact_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let candidate = artifact_dir.join("claude-ready.actual.txt");
        let saved = std::fs::create_dir_all(&artifact_dir)
            .and_then(|()| std::fs::write(&candidate, &actual));
        let first = actual
            .lines()
            .zip(expected.lines())
            .position(|(a, e)| a != e)
            .unwrap_or_else(|| actual.lines().count().min(expected.lines().count()));
        panic!(
            "Claude corpus decision changed at ledger line {}: expected {:?}, actual {:?}; expected {} lines, actual {} lines over {} fixtures; candidate {}: {:?}",
            first + 1,
            expected.lines().nth(first),
            actual.lines().nth(first),
            expected.lines().count(),
            actual.lines().count(),
            stems.len(),
            candidate.display(),
            saved
        );
    }
}

/// Scenario: Take the recorded Claude Code 2.1.310 session at its cleared, empty composer and type three spaces into it, then move the cursor out of the composer instead. Neither is the empty ready composer, to the profile or to the frame admission reads, although both show no text: the blank composer with the cursor where Claude Code keeps it is the control. The spaces are appended to the real capture, as the terminal shows typed spaces; no session typing spaces was recorded.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_blank_draft_in_the_claude_composer_is_not_empty() {
    use dot_agent_deck::doorbell_screen::frame;
    let trace = fixture("claude-inbox/r5wake/claude-2.1.310-composer-24x80");
    let p = &CLAUDE_PROFILE;
    let at = trace.points["cleared-01"];
    let with = |extra: &[u8]| {
        let mut bytes = trace.bytes[..at].to_vec();
        bytes.extend_from_slice(extra);
        Grid::parse(&bytes, trace.rows, trace.cols)
    };
    let cleared = with(b"");
    assert!(p.empty_and_ready(&cleared), "the control");
    assert!(frame(p, &cleared, 0, true, None).empty_and_ready());
    for (case, extra) in [
        ("spaces", &b"   "[..]),
        ("cursor outside the composer", &b"\x1b[1;1H"[..]),
    ] {
        let grid = with(extra);
        let composer = (p.composer)(&grid).expect("the composer is still drawn");
        assert_eq!(composer.text, "", "{case}: the recogniser trims the blanks");
        assert!(!composer.cursor_at_end, "{case}");
        assert!(!p.empty_and_ready(&grid), "{case}");
        assert!(
            !frame(p, &grid, 0, true, None).empty_and_ready(),
            "{case}: admission reads no empty composer"
        );
    }
}

/// Scenario: Replay recorded Claude frames and synthesize blank and multiline drafts, including spaces with the cursor returned to the start. An untouched frame may admit a visually empty box but must refuse visible multiline content; recorded empty boxes remain eligible. The touched-box authority is exercised by inbox/probe/024 and 025 through real checks.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_blanks_and_blank_lines_the_claude_screen_cannot_show() {
    use dot_agent_deck::doorbell_screen::frame;
    let trace = fixture("claude-inbox/r5wake/claude-2.1.310-composer-24x80");
    let p = &CLAUDE_PROFILE;
    let at = trace.points["cleared-01"];
    let with = |extra: &[u8]| {
        let mut bytes = trace.bytes[..at].to_vec();
        bytes.extend_from_slice(extra);
        Grid::parse(&bytes, trace.rows, trace.cols)
    };
    let ready = |grid: &Grid| frame(p, grid, 0, true, None).empty_and_ready();
    // The cleared composer: prompt on row 22 (one-based), its rules on 21
    // and 23. Three spaces, then Left three times, as Claude Code redraws
    // them: the cursor moved out and back, nothing written.
    let moved_back = with(b"\x1b[22;6H\x1b[22;3H");
    let composer = (p.composer)(&moved_back).expect("the composer");
    assert_eq!(composer.text, "");
    assert!(composer.cursor_at_end && !composer.hidden);
    assert_eq!(
        moved_back.cells,
        with(b"").cells,
        "the screen cannot tell the blanks from the empty composer"
    );
    assert!(
        p.empty_and_ready(&moved_back),
        "the screen alone says empty"
    );
    assert!(ready(&moved_back));
    let rule = "\u{2500}".repeat(usize::from(trace.cols));
    // Spaces written as cells, the cursor moved back: a real 2.1.310 draws
    // this for spaces it holds after a repaint, and for the empty box once
    // `End` then `Ctrl+U` cleared them, which writes blanks over them
    // (measured 2026-10-26). The observer must distinguish their contents.
    let written = with(b"   \x1b[3D");
    let composer = (p.composer)(&written).expect("the composer");
    assert_eq!(composer.text, "");
    assert!(composer.cursor_at_end && !composer.hidden, "{composer:?}");
    assert!(
        ready(&written),
        "an untouched frame may admit the blank screen"
    );
    for (case, extra) in [
        (
            "a blank line with text below it",
            format!(
                "\x1b[19;1H{rule}\x1b[20;1H\u{276f}\u{a0}\x1b[K\x1b[21;1H\x1b[K\x1b[22;1H  abc\x1b[K\x1b[20;3H"
            ),
        ),
        (
            "a line of spaces under the prompt row",
            format!("\x1b[20;1H{rule}\x1b[21;1H\u{276f}\u{a0}\x1b[K\x1b[22;1H\x1b[K\x1b[21;3H"),
        ),
    ] {
        let grid = with(extra.as_bytes());
        let composer = (p.composer)(&grid).expect("the composer is still drawn");
        assert!(composer.hidden, "{case}: {composer:?}");
        assert_eq!(
            grid.cursor,
            (composer.prompt_row, 2),
            "{case}: the cursor is back at the start"
        );
        assert_eq!(p.holds(&grid, "\u{0}"), Some(ComposerText::Other), "{case}");
        assert!(!p.empty_and_ready(&grid), "{case}");
        assert!(!ready(&grid), "{case}");
    }
    // Text, a blank line and more text, the cursor after the first: not the
    // first line alone.
    let gapped = with(
        format!(
            "\x1b[19;1H{rule}\x1b[20;1H\u{276f}\u{a0}x\x1b[K\x1b[21;1H\x1b[K\x1b[22;1H  abc\x1b[K\x1b[20;4H"
        )
        .as_bytes(),
    );
    let composer = (p.composer)(&gapped).expect("the composer");
    assert!(composer.hidden, "{composer:?}");
    assert_eq!(p.holds(&gapped, "x"), Some(ComposerText::Other));
    assert!(!frame(p, &gapped, 0, true, None).holds_exactly("x"));
    // Positive controls: every recorded empty composer.
    let mut empties = 0;
    for stem in [
        "claude-inbox/r5wake/claude-2.1.310-composer-24x80",
        "claude-inbox/r5wake/claude-2.1.310-layout-50x200",
        "claude-inbox/r5wake/claude-2.1.310-start-50x200",
    ] {
        let trace = fixture(stem);
        let mut points: Vec<(&String, &usize)> = trace
            .points
            .iter()
            .filter(|(name, _)| {
                ["empty", "cleared-", "deleted-", "resize-", "nudge-", "end"]
                    .iter()
                    .any(|p| name.starts_with(p))
            })
            .collect();
        points.sort();
        for (name, &end) in points {
            let grid = trace.grid_upto(end);
            if !(p.ready)(&grid) || grid.cols < p.min_cols {
                // A resize to a size the profile does not cover.
                continue;
            }
            assert!(ready(&grid), "{stem} {name}");
            empties += 1;
        }
    }
    assert!(empties >= 40, "the controls ran: {empties}");
}

/// Scenario: Read Codex 0.164.0's recorded update, folder-trust and hooks-review dialogs, its composer, and frames whose transcript merely mentions "update", "Update now", "login" or "trust". The three dialogs are recognised by name; the composer and the transcript mentions give no dialog verdict; an unknown title with the dialog's shape is unrecognised.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_dialog_markers_and_false_dialogs() {
    let p = &CODEX_PROFILE;
    for (stem, point, name) in [
        (
            "codex-inbox/r5wake/codex-0.164.0-start-update-50x200",
            "end",
            "update",
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-trust-50x200",
            "before",
            "trust",
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-hooks-50x200",
            "before",
            "hooks",
        ),
    ] {
        let grid = fixture(stem).grid(point);
        assert_eq!((p.dialog)(&grid), Some(Dialog::Measured(name)), "{stem}");
        assert!(
            !p.empty_and_ready(&grid),
            "{stem}: no composer under a dialog"
        );
        assert_eq!(
            strict_withdrawal(p, &grid, "(abcdfg) x"),
            Err(WithdrawalRefusal::Dialog)
        );
    }
    let composer = fixture("codex-inbox/r5wake/codex-0.164.0-composer-24x80");
    let empty_end = composer.points["empty"];
    assert_eq!((p.dialog)(&composer.grid("empty")), None);
    // Transcript rows that mention a dialog's words, drawn above the composer
    // the way Codex draws its transcript.
    for text in [
        "• update the README",
        "› 1. Update now (runs `npm install -g @openai/codex`)",
        "  Update now",
        "• please login again",
        "  Trust this folder? trust",
        "  Folder access",
    ] {
        let mut bytes = composer.bytes[..empty_end].to_vec();
        bytes.extend_from_slice(format!("\x1b7\x1b[5;1H{text}\x1b8").as_bytes());
        let grid = Grid::parse(&bytes, composer.rows, composer.cols);
        assert_eq!((p.dialog)(&grid), None, "{text}");
    }
    // The dialog shape with a title the profile does not know.
    let trust = fixture("codex-inbox/r5wake/codex-0.164.0-trust-50x200");
    let mut bytes = trust.bytes.clone();
    bytes.extend_from_slice(b"\x1b7\x1b[2;3H\x1b[1mSomething new  \x1b[0m\x1b8");
    assert_eq!(
        (p.dialog)(&Grid::parse(&bytes, trust.rows, trust.cols)),
        Some(Dialog::Unrecognised)
    );
    // Claude Code: a numbered choice is a dialog it has not measured.
    let claude = fixture("claude-inbox/r5wake/claude-2.1.310-composer-24x80");
    let mut bytes = claude.bytes[..claude.points["empty"]].to_vec();
    bytes.extend_from_slice("\x1b[6;1H❯ 1. Yes".as_bytes());
    assert_eq!(
        (CLAUDE_PROFILE.dialog)(&Grid::parse(&bytes, claude.rows, claude.cols)),
        Some(Dialog::Unrecognised)
    );
    assert_eq!((CLAUDE_PROFILE.dialog)(&claude.grid("empty")), None);
}

/// Scenario: Replay real Codex 0.178.0 at its hooks question in a deck pane's terminal, choosing Review hooks, opening a hook event, going back and closing the browser. The question reads as the measured hooks dialog; every frame of the hooks browser, the list and the event's hooks, reads as an unrecognised dialog with no empty composer and nothing the deck may delete; the composer after the browser closes is ready; and the browser's footer words make no dialog in the transcript, even under a row highlighted as the browser's is, nor on the last row with none highlighted.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_codex_hooks_browser_is_a_dialog() {
    let p = &CODEX_PROFILE;
    let trace = fixture("codex-inbox/r5wake/codex-0.178.0-hooks-list-50x200");
    assert_eq!(
        (p.dialog)(&trace.grid("question")),
        Some(Dialog::Measured("hooks"))
    );
    for point in ["list", "detail", "list-again"] {
        let grid = trace.grid(point);
        assert_eq!((p.dialog)(&grid), Some(Dialog::Unrecognised), "{point}");
        assert!(!p.empty_and_ready(&grid), "{point}");
        assert_eq!(
            strict_withdrawal(p, &grid, "(abcdfg) x"),
            Err(WithdrawalRefusal::Dialog),
            "{point}"
        );
    }
    // Every frame a read left while the browser was drawn, not only the
    // settled ones: what the doorbell may meet at any moment.
    let mut browser = 0;
    for grid in trace.reads_between(trace.points["question"], trace.points["list-again"]) {
        let text = (0..grid.rows)
            .map(|r| grid.text_from(r, 0))
            .collect::<Vec<_>>()
            .join("\n");
        if text.contains("Lifecycle hooks from config") || text.contains("SessionStart hooks") {
            let footer = grid.last_drawn_row().map(|r| grid.text_from(r, 0));
            if footer.is_some_and(|f| f.ends_with("esc close") || f.ends_with("esc back")) {
                browser += 1;
                assert_eq!((p.dialog)(&grid), Some(Dialog::Unrecognised), "{text}");
            }
            assert!(!p.empty_and_ready(&grid), "{text}");
        }
    }
    assert!(browser >= 3, "the browser was drawn: {browser}");
    let closed = trace.grid("closed");
    assert_eq!((p.dialog)(&closed), None);
    assert!(p.empty_and_ready(&closed));
    // The footer's words in the transcript, above the ready composer.
    let end = trace.points["closed"];
    for text in [
        "  t trust all · enter review · esc close",
        "› SessionStart          1           0           1           esc back",
    ] {
        let mut bytes = trace.bytes[..end].to_vec();
        bytes.extend_from_slice(format!("\x1b7\x1b[5;1H{text}\x1b8").as_bytes());
        let grid = Grid::parse(&bytes, trace.rows, trace.cols);
        assert_eq!((p.dialog)(&grid), None, "{text}");
        // Under a row highlighted as the browser's selection is: only the
        // footer's place, not on the last drawn row, tells them apart.
        bytes.extend_from_slice("\x1b7\x1b[4;1H\x1b[1;7m› SessionStart\x1b[0m\x1b8".as_bytes());
        let grid = Grid::parse(&bytes, trace.rows, trace.cols);
        assert!(grid.cell(3, 0).is_some_and(|c| c.inverse && c.bold));
        assert_eq!((p.dialog)(&grid), None, "highlighted, {text}");
        // And on the last drawn row, with no row highlighted.
        let last = closed.last_drawn_row().expect("the composer") + 1;
        let mut bytes = trace.bytes[..end].to_vec();
        bytes.extend_from_slice(format!("\x1b7\x1b[{last};1H\x1b[0m\x1b[2K{text}\x1b8").as_bytes());
        let grid = Grid::parse(&bytes, trace.rows, trace.cols);
        assert_eq!(grid.last_drawn_row(), Some(last - 1));
        assert_eq!((p.dialog)(&grid), None, "last row, {text}");
    }
}

/// Scenario: Replay real Codex 0.178.0 answering its hooks question with Review hooks and read every frame between the question and the hooks list, at the moment it is drawn and just before the next one, with those frames spread over the longest the review saw Codex's composer last before the browser (440 ms). Codex draws its empty ready composer among them, yet none of them admits a box check or a ring under the hold after a dialog, whether or not the doorbell read the question first; the composer after the browser closes is admitted once it has stood for a second.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_codex_composer_before_its_hooks_browser_admits_nothing() {
    use dot_agent_deck::doorbell_generation::{DIALOG_QUIET, DialogQuiet, Shown};
    use dot_agent_deck::doorbell_screen::frame;
    const MS: u64 = 1_000_000;
    let quiet_ns = DIALOG_QUIET.as_nanos() as u64;
    let p = &CODEX_PROFILE;
    let trace = fixture("codex-inbox/r5wake/codex-0.178.0-hooks-list-50x200");
    let read = |grid: &Grid| frame(p, grid, 1, true, None);
    let question = read(&trace.grid("question"));
    assert_eq!(Shown::of(&question), Shown::Dialog);
    let reads = trace.reads_between(trace.points["question"], trace.points["list"]);
    let answered = 5_000 * MS;
    let step = 440 * MS / reads.len() as u64;
    // `Some(t)`: the doorbell read the question while it waited, at `t`.
    for looked in [Some(1_000 * MS), None] {
        let mut quiet = DialogQuiet::default();
        if let Some(at) = looked {
            assert!(quiet.observe(Shown::Dialog, 0, at));
        }
        let mut ready = 0;
        for (i, grid) in reads.iter().enumerate() {
            let drawn = answered + i as u64 * step;
            let frame = read(grid);
            let shown = Shown::of(&frame);
            ready += usize::from(shown == Shown::Ready);
            for now in [drawn, drawn + step - 1] {
                let held = quiet.observe(shown, drawn, now);
                assert!(
                    !frame.empty_and_ready() || held,
                    "read {i} admitted at {} ms after the answer ({looked:?})",
                    (now - answered) / MS
                );
            }
        }
        assert!(ready > 0, "Codex drew its ready composer before the list");
    }
    // The browser closed: its composer waits a second, then is admitted.
    let closed = read(&trace.grid("closed"));
    assert_eq!(Shown::of(&closed), Shown::Ready);
    let mut quiet = DialogQuiet::default();
    let at = 20_000 * MS;
    assert!(quiet.observe(Shown::of(&read(&trace.grid("list-again"))), at, at));
    assert!(quiet.observe(Shown::Ready, at + MS, at + quiet_ns));
    assert!(!quiet.observe(Shown::Ready, at + MS, at + MS + quiet_ns));
}

/// Scenario: Parse Claude Code 2.1.310, 2.1.312, 2.1.317 and 2.1.318 frames and a Codex dialog frame at the width they were drawn at, at one column more and at one column fewer. The width witness holds at the drawn width only; and every recorded Claude release's resizes each start with the same full-redraw marker.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_width_witness_and_redraw_marker() {
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        let claude = fixture(&format!(
            "claude-inbox/r5wake/claude-{release}-start-50x200"
        ));
        let end = claude.points["end"];
        let bytes = &claude.bytes[..end];
        assert!(witness(&CLAUDE_PROFILE, bytes, claude.rows, claude.cols));
        assert!(!witness(
            &CLAUDE_PROFILE,
            bytes,
            claude.rows,
            claude.cols + 1
        ));
        assert!(!witness(
            &CLAUDE_PROFILE,
            bytes,
            claude.rows,
            claude.cols - 1
        ));
    }
    let update = fixture("codex-inbox/r5wake/codex-0.164.0-start-update-50x200");
    assert!(witness(
        &CODEX_PROFILE,
        &update.bytes,
        update.rows,
        update.cols
    ));
    assert!(!witness(
        &CODEX_PROFILE,
        &update.bytes,
        update.rows,
        update.cols + 1
    ));
    assert!(!witness(
        &CODEX_PROFILE,
        &update.bytes,
        update.rows,
        update.cols - 1
    ));
    // Codex before its first prompt: the centred logo at 50 × 200. At 24 × 80
    // Codex draws no logo, so its first frame there has no witness and the
    // deck holds until a dialog or a finished turn draws one.
    let start = fixture("codex-inbox/r5wake/codex-0.164.0-layout-start-50x200");
    let end = start.points["empty"];
    assert!(witness(
        &CODEX_PROFILE,
        &start.bytes[..end],
        start.rows,
        start.cols
    ));
    assert!(!witness(
        &CODEX_PROFILE,
        &start.bytes[..end],
        start.rows,
        start.cols + 2
    ));
    let small = fixture("codex-inbox/r5wake/codex-0.164.0-composer-24x80");
    assert!(!small.witness_upto(&CODEX_PROFILE, small.points["empty"]));
    // Claude Code's recorded resizes and nudges: each edge's bytes carry its
    // full-redraw marker, and the frame after it is a witness at the width in
    // force and not two columns wider.
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        let layout = fixture(&format!(
            "claude-inbox/r5wake/claude-{release}-layout-50x200"
        ));
        for i in 1..=10 {
            for kind in ["resize", "nudge"] {
                let mark = layout.points[&format!("mark:{kind}-{i}")];
                let shot = layout.points[&format!("{kind}-{i:02}")];
                assert!(
                    find_marker(&layout.bytes[mark..shot], CLAUDE_PROFILE.redraw_marker).is_some(),
                    "{kind}-{i}: no redraw"
                );
                assert!(layout.witness_upto(&CLAUDE_PROFILE, shot), "{kind}-{i}");
                assert!(
                    !layout.widened().witness_upto(&CLAUDE_PROFILE, shot),
                    "{kind}-{i}: witness at the wrong width"
                );
            }
        }
    }
}

/// Scenario: Replay Codex's recorded resizes and one-column nudges, before and after a first prompt, on 0.164.0 and 0.160.0. After each edge the bytes Codex writes contain its full-redraw marker, and the frame five seconds later is a width witness at the width in force and not at two columns more.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_codex_layout_edges() {
    for stem in [
        "codex-inbox/r5wake/codex-0.164.0-layout-start-50x200",
        "codex-inbox/r5wake/codex-0.164.0-layout-turn-50x200",
        "codex-inbox/r5wake/codex-0.160.0-layout-start-50x200",
    ] {
        let trace = fixture(stem);
        let mut edges = 0;
        for i in 1..=10 {
            for kind in ["resize", "nudge"] {
                let mark = trace.points[&format!("mark:{kind}-{i}")];
                let shot = trace.points[&format!("{kind}-{i:02}")];
                assert!(
                    find_marker(&trace.bytes[mark..shot], CODEX_PROFILE.redraw_marker).is_some(),
                    "{stem} {kind}-{i}: no redraw"
                );
                let (rows, cols) = trace.size_at(shot);
                let grid = trace.grid_upto(shot);
                assert_eq!((grid.rows, grid.cols), (rows, cols));
                assert!(
                    trace.witness_upto(&CODEX_PROFILE, shot),
                    "{stem} {kind}-{i}: no witness"
                );
                // The same bytes on a terminal two columns wider.
                assert!(
                    !trace.widened().witness_upto(&CODEX_PROFILE, shot),
                    "{stem} {kind}-{i}: witness at the wrong width"
                );
                edges += 1;
            }
        }
        assert_eq!(edges, 20);
    }
}

/// Scenario: Ask the strict withdrawal recogniser about a Codex frame holding the deck's line with the cursor moved off it, about owned text without a whole token, and about a pane narrower than the measurements. Each is refused with its reason.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_strict_withdrawal_refusals() {
    let trace = fixture("codex-inbox/r5wake/codex-0.164.0-composer-24x80");
    let line = &trace.lines[0];
    let end = trace.points["typed-01"];
    let mut moved = trace.bytes[..end].to_vec();
    moved.extend_from_slice(b"\x1b[1;1H");
    let grid = Grid::parse(&moved, trace.rows, trace.cols);
    assert_eq!(
        strict_withdrawal(&CODEX_PROFILE, &grid, line),
        Err(WithdrawalRefusal::CursorElsewhere)
    );
    let typed = trace.grid("typed-01");
    assert_eq!(
        strict_withdrawal(&CODEX_PROFILE, &typed, &line[1..]),
        Err(WithdrawalRefusal::NoWholeToken)
    );
    let narrow = Grid::parse(&trace.bytes[..end], trace.rows, 60);
    assert_eq!(
        strict_withdrawal(&CODEX_PROFILE, &narrow, line),
        Err(WithdrawalRefusal::Narrow)
    );
}

/// Scenario: Take each recorded Codex release's measured key effects, and Codex's facts' own, and ask the table about facts whose every other measurement is verified, its head echo included. Every byte of the line's first stage, the token head `(xxxxxx)`, is inert in every dialog, so the release is Go and staged with a first stage of eight characters; the same record with a token letter made to commit in folder trust is first_stage_commits naming that dialog and key, and without its head echo it is missing_measurement.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_go_no_go_over_measured_key_effects() {
    use dot_agent_deck::doorbell_activation::{DialogKeys, KeyEffect, first_stage_bytes};
    let tables = RECORDED_RELEASES
        .iter()
        .filter(|r| r.measured.agent == AgentType::Codex)
        .map(|r| (r.release.to_string(), &r.measured))
        .chain(
            AGENT_FACTS
                .iter()
                .filter(|f| f.agent == AgentType::Codex)
                .map(|f| ("Codex's facts".to_string(), f)),
        );
    for (release, record) in tables {
        struct Named<'a> {
            release: String,
            facts: &'a AgentFacts<'static>,
        }
        let record = Named {
            release,
            facts: record,
        };
        let Measurement::Verified(dialogs) = record.facts.key_effects else {
            panic!("{}: key effects measured", record.release);
        };
        // Every key the line can contain, plus DEL and CR, in every dialog.
        let line_keys: Vec<u8> = (b'a'..=b'z')
            .chain(b'0'..=b'9')
            .chain(*b"-: (),")
            .chain([0x7f, b'\r'])
            .collect();
        for dialog in dialogs {
            for key in &line_keys {
                assert!(
                    dialog.keys.iter().any(|(k, _)| k == key),
                    "{} {}: key {key:#04x} unmeasured",
                    record.release,
                    dialog.dialog
                );
            }
        }
        let complete = |key_effects, head_echo| AgentFacts {
            ready_composer: Measurement::Verified(()),
            echo: Measurement::Verified(()),
            submit_route: Measurement::Verified(()),
            layout: Measurement::Verified(()),
            key_effects,
            input_mode: Measurement::Verified(()),
            release_recogniser: Measurement::Verified(()),
            parser_cost: Measurement::Verified(()),
            head_echo,
            ..record.facts.clone()
        };
        assert_eq!(first_stage_bytes().count(), TOKEN_HEAD_ALPHABET);
        assert!(
            matches!(
                facts_verdict(&complete(
                    Measurement::Verified(dialogs),
                    Measurement::Verified(())
                )),
                Activation::Go { staged: true, .. }
            ),
            "{}",
            record.release
        );
        assert_eq!(
            facts_verdict(&complete(
                Measurement::Verified(dialogs),
                Measurement::Absent
            )),
            Activation::NoGo(NoGo::MissingMeasurement("head_echo")),
            "{}",
            record.release
        );
        // `first_stage_commits` still holds a release whose dialog commits on
        // a token letter.
        let trust: Vec<(u8, KeyEffect)> = dialogs
            .iter()
            .find(|d| d.dialog == "trust")
            .expect("folder trust measured")
            .keys
            .iter()
            .map(|&(k, e)| (k, if k == b'g' { KeyEffect::Commits } else { e }))
            .collect();
        let edited: Vec<DialogKeys<'_>> = dialogs
            .iter()
            .map(|d| {
                if d.dialog == "trust" {
                    DialogKeys {
                        dialog: "trust",
                        keys: &trust,
                    }
                } else {
                    *d
                }
            })
            .collect();
        assert_eq!(
            facts_verdict(&complete(
                Measurement::Verified(&edited),
                Measurement::Verified(())
            )),
            Activation::NoGo(NoGo::FirstStageCommits {
                dialog: "trust".into(),
                key: b'g'
            }),
            "{}",
            record.release
        );
    }
}

/// The bytes the token head can contain: two parentheses and ten letters
/// (issue #2956 took Codex's default approval keys out).
const TOKEN_HEAD_ALPHABET: usize = 12;

/// Scenario: Replay the staged composer series recorded on Codex 0.164.0 and 0.160.0 at 24 × 80 through the frame builder the transaction reads. On every trial the screen after the head's one write shows only the placeholder or a prefix of the head until the composer holds exactly the eight-character head with the cursor after it, and no dialog; after the rest's write it shows only prefixes of the line until it holds exactly the whole line; after the Enter a frame shows the line as a user message with the composer no longer holding it. On every head-only trial the composer holds exactly the head, and after the eight deletes it shows the placeholder again.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_the_staged_head_reads_through_the_profile() {
    use dot_agent_deck::doorbell_screen::{TOKEN_HEAD_CHARS, frame};
    for (stem, release) in [
        ("codex-inbox/r5wake/codex-0.164.0-staged-24x80", "0.164.0"),
        ("codex-inbox/r5wake/codex-0.160.0-staged-24x80", "0.160.0"),
    ] {
        let trace = fixture(stem);
        assert_eq!(
            latched(&trace),
            (AgentType::Codex, Version::parse(release).unwrap())
        );
        let trials: Vec<&String> = trace
            .lines
            .iter()
            .filter(|l| l.chars().count() > TOKEN_HEAD_CHARS)
            .collect();
        let heads: Vec<&String> = trace
            .lines
            .iter()
            .filter(|l| l.chars().count() == TOKEN_HEAD_CHARS)
            .collect();
        assert_eq!((trials.len(), heads.len()), (10, 3), "{stem}");
        let read = |grid: &Grid, line: &str| frame(&CODEX_PROFILE, grid, 1, true, Some(line));
        for (i, line) in trials.iter().enumerate() {
            let n = i + 1;
            let head = &line[..TOKEN_HEAD_CHARS];
            let typed_head = trace.points[&format!("mark:trial-{n}")];
            let typed_rest = trace.points[&format!("mark:rest-{n}")];
            let arriving = trace.reads_between(typed_head, typed_rest);
            for grid in &arriving {
                let f = read(grid, line);
                assert!(f.dialog.is_none(), "{stem} trial {n}: a dialog");
                if let Some(c) = &f.composer {
                    assert!(
                        c.placeholder || head.starts_with(c.text.as_str()),
                        "{stem} trial {n}: {:?} before the head's echo",
                        c.text
                    );
                }
            }
            let echoed = read(&trace.grid_upto(typed_rest), line);
            assert!(
                echoed.holds_exactly(head),
                "{stem} trial {n}: the head's echo {echoed:?}"
            );
            for grid in trace.reads_between(typed_rest, trace.points[&format!("typed-{n:02}")]) {
                if let Some(c) = &read(&grid, line).composer {
                    assert!(
                        line.starts_with(c.text.as_str()),
                        "{stem} trial {n}: {:?} before the line's echo",
                        c.text
                    );
                }
            }
            assert!(
                read(&trace.grid(&format!("typed-{n:02}")), line).holds_exactly(line),
                "{stem} trial {n}: the line's echo"
            );
            let submitted = trace
                .reads_between(
                    trace.points[&format!("mark:cr-{n}")],
                    trace.points[&format!("after-{n:02}")],
                )
                .iter()
                .map(|grid| read(grid, line))
                .any(|f| f.user_cells == vec![line.to_string()] && !f.holds_exactly(line));
            assert!(submitted, "{stem} trial {n}: the line as a user message");
        }
        for (i, head) in heads.iter().enumerate() {
            let n = i + 1;
            let before = read(
                &trace.grid_upto(trace.points[&format!("mark:deletes-{n}")]),
                head,
            );
            assert!(before.holds_exactly(head), "{stem} delete {n}: {before:?}");
            let after = read(&trace.grid(&format!("deleted-{n:02}")), head);
            assert!(after.empty_and_ready(), "{stem} delete {n}: {after:?}");
            assert!(
                after.composer.as_ref().is_some_and(|c| c.placeholder),
                "{stem} delete {n}: the placeholder"
            );
        }
    }
}

/// Scenario: Replay recorded Claude Code 2.1.310 and 2.1.312 composers in indexed and truecolor modes, the Claude Code 2.1.318 composer in indexed mode, and the Codex composer, through the frame builder and transaction without a prompt hook. The empty composer admits one line and one Enter, the typed line is held exactly, and its transcript echo confirms Submitted; dirty screens carry no composer or dialog. Both Claude truecolor captures wrap the user message onto a shaded continuation row.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_the_transaction_reads_real_frames_through_the_profile() {
    use dot_agent_deck::doorbell_screen::frame;
    use dot_agent_deck::doorbell_txn::Outcome;
    let mut failures = Vec::new();
    for (stem, profile) in [
        (
            "claude-inbox/r5wake/claude-2.1.310-composer-24x80",
            &CLAUDE_PROFILE,
        ),
        (
            "claude-inbox/r5wake/claude-2.1.312-composer-24x80",
            &CLAUDE_PROFILE,
        ),
        (
            "claude-inbox/r5wake/claude-2.1.318-composer-24x80",
            &CLAUDE_PROFILE,
        ),
        (
            "claude-inbox/r5wake/claude-2.1.310-truecolor-composer-24x80",
            &CLAUDE_PROFILE,
        ),
        (
            "claude-inbox/r5wake/claude-2.1.312-truecolor-composer-24x80",
            &CLAUDE_PROFILE,
        ),
        (
            "codex-inbox/r5wake/codex-0.164.0-composer-24x80",
            &CODEX_PROFILE,
        ),
    ] {
        // The captures used the alphabet of their day, which held letters the
        // deck no longer types (PRD #2905, issue #2956), and the transaction
        // draws its token from today's.
        let trace = fixture(stem).with_tokens_of_today();
        let trial = 1;
        let line = &trace.lines[trial - 1];
        let typed_point = format!("typed-{trial:02}");
        let empty = frame(profile, &trace.grid("empty"), 3, true, Some(line));
        assert!(empty.empty_and_ready(), "{stem}: empty");
        assert_eq!(empty.epoch, 3);
        assert!(empty.user_cells.is_empty());
        let typed = frame(profile, &trace.grid(&typed_point), 3, true, Some(line));
        assert!(typed.holds_exactly(line), "{stem}: typed {typed:?}");
        assert!(!typed.empty_and_ready());
        assert!(
            typed.user_cells.is_empty(),
            "{stem}: the composer is no user cell"
        );
        let after = trace.reads_between(
            trace.points[format!("mark:cr-{trial}").as_str()],
            trace.points[format!("after-{trial:02}").as_str()],
        );
        // These measurements deliberately block the prompt hook, which later
        // restores the draft. Replay through the first empty post-Enter frame
        // and hold it: the transient transcript must suffice without that hook.
        let echo_end = after
            .iter()
            .position(|grid| frame(profile, grid, 1, true, Some(line)).empty_and_ready())
            .expect("an empty composer after Enter");
        let outcome = replay_trial(&trace, trial, profile, &after[..=echo_end]);
        eprintln!("{stem}: no-hook transaction = {outcome:?}");
        if outcome != Outcome::Submitted {
            failures.push(format!("{stem}: expected Submitted, got {outcome:?}"));
        }
        let submitted = after
            .iter()
            .map(|grid| frame(profile, grid, 3, true, Some(line)))
            .find(|f| f.user_cells == vec![line.clone()]);
        if let Some(submitted) = submitted {
            assert!(!submitted.holds_exactly(line));
        } else {
            failures.push(format!("{stem}: no frame shows the line as a user message"));
        }
        let dirty = frame(profile, &trace.grid(&typed_point), 4, false, Some(line));
        assert!(!dirty.clean);
        assert!(dirty.composer.is_none() && dirty.dialog.is_none());
        assert!(
            dirty.text.contains("dot-agent-deck: message"),
            "text is still read"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Drive the production transaction with captured frames and a clock advanced
/// to its wakeups. No hook evidence is fabricated; the writer records exactly
/// the line and Enter, and the profile must supply the submit evidence.
fn replay_transaction(
    trace: &Trace,
    profile: &ScreenProfile,
    after: &[Grid],
) -> dot_agent_deck::doorbell_txn::Outcome {
    replay_trial(trace, 1, profile, after)
}

/// [`replay_transaction`] for the recording's `trial` (from 1): its line and
/// its typed frame.
fn replay_trial(
    trace: &Trace,
    trial: usize,
    profile: &ScreenProfile,
    after: &[Grid],
) -> dot_agent_deck::doorbell_txn::Outcome {
    use dot_agent_deck::doorbell_screen::frame;
    use dot_agent_deck::doorbell_txn::{
        Action, Admission, AttemptCounter, AttemptRing, Caps, Event, Job, LatchCell, Seam,
        SeamRead, TOKEN_ALPHABET, admit,
    };
    use dot_agent_deck::inbox::MessageId;
    use std::collections::VecDeque;
    use std::time::Instant;

    struct At(SeamRead);
    impl Seam for At {
        fn read(&mut self) -> Option<SeamRead> {
            Some(self.0.clone())
        }
    }
    let line = &trace.lines[trial - 1];
    let id = MessageId::parse(
        line.split("message ")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap(),
    )
    .unwrap();
    let empty = frame(profile, &trace.grid("empty"), 1, true, Some(line));
    let typed = frame(
        profile,
        &trace.grid(&format!("typed-{trial:02}")),
        1,
        true,
        Some(line),
    );
    let admission = Admission {
        activation: Ok(()),
        mode: Ok(()),
        paste_mode: true,
        ledger_idle: true,
        watermark: 0,
        job_mark: 0,
        frame: empty.clone(),
        nudge_in_flight: false,
        redraw_waiting: false,
        settling: false,
        submit_route: true,
        still_admitted: true,
        // The command word the recorded agent was shown: the measurements
        // predate issue #1730, so their line names a bare `dot-agent-deck`.
        command: line
            .split_once(dot_agent_deck::doorbell::LINE_WAITING)
            .and_then(|(_, rest)| rest.strip_suffix(dot_agent_deck::doorbell::LINE_FETCH))
            .expect("the recorded line names a command word")
            .to_string(),
    };
    let cell = LatchCell::default();
    let counter = AttemptCounter::default();
    let ring = AttemptRing::default();
    let mut draws = line.as_bytes()[1..7]
        .iter()
        .map(|letter| TOKEN_ALPHABET.iter().position(|b| b == letter).unwrap() as u8)
        .cycle();
    let start = Instant::now();
    let mut txn = admit(
        &admission,
        &counter,
        &ring,
        &cell,
        || draws.next().unwrap(),
        &id,
        Caps {
            delete_key: false,
            placeholder: false,
            hook_route: false,
            transcript_route: true,
            staged_head: None,
        },
        start,
    )
    .unwrap();
    assert_eq!(txn.line(), line);
    let mut seam = At(SeamRead {
        watermark: 0,
        job_mark: 0,
        frame: empty,
        mode: Ok(()),
        paste_mode: true,
        open: true,
    });
    let mut actions = txn.start(&mut seam, start);
    let mut events = VecDeque::new();
    let mut writes = Vec::new();
    let mut now = start;
    for _ in 0..1000 {
        let mut wake = None;
        for action in actions {
            match action {
                Action::Enqueue(job, claim) => {
                    assert!(claim.start());
                    let accepted = match &job {
                        Job::Line(_) | Job::Paste(_) => job.bytes().len(),
                        Job::Cr => 1,
                        Job::Deletes(_) | Job::Clears(_) => {
                            panic!("unexpected cleanup write: {job:?}")
                        }
                    };
                    events.push_back(Event::JobStarted);
                    events.push_back(Event::JobEnded { accepted, ok: true });
                    if matches!(job, Job::Line(_)) {
                        events.push_back(Event::Frame(typed.clone()));
                    } else {
                        events.extend(
                            after.iter().map(|grid| {
                                Event::Frame(frame(profile, grid, 1, true, Some(line)))
                            }),
                        );
                    }
                    writes.push(job);
                }
                Action::WakeAt(next) => wake = Some(next),
                Action::Release(outcome) => {
                    assert_eq!(writes, vec![Job::Line(line.clone()), Job::Cr]);
                    return outcome;
                }
                Action::Reproject => {}
            }
        }
        let event = events.pop_front().unwrap_or_else(|| {
            now = wake.unwrap_or(txn.deadline());
            Event::Tick
        });
        if let Event::Frame(view) = &event {
            seam.0.frame = view.clone();
        }
        actions = txn.on(event, &mut seam, now);
    }
    panic!("transaction did not release");
}

/// Scenario: Replay each release's captured truecolor user echo with its background changed to indexed 237 as a positive control, then replay near-miss RGB backgrounds, assistant quotes, partial lines, a missing user marker, and a composer still holding the line. On the unchanged RGB background, an assistant quote, a user marker displaced to column 1, and a tool-output block containing the exact line supply no submit evidence with an empty composer. The still-held composer refuses a submit even when the indexed control supplies a recognised transcript row, and mutating only a continuation row also refuses the echo.
#[spec("inbox/doorbell/047")]
#[test]
fn doorbell_047_claude_truecolor_transcript_controls() {
    use dot_agent_deck::doorbell_screen::frame;
    use dot_agent_deck::doorbell_txn::{Cause, Outcome};
    use vt100::Color;

    for release in ["2.1.310", "2.1.312"] {
        let trace = fixture(&format!(
            "claude-inbox/r5wake/claude-{release}-truecolor-composer-24x80"
        ));
        let line = &trace.lines[0];
        let echo = trace
            .reads_between(trace.points["mark:cr-1"], trace.points["after-01"])
            .into_iter()
            .find(|grid| {
                grid.cells
                    .iter()
                    .any(|row| row[0].text == "❯" && row[0].bg == Color::Rgb(55, 55, 55))
            })
            .expect("captured RGB user row");
        let user_row = echo
            .cells
            .iter()
            .position(|row| row[0].text == "❯" && row[0].bg == Color::Rgb(55, 55, 55))
            .unwrap();
        assert_eq!(echo.cells[user_row + 1][0].bg, Color::Rgb(55, 55, 55));
        assert!(frame(&CLAUDE_PROFILE, &echo, 1, true, Some(line)).empty_and_ready());

        let recolor = |grid: &mut Grid, color| {
            for row in &mut grid.cells[user_row..=user_row + 1] {
                for cell in row {
                    if cell.bg == Color::Rgb(55, 55, 55) {
                        cell.bg = color;
                    }
                }
            }
        };
        let mut indexed = echo.clone();
        recolor(&mut indexed, Color::Idx(237));
        assert_eq!(
            replay_transaction(&trace, &CLAUDE_PROFILE, std::slice::from_ref(&indexed)),
            Outcome::Submitted,
            "{release}: indexed-237 control"
        );
        eprintln!("{release}: indexed-237 control = Submitted");
        let mut negatives = Vec::new();
        for color in [
            Color::Rgb(55, 55, 56),
            Color::Rgb(56, 55, 55),
            Color::Rgb(55, 56, 55),
            Color::Rgb(0, 0, 0),
            Color::Rgb(255, 255, 255),
        ] {
            let mut other = echo.clone();
            recolor(&mut other, color);
            negatives.push((format!("other background {color:?}"), other));
        }
        let mut quote = echo.clone();
        recolor(&mut quote, Color::Default);
        quote.cells[user_row][0].text = "●".into();
        negatives.push(("assistant quote".into(), quote));

        // Synthetic controls derived from each measured truecolor echo:
        // retain its exact line, shaded continuation, geometry and empty
        // composer; change only the two-cell prefix. These are not captured
        // assistant/tool responses: their prefixes model those output blocks.
        assert_eq!(echo.cells[user_row][1].text, " ");
        for (name, prefix) in [
            ("RGB assistant quote", ["●", " "]),
            ("RGB user marker displaced to column 1", [" ", "❯"]),
            ("RGB tool-output block", ["⎿", " "]),
        ] {
            let mut control = echo.clone();
            for (cell, text) in control.cells[user_row].iter_mut().zip(prefix) {
                cell.text = text.into();
            }
            assert_eq!(control.cells[user_row][0].bg, Color::Rgb(55, 55, 55));
            assert_eq!(control.cells[user_row][2..], echo.cells[user_row][2..]);
            assert_eq!(control.cells[user_row + 1], echo.cells[user_row + 1]);
            assert!(frame(&CLAUDE_PROFILE, &control, 1, true, Some(line)).empty_and_ready());
            negatives.push((name.into(), control));
        }

        let mut partial = echo.clone();
        let last = partial.cells[user_row + 1]
            .iter_mut()
            .rfind(|cell| !cell.text.trim().is_empty())
            .unwrap();
        assert_eq!(last.text, "h");
        last.text = " ".into();
        negatives.push(("partial line".into(), partial));

        let mut no_marker = echo.clone();
        no_marker.cells[user_row][0].text = " ".into();
        negatives.push(("RGB row without the marker".into(), no_marker));

        let mut continuation = echo.clone();
        for cell in &mut continuation.cells[user_row + 1] {
            cell.bg = Color::Rgb(55, 55, 56);
        }
        negatives.push(("wrong continuation background".into(), continuation));

        // The indexed variant makes this refusal load-bearing before the RGB
        // recogniser lands: it already supplies recognised transcript evidence.
        for (name, mut held) in [("RGB", echo.clone()), ("indexed", indexed)] {
            let typed = trace.grid("typed-01");
            for row in user_row + 2..held.rows as usize {
                held.cells[row] = typed.cells[row].clone();
                held.wrapped[row] = typed.wrapped[row];
            }
            held.cursor = typed.cursor;
            assert!(frame(&CLAUDE_PROFILE, &held, 1, true, Some(line)).holds_exactly(line));
            negatives.push((format!("{name} composer still holds the line"), held));
        }
        for (name, grid) in negatives {
            let outcome = replay_transaction(&trace, &CLAUDE_PROFILE, &[grid]);
            let expected = if name.contains("composer still holds") {
                Outcome::Unresolved(Cause::WithdrawalRefused)
            } else {
                Outcome::Unresolved(Cause::NoSubmitEvidence)
            };
            assert_eq!(outcome, expected, "{release}: {name}");
            eprintln!("{release}: {name} = {outcome:?}");
        }
    }
}

/// Scenario: Replay what two Codex 0.179.0 panes drew on a fully loaded Windows machine after the deck typed its notice, each read at the time it arrived. In the first the line shows over 26 seconds, stalling for up to 4.4 seconds part-way; in the second the token head shows after two seconds, the box unreadable just before. The deck types the head, then the rest once the head shows, and presses Enter once and only after the whole line shows; it deletes nothing and does not give up.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_recorded_late_codex_echo_is_waited_for() {
    use dot_agent_deck::doorbell_screen::frame;
    use dot_agent_deck::doorbell_txn::{
        Action, Admission, AttemptCounter, AttemptRing, Caps, Event, Frame, Job, LatchCell, Seam,
        SeamRead, TOKEN_ALPHABET, admit,
    };
    use std::time::{Duration, Instant};

    struct At(Frame);
    impl Seam for At {
        fn read(&mut self) -> Option<SeamRead> {
            Some(SeamRead {
                watermark: 0,
                job_mark: 0,
                frame: self.0.clone(),
                mode: Ok(()),
                paste_mode: true,
                open: true,
            })
        }
    }
    for (stem, whole) in [("line", true), ("head", false)] {
        let name = format!("codex-inbox/conpty/late-echo/{stem}");
        let trace = fixture(&name).with_tokens_of_today();
        let index: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("tests/fixtures/{name}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        let (bytes, line) = (&trace.bytes, trace.lines[0].as_str());
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            0,
        );
        // Each read: when it arrived, in ms from the ring's admission (what
        // came before it is negative), and its length.
        let mut reads = index["read_ms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|at| at.as_i64().unwrap())
            .zip(trace.read_lens.iter().copied());
        let mut next = reads.next();
        let mut at = 0;
        let mut show = |ms: i64| {
            while let Some((when, len)) = next
                && when <= ms
            {
                parser.process(&bytes[at..at + len]);
                at += len;
                next = reads.next();
            }
            let grid = Grid::of(parser.screen(), at as u64);
            (
                frame(&CODEX_PROFILE, &grid, 1, true, Some(line)),
                next.is_none(),
            )
        };
        let mut seam = At(show(0).0);
        let admission = Admission {
            activation: Ok(()),
            mode: Ok(()),
            paste_mode: true,
            ledger_idle: true,
            watermark: 0,
            job_mark: 0,
            frame: seam.0.clone(),
            nudge_in_flight: false,
            redraw_waiting: false,
            settling: false,
            submit_route: true,
            still_admitted: true,
            command: line
                .split_once(dot_agent_deck::doorbell::LINE_WAITING)
                .and_then(|(_, rest)| rest.strip_suffix(dot_agent_deck::doorbell::LINE_FETCH))
                .unwrap()
                .to_string(),
        };
        let id = line.split(' ').nth(3).unwrap();
        let (cell, counter, ring) = (
            LatchCell::default(),
            AttemptCounter::default(),
            AttemptRing::default(),
        );
        let mut draws = line.as_bytes()[1..7]
            .iter()
            .map(|letter| TOKEN_ALPHABET.iter().position(|b| b == letter).unwrap() as u8);
        let start = Instant::now();
        let mut txn = admit(
            &admission,
            &counter,
            &ring,
            &cell,
            || draws.next().unwrap(),
            &dot_agent_deck::inbox::MessageId::parse(id).unwrap(),
            Caps {
                delete_key: true,
                placeholder: true,
                hook_route: false,
                transcript_route: true,
                staged_head: Some(8),
            },
            start,
        )
        .expect("the recorded box was empty and ready");
        assert_eq!(txn.line(), line);
        let mut jobs = Vec::new();
        let mut actions = txn.start(&mut seam, start);
        let mut ms = 0;
        loop {
            let mut queued = None;
            for action in actions {
                match action {
                    Action::Enqueue(job, claim) => {
                        assert!(claim.start());
                        queued = Some(job);
                    }
                    Action::Release(outcome) => {
                        panic!("{stem}: gave up after {ms} ms: {outcome:?}, {jobs:?}")
                    }
                    _ => {}
                }
            }
            let now = start + Duration::from_millis(ms);
            if let Some(job) = queued {
                let accepted = match &job {
                    Job::Line(_) | Job::Paste(_) => job.bytes().len(),
                    _ => 1,
                };
                jobs.push(job);
                if jobs.len() == if whole { 3 } else { 2 } {
                    break;
                }
                txn.on(Event::JobStarted, &mut seam, now);
                actions = txn.on(Event::JobEnded { accepted, ok: true }, &mut seam, now);
                continue;
            }
            ms += 10;
            let (shown, over) = show(ms as i64);
            assert!(
                !over || ms < 60_000,
                "{stem}: nothing more was typed: {jobs:?}"
            );
            seam.0 = shown.clone();
            let now = start + Duration::from_millis(ms);
            actions = txn.on(Event::Frame(shown), &mut seam, now);
        }
        let mut expected = vec![
            Job::Line(line[..8].to_string()),
            Job::Paste(line[8..].to_string()),
        ];
        if whole {
            expected.push(Job::Cr);
            assert!(show(ms as i64).0.holds_exactly(line));
            assert!(ms > 26_000, "{ms}");
        }
        assert_eq!(jobs, expected, "{stem}");
    }
}

/// Scenario: Replay the recorded starts of three Codex releases. The deck reads Codex as still starting from its first ready screen until its model line shows, and again while its footer says that it keeps an Enter until it has started; once it has started, and after a turn, it does not.
#[spec("inbox/doorbell/042")]
#[test]
fn doorbell_042_a_starting_codex_is_told_from_a_started_one() {
    for (stem, keeps) in [
        ("codex-inbox/r5wake/codex-0.164.0-composer-24x80", true),
        ("codex-inbox/r5wake/codex-0.160.0-staged-24x80", false),
        ("codex-inbox/nudged/codex-0.178.0-nudged-46x117", false),
    ] {
        let trace = fixture(stem);
        let (mut early, mut kept, mut started) = (0, 0, 0);
        let mut end = 0;
        for len in &trace.read_lens {
            end += len;
            let grid = trace.grid_upto(end);
            let frame =
                dot_agent_deck::doorbell_screen::frame(&CODEX_PROFILE, &grid, 0, true, None);
            if frame.text.contains("Waiting for startup") {
                kept += 1;
                assert!(frame.starting, "{stem} at {end}:\n{}", frame.text);
            } else if frame.empty_and_ready() {
                let model = frame.text.to_lowercase().contains("gpt-");
                assert_eq!(frame.starting, !model, "{stem} at {end}:\n{}", frame.text);
                if model {
                    started += 1;
                } else {
                    early += 1;
                }
            }
        }
        assert!(early > 0 && started > 0, "{stem}: {early} {started}");
        assert_eq!(kept > 0, keeps, "{stem}");
    }
}

/// The pastes recorded into Codex 0.180.0's input box at `size`: each one's
/// name, its text and the screen it left, each read from an empty box.
fn recorded_pastes(size: &str) -> Vec<(String, String, Grid)> {
    let stem = format!("codex-inbox/release-0.180.0/codex-0.180.0-pasted-{size}");
    let trace = fixture(&stem);
    let index = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{stem}.json"));
    let index: serde_json::Value = serde_json::from_slice(&std::fs::read(index).unwrap()).unwrap();
    index["texts"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, text)| {
            let grid = trace.grid_upto(trace.points[name]);
            (name.clone(), text.as_str().unwrap().to_string(), grid)
        })
        .collect()
}

/// Scenario: Replay what Codex 0.180.0 drew for 50 pasted texts (line breaks, blank lines, wrapped lines, wide characters, numbered lists, pastes of over 1000 characters) and read its box against each text. Each box reads as exactly its own text and as no other recorded one, except a box Codex scrolled, a shell command and a character that takes no cell, which never read as exact.
#[spec("fleet-view/typed/034")]
#[test]
fn typed_034_a_pasted_text_is_read_exactly_from_codexs_box() {
    let mut wrong = Vec::new();
    for size in ["40x100", "24x80", "40x100-ruled", "24x80-ruled"] {
        let pastes = recorded_pastes(size);
        for (name, text, grid) in &pastes {
            let want = match name.as_str() {
                // Scrolled, or a character of several with no cell of their own.
                "tall" | "zwj" => PastedText::Unreadable,
                // `!` starts a shell command: Codex draws another box.
                "bang" => PastedText::Other,
                // It ends in a blank, which only the cursor shows and which a
                // press never pastes.
                "wrapind" => PastedText::Other,
                _ => PastedText::Exact,
            };
            let read = codex_box_against(grid, text.trim_end());
            if read != want {
                let rows: Vec<_> = (0..grid.rows).map(|r| grid.text_from(r, 0)).collect();
                wrong.push(format!(
                    "{size} {name}: {read:?} for {want:?}, cursor {:?}\n{}",
                    grid.cursor,
                    rows[rows.len() - 8..].join("\n")
                ));
            }
            for (other, foreign, _) in &pastes {
                // Two long pastes of one length look the same.
                let same_length =
                    foreign.chars().count() == text.chars().count() && text.chars().count() > 1000;
                if other != name && !same_length {
                    assert_ne!(
                        codex_box_against(grid, foreign),
                        PastedText::Exact,
                        "{size}: the box of {name} read as {other}"
                    );
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Scenario: Read a Codex box that shows a pasted text changed a little: another line break, a line more after a blank one, a word more or less, the cursor elsewhere, a second long paste, a dim placeholder. None reads as the pasted text.
#[spec("fleet-view/typed/034")]
#[test]
fn typed_034_a_box_that_holds_anything_else_is_not_the_pasted_text() {
    let read = |rows: &[&str], cursor: (u16, u16), text: &str| {
        let mut bytes = String::from("\x1b[2J");
        for (i, row) in rows.iter().enumerate() {
            let glyph = if i == 0 { "\x1b[1m›\x1b[0m " } else { "  " };
            bytes += &format!("\x1b[{};1H{glyph}{row}", i + 5);
        }
        bytes += &format!("\x1b[{};1H  gpt-test low · ~/work", rows.len() + 6);
        bytes += &format!("\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1);
        codex_box_against(&Grid::parse(bytes.as_bytes(), 24, 80), text)
    };
    use PastedText::{Exact, Other};
    assert_eq!(read(&["Merge PR 1"], (4, 12), "Merge PR 1"), Exact);
    assert_eq!(read(&["Merge", "PR 1"], (5, 6), "Merge\nPR 1"), Exact);
    for (rows, cursor, text) in [
        (&["Merge", "PR 1"][..], (5, 6), "Merge PR 1"),
        (&["Merge PR 1"], (4, 12), "Merge\nPR 1"),
        (&["Merge PR 1", "", "and PR 2"], (6, 10), "Merge PR 1"),
        (&["Merge PR 1", "", "and PR 2"], (4, 12), "Merge PR 1"),
        (&["Merge PR 1 and PR 2"], (4, 21), "Merge PR 1"),
        (&["Merge PR"], (4, 10), "Merge PR 1"),
        (&["Merge PR 1"], (4, 2), "Merge PR 1"),
        (&["my draft Merge PR 1"], (4, 21), "Merge PR 1"),
        (
            &["\x1b[2mAsk Codex to do anything\x1b[0m"],
            (4, 2),
            "Ask Codex to do anything",
        ),
    ] {
        assert_eq!(read(rows, cursor, text), Other, "{rows:?} for {text:?}");
    }
    let long = "x".repeat(1203);
    let shown = "[Pasted Content 1203 chars]";
    assert_eq!(read(&[shown], (4, 29), &long), Exact);
    assert_eq!(read(&[shown], (4, 29), &"x".repeat(1204)), Other);
    for more in [" #2", shown, "!"] {
        let row = format!("{shown}{more}");
        let end = 2 + row.chars().count() as u16;
        assert_eq!(read(&[&row], (4, end), &long), Other, "{row}");
    }
}

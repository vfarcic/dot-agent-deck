//! `inbox/doorbell/036`: Claude Code's notice above the main composer, told
//! from a suggestion list by its measured shape (`src/doorbell_screen.rs`).
//! Every near-miss is derived from a real recorded frame, changing the notice
//! row and, for the preceding-row controls, rows immediately above it.
use std::path::PathBuf;

use dot_agent_deck::doorbell_screen::{CLAUDE_PROFILE, Grid, GridCell};
use spec::spec;

/// The grid of the recorded `stem` at its named `point`. The menu captures
/// have no resize, so the prefix parses at the recorded size.
fn frame(stem: &str, point: &str) -> Grid {
    recorded_frame(stem, |index| {
        index["points"][point].as_u64().unwrap() as usize
    })
}

fn recorded_frame(stem: &str, offset: impl FnOnce(&serde_json::Value) -> usize) -> Grid {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-inbox/r5wake");
    let bytes = std::fs::read(base.join(format!("{stem}.bin"))).expect("fixture bytes");
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(base.join(format!("{stem}.json"))).expect("index"))
            .expect("index json");
    assert!(
        index["edges"].as_array().unwrap().is_empty(),
        "{stem} resizes"
    );
    let upto = offset(&index);
    Grid::parse(
        &bytes[..upto],
        index["rows"].as_u64().unwrap() as u16,
        index["cols"].as_u64().unwrap() as u16,
    )
}

/// The row of the main composer's upper rule.
fn upper_rule(grid: &Grid) -> u16 {
    (1..grid.rows)
        .rev()
        .find(|&r| {
            grid.cell(r, 0).is_some_and(|c| c.text == "❯")
                && grid.cells[r as usize - 1].iter().all(|c| c.text == "─")
        })
        .expect("a main composer")
        - 1
}

fn blank() -> GridCell {
    GridCell {
        text: String::new(),
        bold: false,
        dim: false,
        inverse: false,
        fg: vt100::Color::Default,
        bg: vt100::Color::Default,
    }
}

/// Row `row` cleared, then `text` drawn from column `start` in `style`.
fn draw(grid: &mut Grid, row: u16, start: usize, text: &str, style: &GridCell) {
    let cols = usize::from(grid.cols);
    let cells = &mut grid.cells[row as usize];
    *cells = vec![blank(); cols];
    for (i, ch) in text.chars().enumerate() {
        cells[start + i] = GridCell {
            text: if ch == ' ' {
                String::new()
            } else {
                ch.to_string()
            },
            ..style.clone()
        };
    }
}

/// The column that ends `text` two cells short of the right edge.
fn right_aligned(grid: &Grid, text: &str) -> usize {
    usize::from(grid.cols) - 2 - text.chars().count()
}

/// Scenario: Take both recorded Claude releases' 24×80 and 40×120 composers and redraw the notice row and preceding rows into suggestion-list near-misses, including changed dim and inverse cells; every near-miss is refused. The unchanged notices, a uniformly dim notice, a blank row and a single run starting right of the list indent stay ready. The genuine right-half effort notice stays ready with its recorded working-spinner row above it at right insets zero, one and two, while a uniformly inverse notice is refused.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_notice_is_told_from_a_list_by_its_shape() {
    let mut wrong = Vec::new();
    for release in ["2.1.310", "2.1.312"] {
        for size in ["24x80", "40x120"] {
            let stem = format!("claude-{release}-menus-{size}");
            let real = frame(&stem, "transcript-quotation");
            let upper = upper_rule(&real);
            let notice_row = upper - 1;
            let row = &real.cells[notice_row as usize];
            let first = row.iter().position(|c| !c.blank()).unwrap();
            let last = row.iter().rposition(|c| !c.blank()).unwrap();
            assert!(
                first < usize::from(real.cols / 2) && last + 3 == usize::from(real.cols),
                "{stem}: the recorded notice starts left of the midpoint and ends two cells short"
            );
            let notice: String = row[first..=last].iter().map(GridCell::shown).collect();
            let style = row[first].clone();
            let mut other = style.clone();
            other.fg = vt100::Color::Idx(160);
            // The slash list's own rows at this size, as Claude Code drew them.
            let slash = frame(&stem, "slash");
            let slash_upper = upper_rule(&slash);
            let list_rows: Vec<_> = (slash_upper - 3..slash_upper)
                .map(|r| slash.cells[r as usize].clone())
                .collect();

            let mut cases: Vec<(&str, bool, Grid)> = Vec::new();
            cases.push(("the recorded notice", true, real.clone()));
            let mut g = real.clone();
            g.cells[notice_row as usize] = vec![blank(); usize::from(g.cols)];
            cases.push(("a blank row", true, g));

            let mut g = real.clone();
            draw(&mut g, notice_row, first + 1, &notice, &style);
            cases.push(("the notice one cell further right", false, g));
            let mut g = real.clone();
            draw(&mut g, notice_row, first - 1, &notice, &style);
            cases.push(("the notice one cell further left", false, g));

            let entry = "/advisor                        Let Claude consult a stronger model";
            let mut g = real.clone();
            let at = right_aligned(&g, entry);
            draw(&mut g, notice_row, at, entry, &style);
            cases.push(("a right-aligned row with a column gap", false, g));

            let long_entry = format!("+ {}", "a".repeat(usize::from(real.cols) - 2 - 4 - 2));
            let mut g = real.clone();
            draw(&mut g, notice_row, 4, &long_entry, &style);
            cases.push((
                "a file entry at the list indent ending at the inset",
                false,
                g,
            ));

            let continuation = "w".repeat(usize::from(real.cols) - 2 - 36);
            let mut g = real.clone();
            draw(&mut g, notice_row, 36, &continuation, &style);
            g.cells[notice_row as usize - 1] = list_rows[1].clone();
            cases.push((
                "a wrapped description ending at the inset under its entry",
                false,
                g,
            ));

            let mut g = real.clone();
            draw(&mut g, notice_row, first, &notice, &style);
            g.cells[notice_row as usize][last].fg = other.fg;
            cases.push(("the notice with a second colour", false, g));
            let mut g = real.clone();
            draw(&mut g, notice_row, first, &notice, &style);
            g.cells[notice_row as usize][first].bold = !style.bold;
            cases.push(("the notice with a bold character", false, g));
            let mut g = real.clone();
            g.cells[notice_row as usize][first].dim = !style.dim;
            cases.push(("the notice with a changed dim character", false, g));
            let mut g = real.clone();
            g.cells[notice_row as usize][first].inverse = true;
            cases.push(("the notice with an inverse character", false, g));
            let mut g = real.clone();
            for cell in &mut g.cells[notice_row as usize][first..=last] {
                cell.dim = true;
            }
            cases.push(("the uniformly dim notice", true, g));
            let mut g = real.clone();
            for cell in &mut g.cells[notice_row as usize][first..=last] {
                cell.inverse = true;
            }
            cases.push(("the uniformly inverse notice", false, g));
            let mut g = real.clone();
            draw(&mut g, notice_row, first, &notice, &style);
            g.cells[notice_row as usize][first].bg = vt100::Color::Idx(237);
            cases.push(("the notice with a background", false, g));

            let mut g = real.clone();
            for (i, list_row) in list_rows.iter().enumerate() {
                g.cells[notice_row as usize - 3 + i] = list_row.clone();
            }
            cases.push(("the notice with list rows above it", false, g));

            let mut g = real.clone();
            g.cells[notice_row as usize - 1] = real.cells[notice_row as usize].clone();
            g.cells[notice_row as usize] = list_rows[2].clone();
            cases.push(("a list row under the notice", false, g));

            let mut g = real.clone();
            g.cells[notice_row as usize] = list_rows[2].clone();
            cases.push(("the slash list's last row", false, g));

            // The indent boundary: one column right of where a list entry
            // can start, the same run is a notice.
            let mut g = real.clone();
            let run = "a".repeat(usize::from(real.cols) - 2 - 5);
            draw(&mut g, notice_row, 5, &run, &style);
            cases.push(("a notice starting right of the list indent", true, g));

            // The effort notice on the empty composer starts in the right
            // half; a list-shaped row there is refused too.
            let empty = frame(&stem, "empty");
            let effort_row = upper_rule(&empty) - 1;
            let row = &empty.cells[effort_row as usize];
            let effort_first = row.iter().position(|c| !c.blank()).unwrap();
            assert!(effort_first >= usize::from(empty.cols / 2), "{stem}");
            let effort: String = row[effort_first..]
                .iter()
                .map(GridCell::shown)
                .collect::<String>()
                .trim_end()
                .to_string();
            let effort_style = row[effort_first].clone();
            // Recorded read boundaries with the working spinner immediately
            // above the effort notice, before the quotation's reply arrives.
            let working_read = match (release, size) {
                ("2.1.310", "24x80") | ("2.1.312", "40x120") => 24,
                _ => 23,
            };
            let working = recorded_frame(&stem, |index| {
                index["read_lens"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .take(working_read)
                    .map(|len| len.as_u64().unwrap() as usize)
                    .sum()
            });
            let spinner_row = upper_rule(&working) - 2;
            assert!(
                working
                    .text_from(spinner_row, 0)
                    .contains("running UserPromptSubmit hook"),
                "{stem}: read {working_read} must contain the recorded working spinner"
            );
            cases.push(("the effort notice", true, empty.clone()));
            for inset in [0, 1, 2] {
                let mut g = empty.clone();
                let start = usize::from(g.cols) - inset - effort.chars().count();
                assert!(start >= usize::from(g.cols / 2), "{stem}");
                draw(&mut g, effort_row, start, &effort, &effort_style);
                g.cells[effort_row as usize - 1] = working.cells[spinner_row as usize].clone();
                cases.push((
                    match inset {
                        0 => {
                            "the right-half effort notice at inset zero with its working spinner above"
                        }
                        1 => "the right-half effort notice at inset one with its working spinner above",
                        _ => "the right-half effort notice at inset two with its working spinner above",
                    },
                    true,
                    g,
                ));
            }
            let mut g = empty.clone();
            let short_entry = "/add-dir    Add a directory";
            let at = right_aligned(&g, short_entry);
            draw(&mut g, effort_row, at, short_entry, &effort_style);
            cases.push(("a right-half row with a column gap", false, g));
            let mut g = empty.clone();
            g.cells[effort_row as usize][effort_first].fg = other.fg;
            cases.push(("the effort notice with a second colour", false, g));
            let mut g = empty.clone();
            let split = effort.replacen(' ', "  ", 1);
            let at = right_aligned(&g, &split);
            draw(&mut g, effort_row, at, &split, &effort_style);
            cases.push(("the effort notice with a column gap", false, g));

            for (name, expected, grid) in cases {
                let ready = (CLAUDE_PROFILE.ready)(&grid);
                let empty_and_ready = CLAUDE_PROFILE.empty_and_ready(&grid);
                eprintln!("Claude {release} {size} {name}: ready={ready}, expected {expected}");
                if ready != expected || empty_and_ready != expected {
                    wrong.push(format!(
                        "Claude {release} {size} {name}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}\n{}",
                        (0..grid.rows)
                            .map(|r| grid.text_from(r, 0))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the notice must be told from a list by its shape:\n{}",
        wrong.join("\n\n")
    );
}

/// Scenario: Take both recorded Claude releases' 24×80 and 40×120 composers and draw, on the row right above the composer's frame, the notice Claude Code shows after Esc interrupts a turn (`∷ Interrupted · What should Claude do instead?`), one run in one style starting at column 0 with a blank row above it: the empty composer reads ready, so the doorbell can wake an agent stopped with Esc. The same notice with a list row above it, starting at a list's indent, in two colours, or with a column gap is refused (issue #2385).
#[spec("inbox/doorbell/067")]
#[test]
fn doorbell_067_the_interrupt_notice_leaves_the_composer_ready() {
    const INTERRUPTED: &str = "∷ Interrupted · What should Claude do instead?";
    let mut wrong = Vec::new();
    for release in ["2.1.310", "2.1.312"] {
        for size in ["24x80", "40x120"] {
            let stem = format!("claude-{release}-menus-{size}");
            let real = frame(&stem, "transcript-quotation");
            let notice_row = upper_rule(&real) - 1;
            assert_eq!(
                real.row_extent(notice_row - 1),
                0,
                "{stem}: the row above the notice is blank"
            );
            let row = &real.cells[notice_row as usize];
            let first = row.iter().position(|c| !c.blank()).unwrap();
            let style = row[first].clone();
            let mut other = style.clone();
            other.fg = vt100::Color::Idx(208);
            let slash = frame(&stem, "slash");
            let slash_upper = upper_rule(&slash);
            let list_row = slash.cells[slash_upper as usize - 1].clone();

            let mut cases: Vec<(&str, bool, Grid)> = Vec::new();
            let mut g = real.clone();
            draw(&mut g, notice_row, 0, INTERRUPTED, &style);
            cases.push(("the interrupt notice at column 0", true, g));

            let mut g = real.clone();
            draw(&mut g, notice_row, 0, INTERRUPTED, &style);
            g.cells[notice_row as usize - 1] = list_row.clone();
            cases.push(("the interrupt notice under a list row", false, g));

            for start in [1, 2, 4] {
                let mut g = real.clone();
                draw(&mut g, notice_row, start, INTERRUPTED, &style);
                cases.push((
                    match start {
                        1 => "the interrupt notice at column 1",
                        2 => "the interrupt notice at the selected entry's indent",
                        _ => "the interrupt notice at the list indent",
                    },
                    false,
                    g,
                ));
            }

            let mut g = real.clone();
            draw(&mut g, notice_row, 0, INTERRUPTED, &style);
            g.cells[notice_row as usize][0].fg = other.fg;
            cases.push(("the interrupt notice in two colours", false, g));

            let mut g = real.clone();
            draw(
                &mut g,
                notice_row,
                0,
                &INTERRUPTED.replacen(' ', "  ", 1),
                &style,
            );
            cases.push(("the interrupt notice with a column gap", false, g));

            for (name, expected, grid) in cases {
                let ready = (CLAUDE_PROFILE.ready)(&grid);
                let empty_and_ready = CLAUDE_PROFILE.empty_and_ready(&grid);
                if ready != expected || empty_and_ready != expected {
                    wrong.push(format!(
                        "Claude {release} {size} {name}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}\n{}",
                        (0..grid.rows)
                            .map(|r| grid.text_from(r, 0))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the interrupt notice must leave the composer ready, and only in its shape:\n{}",
        wrong.join("\n\n")
    );
}

/// Scenario: Take both recorded Claude releases' 24×80 and 40×120 composers and draw Claude Code's running-turn line (`✻ Cogitating… (esc to interrupt)`) on the row right above the composer's frame: the screen reads as a turn still running, so a ring past the busy bound waits, and so it does with a task list between that line and the composer. The recorded screen without it, the words in an agent's reply without the parentheses, and the line drawn in the transcript above a blank row or near the top do not (issue #2385). Claude Code 2.1.358's spinner line without the words and its footer with them read as running too, and the line a finished turn leaves does not (issue #2985).
#[spec("inbox/doorbell/067")]
#[test]
fn doorbell_067_a_running_turns_hint_holds_the_ring_past_the_busy_bound() {
    use dot_agent_deck::doorbell_screen::turn_running;
    const RUNNING: &str = "✻ Cogitating… (esc to interrupt)";
    for release in ["2.1.310", "2.1.312"] {
        for size in ["24x80", "40x120"] {
            let stem = format!("claude-{release}-menus-{size}");
            let real = frame(&stem, "transcript-quotation");
            assert!(
                !turn_running(&CLAUDE_PROFILE, &real),
                "{stem}: the recorded idle screen"
            );
            let hint_row = upper_rule(&real) - 1;
            let style = blank();
            let mut g = real.clone();
            draw(&mut g, hint_row, 0, RUNNING, &style);
            assert!(
                turn_running(&CLAUDE_PROFILE, &g),
                "{stem}: the hint above the composer"
            );
            let mut g = real.clone();
            draw(&mut g, hint_row - 3, 0, RUNNING, &style);
            draw(&mut g, hint_row - 2, 2, "⎿ ☐ Run the tests", &style);
            draw(&mut g, hint_row - 1, 4, "☐ Open the PR", &style);
            assert!(
                turn_running(&CLAUDE_PROFILE, &g),
                "{stem}: the hint above a task list over the composer"
            );
            let mut g = real.clone();
            draw(
                &mut g,
                hint_row,
                0,
                "● Press esc to interrupt a turn.",
                &style,
            );
            assert!(
                !turn_running(&CLAUDE_PROFILE, &g),
                "{stem}: the words in the agent's own reply, not in parentheses"
            );
            assert_eq!(real.row_extent(hint_row - 1), 0, "{stem}: a blank row");
            let mut g = real.clone();
            draw(&mut g, hint_row - 2, 0, RUNNING, &style);
            assert!(
                !turn_running(&CLAUDE_PROFILE, &g),
                "{stem}: the hint in the transcript, above a blank row"
            );
            let mut g = real.clone();
            draw(&mut g, 1, 0, RUNNING, &style);
            assert!(
                !turn_running(&CLAUDE_PROFILE, &g),
                "{stem}: the same words high in the transcript"
            );
            // Issue #2985: Claude Code 2.1.358's spinner line names no key,
            // and its footer does, under the composer.
            for (row, text, runs) in [
                (hint_row, "✢ Moonwalking…", true),
                (hint_row, "* Running the tests… (1s · ↓ 64 tokens)", true),
                (hint_row, "✻ Crunched for 3s · done 12:07 AM", false),
                (hint_row, "● Let me see… (a moment)", false),
                (real.rows - 1, "  ⏸ manual mode on · esc to interrupt", true),
            ] {
                let mut g = real.clone();
                draw(&mut g, row, 0, text, &style);
                assert_eq!(turn_running(&CLAUDE_PROFILE, &g), runs, "{stem}: {text}");
            }
        }
    }
}

/// `/buddy` as Claude Code 2.1.353 draws it above the box for its first
/// seconds, a colour for each letter (recorded at 145 columns, 2026-12-19).
const BUDDY: [(char, [u8; 3]); 6] = [
    ('/', [255, 107, 128]),
    ('b', [215, 119, 87]),
    ('u', [255, 193, 7]),
    ('d', [78, 186, 101]),
    ('d', [177, 185, 249]),
    ('y', [175, 135, 255]),
];

/// The tip Claude Code 2.1.353 keeps above the box of an idle agent: its
/// words in grey, the command it names in lavender (recorded with
/// [`BUDDY`]). The command's word is another of the same length.
const IDLE_TIP: [(&str, [u8; 3]); 2] = [
    ("talk with Claude out loud · ", [168, 168, 168]),
    ("/speak live", [177, 185, 249]),
];

/// `cells` drawn on `row` of `grid` from column `start`, the row cleared.
fn draw_coloured(grid: &mut Grid, row: u16, start: usize, cells: &[(char, [u8; 3])]) {
    let text: String = cells.iter().map(|(ch, _)| *ch).collect();
    draw(grid, row, start, &text, &blank());
    for (i, (_, [r, g, b])) in cells.iter().enumerate() {
        grid.cells[row as usize][start + i].fg = vt100::Color::Rgb(*r, *g, *b);
    }
}

/// Scenario: Take four recorded Claude releases' empty boxes and draw above them the two coloured notices Claude Code 2.1.353 shows there, its start-up `/buddy` hint and the tip an idle agent keeps: the box reads empty and ready under each. With the user's text in the box it never reads empty, whichever notice is above it, and a notice with a list row above it, a column gap, a background, or a bold or inverse letter, or drawn at a list's indent, is still refused.
#[spec("inbox/doorbell/068")]
#[test]
fn doorbell_068_a_coloured_notice_leaves_an_empty_box_empty_and_no_other() {
    let buddy = BUDDY.to_vec();
    let tip: Vec<(char, [u8; 3])> = IDLE_TIP
        .iter()
        .flat_map(|(text, colour)| text.chars().map(|ch| (ch, *colour)))
        .collect();
    let mut wrong = Vec::new();
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        // At 80 columns the tip would start left of the midpoint, and it was
        // not recorded there.
        for (size, notices) in [
            ("24x80", vec![("the /buddy hint", &buddy)]),
            (
                "40x120",
                vec![("the /buddy hint", &buddy), ("the idle tip", &tip)],
            ),
            (
                "50x200",
                vec![("the /buddy hint", &buddy), ("the idle tip", &tip)],
            ),
        ] {
            let stem = format!("claude-{release}-menus-{size}");
            let empty = frame(&stem, "empty");
            let slash = frame(&stem, "slash");
            let list_row = slash.cells[upper_rule(&slash) as usize - 1].clone();
            let upper = upper_rule(&empty);
            let (notice_row, box_row) = (upper - 1, upper + 1);
            assert_eq!(empty.row_extent(notice_row - 1), 0, "{stem}: a blank row");
            for (name, cells) in notices {
                let start = usize::from(empty.cols) - 2 - cells.len();
                let mut shown = empty.clone();
                draw_coloured(&mut shown, notice_row, start, cells);
                let mut check = |case: &str, expected: bool, grid: &Grid| {
                    let read = CLAUDE_PROFILE.empty_and_ready(grid);
                    if read != expected {
                        wrong.push(format!(
                            "Claude {release} {size} {name}{case}: reads empty={read}, expected {expected}"
                        ));
                    }
                };
                check(" over an empty box", true, &shown);

                for text in ["x", "the user is still writing this", "/buddy"] {
                    let mut g = shown.clone();
                    let width = usize::from(g.cols);
                    for cell in &mut g.cells[box_row as usize][2..width] {
                        *cell = blank();
                    }
                    for (i, ch) in text.chars().enumerate() {
                        if ch != ' ' {
                            g.cells[box_row as usize][2 + i].text = ch.to_string();
                        }
                    }
                    g.cursor = (box_row, 2 + text.len() as u16);
                    let read = (CLAUDE_PROFILE.composer)(&g).expect("the main composer");
                    assert_eq!(read.text, text, "{stem} {name}: the box's own text");
                    check(&format!(" over the user's {text:?}"), false, &g);
                }

                let mut g = shown.clone();
                g.cells[notice_row as usize - 1] = list_row.clone();
                check(" under a list row", false, &g);
                let mut g = empty.clone();
                draw_coloured(&mut g, notice_row, 4, cells);
                check(" at the list indent", false, &g);
                let mut g = empty.clone();
                let mut gapped = cells.clone();
                let at = cells.len() - 4;
                gapped.splice(at..at, [(' ', [0; 3]), (' ', [0; 3])]);
                draw_coloured(&mut g, notice_row, start - 2, &gapped);
                check(" with a column gap", false, &g);
                for (case, change) in [
                    (
                        " with a background",
                        (|c: &mut GridCell| c.bg = vt100::Color::Idx(237)) as fn(&mut GridCell),
                    ),
                    (" with a bold letter", |c| c.bold = true),
                    (" with an inverse letter", |c| c.inverse = true),
                ] {
                    let mut g = shown.clone();
                    change(&mut g.cells[notice_row as usize][start + 1]);
                    check(case, false, &g);
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a coloured notice must leave an empty box empty, and only an empty one:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Take four recorded Claude releases' empty boxes at 120 and 200 columns and draw above them notices whose colour changes at another place than where a command begins, or that stand elsewhere than the recorded ones: a word that isn't a command in a second colour, the colour changing back after the command, a lone or numbered slash, one of two words coloured per letter, and the notice one cell off the edge or one long word starting in the left half. Each is refused, and the recorded tip with another command is accepted, also right under the transcript's last line.
#[spec("inbox/doorbell/068")]
#[test]
fn doorbell_068_a_notice_changes_colour_only_where_a_command_begins() {
    const GREY: [u8; 3] = [168, 168, 168];
    const LAVENDER: [u8; 3] = [177, 185, 249];
    let runs = |parts: &[(&str, [u8; 3])]| -> Vec<(char, [u8; 3])> {
        parts
            .iter()
            .flat_map(|(text, colour)| text.chars().map(|ch| (ch, *colour)))
            .collect()
    };
    let recorded = runs(&[("plan first · ", GREY), ("/plan", LAVENDER)]);
    let shapes = [
        ("a command", true, recorded.clone()),
        (
            "a second colour on an ordinary word",
            false,
            runs(&[("talk with Claude ", GREY), ("out loud", LAVENDER)]),
        ),
        (
            "a second colour inside the command",
            false,
            runs(&[("try /pl", GREY), ("an", LAVENDER)]),
        ),
        (
            "the colour changing back after the command",
            false,
            runs(&[("try ", GREY), ("/plan", LAVENDER), (" first", GREY)]),
        ),
        (
            "a slash inside a word",
            false,
            runs(&[("src", GREY), ("/plan", LAVENDER)]),
        ),
        (
            "a lone slash",
            false,
            runs(&[("type ", GREY), ("/ now", LAVENDER)]),
        ),
        (
            "a slash before a number",
            false,
            runs(&[("3 ", GREY), ("/4", LAVENDER)]),
        ),
        (
            "a command coloured per letter among other words",
            false,
            runs(&[
                ("try ", GREY),
                ("/", LAVENDER),
                ("b", GREY),
                ("u", LAVENDER),
            ]),
        ),
    ];
    let mut wrong = Vec::new();
    for release in ["2.1.310", "2.1.312", "2.1.317", "2.1.318"] {
        for size in ["40x120", "50x200"] {
            let stem = format!("claude-{release}-menus-{size}");
            let empty = frame(&stem, "empty");
            let notice_row = upper_rule(&empty) - 1;
            let edge = usize::from(empty.cols) - 2;
            let mut check = |case: &str, expected: bool, grid: &Grid| {
                let read = CLAUDE_PROFILE.empty_and_ready(grid);
                if read != expected {
                    wrong.push(format!(
                        "Claude {release} {size} {case}: reads empty={read}, expected {expected}"
                    ));
                }
            };
            for (case, expected, cells) in &shapes {
                let mut g = empty.clone();
                draw_coloured(&mut g, notice_row, edge - cells.len(), cells);
                check(case, *expected, &g);
            }
            for (case, start) in [
                (
                    "one cell short of the notice's column",
                    edge - recorded.len() - 1,
                ),
                (
                    "one cell past the notice's column",
                    edge - recorded.len() + 1,
                ),
            ] {
                let mut g = empty.clone();
                draw_coloured(&mut g, notice_row, start, &recorded);
                check(case, false, &g);
            }
            let long = "w".repeat(usize::from(empty.cols) / 2);
            let left = runs(&[(&long, GREY), (" ", GREY), ("/plan", LAVENDER)]);
            let mut g = empty.clone();
            draw_coloured(&mut g, notice_row, edge - left.len(), &left);
            check("starting in the left half", false, &g);
            // Once the transcript fills the screen its last line stands there
            // (`doorbell_069_the_recorded_idle_tip_…`).
            let mut g = empty.clone();
            draw_coloured(&mut g, notice_row, edge - recorded.len(), &recorded);
            draw(&mut g, notice_row - 1, 0, "● Done.", &blank());
            check("right under the transcript's last line", true, &g);
        }
    }
    assert!(
        wrong.is_empty(),
        "a coloured notice is told by where its colour changes and where it stands:\n{}",
        wrong.join("\n")
    );
}

/// The recorded launches of Claude Code 2.1.353 whose idle tip was drawn
/// (`tests/fixtures/claude-inbox/idle-notices/`), and the widths each was
/// resized to with the tip over its empty box. They were also recorded at 60
/// columns, under the profile's `min_cols`, where no box is read as empty.
const IDLE_TIPS: [(&str, &[u16]); 3] = [
    ("claude-2.1.353-idle-tip-24x80", &[]),
    (
        "claude-2.1.353-idle-tip-30x100",
        &[80, 81, 82, 100, 120, 145],
    ),
    (
        "claude-2.1.353-idle-tip-40x120",
        &[80, 81, 82, 100, 120, 145],
    ),
];

/// A recorded launch: its bytes and its index.
struct IdleTip {
    stem: &'static str,
    bytes: Vec<u8>,
    index: serde_json::Value,
}

impl IdleTip {
    fn read(stem: &'static str) -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/claude-inbox/idle-notices");
        Self {
            stem,
            bytes: std::fs::read(base.join(format!("{stem}.bin"))).expect("fixture bytes"),
            index: serde_json::from_slice(
                &std::fs::read(base.join(format!("{stem}.json"))).expect("index"),
            )
            .expect("index json"),
        }
    }

    /// The screen at `point`, each resize applied at its place.
    fn at(&self, point: &str) -> Grid {
        let size =
            |v: &serde_json::Value| std::num::NonZeroU16::new(v.as_u64().unwrap() as u16).unwrap();
        let end = self.index["points"][point]
            .as_u64()
            .unwrap_or_else(|| panic!("{}: no point {point}", self.stem))
            as usize;
        let mut parser =
            vt100::Parser::new(size(&self.index["rows"]), size(&self.index["cols"]), 0);
        let mut from = 0;
        for edge in self.index["edges"].as_array().unwrap() {
            let at = edge["off"].as_u64().unwrap() as usize;
            if at >= end {
                break;
            }
            parser.process(&self.bytes[from..at]);
            parser
                .screen_mut()
                .set_size(size(&edge["rows"]), size(&edge["cols"]));
            from = at;
        }
        parser.process(&self.bytes[from..end]);
        Grid::of(parser.screen(), end as u64)
    }
}

/// Scenario: Replay three real launches of Claude Code 2.1.353, idle after one answer that filled the screen, at 80 to 145 columns. Under the tip it draws above its empty box the box reads empty, whether the tip starts left or right of the middle and whether the transcript's last line or a blank row is above it. With a letter in the box, or with the slash list open, it never reads empty.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_the_recorded_idle_tip_leaves_an_empty_box_empty_at_every_width() {
    let mut wrong = Vec::new();
    for (stem, widths) in IDLE_TIPS {
        let launch = IdleTip::read(stem);
        let mut check = |case: String, expected: bool, grid: &Grid| {
            let read = CLAUDE_PROFILE.empty_and_ready(grid);
            if read != expected {
                wrong.push(format!(
                    "{stem} {case}: reads empty={read}, expected {expected}"
                ));
            }
        };
        let mut tips = vec!["idle-00".to_string()];
        for width in widths {
            tips.push(format!("tip-{width}"));
            tips.push(format!("after-{width}"));
        }
        for point in tips {
            let grid = launch.at(&point);
            let notice_row = upper_rule(&grid) - 1;
            let row = &grid.cells[notice_row as usize];
            let first = row.iter().position(|c| !c.blank()).expect("the tip");
            assert!(
                grid.text_from(notice_row, 0)
                    .contains("talk with Claude out loud")
                    && row.iter().rposition(|c| !c.blank()) == Some(usize::from(grid.cols) - 3),
                "{stem} {point}: the recorded tip ends two cells short of the edge"
            );
            assert_eq!(
                (CLAUDE_PROFILE.composer)(&grid)
                    .expect("the main composer")
                    .text,
                "",
                "{stem} {point}: nothing is in the box"
            );
            check(
                format!("{point}, the tip from column {first} of {}", grid.cols),
                true,
                &grid,
            );
            let mut g = grid.clone();
            g.cells[notice_row as usize - 1] = vec![blank(); usize::from(g.cols)];
            check(format!("{point}, a blank row above the tip"), true, &g);

            // What must stay refused, from the same screen.
            let mut g = grid.clone();
            g.cells[notice_row as usize].remove(first - 1);
            g.cells[notice_row as usize].push(blank());
            check(format!("{point}, the tip one cell further left"), false, &g);
            let mut g = grid.clone();
            let second = row[first + 1..]
                .iter()
                .position(|c| !c.blank() && c.fg != row[first].fg)
                .expect("the command's colour")
                + first
                + 1;
            g.cells[notice_row as usize][second - 6].fg = row[second].fg;
            check(
                format!("{point}, a second colour on an ordinary word"),
                false,
                &g,
            );
            for (case, change) in [
                (
                    "a background",
                    (|c: &mut GridCell| c.bg = vt100::Color::Idx(237)) as fn(&mut GridCell),
                ),
                ("an inverse letter", |c| c.inverse = true),
                ("a bold letter", |c| c.bold = true),
            ] {
                let mut g = grid.clone();
                change(&mut g.cells[notice_row as usize][first]);
                check(format!("{point}, the tip with {case}"), false, &g);
            }
            // The transcript's own text there, a command in a second colour,
            // starts at its indent and ends where it ends.
            let mut g = grid.clone();
            let said: Vec<GridCell> = row[first..].to_vec();
            g.cells[notice_row as usize] = vec![blank(); usize::from(g.cols)];
            g.cells[notice_row as usize][2..2 + said.len()].clone_from_slice(&said);
            check(
                format!("{point}, the same words at the transcript's indent"),
                false,
                &g,
            );
        }
        let shown: &[u16] = if widths.is_empty() { &[80] } else { widths };
        for width in shown {
            let grid = launch.at(&format!("draft-{width}"));
            assert_eq!(
                (CLAUDE_PROFILE.composer)(&grid)
                    .expect("the main composer")
                    .text,
                "x",
                "{stem} draft-{width}: the user's letter is in the box"
            );
            check(
                format!("draft-{width}, a letter under the tip"),
                false,
                &grid,
            );
            let tip = launch.at(&if widths.is_empty() {
                "idle-00".to_string()
            } else {
                format!("tip-{width}")
            });
            let notice_row = usize::from(upper_rule(&tip)) - 1;
            for list in ["list", "rows"] {
                let grid = launch.at(&format!("{list}-{width}"));
                check(format!("{list}-{width}, the slash list"), false, &grid);
                // The list's own last rows above the tip.
                let under = usize::from(upper_rule(&grid));
                let mut g = tip.clone();
                g.cells[notice_row - 1] = grid.cells[under - 1].clone();
                check(
                    format!("tip-{width} right under the last row of {list}-{width}"),
                    false,
                    &g,
                );
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the tip of an idle Claude Code must leave its empty box empty, and only then:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Replay the recorded launches with the whole slash list open at 80 and 81 columns, where the list's last row is the rest of a description, in one colour in the right half as a notice is. The screen never reads ready, so the deck sends no check while the list is open, also with that entry selected.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_the_end_of_an_open_list_is_not_a_notice() {
    let mut wrong = Vec::new();
    for (stem, width) in [
        ("claude-2.1.353-idle-tip-24x80", 80),
        ("claude-2.1.353-idle-tip-30x100", 80),
        ("claude-2.1.353-idle-tip-30x100", 81),
        ("claude-2.1.353-idle-tip-40x120", 80),
        ("claude-2.1.353-idle-tip-40x120", 81),
    ] {
        let point = format!("rows-{width}");
        let grid = IdleTip::read(stem).at(&point);
        let end = usize::from(upper_rule(&grid)) - 1;
        let first = grid.cells[end].iter().position(|c| !c.blank()).unwrap();
        assert!(
            first >= width / 2 && grid.text_from(end as u16 - 1, 0).starts_with("    /"),
            "{stem} {point}: the list ends in the rest of a description in the right half"
        );
        // Moving the selection to the entry draws `❯ ` before its name.
        let mut selected = grid.clone();
        selected.cells[end - 1][2].text = "❯".into();
        for (case, grid) in [("as recorded", grid), ("its entry selected", selected)] {
            if (CLAUDE_PROFILE.ready)(&grid) {
                wrong.push(format!("{stem} {point}, {case}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "an open list must not read ready:\n{}",
        wrong.join("\n")
    );
}

/// The recorded starts of Claude Code 2.1.355 that drew two hints above the
/// empty box, `/snow to turn off` over `/buddy`, each with the width it was
/// launched at (`tests/fixtures/claude-inbox/idle-notices/`).
const START_HINTS: [(&str, u16); 3] = [
    ("claude-2.1.355-start-hints-24x80", 80),
    ("claude-2.1.355-start-hints-30x100", 100),
    ("claude-2.1.355-start-hints-40x120", 120),
];

/// Scenario: Replay three real starts of Claude Code 2.1.355, at 80, 100 and 120 columns. Its box is empty and reads empty under the `/buddy` hint, and still does once `/snow to turn off` appears on the row above that hint, also with a snowflake right above the two.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_two_start_hints_leave_an_empty_box_empty() {
    let mut wrong = Vec::new();
    for (stem, _) in START_HINTS {
        let launch = IdleTip::read(stem);
        let both = launch.at("start-01");
        let hint = upper_rule(&both) - 1;
        for (row, text) in [(hint - 1, "/snow to turn off"), (hint, "/buddy")] {
            assert_eq!(
                both.text_from(row, 0).lines().next().unwrap().trim(),
                text,
                "{stem} start-01: the recorded hints stand right above the box"
            );
        }
        // The animation's flakes fall down to the row above the hints: a `*`
        // was recorded there at 80 columns, a few cells right of the middle.
        let mut flake = both.clone();
        draw(
            &mut flake,
            hint - 2,
            usize::from(both.cols) / 2 + 3,
            "*",
            &blank(),
        );
        for (case, grid) in [
            ("start-00, /buddy alone", launch.at("start-00")),
            ("start-01, /snow over /buddy", both),
            ("start-01, a snowflake over the two", flake),
        ] {
            assert!(
                (CLAUDE_PROFILE.composer)(&grid)
                    .expect("the main composer")
                    .text
                    .starts_with("Try \""),
                "{stem} {case}: the box holds only Claude's own suggestion"
            );
            if !CLAUDE_PROFILE.empty_and_ready(&grid) {
                wrong.push(format!("{stem} {case}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "Claude Code's start-up hints must leave its empty box empty; not read empty:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Replay the same three launches with a letter in the box and with the slash list open, filtered to one entry and whole. The box never reads empty, and neither does a start-up screen whose `/buddy` hint stands right under the end of that list, or under a row at the list's own indent.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_a_list_above_the_box_is_no_start_hint() {
    let mut wrong = Vec::new();
    for (stem, width) in START_HINTS {
        let launch = IdleTip::read(stem);
        let both = launch.at("start-01");
        let hint = usize::from(upper_rule(&both)) - 1;
        let mut cases = vec![(
            format!("draft-{width}, a letter in the box"),
            launch.at(&format!("draft-{width}")),
        )];
        for list in ["list", "rows"] {
            let point = format!("{list}-{width}");
            let grid = launch.at(&point);
            // The list's last two rows: at 80 columns the whole list ends in
            // the rest of a description, and the row above has its name.
            let end = usize::from(upper_rule(&grid));
            assert!(
                (end - 2..end).any(|r| {
                    let text = grid.text_from(r as u16, 0);
                    text.starts_with("    /") || text.starts_with("  ❯ /")
                }),
                "{stem} {point}: the slash list stands right above the box"
            );
            let mut under = both.clone();
            under.cells[hint - 2..hint].clone_from_slice(&grid.cells[end - 2..end]);
            cases.push((format!("{point}, the slash list"), grid));
            cases.push((format!("start-01, /buddy right under {point}"), under));
        }
        let mut indented = both.clone();
        draw(
            &mut indented,
            hint as u16 - 1,
            4,
            "/snow to turn off",
            &blank(),
        );
        cases.push(("start-01, /snow at the list's indent".into(), indented));
        for (case, grid) in cases {
            if CLAUDE_PROFILE.empty_and_ready(&grid) {
                wrong.push(format!("{stem} {case}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "text in the box or a list above it must not read as an empty box; read empty:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Replay the three 2.1.355 starts with their two hints, and draw a slash-list entry (`/deep-research` at the list's indent) on the row above `/snow to turn off`, as if that row were the rest of the entry's description. The box does not read empty; with only a snowflake there, of any shape the recordings show (`*`, `✻`, `⠂`, `⠈`, `⠐`, `⠁`), it does; with another shape (`✦`) or a letter there it does not.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_a_hint_under_a_list_entry_is_no_start_hint() {
    let mut wrong = Vec::new();
    for (stem, _) in START_HINTS {
        let both = IdleTip::read(stem).at("start-01");
        let over = upper_rule(&both) - 3;
        let flake = usize::from(both.cols) / 2 + 3;
        for (text, column, expected) in [
            ("/deep-research", 4, false),
            ("*", flake, true),
            ("✻", flake, true),
            ("⠂", flake, true),
            ("⠈ ✻", flake, true),
            ("⠐", flake, true),
            ("⠁", flake, true),
            ("✦", flake, false),
            ("x", flake, false),
        ] {
            let mut grid = both.clone();
            draw(&mut grid, over, column, text, &blank());
            let read = CLAUDE_PROFILE.empty_and_ready(&grid);
            if read != expected {
                wrong.push(format!(
                    "{stem} with {text:?} above the hints: reads empty={read}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: Replay the three 2.1.355 starts with their two hints and redraw `/snow to turn off` three ways a start-up hint is not drawn: one cell further right, with its last word in a second colour, and lengthened so that it starts left of the middle. The box does not read empty under any of them.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_a_near_miss_of_the_second_hint_is_no_start_hint() {
    let mut wrong = Vec::new();
    for (stem, _) in START_HINTS {
        let both = IdleTip::read(stem).at("start-01");
        let row = upper_rule(&both) - 2;
        let cols = usize::from(both.cols);
        let hint = "/snow to turn off";
        let at = cols - 2 - hint.chars().count();
        let mut shifted = both.clone();
        draw(&mut shifted, row, at + 1, hint, &blank());
        let mut coloured = both.clone();
        draw(&mut coloured, row, at, hint, &blank());
        for cell in &mut coloured.cells[usize::from(row)][at + 14..at + 17] {
            cell.fg = vt100::Color::Rgb(255, 107, 128);
        }
        let mut long = hint.to_string();
        while long.chars().count() < cols / 2 {
            long.push_str(" now");
        }
        let mut left = both.clone();
        draw(
            &mut left,
            row,
            cols - 2 - long.chars().count(),
            &long,
            &blank(),
        );
        for (case, grid) in [
            ("one cell further right", shifted),
            ("its last word in a second colour", coloured),
            ("starting left of the middle", left),
        ] {
            if CLAUDE_PROFILE.empty_and_ready(&grid) {
                wrong.push(format!("{stem}, /snow {case}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a row that is not the start-up hint must not let the box read empty:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Take the long one-colour notices recorded at 80 and 120 columns, which start in the left half, and draw above them the transcript's last line from column 0, as a conversation that fills the screen does. The empty box reads empty. With an entry of the recorded slash list above, or text at the transcript's indent, it doesn't.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_long_notice_stands_under_a_full_screens_last_line() {
    let mut wrong = Vec::new();
    for release in ["2.1.310", "2.1.312"] {
        for size in ["24x80", "40x120"] {
            let stem = format!("claude-{release}-menus-{size}");
            let real = frame(&stem, "transcript-quotation");
            let over = upper_rule(&real) - 2;
            let slash = frame(&stem, "slash");
            let list = upper_rule(&slash);
            let mut cases = vec![];
            for (text, start, expected) in [
                ("✻ Worked for 3s · done 5:12 AM", 0, true),
                ("the last line of an answer", 2, false),
            ] {
                let mut g = real.clone();
                draw(&mut g, over, start, text, &blank());
                cases.push((text.to_string(), expected, g));
            }
            for row in list - 3..list {
                let mut g = real.clone();
                g.cells[usize::from(over)] = slash.cells[usize::from(row)].clone();
                cases.push((format!("list row {:?}", slash.text_from(row, 0)), false, g));
            }
            for (case, expected, grid) in cases {
                let read = CLAUDE_PROFILE.empty_and_ready(&grid);
                if read != expected {
                    wrong.push(format!(
                        "{stem} under {case}: reads empty={read}, expected {expected}"
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a long notice is told by what stands above it:\n{}",
        wrong.join("\n")
    );
}

/// Scenario: Replay two recorded screens of Claude Code 2.1.353 after its first turn, 81 and 119 columns wide, where it draws a tip in two colours right above its empty input box: both read as ready, so the doorbell wakes the agent, and so does a longer tip that starts left of the middle. Then change the tip's row: one cell further left or right, cut short, with a column gap, with its colour changing elsewhere or twice, with a background, in bold part-way, under a row of a list, or starting where a list starts an entry. Each of those is refused.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_tip_in_two_colours_leaves_the_composer_ready() {
    const TIP: &str = "talk with Claude out loud · /voice call";
    let mut wrong = Vec::new();
    for cols in [81, 119] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "tests/fixtures/claude-inbox/tip/claude-2.1.353-47x{cols}.bin"
        ));
        let real = Grid::parse(&std::fs::read(path).expect("the recording"), 47, cols);
        let tip_row = usize::from(upper_rule(&real)) - 1;
        let row = real.cells[tip_row].clone();
        let first = row.iter().position(|c| !c.blank()).expect("the tip");
        let shown: String = row[first..].iter().map(GridCell::shown).collect();
        assert_eq!(shown.trim_end(), TIP, "{cols} columns");
        assert_eq!(first, right_aligned(&real, TIP), "{cols} columns");
        let command = first + TIP.chars().position(|c| c == '/').unwrap();
        assert_ne!(row[first].fg, row[command].fg, "{cols}: two colours");

        // The row changed by `change`, on the recorded screen.
        let with = |change: &dyn Fn(&mut Vec<GridCell>)| {
            let mut grid = real.clone();
            change(&mut grid.cells[tip_row]);
            grid
        };
        let mut cases: Vec<(&str, bool, Grid)> = vec![
            ("the recorded tip", true, real.clone()),
            (
                "one cell further left",
                false,
                with(&|row| row.rotate_left(1)),
            ),
            (
                "one cell further right",
                false,
                with(&|row| row.rotate_right(1)),
            ),
            (
                "cut short",
                false,
                with(&|row| row.iter_mut().skip(command + 6).for_each(|c| *c = blank())),
            ),
            (
                "a column gap",
                false,
                with(&|row| {
                    row.remove(first - 1);
                    row.insert(command - 1, blank());
                }),
            ),
            (
                "the colour changing inside a word",
                false,
                with(&|row| row[command].fg = row[first].fg),
            ),
            (
                "the colour changing before the separator",
                false,
                with(&|row| row[command - 2].fg = row[command].fg),
            ),
            (
                "a third colour",
                false,
                with(&|row| row[first].fg = vt100::Color::Idx(160)),
            ),
            (
                "a background",
                false,
                with(&|row| row[command].bg = vt100::Color::Idx(237)),
            ),
            (
                "a bold character",
                false,
                with(&|row| row[command].bold = true),
            ),
        ];
        let mut under_a_list = real.clone();
        under_a_list.cells[tip_row - 1][4] = GridCell {
            text: "/".into(),
            ..blank()
        };
        cases.push(("a row above it", false, under_a_list));
        // The tip with more text in front of it, from column `start` on.
        let longer = |start: usize| {
            with(&|row| {
                let letter = GridCell {
                    text: "a".into(),
                    ..row[first].clone()
                };
                row[start..first].fill(letter);
            })
        };
        cases.push(("starting left of the middle", true, longer(5)));
        cases.push(("starting at the list indent", false, longer(4)));

        for (name, expected, grid) in cases {
            let ready = (CLAUDE_PROFILE.ready)(&grid);
            let empty_and_ready = CLAUDE_PROFILE.empty_and_ready(&grid);
            if ready != expected || empty_and_ready != expected {
                wrong.push(format!(
                    "{cols} columns, {name}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}: {:?}",
                    grid.text_from(tip_row as u16, 0)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: Take the recorded screens of Claude Code 2.1.353 at 81 and 119 columns and draw, on the row right above its empty input box, the `/buddy` hint it shows there, each letter in its own colour, ending two cells short of the right edge with a blank row above: the box reads as ready, so the doorbell can check it and wake the agent. The same hint one cell further left or right, with a space inside, with two letters in one colour (one such pair is allowed in the terminal's own sixteen colours, as the dark-ansi theme draws it), with a background, or under a row of a list is refused.
#[spec("inbox/doorbell/036")]
#[test]
fn doorbell_036_a_hint_in_a_colour_per_letter_leaves_the_composer_ready() {
    let mut wrong = Vec::new();
    for cols in [81, 119] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "tests/fixtures/claude-inbox/tip/claude-2.1.353-47x{cols}.bin"
        ));
        let real = Grid::parse(&std::fs::read(path).expect("the recording"), 47, cols);
        let row = usize::from(upper_rule(&real)) - 1;
        assert_eq!(
            real.row_extent(row as u16 - 1),
            0,
            "{cols}: a blank row above"
        );
        // The hint drawn from column `start`, each letter in its colour,
        // with `gap` blank cells after its third letter.
        let hint = |start: usize, gap: usize| {
            let mut grid = real.clone();
            let cells = &mut grid.cells[row];
            *cells = vec![blank(); usize::from(cols)];
            for (i, (letter, [r, g, b])) in BUDDY.iter().enumerate() {
                let at = start + i + if i >= 3 { gap } else { 0 };
                cells[at] = GridCell {
                    text: letter.to_string(),
                    fg: vt100::Color::Rgb(*r, *g, *b),
                    ..blank()
                };
            }
            grid
        };
        let at = usize::from(cols) - 2 - BUDDY.len();
        let recorded = hint(at, 0);
        let mut cases: Vec<(&str, bool, Grid)> = vec![
            ("the hint", true, recorded.clone()),
            ("one cell further left", false, hint(at - 1, 0)),
            ("one cell further right", false, hint(at + 1, 0)),
            ("a space inside", false, hint(at - 1, 1)),
        ];
        let mut same = recorded.clone();
        same.cells[row][at + 4].fg = same.cells[row][at + 3].fg;
        cases.push(("two letters in one colour", false, same));
        // The terminal's own sixteen colours, as 2.1.357's dark-ansi theme
        // draws the hint (recorded 2026-12-24): one pair shares a colour.
        let ansi = |colours: [u8; 6]| {
            let mut grid = recorded.clone();
            for (i, colour) in colours.into_iter().enumerate() {
                grid.cells[row][at + i].fg = vt100::Color::Idx(colour);
            }
            grid
        };
        cases.push(("the dark-ansi hint", true, ansi([9, 9, 11, 10, 12, 13])));
        cases.push((
            "two pairs in one colour",
            false,
            ansi([9, 9, 11, 10, 10, 13]),
        ));
        cases.push(("a typed prefix marked", false, ansi([9, 9, 9, 12, 12, 12])));
        cases.push((
            "a pair in an indexed colour",
            false,
            ansi([99, 99, 11, 10, 12, 13]),
        ));
        let mut background = recorded.clone();
        background.cells[row][at + 2].bg = vt100::Color::Idx(237);
        cases.push(("a background", false, background));
        let mut under_a_list = recorded.clone();
        under_a_list.cells[row - 1][4] = GridCell {
            text: "/".into(),
            ..blank()
        };
        cases.push(("a row above it", false, under_a_list));

        for (name, expected, grid) in cases {
            let ready = (CLAUDE_PROFILE.ready)(&grid);
            let empty_and_ready = CLAUDE_PROFILE.empty_and_ready(&grid);
            if ready != expected || empty_and_ready != expected {
                wrong.push(format!(
                    "{cols} columns, {name}: ready={ready}, empty_and_ready={empty_and_ready}, expected {expected}: {:?}",
                    grid.text_from(row as u16, 0)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

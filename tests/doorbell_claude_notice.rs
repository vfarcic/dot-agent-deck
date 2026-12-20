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

/// Scenario: Take both recorded Claude releases' 24×80 and 40×120 composers and draw Claude Code's running-turn line (`✻ Cogitating… (esc to interrupt)`) on the row right above the composer's frame: the screen reads as a turn still running, so a ring past the busy bound waits, and so it does with a task list between that line and the composer. The recorded screen without it, the words in an agent's reply without the parentheses, and the line drawn in the transcript above a blank row or near the top do not (issue #2385).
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
        }
    }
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

/// The hint Claude Code 2.1.353 draws right above its input box in place of
/// another notice: `/buddy`, each character in its own colour, as a lane-2
/// run of `doorbell_010_live_ctrl_c_during_a_check_leaves_claude_running`
/// recorded it on 2026-12-20 in a 119-column pane.
const BUDDY: [(&str, (u8, u8, u8)); 6] = [
    ("/", (255, 107, 128)),
    ("b", (215, 119, 87)),
    ("u", (255, 193, 7)),
    ("d", (78, 186, 101)),
    ("d", (177, 185, 249)),
    ("y", (175, 135, 255)),
];

/// Scenario: Take the recorded screens of Claude Code 2.1.353 at 81 and 119 columns and draw, on the row right above its empty input box, the `/buddy` hint it shows there, each letter in its own colour, ending two cells short of the right edge with a blank row above: the box reads as ready, so the doorbell can check it and wake the agent. The same hint one cell further left or right, with a space inside, with two letters in one colour, with a background, or under a row of a list is refused.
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
            for (i, (text, (r, g, b))) in BUDDY.iter().enumerate() {
                let at = start + i + if i >= 3 { gap } else { 0 };
                cells[at] = GridCell {
                    text: (*text).into(),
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

//! Issue #2130: Codex's `/cd` and `/worktree` move the directory its session
//! works in without a `chdir`, and Codex then rebuilds its keymap from the new
//! directory's project files. Before the deck's check presses Ctrl+G, it reads
//! the directory Codex's status line shows on the frame the check is admitted
//! on and compares it with the directory the generation was bound in
//! (`src/composer_probe/keymap.rs`'s `codex_session_cwd` and
//! `CodexReads::session`, `src/doorbell_screen.rs`'s `codex_status_line`).
//!
//! The frames are real Codex 0.164.0 output (`tests/fixtures/codex-inbox/
//! release-0.164.0/session-cwd/`, recorded by `tests/support/
//! codex_editor_measure.py`'s `cwd` and `worktree` modes), and 0.178.0 output
//! whose status line wraps (`release-0.178.0/status-line/`, its `title-*`
//! modes); the rest is pure.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

// The Unix-only tests below are the only readers of these.
#[cfg(unix)]
use dot_agent_deck::composer_probe::keymap::{CodexBaseline, CodexReads, CodexSession};
use dot_agent_deck::composer_probe::keymap::{Hold, codex_cwd_display, codex_session_cwd};
#[cfg(unix)]
use dot_agent_deck::doorbell_activation::KeymapSource;
use dot_agent_deck::doorbell_screen::{Grid, codex_status_line};
use spec::spec;

#[allow(clippy::duplicate_mod)] // once per file of a `fast_*` target
#[path = "../src/test_temp.rs"]
mod test_temp;

const FIXTURES: &str = "tests/fixtures/codex-inbox/release-0.164.0/session-cwd";
const WRAPPED: &str = "tests/fixtures/codex-inbox/release-0.178.0/status-line";

/// The recording's sandbox root, which every captured path starts with.
#[cfg(unix)]
fn summary() -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURES)
        .join("summary.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The screen at the end of a fixture's bytes.
fn frame(name: &str, rows: u16, cols: u16) -> Grid {
    frame_in(FIXTURES, name, rows, cols)
}

fn frame_in(dir: &str, name: &str, rows: u16, cols: u16) -> Grid {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir).join(name);
    Grid::parse(&std::fs::read(path).unwrap(), rows, cols)
}

#[cfg(unix)]
fn root(recording: &str) -> PathBuf {
    PathBuf::from(summary()[recording]["root"].as_str().unwrap())
}

/// Scenario: Read Codex 0.164.0's real screens: started in a folder outside its home, after `/cd` into another folder, into a folder under its home, into a long path an 80-column pane cuts short, back to where it started, and after `/worktree`. The deck reads the status line under the input box on each, finds the folder Codex started in on the first and the last `/cd` back, another folder after each move, and holds when the line is cut short.
// Unix only: the frames are Codex recorded on Linux, whose status line names
// a Unix path, and the deck reads that line for one (`codex_session_cwd`
// takes only an item starting with `/` or `~`). Codex on Windows shows a
// Windows path, which no fixture holds.
#[cfg(unix)]
#[spec("inbox/probe/103")]
#[test]
fn probe_103_the_status_line_on_codexs_measured_screens() {
    let cwd_root = root("cwd");
    let home = cwd_root.join("home");
    let work = cwd_root.join("work");
    let cases = [
        (
            "work-24x80-start.bin",
            (24, 80),
            format!("nollm-model default · {}", work.display()),
            Ok(()),
        ),
        (
            "work-24x80-cd-other.bin",
            (24, 80),
            format!("nollm-model default · {}", cwd_root.join("other").display()),
            Err(Hold::Changed),
        ),
        (
            "work-24x80-cd-home-proj.bin",
            (24, 80),
            "nollm-model default · ~/proj".to_string(),
            Err(Hold::Changed),
        ),
        (
            "work-24x80-cd-back.bin",
            (24, 80),
            format!("nollm-model default · {}", work.display()),
            Ok(()),
        ),
        (
            "plain-50x200-start.bin",
            (50, 200),
            "nollm-model default · ~/plain".to_string(),
            Err(Hold::Changed),
        ),
    ];
    for (name, (rows, cols), line, outcome) in cases {
        let grid = frame(name, rows, cols);
        let read = codex_status_line(&grid);
        assert_eq!(read.as_deref(), Some(line.as_str()), "{name}");
        assert_eq!(
            codex_session_cwd(read.as_deref(), &work, Some(&home), false),
            outcome,
            "{name}, bound in work"
        );
    }
    // The launch that started in `~/plain` reads as its own folder.
    let plain = frame("plain-50x200-start.bin", 50, 200);
    assert_eq!(
        codex_session_cwd(
            codex_status_line(&plain).as_deref(),
            &home.join("plain"),
            Some(&home),
            false
        ),
        Ok(()),
        "~/plain, bound in ~/plain"
    );
    // With no HOME the deck can't tell which folder `~` is.
    assert_eq!(
        codex_session_cwd(
            codex_status_line(&plain).as_deref(),
            &home.join("plain"),
            None,
            false
        ),
        Err(Hold::Footer),
        "~/plain with no HOME"
    );

    // An 80-column pane cuts the long path short: held, not latched.
    let long = frame("work-24x80-cd-long.bin", 24, 80);
    let read = codex_status_line(&long).expect("the long path's line");
    assert!(read.ends_with('…'), "{read}");
    assert_eq!(
        codex_session_cwd(Some(&read), &work, Some(&home), false),
        Err(Hold::Footer)
    );

    // `/worktree`, continuing the conversation in the new checkout.
    let wt_root = root("worktree");
    let wt = frame("worktree-50x200.bin", 50, 200);
    let read = codex_status_line(&wt).expect("the worktree's line");
    assert!(
        read.starts_with("nollm-model default · ~/.codex/worktrees/"),
        "{read}"
    );
    assert_eq!(
        codex_session_cwd(
            Some(&read),
            &wt_root.join("work"),
            Some(&wt_root.join("home")),
            false
        ),
        Err(Hold::Changed)
    );
}

/// Scenario: Read Codex 0.178.0's real screens after a long first prompt became the session's title and wrapped its status line onto a second row: broken inside the title, right before and right after the ` · ` that follows the folder, inside a title of Japanese and emoji, and the screen a live run was refused on. The deck finds the folder Codex started in on each; after `/cd` it finds the move on the same wrapped line, and in a pane so narrow that the folder itself breaks across rows it holds.
// Unix only, as the measured-screens test above.
#[cfg(unix)]
#[spec("inbox/probe/103")]
#[test]
fn probe_103_a_status_line_wrapped_by_the_sessions_title_still_names_the_folder() {
    let summary: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(WRAPPED)
                .join("summary.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let read = |launch: &str, name: &str, siblings: bool| {
        let launch = &summary["launches"][launch];
        let size = |i: usize| launch["size"][i].as_u64().unwrap() as u16;
        let grid = frame_in(WRAPPED, name, size(0), size(1));
        codex_session_cwd(
            codex_status_line(&grid).as_deref(),
            Path::new(launch["spawn_cwd"].as_str().unwrap()),
            Some(Path::new(launch["home"].as_str().unwrap())),
            siblings,
        )
    };
    for (launch, name) in [
        ("deck", "deck-50x110-titled.bin"),
        ("before", "before-24x69-titled.bin"),
        ("after", "after-24x70-titled.bin"),
        ("wide", "wide-50x90-titled.bin"),
    ] {
        assert_eq!(read(launch, name, false), Ok(()), "{name}");
        // A folder beside it that could draw the same rows.
        assert_eq!(read(launch, name, true), Err(Hold::Footer), "{name}");
    }
    for (launch, name) in [
        ("deck", "deck-50x110-cd.bin"),
        ("wide", "wide-50x90-cd.bin"),
    ] {
        assert_eq!(read(launch, name, false), Err(Hold::Changed), "{name}");
    }
    assert_eq!(
        read("path", "path-30x54-cd.bin", false),
        Err(Hold::Footer),
        "the folder broken across rows"
    );

    // The rows `probe_043_live_a_touched_box_with_a_client_attached…` was
    // refused on, in its 140-column pane.
    let rule = "─".repeat(140);
    let cwd = "/var/tmp/dad-e2e-1000/dad-tests-2274250-CW3BH2/.tmpgZOpw6/project";
    let refused = format!(
        "\x1b[25;1H{rule}\x1b[26;1H\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m\x1b[27;1H{rule}\
         \x1b[28;3HGPT-5.6-Luna low · {cwd} · (cwrvxm) dot-agent-deck: message m-dhm2jbtn-\
         \x1b[29;3Hb86476ae9045753…\x1b[30;3H← for agents · ? for shortcuts\x1b[26;3H"
    );
    let grid = Grid::parse(refused.as_bytes(), 30, 140);
    assert_eq!(
        codex_session_cwd(
            codex_status_line(&grid).as_deref(),
            Path::new(cwd),
            Some(Path::new("/home/me")),
            false
        ),
        Ok(()),
        "{grid:?}"
    );
}

/// Scenario: Draw status lines holding characters two columns wide, or joined from several, under Codex's empty box. In the title, or in an item before the folder, they are read past and the start folder is found, with a second folder after them still refused; in the folder's own name, or as a mark on the character it starts with or on the separator before it, the line is refused, and so is a folder standing at the pane's right edge after a wide character, whose end may be cut off.
#[spec("inbox/probe/103")]
#[test]
fn probe_103_wide_characters_are_read_past_everywhere_but_in_the_folder() {
    let home = Path::new("/home/me");
    let proj = Path::new("/home/me/code/proj");
    let check = |cols: usize, rows: &[&str]| {
        let rule = "─".repeat(cols);
        let mut screen = format!(
            "\x1b[5;1H{rule}\x1b[6;1H\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m\x1b[7;1H{rule}"
        );
        for (i, row) in rows.iter().enumerate() {
            screen.push_str(&format!("\x1b[{};3H{row}", 8 + i));
        }
        screen.push_str(&format!(
            "\x1b[{};3H? for shortcuts\x1b[6;3H",
            8 + rows.len()
        ));
        let grid = Grid::parse(screen.as_bytes(), 24, cols as u16);
        codex_session_cwd(codex_status_line(&grid).as_deref(), proj, Some(home), false)
    };
    for rows in [
        &["m low · ~/code/proj · ログイン画面を修正"][..],
        &["m low · ~/code/proj · ログイン", "画面を修正…"],
        &["m low · ~/code/proj", "· 🎉 release"],
        &["m low · ~/code/proj ·", "日本語"],
        &["m low · ~/code/proj · 👩\u{200d}💻 cafe\u{301} ⚠\u{fe0f}"],
        &["日本語 · ~/code/proj · 日本語"],
        &["日本語 · ~/code/proj"],
    ] {
        assert_eq!(check(60, rows), Ok(()), "{rows:?}");
    }
    for rows in [
        &["m low · ~/code/proj語"][..],
        &["m low · ~/code/proj語 · a title"],
        &["m low · ~/code/語 · 日本 · ~/code/proj"],
        // Neither a wide character nor its second half hides or joins items.
        &["m low · ~/code/proj · 日本 · ~/code/other"],
        &["m low · ~/code/other · 日本 · ~/code/proj"],
        &["m low · ~/code/other · 日本 ·", "~/code/proj"],
        &["m low · 日本語"],
        // A mark on what a folder starts with, or on what stands before it,
        // hides neither the folder nor that it is a second one.
        &["m low · /\u{301}q · ~/code/proj"],
        &["m low · ~\u{301}/q · ~/code/proj"],
        &["m low · \u{301}/srv/other · ~/code/proj"],
        &["m low ·\u{301} /srv/other · ~/code/proj"],
    ] {
        assert_eq!(check(60, rows), Err(Hold::Footer), "{rows:?}");
    }
    assert_eq!(
        check(60, &["m low · ~/code/other · 日本語"]),
        Err(Hold::Changed)
    );
    // The folder drawn up to the last column, after a wide character this
    // terminal may have taken for wider than Codex did.
    let row = "日本語 · m low abcdefgh · ~/code/proj";
    let width = 2 + 6 + 3 + "m low abcdefgh".len() + 3 + "~/code/proj".len();
    assert_eq!(check(width, &[row]), Err(Hold::Footer), "at the edge");
    assert_eq!(check(width + 2, &[row]), Ok(()), "room to spare");
    // A separator there would hide the item after it.
    assert_eq!(
        check(30, &["日本 m low abcdefghijklmn ·", "~/x · ~/code/proj"]),
        Err(Hold::Footer)
    );
}

/// Scenario: Screens and wrapped status lines that nearly show the start folder, each still refused: a row drawn from the first column, more rows than Codex wraps to, a folder dialog, a folder that runs on into the next row (`~/code/proj` then `copy`), a folder broken at a slash or hyphen, a second folder on the second row, a title that names the start folder while Codex is in another one, and a folder beside the start folder that wrapping draws the same. Another folder on a wrapped line is a move.
#[spec("inbox/probe/103")]
#[test]
fn probe_103_a_wrapped_line_that_nearly_shows_the_start_folder_is_refused() {
    use dot_agent_deck::composer_probe::keymap::codex_separator_siblings;
    let titled = frame_in(WRAPPED, "deck-50x110-titled.bin", 50, 110);
    assert!(codex_status_line(&titled).is_some());
    let last = titled.last_drawn_row().unwrap() as usize;
    // Drawn from the first column: not a row of Codex's status line.
    for row in [last - 1, last - 2] {
        let mut drawn = titled.clone();
        drawn.cells[row][0].text = "x".into();
        assert_eq!(codex_status_line(&drawn), None, "row {row}");
    }
    // More rows than Codex was seen to wrap to.
    let rule = "─".repeat(80);
    let wrapped_over = |rows: usize| {
        let mut screen = format!(
            "\x1b[5;1H{rule}\x1b[6;1H\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m\x1b[7;1H{rule}\
             \x1b[8;3Hm low · ~/code/proj · a title"
        );
        if rows == 0 {
            screen.push_str("\x1b[2K");
        }
        for row in 1..rows {
            screen.push_str(&format!("\x1b[{};3Hthat goes on", 8 + row));
        }
        screen.push_str(&format!("\x1b[{};3H? for shortcuts\x1b[6;3H", 8 + rows));
        codex_status_line(&Grid::parse(screen.as_bytes(), 24, 80))
    };
    for rows in 1..=3 {
        assert!(wrapped_over(rows).is_some(), "{rows} rows");
    }
    assert_eq!(wrapped_over(4), None, "four rows");
    assert_eq!(wrapped_over(0), None, "no row");
    // Codex's folder-trust dialog has no status line.
    let trust = frame_in(
        "tests/fixtures/codex-inbox/r5wake",
        "codex-0.164.0-trust-50x200.bin",
        50,
        200,
    );
    assert_eq!(codex_status_line(&trust), None, "a dialog");

    // `\n` is where Codex broke the line.
    let home = Path::new("/home/me");
    let proj = Path::new("/home/me/code/proj");
    let check = |line: &str, beside: bool| codex_session_cwd(Some(line), proj, Some(home), beside);
    for line in [
        "m low · ~/code/proj · a long\ntitle that…",
        "m low · ~/code/proj ·\na long title…",
        "m low · ~/code/proj\n· a long title…",
        "m\nlow · ~/code/proj · a long\ntitle that…",
        "m low ·\n~/code/proj · a title",
        // A path in the title isn't an item of its own.
        "m low · ~/code/proj · look at\n/srv/other…",
    ] {
        assert_eq!(check(line, false), Ok(()), "{line:?}");
        assert_eq!(check(line, true), Err(Hold::Footer), "{line:?} beside");
    }
    for line in [
        // Codex in `~/code/proj copy`, or in `~/code/proj - copy`.
        "m low · ~/code/proj\ncopy · a title",
        "m low · ~/code/proj\n- copy · a title",
        "m low · ~/code/proj\ncopy",
        // Broken inside the folder: Codex drops blanks where it breaks, so
        // these may be `~/code/ proj` as well.
        "m low · ~/code/\nproj · a title",
        "m low · ~/co\nde/proj · a title",
        "m low · ~/code/proj-\ncopy · a title",
        // A second folder, and none.
        "m low · ~/code/proj · a title ·\n/srv/other",
        "m low · a long\ntitle",
        // The title names the start folder, the folder itself is another
        // one or broken.
        "m low · ~/code/other · see ·\n~/code/proj",
        "m low · ~/code/\nother · see · ~/code/proj",
        // Breaks Codex wasn't seen to make, which would hide the folder.
        "m low\n·\n~/code/other · x · ~/code/proj",
        "m low · ~\n/other · x · ~/code/proj",
        "m low · ~/code/oth…\nmore",
    ] {
        assert_eq!(check(line, false), Err(Hold::Footer), "{line:?}");
    }
    for line in [
        "m low · ~/code/other · a long\ntitle…",
        "m low · ~/code/other\n· a long title…",
        "m low · ~/code/other ·\na long title…",
    ] {
        assert_eq!(check(line, false), Err(Hold::Changed), "{line:?}");
    }

    // Folders beside it that a break beside the separator draws the same,
    // because Codex drops the blanks there. (Windows allows no name that
    // ends in a blank.)
    let names: &[&str] = if cfg!(windows) {
        &["proj ·", "proj  · copy", "proj· copy"]
    } else {
        &[
            "proj ·",
            "proj  · copy",
            "proj· copy",
            "proj ",
            "proj\u{a0}",
            "proj\u{2003}· copy",
        ]
    };
    for name in names {
        let dir = test_temp::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("proj")).unwrap();
        assert!(!codex_separator_siblings(&dir.path().join("proj")));
        std::fs::create_dir(dir.path().join(name)).unwrap();
        assert!(
            codex_separator_siblings(&dir.path().join("proj")),
            "{name:?}"
        );
    }
}

/// Scenario: A screen that isn't Codex's ready input box, a status line with its first two columns drawn, and one holding a wide character whose second column something else is drawn in each give the deck no status line to read.
#[spec("inbox/probe/103")]
#[test]
fn probe_103_no_status_line_is_read_off_codexs_ready_screen() {
    let ready = frame("work-24x80-start.bin", 24, 80);
    assert!(codex_status_line(&ready).is_some());
    // No ready screen: the composer's footer hint gone.
    let blank = Grid::parse(b"\x1b[2J\x1b[H  just text\r\n", 24, 80);
    assert_eq!(codex_status_line(&blank), None);
    // The line's indent drawn over.
    let mut indented = ready.clone();
    let row = indented.last_drawn_row().unwrap() - 1;
    indented.cells[row as usize][0].text = "x".into();
    assert_eq!(codex_status_line(&indented), None);
    // A wide character with something drawn over its second half.
    let mut wide = ready.clone();
    wide.cells[row as usize][10].text = "漢".into();
    assert_eq!(codex_status_line(&wide), None);
}

/// Scenario: Compare status lines with the folder Codex was started in, as Codex spells it: `~` for its home and below it, the absolute path elsewhere. A line naming that folder passes, with or without a thread name after it; one naming another folder is a move; a line cut short, one with two folders or none, a `~` with no home to resolve it, no line at all, and a start folder the deck can't spell all hold without being taken as a move.
#[spec("inbox/probe/103")]
#[test]
fn probe_103_codexs_status_line_against_the_start_folder() {
    let home = Path::new("/home/me");
    let proj = Path::new("/home/me/code/proj");
    let outside = Path::new("/srv/proj");
    assert_eq!(codex_cwd_display(home, Some(home)).as_deref(), Some("~"));
    assert_eq!(
        codex_cwd_display(proj, Some(home)).as_deref(),
        Some("~/code/proj")
    );
    // A component-wise prefix, as Codex's `strip_prefix`: `/home/meant`
    // isn't below `/home/me`, and a trailing slash on HOME changes nothing.
    assert_eq!(
        codex_cwd_display(Path::new("/home/meant"), Some(home)).as_deref(),
        Some("/home/meant")
    );
    assert_eq!(
        codex_cwd_display(proj, Some(Path::new("/home/me/"))).as_deref(),
        Some("~/code/proj")
    );
    assert_eq!(
        codex_cwd_display(outside, Some(home)).as_deref(),
        Some("/srv/proj")
    );
    assert_eq!(
        codex_cwd_display(outside, None).as_deref(),
        Some("/srv/proj")
    );
    assert_eq!(codex_cwd_display(Path::new("/a · b"), None), None);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/srv/\xff"));
        assert_eq!(codex_cwd_display(odd, None), None);
        assert_eq!(
            codex_session_cwd(Some("m low · /srv/\u{fffd}"), odd, None, false),
            Err(Hold::Footer)
        );
    }

    let check = |line: &str| codex_session_cwd(Some(line), proj, Some(home), false);
    assert_eq!(check("gpt-5.5 medium · ~/code/proj"), Ok(()));
    assert_eq!(
        check("gpt-5.5 medium · ~/code/proj · fix the tests"),
        Ok(())
    );
    assert_eq!(check("gpt-5.5 medium · ~/code/proj · fix th…"), Ok(()));
    assert_eq!(check("~/code/proj · gpt-5.5 medium"), Ok(()));
    assert_eq!(check("gpt-5.5 medium · ~/code/other"), Err(Hold::Changed));
    assert_eq!(check("gpt-5.5 medium · /srv/proj"), Err(Hold::Changed));
    assert_eq!(check("gpt-5.5 medium · ~"), Err(Hold::Changed));
    assert_eq!(
        check("gpt-5.5 medium · ~/code/proj/sub · thread"),
        Err(Hold::Changed)
    );
    assert_eq!(check("gpt-5.5 medium · ~/code/pr…"), Err(Hold::Footer));
    assert_eq!(check("gpt-5.5 medium · ~/code/proj…"), Err(Hold::Footer));
    assert_eq!(check("gpt-5.5 medium"), Err(Hold::Footer));
    assert_eq!(check("gpt-5.5 medium · main"), Err(Hold::Footer));
    assert_eq!(
        check("gpt-5.5 medium · ~/code/proj · /a thread"),
        Err(Hold::Footer),
        "two items read as a folder"
    );
    assert_eq!(
        check("gpt-5.5 medium · /tmp/x · ~/code/proj"),
        Err(Hold::Footer),
        "a folder holding the separator"
    );
    assert_eq!(
        check("gpt-5.5 medium ·  ~/code/proj"),
        Err(Hold::Footer),
        "another separator"
    );
    assert_eq!(
        codex_session_cwd(None, proj, Some(home), false),
        Err(Hold::Footer)
    );
    // No HOME: an absolute path compares, a `~` holds.
    assert_eq!(
        codex_session_cwd(Some("m low · /srv/proj"), outside, None, false),
        Ok(())
    );
    assert_eq!(
        codex_session_cwd(Some("m low · /srv/other"), outside, None, false),
        Err(Hold::Changed)
    );
    assert_eq!(
        codex_session_cwd(Some("m low · ~/proj"), outside, None, false),
        Err(Hold::Footer)
    );
    // A folder named like the start folder, the separator and more beside
    // it (the Greptile review's P1): Codex in `~/code/proj · copy` draws
    // the same line as a thread named `copy`, so anything after the folder
    // holds while such a folder exists, and the folder alone still passes.
    let beside = |line: &str| codex_session_cwd(Some(line), proj, Some(home), true);
    assert_eq!(beside("gpt-5.5 medium · ~/code/proj"), Ok(()));
    assert_eq!(
        beside("gpt-5.5 medium · ~/code/proj · copy"),
        Err(Hold::Footer)
    );
    assert_eq!(
        beside("gpt-5.5 medium · ~/code/proj · co…"),
        Err(Hold::Footer)
    );
    assert_eq!(beside("gpt-5.5 medium · ~/code/other"), Err(Hold::Changed));
}

/// Scenario: Look beside a start folder for a folder named like it followed by ` · `, which Codex's status line would show as the start folder and a thread name. Only such a folder counts, a symlink to one and a link whose target can't be read included; a file of that name, the start folder's own contents and look-alikes without the separator don't, and a folder holding `/` is looked for in `/`; a parent that can't be read counts as holding one.
#[spec("inbox/probe/103")]
#[test]
fn probe_103_folders_named_like_the_start_folder_and_more_are_found() {
    use dot_agent_deck::composer_probe::keymap::codex_separator_siblings;
    let dir = test_temp::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(proj.join("proj · inside")).unwrap();
    std::fs::create_dir(dir.path().join("proj copy")).unwrap();
    std::fs::create_dir(dir.path().join("projx · y")).unwrap();
    std::fs::write(dir.path().join("proj ·"), "").unwrap();
    // A file is nowhere Codex could be moved into (Qodo's review).
    std::fs::write(dir.path().join("proj · notes"), "").unwrap();
    assert!(!codex_separator_siblings(&proj), "none beside it");
    #[cfg(unix)]
    {
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("proj · link")).unwrap();
        assert!(codex_separator_siblings(&proj), "a symlink to a folder");
        std::fs::remove_file(dir.path().join("proj · link")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("proj · dangling"))
            .unwrap();
        assert!(
            codex_separator_siblings(&proj),
            "a link whose type can't be read"
        );
        std::fs::remove_file(dir.path().join("proj · dangling")).unwrap();
    }
    std::fs::create_dir(dir.path().join("proj · copy")).unwrap();
    assert!(codex_separator_siblings(&proj), "proj · copy");
    assert!(
        codex_separator_siblings(&dir.path().join("missing").join("proj")),
        "an unreadable parent"
    );
    // `/`: what matters is an entry of `/` starting with the separator,
    // which a host's root doesn't hold.
    assert!(!codex_separator_siblings(std::path::Path::new("/")));
}

/// Scenario: Follow one Codex generation's checks as the deck makes them. Its status line naming its own folder passes; a line the deck can't read holds that check alone; a line naming another folder holds, and from then on every check of the generation holds as changed, its own folder shown again and its settings files unchanged included. A generation the deck has no folder for holds every check, and a new generation on its own folder passes.
// Unix only: the check reads Codex's settings files by their file identity,
// which only Unix has; elsewhere every read is `Unreadable(Platform)`
// (`read_source`), so every check holds there before the session is looked at.
#[cfg(unix)]
#[spec("inbox/probe/103")]
#[test]
fn probe_103_a_moved_codex_session_holds_for_the_rest_of_the_generation() {
    const ORDER: &[KeymapSource] = &[
        KeymapSource::CodexConfig,
        KeymapSource::CodexProfile,
        KeymapSource::CodexProject,
        KeymapSource::CodexOverride,
    ];
    let dir = test_temp::tempdir().unwrap();
    let home = dir.path().join("home");
    let codex_home = home.join(".codex");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(codex_home.join("config.toml"), "model = \"m\"\n").unwrap();
    let baseline = CodexBaseline::at_spawn(&codex_home, &[], &work).unwrap();
    let session = CodexSession {
        cwd: work.clone(),
        home: Some(home.clone()),
    };
    let own = format!("m low · {}", work.display());
    let other = format!("m low · {}", dir.path().join("other").display());

    let reads = CodexReads::with_session(&baseline, Some(session.clone()));
    assert_eq!(reads.check(ORDER), Ok(()));
    assert_eq!(reads.session(Some(&own)), Ok(()));
    assert_eq!(reads.session(None), Err(Hold::Footer), "no line");
    assert_eq!(
        reads.session(Some("m low · /x…")),
        Err(Hold::Footer),
        "cut short"
    );
    assert_eq!(reads.session(Some(&own)), Ok(()), "not latched");
    assert_eq!(reads.session(Some(&other)), Err(Hold::Changed), "moved");
    assert_eq!(reads.session(Some(&own)), Err(Hold::Changed), "moved back");
    assert_eq!(reads.check(ORDER), Err(Hold::Changed), "the sources too");

    let unbound = CodexReads::new(&baseline);
    assert_eq!(unbound.check(ORDER), Ok(()));
    assert_eq!(unbound.session(Some(&own)), Err(Hold::Footer));

    let next = CodexReads::with_session(&baseline, Some(session.clone()));
    assert_eq!(next.session(Some(&own)), Ok(()), "a new generation");

    // A thread name after the folder passes only once a check has looked
    // beside the folder and found nothing named like it and ` · `; each
    // check looks again.
    let named = format!("{own} · copy");
    let reads = CodexReads::with_session(&baseline, Some(session));
    assert_eq!(reads.session(Some(&named)), Err(Hold::Footer), "not looked");
    assert_eq!(reads.check(ORDER), Ok(()));
    assert_eq!(reads.session(Some(&named)), Ok(()), "a thread name");
    std::fs::create_dir(dir.path().join("work · copy")).unwrap();
    assert_eq!(reads.session(Some(&named)), Ok(()), "until the next check");
    assert_eq!(reads.check(ORDER), Ok(()));
    assert_eq!(
        reads.session(Some(&named)),
        Err(Hold::Footer),
        "the folder beside it"
    );
    assert_eq!(reads.session(Some(&own)), Ok(()), "the folder alone");

    // A folder named like it and a trailing blank draws the folder alone.
    std::fs::create_dir(dir.path().join("work ")).unwrap();
    assert_eq!(reads.check(ORDER), Ok(()));
    assert_eq!(reads.session(Some(&own)), Err(Hold::Footer), "or `work `");
    std::fs::remove_dir(dir.path().join("work ")).unwrap();
    assert_eq!(reads.check(ORDER), Ok(()));
    assert_eq!(reads.session(Some(&own)), Ok(()), "gone again");
}

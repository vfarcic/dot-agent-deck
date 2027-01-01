//! L1 tests for the TUI's project-trust prompt (PRD #1885): the `Review
//! project commands` popup drawn by `trust_prompt::render_to_buffer` from the
//! view the daemon answers with, built here the way the daemon builds it
//! (`TrustCheck::evaluate(..).view()` against an approval store).
//!
//! The spawned-binary path — the New Agent form and session restore opening
//! the prompt, `a` approving and `Esc` cancelling — is `tests/e2e_config_trust.rs`
//! (`config-trust/prompt/*`, `config-trust/restore/*`).

use std::path::{Path, PathBuf};

use dot_agent_deck::project_config::{OrchestrationConfig, OrchestrationRoleConfig};
use dot_agent_deck::project_trust::{ApprovalStore, ProjectTrustView, TrustCheck, role_texts};
use dot_agent_deck::trust_prompt::{
    CLEAR_FALSE, CLEAR_LABEL, CLEAR_TRUE, PromptAction, START_FALSE, START_LABEL, START_TRUE,
    Shown, render_shown_to_buffer, render_to_buffer,
};
use spec::spec;

const PROJECT: &str = "/work/demo-project";

fn role(name: &str, command: &str, prompt: &str) -> OrchestrationRoleConfig {
    OrchestrationRoleConfig {
        name: name.to_string(),
        command: command.to_string(),
        agent: None,
        start: name == "orchestrator",
        description: Some(format!("The {name} of the team")),
        prompt_template: Some(prompt.to_string()),
        clear: false,
        size: None,
    }
}

fn orchestration(roles: Vec<OrchestrationRoleConfig>) -> OrchestrationConfig {
    OrchestrationConfig {
        default: false,
        on_demand: false,
        branches: Default::default(),
        name: "team".to_string(),
        roles,
    }
}

/// What the daemon shows for `current`, given what (if anything) was approved.
fn view(approved: Option<&OrchestrationConfig>, current: &OrchestrationConfig) -> ProjectTrustView {
    let project = PathBuf::from(PROJECT);
    let mut store = ApprovalStore::default();
    if let Some(approved) = approved {
        store.approve(
            &project,
            &approved.name,
            role_texts(approved),
            chrono::Utc::now(),
        );
    }
    TrustCheck::evaluate(&store, project, Path::new(PROJECT), current).view()
}

fn text(view: &ProjectTrustView, action: PromptAction, scroll: usize, w: u16, h: u16) -> String {
    rows_of(&render_to_buffer(view, action, scroll, w, h))
}

/// The prompt switched to the full text (`f`).
fn full_text(view: &ProjectTrustView, w: u16, h: u16) -> String {
    rows_of(&render_shown_to_buffer(
        view,
        Shown::FullText,
        PromptAction::Start,
        0usize,
        w,
        h,
    ))
}

fn rows_of(buffer: &ratatui::buffer::Buffer) -> String {
    let area = buffer.area;
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The rows of `screen` that belong to role `name`: its `Role:` row and every
/// row after it up to the next role, the removed-roles line or the footer.
fn role_block(screen: &str, name: &str) -> String {
    let head = format!("Role: {name}");
    let mut lines = screen.lines().skip_while(|l| !l.contains(&head));
    let first = lines
        .next()
        .unwrap_or_else(|| panic!("role {name:?} is not listed:\n{screen}"));
    std::iter::once(first)
        .chain(lines.take_while(|l| {
            !l.contains("Role: ") && !l.contains("Removed since") && !l.contains("a approve")
        }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The row the prompt shows for a flag: `<label>: <value>`, in the words both
/// clients share (`src/trust_prompt.rs`).
fn flag_row(label: &str, value: &str) -> String {
    format!("{label}: {value}")
}

/// A rendered popup row with the screen margin and the popup's left border
/// stripped: the popup is centred, so a row reads `  │   start: …`.
fn flag_text(row: &str) -> &str {
    row.trim_start().trim_start_matches('│').trim_start()
}

/// Assert role `name`'s block in `screen` shows `start` and `clear` as the
/// given values, and not the opposite ones.
fn assert_flags(screen: &str, name: &str, start: bool, clear: bool) {
    let block = role_block(screen, name);
    let (start_shown, start_other) = if start {
        (START_TRUE, START_FALSE)
    } else {
        (START_FALSE, START_TRUE)
    };
    let (clear_shown, clear_other) = if clear {
        (CLEAR_TRUE, CLEAR_FALSE)
    } else {
        (CLEAR_FALSE, CLEAR_TRUE)
    };
    for (label, want, other) in [
        (START_LABEL, start_shown, start_other),
        (CLEAR_LABEL, clear_shown, clear_other),
    ] {
        let want = flag_row(label, want);
        assert!(
            block.lines().any(|l| flag_text(l).starts_with(&want)),
            "role {name:?} must show {want:?}.\nRole block:\n{block}\nWhole prompt:\n{screen}"
        );
        let other = flag_row(label, other);
        assert!(
            !block.lines().any(|l| flag_text(l).starts_with(&other)),
            "role {name:?} must not show {other:?}.\nRole block:\n{block}"
        );
    }
}

/// The approved orchestration the "changed" cases start from: three roles.
fn approved_team() -> OrchestrationConfig {
    orchestration(vec![
        role("orchestrator", "claude", "Coordinate the team."),
        role("coder", "claude --model sonnet", "Write the code."),
        role("reviewer", "codex", "Review every diff."),
    ])
}

/// The same orchestration after an edit: `coder`'s command changed, `tester`
/// was added and `reviewer` removed.
fn changed_team() -> OrchestrationConfig {
    orchestration(vec![
        role("orchestrator", "claude", "Coordinate the team."),
        role("coder", "claude --model opus", "Write the code."),
        role("tester", "opencode", "Write the failing test first."),
    ])
}

/// Scenario: Draw the trust prompt for an orchestration that was never approved, as the New Agent form opens it. The popup must be titled `Review project commands`, say `not approved before`, list every role's command, description, prompt and `start` / `clear` values with no role marked, and end with the `a approve and start · Esc cancel · ↑↓ scroll` footer and no "more" hint, since everything fits.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_trust_prompt_render_snapshots() {
    // 1. Never approved, from the New Agent form.
    let team = orchestration(vec![
        role("orchestrator", "claude", "Coordinate the team."),
        role("coder", "claude --model sonnet", "Write the code."),
    ]);
    let never = text(&view(None, &team), PromptAction::Start, 0, 100, 40);
    for want in [
        "Review project commands",
        &format!("Project: {PROJECT}"),
        "Orchestration: team",
        "State: not approved before",
        "Starting it runs these commands and gives these prompts to its agents.",
        "Role: orchestrator",
        "Role: coder",
        "command: claude --model sonnet",
        "description: The coder of the team",
        "prompt: Write the code.",
        "a approve and start · Esc cancel · ↑↓ scroll",
    ] {
        assert!(never.contains(want), "missing {want:?}:\n{never}");
    }
    for unwanted in ["  changed", "  new", "Removed since", "(more", "restore"] {
        assert!(
            !never.contains(unwanted),
            "unexpected {unwanted:?}:\n{never}"
        );
    }
    assert_flags(&never, "orchestrator", true, false);
    assert_flags(&never, "coder", false, false);
    insta::assert_snapshot!("prompt_003_never_approved_start", never);
}

/// Scenario: Approve a three-role orchestration, then change one role's command, add a role and remove another, and draw the prompt the New Agent form shows, switched to the full text. It must say `changed since you approved it`, mark the edited role `changed` and the added one `new`, leave the untouched role unmarked, name the removed role under `Removed since you approved it` with what it ran, and show every listed role's `start` and `clear` values.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_changed_orchestration_marks_roles() {
    let changed = full_text(&view(Some(&approved_team()), &changed_team()), 100, 50);
    for want in [
        "State: changed since you approved it",
        "Role: coder  changed",
        "command: claude --model opus",
        "Role: tester  new",
        "Removed since you approved it: reviewer",
        "command: codex",
        "a approve and start · Esc cancel · f changes only · ↑↓ scroll",
    ] {
        assert!(changed.contains(want), "missing {want:?}:\n{changed}");
    }
    let orchestrator_row = changed
        .lines()
        .find(|l| l.contains("Role: orchestrator"))
        .expect("the orchestrator role is listed");
    assert!(
        !orchestrator_row.contains("changed") && !orchestrator_row.contains("new"),
        "the unchanged role is not marked: {orchestrator_row:?}"
    );
    assert!(
        !changed.contains("Role: reviewer"),
        "a removed role is not listed as a role:\n{changed}"
    );
    assert_flags(&changed, "orchestrator", true, false);
    assert_flags(&changed, "coder", false, false);
    assert_flags(&changed, "tester", false, false);
    insta::assert_snapshot!("prompt_003_changed_start", changed);
}

/// Scenario: Approve a three-role orchestration, then change nothing but flags: first the `coder` worker's `clear` from false to true, then the `start` role moved from `orchestrator` to `coder`. Each time the prompt, switched to the full text, must mark exactly the roles whose flag moved as `changed` and show every role's `start` and `clear` values, so the user can see the flag they are approving.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_flag_only_change_shows_start_and_clear() {
    // 1. `clear` false -> true on an approved worker, nothing else.
    let mut cleared = approved_team();
    cleared.roles[1].clear = true;
    let screen = full_text(&view(Some(&approved_team()), &cleared), 100, 50);
    assert!(
        screen.contains("State: changed since you approved it"),
        "{screen}"
    );
    assert!(screen.contains("Role: coder  changed"), "{screen}");
    for unmarked in ["orchestrator", "reviewer"] {
        let head = role_block(&screen, unmarked);
        let head = head.lines().next().unwrap_or_default();
        assert!(
            !head.contains("changed") && !head.contains("new"),
            "role {unmarked:?} did not change and is not marked: {head:?}"
        );
    }
    assert_flags(&screen, "coder", false, true);
    assert_flags(&screen, "orchestrator", true, false);
    assert_flags(&screen, "reviewer", false, false);

    // 2. The start role moves from `orchestrator` to `coder`.
    let mut moved = approved_team();
    moved.roles[0].start = false;
    moved.roles[1].start = true;
    let screen = full_text(&view(Some(&approved_team()), &moved), 100, 50);
    assert!(screen.contains("Role: orchestrator  changed"), "{screen}");
    assert!(screen.contains("Role: coder  changed"), "{screen}");
    assert_flags(&screen, "orchestrator", false, false);
    assert_flags(&screen, "coder", true, false);
    assert_flags(&screen, "reviewer", false, false);
}

/// Scenario: Draw the same changed orchestration as session restore asks about it. The footer must offer `a approve and restore` instead of `a approve and start`, with the same role marks.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_restore_variant_offers_restore() {
    let restore = text(
        &view(Some(&approved_team()), &changed_team()),
        PromptAction::Restore,
        0,
        100,
        40,
    );
    assert!(
        restore.contains("a approve and restore · Esc cancel · f full text · ↑↓ scroll"),
        "{restore}"
    );
    assert!(!restore.contains("approve and start"), "{restore}");
    assert!(restore.contains("Role: coder  changed"), "{restore}");
    assert!(restore.contains("Role: tester  new"), "{restore}");
    insta::assert_snapshot!("prompt_003_changed_restore", restore);
}

/// Scenario: Draw a never-approved orchestration whose role prompt runs to forty lines in a short terminal, at the top, scrolled to the middle and scrolled past the end. The footer must stay on screen every time, showing `(more below)` at the top, `(more above and below)` in the middle and `(more above)` at the end, where the prompt's last line is visible.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_long_prompt_scrolls_under_fixed_footer() {
    let long_prompt = (1..=40)
        .map(|n| format!("Step {n:02}: do the next thing carefully."))
        .collect::<Vec<_>>()
        .join("\n");
    let team = orchestration(vec![role("orchestrator", "claude", &long_prompt)]);
    let v = view(None, &team);
    let (w, h) = (80, 20);

    let top = text(&v, PromptAction::Start, 0, w, h);
    assert!(top.contains("State: not approved before"), "{top}");
    assert!(top.contains("(more below)"), "{top}");
    assert!(!top.contains("(more above"), "{top}");
    assert!(!top.contains("Step 40"), "{top}");

    let middle = text(&v, PromptAction::Start, 15, w, h);
    assert!(middle.contains("(more above and below)"), "{middle}");
    assert!(
        middle.contains("a approve and start · Esc cancel · ↑↓ scroll"),
        "the footer stays put while the body scrolls:\n{middle}"
    );
    assert!(
        !middle.contains("State: not approved before"),
        "the header scrolled away:\n{middle}"
    );

    // Past the end clamps to the last page.
    let end = text(&v, PromptAction::Start, usize::MAX, w, h);
    assert!(end.contains("(more above)"), "{end}");
    assert!(!end.contains("below)"), "{end}");
    assert!(
        end.contains("Step 40: do the next thing carefully."),
        "{end}"
    );
    assert!(
        end.contains("a approve and start · Esc cancel · ↑↓ scroll"),
        "{end}"
    );

    insta::assert_snapshot!("prompt_003_long_scrolled_middle", middle);
    insta::assert_snapshot!("prompt_003_long_scrolled_end", end);
}

/// Scenario: Draw a never-approved orchestration whose first role's prompt runs to 70,000 short lines (more rows than a terminal widget can scroll), followed by a second role with a distinctive command, scrolled as far down as the prompt goes. The second role's command must be on screen there, with the footer reading `(more above)` and still offering `a approve`, so the user can always scroll to every command they would approve.
#[spec("config-trust/prompt/003")]
#[test]
fn prompt_003_a_prompt_beyond_65535_rows_cannot_hide_a_later_role() {
    const LATER_COMMAND: &str = "LATER-ROLE-COMMAND-7f3a --run-this";
    let huge_prompt = vec!["x"; 70_000].join("\n");
    let team = orchestration(vec![
        role("orchestrator", "claude", &huge_prompt),
        role("coder", LATER_COMMAND, "Write the code."),
    ]);
    let end = text(&view(None, &team), PromptAction::Start, usize::MAX, 100, 40);
    assert!(
        end.contains(LATER_COMMAND),
        "scrolled to the end, the later role's command {LATER_COMMAND:?} is not on screen — \
         `a` would approve a command the user cannot scroll to.\nLast page:\n{end}"
    );
    assert!(
        end.contains("(more above)") && !end.contains("below)"),
        "scrolled as far as it goes, the footer must say there is nothing below:\n{end}"
    );
    assert!(
        end.contains("a approve and start · Esc cancel · ↑↓ scroll"),
        "the footer stays on screen at the end:\n{end}"
    );
}

/// Scenario: Approve a three-role orchestration, then change one role's command, add a role and remove another, and draw the prompt as it opens. Under the state it must say `1 command changed, 1 role added, 1 role removed`; the edited role shows only its old and new command as `-` and `+` rows, the added and the removed role show what they run, the untouched role is only named, and the footer offers `f full text`.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_a_changed_orchestration_opens_on_what_changed() {
    let screen = text(
        &view(Some(&approved_team()), &changed_team()),
        PromptAction::Start,
        0,
        100,
        50,
    );
    assert!(
        screen.contains("Changes: 1 command changed, 1 role added, 1 role removed"),
        "{screen}"
    );
    let coder = role_block(&screen, "coder");
    for want in [
        "Role: coder  changed",
        "command (this is what runs as you):",
        "- claude --model sonnet",
        "+ claude --model opus",
        "unchanged: start, clear, description, prompt",
    ] {
        assert!(coder.contains(want), "missing {want:?}:\n{screen}");
    }
    assert!(
        !coder.contains("Write the code."),
        "an unchanged prompt is left out:\n{screen}"
    );
    for want in [
        "Role: tester  new",
        "command: opencode",
        "Removed since you approved it: reviewer",
        "command: codex",
        "Unchanged roles: orchestrator",
        "a approve and start · Esc cancel · f full text · ↑↓ scroll",
    ] {
        assert!(screen.contains(want), "missing {want:?}:\n{screen}");
    }
    assert!(!screen.contains("Role: orchestrator"), "{screen}");
    insta::assert_snapshot!("prompt_005_changes", screen);
}

/// Scenario: Approve an orchestration whose role prompt runs to forty lines, change one word in the middle and draw the prompt in an ordinary terminal. The changed line must be on screen without scrolling, as a `-` and a `+` row with three lines of context on each side and the counts of the unchanged lines left out, and the summary must say no command changed.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_a_long_prompts_change_is_on_the_first_screen() {
    let prompt = |word: &str| {
        (1..=40)
            .map(|n| {
                if n == 25 {
                    format!("Step 25: {word} the branch before you report.")
                } else {
                    format!("Step {n:02}: do the next thing carefully.")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let team = |word: &str| orchestration(vec![role("orchestrator", "claude", &prompt(word))]);
    let screen = text(
        &view(Some(&team("push")), &team("delete")),
        PromptAction::Start,
        0,
        100,
        30,
    );
    let rows: Vec<&str> = screen
        .lines()
        .map(|l| l.trim_matches(|c: char| c == '│' || c == ' '))
        .skip_while(|l| *l != "prompt:")
        .skip(1)
        .take(10)
        .collect();
    assert_eq!(
        rows,
        [
            "… 21 unchanged lines",
            "Step 22: do the next thing carefully.",
            "Step 23: do the next thing carefully.",
            "Step 24: do the next thing carefully.",
            "- Step 25: push the branch before you report.",
            "+ Step 25: delete the branch before you report.",
            "Step 26: do the next thing carefully.",
            "Step 27: do the next thing carefully.",
            "Step 28: do the next thing carefully.",
            "… 12 unchanged lines",
        ],
        "{screen}"
    );
    assert!(
        screen.contains("Changes: 1 prompt changed, no commands changed"),
        "{screen}"
    );
}

/// Scenario: Approve an orchestration whose two-line prompt ends with the line `Report.`, then change the prompt to that line twice, and draw the prompt. The gone line must show as a `-` row, the line that stayed plain and the second `Report.` as a `+` row, with no unchanged lines said to be left out.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_a_line_removed_beside_a_repeated_one_is_shown_in_order() {
    let team = |prompt: &str| orchestration(vec![role("orchestrator", "claude", prompt)]);
    let screen = text(
        &view(
            Some(&team("Run the tests.\nReport.")),
            &team("Report.\nReport."),
        ),
        PromptAction::Start,
        0,
        100,
        30,
    );
    let rows: Vec<&str> = screen
        .lines()
        .map(|l| l.trim_matches(|c: char| c == '│' || c == ' '))
        .skip_while(|l| *l != "prompt:")
        .skip(1)
        .take(3)
        .collect();
    assert_eq!(
        rows,
        ["- Run the tests.", "Report.", "+ Report."],
        "{screen}"
    );
    assert!(!screen.contains("unchanged line"), "{screen}");
}

/// Scenario: Approve a three-role orchestration, then change only the order of its roles, and draw the prompt. It must say `only the order of the roles changed`, show the old and the new order, and mark no role.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_an_order_only_change_is_said() {
    let mut reordered = approved_team();
    reordered.roles.swap(1, 2);
    let screen = text(
        &view(Some(&approved_team()), &reordered),
        PromptAction::Start,
        0,
        100,
        40,
    );
    for want in [
        "Changes: only the order of the roles changed",
        "Order of the roles:",
        "- orchestrator, coder, reviewer",
        "+ orchestrator, reviewer, coder",
        "Unchanged roles: orchestrator, reviewer, coder",
    ] {
        assert!(screen.contains(want), "missing {want:?}:\n{screen}");
    }
    assert!(!screen.contains("Role: "), "{screen}");
}

/// Scenario: Draw a changed orchestration from a daemon too old to send the approved text. The prompt must fall back to the full text of every role with its marks and the removed role's name, without a summary and without offering `f`.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_an_older_daemon_gets_the_full_text_alone() {
    let mut older = view(Some(&approved_team()), &changed_team());
    older.approved_roles = None;
    let screen = text(&older, PromptAction::Start, 0, 100, 40);
    for want in [
        "Role: orchestrator",
        "Role: coder  changed",
        "command: claude --model opus",
        "Removed since you approved it: reviewer",
        "a approve and start · Esc cancel · ↑↓ scroll",
    ] {
        assert!(screen.contains(want), "missing {want:?}:\n{screen}");
    }
    for unwanted in ["Changes:", "f full text", "f changes only", "sonnet"] {
        assert!(!screen.contains(unwanted), "{unwanted:?}:\n{screen}");
    }
}

/// Scenario: Change one word of a prompt line far longer than the popup is wide and draw the prompt in an 80-column terminal. Every screen row the two lines wrap to must keep its `-` or `+`, no text may be cut, and the footer must still show every key with a short hint that there is more.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_a_long_line_wraps_under_its_marker() {
    let line = |word: &str| {
        format!(
            "{}{word} {}",
            "keep going ".repeat(12),
            "and on ".repeat(12)
        )
    };
    let team = |word: &str| orchestration(vec![role("orchestrator", "claude", &line(word))]);
    let draw = |height| {
        text(
            &view(Some(&team("slowly")), &team("quickly")),
            PromptAction::Restore,
            0,
            80,
            height,
        )
    };
    let screen = draw(40);
    let marked: Vec<(char, String)> = screen
        .lines()
        .skip_while(|l| !l.contains("  prompt ("))
        .skip(1)
        .map(|l| l.trim_matches(|c: char| c == '│' || c == ' '))
        .take_while(|l| l.starts_with(['-', '+']))
        .map(|l| (l.chars().next().unwrap(), l[2..].to_string()))
        .collect();
    assert!(marked.len() >= 4, "{screen}");
    let removed: Vec<&str> = marked
        .iter()
        .filter(|(m, _)| *m == '-')
        .map(|(_, t)| t.as_str())
        .collect();
    assert_eq!(
        removed.join(" "),
        line("slowly").trim_end().to_string() + "·",
        "{screen}"
    );
    let short = draw(18);
    assert!(
        short.contains("a approve and restore · Esc cancel · f full text · ↑↓ scroll (more)"),
        "{short}"
    );
}

/// Scenario: Change the last word of a prompt line made of halfwidth katakana with sound marks, which draw wider than their characters add up to, and draw the review in an 80-column terminal, on the change and as the full text. The changed last word must be on screen in both, not cut off at the popup's edge.
#[spec("config-trust/prompt/005")]
#[test]
fn prompt_005_wide_character_groups_do_not_push_text_off_the_edge() {
    let line = |word: &str| format!("{} {word}", "ｶﾞ".repeat(60));
    let team = |word: &str| orchestration(vec![role("orchestrator", "claude", &line(word))]);
    let changed = view(Some(&team("slowly")), &team("quickly"));
    let screen = text(&changed, PromptAction::Start, 0, 80, 40);
    for want in ["slowly", "quickly"] {
        assert!(screen.contains(want), "missing {want:?}:\n{screen}");
    }
    let marks = |screen: &str| screen.matches('ｶ').count();
    assert_eq!(marks(&screen), 120, "{screen}");
    let full = full_text(&changed, 80, 40);
    assert!(full.contains("quickly"), "{full}");
    assert_eq!(marks(&full), 60, "{full}");
}

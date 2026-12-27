//! Issue #3041: size limits for the agent instructions, so that they do not
//! grow back after a trim. Agents load `CLAUDE.md` in every session and a skill
//! on every run of it, and nothing else notices when one of them doubles.
//!
//! Tests only. They live in this crate because a Markdown-only change runs
//! every xtask package's tests (`affected_checks`), and not the root package's.
//!
//! A role prompt is measured where it is written: `anthropic` and `GPT` inherit
//! `mixed`'s, so only a variant that overrides one needs a limit of its own.
//!
//! Sizes are bytes, because that is the unit in which Codex cuts `CLAUDE.md`.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::paths::slash_path;

    /// The most bytes each file may hold.
    ///
    /// **The margin:** a limit is the size when it was set plus 5%, rounded up
    /// to the next 100 bytes ([`limit_for`]). A failure for a missing entry
    /// prints the row to add. Raising a limit is the maintainer's decision;
    /// lower one after a trim.
    const LIMITS: &[(&str, usize)] = &[
        ("CLAUDE.md", 21_800),
        (".dot-agent-deck.toml mixed/orchestrator", 8_800),
        (".dot-agent-deck.toml mixed/coder", 900),
        (".dot-agent-deck.toml mixed/reviewer", 500),
        (".dot-agent-deck.toml mixed/auditor", 500),
        (".dot-agent-deck.toml mixed/tester", 2_100),
        (".dot-agent-deck.toml mixed/release", 1_900),
        (".claude/skills/code-cleanup/SKILL.md", 27_500),
        (".claude/skills/cross-version/SKILL.md", 6_700),
        (".claude/skills/dispatch-base/SKILL.md", 10_800),
        (".claude/skills/dispatch-shape/SKILL.md", 5_400),
        (".claude/skills/docs-screenshots-review/SKILL.md", 7_300),
        (".claude/skills/dot-ai-changelog-fragment/SKILL.md", 4_600),
        (
            ".claude/skills/dot-ai-request-dot-ai-feature/SKILL.md",
            2_900,
        ),
        (".claude/skills/feature-removal/SKILL.md", 8_000),
        (".claude/skills/issue-claim/SKILL.md", 10_700),
        (".claude/skills/issue-queue/SKILL.md", 27_900),
        (".claude/skills/land-prs/SKILL.md", 20_800),
        (".claude/skills/merge-pr/SKILL.md", 23_200),
        (".claude/skills/pr-create/SKILL.md", 16_000),
        (".claude/skills/pr-review-queue/SKILL.md", 26_100),
        (".claude/skills/prd-close/SKILL.md", 2_600),
        (".claude/skills/prd-create/SKILL.md", 3_700),
        (".claude/skills/prd-full/SKILL.md", 3_100),
        (".claude/skills/prd-next/SKILL.md", 1_900),
        (".claude/skills/prd-queue/SKILL.md", 19_200),
        (".claude/skills/prd-start/SKILL.md", 9_600),
        (".claude/skills/prd-start/issue-prd.md", 6_700),
        (".claude/skills/prd-update-decisions/SKILL.md", 2_100),
        (".claude/skills/prd-update-progress/SKILL.md", 3_400),
        (".claude/skills/prds-get/SKILL.md", 1_200),
        (".claude/skills/publish-docs/SKILL.md", 6_700),
        (".claude/skills/reproduce-first/SKILL.md", 6_700),
        (".claude/skills/run-dot-agent-deck/SKILL.md", 4_300),
        (".claude/skills/tag-release/SKILL.md", 42_800),
        (".claude/skills/unit-task/SKILL.md", 11_300),
        (".claude/skills/user-docs/SKILL.md", 4_100),
        (".claude/skills/verify-pr/SKILL.md", 18_800),
        (".claude/skills/verify-pr/checklist.md", 7_600),
        (".claude/skills/worktree-prd/SKILL.md", 1_500),
    ];

    /// Codex reads this many bytes of `CLAUDE.md` (through `AGENTS.md`) and
    /// drops the rest without a warning: its `project_doc_max_bytes` default.
    /// The `tester` role runs Codex.
    const CODEX_CUTS_AT: usize = 32_768;

    const CLAUDE_MD: &str = "CLAUDE.md";
    const SKILLS: &str = ".claude/skills";
    const CONFIG: &str = ".dot-agent-deck.toml";

    fn limit_for(size: usize) -> usize {
        (size * 105).div_ceil(10_000) * 100
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("xtask/linkage-check sits two levels below the workspace root")
            .to_path_buf()
    }

    /// The size of a file with LF line endings, whatever the checkout has.
    fn lf_size(path: &Path) -> usize {
        std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
            .replace("\r\n", "\n")
            .len()
    }

    /// Every Markdown file under `dir`, at any depth, as (path from `root`, size).
    fn markdown_under(root: &Path, dir: &Path, out: &mut Vec<(String, usize)>) {
        for entry in
            std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        {
            let path = entry.expect("a readable directory entry").path();
            if path.is_dir() {
                markdown_under(root, &path, out);
            } else if path.extension().is_some_and(|e| e == "md") {
                let relative = path.strip_prefix(root).expect("walked from the root");
                out.push((slash_path(relative), lf_size(&path)));
            }
        }
    }

    /// Every `prompt_template` the config writes out, as
    /// (`.dot-agent-deck.toml <orchestration>/<role>`, size of the parsed text).
    fn role_prompts(config: &str) -> Vec<(String, usize)> {
        let doc: toml_edit::DocumentMut = config.parse().expect("the config parses as TOML");
        let mut out = Vec::new();
        for orchestration in doc["orchestrations"]
            .as_array_of_tables()
            .expect("`[[orchestrations]]` tables")
        {
            let name = orchestration["name"].as_str().expect("a string name");
            for role in orchestration["roles"]
                .as_array_of_tables()
                .expect("`[[orchestrations.roles]]` tables")
            {
                let role_name = role["name"].as_str().expect("a string name");
                if let Some(prompt) = role.get("prompt_template") {
                    let prompt = prompt.as_str().expect("a string prompt");
                    out.push((
                        format!("{CONFIG} {name}/{role_name}"),
                        prompt.replace("\r\n", "\n").len(),
                    ));
                }
            }
        }
        out
    }

    /// Everything that needs a limit, with its size.
    fn instructions(root: &Path) -> Vec<(String, usize)> {
        let mut out = vec![(CLAUDE_MD.to_string(), lf_size(&root.join(CLAUDE_MD)))];
        markdown_under(root, &root.join(SKILLS), &mut out);
        let config = std::fs::read_to_string(root.join(CONFIG)).expect("the config is readable");
        out.extend(role_prompts(&config));
        out.sort();
        out
    }

    /// One line per text over its limit, text without a limit, and limit
    /// without a text.
    fn check(sizes: &[(String, usize)], limits: &[(&str, usize)]) -> Result<(), String> {
        let mut problems = Vec::new();
        for (name, size) in sizes {
            match limits.iter().find(|(limited, _)| limited == name) {
                Some((_, limit)) if size > limit => problems.push(format!(
                    "{name}: {size} bytes, limit {limit}, {} over",
                    size - limit
                )),
                Some(_) => {}
                None => problems.push(format!(
                    "{name}: {size} bytes and no limit; add (\"{name}\", {})",
                    limit_for(*size)
                )),
            }
        }
        for (name, _) in limits {
            if !sizes.iter().any(|(present, _)| present == name) {
                problems.push(format!(
                    "{name}: has a limit but no longer exists; delete its entry"
                ));
            }
        }
        if problems.is_empty() {
            return Ok(());
        }
        Err(format!(
            "Agent instructions and their size limits disagree (LIMITS in \
             xtask/linkage-check/src/instruction_size_limits.rs):\n  {}\n\
             Make room by shortening the text, or by moving detail to docs/develop/ or to the \
             skill that owns the procedure. Raising a limit is the maintainer's decision: do not \
             raise one to make this pass.",
            problems.join("\n  ")
        ))
    }

    /// THE GUARD, over the real checkout.
    #[test]
    fn agent_instructions_fit_their_size_limits() {
        let sizes = instructions(&repo_root());
        assert!(
            sizes.len() > 20,
            "found only {} instruction files; has {SKILLS} moved?",
            sizes.len()
        );
        if let Err(why) = check(&sizes, LIMITS) {
            panic!("{why}");
        }
    }

    /// `CLAUDE.md`'s own limit stays under Codex's cut, whatever it is raised to.
    #[test]
    fn the_claude_md_limit_stays_under_what_codex_reads() {
        let (_, limit) = LIMITS
            .iter()
            .find(|(name, _)| *name == CLAUDE_MD)
            .expect("CLAUDE.md has a limit");
        assert!(
            *limit <= CODEX_CUTS_AT,
            "CLAUDE.md's limit is {limit} bytes, but Codex, which the tester role runs, reads \
             only the first {CODEX_CUTS_AT} and drops the rest without a warning, so the last \
             rules would never reach it. Move a situational rule to a skill instead."
        );
    }

    /// The table holds each name once, so no row is ignored behind another.
    #[test]
    fn no_text_has_two_limits() {
        let mut names: Vec<_> = LIMITS.iter().map(|(name, _)| name).collect();
        names.sort();
        let rows = names.len();
        names.dedup();
        assert_eq!(names.len(), rows, "LIMITS names a text twice");
    }

    /// Each way to fail is reported, all of them at once, and a text exactly at
    /// its limit passes.
    #[test]
    fn over_the_limit_missing_and_stale_entries_all_fail() {
        let sizes = [
            ("at-limit".to_string(), 100),
            ("over".to_string(), 101),
            ("new".to_string(), 1_000),
        ];
        let limits = [("at-limit", 100), ("over", 100), ("gone", 100)];
        let why = check(&sizes, &limits).unwrap_err();
        for expected in [
            "over: 101 bytes, limit 100, 1 over",
            "new: 1000 bytes and no limit; add (\"new\", 1100)",
            "gone: has a limit but no longer exists; delete its entry",
            "docs/develop/",
            "Raising a limit is the maintainer's decision",
        ] {
            assert!(why.contains(expected), "missing {expected:?} in:\n{why}");
        }
        assert!(!why.contains("at-limit"), "{why}");
        check(&sizes[..1], &limits[..1]).unwrap();
        assert_eq!([limit_for(1_000), limit_for(20_414)], [1_100, 21_500]);
    }

    /// An inherited prompt is not listed again; one a variant writes itself is.
    #[test]
    fn role_prompts_are_measured_where_they_are_written() {
        let config = r#"
[[orchestrations]]
name = "base"
[[orchestrations.roles]]
name = "coder"
prompt_template = """
four"""
[[orchestrations.roles]]
name = "tester"
prompt_template = "abc"
[[orchestrations]]
name = "variant"
extends = "base"
[[orchestrations.roles]]
name = "coder"
command = "x"
[[orchestrations.roles]]
name = "tester"
prompt_template = "abcde"
"#;
        assert_eq!(
            role_prompts(config),
            [
                (format!("{CONFIG} base/coder"), 4),
                (format!("{CONFIG} base/tester"), 3),
                (format!("{CONFIG} variant/tester"), 5),
            ]
        );
    }
}

//! Mechanical grading of one answer against one question. No model is asked
//! whether an answer is right.
//!
//! Only the reply's final answer is graded: the text after the last line that
//! begins with [`MARKER`], trimmed, and at most [`MAX_ANSWER_CHARS`]
//! characters. Reasoning before that line cannot rescue or sink the grade, a
//! reply with no marker is wrong, and so is a final answer over the bound,
//! which is what stops a dump of every page from passing.

use crate::questions::Question;
use regex::Regex;
use serde::Serialize;

/// The marker that opens the final answer; [`crate::agent::prompt`] asks for it.
pub const MARKER: &str = "ANSWER:";

/// The longest final answer, in Unicode characters, that is graded at all.
pub const MAX_ANSWER_CHARS: usize = 400;

/// The answer as it is graded: backticks removed, every run of whitespace
/// collapsed to one space, and lowercased. The same normalization is applied
/// to each expectation, so `Ctrl+D` matches `ctrl+d` and a command split over a
/// line break still matches.
pub fn normalize(text: &str) -> String {
    normalize_with(text, false)
}

/// [`normalize`], keeping case when `case_sensitive` is set (a question whose
/// answer turns on a flag's case, such as `git branch -D`).
pub fn normalize_with(text: &str, case_sensitive: bool) -> String {
    let collapsed = text
        .replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if case_sensitive {
        collapsed
    } else {
        collapsed.to_lowercase()
    }
}

/// The final answer of `reply`: everything after the last line that begins
/// with [`MARKER`] (leading whitespace and Markdown emphasis or heading marks
/// before it are allowed, as is emphasis right after it), trimmed. `None` when
/// no line carries the marker.
pub fn final_answer(reply: &str) -> Option<String> {
    let lines: Vec<&str> = reply.lines().collect();
    let (index, rest) = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let opened = line.trim_start_matches(|c: char| c.is_whitespace() || "*_#>".contains(c));
        opened.strip_prefix(MARKER).map(|rest| (i, rest))
    })?;
    let mut block = rest.trim_start_matches(['*', '_']).to_string();
    for line in &lines[index + 1..] {
        block.push('\n');
        block.push_str(line);
    }
    Some(block.trim().to_string())
}

/// Why an answer was graded the way it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Grade {
    pub correct: bool,
    /// The graded text: the reply's final answer, when it has one.
    pub final_answer: Option<String>,
    /// The reply has no line beginning with `ANSWER:`.
    pub no_final_answer: bool,
    /// The final answer is longer than [`MAX_ANSWER_CHARS`] characters.
    pub too_long: bool,
    /// `all` entries the answer lacks.
    pub missing: Vec<String>,
    /// Set when `any` is non-empty and none of its entries appears.
    pub missing_any: bool,
    /// `none` entries the answer contains.
    pub rejected: Vec<String>,
    /// `regex` patterns that did not match.
    pub unmatched: Vec<String>,
    /// `forbidden_regex` patterns that matched.
    pub forbidden: Vec<String>,
}

/// Grade `reply` against `q`: find its final answer, then match the
/// expectations against that answer alone. A pattern that does not compile
/// counts against the answer (unmatched, or forbidden);
/// [`crate::questions::parse`] refuses one before a run.
pub fn grade(q: &Question, reply: &str) -> Grade {
    let Some(answer) = final_answer(reply) else {
        return Grade {
            no_final_answer: true,
            ..Grade::default()
        };
    };
    if answer.chars().count() > MAX_ANSWER_CHARS {
        return Grade {
            final_answer: Some(answer),
            too_long: true,
            ..Grade::default()
        };
    }
    let cs = q.case_sensitive;
    let text = normalize_with(&answer, cs);
    let has = |s: &String| text.contains(&normalize_with(s, cs));
    let matches = |p: &String| {
        let pattern = if cs { p.clone() } else { format!("(?i:{p})") };
        Regex::new(&pattern).map(|re| re.is_match(&text))
    };
    let missing: Vec<String> = q.all.iter().filter(|s| !has(s)).cloned().collect();
    let missing_any = !q.any.is_empty() && !q.any.iter().any(has);
    let rejected: Vec<String> = q.none.iter().filter(|s| has(s)).cloned().collect();
    let unmatched: Vec<String> = q
        .regex
        .iter()
        .filter(|p| !matches(p).unwrap_or(false))
        .cloned()
        .collect();
    let forbidden: Vec<String> = q
        .forbidden_regex
        .iter()
        .filter(|p| matches(p).unwrap_or(true))
        .cloned()
        .collect();
    Grade {
        correct: missing.is_empty()
            && !missing_any
            && rejected.is_empty()
            && unmatched.is_empty()
            && forbidden.is_empty(),
        final_answer: Some(answer),
        no_final_answer: false,
        too_long: false,
        missing,
        missing_any,
        rejected,
        unmatched,
        forbidden,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q() -> Question {
        Question {
            id: "closing-agents-01".into(),
            page: "closing-agents".into(),
            question: "?".into(),
            all: vec!["dot-agent-deck close".into()],
            any: vec![],
            none: vec![],
            regex: vec![],
            case_sensitive: false,
            forbidden_regex: vec![],
        }
    }

    #[test]
    fn normalize_drops_backticks_collapses_whitespace_and_lowercases() {
        assert_eq!(
            normalize("Run `dot-agent-deck\n   close`  NOW"),
            "run dot-agent-deck close now"
        );
    }

    #[test]
    fn all_needs_every_entry() {
        let mut q = q();
        q.all.push("--force".into());
        let g = grade(&q, "ANSWER: Use `dot-agent-deck close <unit>`.");
        assert!(!g.correct);
        assert_eq!(g.missing, vec!["--force".to_string()]);
        assert!(grade(&q, "ANSWER: dot-agent-deck close x --force").correct);
    }

    #[test]
    fn matching_ignores_case_backticks_and_line_breaks() {
        assert!(grade(&q(), "ANSWER:\n```\nDot-Agent-Deck   CLOSE fix-bug\n```").correct);
        assert!(grade(&q(), "ANSWER: `dot-agent-deck`\nclose").correct);
    }

    #[test]
    fn any_needs_one_entry() {
        let mut q = q();
        q.all.clear();
        q.any = vec!["Ctrl+D".into(), "Ctrl-D".into()];
        assert!(grade(&q, "ANSWER: press ctrl-d").correct);
        let g = grade(&q, "ANSWER: press Enter");
        assert!(!g.correct && g.missing_any);
    }

    #[test]
    fn none_rejects_an_otherwise_right_answer() {
        let mut q = q();
        q.none = vec!["dot-agent-deck stop".into()];
        let g = grade(&q, "ANSWER: dot-agent-deck close, or dot-agent-deck stop");
        assert!(!g.correct);
        assert_eq!(g.rejected, vec!["dot-agent-deck stop".to_string()]);
    }

    #[test]
    fn regex_runs_on_the_normalized_answer() {
        let mut q = q();
        q.all.clear();
        q.regex = vec![r"ctrl\s*[+-]\s*d".into()];
        assert!(grade(&q, "ANSWER: Press `Ctrl + D`").correct);
        let g = grade(&q, "ANSWER: Press Ctrl+C");
        assert!(!g.correct);
        assert_eq!(g.unmatched.len(), 1);
    }

    #[test]
    fn an_empty_answer_is_wrong() {
        assert!(!grade(&q(), "").correct);
        assert!(!grade(&q(), "ANSWER:").correct);
    }

    #[test]
    fn the_final_answer_tolerates_markdown_around_the_marker() {
        assert_eq!(
            final_answer("Looked it up.\n**ANSWER:** `dot-agent-deck close`").as_deref(),
            Some("`dot-agent-deck close`")
        );
        assert_eq!(final_answer("  ANSWER: a\nb\n").as_deref(), Some("a\nb"));
        assert_eq!(final_answer("answer: lower case is not the marker"), None);
        let g = grade(&q(), "dot-agent-deck close");
        assert!(!g.correct && g.no_final_answer);
    }

    #[test]
    fn case_sensitive_questions_keep_case_in_answer_and_expectations() {
        let mut q = q();
        q.all = vec!["git branch -D".into()];
        q.case_sensitive = true;
        assert!(grade(&q, "ANSWER: `git branch -D x`").correct);
        assert!(!grade(&q, "ANSWER: git branch -d x").correct);
    }

    #[test]
    fn forbidden_regex_rejects_and_names_the_pattern() {
        let mut q = q();
        q.forbidden_regex = vec![r"\bstop\b".into()];
        let g = grade(&q, "ANSWER: dot-agent-deck close, never STOP");
        assert!(!g.correct);
        assert_eq!(g.forbidden, vec![r"\bstop\b".to_string()]);
    }
}

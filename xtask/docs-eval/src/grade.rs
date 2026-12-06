//! Mechanical grading of one answer against one question. No model is asked
//! whether an answer is right.

use crate::questions::Question;
use regex::Regex;
use serde::Serialize;

/// The answer as it is graded: backticks removed, every run of whitespace
/// collapsed to one space, and lowercased. The same normalization is applied
/// to each expectation, so `Ctrl+D` matches `ctrl+d` and a command split over a
/// line break still matches.
pub fn normalize(text: &str) -> String {
    text.replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Why an answer was graded the way it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Grade {
    pub correct: bool,
    /// `all` entries the answer lacks.
    pub missing: Vec<String>,
    /// Set when `any` is non-empty and none of its entries appears.
    pub missing_any: bool,
    /// `none` entries the answer contains.
    pub rejected: Vec<String>,
    /// `regex` patterns that did not match.
    pub unmatched: Vec<String>,
}

/// Grade `answer` against `q`. A pattern in `regex` that does not compile
/// counts as unmatched; [`crate::questions::parse`] refuses one before a run.
pub fn grade(q: &Question, answer: &str) -> Grade {
    let text = normalize(answer);
    let has = |s: &String| text.contains(&normalize(s));
    let missing: Vec<String> = q.all.iter().filter(|s| !has(s)).cloned().collect();
    let missing_any = !q.any.is_empty() && !q.any.iter().any(has);
    let rejected: Vec<String> = q.none.iter().filter(|s| has(s)).cloned().collect();
    let unmatched: Vec<String> = q
        .regex
        .iter()
        .filter(|p| !Regex::new(p).is_ok_and(|re| re.is_match(&text)))
        .cloned()
        .collect();
    Grade {
        correct: missing.is_empty() && !missing_any && rejected.is_empty() && unmatched.is_empty(),
        missing,
        missing_any,
        rejected,
        unmatched,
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
        let g = grade(&q, "Use `dot-agent-deck close <unit>`.");
        assert!(!g.correct);
        assert_eq!(g.missing, vec!["--force".to_string()]);
        assert!(grade(&q, "dot-agent-deck close x --force").correct);
    }

    #[test]
    fn matching_ignores_case_backticks_and_line_breaks() {
        assert!(grade(&q(), "```\nDot-Agent-Deck   CLOSE fix-bug\n```").correct);
        assert!(grade(&q(), "`dot-agent-deck`\nclose").correct);
    }

    #[test]
    fn any_needs_one_entry() {
        let mut q = q();
        q.all.clear();
        q.any = vec!["Ctrl+D".into(), "Ctrl-D".into()];
        assert!(grade(&q, "press ctrl-d").correct);
        let g = grade(&q, "press Enter");
        assert!(!g.correct && g.missing_any);
    }

    #[test]
    fn none_rejects_an_otherwise_right_answer() {
        let mut q = q();
        q.none = vec!["dot-agent-deck stop".into()];
        let g = grade(&q, "dot-agent-deck close, or dot-agent-deck stop");
        assert!(!g.correct);
        assert_eq!(g.rejected, vec!["dot-agent-deck stop".to_string()]);
    }

    #[test]
    fn regex_runs_on_the_normalized_answer() {
        let mut q = q();
        q.all.clear();
        q.regex = vec![r"ctrl\s*[+-]\s*d".into()];
        assert!(grade(&q, "Press `Ctrl + D`").correct);
        let g = grade(&q, "Press Ctrl+C");
        assert!(!g.correct);
        assert_eq!(g.unmatched.len(), 1);
    }

    #[test]
    fn an_empty_answer_is_wrong() {
        assert!(!grade(&q(), "").correct);
    }
}

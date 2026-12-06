//! The committed question set (`xtask/docs-eval/questions.toml`) and its
//! validation.
//!
//! Each `[[question]]` names the published page its answer lives on (`page`, a
//! slug from `docs/published.toml`), the question as a user would ask it, and
//! what a correct answer must contain. `page` is reporting metadata: when a page
//! is split or renamed it follows the answer. The question and its expectations
//! are the yardstick and stay as they are; a regression is fixed in the docs.

use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;

/// One question of the set.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Question {
    /// Stable identifier, `<page slug with / replaced by ->-NN`.
    pub id: String,
    /// The slug of the published page the answer lives on.
    pub page: String,
    /// The question, in the user's words.
    pub question: String,
    /// Every string must appear in the answer.
    #[serde(default)]
    pub all: Vec<String>,
    /// When non-empty, at least one must appear.
    #[serde(default)]
    pub any: Vec<String>,
    /// None may appear.
    #[serde(default)]
    pub none: Vec<String>,
    /// Every pattern must match the normalized answer.
    #[serde(default)]
    pub regex: Vec<String>,
    /// Signature scaffold for the stricter grader; matching is not implemented yet.
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub forbidden_regex: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionFile {
    #[serde(default)]
    question: Vec<Question>,
}

/// Whether question `id` may belong to the page whose id prefix is
/// `page_prefix` (the slug with `/` as `-`, plus a trailing `-`). It may when
/// it starts with that prefix, or when the page was split out of the page the
/// id names: the set is frozen, so a split moves a question's `page` and keeps
/// its id (`troubleshooting-02` on page `troubleshooting-agents`). The id's
/// page part is the id without its trailing `-<number>`.
fn id_fits_page(id: &str, page_prefix: &str) -> bool {
    if id.starts_with(page_prefix) {
        return true;
    }
    let stem = match id.rsplit_once('-') {
        Some((stem, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => return false,
    };
    !stem.is_empty() && page_prefix.starts_with(&format!("{stem}-"))
}

/// Parse and validate a question file.
///
/// Refused: a duplicate id, an id that does not start with its page's
/// prefix (or with the prefix of the page it was split from: see
/// [`id_fits_page`]), an empty question, a question with nothing to grade
/// (`all`, `any` and `regex` all empty), an empty expectation string, an
/// expectation holding a backtick (answers are graded with backticks removed,
/// so it could never match), and a regex that does not compile.
pub fn parse(text: &str) -> Result<Vec<Question>, String> {
    let file: QuestionFile =
        toml::from_str(text).map_err(|e| format!("question file does not parse: {e}"))?;
    let mut ids = BTreeSet::new();
    for q in &file.question {
        if !ids.insert(q.id.as_str()) {
            return Err(format!("duplicate question id `{}`", q.id));
        }
        let prefix = format!("{}-", q.page.replace('/', "-"));
        if !id_fits_page(&q.id, &prefix) {
            return Err(format!(
                "question `{}`: its id must start with `{prefix}` (from page `{}`)",
                q.id, q.page
            ));
        }
        if q.question.trim().is_empty() {
            return Err(format!("question `{}` has no question text", q.id));
        }
        if q.all.is_empty() && q.any.is_empty() && q.regex.is_empty() {
            return Err(format!(
                "question `{}` has nothing to grade: `all`, `any` and `regex` are all empty",
                q.id
            ));
        }
        for s in q.all.iter().chain(&q.any).chain(&q.none) {
            if s.trim().is_empty() {
                return Err(format!("question `{}` has an empty expectation", q.id));
            }
            if s.contains('`') {
                return Err(format!(
                    "question `{}`: expectation {s:?} holds a backtick, which answers are \
                     graded without",
                    q.id
                ));
            }
        }
        for pattern in &q.regex {
            Regex::new(pattern)
                .map_err(|e| format!("question `{}`: regex {pattern:?}: {e}", q.id))?;
        }
    }
    Ok(file.question)
}

/// Check the set against the published pages: every page has at least one
/// question and every question names a published page.
pub fn check_coverage(questions: &[Question], slugs: &[String]) -> Result<(), String> {
    let published: BTreeSet<&str> = slugs.iter().map(String::as_str).collect();
    let asked: BTreeSet<&str> = questions.iter().map(|q| q.page.as_str()).collect();
    let mut problems = Vec::new();
    for q in questions {
        if !published.contains(q.page.as_str()) {
            problems.push(format!(
                "question `{}` names page `{}`, which docs/published.toml does not list",
                q.id, q.page
            ));
        }
    }
    for slug in slugs {
        if !asked.contains(slug.as_str()) {
            problems.push(format!("published page `{slug}` has no question"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// Whether `q` is selected by any of `filters`: a filter selects a question by
/// its exact id, by its page's slug, or by a prefix of either (so
/// `desktop/` selects every desktop page). No filters selects everything.
pub fn selected(q: &Question, filters: &[String]) -> bool {
    filters.is_empty()
        || filters
            .iter()
            .any(|f| q.id.starts_with(f.as_str()) || q.page.starts_with(f.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = r#"
[[question]]
id = "closing-agents-01"
page = "closing-agents"
question = "How do I stop a unit?"
all = ["dot-agent-deck close"]
"#;

    #[test]
    fn parses_a_minimal_question_with_defaults() {
        let qs = parse(ONE).unwrap();
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].all, vec!["dot-agent-deck close".to_string()]);
        assert!(qs[0].any.is_empty() && qs[0].none.is_empty() && qs[0].regex.is_empty());
    }

    #[test]
    fn refuses_a_duplicate_id() {
        let text = format!("{ONE}{ONE}");
        assert!(parse(&text).unwrap_err().contains("duplicate"));
    }

    /// Scenario: Move a question to a split page while preserving its frozen ID.
    #[test]
    fn a_page_move_keeps_the_frozen_id() {
        let text = ONE.replace("page = \"closing-agents\"", "page = \"closing-reference\"");
        let qs = parse(&text).expect("a page move must preserve the frozen ID");
        assert_eq!(qs[0].id, "closing-agents-01");
        assert_eq!(qs[0].page, "closing-reference");
    }

    /// Scenario: Unsafe IDs must be refused before they can become transcript filenames.
    #[test]
    fn unsafe_ids_are_refused_independently_of_page() {
        for id in [
            "closing-agents-../escape",
            "closing-agents-/escape",
            "closing-agents-",
            "closing-agents-a b",
            "closing-agents-01\\escape",
        ] {
            let text = ONE.replace("closing-agents-01", id);
            assert!(parse(&text).is_err(), "unsafe ID accepted: {id:?}");
        }
    }

    /// Scenario: A malformed forbidden regex must fail question-file validation.
    #[test]
    fn invalid_forbidden_regex_is_refused() {
        assert!(parse(&format!("{ONE}forbidden_regex = ['(']\n")).is_err());
    }

    #[test]
    fn keeps_the_id_of_the_page_a_question_was_split_from() {
        let split = ONE.replace(
            "page = \"closing-agents\"",
            "page = \"closing-agents-units\"",
        );
        assert!(parse(&split).is_ok());
        let nested = ONE
            .replace("closing-agents-01", "desktop-voice-02")
            .replace(
                "page = \"closing-agents\"",
                "page = \"desktop/voice-typing\"",
            );
        assert!(parse(&nested).is_ok());
        // A sibling page that only shares a leading word with the id's page does not qualify.
        let unrelated = ONE.replace("page = \"closing-agents\"", "page = \"closing-other\"");
        assert!(parse(&unrelated).unwrap_err().contains("must start with"));
        let no_number = ONE.replace("closing-agents-01", "closing-agents-x");
        let no_number = no_number.replace(
            "page = \"closing-agents\"",
            "page = \"closing-agents-units\"",
        );
        assert!(parse(&no_number).unwrap_err().contains("must start with"));
    }

    #[test]
    fn a_nested_slug_uses_dashes_in_its_id() {
        let text = ONE
            .replace("closing-agents-01", "desktop-voice-01")
            .replace("page = \"closing-agents\"", "page = \"desktop/voice\"");
        assert!(parse(&text).is_ok());
    }

    #[test]
    fn refuses_a_question_with_nothing_to_grade() {
        let text = ONE.replace("all = [\"dot-agent-deck close\"]", "none = [\"x\"]");
        assert!(parse(&text).unwrap_err().contains("nothing to grade"));
    }

    #[test]
    fn refuses_a_backtick_in_an_expectation() {
        let text = ONE.replace("dot-agent-deck close", "`dot-agent-deck close`");
        assert!(parse(&text).unwrap_err().contains("backtick"));
    }

    #[test]
    fn refuses_a_regex_that_does_not_compile() {
        let text = format!("{ONE}regex = ['(unclosed']\n");
        assert!(parse(&text).unwrap_err().contains("regex"));
    }

    #[test]
    fn refuses_an_unknown_field() {
        let text = format!("{ONE}expected = \"x\"\n");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn coverage_names_an_unasked_page_and_an_unpublished_one() {
        let qs = parse(ONE).unwrap();
        let err = check_coverage(&qs, &["license".to_string()]).unwrap_err();
        assert!(err.contains("`license` has no question"), "{err}");
        assert!(err.contains("names page `closing-agents`"), "{err}");
        assert!(check_coverage(&qs, &["closing-agents".to_string()]).is_ok());
    }

    #[test]
    fn filters_select_by_id_page_or_prefix() {
        let q = &parse(ONE).unwrap()[0];
        assert!(selected(q, &[]));
        assert!(selected(q, &["closing-agents".to_string()]));
        assert!(selected(q, &["closing-agents-01".to_string()]));
        assert!(selected(q, &["closing".to_string()]));
        assert!(!selected(q, &["orchestration".to_string()]));
    }
}

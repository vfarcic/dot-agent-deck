//! The result of a run: one record per question, the totals, the score per
//! page and the size of every published page, as JSON and as a Markdown
//! summary.

use crate::grade::Grade;
use crate::transcript::Usage;
use serde::Serialize;
use std::collections::BTreeMap;

/// One question's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct QuestionResult {
    pub id: String,
    pub page: String,
    pub question: String,
    pub correct: bool,
    pub answer: String,
    pub grade: Grade,
    /// Site-relative files the agent read or searched, first occurrence first.
    pub files_read: Vec<String>,
    pub tool_calls: Vec<String>,
    pub bytes_read: u64,
    pub usage: Usage,
    /// The run ended before its final usage total (a timeout), so `usage` is
    /// what its transcript got through and it may have been billed for more.
    pub usage_incomplete: bool,
    pub cost_usd: f64,
    pub num_turns: u64,
    pub duration_ms: u64,
    /// Why the run did not complete normally (timeout, cancellation, spawn
    /// failure, the agent's own error), or that its transcript or stderr could
    /// not be written; a correct answer keeps `correct` but still counts in
    /// `errors`.
    pub error: Option<String>,
}

/// The size of one published file, with tokens approximated as bytes / 4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageSize {
    /// A page slug, or an `llms` file (`llms.txt`, `llms-full.txt`,
    /// `llms-<area>.txt`).
    pub name: String,
    pub bytes: u64,
    pub approx_tokens: u64,
}

impl PageSize {
    pub fn new(name: impl Into<String>, bytes: u64) -> Self {
        Self {
            name: name.into(),
            bytes,
            approx_tokens: bytes / 4,
        }
    }
}

/// The score of the questions whose answer lives on one page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageScore {
    pub page: String,
    pub correct: usize,
    pub total: usize,
    pub tokens: u64,
    pub bytes_read: u64,
}

/// The whole run.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub started: String,
    pub model: String,
    /// `git rev-parse HEAD` of the checkout the docs were built from, and
    /// whether `docs/` had uncommitted changes, both observed just before the
    /// site was built.
    pub commit: String,
    pub docs_dirty: bool,
    /// Whether the HEAD or the `docs/` dirty bit observed at the end of the
    /// run differs from the observation made before the site was built. An
    /// observation, not a content check: an edit to an already-dirty `docs/`
    /// is not seen.
    pub source_changed: bool,
    pub correct: usize,
    pub total: usize,
    pub usage: Usage,
    pub total_tokens: u64,
    pub bytes_read: u64,
    pub cost_usd: f64,
    pub errors: usize,
    /// Runs whose token usage is incomplete; the token totals undercount them.
    pub usage_incomplete: usize,
    pub per_page: Vec<PageScore>,
    /// Every published page plus every `llms` file, largest
    /// first, then the total of the pages alone.
    pub page_sizes: Vec<PageSize>,
    pub published_pages_bytes: u64,
    pub results: Vec<QuestionResult>,
}

/// What identifies a run: when it started, the model, and the docs it graded.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub started: String,
    pub model: String,
    /// `git rev-parse HEAD` of the checkout the docs were built from.
    pub commit: String,
    /// Whether `docs/` had uncommitted changes.
    pub docs_dirty: bool,
}

impl Report {
    /// Totals and per-page scores from `results`. `page_order` is the
    /// manifest order the per-page table follows; pages with no result in
    /// this run are left out of it.
    pub fn new(
        info: RunInfo,
        mut results: Vec<QuestionResult>,
        page_order: &[String],
        mut page_sizes: Vec<PageSize>,
        published_pages_bytes: u64,
    ) -> Self {
        results.sort_by(|a, b| a.id.cmp(&b.id));
        let mut usage = Usage::default();
        let mut by_page: BTreeMap<&str, PageScore> = BTreeMap::new();
        for r in &results {
            usage.add(&r.usage);
            let s = by_page.entry(r.page.as_str()).or_insert_with(|| PageScore {
                page: r.page.clone(),
                correct: 0,
                total: 0,
                tokens: 0,
                bytes_read: 0,
            });
            s.total += 1;
            s.correct += usize::from(r.correct);
            s.tokens += r.usage.total();
            s.bytes_read += r.bytes_read;
        }
        let mut per_page: Vec<PageScore> = page_order
            .iter()
            .filter_map(|p| by_page.remove(p.as_str()))
            .collect();
        per_page.extend(by_page.into_values());
        page_sizes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.name.cmp(&b.name)));
        let RunInfo {
            started,
            model,
            commit,
            docs_dirty,
        } = info;
        Self {
            started,
            model,
            commit,
            docs_dirty,
            source_changed: false,
            correct: results.iter().filter(|r| r.correct).count(),
            total: results.len(),
            usage,
            total_tokens: usage.total(),
            bytes_read: results.iter().map(|r| r.bytes_read).sum(),
            cost_usd: results.iter().map(|r| r.cost_usd).sum(),
            errors: results.iter().filter(|r| r.error.is_some()).count(),
            usage_incomplete: results.iter().filter(|r| r.usage_incomplete).count(),
            per_page,
            page_sizes,
            published_pages_bytes,
            results,
        }
    }

    /// The score as a percentage of the questions asked (0 when none were).
    pub fn score_percent(&self) -> f64 {
        percent(self.correct, self.total)
    }

    /// The one-line score, as printed at the end of a run.
    pub fn score_line(&self) -> String {
        format!(
            "docs-eval: {}/{} correct ({:.1}%), {} tokens, {} bytes read, ${:.4}, {} error(s)",
            self.correct,
            self.total,
            percent(self.correct, self.total),
            self.total_tokens,
            self.bytes_read,
            self.cost_usd,
            self.errors
        )
    }

    /// The Markdown summary.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Docs eval\n\n");
        out.push_str(&format!(
            "- Started: {}\n- Model: {}\n- Docs built from: {}{}\n- Score: **{}/{} correct ({:.1}%)**\n- Tokens: {} (input {}, cache write {}, cache read {}, output {})\n- Bytes read by tools: {}\n- Cost reported by the CLI: ${:.4}\n- Runs that errored, timed out, were cancelled or lost an artifact: {}\n\n",
            self.started,
            self.model,
            self.commit,
            if self.docs_dirty { " (docs/ had uncommitted changes)" } else { "" },
            self.correct,
            self.total,
            percent(self.correct, self.total),
            self.total_tokens,
            self.usage.input_tokens,
            self.usage.cache_creation_input_tokens,
            self.usage.cache_read_input_tokens,
            self.usage.output_tokens,
            self.bytes_read,
            self.cost_usd,
            self.errors,
        ));
        if self.source_changed {
            out.push_str(
                "**The source checkout changed during the run**: its HEAD or the dirty state of \
                 `docs/` observed at the end differs from what was observed before the site was \
                 built (the commit above), so do not use this run as before/after evidence.\n\n",
            );
        }
        if self.usage_incomplete > 0 {
            out.push_str(&format!(
                "**Token usage is incomplete for {} run(s)**: they ended before the CLI's final \
                 total, so the token figures count only what their transcripts got through.\n\n",
                self.usage_incomplete
            ));
        }
        out.push_str("## Score per page\n\n| page | correct | tokens | bytes read |\n| --- | --- | --- | --- |\n");
        for p in &self.per_page {
            out.push_str(&format!(
                "| {} | {}/{} | {} | {} |\n",
                p.page, p.correct, p.total, p.tokens, p.bytes_read
            ));
        }
        out.push_str("\n## Wrong answers\n\n");
        let wrong: Vec<&QuestionResult> = self.results.iter().filter(|r| !r.correct).collect();
        if wrong.is_empty() {
            out.push_str("None.\n");
        }
        for r in wrong {
            let mut why = Vec::new();
            if let Some(e) = &r.error {
                why.push(format!("error: {e}"));
            }
            if r.usage_incomplete {
                why.push("usage incomplete".to_string());
            }
            if r.grade.no_final_answer {
                why.push("no final `ANSWER:` line".to_string());
            }
            if r.grade.too_long {
                why.push(format!(
                    "final answer over {} characters",
                    crate::grade::MAX_ANSWER_CHARS
                ));
            }
            if !r.grade.forbidden.is_empty() {
                why.push(format!("forbidden pattern matched {:?}", r.grade.forbidden));
            }
            if !r.grade.missing.is_empty() {
                why.push(format!("missing {:?}", r.grade.missing));
            }
            if r.grade.missing_any {
                why.push("none of `any`".to_string());
            }
            if !r.grade.rejected.is_empty() {
                why.push(format!("contains rejected {:?}", r.grade.rejected));
            }
            if !r.grade.unmatched.is_empty() {
                why.push(format!("regex unmatched {:?}", r.grade.unmatched));
            }
            out.push_str(&format!(
                "- `{}` ({}): {}. Read: {}. Answer: {}\n",
                r.id,
                r.question,
                why.join("; "),
                if r.files_read.is_empty() {
                    "nothing".to_string()
                } else {
                    r.files_read.join(", ")
                },
                one_line(r.grade.final_answer.as_deref().unwrap_or(&r.answer), 300)
            ));
        }
        let passing_errors: Vec<&QuestionResult> = self
            .results
            .iter()
            .filter(|r| r.correct && r.error.is_some())
            .collect();
        if !passing_errors.is_empty() {
            out.push_str("\n## Correct answers whose run reported an error\n\n");
            for r in passing_errors {
                out.push_str(&format!(
                    "- `{}`: {}\n",
                    r.id,
                    r.error.as_deref().unwrap_or_default()
                ));
            }
        }
        out.push_str("\n## Published page sizes\n\nTokens are approximated as bytes / 4.\n\n| file | bytes | ~tokens |\n| --- | --- | --- |\n");
        for s in &self.page_sizes {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                s.name, s.bytes, s.approx_tokens
            ));
        }
        out.push_str(&format!(
            "| **all published pages** | {} | {} |\n",
            self.published_pages_bytes,
            self.published_pages_bytes / 4
        ));
        out
    }
}

fn percent(n: usize, d: usize) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 * 100.0 / d as f64
    }
}

/// `text` on one line, cut to at most `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(id: &str, page: &str, correct: bool, tokens: u64, bytes: u64) -> QuestionResult {
        QuestionResult {
            id: id.into(),
            page: page.into(),
            question: format!("question {id}?"),
            correct,
            answer: "an\nanswer".into(),
            grade: Grade {
                correct,
                missing: if correct { vec![] } else { vec!["x".into()] },
                ..Grade::default()
            },
            files_read: vec!["llms.txt".into()],
            tool_calls: vec![],
            bytes_read: bytes,
            usage: Usage {
                input_tokens: tokens,
                ..Usage::default()
            },
            usage_incomplete: false,
            cost_usd: 0.01,
            num_turns: 2,
            duration_ms: 1000,
            error: None,
        }
    }

    fn report() -> Report {
        Report::new(
            RunInfo {
                started: "2026-12-05T00:00:00Z".into(),
                model: "haiku".into(),
                commit: "abc123".into(),
                docs_dirty: false,
            },
            vec![
                result("b-01", "b", true, 10, 100),
                result("a-02", "a", false, 5, 50),
                result("a-01", "a", true, 20, 200),
            ],
            &["b".to_string(), "a".to_string()],
            vec![
                PageSize::new("a", 400),
                PageSize::new("llms.txt", 40),
                PageSize::new("b", 800),
            ],
            1200,
        )
    }

    #[test]
    fn totals_add_up_across_questions() {
        let r = report();
        assert_eq!((r.correct, r.total, r.errors), (2, 3, 0));
        assert_eq!(r.total_tokens, 35);
        assert_eq!(r.bytes_read, 350);
        assert!((r.cost_usd - 0.03).abs() < 1e-9);
        assert_eq!(
            r.score_line(),
            "docs-eval: 2/3 correct (66.7%), 35 tokens, 350 bytes read, $0.0300, 0 error(s)"
        );
    }

    #[test]
    fn per_page_follows_manifest_order_and_results_sort_by_id() {
        let r = report();
        let pages: Vec<(&str, usize, usize)> = r
            .per_page
            .iter()
            .map(|p| (p.page.as_str(), p.correct, p.total))
            .collect();
        assert_eq!(pages, vec![("b", 1, 1), ("a", 1, 2)]);
        let ids: Vec<&str> = r.results.iter().map(|q| q.id.as_str()).collect();
        assert_eq!(ids, vec!["a-01", "a-02", "b-01"]);
    }

    #[test]
    fn page_sizes_are_largest_first_with_approx_tokens() {
        let r = report();
        let sizes: Vec<(&str, u64, u64)> = r
            .page_sizes
            .iter()
            .map(|s| (s.name.as_str(), s.bytes, s.approx_tokens))
            .collect();
        assert_eq!(
            sizes,
            vec![("b", 800, 200), ("a", 400, 100), ("llms.txt", 40, 10)]
        );
    }

    #[test]
    fn markdown_lists_score_wrong_answers_and_sizes() {
        let md = report().markdown();
        assert!(md.contains("**2/3 correct (66.7%)**"), "{md}");
        assert!(md.contains("| b | 1/1 | 10 | 100 |"), "{md}");
        assert!(
            md.contains(
                "- `a-02` (question a-02?): missing [\"x\"]. Read: llms.txt. Answer: an answer"
            ),
            "{md}"
        );
        assert!(!md.contains("`a-01`"), "{md}");
        assert!(md.contains("| b | 800 | 200 |"), "{md}");
        assert!(
            md.contains("| **all published pages** | 1200 | 300 |"),
            "{md}"
        );
    }

    #[test]
    fn json_carries_every_result() {
        let json = serde_json::to_value(report()).unwrap();
        assert_eq!(json["results"].as_array().unwrap().len(), 3);
        assert_eq!(json["correct"], 2);
        assert_eq!(json["per_page"][0]["page"], "b");
    }

    #[test]
    fn one_line_flattens_and_cuts() {
        assert_eq!(one_line("a\n\n b", 10), "a b");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }
}

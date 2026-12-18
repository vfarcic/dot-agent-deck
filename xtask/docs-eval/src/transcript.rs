//! Reading one `claude -p --output-format stream-json --verbose` transcript:
//! the final answer, the files the agent read, how much text its tools
//! returned to it, and the token usage of the run.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// Token usage of one run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    /// Every token the run was billed for, of any kind.
    pub fn total(&self) -> u64 {
        self.input_tokens
            + self.cache_creation_input_tokens
            + self.cache_read_input_tokens
            + self.output_tokens
    }

    pub fn add(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.cache_creation_input_tokens += other.cache_creation_input_tokens;
        self.cache_read_input_tokens += other.cache_read_input_tokens;
        self.output_tokens += other.output_tokens;
    }
}

/// What one transcript says.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Transcript {
    /// The `result` line's text; empty when the run produced none.
    pub answer: String,
    /// The `result` line was missing, or said `is_error`.
    pub is_error: bool,
    /// Every tool call the agent requested, in order, as `<tool> <target>`
    /// (target relative to the site root when it lies inside it), whether or
    /// not it succeeded.
    pub tool_calls: Vec<String>,
    /// The files the agent's tools actually returned text from, relative to
    /// the site root, first occurrence first: each `Read` whose result came
    /// back without an error, and each file a successful `Grep` listed as a
    /// match. A refused, failed or unanswered request adds nothing; the
    /// directory a `Grep` searched is in `tool_calls`, not here.
    pub files_read: Vec<String>,
    /// UTF-8 bytes of every tool result returned to the agent: the text it
    /// actually read, whichever tool produced it.
    pub bytes_read: u64,
    /// The `result` line's aggregate usage when there is one; otherwise the
    /// sum of the assistant messages seen so far (a timed-out run), with
    /// `usage_incomplete` set.
    pub usage: Usage,
    /// The run ended before its final usage aggregate, so `usage` is only what
    /// the transcript got through and the run may have been billed for more.
    pub usage_incomplete: bool,
    pub cost_usd: f64,
    pub num_turns: u64,
}

fn u64_at(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn usage_of(u: &Value) -> Usage {
    Usage {
        input_tokens: u64_at(u, "input_tokens"),
        cache_creation_input_tokens: u64_at(u, "cache_creation_input_tokens"),
        cache_read_input_tokens: u64_at(u, "cache_read_input_tokens"),
        output_tokens: u64_at(u, "output_tokens"),
    }
}

/// `path` relative to `site_root` when it lies inside it, as given otherwise.
fn relative(path: &str, site_root: &Path) -> String {
    let p = Path::new(path);
    match p.strip_prefix(site_root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.trim_start_matches("./").to_string(),
    }
}

/// The UTF-8 size of a `tool_result` block's content, which is either a
/// string or a list of `{type: "text", text}` blocks.
fn result_bytes(content: &Value) -> u64 {
    match content {
        Value::String(s) => s.len() as u64,
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .map(|s| s.len() as u64)
            .sum(),
        _ => 0,
    }
}

/// The text of a `tool_result` block's content, in either shape.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The site files a `Grep` result names. Content lines are
/// `<file>:<line>:<text>` or `<file>:<text>`, count lines `<file>:<n>`, and
/// file-list lines the bare path, so the file is the text before the first
/// `:`. The built site holds only `.md` and `.txt` files, which is how a
/// header (`Found 2 files`), a separator or a context line is told apart from
/// a file.
fn grep_files(text: &str, site_root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for line in text.lines() {
        let candidate = line.split(':').next().unwrap_or("").trim();
        if candidate.is_empty() || !(candidate.ends_with(".md") || candidate.ends_with(".txt")) {
            continue;
        }
        let file = relative(candidate, site_root);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

fn note_file(t: &mut Transcript, file: String) {
    if !t.files_read.contains(&file) {
        t.files_read.push(file);
    }
}

/// A tool request waiting for its result.
enum Pending {
    Read(String),
    Grep,
    Other,
}

/// Parse a transcript. Lines that are not JSON, and message types this does
/// not use, are skipped, so a truncated transcript (a timeout) still yields
/// what it got through.
pub fn parse(jsonl: &str, site_root: &Path) -> Transcript {
    let mut t = Transcript {
        is_error: true,
        ..Transcript::default()
    };
    let mut pending: HashMap<String, Pending> = HashMap::new();
    // Usage per assistant message id: stream-json repeats a message's usage
    // on every line of that message, so the last line of each id counts once.
    let mut partial: Vec<(String, Usage)> = Vec::new();
    let mut final_usage: Option<Usage> = None;
    for (n, line) in jsonl.lines().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if let Some(u) = v.pointer("/message/usage") {
                    let id = v
                        .pointer("/message/id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("line-{n}"), str::to_string);
                    let usage = usage_of(u);
                    match partial.iter_mut().find(|(seen, _)| *seen == id) {
                        Some(entry) => entry.1 = usage,
                        None => partial.push((id, usage)),
                    }
                }
                let blocks = v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                        continue;
                    }
                    let name = b.get("name").and_then(Value::as_str).unwrap_or("?");
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    let target = match name {
                        "Read" => input.get("file_path").and_then(Value::as_str),
                        "Grep" | "Glob" => input.get("path").and_then(Value::as_str),
                        _ => None,
                    }
                    .map(|p| relative(p, site_root));
                    let shown = match name {
                        "Grep" | "Glob" => {
                            let pattern = input.get("pattern").and_then(Value::as_str);
                            format!(
                                "{name} {:?} in {}",
                                pattern.unwrap_or(""),
                                target.as_deref().unwrap_or(".")
                            )
                        }
                        _ => format!("{name} {}", target.as_deref().unwrap_or("")),
                    };
                    t.tool_calls.push(shown.trim_end().to_string());
                    if let Some(id) = b.get("id").and_then(Value::as_str) {
                        let request = match (name, target) {
                            ("Read", Some(file)) => Pending::Read(file),
                            ("Grep", _) => Pending::Grep,
                            _ => Pending::Other,
                        };
                        pending.insert(id.to_string(), request);
                    }
                }
            }
            Some("user") => {
                let blocks = v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let content = b.get("content").unwrap_or(&Value::Null);
                    t.bytes_read += result_bytes(content);
                    let text = result_text(content);
                    let failed = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let request = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .and_then(|id| pending.remove(id));
                    match request {
                        _ if failed => {}
                        Some(Pending::Read(file)) => note_file(&mut t, file),
                        Some(Pending::Grep) => {
                            for file in grep_files(&text, site_root) {
                                note_file(&mut t, file);
                            }
                        }
                        Some(Pending::Other) | None => {}
                    }
                }
            }
            Some("result") => {
                t.answer = v
                    .get("result")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                t.is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(true);
                if let Some(u) = v.get("usage") {
                    final_usage = Some(usage_of(u));
                }
                t.cost_usd = v
                    .get("total_cost_usd")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                t.num_turns = u64_at(&v, "num_turns");
            }
            _ => {}
        }
    }
    match final_usage {
        Some(u) => t.usage = u,
        None => {
            for (_, u) in &partial {
                t.usage.add(u);
            }
            t.usage_incomplete = true;
        }
    }
    t
}

/// The published page slug a site-relative file path is, if it is one:
/// `docs/desktop/settings.md` is `desktop/settings`.
pub fn page_slug(file: &str) -> Option<&str> {
    file.strip_prefix("docs/")?.strip_suffix(".md")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = "/var/tmp/eval/site";

    fn transcript() -> String {
        [
            r#"{"type":"system","subtype":"init","model":"claude-haiku"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r1","content":"0123456789"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"thinking"},{"type":"tool_use","id":"g1","name":"Grep","input":{"pattern":"close","path":"/var/tmp/eval/site/docs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g1","content":[{"type":"text","text":"docs/closing-agents.md:é"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"g2","name":"Grep","input":{"pattern":"x"}},{"type":"tool_use","id":"l1","name":"Glob","input":{"pattern":"**/*.md"}},{"type":"tool_use","id":"r2","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt","offset":10}}]}}"#,
            "not json",
            r#"{"type":"result","is_error":false,"result":"Run dot-agent-deck close","total_cost_usd":0.004,"num_turns":4,"usage":{"input_tokens":6,"cache_creation_input_tokens":100,"cache_read_input_tokens":200,"output_tokens":50}}"#,
        ]
        .join("\n")
    }

    #[test]
    fn reads_answer_usage_and_cost_from_the_result_line() {
        let t = parse(&transcript(), Path::new(SITE));
        assert_eq!(t.answer, "Run dot-agent-deck close");
        assert!(!t.is_error);
        assert_eq!(t.usage.total(), 356);
        assert_eq!(t.usage.output_tokens, 50);
        assert_eq!(t.num_turns, 4);
        assert!((t.cost_usd - 0.004).abs() < 1e-12);
    }

    #[test]
    fn records_files_read_relative_to_the_site_once_each() {
        let t = parse(&transcript(), Path::new(SITE));
        // The unanswered requests on the last assistant line add nothing.
        assert_eq!(t.files_read, vec!["llms.txt", "docs/closing-agents.md"]);
        assert_eq!(t.tool_calls.len(), 5);
        assert_eq!(t.tool_calls[1], "Grep \"close\" in docs");
        assert!(!t.usage_incomplete);
    }

    /// Scenario: Read the same site file successfully twice with distinct tool
    /// calls. Both returned texts count toward bytes read, while files_read
    /// records the file only once.
    #[test]
    fn records_two_successful_reads_of_the_same_file_once() {
        let jsonl = [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"r1","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r1","content":"first"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"r2","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt","offset":10}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r2","content":[{"type":"text","text":"second"}]}]}}"#,
            r#"{"type":"result","is_error":false,"result":"done"}"#,
        ]
        .join("\n");
        let t = parse(&jsonl, Path::new(SITE));
        assert_eq!(t.files_read, vec!["llms.txt"]);
        assert_eq!(t.tool_calls.len(), 2);
        assert_eq!(t.bytes_read, 11);
        assert!(!t.is_error);
    }

    #[test]
    fn counts_tool_result_bytes_in_both_content_shapes() {
        let t = parse(&transcript(), Path::new(SITE));
        // 10 ASCII bytes + "docs/closing-agents.md:é" (22 + 1 + 2 bytes in UTF-8).
        assert_eq!(t.bytes_read, 35);
    }

    #[test]
    fn a_transcript_with_no_result_line_is_an_error() {
        let t = parse(
            r#"{"type":"assistant","message":{"content":[]}}"#,
            Path::new(SITE),
        );
        assert!(t.is_error);
        assert_eq!(t.answer, "");
    }

    #[test]
    fn page_slug_maps_docs_paths_only() {
        assert_eq!(
            page_slug("docs/desktop/settings.md"),
            Some("desktop/settings")
        );
        assert_eq!(page_slug("llms.txt"), None);
    }
}

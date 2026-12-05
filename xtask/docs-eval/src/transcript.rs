//! Reading one `claude -p --output-format stream-json --verbose` transcript:
//! the final answer, the files the agent read, how much text its tools
//! returned to it, and the token usage of the run.

use serde::Serialize;
use serde_json::Value;
use std::path::Path;

/// Token usage of one run, from the `result` line's `usage` block.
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
    /// Every tool call, in order, as `<tool> <target>` (target relative to
    /// the site root when it lies inside it).
    pub tool_calls: Vec<String>,
    /// The files the agent read with `Read` or searched with `Grep`, relative
    /// to the site root, first occurrence first. A `Grep` with no path is
    /// recorded as `.` (the whole site).
    pub files_read: Vec<String>,
    /// UTF-8 bytes of every tool result returned to the agent: the text it
    /// actually read, whichever tool produced it.
    pub bytes_read: u64,
    pub usage: Usage,
    pub cost_usd: f64,
    pub num_turns: u64,
}

fn u64_at(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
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

/// Parse a transcript. Lines that are not JSON, and message types this does
/// not use, are skipped, so a truncated transcript (a timeout) still yields
/// what it got through.
pub fn parse(jsonl: &str, site_root: &Path) -> Transcript {
    let mut t = Transcript {
        is_error: true,
        ..Transcript::default()
    };
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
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
                    let read = match name {
                        "Read" => target,
                        "Grep" => Some(target.unwrap_or_else(|| ".".to_string())),
                        _ => None,
                    };
                    if let Some(read) = read
                        && !t.files_read.contains(&read)
                    {
                        t.files_read.push(read);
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
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        t.bytes_read += b.get("content").map(result_bytes).unwrap_or(0);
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
                    t.usage = Usage {
                        input_tokens: u64_at(u, "input_tokens"),
                        cache_creation_input_tokens: u64_at(u, "cache_creation_input_tokens"),
                        cache_read_input_tokens: u64_at(u, "cache_read_input_tokens"),
                        output_tokens: u64_at(u, "output_tokens"),
                    };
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
    t
}

/// The published page slug a site-relative file path is, if it is one:
/// `docs/desktop/voice.md` is `desktop/voice`.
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
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"0123456789"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"thinking"},{"type":"tool_use","name":"Grep","input":{"pattern":"close","path":"/var/tmp/eval/site/docs/closing-agents.md"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"héllo"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"x"}},{"type":"tool_use","name":"Glob","input":{"pattern":"**/*.md"}},{"type":"tool_use","name":"Read","input":{"file_path":"/var/tmp/eval/site/llms.txt","offset":10}}]}}"#,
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
        assert_eq!(
            t.files_read,
            vec!["llms.txt", "docs/closing-agents.md", "."]
        );
        assert_eq!(t.tool_calls.len(), 5);
        assert_eq!(t.tool_calls[1], "Grep \"close\" in docs/closing-agents.md");
    }

    #[test]
    fn counts_tool_result_bytes_in_both_content_shapes() {
        let t = parse(&transcript(), Path::new(SITE));
        // 10 ASCII bytes + "héllo" (6 bytes in UTF-8).
        assert_eq!(t.bytes_read, 16);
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
        assert_eq!(page_slug("docs/desktop/voice.md"), Some("desktop/voice"));
        assert_eq!(page_slug("llms.txt"), None);
    }
}

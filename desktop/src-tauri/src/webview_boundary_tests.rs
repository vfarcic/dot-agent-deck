//! What may call the app: its own webview, and nothing else.

use std::path::Path;

/// The files that grant permissions name only the app's own webview, and
/// have no `remote` key anywhere.
#[test]
fn capability_files_name_only_the_main_webview() {
    fn walk(value: &serde_json::Value, path: &str, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if key == "remote" {
                        found.push(format!("{path}.remote"));
                    }
                    walk(child, &format!("{path}.{key}"), found);
                }
            }
            serde_json::Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    walk(child, &format!("{path}[{index}]"), found);
                }
            }
            _ => {}
        }
    }

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("the capabilities directory")
        .map(|entry| entry.expect("a directory entry").path())
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "no capability files found in {}",
        dir.display()
    );
    for file in &files {
        let text = std::fs::read_to_string(file).expect("a readable capability file");
        let value: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("{} is not JSON (a capability this test cannot read is a capability it cannot vouch for): {error}", file.display()));
        let mut remote = Vec::new();
        walk(&value, &file.display().to_string(), &mut remote);
        assert!(
            remote.is_empty(),
            "a `remote` capability lets a web page call the app: {remote:?}"
        );
        let labels = |key: &str| -> Vec<String> {
            value
                .get(key)
                .and_then(|labels| labels.as_array())
                .map(|labels| {
                    labels
                        .iter()
                        .map(|label| label.as_str().expect("a label string").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            labels("windows").is_empty(),
            "{}: a capability scoped to a WINDOW reaches every webview in it; scope it to the main webview",
            file.display()
        );
        assert_eq!(
            labels("webviews"),
            vec!["main".to_string()],
            "{}",
            file.display()
        );
    }

    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    assert!(
        config.pointer("/app/security/capabilities").is_none(),
        "a capability declared inline in tauri.conf.json escapes this test"
    );
}

/// A function body's first statement: past blank lines, comments and
/// `use` items, which run nothing.
fn first_statement(body: &str) -> &str {
    let mut rest = body;
    loop {
        rest = rest.trim_start();
        if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, tail)| tail);
        } else if rest.starts_with("use ") {
            rest = rest.split_once(';').map_or("", |(_, tail)| tail);
        } else {
            return rest;
        }
    }
}

#[test]
fn the_first_statement_skips_only_what_runs_nothing() {
    assert_eq!(
        first_statement(
            "\n    // why\n    use a::b;\n    use c::{d, e};\n    ensure_main_webview(&webview)?;\n    go()"
        ),
        "ensure_main_webview(&webview)?;\n    go()"
    );
    assert!(
        !first_statement("\n    let x = run();\n    ensure_main_webview(&webview)?;")
            .starts_with("ensure_main_webview")
    );
}

/// The app's own commands carry a check of their own: each one refuses a
/// caller that is not the main webview, as its first statement (after
/// `use` items), so nothing a command does runs for another webview — even
/// where Tauri's ACL does not check (an app command at a local origin).
/// A text scan of every `#[tauri::command]` in `lib.rs` and in
/// `agent_page.rs`, whose views hold what must not get here, so a new command
/// without the check, or with work before it, fails here.
#[test]
fn every_app_command_refuses_a_webview_other_than_main() {
    let own = commands_that_refuse(include_str!("lib.rs"));
    assert!(
        own > 30,
        "the scan found only {own} commands; it is not reading lib.rs as written"
    );
    assert_eq!(commands_that_refuse(include_str!("agent_page.rs")), 6);
}

/// How many commands `source` has, each of which refuses another webview first.
fn commands_that_refuse(source: &str) -> usize {
    let mut commands = 0;
    for (index, _) in source.match_indices("#[tauri::command]") {
        let rest = &source[index..];
        let open = rest.find('{').expect("a command body");
        let name = rest[..open]
            .split("fn ")
            .nth(1)
            .and_then(|tail| tail.split(['(', '<']).next())
            .expect("a command name")
            .trim()
            .to_string();
        // The body runs to the first line that closes the function.
        let body_end = rest[open..]
            .find("\n}\n")
            .map(|end| open + end)
            .unwrap_or(rest.len());
        let body = &rest[open + 1..body_end];
        assert!(
            first_statement(body).starts_with("ensure_main_webview(&webview)"),
            "`{name}` does not refuse a webview other than the main one as its first statement"
        );
        commands += 1;
    }
    commands
}

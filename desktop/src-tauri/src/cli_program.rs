//! How the user runs `dot-agent-deck` on this machine, for the sentences that
//! tell them to (PRD #2829).
//!
//! The app brings its own copy of the command, and nothing puts that copy on
//! `PATH` on Windows and macOS, so with only the app installed "run
//! `dot-agent-deck daemon stop --force`" names a command that does not exist.
//! On Linux the package installs it in `/usr/bin`. The webview writes those
//! sentences with the bare name; this module tells it once, before its bundle
//! runs, what to write instead (`desktop/src/lib/cliProgram.ts`).
//!
//! An initialization script, for the reason [`crate::appearance`] gives: the
//! answer is known before the window exists, does not change while the app
//! runs, and needs no round trip.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tauri::Runtime;
use tauri::plugin::{Builder, TauriPlugin};

/// The name every sentence is written with, and what runs where `PATH` has it.
const BARE: &str = "dot-agent-deck";

/// The program word(s) of a command on this machine: the bare name when a
/// folder of `path` holds the command, and otherwise `own`, the copy the app
/// starts its daemon with, quoted for a terminal. With neither, the bare name,
/// which at least says what is missing.
fn program(path: Option<OsString>, own: Option<PathBuf>, is_program: fn(&Path) -> bool) -> String {
    let name = if cfg!(windows) {
        "dot-agent-deck.exe"
    } else {
        BARE
    };
    let on_path = path.is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|folder| folder.is_absolute() && is_program(&folder.join(name)))
    });
    match own.as_deref().and_then(Path::to_str) {
        Some(own) if !on_path => dot_agent_deck::platform::paths::pasted_program(own),
        _ => BARE.to_string(),
    }
}

/// What the webview runs first: the value `cliProgram.ts` reads.
fn script(program: &str, deck_id: &str) -> String {
    let value = serde_json::json!({ "program": program, "deckId": deck_id });
    format!("window.__DOT_AGENT_DECK_CLI__ = {value};")
}

/// Register the value, reading `PATH` and the app's own folder as it goes.
pub(crate) fn init<R: Runtime>() -> TauriPlugin<R> {
    let program = program(
        std::env::var_os("PATH"),
        crate::daemon_bridge::resolve_daemon_executable().ok(),
        crate::daemon_bridge::is_executable_file,
    );
    let deck_id = crate::dto::deck_wire_id(&crate::local_deck::local_endpoint());
    Builder::new("cli-program")
        .js_init_script(script(&program, &deck_id))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(path: &Path) -> bool {
        path.starts_with(if cfg!(windows) { r"C:\bin" } else { "/bin" })
    }

    fn own() -> Option<PathBuf> {
        Some(PathBuf::from(if cfg!(windows) {
            r"C:\Users\me\DOT Deck\dot-agent-deck.exe"
        } else {
            "/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck"
        }))
    }

    /// Scenario: only the app is installed, so a sentence names the app's own
    /// copy, in a form a terminal of this machine runs.
    #[test]
    fn the_apps_own_copy_is_named_when_path_has_none() {
        let other = if cfg!(windows) { r"C:\other" } else { "/other" };
        for path in [
            None,
            Some(OsString::from(other)),
            Some(OsString::from("bin")),
        ] {
            assert_eq!(
                program(path, own(), installed),
                if cfg!(windows) {
                    r#"C:\"Users\me\DOT Deck\dot-agent-deck.exe""#
                } else {
                    "'/Applications/Agent Deck.app/Contents/MacOS/dot-agent-deck'"
                }
            );
        }
    }

    /// Scenario: the command is on `PATH`, or the app has no copy to name.
    #[test]
    fn the_bare_name_stays_where_it_runs() {
        let bin = OsString::from(if cfg!(windows) { r"C:\bin" } else { "/bin" });
        assert_eq!(program(Some(bin), own(), installed), BARE);
        assert_eq!(program(None, None, installed), BARE);
    }

    /// The path reaches the page as data: a quote or a backslash in it cannot
    /// end the string it is in.
    #[test]
    fn the_script_carries_the_path_as_data() {
        let hostile = r#"C:\"a";alert(1)//\x.exe""#;
        let script = script(hostile, "deck");
        let value = script
            .strip_prefix("window.__DOT_AGENT_DECK_CLI__ = ")
            .and_then(|rest| rest.strip_suffix(';'))
            .expect("one assignment");
        let value: serde_json::Value = serde_json::from_str(value).expect("JSON");
        assert_eq!(value["program"], hostile);
        assert_eq!(value["deckId"], "deck");
    }
}

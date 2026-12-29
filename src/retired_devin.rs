//! What an upgrade still owes a machine where an earlier deck supported Devin
//! (issue #2641): taking the deck's hooks back out of Devin's own config.
//!
//! Earlier versions wrote hook entries that run `dot-agent-deck hook --agent
//! devin` into Devin's user config. Nothing reads what they report any more, so
//! the deck removes them: on its own when the daemon or the TUI starts
//! ([`remove_hooks_at_startup`]), and on `dot-agent-deck hooks uninstall
//! --agent devin` ([`uninstall`]). Until then the command they run is a hidden
//! no-op (`main.rs`), so a Devin whose config still names it is not disturbed.
//!
//! The config is the user's file, so only entries with the deck's exact command
//! ([`HOOK_COMMAND_SUFFIX`]) go, and a config the deck cannot parse (Devin
//! allows comments, `serde_json` does not) is left as it is.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::agent_hook_config as hook_config;

/// What the deck's entries run after the binary's path.
const HOOK_COMMAND_SUFFIX: &str = "hook --agent devin";

/// Devin's user config, where Devin looks for it: under `$XDG_CONFIG_HOME` when
/// that is an absolute path, else `~/.config`. `None` when no home resolves,
/// and on Windows, where the deck never installed Devin's hooks.
fn config_file() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    config_file_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn config_file_from(
    xdg_config_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let base = match crate::platform::paths::absolute_dir_from_env(xdg_config_home) {
        Some(xdg) => xdg,
        None => Path::new(home.filter(|home| !home.is_empty())?).join(".config"),
    };
    Some(base.join("devin").join("config.json"))
}

/// The executable a command of the deck's names, or `None` for any other
/// command.
fn deck_executable(command: &str) -> Option<String> {
    hook_config::command_executable(command, HOOK_COMMAND_SUFFIX)
        .map(|exe| hook_config::unquote_if_needed(exe).into_owned())
}

/// Take the deck's hooks out of Devin's config, once, as the daemon and the TUI
/// start. Best-effort and silent: a failure is logged, and the entries it left
/// behind do nothing.
///
/// Takes only the entries of this copy of the deck, of a copy that is gone, and
/// of an older one this copy takes over from. Another copy that still runs may
/// be a version that supports Devin.
pub fn remove_hooks_at_startup() {
    let Some(path) = config_file() else {
        return;
    };
    let Ok(binary) = crate::platform::paths::durable_binary_path() else {
        return;
    };
    match remove_from(&path, |exe| is_ours(exe, &binary)) {
        Ok(removed) if removed.is_empty() => {}
        Ok(_) => tracing::info!(
            "removed the deck's hooks from {}: Devin is no longer supported",
            path.display()
        ),
        Err(e) => tracing::debug!("the deck's Devin hooks were not removed: {e}"),
    }
}

/// Whether the entry naming `exe` is one the copy of the deck at `binary` may
/// take away on its own.
fn is_ours(exe: &str, binary: &str) -> bool {
    hook_config::executables_match(exe, binary)
        || hook_config::pin_is_dead_sibling(exe, binary)
        || hook_config::pin_is_superseded_sibling(exe, binary)
}

/// `dot-agent-deck hooks uninstall --agent devin`: take away the entries of
/// every copy of the deck, and say what was done.
pub fn uninstall() -> Result<(), String> {
    let path = config_file().ok_or("no Devin config folder was found")?;
    let removed = remove_from(&path, |_| true).map_err(|e| e.to_string())?;
    if removed.is_empty() {
        println!("No dot-agent-deck hooks found to remove.");
    } else {
        println!("Removed hooks: {}", removed.join(", "));
    }
    println!("Settings file: {}", path.display());
    Ok(())
}

/// Remove the deck's entries whose executable `take` accepts from the config at
/// `path`, and return the events they were under. The file is written only when
/// something was removed.
fn remove_from(path: &Path, take: impl Fn(&str) -> bool) -> io::Result<Vec<String>> {
    // Read first without the lock, which would leave its file beside a config
    // that has nothing of the deck's in it.
    if remove_entries(&mut read(path)?, &take).is_empty() {
        return Ok(Vec::new());
    }
    crate::config_write_guard::ensure_config_write_allowed(path)?;
    let _lock = hook_config::lock_config(path)?;
    let mut root = read(path)?;
    let removed = remove_entries(&mut root, &take);
    if !removed.is_empty() {
        let dir = path.parent().unwrap_or(Path::new("."));
        let contents = serde_json::to_string_pretty(&root)?;
        hook_config::write_atomic(dir, path, contents.as_bytes())?;
    }
    Ok(removed)
}

/// The config at `path`; a missing one is `null`, which holds no hooks.
fn read(path: &Path) -> io::Result<Value> {
    hook_config::read_json_config(path)
        .map(Option::unwrap_or_default)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} could not be read as JSON (Devin allows comments there, which the deck \
                     cannot edit around); it was left unchanged, so remove the entries that end \
                     in `{HOOK_COMMAND_SUFFIX}` by hand",
                    path.display()
                ),
            )
        })
}

fn remove_entries(root: &mut Value, take: impl Fn(&str) -> bool) -> Vec<String> {
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    hooks.retain(|event, rules| {
        let Some(rules) = rules.as_array_mut() else {
            return true;
        };
        let taken = hook_config::strip_deck_commands(rules, |command| {
            deck_executable(command).is_some_and(|exe| take(&exe))
        });
        if taken > 0 {
            removed.push(event.clone());
        }
        taken == 0 || !rules.is_empty()
    });
    if !removed.is_empty() && hooks.is_empty() {
        root.as_object_mut()
            .expect("it held `hooks`")
            .remove("hooks");
    }
    removed
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    fn rule(command: &str) -> Value {
        json!({"hooks": [{"type": "command", "command": command}]})
    }

    fn write(config: &Path, value: &Value) {
        std::fs::write(config, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    fn parsed(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// Issue #2641: an upgraded deck takes away what it wrote (its own entry in
    /// either spelling, and one of a copy that is gone), and leaves the user's
    /// settings, the user's hooks, a user's hook in the same rule, and the entry
    /// of another copy that still runs.
    #[test]
    fn a_start_removes_only_this_decks_entries() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::test_temp::tempdir().unwrap();
        let program = |folder: &str| {
            let path = dir.path().join(folder).join("dot-agent-deck");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::test_isolation::write_script(&path, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_str().unwrap().to_string()
        };
        let (ours, other) = (program("our deck"), program("other"));
        let gone = dir.path().join("gone/dot-agent-deck");
        let command = |exe: &str| {
            hook_config::build_command(exe, HOOK_COMMAND_SUFFIX, hook_config::HookShell::Posix)
        };
        let config = dir.path().join("config.json");
        write(
            &config,
            &json!({
                "agent": {"model": "x"},
                "hooks": {
                    "Stop": [rule(&command(&ours)), rule("notify-send done")],
                    "SessionStart": [rule(&command(gone.to_str().unwrap()))],
                    "PreToolUse": [{"hooks": [
                        {"type": "command", "command": "audit --watch dot-agent-deck"},
                        {"type": "command", "command": command(&ours)},
                    ]}],
                    "SessionEnd": [rule(&command(&other))],
                    "Mine": [],
                },
            }),
        );
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut removed = remove_from(&config, |exe| is_ours(exe, &ours)).unwrap();
        removed.sort();
        assert_eq!(removed, ["PreToolUse", "SessionStart", "Stop"]);
        assert_eq!(
            parsed(&config),
            json!({
                "agent": {"model": "x"},
                "hooks": {
                    "Stop": [rule("notify-send done")],
                    "PreToolUse": [rule("audit --watch dot-agent-deck")],
                    "SessionEnd": [rule(&command(&other))],
                    "Mine": [],
                },
            })
        );
        let mode = std::fs::metadata(&config).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "the user's file mode is kept");

        // What a person asks for takes every copy's.
        assert_eq!(remove_from(&config, |_| true).unwrap(), ["SessionEnd"]);
    }

    /// The `hooks` object the deck itself created goes with its last entry.
    #[test]
    fn a_config_with_only_the_decks_hooks_loses_the_hooks_key() {
        let dir = crate::test_temp::tempdir().unwrap();
        let config = dir.path().join("config.json");
        write(
            &config,
            &json!({"theme": "dark", "hooks": {"Stop": [rule("/x/dot-agent-deck hook --agent devin")]}}),
        );
        assert_eq!(remove_from(&config, |_| true).unwrap(), ["Stop"]);
        assert_eq!(parsed(&config), json!({"theme": "dark"}));
    }

    /// A config with nothing of the deck's, a missing one, and one with comments
    /// keep their bytes, and no file is left beside them.
    #[test]
    fn a_config_with_nothing_to_remove_is_not_touched() {
        let dir = crate::test_temp::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(remove_from(&config, |_| true).unwrap().is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        for text in [
            "{\"hooks\":   {\"Stop\": [{\"hooks\": []}], \"Empty\": []}}",
            "{\"hooks\": {}}",
            "{\"hooks\": 3}",
            "[]",
        ] {
            std::fs::write(&config, text).unwrap();
            assert!(remove_from(&config, |_| true).unwrap().is_empty(), "{text}");
            assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        }

        let commented =
            "{ // mine\n \"hooks\": {\"Stop\": [\"/x/dot-agent-deck hook --agent devin\"]}}";
        std::fs::write(&config, commented).unwrap();
        let error = remove_from(&config, |_| true).unwrap_err().to_string();
        assert!(error.contains("by hand"), "{error}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), commented);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_config_is_looked_for_where_devin_reads_it() {
        use std::ffi::OsStr;
        let at = |xdg: Option<&str>, home: Option<&str>| {
            config_file_from(xdg.map(OsStr::new), home.map(OsStr::new))
        };
        let default = Some(PathBuf::from("/h/.config/devin/config.json"));
        assert_eq!(at(None, Some("/h")), default);
        assert_eq!(at(Some("relative"), Some("/h")), default);
        assert_eq!(
            at(Some("/x"), Some("/h")),
            Some(PathBuf::from("/x/devin/config.json"))
        );
        assert_eq!(at(None, Some("")), None);
        assert_eq!(at(None, None), None);
    }
}

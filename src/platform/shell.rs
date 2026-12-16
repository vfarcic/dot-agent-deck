//! Default-shell and command-wrap policy (PRD #42 M1, lifted from
//! `agent_pty.rs`).
//!
//! A multi-word agent command is run through the platform shell rather than
//! exec'd directly. Unix uses `$SHELL -c …` (falling back to `/bin/sh`);
//! Windows uses `%COMSPEC% /C …` (falling back to `cmd.exe`).

/// Whether a `command` must be run through `<shell> <flag>` rather than exec'd
/// directly. A command with whitespace is a shell command line (pipes, `;`,
/// redirections, multiple words); a single bare word is exec'd directly.
///
/// Platform-independent: the predicate is the same on Unix and Windows; only
/// the *shell* used for the wrap (see [`default_shell`] / [`shell_command_flag`])
/// differs.
pub fn command_needs_shell_wrap(command: &str) -> bool {
    command.contains(char::is_whitespace)
}

/// Resolve the shell used for the `-c`/`/C` wrap of a multi-word command and
/// for the no-command fallback.
///
/// A caller may pin the shell with `shell_override` (PRD #127 M2.1: the
/// scheduler injects `SHELL` to run an explicit multi-word command under a
/// deterministic `/bin/sh -c` while reserving the daemon's own `$SHELL` for the
/// omitted-command fallback). When unset:
/// - Unix: the process `$SHELL`, then `/bin/sh`.
/// - Windows: the process `%COMSPEC%`, then `cmd.exe`.
pub fn default_shell(shell_override: Option<&str>) -> String {
    if let Some(s) = shell_override {
        return s.to_string();
    }
    #[cfg(unix)]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
    }
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
    }
}

/// Shell for a command line the **deck itself pinned** rather than one the user
/// configured — the watch runner's fixed `clear`-and-rerun invocation, and the
/// scheduler's deliberate "run this multi-word command under a predictable
/// interpreter, not the daemon's `$SHELL`" override (PRD #127 C2).
///
/// `posix_shell` is returned verbatim on Unix, so each call site keeps the exact
/// shell it pins today (`/bin/sh` for the scheduler's `SHELL` override, `sh` for
/// the watch runner). Windows has no deterministic POSIX shell to pin, so it
/// resolves the same interpreter [`default_shell`] would: `%COMSPEC%`, else
/// `cmd.exe`.
///
/// Exists so those call sites stop carrying their own `#[cfg]` pair — the
/// platform choice stays here at the seam (PRD #163 M1).
pub fn fixed_command_shell(posix_shell: &str) -> String {
    #[cfg(unix)]
    {
        posix_shell.to_string()
    }
    #[cfg(windows)]
    {
        let _ = posix_shell;
        default_shell(None)
    }
}

/// Flag passed to [`default_shell`] to run a command string: `-c` on Unix,
/// `/C` on Windows (`cmd.exe`).
pub fn shell_command_flag() -> &'static str {
    #[cfg(unix)]
    {
        "-c"
    }
    #[cfg(windows)]
    {
        "/C"
    }
}

/// `line` with each `%NAME%` replaced by `value_of(NAME)`, as `cmd.exe` does
/// for a command line before it parses it. A name with no value stays as it
/// is, and so does the `%NAME:…%` form, which edits the value.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn cmd_expand_variables(
    line: &str,
    value_of: impl Fn(&str) -> Option<String>,
) -> String {
    let mut expanded = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('%') {
        let (before, from) = rest.split_at(start);
        expanded.push_str(before);
        let named = from[1..]
            .split_once('%')
            .map(|(name, _)| name)
            .filter(|name| !name.is_empty())
            .and_then(|name| Some((name, value_of(name)?)));
        if let Some((name, value)) = named {
            expanded.push_str(&value);
            rest = &from[name.len() + 2..];
        } else {
            expanded.push('%');
            rest = &from[1..];
        }
    }
    expanded.push_str(rest);
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_are_expanded_as_cmd_exe_does_it() {
        let expand = |line: &str| {
            cmd_expand_variables(line, |name| match name {
                "HOME" => Some(r"C:\Users\a b".to_string()),
                "EMPTY" => Some(String::new()),
                _ => None,
            })
        };
        for (line, expected) in [
            (r#"claude "fix it""#, r#"claude "fix it""#),
            (r#""%HOME%\x.cmd" a"#, r#""C:\Users\a b\x.cmd" a"#),
            ("a %EMPTY%b", "a b"),
            ("100% of %NOPE% and %", "100% of %NOPE% and %"),
            ("%NOPE%HOME%", r"%NOPEC:\Users\a b"),
            ("%% %HOME:~0,2%", "%% %HOME:~0,2%"),
        ] {
            assert_eq!(expand(line), expected, "{line}");
        }
    }
}

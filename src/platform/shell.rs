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
/// - Windows: the process `%COMSPEC%` when it is a full path, then the
///   `cmd.exe` in `System32`.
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
        // By full path: a bare name would be looked for, and a relative one is
        // a file in whatever folder the daemon was started from.
        std::env::var("COMSPEC")
            .ok()
            .filter(|shell| std::path::Path::new(shell).is_absolute())
            .or_else(|| {
                let shell = super::exe_lookup::system_program("cmd.exe").ok()?;
                Some(shell.to_str()?.to_string())
            })
            .unwrap_or_else(|| "cmd.exe".to_string())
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

/// While this variable is set, whatever its value, `cmd.exe` and Windows'
/// own process creation do not look for a program in the working directory
/// (`NeedCurrentDirectoryForExePathW`).
pub const NO_WORKING_DIRECTORY_SEARCH: &str = "NoDefaultCurrentDirectoryInExePath";

/// On Windows, keep `command`, and what it starts, from finding programs in
/// the working directory. Elsewhere this changes nothing.
///
/// For a program the deck starts by its full path too: npm's `claude.cmd` runs
/// a bare `node`, and the deck starts version probes from folders it did not
/// write.
pub fn skip_working_directory(command: &mut std::process::Command) {
    if cfg!(windows) {
        command.env(NO_WORKING_DIRECTORY_SEARCH, "1");
    }
}

/// The variables that stand for a character in a [`CmdExeLine`], each with the
/// character it stands for.
const CMD_QUOTE: (&str, &str) = ("DAD_Q", "\"");
const CMD_PERCENT: (&str, &str) = ("DAD_PCT", "%");

/// The names of the variables a [`CmdExeLine`] may set, for a caller that
/// clears inherited ones.
pub const CMD_LINE_VARIABLES: [&str; 2] = [CMD_QUOTE.0, CMD_PERCENT.0];

/// How `cmd.exe` is started so that it runs a command line as typed:
/// [`cmd_exe_line`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdExeLine {
    pub args: [String; 3],
    /// Set for `cmd.exe` itself, and cleared by the line before the command
    /// runs.
    pub env: Vec<(&'static str, &'static str)>,
}

/// The arguments and variables that make `cmd.exe` run `command` as if it was
/// typed.
///
/// Rust's `Command` and `portable-pty` both write a `"` inside an argument as
/// `\"`, and `cmd.exe` does not read that as a quote. So each `"` is written as
/// `%DAD_Q%`: `cmd.exe` replaces variables in one pass, before it reads quotes
/// and operators, so that pass puts the quotes back and expands the command's
/// own `%CD%` and `%NAME:~0,3%` as well. The same pass has already happened when
/// the line's first command clears the variable, so the program does not
/// inherit it.
///
/// The one place this differs from typing is a `"` inside a variable
/// expression, such as `%NAME:"=%`: the `%` of `%DAD_Q%` ends the expression.
///
/// `/S` makes `cmd.exe` always take the outer quotes off. Without it, a file
/// whose name is the whole command (`agent --model haiku.exe`) would run.
pub fn cmd_exe_line(command: &str) -> CmdExeLine {
    let typed = command.replace('"', &format!("%{}%", CMD_QUOTE.0));
    let env: Vec<_> = [CMD_QUOTE, CMD_PERCENT]
        .into_iter()
        .filter(|(name, _)| typed.contains(&format!("%{name}%")))
        .collect();
    let mut line: String = env
        .iter()
        .map(|(name, _)| format!("set {name}=&"))
        .collect();
    line.push_str(&typed);
    // A backslash before the closing quote would be doubled.
    if line.ends_with('\\') {
        line.push(' ');
    }
    CmdExeLine {
        args: ["/S".into(), "/C".into(), line],
        env,
    }
}

/// `path` as one word of a [`cmd_exe_line`], naming that file whatever it
/// holds: in quotes, `cmd.exe` gives a meaning only to `%`, and a Windows path
/// cannot hold a `"`.
pub fn cmd_exe_path(path: &str) -> String {
    format!("\"{}\"", path.replace('%', &format!("%{}%", CMD_PERCENT.0)))
}

/// `shell`, ready to run the command line `command`: `<shell> -c <command>` on
/// Unix, and `cmd.exe` with [`cmd_exe_line`] on Windows.
pub fn shell_command(shell: &str, command: &str) -> std::process::Command {
    let mut started = std::process::Command::new(shell);
    if cfg!(windows) {
        let line = cmd_exe_line(command);
        started.args(line.args).envs(line.env);
    } else {
        started.arg(shell_command_flag()).arg(command);
    }
    skip_working_directory(&mut started);
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `cmd.exe` is asked to run, and the variables it starts with.
    fn line(command: &str) -> (String, Vec<&'static str>) {
        let CmdExeLine { args, env } = cmd_exe_line(command);
        let [s, c, line] = args;
        assert_eq!((s.as_str(), c.as_str()), ("/S", "/C"));
        (line, env.into_iter().map(|(name, _)| name).collect())
    }

    #[test]
    fn a_line_for_cmd_exe_holds_no_quote_and_clears_what_it_sets() {
        for (command, expected, set) in [
            ("agent --model haiku", "agent --model haiku", vec![]),
            (
                r#"agent "%CD%" x"#,
                "set DAD_Q=&agent %DAD_Q%%CD%%DAD_Q% x",
                vec!["DAD_Q"],
            ),
            (r"agent C:\dir\", r"agent C:\dir\ ", vec![]),
            (
                &format!("{} go", cmd_exe_path(r"C:\100% r&d\agent.cmd")),
                r"set DAD_Q=&set DAD_PCT=&%DAD_Q%C:\100%DAD_PCT% r&d\agent.cmd%DAD_Q% go",
                vec!["DAD_Q", "DAD_PCT"],
            ),
        ] {
            assert_eq!(line(command), (expected.to_string(), set), "{command}");
        }
        for (name, _) in cmd_exe_line(&cmd_exe_path("%")).env {
            assert!(CMD_LINE_VARIABLES.contains(&name), "{name}");
        }
    }
}

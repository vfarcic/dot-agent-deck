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
/// Written by [`cmd_exe_path`] alone, so it also says that the line holds a
/// path with a `!` that the deck put there.
const CMD_BANG: (&str, &str) = ("DAD_BANG", "!");

/// The names of the variables a [`CmdExeLine`] may set, for a caller that
/// clears inherited ones.
pub const CMD_LINE_VARIABLES: [&str; 3] = [CMD_QUOTE.0, CMD_PERCENT.0, CMD_BANG.0];

/// How `cmd.exe` is started so that it runs a command line as typed:
/// [`cmd_exe_line`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdExeLine {
    pub args: Vec<String>,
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
///
/// `/V:OFF` is there only for a path with a `!` from [`cmd_exe_path`]. A user's
/// registry can turn delayed expansion on, which reads `!NAME!` as a variable
/// inside quotes too, and a command that is only what the user typed keeps
/// whatever they chose.
///
/// `command` is one line ([`one_cmd_exe_line`]).
pub fn cmd_exe_line(command: &str) -> CmdExeLine {
    let typed = command.replace('"', &format!("%{}%", CMD_QUOTE.0));
    let env: Vec<_> = [CMD_QUOTE, CMD_PERCENT, CMD_BANG]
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
    let mut args = Vec::new();
    if env.contains(&CMD_BANG) {
        args.push("/V:OFF".into());
    }
    args.extend(["/S".into(), "/C".into(), line]);
    CmdExeLine { args, env }
}

/// `path` as one word of a [`cmd_exe_line`], naming that file whatever it
/// holds. In quotes, `cmd.exe` gives a meaning to `%` and, where delayed
/// expansion is on, to `!` and to a `^` beside one; a Windows path cannot hold a
/// `"`. So `%` is written as a variable, and `!` as one that makes the line turn
/// delayed expansion off.
pub fn cmd_exe_path(path: &str) -> String {
    let path = path
        .replace('%', &format!("%{}%", CMD_PERCENT.0))
        .replace('!', &format!("%{}%", CMD_BANG.0));
    format!("\"{path}\"")
}

/// What keeps an argument from reaching the program a batch file starts as the
/// one argument it was (audit N1, PRD #2828). Each place that hands arguments
/// to a batch file asks [`batch_arg_risk`] and words its own refusal, so the
/// rule is in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchArgRisk {
    /// A line break, at which `cmd.exe` would end the command.
    LineBreak,
    /// A `"` with a blank anywhere after it. A batch file hands on its `%*` as
    /// it got it, and [`cmd_exe_batch_arg`] writes a quote inside an argument
    /// as `""`. Microsoft's C runtime since 2008 reads that as a quote and stays
    /// inside the quotes, but `CommandLineToArgvW` and older runtimes leave the
    /// quotes there, so a blank after it ends the argument, and the text after
    /// it could add a flag of its own.
    QuoteThenBlank,
}

/// What of [`BatchArgRisk`] `arg` has, if anything.
pub fn batch_arg_risk(arg: &str) -> Option<BatchArgRisk> {
    if arg.contains(['\r', '\n']) {
        Some(BatchArgRisk::LineBreak)
    } else if arg
        .find('"')
        .is_some_and(|at| arg[at..].contains([' ', '\t']))
    {
        Some(BatchArgRisk::QuoteThenBlank)
    } else {
        None
    }
}

/// Whether `line`, which starts a batch file, is longer than it can be given.
///
/// `cmd.exe` takes lines of 8,191 UTF-16 units. That is the line as it is
/// started, where each `"`, `%` and `!` is the name of a variable
/// ([`cmd_exe_batch_arg`]), so that text is counted and not the arguments'
/// own. It holds for the batch file's own line too, in which the arguments,
/// shorter by then, come after the path of what it starts: 600 units are left
/// for that, and for `cmd.exe`'s own path and switches.
pub fn batch_line_too_long(line: &CmdExeLine) -> bool {
    const MOST: usize = 8_191 - 600;
    line.args
        .iter()
        .any(|arg| arg.encode_utf16().count() > MOST)
}

/// `arg` as one argument a batch file reads in its `%*`, written as one word of a
/// [`cmd_exe_line`], or why it cannot be (a line break, which `cmd.exe` would
/// end the command at, or a NUL).
///
/// It is always quoted, so `cmd.exe` gives none of `& | < > ( ) ^` a meaning
/// when it reads the line, nor when the batch file runs `%*`. Inside the
/// quotes, a `"` is written `""`, which leaves `cmd.exe` inside the quotes and
/// reads back as one `"` to the program the batch file runs (Microsoft's C
/// runtime, which Node and most Windows programs read their arguments with),
/// and backslashes are doubled where that runtime would otherwise read them as
/// escaping a quote. `%` and `!` are written as [`cmd_exe_path`] writes them.
pub fn cmd_exe_batch_arg(arg: &str) -> Result<String, &'static str> {
    if arg.contains(['\r', '\n', '\0']) {
        return Err("an argument holds a line break or a NUL, which a batch file cannot be given");
    }
    let mut word = String::from('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                word.extend(std::iter::repeat_n('\\', backslashes * 2));
                backslashes = 0;
                word.push_str("\"\"");
            }
            other => {
                word.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                match other {
                    '%' => word.push_str(&format!("%{}%", CMD_PERCENT.0)),
                    '!' => word.push_str(&format!("%{}%", CMD_BANG.0)),
                    other => word.push(other),
                }
            }
        }
    }
    word.extend(std::iter::repeat_n('\\', backslashes * 2));
    word.push('"');
    Ok(word)
}

/// `command` without the line breaks around it, or why `cmd.exe` cannot run it.
///
/// `cmd.exe /C` runs the first line and drops the others without a word, and it
/// joins the words on either side of a lone carriage return. A command that
/// opens with a line break runs nothing.
pub fn one_cmd_exe_line(command: &str) -> Result<&str, &'static str> {
    let line = command.trim_matches(['\r', '\n']);
    if line.contains(['\r', '\n']) {
        return Err(
            "the command has more than one line, and Windows' `cmd.exe` runs only the first. \
             Put it on one line, with `&&` between the commands, or in a `.cmd` file",
        );
    }
    Ok(line)
}

/// Why nothing that needs `cmd.exe` is started in `folder`, a network path
/// (PRD #2828): `cmd.exe` cannot have one as its working folder and carries on
/// in `C:\Windows`. What to do comes first, as in a team's refusal.
pub fn no_cmd_exe_on_the_network(folder: &str) -> String {
    format!(
        "connect the share to a drive letter, for example Z:, and start the agent there: {folder} \
         is a network path, and Windows' `cmd.exe`, which this command needs, cannot run in one"
    )
}

/// [`no_cmd_exe_on_the_network`] for the folder this process works in, for a
/// program that is about to start `cmd.exe` in it.
#[cfg(windows)]
pub fn cmd_exe_refusal_here() -> Option<String> {
    let here = std::env::current_dir().ok()?;
    is_network_path(&here).then(|| no_cmd_exe_on_the_network(&shown_folder(&here)))
}

/// Whether `path` names a share (`\\server\share`), in which `cmd.exe` cannot
/// work. A drive letter for a share is not one: `cmd.exe` works there.
#[cfg(windows)]
pub fn is_network_path(path: &std::path::Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        // `\\.\UNC\server\share`, and `\\?\unc\…`, which Windows reads alike.
        Prefix::DeviceNS(name) | Prefix::Verbatim(name) => name.eq_ignore_ascii_case("UNC"),
        _ => false,
    }
}

/// `folder` as a message names it.
#[cfg(windows)]
pub fn shown_folder(folder: &std::path::Path) -> String {
    super::paths::shown(&folder.to_string_lossy())
}

/// `shell`, ready to run the command line `command`: `<shell> -c <command>` on
/// Unix, and `cmd.exe` with [`cmd_exe_line`] on Windows, which refuses a command
/// of more than one line ([`one_cmd_exe_line`]).
pub fn shell_command(shell: &str, command: &str) -> std::io::Result<std::process::Command> {
    let mut started = std::process::Command::new(shell);
    if cfg!(windows) {
        let line = cmd_exe_line(one_cmd_exe_line(command).map_err(std::io::Error::other)?);
        started.args(line.args).envs(line.env);
    } else {
        started.arg(shell_command_flag()).arg(command);
    }
    super::helper::HelperCommand::as_helper(&mut started);
    skip_working_directory(&mut started);
    Ok(started)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PRD #2828: a share is one however its path spells it.
    #[cfg(windows)]
    #[test]
    fn every_spelling_of_a_share_is_a_network_path() {
        for share in [
            r"\\server\share\proj",
            r"//server/share/proj",
            r"\\?\UNC\server\share\proj",
            r"\\?\unc\server\share\proj",
            r"\\.\UNC\server\share\proj",
            r"\\.\unc\server\share",
        ] {
            let share = std::path::Path::new(share);
            assert!(is_network_path(share), "{}", share.display());
            assert!(crate::platform::fsperm::is_on_network(share));
        }
        for local in [
            r"C:\proj",
            r"\\?\C:\proj",
            r"\\.\C:\UNC",
            r"UNC\server\share",
        ] {
            assert!(!is_network_path(std::path::Path::new(local)), "{local}");
        }
    }

    /// Audit N1: what `CommandLineToArgvW` would split after a quote, wherever
    /// the blank is, and a line break, are found; text without them is not.
    #[test]
    fn what_a_batch_file_would_not_hand_on_whole_is_found() {
        for split in [
            r#"x" --flag "y"#,
            r#"x"y --flag z"#,
            "x\"\t--flag",
            r#"" a"#,
        ] {
            assert_eq!(
                batch_arg_risk(split),
                Some(BatchArgRisk::QuoteThenBlank),
                "{split:?}"
            );
        }
        for broken in ["one\ntwo", "one\rtwo", "a \"b\nc"] {
            assert_eq!(
                batch_arg_risk(broken),
                Some(BatchArgRisk::LineBreak),
                "{broken:?}"
            );
        }
        for whole in ["fix the tests", r#"say "hi"&calc"#, "a b\"c", r#""""#, ""] {
            assert_eq!(batch_arg_risk(whole), None, "{whole:?}");
        }
    }

    /// What `cmd.exe` is asked to run, and the variables it starts with.
    fn line(command: &str) -> (String, Vec<&'static str>) {
        let CmdExeLine { args, env } = cmd_exe_line(command);
        let (line, switches) = args.split_last().unwrap();
        let off = env.iter().any(|(name, _)| *name == "DAD_BANG");
        let expected: &[_] = if off {
            &["/V:OFF", "/S", "/C"]
        } else {
            &["/S", "/C"]
        };
        assert_eq!(switches, expected, "{command}");
        (
            line.clone(),
            env.into_iter().map(|(name, _)| name).collect(),
        )
    }

    /// PRD #164 item 6: an argument for a batch file is quoted whatever it
    /// holds, its `"` doubled, the backslashes before a quote doubled, and
    /// `%` and `!` written as the variables the line sets; a line break is
    /// refused.
    #[test]
    fn a_batch_files_argument_is_one_quoted_word() {
        for (arg, word) in [
            ("go", r#""go""#),
            ("fix the bug", r#""fix the bug""#),
            ("", r#""""#),
            ("a & b | c > d", r#""a & b | c > d""#),
            (r#"say "hi""#, r#""say ""hi""""#),
            (r"C:\dir\", r#""C:\dir\\""#),
            (r#"a\"b"#, r#""a\\""b""#),
            ("100%", r#""100%DAD_PCT%""#),
            ("wow!", r#""wow%DAD_BANG%""#),
        ] {
            assert_eq!(cmd_exe_batch_arg(arg).as_deref(), Ok(word), "{arg:?}");
        }
        for arg in ["a\nb", "a\rb", "a\0b"] {
            assert!(cmd_exe_batch_arg(arg).is_err(), "{arg:?}");
        }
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
            (
                &format!("{} !X!", cmd_exe_path(r"C:\a!\agent.cmd")),
                r"set DAD_Q=&set DAD_BANG=&%DAD_Q%C:\a%DAD_BANG%\agent.cmd%DAD_Q% !X!",
                vec!["DAD_Q", "DAD_BANG"],
            ),
            ("agent !X!", "agent !X!", vec![]),
        ] {
            assert_eq!(line(command), (expected.to_string(), set), "{command}");
        }
        for (name, _) in cmd_exe_line(&cmd_exe_path("%!")).env {
            assert!(CMD_LINE_VARIABLES.contains(&name), "{name}");
        }
    }

    #[test]
    fn only_a_line_break_between_words_makes_a_second_line() {
        for (command, line) in [
            ("agent go", "agent go"),
            ("\nagent go\n", "agent go"),
            ("agent\r\n", "agent"),
        ] {
            assert_eq!(one_cmd_exe_line(command), Ok(line), "{command:?}");
        }
        for command in ["agent\ngo", "agent\r\ngo", "agent\rgo", "agent \"a\nb\"\n"] {
            assert!(one_cmd_exe_line(command).is_err(), "{command:?}");
        }
    }
}

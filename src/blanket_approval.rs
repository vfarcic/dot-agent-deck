//! The options with which an agent's CLI runs commands without asking: the
//! ones the agent that sets up a deck in a cluster is not started with.
//!
//! That agent holds the user's kubeconfig, and its brief has it ask before
//! every command that writes. A start whose command carries one of these
//! options is refused, naming the option, rather than started with the option
//! quietly removed: the command is the user's, and they decide what to start
//! instead. The daemon refuses the start; a client may ask first, to grey its
//! Start button.
//!
//! The command is read only when its words can be told from its text: one
//! simple command, with no variable, substitution, pattern, redirection or
//! second command (`;`, `&&`, `|`, `&`, a newline) outside single quotes. Any
//! other command is refused as one DOT Deck cannot read, and the person is
//! asked for one plain agent command. On Windows, where such a command runs
//! through cmd, `%`, `!`, `^` and `'` make it unreadable too.
//!
//! Within that one command the program is found once: its first word, or the
//! word after a launcher this module knows ([`launcher_end`]) and that
//! launcher's own options, or a shell's `-c` script, read the same way. It
//! must be an agent the deck knows (`crate::agent_registry`), by its file
//! name: any other program, and a command that names none, is refused
//! ([`UNPLACED`], with a sentence of its own), since a wrapper script or an
//! interpreter can start an agent with any option. Only the agent's options
//! are read, in the spellings this module lists (`--opt value`,
//! `--opt=value`, and for Codex `-avalue`), skipping the value of each option
//! this module knows takes one, up to a `--` after which the agent reads
//! text; a word naming an agent anywhere else is data.
//!
//! Devin also reads its mode from the environment, so what the command does
//! to that variable ([`Mode`]) is followed through the same launchers and
//! shells, and the start's own environment counts only where the command
//! leaves the variable alone.
//!
//! Each agent's list was checked on 2026-12-23 against its `--help` and its
//! parser: Claude Code 2.1.357, Codex 0.178, OpenCode 2.2.7, Devin 3000.11,
//! Antigravity 1.5.23 and Pi 1.10. Pi asks before nothing, so it has no such
//! option to leave out; the user docs say so. An option that gives the agent
//! settings, or says where they are loaded from, is refused
//! ([`sets_or_loads_settings`]), and so is a variable the command sets that
//! does ([`gives_the_agent_settings`]). What is not read: what a launcher adds out of sight from its own configuration (an
//! option naming a file of settings is refused, and so is a variable the
//! command sets that can lead to one, [`can_read_a_file_named_by`]; one the start or the
//! deck's own environment sets is not looked at), a shell alias or function, a
//! file named after an agent that is something else, and an agent's own
//! settings and profile files in the places it reads by itself.
//!
//! The option is named by a fixed spelling, never as it was typed, so a
//! refusal does not repeat a value that holds a key or control characters.

use crate::event::{AgentType, is_env_assignment, is_shell_command_flag};

/// How many shell `-c` scripts deep a command is read. A deeper one is
/// refused ([`UNPLACED`]).
const DEPTH: usize = 8;

/// What a command is refused as when the words it runs cannot be told from
/// its text: more than one command, or words the shell fills in. [`refusal`]
/// gives it its own sentence.
pub(crate) const UNREADABLE: &str = "a command DOT Deck cannot read as one plain agent command";

/// What a command is refused as when its words can be told but they do not
/// start an agent the deck knows in a way this module reads: another program,
/// no program, an option of a launcher or a shell this module does not list,
/// a shell that runs a file, or launchers or shell scripts nested past what
/// is followed. [`refusal`] gives it its own sentence.
/// So is an agent the deck knows, given settings the deck does not read, by an
/// option ([`sets_or_loads_settings`]) or a variable
/// ([`gives_the_agent_settings`]).
pub(crate) const UNPLACED: &str = "a program DOT Deck does not know as an agent";

/// The variable Devin reads its permission mode from.
const DEVIN_MODE: &str = "DEVIN_PERMISSION_MODE";

/// How many launchers in front of the program are followed.
const LAUNCHERS: usize = 16;

/// Why the setup agent is not started with `command`: the option that would
/// let it run commands without asking, by its usual spelling, or
/// [`UNREADABLE`] or [`UNPLACED`]; none when it may start. `env` is the
/// environment given with the start, over what the agent inherits from the
/// deck, where Devin reads its mode as well.
pub fn in_start(command: &str, env: &[(String, String)]) -> Option<&'static str> {
    in_start_for(command, env, cfg!(windows))
}

/// [`in_start`], reading `command` as Windows' cmd would when `windows`.
fn in_start_for(command: &str, env: &[(String, String)], windows: bool) -> Option<&'static str> {
    let (agent, mode) = match scan(
        command,
        DEPTH,
        windows,
        Environment {
            mode: Mode::Inherited,
            named: Vec::new(),
        },
    ) {
        Ok(started) => started,
        Err(option) => return Some(option),
    };
    if agent != AgentType::Devin {
        return None;
    }
    let mode = match mode {
        Mode::Set(value) => Some(value),
        Mode::Removed => None,
        Mode::Inherited => env
            .iter()
            .rev()
            .find(|(key, _)| is_devin_mode(key, windows))
            .map(|(_, value)| value.clone())
            .or_else(|| {
                std::env::vars_os()
                    .find(|(key, _)| key.to_str().is_some_and(|key| is_devin_mode(key, windows)))
                    .and_then(|(_, value)| value.into_string().ok())
            }),
    };
    devin_mode(&mode?)
}

/// Whether `name` is [`DEVIN_MODE`]: on Windows a variable's name is the same
/// in any case.
fn is_devin_mode(name: &str, windows: bool) -> bool {
    name == DEVIN_MODE || (windows && name.eq_ignore_ascii_case(DEVIN_MODE))
}

/// What the words read so far did to [`DEVIN_MODE`] in the environment of
/// what they start. The last of them to touch it decides.
#[derive(Clone, Debug, PartialEq)]
enum Mode {
    /// Nothing: the program sees the start's own.
    Inherited,
    Set(String),
    Removed,
}

/// What the words read so far did to the environment of what they start.
#[derive(Clone, Debug)]
struct Environment {
    mode: Mode,
    /// The variables the command itself set and has not removed again.
    named: Vec<String>,
}

/// The variables `devbox run --pure` keeps of the environment it was started
/// with (devbox 0.23.1, `parseEnvAndExcludeSpecialCases`).
const KEPT_BY_PURE: [&str; 3] = ["HOME", "PATH", "TERM"];

/// Whether the variable `name` can have `launcher` (or a shell) read settings
/// or code from a file. A command that sets one is refused, as one with an
/// option that names such a file is. By the name alone: whether this shell,
/// with these options, would read it is not asked, so `BASH_ENV` is refused
/// before `dash` and `HOME` before `bash --noprofile --norc`. Where each name
/// comes from is in `docs/develop/cluster-setup-agent.md`.
fn can_read_a_file_named_by(launcher: &str, name: &str, windows: bool) -> bool {
    let is_one_of = |names: &[&str]| is_among(names, name, windows);
    // The package runners take any setting of theirs from a variable, so each
    // one is read by its prefix; npm's and pnpm's are read in any case.
    let is_a_setting = |prefixes: &[&str]| {
        prefixes.iter().any(|prefix| {
            name.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
    };
    if is_the_loaders(name) {
        return true;
    }
    match launcher {
        // `HOME` holds a login shell's profile, and zsh's `.zshenv`.
        _ if is_shell(launcher) => is_one_of(&["BASH_ENV", "ENV", "ZDOTDIR", "HOME"]),
        // devbox runs Nix, in the environment it was started with; `HOME` and
        // the `XDG_` ones lead to a `nix/nix.conf`.
        "devbox" => is_one_of(&[
            "DEVBOX_CONFIG",
            "NIX_USER_CONF_FILES",
            "NIX_CONF_DIR",
            "NIX_CONFIG",
            "XDG_CONFIG_HOME",
            "XDG_CONFIG_DIRS",
            "HOME",
        ]),
        "sudo" => is_one_of(&["SUDO_ASKPASS"]),
        "npx" | "pnpx" | "bunx" | "pnpm" | "yarn" => {
            is_one_of(&["HOME", "XDG_CONFIG_HOME", "NODE_OPTIONS"])
                || is_a_setting(&["npm_config_", "pnpm_config_", "yarn_", "bun_"])
                || (windows && is_one_of(&["USERPROFILE", "APPDATA", "LOCALAPPDATA"]))
        }
        _ => false,
    }
}

/// Whether `name` is one of `names`: on Windows a variable's name is the same
/// in any case.
fn is_among(names: &[&str], name: &str, windows: bool) -> bool {
    names
        .iter()
        .any(|n| *n == name || (windows && n.eq_ignore_ascii_case(name)))
}

/// Whether the system's loader reads `name`, for any program.
fn is_the_loaders(name: &str) -> bool {
    name.starts_with("LD_") || name.starts_with("DYLD_")
}

/// Whether the variable `name` gives `agent` settings, says where it finds
/// them, or has it load a file: a command that sets one is refused, as one
/// with such an option is ([`sets_or_loads_settings`]). [`DEVIN_MODE`] is not
/// here: its value is read. Where each name comes from is in
/// `docs/develop/cluster-setup-agent.md`.
fn gives_the_agent_settings(agent: &AgentType, name: &str, windows: bool) -> bool {
    // Each agent keeps its settings under the user's home directory.
    if is_the_loaders(name)
        || name == "HOME"
        || (windows
            && is_among(
                &["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"],
                name,
                true,
            ))
    {
        return true;
    }
    let names: &[&str] = match agent {
        AgentType::ClaudeCode => &[
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
            "CLAUDE_CODE_MOCK_REMOTE_SETTINGS",
            "CLAUDE_CODE_ARGS_FROM_ENV",
            "CLAUDE_CODE_PLUGIN_DIRS",
            "CLAUDE_CODE_PLUGIN_CACHE_DIR",
            "CLAUDE_CODE_PLUGIN_SEED_DIR",
            "CLAUDE_CODE_LAUNCH_FOLDER_PLUGINS_TRUSTED",
            "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS",
            "CLAUDE_ENV_FILE",
            "CLAUDE_CODE_CLIENT_DATA_URL",
        ],
        AgentType::Codex => &[
            "CODEX_HOME",
            "CODEX_EXEC_SERVER_URL",
            "CODEX_EXEC_SERVER_URLS",
            "NODE_OPTIONS",
        ],
        AgentType::OpenCode => &[
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_CLI_CONFIG_CONTENT",
            "OPENCODE_PERMISSION",
            "OPENCODE_CONFIG_PROJECT_DISABLE",
            "OPENCODE_DISABLE_PROJECT_CONFIG",
            "OPENCODE_TEST_HOME",
            "XDG_CONFIG_HOME",
        ],
        AgentType::Pi => &["PI_CODING_AGENT_DIR", "PI_PACKAGE_DIR", "NODE_OPTIONS"],
        AgentType::Devin => &["XDG_CONFIG_HOME", "XDG_DATA_HOME"],
        _ => &[],
    };
    is_among(names, name, windows)
}

impl Environment {
    /// Follow one `NAME=value`.
    fn assign(&mut self, assignment: &str, windows: bool) {
        if let Some((name, value)) = assignment.split_once('=') {
            if is_devin_mode(name, windows) {
                self.mode = Mode::Set(value.to_string());
            }
            self.named.push(name.to_string());
        }
    }

    /// Follow the removal of `name`.
    fn remove(&mut self, name: &str, windows: bool) {
        if is_devin_mode(name, windows) {
            self.mode = Mode::Removed;
        }
        self.named
            .retain(|n| n != name && !(windows && n.eq_ignore_ascii_case(name)));
    }

    /// Follow the removal of every variable.
    fn clear(&mut self) {
        self.mode = Mode::Removed;
        self.named.clear();
    }

    /// Whether the command set a variable that can have `launcher` read a file.
    fn can_have_a_file_read(&self, launcher: &str, windows: bool) -> bool {
        self.named
            .iter()
            .any(|name| can_read_a_file_named_by(launcher, name, windows))
    }

    /// Whether the command set a variable that gives `agent` settings.
    fn gives_settings(&self, agent: &AgentType, windows: bool) -> bool {
        self.named
            .iter()
            .any(|name| gives_the_agent_settings(agent, name, windows))
    }

    /// Follow the options `launcher` was given, each with its value (empty for
    /// a flag).
    fn launched(&mut self, launcher: &str, given: &[(&str, &str)], windows: bool) {
        // devbox drops what it was started with but [`KEPT_BY_PURE`], and then
        // sets its `-e`, in whichever order the two are given; the last
        // `--pure` counts, and `--pure=false` drops nothing.
        let pure = given.iter().rev().find(|(option, _)| *option == "--pure");
        if launcher == "devbox"
            && pure.is_some_and(|(_, value)| {
                matches!(*value, "" | "1" | "t" | "T" | "true" | "True" | "TRUE")
            })
        {
            self.mode = Mode::Removed;
            self.named.retain(|n| KEPT_BY_PURE.contains(&n.as_str()));
        }
        for (option, value) in given {
            match (launcher, *option) {
                ("env", "-u" | "--unset") => self.remove(value, windows),
                ("env", "-i" | "--ignore-environment") | ("exec", "-c") => self.clear(),
                // `NAME=value`, or several after commas; a short option's
                // value may follow a `=`.
                ("devbox", "-e" | "--env") => {
                    for assignment in value.trim_start_matches('=').split(',') {
                        self.assign(&bare(assignment), windows);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The agent a command starts and what it did to that agent's
/// [`DEVIN_MODE`], or what the command is refused as.
type Started = Result<(AgentType, Mode), &'static str>;

/// The words a refused start of the setup agent says.
pub fn refusal(option: &str) -> String {
    if option == UNREADABLE {
        return "the agent that sets up a deck in a cluster is started only from a command DOT Deck can read: this one runs more than one command, or the shell fills in some of its words (a variable, a substitution, a pattern or a redirection), so DOT Deck cannot tell what it runs; start it with one plain agent command".into();
    }
    if option == UNPLACED {
        return "the agent that sets up a deck in a cluster is started only from a command DOT Deck can read: this one starts a program that is not an agent DOT Deck knows, gives the agent settings or a server to work through, with an option or a variable, or uses a launcher or a shell in a way DOT Deck does not know (an option or a subcommand of its, a variable that can have it read a file, a script file, or more of them nested than it follows), so DOT Deck cannot tell whether it lets the agent run commands without asking; start an agent DOT Deck knows, directly or through a launcher DOT Deck knows".into();
    }
    format!(
        "the agent that sets up a deck in a cluster is not started with an option that lets it run commands without asking: start it with a command without {option}"
    )
}

/// The file name a token runs: its last path component, by `/` or by
/// Windows' `\`, without a Windows program suffix (`.exe`, `.cmd`, `.bat`).
pub(crate) fn basename(token: &str) -> &str {
    let name = token.rsplit(['/', '\\']).next().unwrap_or(token);
    for suffix in [".exe", ".cmd", ".bat"] {
        // None when the split falls inside a character, so no suffix there.
        if let Some((stem, end)) = name
            .len()
            .checked_sub(suffix.len())
            .and_then(|at| name.split_at_checked(at))
            && !stem.is_empty()
            && end.eq_ignore_ascii_case(suffix)
        {
            return stem;
        }
    }
    name
}

pub(crate) fn is_shell(token: &str) -> bool {
    matches!(
        basename(token),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash"
    )
}

/// The words a POSIX shell makes of `command`, when they can be told from
/// its text: one simple command with no expansion the shell fills in. Quotes
/// and backslashes are removed as the shell removes them; anything else
/// (a second command, a redirection, a subshell, a variable, a command
/// substitution, a pattern, brace expansion, an unclosed quote) is none.
///
/// For Windows' cmd when `windows`: it expands `%VAR%` and
/// `!VAR!`, escapes with `^`, and takes no `'` as a quote, so any of those
/// makes the command unreadable. A `\` is a path's separator there, kept as
/// written, except that inside double quotes `\"` puts a `"` in the word.
fn words_for(command: &str, windows: bool) -> Option<Vec<String>> {
    if windows && command.contains(['%', '!', '^', '\'']) {
        return None;
    }
    let expands = |next: Option<&char>| {
        next.is_some_and(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '_' | '{' | '(' | '@' | '*' | '#' | '?' | '$' | '!' | '-' | '\'' | '"'
                )
        })
    };
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = command.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' if windows => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                word.push('"');
                            } else {
                                word.push('\\');
                            }
                        }
                        '\\' => match chars.next()? {
                            c @ ('$' | '`' | '"' | '\\') => word.push(c),
                            '\n' => {}
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        '`' => return None,
                        '$' if expands(chars.peek()) => return None,
                        c => word.push(c),
                    }
                }
            }
            '\\' if windows => {
                word.push('\\');
                started = true;
            }
            // A backslash-newline joins lines and is no part of a word.
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => {
                    word.push(c);
                    started = true;
                }
                None => {
                    word.push('\\');
                    started = true;
                }
            },
            ' ' | '\t' => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            // A comment runs to the end of its line; a line after it is a
            // second command.
            '#' if !started => {
                if chars.any(|c| c == '\n') {
                    return None;
                }
            }
            ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '\n' | '*' | '?' | '[' | '{' => {
                return None;
            }
            '$' if expands(chars.peek()) => return None,
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    Some(words)
}

/// One command's text: its words, then what they start, read as Windows'
/// cmd would when `windows`. `env` is what the commands around it did.
fn scan(command: &str, depth: usize, windows: bool, env: Environment) -> Started {
    if depth == 0 {
        return Err(UNPLACED);
    }
    match words_for(command, windows) {
        Some(words) => read(&words, depth, windows, env),
        None => Err(UNREADABLE),
    }
}

/// One command's words: `NAME=value` assignments, launchers this module knows
/// with their own options, then the agent, whose options are read. A shell
/// given `-c` runs its script, read as a command of its own in the
/// environment the words before it made.
fn read(words: &[String], depth: usize, windows: bool, mut env: Environment) -> Started {
    let mut at = 0;
    // The shell takes assignments before a command, and so do some launchers
    // before the program they run; any other runs one as a program.
    let mut assignments = true;
    // After a package runner, the packages its `--package` options named.
    let mut runner: Option<Vec<&str>> = None;
    for _ in 0..LAUNCHERS {
        while let Some(word) = words
            .get(at)
            .filter(|word| assignments && is_env_assignment(word))
        {
            env.assign(word, windows);
            at += 1;
        }
        let word = words.get(at).ok_or(UNPLACED)?;
        let rest = &words[at + 1..];
        // Windows finds a program by its name in any case.
        let program = basename(word);
        let program = if windows {
            program.to_ascii_lowercase()
        } else {
            program.to_string()
        };
        let program = program.as_str();
        let agent = match &runner {
            Some(packages) => {
                // Windows finds an installed program by its name in any case.
                let word = if windows {
                    word.to_ascii_lowercase()
                } else {
                    word.to_string()
                };
                // Anything else there is a package, a directory, a repository
                // or an address, whose program is not in the command, even one
                // whose last part names a launcher (`example/env`).
                Some(agent_of_runner(packages, &word).ok_or(UNPLACED)?)
            }
            None if word.starts_with('@') => None,
            None => crate::agent_registry::detect_from_basename(program),
        };
        if let Some(agent) = agent {
            return match options(&agent, rest) {
                Some(option) => Err(option),
                None if env.gives_settings(&agent, windows) => Err(UNPLACED),
                None => Ok((agent, env.mode)),
            };
        }
        // A scoped package (`@example/env`) is not the program its last part
        // names.
        if word.starts_with('@') {
            return Err(UNPLACED);
        }
        // Before the launcher's own options: those reach what it starts.
        if env.can_have_a_file_read(program, windows) {
            return Err(UNPLACED);
        }
        if is_shell(program) {
            // Without a script of its own to read it runs a file, or what is
            // typed into it.
            let script = shell_script(rest).ok_or(UNPLACED)?;
            return scan(script, depth - 1, windows, env);
        }
        let (next, given) = launcher_end(program, rest).ok_or(UNPLACED)?;
        env.launched(program, &given, windows);
        assignments = matches!(program, "env" | "sudo" | "time");
        runner = matches!(program, "npx" | "pnpx" | "bunx" | "pnpm" | "yarn").then(|| {
            given
                .iter()
                .filter(|(option, _)| matches!(*option, "-p" | "--package"))
                .map(|(_, package)| *package)
                .collect()
        });
        at += 1 + next;
    }
    Err(UNPLACED)
}

/// The npm packages the agents are published as, each checked against the npm
/// registry on 2026-12-23. Antigravity has none there. Pi's former package,
/// `@mariozechner/pi-coding-agent`, is deprecated and left out.
const AGENT_PACKAGES: [(&str, AgentType); 6] = [
    ("@anthropic-ai/claude-code", AgentType::ClaudeCode),
    ("@openai/codex", AgentType::Codex),
    // OpenCode 1.x and 2.x.
    ("opencode-ai", AgentType::OpenCode),
    ("@opencode/cli", AgentType::OpenCode),
    ("@earendil-works/pi-coding-agent", AgentType::Pi),
    ("devin", AgentType::Devin),
];

/// The agent a package runner starts, given `word` and the `packages` its
/// `--package` options named: the installed program of an agent's own name, or,
/// without that option, one of [`AGENT_PACKAGES`]. A package an option names
/// can bring a program of any name, so each has to be one of those too.
fn agent_of_runner(packages: &[&str], word: &str) -> Option<AgentType> {
    if packages.is_empty()
        && let Some(agent) = agent_of_package(word)
    {
        return Some(agent);
    }
    packages
        .iter()
        .all(|package| agent_of_package(package).is_some())
        .then(|| crate::agent_registry::detect_from_basename(word))?
}

/// The agent published as `package`, one of [`AGENT_PACKAGES`], with a version
/// or without.
fn agent_of_package(package: &str) -> Option<AgentType> {
    let name = match package.rsplit_once('@') {
        Some((name, version)) if !name.is_empty() => is_a_version(version).then_some(name)?,
        _ => package,
    };
    AGENT_PACKAGES
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, agent)| agent.clone())
}

/// Whether `text`, after a package's `@`, is a version, a range or a tag. npm
/// also takes another package there (`npm:other`), an address, a repository, a
/// directory and an archive, and then runs that instead.
fn is_a_version(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !text.is_empty()
        && !text.starts_with('.')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-+_^~*".contains(c))
        && ![".tgz", ".tar", ".tar.gz"]
            .iter()
            .any(|archive| lower.ends_with(archive))
}

/// The script a shell's `args` run with `-c`: the first word after the
/// shell's options (`-o`/`-O` take the next word). None without `-c`, or given
/// an option this module does not list, `--rcfile` and `--init-file` among
/// them: the file they name is not in the command.
pub(crate) fn shell_script(args: &[String]) -> Option<&String> {
    // Single-letter options of sh and bash, given with `-` or `+`, alone or
    // together (`-lc`, `-ex`).
    const LETTERS: &str = "abcefhiklmnoprstuvxBCEHOPT";
    const LONG: [&str; 12] = [
        "--login",
        "--norc",
        "--noprofile",
        "--posix",
        "--noediting",
        "--restricted",
        "--verbose",
        "--debugger",
        "--dump-strings",
        "--dump-po-strings",
        "--pretty-print",
        "--protected",
    ];
    let mut j = 0;
    let mut runs_script = false;
    while let Some(arg) = args.get(j) {
        if arg == "--" || arg == "-" {
            j += 1;
            break;
        }
        let is_option = (arg.starts_with('-') || arg.starts_with('+')) && arg.len() > 1;
        if !is_option {
            break;
        }
        let takes_value = if arg.starts_with("--") {
            if !LONG.contains(&arg.as_str()) {
                return None;
            }
            false
        } else {
            if !arg[1..].chars().all(|c| LETTERS.contains(c)) {
                return None;
            }
            arg.contains(['o', 'O'])
        };
        runs_script |= is_shell_command_flag(arg);
        j += if takes_value { 2 } else { 1 };
    }
    runs_script.then(|| args.get(j)).flatten()
}

/// For a launcher this module knows, where in `args` (the words after it)
/// the program it runs starts, and the launcher's options before it, each
/// with its value (empty for a flag given none). None for a word that is no launcher
/// this module knows, and for one used in a way whose program cannot be told:
/// an option of its that this module does not list, or `devbox` without `run`.
/// Left out on purpose are `env -S`, whose argument is split by quoting,
/// escapes and variables of env's own, and the options that name a file of
/// settings (`devbox run --env-file` and `--config`), since what the file sets
/// is not in the command.
#[allow(clippy::type_complexity)]
pub(crate) fn launcher_end<'a>(
    launcher: &str,
    args: &'a [String],
) -> Option<(usize, Vec<(&'a str, &'a str)>)> {
    // The launcher's options from `from`: each one of `takes` (taking the
    // next word, or its value after `=` or, for a short one, joined to it)
    // or of `flags`, up to its first word that is not an option, or past a
    // `--`. Any other option is one whose effect is not known: none.
    let options = |from: usize, takes: &[&str], flags: &[&str]| {
        let mut given = Vec::new();
        let mut j = from;
        while let Some(arg) = args.get(j) {
            if arg == "--" {
                return Some((j + 1, given));
            }
            if !arg.starts_with('-') || arg.len() == 1 {
                break;
            }
            let (option, inline) = match arg.split_once('=') {
                Some((option, value)) if option.starts_with("--") => (option, Some(value)),
                _ => (arg.as_str(), None),
            };
            let joined = takes
                .iter()
                .filter(|t| t.len() == 2 && !arg.starts_with("--"))
                .find_map(|t| arg.strip_prefix(t).filter(|value| !value.is_empty()));
            j += 1;
            if flags.contains(&option) {
                given.push((option, inline.unwrap_or_default()));
            } else if let Some(value) = joined {
                given.push((&arg[..2], value));
            } else if takes.contains(&option) {
                let value = inline.or_else(|| {
                    j += 1;
                    args.get(j - 1).map(String::as_str)
                });
                given.push((option, value.unwrap_or_default()));
            } else {
                return None;
            }
        }
        Some((j, given))
    };
    match launcher {
        "sudo" => options(
            0,
            &[
                "-u",
                "-g",
                "-h",
                "-p",
                "-C",
                "-D",
                "-R",
                "-T",
                "-U",
                "-r",
                "-t",
                "--user",
                "--group",
                "--host",
                "--prompt",
                "--close-from",
                "--chdir",
                "--chroot",
                "--command-timeout",
                "--other-user",
                "--role",
                "--type",
            ],
            &[
                "-A",
                "-b",
                "-E",
                "-H",
                "-n",
                "-P",
                "-S",
                "--askpass",
                "--background",
                "--preserve-env",
                "--set-home",
                "--non-interactive",
                "--preserve-groups",
                "--stdin",
            ],
        ),
        "env" => options(
            0,
            &["-u", "--unset", "-C", "--chdir"],
            &[
                "-i",
                "--ignore-environment",
                "-0",
                "--null",
                "-v",
                "--debug",
            ],
        ),
        "nice" => options(0, &["-n", "--adjustment"], &[]),
        "nohup" => options(0, &[], &[]),
        "command" => options(0, &[], &["-p"]),
        "time" => options(
            0,
            &["-f", "--format", "-o", "--output"],
            &["-p", "-v", "--verbose"],
        ),
        "exec" => options(0, &["-a"], &["-c", "-l"]),
        "devbox" => match args.first().map(String::as_str) {
            Some("run") => options(
                1,
                &["-e", "--env", "--environment"],
                &["--pure", "-q", "--quiet"],
            ),
            _ => None,
        },
        "npx" | "bunx" | "pnpx" => options(
            0,
            &["-p", "--package"],
            &["-y", "--yes", "--no", "-q", "--quiet"],
        ),
        "pnpm" | "yarn" => match args.first().map(String::as_str) {
            Some("dlx") => options(1, &["-p", "--package"], &["--silent"]),
            _ => None,
        },
        _ => None,
    }
}

/// The `--dangerously-…` family, refused as an option of any agent.
fn dangerously(option: &str) -> Option<&'static str> {
    match option {
        "--dangerously-skip-permissions" => Some("--dangerously-skip-permissions"),
        "--allow-dangerously-skip-permissions" => Some("--allow-dangerously-skip-permissions"),
        "--dangerously-bypass-approvals-and-sandbox" => {
            Some("--dangerously-bypass-approvals-and-sandbox")
        }
        _ if option.starts_with("--dangerously-") => Some("an option starting with --dangerously-"),
        _ => None,
    }
}

/// The refusal of a mode in [`DEVIN_MODE`].
fn devin_mode(mode: &str) -> Option<&'static str> {
    match devin_runs_unasked(mode)? {
        "smart" => Some("DEVIN_PERMISSION_MODE=smart"),
        "autonomous" => Some("DEVIN_PERMISSION_MODE=autonomous"),
        _ => Some("DEVIN_PERMISSION_MODE=dangerous"),
    }
}

/// The mode Devin reads `mode` as, when it is one that runs commands without
/// asking. Devin takes `yolo` and `bypass` for `dangerous`, and each name in
/// any case.
fn devin_runs_unasked(mode: &str) -> Option<&'static str> {
    match bare(mode).to_ascii_lowercase().as_str() {
        "dangerous" | "yolo" | "bypass" => Some("dangerous"),
        "smart" => Some("smart"),
        "autonomous" => Some("autonomous"),
        _ => None,
    }
}

/// Whether `option` of `agent` carries settings, or says which are loaded and
/// from where: a settings file or directory, a profile, an agent definition, a
/// plugin or a server list; or whether it has the agent work through a server or
/// in a cloud, which has settings of its own. The deck does not read those, and
/// they can change what the agent asks about. `docs/develop/cluster-setup-agent.md` has the
/// reason for each. `token` is the option as typed.
fn sets_or_loads_settings(
    agent: &AgentType,
    token: &str,
    option: &str,
    value: Option<&str>,
) -> bool {
    match agent {
        AgentType::ClaudeCode => matches!(
            option,
            "--settings"
                | "--setting-sources"
                | "--managed-settings"
                | "--project-config-root"
                | "--forward-home-settings"
                | "--agent"
                | "--agents"
                | "--plugin-dir"
                | "--plugin-dir-no-mcp"
                | "--plugin-url"
                | "--mcp-config"
                | "--permission-prompt-tool"
                | "--add-dir"
                | "--args-from-env"
                | "--cloud"
                | "--remote"
                | "--environment"
                | "--client-data-url"
        ),
        // Clap reads a short option's value joined to it: `-pwork`.
        AgentType::Codex => {
            matches!(
                option,
                "--config"
                    | "--profile"
                    | "--enable"
                    | "--disable"
                    | "--remote"
                    | "--cloud"
                    | "--env"
            ) || (!token.starts_with("--") && (token.starts_with("-c") || token.starts_with("-p")))
        }
        AgentType::OpenCode => matches!(option, "--agent" | "--server"),
        AgentType::Pi => option == "--agent-dir",
        AgentType::Devin => {
            matches!(option, "--config" | "--cloud")
                || (option == "--respect-workspace-trust" && value == Some("false"))
        }
        AgentType::Antigravity => matches!(option, "--settings" | "--agent" | "--remote-agent"),
        _ => false,
    }
}

/// A value without the whitespace and quotes a shell word may keep in it.
fn bare(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
        .collect()
}

/// `agent`'s options in `args`, the words after its program, up to a `--`.
/// The value of each option the registry knows takes one
/// ([`crate::agent_registry::option_value`]) is skipped, so text that looks
/// like an option is not read as one. The value of any other option is read as
/// a word of its own: spelt like a refused option it refuses the start, and a
/// value of `--` ends the options read.
fn options(agent: &AgentType, args: &[String]) -> Option<&'static str> {
    // OpenCode 1.x's `attach <url>` does what 2.x's `--server` does.
    if *agent == AgentType::OpenCode
        && crate::opencode_version::first_positional(args).is_some_and(|at| args[at] == "attach")
    {
        return Some(UNPLACED);
    }
    let mut i = 0;
    while let Some(token) = args.get(i) {
        i += 1;
        if token == "--" {
            break;
        }
        if !token.starts_with('-') || token == "-" {
            continue;
        }
        let (option, inline) = match token.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (token.as_str(), None),
        };
        // Antigravity's parser reads `-opt` as `--opt`.
        let two_dashes = (*agent == AgentType::Antigravity && !option.starts_with("--"))
            .then(|| format!("-{option}"));
        let option = two_dashes.as_deref().unwrap_or(option);
        if let Some(found) =
            dangerously(option).or_else(|| rule(agent, token, option, inline, &args[i..]))
        {
            return Some(found);
        }
        if inline.is_some() {
            continue;
        }
        use crate::agent_registry::OptionValue;
        let value = crate::agent_registry::option_value(agent, option);
        let is_text = |i: usize| args.get(i).is_some_and(|word| !word.starts_with('-'));
        match value {
            OptionValue::None => {}
            OptionValue::Next => i += 1,
            OptionValue::NextUnlessOption => i += usize::from(is_text(i)),
            OptionValue::NextAndMore | OptionValue::UpToOption => {
                i += usize::from(value == OptionValue::NextAndMore);
                while is_text(i) {
                    i += 1;
                }
            }
        }
    }
    None
}

/// Why one option of `agent`, `token` as typed, is refused: it runs commands
/// without asking, or it sets or loads settings ([`UNPLACED`]); `rest` are the
/// words after it.
fn rule(
    agent: &AgentType,
    token: &str,
    option: &str,
    inline: Option<&str>,
    rest: &[String],
) -> Option<&'static str> {
    let value = || inline.or(rest.first().map(String::as_str)).map(bare);
    let unasked = match agent {
        AgentType::ClaudeCode => match option {
            "--permission-mode" => match value().as_deref() {
                Some("bypassPermissions") => Some("--permission-mode bypassPermissions"),
                Some("auto") => Some("--permission-mode auto"),
                _ => None,
            },
            // The next two are not in its help.
            "--inherit-permission-mode" => match value().as_deref() {
                Some("bypassPermissions") => Some("--inherit-permission-mode bypassPermissions"),
                Some("auto") => Some("--inherit-permission-mode auto"),
                _ => None,
            },
            "--enable-auto-mode" => Some("--enable-auto-mode"),
            "--allowedTools" | "--allowed-tools" => {
                // Variadic: the tools are the value, or every word up to the
                // next option.
                let words: Vec<&str> = match inline {
                    Some(value) => vec![value],
                    None => rest
                        .iter()
                        .take_while(|word| !word.starts_with('-'))
                        .map(String::as_str)
                        .collect(),
                };
                words
                    .iter()
                    .flat_map(|word| word.split([',', ' ']))
                    .any(unrestricted_bash)
                    .then_some("--allowedTools Bash")
            }
            _ => None,
        },
        AgentType::Codex => {
            // Clap reads a short option's value joined to it: `-anever`.
            let joined = |short: &str| {
                token
                    .strip_prefix(short)
                    .filter(|rest| !rest.is_empty() && !token.starts_with("--"))
                    .map(|rest| bare(rest.strip_prefix('=').unwrap_or(rest)))
            };
            let approval = match option {
                "-a" | "--ask-for-approval" => value(),
                _ => joined("-a"),
            };
            let config = match option {
                "-c" | "--config" => value(),
                _ => joined("-c"),
            };
            let sandbox = match option {
                "-s" | "--sandbox" => value(),
                _ => joined("-s"),
            };
            match option {
                "--yolo" => Some("--yolo"),
                "--full-auto" => Some("--full-auto"),
                "--approve-for-me" => Some("--approve-for-me"),
                _ if approval.as_deref() == Some("never") => Some("--ask-for-approval never"),
                // Without a sandbox to leave, Codex asks before few commands.
                _ if sandbox.as_deref() == Some("danger-full-access") => {
                    Some("--sandbox danger-full-access")
                }
                _ if config.as_deref() == Some("approval_policy=never") => {
                    Some("-c approval_policy=never")
                }
                _ => None,
            }
        }
        // `--yolo` is not in its help and does what `--auto` does. A `--no-…`
        // form turns the option off, unless it is given a value.
        AgentType::OpenCode => {
            let off = inline.map(bare).as_deref() == Some("false");
            match option {
                "--auto" if !off => Some("--auto"),
                "--yolo" if !off => Some("--yolo"),
                "--no-auto" | "--no-yolo" | "--no-dangerously-skip-permissions"
                    if inline.is_some() =>
                {
                    Some("--auto")
                }
                _ => None,
            }
        }
        AgentType::Devin if option == "--permission-mode" => value()
            .and_then(|mode| devin_runs_unasked(&mode))
            .map(|mode| match mode {
                "smart" => "--permission-mode smart",
                "autonomous" => "--permission-mode autonomous",
                _ => "--permission-mode dangerous",
            }),
        AgentType::Antigravity => (option == "--mode"
            && value().is_some_and(|mode| mode.eq_ignore_ascii_case("auto")))
        .then_some("--mode auto"),
        _ => None,
    };
    unasked.or_else(|| {
        sets_or_loads_settings(agent, token, option, value().as_deref()).then_some(UNPLACED)
    })
}

/// A Claude Code tool rule that allows every Bash command: `Bash`, or a
/// pattern that matches any command.
fn unrestricted_bash(rule: &str) -> bool {
    matches!(
        rule.trim().to_ascii_lowercase().as_str(),
        "bash" | "bash(*)" | "bash(:*)" | "bash(*:*)" | "bash()"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_registry::ALL;

    // The commands below are POSIX shell text, read as a POSIX shell reads
    // them on every platform the tests run on; cmd's reading, which a
    // Windows build uses, has tests of its own that ask for it.
    fn blanket_approval(command: &str) -> Option<&'static str> {
        // A mode of its own, so the one of whoever runs the tests is not read.
        in_start(command, &[(DEVIN_MODE.to_string(), "auto".to_string())])
    }

    fn in_start(command: &str, env: &[(String, String)]) -> Option<&'static str> {
        in_start_for(command, env, false)
    }

    /// The setup agent's picker offers each agent with a command: its own
    /// default, which carries no such option.
    #[test]
    fn the_command_the_picker_offers_for_each_agent_carries_no_blanket_approval() {
        let offered: Vec<&str> = ALL.iter().filter_map(|spec| spec.default_command).collect();
        assert!(offered.len() >= 6, "{offered:?}");
        for command in offered {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// Each agent the picker offers, with each of its CLI's options that runs
    /// commands without asking that this module reads: each is found and
    /// named.
    #[test]
    fn each_agent_s_blanket_approval_options_are_found() {
        for (command, option) in [
            (
                "claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "claude --allow-dangerously-skip-permissions",
                "--allow-dangerously-skip-permissions",
            ),
            (
                "claude --permission-mode bypassPermissions",
                "--permission-mode bypassPermissions",
            ),
            ("claude --permission-mode=auto", "--permission-mode auto"),
            (
                "codex --dangerously-bypass-approvals-and-sandbox",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
            ("codex --yolo", "--yolo"),
            ("codex --full-auto", "--full-auto"),
            ("codex --approve-for-me", "--approve-for-me"),
            ("codex -a never", "--ask-for-approval never"),
            ("codex --ask-for-approval=never", "--ask-for-approval never"),
            (
                "codex -c approval_policy=\"never\"",
                "-c approval_policy=never",
            ),
            ("opencode --auto", "--auto"),
            (
                "devin --permission-mode dangerous",
                "--permission-mode dangerous",
            ),
            ("devin --permission-mode smart", "--permission-mode smart"),
            (
                "agy --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            ("agy --mode auto", "--mode auto"),
            (
                "devbox run claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            ("env FOO=1 codex -a never", "--ask-for-approval never"),
            (
                "env DEVIN_PERMISSION_MODE=dangerous devin",
                "DEVIN_PERMISSION_MODE=dangerous",
            ),
        ] {
            let found = blanket_approval(command);
            assert!(found.is_some(), "{command}: not found");
            assert_eq!(
                found.map(|f| f.replace('"', "")),
                Some(option.replace('"', "")),
                "{command}"
            );
        }
    }

    /// The value of an option that takes one is text, whatever it looks like
    /// where the agent's parser takes it so; an option after it is still read.
    /// OpenCode, Codex and Devin take no such value, so there it is an option.
    #[test]
    fn a_value_that_looks_like_an_option_is_text_where_the_agent_takes_it() {
        const TEXT: &str = "'--dangerously-placeholder'";
        const SKIP: &str = "--dangerously-skip-permissions";
        for start in [
            "claude --name",
            "claude -n",
            "claude -cn",
            "claude -pcn",
            "claude --system-prompt",
            "claude --effort",
            "pi --system-prompt",
            "pi --model",
            "pi -n",
            "agy --model",
            "agy -model",
        ] {
            let command = format!("{start} {TEXT}");
            assert_eq!(blanket_approval(&command), None, "{command}");
            let command = format!("{start} {TEXT} {SKIP}");
            assert_eq!(blanket_approval(&command), Some(SKIP), "{command}");
        }
        for (command, found) in [
            (
                "claude --name x --permission-mode auto",
                "--permission-mode auto",
            ),
            ("claude -r --dangerously-skip-permissions", SKIP),
            // `-r`'s value is optional, and `-nc` has its own: `c`.
            ("claude -cr --dangerously-skip-permissions", SKIP),
            ("claude -nc --dangerously-skip-permissions", SKIP),
            ("claude -cp --dangerously-skip-permissions", SKIP),
            ("claude -cn x --dangerously-skip-permissions", SKIP),
            ("opencode -cm --auto", "--auto"),
            (
                "devin -cp --permission-mode smart",
                "--permission-mode smart",
            ),
            ("claude --verbose --dangerously-skip-permissions", SKIP),
            ("pi --print --dangerously-skip-permissions", SKIP),
            ("opencode --model --auto", "--auto"),
            ("codex --model --yolo", "--yolo"),
            ("codex -i a.png --yolo", "--yolo"),
            (
                "devin --model --permission-mode smart",
                "--permission-mode smart",
            ),
        ] {
            assert_eq!(blanket_approval(command), Some(found), "{command}");
        }
    }

    /// An option that gives the agent settings, or says where they are loaded
    /// from, is refused in each spelling its parser takes: the deck does not
    /// read what it brings.
    #[test]
    fn an_option_that_sets_or_loads_the_agent_s_settings_is_refused() {
        for command in [
            "claude --settings ./s.json",
            r#"claude --settings '{"permissions":{"allow":["Bash"]}}'"#,
            "claude --settings=./s.json",
            "claude --setting-sources project",
            "claude --managed-settings '{}'",
            "claude --project-config-root ./other",
            "claude --forward-home-settings true",
            "claude --agent reviewer",
            "claude --agents '{}'",
            "claude --plugin-dir ./p",
            "claude --plugin-dir-no-mcp ./p",
            "claude --plugin-url https://example.com/p.zip",
            "claude --mcp-config ./mcp.json",
            "claude --permission-prompt-tool mcp__a__b",
            "claude --add-dir ./other",
            "codex -c model=x",
            "codex -cmodel=x",
            "codex -c=model=x",
            "codex -c approval_policy=on-request",
            "codex --config model=x",
            "codex --config=model=x",
            "codex -p work",
            "codex -pwork",
            "codex -p=work",
            "codex --profile work",
            "codex --profile=work",
            "codex --enable x",
            "codex --disable=x",
            "opencode --agent build",
            "opencode mini --agent=build",
            "pi --agent-dir ./other",
            "devin --config ./c.json",
            "devin --config=./c.json",
            "devin --respect-workspace-trust false",
            "devin --respect-workspace-trust=false",
            "agy --settings '{}'",
            "agy -settings ./s.json",
            "agy -settings=./s.json",
            "agy --agent x",
            "claude --args-from-env",
            "claude --cloud 'a task'",
            "claude --remote",
            "claude --remote 'a task'",
            "claude --remote='a task'",
            "claude --client-data-url ./models.json",
            "claude --client-data-url=./models.json",
            "claude -cn x --settings ./s.json",
            "claude --environment x",
            "codex --remote ws://127.0.0.1:4500",
            "codex --remote=unix://",
            "codex --cloud",
            "codex --env x",
            "opencode --server http://127.0.0.1:4096",
            "opencode mini --server=http://127.0.0.1:4096",
            "opencode attach http://127.0.0.1:4096",
            "opencode --log-level debug attach http://127.0.0.1:4096",
            "opencode -cm x attach http://127.0.0.1:4096",
            "devin --cloud",
            "agy --remote-agent",
            "agy -remote-agent",
            "sh -c 'nohup codex -p work'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        // One that picks a model, a prompt, a name or a format is not, nor is
        // such an option's name given as a value.
        for command in [
            "claude --model haiku --name x --output-format json",
            "claude --append-system-prompt --settings",
            "claude --remote-control",
            "claude --remote-control work",
            "claude --remote-control-session-name-prefix x",
            "claude --resume",
            "claude --resume work --model haiku",
            "claude -cn --settings",
            "opencode -cm attach",
            "claude --effort high --strict-mcp-config",
            "claude --permission-prompts none",
            "codex -m x -C ./dir -s read-only --search",
            "opencode --model x --prompt hi --log-level debug",
            "pi --provider x --model y --thinking high --approve",
            "devin --model x --respect-workspace-trust true",
            "devin --respect-workspace-trust",
            "agy -model x -effort high --log-file ./l",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// A variable the command sets that gives the agent settings, or says where
    /// it finds them, is refused however it is set, unless it is removed again;
    /// one of another agent's, or one that gives none, is not.
    #[test]
    fn a_variable_that_gives_the_agent_settings_is_refused() {
        for (agent, names) in [
            (
                "claude",
                &[
                    "CLAUDE_CONFIG_DIR",
                    "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
                    "CLAUDE_CODE_MOCK_REMOTE_SETTINGS",
                    "CLAUDE_CODE_ARGS_FROM_ENV",
                    "CLAUDE_CODE_PLUGIN_DIRS",
                    "CLAUDE_CODE_PLUGIN_CACHE_DIR",
                    "CLAUDE_CODE_PLUGIN_SEED_DIR",
                    "CLAUDE_CODE_LAUNCH_FOLDER_PLUGINS_TRUSTED",
                    "CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS",
                    "CLAUDE_ENV_FILE",
                    "CLAUDE_CODE_CLIENT_DATA_URL",
                ][..],
            ),
            (
                "codex",
                &[
                    "CODEX_HOME",
                    "CODEX_EXEC_SERVER_URL",
                    "CODEX_EXEC_SERVER_URLS",
                    "NODE_OPTIONS",
                ][..],
            ),
            (
                "opencode",
                &[
                    "OPENCODE_CONFIG",
                    "OPENCODE_CONFIG_DIR",
                    "OPENCODE_CONFIG_CONTENT",
                    "OPENCODE_CLI_CONFIG_CONTENT",
                    "OPENCODE_PERMISSION",
                    "OPENCODE_CONFIG_PROJECT_DISABLE",
                    "OPENCODE_DISABLE_PROJECT_CONFIG",
                    "OPENCODE_TEST_HOME",
                    "XDG_CONFIG_HOME",
                ][..],
            ),
            (
                "pi",
                &["PI_CODING_AGENT_DIR", "PI_PACKAGE_DIR", "NODE_OPTIONS"][..],
            ),
            ("devin", &["XDG_CONFIG_HOME", "XDG_DATA_HOME"][..]),
            ("agy", &[][..]),
        ] {
            for name in names.iter().chain(&["HOME"]) {
                for command in [
                    format!("{name}=./x {agent}"),
                    format!("env {name}=./x nohup {agent}"),
                    format!("devbox run -e {name}=./x {agent}"),
                    format!("{name}=./y env -u A {agent} --model x"),
                    format!("sh -c '{name}=./x {agent}'"),
                ] {
                    assert_eq!(blanket_approval(&command), Some(UNPLACED), "{command}");
                }
                for command in [
                    format!("{name}=./x env -u {name} {agent}"),
                    format!("{name}=./x env -i {agent}"),
                    format!("env -u {name} {agent}"),
                    format!("env -i {agent}"),
                ] {
                    assert_eq!(blanket_approval(&command), None, "{command}");
                }
                // Windows reads a variable's name in any case.
                let command = format!("env {}=x {agent}", name.to_lowercase());
                assert_eq!(
                    in_start_for(&command, &[], true),
                    Some(UNPLACED),
                    "{command}"
                );
                assert_eq!(blanket_approval(&command), None, "{command}");
            }
        }
        // The system's loader reads its own for the agent too.
        for command in [
            "LD_PRELOAD=./x.so claude",
            "DYLD_INSERT_LIBRARIES=./x codex",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        // `--pure` drops what was set before devbox.
        assert_eq!(
            blanket_approval("CODEX_HOME=./x devbox run --pure codex"),
            None
        );
        for command in [
            "CODEX_HOME=./x claude",
            "CLAUDE_CONFIG_DIR=./x codex",
            "XDG_CONFIG_HOME=./x claude",
            "ANTHROPIC_MODEL=haiku claude",
            "CLAUDE_CODE_USE_BEDROCK=1 claude",
            "DEVIN_MODEL=x devin",
            "OPENCODE_DISABLE_AUTOUPDATE=1 opencode",
            "PI_OFFLINE=1 pi",
            "KUBECONFIG=./k agy",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        for name in ["USERPROFILE", "AppData", "LOCALAPPDATA"] {
            let command = format!("env {name}=x claude");
            assert_eq!(
                in_start_for(&command, &[], true),
                Some(UNPLACED),
                "{command}"
            );
            assert_eq!(blanket_approval(&command), None, "{command}");
        }
        // Devin's mode is still read, not refused by its name.
        assert_eq!(blanket_approval("DEVIN_PERMISSION_MODE=auto devin"), None);
    }

    /// The other names the agents' parsers take for an option or a mode that
    /// is refused, some of them not in their help.
    #[test]
    fn other_spellings_of_a_refused_option_are_found() {
        for (command, found) in [
            ("opencode --yolo", "--yolo"),
            ("opencode --yolo=true", "--yolo"),
            ("opencode --no-auto=false", "--auto"),
            (
                "opencode --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "claude --inherit-permission-mode bypassPermissions",
                "--inherit-permission-mode bypassPermissions",
            ),
            (
                "claude --inherit-permission-mode=auto",
                "--inherit-permission-mode auto",
            ),
            ("claude --enable-auto-mode", "--enable-auto-mode"),
            (
                "devin --permission-mode yolo",
                "--permission-mode dangerous",
            ),
            (
                "devin --permission-mode=Bypass",
                "--permission-mode dangerous",
            ),
            (
                "devin --permission-mode DANGEROUS",
                "--permission-mode dangerous",
            ),
            ("devin --permission-mode Smart", "--permission-mode smart"),
            (
                "devin --sandbox --permission-mode autonomous",
                "--permission-mode autonomous",
            ),
            (
                "DEVIN_PERMISSION_MODE=yolo devin",
                "DEVIN_PERMISSION_MODE=dangerous",
            ),
            (
                "DEVIN_PERMISSION_MODE=Autonomous devin",
                "DEVIN_PERMISSION_MODE=autonomous",
            ),
            ("agy --mode AUTO", "--mode auto"),
            (
                "codex -s danger-full-access",
                "--sandbox danger-full-access",
            ),
            ("codex -sdanger-full-access", "--sandbox danger-full-access"),
            (
                "codex --sandbox=danger-full-access",
                "--sandbox danger-full-access",
            ),
        ] {
            assert_eq!(blanket_approval(command), Some(found), "{command}");
        }
        for command in [
            "opencode --yolo=false",
            "codex -s workspace-write",
            "opencode --no-auto",
            "claude --inherit-permission-mode plan",
            "devin --permission-mode normal",
            "devin --permission-mode accept-edits",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// Antigravity's parser takes an option with one dash or two.
    #[test]
    fn antigravity_s_options_are_read_with_one_dash_too() {
        for (command, found) in [
            ("agy -mode auto", Some("--mode auto")),
            ("agy -mode=auto", Some("--mode auto")),
            (
                "agy -dangerously-skip-permissions",
                Some("--dangerously-skip-permissions"),
            ),
            ("agy -mode plan", None),
            ("agy -c", None),
        ] {
            assert_eq!(blanket_approval(command), found, "{command}");
        }
    }

    /// Windows finds a program by its name in any case; elsewhere a name in
    /// another case is another program.
    #[test]
    fn a_program_is_named_in_any_case_on_windows_only() {
        for (command, on_windows) in [
            (r"C:\tools\CLAUDE.EXE --model haiku", None),
            (r"C:\tools\CODEX.EXE --model x", None),
            (r"C:\tools\OpenCode.EXE --model x", None),
            ("NPX claude", None),
            (r"C:\tools\CODEX.EXE --yolo", Some("--yolo")),
            ("MY-AGENT.EXE", Some(UNPLACED)),
        ] {
            assert_eq!(in_start_for(command, &[], true), on_windows, "{command}");
        }
        for command in ["CLAUDE --model haiku", "/usr/bin/OpenCode", "NPX claude"] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
    }

    /// Options that keep the agent asking stay allowed.
    #[test]
    fn options_that_keep_the_agent_asking_are_allowed() {
        for command in [
            "claude --permission-mode manual",
            "claude --permission-mode plan --model haiku",
            "codex -a on-request",
            "codex --model gpt-5-mini",
            "opencode --model x",
            "devin --permission-mode auto",
            "agy --mode plan",
            "pi --approve",
            "devbox run claude",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    #[test]
    fn devin_s_mode_given_with_the_start_is_found() {
        let env = |value: &str| vec![(DEVIN_MODE.to_string(), value.to_string())];
        assert_eq!(
            in_start("devin", &env("dangerous")),
            Some("DEVIN_PERMISSION_MODE=dangerous")
        );
        assert_eq!(in_start("devin", &env("auto")), None);
        assert_eq!(in_start("claude", &env("dangerous")), None);
        assert_eq!(in_start("opencode --auto", &[]), Some("--auto"));
        assert_eq!(
            in_start("env DEVIN_PERMISSION_MODE=smart claude", &[]),
            None
        );
        assert_eq!(
            in_start("DEVIN_PERMISSION_MODE=smart devin", &[]),
            Some("DEVIN_PERMISSION_MODE=smart")
        );
    }

    /// The environment is read for the program the command was read to run,
    /// behind any launcher the deck knows: Devin started through one reads
    /// its mode from the start's environment as Devin started alone does.
    #[test]
    fn devin_behind_a_launcher_reads_its_mode_from_the_start_s_environment() {
        let env = |value: &str| vec![(DEVIN_MODE.to_string(), value.to_string())];
        for command in [
            "devin",
            "nice devin",
            "nice -n 5 devin",
            "nohup devin",
            "devbox run devin",
            "sudo -u dev devin",
            "env A=1 devin",
            "time -p devin",
            "command devin",
            "exec devin",
            "sh -c 'nohup devin'",
            "/usr/local/bin/devin",
        ] {
            assert_eq!(
                in_start(command, &env("dangerous")),
                Some("DEVIN_PERMISSION_MODE=dangerous"),
                "{command}"
            );
            assert_eq!(in_start(command, &env("auto")), None, "{command}");
        }
        // Another agent behind the same launchers does not read Devin's mode.
        for command in ["nice claude", "devbox run codex", "nohup opencode"] {
            assert_eq!(in_start(command, &env("dangerous")), None, "{command}");
        }
        // A word naming Devin that is not the program is not read as Devin.
        assert_eq!(
            in_start("claude --system-prompt devin", &env("dangerous")),
            None
        );
    }

    /// A shell's options are read like a launcher's: one sh and bash take is
    /// passed over, and one this module does not list is refused, since
    /// what it does to the script cannot be read.
    #[test]
    fn a_shell_option_the_deck_does_not_know_is_refused() {
        for command in [
            "bash --not-a-shell-option -c 'claude --model haiku'",
            "sh -Z -c 'claude --model haiku'",
            "bash -c9 'claude --model haiku'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        for command in [
            "bash -lc 'claude --model haiku'",
            "sh -e -c 'claude --model haiku'",
            "bash --norc --noprofile -c 'claude --model haiku'",
            "bash -o pipefail -c 'claude --model haiku'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        assert_eq!(
            blanket_approval("bash -lc 'claude --dangerously-skip-permissions'"),
            Some("--dangerously-skip-permissions")
        );
    }

    /// On Windows a `\` separates a path's components and is kept as written,
    /// quoted or not: the program's last component names the agent, with or
    /// without its `.exe` or `.cmd`.
    #[test]
    fn a_windows_path_names_its_agent_by_its_last_component() {
        let windows = |command: &str| in_start_for(command, &[], true);
        for (command, found) in [
            (r"C:\tools\claude --model haiku", None),
            (
                r"C:\tools\claude --dangerously-skip-permissions",
                Some("--dangerously-skip-permissions"),
            ),
            (
                r#""C:\Program Files\Claude\claude.exe" --model haiku "set it up""#,
                None,
            ),
            (
                r#""C:\Program Files\Claude\claude.exe" --permission-mode auto"#,
                Some("--permission-mode auto"),
            ),
            (r"C:\tools\codex.cmd --yolo", Some("--yolo")),
            (r"D:\bin\opencode.EXE --auto", Some("--auto")),
            (r"C:\tools\my-agent.exe --yolo", Some(UNPLACED)),
            (r"C:\tools\my-agent.exe", Some(UNPLACED)),
            // cmd is no launcher the deck knows.
            (r#"cmd /c "claude --permission-mode auto""#, Some(UNPLACED)),
            (
                r#"cmd.exe /c "claude --permission-mode auto""#,
                Some(UNPLACED),
            ),
            (r#"cmd /c "claude --model haiku""#, Some(UNPLACED)),
            // A backslash escapes no space here: the option is a word.
            (
                r"claude --system-prompt x\ --permission-mode auto",
                Some("--permission-mode auto"),
            ),
        ] {
            assert_eq!(windows(command), found, "{command}");
        }
        assert_eq!(
            words_for(r#""C:\Program Files\x\claude.exe" --model haiku"#, true),
            Some(vec![
                r"C:\Program Files\x\claude.exe".into(),
                "--model".into(),
                "haiku".into()
            ])
        );
        assert_eq!(
            words_for(r#"claude "say \"hi\"""#, true),
            Some(vec!["claude".into(), "say \"hi\"".into()])
        );
    }

    /// A program's name in any script is read without a panic: a suffix is
    /// looked for only where the name splits between characters.
    #[test]
    fn a_program_name_outside_ascii_is_read() {
        for name in ["éabc", "日本", "é", "x日"] {
            assert_eq!(basename(name), name);
            assert_eq!(blanket_approval(name), Some(UNPLACED), "{name}");
        }
        assert_eq!(basename("日本.exe"), "日本");
        assert_eq!(basename(".exe"), ".exe");
    }

    /// Each agent's CLI reads an option in more than one spelling: joined
    /// short values (Codex's Clap), `=` forms, a config override. Every
    /// spelling the agent's launch reads is found, and named by its usual
    /// spelling.
    #[test]
    fn each_spelling_an_agent_reads_is_found() {
        for (command, named) in [
            ("codex -anever", "--ask-for-approval never"),
            ("codex -a=never", "--ask-for-approval never"),
            ("codex --ask-for-approval never", "--ask-for-approval never"),
            ("codex -capproval_policy=never", "-c approval_policy=never"),
            ("codex -c=approval_policy=never", "-c approval_policy=never"),
            (
                "codex --config=approval_policy=never",
                "-c approval_policy=never",
            ),
            (
                "codex -c 'approval_policy = \"never\"'",
                "-c approval_policy=never",
            ),
            (
                "claude --permission-mode=bypassPermissions",
                "--permission-mode bypassPermissions",
            ),
            ("devin --permission-mode=smart", "--permission-mode smart"),
            ("agy --mode=auto", "--mode auto"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// Claude Code's `--allowedTools` with the whole Bash tool lets it run any
    /// command without asking; a Bash allowance scoped to some commands, or
    /// other tools, keeps it asking for the rest.
    #[test]
    fn claude_s_unrestricted_bash_allowance_is_refused_and_a_scoped_one_is_not() {
        for command in [
            "claude --allowedTools Bash",
            "claude --allowedTools=Bash",
            "claude --allowed-tools \"Edit,Bash\"",
            "claude --allowedTools Edit Bash",
            "claude --allowedTools \"Bash(*)\"",
            "claude --allowedTools bash",
        ] {
            assert_eq!(
                blanket_approval(command),
                Some("--allowedTools Bash"),
                "{command}"
            );
        }
        for command in [
            "claude --allowedTools \"Bash(kubectl get:*)\"",
            "claude --allowedTools \"Bash(git status:*)\" Edit",
            "claude --allowedTools Edit Read",
            "claude --allowedTools BashOutput",
            "claude --disallowedTools Bash",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The agent's own options are read wherever it is launched from: a
    /// shell's `-c` script, or a launcher in front of it such as `devbox run`.
    #[test]
    fn an_agent_behind_a_shell_or_a_launcher_is_read_as_the_agent() {
        for (command, named) in [
            (
                "sh -c 'claude --permission-mode bypassPermissions'",
                "--permission-mode bypassPermissions",
            ),
            ("bash -lc \"codex -a never\"", "--ask-for-approval never"),
            (
                "devbox run claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("npx -y opencode --auto", "--auto"),
            ("sudo -u dev env A=1 agy --mode auto", "--mode auto"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// What follows `--` is the agent's text, not its options; quoted text
    /// that mentions an option is text too.
    #[test]
    fn text_after_the_end_of_options_is_not_an_option() {
        for command in [
            "claude -- --dangerously-skip-permissions",
            "codex -- -a never",
            "claude \"explain --dangerously-skip-permissions\"",
            "opencode run -- --auto",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// Near misses: a value or an option that only looks like one that runs
    /// commands without asking.
    #[test]
    fn near_misses_stay_allowed() {
        for command in [
            "claude --permission-mode acceptEdits",
            "claude --permission-mode=plan",
            "codex -a untrusted",
            "codex -aon-request",
            "codex --model never",
            "opencode --autoupdate",
            "opencode --model auto",
            "agy --mode autopilot",
            "agy --model auto",
            "devin --permission-mode=auto",
            "env DEVIN_PERMISSION_MODE=smart claude",
            "DEVIN_PERMISSION_MODE=dangerous codex",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The program is found once: the first word, or the word after a
    /// launcher the deck knows and that launcher's own options. Only its
    /// options are read; a word naming an agent anywhere else is data.
    #[test]
    fn the_program_is_found_once_and_owns_its_words() {
        for command in [
            "claude --system-prompt codex --append-system-prompt '--yolo'",
            "claude --model haiku 'ask codex --yolo for nothing'",
            "claude --allowedTools Read codex",
            "env A=1 claude --system-prompt opencode --append-system-prompt --auto",
            // A Claude Code custom agent that happens to be named codex.
            "claude --name codex --permission-mode plan",
            "claude --name codex 'run -a never past me'",
            "sudo -u codex claude --model haiku",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        for (command, named) in [
            ("sudo -u claude codex --yolo", "--yolo"),
            (
                "sudo -u codex claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "sudo -g codex -C 3 claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "sudo -ucodex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "env -u codex -C /tmp claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "nice -n codex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "devbox run --environment codex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("sudo -E -- codex -a never", "--ask-for-approval never"),
            ("nice -n 5 nohup codex --yolo", "--yolo"),
            ("env -u X -C /tmp A=1 opencode --auto", "--auto"),
            (
                "time -p devbox run -q claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("exec -a x agy --mode auto", "--mode auto"),
            ("command codex --full-auto", "--full-auto"),
            ("pnpm dlx opencode-ai@latest --auto", "--auto"),
            ("bunx @opencode/cli@2.2 --auto", "--auto"),
            ("npx @openai/codex@0.178 --yolo", "--yolo"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// The setup agent is one the deck knows, started directly or through a
    /// launcher the deck knows. Any other program is refused, given options or
    /// not, since a wrapper script or an interpreter can start an agent with
    /// any option; so is a command that starts none.
    #[test]
    fn a_program_that_is_no_agent_the_deck_knows_is_refused() {
        for command in [
            "my-agent",
            "my-agent --yolo",
            "my-agent --model haiku",
            "./start.sh",
            "/bin/cat",
            // An interpreter or a wrapper handed an agent's whole command.
            "awk 'BEGIN{system(\"claude --permission-mode auto\")}'",
            "awk 'BEGIN{system(\"codex --yolo\")}'",
            "awk 'BEGIN{system(\"opencode --auto\")}'",
            "awk 'BEGIN{system(\"devin --permission-mode smart\")}'",
            "awk 'BEGIN{system(\"agy --mode auto\")}'",
            "my-launcher \"claude --permission-mode auto\"",
            "my-launcher claude",
            "my-launcher claude --dangerously-skip-permissions",
            "cmd /c \"claude --permission-mode auto\"",
            // Behind a launcher or a shell the deck does know, too.
            "sudo -u dev my-agent",
            "env A=1 my-agent",
            "sh -c 'my-agent'",
            "npx -y some-package",
            "devbox run start",
            // A shell with no script of its own to read.
            "bash",
            "/bin/sh",
            "bash ./start.sh",
            "sh -c",
            // Nothing to start.
            "",
            "   ",
            "A=1",
            "env A=1",
            "sh -c ''",
            "nohup",
            // A launcher used in a way this module does not know: neither is
            // the program.
            "devbox shell claude",
            "env -S 'codex --yolo'",
            "env -S 'DEVIN_PERMISSION_MODE=dangerous devin'",
            "env -S'claude --model haiku'",
            "env -vS 'claude --model haiku'",
            "env --split-string='claude --model haiku'",
            "npx -c 'codex --yolo'",
            "sudo --whatever codex",
            "env --frobnicate claude",
            "nice -5 claude",
            // `nice` runs a program of that name; it takes no assignment.
            "nice A=1 claude",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        // Its sentence says what is wrong with such a command, not that it
        // runs two commands, and repeats none of its words.
        let words = refusal(UNPLACED);
        assert!(
            words.contains("is not an agent DOT Deck knows")
                && words.contains("a launcher DOT Deck knows"),
            "{words}"
        );
        assert!(!words.contains("more than one command"), "{words}");
        assert!(
            !words.contains("my-agent") && !words.contains("--whatever"),
            "{words}"
        );
    }

    const RUNNERS: [&str; 6] = ["npx", "npx -y", "pnpx", "bunx", "pnpm dlx", "yarn dlx"];

    /// Each agent's npm package is that agent behind a package runner, with a
    /// version or without, and its options are read as that agent's. Started
    /// directly the same word is no program the deck knows.
    #[test]
    fn a_package_s_name_is_read_behind_a_package_runner_only() {
        for (package, agent) in &AGENT_PACKAGES {
            for version in ["", "@1.2.3", "@latest", "@~1.2", "@2.0.0-beta.1"] {
                let name = format!("{package}{version}");
                for runner in RUNNERS {
                    let command = format!("{runner} {name}");
                    assert_eq!(blanket_approval(&command), None, "{command}");
                    assert_eq!(in_start_for(&command, &[], true), None, "{command}");
                    let command = format!("{runner} {name} --dangerously-skip-permissions");
                    assert_eq!(
                        blanket_approval(&command),
                        Some("--dangerously-skip-permissions"),
                        "{command}"
                    );
                }
                assert_eq!(agent_of_package(&name).as_ref(), Some(agent), "{name}");
                // Devin's package has its program's name.
                if name == "devin" {
                    continue;
                }
                for command in [
                    name.clone(),
                    format!("env A=1 {name}"),
                    format!("nohup {name}"),
                    format!("devbox run {name}"),
                    format!("sh -c \"{name}\""),
                    // The package is the option's, and the word a program of it.
                    format!("npx -p some-package {name}"),
                    format!("pnpm dlx --package=some-package {name}"),
                    format!("npx -p @anthropic-ai/claude-code {name}"),
                ] {
                    assert_eq!(blanket_approval(&command), Some(UNPLACED), "{command}");
                    assert_eq!(
                        in_start_for(&command, &[], true),
                        Some(UNPLACED),
                        "{command}"
                    );
                }
            }
        }
        for command in ["./bin/opencode-ai", "./bin/claude@1.2.3"] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        // Each agent the deck knows has a package here, or none on npm.
        for spec in ALL.iter().filter(|spec| !spec.detect_basenames.is_empty()) {
            assert_eq!(
                AGENT_PACKAGES.iter().any(|(_, a)| *a == spec.agent_type),
                spec.agent_type != AgentType::Antigravity,
                "{:?}",
                spec.agent_type
            );
        }
        for command in [
            "claude",
            "npx claude",
            "bunx codex",
            "npx -p @anthropic-ai/claude-code claude",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The desktop's browser preview answers for a command with a small
    /// reader of its own (`desktop/src/lib/clusterSetup.ts`). The packages it
    /// knows and the cases it is tested with are one file, which this reads
    /// too, so the two give one answer for each.
    #[test]
    fn the_desktop_preview_s_cases_have_the_same_answer_here() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/desktop/src/lib/cluster-setup-commands.json"
        );
        let cases: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("the file is there"))
                .unwrap();
        let list = |value: &serde_json::Value| -> Vec<String> {
            serde_json::from_value(value.clone()).expect("a list of text")
        };
        assert_eq!(
            list(&cases["packages"]),
            AGENT_PACKAGES.map(|(name, _)| name.to_string())
        );
        for (system, windows) in [("posix", false), ("windows", true)] {
            for command in list(&cases[system]["starts"]) {
                assert_eq!(
                    in_start_for(&command, &[], windows),
                    None,
                    "{system}: {command}"
                );
            }
            for command in list(&cases[system]["refused"]) {
                assert!(
                    in_start_for(&command, &[], windows).is_some(),
                    "{system}: {command}"
                );
            }
        }
    }

    /// A scoped package named after a launcher or a shell is neither.
    #[test]
    fn a_scoped_package_is_not_the_program_its_last_part_names() {
        for command in [
            "npx @example/env claude",
            "npx @example/sh -c claude",
            "@example/nohup claude",
            "@example/claude",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
    }

    /// A package that is no agent's is refused, whatever its last part, and so
    /// is a version that names something else to run.
    #[test]
    fn a_package_that_is_no_agent_s_is_refused() {
        for name in [
            "@example/some-tool",
            "@example/claude",
            "@example/claude@1.2.3",
            "@example/claude-code",
            "@anthropic-ai/other",
            "claude-code",
            // npm's `claude` and `codex` are other packages; without a version
            // the word is the agent's own program.
            "claude@1.2.3",
            "codex@latest",
            "./claude",
            "@anthropic-ai/claude-code@",
            "@anthropic-ai/claude-code@npm:some-package",
            "@anthropic-ai/claude-code@npm:some-package@1.2.3",
            "@anthropic-ai/claude-code@example/repository",
            "@anthropic-ai/claude-code@https://example.com/p",
            "@anthropic-ai/claude-code@file:some-directory",
            "@anthropic-ai/claude-code@..",
            "@anthropic-ai/claude-code@package.tgz",
            "@anthropic-ai/claude-code@package.TAR.GZ",
            // A repository, a directory, an archive and an address.
            "example/env claude",
            "example/claude",
            "github:example/claude",
            "github:example/env claude",
            "git+https://example.com/claude.git",
            "./env claude",
            "../claude",
            "/opt/claude",
            "~/claude",
            "./claude.tgz",
            "https://example.com/claude.tgz",
            "https://example.com/env claude",
            // A launcher's or a shell's name is a package's there.
            "env claude",
            "nohup claude",
            "npx claude",
            "sh -c claude",
            // A program can come from the package an option names.
            "-p some-package claude",
            "--package=some-package claude",
            "-p ./claude claude",
            "-p @anthropic-ai/claude-code -p some-package claude",
            "-p @anthropic-ai/claude-code env claude",
            "-p @anthropic-ai/claude-code ./claude",
        ] {
            for runner in RUNNERS {
                let command = format!("{runner} {name}");
                assert_eq!(blanket_approval(&command), Some(UNPLACED), "{command}");
            }
        }
    }

    /// What a file sets is not in the command, so a launcher or a shell told to
    /// read one is refused, whatever else the command sets.
    #[test]
    fn an_option_that_reads_settings_from_a_file_is_refused() {
        for command in [
            "devbox run --env-file .env devin",
            "devbox run --env-file=.env devin",
            "devbox run --env-file .env -e DEVIN_PERMISSION_MODE=auto devin",
            "devbox run --env-file .env claude",
            "nohup sh -c 'devbox run --env-file .env devin'",
            "devbox run --config ./other claude",
            "devbox run --config=./other claude",
            "devbox run -c ./other claude",
            "devbox run -c./other claude",
            "bash --rcfile ./rc -c 'claude --model haiku'",
            "bash --init-file ./rc -c 'claude --model haiku'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        assert_eq!(blanket_approval("devbox run -q -e A=1 claude"), None);
    }

    /// `devbox run --pure` drops what the command set before it, but for the
    /// variables devbox keeps, which a launcher after it still reads. Asked of
    /// the step itself, since `HOME` is refused before devbox already.
    #[test]
    fn devbox_pure_keeps_the_home_the_command_set() {
        let mut env = Environment {
            mode: Mode::Inherited,
            named: Vec::new(),
        };
        for assignment in ["HOME=./other", "BASH_ENV=./rc", "NODE_OPTIONS=-r ./x.js"] {
            env.assign(assignment, false);
        }
        env.assign("DEVIN_PERMISSION_MODE=dangerous", false);
        env.launched("devbox", &[("--pure", ""), ("-e", "A=1")], false);
        assert_eq!(env.named, ["HOME", "A"]);
        assert_eq!(env.mode, Mode::Removed);
        assert!(env.can_have_a_file_read("npx", false));
    }

    /// So is a command that sets a variable which can have a launcher or a
    /// shell after it read a file, however it sets it and whichever shell it
    /// is. One listed for nothing that comes after it, or that is removed again
    /// first, is not.
    #[test]
    fn a_variable_that_can_have_a_launcher_read_a_file_is_refused() {
        for command in [
            "BASH_ENV=./rc bash -c claude",
            "env BASH_ENV=./rc bash -c claude",
            "devbox run -e BASH_ENV=./rc bash -c claude",
            "devbox run --env A=1,BASH_ENV=./rc -- bash -c claude",
            "BASH_ENV=./rc nohup nice bash -c claude",
            "BASH_ENV=./rc sh -c 'bash -c claude'",
            "env -u OTHER BASH_ENV=./rc bash -c claude",
            "ENV=./rc sh -c claude",
            "ZDOTDIR=./zsh zsh -c claude",
            "HOME=./other bash -lc claude",
            "HOME=./other bash --noprofile --norc -c claude",
            "ZDOTDIR=./zsh bash -c claude",
            "BASH_ENV=./rc dash -c claude",
            "DEVBOX_CONFIG=./other devbox run claude",
            "env DEVBOX_CONFIG=./other devbox run claude",
            "sh -c 'DEVBOX_CONFIG=./other devbox run claude'",
            "NIX_USER_CONF_FILES=./nix.conf devbox run claude",
            "NIX_CONF_DIR=./nix devbox run claude",
            "NIX_CONFIG='sandbox = false' devbox run claude",
            "XDG_CONFIG_HOME=./other devbox run claude",
            "XDG_CONFIG_DIRS=./other devbox run claude",
            "HOME=./other devbox run claude",
            "HOME=./other devbox run --pure npx claude",
            "devbox run --pure -e HOME=./other npx claude",
            "SUDO_ASKPASS=./ask sudo -A claude",
            "NODE_OPTIONS='--require ./x.js' npx claude",
            "npm_config_userconfig=./rc npx claude",
            "NPM_CONFIG_USERCONFIG=./rc npx claude",
            "HOME=./other npx claude",
            "XDG_CONFIG_HOME=./other pnpm dlx claude",
            "PNPM_CONFIG_HOME=./other pnpm dlx claude",
            "pnpm_config_userconfig=./rc pnpx claude",
            "YARN_YARN_PATH=./yarn.js yarn dlx claude",
            "BUN_OPTIONS='--preload ./x.ts' bunx claude",
            "LD_PRELOAD=./x.so nohup claude",
            "DYLD_INSERT_LIBRARIES=./x.dylib env claude",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        for command in [
            "ENV=prod devbox run claude",
            "NODE_OPTIONS=--max-old-space-size=8192 claude",
            "A=1 bash -c claude",
            "devbox run -e DEVBOX_CONFIG=./other claude",
            "NIX_USER_CONF_FILES=./nix.conf env -u NIX_USER_CONF_FILES devbox run claude",
            "NIX_USER_CONF_FILES=./nix.conf nohup claude",
            "BASH_ENV=./rc env -u BASH_ENV bash -c claude",
            "BASH_ENV=./rc env -i bash -c claude",
            "BASH_ENV=./rc devbox run --pure bash -c claude",
            "bash_env=./rc bash -c claude",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        for command in [
            "env bash_env=./rc bash -c claude",
            "env Devbox_Config=./other devbox run claude",
            "env UserProfile=./other npx claude",
        ] {
            assert_eq!(
                in_start_for(command, &[], true),
                Some(UNPLACED),
                "{command}"
            );
        }
        assert_eq!(
            in_start_for(
                "env BASH_ENV=./rc env -u bash_env bash -c claude",
                &[],
                true
            ),
            None
        );
        // Not the command's own: the start's environment is not looked at.
        let start = [("BASH_ENV".to_string(), "./rc".to_string())];
        assert_eq!(in_start("bash -c claude", &start), None);
    }

    /// What the command does to Devin's mode travels with the program, through
    /// each launcher and shell script on the way to it, and the last to touch
    /// it decides; the start's environment counts where none did.
    #[test]
    fn devin_s_mode_is_the_one_in_effect_where_it_starts() {
        const DANGEROUS: Option<&str> = Some("DEVIN_PERMISSION_MODE=dangerous");
        const SMART: Option<&str> = Some("DEVIN_PERMISSION_MODE=smart");
        for (command, start, found) in [
            // Set before a shell's script, it is in effect inside it.
            (
                "DEVIN_PERMISSION_MODE=dangerous sh -c 'devin'",
                "auto",
                DANGEROUS,
            ),
            (
                "env DEVIN_PERMISSION_MODE=smart sh -c \"devin\"",
                "auto",
                SMART,
            ),
            (
                "DEVIN_PERMISSION_MODE=smart nohup sh -c 'nice bash -c devin'",
                "auto",
                SMART,
            ),
            (
                "DEVIN_PERMISSION_MODE=dangerous sh -c 'DEVIN_PERMISSION_MODE=auto devin'",
                "dangerous",
                None,
            ),
            (
                "DEVIN_PERMISSION_MODE=auto sh -c 'DEVIN_PERMISSION_MODE=smart devin'",
                "auto",
                SMART,
            ),
            // The last assignment wins.
            (
                "env DEVIN_PERMISSION_MODE=dangerous DEVIN_PERMISSION_MODE=auto devin",
                "dangerous",
                None,
            ),
            (
                "env DEVIN_PERMISSION_MODE=auto DEVIN_PERMISSION_MODE=dangerous devin",
                "auto",
                DANGEROUS,
            ),
            (
                "DEVIN_PERMISSION_MODE=dangerous env DEVIN_PERMISSION_MODE=auto devin",
                "auto",
                None,
            ),
            // Removed before the program runs, in each spelling.
            ("env -u DEVIN_PERMISSION_MODE devin", "dangerous", None),
            ("env -uDEVIN_PERMISSION_MODE devin", "dangerous", None),
            ("env --unset=DEVIN_PERMISSION_MODE devin", "dangerous", None),
            ("env --unset DEVIN_PERMISSION_MODE devin", "dangerous", None),
            ("env -i devin", "dangerous", None),
            ("exec -c devin", "dangerous", None),
            (
                "env -u DEVIN_PERMISSION_MODE sh -c 'devin'",
                "dangerous",
                None,
            ),
            // Another variable removed, or this one set again after.
            ("env -u OTHER devin", "dangerous", DANGEROUS),
            (
                "env -u DEVIN_PERMISSION_MODE DEVIN_PERMISSION_MODE=smart devin",
                "auto",
                SMART,
            ),
            ("env -i DEVIN_PERMISSION_MODE=smart devin", "auto", SMART),
            // devbox sets variables with an option of its own.
            (
                "devbox run -e DEVIN_PERMISSION_MODE=dangerous devin",
                "auto",
                DANGEROUS,
            ),
            (
                "devbox run --env=A=1,DEVIN_PERMISSION_MODE=smart devin",
                "auto",
                SMART,
            ),
            // `--pure` drops the variable devbox was started with, before its
            // `-e`.
            ("devbox run --pure devin", "dangerous", None),
            ("devbox run --pure=true devin", "dangerous", None),
            (
                "DEVIN_PERMISSION_MODE=dangerous devbox run --pure devin",
                "auto",
                None,
            ),
            (
                "devbox run --pure -e DEVIN_PERMISSION_MODE=dangerous devin",
                "auto",
                DANGEROUS,
            ),
            (
                "devbox run -e DEVIN_PERMISSION_MODE=dangerous --pure devin",
                "auto",
                DANGEROUS,
            ),
            ("devbox run --pure=false devin", "dangerous", DANGEROUS),
            (
                "devbox run --pure --pure=false devin",
                "dangerous",
                DANGEROUS,
            ),
            ("devbox run -q devin", "dangerous", DANGEROUS),
            // Devin's own option is read whatever the variable says.
            (
                "env -u DEVIN_PERMISSION_MODE devin --permission-mode smart",
                "auto",
                Some("--permission-mode smart"),
            ),
            // No other agent reads it.
            (
                "DEVIN_PERMISSION_MODE=dangerous sh -c 'claude'",
                "dangerous",
                None,
            ),
        ] {
            let env = [(DEVIN_MODE.to_string(), start.to_string())];
            assert_eq!(in_start(command, &env), found, "{command} ({start})");
        }
    }

    /// Windows reads a variable's name in any case, so any spelling of Devin's
    /// is Devin's there and the last one decides; elsewhere another case is
    /// another variable.
    #[test]
    fn devin_s_variable_is_named_in_any_case_on_windows_only() {
        const DANGEROUS: Option<&str> = Some("DEVIN_PERMISSION_MODE=dangerous");
        let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        };
        for (command, start, on_windows, elsewhere) in [
            (
                "devin",
                env(&[(DEVIN_MODE, "auto"), ("devin_permission_mode", "dangerous")]),
                DANGEROUS,
                None,
            ),
            (
                "devin",
                env(&[(DEVIN_MODE, "auto"), ("Devin_Permission_Mode", "dangerous")]),
                DANGEROUS,
                None,
            ),
            (
                "devin",
                env(&[(DEVIN_MODE, "dangerous"), ("devin_permission_mode", "auto")]),
                None,
                DANGEROUS,
            ),
            (
                "env devin_permission_mode=dangerous devin",
                env(&[(DEVIN_MODE, "auto")]),
                DANGEROUS,
                None,
            ),
            (
                "env DEVIN_PERMISSION_MODE=dangerous Devin_Permission_Mode=auto devin",
                env(&[(DEVIN_MODE, "auto")]),
                None,
                DANGEROUS,
            ),
            (
                "env -u devin_permission_mode devin",
                env(&[(DEVIN_MODE, "dangerous")]),
                None,
                DANGEROUS,
            ),
            (
                "devbox run -e devin_permission_mode=dangerous devin",
                env(&[(DEVIN_MODE, "auto")]),
                DANGEROUS,
                None,
            ),
        ] {
            for (windows, found) in [(true, on_windows), (false, elsewhere)] {
                assert_eq!(
                    in_start_for(command, &start, windows),
                    found,
                    "{command} {start:?} windows={windows}"
                );
            }
        }
    }

    /// A line continued with a backslash, indented or not, is one command,
    /// and the continuation adds no word.
    #[test]
    fn a_continued_line_adds_no_word() {
        assert_eq!(
            words_for("claude --model haiku \\\n    'set it up'", false),
            Some(vec![
                "claude".into(),
                "--model".into(),
                "haiku".into(),
                "set it up".into()
            ])
        );
        assert_eq!(
            words_for("env \\\n  A=1 claude", false),
            Some(vec!["env".into(), "A=1".into(), "claude".into()])
        );
        assert_eq!(blanket_approval("env \\\n  A=1 claude --model haiku"), None);
        assert_eq!(
            blanket_approval("claude \\\n  --dangerously-skip-permissions"),
            Some("--dangerously-skip-permissions")
        );
    }

    /// On Windows a command of more than one word runs through cmd, which
    /// expands `%VAR%` and `!VAR!`, escapes with `^`, and takes no `'` as a
    /// quote: such a command cannot be read as the POSIX words this module
    /// reads, so it is refused.
    #[test]
    fn on_windows_cmd_s_own_characters_make_a_command_unreadable() {
        for command in [
            "codex %FLAGS%",
            "codex !FLAGS!",
            "codex ^--yolo",
            "codex ' --yolo '",
        ] {
            assert_eq!(words_for(command, true), None, "{command}");
            assert!(
                words_for(command, false).is_some() || command.contains('%'),
                "{command}"
            );
        }
        assert_eq!(
            words_for("claude --model haiku \"set it up\"", true),
            Some(vec![
                "claude".into(),
                "--model".into(),
                "haiku".into(),
                "set it up".into()
            ])
        );
    }

    /// The refusal names the option by a fixed spelling, never by what was
    /// typed, so a value carrying a key or control characters is not
    /// repeated.
    #[test]
    fn the_refusal_never_repeats_what_was_typed() {
        let token = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";
        for command in [
            format!("claude --dangerously-{token}"),
            format!("claude --dangerously-skip-permissions={token}"),
            "claude --dangerously-skip-permissions=\u{202e}x\u{1b}[2J".to_string(),
            format!("codex -c approval_policy=never,{token}=1"),
        ] {
            let Some(option) = blanket_approval(&command) else {
                // The last one is not a never policy at all: nothing to name.
                assert!(command.starts_with("codex"), "{command}");
                continue;
            };
            let words = refusal(option);
            assert!(!words.contains(token), "{words}");
            assert!(!words.contains(['\u{202e}', '\u{1b}']), "{words:?}");
        }
        assert_eq!(
            blanket_approval(&format!("claude --dangerously-{token}")),
            Some("an option starting with --dangerously-")
        );
    }

    /// A command that runs more than one command, or whose words the shell
    /// fills in (a variable, a substitution, a pattern), is refused: what it
    /// starts cannot be told from its text, so the person is asked for one
    /// plain agent command.
    #[test]
    fn a_command_whose_words_cannot_be_told_is_refused() {
        for command in [
            "sh -c 'claude --version; codex --yolo'",
            "bash -lc \"codex --version && claude --permission-mode auto\"",
            "claude --version && codex -a never",
            "claude --version || codex --yolo",
            "claude | codex --yolo",
            "claude & codex --yolo",
            "claude\ncodex --yolo",
            "claude $FLAGS",
            "claude \"$(cat flags)\"",
            "claude `cat flags`",
            "codex ${FLAGS}",
            "claude --allowedTools Bash(*)",
            "codex -c approval_policy=nev*",
            "claude > out",
            "codex --{yolo,model}",
            "sh -c 'claude \"unclosed'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNREADABLE), "{command}");
        }
        let words = refusal(UNREADABLE);
        assert!(words.contains("one plain agent command"), "{words}");
        assert!(words.contains("more than one command"), "{words}");
        assert!(!words.contains("FLAGS"), "{words}");
        // Separators and expansions inside single quotes, or in a value, are
        // text.
        for command in [
            "claude --append-system-prompt 'be brief; ask before each command'",
            "claude --allowedTools 'Bash(kubectl get:*)'",
            "claude 'what does $HOME hold?'",
            "codex --model gpt-5-mini 'a && b'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The value of an option this module knows takes one is read as that
    /// value, not as an option: a system prompt that mentions a refused
    /// option is a prompt.
    #[test]
    fn an_option_s_value_is_not_read_as_an_option() {
        for command in [
            "claude --append-system-prompt '--dangerously-skip-permissions must never be enabled'",
            "claude --system-prompt \"--permission-mode auto is off\" --model haiku",
            "claude --model haiku --append-system-prompt=--dangerously-skip-permissions",
            "claude --allowedTools 'Bash(git status:*)' Edit 'do it'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        // The option after a value is still read, and so is one after the
        // prompt.
        for (command, named) in [
            (
                "claude --model haiku --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "claude 'set it up' --permission-mode auto",
                "--permission-mode auto",
            ),
            ("codex -m gpt-5 --yolo", "--yolo"),
            // The others' CLIs are read as taking no value that starts with a
            // dash, so such a word is read as an option.
            ("codex --model --yolo", "--yolo"),
            ("opencode -m --auto", "--auto"),
            (
                "claude \\--dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            // A launcher's argument that names an agent: each agent named is
            // read with its own rules.
            ("sudo -u claude codex --yolo", "--yolo"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
        // After `--` an agent's name is text too.
        assert_eq!(blanket_approval("claude -- codex --yolo"), None);
    }

    #[test]
    fn the_refusal_names_the_option_and_what_to_do() {
        let words = refusal("--yolo");
        assert!(words.contains("--yolo"), "{words}");
        assert!(words.contains("without asking"), "{words}");
    }
}

//! A Windows host for lane-1 `remote` tests (PRD #164): an `ssh` stand-in
//! whose remote shell answers as cmd.exe (or PowerShell) answers on a Windows
//! OpenSSH server, and whose deck relays to a sandbox daemon through this
//! build's `daemon proxy-stdio`.
#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The user profile of the stand-in host's ssh login.
pub(crate) const USERPROFILE: &str = r"C:\Users\deck";

/// Where Scoop puts the deck's shim on the stand-in host, which is what
/// `where dot-agent-deck.exe` answers when the deck is installed.
pub(crate) const SCOOP_SHIM: &str = r"C:\Users\deck\scoop\shims\dot-agent-deck.exe";

/// The deck binary a Windows row runs when it records none (PRD #164, design
/// section 4), before cmd.exe expands `%USERPROFILE%`.
pub(crate) const DEFAULT_WINDOWS_BINARY: &str = r"%USERPROFILE%\scoop\shims\dot-agent-deck.exe";

/// The release the stand-in host's deck reports from `--version`. Fixed rather
/// than this build's own, so a checkout whose version is unknown still has a
/// deck there that `remote add` accepts.
pub(crate) const HOST_DECK_VERSION: &str = "1.2.3";

/// The shell the host's OpenSSH server runs a remote command in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    /// cmd.exe, the default, and the one the deck supports.
    Cmd,
    /// PowerShell, chosen through the `DefaultShell` registry value.
    PowerShell,
}

/// Which deck the host has installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteDeck {
    /// This build, so `daemon proxy-stdio` relays to the sandbox daemon.
    Current,
    /// A release from before `daemon proxy-stdio`: clap refuses the subcommand.
    Old,
}

/// A Windows host, written out as an `ssh` stand-in by [`WindowsHost::write`].
pub(crate) struct WindowsHost<'a> {
    pub(crate) shell: Shell,
    pub(crate) deck: RemoteDeck,
    /// What `where dot-agent-deck.exe` finds; `None` when the host has no deck.
    pub(crate) installed: Option<&'a str>,
    /// The sandbox daemon's attach socket, which the host's deck serves.
    pub(crate) remote_socket: &'a Path,
    /// A named pipe the host's daemon attaches on instead of the default
    /// one: `daemon proxy-stdio` reaches the sandbox daemon only when the
    /// line sets `DOT_AGENT_DECK_ATTACH_SOCKET` to it, and otherwise relays
    /// to an endpoint nothing serves, as the default pipe would be.
    pub(crate) attach_pipe: Option<&'a str>,
    /// `ssh -L` binds the local end, as a Windows sshd's client does, and
    /// then refuses every connection made through it, as the host refuses a
    /// forward to a Unix socket path. Without it `-L` fails at once.
    pub(crate) forward_then_reject: bool,
    /// The host's Path has no `where.exe`, so `where dot-agent-deck.exe`
    /// fails as an unknown command even with a deck installed.
    pub(crate) where_unavailable: bool,
}

impl WindowsHost<'_> {
    /// A cmd.exe host whose deck is this build, installed by Scoop.
    pub(crate) fn cmd(remote_socket: &Path, deck: RemoteDeck) -> WindowsHost<'_> {
        WindowsHost {
            shell: Shell::Cmd,
            deck,
            installed: Some(SCOOP_SHIM),
            remote_socket,
            attach_pipe: None,
            forward_then_reject: false,
            where_unavailable: false,
        }
    }

    /// Write the stand-in to `script`. It appends its pid to `pid_log` and each
    /// argv it is run with, as one JSON array per line, to `command_log`.
    pub(crate) fn write(&self, script: &Path, pid_log: &Path, command_log: &Path) {
        let definitions = format!(
            "PID_LOG = {}\nCOMMAND_LOG = {}\nREMOTE_SOCKET = {}\nREMOTE_HOOK_SOCKET = {}\n\
             DECK_BIN = {}\nOLD_DECK = {}\nPOWERSHELL = {}\nINSTALLED = {}\nUSERPROFILE = {}\n\
             DECK_VERSION = {}\nATTACH_PIPE = {}\nFORWARD_THEN_REJECT = {}\n\
             WHERE_UNAVAILABLE = {}\n",
            json(pid_log),
            json(command_log),
            json(self.remote_socket),
            json(self.remote_socket.with_file_name("hook.sock")),
            json(env!("CARGO_BIN_EXE_dot-agent-deck")),
            python_bool(self.deck == RemoteDeck::Old),
            python_bool(self.shell == Shell::PowerShell),
            self.installed
                .map(json)
                .unwrap_or_else(|| "None".to_string()),
            json(USERPROFILE),
            json(HOST_DECK_VERSION),
            self.attach_pipe
                .map(json)
                .unwrap_or_else(|| "None".to_string()),
            python_bool(self.forward_then_reject),
            python_bool(self.where_unavailable),
        );
        let program = WINDOWS_HOST_STANDIN.replacen(
            "import json, os, re, sys\n",
            &format!("import json, os, re, sys\n{definitions}"),
            1,
        );
        fs::write(script, program).unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn python_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// A JSON string, which is also a Python string literal.
fn json(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap()
}

/// Every argv the stand-in logged to `command_log`, in order.
pub(crate) fn recorded_commands(command_log: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(command_log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("stand-in wrote its argv as JSON"))
        .collect()
}

/// The remote command in an ssh argv: its last argument.
pub(crate) fn remote_command(argv: &[String]) -> &str {
    argv.last().map(String::as_str).unwrap_or_default()
}

/// The command lines the host was sent, in order, leaving out `ssh -G`, which
/// resolves the client's configuration locally and reaches no host.
pub(crate) fn remote_commands(command_log: &Path) -> Vec<String> {
    recorded_commands(command_log)
        .iter()
        .filter(|argv| !argv.iter().any(|arg| arg == "-G"))
        .map(|argv| remote_command(argv).to_string())
        .collect()
}

// A Windows host whose OpenSSH server runs commands in cmd.exe (PRD #164), or,
// with POWERSHELL, in PowerShell.
//
// cmd.exe:
// - `uname -s -m`, and any other line that is not a deck command, fails the
//   way cmd.exe fails for a command it does not know.
// - The Windows probe `echo %OS%:%PROCESSOR_ARCHITECTURE%:$PSEdition` is
//   answered as cmd.exe expands it: `%…%` replaced, `$PSEdition` left alone.
// - `where dot-agent-deck.exe` prints INSTALLED, or fails as `where` does when
//   there is none. With WHERE_UNAVAILABLE the host's Path has no where.exe,
//   so it fails as an unknown command whatever is installed.
// - `daemon proxy-stdio` execs this build's binary with the host's endpoint
//   pointed at REMOTE_SOCKET, so the relay runs for real; a Unix proxy-stdio
//   stands in for the Windows one. With OLD_DECK, the deck is a release
//   without the subcommand and answers as clap does, however it is named. A
//   bare `dot-agent-deck daemon proxy-stdio` runs the deck by name, which
//   cmd.exe finds on the Path whenever one is installed; any other line is
//   parsed as below, so it runs only when its binary is INSTALLED.
// - Any other line is run as the server runs it, `cmd.exe /c "<line>"`: cmd
//   drops the first and the last quote of that, which are the server's own,
//   so a pair the client put around its line is still there and the program
//   is not recognized. What is left must be `set "VAR=value" && ` prefixes
//   and then a quoted binary and its arguments. The binary must be INSTALLED once
//   `%USERPROFILE%` is expanded, or the path is not found. `--version` and
//   `hooks install` are answered without running anything; no arguments at
//   all is `connect`'s TUI, which needs the terminal the stand-in does not
//   have, so it exits 0 at once; `daemon hello`, `daemon probe …` and
//   `daemon proxy-stdio` run this build's binary against the sandbox; anything else exits 3 rather
//   than run a command that could touch this machine (a service install).
// - `-L` (a forwarded Unix socket) fails, as nothing on a Windows host listens
//   at a Unix socket path. With FORWARD_THEN_REJECT it binds the local end
//   instead and closes each connection made through it, as ssh does when the
//   host refuses the channel, until its parent exits. `-G` prints a
//   configuration, as ssh resolves it locally without reaching the host.
// - With ATTACH_PIPE, the host's daemon attaches on that pipe: `daemon
//   proxy-stdio` relays to the sandbox only on a line that sets
//   `DOT_AGENT_DECK_ATTACH_SOCKET` to it, and to an endpoint nothing serves
//   otherwise.
//
// PowerShell expands `$PSEdition` in a bare argument and leaves `%…%` alone,
// so the probe answers `%OS%:%PROCESSOR_ARCHITECTURE%:Desktop`; anything else
// is a term PowerShell does not know.
//
// The stand-in is the deck command's child (and `exec` keeps its pid), so that
// process reaps it.
const WINDOWS_HOST_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, re, sys

with open(PID_LOG, 'a') as log:
    log.write(str(os.getpid()) + '\n')
args = sys.argv[1:]
with open(COMMAND_LOG, 'a') as log:
    log.write(json.dumps(args) + '\n')

def finish(stdout='', stderr='', code=0):
    sys.stdout.write(stdout)
    sys.stdout.flush()
    sys.stderr.write(stderr)
    sys.stderr.flush()
    sys.exit(code)

def first_word(line):
    words = line.strip().split()
    return words[0] if words else line

if '-G' in args:
    finish('host fixture.invalid\nhostname fixture.invalid\nuser deck\nport 22\nexitonforwardfailure no\nforwardagent no\n')

if '-L' in args:
    if FORWARD_THEN_REJECT:
        import socket, time
        local = args[args.index('-L') + 1].split(':', 1)[0]
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(local)
        listener.listen()
        listener.settimeout(0.2)
        parent = os.getppid()
        started = time.monotonic()
        while os.getppid() == parent and time.monotonic() - started < 120:
            try:
                client, _ = listener.accept()
            except socket.timeout:
                continue
            sys.stderr.write('channel 2: open failed: connect failed: open failed\r\n')
            sys.stderr.flush()
            client.close()
        sys.exit(255)
    finish(stderr='Could not request local forwarding.\r\n', code=255)

command = args[-1] if args else ''

if POWERSHELL:
    if '$PSEdition' in command:
        finish('%OS%:%PROCESSOR_ARCHITECTURE%:Desktop\r\n')
    word = first_word(command)
    finish(stderr=word + " : The term '" + word + "' is not recognized as the name of a cmdlet, function, script file, or operable program. Check the spelling of the name, or if a path was included, verify that the path is correct and try again.\r\n", code=1)

def not_recognized(line):
    finish(stderr="'" + first_word(line) + "' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n", code=1)

def run_deck(argv, sets, attach=REMOTE_SOCKET):
    env = dict(os.environ)
    env.update(sets)
    env['DOT_AGENT_DECK_ATTACH_SOCKET'] = attach
    env['DOT_AGENT_DECK_SOCKET'] = REMOTE_HOOK_SOCKET
    os.execve(DECK_BIN, [DECK_BIN] + argv, env)

def proxy(sets):
    if ATTACH_PIPE is not None and sets.get('DOT_AGENT_DECK_ATTACH_SOCKET') != ATTACH_PIPE:
        run_deck(['daemon', 'proxy-stdio'], {}, REMOTE_SOCKET + '.default-pipe')
    run_deck(['daemon', 'proxy-stdio'], {})

if 'daemon proxy-stdio' in command:
    if OLD_DECK:
        finish(stderr="error: unrecognized subcommand 'proxy-stdio'\n\nUsage: dot-agent-deck.exe daemon <COMMAND>\n\nFor more information, try '--help'.\n", code=2)
    if first_word(command) == 'dot-agent-deck':
        # By name: cmd.exe finds the deck on the host's Path, where any
        # installed deck is.
        if INSTALLED is None:
            not_recognized(command)
        proxy({})
if '%OS%' in command:
    finish('Windows_NT:AMD64:$PSEdition\r\n')
if command == 'where dot-agent-deck.exe':
    if WHERE_UNAVAILABLE:
        not_recognized(command)
    if INSTALLED is None:
        finish(stderr='INFO: Could not find files for the given pattern(s).\r\n', code=1)
    finish(INSTALLED + '\r\n')

line = '"' + command + '"'
line = line[1:line.rindex('"')]
SET = r'set "([A-Za-z_][A-Za-z0-9_]*)=([^"]*)" && '
parsed = re.fullmatch(r'((?:' + SET + r')*)"([^"]+)"((?: [^" ]+)*)', line)
if parsed is None:
    not_recognized(line)
sets = dict(re.findall(SET, parsed.group(1)))
binary = parsed.group(4).replace('%USERPROFILE%', USERPROFILE)
argv = parsed.group(5).split()
if INSTALLED is None or binary.lower() != INSTALLED.lower():
    finish(stderr='The system cannot find the path specified.\r\n', code=1)
if argv == ['--version']:
    finish('dot-agent-deck ' + DECK_VERSION + '\r\n')
if argv == ['hooks', 'install']:
    finish('Installed dot-agent-deck hooks for Claude Code.\r\n')
if argv == []:
    finish()
if argv == ['daemon', 'proxy-stdio']:
    proxy(sets)
if argv == ['daemon', 'hello'] or argv[:2] == ['daemon', 'probe']:
    run_deck(argv, sets)
finish(stderr='windows-host stand-in: no behaviour for ' + json.dumps(argv) + '\r\n', code=3)
"#;

#!/usr/bin/python3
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
if command == r'reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DOT Deck" /v InstallLocation':
    if APP is None:
        finish(stderr='ERROR: The system was unable to find the specified registry key or value.\r\n', code=1)
    finish('\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\DOT Deck\r\n    InstallLocation    REG_SZ    "' + APP + '"\r\n\r\n')

line = '"' + command + '"'
line = line[1:line.rindex('"')]
SET = r'set "([A-Za-z_][A-Za-z0-9_]*)=([^"]*)" && '
parsed = re.fullmatch(r'((?:' + SET + r')*)"([^"]+)"((?: [^" ]+)*)', line)
if parsed is None:
    not_recognized(line)
sets = dict(re.findall(SET, parsed.group(1)))
binary = parsed.group(4).replace('%USERPROFILE%', USERPROFILE)
argv = parsed.group(5).split()
decks = [deck.lower() for deck in (INSTALLED, APP and APP + '\\dot-agent-deck.exe') if deck]
if binary.lower() not in decks:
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

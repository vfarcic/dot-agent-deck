#!/usr/bin/env python3
"""A scripted Claude Code screen for inbox/doorbell/056.

It draws what the deck's measured Claude Code profile reads: the start-up
header naming the release given as argv[3], the transcript's user cells, and
the empty composer between two full-width rules with its dim placeholder. Its
terminal is raw. A submitted line becomes a user cell, and every submitted
prompt runs the real `dot-agent-deck inbox fetch` (argv[2]) in the pane, as
Claude Code's prompt hook hands the agent its mail. No model runs.

Optional fixture knobs (unset by default):
  DOT_AGENT_DECK_TEST_COMPOSER_EXTERNAL_EDIT=1 enables Ctrl+G; copy
    composer_external_edit.py beside this executable. See the companion
    composer-external-edit.md for controls and measured fidelity.
  DOT_AGENT_DECK_TEST_COMPOSER_RELEASE overrides argv[3] in the header.
  base.suggestion (a file; issue #2620): while it exists and the input is
    empty, its text is drawn dim in the composer in place of the placeholder,
    as Claude Code draws a generated next-prompt suggestion that is not
    input. A submitted turn removes it. Unmeasured stand-in: the real
    suggestion's exact style and cursor were not recorded.
  base.restore-draft (a file; issue #2620): its text becomes the input, as
    when the agent itself puts text into its box with no keys typed, and
    the file is removed.
  base.clear-on-check (a file; issue #2620): the next Ctrl+G first clears
    the input and draws the empty box, then hands the editor that empty
    input, and the file is removed: the agent emptied its box itself just
    before it read the check, which the deck cannot tell from a box emptied
    just before the check's byte.
  base.silent-resize (a file): while it holds `taller`, a terminal that only
    got more rows is not redrawn, as Claude Code's classic renderer draws
    nothing then (recorded 2026-12-20, `claude-*-classic-resizes-*`); while
    it holds `any`, no size change is redrawn.

  DOT_AGENT_DECK_TEST_COMPOSER_REPORT=1 writes .spawn.json beside base:
    argv and the inherited VISUAL/EDITOR/CLAUDE_ENV_FILE (null means unset).
  DOT_AGENT_DECK_TEST_COMPOSER_BASH_TOOL=1 enables a Claude-style tool shell,
    sourcing CLAUDE_ENV_FILE before exec with stdio on the pane's tty.
    This models Claude-style sourcing only, not Codex's environment policy,
    and leaves the composer's own environment unchanged. Commands and env
    scripts must be trusted test code; this is not filesystem confinement.
    Use an isolated HOME/config/socket environment and leave BASH_ENV unset.

Tool mailbox contract (one publisher, one composer per base; no crash recovery):
  Publish {"id": "<unique nonempty id>", "argv": ["command", "..."]} by
  writing base.bash-tool.json.tmp-<unique>, closing it, then renaming it to
  base.bash-tool.json in the same directory. Never write the public name
  directly or overwrite a pending request. The poller first renames it to
  base.bash-tool.json.claimed-<pid>, then parses and removes that private file.
  After a claim the publisher may queue one next request at the public name.
  Results are closed temp files renamed to base.bash-tool-result.json:
  {"id": "<request id>", "exit": <status>}. Check the id, then acknowledge by
  removing that result; the poller claims no next request until it is absent.
  Invalid JSON/shape returns {"id": null, "exit": null, "error": "invalid_request"};
  a valid id is echoed even when argv is invalid, including NUL-bearing or
  OS-unencodable strings. Failure to start Bash returns
  error "exec_failed" with exit null. Acknowledge errors the same way.
"""
import json
import os
import select
import subprocess
import sys
import tempfile
import termios
import time
import tty

original_terminal = termios.tcgetattr(0) if os.isatty(0) else None
tty.setraw(0, termios.TCSANOW)
base, deck, version = sys.argv[1], sys.argv[2], sys.argv[3]
version = os.environ.get('DOT_AGENT_DECK_TEST_COMPOSER_RELEASE', version)
if os.environ.get('DOT_AGENT_DECK_TEST_COMPOSER_REPORT') == '1':
    report = {'argv': sys.argv, 'env': {
        name: os.environ.get(name)
        for name in ('VISUAL', 'EDITOR', 'CLAUDE_ENV_FILE')
    }}
    if os.environ.get('DOT_AGENT_DECK_TEST_COMPOSER_REPORT_NAMES') == '1':
        report['names'] = sorted(os.environ)
    with open(base + '.spawn.json', 'w') as output:
        json.dump(report, output)
with open(base + '.pid', 'w') as output:
    output.write(str(os.getpid()))
capture = open(base + '.bytes', 'ab', buffering=0)
turns = open(base + '.turns', 'a', buffering=1)
composer = bytearray()
external_edit = None
if os.environ.get("DOT_AGENT_DECK_TEST_COMPOSER_EXTERNAL_EDIT") == "1":
    import runpy
    support = runpy.run_path(os.path.join(os.path.dirname(os.path.abspath(__file__)), "composer_external_edit.py"))
    external_edit = support["ExternalEdit"](base, 'claude', original_terminal)

transcript = []
suggestion = None


def knobs():
    """Issue #2620: the suggestion and restored-draft files."""
    global suggestion
    try:
        with open(base + '.suggestion', 'rb') as f:
            shown = f.read().strip() or None
    except FileNotFoundError:
        shown = None
    changed = shown != suggestion
    suggestion = shown
    try:
        with open(base + '.restore-draft', 'rb') as f:
            restored = f.read()
        os.remove(base + '.restore-draft')
        composer[:] = restored
        changed = True
    except FileNotFoundError:
        pass
    if changed:
        redraw()


def silent_resize(taller):
    """Whether a size change is left undrawn (`base.silent-resize`)."""
    try:
        with open(base + '.silent-resize') as f:
            which = f.read().strip()
    except FileNotFoundError:
        return False
    return which == 'any' or (which == 'taller' and taller)


def bash_tool():
    if os.environ.get('DOT_AGENT_DECK_TEST_COMPOSER_BASH_TOOL') != '1':
        return
    result_path = base + '.bash-tool-result.json'
    if os.path.exists(result_path):
        return  # The publisher has not acknowledged the preceding result.
    claimed = base + '.bash-tool.json.claimed-' + str(os.getpid())
    try:
        os.rename(base + '.bash-tool.json', claimed)
    except FileNotFoundError:
        return
    request_id = None
    try:
        try:
            with open(claimed) as request:
                command = json.load(request)
            if not isinstance(command, dict):
                raise ValueError('request must be an object')
            if not isinstance(command.get('id'), str) or not command['id']:
                raise ValueError('id must be a nonempty string')
            request_id = command['id']
            argv = command.get('argv')
            if not isinstance(argv, list) or not argv or not all(isinstance(arg, str) for arg in argv):
                raise ValueError('argv must be a nonempty string array')
            if any(b'\0' in os.fsencode(arg) for arg in argv):
                raise ValueError('argv must not contain NUL bytes')
        except (ValueError, UnicodeError):
            result = {'id': request_id, 'exit': None, 'error': 'invalid_request'}
        else:
            try:
                completed = subprocess.run([
                    'bash', '--noprofile', '--norc', '-c',
                    'if [[ -n ${CLAUDE_ENV_FILE:-} ]]; then source "$CLAUDE_ENV_FILE" || exit; fi; exec "$@"',
                    'composer-bash-tool', *argv,
                ])
                result = {'id': request_id, 'exit': completed.returncode}
            except OSError:
                result = {'id': request_id, 'exit': None, 'error': 'exec_failed'}
    finally:
        os.remove(claimed)
    with tempfile.NamedTemporaryFile(mode='w', dir=os.path.dirname(result_path),
                                     prefix=os.path.basename(result_path) + '.tmp-',
                                     delete=False) as output:
        temporary = output.name
        json.dump(result, output)
    os.replace(temporary, result_path)


def wrapped(composer, width):
    """The composer's text as the rows the agent draws it in: one row while it
    fits, else wrapped at word boundaries into rows of `width`, as the real
    agent wraps a long line (a word wider than a row is split). Joined at
    single spaces, the rows give the text back; text holding a control
    character is drawn as it is, on one row."""
    text = composer.decode('utf-8', 'replace')
    if len(text) <= width or any(ord(c) < 32 for c in text):
        return [text]
    rows, row = [], None
    for word in text.split(' '):
        if row is None:
            row = word
        elif len(row) + 1 + len(word) <= width:
            row += ' ' + word
        else:
            rows.append(row)
            row = word
        while len(row) > width:
            rows.append(row[:width])
            row = row[width:]
    rows.append(row)
    return rows


def redraw():
    cols = os.get_terminal_size(0).columns
    rule = ('─' * cols).encode()
    out = b'\x1b[2J\x1b[H\x1b[2;12HClaude Code v' + version.encode() + b'\r'
    row = 4
    for message in transcript[-5:]:
        # Issue #1730: a submitted line longer than the row (the doorbell
        # line naming the deck's absolute path) continues on rows painted
        # the same colour, wrapped at word boundaries as Claude Code does.
        lines = wrapped(message, cols - 2)
        if len(lines) == 1:
            out += ('\x1b[%d;1H\x1b[48;5;237m❯ ' % row).encode() + message + b'\x1b[0m'
        else:
            out += ('\x1b[%d;1H\x1b[48;5;237m❯ ' % row).encode() + lines[0].encode() + b'\x1b[0m'
            for i, line in enumerate(lines[1:], 1):
                out += ('\x1b[%d;1H\x1b[48;5;237m  ' % (row + i)).encode() + line.encode() + b'\x1b[0m'
        row += len(lines) + 1
    out += b'\x1b[25;1H' + rule + '\x1b[26;1H❯ '.encode()
    lines = wrapped(composer, cols - 2)
    if len(lines) > 1:
        # Issue #1730: a line longer than the row (the doorbell line naming
        # the deck's absolute path) continues at the composer's indent.
        out += lines[0].encode()
        for i, line in enumerate(lines[1:], 1):
            out += ('\x1b[%d;1H  ' % (26 + i)).encode() + line.encode()
    elif composer:
        out += bytes(composer)
    elif suggestion is not None:
        out += b'\x1b[2m' + suggestion + b'\x1b[22m'
    else:
        out += b'\x1b[2mTry "fix the bug"\x1b[22m'
    below = len(lines) - 1
    out += ('\x1b[%d;1H' % (27 + below)).encode() + rule
    out += ('\x1b[%d;3H? for shortcuts' % (28 + below)).encode()
    if external_edit and external_edit.error:
        out += ('\x1b[%d;1H' % (29 + below)).encode() + external_edit.error
    out += ('\x1b[%d;%dH' % (26 + below, 3 + len(lines[-1]))).encode()
    os.write(1, out)


redraw()
geometry = os.get_terminal_size(0)
escape = bytearray()
while True:
    bash_tool()
    knobs()
    current = os.get_terminal_size(0)
    if current != geometry:
        taller = current.columns == geometry.columns and current.lines > geometry.lines
        geometry = current
        if not silent_resize(taller):
            redraw()
    if not select.select([0], [], [], 0.025)[0]:
        continue
    chunk = os.read(0, 4096)
    if not chunk:
        break
    capture.write(chunk)
    for value in external_edit.tokens(chunk) if external_edit else chunk:
        if value is None:
            try:
                os.remove(base + '.clear-on-check')
            except FileNotFoundError:
                pass
            else:
                composer.clear()
                redraw()
            drop_suffix = external_edit.invoke(composer)
            redraw()
            if drop_suffix:
                break
            continue
        if isinstance(value, bytes):
            composer.extend(value)
            continue
        if escape:
            escape.append(value)
            if len(escape) == 2 and value not in (0x5b, 0x4f):
                escape.clear()
            elif len(escape) >= 3 and 0x40 <= value <= 0x7e:
                escape.clear()
        elif value == 27:
            escape.append(value)
        elif value == 13:
            line = bytes(composer)
            composer.clear()
            if not line:
                continue
            try:
                os.remove(base + '.suggestion')
            except FileNotFoundError:
                pass
            suggestion = None
            turns.write(json.dumps({'time': time.monotonic(), 'line': line.decode('utf-8', 'replace')}) + '\n')
            transcript.append(line)
            redraw()
            result = subprocess.run([deck, 'inbox', 'fetch'], capture_output=True, timeout=8)
            with open(base + '.fetches', 'a') as f:
                f.write(json.dumps({'exit': result.returncode, 'stdout': result.stdout.decode(),
                                    'stderr': result.stderr.decode()}) + '\n')
        elif value == 21:
            composer.clear()
        elif value in (8, 127):
            if composer:
                composer.pop()
        elif value >= 32:
            composer.append(value)
    redraw()

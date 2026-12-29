#!/usr/bin/env python3
"""A scripted Codex screen for inbox/codex/027.

It draws what the deck's measured Codex profile reads: the start-up header
naming the release given as argv[3] (`>_ OpenAI Codex (vX.Y.Z)`, `OpenAI` at
row 1, column 5), the logo whose top row starts at column cols/2 - 5 (the
width witness before a first prompt), the transcript's user rows (a dim `›`),
the composer (a bold `›`, the dim placeholder while it is empty, the cursor
after its text), the model row and the `? for shortcuts` footer, and the
update, folder-trust and hooks-review dialogs. Every frame is a full redraw
behind Codex's own redraw marker. Its terminal is raw. No model runs.

A submitted line becomes a user row and runs the real Codex prompt hook
(`<deck> hook --agent codex`, UserPromptSubmit with the line as its prompt)
in the pane, as Codex does, so the hook hands the agent its mail; the turn
then ends at once with Codex's Stop hook.

Files beside `base` (argv[1]) steer it, each read on every loop:
  .dialog         a dialog name (update, trust, hooks, other): draw it, and
                  send every byte to it instead of the composer
  .dialog_on_head open folder trust the moment the composer holds a whole
                  token head `(xxxxxx)`, in the same write as the head
  .browser_on_rest open the hooks browser on reading the first byte after a
                  whole token head, before that byte is acted on, so the
                  browser takes it and everything after it (issue #2955)
  .hook_on_head   a hook event: run the deck's Codex hook for it the moment
                  the composer holds a whole token head, before the head is
                  drawn (removed when done, issue #2995)
  .hook_on_rest   the same on a whole line that starts with a token head, and
                  0.4 s after reading it, so what the head's own drawing made
                  the wrapper report has gone out first
  .turn_on_head   start a turn on a whole token head, in the same write as
                  the head: from then on a `Working` row with a counter is
                  redrawn above the composer, which keeps taking keys. No
                  hook reports it
  .paste_adds     text put into the composer right after the next paste, as if
                  it held more than was pasted (removed when done, #2997)
  .keep           an Enter keeps the draft (Codex's paste-burst Enter)
  .swallow        an Enter empties the composer and submits nothing
  .starting       its session does not exist yet: it draws no model row, and
                  keeps an Enter, saying so in the footer, until the file is
                  gone, then submits; an edit before that drops the Enter
                  (Codex 0.179.0's `startup_draft_input.rs`, PRD #2828)
  .extra          a transcript row to draw above the composer (dim `›`)
  .hidden         draw no composer (a screen that is not Codex's composer)
  .redraw         redraw once now (removed when done)
  .late           seconds: what it reads is acted on and drawn only that
                  much later, as on a fully loaded machine; an Enter is not
                  late unless .late_enter is there too
  .stall_on_head  seconds: stop part-way through the redraw that would show
                  a token head, that long, reading nothing meanwhile, as a
                  Codex on a fully loaded machine does (used once)
  .noheader       draw no start-up header box, as a resumed session's
                  screen does not show the one the deck reads
  .nohook         a submitted line runs no hook, as for a Codex whose deck
                  hooks are switched off: the ring's only proof is the
                  transcript
At 24 rows or fewer it draws no logo before the first prompt, as Codex does
at 24 x 80, so that frame has no width witness.
`-C <dir>` on its command line makes it work in <dir>, as Codex's own does.
It writes .pid, .bytes (every byte read), .inputs (each read with its
CLOCK_MONOTONIC time), .dialog_bytes, .turns (each submitted line), .hooks
(what the prompt hook printed) and, once the browser opened, .browser_state
(its page, its hooks, and the keys and pastes it was sent).

It turns bracketed paste mode on as it starts and reads a bracketed paste as
Codex 0.178.0 was measured to (issue #2955, contained runs): nothing shows
until the end marker, then the text goes into the composer in one piece, BEL
removed, an Enter inside it a character rather than a submit, and one of more
than 1000 characters is shown as `[Pasted Content N chars]` until it is
submitted (Codex 0.180.0, issue #2997); the dialogs and
the hooks browser ignore it; and an unfinished paste swallows whatever
follows, Enter included, until its end marker comes.

The hooks browser is Codex 0.178.0's (`codex-0.178.0-hooks-list-50x200`, and
`HooksBrowserView::handle_key_event` in its source), over three hooks that all
need review: on the list of events `t` trusts every hook and Enter opens the
highlighted event; on an event's page `t` trusts its hook, and a space or
Enter turns a trusted hook off or on and does nothing to an untrusted one;
`j`/`k`, the arrows and Ctrl+N/P/J/K move; Esc goes back, then closes it.

Optional fixture knobs (unset by default):
  DOT_AGENT_DECK_TEST_COMPOSER_EXTERNAL_EDIT=1 enables Ctrl+G; copy
    composer_external_edit.py beside this executable. See the companion
    composer-external-edit.md for controls and measured fidelity.
  DOT_AGENT_DECK_TEST_COMPOSER_RELEASE overrides argv[3] in the header.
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
import re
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


def status_line(cols):
    """Codex 0.164.0's status line: model and reasoning, then the folder it
    works in as Codex spells it (`~` for HOME and below it, component-wise,
    else the absolute path), cut short with `…` where it would pass the
    pane's edge (issue #2130: the deck compares that folder with the one
    the agent was bound in)."""
    from pathlib import PurePosixPath
    cwd = os.getcwd()
    home = os.environ.get('HOME') or ''
    shown = cwd
    if home:
        try:
            rel = PurePosixPath(cwd).relative_to(PurePosixPath(home))
            shown = '~' if str(rel) == '.' else '~/' + str(rel)
        except ValueError:
            pass
    line = 'gpt-test low \u00b7 ' + shown
    width = max(cols - 2, 1)
    if len(line) > width:
        line = line[:width - 1] + '\u2026'
    return line


def positionals(argv):
    # Codex takes `-c key=value` anywhere: the deck puts its embedded-mode
    # pair first (#2002) and an installed spawn's editor settings last.
    out, rest = [], iter(argv[1:])
    for arg in rest:
        if arg == '-c':
            next(rest, None)
        elif arg == '-C':
            os.chdir(next(rest))
        else:
            out.append(arg)
    return out


base, deck, version = positionals(sys.argv)[:3]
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
# The generation's own session, the one `Deck::hook` names too: never
# another pane's or a predecessor's.
SESSION = '%s-session' % os.environ.get('DOT_AGENT_DECK_AGENT_ID', 'codex-composer-%d' % os.getpid())
with open(base + '.pid', 'w') as output:
    output.write(str(os.getpid()))
capture = open(base + '.bytes', 'ab', buffering=0)
inputs = open(base + '.inputs', 'a', buffering=1)
dialog_bytes = open(base + '.dialog_bytes', 'ab', buffering=0)
turns = open(base + '.turns', 'a', buffering=1)
composer = bytearray()
long_pastes = []
external_edit = None
if os.environ.get("DOT_AGENT_DECK_TEST_COMPOSER_EXTERNAL_EDIT") == "1":
    import runpy
    support = runpy.run_path(os.path.join(os.path.dirname(os.path.abspath(__file__)), "composer_external_edit.py"))
    external_edit = support["ExternalEdit"](base, 'codex', original_terminal)

PASTE_START, PASTE_END = b'\x1b[200~', b'\x1b[201~'


class Input:
    """What was read, split into keys and whole bracketed pastes."""

    def __init__(self):
        self.pending = b''  # keys that may be the start of a paste marker
        self.paste = None   # an open paste's text so far

    def feed(self, chunk):
        out = []
        data, self.pending = self.pending + chunk, b''
        while True:
            if self.paste is not None:
                self.paste += data
                text, end, data = self.paste.partition(PASTE_END)
                if not end:
                    return out
                out.append(('paste', text))
                self.paste = None
            keys, start, data = data.partition(PASTE_START)
            if start:
                self.paste = b''
            else:
                held = next((n for n in range(len(PASTE_START) - 1, 0, -1)
                             if keys.endswith(PASTE_START[:n])), 0)
                if held:
                    keys, self.pending = keys[:-held], keys[-held:]
            if keys:
                out.append(('keys', keys))
            if not start:
                return out

    def idle(self):
        """Nothing followed: a lone Esc is the Esc key."""
        if self.pending != b'\x1b':
            return []
        self.pending = b''
        return [('keys', b'\x1b')]


class HooksBrowser:
    EVENTS = ['SessionStart', 'UserPromptSubmit', 'Stop']

    def __init__(self):
        self.page, self.row = 'list', 0
        self.hooks = [{'event': e, 'trusted': False, 'enabled': True} for e in self.EVENTS]
        self.keys, self.pastes = b'', 0
        self.save()

    def save(self):
        with open(base + '.browser_state.tmp', 'w') as f:
            json.dump({'page': self.page, 'hooks': self.hooks,
                       'keys': self.keys.decode('latin-1'), 'pastes': self.pastes}, f)
        os.replace(base + '.browser_state.tmp', base + '.browser_state')

    def take(self, data):
        """Act on `data` as keys; what follows the Esc that closes the
        browser is returned, else None while it stays open."""
        for m in re.finditer(rb'\x1b\[[0-9;]*[@-~]|[\x00-\xff]', data, re.S):
            key = m.group()
            self.keys += key
            hook = self.hooks[self.row]
            if key in (b'j', b'\x0e', b'\x0a', b'\x1b[B'):
                if self.page == 'list':
                    self.row = (self.row + 1) % len(self.hooks)
            elif key in (b'k', b'\x10', b'\x0b', b'\x1b[A'):
                if self.page == 'list':
                    self.row = (self.row - 1) % len(self.hooks)
            elif key == b't':
                for h in self.hooks if self.page == 'list' else [hook]:
                    h['trusted'] = True
            elif key == b'\r' and self.page == 'list':
                self.page = 'event'
            elif key in (b' ', b'\r'):
                if self.page == 'event' and hook['trusted']:
                    hook['enabled'] = not hook['enabled']
            elif key == b'\x1b':
                if self.page == 'list':
                    return data[m.end():]
                self.page = 'list'
        return None

    def draw(self, row, cols):
        """Its frame from `row`: a title, what needs review, a highlighted
        row drawn to the right edge, and the footer the deck reads."""
        waiting = sum(not h['trusted'] for h in self.hooks)
        out = bytearray()
        if self.page == 'list':
            out += at(row, 2) + b'\x1b[1mHooks\x1b[0m'
            out += at(row + 1, 2) + b'\x1b[2mLifecycle hooks from config and enabled plugins.\x1b[0m'
            if waiting:
                out += at(row + 3, 2) + ('⚠ %d hooks need review before they can run.' % waiting).encode()
            out += at(row + 5, 2) + b'Event                 Installed   Active      Review'
            lines = ['%-22s1           %d           %d' % (
                h['event'], h['trusted'] and h['enabled'], not h['trusted']) for h in self.hooks]
            chosen, footer = self.row, 't trust all · enter review · esc close'
        else:
            hook = self.hooks[self.row]
            out += at(row, 2) + b'\x1b[1m' + hook['event'].encode() + b' hooks\x1b[0m'
            lines = ['[%s] hooks.json  %s' % (
                'x' if hook['trusted'] and hook['enabled'] else ' ',
                'trusted' if hook['trusted'] else 'needs review')]
            chosen, footer = 0, 't trust · esc back'
        for i, line in enumerate(lines):
            if i == chosen:
                out += at(row + 7 + i, 0) + b'\x1b[1;7m' + ('› ' + line).ljust(cols)[:cols].encode() + b'\x1b[0m'
            else:
                out += at(row + 7 + i, 2) + line.encode()
        return bytes(out + at(row + 8 + len(lines), 2) + footer.encode())


browser = None
keeps_enter = False  # an Enter pressed under `.starting`
turn = None  # when the turn `.turn_on_head` starts began
transcript = []
MARKER = b'\x1b[?2026h\x1b[1;1H\x1b[J'
DIALOGS = {
    'update': ('Update available! 0.164.0 -> 0.999.0',
               ['Update now (runs `npm install -g @openai/codex`)', 'Skip', 'Skip until next version']),
    'trust': ('Folder access', ['Yes, allow Codex to work in this folder', 'No, quit']),
    'hooks': ('Hooks need review', ['Trust and run these hooks', 'Review hooks', 'Disable these hooks']),
    'other': ('Something new', ['Continue', 'Quit']),
}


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


def flag(name):
    return os.path.exists(base + name)


def text_of(name):
    try:
        with open(base + name) as f:
            return f.read().strip()
    except FileNotFoundError:
        return None


def dialog_now():
    name = text_of('.dialog')
    return name if name in DIALOGS else None


def at(row, col):
    return ('\x1b[%d;%dH' % (row + 1, col + 1)).encode()


def wrapped(composer, width):
    """The composer's text as the rows Codex draws it in: one row while it
    fits, else wrapped into rows of `width` at a space, which the row break
    replaces, or right after a hyphen, which stays at the end of its row
    (measured on live Codex 0.164.0, inbox/codex/009, issue #1730); a piece
    wider than a row is split. Text holding a control character is drawn as
    it is, on one row."""
    text = composer.decode('utf-8', 'replace')
    if '\n' in text:
        # Each line of its own starts a row, a blank one too (0.180.0).
        return [row for line in text.split('\n') for row in wrapped(line.encode(), width)]
    if len(text) <= width or any(ord(c) < 32 for c in text):
        return [text]
    rows, row = [], None
    for word in text.split(' '):
        for i, part in enumerate(re.findall(r'[^-]*-|[^-]+', word) or ['']):
            sep = ' ' if i == 0 else ''
            if row is None:
                row = part
            elif len(row) + len(sep) + len(part) <= width:
                row += sep + part
            else:
                rows.append(row)
                row = part
            while len(row) > width:
                rows.append(row[:width])
                row = row[width:]
    rows.append(row)
    return rows


def shown_composer():
    """The composer's text as drawn: its long pastes as their placeholders."""
    text = bytes(composer)
    for paste in long_pastes:
        text = text.replace(paste, b'[Pasted Content %d chars]' % len(paste.decode('utf-8', 'replace')), 1)
    return text


def redraw():
    cols, rows = os.get_terminal_size(0)
    out = bytearray(MARKER)
    name = dialog_now()
    if name:
        title, choices = DIALOGS[name]
        out += at(1, 2) + b'\x1b[1m' + title.encode() + b'\x1b[0m'
        for i, choice in enumerate(choices):
            row = 4 + i
            label = '› %d. %s' % (i + 1, choice) if i == 0 else '  %d. %s' % (i + 1, choice)
            label = label.ljust(cols)[:cols]
            if i == 0:
                # The highlighted choice, drawn to the right edge.
                out += at(row, 0) + b'\x1b[1;7m' + label.encode() + b'\x1b[0m'
            else:
                out += at(row, 0) + label.encode()
        out += at(4 + len(choices) + 1, 2) + b'Press enter to continue'
        out += b'\x1b[?2026l'
        os.write(1, bytes(out))
        return
    inner = cols - 2
    if not flag('.noheader'):
        out += at(0, 0) + ('╭' + '─' * inner + '╮').encode()
        header = (' >_ OpenAI Codex (v%s)' % version).ljust(inner)
        out += at(1, 0) + ('│' + header + '│').encode()
        out += at(2, 0) + ('│' + ' ' * inner + '│').encode()
        out += at(3, 0) + ('╰' + '─' * inner + '╯').encode()
    if not transcript and rows > 24:
        logo = cols // 2 - 5
        out += at(5, logo) + '⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿'.encode()
    row = 8
    rows_shown = list(transcript[-6:])
    extra = text_of('.extra')
    if extra:
        rows_shown.append(extra.encode())
    for line in rows_shown:
        # Issue #1730: a submitted line longer than the row (the doorbell line
        # naming the deck's absolute path) continues at the indent, wrapped as
        # the composer wraps it.
        lines = wrapped(line, cols - 2)
        if len(lines) == 1:
            out += at(row, 0) + b'\x1b[2m\xe2\x80\xba\x1b[0m ' + line
        else:
            out += at(row, 0) + b'\x1b[2m\xe2\x80\xba\x1b[0m ' + lines[0].encode()
            for i, cont in enumerate(lines[1:], 1):
                out += at(row + i, 0) + b'  ' + cont.encode()
        row += len(lines) + 1
    if external_edit and external_edit.error:
        out += at(row, 0) + external_edit.error
        row += 2
    if browser:
        out += browser.draw(row, cols)
        out += b'\x1b[?2026l'
        os.write(1, bytes(out))
        return
    if flag('.hidden'):
        out += at(row, 0) + b'Working (esc to interrupt)'
        out += b'\x1b[?2026l'
        os.write(1, bytes(out))
        return
    if turn is not None:
        out += at(row, 0) + ('Working (%.1fs, esc to interrupt)' % (time.monotonic() - turn)).encode()
        row += 2
    prompt_row = row
    out += at(prompt_row, 0) + b'\x1b[1m\xe2\x80\xba\x1b[0m '
    lines = wrapped(shown_composer(), cols - 3)
    if len(lines) > 1:
        # Issue #1730: a line longer than the row (the doorbell line naming
        # the deck's absolute path) continues at the composer's indent.
        out += lines[0].encode()
        for i, line in enumerate(lines[1:], 1):
            out += at(prompt_row + i, 0) + b'  ' + line.encode()
    elif composer:
        out += shown_composer()
    else:
        out += b'\x1b[2mAsk Codex to do anything\x1b[0m'
    below = len(lines) - 1
    if not flag('.starting'):
        out += at(prompt_row + below + 2, 2) + status_line(cols).encode()
    if keeps_enter:
        out += at(prompt_row + below + 3, 2) + 'Waiting for startup · esc cancel'.encode()
    elif not composer:
        out += at(prompt_row + 3, 2) + b'? for shortcuts'
    shown = len(lines[-1])
    out += at(prompt_row + below, 2 + shown)
    out += b'\x1b[?2026l'
    os.write(1, bytes(out))


def run_hook(event, extra):
    payload = {'hook_event_name': event, 'session_id': SESSION, 'cwd': os.getcwd()}
    payload.update(extra)
    result = subprocess.run([deck, 'hook', '--agent', 'codex'], input=json.dumps(payload).encode(),
                            capture_output=True, timeout=8)
    with open(base + '.hooks', 'a') as f:
        f.write(json.dumps({'event': event, 'exit': result.returncode, 'stdout': result.stdout.decode(),
                            'stderr': result.stderr.decode()}) + '\n')


def hook(line):
    # The prompt hook hands the agent its mail; with no model, the turn ends
    # at once with Codex's Stop hook. Under `.nohook` neither runs, as for a
    # Codex whose deck hooks are switched off.
    if flag('.nohook'):
        return
    run_hook('UserPromptSubmit', {'prompt': line.decode('utf-8', 'replace')})
    run_hook('Stop', {})


def is_head(text):
    return (len(text) == 8 and text[:1] == b'(' and text[7:8] == b')'
            and all(0x61 <= c <= 0x7a for c in text[1:7]))


def hook_once(name):
    event = text_of(name)
    if event:
        os.remove(base + name)
        run_hook(event, {'tool_name': 'Bash', 'tool_input': {'command': 'true'}})


typed = Input()
if not external_edit:
    # Codex turns it on before its first frame; ExternalEdit does it itself.
    os.write(1, b'\x1b[?2004h')
redraw()
geometry = os.get_terminal_size(0)
seen = (dialog_now(), text_of('.extra'), flag('.hidden'), flag('.starting'))
while True:
    bash_tool()
    current = os.get_terminal_size(0)
    state = (dialog_now(), text_of('.extra'), flag('.hidden'), flag('.starting'))
    if current != geometry or state != seen:
        geometry, seen = current, state
        redraw()
    if flag('.redraw'):
        os.remove(base + '.redraw')
        redraw()
    if not select.select([0], [], [], 0.025)[0]:
        read = typed.idle()
        if keeps_enter and not flag('.starting'):
            # Started: it submits by itself.
            read = [('keys', b'\r')]
        if not read:
            if turn is not None:
                redraw()
            continue
    else:
        chunk = os.read(0, 4096)
        if not chunk:
            break
        capture.write(chunk)
        inputs.write(json.dumps({'t': time.clock_gettime_ns(time.CLOCK_MONOTONIC),
                                 'bytes': chunk.decode('latin-1')}) + '\n')
        late = text_of('.late')
        if late and (b'\r' not in chunk or flag('.late_enter')):
            time.sleep(float(late))
        read = typed.feed(chunk)
        if dialog_now():
            # Every byte counts, a paste's too, though a dialog ignores one.
            dialog_bytes.write(chunk)
            continue
        if flag('.browser_on_rest') and is_head(bytes(composer)):
            os.remove(base + '.browser_on_rest')
            browser = HooksBrowser()
    submitted = None
    dropped = False
    for kind, data in read:
        if dropped:
            break
        if kind == 'paste':
            if browser:
                browser.pastes += 1
            else:
                data = data.replace(b'\x07', b'')
                composer.extend(data)
                if len(data.decode('utf-8', 'replace')) > 1000:
                    long_pastes.append(data)
                if flag('.paste_adds'):
                    with open(base + '.paste_adds', 'rb') as f:
                        composer.extend(f.read())
                    os.remove(base + '.paste_adds')
            continue
        if browser:
            data = browser.take(data)
            if data is None:
                continue
            browser.save()
            browser = None
        for value in external_edit.tokens(data) if external_edit else data:
            if value is None:
                dropped = external_edit.invoke(composer)
                redraw()
                if dropped:
                    break
                continue
            if value == 13 and composer and flag('.starting'):
                keeps_enter = True
                continue
            keeps_enter = False
            if value == 13:
                if flag('.keep'):
                    continue
                line = bytes(composer)
                composer.clear()
                long_pastes.clear()
                if line and not flag('.swallow'):
                    submitted = line
            elif value == 21:
                long_pastes.clear()
                composer.clear()
            elif value in (8, 127):
                if composer:
                    composer.pop()
            elif value >= 32:
                composer.append(value)
    if browser:
        browser.save()
    if flag('.dialog_on_head') and is_head(bytes(composer)):
        os.remove(base + '.dialog_on_head')
        with open(base + '.dialog', 'w') as f:
            f.write('trust')
        seen = (dialog_now(), text_of('.extra'), flag('.hidden'), flag('.starting'))
    stall = text_of('.stall_on_head')
    if stall and is_head(bytes(composer)):
        os.remove(base + '.stall_on_head')
        os.write(1, MARKER + b'\x1b[?2026l')
        time.sleep(float(stall))
    if is_head(bytes(composer)):
        hook_once('.hook_on_head')
        if flag('.turn_on_head') and turn is None:
            turn = time.monotonic()
    elif is_head(bytes(composer[:8])) and flag('.hook_on_rest'):
        time.sleep(0.4)
        hook_once('.hook_on_rest')
    if submitted is not None:
        transcript.append(submitted)
        turns.write(json.dumps({'time': time.monotonic(), 'line': submitted.decode('utf-8', 'replace')}) + '\n')
        redraw()
        hook(submitted)
    else:
        redraw()

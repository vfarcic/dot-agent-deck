#!/usr/bin/env python3
"""What Claude Code draws right above its empty box while it is idle.

Invoked only by the credentialed Rust TUI harness, which writes the committed
release recorder beside this file as `measure.py`, and imports it for its
Recorder. Like it, it measures whichever Claude Code `claude` resolves to
(issue #2146), recording its release and SHA-256.

HOME, cwd and deck endpoints belong to TuiDeck. The tip an idle Claude keeps
was only ever seen after a turn, so this recorder submits one short prompt to
the cheap model. The sole child is captured at fork and reaped before
returning.

It draws in truecolor, as in a deck pane. Points, each taken once the row
above the box has not changed for 0.3 s:
  start-NN   what that row showed in the first 18 seconds, at each change
  idle-NN    the same after a turn, until the tip shows or a minute passes
  tip-W      the empty box at each width W, the launch's own first
  draft-W, list-W, rows-W, after-W
             then at each width the user's letter in the box, the slash list
             filtered to one entry, the whole slash list, and the empty box
             again
"""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import shlex
import signal
import struct
import subprocess
import sys
import termios
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import measure  # noqa: E402  (the release recorder)
from installed_program import installed  # noqa: E402

ESC = '\x1b'
WIDTHS = (60, 80, 81, 82, 100, 120, 145)
# Enough lines to fill the terminal, so the transcript reaches the box.
PROMPT = 'Write the numbers from 1 to 40, one on each line, and nothing else.'


class NoticeRecorder(measure.Recorder):
    def box(self):
        """The row of the box's prompt, or None: the last `❯` under a rule."""
        display = self.screen.display
        return max((i for i, row in enumerate(display)
                    if i and row.startswith('❯') and display[i - 1].startswith('─')), default=None)

    def above(self):
        """The runs of the row above the box, as `[column, colour, text]`, and the row above that."""
        prompt = self.box()
        if prompt is None or prompt < 3:
            return None
        row, runs = self.screen.buffer[prompt - 2], []
        for column in range(self.screen.columns):
            cell = row[column]
            if not cell.data.strip():
                if runs and column < self.screen.columns:
                    runs[-1][2] += ' '
                continue
            if runs and runs[-1][1] == cell.fg:
                runs[-1][2] += cell.data
            else:
                runs.append([column, cell.fg, cell.data])
        return [[c, fg, text.rstrip()] for c, fg, text in runs], self.screen.display[prompt - 3].rstrip()

    def record(self, name):
        self.snap(name)
        seen = self.above()
        self.notices.append({'point': name, 'cols': self.screen.columns, 't': time.monotonic_ns(),
                             'above': seen and seen[0], 'over_it': seen and seen[1]})

    def settle(self, seconds=10):
        until = time.monotonic() + seconds
        last = self.above()
        since = time.monotonic()
        while time.monotonic() < until and time.monotonic() - since < .3:
            self.pump(.05)
            now = self.above()
            if now != last:
                last, since = now, time.monotonic()
        return last

    def watch(self, prefix, seconds, done=lambda runs: False):
        """A point at each change of the row above the box."""
        until, last, count = time.monotonic() + seconds, object(), 0
        while time.monotonic() < until:
            now = self.settle()
            if now != last:
                last = now
                self.record(f'{prefix}-{count:02}')
                count += 1
                if now and done(now[0]):
                    return True
            self.pump(.1)
        return False

    @staticmethod
    def is_tip(runs):
        # Whole words in one colour and a command in another; the start-up
        # `/buddy` is a single word.
        return len(runs) > 1 and runs[-1][2].startswith('/') and ' ' in runs[0][2]

    def stops(self):
        path = self.out / 'stop.jsonl'
        return len(path.read_text().splitlines()) if path.exists() else 0

    def composer_text(self):
        prompt = self.box()
        return '' if prompt is None else self.screen.display[prompt][2:].strip()

    def measure(self, _kind):
        self.notices, self.turns, self.tip = [], 0, False
        self.wait(lambda: self.box() is not None, 40)
        self.watch('start', 18)
        self.lines.append(PROMPT)
        self.send(PROMPT)
        self.wait(lambda: 'nothing else' in self.text())
        self.pump(.5)
        self.send('\r')
        self.turns += 1
        self.wait(lambda: self.stops() == 1, 60)
        self.tip = self.watch('idle', 60, self.is_tip)
        widths = (self.cols, *(w for w in WIDTHS if w != self.cols))
        for cols in widths:
            self.resize_to(cols)
            self.record(f'tip-{cols}')
        for cols in widths:
            self.resize_to(cols)
            for name, keys in [('draft', 'x'), ('list', '/voi'), ('rows', '/')]:
                self.send(keys)
                self.pump(1)
                self.settle()
                self.record(f'{name}-{cols}')
                if keys.startswith('/'):
                    self.send(ESC)
                    self.pump(.4)
                # Not Ctrl+U: Claude then offers its Ctrl+Y in place of the tip.
                self.send(measure.BS * len(keys))
                self.wait(lambda: not self.composer_text() or self.composer_text().startswith('Try "'), 5)
                self.settle()
            self.record(f'after-{cols}')

    def resize_to(self, cols):
        if cols != self.screen.columns:
            self.points[f'mark:{cols}-{len(self.edges)}'] = len(self.raw)
            self.size(self.rows, cols)
            self.pump(1)
            self.settle()

    def save(self, pid, error):
        super().save(pid, error)
        path = self.out / 'result.json'
        result = json.loads(path.read_text())
        result.update(notices=self.notices, turns=self.turns, tip=self.tip)
        path.write_text(json.dumps(result, indent=2, ensure_ascii=False))
        (self.out / 'done').write_text('')


def main():
    out = Path(sys.argv[2])
    if sys.argv[1] == '--stop-hook':
        with (out / 'stop.jsonl').open('a') as log:
            log.write(json.dumps({'t': time.monotonic_ns()}) + '\n')
        return
    import pyte
    measure.pyte = pyte
    rows, cols = int(sys.argv[3]), int(sys.argv[4])
    home = Path(os.environ['HOME']).resolve()
    assert home.name == 'home' and home.parent == Path.cwd().resolve(), 'requires TuiDeck private HOME'
    assert Path(os.environ['DOT_AGENT_DECK_ATTACH_SOCKET']).parent == home.parent, 'requires private endpoint'
    binary = installed('claude')
    expected = hashlib.sha256(binary.read_bytes()).hexdigest()
    recorder = NoticeRecorder(out, rows, cols)
    recorder.executable, recorder.sha256 = str(binary), expected
    recorder.release = subprocess.check_output([str(binary), '--version'], text=True).split()[0]
    recorder.theme, recorder.colorterm = 'dark', 'truecolor'
    # Only the harness's disposable HOME is writable by this controller.
    settings = home / '.claude/settings.json'
    hook = ' '.join(shlex.quote(x) for x in [sys.executable, str(Path(__file__).resolve()), '--stop-hook', str(out)])
    configuration = json.loads(settings.read_text()) if settings.exists() else {}
    configuration['autoUpdates'] = False
    configuration['hooks'] = {'Stop': [{'hooks': [{'type': 'command', 'command': hook}]}]}
    settings.write_text(json.dumps(configuration))
    child, fd = pty.fork()
    if child == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
        os.environ['COLORTERM'] = 'truecolor'
        os.environ['TERM'] = 'xterm-256color'
        os.environ['LANG'] = 'C.UTF-8'
        os.environ['DISABLE_AUTOUPDATER'] = '1'
        os.execv(str(binary), [str(binary), '--model', 'haiku', '--setting-sources', 'user'])
    recorder.fd = fd
    error = None
    try:
        recorder.measure(sys.argv[1])
    except Exception as exc:
        error = str(exc) or repr(exc)
    finally:
        # child remains ours until waitpid, so its PID cannot be recycled.
        os.kill(child, signal.SIGTERM)
        deadline = time.monotonic() + 2
        while os.waitpid(child, os.WNOHANG) == (0, 0):
            if time.monotonic() >= deadline:
                os.kill(child, signal.SIGKILL)
                os.waitpid(child, 0)
                break
            time.sleep(.02)
        os.close(fd)
        assert hashlib.sha256(binary.read_bytes()).hexdigest() == expected, 'the executable changed during the run'
        recorder.save(child, error)


if __name__ == '__main__':
    try:
        main()
    except Exception as exc:
        if sys.argv[1] == '--stop-hook':
            print('measurement hook failed', file=sys.stderr)
            sys.exit(1)
        (Path(sys.argv[2]).parent / 'launcher-error.json').write_text(json.dumps(str(exc)))
        raise

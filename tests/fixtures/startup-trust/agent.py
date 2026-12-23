"""Synthetic Claude Code or Codex (its first argument) at its folder-trust question.

Replays the OSC 7501 bytes measured on Claude Code 2.1.353 and Codex 0.178.0:
Claude Code asks its terminal whether it reads them and reports nothing without
an answer; Codex reports without asking. Both take the question back when it is
answered and report the session after that; neither was seen to report it while
the question was up. Keys stand for the question's options:
`y` trusts the folder, `n` does not. Prints no text the deck's card shows, and
never calls a model.
"""

import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import termios
import time
import tty

NAME = sys.argv[1]
if "--version" in sys.argv:
    print("2.1.353 (Claude Code)" if NAME == "claude" else "codex-cli 0.178.0")
    sys.exit(0)
if "app-server" in sys.argv:
    sys.exit(0)
root = Path.cwd()
trusted = "--trusted" in sys.argv

BEL, ST = "\007", "\033\\"
QUERY = "\033]7501;?" + BEL
ASKS = {
    "claude": "\033]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=" + BEL,
    "codex": "\033]7501;state=blocked:app=codex:kind=permission:id=startup/trust" + ST,
}[NAME]
ANSWERED = {
    "claude": "\033]7501;state=clear" + BEL,
    "codex": "\033]7501;state=clear:id=startup/trust" + ST,
}[NAME]
STARTED = {
    "claude": "\033]7501;state=idle:app=claude-code" + BEL,
    "codex": "\033]7501;state=idle:app=codex" + ST,
}[NAME]
REPLY = re.compile(rb"\x1b\]7501;\?:[a-z=,:]*(?:\x07|\x1b\\)")


def write(text):
    sys.stdout.write(text)
    sys.stdout.flush()


def read(seconds):
    if not select.select([0], [], [], seconds)[0]:
        return b""
    return os.read(0, 4096)


tty.setraw(0, termios.TCSANOW)
if trusted:
    # Says nothing until the test watches the card, so it sees all of the start.
    (root / "launched").touch()
    while not (root / "go").exists():
        time.sleep(0.02)
capture = (root / "input.bytes").open("ab", buffering=0)
reads_status = NAME == "codex"
if NAME == "claude":
    write(QUERY)
    # Measured: an answer within a second is taken, one after four is not.
    pending, deadline = b"", time.monotonic() + 1
    while time.monotonic() < deadline and not reads_status:
        pending += read(0.05)
        if answer := REPLY.search(pending):
            (root / "reply.bytes").write_bytes(answer[0])
            pending = pending.replace(answer[0], b"", 1)
            reads_status = True
    capture.write(pending)


def report(text):
    if reads_status:
        write(text)


def session():
    write("\033[2J\033[HSTAND-IN SESSION\r\n")
    report(STARTED)
    if NAME == "claude":
        payload = {"session_id": "startup-trust-session", "hook_event_name": "SessionStart",
                   "cwd": str(root), "source": "startup"}
        subprocess.run([os.environ["TRUST_TEST_DECK_BIN"], "hook", "--agent", "claude-code"],
                       input=json.dumps(payload), text=True, capture_output=True, check=False)
    (root / "session-started").touch()


if trusted:
    session()
else:
    write("\033[2J\033[HSTAND-IN QUESTION y/n\r\n")
    report(ASKS)
    (root / "asked").touch()
asking = not trusted
while True:
    data = read(1)
    capture.write(data)
    if not asking or not data:
        continue
    if b"y" in data:
        asking = False
        report(ANSWERED)
        # Long enough for the card to be seen between the answer and the session.
        time.sleep(float(os.environ.get("TRUST_TEST_SESSION_DELAY", "0")))
        session()
    elif b"n" in data:
        report(ANSWERED)
        time.sleep(0.2)
        sys.exit(1)

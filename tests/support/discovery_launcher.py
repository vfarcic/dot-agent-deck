#!/usr/bin/python3
"""Private delayed wrapper for discovery tests; no daemon protocol injection."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

base = Path(os.environ['DAD_LIVE_SEGMENTS_BASE'])
# Usually resolve normally; missing-pin histories launch the genuine copy by
# absolute path beside this wrapper, without adding it to the spawn PATH.
# Neither route supplies the daemon with executable authority.
kind = os.environ['DAD_LIVE_SEGMENTS_KIND']


def deck_shim(path):
    """Whether `path` is one of the deck's launch shims, which the deck puts
    first on every spawn's PATH and which runs the real program found past
    it: a `#!` script with an `exec … __telemetry-shim …` line."""
    try:
        with open(path, 'rb') as file:
            head = file.read(16 * 1024)
    except OSError:
        return False
    return head.startswith(b'#!') and any(
        line.startswith(b'exec ') and b' __telemetry-shim ' in line
        for line in head.split(b'\n'))


def which_past_shim(name):
    """`name` on PATH as the deck's launch shim would run it: the first
    executable that is not a deck shim."""
    for folder in os.environ['PATH'].split(os.pathsep):
        found = shutil.which(name, path=folder or '.')
        if found and not deck_shim(found):
            return found
    raise RuntimeError(kind + ' is on no PATH entry past the deck shim')


native = (Path(__file__).resolve().parent / kind
          if os.environ['DAD_DISCOVERY_ABSOLUTE'] == '1'
          else Path(which_past_shim(kind)))
mode = os.environ['DAD_DISCOVERY_LAUNCH']


def publish(suffix, value):
    target = base.with_suffix('.' + suffix)
    temporary = target.with_suffix(target.suffix + '.tmp')
    temporary.write_text(json.dumps(value))
    temporary.replace(target)


def wait(suffix):
    until = time.monotonic() + 90
    while not base.with_suffix('.' + suffix).exists():
        if base.with_suffix('.wrapper-stop').exists():
            sys.exit(0)
        if time.monotonic() >= until:
            raise RuntimeError('private launcher gate timed out: ' + suffix)
        time.sleep(.005)


def start():
    actual = native.parent / 'lookalike' / native.name if os.environ['DAD_DISCOVERY_LOOKALIKE'] == '1' else native
    # argv[0] deliberately claims the trusted native path even for the fake.
    return subprocess.Popen([str(native), '--live-segments-fixture'], executable=actual)


if sys.argv[1:] == ['intermediate']:
    child = start()
    publish('parent-ready', {'pid': os.getpid(), 'child': child.pid})
    wait('reparent-go')
    # The outer wrapper remains alive, but its native grandchild is orphaned.
    sys.exit(0)

publish('launcher-ready', {
    'pid': os.getpid(),
    'generation': int(os.environ.get('DOT_AGENT_DECK_EDITOR_GEN', '0')),
    'instance': str(Path(os.environ['VISUAL']).parent),
    'spawn_path': os.environ['PATH'],
    'editors': {key: os.environ.get(key) for key in (
        'VISUAL', 'EDITOR', 'DOT_AGENT_DECK_EDITOR_GEN')},
})
wait('launch-go')
if mode == 'exec':
    actual = native.parent / 'lookalike' / native.name if os.environ['DAD_DISCOVERY_LOOKALIKE'] == '1' else native
    os.execve(actual, [str(native), '--live-segments-fixture'], os.environ)
elif mode == 'reparent':
    child = subprocess.Popen([sys.executable, __file__, 'intermediate'])
    child.wait()
    wait('wrapper-stop')
elif mode == 'spawn':
    child = start()
    child.wait()
    # Keep the PTY generation alive while testing an exited native candidate.
    wait('wrapper-stop')
else:
    raise RuntimeError('unknown private launcher mode: ' + mode)

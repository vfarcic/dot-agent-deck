"""The installed agent a recorder measures, behind the deck's own shims.

A deck pane has the deck's telemetry shim directory first on its PATH, so
`shutil.which` answers the shim, a script that runs the agent, and not the
agent the recorder has to hash and name in its result.
"""
import os
import shutil
from pathlib import Path


def is_shim(path):
    """A script of the deck's that runs `__telemetry-shim` (`is_shim_script`
    in src/telemetry/shim.rs)."""
    with open(path, 'rb') as file:
        head = file.read(16 * 1024)
    return head.startswith(b'#!') and any(
        line.startswith(b'exec ') and b' __telemetry-shim ' in line for line in head.splitlines())


def installed(name):
    """The first `name` on PATH that is not a deck's shim, links resolved."""
    for directory in os.get_exec_path():
        found = shutil.which(name, path=directory or '.')
        if found and not is_shim(found):
            return Path(found).resolve(strict=True)
    raise SystemExit(f'no installed {name} on PATH')

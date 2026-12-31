"""The native Brief driver stand-in: publish changed pages and receive text."""

import json
import os
import select
import subprocess
import sys

binary = sys.argv[1]
last = os.stat("page.json").st_mtime_ns
with open("ready", "w") as ready:
    ready.write("ready")

while True:
    stamp = os.stat("page.json").st_mtime_ns
    if stamp != last:
        updated = subprocess.run(
            [binary, "brief", "send", "--file", "page.json"], capture_output=True
        )
        if updated.returncode == 0:
            last = stamp
            with open("published", "w") as published:
                published.write("updated")
    readable, _, _ = select.select([sys.stdin], [], [], 0.2)
    if readable:
        with open("received.txt", "a") as received:
            received.write(sys.stdin.readline())
    result = subprocess.run(
        [binary, "inbox", "fetch", "--json"], capture_output=True, text=True
    )
    if result.returncode == 0:
        with open("received.txt", "a") as received:
            for message in json.loads(result.stdout).get("messages", []):
                received.write(message.get("text", "") + "\n")

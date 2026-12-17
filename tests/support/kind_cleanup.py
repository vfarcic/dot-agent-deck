"""Reap only one fixture deck's actors after its lifetime pipe reaches EOF.

This process has its own process group, so nextest killing the test cannot
skip cleanup. No developer agent credential is used.
"""

import json
import socket
import struct
import subprocess
import sys
import time


def receive(stream, count):
    data = b""
    while len(data) < count:
        part = stream.recv(count - len(data))
        if not part:
            raise OSError("fixture daemon closed the connection")
        data += part
    return data


def exchange(stream, body):
    data = json.dumps(body).encode()
    stream.sendall(struct.pack(">BI", 1, len(data)) + data)
    kind, length = struct.unpack(">BI", receive(stream, 5))
    if kind != 2 or length > 16 * 1024 * 1024:
        raise OSError("unexpected fixture daemon response")
    reply = json.loads(receive(stream, length))
    if not reply.get("ok"):
        raise OSError(reply.get("error", "fixture request failed"))
    return reply


def request(endpoint, deck_id, version, body):
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(10)
        stream.connect(endpoint)
        hello = exchange(stream, {"op": "hello", "client_version": version, "follow_on": True})
        if hello.get("deck_id") != deck_id:
            raise OSError("fixture socket now belongs to another deck; refusing to stop agents")
        return exchange(stream, body)


def cleanup(endpoint, deck_id, version, source, kubeconfig, context, atespace):
    # Close all generations currently listed, including orchestrators and
    # pending starts. If the daemon died, the Control API is the fallback.
    try:
        agents = request(endpoint, deck_id, version, {"op": "list-agents"})
        for agent in agents.get("agent_records") or []:
            try:
                request(endpoint, deck_id, version,
                        {"op": "stop-agent", "id": agent["id"], "keep_worktree": False})
            except OSError as error:
                print(f"fixture stop {agent['id']}: {error}", flush=True)
    except OSError as error:
        print(f"fixture daemon unavailable during cleanup: {error}", flush=True)

    command = ["go", "run", "./cmd/kubectl-ate", "--kubeconfig", kubeconfig,
               "--context", context]

    def control(*args):
        result = subprocess.run(command + list(args), cwd=source, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                timeout=30, check=True)
        return result.stdout

    prefix = f"d{deck_id}-p"
    deadline = time.monotonic() + 90
    empty = 0
    while time.monotonic() < deadline:
        actors = json.loads(control("get", "actors", "-a", atespace, "-o", "json"))
        owned = [actor["metadata"]["name"] for actor in actors.get("actors", [])
                 if actor["metadata"]["name"].startswith(prefix)]
        if not owned:
            empty += 1
            if empty == 2:
                return
        else:
            empty = 0
            for name in owned:
                print(f"fixture deletes actor {name}", flush=True)
                try:
                    control("delete", "actor", name, "-a", atespace)
                except subprocess.CalledProcessError:
                    # The stop above may have deleted it since our list.
                    # Re-list: an actual deletion failure still hits the bound.
                    pass
        time.sleep(1)
    raise RuntimeError(f"fixture actors with prefix {prefix} remain after 90s")


if __name__ == "__main__":
    # The only writer belongs to the test process and is close-on-exec.
    sys.stdin.buffer.read()
    endpoint, deck_id, version, *cluster = sys.argv[1:]
    cleanup(endpoint, deck_id, int(version), *cluster)

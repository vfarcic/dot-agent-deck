"""Credential-free pane: execute CLI and raw-frame probes as real descendants."""
import json
import array
import os
import pathlib
import select
import signal
import socket
import struct
import subprocess
import sys
import tty
import uuid

root, deck = pathlib.Path(sys.argv[1]), sys.argv[2]
pane = os.environ["DOT_AGENT_DECK_PANE_ID"]
session = str(uuid.uuid4())
if "--resume" in sys.argv[3:]:
    session = sys.argv[sys.argv.index("--resume") + 1]
elif "--session-id" in sys.argv[3:]:
    session = sys.argv[sys.argv.index("--session-id") + 1]
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(300)


# THROWAWAY (#2789): when each startup phase ended, for Plane::ready's report.
def phase(name):
    import time
    with open(root / ("phases-" + pane), "a") as out:
        out.write("%.3f %s pid=%d\n" % (time.time(), name, os.getpid()))


phase("python-up")


def write_json(name, value):
    dest = root / (name + "-" + pane + ".json")
    tmp = dest.with_suffix(".pending")
    tmp.write_text(json.dumps(value))
    tmp.replace(dest)


def hook(kind, **fields):
    result = subprocess.run(
        [deck, "hook", "--agent", "claude-code"],
        input=json.dumps(dict(hook_event_name=kind, session_id=session,
                             cwd=os.getcwd(), **fields)),
        text=True, capture_output=True, timeout=15)
    assert result.returncode == 0, result.stderr


def read_exact(stream, size):
    data = b""
    while len(data) < size:
        chunk = stream.recv(size - len(data))
        if not chunk:
            raise EOFError("socket closed before reply")
        data += chunk
    return data


def frame(kind, body):
    return struct.pack(">BI", kind, len(body)) + body


def raw(request):
    # The Rust test supplies the protocol constants. No fake origin or
    # environment claim is involved in the attach connection's ancestry.
    endpoint = request.get("endpoint") or os.environ["DOT_AGENT_DECK_ATTACH_SOCKET"]
    with connected(request, endpoint) as stream:
        stream.settimeout(8)
        if request.get("own_claim"):
            request["body"]["caller"] = {
                "pane_id": pane, "token": os.environ["DOT_AGENT_DECK_PANE_CAPABILITY"]}
        body = json.dumps(request["body"]).encode() if "body" in request else b""
        data = frame(request["kind"], body)
        if request.get("hello"):
            stream.sendall(frame(request["kind"], json.dumps(request["hello"]).encode()))
            kind, size = struct.unpack(">BI", read_exact(stream, 5))
            hello = json.loads(read_exact(stream, size))
            assert hello["ok"], hello
        if request.get("input"):
            data += frame(request["input_kind"], request["input"].encode())
        stream.sendall(data)
        kind, size = struct.unpack(">BI", read_exact(stream, 5))
        body = read_exact(stream, size)
        result = {"kind": kind, "body": json.loads(body) if kind == request["response_kind"] else None}
        if "handoff_hello" in request:
            result["handoff_hello"] = request["handoff_hello"]
        if (result["body"] or {}).get("ok") is False and request.get("body", {}).get("op") in ("snapshot", "attach-stream"):
            result["after_refusal_bytes"] = len(stream.recv(1))
        return result


def connected(request, endpoint):
    if not request.get("handoff"):
        stream = socket.socket(socket.AF_UNIX)
        stream.connect(endpoint)
        return stream
    parent, child = socket.socketpair()
    pid = os.fork()
    if pid == 0:
        parent.close()
        stream = socket.socket(socket.AF_UNIX)
        stream.connect(endpoint)
        child.sendmsg([b"F"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS,
                                 array.array("i", [stream.fileno()]))])
        # A Hello round trip on the transferred fd proves that accept ran
        # before this helper exits in the accept-before-reap ordering.
        child.recv(1)
        os._exit(0)
    child.close()
    _, ancillary, _, _ = parent.recvmsg(1, socket.CMSG_SPACE(array.array("i").itemsize))
    descriptors = array.array("i")
    for level, kind, data in ancillary:
        if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
            descriptors.frombytes(data[:descriptors.itemsize])
    assert len(descriptors) == 1, ancillary
    stream = socket.socket(fileno=descriptors[0])
    stream.settimeout(8)
    if request.get("accept_before_reap"):
        stream.sendall(frame(request.get("handshake_kind", request["kind"]), json.dumps(request["handshake"]).encode()))
        kind, size = struct.unpack(">BI", read_exact(stream, 5))
        hello = json.loads(read_exact(stream, size))
        assert kind == request["response_kind"] and hello["ok"], hello
        request["handoff_hello"] = hello
    parent.sendall(b"X")
    os.waitpid(pid, 0)
    parent.close()
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError("connector must be reaped before its fd is used")
    write_json("reaped", {"pid": pid})
    if not request.get("accept_before_reap"):
        stream.sendall(frame(request.get("handshake_kind", request["kind"]), json.dumps(request["handshake"]).encode()))
        kind, size = struct.unpack(">BI", read_exact(stream, 5))
        hello = json.loads(read_exact(stream, size))
        assert kind == request["response_kind"] and hello["ok"], hello
        request["handoff_hello"] = hello
    return stream


if len(sys.argv) > 3 and sys.argv[3] == "person-handoff":
    print(json.dumps(raw(json.loads(sys.argv[4]))))
    sys.exit(0)

if not os.environ.get("CONTROL_PLANE_NO_HOOK"):
    hook("SessionStart", source="resume" if "--resume" in sys.argv[3:] else "startup")
    phase("session-start-hook-done")
    hook("UserPromptSubmit", prompt="CONTROL-PLANE-PRIVATE-PROMPT-1886")
    phase("prompt-hook-done")
write_json("ready", {"agent": os.environ["DOT_AGENT_DECK_AGENT_ID"],
                     "pane": pane, "pid": os.getpid(),
                     "session": session, "argv": sys.argv[3:],
                     "attach": os.environ.get("DOT_AGENT_DECK_ATTACH_SOCKET")})
tty.setraw(0)
print("CONTROL-PLANE-READY\r", flush=True)


request_path = root / ("request-" + pane + ".json")
while True:
    if request_path.is_file():
        request = json.loads(request_path.read_text())
        request_path.unlink()
        try:
            if (request.get("kind") == 0x15 or request.get("body", {}).get("op") == "stop-daemon"
                    or request.get("args", [])[:2] == ["daemon", "stop"]):
                # On the pre-gate build, keep the probe alive through the
                # daemon's three-second graceful-stop window so its success
                # or shutdown ACK can be reported as RED, not a missing file.
                signal.signal(signal.SIGTERM, signal.SIG_IGN)
                signal.signal(signal.SIGHUP, signal.SIG_IGN)
            if request.get("report_agent"):
                hook("SessionStart")
                result = {"reported": True}
            elif request.get("idle"):
                hook("Stop", last_assistant_message="SYNTHETIC-COMPLETED-1886")
                result = {"idle": True}
            elif request.get("question"):
                # Held synthetic permission: answering it would complete this
                # hook and make its output file nonempty.
                output = open(root / ("answer-" + pane), "w")
                child = subprocess.Popen([deck, "hook", "--agent", "claude-code"],
                                         stdin=subprocess.PIPE, stdout=output, stderr=output,
                                         text=True)
                child.stdin.write(json.dumps(dict(
                    hook_event_name="PermissionRequest", session_id=session,
                    cwd=os.getcwd(), tool_name="Bash", prompt_id="control-plane-question",
                    tool_input={"command": "echo CONTROL-PLANE-QUESTION"})))
                child.stdin.close()
                result = {"question_started": True}
            elif "args" in request:
                env = os.environ.copy()
                if request.get("strip_identity"):
                    for key in ("DOT_AGENT_DECK_PANE_ID", "DOT_AGENT_DECK_AGENT_ID",
                                "DOT_AGENT_DECK_PANE_CAPABILITY"):
                        env.pop(key, None)
                if request.get("endpoint"):
                    env["DOT_AGENT_DECK_ATTACH_SOCKET"] = request["endpoint"]
                if request.get("stop_hello"):
                    env["DOT_AGENT_DECK_E2E_STOP_HELLO"] = request["stop_hello"]
                cli = subprocess.run([deck] + request["args"], env=env,
                                     capture_output=True, text=True, timeout=45)
                result = {"code": cli.returncode, "stdout": cli.stdout, "stderr": cli.stderr}
                # PTY-attached tests assert the actual visible result too.
                print(cli.stdout.replace("\n", "\r\n"), end="", flush=True)
                print(cli.stderr.replace("\n", "\r\n"), end="", flush=True)
            else:
                result = raw(request)
        except Exception as error:
            result = {"transport_error": str(error)}
        write_json("reply", result)
    if select.select([0], [], [], 0.03)[0]:
        data = os.read(0, 4096)
        if not data:
            break
        with open(root / ("typed-" + pane), "ab") as typed:
            typed.write(data)

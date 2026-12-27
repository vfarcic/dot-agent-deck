#!/usr/bin/env bash
# Smoke-test the dot-agent-deck binary against an isolated sandbox.
#
# This script redirects every user-visible state dir to a tempdir so the
# smoke run does NOT attach to the developer's real daemon, render their
# real Claude sessions, or contend on their lock files. Without these
# overrides the TUI you launch picks up live sessions via the global
# hook socket — what you'd see is the user's actual workflow, not a
# clean smoke.
#
# Subcommands:
#   cli   — non-interactive CLI surface (version, help, init, validate)
#   tui   — launch the dashboard under tmux, capture-pane → screenshot,
#           drive the Ctrl+C quit dialog, verify that the TUI and the
#           sandbox daemon both exit.
#   all   — both, in order. Default.
#
# Env overrides:
#   DAD_BIN         path to the dot-agent-deck binary
#                   (default: $PWD/target/release/dot-agent-deck)
#   DAD_SCREENSHOT  where to write the TUI capture-pane snapshot
#                   (default: a new file per run, printed at the end and kept)
set -euo pipefail

BIN="${DAD_BIN:-$PWD/target/release/dot-agent-deck}"
if [[ ! -x "$BIN" ]]; then
  echo "binary not found at $BIN" >&2
  echo "build first: cargo build --release" >&2
  exit 1
fi

SANDBOX="$(mktemp -d -t dad-driver-XXXXXXXX)"
SESSION="dad-driver"
SCREENSHOT="${DAD_SCREENSHOT:-}"
DAEMON_PID=""   # the sandbox daemon, a child of this script
TUI_PID=""

# Every tmux call goes through here: a server of this run's own, with its socket
# in the sandbox. A session started on a server that is already running gets THAT
# server's environment and not the variables exported below, so on the user's
# default server the TUI would attach to their real daemon, and the quit at the
# end would go to it. `-f /dev/null` keeps tmux configuration out.
sandbox_tmux() {
  TMUX_TMPDIR="$SANDBOX" tmux -L dad -f /dev/null "$@"
}

# Asks about this script's own running child, so a pid the system has since
# given to another process never counts.
daemon_running() {
  [[ -n "$DAEMON_PID" ]] && jobs -pr | grep -qx "$DAEMON_PID"
}

# Ends the daemon this run started, by its recorded pid, and waits for it.
# Returns 1 when it had to be killed.
stop_daemon() {
  local killed=0
  if daemon_running; then
    kill -TERM "$DAEMON_PID" 2>/dev/null || true
    for _ in $(seq 50); do
      daemon_running || break
      sleep 0.2
    done
    if daemon_running; then
      killed=1
      kill -KILL "$DAEMON_PID" 2>/dev/null || true
    fi
  fi
  [[ -z "$DAEMON_PID" ]] || wait "$DAEMON_PID" 2>/dev/null || true
  DAEMON_PID=""
  return "$killed"
}

# The TUI goes first: one that outlived the daemon could start another. Then
# the daemon, and only then the directory that holds its sockets.
cleanup() {
  sandbox_tmux kill-server 2>/dev/null || true   # this run's server, no other
  if [[ -n "$TUI_PID" ]]; then
    for _ in $(seq 25); do
      kill -0 "$TUI_PID" 2>/dev/null || break
      sleep 0.2
    done
  fi
  stop_daemon || echo "the sandbox daemon ignored SIGTERM and was killed" >&2
  rm -rf "$SANDBOX"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# Started from a deck pane, this script inherits that pane's identity, log and
# inbox, and the shell may name agent config directories. Drop them; keep only
# DOT_AGENT_DECK_EXPERIMENTAL, which a caller sets on purpose.
# (`env`, not `compgen`: devbox's bash is built without it.)
for var in $(env | sed -n 's/^\(DOT_AGENT_DECK_[A-Z0-9_]*\)=.*/\1/p'); do
  [[ "$var" == DOT_AGENT_DECK_EXPERIMENTAL ]] || unset "$var"
done
unset TMUX TMUX_PANE CLAUDE_CONFIG_DIR CODEX_HOME OPENCODE_CONFIG_DIR

# Every knob the binary reads to find sockets / locks / state / config.
# Source of truth: src/config.rs + src/daemon.rs env-var lookups.
export DOT_AGENT_DECK_SOCKET="$SANDBOX/hook.sock"
export DOT_AGENT_DECK_ATTACH_SOCKET="$SANDBOX/attach.sock"
export DOT_AGENT_DECK_LOCK_DIR="$SANDBOX/locks"
export DOT_AGENT_DECK_STATE_DIR="$SANDBOX/state"
export DOT_AGENT_DECK_CONFIG="$SANDBOX/config"
export DOT_AGENT_DECK_SESSION="$SANDBOX/session.json"
export DOT_AGENT_DECK_SCHEDULES="$SANDBOX/schedules.toml"
export DOT_AGENT_DECK_LOG="$SANDBOX/deck.log"
export XDG_CONFIG_HOME="$SANDBOX/xdg-config"
export XDG_RUNTIME_DIR="$SANDBOX/xdg-runtime"
export XDG_STATE_HOME="$SANDBOX/xdg-state"
export HOME="$SANDBOX/home"
mkdir -p "$DOT_AGENT_DECK_LOCK_DIR" "$XDG_CONFIG_HOME" "$XDG_RUNTIME_DIR" "$XDG_STATE_HOME" "$HOME"

cli_smoke() {
  echo "== CLI smoke =="
  "$BIN" --version
  "$BIN" --help > /dev/null
  workdir="$SANDBOX/project"
  mkdir -p "$workdir"
  ( cd "$workdir" && "$BIN" init --path . )
  ( cd "$workdir" && "$BIN" validate --path . )
  echo "   init + validate OK in sandbox project"
}

# The TUI would start a daemon itself, detached and with a pid this script never
# learns. So start it here first, and the TUI attaches to it.
start_daemon() {
  "$BIN" daemon serve </dev/null >"$SANDBOX/daemon.out" 2>&1 &
  DAEMON_PID=$!
  for _ in $(seq 150); do
    daemon_running || break
    [[ ! -S "$DOT_AGENT_DECK_ATTACH_SOCKET" ]] || return 0
    sleep 0.2
  done
  echo "the sandbox daemon did not open its socket within 30s, or exited" >&2
  tail -n 20 "$SANDBOX/daemon.out" "$DOT_AGENT_DECK_LOG" >&2 2>/dev/null || true
  return 1
}

tui_smoke() {
  echo "== TUI smoke =="
  start_daemon
  # The server starts with this command, so the TUI inherits the exports above.
  # 120×40 is wide enough for the default 3-column dashboard layout.
  sandbox_tmux new-session -d -s "$SESSION" -x 120 -y 40 "$BIN"
  TUI_PID="$(sandbox_tmux list-panes -t "$SESSION" -F '#{pane_pid}' 2>/dev/null || true)"

  # Wait up to 8 s for the dashboard to render. The marker is the
  # bottom-row quit button, which only appears once the TUI has drawn.
  # It used to be the old status-bar legend's "Ctrl+c: quit"; the
  # persistent button bar replaced that text with "[Quit Ctrl+C]", so
  # the probe matched nothing and every run reported a false
  # "did not render within 8s" while the dashboard was in fact up.
  for i in 1 2 3 4 5 6 7 8; do
    if sandbox_tmux capture-pane -t "$SESSION" -p 2>/dev/null | grep -q "\[Quit Ctrl+C\]"; then
      break
    fi
    sleep 1
  done

  if ! sandbox_tmux capture-pane -t "$SESSION" -p 2>/dev/null | grep -q "\[Quit Ctrl+C\]"; then
    echo "TUI did not render within 8s" >&2
    sandbox_tmux capture-pane -t "$SESSION" -p >&2 || true
    return 1
  fi

  # `mktemp` creates the file, so nobody can place a link at its path first.
  [[ -n "$SCREENSHOT" ]] || SCREENSHOT="$(mktemp -t dad-screenshot-XXXXXXXX)"
  sandbox_tmux capture-pane -t "$SESSION" -p > "$SCREENSHOT"
  echo "   screenshot saved to $SCREENSHOT"

  # Quit: Ctrl+C opens the Detach/Stop/Cancel dialog with Detach selected, and
  # Enter confirms it. Detach leaves the daemon running; stop_daemon ends it.
  # Two send-keys calls because the binary reads the dialog state synchronously
  # between key events.
  sandbox_tmux send-keys -t "$SESSION" C-c
  sleep 0.5
  sandbox_tmux send-keys -t "$SESSION" Enter

  for i in 1 2 3 4 5 6 7 8; do
    if ! sandbox_tmux has-session -t "$SESSION" 2>/dev/null; then
      echo "   TUI exited cleanly"
      if ! stop_daemon; then
        echo "the sandbox daemon did not stop within 10s of SIGTERM" >&2
        return 1
      fi
      echo "   sandbox daemon stopped"
      return 0
    fi
    sleep 1
  done

  echo "TUI did not exit after Ctrl+C + Enter" >&2
  sandbox_tmux capture-pane -t "$SESSION" -p >&2 || true
  return 1
}

cmd="${1:-all}"
case "$cmd" in
  cli) cli_smoke ;;
  tui) tui_smoke ;;
  all) cli_smoke; tui_smoke ;;
  *) echo "usage: $0 [cli|tui|all]" >&2; exit 1 ;;
esac
[[ -z "$SCREENSHOT" || "$cmd" == cli ]] || echo "screenshot: $SCREENSHOT"
echo "OK"

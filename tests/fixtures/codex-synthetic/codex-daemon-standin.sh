#!/bin/sh
# Issue #2950: a Codex started through a launcher, at its empty input box,
# with its home's app-server daemon beside it. The process tree is the one
# Codex 0.178.0 makes: two direct children of the agent, each leading a
# session of its own, running `<home>/packages/app-server-daemon/releases/
# <version>/bin/codex`, and commands run below the server in sessions of their
# own.
#
# The managed `codex` is a copy of dash, so its executable really is the file
# at that path; `codex app-server …` makes it run the script `app-server` from
# this directory. Each step waits for its `go-<step>` file.
agent=$$
bin="$PWD/home/packages/app-server-daemon/releases/0.0.0-standin/bin"
mkdir -p "$bin"
cp /bin/sh "$bin/codex"
cat >app-server <<'DAEMON'
while kill -0 "$STANDIN_AGENT" 2>/dev/null && [ ! -e "${STANDIN_STOP:-go-daemonstop}" ]; do
    if [ "$1" = "--listen" ] && [ -e go-command ] && [ ! -e command.log ]; then
        : >command.log
        setsid sh -c 'while [ ! -e go-commanddone ] && kill -0 "$STANDIN_AGENT" 2>/dev/null; do sleep 0.1; done' &
    fi
    sleep 0.1
done
DAEMON
STANDIN_AGENT=$agent
export STANDIN_AGENT
setsid "$bin/codex" app-server --listen unix:// --analytics-default-enabled --managed-daemon </dev/null >/dev/null 2>&1 &
setsid "$bin/codex" app-server daemon pid-update-loop </dev/null >/dev/null 2>&1 &
printf 'Ask Codex to do anything\n'
: >booted.log
while :; do
    if [ -e go-forged ] && [ ! -e forged.log ]; then
        : >forged.log
        # The updater's exact command line on another executable.
        STANDIN_STOP=go-forgeddone setsid bash -c 'exec -a "$1" /bin/sh app-server daemon pid-update-loop' \
            forge "$bin/codex" </dev/null >/dev/null 2>&1 &
    fi
    sleep 0.1
done

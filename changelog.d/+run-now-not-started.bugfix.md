## `schedule run-now` says when nothing was started

`dot-agent-deck schedule run-now --name <name>` printed `ran <name>` and exited 0 even when the run was refused. It now prints `not started <name>:` with the reason and exits with an error, and the TUI's Schedules manager shows the same reason when you run a schedule from there. A run refused because the team's instructions could not be written to the project also shows as `refused` in `schedule list` and the Schedules manager.

**Run now** in the TUI's Schedules manager also no longer freezes the TUI until the run has started. The status line says `Starting schedule '<name>'…`, you can keep working, and the result follows.

See [Scheduled Tasks](https://deck.devopstoolkit.ai/docs/scheduled-tasks.md).

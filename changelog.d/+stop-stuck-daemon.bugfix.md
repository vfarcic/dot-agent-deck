## Say how to stop a daemon that does not answer

When a daemon is stuck, `dot-agent-deck daemon stop`, the TUI and the desktop app now say how to end it: `dot-agent-deck daemon stop --force` prints the command that does, such as `kill 1234`, and you run that command on the daemon's computer. Before, they said that `--force` itself stops it, and so did the documentation, but `--force` stops nothing when the daemon does not answer. The TUI and the desktop app show this in the **Stop refused** dialog, where you can read all of it; the TUI used to cut it off at the end of its status line.

See [Interrupted Work](https://deck.devopstoolkit.ai/docs/interrupted-work.md).

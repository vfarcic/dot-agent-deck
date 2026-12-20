## Say how to stop a daemon that does not answer

When a daemon is stuck, `dot-agent-deck daemon stop`, the TUI and the desktop app now say how to end it: `dot-agent-deck daemon stop --force` prints the command that does, such as `kill 1234`, and you run that command. Before, they said that `--force` itself stops it, and so did the documentation, but `--force` stops nothing when the daemon does not answer.

See [Interrupted Work](https://deck.devopstoolkit.ai/docs/interrupted-work.md).

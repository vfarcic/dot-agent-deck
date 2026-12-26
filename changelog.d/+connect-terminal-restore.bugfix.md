## Your terminal is usable again when a `connect` session breaks

When the connection behind `dot-agent-deck connect` is lost or its `ssh` is killed, your terminal goes back to normal at once: your own screen is back, what you type shows, and mouse movement or switching windows no longer types stray characters such as `[I` and `[O`. The message that `connect` is reconnecting appears on your own screen. The same holds when you press Ctrl-Break in the old Windows console. Before, the terminal was put back only after `connect` had given up on reconnecting, and not completely.

See [Surviving sleep/wake](https://deck.devopstoolkit.ai/docs/remote-environments.md#surviving-sleepwake).

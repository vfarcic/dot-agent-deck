## An agent whose program was missing at a restart can still be restored

When the deck restarted while an agent's program was missing, moved or blocked, Interrupted work afterwards offered only Start over, even once the program was back. You can now restore such an agent in its conversation as soon as its program starts again. Until then the deck says that it could not start the agent's program and that the conversation is kept. **Start over** says the same when the program cannot be started, instead of reporting success.

If you start a second agent with the same command in the same folder as one the deck just brought back, the refusal now says to wait five minutes. The TUI and the desktop app show the reason a start was refused in plain words, without internal codes in front, and the TUI wraps a reason that does not fit the width of your terminal instead of cutting it off.

See [Restore an Agent](https://deck.devopstoolkit.ai/docs/interrupted-work-restore.md).

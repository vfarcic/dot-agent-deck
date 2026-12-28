## Errors of the deck's OpenCode and Pi plugins no longer appear over the agent

An error of the command that brings deck messages to OpenCode and Pi was printed over the agent's own screen, in the TUI and in the desktop app. It is now written to `plugin-errors.log` in the deck's state directory (`~/.local/state/dot-agent-deck/` by default).

See [Troubleshooting agents](https://deck.devopstoolkit.ai/docs/troubleshooting-agents.md#a-card-says-the-deck-integration-is-out-of-date-too-old-or-not-connected).

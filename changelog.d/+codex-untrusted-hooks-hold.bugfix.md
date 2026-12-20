## The card says how to get a message to a Codex that does not trust the deck's hooks

When Codex does not trust the deck's hooks, the deck cannot wake it, and its messages wait. The card now says what to do, in the TUI and in the desktop app: ask the agent to run `dot-agent-deck inbox fetch`, and reinstall the deck integration. Run `dot-agent-deck hooks install --agent codex` and restart Codex, and later messages arrive on their own.

See [Codex events not showing](https://deck.devopstoolkit.ai/docs/troubleshooting-agents.md#codex-events-not-showing).

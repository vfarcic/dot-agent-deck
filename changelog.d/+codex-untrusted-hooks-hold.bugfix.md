## The card says how to get a message to a Codex that does not trust the deck's hooks

When Codex does not trust the deck's hooks, it has to fetch its messages itself, and one it did not fetch waited with no reason shown. The card now says what to do, in the TUI and in the desktop app: ask the agent to run `dot-agent-deck inbox fetch`, and reinstall the deck integration. Run `dot-agent-deck hooks install --agent codex` and restart Codex, and later messages arrive on their own.

See [Codex events not showing](https://deck.devopstoolkit.ai/docs/troubleshooting-agents.md#codex-events-not-showing).

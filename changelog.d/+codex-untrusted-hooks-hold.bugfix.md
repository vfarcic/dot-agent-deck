## The card says how to get a message to a Codex that does not trust the deck's hooks

When Codex does not trust the deck's hooks, the deck cannot wake it, and its messages wait. The card now says what to do, in the TUI and in the desktop app: ask the agent to run `dot-agent-deck inbox fetch`, and reinstall the deck integration (`dot-agent-deck hooks install --agent codex`) so that later messages arrive on their own.

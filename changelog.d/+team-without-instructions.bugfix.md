## The TUI no longer starts a team that cannot get its instructions

When the deck could not write an orchestration's instructions into the project, for example because a file is in the place of its `.dot-agent-deck` folder, the TUI started the team anyway and its orchestrator never learned its role. The TUI now starts nothing and shows `Team not started:` with the reason, as the desktop app does.

See [Orchestration](https://deck.devopstoolkit.ai/docs/orchestration.md).

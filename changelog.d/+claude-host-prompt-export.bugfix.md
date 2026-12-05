## Messages reach Claude Code 2.1.337 agents again after something was typed into their input box

On Linux, once anything had been typed into the input box of a Claude Code 2.1.337 agent, messages for it stopped arriving: the TUI card and the desktop tile said `the deck can't check this agent's input box. Check its pane.` even after the box was cleared, and a delegated worker sat idle until someone sent it a prompt. The deck now checks that version's input box as before, and rings the agent once the box is empty.

See [Orchestration → How the deck checks Claude Code's input box](https://agent-deck.devopstoolkit.ai/docs/orchestration.md#how-the-deck-checks-claude-codes-input-box).

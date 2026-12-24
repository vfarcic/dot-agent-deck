## A restored Codex or Antigravity agent keeps its conversation through the next restart

When the deck brought back a Codex or Antigravity agent and was stopped again before that agent's first prompt, the next start said "The deck does not know which conversation the agent was in" and offered only Start over. The deck now remembers the conversation as soon as it has restored the agent, so the agent comes back in it every time.

If the deck cannot save that conversation, for example because the disk is full, it no longer reports the agent as restored: it stops the agent again, says that the restore could not be recorded, and keeps the agent listed so that you can try again. A restore that did not work names the agent, in the TUI and in the desktop app, instead of an id.

See [Restore an Agent](https://deck.devopstoolkit.ai/docs/interrupted-work-restore.md).

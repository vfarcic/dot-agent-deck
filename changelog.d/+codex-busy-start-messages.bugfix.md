## Codex agents started together on a busy machine get their first message

When several Codex agents started at once on a machine with little CPU to spare, the deck could press Enter before Codex had finished starting, and then delete its own notice, so the agent's first message waited until you typed a prompt. The deck now waits while Codex starts, removes a notice it could not finish, and tries again up to twice when an agent does not take one.

Two cards also say more. On Windows, a Codex that can't take pasted text now shows that a restart usually helps, before an update. After you answer a question an agent asks as it starts, such as whether to trust the folder, the card says when a message is waiting for you to send a prompt; before, on macOS and Windows, it could show nothing.

See [Message delivery](https://deck.devopstoolkit.ai/docs/orchestration-delivery.md).

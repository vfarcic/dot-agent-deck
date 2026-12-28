## Agents on a busy machine get their messages, and no half-typed notice stays behind

When several agents start at once, or the deck brings many back after a restart, an agent can take seconds to show what the deck types into it. The deck now waits for it, then submits the message. Before, it gave up after a second and a half, which could leave part of its notice in the agent's input box: the card said the deck's notice may be in the agent's input, and a Codex agent never got its first task or the next one. If Codex never shows the whole notice, the deck now deletes what it typed. If you type into the pane while the deck waits, your keys still go in within about three seconds.

See [Message delivery](https://deck.devopstoolkit.ai/docs/orchestration-delivery.md).

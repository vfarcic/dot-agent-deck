## Claude Code 2.1.356 takes messages again

In a narrow pane, a worker on Claude Code 2.1.356 could be left without its message: when the deck's notice named a long path, Claude Code wrapped it in a way the deck did not recognise, so the deck did not press Enter. The deck now reads the wrapped notice and submits it.

Not only in narrow panes, a message could also be held back once the conversation filled the screen: when a hook's notice ended right above Claude Code's `/buddy` hint, the deck took the empty input box for one that was not ready. It now recognises that screen and delivers the message.

See [Message delivery](https://deck.devopstoolkit.ai/docs/orchestration-delivery.md).

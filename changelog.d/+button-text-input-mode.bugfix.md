## A button on the page an agent composes no longer types into a shell that took over from the agent

When you press a button in an agent's [Brief](https://deck.devopstoolkit.ai/docs/brief.md) and DOT Deck types it into the agent's pane, it now checks right before typing, and again right before it presses Enter, that the agent is still the one reading your keys. If the agent has ended and a shell is back in the pane, nothing is typed; if that happens after the text was typed, the text stays where it is and Enter is not pressed, so the shell does not run it.

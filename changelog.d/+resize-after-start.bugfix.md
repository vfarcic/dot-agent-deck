## A message reaches an agent whose pane was resized just after it started

DOT Deck could hold every message for an agent, in the TUI and in the desktop app, when its pane changed size in the moment after the agent started, for example when a client attached to an agent the deck had started on its own. The message stayed queued, and the deck did not type it into the agent's input box. The deck now delivers it.

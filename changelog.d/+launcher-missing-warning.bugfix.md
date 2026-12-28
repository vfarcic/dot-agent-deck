## A card says when its agent will not come back because the deck's launcher is missing

DOT Deck starts agents through a small launcher of its own, so that it can bring them back with their conversation after a restart. When that launcher could not be set up or was removed, the card now says so, in the TUI and in the desktop app: `Won't come back after a restart: the deck's launcher could not be set up or was removed; the deck's log says more. Restart the deck to set it up again.` Before, the card said nothing, or said that the agent had been started outside the launcher.

The forecast before a restart now says `will not come back. It was not started through the deck's launcher.`, which is true in both cases.

See [Restore an Agent](https://deck.devopstoolkit.ai/docs/interrupted-work-restore.md#warned-while-it-runs).

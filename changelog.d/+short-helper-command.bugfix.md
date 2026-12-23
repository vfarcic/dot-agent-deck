## A finished helper process no longer shows as a running command

An agent such as Codex starts small helper programs of its own that end within milliseconds. When the deck looked at just the wrong moment, it counted one that had already ended as a running command, so an idle card could show **Working** for about half a second. The deck now leaves out a program that has already ended.

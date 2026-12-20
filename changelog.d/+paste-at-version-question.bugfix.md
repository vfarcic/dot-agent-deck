## A paste no longer answers the question about a daemon of another version

When the TUI starts and the running daemon is another version, it asks whether to restart the daemon, and one key answers. Text pasted at that moment was read as keys, so a paste that began with `s` restarted the daemon and any other paste declined. A paste is now ignored and the question stays until you press a key.

## Test connection no longer calls a busy daemon a different version

In the desktop app, when a daemon turned the app away, for example because it was busy, **Test connection** in Settings → Daemons could say the daemon was a different version that cannot work with the app, and suggest an upgrade that would not help. It now says the daemon turned the app away, as the Dashboard's connection message and `dot-agent-deck remote test` already did: try again in a moment, and restart that daemon if it keeps happening.

See [Remote Environments](https://agent-deck.devopstoolkit.ai/docs/remote-environments.md).

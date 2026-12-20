## Testing a remote says when its daemon is stuck

`dot-agent-deck remote test` and the desktop app's **Test connection** now tell a daemon that is running but stuck from one that is not running. When the daemon takes the connection and does not answer within 15 seconds, both say so and tell you to restart it. Before, they said nothing was listening there, or that no daemon answered, and told you to start one.

How to end a stuck daemon is in [Remote Environments](https://deck.devopstoolkit.ai/docs/remote-environments.md) and [Daemons in the desktop app](https://deck.devopstoolkit.ai/docs/desktop/daemons.md).

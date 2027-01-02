## Testing a remote deck no longer blames the remote machine too early

`dot-agent-deck remote test` could say that nothing is listening on the remote machine while its daemon was running, when `ssh` needed a moment longer to open the connection. It now waits until the connection is open. In the desktop app, **Test connection** and the connection to a remote deck wait in the same way.

See [Test a remote](https://deck.devopstoolkit.ai/docs/remote-environments.md#test-a-remote).

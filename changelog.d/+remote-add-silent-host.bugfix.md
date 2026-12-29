## `remote add` gives up on a host that does not answer

`dot-agent-deck remote add` now stops by itself when the host accepts the connection and never answers as an ssh server, for example when you give it the wrong port. After about 10 seconds it says the connection timed out and adds nothing. Before, it waited until you pressed `Ctrl+C`.

`dot-agent-deck remote test` also gives ssh 10 seconds to connect. Both commands use that limit even when your ssh configuration sets another `ConnectTimeout`.

See [Remote Environments](https://deck.devopstoolkit.ai/docs/remote-environments.md).

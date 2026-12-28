## A broken deck on a remote is no longer reported as an unreachable host

When ssh reaches the host and the deck installed there does not run, for example because it was built for another platform, `dot-agent-deck connect` now says that at once, with the host's own error and the command that reinstalls the deck. Before, it said the host could not be reached and tried 5 times. `dot-agent-deck remote doctor` likewise shows `HostReachable` as `PASS` and `RemoteBinary` as `FAIL`, instead of blaming the connection.

See [Failure modes](https://deck.devopstoolkit.ai/docs/remote-environments.md#failure-modes).

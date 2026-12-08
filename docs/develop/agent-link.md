# The agent link: how the daemon runs an agent in Substrate

PRD #2662 M2 runs a deck agent in an [Agent Substrate](https://github.com/agent-substrate/substrate) actor while the daemon stays on the deck's machine. This page is for contributors: what runs where, the wire between the two halves, the actor's life, and what was measured on the pinned Substrate (v1.0.1). The user-facing page is [`docs/substrate.md`](../substrate.md).

## What runs where

- **In the actor:** the deck's own binary, as `dot-agent-deck agent-host` (a hidden subcommand, `src/agent_host/`). It runs as root, owns the agent's PTY, and runs the agent as uid 1000 through `setpriv`. It keeps the agent's output in a bounded log and relays the agent's hooks from a socket in the actor (`/run/dot-agent-deck/hook.sock`, the agent's own, mode 0600, accepting only the agent's uid). The hook client's peer check (`refuse_foreign_peer` in `src/platform/ipc/unix.rs`) lets a root listener through for this: without that, every hook the agent sends is refused on the client side and the card reads "No agent" while the agent works.
- **On the deck's machine:** the daemon, which holds the pane as a `RemoteLaunch` (`src/agent_link/remote_pty.rs`) instead of a local PTY. Everything above the PTY (the pane, its status, the clients) is the same code as for a local agent.
- **Between them:** one WebSocket per connection, through Substrate's router (`src/substrate/actors.rs`'s `SubstrateTransport`), or a loopback TCP port for the e2e direct host (`src/agent_link/direct.rs`, `e2e` builds only).

## The wire (`src/agent_link/frame.rs`, `log.rs`, `session.rs`)

Each frame is one binary WebSocket message, `[type u8][flags u8][body]`. The daemon sends `ATTACH` first and the host answers `HELLO`, which carries a random `boot_id`: a different one on a reconnect means the host restarted and the agent with it, which ends the pane rather than pretending it continued. `START`, `IN`, `SIGNAL` and `RESIZE` go to the host; `OUT`, `EVENT` (a hook) and `PROCS` come back. Output and input are sequenced and acknowledged (`ACK`), so a reconnect resumes where the last one stopped: nothing typed is applied twice and nothing printed is lost while the log holds it.

The session (`LinkSession` in `remote_pty.rs`) reconnects with backoff from 100 ms to 5 s, each attempt bounded by 10 s. Before its first dial it runs the transport's `prepare` step once, outside that bound; for Substrate that step creates the actor, which can take minutes on a template's first use. A failure in `prepare`, or a refusal no retry can cure (an incompatible link version, a restarted host), ends the session for good: the pane gets the reason as its last line and exits. A generation started after that ends at once with the same reason.

The link state (`starting`, `connected`, `reconnecting`, `failed`) is what both clients show as the pane's badge; `AgentRecord.placement` carries it, and `BroadcastMsg::Placement` announces each change.

## The actor's life (`src/substrate/actors.rs`)

1. **The template.** One per image digest and size, named `dad-<first 12 of the digest>-c<millicores>-m<MiB>-s<6 hex of a hash of the rest of its spec>`, created on first use when `GetActorTemplate` says NotFound, and never changed: the name holds everything it carries, so a build that changes the spec (a capability, the probe) gets a new template rather than the old one. Its container runs `agent-host --listen tcp:0.0.0.0:80 --state /deck/.host --agent-uid 1000`, with a durable `/deck` volume, the egress trust bundles at `/run/ate/egress-trust-bundle`, `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `SETUID` and `SETGID` added, a `GET /readyz :80` wakeup probe and memory snapshots.
2. **The actor.** `p<pane id>-<8 hex>`, created from the template, given its egress policy (below), resumed, and polled until `RUNNING` (up to 5 minutes; a crash is reported with Substrate's reason).
3. **The dial.** TLS to the router with the deck's router identity, then `CONNECT <actor>:80` with `Ate-Target-Actor: <atespace>/<actor>`. The identity is requested once and reused for 6 hours, and requested again on a TLS refusal. The control API token is minted per call (it lasts an hour) unless `token_file` is set.
4. **The end.** The session ends when the registry drops the pane's child (`RemoteChild`'s `Drop`), after a close or a shutdown has stopped it; a launch has one child, since a respawn provisions a new launch. The other handles do not hold it open: an attached client keeps the pane's writer for as long as it stays attached, and an actor that waited for it stayed Running after its agent was stopped (the first green-up-to-the-stop run of `substrate/kind/001`). The session's thread then deletes the actor, bounded by 15 seconds. `shutdown_all_graceful` waits for these deletes (`remote_pty::wait_for_cleanups`), but only until the deadline its SIGTERM and reap phases already promise a stop client (`grace + FORCE_REAP_DEADLINE`), so `daemon stop`'s window is unchanged; a delete still in flight then is cut off when the daemon exits. A failed or unfinished delete is logged with the `kubectl ate delete actor` command to run, and a daemon that is killed deletes nothing.

The agent's working directory is the actor's `/deck/work`; the form's directory is a label only in M2.

## The agent's key

Only Claude Code gets a key, and only when the setting `anthropic_key_secret` names a Kubernetes Secret (`namespace/secret/key`). The daemon writes an egress policy for the actor with one `https` rule for `api.anthropic.com` that replaces the `x-api-key` header with `ate-secret://k8s.io/default/<namespace>/<secret>/<key>`, and puts a placeholder `ANTHROPIC_API_KEY` (`sk-ant-dad-placeholder-…`, not a secret) in the agent's environment. The gateway swaps the placeholder for the real key on the way out, so the key never enters the actor. The Secret's namespace must be granted to the atespace in the credential provider's namespace policy (`ate-system/k8s-credential-provider-namespace-policy`); `scripts/substrate-kind.sh secret` does that on the KinD cluster.

## The agent's home (`src/agent_host/home.rs`)

Before the first start the host seeds the agent's home (`/deck/home`) for Claude Code: the deck's hooks in `~/.claude/settings.json` (naming the image's `/usr/local/bin/dot-agent-deck`), and in `~/.claude.json` the onboarding done, `/deck/work` trusted and the placeholder key approved (its last 20 characters). It merges into what is there and is idempotent. Other agents get nothing yet (PRD #2662 M7).

## What was measured on Substrate v1.0.1 (2026-12-08, KinD)

- **`/deck` on a durable volume can be chowned to uid 1000, once the template adds `CHOWN`.** Substrate v1.0.1 gives an actor's container only `AUDIT_WRITE`, `KILL` and `NET_BIND_SERVICE` by default (`cmd/atelet/oci.go`), so root in the actor cannot chown: the first KinD run's host failed with `/run/dot-agent-deck: chown to 1000: Operation not permitted`, never answered its wakeup probe, and the template's golden actor went to ERROR. The template therefore adds `CHOWN`, `DAC_OVERRIDE` and `FOWNER` (seeding the agent's home writes and chowns files under it) next to `SETUID`/`SETGID` for `setpriv`; all five are on Substrate's allow-list (`internal/resources/validate.go`). Open item 1 of the M2 design is settled this way; the fallback of running the agent as root was not needed.
- **`workerSelector` is not required.** v1.0.1's scheduler treats a template without one as matching every worker (`schedulingConstraints` in Substrate's `cmd/ateapi/internal/controlapi/workflow_resume.go`), so the deck sets none and the KinD WorkerPool is found without a label match. Open item 3.
- **`DeleteActor` takes the actor's egress policy with it.** The policy's row references the actor's with `ON DELETE CASCADE` (`actor_egress_policies` in Substrate's initial migration), so the deck deletes only the actor. Open item 4.

## Testing it

- Lane 1, no cluster: `substrate/host/*`, `substrate/pane/001` and `substrate/stream/001` run the same link against the e2e direct host (`DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT`).
- KinD, no credential: `substrate/kind/001` (`tests/e2e_substrate_kind.rs`) starts a shell agent in a real actor from the deck's image, through the router, and checks that stopping it deletes the actor. It prints `SKIP:` without the cluster or the image ([`substrate-kind.md`](substrate-kind.md)).
- Lane 2: `substrate/live/001` (`tests/e2e_substrate_live.rs`) runs Claude Code on Haiku in an actor through the TUI; it needs the KinD cluster, the image and `ANTHROPIC_API_KEY`, which it puts into the cluster's Secret for the run and deletes afterwards.

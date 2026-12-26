# Remote endpoint discovery over ssh

Issue [#1174](https://github.com/vfarcic/dot-agent-deck/issues/1174). This page is the threat model for the step that decides **which socket on a remote host the desktop forwards**: what the checks establish, and — stated before anything else so nobody cites the mechanism as more than it is — what they do **not**. The code is [`remote_tunnel::REMOTE_SOCKET_PROBE`](../../src/remote_tunnel.rs) and `run_daemon_endpoint_cli` in [`src/main.rs`](../../src/main.rs), whose doc comments carry the same argument next to the code.

## What it is not

**It does not authenticate the listener, and no forwarded endpoint is self-describing.** The desktop opens the remote path with `ssh -L`, which terminates the connection locally: any peer credential readable at the near end describes the local `ssh` client, never whatever is listening on the far host. So the local check that runs on connecting to a forwarded socket — the peer-uid comparison in `platform::ipc`'s Unix connect path — passes *by construction*, correctly and uninformatively: the peer it reads is our own `ssh`, running under our own uid.

Be precise about what the local defences are, because each is easy to describe as more than it is (PR #1191 review, P2). Two of them bear on this, and neither looks past the near end:

- **`verify_endpoint_trusted`'s `lstat` of the endpoint inode** — not a symlink, a socket, owned by this uid, mode exactly `0o600` — runs before a connect on **local** endpoints: `daemon_attach`'s lazy-spawn path, and the desktop's `establish`, which calls it under `endpoint.as_local()`. It is not run against the forwarded socket, which `remote_tunnel` keeps out of the `LocalEndpoint` type: a `0o600` inode we own says only that our own `ssh` created it.
- **A peer-uid check after connect**, added by [#1121](https://github.com/vfarcic/dot-agent-deck/issues/1121) round two (PR #1179). `refuse_foreign_peer` runs inside each of the three Unix connect entry points (`IpcStream::connect`, `IpcClient::connect`, `IpcClient::connect_timeout`), reads the peer's uid from the kernel's record of the connection (`platform::peercred::peer_uid_raw`: `SO_PEERCRED` on Linux, `getpeereid` elsewhere), and refuses a listener running as another uid other than root. That closes the window between the `lstat` and the connect, in which a name freed by a daemon unlinking its socket could be bound by another user. It narrows the local defence; it does not reach the far host, because over `ssh -L` the peer is the local `ssh` client.

So "checked by peer uid after connect" now describes code in this tree, but for a forwarded endpoint the uid it checks is ours by construction, and the conclusion below is unchanged.

What the far side can establish is therefore the whole of the boundary, and it stops short of identity. A completed attach-protocol `Hello` proves something is listening and speaks this wire. It does not prove that something is the deck's daemon. An attacker **already running as the remote login user** can bind a `0o600` socket of their own at the resolved path, answer the handshake, and replace the binary the resolver itself runs from. Against that actor nothing here adds a refusal.

Nothing available on a DAC-only POSIX host closes it either, which is why the obvious fix is not simply pending. That argument is in [What in-band authentication would and would not buy](#what-in-band-authentication-would-and-would-not-buy) below, and [#1189](https://github.com/vfarcic/dot-agent-deck/issues/1189) records the decision to accept it (2026-10-28).

The same shape is recorded for a sibling boundary in [hook-socket provenance](hook-provenance.md), and for the same structural reason: a secret the legitimate party must be able to read is readable by anyone running as that party.

## Why discovery exists at all

A remote attach socket path cannot be derived from this end. OpenSSH expands neither `~` nor an environment variable on the remote side of `-L`, and the far host's `XDG_RUNTIME_DIR` and uid are not knowable locally. So the path has to be *asked for*, over the ssh round trip the desktop is making anyway, and then stored on the endpoint row so the next connection needs no probe. `RemoteSocketPath` exists because that value is stored rather than computed.

## The problem it does address

Discovery used to be a shell snippet alone — `REMOTE_SOCKET_PROBE`, a restatement of `platform::paths::attach_socket_path`'s rules in `sh`, selecting a candidate with filesystem tests and printing it. Two consequences followed from *what a filesystem test can express*, rather than from any bug in the snippet:

- **Nothing connected.** `-S` answers about an inode, and a socket inode outlives the process that bound it. A stale entry left by a `SIGKILL`ed daemon was selected exactly as a live one was, the forward came up against nothing, and a running remote deck read to the user as unavailable.
- **The mode was never checked, and cannot portably be.** `test` has no mode predicate. The issue's worst case is a listener at `0666`, and every clause the snippet can carry passes it.

Above those sat a maintenance property worth naming separately: the rule had **two implementations**, this program's and a shell restatement of it, under a doc-comment obligation to keep them in step that nothing enforced. The two drifting shows up as a discovered path that never forwards.

Issue [#1121](https://github.com/vfarcic/dot-agent-deck/issues/1121) is a neighbour, not a duplicate. Its fix (PR #1179) moved the temp-dir fallback into an owner-only per-uid directory, added `-S` / `! -h` / `-O` clauses to the temp-dir arm's two candidates, and added the connect-time peer-uid check described above, all aimed at a **foreign-uid** actor. None of it was offered as authentication, and it addresses neither bullet above.

## The mechanism

The snippet's first rung runs the far host's own binary:

```sh
for dad_cmd in "${HOME:-}/.local/bin/dot-agent-deck" "$(command -v dot-agent-deck 2>/dev/null)" \
    /opt/homebrew/bin/dot-agent-deck /usr/local/bin/dot-agent-deck \
    /home/linuxbrew/.linuxbrew/bin/dot-agent-deck; do
  [ -n "$dad_cmd" ] && [ -x "$dad_cmd" ] || continue
  dad_answer=$("$dad_cmd" daemon endpoint 2>/dev/null); dad_rc=$?
  if [ "$dad_rc" = 0 ] && [ -n "$dad_answer" ]; then printf '%s\n' "$dad_answer"; exit 0; fi
  if [ "$dad_rc" = 1 ]; then exit 0; fi   # a trust refusal binds
done
# …the filesystem rungs, unchanged, as the fallback
```

`dot-agent-deck daemon endpoint` prints a path only when three things hold, and prints nothing at all otherwise:

| check | what it establishes | what it does not |
| --- | --- | --- |
| the path comes from `endpoint_resolve::served_attach_endpoint()` | it is the path this build's daemon binds: `attach_socket_path()`'s resolution, or, on the temp-dir fallback arm when nothing answers there, a relocated endpoint that does ([#1173](https://github.com/vfarcic/dot-agent-deck/issues/1173)) — this build's own code, not a shell restatement of it | nothing about what is there |
| `verify_endpoint_trusted` | not a symlink, is a socket, owned by this uid, mode exactly `0o600` | that the owner is the daemon rather than another process of the same user |
| a bounded `Hello` round trip | a live listener exists and speaks the attach protocol | that the listener is the deck's daemon |

The third row is the only clause in the whole snippet that observes a **process**. The second is the only place a mode is checked at all.

The command is read-only in both directions: it never lazy-spawns a daemon (a missing one is the answer, not a reason to start one) and never unlinks the inode it refused (that is the daemon's own recovery).

### The exit codes, and why a refusal has to bind

The first draft of this change made every failure fall through to the rungs below. A review found what that costs (PR [#1191](https://github.com/vfarcic/dot-agent-deck/pull/1191), P1) and it is worth stating bluntly: **a check whose refusal is overridden by the next rung is not a check.** The resolver would reject a `0666` listener, the rung below would print that same path unchecked, and `discover_socket` would forward it with `ssh -L`. So the codes are split:

| code | meaning | the probe |
| --- | --- | --- |
| `0` | a trusted, live endpoint; the path is on stdout | prints it and stops |
| `1` | something **is** at the path and it failed a trust check | **stops, with no path at all** |
| `3` | nothing was learned — no inode, nothing answering, a timed-out handshake | falls through to the next candidate, then to the rungs |
| `2`, `126`, `127`, … | this host could not run the command (clap; a shell) | falls through |

A `1` ends the snippet at exit 0 with empty stdout, which `discover_socket` turns into `NoRemoteSocket` — "this run could not learn a path" — rather than a transport error, because it special-cases an empty captured stderr.

Keeping `3` separate from `1` is not fastidiousness. It is what stops a **dead first candidate hiding a live second one** once there is more than one candidate to try, and what leaves a version-skewed daemon to be classified by the desktop (`HandshakeRefused`, `ProtocolRefused`) instead of being reported as a missing socket.

### What this actually buys today, stated narrowly

Two of the three gains are immediate and one is latent, and an earlier draft of this page claimed all three:

- **An untrusted endpoint is no longer forwarded.** Immediate, and now binding.
- **One implementation of the rule instead of two.** Immediate.
- **A stale inode is detected** — but a dead endpoint exits `3`, so the snippet falls through and the rungs below still name the path. The user still gets `DeckNotAnswering`, exactly as before. The detection pays off when the resolver has a *second* candidate to move on to. #1121 did not bring one — `served_attach_endpoint` reads no legacy spelling — and the relocated endpoints [#1173](https://github.com/vfarcic/dot-agent-deck/issues/1173) added are consulted only when the per-uid directory is not an owner-only directory of ours: a squatted directory, not a dead daemon's leftover inode in our own one. Calling this an availability fix today would be an over-claim.

### Why it costs nothing on the wire

The round trip is an existing `AttachRequest::Hello`, issued through `DaemonClient::capabilities`. So this puts nothing new on the wire and owes no `PROTOCOL_VERSION` bump — the same reasoning `daemon status` records under issue [#459](https://github.com/vfarcic/dot-agent-deck/issues/459). An older daemon answers a newer CLI's `Hello` exactly as it always did.

### Why the shell fallback stays

It is the compatibility path, and it is the common one during any rollout. A remote host whose binary predates the subcommand exits non-zero — clap reports an unrecognised subcommand — and one with no deck installed fails `[ -x ]`. Either way the `continue` drops through to the filesystem rungs, so discovery against those hosts is exactly what it was, and no host has to be upgraded before a desktop can be.

That also bounds the fix honestly: **against a host running an older build, none of the three checks above applies.** The gain is not retroactive.

### Three portability details that were measured, not assumed

The snippet is executed as a program under every `sh` the machine has by `remote_tunnel::tunnel_tests`' `the_probe_*` tests; a string assertion over the constant would pass over a syntax error or an inverted test alike. The cases below were measured under `dash` (this repo's `/bin/sh`), `bash` and `busybox sh`, which agree on all of them.

- **`[ -x "$dad_cmd" ]`, not `command -v "$dad_cmd"`, for the absolute candidate.** `command -v` on an *absolute* path answers about existence rather than executability in `dash` and `busybox sh`: `command -v /etc/hostname` exits 0 in both, and 1 in `bash`. It remains the right tool for the `PATH` candidate, where the lookup does test executability.

  **This is a clarity choice and not a defence**, which matters because the stronger claim is false and was checked: writing it with `command -v` produces the same answer in every case tested, because a non-executable file then fails to exec at rc `126` and `|| continue` catches that. The mutation was run and no test distinguishes the two spellings.

- **Every install location, in that order.** `~/.local/bin` is where this repo's own installer writes, and is often absent from the `PATH` of a non-interactive `ssh` command; a host whose deck came from a package manager has only the `PATH` one; and Homebrew's `bin` under each of `remote::HOMEBREW_PREFIXES` comes last, because that `PATH` usually lacks it too ([#1372](https://github.com/vfarcic/dot-agent-deck/issues/1372); `the_probe_names_every_homebrew_prefix` keeps the two lists in step). Trying each in turn means an older build at `~/.local/bin` does not hide a newer one on `PATH`.

- **`2>/dev/null` on the invocation, for one narrow reason.** An older build's clap diagnostic would otherwise land in the probe's captured stderr, and `endpoint_test::discover_socket` reads that stream on its failure path to choose between two *states*: it reports `NoRemoteSocket` — "this run could not learn a path" — only when the captured stderr is empty, and `TransportFailed` otherwise. A diagnostic we expect and have already handled would downgrade an honest answer into a transport error the user cannot act on. Note how narrow that is: on the ordinary older-build path the snippet exits 0 with a path from the rungs below that parses, `discover_socket` returns before it reaches the classification, and the captured stderr is not read.

## What in-band authentication would and would not buy

This is the second fix #1174 offered, and the only one that would make a forwarded endpoint self-describing. It was not taken, for a reason about the threat model rather than about size — recorded here so it does not have to be re-derived. [#1189](https://github.com/vfarcic/dot-agent-deck/issues/1189) accepted the residue on 2026-10-28; reopen it if a secret the login user cannot read becomes available.

**The wire is not the obstacle.** Two rungs of CLAUDE.md rule 18's graded path both avoid a `PROTOCOL_VERSION` bump: additive optional fields on `Hello` (the protocol's own written policy in `src/daemon_protocol.rs`), or a new `AttachRequest` variant gated on a capability every sender withholds until the daemon advertises it, with the check in the client library. Either is cheap.

**The credential is the obstacle.** Whatever secret the desktop verifies against, it has exactly one channel to the far host: the ssh session it is already using, authenticated as the login user. So the secret would be fetched by reading a file on the remote host owned by that user at mode `0600` — and the attacker this exercise is about is running *as* that user, so they read it too and answer correctly. The foreign-uid attacker was already excluded by the filesystem checks. The set of attackers in-band authentication would newly exclude is, on a DAC-only host, approximately empty.

**The one variant that adds something** is trust-on-first-use pinning, on the `known_hosts` model: record the remote daemon's identity on first connect and refuse a changed one. It genuinely detects a *later* substitution. It also (a) pins against a key the same-uid attacker can copy, so it catches an attacker who generates a fresh identity and not one who steals the daemon's, (b) must survive restart, upgrade and re-install or it produces false alarms that train the user to click through, and (c) needs an identity-changed UI this app is on record as unable to present usefully — it is why `UserKnownHostsFile` and `KnownHostsCommand` are deliberately left to the user's own ssh config.

What would actually bind against a same-uid attacker is a secret that uid cannot read: a hardware token, or a kernel keyring with per-process policy. Neither is available here, and agent forwarding is deliberately disabled — `ForwardAgent=no` is forced on both hops.

## What stays open

- **Same-uid impersonation on the remote host**, as above, accepted rather than pending ([#1189](https://github.com/vfarcic/dot-agent-deck/issues/1189)).
- **Hosts running an older build**, which fall through to the filesystem rungs and gain none of the three checks.
- **The `DOT_AGENT_DECK_ATTACH_SOCKET` and `XDG_RUNTIME_DIR` fallback rungs are still printed with no test at all** when the resolver is unavailable. That is unchanged behaviour, not a new gap, and it is bounded by the same "older build" case above.
- **The resolver has a second candidate in one case**: on the temp-dir fallback arm, when nothing answers at the per-uid path and that directory is not an owner-only directory of ours, it reports an answering relocated endpoint instead (#1173). It does not itself try a legacy spelling, so for a dead daemon's inode in the user's own per-uid directory the stale-inode detection above stays latent.
- **The residuals `remote_tunnel::forced_options` already records** are untouched by any of this and are a different boundary: the user's own ssh config decides which host keys count as trusted (`KnownHostsCommand`, `UserKnownHostsFile`), and their `LocalForward` / `RemoteForward` / `DynamicForward` are inherited for the tunnel's whole life because `ClearAllForwardings` would clear our own `-L`.

# The desktop app: remote daemons

Read this before you change how the app stores, reaches, trusts or tests a daemon on another machine. "Deck" in the code and in this page means one daemon the app can observe. What a refused or old daemon shows is in [desktop-gui-connection.md](desktop-gui-connection.md), and watching several at once is in [desktop-gui-fleet.md](desktop-gui-fleet.md).

## The kind is in the type

`Endpoint` in [`src/daemon_client.rs`](../../src/daemon_client.rs) is `Local(LocalEndpoint)` or `Remote(RemoteEndpoint)`. Stopping by peer pid, removing a stale socket and starting a daemon act on a local process or inode, and against a remote deck they would act on the wrong thing and report success: over a tunnel, the peer pid is the local `ssh` client. They therefore take a `LocalEndpoint`, and `Endpoint::as_local()` gives none for a remote deck. Keep a new local-only operation behind that type instead of an `if`.

`Endpoint::connect_address()` errors for a remote deck on purpose. Its address is a socket that a tunnel forwards, or [there is none](#a-deck-with-windows-at-either-end), so ask `EndpointTunnels` for a lease and the lease for a client. Do not wrap a forwarded socket in `LocalEndpoint`, which would hand it back to the operations above.

## Trust is a property of the deck's kind

| Deck | What the app trusts |
|---|---|
| Local | `verify_endpoint_trusted` (`src/platform/fsperm/unix.rs`), before the first connect: the path itself is a socket and not a symlink, this user owns it, and its mode is exactly `0600`. |
| Remote | `ssh`'s host-key and user authentication. |

**Do not run the local check on a forwarded socket.** The local `ssh` client created it, so a pass would prove only that the `ssh` process is ours, and nothing about the far end. `establish()` in `daemon_bridge.rs` gates the check on `as_local()` for that reason.

**That gate substitutes one kind of trust for another, and nothing on screen says so.** Under **All daemons**, local and remote sections look alike and passed different checks, so reason about trust for each section and not for the screen.

For a remote deck:

- **The host-key check is forced on** (`StrictHostKeyChecking=yes`, on both hops). Without that, a `StrictHostKeyChecking no` in the user's config would leave a long-lived channel that the app presents as trusted with no check at all.
- **What the check is anchored to is not forced.** `KnownHostsCommand`, `UserKnownHostsFile` and `GlobalKnownHostsFile` come from the user's config, because fleets distribute host keys through them. A `KnownHostsCommand` that repeats whatever key the server presents satisfies the forced check, so **Test connection** shows which source is in use.
- **The app does not accept a new key for the user**, neither with `accept-new` nor with `no`. It cannot show a fingerprint, so the remedy it gives is to run `ssh <target>` once in a terminal.
- **A tunnelled deck's forwarded socket has its mode forced** to `0600`, and it lies in a `0700` directory the app creates.

## Where the decks are stored

Remote decks live in `remotes.toml`, the CLI's registry (`~/.config/dot-agent-deck/remotes.toml`, or `DOT_AGENT_DECK_REMOTES`), and both clients edit it through `src/deck_list.rs`. `desktop.toml` keeps only the selection, under `[endpoints]`. [remote-environments-internals.md](remote-environments-internals.md#the-shared-deck-list-issue-1350-and-homebrew-installs-issue-1372) has the shared list, and [remote-environments.md](../remote-environments.md#one-list-of-remotes-for-both-clients) what a user sees. What matters on the desktop's side:

- **The local deck is not a row.** It needs no configuration, and `selection = "local"` names it, so a fresh install works with no `[endpoints]` section.
- `desktop/src-tauri/src/decks.rs` converts between a registry entry and `RemoteEndpointSettings`, the row the webview sees. An entry without an `id` gets a derived one when it is read. An entry with a field that fails validation is skipped and logged.
- **A save applies differences.** `settings::save_at` compares the webview's `base` with its edited document, and updates or removes a row only if that row still has the address the edit was made against. Otherwise it writes nothing and reports a conflict. The deck list is written before `desktop.toml`, and when the second write fails the webview is told what was written and shows the disk.
- `deck_list::edit` holds a lock on `.remotes.toml.lock` across processes, publishes by rename, and keeps unknown keys, comments and a symlinked file.
- `deck_list_watch` polls the file every 2 s (`DECK_LIST_POLL`), so a deck added from a terminal appears. Its module doc says why it polls, and why it publishes nothing while either file cannot be read. Each document the webview receives carries a `revision`, so that an older one that arrives late is dropped.
- `settings::migrate_legacy_decks()` runs once at start and moves rows that older versions kept in `desktop.toml`.
- **Who owns the file is not checked**, nor its mode, its symlink target or the directories above it. The app trusts the user's own config directory. Checking that was considered in issue #2663 and left out.

### The fields

Each field is a validating type in [`src/remote_tunnel.rs`](../../src/remote_tunnel.rs), `remote` or `deck_list`, and each `Deserialize` runs the same check as the constructor, so a hand-edited file cannot get past what the form applies. `String` is not available here: linkage-check's `ALLOWED_FIELD_TYPES` refuses it ([desktop-gui-settings.md](desktop-gui-settings.md#credentials-stay-out)). The bounds are in each type's doc comment. These are the decisions behind them:

| Field | What to know |
|---|---|
| `host` | Outside brackets, `:` and `%` are refused, because `:` would be read as a port separator and `%` as an IPv6 zone in a `-L` argument. |
| `id` | An opaque token and not the address, so that editing a host or removing a row does not move the selection. `local` and `all` are reserved. |
| `port` | A `NonZeroU16`, because `port = 0` in a hand-edited file once reached `ssh` as `-p 0`. |
| `user` | `user@realm` is allowed. |
| `identity` | A path to a key, and not key material. In an app on Windows it may start with a drive letter: the file is on the app's machine, so that machine's rules apply and not the deck's. It is not called `key`, as in `remotes.toml`, because that name trips the settings tripwire, whose list of exceptions is empty and should stay so. |
| `jump` | The name of a `Host` block in the user's `ssh` config, so that the bastion's own details stay there. |
| `socket` | Optional. A Unix path of at most 104 bytes, which is the smaller platform limit, since the far host's system is not known. Or a named pipe, `\\.\pipe\…`, on a Windows host. |
| `platform` | What `remotes.toml` records. A platform this build does not know reads as none here and stays in the file. It decides the transport and the shell commands are written for. |
| `windows_binary`, `binary` | The deck to run on a Windows or a Unix host, when one is recorded. |
| `name` | The user's name for the deck. It follows the deck list's rules for `connect <name>`. |

**A row without a `socket` can be stored, and between two Unix machines not connected to.** The path cannot be derived: OpenSSH expands neither `~` nor a variable on the remote side of `-L`, and the far host's uid is not known here. **Test connection** discovers it, and it is written back only when a daemon answered there (`remote_test::socket_to_record`), because discovery can print a computed path that nothing listens on. The webview does that write, so that the settings document has one writer in the app.

### `Option<EndpointSettings>` is merge protection, and it puts an obligation on every future panel

`DesktopSettings::endpoints` is an `Option`, and `None` means **unspecified** and not **empty**. The webview sends the whole settings document, and a section it does not know is missing from it. As a plain struct, that absence would read as "no decks" and the save would delete them. `a_client_that_cannot_render_endpoints_cannot_delete_them` pins this.

- **A frontend that renders a section must round-trip it, and must not invent a default for it.** `{ remote: [], selection: "local" }` made up in the webview is the deletion the `Option` prevents.
- **Send each endpoint write through `endpointSectionToSave()`** in [`desktop/src/lib/endpoints.ts`](../../desktop/src/lib/endpoints.ts). It returns `undefined`, "write nothing", when the section says what it already said.
- Declare a new section whose frontend half has not landed as an `Option` too.

### The selection

`Selection` in `settings.rs` is one stored token: `local`, `all`, or a row's id. `DeckSelection` in `endpoints.ts` mirrors it, and components above that file do not handle a raw id. An unknown token, which a newer build may have written, falls back to the local deck, says so (`SelectionFallback`), and is written back unchanged.

`EndpointSettings::resolve` answers which single deck the selection names, and gives the local deck for `all`. `connectable_endpoints` answers which decks the app watches. An operation that acts on one deck must therefore not take the answer of `resolve` as the user's choice: use a `deckId` from the request, or `DeckScope::one_selected()`, which refuses under `all`.

## Why `ssh -L`, and what was rejected

The app runs the system `ssh`, one long-lived `ssh -N -L` child for each remote deck, which forwards the remote attach socket to a local one.

**An SSH library in the process (`russh`) was rejected.** Measured at russh 0.63.3:

- `security` (`cargo audit`) is a required check. russh's default features bring in `rsa`, which fails it on RUSTSEC-2023-0071, an advisory with no patched version. Dropping RSA loses RSA host and user keys, and ignoring the advisory would weaken a clean gate for one feature.
- It adds about 80 crates, most of them `0.x` cryptography, and pins two release candidates exactly. Without `ring` or `aws-lc-rs`, both of which need a C toolchain, it does not compile.
- Authentication is the hard part, and `ssh` already does it: the user's `Host` blocks, `Include`, `Match`, `ProxyJump`, agents, hardware keys, certificates and `known_hosts`.

**`ssh <host> dot-agent-deck daemon proxy-stdio` carries a deck with Windows at either end**, because such a pair has no Unix socket to forward (PRD [#2829](https://github.com/vfarcic/dot-agent-deck/issues/2829)). Between two Unix machines `-L` stays: one login carries every connection, where the proxy logs in once for each. [The next section](#a-deck-with-windows-at-either-end) has the design.

## A deck with Windows at either end

`RemoteEndpointSettings::route` picks the transport with `remote_test::transport_for`, the rule `remote test` uses: a tunnel between two Unix machines, `daemon proxy-stdio` otherwise. The choice is part of `RemoteEndpoint` (`RemoteRoute`), so a row whose platform changes is a different endpoint and is connected again.

[`src/proxy_transport.rs`](../../src/proxy_transport.rs) is the client half, and its module doc has the ownership rules. In short:

- **One ssh child per connection.** A handshake, a request, the event stream and each terminal attach start their own `ssh <host> dot-agent-deck daemon proxy-stdio`, and the attach protocol goes through its input and output. `EndpointTunnels` leases a `ProxyConnector` where a tunnelled deck has its tunnel, and everything above it uses the same `DaemonClient`.
- **A connection that ends takes its child with it.** Dropping the write half closes the child's input. A child still there two seconds later is ended, because a Windows daemon's named pipe has no half-close and would not notice. Leaving the app ends the children that are left and waits for them.
- **A terminal whose connection ends is opened again at once** (`TauriDeckBridge.terminalCut` in `desktop/src/lib/bridge.ts`), without waiting for the next snapshot, which comes several ssh logins later. What is typed meanwhile is held and sent in order, with the bound an attach's input has. One that ended within two seconds of its attach is left to the snapshot, so that a deck that refuses attaches is not asked in a loop.
- **No daemon or agent is stopped by any of that.** The daemon sees a client disconnect. On a Windows host the relay itself also stops 30 seconds after its input closes, so an app that crashed does not stay attached.
- **Trust is ssh's, with `remote test`'s options** (`PROXY_PROBE_OPTIONS`): no agent, X11 or Kerberos credential is forwarded, the user's forwards are dropped, no connection is shared, and the host key is checked. **Test connection** therefore lists no forwards for such a deck.
- **A Windows app does not go through a jump host.** Those options do not reach the jump host's own ssh there, so each child is preceded by an `ssh -G` that asks how it would be routed, and is refused with a sentence that says so when a jump host is on the way. The app's other ssh commands, which find out why a deck is disconnected and start, install and restart one, make the same check: `SystemSshExecutor::for_app` turns it on, so give an executor the app uses that call.
- **A row needs no `socket`.** The host's own deck knows its default endpoint. A recorded one, a named pipe on Windows, is passed on as `DOT_AGENT_DECK_ATTACH_SOCKET`.
- **A failed connection says what `remote test` says.** The child's exit status and stderr go through `remote_test::proxy_failure`, so a deck too old for `proxy-stdio` gets the same advice to upgrade, and a missing one the same advice to install.
- **Test connection learns the platform.** When a tunnel fails in a way that a Windows host would explain, it asks the host, tests it as what it is, and hands the platform and the deck it found to the webview, which writes them to the row and drops a socket of the other kind (`rowWithLearned`).

### Load on a default `sshd`

`MaxSessions` (10) counts sessions inside one connection, and nothing is shared here, so it does not apply. `MaxStartups` (`10:30:100`) does: from the tenth connection that has not logged in yet, `sshd` starts to drop new ones at random. An app that reconnects to a deck with eleven panes would pass that at once, so `proxy_transport` lets four connections to one host log in at a time (`LOGINS_AT_ONCE`) and queues the rest. A slot is freed by the first byte back.

Measured 2026-12-29 over loopback on a 16-core Linux machine (OpenSSH 10.2, default limits, debug build, three runs): twelve streams asked for at once were all open after 0.26 to 0.27 s. Twenty short requests beside them took 89 to 93 ms each at the median and 101 ms at most. Dropping all twelve and opening them again took 0.26 to 0.27 s. `sshd` refused nothing. These are the costs of the logins and processes alone: over a real network each request adds the round trips of an ssh login, which a tunnelled deck does not pay.

`fleet/observe/003` (`tests/e2e_remote_deck_transport.rs`) holds twelve streams and fails when `sshd` refuses one. It prints the times: `cargo test-e2e observe_003 --no-capture`.

The same against Windows' OpenSSH server (Windows Server 2025 with 4 virtual CPUs, OpenSSH for Windows 9.5p2, default limits, three runs, from a Linux machine), where it refused nothing either:

| | Same network | Over the internet |
|---|---|---|
| Twelve streams open | 1.97 to 2.40 s | 3.12 to 3.38 s |
| Twenty short requests beside them, median | 383 to 405 ms | 750 to 776 ms |
| The slowest of them | 533 ms | 954 ms |
| Dropping all twelve and opening them again | 2.13 to 2.40 s | 2.92 to 3.24 s |

With the queue turned off, that server dropped a connection `past MaxStartups` in 2 of 2 runs, so the queue is needed there too.

## Constraints on the tunnel

- **`ssh` is run by absolute path**, because an app started from Finder or a launcher inherits a `PATH` in which a user-writable directory may come first.
- **`BatchMode=yes` is forced.** Without a terminal, `ssh` would otherwise fail without a reason the app can classify, or open another program's password dialog.
- **A tunnel's life is not a handshake's life.** A `TrustedDaemon` is established again every 5 s (`HANDSHAKE_REVALIDATE_INTERVAL`), so a tunnel that belonged to one would authenticate that often. `EndpointTunnels` owns tunnels, and its module doc in [`endpoint_tunnels.rs`](../../desktop/src-tauri/src/endpoint_tunnels.rs) has the ownership rules and what ends a tunnel. A live terminal session holds its own lease.
- **On macOS an `ssh` child can outlive a force-quit.** The reaper can identify and end the process only on Linux. On macOS it removes the leftover files and leaves the process, which keeps its authenticated session, and the forwards in it, for as long as the remote host stays reachable. Its keepalives end it only when the connection fails.

### The generated ssh config, and why its layout is load-bearing

The tunnel runs with `-F <generated file>`. `forced_options()`, `forced_last_wins_options()` and the config builder in [`src/remote_tunnel.rs`](../../src/remote_tunnel.rs) carry the reasoning and the OpenSSH measurements. Read them before you move a line:

```text
Host *
    <forced_options()>                  first value wins: must precede the Includes
Include ~/.ssh/config                   the user's config still decides the rest
Include /etc/ssh/ssh_config             -F suppresses this file, so it is put back
Host *
    <forced_last_wins_options()>        last value wins: must follow the Includes
```

- **`StreamLocalBindMask` belongs in the last block.** OpenSSH lets its last value win, unlike most other options, so forcing it with `-o` or in the first block does not hold.
- **A file is needed because `-o` does not reach the jump host.** For `ProxyJump`, OpenSSH starts a second `ssh` that receives `-F` and none of the `-o` options. Without the file, the user's `ForwardAgent yes` forwarded their agent to the bastion for the life of the tunnel.
- **Pass `-F` always**, and not only when the row has a jump host, because the user's own config can add one.
- **When the file cannot be written, the tunnel must fail.** The same holds for the probe that **Test connection** runs.
- **The file's path is an input to a shell.** OpenSSH puts it unquoted into a `/bin/sh` command and expands `%` in it, so the path check refuses `%`, whitespace and shell metacharacters.

### What your own ssh config still decides

Inheriting the user's config is the point of using `ssh`, so these are accepted and not oversights:

- **Its forwards apply to the tunnel**, for as long as it lives. `ClearAllForwardings` would clear the app's own `-L` too. A `RemoteForward` that cannot bind ends the tunnel, because `ExitOnForwardFailure` covers each forward. **Test connection** lists what it found and says separately when it could not read the config, so that an unknown is not shown as "none".
- **It can run code** (`ProxyCommand`, `Match exec`, `KnownHostsCommand`, PKCS#11 and security-key providers) and **it can send the connection to another host** with `Hostname`, so the name on screen can differ from the host `ssh` reaches.

## Configuring a remote deck by hand

On the machine that hosts the deck, run `dot-agent-deck daemon serve`, with an agent under it so that there is something to see. On the machine that runs the app:

1. Check that `ssh <host>` works from a terminal without a prompt. The tunnel cannot answer one, so an unknown host key or a locked key fails. This step also records the host key.
2. Open **Settings → Daemons**, press **Add a daemon** and fill in **Host**. Leave **User** and **Key file** empty when your `ssh` config or agent decides them. **Jump host** is the name of a `Host` block. Press **Add this daemon**.
3. Press **Test connection** and fix what it names. After a daemon answers, **Daemon socket** is filled in for you.
4. Choose the deck, or **All daemons**, in the **Daemon** selector. **Test connection** tests one deck, so it is disabled for **All daemons**.

**What you can test on one machine, and what needs a second one.** `fleet/observe/002` (`tests/e2e_remote_deck_transport.rs`) covers the transport, through a loopback `sshd` of its own. `project/resolve/002` (`tests/e2e_project_verbs.rs`) covers which side resolved a path, by starting the daemon in one project and the client in another. What the window **draws** for a far host's paths needs a second machine, because on one machine both sides have the same filesystem.

## The twelve `Test connection` states

`EndpointTestState` in [`src/remote_test.rs`](../../src/remote_test.rs) is shared with `dot-agent-deck remote test <name>`, and the desktop's `endpoint_test.rs` calls it. Each outcome is a named state with its own sentence and remedy, in the order the probe reaches them. Do not fold two into "failed".

| State | Meaning |
|---|---|
| `unknown_deck` | The selection names no stored row, or it is `all`, which is not one deck. The sentence says which. |
| `ssh_unavailable` | No `ssh` at the standard absolute paths on this machine. |
| `no_remote_socket` | The row has no socket path and discovery found none. Usually no daemon runs there. |
| `host_unreachable` | Refused, unresolvable, no route or timed out. |
| `host_key_unverified` | The key is unknown or has changed. The remedy names the endpoint the tunnel uses, bastion and port included. |
| `auth_failed` | The host answered and refused the login. |
| `transport_failed` | `ssh` logged in and something else failed, such as a forward that would not bind, or a deck on the host that is missing or too old for `proxy-stdio`. |
| `deck_not_answering` | `ssh` works, and nothing listens on the socket path. A daemon that takes the connection and never answers is reported in this state too, with a sentence of its own (`remote_test::unanswered_message`), because "nothing is listening" would send the user to start a daemon that is there and stuck. |
| `handshake_refused` | A daemon answered and refused the `Hello`. |
| `protocol_refused` | The protocol versions differ. No override reaches this. |
| `contract_differs` | The declared contract breaks differ. The user can override it on the Dashboard, and this test does not pass it. |
| `reachable` | The deck answered and this build can talk to it. |

In the fixture preview the panel shows these states without reaching anything, and says so.

# The desktop app: connecting, upgrading and stopping a daemon

Read this before you change the handshake, what a refusal says, **Connect anyway**, **Upgrade**, **Replace daemon**, **Start daemon** or **Stop daemon**. How the app reaches and trusts a remote daemon is in [desktop-gui-remote-decks.md](desktop-gui-remote-decks.md), and how several connections are held at once is in [desktop-gui-fleet.md](desktop-gui-fleet.md). A change to the protocol itself is the subject of the [`cross-version`](../../.claude/skills/cross-version/SKILL.md) skill and [versioning.md](versioning.md).

## Compatibility is classified from the CONTRACT, not from a git tag ([#801](https://github.com/vfarcic/dot-agent-deck/issues/801))

The handshake keeps four questions apart. `classify_handshake` in `desktop/src-tauri/src/daemon_bridge.rs` answers them:

| Question | Mechanism | Verdict |
|---|---|---|
| Can each decode the other's frames? | `PROTOCOL_VERSION`, exact equality, checked first | refuses, for local and remote daemons alike, and no switch bypasses it |
| Do both mean the same by the fields? | the two builds' `CONTRACT_BREAKS` lists, compared as sets | refuses, and the user can override it |
| May the app use this verb? | the capabilities the daemon advertises in its `Hello` reply | withholds the surface and gives the reason; never refuses the connection |
| Are they the same build? | the `git describe` stamp | reported, never compared |

**Do not classify from the stamp again.** `git describe` names the nearest tag reachable from HEAD, and a release is tagged after its content lands, so a branch cut in between describes as the previous release. Two identical trees were refused that way. The release digits read off the stamp have the same fault at each minor boundary, and see nothing the list does not, because while the version is `0.x` only a declared break moves the minor.

**A daemon that declares no list connects.** That is an assumption about which builds omit the field, and not a deduction: `ContractComparison::Undeclared` in `src/daemon_protocol.rs` states it, with the unreleased builds it is wrong about.

**An undeclared semantic break is caught by nothing here.** The verb is still advertised, the wire shape is unchanged, and the stamp would not have shown it either. What stands behind it is CLAUDE.md rule 12: the cross-version run, the `.breaking.md` fragment, and linkage-check's `contract_breaks` rule, which pairs the fragment with the list entry.

**For an older but compatible daemon, act on capabilities and not on versions.** `DaemonCapabilities::supports` answers "does this daemon do what I am about to ask". The connection carries the resulting sentences (`projectActionsReason`, `newAgentReason`, `stopDaemonReason`), so a surface that needs a verb is withheld with its reason while that daemon's agents stay visible and usable.

## What a refusal says, and where the detail goes

`classify_handshake` writes two strings for each refusal, and they stay apart (CLAUDE.md rule 21):

- `error` (`connection.message` in the webview) is the sentence a user reads: which side is older, what follows from that, and to update the older side. It carries no protocol number, build stamp, break name or count. `a_refusal_says_which_side_is_older_in_plain_words_and_keeps_the_jargon_in_the_detail` pins that.
- `error_detail` (`connection.detail`) carries the named breaks on each side, both protocol numbers, both build stamps and the daemon's own reason. The webview shows it under **Technical details**, and **Test connection** uses it when there is no transport detail.

Neither names a button, because which buttons a refused daemon offers depends on its kind and state. `incompatibleRemedy` in `desktop/src/lib/connectionRemedy.ts` composes that sentence from the same booleans that render the buttons.

Keep a refused daemon apart from a failure of the app's own bridge. An `error` status with `daemonDetected` reads **Incompatible daemon**. One without it reads **Desktop bridge error** (`overview-bridge-error`) and offers only Reconnect, because no daemon answered and version advice would be wrong.

## Attaching across a contract difference

When only a declared contract break stands between the two builds, there are two ways to connect anyway. Both connect the app to a daemon whose fields it may misread, so use them to inspect a daemon and not to run work you care about.

- **In development**, start the app with `DOT_AGENT_DECK_DESKTOP_ALLOW_BUILD_MISMATCH=1`. Only `1` and `true` arm it. The name predates #801: what it bypasses is the contract comparison.
- **In the app**, the user presses **Connect anyway** on that daemon's note and confirms.

Neither reaches a protocol mismatch. The protocol check runs first and the overridable flag is not set on that path, so no button appears (`protocol_mismatch_never_advertises_an_override`). The flag reaches the webview as `buildStampMismatchOnly`, which is also an old name.

What to keep when you change **Connect anyway**:

- It lasts for the session: a process-wide flag that is not written to disk. It applies to each daemon the app observes, until the app quits.
- It names the daemon whose note it is on (`deckId`). In a fleet that is usually not the selected one, and reading the selection made the button do nothing.
- The warning stays on screen while connected.
- It is offered whatever the number of live agents.
- The held client re-checks each gated request on that request's own connection (`admits_on_its_own_connection`), with the same classifier and the same allowance.

`connect_anyway_connects_a_real_older_daemon_refused_over_a_contract_break` runs the path against a real older release when `DOT_AGENT_DECK_OLDER_DAEMON_BIN` names one, and skips otherwise. The TUI admits such a daemon differently, by decision: [tui-desktop-parity.md](tui-desktop-parity.md).

## Upgrade and Replace daemon

Both run `desktop_upgrade_daemon` in `desktop/src-tauri/src/lib.rs`, which calls the root crate's `daemon_upgrade::upgrade_daemon`, the function `remote upgrade` and `connect` also call. **Upgrade all** (`desktop_upgrade_all_*`, `upgrade_all.rs`) runs the root crate's batch. The desktop holds no upgrade policy of its own, so change the policy there ([remote-environments-internals.md](remote-environments-internals.md#upgrade-install-from-the-client-restart-in-the-daemon-prd-1487)). `desktop/src-tauri/src/upgrade.rs` holds the desktop's half, and its module doc describes it. Upgrading the app itself is in [self-upgrade.md](self-upgrade.md).

| Deck | What runs |
|---|---|
| Remote | Installs over `ssh`, then restarts through the freshly installed binary. The installer and the restart are both built from the one `RemoteEntry`, so that they reach the same machine. A deck that is missing from the deck list is refused with a sentence saying so. |
| Local | Installs nothing. The app starts its bundled sidecar once the old daemon has released its endpoint. |

- **Where the button shows is decided once.** The crate puts `upgradeOffer` on the connection, and offers it only when the daemon is strictly older than the app. The webview does not compare versions. `upgradeOffered` in `desktop/src/lib/upgrade.ts` offers it on a remote deck whatever its status, and on the local deck only while connected: a refused local daemon gets **Replace daemon** instead, which is the same restart. The app also starts the local deck's upgrade itself, at most once per daemon version while it runs.
- **An idle daemon restarts without a question.** A daemon with live agents or roles asks first, and then only **Restart now** restarts it: a closed dialog, Escape, the app quitting and no answer within `DECISION_TIMEOUT` (10 minutes) all mean "keep the current daemon".
- **Each question has its own id**, including the one the daemon asks again when the set of agents to stop has changed. An answer to a question that is no longer waiting is refused, in the crate and in the dialog. Each run also has an attempt id, chosen by the webview before it calls, so a run does not hear another run's events.
- **A local daemon without `restart-daemon` is replaced only when it is idle.** It cannot freeze new starts while a question is open, so no confirmed list could cover what the stop takes down. With agents or roles on it, the dialog says to let them finish or stop them.
- Afterwards the command drops the deck's held handshake, detaches that deck's terminals when the old daemon may be gone, and requests a fresh snapshot.

In the fixture, `?fixture=1&state=upgrade` and `state=upgrade-error` play it.

## Stop daemon

`DesktopAction::StopDaemon` names its deck, and a stop that names none does not decode. `stop_daemon_action` picks the path:

- a daemon that advertises `stop-daemon` is asked over the wire, so that it runs its own refusal and stops itself;
- a local daemon that did not say it has the verb goes through `run_daemon_stop`, as does a forced local stop, which may need a SIGKILL;
- a remote daemon without the verb is refused. Stopping by pid over a forwarded socket would signal the local `ssh` client.

A refused stop tears nothing down. A stop that went through affects that deck's connection, terminals and sessions only. `stopDaemonOffer` in `desktop/src/lib/stopDaemon.ts` decides whether a card offers the button: the local deck while a daemon answers, compatible or not, and a remote deck only while connected, disabled with its reason when the daemon is too old. The app shows the result's own message, because a daemon that accepted the stop and was not seen to finish is "still shutting down" and not "stopped". The app offers no in-app force: `STOP_ANYWAY_HINT` gives the command.

Do not use a kind check in place of the type for something only a local daemon can do. `Endpoint::as_local()` is what a local-only path takes, so that a remote deck cannot reach it, and `require_local` writes the sentence.

## Security model

- The daemon is the authority on agents, PTYs, hooks and orchestrations. The app opens no HTTP API and no TCP listener.
- A local daemon is trusted by the ownership and mode of its socket, and a remote one by `ssh`'s host-key and user authentication ([trust is a property of the deck's kind](desktop-gui-remote-decks.md#trust-is-a-property-of-the-decks-kind)). Trust is established per daemon and per connection, so one deck does not inherit another's.
- The window has a restrictive content-security policy and a small capability set, and the app's commands answer only the main webview ([another webview could not call the app](desktop-gui-ownership.md#another-webview-could-not-call-the-app)).
- Validate a command's payload in Rust, before anything is sent to the daemon, with the helpers in `dto.rs`: `validate_terminal_input` and `validate_command` allow at most 64 KiB, and `validate_dimensions` refuses zero and clamps rows and columns to 4096, because a program in the pane may allocate by the size it is given. The main-webview check does not cover this, so a new terminal or start command has to call them.
- Text that a remote host or an `ssh` config could have written passes through `safe_display_text`, which removes control and bidirectional-format characters, before it names a machine on screen.
- A live terminal has the file and process permissions of the daemon's user, and what is typed into it can authorise consequential work. A confirmation dialog is not a sandbox or an access control.

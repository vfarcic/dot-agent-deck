# Daemons

The desktop app of DOT Deck (`dot-agent-deck`) can watch several daemons at once: the one on this machine and remote ones reached over ssh. To put the deck on another machine and add it, press **Add a deck** at the bottom of the Dashboard; this page also covers starting, stopping and upgrading a daemon from the app.

The TUI attaches to one daemon at a time and reaches a remote one with `dot-agent-deck connect` ([Remote Environments](../remote-environments.md)), so watching several daemons on one dashboard is a desktop app feature, and so is [Add a deck](#add-a-deck-on-another-machine); from a terminal, `dot-agent-deck remote setup` starts the same agent. The app shares its list of remote daemons with the CLI: both read and write `remotes.toml` in `~/.config/dot-agent-deck/` (or the file `DOT_AGENT_DECK_REMOTES` names). A host registered with `dot-agent-deck remote add <name> <user@host>` appears in the app within a few seconds, and a daemon added in the app is listed by `dot-agent-deck remote list`. The app shows only `ssh` entries.

The **Add a deck** button and the selector's **Add a deck…** entry use *deck* for a whole installation on a machine; elsewhere the app calls the process that runs your agents a *daemon*, as this page does.

## Choose which daemons the Dashboard shows

The **Daemon** selector under the Dashboard's title chooses what the Dashboard shows, and the choice is saved:

- **All daemons**: every daemon, one section each. The **DAEMONS** count under the counters button says how many answered, and the button shows a red count, such as `2/3 daemons`, when some did not.
- **This machine** (the default): the daemon on this computer, at the TUI's default address. If you point the TUI at another socket with `DOT_AGENT_DECK_ATTACH_SOCKET`, launch the app with the same variable.
- One entry per remote daemon, by the name `dot-agent-deck connect <name>` takes (or its user, host and port when it has no usable name).

Its last entry, **Add a deck…**, does what the Dashboard's **Add a deck** button does ([Add a deck on another machine](#add-a-deck-on-another-machine)). Daemons are edited and removed in **Settings → Daemons**, which also adds a daemon whose deck is already installed ([Watch a daemon on another machine](#watch-a-daemon-on-another-machine)).

## Add a deck on another machine

Press **Add a deck** at the bottom of the Dashboard (it is always there). It opens no form: it starts an agent in a pane on **this** machine's daemon, which has your ssh keys, ssh config and network, briefed to install and add the deck with you. Which agent starts:

- the daemon's `default_command`, when one is set ([Configuration](../configuration.md));
- otherwise the one agent the app finds installed here (Claude Code, OpenCode, Codex, Antigravity or Pi);
- with several, a picker with one button per agent, which remembers your choice, plus **Other…** to type a command such as `devbox run agent`;
- with none, a message pointing to installing an agent and to `dot-agent-deck remote add`.

The dialog stays on **Starting the agent…** until the agent is running, then opens the agent's pane with the keyboard in its terminal, which takes a few seconds. **Close** leaves the agent running; open it from its row on the Dashboard.

If the daemon refuses the start, the dialog goes back to the picker with the daemon's reason. If the daemon does not answer the start in time, it says the agent may still appear: look for it on the Dashboard before you start another. If the agent stops as soon as it starts, the dialog goes back to the picker, says so and names the command. From the picker you can choose another agent or type one under **Other…**. An agent stops at once when its command does not work in your home directory, such as a `default_command` that only works inside a project (`devbox run agent`), or when this machine's daemon cannot find it; run that command in a terminal in your home directory to see why.

If this machine's daemon stops answering while the dialog waits, or is replaced by a version the app cannot use, the dialog says it cannot tell whether the agent is running (for a version it cannot use, fix that from the Dashboard first); once the Dashboard shows this machine connected again, look for an `add a deck` agent there before you start another.

When the Daemon selector shows one remote daemon, choose **This machine** or **All daemons** first; when this machine's daemon is too old to start the agent, the app says to upgrade it. The app checks that the agent is installed, not that it is logged in: an agent that is not asks you to log in, and a sign-in it opens in your browser is finished there. Never type an API key, token, password or recovery code into the agent's pane or the **Other…** command, where the agent can read it: sign the agent in from your own terminal instead.

In its pane the agent:

1. asks for the machine's address, the login user, a name for the deck, and anything else you want done (such as "also add it to Tailscale");
2. gets ssh working and installs the deck with `dot-agent-deck remote add`, with the daemon set up as a service, working out what the machine needs (Tailscale, Remote Login on a Mac, an ssh key, an agent CLI) with you;
3. stops and gives you a command to run in your own terminal whenever something needs a password, passphrase, `sudo` answer, login link or macOS permission, and waits for you;
4. checks the deck with `dot-agent-deck remote test` and tells you it is added.

**Check it worked:** within a few seconds the new deck is in the **Daemon** selector under its name, and its section lists its agents or **No agents are running yet**. Close the agent's pane when you are done.

The same agent also starts from the **add a deck** chip in [New Agent](new-agent.md)'s **Mode**, and from a terminal with `dot-agent-deck remote setup` (`--command <cmd>` picks the agent), which starts it on this machine's running daemon in your home directory; a TUI attached to that daemon shows it as the `add a deck` card. The TUI's `Ctrl+n` form does not offer it, because the TUI shows one daemon at a time; once the deck is added, `dot-agent-deck connect <name>` attaches the TUI to it. A deck added this way shows its version in `dot-agent-deck remote list`, and `remote upgrade` and the app's **Upgrade** keep it current; change its details in **Settings → Daemons**.

## Watch a daemon on another machine

The app reaches a remote daemon through an ssh tunnel, using the `ssh` program on this computer and your ssh config. These steps add a host where the deck is already installed; [Add a deck](#add-a-deck-on-another-machine) installs it for you. Once the deck is installed, the app can [start its daemon](#start-a-daemon-from-the-app) and [upgrade it](#upgrade-a-remote-daemon).

1. **Make ssh to the host work without a prompt, with its host key already trusted.** The app cannot answer ssh's questions, and it has no first-use acceptance: it connects only to a host whose key verifies against your ssh config's trust sources (known-hosts files, a host certificate authority listed there included, or a `KnownHostsCommand`), even when your ssh config would accept a new key. Connect once with `ssh <user>@<host>` and accept the key, then check that `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes <user>@<host> true` exits 0 without asking anything.
2. **Install the deck on the host.** See [What a remote daemon must already have](#what-a-remote-daemon-must-already-have).
3. **Add the daemon in the app.** Open **Settings** in the rail, choose **Daemons** and press **Add a daemon**. Fill in [the fields](#the-fields-of-a-remote-daemon), check the suggested **Daemon name**, and press **Add this daemon**. The daemon is added and chosen; later changes to its fields are saved as you make them.
4. **Read what the test says.** With **Daemon socket** empty, the app tests the new daemon at once, finds the socket path and saves it. If no daemon answers, start it on the host and press **Test connection** in **Settings → Daemons**, with the daemon chosen. From a terminal, `dot-agent-deck remote test <name>` runs the same checks ([Remote Environments → Test a remote](../remote-environments.md#test-a-remote)).
5. **Choose the daemon** in the Dashboard's **Daemon** selector, or choose **All daemons**.

**Check it worked:** **Test connection** reports `<daemon> answered and is compatible with this app.`, and the daemon's Dashboard section lists its agents (or **No agents are running yet**) instead of **Daemon disconnected**.

### The fields of a remote daemon

| Field | What it is | Required |
| --- | --- | --- |
| **Daemon name** | What the app calls the daemon, and the name `dot-agent-deck connect <name>` takes. Suggested from the host and user. | No, empty takes the suggestion |
| **Host** | The host name or address to ssh to. | Yes |
| **User** | The ssh user. Empty takes it from your ssh config. | No |
| **Port** | The ssh port, 1 to 65535. | No, `22` by default |
| **Key file** | The identity file to offer (`ssh -i`), a path starting with `/` or `~/`, such as `~/.ssh/id_ed25519`. Empty uses ssh's defaults. | No |
| **Jump host** | A `Host` block in your `~/.ssh/config` to connect through (`ssh -J`). | No |
| **Daemon socket** | The daemon's attach socket on the host. Leave it empty: the test after **Add this daemon**, or **Test connection**, fills it in once the daemon answers there. | No |

A value the app refuses (a character ssh would misread, a key path that is not absolute, a name another daemon has) shows the reason under the field, and **Test connection** stays disabled until it is fixed.

## Test connection

**Test connection** checks the chosen daemon (**This machine** or a remote one; **All daemons** has nothing to test), or the one you are typing in before you press **Add this daemon**, and says what it found in one sentence. The line under it carries the exact versions or error, which is what to include in a bug report. It also lists what your ssh config adds to the tunnel, such as port forwards, and where host keys are checked.

| Result | What to do |
| --- | --- |
| `<daemon> answered and is compatible with this app.` | Nothing: the daemon is ready. |
| `This daemon is older than this app. The app has not connected, because it could misread …` (or `This app is older than the daemon. …`) | Update the older of the two; for an older remote daemon, press **Upgrade** on the Dashboard. Until then, **Connect anyway** on the Dashboard uses it until you quit the app. |
| `This daemon is older than this app, and the two cannot work together.` (or `This app is older than the daemon, …`) | Update the older of the two; for an older remote daemon, press **Upgrade** on the Dashboard. Nothing overrides this. |
| `This daemon and this app are different versions. …` | Usually two development builds. Run the same version of both. |
| `The daemon turned this app away.` | Test again in a moment. If it keeps happening, restart the daemon on its host. |
| `The ssh connection to <daemon> works, but nothing is listening on its daemon socket over there.` | [Start a daemon](#start-a-daemon-from-the-app) on the host, then test again. |
| `ssh reached <daemon>, but the daemon there did not answer within 15 seconds.` (or `The daemon at <daemon> did not answer …` for this machine) | The daemon is running and stuck. On its machine, run `dot-agent-deck daemon stop --force`. It does not stop a stuck daemon, but prints the command that does, such as `kill 1234`: run that too. Its agents end with it. Then start the daemon again. |
| `No daemon answered at <daemon>. Start DOT Deck on this machine, then test again.` | Start a daemon here, for example with `dot-agent-deck`. |
| `This machine has not verified <daemon>'s host key.` | Run the `ssh` command shown under it once in a terminal, accept the key, then test again. |
| `ssh reached <daemon> and the login was refused.` | Check **User** and **Key file**, and that a key with a passphrase is loaded in your ssh agent. |
| `ssh could not reach <daemon>.` | Check **Host**, **Port**, **Jump host** and your network. |
| `The ssh tunnel to <daemon> could not be established.` | Read the detail. `dot-agent-deck remote doctor <name>` diagnoses the ssh setup of a host registered with the CLI. |
| `<daemon> has no daemon socket path yet, and this test could not discover one.` | Check that `dot-agent-deck` is installed on the host (in `~/.local/bin`, on its `PATH` or in a Homebrew `bin`) and a daemon runs there, or fill in **Daemon socket** yourself. |
| `No ssh program was found on this machine, so no remote daemon can be reached.` | Install an OpenSSH client. |

## What a remote daemon must already have

1. **DOT Deck installed on the host.** From a machine with the CLI, `dot-agent-deck remote add <name> <user@host>` installs `dot-agent-deck` into `~/.local/bin` on the host, sets up the agent hooks, and registers the host in `remotes.toml`. [Remote Environment Requirements](../remote-requirements.md) and [Remote Recipes](../remote-recipes.md) cover what the host needs. For the app to start the daemon there, the host's login shell must be a POSIX shell such as `bash` or `zsh`.
2. **A daemon running on it, when you want one to stay up.** A daemon exits about 30 seconds after its last client disconnects when it has no agents and no enabled schedules; the app's connection counts as a client. [Start daemon](#start-a-daemon-from-the-app) starts one whenever you need it. To keep one up, keep agents running on it, or turn the idle shutdown off on the host:

   ```bash
   DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 nohup ~/.local/bin/dot-agent-deck daemon serve >/dev/null 2>&1 &
   ```

   To have it come back after a logout, a crash or a reboot, run `dot-agent-deck daemon install` on that machine ([Run the Daemon as a Service](../daemon-service.md)).

## Start a daemon from the app

When a daemon is not running, the app starts it, on this machine or on a remote host. The TUI does this on its own: `dot-agent-deck` starts the local daemon and `dot-agent-deck connect <name>` starts a remote one.

1. On the Dashboard, find the daemon's section. It says **Daemon disconnected**, with a sentence saying why.
2. Press the button it offers:
   - **Start daemon**, when no daemon is running there (`No daemon is running on this machine.`, or `No daemon is running on deploy@build-box:2222.`).
   - **Reconnect**, when a daemon runs there but the app is not connected, or the app cannot tell (for example, the host is unreachable). It reconnects this daemon only; **Refresh** at the top of the Dashboard reconnects every daemon.
3. For **Start daemon**, the app names the machine and asks first. Press **Start daemon** in the dialog (it reads **Starting…** until the daemon answers), or **Cancel**.

**Check it worked:** the section lists the daemon's agents, or **No agents are running yet**.

For a few seconds after a remote daemon's section first appears, it reads `Checking whether a daemon is running on <host>.` with **Reconnect**, then shows **Start daemon** if nothing runs there. The app starts a remote daemon with the settings in **Settings → Daemons**, so it listens at that daemon's **Daemon socket**. A started daemon idles out like any other ([What a remote daemon must already have](#what-a-remote-daemon-must-already-have)).

### When Start daemon fails

The section shows why, and **Technical details** under it holds the underlying error or what ssh printed.

| Message | What to do |
| --- | --- |
| `The app cannot reach <host> over ssh. Check that the host is up and reachable from this machine.` | Check the host is up and that `ssh <user>@<host>` works from this computer. |
| `ssh could not log in to <host>. …` | Check the key in this daemon's settings or your `~/.ssh/config`; `ssh -o BatchMode=yes <user>@<host> true` must work without a prompt. |
| `The ssh host key of <host> is not trusted yet. …` | Run the command the message names once in a terminal, check the key and accept it, then try again. |
| `dot-agent-deck is not installed on <host>. …` | Install it there with Homebrew (`brew install vfarcic/tap/dot-agent-deck`) or with `dot-agent-deck remote add <name> <user@host>` from a terminal, then press **Start daemon** again. |
| `The dot-agent-deck on <host> is too old to report whether its daemon is running. …` | Upgrade it with `dot-agent-deck remote upgrade <name>`. |
| `The app could not read this deck's entry in the deck list (remotes.toml), so it does not know which dot-agent-deck to run on <host>.` | Check that `dot-agent-deck remote list` still lists it and its `remotes.toml` entry is valid. |
| `The daemon was started on <host> but did not answer at <socket> within 25s. …` | Check that **Daemon socket** is where its daemon listens; clearing it and pressing **Test connection** finds the path. |
| `Could not start the daemon on this machine.` or `The daemon was started on this machine but did not answer at <socket> in time.` | Open **Technical details**. To see everything the daemon prints, run `dot-agent-deck daemon serve` in a terminal; [Troubleshooting](../troubleshooting.md) covers the common causes. |
| `The daemon is running on <host>, but the app could not connect to it: …` | Press **Reconnect**; if it keeps happening, press **Test connection**. |

## Stop a daemon

Each daemon's Dashboard section has **Stop daemon** while that daemon answers. It stops that daemon, on this machine or a remote host.

1. Press **Stop daemon** on the daemon's section header.
2. The app names where the daemon runs and how many agents it reports. Press **Stop daemon** in the dialog, or **Cancel**.

Agents that come back with their conversation do not hold the stop up ([Interrupted Work → What comes back on its own](../interrupted-work.md#what-comes-back-on-its-own)). While agents that would start over or not come back, or an orchestration, run on the daemon, the stop is refused and the dialog turns into `Stop refused`, as the TUI's **Stop** does: the daemon's reason, one line per agent with what would become of it (such as `reviewer — will not come back`), and the command that stops anyway, `dot-agent-deck daemon stop --force`, which for a remote daemon has to run on its host. Close those agents ([Dashboard → Closing agents and orchestrations](dashboard.md#closing-agents-and-orchestrations)) and press **Stop daemon** again, or run that command on the daemon's computer: here it would act on this machine's daemon. The app has no button that stops anyway.

When the daemon cannot answer whether a stop is safe, the app stops nothing and the dialog says `The deck could not check whether a stop is safe, so it stopped nothing.` Try again; if the daemon still does not answer, `dot-agent-deck daemon stop --force` on its machine prints the command that ends it. A remote daemon too old to be stopped from the app shows **Stop daemon** greyed out or gets that answer: stop it with `dot-agent-deck daemon stop` on its machine, or [upgrade it](#upgrade-a-remote-daemon).

**Check it worked:** the section shows **Daemon disconnected** with **Start daemon**. A remote daemon still closing after a few seconds is reported as still shutting down.

In the TUI, quitting with **Stop** stops its daemon ([Session Management](../session-management.md)).

## Upgrade a remote daemon

When a remote daemon runs an older release than the app, the app offers **Upgrade**: it installs the app's version on that machine and restarts the daemon onto it. It is the same upgrade as `dot-agent-deck remote upgrade <name>` ([Upgrading a Remote → Upgrade one remote](../remote-upgrade.md#upgrade-one-remote)), with the same question and results.

**Upgrade** appears on the daemon's section header while it is connected (hovering it shows both versions), and in the **Incompatible daemon** note when the app refused an older daemon. It does not appear when the daemon runs the app's release or a newer one (then [upgrade the app](index.md#upgrade-the-app)). The daemon on this machine is covered in [Upgrade the CLI and the daemon on this machine](#upgrade-the-cli-and-the-daemon-on-this-machine).

1. A dialog says what it will do, such as `This installs 0.45.0 on build-box (its daemon runs 0.44.0 now) and restarts the daemon onto it.` Press **Upgrade**, or **Cancel**.
2. It shows progress: **Installing the new version**, **Restarting the daemon**, **Checking the new daemon answers**.
3. If agents or orchestration roles run on that daemon, it asks **Restart and stop these?** and lists each one with what becomes of it, such as `back with its conversation, waiting for you` ([Interrupted Work → Before you stop, restart or upgrade](../interrupted-work.md#before-you-stop-restart-or-upgrade)).
   - **Restart now** stops exactly those and restarts the daemon.
   - **Keep current daemon** (the default; `Escape` too) stops nothing: the new version stays installed. Press **Upgrade** again when the agents have finished. A restart before that runs the new version only if the daemon was started from the copy you upgraded, not from the desktop app's own copy on that machine.
   - If what is running changes while you decide, the dialog shows the new list and asks again.

   While the daemon restarts, a new agent on it fails with `the daemon is restarting; start the agent again once it is back`.
4. The dialog ends with one of these:

| Title | What it means | What to do |
| --- | --- | --- |
| **Daemon upgraded** | The daemon runs the app's version. The dialog lists what the restart stopped, and panes open on that daemon's agents close. | Start new agents with **New agent**. |
| **Daemon kept running** | The new version is installed; the old daemon keeps running the listed agents. | Press **Upgrade** again when they have finished. |
| **Installed — the daemon could not restart itself** | The running daemon's release cannot be asked to restart. | From a terminal, `dot-agent-deck connect <name>` and accept its restart prompt, or run `dot-agent-deck daemon restart` on that machine. |
| **Installed — the daemon was not restarted** | The installed version is too old to restart the daemon (for example, a Homebrew tap with an older release). Nothing was stopped. | `dot-agent-deck connect <name>` restarts the daemon onto it, asking first when agents run. |
| **Installed — no daemon was running** | Nothing was restarted. | Press **Start daemon** on its section. |
| **Another restart is already running** | A terminal or another app is restarting the same daemon. | Press **Reconnect** in a moment. |
| **Upgrade failed** | The dialog says which step failed and why, and whether the new version is installed. The old daemon keeps running unless it says `may have stopped`. | Fix what it names and press **Upgrade** again. `dot-agent-deck remote doctor <name>` diagnoses the ssh setup and the install of a host. |
| **Upgrade stopped unexpectedly** | The upgrade could not report how far it got. Panes on that daemon's agents close. | Press **Reconnect**, then **Upgrade** again if it still runs the old version. |

In **Upgrade failed**, `was replaced` means the new binary failed its version check (the dialog names what is installed now), and `may have stopped` means the old daemon no longer answers: press **Reconnect**.

**Check it worked:** the daemon's section shows its agents (or **No agents are running yet**) and no longer offers **Upgrade**.

The host needs what `remote add` needs: `curl`, or a Homebrew install of the deck, which is upgraded with `brew` ([Remote Environment Requirements](../remote-requirements.md)). If the daemon is no longer in `remotes.toml`, the app suggests `dot-agent-deck remote add`.

### Upgrade all remote daemons

When a remote daemon runs an older release than the app, the Dashboard's top bar shows **Upgrade all**. It upgrades every older remote on the deck list, one after another, in one dialog: the same batch as `dot-agent-deck remote upgrade --all` and the TUI's `U` ([Upgrading a Remote → Upgrade every remote at once](../remote-upgrade.md#upgrade-every-remote-at-once)).

1. The dialog lists each remote with what will happen to it, such as `build-box: Will be upgraded from 0.44.0 to 0.45.0.` or `pi: Skipped: already runs 0.45.0.`, and asks `Upgrade 2 daemons? …`. **Cancel** has the focus; press **Upgrade** to start.
2. Each remote's line shows its progress; the rest read `Waiting to be upgraded.`
3. A remote with agents or orchestration roles running asks before stopping any. **Keep current daemon** (the focus; `Escape` too) leaves the old daemon running and the new version installed, so upgrade that remote again when its agents have finished; **Restart now** stops what is listed. Either way, the next remote starts.
4. **Stop after this daemon** lets the current remote finish and starts no other.
5. The dialog ends with a headline such as `Upgrade all: 1 upgraded, 1 kept running, 1 failed of 3 remote decks.` and one line per remote with the reason. Press **Close**.

A failed remote does not stop the others: fix what its line names and press its own **Upgrade**, or **Upgrade all** again. The daemon on this machine is not part of the batch.

### Restarted, but the new daemon did not answer

`restarted, but the new daemon did not answer within 20s` means the replacement did not come up in time. If a systemd user service runs the daemon there, wait up to 90 seconds and press **Reconnect**: systemd may still be ending what the agents left running ([When it goes wrong](../daemon-service.md#when-it-goes-wrong)). If it still does not answer, check the unit keeps `Restart=on-failure` and run `systemctl --user restart dot-agent-deck.service` ([Keep the daemon running](../remote-requirements.md#keep-the-daemon-running)). Otherwise press **Start daemon** on its section, or run `dot-agent-deck connect <name>`, then press **Reconnect**.

When the reason ends with `and it is still the daemon that was asked to restart`, the old daemon never stopped. Press **Upgrade** again, or run `dot-agent-deck daemon restart` on that machine and press **Reconnect**.

## Upgrade the CLI and the daemon on this machine

Three things on this machine can fall behind: the desktop app, the `dot-agent-deck` CLI on your `PATH` (which the TUI, your commands and agent hooks run), and the daemon. The Dashboard's **Local daemon** section offers **Upgrade** whenever the CLI or the daemon is behind, or, on Linux, the resource collector beside a current CLI; hovering it names everything it covers. When the app is behind, the Dashboard banner and the rail's upgrade button run this same upgrade ([Desktop App → Upgrade the app](index.md#upgrade-the-app)).

**Upgrade** goes through up to three steps, in order:

1. **The app, when it is behind and can upgrade itself.** **Cancel** here ends everything. Once the app is replaced, the dialog offers the CLI if it is behind and ends with **Relaunch**; the relaunched app restarts an older daemon.
2. **The CLI, when it is behind.** The dialog shows how it was installed and what upgrading does: `brew upgrade` for Homebrew, a checked download for a downloaded binary, or the command to run where the app cannot do it (for example, a Nix install). Upgrading the CLI does not restart the daemon, so agents keep running. Once it is installed, restart agents that were already running so they use the new hooks ([Upgrading → Your agents' hooks after an upgrade](../upgrading.md#your-agents-hooks-after-an-upgrade)); [What you see on each outcome](index.md#what-you-see-on-each-outcome) explains each result.
   When the CLI is current but the [resource collector](../telemetry-resources.md) in its directory is behind, this step offers the collector alone, as **Upgrade the resource collector on this machine**: it is checked and replaced the same way, and the CLI and the daemon are left as they are ([Upgrading → The resource collector after an upgrade](../upgrading.md#the-resource-collector-after-an-upgrade)).
3. **The daemon, when it runs an older release than the app.** It is [restarted onto the app's version](#restarting-the-daemon-onto-the-apps-version). After an upgraded CLI this starts on its own; otherwise it asks `Upgrade the daemon on this machine?` first.

Upgrade a CLI that is behind rather than leaving it: a TUI started from it restarts the daemon onto its older version, and agent hooks may run its older copy.

**In the TUI**, the CLI and the local daemon are the same binary. Its upgrade dialog (`u`) offers the CLI, after the desktop app when that is behind too; the next start of the TUI restarts a daemon running another version, asking first when agents run ([Upgrading → Upgrade from the TUI](../upgrading.md#upgrade-from-the-tui)).

### Restarting the daemon onto the app's version

When the daemon on this machine runs an older release than the app, for example after you updated the app, the app restarts the daemon onto its own version, using the daemon that came with the app (nothing is downloaded). It does this at start or while open, while connected to the local daemon:

- **Nothing running on the daemon**: it restarts without asking, and the dialog ends with **Daemon upgraded**, such as `The daemon on this machine now runs 0.47.0 (it was 0.46.0).`
- **Agents or orchestration roles running**: it lists what the restart would stop and asks, as the remote [Upgrade](#upgrade-a-remote-daemon) does. **Restart now** stops them and restarts; **Keep current daemon** (the default; `Escape` too) keeps the old daemon and your agents.

It asks once per daemon version while the app is open, and waits while an agent's pane or **New agent** is open. To upgrade sooner, press **Upgrade** on the **Local daemon** section (the **Daemon** selector must show **This machine** or **All daemons**). A daemon from a release before 0.46.0 is restarted only when nothing runs on it. A local daemon the app cannot work with shows **Incompatible daemon** with **Replace daemon**, which restarts it the same way ([Installation → Keep the app and the daemon on the same release](../installation.md#keep-the-app-and-the-daemon-on-the-same-release)).

The dialog ends with one of the titles in the [Upgrade a remote daemon](#upgrade-a-remote-daemon) table; **No daemon was running** means the daemon stopped before the restart, so press **Start daemon**.

In the TUI, `dot-agent-deck` restarts a daemon from a different build when it starts; with agents running it prints `Daemon version mismatch` and the agents a restart would stop. Press `S` to restart, or any other key to attach to the current daemon ([Upgrading](../upgrading.md)).

**Check it worked:** the **Local daemon** section lists its agents and no longer offers **Upgrade**. If it still does, hover it: what it names is still behind, such as a CLI Homebrew does not offer the new release for yet.

## Rename a remote daemon

In **Settings → Daemons**, choose the daemon, change **Daemon name**, and press **Rename**. The name is saved to `remotes.toml`, so `dot-agent-deck connect <new name>` works straight away. If the daemon was changed or removed elsewhere since the app showed it, nothing is renamed and the app shows the current list.

## Remove a remote daemon

In **Settings → Daemons**, press the trash icon beside the daemon. This removes its `remotes.toml` entry, as `dot-agent-deck remote remove <name>` does, so `dot-agent-deck connect` and `remote list` forget it too. Nothing changes on the host: the binary, the hooks and a running daemon stay. If another program changed the same entry since the app loaded the list, the app refuses the save and shows the current list.

## Limits

- Remote daemons need macOS or Linux on the computer running the app.
- Entries in `remotes.toml` of a type other than `ssh`, or with values the app's ssh validation refuses, are left out of the app's list and untouched in the file.

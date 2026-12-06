# Daemons

The desktop app of DOT Deck (`dot-agent-deck`) can watch several daemons at once: the one on this machine and remote ones reached over ssh. To put the deck on another machine and add it, press **Add a deck** at the bottom of the Dashboard; this page also covers starting, stopping and upgrading a daemon from the app.

The TUI attaches to one daemon at a time and reaches a remote one with `dot-agent-deck connect` (see [Remote Environments](../remote-environments.md)), so watching several daemons on one dashboard is a desktop app feature. Setting up a deck on another machine is not: the agent that does it for you starts from the desktop app, the TUI and the CLI alike ([Add a deck on another machine](#add-a-deck-on-another-machine)). From a terminal, `dot-agent-deck remote add <name> <user@host>` registers a host by hand, and the app lists it too. The app picks up a host registered from a terminal within a few seconds.

The **Add a deck** button, the Daemon selector's **Add a deck…** entry and the voice command "add a deck" use the word *deck* for a whole installation on a machine; everywhere else the app calls the process that runs your agents there a *daemon*, as this page does.

The app shares its list of remote daemons with the CLI: both read and write `remotes.toml` in `~/.config/dot-agent-deck/` (or the file `DOT_AGENT_DECK_REMOTES` names). So a host registered with `dot-agent-deck remote add` is already in the app's list, and a daemon added in the app is listed by `dot-agent-deck remote list`. The app shows only `ssh` entries.

## Choose which daemons the Dashboard shows

The **Daemon** selector under the Dashboard's title chooses what the Dashboard shows, and the choice is saved:

- **All daemons**: every daemon at once, one section each. The **DAEMONS** count under the counters button at the top then says how many of them answered, and the button itself shows a red count, such as `2/3 daemons`, when some did not.
- **This machine**: the daemon on this computer, at the same default address the TUI uses. This is the default. If you point the TUI at another socket with `DOT_AGENT_DECK_ATTACH_SOCKET`, launch the app with the same variable.
- One entry per remote daemon, called by its name: the same name `dot-agent-deck connect <name>` takes. A daemon with no usable name is called by its user, host and port (the port only when it is not 22).

Its last entry, below a line, is **Add a deck…**, which does what the Dashboard's **Add a deck** button does ([Add a deck on another machine](#add-a-deck-on-another-machine)). Daemons are edited and removed in **Settings → Daemons**, which also adds a daemon whose deck is already installed ([Watch a daemon on another machine](#watch-a-daemon-on-another-machine)).

## Add a deck on another machine

To put the deck on another machine and add it to your Dashboard, press **Add a deck** at the bottom of the Dashboard. The button is always there, however many daemons you have added. With [voice control](voice.md) on, saying "add a deck" does the same, and naming the agent, such as "add a deck using codex", starts that agent without the picker when it is installed on this machine; when it is not, the picker opens and says so.

**Add a deck** does not open a form. It starts an agent in a pane on **this** machine's daemon, briefed to do the job with you, because this machine has the ssh keys, ssh config and network (Tailscale, for example) you will reach the new deck through. Which agent starts:

- the daemon's `default_command`, when one is set ([Configuration](../configuration.md)), without asking;
- otherwise the agent installed on this machine, when the app finds exactly one (Claude Code, OpenCode, Codex, Devin, Antigravity or Pi);
- when it finds several, a short picker with one button per agent. The app remembers your choice and has it already selected next time;
- when it finds none, a message saying so, pointing to installing an agent and to `dot-agent-deck remote add` as the manual route.

When the Daemon selector shows one remote daemon only, **Add a deck** asks you to choose **This machine** or **All daemons** first, because the agent runs on this machine's daemon. When this machine's daemon is from a release that cannot start the agent, it says to upgrade it.

The picker always offers **Other…**, where you type the command yourself, for example a launcher such as `devbox run agent` that the app cannot find on its own. The app checks that an agent is installed, not that it is logged in, and an agent that is not logged in asks you to. If it opens a sign-in in your browser, finish it there. Never type an API key, token, password or recovery code into the agent's pane, where the agent can read it: when an agent asks for one, quit it, sign it in from your own separate terminal, and start it again. Don't put a key or token in the **Other…** command either, since other programs running as you, the agent included, can read a command line; set it up in your own terminal so the agent finds it without the command naming it.

The agent then works with you in its pane:

1. It asks for the machine's address, the user to log in as, a name for the deck, and anything else you want done while it is at it, such as "also add it to Tailscale".
2. It gets ssh to the machine working and installs the deck with `dot-agent-deck remote add`, the same command you would run by hand, with the daemon set up as a service there. What a machine needs around that differs (joining a Tailscale network, turning on Remote Login on a Mac, an ssh key, an agent CLI on the host), and the agent works it out with you.
3. It stops and tells you what to do whenever only you can do it. Anything that asks for a password, a passphrase or a `sudo` answer (installing your ssh key with `ssh-copy-id`, for example) it gives you as a command to run in your own terminal, outside the app, and waits for you to say it is done: a secret typed into the agent's pane would reach the agent. The same goes for a login link such as Tailscale's and for a macOS permission prompt. When the machine cannot be reached yet, it tells you what to do on that machine first.
4. It checks the new deck with `dot-agent-deck remote test`, which runs the same checks as **Test connection** and saves where the daemon listens, and tells you it is added. The app shows the new deck within a few seconds, without a restart.

**Check it worked:** the new deck is listed in the Dashboard's **Daemon** selector under the name you gave it, and its section on the Dashboard lists its agents or **No agents are running yet**. Close the agent's pane when you are done.

The same agent starts from the TUI and the CLI, for setting up a machine you will reach with `dot-agent-deck connect`:

- **TUI:** press `Ctrl+n` and choose **add a deck** on **Mode**. It starts what **Command** holds; left empty, the daemon's `default_command`, or `claude` when none is set, as for **schedule** and **dispatcher**. It runs in the directory you chose, and **Name** changes to `add a deck`, the name the **Add a deck** button gives its agent, unless you typed one.
- **CLI:** run `dot-agent-deck remote setup`. It starts the agent on the daemon already running on this machine, in your home directory, and prints where to find its pane; with no daemon running it says so and starts nothing. `--command <cmd>` names the command that starts the agent. Without it, the CLI starts the daemon's `default_command` when one is set, else the one supported agent installed here; with several installed it lists them and asks for `--command`, and with none it says so and points to the installation docs and to `dot-agent-deck remote add`.
- **desktop New agent:** the **add a deck** chip on **Mode** ([New Agent](new-agent.md)) starts it in the directory you chose, with **Command** as you set it, and changes **Name** to `add a deck` unless you typed one.

A deck added this way is installed by the deck, so `dot-agent-deck remote list` shows its version and `remote upgrade` and the app's **Upgrade** keep it current. To change its details later (name, key file, jump host, socket), use **Settings → Daemons**, as for any other daemon.

## Watch a daemon on another machine

The app reaches a remote daemon through an ssh tunnel, using the `ssh` program on this computer and your ssh config. [**Add a deck**](#add-a-deck-on-another-machine) installs the deck on a new host and adds it for you. The steps below add a host where the deck is already installed, by hand; the add form does not install anything, so install the deck there first. Once the deck is installed there, the app can [start its daemon](#start-a-daemon-from-the-app) and [upgrade it](#upgrade-a-remote-daemon).

1. **Make ssh to the host work without a prompt, with its host key already trusted.** The app cannot answer ssh's questions, so a password prompt fails the connection. So does a host key this computer's ssh does not trust yet, even when your ssh config would accept a new one on its own: the app has no first-use acceptance, and connects only to a host whose key verifies against the trust sources your ssh config sets up: its known-hosts files (a host certificate authority listed there included) or a `KnownHostsCommand`, both to watch its daemon and to start one. Check from a terminal: with the usual known-hosts setup, connect once with `ssh <user>@<host>` and accept the host key if asked, then `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes <user>@<host> true` must exit 0 without asking anything.
2. **Install the deck on the host.** See [What a remote daemon must already have](#what-a-remote-daemon-must-already-have).
3. **Add the daemon in the app.** Open **Settings** in the rail, choose **Daemons** and press **Add a daemon**.

   Fill in the fields ([the field table](#the-fields-of-a-remote-daemon)), check the **Daemon name** the app suggests or type your own, and press **Add this daemon**. The daemon is added and chosen, and the Dashboard shows it; from then on, changes to its fields are saved in **Settings → Daemons** as you make them. A host you registered with `dot-agent-deck remote add` is already listed, and the app picks up one registered from a terminal within a few seconds.
4. **Press Test connection.** It is in **Settings → Daemons**: open **Settings** in the rail, choose **Daemons**, and choose the daemon you added (it is already chosen when you added it there). **Test connection** checks the daemon and, when **Daemon socket** is empty, finds the socket path on the host and saves it once a daemon answers there; when none answers, it saves nothing, so start the daemon on the host and test again. From a terminal, `dot-agent-deck remote test <name>` runs the same checks, and saves the socket it finds once a daemon answers there ([Remote Environments → Test a remote](../remote-environments.md#test-a-remote)).
5. **Choose the daemon** in the Dashboard's **Daemon** selector, or choose **All daemons**.

**Check it worked:** **Test connection** reports `<daemon> answered and is compatible with this app.`, and on the Dashboard the daemon's section lists its agents (or **No agents are running yet**) instead of a title such as **Daemon disconnected**.

### The fields of a remote daemon

A remote daemon has these fields:

| Field | What it is | Required |
| --- | --- | --- |
| **Daemon name** | What the app calls the daemon, and the name `dot-agent-deck connect <name>` takes. The app suggests one from the host and user. | No, empty takes the suggested name |
| **Host** | The host name or address to ssh to. | Yes |
| **User** | The ssh user. Empty takes it from your ssh config. | No |
| **Port** | The ssh port, 1 to 65535. | No, `22` by default |
| **Key file** | The ssh identity file to offer (`ssh -i`), as a path starting with `/` or `~/`, for example `~/.ssh/id_ed25519`. Empty uses ssh's defaults. | No |
| **Jump host** | The name of a `Host` block in your `~/.ssh/config` to connect through (`ssh -J`). The jump host's own address, user and key stay in that config. | No |
| **Daemon socket** | The path of the daemon's attach socket on the host. Leave it empty: **Test connection** finds it and fills it in once the daemon answers there. | No |

A field whose value the app refuses (a character ssh would misread, a key path that is not absolute) shows the problem under it, and **Test connection** stays disabled until it is fixed. A **Daemon name** the app cannot use, such as one another daemon already has, is refused with the reason under the field; a daemon you were adding stays on screen so you can pick another name.

## Test connection

**Test connection** checks the chosen daemon and says what it found in one sentence, with a command to run when there is one. A line under the sentence can carry the exact versions or the error behind it, which is what to include in a bug report. It works for **This machine** and for each remote daemon; **All daemons** has nothing to test, so choose one daemon first.

| Result | What to do |
| --- | --- |
| `<daemon> answered and is compatible with this app.` | Nothing: the daemon is ready. |
| `This daemon is older than this app. The app has not connected, because it could misread …` (or `This app is older than the daemon. …`) | Update the older of the two so both run the same version. For a remote daemon older than the app, the Dashboard offers **Upgrade** ([Upgrade a remote daemon](#upgrade-a-remote-daemon)). Until then the Dashboard offers **Connect anyway**, which uses the daemon as it is until you quit the app. It applies to the whole app session: until you quit, any other daemon the app would refuse for the same reason is used too, on any deck. |
| `This daemon is older than this app, and the two cannot work together.` (or `This app is older than the daemon, …`) | Update the older of the two so both run the same version; for a remote daemon older than the app, press **Upgrade** on the Dashboard ([Upgrade a remote daemon](#upgrade-a-remote-daemon)). Nothing overrides this. |
| `This daemon and this app are different versions. …` | Each has changes the other lacks, which usually means two development builds. Run the same version of both. |
| `The daemon turned this app away.` | Test again in a moment. If it keeps happening, restart the daemon on its host. |
| `The ssh connection to <daemon> works, but nothing is listening on its daemon socket over there.` | Start a daemon on the host ([Start a daemon from the app](#start-a-daemon-from-the-app)), then test again. |
| `No daemon answered at <daemon>. Start DOT Deck on this machine, then test again.` | For **This machine**: start a daemon here, for example with `dot-agent-deck`. |
| `This machine has not verified <daemon>'s host key.` | Run the `ssh` command shown under it once in a terminal, accept the key, then test again. |
| `ssh reached <daemon> and the login was refused.` | Check **User** and **Key file**, and that the key is loaded in your ssh agent if it has a passphrase. |
| `ssh could not reach <daemon>.` | Check **Host**, **Port**, **Jump host** and your network. |
| `The ssh tunnel to <daemon> could not be established.` | Read the detail the test shows. `dot-agent-deck remote doctor <name>` diagnoses the ssh setup of a host registered with the CLI. |
| `<daemon> has no daemon socket path yet, and this test could not discover one.` | Check that `dot-agent-deck` is installed on the host, in `~/.local/bin`, on its `PATH` or in a Homebrew `bin` directory, and that a daemon is running there; or fill in **Daemon socket** yourself. |
| `No ssh program was found on this machine, so no remote daemon can be reached.` | Install an OpenSSH client. |

A test also lists what your ssh config adds to the tunnel (for example port forwards) and where host keys are checked against (known-hosts files, or a `KnownHostsCommand`), because the tunnel carries those for as long as it is open.

## What a remote daemon must already have

1. **DOT Deck installed on the host.** From a machine with the CLI, `dot-agent-deck remote add <name> <user@host>` installs `dot-agent-deck` into `~/.local/bin` on the host, sets up the agent hooks, and registers the host in `remotes.toml`, so it then appears in the app too. [Remote Environment Requirements](../remote-requirements.md) and [Remote Recipes](../remote-recipes.md) cover what the host needs. For the app to start the daemon there, the host's login shell must be a POSIX shell such as `bash` or `zsh`.
2. **A daemon running on it, when you want one to stay up.** The app's [Start daemon](#start-a-daemon-from-the-app) starts one whenever you need it. A daemon exits about 30 seconds after its last client disconnects when it has no agents and no enabled schedules, so a daemon started and left alone does not stay up. To keep one up, either keep agents running on it (start them with `dot-agent-deck connect <name>` and detach, or from the desktop app while the daemon is up), or run it with the idle shutdown turned off, on the host:

   ```bash
   DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 nohup ~/.local/bin/dot-agent-deck daemon serve >/dev/null 2>&1 &
   ```

   To have it come back after a logout, a crash or a reboot, run it as a service: `dot-agent-deck daemon install` on that machine sets one up ([Run the Daemon as a Service](../daemon-service.md)).

While the desktop app is connected to a daemon, that connection counts as a client, so the daemon does not idle out under it.

## Start a daemon from the app

When a daemon is not running, the app starts it for you, on this machine or on a remote host. You do not need the `experimental` flag for this. The TUI has no button for it because it does this on its own: `dot-agent-deck` starts the daemon on this machine when none is running, and `dot-agent-deck connect <name>` starts the one on a remote host.

1. On the Dashboard, find the daemon's section. It says **Daemon disconnected**, with a sentence saying why.
2. Press the one button the section offers:
   - **Start daemon**, when no daemon is running there. The sentence reads `No daemon is running on this machine.`, or names the remote host, such as `No daemon is running on deploy@build-box:2222.`
   - **Reconnect**, when a daemon is running there but the app is not connected to it, or when the app cannot tell, for example because the host cannot be reached. The sentence says which. It reconnects this daemon only and leaves the other daemons' sections as they are; **Refresh** at the top of the Dashboard reconnects every daemon.
3. For **Start daemon**, the app asks first and names the machine the daemon will start on. Press **Start daemon** in that dialog; the button reads **Starting…** until the daemon answers, and **Cancel** starts nothing.

**Check it worked:** the section lists the daemon's agents, or **No agents are running yet**, and the **DAEMONS** count under the counters button at the top counts it among the daemons that answered.

A remote daemon's section reads `Checking whether a daemon is running on <host>.` with **Reconnect** for a few seconds after it first appears, while the app asks the host over ssh; it then shows **Start daemon** if nothing is running there. The app starts a remote daemon over ssh with the daemon's settings in **Settings → Daemons**, so it listens at that daemon's **Daemon socket** and the app finds it.

A daemon started from the app follows the same rule as any other: it stays up while the app is connected, an agent runs on it or a schedule is enabled, and it exits about 30 seconds after its last client leaves when it has none of those. To keep one up regardless, see [What a remote daemon must already have](#what-a-remote-daemon-must-already-have).

### When Start daemon fails

The section shows why, under its message; **Technical details** under it holds what went wrong underneath, such as the error the daemon failed to start with or what ssh printed. The usual reasons:

| Message | What to do |
| --- | --- |
| `The app cannot reach <host> over ssh. Check that the host is up and reachable from this machine.` | Check the host is up, and that `ssh <user>@<host>` works from this computer. |
| `ssh could not log in to <host>. …` | Check the key in this daemon's settings, or your `~/.ssh/config`; `ssh -o BatchMode=yes <user>@<host> true` must work without a prompt. |
| `The ssh host key of <host> is not trusted yet. …` | The app uses only a host key that verifies against your ssh config's trust sources (known-hosts files or a `KnownHostsCommand`), and does not accept a new one on first use even when your ssh config would. Run the command the message names once in a terminal, check the key and accept it, then try again. |
| `dot-agent-deck is not installed on <host>. …` | The app looked in `~/.local/bin` and for a Homebrew install on the host. Install it there with Homebrew (`brew install vfarcic/tap/dot-agent-deck`), or run `dot-agent-deck remote add <name> <user@host>` from a terminal, then press **Start daemon** again. |
| `The dot-agent-deck on <host> is too old to report whether its daemon is running. …` | Upgrade it with `dot-agent-deck remote upgrade <name>`. |
| `The app could not read this deck's entry in the deck list (remotes.toml), so it does not know which dot-agent-deck to run on <host>.` | Check that the daemon is still listed by `dot-agent-deck remote list` and that its entry in `remotes.toml` is valid; **Technical details** says what the app could not read. |
| `The daemon was started on <host> but did not answer at <socket> within 25s. …` | The daemon started, but not where the app looks for it. Check that **Daemon socket** in this daemon's settings is where its daemon listens; clearing it and pressing **Test connection** finds the path. |
| `Could not start the daemon on this machine.` or `The daemon was started on this machine but did not answer at <socket> in time.` | Open **Technical details** for the error. To see everything the daemon prints, start one from a terminal with `dot-agent-deck daemon serve`; [Troubleshooting](../troubleshooting.md) covers the common causes. |
| `The daemon is running on <host>, but the app could not connect to it: …` | Press **Reconnect**. If it keeps happening, press **Test connection** and follow what it says. |

## Stop a daemon

Each daemon's section on the Dashboard has a **Stop daemon** button while that daemon answers, whichever daemon the **Daemon** selector shows. It stops that daemon, on this machine or on a remote host. You do not need the `experimental` flag for this.

1. On the Dashboard, press **Stop daemon** on the daemon's section header.
2. The app asks first, naming where the daemon runs (`Stop the daemon on this machine?`, or the remote's name) and how many agents it reports running. Press **Stop daemon** in that dialog; **Cancel** stops nothing.

The next time that daemon starts, it brings back on its own the agents it can ([Interrupted Work → What comes back on its own](../interrupted-work.md#what-comes-back-on-its-own)), so agents that would come back with their conversation do not hold the stop up. The stop is refused while agents that would start over or not come back, or an orchestration, are running on that daemon. The daemon and its agents keep running, and the dialog turns into `Stop refused`, the same as the TUI's **Stop** when it is refused:

- the daemon's reason, such as `daemon has 1 managed agent(s) running; pass --force to terminate them`;
- one line for each agent that holds the stop up, with what would become of it, such as `reviewer — will not come back`, and why where the daemon can say;
- `To stop anyway, run: dot-agent-deck daemon stop --force`.

Press **OK** to close it. Then close those agents ([Dashboard → Closing agents and orchestrations](dashboard.md#closing-agents-and-orchestrations)) and press **Stop daemon** again, or, if you accept that they start over or stay listed, run that command in a terminal on the daemon's computer. The app has no button that stops anyway.

When the daemon on this machine does not answer whether a stop is safe, the app stops nothing and shows `The deck could not check whether a stop is safe, so it stopped nothing.` with the same command, as the TUI's **Stop** does. A remote daemon of release 0.44.0 to 0.46.0 gets the same answer: the app stops nothing. Stop it from a terminal on its machine with `dot-agent-deck daemon stop`, or [upgrade it](#upgrade-a-remote-daemon).

**Check it worked:** the section shows **Daemon disconnected**, with **Start daemon** to start it again ([Start a daemon from the app](#start-a-daemon-from-the-app)). A remote daemon that is still closing after a few seconds is reported as still shutting down; its section turns to **Daemon disconnected** once it has gone.

A remote daemon whose release is too old to be stopped from the app shows **Stop daemon** greyed out, and hovering it says so. Stop it from a terminal on its machine with `dot-agent-deck daemon stop`, or [upgrade it](#upgrade-a-remote-daemon).

The TUI works with one daemon at a time, so it has no control for a daemon on another machine. Quitting it with **Stop** stops the daemon it is attached to ([Session Management](../session-management.md)), and `dot-agent-deck daemon stop` stops the one on this machine.

## Upgrade a remote daemon

When a remote daemon runs an older release than the app, the app offers **Upgrade** for it. It installs the app's version on that machine and restarts the daemon onto it, without leaving the app. It is the same upgrade as `dot-agent-deck remote upgrade <name>` in a terminal ([Upgrading a Remote → Upgrade one remote](../remote-upgrade.md#upgrade-one-remote)): the same question when agents are running, and the same results.

**Where it appears:**

- On the Dashboard, on the daemon's section header, when the daemon is connected. Hovering it shows both versions.
- In the **Incompatible daemon** note, when the app has refused the daemon because it is older, beside the note's other buttons.

It does not appear when the daemon runs the same release as the app, when the daemon is newer than the app (upgrade the app instead, with its own upgrade button; see [Desktop App → Upgrade the app](index.md#upgrade-the-app)), or when the app could not learn the daemon's version. For this machine, the **Local daemon** section's **Upgrade** can first offer to upgrade the app and the CLI; restarting the daemon itself uses the daemon that came with the app and downloads nothing, and the app does that by itself when it finds an older daemon. See [Upgrade the CLI and the daemon on this machine](#upgrade-the-cli-and-the-daemon-on-this-machine).

**What happens when you press it:**

1. A dialog says what it will do, for example `This installs 0.45.0 on build-box (its daemon runs 0.44.0 now) and restarts the daemon onto it.` Press **Upgrade**, or **Cancel** to do nothing.
2. The dialog shows its progress: **Installing the new version**, **Restarting the daemon**, **Checking the new daemon answers**.
3. If agents or orchestration roles are running on that daemon, the dialog stops before restarting, asks **Restart and stop these?** and lists every one the restart would stop, by name, with its pane and directory where the daemon knows them, and what becomes of it once the daemon starts again, such as `back with its conversation, waiting for you` ([Interrupted Work → Before you stop, restart or upgrade](../interrupted-work.md#before-you-stop-restart-or-upgrade)).
   - **Restart now** stops exactly those and restarts the daemon onto the new version.
   - **Keep current daemon**, the default, stops nothing: the new version stays installed, the old daemon keeps running your agents, and it runs the new version the next time it restarts. Closing the dialog or pressing `Escape` at this point is the same as **Keep current daemon**.
   - If what is running changes while you decide, nothing is stopped and the dialog shows the new list and asks again.

   With nothing running, there is nothing to ask, and the daemon restarts straight away.

   Once the daemon has agreed to restart, it starts no new agents: **New agent** on that daemon, or a start from a terminal, fails with `the daemon is restarting; start the agent again once it is back`. Start it again once the upgrade has finished.
4. The dialog ends with what happened, in one of these forms:

| Title | What it means | What to do |
| --- | --- | --- |
| **Daemon upgraded** | The daemon now runs the app's version. The dialog lists anything the restart stopped. The panes you had open on that daemon's agents close. | Nothing. Start new agents with **New agent**. |
| **Daemon kept running** | The new version is installed, and the daemon keeps running the old one with the listed agents, because you chose to keep it, or because what was running kept changing while you were asked. | Press **Upgrade** again when those agents have finished. |
| **Installed — the daemon could not restart itself** | The new version is installed, but the running daemon is from a release that cannot be asked to restart, so it keeps running the old version. | Do what the dialog says: from a terminal, `dot-agent-deck connect <name>` and accept its restart prompt, or `dot-agent-deck daemon restart` on that machine. Once the daemon runs this release or a later one, it can restart itself. |
| **Installed — the daemon was not restarted** | The version that landed is older than this upgrade support, which can happen with a Homebrew install whose tap has an older release, so it could not restart the daemon. Nothing was stopped, and the daemon keeps running. | From a terminal, `dot-agent-deck connect <name>`: the TUI on that machine restarts the daemon onto the installed version, asking first when agents are running. |
| **Installed — no daemon was running** | Nothing was running there, so nothing was restarted. | Press **Start daemon** on its section of the Dashboard ([Start a daemon from the app](#start-a-daemon-from-the-app)); it runs the new version. |
| **Another restart is already running** | Someone else, from a terminal or another app, is restarting the same daemon. | Press **Reconnect** in a moment. |
| **Upgrade failed** | A step failed, and the dialog says which one and why. When the install failed, the old daemon keeps running; if the new version landed before a later step failed (reinstalling the hooks, or recording it in the deck list), the dialog says it is installed. When the restart failed, the new version is installed and the old daemon keeps running, unless the dialog says it `may have stopped`. | Fix what the reason names, then press **Upgrade** again. `dot-agent-deck remote doctor <name>` diagnoses the ssh setup and the install of a host. If it failed while checking the restarted daemon, see [Restarted, but the new daemon did not answer](#restarted-but-the-new-daemon-did-not-answer). |
| **Upgrade stopped unexpectedly** | The upgrade stopped before it could report how far it got, so the new version may or may not be installed, and the daemon may or may not have restarted. The panes you had open on that daemon's agents close. | Press **Reconnect** to see which daemon is answering now, then press **Upgrade** again if it still runs the old version. |

Two **Upgrade failed** reasons need more than a retry:

- **`was replaced`**: the new binary was put in place but did not pass its version check. The dialog names what is installed now: the version the check read, or `An unverified build`.
- **`may have stopped`**: the daemon's answer to the restart never arrived and the old daemon no longer answers. Press **Reconnect** to see what is running now.

**Check it worked:** the daemon's section shows its agents again (or **No agents are running yet**) and no longer offers **Upgrade**.

The app installs over ssh from this computer, the way `remote upgrade` does, so the host needs what `remote add` needs: `curl` to download the release, or a Homebrew install of the deck, which it then upgrades with `brew` ([Remote Environment Requirements](../remote-requirements.md)). If the daemon is no longer in the deck list (`remotes.toml`), for example because it was removed with the CLI, the app says so and suggests `dot-agent-deck remote add`, or `dot-agent-deck remote upgrade` from a terminal. Pressing **Upgrade** again while an upgrade of the same daemon is running is refused.

### Upgrade all remote daemons

When at least one remote daemon runs an older release than the app, the Dashboard's top bar shows **Upgrade all**. It upgrades every remote daemon on the deck list that is older than the app, one after another, in one dialog titled **Upgrade all daemons**. It is the same batch as `dot-agent-deck remote upgrade --all` in a terminal and the TUI's `U` ([Upgrading a Remote → Upgrade every remote at once](../remote-upgrade.md#upgrade-every-remote-at-once)): the same checks, the same question for each busy daemon, and the same words for each result.

1. The dialog says `Checking every remote deck on the deck list…`, then lists each remote with what will happen to it, for example `build-box: Will be upgraded from 0.44.0 to 0.45.0.`, `pi: Skipped: already runs 0.45.0.` or `laptop: Failed: it could not be checked: …`. Below the list it asks `Upgrade 2 daemons? Each daemon with agents or orchestration roles running asks before it stops any.` **Cancel** has the focus; press **Upgrade** to start. When nothing is older, it says **Nothing to upgrade.** and offers only **Close**.
2. Each remote's line shows its progress as it is upgraded (`Upgrading: installing the new version…`, `restarting the daemon…`, `checking the new daemon answers…`), and the remotes still to come read `Waiting to be upgraded.`
3. A remote with agents or orchestration roles running asks before stopping any: `Restarting the daemon on build-box stops 2 agents and 1 orchestration role:`, then each one by name. **Keep current daemon** has the focus and leaves that remote on its old version with the new one installed; **Restart now** stops exactly what is listed. `Escape` keeps, too. Either way, the next remote starts.
4. **Stop after this daemon** (or `Escape` while nothing is being asked) lets the remote being upgraded finish and starts no other; those read `Not started: you stopped the upgrade before it reached this deck.`
5. At the end the dialog shows a headline such as `Upgrade all: 1 upgraded, 1 kept running, 1 failed of 3 remote decks.` and one line per remote: **Upgraded**, **Kept running**, **Skipped** or **Failed**, each with the reason. Press **Close**.

A remote that fails does not stop the others; read its line, fix what it names, and press that remote's own **Upgrade**, or **Upgrade all** again. The daemon on this machine is not part of the batch: the app upgrades it by itself when it finds an older one ([Upgrade the CLI and the daemon on this machine](#upgrade-the-cli-and-the-daemon-on-this-machine)). While a remote is part of a running Upgrade all, its own **Upgrade** is refused until the batch is done. **Upgrade all** is not available by voice, like **Upgrade**: it restarts daemons and their agents.

### Restarted, but the new daemon did not answer

`It failed while checking the restarted daemon: restarted, but the new daemon did not answer within 20s` means the old daemon stopped and its replacement did not come up in time. If a systemd user service runs the daemon on that machine, systemd normally starts the new one itself: check that the unit keeps `Restart=on-failure` and run `systemctl --user restart dot-agent-deck.service` there ([Keep the daemon running](../remote-requirements.md#keep-the-daemon-running)). Otherwise, press **Start daemon** on its section of the Dashboard ([Start a daemon from the app](#start-a-daemon-from-the-app)), or run `dot-agent-deck connect <name>`, which starts one, and press **Reconnect**.

When the reason ends with `and it is still the daemon that was asked to restart`, the old daemon agreed to restart but never stopped, and nothing replaced it. Press **Upgrade** again, or run `dot-agent-deck daemon restart` on that machine and press **Reconnect**.

## Upgrade the CLI and the daemon on this machine

Three things on this machine can fall behind: the desktop app, the `dot-agent-deck` CLI on your `PATH`, which the TUI, your terminal commands and agent hooks run, and the daemon. The **Local daemon** section of the Dashboard offers **Upgrade** whenever the CLI or daemon is behind, as a remote daemon's section does for that machine. Its name and hover text name everything it covers, including the app when that comes first. When the app itself is behind, the banner at the top of the Dashboard and the rail's upgrade button appear too, and they run this same upgrade, starting with the app ([Desktop App → Upgrade the app](index.md#upgrade-the-app)).

**Pressing Upgrade on the Local daemon section** goes through up to three steps, in this order:

1. **The app, when it is behind and can upgrade itself**, or was upgraded and waits for a relaunch. The dialog shows the app first, even when the CLI is current or not installed. When the CLI is behind too, the dialog says `DOT Deck itself is behind too, so it comes first, then the CLI, …`. **Cancel** on the app's question ends everything, having changed nothing.
   - Once the app is replaced, the dialog asks about the CLI when that is behind, and ends with **Relaunch** instead of restarting the daemon: the relaunched app restarts an older daemon on this machine onto the new release ([Restarting the daemon onto the app's version](#restarting-the-daemon-onto-the-apps-version)).
   - If the app's upgrade fails, a CLI that is behind is still offered, and the daemon step follows, asking first; with no CLI step, **Close** ends the upgrade without restarting the daemon.
   - An app that cannot upgrade itself, such as one in a folder you cannot write, is left to the banner's dialog, which says what to do; this section then covers the CLI and the daemon only.
2. **The CLI, when it is behind.** The dialog shows how it was installed and what upgrading it does: `brew upgrade` for Homebrew, a checked download for a downloaded binary, or the command to run where the app cannot do it. Below the plan it says what follows: `Upgrading the CLI does not restart the daemon on this machine, so its agents keep running.`, or, when the daemon is behind too, that the daemon is restarted next.
   - **Cancel** has the focus; **Cancel**, `Escape` or a click outside before you press **Upgrade** ends everything, having changed nothing. Press **Upgrade**, then **Close** once the result appears.
   - For a CLI the app cannot upgrade, such as one installed with Nix, the dialog says what to do instead and offers only **Close**, which goes on to the daemon if it is behind; `Escape` or a click outside ends everything.
   - Once the CLI is installed, the result also says what your agents' hooks call now. Restart agents that were already running so they use the new hooks ([Upgrading → Your agents' hooks after an upgrade](../upgrading.md#your-agents-hooks-after-an-upgrade)). The rows for the CLI in [Desktop App → What you see on each outcome](index.md#what-you-see-on-each-outcome) say what each result means.
3. **The daemon, when it runs an older release than the app.** It is restarted onto the app's version ([Restarting the daemon onto the app's version](#restarting-the-daemon-onto-the-apps-version)). After an upgraded CLI this starts on its own, unless the app came first and was not replaced; after a CLI the app could not upgrade, or when only the daemon is behind, it asks first: `Upgrade the daemon on this machine?`, with **Cancel** and **Upgrade**.

When the CLI is a version behind, a TUI started from it restarts the daemon onto its own older version, asking first when agents are running, and agent hooks may run its older copy, so upgrade it rather than leaving it behind.

**In the TUI**, the CLI and the local daemon are the same binary. Its upgrade dialog (`u`) offers the CLI it runs, after the desktop app when the app is behind too, and the CLI's plan says that upgrading does not restart the daemon on this machine, so its agents keep running, and that the next time you start the TUI it restarts a daemon running another version onto its own, asking first when agents are running ([Upgrading → Upgrade from the TUI](../upgrading.md#upgrade-from-the-tui)).

### Restarting the daemon onto the app's version

When the daemon on this machine runs an older release than the app, for example because you updated the app while the daemon kept running, the app restarts the daemon onto the app's version, as the TUI does when it starts. The daemon it starts is the one that came with the app, the same one **Start daemon** starts, so nothing is downloaded or installed.

**What happens when the app finds an older daemon here**, at start or while it is open:

- **Nothing is running on the daemon**: the app restarts it without asking. The **Upgrade** dialog opens on its progress (**Preparing this app's daemon**, **Restarting the daemon**, **Checking the new daemon answers**) and ends with **Daemon upgraded** and both versions, for example `The daemon on this machine now runs 0.47.0 (it was 0.46.0).` Press **Close**.
- **Agents or orchestration roles are running on it**: the dialog says so and lists every one the restart would stop, by name, with its pane and directory where the daemon knows them, the same question the remote [Upgrade](#upgrade-a-remote-daemon) asks.
  - **Restart now** stops exactly those and restarts the daemon onto the app's version.
  - **Keep current daemon**, the default, stops nothing, and the daemon keeps running the older version with your agents. Closing the dialog or pressing `Escape` is the same as **Keep current daemon**.
  - If what is running changes while you decide, nothing is stopped and the dialog shows the new list and asks again.

**In the TUI**, the same happens when `dot-agent-deck` starts and finds a daemon from a different build than its own: with nothing running it restarts the daemon without asking, and with agents running it prints `Daemon version mismatch`, the two builds and the agents a restart would stop. Press `S` to restart the daemon, stopping those agents, or any other key to keep the current daemon and attach to it with your agents intact. [Upgrading](../upgrading.md) covers the TUI's other cases.

The app does this once for each daemon version while it is open, so after **Keep current daemon**, or a restart that failed, it does not ask again until the next time you start the app. If an agent's pane or **New agent** is open when the app finds the older daemon, the dialog waits until you close it. To upgrade sooner, press **Upgrade** on the **Local daemon** section of the Dashboard; hovering it shows both versions.

The restarted daemon sets up the agent hooks again, as every daemon start does.

The daemon's restart applies only while the app is connected to the daemon on this machine, and **Upgrade** appears only while the **Local daemon** section is on the Dashboard, so the **Daemon** selector must show **This machine** or **All daemons**. Nothing happens when the daemon runs the same release as the app or a newer one. A daemon on this machine that the app cannot work with shows **Incompatible daemon** on its Dashboard section with **Replace daemon** instead, which restarts it the same way, whichever daemon the **Daemon** selector shows ([Installation → Keep the app and the daemon on the same release](../installation.md#keep-the-app-and-the-daemon-on-the-same-release)).

A daemon from a release before 0.46.0 cannot be asked to restart. The app restarts it only when nothing is running on it; otherwise the dialog ends with **Daemon kept running** and lists what is running. Stop those agents, or let them finish, then press **Upgrade**.

The dialog ends with one of the titles in the result table of [Upgrade a remote daemon](#upgrade-a-remote-daemon), without the install: **Daemon upgraded**, **Daemon kept running**, **Another restart is already running**, **Upgrade failed** or **Upgrade stopped unexpectedly**, each with what to do. **No daemon was running** means the daemon stopped before it could be restarted; press **Start daemon** on its section of the Dashboard.

**Check it worked:** the **Local daemon** section of the Dashboard lists its agents (or **No agents are running yet**) and no longer offers **Upgrade**. If it still does, hover it: what it names is still behind, for example a CLI that Homebrew does not offer the new release for yet.

## Rename a remote daemon

In **Settings → Daemons**, the **Daemon** row shows each remote daemon's address beside its name. To rename one, choose it, change **Daemon name**, and press **Rename**. The new name is saved to `remotes.toml`, so the CLI uses it straight away: `dot-agent-deck connect <new name>`.

If the daemon was changed somewhere else since the app showed it, for example renamed with the CLI, nothing is renamed: the app says so and shows the list as it is now, and you can rename it again from there. If it was removed, for example with `dot-agent-deck remote remove`, the app says the daemon is no longer listed and drops it from the list.

## Remove a remote daemon

In **Settings → Daemons**, press the trash icon beside the daemon. This removes its entry from `remotes.toml`, so `dot-agent-deck connect <name>` and `dot-agent-deck remote list` no longer know it either. It does nothing on the host: the binary, the hooks and any running daemon stay there. `dot-agent-deck remote remove <name>` does the same from the CLI.

If another program changed or removed the same entry since the app loaded the list, the app refuses the save rather than guess which host you meant; the list is shown as it now is, and you make the change again.

## Limits

- Remote daemons need macOS or Linux on the computer running the app; the ssh tunnel is not available on other platforms.
- Entries in `remotes.toml` of a type other than `ssh`, or whose values the app's ssh validation refuses, are left out of the app's list and left untouched in the file.

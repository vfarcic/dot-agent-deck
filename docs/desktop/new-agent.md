# New Agent

**New agent**, in the desktop app of DOT Deck (`dot-agent-deck`), starts something on a daemon: a single agent, an orchestration from a project's `.dot-agent-deck.toml`, a dispatcher, an agent that helps you write a schedule, or one that adds a deck on another machine. Press **New agent** at the top of the Dashboard, choose a daemon and a directory, and press **Create agent**. It is the desktop counterpart of the TUI's `Ctrl+n` form and offers the same kinds of start, plus **add a deck**, which the TUI's form does not offer.

## Start an agent

1. On the [Dashboard](dashboard.md), press **New agent** at the top, or `Ctrl+N` / `⌘N` (not while an agent pane is open or a text field has focus). A daemon section's own **New agent** button does the same with that daemon already chosen.
2. Under **Daemon**, choose the daemon the agent should run on ([Daemon](#daemon)).
3. Under **Directory**, browse to the directory the agent should work in and press **Use this directory**, or `Space` ([Directory](#directory)).
4. In the form, choose **No mode** under **Mode** for a single agent (in a git repository **Mode** starts on **dispatcher**, one chip to its left), check **Name**, and type the agent's **Command**, for example `claude`.
5. Press **Create agent**.

The agent runs as you, with everything you have on that daemon's machine: [What an agent on your computer or a server can reach](../substrate-credentials.md#what-an-agent-on-your-computer-or-a-server-can-reach).

**Check it worked:** the dialog closes and opens the agent's [pane](dashboard.md#the-agent-pane), and the agent appears as a row in its daemon's section. If the daemon has not listed it within about 12 seconds, the Dashboard says it was started but is not listed yet; press **Refresh**.

To start an orchestration instead, choose a directory tagged **project** in step 3, pick its `Orch: <name>` chip in step 4, and press **Activate orchestration**. Every role starts, in one **ORCHESTRATION** group ([Orchestration](../orchestration.md)).

If you have not approved that orchestration, or its roles changed since you did, **Review project commands** opens first: it lists each role's command, description and prompt and marks `changed` and `new` roles. **Approve and start** approves exactly that text and starts it; **Cancel** or `Esc` starts nothing; `Enter` does not approve. The TUI shows the same review ([Approving Project Commands](../project-trust.md)).

## Daemon

The daemons that can take a new agent are listed, tagged **LOCAL** or **REMOTE**; `j` / `k` or the arrow keys move, `Enter` chooses. A daemon that is not connected, refused as incompatible (unless you chose **Connect anyway**), or unable to list directories is left out, and the Dashboard shows why. When exactly one daemon can take an agent, it is chosen for you.

## Directory

The browser lists directories **on the chosen daemon's machine**, so for a remote daemon you browse the remote host. It opens at that daemon's [`default_dir`](../configuration.md#set-the-directory-new-agents-start-browsing-in) when one is set, and at the daemon user's home directory otherwise.

- A directory holding a `.dot-agent-deck.toml` is tagged **project**. Once you choose it, its orchestrations become Mode chips.
- A symbolic link to a directory is tagged **link**; an agent started there runs in the real directory.
- Type in the filter (or press `/`) to narrow the list by name; in a large directory, the filter searches all of it. **Show hidden** (or `.`) lists directories starting with `.`.

| Key in the list | Does |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move |
| `l`, `Enter`, `→` | Open the highlighted directory |
| `h`, `Backspace`, `←` | Go up to the parent |
| `Space` | Use the directory being shown |
| `/` | Focus the filter |
| `.` | Show or hide hidden directories |
| `Escape` | Clear the filter; with no filter, close the dialog |
| `q` | Close the dialog |

**Show hidden**, **link** rows and the full-directory search need a daemon from v0.43.0 or later. The TUI's directory picker reads the TUI's own machine and leaves out hidden and symlinked directories.

## The form

The form is enabled once a directory is chosen, shown as **Dir**. **Mode** chooses what to start; `←` / `→` move between the chips, in this order:

| Chip | Starts |
| --- | --- |
| **dispatcher** | A dispatcher agent, which starts each piece of work in its own worktree and branch. See [Dispatcher Mode](../dispatcher-mode.md). |
| **No mode** | A single agent running **Command**. |
| `Orch: <name>` | Every role of that orchestration from the project's `.dot-agent-deck.toml`. **Command** is hidden, and the button reads **Activate orchestration**. |
| **schedule** | An agent that helps you write a schedule. See [Schedules](../scheduled-tasks.md). |
| **add a deck** | An agent that installs the deck on another machine and adds it to your Dashboard, asking you for what it needs. The Dashboard's **Add a deck** button starts the same agent with fewer steps, and from a terminal `dot-agent-deck remote setup` does. See [Daemons → Add a deck on another machine](daemons.md#add-a-deck-on-another-machine). |

**Mode** starts on **dispatcher** when the directory is in a git repository and the daemon can start a dispatcher, and on **No mode** otherwise. Until you pick a chip, it follows the directory: choosing one in a git repository selects **dispatcher**, choosing one outside selects **No mode**. A chip you pick stays selected when you choose another directory, unless it is an `Orch: <name>` chip, which belongs to the project you left. A restored draft keeps a Mode you picked; one left on its default follows the directory again. A daemon from an earlier release does not say whether a directory is a git repository, so on it **Mode** starts on **No mode**.

On a daemon in a Kubernetes cluster there is no **Mode**: the form asks for a git **Repository** instead of a directory and starts one agent or one of its teams, after a review, as the TUI's form does ([Start your first agent](../remote-kubernetes.md#start-your-first-agent)).

Two orchestrations with the same name show disabled chips asking you to rename one. A daemon too old to say which schedule and dispatcher agents it can start gets a sentence saying why those chips are missing, and a daemon from a release before **add a deck** does not offer that chip.

**Name** is pre-filled with the directory's name. For an orchestration, a name a live orchestration uses on that daemon is refused, and you are warned when the directory already runs an orchestration on that daemon.

**Command** is what the agent runs, typically `claude`, `opencode`, `pi`, `codex` or `agy` (Antigravity). It is pre-filled from the daemon's [`default_command`](../configuration.md#set-the-command-new-agents-start-with) when one is set, otherwise from the last command started on that daemon from either client. Left empty:

- with **No mode**, it starts the daemon's default shell;
- with **schedule**, **dispatcher** or **add a deck**, it starts the daemon's `default_command`, or `claude` when none is set. The field's placeholder names the command.

With **schedule**, the field is labelled **Authoring agent**: it is the agent that writes the schedule with you, not the command the schedule runs, which you tell that agent. The TUI's schedule forms use the same label.

## Closing and discarding

Closing the dialog (`Escape`, `q`, the close button, or a click outside) keeps a draft that the next **New agent** brings back until you quit the app. **Discard** forgets it, as a successful start does.

## When it does not work

| What you see | What to do |
| --- | --- |
| The daemon you want is not listed, or "No daemon can take a new agent now." | The Dashboard shows that daemon's reason; for a remote one, see [Daemons → Test connection](daemons.md#test-connection). |
| "This daemon cannot list directories, so no directory can be chosen on it here." | Upgrade the deck on that machine, or choose another daemon. |
| The directory you want is not listed | It may be hidden (press `.`), or past the daemon's listing limit (type part of its name in the filter). |
| No `Orch:` chip for a project | The chosen directory is not the one holding `.dot-agent-deck.toml`, or the file has an error; the form shows the daemon's reason when it has one. [Orchestration](../orchestration.md) covers the file. |
| "This deck's daemon is older than this app and cannot show the review…" after **Activate orchestration** | Upgrade that daemon, or approve on its host with the command in the message and start from the TUI there ([Approving Project Commands](../project-trust.md#a-daemon-from-an-older-release)). |
| An error under the form after **Create agent** | The daemon refused the start; **Detail** shows the full text. |
| The agent starts but its status stays **IDLE** while it works | Its hooks are not reporting; see [Troubleshooting → Hooks](../troubleshooting-agents.md#hooks). |

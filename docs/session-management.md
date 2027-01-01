# Session Management

DOT Deck (`dot-agent-deck`) shows each agent's status, such as **Working**, **Needs Input** or **Blocked**, in the **Status** column of the desktop app's Dashboard and on its card in the TUI, and keeps your agents running when you leave. To leave the TUI with agents running, press `Ctrl+c` in command mode and choose **Detach**; the next `dot-agent-deck` brings your workspace back, and `dot-agent-deck snapshot clear` makes it start empty instead.

This page covers what each status and card marker means in both clients, what a TUI card shows, how to check the machine a deck runs on, and how resuming and starting fresh work.

## Session Statuses

Statuses come from each agent's hooks ([Agent Hooks](agent-hooks.md)). The desktop app shows them in the [Dashboard](desktop/dashboard.md)'s **Status** column, the TUI on the agent's card, and `dot-agent-deck daemon status` by the daemon's name.

| Desktop app | TUI card | `daemon status` | Meaning | What to do |
|---|---|---|---|---|
| thinking | **Thinking** | `Thinking` | The agent is reasoning before it acts. | Nothing. |
| working | **Working** | `Working` | The agent is running a tool; the card shows which. | Nothing. |
| compacting | **Compacting** | `Compacting` | The agent is compressing its context window. | Nothing. |
| needs input | **Needs Input** | `WaitingForInput` | The agent waits for a permission answer, a menu choice or other input. | Answer it in the pane. In the TUI's command mode, `y` / `n` on the selected card type `y` or `n` into the pane (Codex takes them as approve / deny; Claude Code and OpenCode ignore them). |
| idle | **Idle** | `Idle` | The agent finished its turn, or you interrupted it, and it waits for a prompt; or it has not reported yet. | Give it the next prompt. If its status never changes while it works, see [Troubleshooting → Hooks](troubleshooting-agents.md#hooks). |
| waiting | **Waiting** | `Waiting` | The turn ended while a command or subagent started in it still runs, such as a build, a server or a subagent reviewing code ([Work left running after a turn](#work-left-running-after-a-turn)). | Nothing: it turns **Idle** when they end. You can still prompt it. |
| error | **Error** | `Error` | The agent reported a failure (an API error, a model the account cannot use), or a deck message could not be delivered. | Read the pane and any `not delivered: …` notice. |
| blocked | **Blocked** | `Blocked` | The agent's provider refused it because a usage limit or credit pool is exhausted. | Wait for the limit to reset, switch account or provider, or add credit ([Blocked](#blocked)). |
| no agent | **No agent** | — | The pane runs no agent the deck recognises, such as a shell. It reads **Error** instead when a deck message could not be delivered to it. | If it is an agent, see [Troubleshooting → Hooks](troubleshooting-agents.md#hooks). |

A status a client does not know (one from a newer daemon) shows as **Idle**.

### Which agents report which status

| Status | Claude Code | Codex | OpenCode | Pi | Antigravity |
|---|---|---|---|---|---|
| **Error** for a failed provider turn | Yes, 2.1.78 or newer | Yes, a few seconds after the failure | Yes | No | Yes, with `agy`'s message |
| **Blocked** | Yes, 2.1.78 or newer | Yes | Yes, once OpenCode stops retrying (**Thinking** while it retries) | No | No |
| A subagent's permission prompt told apart from the main agent's | Yes | Yes | Yes | No | No |
| **Needs Input** for a permission prompt | Yes | Yes | Yes | Pi asks none of its own | Yes, with what it asks |
| **Needs Input** for trusting a folder, asked before the agent starts in it | Yes, 2.1.326 or newer | Yes, checked with 0.178.0 | Asks none that we have seen | Asks none that we have seen | Yes |
| **Needs Input** for a multiple-choice question or form | Yes | Yes, in Plan mode | Yes | Yes, for dialogs other Pi extensions show | Unverified |
| **Idle** right after you interrupt a turn with `Esc` or `Ctrl+C` | Yes, within a few seconds | Yes, within a few seconds | Yes | Yes | Yes |
| The `QUESTION` badge and its notification while a question waits | Yes, 2.1.136 or newer | Yes | Yes; on OpenCode 2, forms only in its full interface | Yes, for dialogs other Pi extensions show | Permission prompts |

- **Claude Code**: Error and Blocked need the `StopFailure` hook (2.1.78 or newer), and the question and its options need the `PermissionRequest` hook (2.1.136 or newer; older versions show **Needs Input** without the question). After upgrading Claude Code, run `dot-agent-deck hooks install` (or restart the daemon) to add them.
- **Codex** follows its hooks like Claude Code, once the deck's Codex hooks are trusted ([Troubleshooting → Codex events not showing](troubleshooting-agents.md#codex-events-not-showing)); untrusted, the card shows only **Thinking** while the screen changes and **Idle** otherwise, so a waiting permission prompt reads **Idle**. Run Codex through a launcher only if it starts Codex without its shared background server ([Two Codex panes report as one](troubleshooting-agents.md#two-codex-panes-report-as-one)).
- **Interrupting Claude Code before it has answered anything**: it puts your prompt back in its input box, and the card turns **Idle** once the deck sees it there. If you change that text within the first second, or the prompt is taller than the pane, the card can keep **Thinking** until your next prompt.
- **Trusting a folder**: while Claude Code, Codex or Antigravity waits to be told whether to trust the folder you started it in, its card shows **Needs Input** with `Trust this folder?` (Codex was seen to ask only in a git repository). Answer it in the agent's own pane; the deck never answers it for you. The card shows this for an agent the deck started, not for one you typed into a shell. Claude Code does not report two other questions it can ask as it starts, its Bypass Permissions warning and whether to use a new MCP server, so its card reads **Idle** at those. On native Windows, a Claude Code's card can, rarely, also show **Idle** while it asks whether to trust the folder; if an agent you just started does nothing, look in its pane, and answer there. Codex can ask two more as it starts, whether to update and whether to review hooks that are new or changed; while either waits, its card shows **Needs Input** with no message. After you choose **Review hooks**, the card shows **Idle** while Codex's list of hooks is open, and the deck does not start typing a message while it sees the list. On native Windows, Codex can also ask to set up its sandbox; it does not report that question, so the card shows **Idle**: look in its pane, and answer there.
- **Antigravity** shows `agy`'s own words beside **Needs Input** and **Error**, such as `Approve Bash: rm -f probe.txt` or `Sign in required` (on the desktop tile, under `Dir:` in the TUI). It never shows **Blocked**. An `agy` started from a shell is read from its first prompt on ([Agent Hooks → Antigravity CLI](agent-hooks.md#antigravity-cli)).
- **OpenCode 2**: a form in `opencode mini`, or with conditional, hidden or prefilled fields, is answered in OpenCode's pane ([OpenCode 1.x and 2.x](agent-hooks.md#opencode-1x-and-2x)). An Anthropic "credit balance is too low" error reached through OpenCode does not turn the card Blocked.
- **Pi**'s dialogs were checked with Pi 0.87.1 and may stop working in a later Pi release.
- While the main agent's prompt or another subagent's also waits, the card stays on **Needs Input** until each is settled.

### When a question waits

When an agent asks something (a permission prompt, a menu or a form), its card says so until the question is settled. Answer it in the agent's own pane, which you can open in the desktop app or the TUI. The badge and the notification only tell you that it waits.

- The TUI card's title ends with `QUESTION` and its age, for example `QUESTION 12m`; the desktop tile shows the same badge.
- After 10 minutes, the deck sends one notification, titled `Question waiting 10m`, naming the agent and its question.
- In the desktop app, clicking the notification brings the app to the front and opens the agent that asked. On Windows this works while the notification is on screen, not once it has moved to the notification centre. On Linux your desktop decides whether an app may come to the front, so some only mark the app as wanting attention. In the TUI, a click goes to your terminal, which cannot tell the deck which agent to select: look for the card marked `QUESTION`.

To change the wait, or turn the notification off:

- **Desktop app:** **Settings → Notifications**, "Notify when a question waits": 5, 10, 15, 30 or 60 minutes, or **Off** (`notify` under `[questions]` in `desktop.toml`, `0` for off).
- **TUI:** `dot-agent-deck config set notifications.question_after_minutes 30`; `0` turns it off. It is an OSC 9 terminal notification, which iTerm2, WezTerm and Ghostty show; other terminals, and tmux unless it passes it through, show only the badge.

Each client notifies on its own, so with both open you get two. Restarting a client can repeat a still-waiting question's notification.

Limits:

- **Claude Code:** the badge shows for about 24 days of waiting. After upgrading the deck, restart the daemon or run `dot-agent-deck hooks install` so the hook gets the longer wait.
- **More than 64 questions waiting at once:** the rest show **Needs Input** without the badge or notification.

### Work left running after a turn

An agent can end its turn leaving a background command (a dev server, a build) or a subagent running. A line under the card's status says what and for how long:

```
Background: 2 commands, 1 subagent · 3h 12m
```

The time is the oldest one's; it shows counts only when the time is unknown. The line goes when the last one ends, and is hidden during a turn. In the desktop app it is in the agent's pane; in the TUI, on the card under `Dir:`.

- **Waiting** shows when a command or subagent started in the turn that just ended still runs. It turns **Idle** when the last of them ends, or when the agent ends another turn. Turns the agent starts by itself, to report finished background work or because it scheduled a prompt such as Claude Code's wake-ups and `/loop`, do not count. On Claude Code and OpenCode 2, neither do turns that answer a deck message, such as an orchestrator's message to a worker. So a dev server reads **Waiting** until it exits or you type the agent a prompt, and an agent that started three subagents and said it will report when they finish reads **Waiting** until the third one ends.
- **Idle** with the line shows when everything still running was started in an earlier turn.
- A helper the deck already saw running before the agent's conversation started, such as an MCP server OpenCode starts with itself, counts as an earlier turn's command: the card reads **Idle** with the line, not **Waiting**. A helper the agent starts during a turn counts as that turn's.

While a card reads **Waiting**, the agent takes prompts and messages as an **Idle** one does. The TUI does not blink its dot or ring the idle bell ([Configuration](configuration.md#turn-the-tuis-terminal-bell-on-or-off)) until it turns **Idle**, and counts it as `waiting`. `dot-agent-deck close` refuses it as busy unless you add `--force`. In the desktop app its mark is hollow in the colour of **Working**, and the status filter offers **Waiting**. To stop a long-running command or subagent, ask the agent or stop it in the pane.

| | Claude Code | Codex | OpenCode | Pi | Antigravity |
|---|---|---|---|---|---|
| Background commands, and **Waiting** for them | Yes | Yes | Yes | Yes | Yes |
| Background subagents, and **Waiting** for them | Yes | Yes | Yes | No | No |

- On Windows, background commands are not counted, so only a subagent started in the turn that just ended can make a card read **Waiting**.
- Pi and Antigravity do not report subagents, so their subagents neither show on the line nor keep a card **Waiting**.
- **Waiting** does not mean the agent will pick up the command's or subagent's result by itself.
- With the client and the daemon on different releases, such a card can read **Working** with no line, or **Idle** with it, and with an older daemon a card waiting only on subagents reads **Idle**; put both on the same release.

### Blocked

In the TUI, a line under `Dir:` names the limit and, when the provider says, when it resets; the desktop app shows the reason in the agent's pane. The status stays until the agent works again (a new prompt, a tool call or a permission prompt) or its pane restarts; a spent credit pool does not reset by itself. A subagent hitting a limit does not turn the card Blocked.

When a worker in an [orchestration](orchestration.md) that still owes a `work-done` turns Blocked, its orchestrator gets a one-time report ([Idle Workers & Notifications](idle-workers-and-notifications.md)).

If Blocked never appears for Claude Code or OpenCode, the hook or plugin may be missing. Claude Code's are written only once `~/.claude` exists, so restart the agent after Claude Code's first run. Otherwise run `dot-agent-deck hooks refresh`, which says what it could not install, then restart the agent; on a remote host, run it there.

## Message delivery

The desktop tile and the TUI card show `✉N queued` for messages awaiting acknowledgement and `✉ delivered` once the agent has received them. On a TUI card the line sits beside the status, or at the right end of the `Dir:` row; narrow cards shorten it to `✉N` or leave it out. A message that cannot be delivered shows **Error** and a `not delivered: …` notice. The `Prmt:` line shows `✉ <subject>` for a deck message. Delivery means receipt, not that the task is finished.

- A task reported as not delivered can still arrive, so check the agent's pane before posting it again.
- A message Claude Code, OpenCode or Pi has kept for an hour without starting on it shows a one-time reminder with **Retry** and **Cancel**; the agent may still be working on it.
- `✉ delivery uncertain` (the deck cannot tell whether the agent got it) and, for Pi, `✉ may not have reached the agent` offer **Retry** and **Cancel** (only **Cancel** once the deck has sent it as many times as it allows). Press `i` on the TUI card, or use the tile's buttons.
- With Claude Code hooks older than the deck, a message behind a turn longer than about five minutes can be reported not delivered; after upgrading the deck, run `dot-agent-deck hooks install`.

[Orchestration → Delivery](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui) covers agent support, the inbox commands and what each choice does.

## What a TUI card shows

*This section is about the TUI. The desktop app's rows are described on [Desktop app → Dashboard](desktop/dashboard.md#rows-and-columns).*

- **Title row**: the card number, the agent type, the display name, `QUESTION` and its age while a [question waits](#when-a-question-waits), and on the right an animated dot, the status and the [inbox line](#message-delivery).
- **`Dir:`**: the working directory's basename.
- **`Background:`**: [work left running after a turn](#work-left-running-after-a-turn).
- **`Prmt:`**: the most recent prompt or prompts.
- **Recent tool calls**: the last commands the agent ran.
- **`Last:` and `Tools:`**: time since the last activity and the tool-call count, bottom right; narrow cards shorten them to `2m · 14`.
- **Pull request**: bottom left, for example `#1234 ⊙ ✓ ◉` ([Pull request badge](#pull-request-badge)).

| Density | Prompts shown | Recent tool calls shown |
|---|---|---|
| Spacious | up to 3 | up to 3 |
| Normal | 1 | up to 3 |
| Compact | 1 | 1 |
| Minimal | none | none |

The deck picks the density that fits every card. A Minimal card is three rows (title, `Dir:`, bottom border), and a Blocked reason, a `Background:` line or `Orphaned — delegation unavailable` takes the `Dir:` row's place. When even Minimal cannot fit, the deck uses Compact cards and scrolls with the selection (`j`/`k`), the title row counting the cards above or below.

### Pull request badge

When an agent's branch has a pull request on GitHub, its card's bottom border shows the number and glyphs for its state, CI checks and review, in GitHub's colours.

| Glyph | State |
|---|---|
| `⊙` | Open |
| `◌` | Draft |
| `◆` | Merged |
| `⊘` | Closed |
| `?` | A state this build does not know |

| Glyph | CI checks |
|---|---|
| `✓` (green) | All checks passed |
| `✗` (red) | At least one check failed, required or not |
| `●` (yellow) | Checks still running, none failed |
| `?` | A result this build does not know |

| Glyph | Review |
|---|---|
| `✓` | Approved |
| `±` | Changes requested |
| `◉` | Review required |
| `?` | A review this build does not know |

The review glyph sits on a filled cell in its colour, the CI glyph does not: in `#1234 ⊙ ✓ ✓` the filled one is the approval. A missing CI or review glyph means none yet. Narrow cards drop the review, then CI, then the state glyph, keeping the number.

An agent gets a badge when its directory is a git repository with a GitHub `origin`, on a branch other than the default, with a pull request; a merged or closed one counts only if the branch's latest commit is in it. Changes show within about a minute.

Press `o` on the selected card to open the pull request in your browser (`open_pull_request` in [Keyboard Shortcuts](keyboard-shortcuts.md)); without a browser, as on a remote host, the status line shows its address. If a badge is missing, see [Troubleshooting → An agent has a pull request but no badge](troubleshooting.md#an-agent-has-a-pull-request-but-no-badge). The desktop app shows the badge on the agent's row and pane, and a click on it opens the pull request in your browser ([Desktop app → Dashboard → Pull requests](desktop/dashboard.md#pull-requests)).

### Diagnostic markers on a card

| Marker | Where | Meaning | What to do |
|---|---|---|---|
| ` orphaned ` in the title, and `Orphaned — delegation unavailable` under `Dir:` | An orchestration role's card | The daemon that registered this pane's role was stopped or restarted while the agent kept running. `dot-agent-deck delegate` from it is refused with `the daemon holds no orchestration role for pane …`. | Close the orchestration and start it again ([Troubleshooting](troubleshooting-orchestration.md#an-orchestration-stops-being-able-to-delegate-the-daemon-holds-no-orchestration-role-for-pane-)). Avoid `daemon stop --force` while an orchestration runs. |
| ` history ` in the title | A session the deck shows but does not drive, such as Codex under `dot-agent-deck wrap` in another terminal | The deck cannot type into it. | Type into it where it runs. |
| ` view-only ` in the title | A session whose input channel this build does not recognise | The deck cannot deliver input to it. | Type into it where it runs, or upgrade this client. |

### Agents the deck did not start

*This section is about the TUI. The desktop app lists only the agents the daemon started.*

An agent you start outside the deck gets a card when its hooks report to the deck (not Antigravity, whose hook does nothing outside the deck). The card goes when that session ends. Up to 256 such cards are kept; beyond that the one quiet longest is removed until that agent next starts a session.

## Check the machine a deck runs on

Both clients show disk, load and memory for the machine the deck's daemon runs on (for a remote deck, the remote machine). The figures are the whole machine's, not per agent; for per-run CPU, memory and disk, run the collector ([CPU, memory and disk per run](telemetry-resources.md), Linux only).

- **Desktop app:** each daemon's section on the [Dashboard](desktop/dashboard.md) has a **Host** button, coloured by that machine's worst figure. Click it (or `Tab` to it and `Enter`) to open **Host of this deck**; **X**, `Esc` or a click elsewhere closes it. It refreshes at least every five seconds.
- **TUI:** in command mode, press `m` or `Ctrl+m` (the `host_metrics` key in [Keyboard Shortcuts](keyboard-shortcuts.md)) for the **Host of this deck** overlay; `Esc`, `q` or `m` closes it.

| Row | What it means |
|---|---|
| **Working root** | Free and total space on the disk holding the daemon's start directory |
| **Worktree parent** | The same for that directory's parent, where sibling worktrees are created |
| **Temp root** | The same for the deck's test scratch directory |
| **Load per core** | One-minute load average divided by CPU cores, and the core count; `1.00` or more means fully busy |
| **Memory used** / **Memory available** | The machine's memory in use and still available |

A figure the machine cannot report reads `unknown`. A daemon on a release without this feature shows **Host metrics are not available from this deck**; upgrade it (for a remote daemon, [Daemons → Upgrade a remote daemon](desktop/daemons.md#upgrade-a-remote-daemon)).

### Warning and critical figures

Both clients colour each figure green, yellow (amber in the desktop app) for a warning, or red for critical, and add `(warning)` or `(critical)`. The desktop **Host** button says the worst, for example **Host: critical**.

| Figure | Warning | Critical |
|---|---|---|
| Disk (each row) | less than 15% of that disk free | less than 5% free |
| Memory available | less than 20% of the machine's memory | less than 10% |
| Load per core | above 0.8 | above 1.5 |

Change the limits in the deck's `config.toml`, on the machine its daemon runs on, under `[host_metrics]`; each key is optional:

```toml
[host_metrics]
disk_free_warn_percent = 15
disk_free_critical_percent = 5
memory_available_warn_percent = 20
memory_available_critical_percent = 10
load_per_core_warn = 0.8
load_per_core_critical = 1.5
```

Or, for example, `dot-agent-deck config set host_metrics.disk_free_warn_percent 20`. Percentages are 0 to 100, loads 0 or more. An invalid value keeps that limit's default, and a critical limit less strict than its warning resets both of the pair, which `config set` refuses. Changes apply within a few seconds.

## Resuming Sessions

*This section is about the TUI. The desktop app keeps no workspace of its own: it shows the daemon's agents, and closing it leaves them running.*

To leave the TUI, press `Ctrl+c` in command mode (`Ctrl+d` first if you are typing in a pane). The **Quit dot-agent-deck?** dialog offers ([Keyboard Shortcuts → Dialogs](keyboard-shortcuts.md#dialogs)):

- **Detach** (the default): the TUI exits and the agents keep running in the daemon.
- **Stop**: stops the agents and the daemon. The dialog lists what becomes of each agent when the deck starts again, such as `coder — back with its conversation, waiting for you` ([Interrupted Work → What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)), and asks once more while agents run.
- **Cancel**: back to the dashboard.

Every `dot-agent-deck` launch (and `dot-agent-deck connect <name>` for a [remote](remote-environments.md)) restores your workspace:

- **Agents still running** (you detached, or the terminal closed): each card shows its live output and current status; an agent waiting for you shows **Needs Input** at once.
- **Agents gone** (a reboot, or the daemon stopped): the deck recreates the panes, names, directories, commands and tabs and starts each command again, except agents the daemon already brought back. It restores the layout, not conversations; use the agent's resume option in its command, for example `claude --continue`. An agent listed in [Interrupted work](interrupted-work-restore.md) is left out, so it does not come back twice; restore it from that list (the **Restore** button in the desktop app, `I` then `s` in the TUI).

With nothing to restore you get an empty dashboard; a pane whose directory no longer exists is skipped with a warning.

**Check:** after relaunching, the cards match what you left, and `dot-agent-deck daemon status` lists the same agents.

### You come back where you were

When the agents are still running, reattaching returns you to the tab and focused pane you left (a closed pane falls back to the tab's start role). When the panes are recreated, only the tab is restored. On a first run you land on the first orchestration tab, or the dashboard. With two TUIs open, the one closed last decides.

### Your setup stays up to date

The workspace is saved after every new agent, rename, tab change and agent change, and when you disconnect, so after an unexpected shutdown you come back to your latest setup. A rename made in another TUI or in the desktop app shows on the TUI's card straight away and is saved; clearing a name restores the default.

### Orchestration tabs come back too

Orchestration tabs return with the orchestrator, its prompt, the role panes in order and the start-role cursor. When the deck starts the roles again, it starts only those that had a pane when the workspace was saved; a role whose pane you closed comes back as an empty card, which the orchestrator can start with [`dot-agent-deck pane spawn <role>`](orchestration-delegation.md#commands). If the project's `.dot-agent-deck.toml` is missing, or the orchestration was renamed or a role removed, it is not restored and nothing of it starts, and the TUI warns when you quit; open it again from the New Agent form.

Before it starts an orchestration again, the deck checks that you approved it as its file now reads; otherwise it shows **Review project commands**: `a` restores the tab, `Esc` leaves it out and offers it again next time ([Approving Project Commands](project-trust.md#restoring-a-saved-workspace)).

### Starting Fresh

To start the next launch from an empty dashboard, clear the saved workspace:

```bash
dot-agent-deck snapshot clear
```

It prints ``Cleared the local saved-session snapshot. The next `dot-agent-deck` startup will begin from an empty dashboard.`` Running agents keep running and still show at the next launch; close them first, or quit with **Stop**, for a truly empty dashboard.

The saved workspace is `~/.config/dot-agent-deck/session.toml` (`DOT_AGENT_DECK_SESSION` overrides the path). `dot-agent-deck remote remove <name>` does not clear it.

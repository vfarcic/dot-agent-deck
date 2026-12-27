# Closing Agents

`dot-agent-deck close` stops agents of DOT Deck (`dot-agent-deck`) from the command line: a unit a [dispatcher](dispatcher-mode.md) started, one agent, or a whole [orchestration](orchestration.md). It does what closing a card or a tab does in the desktop app or the TUI, from a shell or from a dispatcher agent, so a dispatcher can tidy up its units when you ask.

Closing a dispatched unit removes its worktree when it has no uncommitted changes and no other worktrees inside it, unless you [keep it](#keep-a-worktree-on-purpose). The unit's branch is always kept.

## Close from a shell

Run `close` from a terminal that is not one of the deck's panes, naming units by the name they were dispatched under:

```bash
dot-agent-deck close fix-auth-bug
dot-agent-deck close fix-auth-bug verify-pr-1201
```

`dot-agent-deck close --all` closes nothing: it lists every unit with its unit id, panes and statuses, whether it reported back, its worktree, branch and dispatcher. `dot-agent-deck close --all --yes` then closes exactly the units it listed, by unit id, so a unit started meanwhile is not swept up. It lists at most 256 units at a time; close those and list again.

To close one unit by the id a list printed:

```bash
dot-agent-deck close --unit-id u-3f9a2c71d04e8b56-4
```

**Check it worked:** the output names each closed unit and pane with `— stopped`, and says what happened to each worktree. The unit's card (its **ORCHESTRATION** group in the desktop app, its tab in the TUI) disappears from every client.

```
closed:
  fix-auth-bug (u-3f9a2c71d04e8b56-4, single)
    pane 7 agent 12 Idle — stopped
worktrees:
  /home/you/src/api-dispatch-fix-auth-bug: removed (branch agent/dispatch-fix-auth-bug kept)
```

Inside a deck pane, including a plain shell opened in one, `close` acts as that pane's agent and the rules below apply.

## Close from a dispatcher agent

Ask the dispatcher: *"close the units that have reported back"*, or *"close fix-auth-bug"*. It closes only when you ask, and a standing instruction works too (*"each time a unit reports back and its PR is merged, close it"*). It runs `close` by the deck's full path, so write any permission rule against the path shown in its pane.

An agent running `close` is held to these rules, which `--force` does not change:

- It can close only units it dispatched itself (`not-your-unit`).
- It cannot close its own pane or its own orchestration (`own-pane`).
- Closing a unit leaves the units that unit dispatched running; the output lists them under `left open (dispatched by it)`.
- `close --all` lists only the units that agent may close.

## Choosing what to close

```
dot-agent-deck close <UNIT>... [--dry-run] [--force] [--keep-worktree] [--json]
dot-agent-deck close --unit-id <ID>... [--dry-run] [--force] [--keep-worktree] [--json]
dot-agent-deck close --pane <PANE_ID> [--dry-run] [--force] [--keep-worktree] [--json]
dot-agent-deck close --orchestration-of <PANE_ID> [--dry-run] [--force] [--keep-worktree] [--json]
dot-agent-deck close --all [--yes] [--dry-run] [--force] [--keep-worktree] [--json]
```

| Argument | What it closes |
|---|---|
| `<UNIT>...` | The dispatched units with these names. An orchestration unit is closed whole, orchestrator first. |
| `--unit-id <ID>...` | The units with these ids, as `--all` or an `ambiguous` refusal printed them. A unit the deck brings back after a restart keeps its id. |
| `--pane <PANE_ID>` | The one agent in this pane. |
| `--orchestration-of <PANE_ID>` | Every role of this pane's orchestration, orchestrator first. |
| `--all` / `--all --yes` | Lists the units you may close / closes the units it listed. |
| `--dry-run` | Shows what would be closed and refused, closes nothing. |
| `--force` | Also closes a unit that has not reported back, a busy agent, and one role of a running orchestration. |
| `--keep-worktree` | Leaves each dispatched worktree on disk ([Keep a worktree on purpose](#keep-a-worktree-on-purpose)). |
| `--json` | Prints the report as JSON. |

Pane ids appear in the `--all` list and in `dot-agent-deck daemon status`. There are no wildcards, and one command names at most 256 units.

## What is refused, and why

With no confirmation dialog, `close` refuses what a dialog would make you think twice about. A refused unit is left exactly as it was, the others named are still closed, and the command exits `1`.

| Reason | What it means | What to do |
|---|---|---|
| `not-reported` | The unit has not run `work-done --done`. | Wait for its report, or pass `--force`. |
| `busy` | An agent is Thinking, Working, Compacting, **Needs Input**, Blocked or **Waiting**, or Idle with background work. | Let it finish or answer it, or pass `--force` (which also stops background work). |
| `strands-orchestration` | `--pane` named one role of a running orchestration. An instance of an on-demand orchestration is not refused this way ([On-demand workers](orchestration-on-demand.md#seeing-and-closing-instances-yourself)). | Use `--orchestration-of <PANE_ID>`, or pass `--force`. |
| `not-your-unit` | An agent asked to close something it did not dispatch. | Close it from a shell, or ask its dispatcher. |
| `own-pane` | An agent asked to close itself or its own team. | Close it from a shell or a client. |
| `not-attested` / `superseded` | The request came from a pane the deck cannot confirm, or from a replaced agent. | Run `close` from the agent now in that pane, or from a shell. |
| `unknown-unit` | No running unit has that name, or the message says the deck is still starting it. | If it is still starting, run the command again in a moment. Otherwise check with `close --all`. After a restart, `dot-agent-deck interrupted list` shows interrupted units ([Interrupted Work](interrupted-work.md)). |
| `already-ended` | The unit already ended. | Nothing to close. |
| `ambiguous` | Units with that name run in more than one repository; the refusal lists each with its unit id. | Use `--unit-id`. |
| `unknown-pane` | No agent is in that pane. | Check with `daemon status`. |
| `not-an-orchestration` | `--orchestration-of` named a pane outside any orchestration. | Use `--pane`. |
| `selector-too-large` | More than 256 units, or an overlong name or id. | Close in smaller batches. |

`--force` overrides only `not-reported`, `busy` and `strands-orchestration`, and a forced close says so, such as `(forced: was Working)`.

"Has it reported back" works the same for every agent. `busy` depends on the status each agent reports: Pi does not report **Blocked**, Devin reports neither **Blocked** nor **Error**, Antigravity does not report **Blocked**, and a Codex agent whose deck hooks are not trusted reads **Idle** at a permission prompt ([Codex events not showing](troubleshooting-agents.md#codex-events-not-showing)). Those states are not refused as busy, so read `--dry-run` or the card when it matters.

## Worktrees

When the last agent of a dispatched unit closes, the deck handles its worktree as closing its card does, and `close` reports the result. Closing one role with `--pane` while others run leaves the shared worktree alone.

| Output | What happened |
|---|---|
| `removed (branch … kept)` | The clean worktree was removed; its branch is kept. |
| `kept on request` | You passed `--keep-worktree`. |
| `kept: uncommitted changes` | Left on disk so the work can be recovered. |
| `kept: holds other worktrees` | Other worktrees or Git checkouts are inside it, named under `holds worktree`. Remove those first (`git worktree remove <path>` in the repository each belongs to), then this one. |
| `kept: could not check for uncommitted changes or worktrees inside it` | The deck could not tell whether it was safe to remove. |
| `kept: removing it failed` / `kept: still in use` | Removal failed, or something else was using the directory. |
| `cleanup still running: …` | Agents stopped, removal not finished within about 30 seconds. Check with `dot-agent-deck worktree list`. |
| `not recorded by the daemon …` | The daemon has no record of this worktree, for example after a restart. |

### Keep a worktree on purpose

Removing a clean worktree also removes the files git ignores in it, such as the unit's `.dot-agent-deck/` and its build cache. To stop a unit and start it again in the same directory, for example to upgrade the deck in the middle of a long orchestration, add `--keep-worktree`:

```bash
dot-agent-deck close fix-auth-bug --keep-worktree
dot-agent-deck close fix-auth-bug --keep-worktree --dry-run
```

It works with every selector, and `--dry-run` shows `would be kept on request`. Keeping it while closing one role (`--pane <PANE_ID> --force --keep-worktree`) keeps the shared worktree even after the other roles close normally. A worktree kept this way is yours: closing a later agent in it does not remove it. When you are done, `dot-agent-deck worktree reclaim` removes it once its pull request has merged ([Dispatcher Mode → Finish up](dispatcher-mode.md#finish-up)), or run `git worktree remove <directory>` in its repository.

A daemon that needs upgrading cannot keep a worktree: `close --keep-worktree` refuses with `cannot keep a worktree on close; nothing was closed` and exits `2`. Run `dot-agent-deck daemon restart` and try again.

### Leftover worktrees

Units a daemon restart interrupted are listed in [Interrupted Work](interrupted-work.md), where **Reclaim** removes a worktree and keeps its branch. For other leftovers use `dot-agent-deck worktree list` and `dot-agent-deck worktree reclaim` ([Dispatcher Mode → Finish up](dispatcher-mode.md#finish-up)). A kept branch blocks dispatching the same name until you delete it (`git branch -D agent/dispatch-<name>`).

## Exit status and JSON

| Exit status | Meaning |
|---|---|
| `0` | Everything named was closed, or listed. |
| `1` | Something was refused or failed, or the deck environment was incomplete. |
| `2` | The daemon is too old for `close` or `--keep-worktree`. Nothing was closed. |
| `3` | No daemon answered. Nothing was closed. |

`--json` adds `closed`, `refused`, `listed`, `worktrees` and `exit_code` for scripts; each entry has `name` and `unit_id` (`null` when unknown, both `null` for a refusal of the whole command). With `--all --yes` the list closed from is under `preview`, and `truncated` is `true` when only the first 256 units were listed. A unit's `unit_id` is never shortened. To close units whose pull requests merged, join `close --all --json` with `dot-agent-deck worktree list --json` on the branch, and close each with `close --unit-id`.

## Closing in the desktop app and the TUI

Both clients close the same things and clean up worktrees the same way, with a confirmation instead of refusals.

**Desktop app:** press the stop control on the agent's row and then **Close agent**, or **Close** on an orchestration's group header and then **Close all N roles**. On a role, the confirmation offers **Close agent** (that role only) and **Close orchestration**, which asks about the whole team before it closes anything. For a dispatched unit it has a **Keep the worktree** checkbox, and it warns when uncommitted changes or worktrees inside will keep the worktree. A notice afterwards names any directory kept; dismiss it with **×**. See [Desktop App → Dashboard](desktop/dashboard.md#closing-agents-and-orchestrations).

**TUI:** select the card, or go to the orchestration's tab, and press `Ctrl+W` in command mode, or click `[Close]` or the tab's `[×]`, then choose **Close**, or **Close, keep worktree** to keep it whatever its state. The confirmation warns of a kept worktree (`Holds other worktrees, so it is KEPT:`), and the status line reports what happened, such as `Worktree kept on request:`. Closing a declared role closes its whole orchestration; in an orchestration with `on_demand = true`, `Ctrl+W` on an instance's card closes that instance only ([On-demand workers](orchestration-on-demand.md#seeing-and-closing-instances-yourself)).

The keep choice appears only when the daemon can keep a worktree. A unit closed with `close` disappears from both clients.

## When something goes wrong

If an agent's process does not confirm that it exited in time, the deck says the stop could not be confirmed. `close` lists it as a survivor, exits `1`, and neither reports the unit closed nor removes its worktree; check the process, then retry the same close.

| Message | Cause | What to do |
|---|---|---|
| `the running daemon (…) is too old for close; nothing was closed` | The daemon needs upgrading. | Run `dot-agent-deck daemon restart`, or close from a client. |
| `no daemon is running …; nothing was closed` | No daemon answered; `close` never starts one. | Check you are on the daemon's machine and that `DOT_AGENT_DECK_ATTACH_SOCKET`, if set, names its socket ([Environment Variables](configuration-environment.md#paths-and-endpoints)). |
| `close: …` naming `DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID` or `DOT_AGENT_DECK_PANE_CAPABILITY` | Some deck pane variables are set and some are not, so `close` cannot tell who is asking. | Run it from a terminal outside the deck, or from the agent's own pane. |
| `the running daemon (…) cannot keep a worktree on close; nothing was closed` | `--keep-worktree` against a daemon that needs upgrading. | Run `dot-agent-deck daemon restart`, then try again. |
| `PARTIALLY: still running: …` | Some agents of the unit did not stop, or their exits could not be confirmed. | Inspect the survivors; close them with `--pane` or from a client. |
| An agent's `close --all` lists nothing | That agent dispatched no running units. | Close from a shell. |

## What the agent rules protect against

The agent rules stop an agent from closing the wrong thing by mistake: another dispatcher's unit, its own team, a replaced pane, or an unfinished unit. They are not a lock: any program running as your user can stop the deck's agents by other means.

## See also

- [Dispatcher Mode](dispatcher-mode.md): start units and hear back from them
- [Orchestration](orchestration.md): the teams a unit can start as
- [Session Management](session-management.md): what each status means

## Sections that moved to other pages

### Closing in the TUI and the desktop app

Moved to [Closing in the desktop app and the TUI](#closing-in-the-desktop-app-and-the-tui).

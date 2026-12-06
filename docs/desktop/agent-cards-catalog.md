# Card Fields and Actions

The fields agents fill in on their [cards](agent-cards.md) and the actions they can offer you come from a catalog that each daemon of DOT Deck (`dot-agent-deck`) reads from its user configuration file. Change the actions in the desktop app with **Card actions** in a daemon's **⋯** menu on the Dashboard, or change fields and actions in the `[catalog]` table of `~/.config/dot-agent-deck/config.toml`; `dot-agent-deck card catalog` prints the catalog the daemon uses.

## The default catalog

The deck's defaults are the fields `progress`, `next-step`, `details`, `pull-request`, `issue` and `links`, and the actions **Go ahead** and **Merge it**. The actions **Reply**, **Open**, **Close** and **Close, keep worktree** are the deck's own and cannot be removed or changed.

Agents can also report fields and actions that are not in the catalog; the Card tab marks them **custom**.

## The Card actions editor

Choose **Card actions** in the **⋯** menu of a daemon's header on the Dashboard to add, change, hide or remove the actions that daemon's agents can offer. **Edit card actions** in the selection bar ([Send one action to many agents](agent-cards.md#send-one-action-to-many-agents)) and **Edit** beside **Actions** in an agent's Card tab open it too. The editor's title names the daemon, such as **Card actions: Local daemon**. It lists each action with its icon, label, the text it sends and when agents should offer it; where it came from (**deck default**, **deck default, your version**, **yours**, or **hidden**); and **Edit**, **Remove** (yours), **Hide** (a default) or **Restore** (a hidden or changed default).

**Add action** and **Edit** open a form with:

- **Name**: lower-case letters, digits and dashes; fixed once the action exists.
- **Label**, and **Text it sends**, sent exactly as written.
- **Tell agents when to offer it**, which agents read and the card does not show.
- **Icon**, from a searchable grid (**Choose icon**).
- **Placement**: **Show on the card** (the default) or **Only in the Card tab**.
- **Ask before sending**, and **Offer on every card**.

**Save** writes the action, and the cards change at once. If the daemon refuses it, the form says why and keeps what you typed; if no answer arrives, the editor says the save may or may not have happened and reads the list again. **Refresh** rereads the list, keeping the form. **Remove** asks first.

The editor changes the user configuration file on the daemon's own machine, and shows its path. It keeps other settings, the fields and the file's comments, and does not overwrite a file the daemon cannot read: fix that file by hand. It changes actions only; change fields in the file. A daemon from an earlier release cannot be edited from the app: upgrade it, or edit its file.

### When a save is refused

A save is refused, with nothing written, and the message says why:

| Reason | What to do |
| --- | --- |
| The action or the file changed since the editor read it. | Press **Refresh**, check the action, and save again. |
| A `dot-agent-deck config set` kept it waiting more than a few seconds. | Save again. |
| The lock file `.dot-agent-deck-config.lock` beside the configuration file is not safe to use (another user made it, others can read or write it, or it is not a plain file). | Remove it if you did not make it, then try again. |
| A folder on the file's path can be changed by another user. | Keep the configuration in folders only you can change. |
| The file cannot be replaced in one step (another hard link, or a folder the daemon cannot create a file in), or it or its folder has an access control list. | Edit the file by hand, or move it or remove the access control list. |
| The configuration path is a broken link, or not a regular file. | Fix the path. |

### By voice

With voice control on, you can say:

| Say | What happens |
| --- | --- |
| "open card actions", "open card actions on build box" | Opens that daemon's editor; with several daemons and no name, the app asks which. |
| "add a card action" | Opens an empty form for a new action. |
| "edit the ship it action" | Opens that action's form, named by its label. |
| "remove the ship it action" | Opens the removal's confirmation. |
| "refresh the card actions" | Rereads the list. |
| "icon rocket" | In the form, chooses that icon by name. |
| "ask before sending" / "send without asking" | In the form, ticks or unticks **Ask before sending**. |
| "offer on every card" / "only when agents suggest it" | In the form, ticks or unticks **Offer on every card**. |
| "show it on the card" / "only in the Card tab" | In the form, sets **Placement**. |

**Save**, **Remove**, **Hide** and **Restore** are not done by voice: every change to the file is a press of yours.

## In the file

The catalog lives in a `[catalog]` table in the user configuration file, `~/.config/dot-agent-deck/config.toml` (or the file `DOT_AGENT_DECK_CONFIG` names), on the daemon's machine. Edit it to change fields, or to change actions from the TUI. Edits apply with no restart.

```toml
[catalog]
remove = ["merge"]                 # drop default fields or actions by name

[[catalog.fields]]
name = "risk"                      # lower case letters, digits and dashes
description = "How risky the change is: low, medium or high."
type = "text"                      # text, long_text, number, boolean, url, list, pull_request or issue
label = "Risk"                     # optional
icon = "alert-triangle"            # optional
placement = "card"                 # optional: compact, card (the default) or detail

[[catalog.actions]]
name = "ship"
description = "Offer when the work is ready to release."
prompt = "Release it following this project's procedure, then update your card."
label = "Ship it"                  # optional
icon = "rocket"                    # optional: one of the icons the editor's grid shows
placement = "card"                 # optional: card (the default, an icon on the card) or detail (only in the Card tab)
confirm = true                     # optional: ask before sending
always = false                     # optional: true offers it on every card, suggested or not

[[catalog.actions]]                # an action offered on every card
name = "explain"
description = "Ask the agent to explain what it did and what it needs."
prompt = "Explain in a few sentences what you did and what you need from me, then update your card."
always = true
```

- A field or action with the same `name` as a default replaces it whole; a new name is added after the defaults.
- `description` tells agents when to use the entry. `prompt` is exactly what the action sends, even when it starts with `/`.
- A field of type `pull_request` or `issue` is checked by the deck like the default `pull-request` and `issue` fields ([Pull requests and issues on a card](agent-cards.md#pull-requests-and-issues-on-a-card)).
- The Card tab shows every field, whatever its `placement`.
- An entry with a mistake (an unknown type, a missing description, a bad name) is skipped; `dot-agent-deck card catalog` warns about each. A mistake elsewhere in the file still leaves the `[catalog]` tables in use, with a warning; a mistake inside them leaves the defaults in use.
- A `[catalog]` table in a project's `.dot-agent-deck.toml` is not used: the user configuration file's applies.
- Changes apply to cards already published. A removed action disappears from cards that offered it by its catalog name. After a field's type changes, a value that does not fit is hidden until the agent reports it again.

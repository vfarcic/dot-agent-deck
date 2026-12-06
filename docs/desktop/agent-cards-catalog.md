# Card Fields and Actions

The fields agents fill in on their [cards](agent-cards.md) and the actions they can offer you come from a catalog that each daemon of DOT Deck (`dot-agent-deck`) reads from its user configuration file. Change the actions in the desktop app with **Card actions** in a daemon's **⋯** menu on the Dashboard, or change fields and actions in the `[catalog]` table of `~/.config/dot-agent-deck/config.toml`; `dot-agent-deck card catalog` prints the catalog the daemon uses.

## The default catalog

The deck's defaults are the fields `progress`, `next-step`, `details`, `pull-request`, `issue` and `links`, and the actions **Go ahead** and **Merge it**. The actions **Reply**, **Open**, **Close** and **Close, keep worktree** are the deck's own and cannot be removed or changed.

Earlier releases also had an **Explain** action on every card; to keep it, add it to your catalog as the example in [In the file](#in-the-file) shows. A `remove = ["explain"]` you wrote to hide it still works and needs no change.

Agents can also report fields and actions that are not in the catalog. You see them marked **custom** in the Card tab, and an action the agent suggested says so when you hover its icon.

## The Card actions editor

Each daemon's header on the Dashboard has a **⋯** button just left of **New agent**. Choose **Card actions** in its menu to add, change, hide or remove the actions that daemon's agents can offer, without editing a file. Two shortcuts open it too: **Edit card actions** in the selection bar, for the daemon of the selected cards ([Send one action to many agents](agent-cards.md#send-one-action-to-many-agents)), and **Edit** beside **Actions** in an agent's Card tab, for that agent's daemon. The editor's title names the daemon, such as **Card actions: Local daemon**. It lists each action of the catalog with:

- its icon, label, the exact text it sends and when agents should offer it;
- where it came from: **deck default**, **deck default, your version** for a default you changed, or **yours**; a default you hid is listed too, marked **hidden**;
- what you can do with it: **Edit** on each action; **Remove** on your own; **Hide** on a deck default, which stops agents offering it; **Restore** on a hidden or changed default, which brings it back as the deck ships it.

**Add action** and **Edit** open a form with:

- **Name**: lower-case letters, digits and dashes; it cannot change once the action exists.
- **Label**, and **Text it sends**, sent exactly as written, line breaks included.
- **Tell agents when to offer it**: agents read it to decide when to put the action on their card; it is not shown on the card.
- **Icon**, chosen with **Choose icon** from a grid you can search.
- **Placement**: **Show on the card**, the default, draws the action as an icon on the cards that offer it; **Only in the Card tab** lists it only when you open a card.
- **Ask before sending**, and **Offer on every card**.

**Save** writes the action, and the change reaches the cards at once, with no restart. If the daemon refuses it, the form says why and keeps what you typed. If the daemon's answer never arrives, the change may or may not have been saved: the editor says so, keeps your form, and reads the list again so you can see which (press **Refresh** if it could not). **Refresh** reads the list again whenever you want, keeping the form. **Remove** asks first, naming the action.

The editor edits the catalog of the daemon whose **⋯** you opened it from: that daemon's own user configuration file, on its own machine, whose path the editor shows. To change another daemon's actions, open **Card actions** from that daemon's **⋯**. If the editor cannot read a daemon's actions, it says why and lists none, rather than showing the deck's defaults as if they were that daemon's; when the daemon finds problems in the file, the editor lists them above the actions. Other settings, the catalog's fields and the comments in the file are kept as they are. A file the daemon cannot read is not overwritten: the editor says what is wrong, and you fix the file by hand.

A daemon from an earlier release cannot be edited from the app: the editor says so and offers no changes for it. Upgrade that daemon, or edit its file. The editor changes actions only; the fields agents fill in are changed in the file.

### When a save is refused

A save is refused, with nothing written, when:

- the action you are changing is no longer what the editor showed you, because something changed it in the file since the editor read it, or the file changed while the daemon was preparing the save: press **Refresh**, check the action, and save again (the form keeps what you typed);
- a `dot-agent-deck config set` kept it waiting more than a few seconds. The editor and `config set` wait for each other so they do not overwrite each other's change; whichever gives up saves nothing and can be run again;
- the lock file beside the configuration file, `.dot-agent-deck-config.lock`, is not safe to use: another user made it, others can read or write it, it has another hard link, or it is not a regular file. The editor and `config set` both refuse and name it. Remove it if you did not make it, then try again;
- a folder on the path to the file can be changed by another user: a folder every user can write to, a folder writable by a group other users are in, or a folder that belongs to another user. A folder only your own private group can write to, as Ubuntu and Debian set up the folders you create, is fine. The message names the folder; keep the configuration in folders only you can change;
- the file cannot be replaced in one step: it has another hard link, or its folder does not let the daemon create a file beside it. Edit the file by hand, or move it;
- the file, or its folder for new files, has an access control list (`setfacl` on Linux, `chmod +a` on macOS) that the saved file would not keep. Edit the file by hand, or remove the access control list;
- the configuration path is a link whose target is missing, or is not a regular file.

### By voice

With voice control on, you can say:

| Say | What happens |
| --- | --- |
| "open card actions", "open card actions on build box" | Opens the **Card actions** editor of that daemon. With one daemon on the Dashboard you need not name it. With several, and cards selected on only one of them, it opens that daemon's; otherwise the app asks which. In an agent's pane opened from the Dashboard, it opens the editor of that agent's daemon. |
| "add a card action" | Opens the editor's form for a new action, empty, for you to fill in and save. |
| "edit the ship it action" | Opens that action's form, named by its label. |
| "remove the ship it action" | Opens the confirmation for removing that action of yours. Nothing is removed until you press **Remove**. |
| "refresh the card actions" | Reads the open editor's list again, keeping what the form holds. |
| "icon rocket" | In the form, chooses that icon, by the name its grid shows. |
| "ask before sending" / "send without asking" | In the form, ticks or unticks **Ask before sending**. |
| "offer on every card" / "only when agents suggest it" | In the form, ticks or unticks **Offer on every card**. |
| "show it on the card" / "only in the Card tab" | In the form, sets **Placement**. |

Every change to the file is a press of yours: **Save**, **Remove**, **Hide** and **Restore** are not done by voice, so a misheard word never becomes text an agent is sent.

## In the file

The catalog lives in a `[catalog]` table in your user configuration file, `~/.config/dot-agent-deck/config.toml` (or the file `DOT_AGENT_DECK_CONFIG` names). That is what the editor writes, and you can edit it yourself: it is how you change the fields, and how you change actions from the TUI, which has no cards view. The daemon reads that file, so for a daemon on another machine it is the file on that machine. Edits apply to the next card read or publish, with no restart.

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

[[catalog.actions]]                # the Explain action earlier releases offered on every card
name = "explain"
description = "Ask the agent to explain what it did and what it needs."
prompt = "Explain in a few sentences what you did and what you need from me, then update your card."
always = true
```

- A field or action with the same `name` as a default replaces it whole; a new name is added after the defaults.
- `description` tells agents when to use the entry. `prompt` is exactly what the action sends to the agent. It is your own text, so the deck sends it as it is, even when it starts with `/`. An action or answer the agent words itself may not start with `/`, `!` or `#`, and the agent's own action text, labels and questions may not hold a character you cannot see or one that changes the order text reads in; the deck refuses a card that has one.
- A field of type `pull_request` or `issue` is checked by the deck like the default `pull-request` and `issue` fields ([Pull requests and issues on a card](agent-cards.md#pull-requests-and-issues-on-a-card)).
- The desktop app shows each field in the Card tab, whatever its `placement`; `dot-agent-deck card list` reports each field's placement.
- An entry with a mistake (an unknown type, a missing description, a bad name) is skipped and the rest still apply. `dot-agent-deck card catalog` prints a warning for each one.
- A mistake elsewhere in the file that makes it unreadable, such as a missing quote in another setting, does not cost you the catalog: the deck reads the `[catalog]` tables on their own, uses them, and warns that the file needs fixing. A mistake inside the `[catalog]` tables themselves leaves the defaults in use, with a warning. `dot-agent-deck config set` keeps your `[catalog]` and its comments, and refuses to save over a file it cannot read.
- A `[catalog]` table in a project's `.dot-agent-deck.toml` is not used yet: the user configuration file's applies.
- Changes apply to cards agents already published. An action you remove disappears from the cards that suggested it by its catalog name; a card whose agent gave that action its own label and text keeps offering it, marked custom. When you change a field's type, a value an agent already reported is hidden if it does not fit the new type, until the agent reports it again.

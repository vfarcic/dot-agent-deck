# Work on a Project in Agent Substrate

An agent that DOT Deck (`dot-agent-deck`) runs in [Agent Substrate](substrate.md) works on your project in its own checkout, inside its sandbox, and its work comes back into your repository after each of its turns. To start one, choose the project's directory in the **New agent** form and **Run in: Substrate**. Then read its work with `dot-agent-deck pane work <pane>`, or merge it with `git` like any other branch.

This works the same for every agent, because the deck does the git work itself.

## What the agent starts with

The agent starts in `/deck/work/<project>` in its sandbox: a checkout of the commit your directory is on, on the same branch. When you choose a subdirectory of the repository, the agent starts in that subdirectory. An orchestration role with `runs_in = "substrate"` gets a checkout of the orchestration's project in the same way, and keeps it when the role restarts.

- **Commits you have not pushed** are sent along.
- **Uncommitted changes are not.** They stay on the deck's machine, and the form says so under **Run in**: `Uncommitted changes stay on this machine (3 files)`. Commit what the agent needs before you start it.
- **A directory with no git commit** starts the agent in an empty folder, `/deck/work`, and the form says that too.
- **Submodules and Git LFS files** are not fetched.

The sandbox clones the project from its remote over HTTPS, so:

- The remote has to be on a git host the agent can reach. The sandbox clones from the remote's host and path over HTTPS, whichever of these kinds its URL is: `https://`, `http://`, `git://`, or SSH (`git@github.com:owner/repo.git`, `ssh://git@github.com/owner/repo.git`, or the `git+ssh://` and `ssh+git://` spellings). Each of them is cloned as, for example, `https://github.com/owner/repo.git`. `github.com` is allowed by default; add another host to `git_hosts`.
- The port of an `https://` remote is kept. The port of any other kind is not, because it is not the HTTPS one: `ssh://git@git.example.com:2222/owner/repo.git` is cloned from `https://git.example.com/owner/repo.git`. When your host serves HTTPS on another port, change the remote's URL to the `https://` one that names that port (`git remote set-url`).
- The sandbox gets the remote's host and path, and none of its user name, password, query or fragment, so a token written into one of those parts does not reach the agent. The path is sent as it is: do not put a token in the path of the remote's URL, because it reaches the agent. A private repository needs `git_token_secret` instead: see [Credentials and Network for Agents in Substrate](substrate-credentials.md).
- When the project has several remotes, the sandbox clones from the first one on a host the agent may reach.
- A repository with no remote of the kinds listed above (no remote at all, or only a local path or a URL of another kind, such as `file://`) is sent whole from the deck's machine. A shallow clone cannot be sent whole, so its start is refused until you run `git fetch --unshallow` or add a remote of one of those kinds, and a whole repository past [the size limit](#the-size-limit) is refused too.
- When the project has remotes of those kinds but none on a host the agent's network allows, the start is refused with a message that names the host. Add that host to `git_hosts`, or to the role's `network`, and start the agent again: the deck does not send the whole repository instead.

If the checkout fails, the agent does not start, and its pane shows git's reason.

### The size limit

The commits sent with a start, and the work that comes back in one save, can each take up to 256 MiB. A start past that is refused. When the agent's uncommitted changes do not fit, its commits are saved without them, and the card says so; when its commits alone do not fit, the card says the work is not saved. A save of more than a million git objects is refused as well, and so is one that does not arrive from the sandbox within 15 minutes, or that git takes more than five minutes to read into your repository once it has arrived; the card says which. Push the commits, or raise the size limit with the `checkout.max_bundle` setting:

```bash
dot-agent-deck substrate set checkout.max_bundle 512Mi
```

By default, the deck stops the git processes that read a save back into your repository when they use more than 2 GiB of memory together on the deck's machine. The save is then refused, and the card names `checkout.import_memory`. Raise that setting in either client's Substrate settings or with the CLI, or set it to `0` for no limit:

```bash
dot-agent-deck substrate set checkout.import_memory 4Gi
```

The setting is a stop threshold, not a ceiling: the deck checks git's memory while git runs and stops it once it sees it past the setting, so git can use more before that, more so on a busy machine. On Linux, each git process also cannot allocate more than the setting. If the deck cannot read how much memory git is using, it stops git too, and the card says so instead of naming the setting. If the daemon was started with a lower memory limit of its own, git keeps that lower limit, and a save it stops shows git's own words instead of the setting's name.

## Where the agent's work goes

The deck saves the agent's commits and its uncommitted changes into your repository on the deck's machine, after each turn the agent reports. It also saves every five minutes while the agent is awake, so files a program it runs writes come back too, and when the agent exits or you stop it, and it tries a save before the agent goes to sleep; the card shows whether that save worked. Agents other than Claude Code do not report their turns from Substrate yet, so their work is saved at those other times.

A program the agent runs can write a file without printing anything, so the deck does not take an earlier save for the agent's work as it is now. A fetch, a close and a stop or restart of the daemon each ask the agent's sandbox again, even right after a save, and wake a sleeping agent for it first. When it cannot be woken, they say so with the reason, and what is not saved: its work since its last save, or all of it when nothing was saved yet.

Your branches, your files and your index do not change. The work is kept under names of its own:

| Name | What it holds |
| --- | --- |
| `refs/dot-agent-deck/substrate/<pane>/<branch>` | The agent's branch `<branch>`, such as `…/main` or `…/fix/login`. |
| `refs/dot-agent-deck/substrate/<pane>/HEAD` | The agent's commits when it is on no branch. |
| `refs/dot-agent-deck/substrate/<pane>/wip` | What the agent has not committed yet, new files included, as one commit. |
| `refs/dot-agent-deck/substrate/<pane>/claimed` | The deck's mark that this place belongs to this agent, so two agents' work does not land in one place. It points at the commit the agent started from or, when your repository no longer has that commit, at an empty commit of the deck's own with no files, and never at the agent's work; leave it, or delete it with the rest. |

The agent's card and row say how recent it is, in the TUI and the desktop app: `Work saved 2m ago`, or `Work not saved since 14:02:` and the reason. The deck tries a failed save again by itself.

To see the names, and to save the work now, run these on the deck's machine with the pane id that `dot-agent-deck daemon status` prints:

```bash
dot-agent-deck pane work <pane>
dot-agent-deck pane work <pane> --fetch
```

`--fetch` wakes a sleeping agent to save its work. `--json` prints the same for a script. In the desktop app, say "save the agent's work". Only you can ask for it: run from an agent's pane, the command is refused.

Then use the work with git, from your repository:

```bash
git log refs/dot-agent-deck/substrate/<pane>/main
git merge refs/dot-agent-deck/substrate/<pane>/main
```

The agent can also push and open a pull request itself from its sandbox, when the deck has a `git_token_secret`.

### Deleting saved work

The deck keeps saved work when the agent stops, crashes or is closed. It removes two names by itself: `wip`, once the agent has committed or dropped those changes, and `replaced/<commit>`. That one holds the last commit of a branch whose name the agent gave to another branch, such as `a` once it has `a/b`, which git cannot keep beside it. The deck removes it in the same save when one of the branches that save brings back includes that commit; otherwise it stays until you delete it. When the agent rewrites a branch, the name moves with it, and `git reflog <name>` lists what it held before.

Each save has the limits above, but nothing limits how much your repository grows over many saves, and a save that fails can leave objects behind that no name holds. Delete the saved work you no longer need, as below, then run `git gc`. It does not free the space at once: git keeps what no name holds until it is older than `gc.pruneExpire` (two weeks by default), and what a reflog still lists until that entry expires (`gc.reflogExpireUnreachable`, 30 days by default), so space can take that long to come back.

Keep those expiry settings well above a few minutes in a repository the deck saves into: a save writes its objects before the names that hold them, and a prune that expires them at once, `git gc --prune=now` or a `gc.pruneExpire` of `now`, can delete them in between. Prune at once only while nothing writes to the repository: no agent of any deck that saves into it, and no fetch, commit or other git command of yours.

A later agent in a pane with the same id gets a name of its own (`<pane>-2`). Delete one agent's work with:

```bash
git for-each-ref --format='delete %(refname)' refs/dot-agent-deck/substrate/<pane>/ | git update-ref --stdin
```

## Closing an agent whose work is not saved

Closing an agent, or its whole orchestration, saves its work first, which can take up to 30 seconds. If that fails, the close asks again: it says since when the work is not saved and why, and offers **Stop anyway** and **Cancel**. **Stop anyway** deletes the sandbox with the work that is not saved; in an orchestration, it loses only the work of the agents the question named, and any other agent's work is still saved before it stops. Closing an agent from its card in the desktop app, or several at once, asks in the same way. `dot-agent-deck close` refuses instead, with `unsaved-work`, and `--force` closes it all the same.

## What survives a crash

- **The agent's sandbox is lost** (it crashed, or the cluster removed it): everything up to the last save is in your repository. The last line of the pane says up to when, and under which name.
- **The deck's daemon stops or restarts:** its agents in Substrate stop and their sandboxes are deleted. These save the agents' work first, which can take up to 8 seconds, and then name each agent whose last work was lost:
  - `dot-agent-deck daemon stop` and `daemon restart` without `--force`, and `dot-agent-deck remote upgrade`.
  - In the TUI, **Upgrade all daemons** (`U`).
  - In the desktop app, **Stop daemon**, **Upgrade**, **Upgrade all** and **Replace daemon**.

  An agent that is asleep is woken for it. These do not save, so run `dot-agent-deck pane work <pane> --fetch` for each agent first, or what it did since the time on its card is lost:
  - `dot-agent-deck daemon stop --force` and `daemon restart --force`.
  - In the TUI, **Stop** in the dialog `Ctrl+C` opens, and the restart the TUI offers when its version differs from the daemon's, unless that daemon runs as a service.

To go on from saved work, merge or check out the saved name, then start a new agent in the same directory.

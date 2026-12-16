# Work on a Project in Agent Substrate

An agent that DOT Deck (`dot-agent-deck`) runs in [Agent Substrate](substrate.md) works on your project in its own checkout, inside its sandbox. To start one, choose the project's directory in the **New agent** form. **Closing the agent asks the cluster to delete its sandbox and everything in it**, so have it push what you want to keep first. [The deletion can fail](#keep-the-agents-work), and the deck does not tell you.

## What the agent starts with

The agent starts in `/deck/work/<project>` in its sandbox: a checkout of the commit your directory is on, on the same branch. When you choose a subdirectory of the repository, the agent starts in that subdirectory. An orchestration role gets a checkout of the orchestration's project in the same way, and keeps it when the role restarts.

- **Commits you have not pushed** are sent along.
- **Uncommitted changes are not.** They stay on the deck's machine, and the form says so: `Uncommitted changes stay on this machine (3 files)`. Commit what the agent needs before you start it.
- **A directory with no git commit** starts the agent in an empty folder, `/deck/work`, and the form says that too.
- **Submodules and Git LFS files** are not fetched.

The sandbox clones the project from its remote over HTTPS, so:

- The remote has to be on a git host the agent can reach: `github.com` is allowed by default; add another host to `git_hosts`. An `https://`, `http://`, `git://` or SSH remote (`git@github.com:owner/repo.git`, `ssh://git@github.com/owner/repo.git`) is cloned from its host and path over HTTPS, as `https://github.com/owner/repo.git`.
- The port of an `https://` remote is kept. The port of any other kind is not, because it is not the HTTPS one: `ssh://git@git.example.com:2222/owner/repo.git` is cloned from `https://git.example.com/owner/repo.git`. When your host serves HTTPS on another port, change the remote's URL to the `https://` one that names that port (`git remote set-url`).
- The sandbox gets the remote's host and path, and none of its user name, password, query or fragment, so a token written into one of those parts does not reach the agent. The path is sent as it is: do not put a token in the path of the remote's URL, because it reaches the agent. A private repository needs `git_token_secret` instead: see [Credentials and Network for Agents in Substrate](substrate-credentials.md).
- When the project has several remotes, the sandbox clones from the first one on a host the agent may reach.
- A repository with no remote of the kinds listed above (no remote at all, or only a local path or a URL of another kind, such as `file://`) is sent whole from the deck's machine. A shallow clone cannot be sent whole, so its start is refused until you run `git fetch --unshallow` or add a remote of one of those kinds, and a whole repository past [the size limit](#the-size-limit) is refused too.
- When the project has remotes of those kinds but none on a host the agent's network allows, the start is refused with a message that names the host. Add that host to `git_hosts` and start the agent again: the deck does not send the whole repository instead.

If the checkout fails, the agent does not start, and its pane shows git's reason.

### The size limit

The commits sent with a start can take up to 256 MiB, and a start past that is refused. Push the commits, or raise the limit with the `checkout.max_bundle` setting:

```bash
dot-agent-deck substrate set checkout.max_bundle 512Mi
```

## Keep the agent's work

The agent's commits and files are in its sandbox and nowhere else until it pushes them. Give the deck a `git_token_secret` ([Credentials and Network for Agents in Substrate](substrate-credentials.md)), and the agent can push its branch and open a pull request from its sandbox as it would on your machine. Ask it to, for example "commit everything, push the branch and open a pull request", and check the branch on your git host before you close the agent.

After any of these, expect the agent's sandbox to be gone, with everything in it that was not pushed:

- **Closing the agent**, its pane or its whole orchestration, from either client or with `dot-agent-deck close`, and closing an on-demand instance. The TUI and the desktop app ask first and say so: `The agent's sandbox and everything in it will be deleted.` The deck does not check for work that was not pushed.
- **Stopping or restarting the deck's daemon**, upgrades included.
- **Losing the sandbox**: the agent's pane then ends at `Substrate · link lost`, for example because the cluster removed the sandbox.

The deletion can fail, for example while the cluster cannot be reached, and the deck does not tell you. If a sandbox must be gone, check for it with `kubectl` ([What happens to the agent when the deck goes away](substrate.md#sleeping-agents)).

Putting an agent to sleep, restarting its pane and giving a `clear = true` role its next task keep the sandbox and its files.

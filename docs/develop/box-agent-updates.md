# Keeping the box's agent CLIs current

The maintainer's dev box runs the real-agent tests (lane 2, [`e2e-lanes.md`](e2e-lanes.md)), and those test whatever agent release happens to be installed. The maintainer decided on 2026-12-13 (issue #2806) that the box tracks each agent's **latest** release, so lane 2 runs against what users get: each agent's own self-update where it works, and a scheduled job for the rest.

## Which agent updates how

| Agent | How it stays current on the box |
| --- | --- |
| Claude Code | Updates itself (the native installer under `~/.local/share/claude/versions/`). Nothing on the box touches it. |
| Codex (`@openai/codex`) | The `dad-agent-update` timer. |
| Pi (`@earendil-works/pi-coding-agent`) | The `dad-agent-update` timer. |
| OpenCode 2.x (`@opencode/cli`) | The `dad-agent-update` timer, within major 2. |
| OpenCode 1.x (`opencode-ai`) | Stays pinned at `OPENCODE_1_VERSION`, off `PATH`: it exists only to keep the deck's 1.x support testable. |
| Devin, `agy` | Not covered: bootstrap installs them when they are missing, as before. |

**Why the timer and not the agents' own commands.** None of the three updates itself unattended on the box. Codex's `codex update` runs `npm install -g @openai/codex` with the first `npm` on `PATH` (the command is in its binary), and on the box that is the devbox `npm`, whose global prefix is read-only in `/nix/store`, while Codex lives in its own Node install at `~/.local/lib/nodejs`. Pi's `pi update --self` infers its prefix from its own path (its `dist/config.js`), which is right, but that prefix is root's `/usr/local`, because bootstrap installs Pi with `sudo npm install -g`. OpenCode's `opencode upgrade` installs by one of the methods it lists (curl, a global npm, pnpm, bun and others), and none of them is the non-global npm prefix at `~/.local/share/dot-agent-deck/opencode-2` the box runs it from. Both of the first two are manual commands besides. So the timer runs the `npm install` each agent's updater would, with `--prefix` set to where the agent's binary actually resolves, and no agent's own updater runs unattended, where a prompt would have nobody to answer it.

## The `dad-agent-update` timer

`scripts/box/bootstrap.sh` installs `scripts/box/user/dad-agent-update.sh` as `~/.local/bin/dad-agent-update` and enables the user units `dad-agent-update.service` and `dad-agent-update.timer`, the same way it installs `dad-box-cleanup`. It installs them after the agents, because enabling the timer can start the first run straight away. The timer fires every 4 hours (30 minutes after boot, then 4 hours after each run, with up to 15 minutes of random delay). The issue asked for a daily run; it runs more often because a run skips every agent that has a process running, and on a box that runs agents most of the day a once-a-day attempt would rarely find a quiet moment. A run that finds everything current costs three `npm view` queries.

For each of Codex, Pi and OpenCode, one run:

1. Finds the agent's executable on `PATH`, looking past the deck's telemetry launchers, and resolves it into its npm package. An agent that is not installed, or not installed from npm, is reported and left alone.
2. Reads the installed version from the package's `package.json`, and the newest release from npm: the `latest` tag for Codex and Pi, and for OpenCode the newest release within the major it has (`npm view @opencode/cli@2`), because the deck's support for a new OpenCode major comes before the box runs it and the install directory is named for major 2. Versions compare by semver precedence, so an installed prerelease is older than its release. Anything npm answers that is not a version (an error body) is a warning and installs nothing. An agent on its newest release is reported current once its binary exits cleanly from `--version` reporting exactly that release; one whose binary does not answer is a warning to reinstall it by hand, not "current".
3. **Skips the agent while it is busy**, and tries again on the next run. Replacing an install under a running agent can break it mid-session, and the box runs many agents at once. It is busy while:
   - a process of it runs: one whose executable is inside the package (Codex's and OpenCode's native binaries), one with an absolute argument that resolves into it (Pi's and Codex's `node` launchers), or one with the agent's process name. Each is checked on its own, so another user's process, whose executable link cannot be read, is still caught by its name or command line;
   - another install may be changing the prefix: a process with the prefix as an argument, `scripts/box/bootstrap.sh` or `scripts/install-pinned-opencode.sh` running, or any `npm` on the box that writes a package tree (`install`, `ci`, `update`, `uninstall`, `rebuild`, `prune`, `dedupe`, `link`, `audit fix`, and their aliases). npm rewrites its process title to `npm install <specs>` without its flags, so which prefix it is changing cannot be read, and any of them counts. Only a process that is npm counts: npm's rewritten title, the `npm` executable, or `node` running `npm-cli.js`. It counts by its command, the first word after npm's own options, so `npm view install version` and `npm run update` do not count, and neither does an agent whose prompt mentions `npm install`. Where an option the updater does not know may have taken the next word as its value (`npm --fetch-retries 5 install`), that word is passed over unless it names a writer, so an ambiguous command line errs towards busy. A scan that fails defers the agent to the next run rather than reading as nothing busy, and that includes a scan that collected no executable paths from a process table that has them.

   A process started between this check and the end of the install is not seen. The window is the install's own duration; closing it would need staging the new release beside the old one and switching atomically, which npm's in-place install does not offer.
4. Skips the install, with a warning, while npm's `ignore-scripts` is set for the npm, user and prefix that would install (so a prefix's `.npmrc` or root's configuration counts): OpenCode's postinstall puts its binary in place, so the install would replace a working OpenCode with one that cannot start.
5. Installs `<package>@<newest>` into the prefix the agent lives in: `npm install -g --prefix <prefix>` for a global install, `npm install --prefix <prefix> --no-save` for OpenCode's. It uses the `npm` inside the prefix when the prefix is a Node install of its own, as Codex's is. A global prefix the user cannot write (Pi's `/usr/local`) is installed with `sudo -n npm`: root's own `npm` from sudo's `secure_path`, as bootstrap installs it, never an `npm`, `node` or `PATH` of the user's. `DAD_AGENT_UPDATE_SUDO=0` in the service's environment makes it warn and skip instead. Each install gets 20 minutes (`INSTALL_TIMEOUT`) before it is stopped, and the service gets two hours.
6. Checks that `package.json` now names the new version and that `<agent> --version` reports it. For OpenCode's own prefix, the working `node_modules` is first moved aside and the release installed fresh. This happens only when that `node_modules` holds nothing but `@opencode/cli` and its platform packages; a prefix shared with anything else is a warning to upgrade it by hand. If the install fails, or the new binary does not answer with the new release (its postinstall held back by `ignore-scripts` or any other npm policy), the old `node_modules` is moved back and the run logs `restored <version>`. A run stopped while the copy is aside (`systemctl --user stop`, Ctrl-C) puts it back before exiting, and one killed outright leaves it as `node_modules.dad-agent-update-prev`. The next run deals with that first: it waits while another installer is busy with the prefix, drops the copy when a working install has been put there since, and otherwise puts the copy back. A copy is only ever deleted after a rename to `node_modules.dad-agent-update-old`, a name nothing restores, so a deletion cut short cannot come back as an install. Codex and Pi keep npm's own in-place replacement: neither package has an install script of its own (checked on codex-cli 0.169.0 and Pi 1.8.0).

A failed or timed-out upgrade is a warning rather than a failed unit: it logs the error and the version still installed, and the next agent is tried. A run stopped mid-way exits 143, which the service lists in `SuccessExitStatus`, so `systemctl --user --failed` shows the unit only when systemd gave up on the run at its two-hour `TimeoutStartSec` or the script could not start. Two runs of the updater never overlap (a lock next to the log).

### Reading what it did

Each run writes one line per agent to the journal and to `~/.local/state/dad-agent-update.log`:

```text
2026-12-13T16:02:11+00:00 codex: upgraded 0.169.0 -> 0.177.4
2026-12-13T16:02:13+00:00 pi: 1.8.0 -> 1.10.0 skipped, busy (pid 3579656: the agent running, or an install in progress); next run tries again
2026-12-13T16:02:15+00:00 opencode: 2.5.1 is current
2026-12-13T20:01:40+00:00 WARNING codex: upgrade 0.177.4 -> 0.178.0 failed or timed out: npm ERR! ...; now 0.177.4
2026-12-14T00:03:02+00:00 WARNING opencode: upgrade 2.5.1 -> 2.5.3 installed, but `opencode --version` reports 'nothing'; restored 2.5.1
```

```bash
tail ~/.local/state/dad-agent-update.log
journalctl --user -u dad-agent-update.service
systemctl --user list-timers dad-agent-update.timer
dad-agent-update --dry-run   # what a run would do now, changing nothing
systemctl --user start dad-agent-update.service   # a run now
```

`--dry-run` still reads the installed and the latest versions and reports which agents are running, but installs nothing; its log lines end in `(dry run)`.

## How this relates to the OpenCode pins

Two pins name an OpenCode release: `OPENCODE_2_VERSION` and `OPENCODE_1_VERSION` in `scripts/box/bootstrap.sh`, each equal to the matching `scripts/opencode-pins/v*/package.json` that CI's lane 1 installs (`scripts/install-pinned-opencode.sh`). Renovate moves each pair together, and `xtask/linkage-check`'s `pin_lockstep` tests fail when they disagree. None of that changes.

- **CI's lane 1 keeps its pins.** `scripts/install-pinned-opencode.sh` installs each pin exactly, and the lane-1 OpenCode tests run those.
- **On the box, `OPENCODE_2_VERSION` is a floor.** Bootstrap installs it into `~/.local/share/dot-agent-deck/opencode-2` when that prefix is empty or holds something older, and leaves a newer 2.x alone, so re-running bootstrap does not undo the timer. The timer then moves that prefix to the latest 2.x. So on the box, `DOT_AGENT_DECK_OPENCODE_TEST_BIN=v2` and the `opencode` on `PATH` (a link into that prefix) both run the latest 2.x, not CI's pin.
- **To run CI's exact 2.x on the box**, run `scripts/install-pinned-opencode.sh`. It reinstalls the pin, and the next timer run moves the prefix back to the latest release.
- **OpenCode 1.x stays on `OPENCODE_1_VERSION`**: the timer does not touch it.

## Testing a change to the updater

Do not run a real upgrade against the box's agents to test a change: other sessions are using them. Two things are safe:

- `dad-agent-update --dry-run` against the real installs, which reads versions and processes and installs nothing.
- `bash scripts/box/test-dad-agent-update.sh`, which runs the updater against stand-in agents and a stand-in `npm` in a temporary directory, and checks bootstrap's OpenCode floor. It covers:
  - the dry run;
  - each kind of busy process (the agent running by executable, argument or name, another install, bootstrap running, an npm writing a package tree, a running agent after a bare `node` in the table, an option of unknown arity before the command, a scan whose executable collection fails) and processes that are not busy (read-only npm commands, a prompt that mentions npm);
  - a read-only prefix with sudo turned off, and `ignore-scripts`;
  - a failed install, then the next run;
  - OpenCode's working copy restored after a failed install, after one whose postinstall was held back, after a stop mid-install, and by the next run after a kill (not while another installer or an `npm install` is running, and not over a working install); a shared prefix left alone;
  - OpenCode's major hold, an install whose binary does not answer or reports another version, and a prerelease;
  - a registry error in place of a version;
  - the log.

  It takes about half a minute. Its busy checks read a fixture process table (`DAD_AGENT_UPDATE_PROC`) so the host's own processes cannot change the result, apart from one check that starts a process and finds it in the real `/proc`. Nothing in CI runs it, so run it after changing either script. The updater's test hooks are `DAD_AGENT_UPDATE_PROC` (the process table to read, `/proc` by default), `DAD_AGENT_UPDATE_AGENTS` (space-separated `name:package[:hold-major]` entries in place of the three agents), `NPM` (the `npm` to run) and `LOG`.

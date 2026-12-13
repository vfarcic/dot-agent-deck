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
2. Reads the installed version from the package's `package.json` and npm's `latest` release with `npm view`. A current agent is left alone. OpenCode is held to the major it has, because the deck's support for a new OpenCode major comes before the box runs it, and the install directory is named for major 2.
3. **Skips the agent while any process of it is running**, and tries again on the next run. Replacing an install under a running agent can break it mid-session, and the box runs many agents at once. A process counts as the agent's when its executable is inside the package (Codex's and OpenCode's native binaries), when an absolute argument resolves into it (Pi and Codex's `node` launchers), or when its process name is the agent's name. A process started between this check and the install is not seen.
4. Installs `<package>@<latest>` into the prefix the agent lives in: `npm install -g --prefix <prefix>` for a global install, `npm install --prefix <prefix> --no-save` for OpenCode's. It uses the `npm` inside the prefix when the prefix is a Node install of its own, as Codex's is. A prefix the user cannot write is installed with `sudo -n`, as bootstrap installs it; `DAD_AGENT_UPDATE_SUDO=0` in the service's environment makes it warn and skip instead.
5. Checks that `package.json` now names the new version and that `<agent> --version` reports it. The second check catches a package whose postinstall puts the platform binary in place (OpenCode's) when npm's `ignore-scripts` held it back.

A failed upgrade is a warning, never a failed unit: it logs the error and the version still installed, and leaves the agent there. Two runs never overlap (a lock next to the log).

### Reading what it did

Each run writes one line per agent to the journal and to `~/.local/state/dad-agent-update.log`:

```text
2026-12-13T16:02:11+00:00 codex: upgraded 0.169.0 -> 0.177.4
2026-12-13T16:02:13+00:00 pi: 1.8.0 -> 1.10.0 skipped, running as pid 3579656; next run tries again
2026-12-13T16:02:15+00:00 opencode: 2.5.1 is current
2026-12-13T20:01:40+00:00 WARNING codex: upgrade 0.177.4 -> 0.178.0 failed; now 0.177.4: npm ERR! ...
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

Do not run a real upgrade against the box's agents to test a change: other sessions are using them. `dad-agent-update --dry-run` against the real installs is safe. For the upgrade paths, point the script at stand-ins: `DAD_AGENT_UPDATE_AGENTS` takes space-separated `name:package[:hold-major]` entries in place of the three agents, `NPM` names the `npm` to run, and `LOG` moves the log. Give the stand-ins names no real process has, because the running check reads the real `/proc`. Issue #2806's pull request describes the stand-in run it was checked with: a fake `npm`, a global and a local stand-in prefix, a deck launcher shim ahead on `PATH`, and a stand-in process of each kind for the running check.

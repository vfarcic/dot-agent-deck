# Antigravity on a Gemini API key: the `agy-neon` launcher

From 2026-12-01 to 2026-12-14 the `mixed` orchestration in `.dot-agent-deck.toml` ran its reviewer as Antigravity (`agy`) on `gemini-4-neon-high`, through the `agy-neon` devbox script (issue #2440). The maintainer took it out of `mixed` on 2026-12-14 because running it through a Gemini API key costs too much; the launcher stays in `devbox.json`, and `.dot-agent-deck.toml` keeps it as a commented alternative for the reviewer role, so this page still describes how it works. The real-agent Antigravity tests are unaffected (they do not use this launcher, below). That model is offered to a Gemini API key, not to an ordinary `agy` sign-in, so the reviewer authenticates with the key while the maintainer's own interactive `agy` stays on their sign-in. This page records how the launcher does that, what was measured, and the traps found on the way. The Antigravity measurements here were taken with `agy` 1.5.21 on Linux on 2026-12-01, and the pi ones in the last section with pi 1.3.0.

## What the launcher runs

```sh
AGY_NEON_SETTINGS=$(jq -cn --arg ws "$PWD" --arg real "$(pwd -P)" '{modelProvider: "gemini", trustedWorkspaces: ([$ws, $real] | unique)}')
AGY_CLI_DISABLE_AUTO_UPDATE=true agy --settings "$AGY_NEON_SETTINGS" --model gemini-4-neon-high --dangerously-skip-permissions
```

- **`--settings` selects the key, for this process only.** `agy --settings <json>` takes `settings.json` keys "for this session only, never saved" (its `--help`). `{"modelProvider": "gemini"}` there makes `agy` authenticate with `GEMINI_API_KEY` instead of the sign-in token, exactly as the same key in `~/.gemini/antigravity-cli/settings.json` would, without writing that file. The role's `agy` keeps the real `HOME`, which it needs: the deck's hook lives in `~/.gemini/config/hooks.json`.
- **`GEMINI_API_KEY` comes from `.env.vals.yaml`** (`ref+gcpsecrets://vfarcic/google-gemini-api-key`), which `devbox.json`'s `init_hook` exports when `USE_VALS` is set, like every other key the launchers use. Its value is written nowhere in the repository.
- **The key alone changes nothing.** With `GEMINI_API_KEY` exported and no `modelProvider`, `agy models` still lists only the sign-in's models. So exporting the key into every devbox shell does not move the maintainer's own `agy` off their sign-in; only the launcher's `--settings` does.
- **`trustedWorkspaces` lists the worktree the role starts in, as `$PWD` and as its symlink-free `pwd -P` form, for the session.** `agy` asks "Do you trust the contents of this project?" for every folder not listed in `trustedWorkspaces`, and the list is matched by exact path: `/home/<user>` being trusted did not stop it asking in `/home/<user>/code/<worktree>`. Both forms are listed because the match is by path text, and a worktree reached through a symlink has two (the live-test seeding in `tests/support/antigravity_live.rs` lists both for the same reason). Every dispatch runs in a new worktree, so without this the reviewer stops at that prompt, its card on **Needs Input**, until a person answers it in the pane. The list in `--settings` is not saved either.
- **`--dangerously-skip-permissions`** lets the role run shell commands and read files without a permission prompt, as `--approve` does for the pi launchers and `--ask-for-approval never` for `codex-big`.
- **`AGY_CLI_DISABLE_AUTO_UPDATE=true`** keeps an unattended role from updating `agy` under itself mid-run; the maintainer's own `agy` still updates the shared binary.

The role declares `agent = "agy"`, the name the deck's registry gives Antigravity (`detect_basenames` in `src/agent_registry.rs`); `agent = "antigravity"` would resolve to no agent.

## How it was checked

- `agy --settings '{"modelProvider":"gemini"}' models` with the key exported listed `gemini-4-neon-{low,medium,high,xhigh}`, the Carbon, Hydrogen and Argon models and the Gemini 3.x models; plain `agy models`, with or without the key exported, listed only `gemini-4-hydrogen-{low,medium,high,xhigh}`. Without the key, the `--settings` form exits 1 with `modelProvider is set to "gemini" in settings.json, but the GEMINI_API_KEY environment variable is not set`.
- `devbox run agy-neon`, started interactively under the environment a deck daemon starts roles with (no devbox variables, `USE_VALS=true`), drew `Gemini API key` and `Gemini 4 Neon (High)` in its header with no trust prompt, ran `git diff --stat` on request without a permission prompt and answered.
- `~/.gemini/antigravity-cli/settings.json` had the same hash before and after every run.

## Traps

- **A nested `devbox run` does not run `init_hook`.** Inside a devbox environment (`__DEVBOX_SHELLENV_HASH_*` set), `devbox run` reuses the parent's environment, so a key added to `.env.vals.yaml` after that shell started is not exported. The deck passes its daemon's environment on to the roles it starts, so a role's `devbox run` resolves `.env.vals.yaml` afresh only when the daemon itself was started outside a devbox shell (the maintainer's daemon on 2026-12-01 had `USE_VALS` and no devbox variables); a daemon started from inside one hands its roles that shell's resolved keys, and a key added since needs the daemon restarted outside it. To reproduce a role's start from inside an agent's pane, start the command under `env -i HOME=$HOME PATH=… USE_VALS=true`.
- **`devbox run agy-neon models` starts the TUI**, not the `models` subcommand: arguments devbox appends land after the launcher's flags. List the key's models with `agy --settings '{"modelProvider":"gemini"}' models`, with `--settings` before the subcommand: `agy models --settings …` fails with `flags provided but not defined`.
- **The real-agent tests do not use this launcher.** `tests/support/antigravity_live.rs` seeds a throwaway `HOME` whose `settings.json` sets `modelProvider` when only `GEMINI_API_KEY` is available, and copies the sign-in token otherwise. Their default model, `gemini-4-hydrogen-low` (`antigravity_test_model`, overridable with `DOT_AGENT_DECK_ANTIGRAVITY_TEST_MODEL`), is offered both ways.

## The release role on pi

The same issue moved `mixed`'s release role to pi (`pi-release`: `gpt-6.1-sol` at `--thinking low` through `openai-codex`), and the 2026-12-14 change moved it back to Claude Sonnet (`agent-release`), keeping `pi-release` as a commented alternative. Its prompt says to run `/pr-create`, and merges go through `/merge-pr`, both skills under `.claude/skills/`. pi does not read `.claude/skills/`, but it discovers project skills in `.agents/skills/`, which is a symlink to `../.claude/skills`; `pi-release` listed all of the repository's skills at start-up, and asked to follow `/pr-create` and `/merge-pr` it loaded both as skills and read their `SKILL.md` files. So the release prompt names the skills, not the files. Keep `.agents/skills` pointing at `.claude/skills`: removing it would leave pi with no project skills.

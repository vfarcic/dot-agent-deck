# The check on the cluster setup agent's command

The agent that adds a deck in a Kubernetes cluster (PRD #2662) holds the user's kubeconfig, and its brief has it ask before each command that writes. So the daemon refuses to start it with a command that lets it run commands without asking, or with one it cannot read. The user's side is in [Connect to a Deck in a Kubernetes Cluster](../remote-kubernetes.md#let-an-agent-add-it); the code is `src/blanket_approval.rs`.

`in_start` is the one entry point. The daemon calls it for a start of kind `add-cluster-deck` (`src/daemon_protocol.rs`), and the desktop app calls it as the user types (`desktop/src-tauri/src/cluster_setup.rs`). The browser fixture has a smaller stand-in (`desktop/src/lib/clusterSetup.ts`), which refuses every `NAME=value` assignment, among other commands the app allows.

## What may start it

The program must be an agent of `src/agent_registry.rs`, by the last part of its path. It may stand behind these launchers, followed up to 16 deep in one command, and shells, followed a few scripts deep:

- `sudo`, `env`, `nice`, `nohup`, `time`, `command`, `exec`
- `devbox run`
- `npx`, `pnpx`, `bunx`, `pnpm dlx`, `yarn dlx`
- `sh`, `bash`, `zsh`, `dash`, `ksh` or `ash` with `-c`

Each launcher's options are listed in `launcher_end`; one that is not there is refused, because the reader cannot tell which word is the program. `env -S` is left out on purpose: env splits its argument by quoting, escapes and variables of its own.

## Options that name a file

What a file sets is not in the command, so these are refused: `devbox run --env-file` and `-c`/`--config`, and a shell's `--rcfile` and `--init-file`.

## Variables that lead to a file

A variable the command sets (before the program, with `env NAME=…` or with `devbox run -e NAME=…`) is refused when it is listed below for a launcher or shell that comes after it. One that is removed again first (`env -u`, `env -i`, `exec -c`, `devbox run --pure`) does not count, except that `devbox run --pure` keeps `HOME`, `PATH` and `TERM`.

The name alone decides. `HOME`, `ZDOTDIR`, `BASH_ENV` and `ENV` are refused before any shell, whichever shell it is and whatever its options, so `HOME=x bash --noprofile --norc -c claude` and `BASH_ENV=x dash -c claude` are refused although neither would read the file. That is one simple rule that does not model each shell's startup files, and the remedy is easy: set the variable outside the command.

"Tried" below means run on 2026-12-23 with a harmless file, on Linux.

| Before | Variable | Source |
|---|---|---|
| a shell | `BASH_ENV` | `man bash`; tried with bash 5.3 |
| a shell | `ENV` | `man bash`; tried: `sh` reads it when interactive |
| a shell | `HOME` | tried: a login shell's profile |
| a shell | `ZDOTDIR` | zsh's manual, "Files" |
| `devbox run` | `DEVBOX_CONFIG` | `devbox run --help`; tried with devbox 0.23.1 |
| `devbox run` | `NIX_USER_CONF_FILES`, `NIX_CONF_DIR`, `NIX_CONFIG`, `XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `HOME` | devbox runs Nix; each one tried with Nix 2.34 itself, whose `config show` then gave the file's value (`NIX_CONFIG` holds the settings, not a file) |
| `sudo` | `SUDO_ASKPASS` | `man sudo`: the program `-A` runs |
| a package runner | `HOME`, `XDG_CONFIG_HOME` | `HOME` tried with npm 11.20 and pnpm 12.9, `XDG_CONFIG_HOME` with pnpm; Bun's bunfig page names both |
| a package runner | `NODE_OPTIONS` | tried: `--require ./file` runs in `npx` |
| a package runner | `npm_config_*`, `pnpm_config_*` | npm's config code and pnpm's configuration page; `userconfig` tried with both |
| a package runner | `YARN_*`, `BUN_*` | Yarn's yarnrc page and Bun's environment page; neither was installed |
| a package runner, on Windows | `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` | pnpm's page for `LOCALAPPDATA`; the others not checked |
| any of them | `LD_*`, `DYLD_*` | `man ld.so` for `LD_*`; macOS's `DYLD_*` not checked |

The package runners are `npx`, `pnpx`, `pnpm`, `yarn` and `bunx`. They take most of their settings from variables, so those are matched by prefix, in any case, and harmless ones such as `NPM_CONFIG_REGISTRY` are refused with the rest. On Windows every name matches in any case.

## The agent's own options

`options` reads the words after the program and refuses the ones `rule` and `dangerously` name. An option's value is skipped, by the registry's own option lists (`option_value` in `src/agent_registry.rs`). A value that starts with a dash is skipped only for Claude Code, Pi and Antigravity, whose parsers take it; for the others it is read as an option, so `opencode --model --auto` is refused. Antigravity takes each option with one dash or two, and both are read. On Windows a program is known by its name in any case (`CLAUDE.EXE`).

## What it does not see

- The environment the daemon runs in or a start is given, but for `DEVIN_PERMISSION_MODE`, and a launcher's own configuration, such as the `devbox.json` of the current directory.
- A shell alias or function, and a file named after an agent that is something else, including one that `PATH=…` in the command leads to.
- An agent's own settings and profile files.

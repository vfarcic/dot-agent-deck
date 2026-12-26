# The check on the cluster setup agent's command

The agent that adds a deck in a Kubernetes cluster (PRD #2662) holds the user's kubeconfig, and its brief has it ask before each command that writes. So the daemon refuses to start it with a command that lets it run commands without asking, or with one it cannot read. The user's side is in [Connect to a Deck in a Kubernetes Cluster](../remote-kubernetes.md#let-an-agent-add-it); the code is `src/blanket_approval.rs`.

`in_start` is the one entry point. The daemon calls it for a start of kind `add-cluster-deck` (`src/daemon_protocol.rs`), and the desktop app calls it as the user types (`desktop/src-tauri/src/cluster_setup.rs`). The browser fixture has a smaller stand-in (`desktop/src/lib/clusterSetup.ts`), which refuses every `NAME=value` assignment, among other commands the app allows.

## What may start it

The program must be an agent of `src/agent_registry.rs`, by the last part of its path: one of the names in its `detect_basenames`. It may stand behind these launchers, followed up to 16 deep in one command, and shells, followed a few scripts deep:

- `sudo`, `env`, `nice`, `nohup`, `time`, `command`, `exec`
- `devbox run`
- `npx`, `pnpx`, `bunx`, `pnpm dlx`, `yarn dlx`
- `sh`, `bash`, `zsh`, `dash`, `ksh` or `ash` with `-c`

The word right after a package runner (the third line) must be one of two things: an agent's own program name (`npx claude`), or one of the agents' own npm packages (`AGENT_PACKAGES`), with a version or tag (`@1.2.3`, `@latest`) or without. Anything else is refused before it is read as a launcher or a path: another package, a repository (`example/env`), a directory (`./env`), an address, an archive, and a launcher's name (`npx env claude`), because what npm then runs is not in the command.

| Agent | Package |
|---|---|
| Claude Code | `@anthropic-ai/claude-code` |
| Codex | `@openai/codex` |
| OpenCode | `opencode-ai` (1.x), `@opencode/cli` (2.x) |
| Pi | `@earendil-works/pi-coding-agent` |
| Devin | `devin` |

Each was looked up in the npm registry on 2026-12-23. Antigravity has no package there. Pi's former one, `@mariozechner/pi-coding-agent`, is deprecated and left out. What follows the package's `@` must be a version, a range or a tag: npm also takes another package there (`npm:other`), an address, a directory or an archive, and runs that instead.

An agent's own program name is taken without a version, since `npx` runs the installed program of that name. Where none is installed, a runner downloads the npm package of that name, which for `claude`, `codex` and `pi` is not the agent's. That is the same limit as a file named after an agent that is something else. With a version it can only be that package, so `npx claude@1.2.3` is refused.

With `-p`/`--package` the package is the option's value and the word after the options is a program, which can come from that package. So each package named that way must be in the table, and the word an agent's program name: `npx -p @anthropic-ai/claude-code claude`.

The desktop's browser preview has no backend, so it answers with a small reader of its own (`desktop/src/lib/clusterSetup.ts`). The packages and the package-runner cases it must agree on are in `desktop/src/lib/cluster-setup-commands.json`, which a Rust test and a vitest both read. `-p=<package>` and a program name with a Windows ending behind a runner (`npx claude.cmd`) are refused by both.

A program started directly must have an agent's program name too: `@openai/codex` and `opencode-ai` are then programs the deck does not know. A word that starts with `@` is never read as a path.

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

`options` reads the words after the program and refuses the ones `rule` and `dangerously` name. An option's value is skipped, by the registry's own option lists (`option_value` in `src/agent_registry.rs`). A value that starts with a dash is skipped only for Claude Code, Pi and Antigravity, whose parsers take it; for the others it is read as an option, so `opencode --model --auto` is refused. Short options given together are read as one word: in `claude -cn X`, `X` is the value of `-n`, whatever it looks like, and in `claude -nc X` the value is `c`. The same is done for OpenCode, by the rule of yargs, 1.x's parser; whether 2.x takes them together was not tried. Codex and Devin take no value that starts with a dash, so there the word after such options is read as an option in any case. Antigravity takes each option with one dash or two, and both are read. On Windows a program is known by its name in any case (`CLAUDE.EXE`).

### Options that set or load settings

An option that gives the agent settings, or says which are loaded and from where, is refused (`sets_or_loads_settings`), whatever its value unless the table gives one, with the same sentence as a program the deck does not know: DOT Deck does not read what it brings, and that can change what the agent asks about. "Not in its help" means that the installed CLI's parser accepts it and `--help` does not list it. Checked on 2026-12-23, on Linux.

| Agent, version | Option | Why |
|---|---|---|
| Claude Code 2.1.357 | `--settings`, `--managed-settings` (not in its help) | settings, as JSON or a file |
| | `--setting-sources` | leaves out settings files, and with them the `ask` and `deny` rules they hold; it cannot add one to what loads by default |
| | `--project-config-root`, `--forward-home-settings` (neither in its help) | by their names, where project settings are read and whether the user's are passed on; what they do was not tried |
| | `--agent`, `--agents` | an agent definition can carry `permissionMode`, hooks and MCP servers (its subagents page) |
| | `--plugin-dir`, `--plugin-dir-no-mcp` (not in its help), `--plugin-url` | a plugin can carry hooks, and a `PreToolUse` hook can allow a command (its hooks page) |
| | `--mcp-config` | a list of server programs, started without asking |
| | `--permission-prompt-tool` | a tool answers the permission prompts instead of the person |
| | `--add-dir` | loads that directory's skills, commands, subagents and enabled plugins (its permissions page) |
| | `--client-data-url` | a signed document with settings for each model, by its help text; not tried |
| Codex 0.178 | `-c`/`--config`, `-p`/`--profile` | a setting, and a file of them; also joined (`-pwork`, `-p=work`) |
| | `--enable`, `--disable` | a feature setting |
| OpenCode 2.2.7 | `--agent` (of `mini` and `run`; 1.x takes it alone too) | an agent's definition can hold its own permissions |
| Pi 1.10 | `--agent-dir` | the directory of its settings |
| Devin 3000.11 | `--config` | its settings file |
| | `--respect-workspace-trust false` | skips the check before it uses an untrusted directory |
| Antigravity 1.5.23 | `--settings` | settings, as JSON or a file |
| | `--agent` | an agent definition; what one can set was not checked |

An option that has the agent work through a server or in a cloud is refused by the same rule and with the same sentence: the settings that count are then that side's.

| Agent, version | Option | Source |
|---|---|---|
| OpenCode 2.2.7 | `--server <url>` | `--help` |
| OpenCode 1.x | `attach <url>`, a subcommand | its CLI page at v1.1.1 |
| Codex 0.178 | `--remote <addr>`, `--cloud`, `--env <id>` | `--help` |
| Claude Code 2.1.357 | `--cloud`, `--environment <id>` | `--help` |
| | `--remote` | its program, which names it beside `--cloud` (`--cloud/--remote <description>`); not tried |
| Devin 3000.11 | `--cloud` | `--help` |
| Antigravity 1.5.23 | `--remote-agent` | `--help` |

`--remote-control` of Claude Code and Antigravity is allowed: the session stays on this computer, with its own settings. Claude Code's `--args-from-env` (not in its help) is refused too: it takes the agent's arguments from `CLAUDE_CODE_ARGS_FROM_ENV`.

Options that pick a model, a prompt, a name or an output format are allowed. So are Pi's `--extension` and `--skill`: they load code and text rather than settings, and Pi asks before nothing in any case.

### Variables that give the agent settings

A variable the command sets that gives the agent settings, or says where it finds them, is refused before that agent (`gives_the_agent_settings`), unless it is removed again first, as in "Variables that lead to a file" above. The name alone decides. `DEVIN_PERMISSION_MODE` is the exception: its value is read. "Traced" means that the installed CLI looked for its settings under the directory the variable named, on 2026-12-23, on Linux.

| Agent, version | Variable | Source |
|---|---|---|
| any | `HOME` | traced with all six |
| any, on Windows | `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` | Devin's configuration page for `APPDATA`; the others not checked |
| any | `LD_*`, `DYLD_*` | as for a launcher |
| Claude Code 2.1.357 | `CLAUDE_CONFIG_DIR` | its environment variables page; traced |
| | `CLAUDE_CODE_PLUGIN_DIRS`, `CLAUDE_CODE_PLUGIN_CACHE_DIR`, `CLAUDE_CODE_PLUGIN_SEED_DIR` | the same page: where plugins are loaded from |
| | `CLAUDE_ENV_FILE` | the same page: a script run before each Bash command |
| | `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` | the same page: removes a prompt |
| | `CLAUDE_CODE_ARGS_FROM_ENV` | its program; tried with `--args-from-env` |
| | `CLAUDE_CODE_MANAGED_SETTINGS_PATH`, `CLAUDE_CODE_MOCK_REMOTE_SETTINGS`, `CLAUDE_CODE_LAUNCH_FOLDER_PLUGINS_TRUSTED` | names in its program; what they do was not tried |
| | `CLAUDE_CODE_CLIENT_DATA_URL` | its program: the same as `--client-data-url`; not tried |
| Codex 0.178 | `CODEX_HOME` | `--help` names it; traced |
| | `CODEX_EXEC_SERVER_URL`, `CODEX_EXEC_SERVER_URLS` | names in its program, which calls the first the choice of what runs its commands; not tried |
| OpenCode 2.2.7 | `OPENCODE_CONFIG`, `OPENCODE_CONFIG_DIR`, `OPENCODE_CONFIG_CONTENT`, `OPENCODE_CLI_CONFIG_CONTENT` | its code; 1.x's CLI page names the first three |
| | `OPENCODE_CONFIG_PROJECT_DISABLE`, `OPENCODE_DISABLE_PROJECT_CONFIG` | its code: leaves the project's settings out, and with them its rules |
| | `OPENCODE_TEST_HOME`, `XDG_CONFIG_HOME` | its code |
| OpenCode 1.x | `OPENCODE_PERMISSION` | its CLI page at v1.1.1; not in 2.2.7 |
| Pi 1.10 | `PI_CODING_AGENT_DIR` | `--help`; traced |
| | `PI_PACKAGE_DIR` | `--help`: Pi's own package, whose `package.json` can name another settings directory |
| Pi 1.10, Codex 0.178 from npm | `NODE_OPTIONS` | tried: `--require ./file` runs in each |
| Devin 3000.11 | `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | traced: its settings, and its plugins |

Antigravity 1.5.23 has names such as `ANTIGRAVITY_GEMINI_DIR` and `ANTIGRAVITY_APP_DATA_DIR` in its program, but setting them did not move where it looked for its settings, so they are allowed. No other agent was found to take its permission mode from a variable, as Devin does. A variable that picks a model, a provider or a credential is allowed.

### Other spellings

Each parser was asked, with input it rejects, which forms it takes. None of the ones asked takes a shortened long option (`--prof`, `--perm`).

- Claude Code: `--inherit-permission-mode` takes the values of `--permission-mode`, and `--enable-auto-mode` is accepted; neither is in its help.
- Codex: `-s`/`--sandbox danger-full-access` runs commands without approval prompts, by its approvals page. A short option's value may be joined (`-anever`, `-a=never`). `--full-auto` is gone from 0.178 and stays refused for older versions.
- OpenCode: `--yolo` and `--dangerously-skip-permissions` do what `--auto` does and are not in its help.
- Devin: `yolo` and `bypass` are `dangerous`, `normal` is `auto`, `autonomous` exists beside `smart`, and each is taken in any case, in the option and in `DEVIN_PERMISSION_MODE`.
- Antigravity: each option with one dash or two.
- Pi: no refused option to spell another way, and it reads long options without `=`.

## What it does not see

- The environment the daemon runs in or a start is given, but for `DEVIN_PERMISSION_MODE`, and a launcher's own configuration, such as the `devbox.json` of the current directory.
- A shell alias or function, and a file named after an agent that is something else, including one that `PATH=…` in the command leads to.
- An agent's own settings and profile files, in the places it reads by itself.

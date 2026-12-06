# Configuration

DOT Deck (`dot-agent-deck`) is configured with a few files: `config.toml` for the command, folder, bell and doorbell new agents get, a project's `.dot-agent-deck.toml` for its orchestrations, and `desktop.toml` for the desktop app. Change a `config.toml` setting with `dot-agent-deck config set <key> <value>` on the machine the daemon runs on, and check it with `dot-agent-deck config get <key>`. Environment variables are on [Environment Variables](configuration-environment.md).

Settings that belong to a daemon come from the files on that daemon's machine and apply to the desktop app and the TUI alike; each client also has a file of its own. `dot-agent-deck docs configuration` prints this page for the installed version.

## Where configuration lives

| File | What it holds | Read by | Default path | Override |
| --- | --- | --- | --- | --- |
| `config.toml` | `default_command`, `default_dir`, the TUI's bell, the doorbell ([reference](#configtoml-reference)) | the daemon (for the desktop app's New agent and for dispatch), the TUI, `dot-agent-deck config` | `~/.config/dot-agent-deck/config.toml` | `DOT_AGENT_DECK_CONFIG` |
| `.dot-agent-deck.toml` | a project's orchestrations, `worker_response_timeout_minutes`, `[features]` ([reference](#dot-agent-decktoml-reference)) | the daemon (and the desktop app through it), the TUI | the project directory | none (`DOT_AGENT_DECK_FEATURES_CONFIG` for `[features]` only) |
| `desktop.toml` | the desktop app's own settings ([reference](#desktoptoml-reference)) | the desktop app | `~/.config/dot-agent-deck/desktop.toml` | `DOT_AGENT_DECK_DESKTOP_CONFIG` |
| `remotes.toml` | registered remote hosts ([Remote Environments](remote-environments.md)) | the desktop app, `dot-agent-deck remote`/`connect` | `~/.config/dot-agent-deck/remotes.toml` | `DOT_AGENT_DECK_REMOTES` |
| `schedules.toml` | scheduled tasks ([Schedules](scheduled-tasks.md)) | the daemon, `dot-agent-deck schedule` | `$XDG_CONFIG_HOME/dot-agent-deck/schedules.toml`, else `~/.config/dot-agent-deck/schedules.toml` | `DOT_AGENT_DECK_SCHEDULES` |
| `keybindings.toml` | TUI key remapping ([Keyboard Shortcuts](keyboard-shortcuts.md)) | the TUI | `~/.config/dot-agent-deck/keybindings.toml` | `DOT_AGENT_DECK_KEYBINDINGS` |
| `session.toml` | the TUI's saved session | the TUI | `~/.config/dot-agent-deck/session.toml` | `DOT_AGENT_DECK_SESSION` |
| `config-gen-state.json` | small TUI state file | the TUI | beside `config.toml` | `DOT_AGENT_DECK_CONFIG_GEN_STATE` |
| `star-prompt-state.json` | the [star reminder](desktop/index.md#the-star-reminder)'s state | both clients | beside `config.toml` | `DOT_AGENT_DECK_STAR_PROMPT` |
| `antigravity-notice-state.json` | the [Antigravity experimental notice](agent-hooks.md#antigravity-cli)'s state | both clients | beside `config.toml` | `DOT_AGENT_DECK_ANTIGRAVITY_NOTICE` |

On macOS and Linux the directory is `~/.config/dot-agent-deck/` whatever `XDG_CONFIG_HOME` says, except for `schedules.toml`, which uses an absolute `XDG_CONFIG_HOME`. On Windows it is `%APPDATA%\dot-agent-deck`. Each override variable takes the file's full path.

A daemon on a remote host reads the files on *that* host. With `connect`, the TUI also runs on the remote host, so it reads the remote's `config.toml` and `keybindings.toml`.

## Set the command new agents start with

`default_command` is the command the New Agent form pre-fills. Set it on the machine the daemon runs on:

```bash
dot-agent-deck config set default_command "claude"
dot-agent-deck config get default_command     # prints: claude
```

- **New Agent form** (**New agent** in the desktop app, `Ctrl+n` in the TUI): **Command** is pre-filled with `default_command`, else the deck's last command, else blank. A blank command starts a shell; in the schedule and dispatcher modes (and the TUI's Schedules manager) it becomes `default_command`, or `claude`.
- **Dispatch:** a single-agent `dot-agent-deck dispatch` starts the same command as the agent that dispatched it, and `default_command` (or Claude Code) only when that agent had no command or only a shell.

The **last command** is the most recent one started from a New Agent form on that deck, from either client; each deck remembers its own, across restarts.

Check it: open the New Agent form and look at **Command**. The desktop app picks up a change the next time it opens New agent; restart the TUI, which reads `config.toml` at startup.

## Set the directory new agents start browsing in

`default_dir` is where creating an agent on this daemon starts browsing. It must be an absolute path on the daemon's host:

```bash
dot-agent-deck config set default_dir "/home/me/projects"
dot-agent-deck config set default_dir ""      # unset it
```

`config set` refuses a relative path (`Invalid default_dir: "…" is not an absolute path (empty unsets it)`). The desktop app's New agent dialog, the TUI's `Ctrl+n` picker and the Schedules manager's **Add** open there; you can still go above it with `..`. If it is unset, missing or unreadable, the TUI opens in its launch directory and the desktop app in the home directory on the daemon's host.

## Turn the TUI's terminal bell on or off

The TUI rings the terminal bell when an agent changes to a status you enabled. The desktop app does not use these settings.

```bash
dot-agent-deck config set bell.enabled false           # no bell at all
dot-agent-deck config set bell.on_idle true            # also ring when an agent goes idle
```

| Key | Default | Rings when an agent becomes |
| --- | --- | --- |
| `bell.enabled` | `true` | master switch |
| `bell.on_waiting_for_input` | `true` | waiting for input |
| `bell.on_idle` | `false` | idle, about a second and a half after its turn ends |
| `bell.on_error` | `true` | errored, or blocked by a provider usage limit |

Restart the TUI for a change to take effect.

## Turn the doorbell off for Claude Code, Codex or Antigravity

The deck types a doorbell line into an idle Claude Code, Codex or Antigravity to tell it a message is waiting ([Delivery in the desktop app and the TUI](orchestration-delivery.md#delivery-in-the-desktop-app-and-the-tui)). If an agent update makes the doorbell misbehave, turn it off for that agent in `config.toml` on the daemon's host:

```bash
dot-agent-deck config set doorbell.claude false   # no doorbell or input-box check for Claude Code
dot-agent-deck config set doorbell.codex false    # no doorbell or input-box check for Codex
dot-agent-deck config set doorbell.antigravity false   # no doorbell for Antigravity
```

The daemon reads the file each time it starts an agent, so the key works for a running daemon, including one the desktop app started. It applies to agents started after the change: restart an agent, once it has taken its messages, to apply it. With the doorbell off, messages arrive through the agent's own wake-up and hooks or at your next prompt ([Turn the doorbell off for an agent](orchestration-delivery.md#turn-the-doorbell-off-for-an-agent)).

`DOT_AGENT_DECK_DOORBELL_CLAUDE`, `DOT_AGENT_DECK_DOORBELL_CODEX` and `DOT_AGENT_DECK_DOORBELL_ANTIGRAVITY` win over the file (`0`, `false` or `off` turn it off; `1`, `true` or `on` turn it on), but only from the environment the daemon started with ([Recycling the daemon](troubleshooting.md#recycling-the-daemon)). A service saves them from the shell that ran `daemon install` ([Run the Daemon as a Service](daemon-service.md#what-the-service-changes)).

## `config.toml` reference

`dot-agent-deck config get <key>` prints a value; `dot-agent-deck config set <key> <value>` writes one. An unknown key exits `1` with `Unknown config key: <key>` and the list of keys. Booleans take exactly `true` or `false`.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `default_command` | string | `""` | [Command new agents start with](#set-the-command-new-agents-start-with) |
| `default_dir` | absolute path, or `""` | `""` (unset) | [Directory agent creation starts browsing in](#set-the-directory-new-agents-start-browsing-in) |
| `auto_config_prompt` | boolean | `true` | No effect |
| `bell.enabled` | boolean | `true` | [TUI bell](#turn-the-tuis-terminal-bell-on-or-off) master switch |
| `bell.on_waiting_for_input` | boolean | `true` | Bell on waiting for input |
| `bell.on_idle` | boolean | `false` | Bell on idle |
| `bell.on_error` | boolean | `true` | Bell on error or blocked |
| `notifications.question_after_minutes` | integer | `10` | Minutes an agent's question waits before the TUI's [notification](session-management.md#when-a-question-waits); `0` turns it off |
| `daemon.restore_after_restart` | boolean | `true` | After the daemon restarts, bring back the agents the restart stopped ([What comes back on its own](interrupted-work.md#what-comes-back-on-its-own)); `false` leaves them listed in Interrupted work. Read when the daemon starts; `DOT_AGENT_DECK_AUTO_RESTORE` wins. While `config.toml` cannot be read, nothing comes back on its own |
| `doorbell.claude` | boolean | `true` | [Doorbell and input-box check](#turn-the-doorbell-off-for-claude-code-codex-or-antigravity) for Claude Code |
| `doorbell.codex` | boolean | `true` | [Doorbell](#turn-the-doorbell-off-for-claude-code-codex-or-antigravity) for Codex |
| `doorbell.antigravity` | boolean | `true` | [Doorbell](#turn-the-doorbell-off-for-claude-code-codex-or-antigravity) for Antigravity |

The file is TOML and can be edited by hand:

```toml
default_command = "claude"
default_dir = "/home/me/projects"

[bell]
enabled = true
on_idle = false

[doorbell]
codex = true

[notifications]
question_after_minutes = 10
```

`config set` rewrites the keys above and keeps the rest of the file, such as the [agent cards' `[catalog]`](desktop/agent-cards-catalog.md); a comment inside one of their tables, such as `[bell]`, can be lost.

**When the file cannot be used.** A file that does not parse, or gives a key above a value of the wrong type, is read as the defaults: the TUI and `config` print `Invalid config at <path>: <error>`, and `config set` refuses to save over a parse error (`Not saving config at <path>: it is not valid TOML …`). Fix the file by hand first. Meanwhile the daemon holds the doorbell off for Claude Code and Codex ([`turned_off`](troubleshooting-messages.md#a-card-says-waiting-for-the-agent-to-fetch-it-send-it-a-prompt)).

- **A link whose target is missing** (`config.toml` or the config folder) prints `Failed to read config at <path>: it is a link whose target is missing`, and `config get` then shows the default, not what the daemon uses. Restore the target before running `config set`.
- **A config folder on a drive that is not mounted** looks like a first run, and `config set` writes a file the drive hides once mounted: mount it first.
- **`Not saving config at <path>: another program was saving it …; try again`** means the Card actions editor was saving at the same time; run it again ([When a save is refused](desktop/agent-cards-catalog.md#when-a-save-is-refused)).

## Create a project configuration

A project's `.dot-agent-deck.toml` sits in the directory you start agents in and defines its orchestrations ([Orchestration](orchestration.md)).

### Start from the template

```bash
cd your-project
dot-agent-deck init              # or: dot-agent-deck init --path <dir>
```

`init` writes a commented two-role orchestration (`orchestrator` and `worker`, both running `claude`) and prints `Created ./.dot-agent-deck.toml`. In a git repository it also adds `.dot-agent-deck/` to `.git/info/exclude`. It refuses to overwrite a file (`<path> already exists`, exit `1`).

### Check it

```bash
dot-agent-deck validate          # or: dot-agent-deck validate --path <dir>
```

| Output | Exit code | Meaning |
| --- | --- | --- |
| `Config is valid.` | `0` | no findings |
| `[warning] '<scope>': <message>` lines only | `0` | usable; read the warnings |
| any `[error] '<scope>': <message>` line | `1` | a problem the deck will not work around |
| `No .dot-agent-deck.toml found in <dir>` | `1` | wrong directory |
| `Failed to parse <path>: …` | `1` | TOML syntax error, or an `extends` that cannot be resolved |

Errors include an orchestration with fewer than two roles or not exactly one `start = true` role, an empty, duplicate or path-like role name, an empty `command`, and several orchestrations with `default = true`. Warnings include a worker role with no `description`, an unknown `agent`, and a role whose command does not reveal its agent ([Validate your config](orchestration-config.md#validate-your-config)). `validate` does not report unknown keys or a top-level key placed below a table header ([Top-level keys](#top-level-keys)).

### Generate a config with your agent

An agent already running in the project can write the file for you. In the desktop app, press **Generate config** in the agent's pane (or say "generate config with" and its name); in the TUI, select its card in command mode and press `g`. Choose **Yes** in the **Generate .dot-agent-deck.toml** dialog; the agent proposes a config and writes it after you approve. Then run `dot-agent-deck validate` and choose the orchestration under **Mode** in the New agent form.

When the project already has the file, the control reads **Update** (**Update config** in the desktop app, `[Update g]` in the TUI) and the agent proposes changes to it, editing only after you approve. [Quick setup](orchestration.md#quick-setup) has what each message means when it does not work.

## `.dot-agent-deck.toml` reference

### Where it is read from

- **Orchestrations** are read from `.dot-agent-deck.toml` in the directory you picked, not a parent. The daemon reads it again on each delegation, dispatch and scheduled run, so an edit applies without a restart.
- **The desktop app** gets a directory's orchestrations from the daemon, which refuses a file that is a symlink, not a regular file, or over 1 MiB; the TUI follows a symlink.
- **`[features]`** is read differently; see [Turn on experimental features](#turn-on-experimental-features).

### Top-level keys

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `worker_response_timeout_minutes` | integer | `120` | How long a delegated worker may go without `work-done` before its orchestrator is told. `1`–`10080`; `0` turns it off; a larger value is ignored and `120` used ([Idle Workers & Notifications](idle-workers-and-notifications.md)). |
| `[[orchestrations]]` | array of tables | none | Orchestration definitions ([configuration reference](orchestration-config.md#configuration-reference)). |
| `[features]` | table | | `experimental = true` or `false` (default). See [Turn on experimental features](#turn-on-experimental-features). |
| `[fleet_view]` | table | | `guidance` for [Fleet view](fleet-view.md) dispatchers. See [Tell dispatchers what to show in Fleet](#tell-dispatchers-what-to-show-in-fleet). |
| `[[modes]]` | | | Ignored. `validate` warns `workspace modes were removed (#1199); this block is ignored and can be deleted`: delete the block. |

Unknown keys are ignored without a warning, so a misspelled key keeps its default. The deck starts an orchestration only after you approve its roles, and asks again when a role changes ([Approving Project Commands](project-trust.md)).

**A top-level key must come before the first table header.** A key after `[[orchestrations]]` or `[features]` belongs to that table, where nothing reads it, and `validate` still says `Config is valid.`:

```toml
worker_response_timeout_minutes = 30   # top of the file: applies

[[orchestrations]]
name = "team"
# ... roles ...
```

Scheduled tasks live in `schedules.toml`, not here ([Schedules](scheduled-tasks.md)).

### Tell dispatchers what to show in Fleet

`[fleet_view]` holds one key, `guidance`: text telling the dispatchers that compose a [Fleet view](fleet-view.md) in this repository what their views should hold. `dot-agent-deck fleet catalog` prints it under **Guidance for this repository**.

```toml
[fleet_view]
guidance = """
For each issue the view shows, say whether it is ready to start and, if not, why.
Leave out issues a bot opened, such as Renovate's Dependency Dashboard.
"""
```

Put it at the end of the file, after every top-level key; `validate` and `fleet catalog` warn when a key ends up under it or the table holds anything but text `guidance`. It is plain text up to 8000 characters, read each time from the folder `fleet catalog` runs in. A view that breaks the catalog's rules is refused whatever the guidance says. **Review a repository's guidance before you trust it**: it can sway the dispatcher.

### Subscribe to announcements and job pools

Subscriptions in the project's `.dot-agent-deck.toml` apply to agents started from either client:

```toml
[dispatch]
subscribe = ["progress"]

[[orchestrations]]
name = "team"
subscribe = ["announcements"]

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
subscribe = ["progress"]

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
subscribe = ["review-ready"]
take_offers = ["reviews"]
```

| Key | Who receives it |
| --- | --- |
| `[[orchestrations]] subscribe` | Every role in that orchestration, for the listed topics. |
| `[[orchestrations.roles]] subscribe` | That role, for these additional topics. |
| `[[orchestrations.roles]] take_offers` | That role can take jobs offered to the listed pools. |
| `[dispatch] subscribe` | A pane that dispatched a unit, for these topics from its dispatch tree. |

Names are 1–64 lowercase letters, digits or hyphens, starting with a letter or digit, up to 64 per list. With `extends`, an omitted key inherits, an explicit list replaces, and `[]` clears. [Announcements and pooled jobs](orchestration-delegation.md#announcements-and-pooled-jobs) has the commands agents use.

## Turn on experimental features

Some new surfaces ship behind one switch, `experimental`, off by default. In the desktop app it adds the deck screen, the Projects, Orchestrations and Agent Profiles screens, and the Dashboard's [Fleet view](fleet-view.md); in the TUI, an `experimental: on` label on the bottom row.

For the TUI and the daemon, set it in the project's `.dot-agent-deck.toml`:

```toml
[features]
experimental = true
```

or set `DOT_AGENT_DECK_EXPERIMENTAL=1` (`1` or `true`, any case), which wins over the file.

- **The desktop app** reads `DOT_AGENT_DECK_EXPERIMENTAL`, or else the file named by `DOT_AGENT_DECK_FEATURES_CONFIG`, from its own environment at startup, so set one before launching it.
- **The TUI and the daemon** look for the file from the directory they were launched in upward, and re-read it about every two seconds. `DOT_AGENT_DECK_FEATURES_CONFIG=<file>` names it outright.
- **A running daemon** keeps the value from where and how it started; run `dot-agent-deck daemon stop` and relaunch.

Check it: with `DOT_AGENT_DECK_LOG` set ([Logging](configuration-environment.md#logging)), the log contains `experimental flag: ON` and the file it came from.

## Environment variables

A variable the daemon reads reaches it only when the daemon starts, so stop the daemon and start a client from a shell that has it:

```bash
dot-agent-deck daemon stop
DOT_AGENT_DECK_LOG=1 dot-agent-deck           # the new TUI starts a new daemon with it
```

Each variable, its default and what reads it are on [Environment Variables](configuration-environment.md).

## `desktop.toml` reference

The desktop app keeps its settings in `~/.config/dot-agent-deck/desktop.toml` (or `DOT_AGENT_DECK_DESKTOP_CONFIG`), written as you change **Settings** ([Desktop app → Settings](desktop/settings.md)); you can edit it by hand while the app is closed. The app gets `default_command` and `default_dir` from the daemon's `config.toml`; nothing else in the TUI's files configures it.

```toml
version = 1

[appearance]
mode = "system"

[zoom]
level = 1.0
```

| Key | Type | Default | Allowed values |
| --- | --- | --- | --- |
| `version` | integer | `1` | written by the app |
| `appearance.mode` | string | `"system"` | `"system"`, `"light"`, `"dark"` |
| `zoom.level` | number | `1.0` | `0.75`, `0.9`, `1.0`, `1.1`, `1.25`, `1.5`, `1.75`, `2.0`, `2.5`, `3.0`; other numbers snap to the nearest |
| `endpoints.selection` | string | `"local"` | `"local"`, `"all"` (every daemon), or a remote's `id` from `remotes.toml` |
| `voice.activation` | string | `"toggle"` | `"toggle"` |
| `voice.labels` | string | `"shared"` | `"shared"`, `"withheld"`: the [Send on-screen names](desktop/voice.md#settings--voice) switch |
| `voice.reading` | string | `"off"` | `"off"`, `"on"` ([reading](desktop/voice-reading.md#reading) agents' turns aloud) |
| `voice.reading_notice` | string | `"pending"` | `"pending"`, `"shown"`: whether the app has said where replies go |
| `voice.speech` | string | `"auto"` | `"auto"`, `"provider"`, `"system"`: where reading's voice comes from |
| `voice.read_aloud.route` | string | `"auto"` | `"auto"`, `"chat_audio"`, `"audio_speech"` ([Where the voice comes from](desktop/voice-reading.md#where-the-voice-comes-from)) |
| `voice.read_aloud.model` | string | `gpt-audio-1.5` on chat audio, `gpt-4o-mini-tts` on the speech endpoint | `gpt-4o-mini-tts`, `tts-1` and `tts-1-hd` while Commands is OpenAI's are read as absent |
| `voice.read_aloud.voice` | string | `alloy` | any voice the server offers |
| `voice.transcription.backend` | string | `"local"` | `"local"` (no key; the endpoint must be on this machine), `"remote"` |
| `voice.transcription.endpoint` | URL | `http://127.0.0.1:18000/v1/audio/transcriptions` for `local`, `https://api.openai.com/v1/audio/transcriptions` for `remote` | any URL; `local` refuses a non-loopback one |
| `voice.transcription.model` | string | `Systran/faster-whisper-tiny.en` for `local`, `gpt-transcribe` for `remote` | `whisper-1` at OpenAI's endpoint is read as `gpt-transcribe` |
| `voice.transcription.language` | string | `"en"` | `"auto"`, or a two-letter code the [Language](desktop/voice.md#settings--voice) row offers, such as `"de"` |
| `voice.intent.backend` | string | `"openai_compatible"` | `"openai_compatible"`, `"anthropic"` |
| `voice.intent.endpoint` | URL | `https://api.openai.com/v1/chat/completions` for `openai_compatible`, `https://api.anthropic.com/v1/messages` for `anthropic` | |
| `voice.intent.model` | string | `gpt-6-luna` for `openai_compatible`, `claude-haiku-4-5` for `anthropic` | `gpt-5-mini` at OpenAI's endpoint is read as `gpt-6-luna` |
| `voice.intent.max_tokens` | integer | `4096` | `64`–`32768` |

An unrecognised string value means the default. The `voice` keys appear once you change a voice setting ([Voice Control](desktop/voice.md)); an omitted endpoint or model takes the backend's default. API keys are kept in the operating system's keychain, not here, and remote daemons are in `remotes.toml`.

A missing file means the defaults. When the file cannot be read or parsed, the app starts with the defaults, the **Settings** footer says what is wrong, and the app refuses to save over it until you fix or remove it. A save writes only changed values, keeping comments and unknown keys.

## Run a command repeatedly: `dot-agent-deck watch`

A helper like Linux `watch`, for a pane that shows a command's output refreshed:

```bash
dot-agent-deck watch --interval 2 "kubectl get pods"
```

`--interval` (whole seconds) is required. The command runs with `sh -c` on macOS and Linux. Press `Ctrl+C` to stop.

## When a setting does not take effect

| Symptom | Likely cause | What to do |
| --- | --- | --- |
| Settings changes in the desktop app are not saved | `desktop.toml` cannot be read | read the **Settings** footer, then fix or remove the file |
| The desktop app offers no orchestrations for a directory the TUI handles | the project file is a symlink, not a regular file, or over 1 MiB | make it a regular file under 1 MiB |
| A `config.toml` change is not visible in the TUI | the TUI reads it only at startup | restart the TUI |
| A variable you exported changes nothing | the running daemon started without it | `dot-agent-deck daemon stop`, then relaunch from a shell that has it ([Where to set them](configuration-environment.md#where-to-set-them)) |
| `worker_response_timeout_minutes` seems ignored | it is below a table header, or out of range | move it to the top; use `0`–`10080` ([Top-level keys](#top-level-keys)) |
| The experimental flag stays off | a different `.dot-agent-deck.toml` was read, or the variable is not `1`/`true` | check the `experimental flag:` log line |
| `config set` lost a comment | the comment was inside a table `config set` rewrites | keep comments outside those tables |

For other problems, see [Troubleshooting](troubleshooting.md).

## Sections that moved to other pages

These headings moved to other pages; each keeps a pointer here so older links still land.

### Paths and endpoints

Moved to [Environment Variables](configuration-environment.md#paths-and-endpoints).

### Logging

Moved to [Environment Variables](configuration-environment.md#logging).

### Features

Moved to [Environment Variables](configuration-environment.md#features).

### Daemon behaviour

Moved to [Environment Variables](configuration-environment.md#daemon-behaviour).

### Remote and desktop

Moved to [Environment Variables](configuration-environment.md#remote-and-desktop).

### Set by the deck

Moved to [Environment Variables](configuration-environment.md#set-by-the-deck).

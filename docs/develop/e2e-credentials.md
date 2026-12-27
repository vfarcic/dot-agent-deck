# Credentials in the e2e tests

A real-agent test (lane 2, [`e2e-lanes.md`](e2e-lanes.md)) hands your own login to a process that draws a terminal, and the harness records that terminal. Read this page before you share anything such a run wrote, when you want to know which account a run bills, and before you change an importer, a preflight or the redaction in `tests/common/lib.rs`.

## Before you share an artifact

The harness removes the credential values it knows about from some files and not from others. It is a blocklist, so it cannot promise that a file is clean, and nothing checks a file as it leaves your machine. The judgement of whoever shares it is part of the protection.

| what | protection |
| --- | --- |
| `full-stream.cast`, `final-grid.txt`, `final-grid.svg`, `fixture.toml`, `daemon.log`, `deck.log` and `provenance.json` in `.dot-agent-deck/recordings/<test>/` | registered values are redacted; anything else survives |
| panic messages | registered values are redacted |
| other lines in nextest's console output, and your terminal's scrollback | none |
| `target/nextest/default/junit.xml` | none beyond the panic text: it stores the output of failed and retried tests |
| `daemon-stderr.log`, and `deck.log` in the test's temp root | none |
| the test's HOME: copied logins, session transcripts, caches | none. It holds a working login, protected by file permissions and deleted at a normal exit. A killed test leaves it behind ([`e2e-temp-dirs.md`](e2e-temp-dirs.md#leftovers-hold-real-credentials)) |

A place that is not in this table is unclassified, not safe.

- **Strip a JUnit report from a lane-2 run first**, and share the output file: `python3 scripts/junit-strip-output.py target/nextest/default/junit.xml <output.xml>`. It keeps test names, outcomes and times and drops all free text. No gate reminds you.
- **A passing test is no safer than a failing one.** Its terminal can show a credential too.
- **Watching a cast before you share it helps, but it is not a scan.** A 20-character key suffix in one frame is easy to miss.

## Which credential a Claude run uses, and who pays

The order is a usable OAuth login in `~/.claude/.credentials.json`, then the macOS Keychain, then a [long-lived subscription token](#a-long-lived-claude-subscription-token), then `ANTHROPIC_API_KEY`. A login with less than an hour left counts as unusable, so with no such token and the key set in your shell the run falls through to the key and is billed to it.

**The harness does not put a run on metered API billing while a usable login exists, or against a refusal you recorded in Claude Code.** Keep that rule when you change `seed_claude_project_trust`:

- **A usable login or subscription token:** the key is recorded as rejected in the test's `~/.claude.json`, even if your own file approves it. Claude Code prefers an approved key to a login it already has (measured on 2.1.252), so keeping the approval would bill you.
- **Only a key:** it is recorded as approved. If you once declined this key in Claude Code, the preflight skips and says so. `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` overrides that refusal, because it states that the run must reach a real agent.

One of the two answers must be recorded. Otherwise an interactive Claude Code stops at "Detected a custom API key in your environment", which defaults to No, and the test hangs.

### A long-lived Claude subscription token

`claude setup-token` makes one, so a run on it does not need an hour left on your login. The harness reads it from `CLAUDE_CODE_OAUTH_TOKEN` when that is set and not blank, and otherwise from `~/.config/dot-agent-deck/claude-oauth-token`; `DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE` names another file. It must be a regular file (a symlink is not followed); keep its mode `600`. The token is registered for redaction before any agent starts.

These belong together, so change them as one:

- `import_claude_credentials` writes the token into the test HOME as an access-only `~/.claude/.credentials.json`, with no refresh token and no lifetime check. That file is what reaches an agent whose environment the deck does not pass on, such as one in a Substrate sandbox (`substrate/live/004`).
- A deck whose own Claude import used the token gets `CLAUDE_CODE_OAUTH_TOKEN`, with the value that import read. A deck without a Claude import does not, even when another deck in the same test process had one. `without_agent_credentials()` removes the variable; the credentials file stays in the test HOME.
- Claude Code asks nothing about the token, so `seed_claude_project_trust` records no answer for it (measured on 2.1.346, 2026-12-13).

To run lane 2 on the token alone, unset the key and point `HOME` at a directory without a Claude login. Cargo's directories move with `HOME`, so name yours:

```sh
env -u ANTHROPIC_API_KEY HOME=/var/tmp/token-only-home \
  CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" \
  DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE="$HOME/.config/dot-agent-deck/claude-oauth-token" \
  DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 cargo test-e2e-live live_002
```

## What a test HOME gets from your login

**The Claude, Codex, OpenCode and Pi copies carry no refresh token.** Refreshing in a throwaway HOME writes the new token only there, and a provider that rotates refresh tokens then leaves your own login holding a spent one: your next `codex` says "refresh token was already used". Do not add the token back to make a test last longer.

| agent | the copy |
| --- | --- |
| Claude Code (`claude_scratch_login`) | the login without its refresh token; your MCP servers' logins are left out |
| Codex (`codex_scratch_login`) | `tokens.refresh_token` set to `""`. Removing the member makes Codex fail with ``missing field `refresh_token` ``. An API-key login is copied unchanged |
| OpenCode (`opencode_scratch_auth`) | each OAuth entry with `refresh` set to `""`, and left out when it would not last the run; API-key entries unchanged. Not measured to authenticate from such an OAuth copy |
| Pi (`pi_scratch_login`) | the provider's entry without its refresh keys |
| Devin | `credentials.toml` unchanged; whether it holds a refresh token has not been examined |
| Antigravity (`tests/support/antigravity_live.rs`) | the token file unchanged; whether it holds a refresh token has not been examined |

The access token therefore has to outlast the test: a copy is refused when it expires within an hour (`SCRATCH_LOGIN_RUN_MARGIN`) or, for an OAuth login, when no expiry can be read. The refusal says how to refresh your own login. Three host variables reach a deck that a test launches, and so its agents: `PATH`, `ANTHROPIC_API_KEY` and `GEMINI_API_KEY` (`INHERIT_PASS`); the subscription token reaches it as described above. `without_agent_credentials()` removes the keys.

## Changing the harness

The code comments in `tests/common/lib.rs` explain the matcher and its limits in detail, and `tests/common/harness_unit_tests.rs` pins them in the fast tier. The rules to follow:

- **Register what you copy, before you write it.** An importer passes the source document's values to `register_diagnostic_redactions`, refresh tokens and everything the copy leaves out included. "The agent only reads this file" is no reason to skip it: a test, a diagnostic or a `cat` can print it.
- **Install the panic hook at each new entry.** A harness function that hands out terminal content or touches a credential calls `install_credential_redaction()` first. No gate notices when a new one does not.
- **Keep `snapshot_grid()` and `stream_text()` raw.** Assertions need the real text. Redaction happens where output leaves the process.
- **Do not print terminal content, and do not install another panic hook.** Two unit tests forbid it. Where a print is really needed, pass the text through `redact_credentials_for_output`.
- **Widen a preflight together with its importer.** An importer runs inside the launch and panics, so a gate that accepts a credential the importer cannot use turns skips into failures.
- **Run the lane-2 tests that cover your change and name them in your report.** The fast tier tests the redaction and the preflight rules on made-up data. No CI job runs an importer, the trust seeding or a preflight against a real login.
- **`~/.claude/settings.json` is a configuration file**, so only values under sensitive names and longer values under `env` are registered. In an auth file every string of 16 bytes or more is. `~/.claude.json` contributes your account's identity fields (`uuid`, `email`, `name`).

### What the redaction can miss

- A value that no importer registered, including a password under 16 bytes in `env` whose name does not look sensitive.
- A fragment shorter than 8 bytes (`MIN_WRAP_FRAGMENT`), such as the last 6 bytes of a key broken across two rows, when it is not part of a complete match.
- A longer fragment too, when it is not part of a complete match. A key cut off at the edge of the screen can leave a readable piece, so a clipped token does not make an artifact safe.
- A value whose pieces are separated by more than 4 KiB, or by something other than a row change. The matcher does follow a value across terminal rows, which is needed because a 108-character key wraps on a 120-column screen.
- The wrapped pieces of a value longer than 8 KiB, which is matched only in one piece.

It redacts too much rather than too little: a chance match of 8 bytes hides a piece of a panic. When a scan would cost too much, the whole file is replaced with `[WITHHELD-ARTIFACT: …]`.

Do not go back to a scan that commits to the first or longest match. That design was patched four times, and an audit still found registered values surviving in it (#810).

**Testing a wrapped value:** paint the rows explicitly. When the terminal wraps a long line itself, `vt100` returns it in one piece and the test proves nothing.

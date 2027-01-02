# The e2e lanes

Read this page to run an end-to-end (e2e) test, run one against a real agent, read a red run, or write a new e2e test. CLAUDE.md rules 4, 5 and 6 are the policy; this page says how to follow them. Two neighbours hold the rest:

- [`e2e-credentials.md`](e2e-credentials.md): what a real-agent test does with your login, which files can carry a credential, what to do **before you share a recording, a log or a JUnit report**, and how the harness redacts.
- [`fast-tier-tests.md`](fast-tier-tests.md): writing a test that runs in `cargo test-fast`.

## The two lanes

| | lane 1 | lane 2 |
| --- | --- | --- |
| command | `cargo test-e2e <filter>` | `cargo test-e2e-live <filter>` |
| cargo features | `e2e` | `e2e,e2e-live` |
| what it selects | the `tests/e2e_*.rs` files that reach no real agent | all of `tests/e2e_*.rs`: lane 1 plus the files that reach a real agent |
| where it runs | the `e2e-deterministic` check on every pull request and push to `main`, and your machine | your machine only |
| agent credential | none | yours |

- Both aliases carry `--workspace`, so an unfiltered run also selects the fast tier's tests. Always pass a filter: the start of the test's function name, for example `lifecycle_001`. Tests in different areas can share a prefix, so read which tests ran and add more of the name if there are too many.
- `cargo test-e2e-live` is a superset and not a live-only run. `e2e-live` without `e2e` builds no e2e file, because `Cargo.toml` lists each with the features it needs.
- The features decide the lane, not the alias. A raw `cargo nextest run --workspace --features e2e,e2e-live <filter>` selects the same tests. The aliases also set `OTEL_SDK_DISABLED=true`, so that in-process test daemons do not export to a telemetry endpoint your shell names; a raw run does not.
- Find the tests covering a change in [`tests/CATALOG.md`](../../tests/CATALOG.md), through the `#[spec(...)]` annotations, or with `cargo xtask list-tests`.

**There is no obligation to run the whole tier before a pull request** (2026-08-31, issue #502). Several agents each running it on one box made it fail from contention: #415 measured 6–7 of 40 files failing in parallel and 40 of 40 passing at `-j 1`. Run the tests covering what you changed, then read CI's lane-1 run. The exception is a change to `tests/common/lib.rs`, which every e2e file links, so the tests covering it are the whole tier: make one broad local pass.

## Running lane 2

```sh
cargo test-e2e-live claude_001_thinking                                           # one test
DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 cargo test-e2e-live claude_001_thinking         # fail instead of skip
cargo test-e2e-live --success-output=final <filter> 2>&1 | grep -E '^\s*SKIP: \[e2e\] '   # list what skipped
```

You need the agent's CLI installed and a login or key its preflight accepts ([table below](#what-each-agents-preflight-accepts)). These runs spend that account's quota or money.

### A skip is a pass, so set the flag

A real-agent test opens with `skip_unless!(check_<agent>_available())`. When the agent cannot run, that prints `SKIP: [e2e] <reason>` and returns, and nextest counts the test as **passed**. Set `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1` whenever you want "cannot run here" to be a failure. It also authorises billing an API key you once declined ([which credential pays](e2e-credentials.md#which-credential-a-claude-run-uses-and-who-pays)).

If you grep for skips instead, keep all three parts of the command above: nextest hides a passing test's output without `--success-output=final`, it indents that output (hence `\s*`), and other tests in the workspace print their own `SKIP:` lines (hence `[e2e]`).

### What each agent's preflight accepts

| agent | credential | what the check proves | test model, and the variable that overrides it |
| --- | --- | --- | --- |
| Claude Code | a usable login in `~/.claude/.credentials.json`, then the macOS Keychain, then `ANTHROPIC_API_KEY` | that a credential is there; it makes no request, so a revoked key fails later | set by each test |
| Codex | `~/.codex/auth.json` only, never `OPENAI_API_KEY` or a `CODEX_HOME`. On a key-only machine: `printenv OPENAI_API_KEY \| codex login --with-api-key` | one real turn | `gpt-5.6-luna` on a ChatGPT login, otherwise `gpt-5-nano`; `DOT_AGENT_DECK_CODEX_TEST_MODEL` |
| OpenCode | its `auth.json`, or `ANTHROPIC_API_KEY` when the test model is `anthropic/…` | one real turn | `anthropic/claude-haiku-4-5-20251001`; `DOT_AGENT_DECK_OPENCODE_TEST_MODEL` |
| Pi | the model's provider entry in `~/.pi/agent/auth.json`, or `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` for a model of the `openai` / `anthropic` provider | one real turn | `openai-codex/gpt-5.6-luna`, a ChatGPT login; `DOT_AGENT_DECK_PI_TEST_MODEL` as `<provider>/<model>` |
| Antigravity (`agy`) | its token file under `~/.gemini/antigravity-cli/`, or `GEMINI_API_KEY` | that `agy models` lists the test model | `gemini-4-hydrogen-low`; `DOT_AGENT_DECK_ANTIGRAVITY_TEST_MODEL` |

- **A login must last another hour.** The Claude, Codex, OpenCode and Pi checks refuse an OAuth access token that expires sooner, because the test's copy cannot refresh it. The message names the command that refreshes your own login.
- **Codex and Pi fail instead of skipping when they refuse the model**, since that is a configuration mistake and not a missing credential. OpenAI retires ids on its own schedule. Export the override to keep working, and update the default in `tests/common/lib.rs`.
- **OpenCode on a ChatGPT login without an Anthropic key** needs an `openai/…` override. `opencode models openai` also lists ids that such a login refuses, so try a candidate with the one-turn command the `SKIP:` reason prints. `openai/gpt-5.6-luna` worked on 2026-10-04.

### Choosing which agent binary runs

**Pin a release with `DAD_AGENT_BIN`, not with `PATH` order.** `devbox run`, and launchers built on it, put `~/.local/bin` first, so a `PATH` prefix you set outside ends up second, and the Claude Code in `~/.local/bin` updates itself. Point the variable at a directory that holds the agent executables, or links to them:

```sh
mkdir -p ~/pinned
ln -sf ~/.local/share/claude/versions/<version> ~/pinned/claude
# A native Codex, not npm's `codex.js` launcher under Node >= 23.11 (issue #2337):
ln -sf "$(npm root -g)/@openai/codex/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex" ~/pinned/codex
DAD_AGENT_BIN=$HOME/pinned DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 devbox run -- cargo test-e2e-live probe_041
```

The value must be an absolute path to an existing directory outside the checkout; anything else fails the test. An agent the directory does not hold resolves on `PATH` as usual. Tests that depend on the release print it as `Claude Code release under test:`, `Codex release under test:` or `INSTALLED-RELEASE:`. Most measurement tests run whichever release is installed ([`lane2-installed-release-map.md`](lane2-installed-release-map.md)).

When a real-agent test that used to pass starts failing on its own, check whether the agent's CLI has updated.

**OpenCode 1.x and 2.x:** `DOT_AGENT_DECK_OPENCODE_TEST_BIN=v1` or `=v2` runs the copy `scripts/box/bootstrap.sh` installs under `~/.local/share/dot-agent-deck/opencode-1` or `opencode-2`. It also takes a path or a name on `PATH`, and it wins over an `opencode` in `DAD_AGENT_BIN`. On the maintainer's box `v2` is the latest 2.x and not CI's pin ([`box-agent-updates.md`](box-agent-updates.md#how-this-relates-to-the-opencode-pins)).

### Your own settings can hold a Claude test

A test HOME starts from your `~/.claude/settings.json` and `~/.claude.json`, without your hooks and without the settings that make the deck hold a Claude Code pane ([`doorbell-admission.md`](doorbell-admission.md)). The harness cannot remove one cause: the deck reads at most 16 MiB of each file and holds the pane when a file is larger. If the Claude `probe_*` tests all wait out their time limit, check the size of `~/.claude.json` and trim old `projects` entries.

### Claude Code's permission mode in lane 2

`tests/e2e_inbox_claude_live.rs` starts most of its sessions with `--permission-mode default`, so your own `permissions.defaultMode` does not decide the mode. Its pinned model, `claude-haiku-4-5-20251001`, cannot run auto mode: Claude Code 2.1.330 starts it in `default` without a warning. To measure auto mode, change the command with these variables:

| variable | values | effect |
| --- | --- | --- |
| `DAD_E2E_CLAUDE_MODEL` | a model id or alias | replaces the pinned model |
| `DAD_E2E_CLAUDE_PERMISSION_MODE` | `default` or `auto` | the `--permission-mode` passed |
| `DAD_E2E_CLAUDE_ALLOWED_TOOLS` | unset or `none` | `none` drops `--allowedTools`, so auto mode decides about the Bash call; in `default` mode that call would wait on a prompt |

```sh
DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 DAD_E2E_CLAUDE_MODEL=claude-haiku-5-5 DAD_E2E_CLAUDE_PERMISSION_MODE=auto DAD_E2E_CLAUDE_ALLOWED_TOOLS=none cargo test-e2e-live -E 'test(/^claude_01[12]_live_/)' --retries 0
```

Read the mode a session really had from `claude_sessions` in [`provenance.json`](#the-evidence-a-run-leaves), not from the flag. Repeat the measurement when a Claude Code release changes auto mode, or when the deck changes how it frames a message for Claude Code. The last one (2026-11-21, 2.1.330) saw no refusal in 70 trials, 40 of them in auto mode, which is why the file covers only `default`.

## Reading a red run: the load context

A panic in a test that uses the harness ends with a `---- load context (issue #701) ----` block. Read its `verdict:` line first:

- **`STARVED`**: the machine was starved while the test ran. Rerun the test alone before you look at the code.
- **`CONTENDED`**: the machine was busy. A rerun alone separates load from a defect.
- **`QUIET`**: look for another cause than load first. It does not prove a regression: a readiness race or a model that ignored its prompt also fails on a quiet box.
- **`UNMEASURED`**: this host gives no signal.

On Linux the verdict comes from pressure stall information over the test's own window: `cpu some` at 50% or more, or `io full` or `memory full` at 20% or more, is `STARVED`. The load average decides only where those counters are missing, as on macOS. Under plain `cargo test` one window can span several tests; nextest gives each test its own process.

A test that nextest kills at its time limit never panics, so it has no block. Look in its stderr for the `[load-context] +60s STARVED …` line written once a minute.

**`daemon failed to start within …ms`** on a starved box can appear although the daemon is healthy. The harness already widens the wait, from 15 s up to 25 s. The last lines of `deck.log`, printed to a failed test's stderr, say with `elapsed_ms` whether the time went into process start-up, the login-shell step or the hook installers. A test can widen the wait itself by passing `DOT_AGENT_DECK_DAEMON_START_TIMEOUT_MS` through `with_env`; only an `e2e` build reads it.

**In CI**, lane 1 runs as the jobs `e2e (1)` to `e2e (4)` and `e2e (version)`, over an archive that `e2e-build` compiles. `gh run view <run-id> --log-failed` prints what failed, and each shard uploads its results as `nextest-e2e-<shard>-attempt-<n>`. CI passes `--retries 1`, so a test that failed once and then passed leaves the job green and is reported as `FLAKY`; it is still a flaky test you have met. Local runs do not retry by default, but `.config/nextest.toml` gives `dispatch_015_…` one retry everywhere, so read `FLAKY` the same way locally, and pass `--retries 0` when you measure how often a test passes.

### The evidence a run leaves

A test that drives a `TuiDeck` writes `.dot-agent-deck/recordings/<test>/` when it fails, or always under `DOT_AGENT_DECK_RECORD=1`: `final-grid.txt` and `.svg` (the last screen), `full-stream.cast` (the whole session), `fixture.toml`, `daemon.log`, `deck.log` and `provenance.json`. Read [`e2e-credentials.md`](e2e-credentials.md#before-you-share-an-artifact) before any of them leaves your machine.

- **Check that the files come from the run you mean.** `provenance.json` names the `commit`, whether the tree was `dirty`, the `build_id` and the nextest `run_id`. A launch archives the previous files under `runs/run-…/` first, but a run that did not select the test leaves the old ones in place. So does a run killed during a preflight.
- A killed test writes no new recording, because the files are written as the test tears down.
- About ten archived runs are kept per test. Failed runs are kept for at least seven days.
- For Claude Code sessions, `claude_sessions` in `provenance.json` records the version, the models and the permission modes read from the session's own transcript. A missing value means not observed, not a default. The lists come from the last part of each transcript, so check `truncated`, `read_error` and `collection_truncated` before you call them complete.

## A red you meet is yours

CLAUDE.md rule 6 is the rule, and [`verify-pr`](../../.claude/skills/verify-pr/SKILL.md) Phase 5, "Flakes and quarantine", has the steps: rerun the test alone, look for an open pull request that already fixes it, then fix it or quarantine it. A green rerun is a diagnosis and not a fix.

The rule exists because reds were passed along. `codex_hooks_001` stayed red on `main` while each agent that met it took it for someone else's (#908). On 2026-10-01, units met seven flaky tests, reran each until it was green and only reported them. The search for an open fix comes first because, the same day, two pull requests fixed `terminal_002` and two fixed `dispatch_023`.

## Writing an e2e test

**Which lane.** A file that reaches no real agent opens with `#![cfg(feature = "e2e")]`, one that does opens with `#![cfg(all(feature = "e2e", feature = "e2e-live"))]`, and both can add a platform term such as `unix`. The question is whether the test **reaches a real agent**, not whether it reads a key: an agent CLI on a developer's machine is already logged in, so spawning it spends a credential. When a lane-1 test fails for want of a credential, its file belongs in lane 2; do not give CI a key.

**A new `tests/e2e_*.rs` file needs a line in `Cargo.toml`.** The `test` list at the top names each file that needs a feature, with `required-features`, so `cargo test-fast` does not build an empty binary for it. The fast tier fails until the line is there and prints the line to add (`xtask/linkage-check/src/test_targets.rs`). Naming such a file without its feature, as in `cargo nextest run --test e2e_handshake`, is an error that says which feature is missing.

**A real agent binary may run in lane 1 only when it has no model to reach, and the test checks that.** `tests/e2e_opencode_real_binary.rs` is the example. It starts OpenCode with no provider, no credential in its HOME or environment and a proxy that answers nothing, and asserts each. CI installs those binaries from `scripts/opencode-pins/`, and `DAD_E2E_REQUIRE_PINNED_OPENCODE=1` turns a missing one into a failure.

**A test elsewhere in the root package that exists only in the `e2e` build goes in a module named `e2e_only…`.** CI's shards run the `tests/e2e_*.rs` binaries and those modules ([`scripts/e2e-shard.sh`](../../scripts/e2e-shard.sh)), and the fast tier never compiles such a test, so anywhere else it would run in no CI job. linkage-check rule 19 fails the build on it.

**Time limits.** nextest kills a test after three minutes. A test that needs longer gets a `[[profile.default.overrides]]` entry in `.config/nextest.toml`. Do not add a second profile: nothing selects one. Wrap a wait for something that must happen in `common::load_scaled`, and never the window in which something must not happen.

**Typing a prompt into a real Claude Code pane:** call `TuiDeck::submit_claude_prompt(&events, &agent_id, &prompt, probe)`. Sending the text and then `\r` yourself can lose the prompt on a loaded box, because Claude Code reads the Enter as part of a paste. `probe` is a space-free piece of the prompt. The helper fails with `PROMPT NOT DELIVERED` or `PROMPT PARTIALLY DELIVERED`, so a lost prompt does not read as a regression.

**OpenCode:**

- Build the command with `common::opencode_interactive_command`, which handles the differences between 1.x and 2.x. On 2.x it adds `--standalone`; without that the test joins the machine's shared OpenCode service, which a test HOME does not isolate.
- Type only after `common::OPENCODE_SUBMIT_READY` is on screen. A prompt typed as soon as `Ask anything` appears can be dropped.
- Call `common::require_opencode_major` when a test needs one major version, and read transcripts through `transcript_of` in `tests/support/opencode_inbox_live.rs`, because the two majors store them differently.
- The daemon recognises a running OpenCode by its **executable's** file name, so a shell script named `opencode` is invisible to it. `tests/e2e_opencode_card_notice.rs` compiles a small native stand-in with `cc`, and its header explains how the deck learns the version. A stand-in that only answers `--version` can be a script, but it must answer and exit before it does anything else.
- `agent_type` in a `start-agent` request is `open_code`. `"opencode"` is accepted and silently becomes "no agent". The deck reinstalls its OpenCode plugin whenever it starts an `open_code` pane, so a test that removes part of the plugin starts its pane without an `agent_type`. A role's `agent = "opencode"` in `.dot-agent-deck.toml` is a different spelling and correct.

**Do not write the number of e2e files or tests into prose.** Count when you need it: `ls tests/e2e_*.rs | wc -l`, and `grep -l 'feature = "e2e-live"' tests/e2e_*.rs | wc -l` for lane 2. No linkage-check rule enforces this, by decision (#1009): comparing a written count with the tree would let two pull requests that are each green break `main`, and scanning prose for counts finds mostly other numbers.

### Real-agent coverage for a major feature

CLAUDE.md rule 4 asks for a PTY-attached test of what the user sees, and for a real agent on a cheap model working interactively in the pane. A headless test or a stand-in shows that the plumbing works. It does not show that an agent runs in that state, or what the user sees.

- **Reference:** `chain-smoke/claude/001` in `tests/e2e_chain_smoke_claude.rs`, an interactive Haiku pane that takes a task, runs one Bash command and returns to idle.
- **No prompt may block the agent.** `with_imported_claude_credentials()` and `with_claude_trust_workdir()` seed the login, the onboarding and the folder trust, and `--allowedTools` covers the tools the task needs. For a directory that exists only after launch, call `seed_claude_trust_in_home` before the agent starts there.
- **Assert on a file and not on wording.** Tell the agent exactly what to run, on a uniquely named sentinel file, and check the result, so that the model's phrasing does not matter.

## Why lane 2 is not in CI

**No e2e test reaches a real agent in CI, and no test credential is registered on this repository.** That is a decision. Both of its reasons have to be argued again before anyone adds a key.

1. **Running it less often does not remove the vulnerability.** An API key that is a secret of a public repository is within reach of whatever can make that workflow run, and a lane that validates branches runs branch code, workflow definitions included. The earlier design ran only on merges to `main`, behind an environment with a required reviewer and a label. Each of those controls lowers the number of exposures and leaves the vulnerability in place. The available fix is to have no key there.
2. **The boundary is "reaches a real agent", not "reads a key".** The agent CLIs on a developer's machine are already logged in, so a test that spawns `claude` spends a credential without touching `ANTHROPIC_API_KEY`. That is what the `e2e-live` feature marks, and why the feature, the alias and the `cfg` lines stay although no CI job uses them.

**The cost is accepted.** Nothing forces a contributor to run lane 2, so a real-agent regression surfaces when somebody runs the test. That was weighed against holding a key in a public repository's CI. What CI does do is compile and lint these files, through the `e2e-live` in CLAUDE.md rule 2's clippy command, so do not drop that feature from it ([`lint-gate.md`](lint-gate.md#e2e-live-issue-502)).

**This is about test credentials.** The agent PR reviewer does put `ANTHROPIC_API_KEY` on a runner and does reach a real agent. It was decided separately ([`governance.md`](governance.md#the-automated-reviewer)) and is no precedent for a test key. Do not write that no agent credential reaches CI.

The removed workflow, `e2e-live.yml`, is in git history at `edaa2b4`. It was deleted and not left as dispatch-only, because an unused workflow that expects a key is a trap for whoever next registers a secret.

# Versioning and the "breaking" definition

> **Developer / maintainer reference.** Not published. Read it to decide whether a change breaks compatibility between an older and a newer build, how to mark a break, or how to run the cross-version test by hand. The procedure for changing the daemon, the protocol, orchestration or hooks is the [`cross-version`](../../.claude/skills/cross-version/SKILL.md) skill; this page holds the definitions and the reasons.

Related pages: [`daemon-replacement.md`](daemon-replacement.md) (what a client does when the daemon is replaced while it is open), [`reported-version.md`](reported-version.md) (how a build gets its version number), [`cross-version-harness.md`](cross-version-harness.md) (the scripted cross-version run) and [`release-process.md`](release-process.md).

## What "breaking" means in this project

The daemon outlives its clients: agents survive a detach, sleep, a network change and an in-place upgrade. A newer TUI or desktop app therefore regularly meets an older daemon that is still running.

**Breaking = a change to the TUI↔daemon protocol or handler contract such that an older and a newer build cannot safely interoperate.** There are two kinds:

- **Structural:** a frame the other side cannot parse, such as a changed field shape or a new request variant that a client sends without checking a capability first.
- **Semantic, behind a stable wire:** the bytes still deserialize, but one side now interprets them wrongly. A field changes meaning, a role-map value type shifts, or a request that used to be served is now refused. The classic symptom is a delegate signal that an older daemon silently ignores.

Ordinary user-facing breakage (a renamed flag, a removed command, a changed default) is a normal product change and does not use the `breaking` changelog type.

## How a break is detected and marked

There is deliberately no schema or type-snapshot gate in CI. A snapshot catches structural breaks, which item 1 already covers, and is blind to semantic ones, which are the remaining risk.

1. **`PROTOCOL_VERSION` marks a structural break.** A wire-shape break must bump it in `src/daemon_protocol.rs`. The comment on the constant records the reason for each bump and for changes that needed none.

   **Where it is enforced.** Each of these requires exact equality:

   - The desktop app's `classify_handshake` (`desktop/src-tauri/src/daemon_bridge.rs`) refuses the daemon before it compares anything else, and **Connect anyway** cannot override that.
   - The TUI's startup handshake with a local daemon (`src/build_version_handshake.rs`) may restart a daemon on another protocol, silently when no agents run under it or on the user's `S`, but never attaches to it. Declining the restart exits with a refusal that names both numbers.
   - Both clients check again, on the connection that carries each gated request, because the daemon can be replaced while the client is open ([`daemon-replacement.md`](daemon-replacement.md)).

   One-shot CLI subcommands such as `daemon status` and `schedule run-now` run no check, so that a user can still inspect or recover a daemon of another build. `connect` compares no versions either, because it runs the remote host's own TUI against the remote host's daemon ([#491](https://github.com/vfarcic/dot-agent-deck/issues/491)).

   **What needs no bump:**

   - **An additive optional field** tagged `#[serde(default, skip_serializing_if = "Option::is_none")]`.
   - **A new request variant that every sender withholds until the daemon advertises a matching capability.** An older daemon is then never handed the frame in the ordinary pairings. One route remains: a client whose cached capability set outlived a daemon that was replaced by an older build. It fails closed, because that daemon answers `malformed request` and nothing changes. `focus-gained` is the worked example: `DaemonClient::focus_gained_while` checks `CAP_FOCUS_GAINED` in the client library, where both clients' senders go through it. Add the string to `DAEMON_CAPABILITIES`. A verb that replaces the daemon, such as `restart-daemon`, reads the capability from a fresh `Hello` instead of the cached set, because it creates exactly that stale cache.
   - **A new optional field on an existing request, gated the same way.** Here the remaining route does not fail closed: an older daemon drops the unknown key and reports success. So the sender decides from a fresh `Hello` on every call rather than from the cached set, as `start_authoring_agent` and `start_prepared_role` do. That leaves only a daemon replaced between two back-to-back round trips.
   - **A new verb on the hook socket.** `PROTOCOL_VERSION` does not version that socket. An older daemon logs the unknown `message_type` as malformed and answers nothing, so the sender must treat no answer as unverified. Check also that the new message cannot be decoded as an `AgentEvent`, or an older daemon will take it for a status event (`an_ack_line_never_decodes_as_an_agent_event` in `src/event.rs` pins this for `ack`).

   **Limits of the capability exception.** It holds only while every sender checks. `stop-daemon` has a capability string, but its sender transmits the frame without consulting it, so it was an ordinary bump. And it says nothing about meaning: `focus-gained` needed no bump and still owed a `.breaking.md`, because the focus-driven sizing behind it changed what an existing answer means.

   **What a bump costs.** Every client on the other number is refused, including a desktop app whose remote deck runs on a host the user cannot upgrade. For a gated variant a bump buys almost nothing, since the one remaining route is already refused at the request. When a pairing really cannot work, the bump is right.

   **Check that a number is still free before you ride an unreleased bump.** One bump covers every wire change made before it ships, and none made after. Read the released tags rather than a comment: `for t in $(git tag --sort=-v:refname | head -5); do git show "$t:src/daemon_protocol.rs" | grep -m1 'const PROTOCOL_VERSION'; done`.

2. **A semantic break is marked by its author, in two places, and both are mandatory.** Nothing can detect it mechanically.

   - `changelog.d/<issue>.breaking.md` is what a person reads, and what [`analyze.sh`](../../.claude/skills/tag-release/analyze.sh) turns into a minor bump.
   - An entry `<issue>-<kebab-slug>` in `CONTRACT_BREAKS` in `src/daemon_protocol.rs`, appended in the **same commit**, is what the software reads. Every `Hello` reply carries the list, and the desktop app refuses a daemon whose list differs from its own unless the user chooses **Connect anyway**. The TUI does not compare the lists ([why](tui-desktop-parity.md#a-documented-difference-admitting-a-daemon-a-declared-contract-break-away-prd-1666-part-2)).

   The list is **append-only**, including across a `PROTOCOL_VERSION` bump: a stale entry costs one string on both sides, while a removed one silently lets two incompatible builds connect. linkage-check's `contract_breaks` rule fails when a fragment has no entry. It does not check the reverse, because a release deletes the fragment and the entry stays.

   The desktop app compares this list and not the build stamp or the release digits, because those come from a git tag, which is applied after the content lands ([`desktop-gui-connection.md`](desktop-gui-connection.md#compatibility-is-classified-from-the-contract-not-from-a-git-tag-801)). It also covers a break declared on an unreleased branch, which has no digit to move yet.

3. **The cross-version test** catches the semantic break its author did not notice. Every pull request that touches the daemon, the protocol, orchestration or hooks owes one. CI's `cross-version` job normally runs it; [the section below](#cross-version-manual-test-discipline) is for a run by hand.

**Changing the daemon is normal, and the rules above are how to do it** (CLAUDE.md rule 18). PRD #1105 spent rounds asking what the desktop app could do without touching the wire, for a feature that a gated variant then served without a bump. When a client needs something the daemon does not expose, say what the daemon would need instead of stopping at "the daemon cannot".

## Which older clients are supported

**Clients older than v0.44.0 are not supported against a current daemon** ([#1395](https://github.com/vfarcic/dot-agent-deck/issues/1395), 2026-11-16). v0.44.0 is the first release with a coordinator context file per preparation (`orchestrator-context-<32 hex>.md`). An older TUI re-arms a coordinator from the fixed `.dot-agent-deck/orchestrator-context.md`, which the daemon no longer writes, so it finds no brief or a stale one. Those TUIs also predate the check that refuses a daemon on another protocol, so only the build-mismatch prompt stands between them and a current daemon, and declining it attaches.

The earlier cut-off was v0.35.0 (maintainer decision, 2026-10-08, [#463](https://github.com/vfarcic/dot-agent-deck/issues/463)), the first release that stamps an `orchestration_id` on every role. What it left in the code:

- The daemon refuses an orchestration `StartAgent` or `StartPreparedAgent` whose membership has no `orchestration_id`, with an error prefixed `orchestration-id-required`, and starts nothing. It refuses rather than falling back, because a pane without the token would share one routing group with every other such pane.
- The TUI shows a record without the token on the dashboard, with one warning, instead of building a tab for it.
- The field stays optional on the wire, so this was a semantic break and not a bump. A bump would have refused every pairing to catch one request shape.

**A supported older client is one whose requests a current daemon serves with their documented meaning.** The cross-version test pairs a branch with the previous release, which is always inside that window; nothing here owes a test of an older pairing. Moving the cut-off is a maintainer decision and is recorded in this section.

## The 0.x bump policy

While the major version is `0`, the minor digit tracks compatibility and not features:

| Change | While `0.x` | From `1.0` onward |
|---|---|---|
| breaking (protocol/handler contract) | **minor** (`0.31.x → 0.32.0`) | major |
| feature (new user-facing functionality) | **patch** (`0.31.1 → 0.31.2`) | minor |
| bugfix | **patch** | patch |

[`analyze.sh`](../../.claude/skills/tag-release/analyze.sh) implements this table; change both together. A maintainer runs it from `/tag-release`, and `.github/workflows/tag-release.yml` runs the same script again at release time and refuses when the result differs from the requested version.

## When a change gets a changelog fragment at all

**A fragment exists when a user can observe the change.** CI, developer tooling, the test harness, repository configuration and a refactor with no behavioural difference get no fragment of any type, and so do not move the version. A contract break always gets its `.breaking.md`.

The types in `pyproject.toml` are the choice you make after that question is answered yes. `misc` is for an observable change that is none of the others: packaging, distribution, a deprecation notice, a default that moved. It is not a home for internal work. It once was, and about 90 lines of CI and harness detail reached the 0.41.1 release notes (issue #1250).

The rule is written in the comments of `pyproject.toml` because the `dot-ai-changelog-fragment` skill picks a type from the comment above each one. Change it there.

## The declared minimum Rust toolchain

`rust-version` in `Cargo.toml`'s `[workspace.package]` is **the toolchain this project is built and tested on**: the same version the devbox shell installs (`rust-official/flake.nix`) and the workflows ask for. `the_declared_msrv_matches_the_pinned_toolchain` in [`pin_lockstep.rs`](../../xtask/linkage-check/src/pin_lockstep.rs) fails when they disagree. Renovate moves all the copies in one pull request, held for review, and only once nixpkgs carries the version (issue #1478). That pull request needs one step by hand: [the hashes](rust-toolchain.md#raising-the-version).

**Why not a lower, measured minimum** (issue #451). Nothing would keep it true: no job builds on it, so a dependency bump or a new `std` call would raise the real minimum silently, and a measurement on Linux says nothing about the Windows and macOS code. A dev-dependency would also set it for users who build only the binary, because cargo enforces the package's `rust-version` for `cargo build --bin` too.

**What it does to dependency updates.** With a declared `rust-version`, cargo's resolver prefers versions compatible with it. Renovate's pull request for one dependency can take a version that needs a newer rustc, and its weekly lock file maintenance then downgrades it again. Read a recurring downgrade as a sign that the pinned toolchain is behind. Do not silence it with `incompatible-rust-versions = "allow"`: nothing else would catch the lock file drifting past what this project can compile.

## Cross-version manual-test discipline

The scenario: a daemon from the **previous release** with an agent running under it, and the branch's **TUI** attached to that daemon. A **delegate** still routes, and **hooks** (work-done, status updates) still arrive. If either silently stops, the change broke the contract: go back to [How a break is detected and marked](#how-a-break-is-detected-and-marked).

Prefer CI's `cross-version` job or `cargo xver` ([`cross-version-harness.md`](cross-version-harness.md)), which handle the traps below. Run it by hand only for a pairing or a check they cannot set up.

**When the two builds' `PROTOCOL_VERSION` differs, there is nothing to test.** Declining the prompt exits with `error: daemon speaks attach protocol vN, but this binary speaks vM` and leaves the old daemon and its agents running. That is the intended result of a bump. Record the refusal as the outcome, and check that the bump has a reason item 1 names.

### The traps, and the runs that measured them

Most of these turn the run into a same-version test that looks like a pass, with nothing on the screen to say so. Each one has cost a real run.

**The sequence:**

1. Create the sandbox on disk, not on a tmpfs, and export its environment for **every** process of the run (see the isolation traps below).
2. Start the previous release's daemon and **record its pid**.
3. Start the **previous release's TUI**, bring the roles up under that daemon, then detach.
4. Check with `daemon status` that the daemon and its agents are still there.
5. Start the **branch's TUI**. It shows the mismatch prompt, which names the live agents. **Decline it.**
6. Check the delegate, then work-done, and the status hook last.
7. Verify the run as described below, then stop the daemon by the recorded pid.

**Traps that swap the daemon under you:**

- **No agent under the old daemon.** *Symptom:* no prompt appears, because the branch TUI silently stopped the old daemon and started its own. *Remedy:* keep an agent running from step 3 on.
- **Accepting the prompt.** `s` or `S` restarts the daemon on the branch's build and stops the agents. *Remedy:* press any other key.
- **The idle window.** A daemon with no clients and no agents exits after 30 seconds (`DEFAULT_IDLE_SHUTDOWN_SECS`, `src/daemon.rs`), and the next TUI starts its own. *Symptom:* `Daemon idle window elapsed` in the log. *Remedy:* export `DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0`, a supported setting that changes nothing about the protocol.

**Verify before you trust the result:** the log holds exactly **one** `Attach protocol listening` line for the whole run, and one daemon pid and build id served it from start to end, with the previous release's binary as its executable. Two lines mean a same-version test, whatever the cause.

**Traps that spoil the check:**

- **Closing the previous release's TUI.** `Ctrl+C` while a pane has the input goes to the pane and kills that role's process. *Symptom:* the role is missing from `daemon status`, and the delegate cannot run. *Remedy:* press `Ctrl+D` first, then `Ctrl+C`, then choose **Detach**. **Stop** ends the agents and the daemon that the test needs.
- **Checking the status hook too early.** `agent-event --type running` makes the daemon classify the pane's agent as Pi, which changes how a prompt is delivered. *Symptom:* a delivered delegate looks undelivered. *Remedy:* do this check last.

**Traps that leak out of the sandbox:**

- **The sockets and the state.** Set `DOT_AGENT_DECK_SOCKET`, `DOT_AGENT_DECK_ATTACH_SOCKET`, `HOME` and `DOT_AGENT_DECK_STATE_DIR` to sandbox paths. An inherited `XDG_CONFIG_HOME` is consulted before `HOME`, so a sandbox daemon could read your real schedules and fire them; set the `XDG_*` directories too. The [harness's environment table](cross-version-harness.md#the-environment) lists every variable it sets, with the reason.
- **The log.** Its path is resolved separately from the state directory. *Symptom:* the sandbox daemon appends to your real `~/.local/state/dot-agent-deck/deck.log`, where two daemons' lines are hard to tell apart. *Remedy:* export `DOT_AGENT_DECK_LOG=<sandbox>/deck.log`.
- **The feature flags.** Project configuration is found by walking up from the **current directory** and not from `HOME`, so a sandbox beside your checkout still reads your real `~/.dot-agent-deck.toml`. *Remedy:* pin `DOT_AGENT_DECK_EXPERIMENTAL`, and put a `.dot-agent-deck.toml` in the sandbox's project.
- **Tearing it down with `pkill -f`.** This one destroys work outside the test. `daemon serve` and the binary's name also match the production daemon: on 2026-09-15 such a pattern stopped nine production panes across three dispatched units ([#428](https://github.com/vfarcic/dot-agent-deck/issues/428#issuecomment-5688814518)). Nothing refuses it, because the signal goes around `daemon stop`'s refusal ([why](daemon-teardown-paths.md#why-the-signal-path-must-not-refuse)). *Remedy:* stop the one pid you recorded. If you must match a pattern, match the sandbox's own path and read it back with `ps -eo pid,args | grep` first.

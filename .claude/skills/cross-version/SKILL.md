---
name: cross-version
description: Change the daemon, the TUI↔daemon protocol, orchestration or hooks without silently breaking older builds. Covers the ways to extend the protocol without a version bump, how to classify and mark a break (`PROTOCOL_VERSION`, `.breaking.md`, `CONTRACT_BREAKS`), and the cross-version run every such PR owes. Load it when you design such a change, before you open its PR, and when the `cross-version` CI job is red or reports a declared break.
user-invocable: true
---

# Changing the TUI↔daemon contract

This is the procedure behind [CLAUDE.md](../../../CLAUDE.md) rules 12 and 18. It is how you change the daemon, not a reason to avoid changing it. A daemon outlives the client that started it, so a newer TUI or desktop app regularly meets an older daemon. Reasons and worked examples: [`docs/develop/versioning.md`](../../../docs/develop/versioning.md).

**Breaking** here means that an older and a newer build can no longer safely work together. That includes a change of meaning behind an unchanged wire: a field that now means something else, or a role-map value whose type shifts. It does not mean ordinary user-facing breakage such as a renamed flag.

## 1. Pick the cheapest form that serves the client

| Change | What it owes |
| --- | --- |
| An additive optional field on an existing message, tagged `#[serde(default, skip_serializing_if = "Option::is_none")]` | no bump |
| A new request variant that **every** sender withholds until the daemon advertises a matching capability in `DAEMON_CAPABILITIES` | no bump. Put the check in the client library (`src/daemon_client.rs`), because one sender that skips it puts the change back on the bump list. |
| A new optional field on an existing request that needs the daemon to understand it | no bump, gated the same way. An older daemon drops the field and reports success, so decide from a fresh `Hello` on every call. |
| A new verb on the hook socket | no bump: `PROTOCOL_VERSION` does not version that socket |
| Any other change to the wire shape | bump `PROTOCOL_VERSION` in `src/daemon_protocol.rs` |
| The same wire with a different meaning, on its own or next to any row above | a `.breaking.md` fragment **and** a `CONTRACT_BREAKS` entry |

Weigh a bump before you take it: the desktop app refuses a daemon whose `PROTOCOL_VERSION` differs, including one on a host the user cannot upgrade. That is a reason to try the gated forms first, not to leave a client requirement unserved. Check both clients, because the TUI and the desktop app both read the daemon's state.

## 2. Mark a break

- `changelog.d/<issue>.breaking.md` is what a person reads. It is owed whatever a user can see (CLAUDE.md rule 19).
- In the **same commit**, append `<issue>-<kebab-slug>` to `CONTRACT_BREAKS` in `src/daemon_protocol.rs`. The desktop app's handshake reads that list, so a break with only the fragment is one it connects straight through. The list is **append-only**: never edit or remove an entry, including across a `PROTOCOL_VERSION` bump. linkage-check's `contract_breaks` rule fails when a fragment has no entry.
- A break that changes what a tell of the cross-version run sees fails the CI job until its effect is added to `KNOWN_EFFECTS` in `xtask/cross-version/src/breaks.rs` ([how](../../../docs/develop/cross-version-harness.md#when-a-declared-break-explains-a-failure)).

While the version is `0.x`, a break bumps the **minor** digit and a feature or bug fix bumps the **patch** digit. From `1.0` a break bumps the major, a feature the minor and a fix the patch.

## 3. Get the cross-version run

The scenario: a daemon from the **previous release** with an agent under it, and the branch's **TUI** attached to it. A **delegate** still routes, and **hooks** (work-done, status) still arrive. If either silently stops, the change broke the contract: go back to step 2.

**CI runs it.** The `cross-version` job runs `cargo xver --direction both` for every PR that changes what the binary is built from. The job is advisory, not a required check. Its outcomes on the PR's head commit:

| Outcome | What to do |
| --- | --- |
| Green | This is the run. Link it in the PR body. |
| Green with a `declared contract break` warning | Record in the PR body the break that the job summary names. |
| It reports that `PROTOCOL_VERSION` moves | The harness ran nothing, because the two builds refuse each other by design. Record that refusal as the outcome. |
| Red | A finding. Read the `xver-evidence-attempt-<n>` artifact. Report a real break and do not paper over it. |

Do not run it locally as a matter of course: it competes for disk on a shared box. Run it yourself to diagnose a red job, or for a pairing the job does not set up (another `--previous`, a branch-specific `--probe`):

```sh
cargo xver --branch <branch>                       # the branch's TUI against the previous release's daemon
cargo xver --branch <branch> --direction reverse   # the branch's daemon against the previous release's TUI
```

- The default direction does not run the branch's daemon code. For a change that lives in the daemon, `reverse` is the one that exercises it.
- It is Linux-only, uses stand-in roles instead of real agents, and does not exercise the desktop app's `classify_handshake`.
- **Never run it on code nobody has reviewed**: it is not a sandbox for untrusted code.

[`docs/develop/cross-version-harness.md`](../../../docs/develop/cross-version-harness.md) has the options, the containment and what it does not cover.

**By hand**, only when the harness cannot set up what you need. Read the checklist in [`versioning.md`](../../../docs/develop/versioning.md#the-traps-and-the-runs-that-measured-them) first, because several of its traps turn the run into a same-version test that looks like a pass. **Stop the sandbox daemon by the pid you recorded when you started it**, never with a `pkill -f` pattern that the production daemon also matches: `pkill -f "daemon serve"` once stopped nine production panes, and the signal goes around `daemon stop`'s refusal.

## 4. Say it in the PR body

State whether the change moved the TUI↔daemon contract and why, which marker from steps 1 and 2 it carries, and the run from step 3. After a rebase onto a `main` that moved `PROTOCOL_VERSION`, the earlier evidence no longer holds, so link a new run.

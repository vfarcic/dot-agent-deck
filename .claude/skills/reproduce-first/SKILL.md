---
name: reproduce-first
description: 'Reproduce first, then fix — turn a reported defect into a failing test, fix it, and confirm that same test goes green. Use whenever the user describes the software behaving differently from what they expected or intended, however they phrase it: a complaint, a neutral observation, a question about whether something is meant to work that way, or an aside that something works "except for" one detail. It applies to a report that arrives mid-task about unrelated work, and to a symptom mentioned in passing. Trigger on the situation, not on any particular wording. Invoke it BEFORE reading code to diagnose the cause and before proposing any fix.'
user-invocable: true
---

# Reproduce a reported bug as a failing test, then fix it

Use this when the user reports that something is broken, including the quiet forms: "it works except for…", "I have to do X twice", "is it supposed to…?". Do not use it for a new feature, a question about how something works, a docs change, a refactor, or a bug you found yourself while a test was already failing for that reason.

**The first deliverable is a test that fails for the user's reason, not a fix.** Do not skip to the fix because the cause looks obvious: in this repo two confident diagnoses in a row were wrong, and only a control run showed it. A test written after the fix tends to assert what the code now does.

## Process

1. **Restate the symptom as the user sees it**: a card that stays on screen, a tab that never appears. Not "the registry entry is stale".

2. **Extend the test that already covers this surface.** Search `tests/CATALOG.md` for the area. Most reports are the same behaviour in another configuration (a real agent instead of a stand-in, an orchestration instead of a single agent), so widen the existing test to it. Add a new `#[spec]` id only when the mechanism differs or no entry covers the surface; every PTY test spawns real binaries, so near-duplicates are slow for everyone.

3. **Assert what the user sees**, not an adjacent artefact. A file on disk, a log line or a registry entry can be right while the screen is wrong. For "no orchestration tab appeared", assert a tab with live role cards.

4. **Run it and confirm it fails for their reason.** A setup error (a stub that broke another path, a pre-filled form field, an ellipsized title) is not a reproduction. If no test you can build fails for their reason, go to "When it does not reproduce".

5. **Add a control**: the nearest thing that should still work, such as the same close on a card with no worktree. Without it you cannot tell "this path is broken" from "the whole feature is broken".

6. **Fix it**, and watch the same test go green.

7. **Prove each part of the fix matters**: revert one change at a time and confirm the test goes red. A change whose revert leaves it green is not part of the fix; take it out or find out what it does.

8. **Run the gates and the tests covering what you touched** (CLAUDE.md rules 2 and 5). If the reproduction is an e2e test, run it and its module by filter: `cargo test-e2e <filter>`, or `cargo test-e2e-live <filter>` when it reaches a real agent, which CI never runs. Record in the test's `tests/CATALOG.md` entry what it does not assert.

## Traps that have cost time here

- **An assertion you never saw fail is not evidence.** Vacuous ones that shipped: a stream-based wait that could never match redrawn chrome, a wait cut short by the harness's own `WAIT_TIMEOUT`, and an `AgentRecord.live` check, which the daemon fills in at spawn, before the agent has written a byte. A test of three agent cold boots that passes in 1.5 seconds is not testing them.
- **Prefer the user's configuration over a stand-in.** `cat` roles and print-mode agents cannot tell an agent from a `$SHELL` and never read an orchestrator-context file; defects in both shipped green. Where cost forces a stand-in, name in the test what it stands in for, and add one case with the real configuration beside it.
- **Key a stand-in to the exact invocation under test.** A `git` stub that slept on every `status` also hit the deck's pane creation, which has its own 5 s budget, so the test failed before reaching its subject.
- **Diagnose on the reporter's machine, not yours.** Ask for the artefacts (the message in the pane, `~/.local/state/dot-agent-deck/deck.log`, `command -v`) instead of inferring them from this box.
- **One symptom can have two causes.** In `dispatch/close/001` a client-side timeout hid a second defect: a daemon-spawned card has no local pane until focused, so its close did nothing. The control run, with the slowness removed, still failed and exposed it.

## When it does not reproduce: stop, and hand the decision back

**If no test fails for the user's reason, do not write the fix, and do not open a pull request.** Their reason means their symptom, through the path they used, in their configuration as far as you can build it. A fix for a cause nobody has seen happen may handle nothing the user hits, and once it merges the issue looks dealt with.

**Forcing the suspected cause is not a reproduction.** A test-only switch that makes the guessed failure happen proves that the fix handles the guess. For issue #2385 such a fix came with such a test (PR #2501), and the cause that later reproduced was a different path.

Stop and report to whoever gave you the work (the user, or the dispatcher through `work-done`):

- what you ran: the configurations, the agent releases, how long and how many attempts;
- what that showed and ruled out;
- what you could not cover, and what is missing to reproduce it: the reporter's artefacts, a platform, a release, a scale;
- the options, with the one you recommend. Usually some of: ask the reporter for specific evidence (name what to capture), add diagnostics so the next occurrence shows the cause, reproduce a narrower cause the code shows is possible, build a fallback that limits the damage whatever the cause, or close the issue as not reproducible.

Then wait for the decision; a dispatched unit ends after its report. Do not build a fallback by default: someone has to choose it knowing the cause is unknown. "I could not reproduce this" is a complete and useful report; a fix for an unreproduced bug presented as verified is not.

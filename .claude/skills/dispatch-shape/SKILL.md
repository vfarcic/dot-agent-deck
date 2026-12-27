---
name: dispatch-shape
description: Choose the shape of a unit you are about to dispatch in this repo, one agent (`--single`) or a team (`--orchestration '<name>'`), from divisibility criteria instead of asking, and report it with a one-line reason. Use whenever you are about to run `dot-agent-deck dispatch` in this repo for any reason, ad hoc or from a queue skill. It is the maintainer's standing answer to the dispatcher prompt's shape question here; the user's own word in the conversation still wins. Before the first dispatch, also run `/dispatch-base`.
user-invocable: true
---

# Choose a dispatched unit's shape

**Choose the shape yourself, unit by unit, from the criteria below, and say which you chose and why. Do not ask.** This covers every dispatch in this repo except [the one skill named at the end](#where-this-skill-does-not-decide-the-shape). It says nothing about the base: run [`dispatch-base`](../dispatch-base/SKILL.md) before the first dispatch, and write the task by [`unit-task`](../unit-task/SKILL.md#writing-the-task).

**Your dispatcher prompt says to ask, once per unit, and that one answer can cover several.** This skill is that answer, given in advance by the maintainer for this repo, so choosing by the criteria is not the guess the prompt forbids. The prompt and [`docs/dispatcher-mode.md`](../../../docs/dispatcher-mode.md) are right for other repos: do not edit them to match.

**The user's word in the conversation wins.** When they name a shape, for one unit or a batch, use it and stop applying the criteria there.

## The criterion is DIVISIBILITY, not size or kind

Neither the size nor the label decides: a large change in one function is one agent's work, and a PRD is not a team by being a PRD.

Take **`--single`** when any of these holds:

- the change is confined to one function, one file or one tightly coupled pair, where two agents would collide;
- it is one decision to argue plus its implementation, however subtle;
- it is mechanical across many call sites, which splitting would make inconsistent;
- the task names the fix, or an existing helper or pattern is the answer.

Take **`--orchestration 'mixed'`** only when the work genuinely splits:

- it touches separate modules or components that can progress independently;
- it carries a design or transition decision, an implementation and its own verification, each of them substantial;
- an independent review inside the unit would catch something real, which "it feels big" does not show.

**When it is close, take `--single`.** A team in one file produces conflicts; one agent on divisible work only takes longer.

Examples:

- `--single`: a sweep over about 23 call sites that need the same helper; a readiness race with one decision and one seam; a dialog added to one client whose small pieces all hang off that dialog.
- `--orchestration 'mixed'`: a new daemon verb that both the TUI and the desktop send, behind a capability and with its own cross-version run; moving two socket paths and the code that writes hook endpoints, with a transition strategy and a versioning decision.

## Per unit, never once for the batch

Units dispatched together often differ in kind, so apply the criteria to each. The only shape that holds for a batch is one the user states.

## Record the choice with a one-line reason

Tell the user each unit's shape and the criterion behind it, for example "`--single`: confined to one function", when you dispatch and again where you report. That is how they can disagree.

## Mechanics

**Pass the flag explicitly on every dispatch.** With neither flag, the repo's config decides. List the orchestrations once per session; the answer describes the repo, not the unit:

```bash
dot-agent-deck dispatch --list-targets
```

Its output ends by telling you to ask the user. Do not follow that line here, and do not add the shape to a question you ask about something else.

**If it errors:**

- `DOT_AGENT_DECK_PANE_ID environment variable not set`: you are outside a deck pane and nothing can be dispatched from here. Say so and stop.
- `the daemon did not answer list-targets`: there is no daemon, or an older build. When the criteria select one agent, dispatch `--single` and say the list was unavailable. When they select a team, ask the user, because you cannot confirm the orchestration's name.

## Which orchestration — `mixed` by default, and the provider is a SESSION property

`mixed`, `anthropic` and `GPT` run the same six roles with the same prompts on different agents. Which one to use depends on which provider's credits work today, not on the task. **Use `mixed` without asking, and say so.** When the user names another, use that. When a dispatch fails on that provider's credentials, ask the user which one to use instead. Carry their answer to every later unit. Always give the name, never a bare `--orchestration=`.

## Where this skill does not decide the shape

[`/code-cleanup`](../code-cleanup/SKILL.md) dispatches every unit `--single`, by the maintainer's decision (its step 4).

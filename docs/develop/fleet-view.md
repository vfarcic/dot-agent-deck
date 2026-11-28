# Fleet view — design record

> **Developer / maintainer reference.** This page records how PRD #2557's fleet view is built and why. It is not published; the user page is [`docs/fleet-view.md`](../fleet-view.md).

The fleet view is a third mode of the desktop Dashboard, beside Table and Cards, in which a **dispatcher** composes its picture of the work it runs and of what needs the user, and the user acts on it in place. The dispatcher decides everything inside the view; the deck keeps one line outside it, checks every pull request, issue and agent the view names itself, and lists the agents that belong to no dispatcher below it. Background, mock-up rounds and decisions: issue [#2557](https://github.com/vfarcic/dot-agent-deck/issues/2557) and its comments.

**What is wired today.** The catalog, the validator and the deck-checked facts (`src/fleet_view.rs`, `src/reference_check.rs`), the `show_desktop_fleet_view()` wrapper with its `DesktopFeatures.showFleetView` field, and the dispatcher seed's line. The `fleet` CLI, the hook message, the attach requests, the `fleet-view` capability and the desktop's Fleet mode are what the PRD's later milestones add; this page describes them as designed, and each section names what is not yet in the tree.

## The wire format: A2UI v1.0 messages, no A2UI library

A view is a JSON array of [A2UI](https://a2ui.org) v1.0 messages, one surface per view: exactly one `createSurface` naming the deck's `catalogId`, then `updateComponents` and `updateDataModel`. The deck adopts A2UI's **message format** and draws the components with the desktop app's own React components. It does **not** depend on `@a2ui/react`: its React renderer was at 0.16.1 when this was re-checked on 2026-11-28, below the v1.0 message spec the view uses, and it would bring `@a2ui/web_core` and `zod` at 0.x with it, to draw a catalog of nineteen components. The mock-ups drew the round-3 catalog with the app's own components in about 300 lines. Re-evaluate the dependency when A2UI's renderer reaches v1.0 of its spec, not before.

A2UI's bound values (`{"@path": …}`) are not part of the deck's catalog. Every property is a literal; the only data-model paths are `/composedAt` and the paths the view's inputs bind, which is how a PromptButton's text picks up what the user chose (`{/path}` placeholders, a list joined as "a, b and c").

## The catalog lives in the binary

`src/fleet_view.rs` is the catalog's one source. `COMPONENTS` defines the round-3 components (layout and text: Text, Column, Row, List, Card, Divider, Icon; pictures: Stat, Chip, Progress, Chart, Board, Lane, Timeline; deck-checked: DeckRef, AgentRef; inputs: ChoicePicker, TextField, PromptButton), and the text `dot-agent-deck fleet catalog` prints (`catalog_text`), its `--json` form (`catalog_json`) and the validator (`validate_view`) are all derived from those definitions. A catalog printed by the binary always matches the installed version, which is why the dispatcher's seed does not carry it (decision 6 of 2026-11-28): a compacted or cleared session loses what the seed taught and the deck cannot tell, so every request names the two commands instead. `dispatcher_seed_says_the_deck_may_ask_for_a_fleet_view_and_nothing_more` (`src/ui.rs`) pins that the seed carries one line and no component name, checked against `COMPONENTS` itself.

`main`'s CI is a `DeckRef` kind, `{"component":"DeckRef","kind":"main-ci","repo":"o/r"}`, rather than a component of its own. `number` is refused on it and required on `pull_request` and `issue` refs; `repo` is optional on every kind, and a ref without it means the composing dispatcher's own repository.

**PromptButton's `text` is both its label and what it sends.** That is the prompt-injection defence: a dispatcher that read hostile text in a unit's report can offer a misleading control, but the control shows exactly what it sends, sends it only to that dispatcher, and runs nothing. `PromptButtonSpec::accepts` is what the daemon checks a control's text against: the button's own text, every placeholder filled non-empty, within `MAX_SENT_TEXT_CHARS` (4000).

## What the validator refuses

The daemon validates every view before it keeps it, and `fleet send` prints every refusal, so a dispatcher that forgot a detail fixes it and sends again. Each refusal names the component id (or the message index) and the reason in plain words, up to 50 of them, then "and N more". It refuses:

- a message type other than the three, a version other than `1.0`, a key the message type does not take, a view without exactly one `createSurface`, a second `surfaceId`, and a `catalogId` other than `CATALOG_ID`;
- a missing or non-RFC 3339 `/composedAt`;
- an unknown component, an unknown property (stricter than the mock-up's `validate-view.py`), a missing required property, a value of the wrong type or outside its range (which is how a bound value is refused);
- a duplicate id, a child naming no component or listed twice, a Board child that is not a Lane, a cycle, a component unreachable from `root`, a view with no `root`;
- a PromptButton placeholder no input binds, an empty PromptButton text, two inputs bound to one path, an input bound to `/composedAt`, a data-model path no input binds, a ChoicePicker starting value outside its options;
- C0/C1 control characters other than newline and tab, bidi override characters, and `/home/` or `/Users/` paths;
- anything past the limits: 256 KiB per view (`MAX_VIEW_BYTES`), 500 components (`MAX_COMPONENTS`), 64 messages, 2000 characters of Text or PromptButton text, 200 for short strings, 200 children, 50 options, 50 chart points, 200 timeline items.

## The daemon: request, answer, max age, not answering

*Not yet wired; the attach requests below are the PRD's next milestone.* The daemon does the work and the clients only present (the PRD's second constraint), so the TUI later needs only a renderer.

- **`ListFleetViews`** is read-only and sends nothing to any agent. Per dispatcher it returns the latest view with its revision and `composed_at`, the deck's facts for every DeckRef and AgentRef the view names, `asked_at`, `not_answering` and the deliveries of the controls pressed; and the panes of the agents that belong to no dispatcher, hand-started orchestration roles included.
- **`RequestFleetView { dispatcher_pane_id, force }`** asks the dispatcher for a fresh view only if `force` (the user pressed **Refresh**), or there is no view, or the view is older than the **max age**, and in every case only when no request younger than the **answer timeout** is still unanswered. It is the one code path in this feature that sends an agent anything apart from `FleetControl`, which is what makes "no cost unless opened" a property of the code rather than of the client: a client that only lists never wakes a dispatcher. The request is short and names `dot-agent-deck fleet catalog` and `dot-agent-deck fleet send --file <path>`; it is delivered through the inbox as a deck-sent message, like a card action.
- **Not answering**: a request was sent and no new revision arrived within the answer timeout. Controls stay usable meanwhile; a press waits in the dispatcher's inbox.
- **`FleetControl`** posts exactly the control's text to the dispatcher's inbox, bound to its live agent id, deduplicated by request id as `InvokeCardAction` is, and its delivery state (queued, delivered, uncertain, not delivered) comes back in `ListFleetViews`.
- **`fleet send`** goes over the hook socket with the pane's hook token, like `card publish`, and is refused unless the sending pane is a dispatcher (`AuthoringKind::Dispatcher`): only dispatchers compose a fleet view (decision 4 of 2026-11-28).

| Setting | Default | Environment override |
| --- | --- | --- |
| Max age: an open older than this asks for a fresh view | 600 s | `DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS` |
| Answer timeout: unanswered for this long reads as not answering, and dedupes requests | 300 s | `DOT_AGENT_DECK_FLEET_VIEW_ANSWER_SECS` |

**Capability-gated, no `PROTOCOL_VERSION` bump.** The new attach requests are withheld by every client until the daemon advertises `CAP_FLEET_VIEW` (wire string `fleet-view`), the rung CLAUDE.md rule 18 names for a new verb, and every new response field is additive and optional. The experimental flag gates only the desktop's Fleet segment; the daemon's side is not gated (CLAUDE.md rule 9). A desktop shows Fleet for a daemon only when that daemon advertises the capability, so a new desktop against an older daemon shows Table and Cards as before. CLAUDE.md rule 12's cross-version check applies to the PR that wires them.

## The deck's own checks

These are in the tree (commit `d564e546`).

**Pull request facts gained mergeability, labels and a verdict.** A pull request lookup reads `mergeable`, `mergeStateStatus` and `labels` besides what Cards already read, and the daemon computes one verdict word (`reference_check::verdict`), first match wins: `merged`, `closed`, `draft`, `conflicts`, `ci_failing`, `changes_requested`, `ci_running`, `needs_person` (a label in `NEEDS_PERSON_LABELS`, today `needs-human-eye`, matched ignoring case), `needs_review`, `ready_to_merge`. A pull request's labels ride `pull_request_labels`, apart from the issue-only `labels`, so Cards' meaning is unchanged; `CheckResult::Checked` gains `merge_state`, `verdict` and `pull_request_labels`, all optional. Round 3 found both gaps this closes: the deck called a pull request "ready to merge" that every agent knew waited on a person because of its label, and `main`'s CI had no deck-checked badge.

**`main`'s CI** is one `gh api graphql` call (`MAIN_CI_QUERY`) reading the default branch's name, its newest commit and GitHub's rollup of every check on it, rather than `gh run list --branch`, which would need a separate default-branch lookup and sees one workflow run at a time. It shares the reference lookups' budget, rate-limit cooldown, job lane, queue bound, interval and failure backoff (`Scheduler::sharing_budget`), so the fleet view's lookups and Cards' draw on one token bucket rather than two. Its link is built from the repository and commit id, never taken from the answer.

**The wanted set has more than one producer.** `ReferenceChecks::set_wanted` used to replace the whole set, so whichever of Cards and the fleet view wrote last would have erased the other's references. Each producer (`WantedSource::Cards`, `WantedSource::FleetView`) now replaces only its own set, the monitor looks up their union, and only a change to the union wakes it.

## Naming

The user-visible label is **Fleet** and the CLI is `dot-agent-deck fleet …`. In code, catalog IDs and test filters it is always `fleet_view` / `fleet-view` (`tests/e2e_fleet_view.rs`, `fleet-view/<sub-area>/NNN`, `fleet_view_<sub>_<NNN>_…`), never the bare `fleet`: `fleet/observe/*` and `fleet_001` already belong to PRD #742's All Decks view, and a bare `fleet` filter would select both.

## Graduation

The Fleet mode ships behind the experimental flag at the maintainer's request ([`experimental-flag.md`](experimental-flag.md)). The `graduate-fleet-view` issue, filed at ship time with the `graduation` label, removes `show_desktop_fleet_view()` and `showFleetView` and also removes Cards (PRD #2374's Cards mode, grid, tree and Card tab), per the 2026-11-28 decision. Whether the `card` command and the daemon's card store go too is decided then, by whether anything still reads them.

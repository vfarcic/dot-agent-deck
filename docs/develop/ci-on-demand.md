# Running the full CI matrix on demand, instead of on this box

Issue #896. `.github/workflows/ci.yml` carries a `workflow_dispatch:` trigger, so any pushed branch can have the full matrix run on GitHub's runners with no local CPU at all. Nothing said so anywhere an agent would read it. The trigger itself is no secret — `release.yml`, `tag-release.yml` and `docs-publish.yml` are each described as `workflow_dispatch`-able in [`governance.md`](governance.md) and in their own skills — but `ci.yml`'s was written about nowhere, so every dispatched unit compiled everything locally, on a box already running the other units. This page is the mechanism, the commands, and the harder half: when to reach for it, and when reaching for it makes things worse.

**It adds coverage; it does not subtract work.** Nothing here removes a local gate — the section below says why it cannot — and what it moves onto a runner is the optional sweeps, not the mandatory ones. [`build-gate.md`](build-gate.md) bounds how much of what stays here runs at once, and issue [#864](https://github.com/vfarcic/dot-agent-deck/issues/864) — `sccache`, a shared `CARGO_TARGET_DIR`, and the untouched `[profile.dev] debug` setting — is the change that attacks the cost itself. Reach for this when the box is the constraint today; reach for #864 when the question is how many agents this box can hold.

## Which sweep to run (issue #2090)

**A pre-PR sweep on GitHub's runners is the expensive way to get an answer the pull request will get anyway.** In the window issue #2090 measured (2026-10-30 21:15 → 2026-11-03 03:10 UTC), 63 dispatches of `ci.yml` from agent branches used 8,195 GitHub job-minutes, 1,336 of them macOS, which was 65 % of `ci.yml`'s GitHub job time: about 130 job-minutes and a p50 of 21.7 minutes of wall per sweep, and `build-macos` finished last in 51 of the 63. Opening the pull request runs the same Linux jobs, so a full dispatch buys those answers twice.

So pick the sweep by what you are missing, not by habit:

| your situation | the sweep | GitHub job-minutes |
| --- | --- | --- |
| you need `build-macos`, and the pull request's own Linux and Windows run is soon enough | `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_windows=false` | `changes` and `build-macos` only |
| you need the Windows jobs alone, e.g. iterating on a Windows-only failure, or a change to the Windows release build, which runs only on a dispatch | `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false` | `changes`, `build-windows` and `build-windows-release` only |
| you want the Linux jobs and `build-windows` before opening the pull request, and your gates ran `cargo test-fast` on macOS (below) | `gh workflow run ci.yml --ref <branch> -f build_macos=false` | the Linux jobs and `build-windows` |
| you want both before opening the pull request | `gh workflow run ci.yml --ref <branch>`, the whole matrix | everything, as before #2090 |

**Your gates ran `cargo test-fast` on macOS** only when you were on a Mac, `cargo xtask affected-checks --run` selected `cargo test-fast` (it does for any Rust, build input or unmapped path, and not for a change that is only mapped text, `.github/` included). Anything else counts as your gates not having run on macOS. And keep `build-macos` whatever your gates did when the change touches that job itself or anything it runs (its steps in `ci.yml`, the toolchain or nextest pins it installs): no other run exercises it before the merge. A pull request does not run `build-macos`, so on such a machine a sweep is how that job runs before the merge, and dropping it moves a macOS-only defect's discovery to `main`'s push run (rule 8's post-merge watch). On a Mac running its gates locally, `cargo test-fast` has already run on macOS the `cargo nextest run --workspace` tier that `build-macos` runs. What the job still adds there is its bare `cargo clippy -- -D warnings`, which lints the `not(feature = "e2e")` arms in `src/` that the gate's clippy does not (CLAUDE.md rule 2): keep `build_macos` on for a change inside one of those arms. How much the job adds beyond that is not measured, which is #2090's open caveat.

**Not sweeping at all is an option too.** The sweep buys the answer earlier than opening the pull request; it adds no check the pull request would not run, apart from `build-macos`, which `main`'s push run has, and `build-windows-release`, which only a dispatch runs. A pull request runs `build-windows` (on again since issue #2827), so a sweep that keeps it buys that answer twice as well.

### Where `build-macos` runs

**On `main`, not on pull requests.** On a pull request it was the slowest required check (5 to 18 minutes) for a 3% rate of macOS-only failures (545 runs, 2026-10-06 to 10-21). A macOS-only defect therefore surfaces on `main`: whoever merged watches that run and owns a red (the `merge-pr` skill), `main-red-backstop.yml` sends a Telegram message when `main` has stayed red for an hour with no agent owning it, and `tag-release.yml` refuses to release a `main` whose run is not green. **A `build-macos` red can also be GitHub not giving a job a runner**: on 2026-11-16 the hosted macOS arm64 pool ran short and four runs had `build-macos-*` jobs cancelled after 15 minutes in the queue with "The job was not acquired by Runner of type hosted even after multiple attempts". `rerun-unacquired.yml` reruns a `main` push or dispatched run whose only failures are such jobs (and the aggregates over them), once; `scripts/ci-unacquired-runners.sh` decides, and any other failure leaves the run red for a person. It follows `release.yml` runs too (issue #2878), with up to three reruns that one job waits for in turn, because a release stays a draft until its run is green: there a failed job also counts when a job it needs, directly or through others, got no runner (`desktop-sign` with no app to sign, the publish gate with no `.dmg`), since `gh run rerun --failed` reruns it anyway as that job's dependent. When the three are used up the job fails with an error naming the run.

### Where `build-windows-release` runs

**On a manual dispatch only, not on pull requests and not on `main`.** It makes the release build of the Windows binaries through `.github/actions/windows-release-build`, with the C runtime linked in, and is the one job that builds ARM64 Windows. No release publishes those binaries yet ([Native Windows](windows.md)). On pushes to `main` a red leg would make `tag-release.yml` refuse the Linux and macOS release over a file nobody can download, and each merge would pay for two release builds. What that gives up: a dependency that stops building for ARM64, or in release mode, is found at the next dispatch rather than at the merge. Dispatch it before the merge for a change to that action or to a dependency with native code, and before a person goes through the Windows desktop checklist. When the release gets its Windows legs, the job goes back on pushes to `main`.

**Each leg keeps the `.exe` it built for 7 days**, so a person can try a branch on a Windows desktop without a Rust toolchain. The artifacts are `dot-agent-deck-x86_64-pc-windows-msvc-attempt-<n>` and `dot-agent-deck-aarch64-pc-windows-msvc-attempt-<n>`, each holding `dot-agent-deck.exe`; take one from the run's page, or with `gh run download <run-id> -n <name>`. It is not a release: its version is the check's sentinel, `0.0.0-windows-release-check.<run-id>`, which is what `--version` prints, and it is not signed.

### Why `build-macos` is one job

Issue #2098 split `build-macos` into a clippy job and two test partitions, so a run asked for three macOS runners and compiled the whole workspace twice. Since issue #2848 it is one job that runs clippy and then the whole fast tier. Measured on 2026-12-15:

| | three jobs (before) | one job (after) |
| --- | --- | --- |
| macOS runners a run asks for | 3 | 1 |
| macOS runner-minutes a run | 55.8, median | 36.6 and 38.0 |
| of which compiling the tests | about 17–18 min, in each partition | 17.5 and 18.0 min, once |
| of which running the tests | 7–8 min in each partition | 15.5 and 16.7 min |
| wall time from request to the last job's end | 35.7 min median, 50.2 p90 | 41.8 and 48.2 min |

"Before" is the 29 of `main`'s last 38 readable push runs whose first attempt passed every macOS job; "after" is the dispatched runs [`49626243449`](https://github.com/vfarcic/dot-agent-deck/actions/runs/49626243449) and [`49626225808`](https://github.com/vfarcic/dot-agent-deck/actions/runs/49626225808), which restored `main`'s existing dependency cache. Clippy's own dependencies were not in that cache, which cost each about half a minute that a cache saved by this job avoids. Their wall times include 5 and 10 minutes of queue, partly behind this issue's own measurement runs. With no cache at all, as on the first `main` run after a dependency change, the job took 47.2 minutes (run [`49637703777`](https://github.com/vfarcic/dot-agent-deck/actions/runs/49637703777), attempt 2), 8.5 of them clippy building its dependencies. **No `main` push run of the one-job layout existed when this was written**, so the right-hand column is dispatched runs only; `main`'s own runs, read with `gh run view <id> --json jobs`, are the better comparison once there are some.

**The trade: fewer runners and runner-minutes, for a longer wait when runners are plentiful.** One job is about 11 minutes longer than the median partition was (25.6 minutes), because it runs both halves of the tests and clippy. What it buys is the queue: GitHub gave up on 8 of 147 macOS jobs ("The job was not acquired by Runner of type hosted even after multiple attempts"), and with three jobs a run that hit 7 of the 38 runs. Each of those waited 15 minutes or more and then needed a rerun. If queues become short and `main`'s wall time matters more than runner time, splitting the tests again is the lever, at the price of a second compile.

**What sets the compile's length is one `rustc`, and no cache key changes that.** The dependency cache already hit exactly (780 MB, in about 25 s); what compiles is the workspace, which nearly every merge changes. Of an 11.5-minute test build measured per crate, 7.4 minutes were the main crate's unit-test build: 486 s of CPU in 444 s of wall time, so close to single-threaded, with a peak of 8.4 GB on a runner that has 7 GB of memory and three cores. `sccache` does not cache a test binary's compile, and [`build-gate.md`](build-gate.md#sccache) has what it did here.

**Two kinds of machine answer to `macos-latest`, so compare settings inside one job.** Across 16 of `main`'s runs the test build took either about 4 minutes (5 of 32 partitions) or 14.5 to 27 minutes, with the tests about twice as fast on the first kind, and nothing in the job's log says which one it got. Two runs on two machines can therefore differ by more than any setting does. These were measured as noted:

| setting | main crate's unit-test compile | how measured |
| --- | --- | --- |
| line tables, the setting before | 633 and 513 s, peak 8.3 GB | one job, one machine, alternating |
| no debug info (adopted) | 369 and 382 s, peak 7.9 GB | the same job |
| 256 codegen units | peak 8.1 GB | a separate run, so no time to compare |

Without debug info a `RUST_BACKTRACE=1` backtrace has no `file:line`; a panic's own location stays.

**Not a shared nextest archive, which is how lane 1 runs on Linux.** Archiving is cheap (10–19 s, about 900 MB), but the shards can ask for a runner only after the build job ends, so it would queue twice in a row and need three runners again, for a wall time no better than one job's estimated from the numbers above.

**A `build-macos` that never gets a runner still reaches someone.** GitHub shows such a job as cancelled, not failed, and the aggregate that used to turn it into a failure is gone. The run itself still concludes as a failure (run [`49637703777`](https://github.com/vfarcic/dot-agent-deck/actions/runs/49637703777), attempt 1), which is what `rerun-unacquired.yml` waits for, and what `main-red-backstop.yml` reads as red.

### The `__eh_frame` note on the unit-test binary

Apple's linker prints `__eh_frame section too large (max 16MB) to encode dwarf unwind offsets in compact unwind table` for a binary whose `__eh_frame` passes 16 MB (issue #2847). On 2026-12-15 that was one binary, the main crate's unit-test binary:

| binary (arm64) | `__eh_frame` |
| --- | --- |
| main crate, unit tests | 21.8 MB |
| desktop crate, unit tests | 11.7 MB |
| `dot-agent-deck`, dev profile | 10.9 MB |
| `dot-agent-deck` v0.52.2 as released | 3.2 MB (v0.45.0: 1.3 MB) |

**It is accepted, and the lint is off for that binary only**, by a `cfg_attr` at the top of `src/lib.rs`. The cost is slower unwinding in tests that panic, and it is small against a 15-minute tier: the `agent_pty::unwind_tests` took 0.11–0.16 s each on macOS against about 0.03 s on Linux, an upper bound because the other unit tests run about 1.4 times slower there too. The build settings tried do not shrink the section: 256 codegen units, with and without debug info, both left it at 21.9 MB. Splitting the main crate would shrink it, and the compile above with it; that is a refactor of its own. Any other binary that reaches the limit still prints the note, the released one included.

### The dispatch's three inputs

`ci.yml`'s `workflow_dispatch` takes three boolean inputs, all defaulting to `true`, so a dispatch with no `-f` runs every job:

- `build_macos=false` skips `build-macos`, the only macOS job ([one job](#why-build-macos-is-one-job) since issue #2848).
- `build_windows=false` skips the two jobs that run on Windows: `build-windows`, which builds and tests x86_64 (issue #2827), and `build-windows-release`, which makes the x86_64 and ARM64 Windows release builds without publishing them (PRD #164) and runs on no other event. `windows-cross-check` is a Linux job and follows `linux_jobs`.
- `linux_jobs=false` skips every Linux job but `changes`, `cross-version` and `windows-cross-check` included, by setting the `changes` job's `linux_jobs` output to `false`, which each of those jobs' `if:` reads. What runs is `changes` and, unless you turn them off too, `build-macos` and the two Windows jobs. So `-f linux_jobs=false -f build_windows=false` is `build-macos` alone, and `-f linux_jobs=false -f build_macos=false` is the two Windows jobs alone.

## The commands

```bash
git push -u origin <branch>
gh workflow run ci.yml --ref <branch>                         # the whole matrix; prints the new run's URL
gh workflow run ci.yml --ref <branch> -f build_macos=false    # or: everything but build-macos
gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_windows=false  # or: build-macos alone
gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false    # or: the Windows jobs alone
gh run watch <run-id>                                         # follow it
gh run view <run-id> --log-failed                             # read only what broke
```

Run one of the four dispatch lines, chosen from the table above.

### Finding the run a dispatch started

**Take the run id from the URL that `gh workflow run` prints, not from a listing.** The command exits as soon as the dispatch is accepted, and on `gh` 2.98.0 it prints the new run's URL, whose last path segment is the run id. The obvious-looking alternative, `gh run list --workflow ci.yml --branch <branch> --limit 1`, is wrong twice over. For the first seconds the dispatch is not listed at all, so the newest run is the *previous* one — measured on 2026-09-15, the list was empty immediately after the dispatch and reported the run as `queued` about eleven seconds later. And a branch with an open pull request also carries `pull_request` runs, which are usually newer: measured on this branch, with the dispatch already complete, that exact command returned the PR's run `35025714262` on head `435e3358` rather than the dispatch `35025264144` on head `385e342d`. An agent that trusted it would have read a different run, on a different commit, as the answer to its dispatch. (Neither is a rejected dispatch — an empty list one second in means nothing.)

**No URL printed, though the command succeeded:** `gh` prints one only when GitHub sends it. The run exists, so never dispatch again to get an id. This works for every workflow, and it is the one case, besides a run started in another session, where you list:

1. Before the dispatch, note the newest run: `gh run list --workflow <file> --limit 1 --json databaseId --jq '.[0].databaseId // 0'`. If you did not, use the time of your dispatch and compare `createdAt` instead.
2. After it, list the newer runs, and repeat after a few seconds while the list is empty:

   ```bash
   gh run list --workflow <file> --branch <the --ref you gave> --event workflow_dispatch --limit 20 \
     --json databaseId,createdAt,headSha,url --jq '.[] | select(.databaseId > <the noted id>)'
   ```
3. One run is yours. Its `headSha` is the commit the ref pointed at when you dispatched. If several are left, report them instead of guessing.

For a run started in another session, pin the event and check the head:

```bash
gh run list --workflow ci.yml --branch <branch> --event workflow_dispatch --limit 1 \
  --json databaseId,headSha,status,conclusion
```

That block is not a sketch: it was run end to end against this repository on 2026-09-15 while this page was being written, from a dispatch worktree on `agent/dispatch-issue-896`, and produced run [`35025264144`](https://github.com/vfarcic/dot-agent-deck/actions/runs/35025264144).

## What a dispatch actually runs

With all three inputs at their defaults, every job in `ci.yml`: `changes`, `desktop-web`, `desktop-browser`, `desktop-driver`, `fmt`, `clippy`, `build-release`, `test`, `release-lib`, `build`, `e2e-build`, the five `e2e` shards, `e2e-deterministic`, `cross-version`, `windows-cross-check`, `build-windows`, the two `build-windows-release` legs, `build-macos`, `security`, `nix` and `devbox`. Until issue #2897 removed it, `notify-main-red` was the exception: it was gated on `github.event_name == 'push' && github.ref == 'refs/heads/main'`, so the runs below report it `skipped`.

That list is read off a real dispatch rather than off the file: run [`35025264144`](https://github.com/vfarcic/dot-agent-deck/actions/runs/35025264144), a `workflow_dispatch` on this repository on 2026-09-15, ran exactly the eleven that existed then and reported `notify-main-red` as `skipped`, finishing green in 8.8 minutes; issue #953 added `desktop-driver`, and run [`36231844544`](https://github.com/vfarcic/dot-agent-deck/actions/runs/36231844544), a dispatch of that issue's branch on 2026-09-26, ran the twelve that existed then and skipped `notify-main-red`, green in 14.1 minutes; issue #1507 added `cross-version`, and run [`37141989587`](https://github.com/vfarcic/dot-agent-deck/actions/runs/37141989587), a dispatch of that issue's branch on 2026-10-03, listed the thirteen that existed then while `notify-main-red` was still unresolved. The split of `build` into `fmt`, `clippy`, `build-release` and `test`, and of `e2e-deterministic` into `e2e-build` and five `e2e` shards, both kept as aggregators under their old names, came after that and has not been read off a dispatch here. Note the shape of that last part before reading a job list yourself — a completed run reports **fourteen** jobs, the fourteenth `skipped`, while a run still in progress lists only the thirteen, because a skipped job appears only once its condition has resolved. So filter rather than counting:

```bash
gh run view <run-id> --json jobs --jq '[.jobs[] | select(.conclusion != "skipped") | .name]'
```

A job added to `ci.yml` later joins that output without anyone editing this paragraph, which is the point of giving the command rather than only the list.

The full matrix, not a subset. The `changes` job skips the Rust jobs for a Renovate PR that touched only `devbox.*` or only the flake, and it reads `github.event.pull_request.user.login` to decide — which a `workflow_dispatch` payload does not carry, so the author check fails, the job exits early with `devbox_only=false` / `flake_only=false`, and every downstream `if:` passes. That is the same fail-safe the `push`-to-`main` runs rely on, and its own comment in `ci.yml` says so.

Five of them are the contexts the `main-protected` ruleset requires: `build`, `build-macos`, `build-windows`, `security`, `e2e-deterministic`. Read from the ruleset on 2026-09-15 and matching `scripts/apply-branch-protection.sh`'s `REQUIRED_CHECKS` default; re-read them with `gh api repos/{owner}/{repo}/rulesets/<id> --jq '.rules[] | select(.type=="required_status_checks") | .parameters.required_status_checks[].context'` rather than trusting this sentence.

## What it will not cancel

Since issue #1088 the concurrency key is `ci-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}` with `cancel-in-progress: ${{ github.event_name == 'pull_request' }}`, so a `workflow_dispatch` run gets a group keyed on its own `github.run_id` and never cancels. Two dispatches on one branch both complete, and a dispatch and a PR run on the same branch are in different groups and ignore each other.

Observed on this branch on 2026-09-15, and the run list makes both halves visible at once. Dispatch `35025264144` ran 21:22:45 → 21:31:33; the pull-request run `35025450527` started at 21:24:40 and was **cancelled** at 21:28:34 by the next push's run `35025714262`, which then ran to success at 21:36:19. So the two `pull_request` runs did cancel each other, exactly as the key intends — while the dispatch, overlapping both of them for nine minutes, was neither cancelled nor cancelling and finished green. (Before #1088 the key was `ci-${{ github.ref }}` with an unconditional `cancel-in-progress: true`, where a second dispatch on one branch *would* have killed the first. Issue #896 was written against that version and its note about self-cancellation no longer applies.)

The cost of that is the other direction: a dispatch you no longer care about keeps a runner busy until it finishes or you cancel it with `gh run cancel <run-id>`.

## It relieves no local gate, because it runs after all of them

A dispatch is **additional, post-commit** coverage. That is not a caveat bolted on — it is forced by the order of events. CLAUDE.md rule 2's `cargo fmt --check` and `cargo clippy --workspace --all-targets --features e2e,e2e-live -- -D warnings` are a **pre-commit** gate, and there is nothing to dispatch until a commit exists, so by the time this page's first command is available those two have already had to pass. Rule 5's `cargo test-fast` stays a per-task obligation and this page does not move it.

So "run CI instead" is never a thing anyone does here, and a task text that implies otherwise is telling a unit to skip a mandated gate. What a dispatch actually buys is the part **no local gate covers at all** — `build-macos`, `build-windows`, `e2e-deterministic`, `nix`, `devbox`, `security`, `desktop-web`, `desktop-browser`, `windows-cross-check` — at a moment of your choosing rather than only when you open the pull request, and without adding a second broad local sweep to a box that is already busy running the mandatory ones.

## What it does not cover, and cannot

- **Lane 2 — anything reaching a real agent.** No test that reaches a real agent runs on a runner, and that is a decision rather than a gap (CLAUDE.md rule 5, [`e2e-lanes.md`](e2e-lanes.md)). `cargo test-e2e-live <filter>` is yours to run whatever CI reports.
- **`.cast` recordings.** CI records none; they are produced locally by running the relevant tests under `DOT_AGENT_DECK_RECORD=1`.
- **Anything you have not committed and pushed.** A runner builds the pushed commit, so a green run attests to that commit and not to your working tree. A local gate cannot make that particular mistake, which is worth remembering when the thing you are about to dispatch is a fix you have only just written.

## When to reach for it

- **The box is loaded**, and the sweep you are about to run is one of the optional ones. The mandatory gates are already local and already paid for; what you can decline is a *second* broad local pass — a local lane-1 `cargo test-e2e`, a `scripts/windows-cross-check.sh`, a release build — on top of them. Several units compiling at once is the condition issue [#863](https://github.com/vfarcic/dot-agent-deck/issues/863) measured to `io full avg300=65.95` — two-thirds of a five-minute window with every runnable task blocked on disk, the CPU idle at `cpu some avg300=0.08`, and `ld` then invoking the OOM killer. A unit that has just been dispatched into a fresh worktree is the worst case: it has no `target/` at all, so its first `cargo clippy --workspace --all-targets --features e2e,e2e-live` is a cold build of the whole graph.
- **A platform you do not have.** On a Linux host there is no local counterpart to `build-macos` at all: `scripts/` holds no Darwin cross-check, and the three test aliases compile for the host and nothing else. `build-macos` is a required context, so a break in it blocks the merge whether or not anything local could have seen it. **Windows is the same**: no local job runs the Windows build, clippy or tests, and `build-windows` does all three (on again since issue #2827; `-f linux_jobs=false -f build_macos=false` dispatches it alone). Between runs, `scripts/windows-cross-check.sh` ([`windows-cross-check.md`](windows-cross-check.md)) type-checks the workspace for `x86_64-pc-windows-msvc` from a Linux host in minutes, but runs `cargo check` rather than linking and runs no test.
- **A final pre-PR sweep.** Opening the PR runs the same matrix anyway, so this buys the answer earlier rather than an extra check — worth it when you would otherwise be waiting on the PR to find out, or when the alternative is running the optional broad sweeps here.

## When not to

**Never as the per-edit gate.** CLAUDE.md rule 2's `cargo fmt --check` plus `cargo clippy --workspace --all-targets --features e2e,e2e-live -- -D warnings` and rule 5's `cargo test-fast` stay local. Warm, that clippy is **9.3–10.4s** (rule 2, measured 2026-08-31 on 16 cores) against a CI round trip whose median is **9.5 minutes** — 40 to 60 times slower, depending on how loaded the box is when you measure the local side (14.3s warm here on 2026-09-15 under load, against rule 2's 9.3–10.4s on a quiet box). Nothing about a remote gate makes an inner loop that slow acceptable, and a unit that dispatches CI after each edit will spend its whole run waiting.

**Never as a substitute for CLAUDE.md rule 2 or rule 5.** It cannot be one, per the section above, and a task text that reads as though it could is worse than saying nothing — it hands a unit a licence to commit without the gate that is supposed to precede the commit.

**The expensive half is compiling, not testing**, so "just run the tests in CI" fixes little. Warm, `cargo test-fast`'s entire wall clock is the 25–30s CLAUDE.md rule 5 measures, because the build in front of the tests is then a no-op; cold, it is minutes, and the tests are still seconds of them. And lane 1 of the e2e tier is already off this box — issue #502 moved it to CI on every PR precisely because N units each running it was self-defeating.

## The numbers

Everything in this table was either measured for issue #896 on 2026-09-15 or is cited to where CLAUDE.md records it. Nothing is carried over from issue #896's own text, which measured a differently loaded box on a different day.

| | value | where it came from |
| --- | --- | --- |
| a `ci.yml` run, median | **9.5 min** | the 37 completed runs among the last 60 listed, 2026-09-15: `gh run list --workflow ci.yml --limit 60 --json conclusion,createdAt,updatedAt` |
| the same: min / p90 / max | 7.3 / 16.4 / 26.7 min | same sample |
| this page's own dispatch | **8.8 min**, green | run `35025264144`, 2026-09-15 |
| CLAUDE.md rule 2's clippy, warm, quiet box | 9.3–10.4 s | CLAUDE.md rule 2, measured 2026-08-31 on 16 cores |
| CLAUDE.md rule 2's clippy, warm, this box under load | **14.3 s** | measured for #896, 2026-09-15, same worktree once warm |
| CLAUDE.md rule 2's clippy, cold, in a fresh dispatch worktree on a loaded box | **2m42s** | measured for #896, 2026-09-15, no `target/` at all, `/proc/pressure/io` at `full avg60=49.23` |
| `cargo test-fast`, same worktree and box, wall | **4m48s** | measured for #896, 2026-09-15, immediately after that clippy run |
| the same run: executing the 3118 tests | **37.1 s** | nextest's own summary line from that run |
| `cargo test-fast`, whole wall clock, warm cache, quiet box | 25–30 s | CLAUDE.md rule 5's own measurements, 2026-08-31 — warm, the build in front of the tests is a no-op |

Three things that table is saying. **The gap between the two `test-fast` rows is the whole argument**: 37.1 seconds of that 4m48s was running tests and the rest was the build in front of them, so a remote gate aimed at "the tests" would relocate about an eighth of the cost (37.1s of 288.3s). **The clippy figure is the cheap gate's cold cost, not the expensive one's** — `clippy` type-checks and never links, while `cargo test-fast` compiles for real and links the test binaries, which is the work [`build-gate.md`](build-gate.md) bounds and the work an OOM kill lands on. And **neither local figure is a true cold worst case**: the `test-fast` run followed the clippy run in the same worktree, so the registry was already unpacked and some artifacts were already there. A unit's genuine first build is worse than 4m48s, not better — which only widens the gap the table is about.

The p90-to-max spread is worth reading before planning around the median: a queued runner or a slow `build-macos` turns a 9-minute answer into a 26-minute one, and nothing in the dispatch tells you which you are getting.

## Where an agent is told this

CLAUDE.md rule 5 points here. A dispatched unit gets the short version from the [`unit-task`](../../.claude/skills/unit-task/SKILL.md) skill, section "The full CI matrix on GitHub's runners", which its task tells it to read: that a dispatch replaces no gate, when to use it, and the two commands. The mechanism, the measurements and the narrower cases live here. Keep that split when you edit either.

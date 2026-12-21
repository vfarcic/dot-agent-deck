---
name: dispatch-base
description: 'Bring the base that every dispatched unit is cut from up to date before the first `dot-agent-deck dispatch` of a batch in this repo, check the base `dispatch` reports afterwards, and check the disk and the memory before every dispatch. Fetches, fast-forwards `main` when there is no local work to move, and otherwise leaves the checkout alone and reports which precondition failed and how far `HEAD` is from `origin/main`. Use whenever you are about to run `dot-agent-deck dispatch` in this repo for any reason: an ad-hoc "start X as a separate line of work" in a dispatcher pane, `/issue-queue`, `/prd-queue`, `/pr-review-queue`, `/code-cleanup`, or any other skill that dispatches. Those skills point here instead of carrying their own copy.'
user-invocable: true
---

# Bring the dispatch base up to date

This is where the base step for **every** dispatch in this repo is defined: an ad-hoc request in a dispatcher pane, `/issue-queue`, `/prd-queue`, `/pr-review-queue`, `/code-cleanup`, or a skill written later. The queues used to carry their own copies of it; issue #1638 moved it here after an ad-hoc dispatch, which had no copy at all, cut three units from the wrong branch. A dispatching skill says *when* in its own flow to run this and where to carry a refusal; *what* the step does is here.

## `HEAD` is the base, and nothing else is

**`dispatch` has no base or branch option.** It resolves the caller's **`HEAD`** to a commit once, then runs `git worktree add <dir> -b agent/dispatch-<name> <that sha>` **in the caller's own working directory** (`resolve_dispatch_base` and `create_dispatch_worktree` in `src/dispatch.rs`, feeding `create_worktree_from` in `src/worktree.rs`), and reports that same sha in its `cut from <branch> at <sha>` reply. So whatever the dispatcher checkout has checked out at dispatch time is the base every unit inherits, and no flag overrides it.

**Updating the local `main` ref while another branch is checked out changes nothing for a unit.** `git fetch origin main:main` and `git branch -f main origin/main` move a ref that `dispatch` never reads. Only what `HEAD` points at counts.

**A unit cannot discover a wrong base about itself.** It sees a valid checkout, finds the code its task names missing, and reasonably concludes that the *task* is stale rather than its base. The two dispatches that cut units from a feature branch and from a stale `main` are recorded in [`docs/develop/dispatcher-mode.md`](../../../docs/develop/dispatcher-mode.md#incidents-behind-the-dispatch-skills-rules).

## When to run it

**Once before the first dispatch of a batch, never between two.** A batch is every unit dispatched for one request: one ad-hoc ask, or one queue run. Updating mid-batch splits it across two bases, and the units already started keep the old one. A later, separate request is a new batch and runs this again.

A dispatching skill may say otherwise for its own flow. `/issue-queue` re-runs it before every dispatch when its non-feature units merge their own PRs, because there the loop itself moves `main` between dispatches; that exception, and why, is in its step 0.

**An ad-hoc task and its report follow `/issue-queue` on problems the unit finds**: the task never tells the unit to file a follow-up (its step 8), and `merge-pr`'s check runs before you offer the PR for a merge (its step 9).

**An ad-hoc run of dispatches ends the way the queue runs do.** Once every unit of the request has finished (its PR merged, closed or waiting for a person, or the unit stopped without one), follow [`code-cleanup`](../code-cleanup/SKILL.md)'s "At the end of a dispatch run": it dispatches the cleanup modes that are due, starting with a second pass of this skill, since the run's merges have moved `origin/main`. The runner can skip it; that section says when.

## Step 1 — Fetch, then read the state

```bash
git fetch origin --quiet
git rev-parse --abbrev-ref HEAD                        # the branch every unit is cut from
git status --porcelain --untracked-files=no            # ANY output means tracked changes
git rev-list --left-right --count HEAD...origin/main   # "0  6" is 0 ahead, 6 behind
```

A skill that fetched in an earlier step of its own does not need to fetch again, as long as nothing has run in between that could have moved `origin/main`.

## Step 2 — Fast-forward when there is no local work to move

**When `HEAD` is `main`, that status output is empty, and the ahead count is `0`, fast-forward it and say you did.** No prompt and no question: an up-to-date base is the default here, and the user is told what happened rather than asked to authorise it. Print the sha before moving, so the report can say where the base was, and again after, since that is the base the units inherit.

```bash
git rev-parse --short HEAD                             # the sha before moving
git merge --ff-only origin/main
git rev-parse --short HEAD                             # the sha after: the units' base
```

When step 3 declines to move, the base is `HEAD` as step 1 left it: record `git rev-parse --short HEAD` then, with the distance step 1 read.

**Why this is safe.** The hazard behind the older rule, which surfaced staleness and asked every time (until issue #760), was that *the user may have local work, and a dispatching agent has no business moving their branch*. That hazard is kept: it is what the three preconditions test for. Together they say **there is no local work here to move**: no uncommitted tracked change, no commit that is not already on the remote, and the branch is the one the remote's is. A fast-forward under them rewrites nothing, discards nothing, creates no merge commit, and is undone exactly by `git reset --hard <the sha you printed before moving>`.

**`git merge --ff-only origin/main`, never `git pull`.** The fetch already put the ref in the repository, so the merge is purely local: no second network round trip, and nothing for a `pull.rebase` setting to reinterpret into a rebase of the user's branch. It is also the second of two independent guards: the preconditions decide and `--ff-only` enforces, so if the two ever disagree the merge fails instead of writing a merge commit onto `main`.

## Step 3 — Otherwise, leave the checkout alone and report

**When the base cannot be brought up to date, do not touch the checkout.** Three of the four cases below are precondition failures and the fourth is the merge itself refusing. Say which one it was, with the distance from `origin/main`, in these terms:

- **Tracked changes present**: name the files. They are invisible to the units either way: a unit's copy is made from the last commit ([`docs/dispatcher-mode.md`](../../../docs/dispatcher-mode.md)), so uncommitted work never reaches one. Committing or stashing is the user's to do, not yours. **Untracked files are deliberately not a blocker**, which is why `--untracked-files=no` is in step 1: a fast-forward that would clobber one fails cleanly by itself, and counting them would refuse on nearly every real checkout.
- **`HEAD` is not `main`**: every unit is cut from *that* branch and carries its unmerged work into every PR the batch produces. Name the branch and its distance from `origin/main`. This is the sharpest of the four, because nothing about it looks wrong: a feature branch dispatches exactly as smoothly as `main` does. It is how three units were once cut from a feature branch ([the incident](../../../docs/develop/dispatcher-mode.md#incidents-behind-the-dispatch-skills-rules)).
- **`HEAD` is ahead of `origin/main`**: there is nothing to fast-forward *to*, and the commits that put it ahead are inherited by every unit's branch and turn up in every unit's PR. Report the count; pushing or moving is the user's call.
- **The merge command itself fails although every precondition passed**: a fast-forward that would clobber a file `origin/main` newly tracks is the concrete case. Report the git error and do not dispatch. **Decide on the exit status, never on the output**: git writes `Updating <old>..<new>` to stdout and the refusal to stderr, so captured output of a refusal can end in that line, *after* `Aborting`, reading exactly like a successful fast-forward. `--ff-only` never partially applies, so the checkout is unchanged and there is nothing to undo.

`git log --oneline HEAD..origin/main` names the commits behind the count, which makes a refusal something the user can act on rather than a number.

**The next move is the user's, and there are three legitimate ones:** dispatch anyway onto the older base, clear the blocker and dispatch after it, or defer the batch. Take their answer rather than picking one, and never clear the blocker on their behalf: committing, stashing or switching branch is the local work this step refuses to touch. If they clear it, run step 1 again before dispatching. Ad hoc, put the refusal to them before the first dispatch. A queue skill says where it carries the refusal instead, usually to the moment it asks how many units to dispatch, because its selection works from `origin/main` and does not depend on the checkout.

## Step 4 — After dispatch, read the base `dispatch` reports

`dispatch`'s success line ends with the base it cut the worktree from (`resolve_dispatch_base` in `src/dispatch.rs`):

```text
dispatch: spawned isolated agent for '<name>' in <dir> on branch <branch>, cut from main at c701932
```

**Read that clause on every dispatch, and compare its sha with `origin/main`:**

```bash
git rev-list --left-right --count <sha>...origin/main  # "0  0" is origin/main itself
```

**Treat any of these as a finding to report, not as noise:**

- a branch other than `main`, or `detached HEAD at <sha>`;
- a sha that is not `origin/main`, unless the user chose to dispatch onto an older base after a step 3 refusal, in which case report the distance they chose;
- **no clause at all**: that is an older build, or a probe of `HEAD` that failed, in which case `dispatch` cut the worktree from `HEAD` without naming it. It is never a base that is fine. Fall back to the branch's own record below, and say the clause was missing.

**When the clause is missing, read the commit the unit's branch was created at from its first reflog entry**, which later commits in the unit do not change. Take the branch from the success line's `on branch <branch>` clause, or, on a build whose line has none, from the worktree the line names, never from the name you passed: `dispatch` sanitizes the name before it builds the branch, so `fix auth` becomes `agent/dispatch-fix-auth`. Read it right after the dispatch, before the unit has had time to switch branch:

```bash
branch=$(git -C "<dir>" rev-parse --abbrev-ref HEAD)            # <dir> from the success line, quoted
git reflog show --format='%h %gs' "$branch" | tail -1          # "<sha> branch: Created from <...>"
```

**Use that sha only when the subject starts `branch: Created from`.** It reads `Created from HEAD` when `dispatch` cut the worktree with no start-point, which is what a missing clause means, and `Created from <full sha>` when it passed the sha it reported. An empty result or any other subject means the reflog cannot answer, because it is disabled, expired or was rewritten. Then say the base could not be verified, and do not report a sha.

On a build older than the fix for issue #1643, the clause was a probe of `HEAD` read just before a `git worktree add` that read `HEAD` again, so the two could differ if `HEAD` moved in between; the reflog sha is the base there. A current build cuts the worktree from the sha it reports, so the clause is the base.

Catching it here costs one stopped unit, before the unit has spent any time working from the wrong tree.

## Before each dispatch, check the disk

**This step runs before every dispatch, not once per batch** like the base step above (#2114, Q7). Every unit builds its own multi-GB `target/` tree, so a dispatching skill or an ad-hoc dispatch runs it each time; `/issue-queue`, `/prd-queue`, `/pr-review-queue` and `/code-cleanup` point here.

**Keep the review reports first.** `/verify-pr` writes its report to `target/verify-pr/pr-<n>-report.md` inside the unit's worktree, the tree this sweep and a worktree removal both delete. Copy every such report out of the trees before either, into this checkout's gitignored `.dot-agent-deck/verify-pr/`:

```bash
mkdir -p .dot-agent-deck/verify-pr
git worktree list --porcelain | sed -n 's/^worktree //p' | while read -r w; do
  for f in "$w"/target/verify-pr/*.md; do
    [ -e "$f" ] || continue   # no report in this tree
    cp "$f" ".dot-agent-deck/verify-pr/$(basename "$w")-$(basename "$f")"
  done
done
```

Each copy is named after its worktree and overwritten on every run, so a re-verified PR's newer report replaces the older one, and a failed copy prints its error rather than passing silently.

**Sweep idle build trees: `cargo xtask clean-targets --apply --min-idle 120 --min-size 60`** (issue #2107), from the checkout you dispatch from. It deletes the `target/` of any worktree of this repository that is at least 60 GiB and that nothing has written to for two hours, and keeps any tree a process holds or a build is running in; the worktree, its branch and its uncommitted work are untouched, so it needs no confirmation. Say in your progress what it deleted. It runs whether or not the disk is short, because a tree grows without bound otherwise: one reached 319 GB on the box while no filesystem was near full. [`docs/develop/target-cleanup.md`](../../../docs/develop/target-cleanup.md) has its checks and why these thresholds.

**A finished unit's worktree is NOT reclaimed automatically — check `df -h /` before each dispatch, and ACT on what it says.** Measured 2026-09-19 on a 914G disk: a 13-unit loop at parallelism 3 reached **46G free (95%)** with **292G held by five finished units' `target/` trees**, while only three units were actually running.

**The threshold is one unit's worth of headroom, and on this repo that is ~90G** — the largest `target/` observed in that loop was 108G and the median around 70G. So:

- **Below ~100G free: do not dispatch.** Reclaim first, starting with `cargo xtask clean-targets --apply`, which deletes every idle tree whatever its size (default `--min-idle` 30 minutes), then `df -h /` again; it needs no confirmation for the same reason as the sweep above. Starting a build into that is what produces CLAUDE.md rule 14's misleading `linking with 'cc' failed` or `SIGKILL` on `rustc`, and the unit blames its own issue rather than the disk.
- **If that is not enough, reclaim by removing FINISHED units' worktrees**, which is safe and reversible: `git worktree remove` keeps the branch, so an open PR is untouched. Verify first, per worktree, that `git rev-list --count origin/<branch>..<branch>` is `0` and `git status --porcelain` is empty, untracked files included — then nothing exists locally that is not already pushed. `git worktree remove` also deletes ignored files, so check that nothing ignored outside `target/` is still needed (`git status --porcelain --ignored`, a unit's `.dot-agent-deck/` notes above all), and that a review unit's report has been read (it is in `.dot-agent-deck/verify-pr/` after the copy above).
- **It is the runner's call.** Removing a worktree is a deletion on their box; show them the list with sizes and the verification above, and ask. If they decline, **pause the dispatching rather than dispatching into the pressure**, and say that is what you are doing.
- `cargo xtask clean-e2e-tmp --apply` reclaims e2e temp roots too, but that is typically single-digit GB and will not by itself clear a unit's worth.

## Before each dispatch, check the memory

**This also runs before every dispatch**, beside the disk check above (issue #2665). Every unit builds, and builds are where the memory goes: on 2026-12-05 the dispatcher started a sixth building unit with about 10 GB available on a 27 GiB box, the kernel OOM-killed one `rustc` at 6 GB resident, and the daemon's systemd unit, which then lacked `OOMPolicy=continue`, stopped every agent on the machine with it. `daemon install` now writes that line, so the next OOM kill should take only the build it hits; this check is what keeps builds from reaching one.

**Read what is available and what there is:**

```bash
if [ -r /proc/meminfo ]; then                      # Linux
  avail_kib=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)
  total_kib=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
else                                               # macOS
  page=$(sysctl -n hw.pagesize)
  avail_kib=$(vm_stat | awk -v p="$page" '/^Pages (free|inactive|speculative):/ {gsub(/\./, "", $NF); n += $NF} END {print int(n * p / 1024)}')
  total_kib=$(( $(sysctl -n hw.memsize) / 1024 ))
fi
echo "available $(( avail_kib / 1048576 )) GiB of $(( total_kib / 1048576 )) GiB"
```

`MemAvailable` is the kernel's own estimate of what can be allocated without swapping; swap is deliberately not counted, because a build that runs into swap is the slow road to the same OOM kill. On macOS there is no such field, and free plus inactive plus speculative pages is the usual stand-in; that arm has not been run on a Mac yet, so if `memory_pressure` there reports a low free percentage while this reads high, trust `memory_pressure` and say so.

**The budget is 7 GiB per building unit**, and both rules below come from it:

- **Below 7 GiB available: do not dispatch.** That is one unit's peak: the incident's largest single `rustc` was 6 GB resident (`anon-rss:6175616kB`), and the unit's whole cgroup peaked at 25.3 GB of memory plus 15.4 GB of swap across six building units, 6.8 GB a unit. A unit started into less than that is the next OOM kill.
- **No more building units than `MemTotal / 7 GiB`, rounded down.** A reading at dispatch time sees what the running units hold *now*, not their peak, and units started together peak together (each one's first gate is a cold build of the whole graph). That is how 10 GB available let the sixth unit in. On the 27 GiB box that is **3**. Count every unit still running, dispatched by you or by another dispatcher on the same box when you know of it, and each building agent of a team unit, not one per team.
- **Holding is the default; dispatching anyway is the runner's call.** Say in your progress which rule held the dispatch and the numbers it read, then wait for a unit to finish and read again. A runner who wants more parallelism than the cap can say so.

**The compile gate can relax the count rule, and only the count rule** (issue #2669). The count exists because N building units meant N concurrent compiles of the main crate, the 4-6 GB `rustc` processes of the incident. `scripts/rustc-gate.sh` limits those machine-wide to `DAD_RUSTC_JOBS` (default 2), so past that number extra units wait for a slot, printing `rustc-gate: waiting for a build slot`, instead of stacking. ([`docs/develop/build-gate.md`](../../../docs/develop/build-gate.md#how-it-relates-to-the-dispatch-side-memory-cap) has the mechanism; the link gate on the same page bounds linkers, not compiles.)

**Keep the count rule unless both of these hold**, and when you cannot establish either, keep it:

- **Every running unit's worktree carries the gate.** `grep -L rustc-gate <worktree>/.cargo/config.toml` across the running units' worktrees prints the ones that do not. A unit cut before the change carries it once it merges `main`, from its next cargo command on.
- **Nothing in the units' environment switches it off.** Units inherit the daemon's environment, so read it: `tr '\0' '\n' < /proc/"$(systemctl --user show -p MainPID --value dot-agent-deck)"/environ | grep -E '^(RUSTC_WRAPPER|DAD_RUSTC_JOBS|CI)='` (the PID is that of the daemon `daemon install` set up as a service). A `RUSTC_WRAPPER` replaces the gate, `DAD_RUSTC_JOBS=0` or `off` disables it, and a `CI` that is not `false` or `0` disables it while the count is unset. Any of them means the count rule stays.

**When both hold, the count gives way to a headroom check**, because a unit's dependency compiles, its links beyond the link gate's pool and its agent are not gated, and units started together still peak together:

- **Start one unit at a time**, and the next only when the previous one's first build has reached the main crate (its `rustc` for `dot_agent_deck` is compiling or waiting for a slot).
- **Reserve the compile slots that are not in use yet.** Count the main-crate compiles running now (`ps -eo comm=,args= | awk '($1=="rustc" || $1=="clippy-driver") && / --crate-name dot_agent_deck /' | wc -l`: under `cargo clippy` a gated compile runs as `clippy-driver`; on a box where some worktrees predate the gate this also counts their ungated compiles, which is the point), and dispatch only when `MemAvailable` is at least 7 GiB plus 6 GiB for each slot of `DAD_RUSTC_JOBS` not running a compile. On the 27 GiB box at the default of 2 that is 19 GiB with no compile running, 13 GiB with one and 7 GiB with both slots busy: a reading taken while a slot is free does not yet include the compile that may take it.
- **The 7 GiB floor stays** under every rule above.

## Report the base as a distance from `origin/main`

Wherever the dispatching skill or the ad-hoc reply says where the work went, give the base as the sha plus `0 behind` (after step 2 fast-forwarded it, or when it was already current) or `N behind` (when step 3 declined to move it), measured at the moment of dispatch. Quote `dispatch`'s own `cut from … at <sha>` clause rather than recomputing it. Report it when the base was current too: nothing else tells a base that was checked from one nobody looked at, and "cut from `main`" reads identically whether `main` is level with the remote or six commits behind it.

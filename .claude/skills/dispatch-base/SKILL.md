---
name: dispatch-base
description: 'Bring the base that every dispatched unit is cut from up to date before the first `dot-agent-deck dispatch` of a batch in this repo, check the base `dispatch` reports afterwards, and check the disk and the memory before every dispatch. Fast-forwards `main` when there is no local work to move; otherwise leaves the checkout alone and reports why. Use whenever you are about to run `dot-agent-deck dispatch` in this repo for any reason, ad hoc ("start X as a separate line of work") or from a queue skill.'
user-invocable: true
---

# Bring the dispatch base up to date

This is the one definition of the base, disk and memory checks for every dispatch in this repo. A dispatching skill says when in its own flow to run it.

## `HEAD` is the base, and nothing else is

**`dispatch` has no base option.** It cuts the unit's worktree from the commit your checkout's `HEAD` points at. Moving the local `main` ref while another branch is checked out (`git fetch origin main:main`, `git branch -f main origin/main`) changes nothing for a unit. A unit cannot tell that its base is wrong: it finds the code its task names missing and concludes that the task is stale ([two dispatches that did this](../../../docs/develop/dispatcher-mode.md#incidents-behind-the-dispatch-skills-rules)).

## When to run it

**Once before the first dispatch of a batch, never between two.** A batch is every unit dispatched for one request. A later request is a new batch. The exception is `/issue-queue` when its units merge their own pull requests: it runs this before every dispatch, because the loop itself moves `main`.

**For an ad-hoc dispatch**, three things the queues do apply too:

- write the task by [`unit-task`](../unit-task/SKILL.md#writing-the-task);
- run [`merge-pr`](../merge-pr/SKILL.md#the-issues-filed-from-this-work)'s check of the issues filed from the work before you offer the pull request for a merge;
- once every unit of the request has finished, follow [`code-cleanup`](../code-cleanup/SKILL.md)'s "At the end of a dispatch run".

## Step 1 — Fetch, then read the state

```bash
git fetch origin --quiet
git rev-parse --abbrev-ref HEAD                        # the branch every unit is cut from
git status --porcelain --untracked-files=no            # ANY output means tracked changes
git rev-list --left-right --count HEAD...origin/main   # "0  6" is 0 ahead, 6 behind
```

## Step 2 — Fast-forward when there is no local work to move

**When `HEAD` is `main`, the status output is empty and the ahead count is `0`, fast-forward and say you did.** Do not ask. Print the sha before and after:

```bash
git rev-parse --short HEAD                             # before
git merge --ff-only origin/main                        # never `git pull`, which a config can turn into a rebase
git rev-parse --short HEAD                             # after: the units' base
```

`git reset --hard <the sha before>` undoes it exactly.

## Step 3 — Otherwise, leave the checkout alone and report

Do not touch the checkout. Name which case it is, with the distance from `origin/main` (`git log --oneline HEAD..origin/main` lists the commits behind):

- **Tracked changes:** name the files. Units get the last commit, so uncommitted work never reaches them. Untracked files do not block.
- **`HEAD` is not `main`:** name the branch. Every unit would carry its unmerged work into its pull request, and nothing about the dispatch would look wrong.
- **`HEAD` is ahead of `origin/main`:** give the count. Those commits would turn up in every unit's pull request.
- **The merge command failed anyway**, for example because it would overwrite an untracked file: report the git error. Decide on the exit status, because the output of a refusal can end in a line that reads like success. The checkout is unchanged.

**The user chooses:** dispatch onto the older base, clear the blocker first, or defer the batch. Never commit, stash or switch branch for them. If they clear it, run step 1 again. Ad hoc, ask before the first dispatch; a queue skill says where it asks.

## Step 4 — After dispatch, read the base `dispatch` reports

```text
dispatch: spawned isolated agent for '<name>' in <dir> on branch <branch>, cut from main at c701932
```

**Read that clause on every dispatch** and compare it: `git rev-list --left-right --count <sha>...origin/main`, where `0  0` is `origin/main` itself. Report each of these, because catching a wrong base here costs one stopped unit:

- a branch other than `main`, or `detached HEAD at <sha>`;
- a sha that is not `origin/main`, unless the user chose an older base in step 3, in which case report the distance;
- **no clause at all**, which means an older build or a failed probe, and never a base that is fine. Read the first reflog entry of the branch the reply names. Only when the reply names none, read the branch from the worktree, right away, before the unit can switch it:

  ```bash
  branch='<branch from the reply>'
  # no `on branch` in the reply: branch=$(git -C '<dir from the reply>' rev-parse --abbrev-ref HEAD)
  git reflog show --format='%h %gs' "$branch" | tail -1    # "<sha> branch: Created from <...>"
  ```

  Use that sha only when the subject starts `branch: Created from`. Otherwise say the base could not be verified and give no sha.

## Before each dispatch, check the disk

**This runs before every dispatch, not once per batch**: each unit builds its own multi-GB `target/`.

**1. Copy the review reports out of the trees first**, because the sweep and a worktree removal delete them:

```bash
mkdir -p .dot-agent-deck/verify-pr
git worktree list --porcelain | sed -n 's/^worktree //p' | while read -r w; do
  for f in "$w"/target/verify-pr/*.md; do
    [ -e "$f" ] || continue   # no report in this tree
    cp "$f" ".dot-agent-deck/verify-pr/$(basename "$w")-$(basename "$f")"
  done
done
```

**2. Sweep idle build trees**, whether or not the disk is short: `cargo xtask clean-targets --apply --min-idle 120 --min-size 60`. It deletes only `target/` directories of at least 60 GiB that nothing holds and nothing has written to for two hours, so it needs no confirmation. Say what it deleted ([its checks](../../../docs/develop/target-cleanup.md)).

**3. Read `df -h /`. Below ~100G free, do not dispatch**: a build that runs out of disk fails with a misleading `linking with 'cc' failed`, or a `SIGKILL` on `rustc`, and the unit blames its own change. Reclaim in this order, reading `df -h /` again after each:

1. `cargo xtask clean-targets --apply` deletes every idle tree of any size, without confirmation.
2. **Finished units' worktrees, only with the runner's agreement.** Show them the list with sizes. `git worktree remove` keeps the branch, so first check for each that `git rev-list --count origin/<branch>..<branch>` is `0`, that `git status --porcelain` is empty, that nothing ignored outside `target/` is still needed (`git status --porcelain --ignored`, its `.dot-agent-deck/` above all), and that a review unit's report has been read.
3. If they decline, **pause dispatching** and say so.

`cargo xtask clean-e2e-tmp --apply` frees a few GB more, which is rarely enough by itself.

## Before each dispatch, check the memory

**This also runs before every dispatch.**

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

The macOS arm has not been run on a Mac: if `memory_pressure` disagrees with it, trust `memory_pressure` and say so. Do not count swap.

**The budget is 7 GiB per building unit** ([where the number comes from](../../../docs/develop/dispatcher-mode.md#the-memory-budget-for-building-units)):

- **Below 7 GiB available, do not dispatch.** This floor holds under every rule below.
- **Run no more building units than `MemTotal / 7 GiB`, rounded down** (3 on a 27 GiB box). A reading shows what units hold now and not their peak, and units started together peak together. Count every running unit, another dispatcher's included when you know of it, and each building agent of a team.

Hold the dispatch by default: say which rule held it and the numbers, wait for a unit to finish and read again. The runner can decide to dispatch anyway.

**The compile gate can replace the count rule**, because `scripts/rustc-gate.sh` limits compiles of the main crate across the machine to `DAD_RUSTC_JOBS` (default 2). Both of these must hold; if you cannot establish one, keep the count rule:

- **Every running unit's worktree has the gate:** `grep -L rustc-gate <worktree>/.cargo/config.toml`, over all of them, prints nothing.
- **Nothing in the daemon's environment, which units inherit, turns it off:** `tr '\0' '\n' < /proc/"$(systemctl --user show -p MainPID --value dot-agent-deck)"/environ | grep -E '^(RUSTC_WRAPPER|DAD_RUSTC_JOBS|CI)='`. It is off with any `RUSTC_WRAPPER`, with `DAD_RUSTC_JOBS` at `0` or `off`, and with a `CI` other than `false` or `0` while the count is unset.

Then, instead of the count:

- **Start one unit at a time**, and the next only when the previous one's first build is compiling the main crate or waiting for a slot.
- **Dispatch only with 7 GiB available plus 6 GiB for each compile slot not in use** (at the default of 2 slots: 19 GiB with none busy, 13 with one, 7 with both). Count the busy ones with `ps -eo comm=,args= | awk '($1=="rustc" || $1=="clippy-driver") && / --crate-name dot_agent_deck /' | wc -l`.

## Report the base as a distance from `origin/main`

Wherever you say where the work went, give the base as `dispatch`'s own `cut from … at <sha>` clause plus `0 behind` or `N behind`, measured at the moment of dispatch. Say it when the base was current too: "cut from `main`" reads the same when `main` is six commits behind.

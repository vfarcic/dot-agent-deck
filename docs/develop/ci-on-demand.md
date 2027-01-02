# Running the CI matrix on demand

Read this page to run `ci.yml` on GitHub's runners for a pushed branch, to find the run a dispatch started, or to learn where the macOS and Windows jobs run. The sections from "Why `build-macos` is one job" on are for whoever changes that job.

**A dispatch replaces no local gate.** It runs a commit you have pushed, and CLAUDE.md rule 2's gates come before that commit. It covers no uncommitted change, no real-agent test ([`e2e-lanes.md`](e2e-lanes.md#why-lane-2-is-not-in-ci)) and no recording. Do not use it as a check after each edit: a warm local clippy takes seconds and a run takes tens of minutes.

## Which sweep to run (issue #2090)

Opening the pull request runs the Linux jobs, `build-windows`, `page-view-windows` and `desktop-web-windows` by itself, so a full sweep pays for those twice. Sweep only what you are missing:

| your situation | command |
| --- | --- |
| you need `build-macos` before the merge | `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_windows=false` |
| you need the Windows jobs, e.g. for a Windows-only failure or a change to the Windows release build or the desktop app's Windows installer | `gh workflow run ci.yml --ref <branch> -f linux_jobs=false -f build_macos=false` |
| you want the Linux and Windows jobs before the pull request, and your gates ran `cargo test-fast` on macOS | `gh workflow run ci.yml --ref <branch> -f build_macos=false` |
| you want everything before the pull request | `gh workflow run ci.yml --ref <branch>` |

Not sweeping is an option too. A sweep gives the answer earlier. The jobs it adds to those of a pull request are `build-macos`, which `main` runs after the merge, and `build-windows-release` and `build-windows-desktop`, which only a dispatch runs. `cross-version` runs on each dispatch that keeps the Linux jobs; on a pull request it runs only when the change feeds the binary.

It is worth it when the change is likely to behave differently on macOS or Windows, or when the box is loaded and you would otherwise start a second broad local pass.

**When may you drop `build-macos`?** Only when you are on a Mac and `cargo xtask affected-checks --run` selected `cargo test-fast` there, which it does not for a change that is only mapped text. Keep it when the change touches the `build-macos` job or something its steps use, or code inside a `not(feature = "e2e")` arm in `src/`, which the gate's clippy does not lint and that job's clippy does.

### The inputs

All three default to `true`, so a dispatch without `-f` runs every job.

| input set to `false` | skips |
| --- | --- |
| `build_macos` | `build-macos`, the only macOS job |
| `build_windows` | the five Windows jobs: `build-windows`, `page-view-windows`, `desktop-web-windows`, `build-windows-release` and `build-windows-desktop`. `windows-cross-check` is a Linux job |
| `linux_jobs` | every Linux job except `changes`, so `cross-version` and `windows-cross-check` too |

## Dispatching and reading a run

```bash
git push -u origin <branch>
gh workflow run ci.yml --ref <branch> …      # a line from the table; prints the new run's URL
gh run watch <run-id>
gh run view <run-id> --log-failed            # only what broke
gh run view <run-id> --json jobs --jq '[.jobs[] | select(.conclusion != "skipped") | .name]'   # what it ran
```

- **It never cancels another run, and nothing supersedes it.** Each dispatch has its own concurrency group, so a new push does not stop it. Stop one you no longer need with `gh run cancel <run-id>`.
- **Plan for 20 to 50 minutes.** On 2026-12-27 the last 40 green pull-request runs took 29 minutes at the median and 51 at the 90th percentile, and the last 25 green runs on `main`, which add `build-macos`, 40 at the median and up to 75. Those times run from creation to the last update, so queues and reruns are in them.
- **Required checks:** `build`, `build-macos`, `build-windows`, `security` and `e2e-deterministic`. Read the current list with `gh api repos/{owner}/{repo}/rules/branches/main --jq '.[] | select(.type=="required_status_checks") | .parameters.required_status_checks[].context'`.

### Finding the run a dispatch started

**Take the run id from the URL that `gh workflow run` prints, not from a listing.** The id is the URL's last path segment. `gh run list --branch <branch> --limit 1` is wrong twice over: for the first seconds the dispatch is not listed, so you get the previous run, and on a branch with an open pull request the newest run is usually the pull request's, on another commit.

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

## Where the macOS and Windows jobs run

### Where `build-macos` runs

**On `main` and on a dispatch, not on pull requests.** On pull requests it was the slowest required check, for a 3% rate of macOS-only failures. A macOS-only defect therefore surfaces on `main`: whoever merged watches that run and owns a red ([`merge-pr`](../../.claude/skills/merge-pr/SKILL.md)), `main-red-backstop.yml` messages the maintainer when `main` has been red for an hour and no agent owns it, and `tag-release.yml` refuses to release a `main` whose run is not green. A Linux host has no local counterpart to this job.

**A red can also mean that GitHub never gave a job a runner** ("The job was not acquired by Runner of type hosted even after multiple attempts"). GitHub shows the job as cancelled and the run as failed. `rerun-unacquired.yml` reruns a `main` or dispatched CI run once, and a release run up to three times, when that was the only cause; `scripts/ci-unacquired-runners.sh` decides. Any other red stays for a person.

### Where `build-windows` runs

On pull requests, on `main` and on a dispatch, for x86_64. It builds, lints and tests the whole workspace, the desktop crate included. `desktop-web-windows` runs beside it on the same events, with the desktop app's frontend tests and build; it needs no Rust. From a Linux host, [`windows-cross-check.md`](windows-cross-check.md) type-checks the workspace for Windows in minutes, but links nothing and runs no test.

### Where `page-view-windows` runs

On the same events as `build-windows`. It runs the [page view's tests](agent-page.md#the-tests) on WebView2 and does not block: a test that fails there leaves the job green, so read its log after a change to `desktop/agent-page`. The job is red when its setup fails, when the tests cannot be fetched or compiled, or when none of them ran. That does not block a pull request either, but on `main` it turns the run red.

### Where `build-windows-release` runs

**On a dispatch only.** It makes the release build of the Windows binaries through `.github/actions/windows-release-build`, and it is the one job that builds ARM64 Windows. No release publishes those binaries yet ([Native Windows](windows.md)), so on `main` a failure would hold back the Linux and macOS release for a file nobody can download. The cost is that a dependency that stops building there is found at the next dispatch. So dispatch it before you merge a change to that action or to a dependency with native code, and before a person goes through the Windows desktop checklist. When a release gets its Windows legs, the job goes back on pushes to `main`.

**It keeps each `.exe` for 7 days**, so a person can try a branch without a Rust toolchain: `gh run download <run-id> -n dot-agent-deck-x86_64-pc-windows-msvc-attempt-<n>` (or `aarch64`), where `<n>` is the run attempt that built it: 1, or higher if the job was rerun. It is unsigned, and `--version` prints `0.0.0-windows-release-check.<run-id>`.

### Where `build-windows-desktop` runs

**On a dispatch only**, for the reasons `build-windows-release` has: it makes release builds of two programs, and no release publishes the result yet. Dispatch it before you merge a change to `.github/actions/windows-desktop-build`, to `desktop/src-tauri/tauri.windows.conf.json`, to the installer's hooks in `desktop/src-tauri/windows/`, to the updater's Windows part (`run_installer` in `src/self_upgrade/execute.rs`), or to the Tauri version. It builds the installer, then installs it, starts a daemon through the installed app, installs over the running copy and uninstalls it. Then it builds an older version and has it update itself to the first one ([what it checks](desktop-gui-packaging.md#what-ci-checks)). The job takes 30 to 45 minutes, 10 to 15 of them for the second build and about one for the update checks.

**It keeps the installer for 7 days**, also when those checks fail: `gh run download <run-id> -n ci-windows-desktop-installer-attempt-<n>`, where `<n>` is the run attempt. It is unsigned, and the app reports `0.0.0-windows-desktop-check.<run-id>`. A second artifact, `ci-windows-desktop-update-test-attempt-<n>`, holds what [trying an update by hand](desktop-gui-packaging.md#trying-an-update-by-hand) needs.

## Why `build-macos` is one job

Issue #2848 joined a clippy job and two test partitions into one job, because macOS runners are scarce and the compile is the cost. Read this before you split it again.

- **What it bought:** one runner per run instead of three, and about 37 runner-minutes instead of 56. With three jobs, 7 of 38 `main` runs had a job that never got a runner. The price is a job about 11 minutes longer than a partition was. If queues become short and `main`'s wall time matters more, splitting the tests is the lever, at the price of a second compile.
- **One `rustc` sets the compile's length:** the main crate's unit-test build, close to single-threaded and peaking at 8.4 GB on a runner with 7 GB. A warmer dependency cache does not shorten it, and [`sccache`](build-gate.md#sccache) does not cache a test binary's compile.
- **No compiler setting tried so far shortens it** (issue #3076, run 52537087502, one machine). After a touch of `src/lib.rs`, the same unchanged build took 246, 350 and 396 s, which is the machine's own noise. 64 and 256 codegen units took 249 and 257 s, 4 took 359 s, 1 took 488 s, returning freed memory at once 289 s, and turning Spotlight off 396 s. In the fastest of the unchanged builds, that `rustc` spent 97 of its 187 s on code generation and 67 s on type and borrow checking, so what is left to try is a smaller crate.
- **Debug info is off** (`CARGO_PROFILE_DEV_DEBUG=0`) because that took this compile from 513–633 s to 369–382 s. A `RUST_BACKTRACE=1` backtrace then has no `file:line`; a panic's own location stays.
- **A shared nextest archive, as lane 1 uses on Linux, was rejected:** the shards could ask for runners only after the build job, so the run would queue twice and need three runners again.
- **Compare settings inside one job only.** `macos-latest` gives two kinds of machine: the same test build took about 4 minutes on one and 14.5 to 27 on the other, and the log does not say which you got.

### The `__eh_frame` note on the unit-test binary

Apple's linker prints `__eh_frame section too large (max 16MB) to encode dwarf unwind offsets in compact unwind table` for a binary whose `__eh_frame` passes 16 MB (issue #2847). On 2026-12-15 that was one binary, the main crate's unit tests at 21.8 MB. The next largest was the desktop crate's unit tests at 11.7 MB, and the released binary had 3.2 MB.

**It is accepted for that binary only**, by a `cfg_attr` at the top of `src/lib.rs`, so any other binary that reaches the limit still prints the note. The cost is slower unwinding in tests that panic, at most about 0.1 s each. Using 256 codegen units, with or without debug info, did not shrink the section. Splitting the main crate would.

## Why `build-macos` runs six tests at once

Issue #3076 raised `--test-threads` from nextest's one per core, which is three there, to six. Most tests of this tier wait on timers and PTYs: at three, a run of about 890 seconds used about 950 seconds of CPU out of the 2,700 the machine had.

- **What each count took,** on one runner with one build (run 52512849315): 893 and 872 s at three, 695 s at four, 566 and 593 s at six, 445 s at nine. Six more runs at six, with the weights below, took 520 to 574 s with no failure and no retry (run 52537087502).
- **Why not nine:** the tests that compute instead of waiting slow down with every added slot, and each has a 180 s limit. A slower runner would then turn a green run red, and a red here blocks a release.
- **The recorded-replay binaries count as two slots** on macOS (the last override in `.config/nextest.toml`), because they compute for their whole run. A new test that does the same belongs in that filter.
- **A test that fails only here may be one that needs a quiet machine.** Fix its timing, as for any flaky test; do not lower the count for it.

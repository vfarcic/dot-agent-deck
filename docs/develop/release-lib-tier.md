# The release-profile lib tier

Issue #2134. Until this tier, CI built no test in the release profile: its test jobs build the dev profile, where `debug_assertions` is on. A shipped deck is a release build, with `debug_assertions` off, overflow checks off and the optimizer on, so a code path that behaves differently there was tested by nothing. This tier runs the deck's own unit tests (the `--lib` targets of the root package and of `dot-agent-deck-core`, the same tests `cargo test-fast` runs in-crate) in the release profile.

## Running it

```bash
scripts/test-release-lib.sh            # any extra arguments go to nextest
```

The script runs `cargo nextest run --release -p dot-agent-deck -p dot-agent-deck-core --lib --test inbox_adapter_floor` with `OTEL_SDK_DISABLED=true` as the `test-fast` alias sets it. A release build is the heaviest compile in the repository.

**The integration test is there for the bin.** Cargo builds a package's bins for any of its integration tests, and `inbox_adapter_floor` is a single test, of the bin itself. A separate `cargo build --release --bin dot-agent-deck` in front gives the same bin for much more work: dev-dependencies add tokio's `test-util` feature, so a build without them compiles the deck's library, and the dependencies above tokio, a second time (issue #3075).

**The bin build is not optional.** `--lib` builds no bin target, and the lib tests that spawn a Wrapper-strategy agent (Codex) run `dot-agent-deck wrap` from the build beside the test binary, `target/release/dot-agent-deck`. Without it they fall back to whatever `dot-agent-deck` `$PATH` names. On a runner that is nothing, so the wrapper never starts, the `/bin/cat` stand-in agent counts as exited at once, and five tests fail with "no live owner" (`quota_block_cleared_before_the_notice_is_not_reported`, `quota_publish_does_not_wait_on_a_busy_orchestrator_writer`, `raw_oversized_codex_rollout_frames_are_bounded_at_admission`, `a_codex_failure_superseded_by_a_newer_turn_does_not_repaint_the_card`, `dispatch_one_owned_reports_an_already_published_block_to_the_new_delegation`). On a developer's machine it would be the installed deck. `cargo test-fast` never meets this, because the integration tests make it build the bin. The same holds for a debug `cargo nextest run --lib` (measured in a cloud sandbox, 2026-11-08: the same five fail in a debug build without the bin, and pass in a release one with it).

## Where CI runs it

The `release-lib` job in `.github/workflows/ci.yml` runs on pull requests and on pushes to `main`.

It skips a Renovate change that touches only the devbox or flake files, as the `test` job does (`scripts/ci-changes.sh`), and is bounded at 45 minutes.

## Why it is advisory

It is in neither the required `build` aggregate's `needs:` nor the ruleset's required contexts. The tier is new, had no run history on a GitHub runner, and was red when it was written (issue #2134), so requiring it now would let a release-only finding block every merge until someone fixed it. Making it required is a `REQUIRED_CHECKS` change applied with `scripts/apply-branch-protection.sh`, the same step `cross-version`, `desktop-browser` and `desktop-driver` are waiting on.

Advisory is about pull requests. On `main` the job is part of `ci.yml`'s run, so a red there turns `main`'s run red, which `tag-release.yml` refuses to release.

## What it leaves to the debug tiers

Tests that hold only with `debug_assertions` on are gated `#[cfg(debug_assertions)]` and do not exist in this tier's build. Each still runs in `cargo test-fast` locally, in CI's `test` job and in `build-macos` on `main`, which all build the dev profile.

| test | why it holds only in debug |
| --- | --- |
| `lock_rank::tests::work_done_032_an_out_of_order_lock_panics_before_it_blocks` | rank checking, and the panic it asserts, exist only with debug assertions |
| `lock_rank::tests::work_done_032_the_non_panicking_forms_answer_a_rank_violation` | same: a release build reports no `RankViolation` |
| `lock_rank::tests::work_done_032_lock_in_drop_during_an_unwind_counts_and_does_not_log` | asserts a rank-violation skip inside a destructor during an unwind; in release the assertion fails there and aborts the test process |
| `lock_rank::tests::work_done_032_a_guard_drop_with_the_stack_borrowed_does_not_panic` | borrows the rank stack (gated before issue #2134) |

The other four `orchestration/work-done/032` tests in `src/lock_rank.rs` run in both. Two of them, `work_done_032_try_lock_now_does_not_wait_for_another_thread` and `work_done_032_try_lock_now_answers_poison_and_rank_as_asked`, check `try_lock_now` refusing without waiting and its poison handling in both profiles, and wrap only their rank-stack and `RankViolation` assertions in `if cfg!(debug_assertions)`, so the release tier skips those assertions and nothing else. `tests/CATALOG.md`'s entry for that ID records the split.

## The two release-only failures

Issue #2134 listed two tests that failed in a release build only: `retained_store::tests::recovery_019_the_inventory_writer_and_reader_agree_at_the_boundary` and `agent_pty::report_tests::work_done_053_a_a_failed_attempt_leaves_no_report_behind`. Each ended on an assertion that expected a `debug_assert!` in production code to panic, and a release build compiles that check out. recovery_019 expected `write_inventory_text` (`src/retained_store.rs`) to refuse an entry count over its `max_files`. work_done_053_a expected `RetainedStore::write` to unwind on the report id `"not a report id"`. PR #2142 (`caca26bf`) changed the tests, not the product, and found no product defect behind either. `write_inventory_text` is documented to log and write the full list in a release build, so recovery_019's release arm now asserts that, and that `read_inventory` refuses the result. The id check is the only unwind source that block of work_done_053_a drives, and both production paths that reach `write` (`src/task_completion.rs` for a report, `src/dispatch_return.rs` for a dispatch result, through `save_held`) pass an id from `mint_report_id()`, so that block now runs in debug builds only. Both tests pass in this tier.

## Its cost

Issue #3075 shortened the job, which most pull requests waited for. Before it, the job took a median of 20.8 minutes: about 80 seconds of dependencies, a build of the library and the bin (about 4 minutes), a second build of the library beside the test binary (10 to 11 minutes) and 4.4 minutes of tests. It now takes 11.6 to 13.4 minutes, in the four times it ran on pull request #3093 on 2026-12-30: 9.0 to 10.6 minutes of build and about 100 seconds of tests (the latest is run [`52691586639`](https://github.com/vfarcic/dot-agent-deck/actions/runs/52691586639)). `build-windows` and `test` took longer in each of those runs, so shortening this job further would not make a pull request's run end sooner. Three things changed; no test was dropped, and the build profile is the same:

- **One cargo command**, so the library is compiled once ([Running it](#running-it)).
- **`build-release`'s cache.** The job restores the entry that job saves from `main` (`shared-key: build-release`) and saves none, so it adds nothing to the repository's 10 GB of caches. Cargo then compiled 33 crates instead of 281. The key also holds a hash of the `CARGO*` and `RUST*` variables, so setting one of those in either job's `env:` makes this job build cold again. The log of its cache step says whether an entry was restored.
- **Twelve tests at once** on the runner's four cores. The tests wait on timers and PTYs: a run used 95 to 162 seconds of CPU, depending far more on the machine than on the count, and took about 268 seconds at four, 145 at eight and 104 at twelve. All 16 runs at twelve passed, 12 while measuring and four on the pull request. The job passes the count, not the script, so a local run keeps nextest's default.

**What is left is the size of the main crate.** The library takes about 180 seconds, and the test binary, which links it and so cannot start before it ends, about 446. No compiler setting tried shortens that: on one machine (run [`52633163853`](https://github.com/vfarcic/dot-agent-deck/actions/runs/52633163853)) the release profile as shipped built in 625 and 628 seconds, `opt-level=2` in 631, 64 codegen units in 663 and 256 in 693. Compare settings inside one job only, because the same build took 540 to 832 seconds on different runners.

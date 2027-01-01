# Fast-tier tests

Read this page before you add a test that runs in `cargo test-fast`, above all one under `xtask/` that reads the checkout, starts an interpreter or runs git, and before you change the test aliases in `.cargo/config.toml`. For the e2e tier see [`e2e-lanes.md`](e2e-lanes.md).

## What belongs here

`cargo test-fast` is the gate everyone runs per task, and CI's `test`, `build-windows` and `build-macos` jobs run the same selection. A test belongs in it when it is quick, uses no external network, does not sleep for a fixed time, and works in memory or in a `tempfile::tempdir()`.

**A script or tool whose safety lives only at run time belongs here too.** No compile step sees that a shell script kills the wrong process or that a cleanup tool deletes the wrong directory, and `cargo clippy` stays green when such a test is gutted to `assert!(true)`. That is why the tests for `clean_tmp.rs`, `reap-orphans.sh`, `junit-strip-output.py` and the skills' scripts are in `xtask/linkage-check`.

## Which binary a new test file goes in

Most `tests/*.rs` files of this tier are compiled into a few binaries, because each binary costs about two seconds to compile and link again after every library edit (issue #3123). Add `mod <file>;` to the `tests/fast_*.rs` whose first lines fit the file. The fast tier fails while a file is in no target, and says what to add (`xtask/linkage-check/src/test_targets.rs`).

- **The test's name gains the file's name:** `doorbell_037_an_exact_echo_is_followed_by_one_enter` in `tests/doorbell_txn.rs` is `doorbell_txn::doorbell_037_an_exact_echo_is_followed_by_one_enter`. `cargo test-fast doorbell_037` still finds it, and `cargo test-fast doorbell_txn::` runs the file. An exact or anchored nextest filter (`test(=…)`, `test(/^…/)`) needs the longer name.
- **Its snapshots are named** `tests/snapshots/fast_<binary>__<file>__<name>.snap`.
- **A `tests/fast_*.rs` holds plain `mod <file>;` lines only.** A condition belongs in the file itself, as `#![cfg(unix)]`.
- **Allow `clippy::duplicate_mod` on a shared file another file of the target includes too**, such as `#[path = "../src/test_temp.rs"] mod test_temp;`: put `#[allow(clippy::duplicate_mod)]` on that line when clippy reports it. One inclusion per target stays without the `allow`, in a file that has no `#![cfg(...)]`, because the lint needs two such lines to report a file that one test file includes twice. The fast tier fails when none is left. Never allow it for a whole target.
- **Give the file its own line in `Cargo.toml` instead** when it has its own pre-`main` constructor, runs its own test binary again with `--exact`, is named with `--test` in a command (`dogfood_config` in `affected_checks.rs`), or shares something with its process, as listed below.

nextest gives each test a process, but plain `cargo test` runs a binary's tests as threads of one, and a lock in the file does not hold back another file's tests. **Nothing checks this, so look for it yourself.** A file stands alone when it:

- **changes the process**: the environment, the current directory, the umask, resource limits, signal handlers, panic hooks, a captured log (`with_default` as well as a global subscriber), a setting the deck keeps once per process, such as `features::set_for_test` or the approval store, an in-process daemon started with `run_daemon_with` or `spawn_inprocess_daemon`, or a deck socket bound with `bind_attach_listener` (its fallback narrows the umask);
- **uses a fixed port or path**;
- **reads the process's children**, descriptors, threads or memory as a whole, as `shell_activity` does;
- **writes a program and then runs it**: a thread that forks during the write leaves the file open in its child, and the run fails with "Text file busy";
- **waits for the end of a PTY**: a child of another thread can hold a copy of its descriptor.

## When a test may do more

**Read the checkout** when the checkout is what the test is about: the version pins in `devbox.json` against the workflows (`pin_lockstep.rs`), the published pages (`xtask/site`), a workflow's own shell block (`release_workflow_wiring.rs`). Otherwise build a synthetic tree in a temp directory.

**Run an interpreter** (`bash`, `python3`, `node`, `jq`, `perl`) when the thing under test is a script. When the interpreter is missing, print `SKIP:` and return. Gate the test with `#[cfg(unix)]` when it relies on a Unix `PATH`: a Windows runner can resolve `bash` to the WSL stub.

**Run git** only when git's own behaviour, or the tracked file list, is what the test needs, and then isolate it. An inherited `GIT_DIR`, which a rebase, a bisect or a commit hook sets, outranks both `current_dir` and `git -C`, and has made a fixture commit into the repository it named (#834). So every git command in such a test:

- starts from `test_git::isolate` (`src/test_git.rs`, which `tests/` and `xtask/` include with `#[path]`). It removes every inherited `GIT_*` variable, and points the global and system configuration at a path that does not exist. A list of names is not enough: `GIT_CONFIG` made `git config` in a fixture write to the developer's own file, and `GIT_TEMPLATE_DIR` installed their hooks (#3123);
- sets `GIT_CEILING_DIRECTORIES` to the **parent** of the fixture's root, because naming the root itself does not stop the search;
- sets `HOME` inside the fixture, and the commit identity through `GIT_AUTHOR_*` and `GIT_COMMITTER_*`.

A command that only reads the real checkout needs the first two alone, and `checkout_git` below still lists the variables it clears.

Copy an existing helper instead of writing your own:

| you need | copy |
| --- | --- |
| throwaway repositories | `Sandbox` in `xtask/linkage-check/src/repo_state.rs` |
| to read the real checkout, without writing | `checkout_git` in `xtask/site/src/tests.rs`, or `affected_checks::git` for a plain file list (it clears the location variables only) |
| a script that pushes | `pr_screenshots.rs`, which also sets `GIT_ALLOW_PROTOCOL=file` so that a regression reaches no network |
| a script on a terminal, or one that makes Unix sockets | `sandbox_run.rs`, which keeps its fixtures under `/tmp` because macOS's temp path is too long for a socket |

A test that reads the checkout through `checkout_git` fails with git's "dubious ownership" message when another user owns the checkout, because `safe.directory` lives in the global config it ignores.

## `--workspace` stays on all three aliases

The workspace root is itself a package and there is no `default-members`, so without `--workspace` cargo selects the root package alone. The tests in `xtask/` and the desktop crate then run in no gate, while clippy still compiles them and stays green. That was the state until issue #489. CI's test jobs pass the flag for the same reason, on every platform. It is separate from the platform difference in clippy, where the Windows and macOS jobs run a bare `cargo clippy` ([`lint-gate.md`](lint-gate.md#the-feature-off-arms-and-which-jobs-lint-them)).

**The desktop crate stays in `cargo test-fast`, by decision** ([issue #906](https://github.com/vfarcic/dot-agent-deck/issues/906#issuecomment-5562326190)). It added about 2.7 s to an incremental test build. Excluding it would not avoid the cold build of its dependencies, because rule 2's clippy compiles them anyway, and it would make the local selection differ from CI's. If a run dies on `libgdk-3.so.0`, your devbox shell is stale: `scripts/devbox-check-gtk.sh` prints the remedy.

## A red that only your machine shows

Some deck tests in `src/daemon_composer_reader_tests.rs` (`probe_014_*`, `probe_059_*`) treat the test process as a Claude Code whose working directory is the checkout, so the deck reads the Claude settings there: `.claude/settings.json`, your untracked `.claude/settings.local.json`, and `/etc/claude-code`. Those tests fail if one of these files sets `HOME` or `CLAUDE_CONFIG_DIR` in its `env`, cannot be parsed, or has a member at any depth, not only in `env`, that is named `__proto__`, or, in upper or lower case, is named `VISUAL`, `EDITOR`, `policyHelper` or `policyHelpers` or starts with `DOT_AGENT_DECK_`. They fail with `Keymap(Editor)` or `Keymap(Unmeasured)` and stay green in CI. Move the file aside to run them.

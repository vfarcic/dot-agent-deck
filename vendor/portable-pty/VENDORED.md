# portable-pty 0.8.1, patched

This directory is portable-pty 0.8.1 as published on crates.io (upstream commit `4afedd626dadd15d9c2929bab0e2063b54f61393` of `wez/wezterm`, directory `pty`), with three changes on Windows: one option added, the cause of a failed start kept in its error, and a `conpty.dll` taken from the program's own folder alone. The root `Cargo.toml` puts it in place of the registry crate with `[patch.crates-io]`. It is excluded from the workspace, so the workspace's fmt and clippy gates do not run on it. Unix builds compile the same code as before.

## What the patch adds

`CommandBuilder::start_in_job(job)` (Windows only): the program is started inside that Job Object, through `PROC_THREAD_ATTRIBUTE_JOB_LIST` in the call that creates it.

The deck ends an agent by ending its job. Upstream's `spawn_command` makes the `CreateProcessW` call itself, takes neither creation flags nor attributes, and returns once the program runs, so the deck could put it in the job only afterwards. A program that started a helper in between and ended right away left a helper that nothing connected to it: it was not in the job and outlived the agent (review of PR #2945, PRD #2828).

The job list was taken over `CREATE_SUSPENDED`, assigning and resuming, because it needs no second step: a daemon that dies in the middle leaves no suspended program behind. Windows refuses the whole call when it cannot use the job, so no program runs outside it unnoticed; what the deck does then is in `AgentProcessGroup::start` (`src/platform/proc/windows.rs`).

The error of a failed `CreateProcessW` also carries the `std::io::Error` behind it, with the same text as before. The deck reads its code there: a missing program is not started a second time outside the job.

A `conpty.dll` beside the program is loaded by its full path, and only when the `OpenConsole.exe` it starts is there too. Upstream loads it by its bare name, which Windows also looks for in the working directory and on `PATH`: a daemon started in a cloned repository ran that repository's `conpty.dll` (PRD #2829). `tests/windows_dll_search.rs` covers it.

## Checking it

`git diff --no-index` against the registry copy (`~/.cargo/registry/src/*/portable-pty-0.8.1`) shows the whole change: the places marked "Patched" in `src/cmdbuilder.rs`, `src/win/procthreadattr.rs` and `src/win/psuedocon.rs`, with the field's `job: None` in the three constructors, `HANDLE` imported in `procthreadattr.rs` and `bail` no longer imported in `psuedocon.rs`; two `cfg_attr(feature = "cargo-clippy", …)` lines removed from `src/unix.rs`, which current rustc warns about in a path crate and which had no effect; an empty `[workspace]` table in `Cargo.toml`; and the examples, `Cargo.lock`, `Cargo.toml.orig`, `.cargo_vcs_info.json` and cargo's own `.cargo-ok` not copied.

`a_helper_of_an_agent_that_ended_at_once_is_in_its_job` (`src/platform/proc/windows/agent_job.rs`) covers it through a real pseudoconsole, in CI's `build-windows`. `tests/vendored_crates.rs` fails when `Cargo.lock` does not resolve to this copy, and `scripts/audit-vendored-upstream.sh` checks RustSec's advisories against the upstream version, as `vendor/crossterm/VENDORED.md` describes.

## Dropping it

When a portable-pty release can start a program in a job, delete this directory, its `[patch.crates-io]` and `exclude` entries, and its test in `tests/vendored_crates.rs`. Read the root `Cargo.toml` comment on the `portable-pty` pin first: 0.9.0 cannot be taken as it is.

## License

MIT, as upstream; see `LICENSE.md`.

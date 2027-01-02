# netwatch 0.20.3, patched

This directory is netwatch 0.20.3 as published on crates.io (upstream commit `900a2e64d244f21bbf0dfd610506d511fae5a45a` of `n0-computer/net-tools`, directory `netwatch`), with one change for macOS and the other BSDs, in `src/netmon/bsd.rs`. The root `Cargo.toml` puts it in place of the registry crate with `[patch.crates-io]`, so iroh builds against it. It is excluded from the workspace, so the workspace's fmt and clippy gates do not run on it. Linux and Windows builds compile the same code as before.

## What the patch changes

iroh starts netwatch's route monitor while it binds its endpoint. On macOS the monitor opens a routing socket (`AF_ROUTE`), and upstream an error there ends the bind. `phone-net` (PRD #3113) opens its endpoint inside a sandbox that refuses this socket, so iroh could not start there. On Linux netwatch already goes on without its netlink socket.

Patched: when the system does not permit the routing socket (`ErrorKind::PermissionDenied`) as the monitor starts, the monitor logs that once, does not try again, and reports no changes. Any other error still ends the bind. The monitor keeps its end of the channel to netwatch's actor, because the actor ends when that channel closes (`src/netmon/actor.rs`, `mon_receiver.recv()` answering `None`).

What is lost is hearing of a changed network. The daemon, which is not in the sandbox, has to watch for that and tell `phone-net` (`Moved` in `crates/phone-net/src/pipe.rs`).

## Why a patched copy

- iroh 1.7.0 has no option to leave the monitor out, and netwatch has none to tolerate the refusal (read in both sources, 2027-01-02).
- It cannot be opened before the sandbox: iroh opens its network sockets in the same call, and `phone-net` opens none before it is locked down.
- Allowing `AF_ROUTE` in the sandbox would show the process the computer's routes and interfaces.

## Checking it

`git diff --no-index` against the registry copy (`~/.cargo/registry/src/*/netwatch-0.20.3`) shows the whole change: the two places marked "Patched" in `src/netmon/bsd.rs`; in `Cargo.toml`, the `[[test]]` entries, the development dependencies and the `readme` line removed and an empty `[workspace]` table added; the tests, `README.md`, `Cargo.lock`, `Cargo.toml.orig`, `.cargo_vcs_info.json` and cargo's own `.cargo-ok` not copied; and the licence files added.

The tests of `crates/phone-net` cover it on a Mac, in CI's `phone-confinement-macos`: with the real sandbox, `phone-net` comes up and iroh carries data. `tests/vendored_crates.rs` fails when `Cargo.lock` does not resolve to this copy, and `scripts/audit-vendored-upstream.sh` checks RustSec's advisories against the upstream version, as `vendor/crossterm/VENDORED.md` describes.

## Dropping it

When a netwatch release tolerates the refusal, or iroh can start without a route monitor, delete this directory, its `[patch.crates-io]` and `exclude` entries, and its test in `tests/vendored_crates.rs`. An iroh release that asks for a newer netwatch makes that test fail: then apply the patch to the new version, or drop it.

## License

MIT or Apache-2.0, as upstream. The published crate names the two and contains neither text; `LICENSE-MIT` and `LICENSE-APACHE` are those that the same authors publish with their crate `n0-error` 1.0.3.

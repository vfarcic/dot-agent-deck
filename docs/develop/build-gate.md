# The build gate: bounding concurrent linking and compiling across worktrees

Issue #863. On a machine where several agents each build the workspace in their own worktree, nothing bounded how much building happened at once. This page is what the gate does, where it sits, why it sits there rather than in the dispatch scheduler, and how to turn it off.

There are two gates, and they share a mechanism but not their slots. The **link gate** (`scripts/link-gate.sh`, issue #863) bounds concurrent linkers on Linux, and most of this page is about it. The **compile gate** (`scripts/rustc-gate.sh`, issue #2669) bounds concurrent compiles of the main `dot-agent-deck` crate on Linux and macOS; [its own section](#the-compile-gate-concurrent-compiles-of-the-main-crate) covers it.

## The measurement that caused it

Two concurrent `cargo test --no-run --workspace` runs from separate dispatch worktrees, plus six `claude` agents and one `opencode`, with a third build starting later, on a 16-core / 27 GiB box:

| | value |
| --- | --- |
| load average | 24-28 on 16 cores |
| PSI `cpu` | `some avg300=0.08` — the CPU was **idle** |
| PSI `io` | `some avg300=67.40`, **`full avg300=65.95`** |
| `dm-0` utilisation | 100%, `aqu-sz` 48, `w_await` 56-160 ms |
| peak concurrent `rustc` / linkers | 17 / 22 |
| processes in `D` state | 13, almost all `ld` |

`full avg300=65.95` means that for roughly two-thirds of a five-minute window, every runnable task on the box was blocked on disk. `ld` then invoked the OOM killer, which took out `systemd-resolve`, `apparmor_parser`, `upowerd` and `wpa_supplicant` and left seven failed units including `chrony`.

**Read that with PSI, not with load average.** Load average counts `D`-state tasks, so a box wedged on disk and a box saturating its CPUs look identical through it. `cpu some avg300=0.08` next to `io full avg300=65.95` is the whole diagnosis, and no amount of load-average watching would have produced it. `/proc/pressure/io` and `/proc/pressure/memory` are the files to read.

Disk *space* was never the constraint (237 G of 914 G used) and neither was tmpfs (2.9 G of 14 G).

## What the gate is

`scripts/build-gate.sh` is a slot semaphore over `flock(2)`. `scripts/link-gate.sh` is the seam that uses it: `.cargo/config.toml` points `target.x86_64-unknown-linux-gnu.linker` at it, so rustc runs it instead of `cc` for every link on Linux, and it takes one slot from a machine-wide pool before exec'ing the real linker driver with rustc's argv untouched.

Cargo resolves that path relative to the directory containing `.cargo`, so each worktree points at its own copy of the script — but the pool lives at a fixed path outside every worktree (`/tmp/dad-build-gate-<uid>/link`), so all of them contend for the *same* slots. That is the whole point: the quantity to bound is concurrency **across** worktrees.

That path is deliberately literal rather than derived from `$TMPDIR` or `$XDG_RUNTIME_DIR`. Both vary per process — this repository's own e2e harness relocates `TMPDIR`, and `XDG_RUNTIME_DIR` is per login session — so deriving the pool from either would hand two agents two private pools that each look like they are working while bounding nothing. If the directory cannot be made usable the gate degrades to an ungated run rather than falling back to some other location, for the same reason: a pool at a path other builds will not look in is worse than no pool.

## Why the linker, and not whole builds or the scheduler

**Not the dispatch scheduler.** The deck never invokes cargo — `grep -rn '"cargo"' src/` finds nothing. The deck spawns an *agent* into a worktree, and the agent decides on its own when and how often to build, so the deck cannot see a build to bound. What it could bound is agents, which whoever dispatches already decides. Agent count is also a poor proxy for build load in both directions: an agent spends most of its life reading and editing, while one agent running `cargo test-e2e` links about a hundred binaries by itself. And the storm includes builds no scheduler can see — a person in the main checkout, a `bacon` watch loop, rust-analyzer.

**Not whole `cargo` invocations.** A cross-process lock around each build would have bounded the storm too, but by serialising builds that mostly are not linking: a second agent would wait out a ten-minute compile to reach a link it could have run immediately. It is the same objection the issue raises against a shared `CARGO_TARGET_DIR` — concurrent builds serialise instead of running.

**The linker.** Linking is where this workspace's I/O and memory actually go: it links roughly a hundred test binaries, each statically pulling the whole dependency graph's debug info. Measured on the box above, one relink of every test binary in a *single* worktree peaked at **60 concurrent linker processes holding 8.3 GB resident** — one build, on its own, already accounting for most of a 27 GiB machine. Compilation, by contrast, is CPU-bound and cheap to run wide, and the CPU was the one resource with headroom. Bounding links bounds the resource that ran out and leaves compilation unbounded — the gate touches no `rustc` invocation that is not linking.

Neither cargo nor rustc offers a link-job limit to reuse. `-j` and `build.jobs` bound one invocation, and unrelated cargo processes share no jobserver, so the limit has to be built.

### Gating something other than links

`scripts/build-gate.sh` is a general slot semaphore and the linker is only its first caller, so a whole `cargo` invocation can be bounded the same way when that is what you want:

```
scripts/build-gate.sh --pool build --jobs 2 -- cargo test-fast
```

Pools are independent — `--pool build` and the linker's `--pool link` do not share slots — and any pool name of `[A-Za-z0-9_-]` works. This is the coarse form of the same idea, and it comes with the serialisation cost described above, which is why nothing is wired to it by default.

## The slot count, and how it is chosen

The default is derived from the machine rather than pinned to the box this was measured on: **one slot per 4 GiB of RAM, never more than the core count, never fewer than one**. Memory is the binding constraint — the failure was an OOM, and each link pipeline on this workspace held about 690 MB at peak — so the budget is a memory budget. On the 27 GiB / 16-core box that is 6 slots, roughly a 4 GB link budget, against the 22 concurrent linkers measured during the incident.

On a 4-core / 16 GiB CI runner the clamp resolves to 4 slots against cargo's own default `-j 4`, so the gate should be inert there and CI keeps building at full width — though that is arithmetic on a runner spec rather than a measurement, and a larger runner or a changed default moves it. `DAD_LINK_JOBS=0` in the job is the lever if it ever bites.

Override it with `DAD_LINK_JOBS=N`. The right value is a memory budget: multiply the slots by ~700 MB and leave room for the agents, remembering that the desktop crate's links reach about 3 GiB under mold ([below](#what-mold-costs-in-memory)).

## What it costs, and what it buys

Measured on the same box, relinking every test binary after touching `src/lib.rs`, four runs alternating the gate off and on. **Two other dispatch agents were building unbounded in their own worktrees throughout**, which is why the table separates what is attributable to this worktree from what is not — and why the wall-clock column is reported rather than concluded from.

| run | gate | this worktree: peak linker processes | peak resident linker memory | other worktrees' linkers, mean / peak | wall | box `io full avg10`, mean |
| --- | --- | --- | --- | --- | --- | --- |
| A | off | 60 | 8286 MB | – / ~12 | 223 s | 68.67 |
| B | on, 6 slots | 24 | 4129 MB | – / ~43 | 386 s | 59.79 |
| C | off | 60 | 8611 MB | 7.6 / 20 | 447 s | 70.45 |
| D | on, 6 slots | 24 | 3794 MB | 36.7 / 80 | 371 s | 65.50 |

**What the gate demonstrably does** is the first two columns, and they reproduce exactly: this worktree's peak linker process count is 60 ungated and 24 gated in *both* pairs, and its peak resident linker memory falls from 8.3-8.6 GB to 3.8-4.1 GB. That is the mechanism working — 6 slots, each link pipeline being a `cc` that spawns `collect2` that spawns `ld`, so 6 pipelines is ~24 processes. Verified live during a three-way build storm: with three worktrees compiling at once, this one sat at exactly its 6 slots.

**What these numbers do not establish** is an effect on wall-clock time or on box-wide pressure, and the table is laid out to make that visible rather than to bury it. Background load varied about fivefold between C and D — the gated run D faced a foreign linker mean of 36.7 against ungated C's 7.6 — so neither the wall column nor the PSI column isolates the gate. Both gated runs happen to show lower mean `io full` and D was faster than C despite far heavier competition, but on this evidence that is a coincidence of scheduling, not a result. **A single build's wall time under the gate is a real open question**: bounding links can only slow a build that is link-bound, and a rebuild that is *nothing but* links is the worst case for it. Nothing here measured that in isolation, because nothing here had an isolated box to measure it on.

The more important limitation is structural. **A box where every build is gated was never measured, because only this worktree carries the change** — the other two agents were building against `main`. What the pool guarantees is machine-wide by construction (one fixed directory, `flock(2)` across unrelated processes, covered by the tests) rather than by measurement: once every checkout has this, N concurrent builds draw from the same slots, so the machine-wide link budget stays at ~6 pipelines instead of scaling with N. Ungated, it scales — three builds at ~8.5 GB of linkers apiece is more than a 27 GiB box has, which is the OOM in the report.

## How it degrades

The gate is an optimisation on a shared box. The outcomes it must never produce are a build that fails, or one that hangs, for a reason the gate invented. Every rung below runs the command **ungated** rather than failing it:

- `scripts/build-gate.sh` missing or not executable — a partial checkout, a `noexec` mount — and `link-gate.sh` execs the real linker directly;
- no `flock` on PATH;
- the pool directory cannot be created, is not writable, is not a directory, or **is not owned by us** — `/tmp` is world-writable and the default path embeds only a uid, so another local user can create it first, and a squatted pool is refused rather than trusted;
- a slot path exists but is not a plain file. This one prevents a **hang** rather than an error, which is why it is checked rather than assumed: opening a FIFO for write blocks in `open(2)` until a reader arrives, before the wait budget exists and outside anything `flock -w` can time out (that timeout covers the lock, not the open), so a single FIFO planted at one of these paths would otherwise wedge every link on the machine forever;
- `DAD_LINK_JOBS=0` or `off`;
- a `DAD_LINK_JOBS` that is not a number (it says so on stderr, then builds), or one above 1024, which is not a bound;
- the whole-run wait budget expires — after `DAD_BUILD_GATE_WAIT` seconds (default 900) without a slot it warns and proceeds. This is what bounds the hang: even a pool wedged by some future bug costs a delay, never a red build.

**`scripts/link-gate.sh` itself is the one exception, and it is not a degradation — it is a build input.** `.cargo/config.toml` names it as the *linker*, so rustc resolves the path before it links anything and an absent file is a hard `error: linker '…/scripts/link-gate.sh' not found` on the first crate with a build script, with nothing of ours having run yet. Everything in the ladder above happens *inside* the two scripts, which presupposes the seam exists. Treat it like `build.rs`: on Linux this repository does not build without it. That is not hypothetical — it is how CI's `nix` job failed when the gate first landed, because `flake.nix`'s source fileset did not include `scripts/`, and it is why that fileset now names both files and why a test asserts `.cargo/config.toml` still points at them.

**There is no stale-lock path, by construction.** `flock(2)` locks are held by an open file description and released by the kernel when the last descriptor closes — on SIGKILL, on OOM-kill, on a power cut. A slot can never be left held by a process that is gone, which is exactly the failure a pid-in-a-file lock has and this does not. Nothing reads, writes, validates or expires a lock's contents; the slot files stay empty and are never unlinked. This matters more than usual here, because the storm the gate exists for ends in an OOM kill.

The pool is also created with a private umask, so a base we do own cannot then have slot entries planted in it. (The FIFO rung came from Greptile's P1 on PR #866, and it was a real defect: a bare append to a FIFO was measured blocking indefinitely.)

Waiters scan slots from a random offset and, when all are busy, block on a randomly chosen one with a short timeout before rescanning, so no waiter queues permanently behind one long-held slot while a different one frees.

## Escape hatches

| variable | effect |
| --- | --- |
| `DAD_LINK_JOBS=0` | run every link ungated — the kill switch |
| `DAD_LINK_JOBS=N` | use N link slots instead of the computed default |
| `DAD_LINKER=clang` | use a different linker driver. Also suppresses the mold injection below — naming your own driver means getting it unmodified |
| `DAD_NO_MOLD=1` | keep the default linker even where mold is installed, for bisecting a suspected linker difference. Only the exact value `1` opts out. In a devbox shell that is GNU ld; `DAD_LINKER=cc` gives rustc's bundled rust-lld there, whose desktop binaries do not start |
| `DAD_BUILD_GATE_DIR=<path>` | put the pools somewhere else: the link gate's in `<path>/link` and the compile gate's in `<path>/rustc`. Every build that should share a bound has to agree on this, so set it everywhere or nowhere |
| `DAD_BUILD_GATE_WAIT=<seconds>` | how long a link may wait for a slot before giving up and running ungated |

`DAD_LINKER` exists because the `linker` key in `.cargo/config.toml` overrides a `linker` set in a personal `~/.cargo/config.toml` — repository config beats `$CARGO_HOME` config — so anyone who had chosen their own linker driver needs it back.

`DAD_NO_MOLD` exists because `link-gate.sh` prepends `-fuse-ld=mold` to rustc's argv when mold is on `PATH` (issue #906) — mold links this workspace's ~130 test binaries with far less I/O and in much less time (PR #926 measured 2.2× faster and 4.8× less I/O), though not with less memory ([below](#what-mold-costs-in-memory)). **Detected at run time rather than set in `RUSTFLAGS`**, and that is a failure mode rather than a preference: `-C link-arg=-fuse-ld=mold` in `.cargo/config.toml` would hard-fail every build on a host without mold with `cannot find -fuse-ld=mold`, including a plain `cargo build` outside a devbox shell. Detection keeps a mold-less host building exactly as before, which is the same contract every other rung of the gate honours — degrade to working, never fail for a reason the gate invented. `devbox.json` pins mold for a devbox shell; CI links with rust-lld instead ([below](#which-linker-each-environment-uses)).

The flag is **prepended**, not appended, because `-fuse-ld=` is last-wins: appending would silently override a `-fuse-ld` somebody passed through `-C link-arg` instead of deferring to it. All of that is pinned by tests in `xtask/linkage-check/src/build_gate.rs`, which build a `PATH` holding only the tools the scripts use and so decide mold's presence themselves — the ambient `PATH` would otherwise assert the opposite condition inside a devbox shell than outside one.

### Which linker each environment uses

The table is about `x86_64-unknown-linux-gnu`, the one target `.cargo/config.toml` sets `link-gate.sh` for. Three things decide there: whether mold is on `PATH`, whether the shell is a Nix one, and whether rustc brings a linker of its own:

| where | toolchain | links with | why |
| --- | --- | --- | --- |
| a devbox shell | the official toolchain ([rust-toolchain.md](rust-toolchain.md)), which bundles `rust-lld` | **mold** | `link-gate.sh` removes rustc's own request for its bundled lld and prepends mold's flag |
| CI (GitHub Actions) | the same official version (`dtolnay/rust-toolchain`), which bundles `rust-lld` | **rust-lld** | since Rust 1.90 rustc links `x86_64-unknown-linux-gnu` with its bundled LLD and passes `-fuse-ld=lld` itself; with no mold on `PATH` and no Nix `cc`, the script leaves that alone |
| any other host | whatever its `rustc` ships | mold where it is on `PATH`, otherwise rust-lld with an official toolchain of 1.90 or later, otherwise the system `ld` | the same rules |

On arm64 Linux and on macOS cargo does not go through the script, in a devbox shell or outside it: rustc calls `cc`, and `cc`'s own linker does the work, with mold unused. That works in an arm64 devbox shell, because a rustc built for arm64 does not ask for its bundled lld. Ask that rustc and not an x86_64 one: `--print target-spec-json --target aarch64-unknown-linux-gnu` answers `gnu-lld-cc` from the x86_64 build of 1.100.1 and `gnu-cc` from the arm64 build.

**Why rustc's lld is removed in a devbox shell on x86_64 Linux** (issue #3123). Nix's `ld` wrapper is what gives a binary its run path into `/nix/store`. rustc finds its bundled lld through a `-B` of its own, which goes around that wrapper, so a binary that needs a library from the store links and then does not start: `error while loading shared libraries`. Every `dot-agent-deck-desktop` binary needs such libraries. mold in that shell is wrapped, and so is the GNU ld that `DAD_NO_MOLD=1` falls back to, which is why the script removes the request there even when mold is switched off. An argv with a second `-fuse-ld`, which is somebody's own `-C link-arg`, is left as it is. `scripts/devbox-check-rust.sh` links and runs a program against a store library to check all this.

Measured on 2026-10-23 on RWX, the CI backend pull requests used then (issue #906): a default `cargo build` with that toolchain records `Linker: LLD 23.1.1` in its binary's `.comment` section, and a run of its test task there with mold installed on `PATH` produced a `dot-agent-deck` whose `.comment` named no mold. GitHub Actions installs the same official toolchain through rustup, so the same default applies there; that half is inferred, not measured. So CI has had a fast linker without any CI change. Since issue #3123 installing mold there would switch CI to mold, because the script now prefers it. `readelf -p .comment <binary>` shows which linker produced a binary.

### What mold costs in memory

mold is faster than the system `ld` and also holds **more** memory per link, not less, so it is no reason to raise the slot count. Measured on 2026-10-23 in one worktree on the 16-core / 62 GiB dev box, relinking every test binary after touching `src/lib.rs`, each link run under `/usr/bin/time` with mold's `--no-fork` so its working process is the one counted:

| | links | summed link wall time | mean peak RSS | p90 | largest (a `dot-agent-deck-desktop` binary) |
| --- | --- | --- | --- | --- | --- |
| mold 3.0.0 | 257 | 311 s | 606 MiB | 1360 MiB | 3052 MiB in 10.6 s |
| GNU ld 2.46, BFD (`DAD_NO_MOLD=1`) | 256 | 1110 s | 330 MiB | 754 MiB | 1906 MiB in 34.6 s |

The box was shared with other dispatched units throughout (load average 23–47 during the mold build, 47–20 during the `ld` one), so treat the time ratio (about 3.6×) as approximate. Peak RSS depends far less on load. mold maps its input files, so part of that resident memory is file-backed page cache the kernel can reclaim, not all of it anonymous memory. The 4 GiB-per-slot budget still covers the largest link measured, so it stands as it is.

## Platform scope

The link gate is Linux only, deliberately; the compile gate is not, and [its section](#where-it-runs-and-where-it-does-not) says where it runs. The `linker` key is set for `x86_64-unknown-linux-gnu` alone, so `build-windows` and `build-macos` select different target triples and never read it: a POSIX shell script cannot become the difference between a green and a red required check on a platform with no shell to run it. The Linux `build` job does go through the gate; see the slot-count section for why it is expected to be inert there and what to do if it is not.

Adding or removing the `linker` key changes every rustc command line, so the first build after either one is a full rebuild. That is a one-time cost per target directory.

## The compile gate: concurrent compiles of the main crate

Issue #2669. On 2026-12-05 at 17:09 UTC a 27 GB box ran out of memory while six dispatched units worked in parallel (incident #2665). The kernel's task dump at that moment put 18.3 GB of RAM and 10.2 GB of swap in `rustc`, most of it in four large processes of 3.7-6.0 GB resident each, and every one of those four was compiling the main `dot-agent-deck` crate. One more, a `clippy-driver`, held 2.1 GB. The agents themselves held about 2.2 GB between them.

Nothing on this page bounded that. One crate is one `rustc` process, so `-j` and `build.jobs` cannot lower its peak; each worktree has its own `target/`, so nothing is shared; the link gate bounds linkers, not compiles; and the dispatch-side cap on building units governs only what a dispatcher starts, not a team that builds several times at once or an agent running cargo by hand.

### What it is

`.cargo/config.toml` sets `[build] rustc-wrapper = "./scripts/rustc-gate.sh"`, so cargo runs every `rustc` it starts as `rustc-gate.sh <rustc> <args…>`, whichever way cargo was invoked: `cargo build`, a raw `cargo nextest run`, the aliases, `cargo clippy`, a cargo that an xtask starts, rust-analyzer's `cargo check`. Hooking `rustc` rather than the aliases is what makes it hold for all of them. Cargo resolves the path against the checkout that holds the `.cargo` directory, as it does the linker's, and the pool sits at one fixed path, `/var/tmp/dad-build-gate-<uid>/rustc`, so every checkout and worktree of the user's on the machine that carries this configuration draws from the same slots.

- **A compile of the main crate** is one whose argv carries `--crate-name dot_agent_deck` and whose source is not `src/main.rs`: the library and its test harness. The `dot-agent-deck` binary and its harness carry the same name and [pass through](#the-binary-does-not-wait). The script takes one of N slots, writes its pid and working directory (the checkout) beside the slot, and `exec`s the compiler with the locked descriptor inherited. The slot is therefore held for exactly as long as that compiler runs, including the link it runs for a binary or test harness. A cargo that is itself SIGKILLed leaves its running compilers to finish, and their slots free when they do, which matches the memory they still hold.
- **Every other crate**, and cargo's `rustc -vV` probe, passes straight through with an `exec`, before any lock or directory is touched. A cold build's few hundred dependency compiles pay one `bash` start each and take no lock.

**Which crates count.** Only the main crate, which is about 707,000 lines of `src/` in one crate. The next largest are the desktop crate (about 134,000 lines in `desktop/src-tauri/src`) and `xtask/linkage-check` (about 48,000). The incident's four large compiles were all the main crate. The desktop crate's compile was not measured; at about a fifth of the main crate's source it passes through, and adding a crate is a one-line change to the comparison in the script.

**N defaults to 2.** Two compiles at the incident's largest, 6 GB, hold about 12 GB, which leaves a 27 GiB box room for the agents (about 2.2 GB in the incident), the daemon, the link pool (6 slots at roughly 0.7 GB, [above](#the-slot-count-and-how-it-is-chosen)) and the dependency compiles, which stay unbounded. Three would be about 18 GB, the `rustc` total at the moment of the OOM. One would make a single build wait on itself on an otherwise idle machine, because `cargo clippy --all-targets` and `cargo test-fast` compile the library and its test harness side by side. Unlike the link gate's, the default is a constant rather than derived from RAM, because the cost of one compile is set by the crate, not the machine; a machine with more memory raises it with `DAD_RUSTC_JOBS=N`.

### The binary does not wait

Issue #3074. The gate used to queue every compile that carried the crate's name, and the binary, `src/main.rs`, is one. One gate run compiles the main crate eight times, measured on 2026-12-29 on the 16-core / 27 GiB box in a worktree with no `target/`, each `rustc` under `/usr/bin/time` through `DAD_RUSTC_WRAPPER`, so without its time in the queue (load average 9-16, other worktrees building):

| compile | in `cargo clippy` | in the test build |
| --- | --- | --- |
| the library | 3.0 GiB, 88 s | 4.4 GiB, 143 s |
| the library's test harness | 6.1 GiB, 149 s | 8.9 GiB, 205 s |
| the binary | 0.4 GiB, 2 s | 0.6 GiB, 7 s |
| the binary's test harness | 0.4 GiB, 5 s | 0.6 GiB, 8 s |

So half of a run's slot requests were for compiles the size of a link, and each could wait minutes behind another worktree's library. They now pass through. That is why the script tells them apart by source path; a `[[bin]]` section that moves the binary has to change the script too, and a test says so.

**What the slow days waited for.** On 2026-12-20 the median passing full gate run took 44 minutes, with 2 slots. The box's 8 GiB of swap filled up repeatedly from 12-19 to 12-21 and up to 84% of CPU time was I/O wait, so the compiles holding the slots were paging. The waiting lines in the agents' session logs recorded about 480 waits that day, 195 s at the median and 793 s at the 90th percentile, against 60 s and 320 s the day before. The tests themselves took about 3 minutes, against 2.5. Two test-harness compiles at 8.9 GiB each do not fit beside the agents on a 27 GiB box, so set `DAD_RUSTC_JOBS=1` on a machine of that size. One slot does not remove the queue: with it, and with more swap, the median was still 21 minutes on 12-25 and 12-26.

### Seeing what a run waited for

`cargo xtask affected-checks --run` prints a line after a command that ran for a minute or more and spent a tenth of it or more waiting, and [records the same figures on the command's span](gate-telemetry.md#the-spans):

```
affected-checks: that took 664s, of which (overlapping) 192s waiting for a compile slot, 80s with the machine short of memory; docs/develop/build-gate.md
```

It sets `DAD_GATE_WAIT_LOG` to a temporary file, and both gates append `<pool> <start> <end>` to it, in Unix seconds, for each process that waited. The shortages come from `/proc/pressure` and cover the whole machine, not only this run. A cargo command run by hand has no such file and records nothing.

### The lock, and why a killed build cannot leave a slot held

Each slot is a `flock(2)` lock on a file in the pool, the same mechanism as the link gate. The kernel releases it when the last process holding the open file description exits, SIGKILL and the OOM killer included, so there is no stale-lock state: nothing reads, expires or deletes a slot file. On Linux the script takes the lock with util-linux `flock`. Where there is no `flock`, as on macOS by default, it takes the same kind of lock with `perl`'s `flock`, which macOS ships. The lock is taken on a descriptor of the script's shell and survives both the helper's exit and the `exec` into the compiler; the fast-tier tests run the holding test once with each locker, on a PATH that offers only that one.

The descriptor number is one that was not already open: cargo hands `rustc` its jobserver as inherited descriptors, and reusing one of those numbers would break the compile's job accounting.

### What a waiting compile prints

When every slot is busy, the compile prints one line, and one more when it gets a slot:

```
rustc-gate: waiting for a build slot to compile dot_agent_deck; all 2 in use (pid 812331 in /home/me/code/dot-agent-deck-dispatch-issue-1; pid 812907 in /home/me/code/dot-agent-deck-dispatch-issue-2). DAD_RUSTC_JOBS sets the count; docs/develop/build-gate.md
rustc-gate: got build slot 1 for dot_agent_deck after 214s
```

**On Linux these go to cargo's own stderr, not the compiler's**, through `/proc/$PPID/fd/2`. Cargo captures a compiler's stderr, caches it with that crate's diagnostics and replays it whenever the crate is fresh, so a line on the compiler's stderr would reappear on every later no-op build until the crate next recompiled. Measured with a probe crate: a wrapper's line on its own stderr was printed again by the following no-op `cargo build`, and the same line written to the parent's stderr was not. The write runs under `timeout`, because opening a pipe whose readers have gone blocks.

**It takes that route only when cargo's stderr is a pipe or a terminal.** When it is a regular file opened without append (`cargo … 2>log`, or a tool that captures output to a file), a second descriptor on the file has its own offset: the line lands at the end, and cargo's next write, at its own older offset, overwrites it. The first end-to-end run of this gate lost every waiting line that way, and `rustc_gate_waiting_line_survives_a_parent_writing_to_a_file` now pins it. For a file, and **everywhere without `/proc`, macOS included**, the lines go to the compiler's own stderr, which shares cargo's offset, with the time prepended; a no-op build can replay them until the crate recompiles.

### Where it runs, and where it does not

- **CI: off.** With `DAD_RUSTC_JOBS` unset, a `CI` variable set to anything but `false` or `0` means 0, and GitHub Actions sets `CI=true`, so every job's compiles pass straight through. Two builds in CI do not see that variable: the aarch64 release leg and its PR check run cargo inside a `cross` container, which forwards only the variables it is told to, and the `cross-version` job builds in a namespace that admits an allowlist of variables. In both the gate runs with a pool of its own, private to that container or namespace (`/var/tmp` is a private tmpfs in the build namespace), so it bounds that one build's compiles and nothing else.
- **Native Windows: opt out.** Windows cannot execute the script, so a native Windows build sets `RUSTC_WRAPPER` to the empty string, which cargo reads as "no wrapper" and which overrides the config key. The `build-windows` job already does. `windows-cross-check` runs on Linux, where the wrapper passes through as in any CI job.
- **Nix: opted out.** `flake.nix` sets `RUSTC_WRAPPER = ""` for the same reason it sets the linker to `cc`: its sources contain no `scripts/`, and a Nix build is a single build in a sandbox.
- **`cargo clippy`** puts `clippy-driver` in `RUSTC_WORKSPACE_WRAPPER`, and cargo nests that inside `rustc-wrapper`, so the script sees `clippy-driver <rustc> <args…>` and gates it like a compile. That is deliberate: the incident's `clippy-driver` held 2.1 GB.
- **rust-analyzer is gated**, because its `cargo check` of the main crate is the same large compile. While the slots are busy its diagnostics wait. To exempt it, set `"rust-analyzer.check.extraEnv": { "DAD_RUSTC_JOBS": "0" }` in the editor. rust-analyzer's build-script pass sets its own `RUSTC_WRAPPER` by default (`rust-analyzer.cargo.buildScripts.useRustcWrapper`), which replaces this one for that pass.
- **`cargo fmt`** runs no compiler and is unaffected.
- **`rustdoc` is not gated.** Cargo applies `rustc-wrapper` to `rustc` only, so `cargo doc` and doctests (which nextest does not run) document and compile the crate without a slot.
- **Builds that tests and tools start.** `tests/e2e_version_injection.rs` runs a nested `cargo build` of the binary, and `cargo docs-screenshots` builds through cargo; both inherit the environment, so in CI they pass through and on a developer's machine their compiles of the main crate take slots like any other, and wait while other worktrees hold them. [The cross-version harness](cross-version-harness.md) builds in its namespace with a pool of its own, as above.
- **No deadlock.** A slot is taken by one compiler process, and nothing that holds one waits for another: the main crate's build script runs before its compile, and a test that runs cargo runs after its build finished. A compile that holds a slot may wait for a link slot, but nothing holding a link slot waits for a compile slot.

### A wrapper you already use (sccache)

`RUSTC_WRAPPER` in the environment replaces the config key, so `RUSTC_WRAPPER=sccache` turns the compile gate off without a word. So does a `build.rustc-wrapper` in a personal `~/.cargo/config.toml`, in the other direction: the repository's config wins, so inside this repository that wrapper stops running. Set `DAD_RUSTC_WRAPPER=sccache` instead, and the gate chains it: it runs as `sccache <rustc> <args…>` for every crate, and for the main crate only after a slot is taken. A chained wrapper is run with the slot's descriptor closed and the script's shell holds the slot until it returns, because a server that sccache starts on its first use would otherwise inherit the descriptor and hold the slot for as long as the server lives.

### How it degrades

As with the link gate, nothing the compile gate meets may fail a build or hang one. Each of these compiles the crate **ungated** instead:

- `DAD_RUSTC_JOBS` of `0` or `off`, a value that is not a number (it says so), or one above 64;
- neither `flock` nor `perl` on `PATH`;
- a pool directory that cannot be created, is not a directory, is not writable or is not owned by the user (`/var/tmp` is world-writable, so another user could create the path first);
- a slot path that is not a plain file, a FIFO above all, since opening one for writing blocks until a reader appears;
- no free descriptor number between 3 and 9;
- a locker that fails rather than reporting the slot busy;
- a wait longer than `DAD_RUSTC_GATE_WAIT` seconds (default 3600), after which it says so and compiles anyway. An hour is far longer than a queue of main-crate compiles should take, so the budget bounds a pool wedged by a bug rather than ordinary contention.

**`scripts/rustc-gate.sh` itself is a build input**, like `link-gate.sh`: a copy of the tree without it fails every compile with `could not execute process`, which is why `flake.nix` opts out rather than relying on its fileset.

### Escape hatches

| variable | effect |
| --- | --- |
| `DAD_RUSTC_JOBS=0` | compile every crate ungated: the kill switch |
| `DAD_RUSTC_JOBS=N` | allow N concurrent compiles of the main crate instead of 2 |
| `DAD_RUSTC_WRAPPER=<program>` | chain another wrapper, such as `sccache`, in front of the compiler for every crate |
| `DAD_RUSTC_GATE_WAIT=<seconds>` | how long a compile may wait for a slot before compiling ungated (default 3600) |
| `DAD_BUILD_GATE_DIR=<path>` | the pools' base directory, shared with the link gate; this gate's pool is `<path>/rustc` |
| `RUSTC_WRAPPER=` (empty) | cargo's own override: no wrapper at all, for a native Windows build or a sandboxed one |

### Adding it changes nothing in an existing `target/`

Measured on a probe crate with one dependency: built with no wrapper, then with a passthrough wrapper set in `.cargo/config.toml`, then with none again, the second and third builds were fresh. Cargo sends its `rustc -vV` probe through the wrapper too, and the script passes it through unchanged, so a worktree that merges the change does not rebuild because of it. A build already running when the change arrives keeps the configuration cargo read when it started, and so stays ungated until it finishes; the next cargo command picks the gate up.

### How it relates to the dispatch-side memory cap

The cap on building units a dispatcher may start (`MemTotal / 7 GiB`, issue #2665) was sized for a machine where nothing bounded these compiles, so N building units could mean N concurrent compiles of the main crate. Once every worktree on the machine carries this gate, and nothing in the units' environment switches it off (`RUSTC_WRAPPER`, `DAD_RUSTC_JOBS=0`, or `CI` with the count unset), they mean at most `DAD_RUSTC_JOBS` of them, and more units queue for slots, visibly, rather than stack. That lets the count give way to a headroom check rather than disappear: dependency compiles, links beyond the link pool's bound and the agents themselves are not gated by this, units started together still peak together in their dependency compiles, and a memory reading taken while a slot is free does not yet include the compile that may take it. The `dispatch-base` skill's memory check has the rule: one unit at a time, and memory for each compile slot not yet in use on top of the 7 GiB floor. A worktree carries the gate when its `.cargo/config.toml` names `rustc-gate.sh`; one cut from a `main` older than the change does not, and its compiles are not counted in the pool until it merges `main`.

## Not doing the work twice: debug info, sccache, a shared target directory, seeded worktrees

Issue #863 listed four candidate mitigations and shipped two, the cross-worktree cap and the link-parallelism bound, which turned out to be the same mechanism at the right granularity. Issues #864 and #927 asked for the rest to be measured rather than assumed: `sccache`, a shared `CARGO_TARGET_DIR`, pre-warmed dispatch worktrees, and debug info, which #863 did not list. The gate is about not doing the work all *at once*; these are about not doing it *twice*, so none of them would remove the need for a bound.

**The outcome: split debug info is on for Linux, and the other three are declined.** `.cargo/config.toml` passes `-C split-debuginfo=unpacked` for `x86_64-unknown-linux-gnu`, which roughly halves a target directory and the largest link's memory while gdb still shows local variables. Issue #2670 later reduced the debug info itself: dev and test builds now carry line tables for the workspace and none for dependencies ([below](#line-tables-only-since-issue-2670)), which gives up gdb's variables by default in exchange for a smaller compile and a smaller `target/`. A shared target directory and seeding a worktree from a warm one turned out to reuse nothing across worktrees as the repository is configured today, and the first would cost more than it saved even if it did. `sccache` can share dependencies between worktrees, and costs more than that saves.

Except where a subsection gives its own date, this was measured on 2026-10-23/24 on the 16-core / 62 GiB dev box, in a devbox shell (nixpkgs `rustc` 1.99.0, links by mold), sharing the box with other dispatched units throughout. Each number below carries the load average it was measured at; the wall-clock numbers move by about 20% with that load, and the sizes and memory peaks barely move at all. Peak link memory comes from running each link under `/usr/bin/time` with mold's `--no-fork`, through a `DAD_LINKER` wrapper, the same method as issue #906's mold measurement.

### What a fresh dispatch worktree's first gate costs

Issue #927 noted that this had been inferred from the dependency count rather than measured. A fresh worktree's first Rust gate, at the default `debug = 2`, measured over seven cold `cargo clippy` runs and six cold test builds. Some ran through `sccache`, whose compiles run under its server and so escape `/usr/bin/time`, so the CPU column comes from the runs without it:

| half | wall | CPU (user + sys) | units | `target/` afterwards |
| --- | --- | --- | --- | --- |
| `cargo clippy --workspace --all-targets --features e2e,e2e-live` | 2:33–3:39 | 1,389–1,570 s | 494 | 3.9 GB |
| `cargo nextest run --workspace --no-run` (the build half of `cargo test-fast`) | 5:10–6:00 | 2,765–2,771 s | 453 | 41 GB for both halves |

So a cold first gate is about **8 to 9.5 minutes of wall time and about 4,300 CPU-seconds** before any test runs (load averages 2–17 across those runs). The test run itself adds about 80 seconds.

**Most of that wall time is not the ~600 dependencies.** A worktree seeded with every dependency already built (the last subsection) recompiled only 12 units and still took 2:18 + 4:24 against 2:38 + 4:41 cold. The critical path is the workspace's own crates, the main `dot-agent-deck` library above all, and the ~260 links after it, so a lever that only skips the dependencies saves CPU but little wall time.

### Debug info

Each setting was measured as a cold test build into its own fresh target directory, then as a relink of every test binary after touching `src/lib.rs`, the per-task cost #863 measured. The cold builds ran at load averages of 7–28; the relinks ran three times each, interleaved, at 10–70. The default's cold build ran after `cargo clippy` had built the 41 build scripts and proc macros the two share, which gives it a small head start over the others:

| setting | `target/` after a test build | cold test build | relink of every test binary | link memory, mean / largest |
| --- | --- | --- | --- | --- |
| `debug = 2`, the default | 37 GB | 5:45 | 1:22–1:27 | 607 / 3035 MiB |
| line tables for dependencies only, `debug = 2` for the workspace | 30 GB | 5:37 | 0:54–1:24 | 505 / 2200 MiB |
| `debug = 1` | 22 GB | 5:04 | 0:55–1:16 | 397 / 1890 MiB |
| `debug = "line-tables-only"` | 15 GB | 4:21 | 0:46–1:04 | 318 / 1451 MiB |
| `debug = 2` with `split-debuginfo = "unpacked"` | 17 GB | 6:04 | 1:02–1:21 | 334 / 1551 MiB |

Line tables for the dependencies alone buy little because most of a test binary's DWARF is the workspace's: generic code from `tokio`, `serde` and the rest is instantiated inside the workspace crates and carries their debug level.

**`split-debuginfo = "unpacked"` was the one adopted then, because it keeps the debugger.** rustc writes each object's DWARF to a `.dwo` file next to it and the linker no longer copies it into each binary, so the disk and link-memory savings come close to `line-tables-only`'s while the full debug info stays on disk for a debugger to read. Checked on a probe binary with gdb 17.2: with split debug info `break` and `print v` show the local variable as before, and with `line-tables-only` gdb answers `No symbol 'v' in current context`. A panic's backtrace keeps `file:line` under all three. `cargo test-fast` passed in full under both `unpacked` and `line-tables-only` (7671 passed, 2 skipped), so nothing in the fast tier depends on the debug info being inside the binary.

It is set as a Linux `rustflags` entry rather than in `[profile.dev]` because rustc accepts `unpacked` only on some targets: its target spec lists `packed` alone for Windows MSVC, and `rustc --target x86_64-pc-windows-msvc -C split-debuginfo=unpacked` fails with `` `-Csplit-debuginfo=unpacked` is unstable on this platform ``. On macOS `unpacked` is already the dev default. `cargo_config_splits_debuginfo_for_the_linux_triple_only` in `xtask/linkage-check/src/build_gate.rs` keeps it scoped. A `RUSTFLAGS` variable in the environment replaces the table's `rustflags`, so setting one turns this off for that build. Adding the flag changes every rustc command line, so each existing target directory pays one full rebuild, and CI's `Swatinem/rust-cache` keys include `.cargo/config.toml`, so the CI caches rotate once as well.

The flag reaches CI's Linux jobs too, and changes nothing in the e2e archive: GitHub Actions builds it at `CARGO_PROFILE_DEV_DEBUG=0`, which leaves no debug info to split.

### Line tables only, since issue #2670

Issue #2670 came from an out-of-memory kill on 2026-12-05 with four compiles of the main crate running at once, and asked whether the debug info was what made each one so large. Since then `Cargo.toml` sets:

```toml
[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
debug = false
```

`[profile.dev]` covers test builds too, because cargo's `test` profile inherits from it. The workspace's own crates, the desktop's included, carry line tables; every dependency carries none.

**What it measured.** Each setting was a cold `cargo nextest run --workspace --no-run` into its own fresh target directory, then `cargo nextest run --workspace --features e2e --no-run` into the same one, on 2026-12-06 on the 16-core / 27 GiB box, in a devbox shell (nixpkgs `rustc` 1.99.1, links by mold), with split debug info on, sharing the box with other dispatched units throughout. Each `rustc` ran under `/usr/bin/time` through `DAD_RUSTC_WRAPPER`, which the compile gate runs after it has taken its slot, so a compile's time is its own and not the queue's. Links were measured as above.

| setting | `target/` after the test build | after the e2e build too | main crate's unit-test compile: peak / CPU | main library compile: peak | all `rustc` CPU, test build | link memory, mean / largest |
| --- | --- | --- | --- | --- | --- | --- |
| `debug = 2`, the default before | 31.1 GB | 74.9 GB | 10.7 GiB / 522 s | 5.0 GiB | 2,129 s | 372 / 2051 MiB |
| `debug = "line-tables-only"` | 23.0 GB | 56.3 GB | 9.8 GiB / 293 s | 4.4 GiB | 1,519 s | 337 / 1712 MiB |
| the same, with `debug = false` for dependencies (adopted) | 19.2 GB | 45.3 GB | 9.5 GiB / 421 s | 4.0 GiB | 1,891 s | 298 / 1558 MiB |

The adopted row's test build ran at load averages of 8 to 32, against 5 to 22 for the other two, which is why its CPU column reads above the middle row's: CPU time grows under contention, and the controlled runs below put it below the default. The e2e build's link memory, mean / largest, was 878 / 1924, 777 / 1812 and 718 / 1772 MiB in the same order.

**The compiler's peak memory moves less than the rest.** A cold build's peak for the main crate depends on how many other crates are compiling at that moment, as well as on its own settings: the e2e build's unit-test compile peaked at 8.9 GiB at the old default and at 9.8 and 9.5 GiB under the other two. So the two main-crate compiles were also measured on their own: dependencies built, the crate's incremental cache emptied, `src/lib.rs` touched, and `cargo test --lib --no-run` run, three times per setting (the cold build into a fresh directory, then two reruns):

| setting | unit-test compile: peak / CPU | library compile: peak / CPU | main binary's link: peak |
| --- | --- | --- | --- |
| `debug = 2`, the default before | 9.5–11.0 GiB / 366–426 s | 4.8–5.1 GiB / 154–285 s | 1.81–1.92 GiB |
| adopted | 9.4–9.7 GiB / 311–390 s | 4.2–4.4 GiB / 121–136 s | 1.46–1.60 GiB |

That is about 12% off each compile's peak, and less CPU. **The debug info was not what made the compile large**: the unit-test compile of the main crate stays around 9.5 GiB without most of it, which is why the [compile gate](#the-compile-gate-concurrent-compiles-of-the-main-crate) still matters. Turning incremental compilation off does not help either: with `CARGO_INCREMENTAL=0` the same compile peaked at 10.4 GiB.

**What a backtrace keeps.** A panic's own `file:line` is compiled in whatever the debug level. In a `RUST_BACKTRACE=1` backtrace, a frame compiled in the workspace keeps its `file:line`, and so does generic dependency code the workspace instantiates, such as `tokio`'s `block_on` called from a test. A frame compiled inside a dependency shows its function name and no `file:line`: a panic raised from `tokio`'s blocking pool showed `<tokio::runtime::blocking::pool::Inner>::run` with no location.

**What a debugger loses, and how to get it back.** With line tables only, gdb can step and break by line but has no variables to show (`No symbol 'v' in current context`, measured in the section above). For a build you want to debug:

```sh
# full debug info for the workspace's crates
CARGO_PROFILE_DEV_DEBUG=true cargo build

# and for dependencies as well
CARGO_PROFILE_DEV_DEBUG=true cargo build --config 'profile.dev.package."*".debug=true'
```

The variable alone leaves dependencies at `debug = false`, because a `[profile.dev.package."*"]` setting wins over the profile's own; `--config` sets that table for one build. Either override changes every affected unit's fingerprint, so the first such build recompiles them, and so does the next build without it. Split debug info applies to these builds as it did before.

**CI.** The Linux `test` job and the macOS jobs of the time already built with `CARGO_PROFILE_DEV_DEBUG=line-tables-only`, and `e2e-build` with `0`, so for them the workspace's setting is unchanged; what changes is that their dependencies now carry no debug info. The dev builds in jobs that set nothing, such as `desktop-driver`'s `cargo build` and `pnpm tauri build --debug` and the branch build inside `cross-version`, now carry line tables instead of full debug info. Changing the profile rotates every `Swatinem/rust-cache` key that hashes `Cargo.toml`, so each cache rebuilds once. Issue #2848 later moved `build-macos` to `0` as well ([why](ci-on-demand.md#why-build-macos-is-one-job)).

**Merging it rebuilds every worktree.** The debug level is part of a crate's fingerprint, so after it lands each worktree's next build recompiles every crate it builds for the target, the workspace's and every dependency's; only build scripts and proc macros, which cargo already builds without debug info, can be reused.

### `sccache`

**Declined everywhere.** It can share the dependencies, which are under a third of a cold test build's CPU. It never caches a test harness, and passing each one through makes it dearer. Measured on 2027-01-02 (issue #3123) with `sccache` 0.23.0 and a cache on the local disk, on one of GitHub's 4-core runners, outside a devbox shell, with the official Rust 1.100.1. Medians of three rounds, each of them `cargo test-fast --no-run`, at load averages of 4.7 to 6.7 with nothing else running:

| build | wall, without / with | CPU, without / with |
| --- | --- | --- |
| a second checkout at the same commit, full cache | 337 s / 310 s | 919 s / 746 s |
| a second checkout at a later commit, full cache | 328 s / 302 s | 882 s / 749 s |
| filling an empty cache | 337 s / 388 s | 919 s / 1,060 s |
| after a one-line edit in `src/ui.rs` (nine pairs) | 266 s / 275 s | 479 s / 553 s |

Equal builds differed by up to 13% in CPU and 18% in wall time (32% for the edits), so only the CPU columns are firm.

| place | the number that decides |
| --- | --- |
| a developer's box with many worktrees | a full cache saves about 110 CPU-seconds in a new worktree, and each one-line edit then costs about 70 more, so the gain is gone after two edits. Carried over from the runner, not measured on the box |
| CI | `Swatinem/rust-cache` already restores the dependencies, the part that gains. The cache would need another 544 MiB for the test build, and the repository's caches held 10.35 GB on 2027-01-02, against a limit of 10 GB |
| a contributor with one checkout | about 15% more CPU per edit, and nothing back while `target/` is there |
| agent pods | 13% less CPU at a later commit, against 42% for [a dependency layer in the image](#what-an-image-for-agent-pods-should-carry) |

**A remote cache adds two conditions, and did not meet the first:**

- **Without the cache, a build must go on as an ordinary one.** With the remote cache (a local redis) unreachable from the start, the build failed after 11 seconds. With the cache gone a minute into the build, it crawled: 490 of 1,055 compiles were done when it was stopped after 20 minutes, and `SCCACHE_IGNORE_SERVER_IO_ERROR=1` did not help. A check before the build answers the first case and not the second. A cache on the local disk does go on: builds passed with the server killed and with the cache directory deleted.
- **Nothing private may be in it.** Two made-up secrets in the build's environment were not found in the entries, and the file names are hashes. The home directory was in 702 of 920 entries, and on a person's machine it contains their user name. Besides, whoever can write to a shared cache can put code into other people's builds.

**What would make it worth another look:** `sccache` caching test harnesses, or passing them through at no cost; or builds that start without a `target/` so often that dependencies dominate, where an image cannot carry them. A wrapper that sends only the dependencies through `sccache` would avoid the cost per edit; by calculation it saves about 160 CPU-seconds per new checkout, less than half of the dependency layer's 368. For a remote cache, it would also have to survive the cache going away during a build.

To measure it again, these settings decide the result:

- **`DAD_RUSTC_WRAPPER=sccache`**, so the [compile gate](#a-wrapper-you-already-use-sccache) stays in front.
- **`SCCACHE_CLIENT_SIDE=1`.** Without it rustc runs under the `sccache` server, and on a probe it outlived a killed cargo whose compile slot was already free.
- **`SCCACHE_MAX_FRAME_LENGTH=1073741824`** (bytes, 1 GiB). At its default of 8 MiB, client-side mode did not store six large crates, `gtk` and the main library among them, and the statistics did not show it.
- **`SCCACHE_BASEDIRS`** with every checkout, and **`SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS=CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH`**. On a probe there were no hits between checkouts without the first, and with the first alone a hit carried the other checkout's path. With both, the main library misses in another checkout even at the same commit, because it reads `CARGO_MANIFEST_DIR`; that miss is wanted.
- **`SCCACHE_ALLOW_INCREMENTAL=cache`, `SCCACHE_CACHE_PROC_MACROS=1`, `CC="sccache cc"` and `CXX="sccache c++"`**, which cache more than the defaults do.

An earlier trial, 0.18.0 in October 2026, had no Rust hit between worktrees at all.

### Why nothing is reused across worktrees today

The `linker` key in `.cargo/config.toml` is a relative path, which cargo resolves against each checkout, so each worktree compiles with `-C linker=<its own path>/scripts/link-gate.sh`. That path evidently enters every unit's fingerprint, as three measurements show. Copying a warm target directory from one worktree into another and building there recompiled all 494 + 453 units and grew the copy to 77 GB. On a probe crate with a dependency, the same setup recompiled even the dependency in the second worktree, and with `linker = "cc"` it reused everything. So as configured, every artifact belongs to one worktree, whether the worktrees share a target directory or seed from one another. `sccache` can be told to ignore that path ([above](#sccache)).

That is a property of the gate's design: each worktree runs its own copy of the script, which is what makes a checkout's gate the code that checkout contains. Making the path identical in every worktree would change that, and that would only pay off if one of the levers below were worth having.

### A shared `CARGO_TARGET_DIR`

Cold `cargo clippy` in N worktrees on different commits started together, once with a target directory each and once with one shared:

| | separate target directories | one shared | `target/` total, separate / shared |
| --- | --- | --- | --- |
| N=2 | 221 s for both | 360 s: the second waited for the first's lock, then recompiled all 494 units | 7.6 GB / 7.6 GB |
| N=3 | 291 s for all three | 528 s: the builds ran one after another and each recompiled all 494 units | 12 GB / 11 GB |

Load averages rose from 4 to 20 during the N=2 pair and from 7 to 31 during the N=3 one. With nothing reusable, sharing a target directory serialises the builds and saves no disk.

**With a stable linker path it would be incorrect, not just slow.** Two worktrees of a probe crate on different commits, sharing one target directory, with the second checked out before the first built: building the second compiled nothing and produced the first commit's binary, with the first worktree's `CARGO_MANIFEST_DIR` compiled in. Cargo judges a workspace crate's sources by their mtimes against the artifact's, and an earlier checkout's sources are older than another worktree's newer build. A shared target directory is therefore declined on correctness grounds as well as on lock contention. Worktrees with different feature sets were not tested: cargo folds the feature set into each artifact's metadata hash, so those get separate files, and the decision does not rest on them.

### Pre-warmed (seeded) worktrees

To measure the best case, the linker path was made the same in two worktrees through `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER`, split debug info on. One worktree built cold, and its target directory was copied into a worktree six commits older, after touching that worktree's tracked files:

| | cold | seeded |
| --- | --- | --- |
| `cargo clippy` | 2:38, 1,408 CPU-s, 494 units | 2:18, 795 CPU-s, 12 units |
| test build | 4:41, 2,171 CPU-s, 453 units | 4:24, 1,563 CPU-s, 12 units |
| copying the 21 GB seed with `cp -a` | | 22 s with the seed in the page cache (the 44 GB `debug = 2` directory took 204 s) |

Load averages were 2–10 throughout. Seeding saves 28–44% of the CPU and 6–13% of the wall time, and costs a seed's worth of disk per worktree.

It also has two ways to go silently wrong, both measured on the probe crate:

- **A seed newer than the checkout serves stale code.** Seeded with `cp -a` into a worktree checked out before the seed was built, the build compiled nothing and ran the seed's commit; checked out after, it rebuilt correctly. A plain `cp -r` resets every mtime to the copy time, and served stale code even in a worktree checked out after the seed was built. Touching the new worktree's tracked files after seeding, as the run above did, forces the workspace crates to rebuild.
- **A hardlinked seed (`cp -al`) is corrupted by the build that uses it.** It copies instantly, but cargo rewrites fingerprint and dep-info files in place, so two interrupted builds in the seeded worktree changed 857 files in the original target directory.

**Declined for now.** The wall-time saving is small for the reason the first subsection gives, and getting the CPU saving needs three things: a linker path that is the same in every worktree, a seeding step in `dot-agent-deck dispatch`, and a protocol that keeps the seed older than the checkout. Re-open it with numbers if concurrent cold starts make CPU, rather than wall time or memory, the constraint on the box.

### What an image for agent pods should carry

A new agent pod that starts without a `target/` pays for a cold build. No image for such pods is in this repository. One should carry:

- **The official Rust toolchain and mold, in the versions the devbox shell has** ([the toolchain](rust-toolchain.md), [the linkers](#which-linker-each-environment-uses)). Another toolchain makes the dependency layer useless, because cargo's fingerprints include the compiler.
- **A dependency layer**: a `target/` that holds the built dependencies and none of the workspace's own crates.

To make the layer, check the repository out at the path the pod will work in, run `cargo test-fast --no-run`, then `cargo clean --workspace`, and keep `target/`. In the pod, check out the wanted commit **at that same path**, because [the linker's path is part of each fingerprint](#why-nothing-is-reused-across-worktrees-today). The layer holds no workspace crate, so those are compiled from the pod's own checkout, and the stale-code hazard of a seeded worktree does not arise for them.

Medians from the same runs as [the `sccache` numbers](#sccache), three builds each except where noted:

| build | wall | CPU |
| --- | --- | --- |
| a later commit, from nothing | 328 s | 882 s |
| a later commit, with the layer | 257 s | 515 s |
| a later commit that also bumps `thiserror`, from nothing (one build) | 350 s | 885 s |
| the same, with the layer | 266 s | 549 s |

Per round the layer saved 41–43% of the CPU and 14–28% of the wall time at the later commit. It took 1.8 GB unpacked, against 14.9 GB for the whole `target/`. The bump recompiled 31 of 593 dependency units, so the layer survives small changes to `Cargo.lock`.

**What was not measured:** anything in a pod, the time to pull the larger image, and a layer for `cargo clippy`. Clippy builds most dependencies as units of its own, not the test build's, so a pod that runs the gates would need the clippy command run before the clean as well.

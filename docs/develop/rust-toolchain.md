# The Rust toolchain of the devbox shell

`devbox shell` takes rustc, cargo, clippy and rustfmt from `rust-official/flake.nix`, which downloads the official release archives from `static.rust-lang.org`, the host rustup downloads from, and pins each by its SHA-256. CI installs the same version through `dtolnay/rust-toolchain`.

## Why not nixpkgs' packages

nixpkgs builds rustc from source. The official binaries are also optimised after linking with BOLT, and nixpkgs' are not. At the same version, commit, flags and linker, the official build needs clearly less CPU time (issue #3123, measured on 2027-01-01 with Rust 1.100.1 on the 16-core / 27 GiB box, which was shared with other work throughout):

| compile | nixpkgs, CPU | official, CPU | difference | mean load during each compile |
| --- | --- | --- | --- | --- |
| main crate, library and test harness, pair 1 | 398 s | 275 s | −31 % | 11.5 and 3.6 against 21.9 and 4.0 |
| the same, pair 2 | 444 s | 269 s | −39 % | 32.2 and 9.3 against 7.0 and 4.0 |
| the same, pair 3 | 476 s | 268 s | −44 % | 12.3 and 8.6 against 8.2 and 4.9 |
| main crate, release library and binary, pair 1 | 671 s | 468 s | −30 % | 7.6 and 7.2 against 6.6 and 11.4 |
| the same, pair 2 | 715 s | 467 s | −35 % | 15.0 and 10.4 against 13.0 and 9.4 |
| `regex-syntax` alone, mean of six | 6.60 s | 4.11 s | −38 % | about 4 throughout |

Where the load was low and alike on both sides, wall time fell by about a third too: 191 s to 129 s for the harness, 144 s to 97 s for the release library. **Incremental builds are not settled**: after a one-line edit the official build used less CPU in two pairs and more in two others, on a box whose load kept changing.

That BOLT explains the whole difference is an inference. The two also differ in their LLVM patch version, and whether they differ in PGO or LTO was not established.

## How it is supplied

- `rust-official/flake.nix` names the version (`rustVersion`) and unpacks the five archives into one prefix. On Linux it also points the binaries at the glibc and libraries in `/nix/store`, so they run on NixOS as well as on other distributions. That costs no speed: in the last row above, rustup's unpatched copy took 4.10 s.
- The same file holds the hashes (`pins`), for the three systems the devbox shell supports: `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`. CI's `devbox` job covers the first only. The arm64 Linux package has been built and run under emulation (`qemu`), never on a real machine: a proc macro, a build script, clippy and a program linked against a library in the store all worked. The macOS one has only been evaluated.
- It also names a nixpkgs by revision, used for unpacking and patching. It is the revision `tauri-deps/flake.lock` has, so a shell fetches one nixpkgs for both. `rust-official/flake.lock` records the same revision.
- **All of that is in `flake.nix` on purpose.** devbox looks at a local flake's `flake.nix` alone to decide whether a shell is up to date (checked in devbox 0.23.1). With a hash or a nixpkgs revision in another file, a checkout would keep its old toolchain after that file changed, and re-entering the shell or running `devbox install` would not help. `scripts/check-pin-lockstep.sh` fails when an input moves out.
- `scripts/check-pin-lockstep.sh` also requires each of the five components for each of the three systems, from a list of its own.
- `scripts/devbox-check-rust.sh`, which CI's `devbox` job runs, checks that each Rust tool comes from the store path the flake gives now and not from an earlier build of the same version, that rustc loads a proc macro built in the shell, that a program linked against a library in the store runs, and that rustc's glibc is not older than the shell's.

`rust-overlay` and `fenix` would supply the same binaries. Each is one more repository to trust and to keep locked, for what is five archives per system here.

The standard library's sources (`rust-src`) are not included, and nixpkgs' rustc did not have them either. `rust-analyzer` needs them to jump into `std`.

## Raising the version

Renovate raises every copy of the version in one pull request: the workflows, `Cargo.toml`'s `rust-version` and `rustVersion` here. It cannot compute the hashes, so **that pull request arrives red**, and `scripts/check-pin-lockstep.sh` names the step that is missing:

```sh
scripts/update-rust-hashes.sh
```

It writes the hashes into `rust-official/flake.nix`; commit that. When it cannot do that safely it fails and leaves the file as it was. It reads them from the release's own manifest, so it needs the network and installs nothing.

**New hashes are trusted because of where they come from.** The script downloads the manifest over HTTPS from `static.rust-lang.org` and does not check its signature. It ignores `~/.curlrc`, so a setting there cannot turn off the certificate check. Once committed, a hash protects each later download, but it says nothing about whether the manifest was genuine when the script ran. CI's `dtolnay/rust-toolchain` installs from the same server, so this adds no party to trust. It does need a look in review:

- the diff changes the version, the release date and the fifteen hashes, and nothing else;
- the release date is the one the Rust project announced;
- a hash that changes while the version stays the same is a reason to stop, because a published release does not change. The script refuses to write one unless it is given `--accept-changed-hashes`;
- the reviewer runs the script too, from another network where possible, and gets the same file.

Renovate still offers a version only once nixpkgs carries it. This shell could follow sooner, but the root `flake.nix` builds with nixpkgs' rustc, and `rust-version` makes cargo refuse an older one.

## Moving nixpkgs

Needed when `scripts/devbox-check-rust.sh` says rustc runs on an older glibc than the shell, and sensible together with a change of `tauri-deps/flake.lock`. Put the new revision in `inputs.nixpkgs.url`, then run `nix flake lock path:rust-official` and commit both files. Existing checkouts get the new build when their shell is next entered.

Renovate does not open a pull request for it: its `nix` manager is off by default and `renovate.json` does not turn it on. If somebody does, a weekly lock refresh leaves this lock alone, because the revision is fixed in `flake.nix`. Should a pull request change the lock by itself anyway, `scripts/check-pin-lockstep.sh` fails it.

## What else to know

- **Linking**: the official rustc for x86_64 Linux asks for its own bundled lld, which does not work for the desktop crate in a Nix shell. On x86_64 Linux, `scripts/link-gate.sh` removes the request ([which linker each environment uses](build-gate.md#which-linker-each-environment-uses)). A cargo project outside this repository does not go through that script.
- **Each worktree rebuilds once** when its shell moves to another toolchain, because cargo's fingerprints include the compiler.
- **A shell entered before the change keeps the old toolchain.** Leave every nested devbox shell and enter a new one.
- **An image for a fresh machine**, such as an agent pod, should carry this toolchain too: [what it should carry](build-gate.md#what-an-image-for-agent-pods-should-carry).
- **The root `flake.nix`** (`nix build`, `nix run`, the overlay, `nix develop`) still uses nixpkgs' rustc.

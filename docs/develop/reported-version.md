# Where the reported version comes from, and how to inject it

> **Developer / maintainer reference.** Not published. Read it when a build reports the wrong version, when you package DOT Deck (`dot-agent-deck`), or when you change `build.rs` or how a workflow passes a version. When the version number moves is [`versioning.md`](versioning.md#the-0x-bump-policy)'s subject.

**No manifest stores the released version.** `Cargo.toml`, `desktop/src-tauri/Cargo.toml`, `desktop/package.json` and `desktop/src-tauri/tauri.conf.json` all carry the placeholder `0.1.0`; do not bump them. The daemon, the TUI and the desktop app get one version, injected from the release. The tracked file that does carry it is `flake.nix`, because Nix cannot see tag names, and `tag-release.yml` updates that pin.

## The resolution order

`build.rs` emits two compile-time variables: `DAD_VERSION`, the SemVer string behind `--version` and the upgrade checks, and `DAD_BUILD_ID` (`<version>-g<short-sha>[-dirty]`), which the TUI's startup handshake compares. Each is resolved in this order (issue #250):

1. a valid `DAD_VERSION` or `DAD_BUILD_ID` in the build environment;
2. git: `git describe --tags --abbrev=0` and `git rev-parse --short HEAD`;
3. the placeholder: `0.1.0+unknown`, and `<version>-unknown` for the build id.

Step 2 fails without git metadata or tags: a source tarball, a shallow clone, `cargo install --git`, a sandboxed Nix or distribution build. Build those with the real version:

```sh
DAD_VERSION=1.2.3 DAD_BUILD_ID=1.2.3-nixpkgs cargo build --release
```

## Rules and traps

- **An invalid injection is ignored with a `cargo:warning`, and the build goes on to the next step.** It does not fail. So a workflow must validate the version before it passes it on.
- **`DAD_VERSION` must be valid SemVer** after a leading `v` and surrounding whitespace are removed. The check uses the same parser as `src/version.rs`, which would otherwise panic at startup. `1.2`, `1.2.3.4` and `01.2.3` are rejected.
- **`DAD_BUILD_ID` is one line of ASCII letters, digits, `.`, `-`, `+` and `_`.** Cargo reads build-script output line by line, so a newline in a value could add a second directive. The same check applies to every value `build.rs` emits.
- **`+unknown` means the build could not determine its version** (issue #326). A bare `0.1.0` is a real release. Test for the mark with `version::is_unknown_version`. Upgrade offers and `remote add` / `remote upgrade` treat a marked version as unknown and do not order it. SemVer precedence ignores the mark, so older builds, and the hook-pin comparisons in `src/hook_binary.rs`, still order it as `0.1.0`.
- **A local build can report an old version after a tag changes.** Cargo reruns `build.rs` when one of the files that `git_watch_paths` picks changes. It picks none for the sake of the tags, so adding, moving or deleting a tag without a commit or switch after it can leave `DAD_VERSION` as it was; `touch build.rs` forces it. On a branch with a HEAD reflog, which is git's default, that includes a change that reaches only `packed-refs` (issue #3123). Release builds inject the version, and cargo does watch the two variables, so they are not affected.
- **CI checkouts are shallow and have no tags.** The jobs that run what they build take `DAD_VERSION` from `ci.yml`'s `changes` job, which reads the newest release tag. Without it, tests such as `remote upgrade` with no `--version` fail on an unknown version. Lint-only jobs build without it.

## In the release workflow

`release.yml`'s `prepare` job validates the version and passes it to the builds as `DAD_VERSION`. On a dispatch from `main` the tag does not exist yet, so without the injection an artifact would carry the previous release's version. The cross-compiled and Windows builds check that the built binary carries the version (`.github/scripts/verify-baked-version.sh`), and the desktop leg checks that it reached the package's file name.

If you edit the validation in `prepare` or `tag-release.yml`, keep two properties. It must be at least as strict as `semver::Version::parse`, including the digit limit that keeps each core field inside a `u64`, so that nothing it accepts is rejected later. And it sets `LC_ALL=C` and spells its character classes out, because a range such as `[0-9]` in a bash regular expression follows the locale and once let `1.2.3-é` through.

## Where the code is

The resolution is in `build_version_resolve.rs` at the repository root, as pure functions that both `build.rs` and `tests/build_version.rs` compile, because `cargo test` cannot reach code inside a build script. The git commands and the `cargo:` lines are in `build_version_emit.rs`, which `build.rs` and core's `src/build.rs` share, so that both library crates carry the same values. Keep it a module and not an `include!`: rustfmt does not follow `include!`, so the file would escape the format check. `lifecycle/version/001` (`tests/e2e_version_injection.rs`) rebuilds the binary with the variables set.

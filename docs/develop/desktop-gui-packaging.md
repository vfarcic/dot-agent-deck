# The desktop app: bundling and publishing it

Read this before you bundle the app or change the release jobs that build, attest or publish it. Signing and notarization are in [desktop-signing.md](desktop-signing.md), the app's own upgrade in [self-upgrade.md](self-upgrade.md), and how a release is cut in [release-process.md](release-process.md).

## Bundling locally

`pnpm bundle:app` in `desktop/` builds the matching `dot-agent-deck` as a Tauri sidecar and then the native `.app` (`--bundles app`). For a `.deb`, run `pnpm tauri build --config src-tauri/tauri.bundle.conf.json --bundles deb`.

- **Pass the overlay config.** `bundle.active` is `false` in `tauri.conf.json`, so that ordinary `cargo` runs do not need generated binaries, and only `tauri.bundle.conf.json` turns it on. A build that loses its `--config` produces no bundle **and still exits 0**.
- On Linux the `.deb` bundler also needs `patchelf`, `fakeroot`, `file` and `desktop-file-utils`. They are not in `devbox.json`, because no gate uses them.
- In a `devbox shell`, do not export `LD_LIBRARY_PATH` ([why](desktop-gui.md#linux-system-libraries)).
- `tauri.conf.json` says version `0.1.0`, a placeholder like the one in `Cargo.toml`. The release job merges in the real version and fails when no output file name carries it.

## What a release publishes

Each release publishes a `.dmg` for macOS arm64 and a `.deb` for Linux x86_64, as `dot-agent-deck-desktop-<platform>.<ext>`, with `checksums-desktop.txt`. The same files are also published under the old `-alpha-` names, which apps installed before the rename still ask for ([self-upgrade.md](self-upgrade.md#the-desktop-assets-old-names) says until when).

**These jobs in `release.yml` build and publish them.** `xtask/linkage-check/src/release_workflow_wiring.rs` asserts their wiring, because the workflow otherwise runs only on a tag.

| Job | Its part, and what must stay true |
|---|---|
| `desktop-bundle` | Builds the `.deb`, and on macOS only the unsigned `.app`. It needs `prepare` and not `build`, so it runs beside the CLI matrix. |
| `desktop-sign` | Builds the `.dmg` from the `.app`, signed and notarized when the credentials are registered. It is the job that holds the Apple credentials, and it has no checkout. |
| `finalize` | Creates the draft and uploads the CLI assets. It must not list a desktop job in `needs:`, so that a failed bundle does not hold the CLI half up. Its download is limited to `dot-agent-deck-*`, or the desktop bundles would be flattened into the same directory. |
| `desktop-publish` | Uploads the desktop assets and checksums, and writes the desktop section of the release notes. |
| `attest` | Attests the published bytes. `finalize` does not wait for it. |
| `publish` | Publishes the draft. It waits for the desktop jobs and for `attest`, and refuses a release that lacks a desktop package or an attestation. Leaving a platform out is a person's decision (CLAUDE.md, safety rules). |

`needs` on a matrix job reads the result of the whole matrix. A job that must still publish the platform that did build has to test for that itself, as `desktop-sign` and `desktop-publish` do.

### The attestation

- **Give users the command with `--signer-workflow`:** `gh attestation verify <file> --repo vfarcic/dot-agent-deck --signer-workflow vfarcic/dot-agent-deck/.github/workflows/release.yml`. With `--repo` alone it accepts an attestation from any workflow in the repository.
- **Do not run `shasum` again inside `attest`.** The checksum manifests reach it as artifacts, uploaded by the job that published them. An attestation over a file that differs from the published one is worse than none. `both_checksum_manifests_are_attested_subjects` pins the hand-off.
- The job needs no key and must hold no credential: the certificate comes from Sigstore through its OIDC token.
- For the `.deb` it is the trust mechanism there is, because `dpkg -i` verifies no package signature. It does not remove Gatekeeper's or SmartScreen's dialog, and no operating system checks it for the user. GitHub's own **Source code** archives are not attested.

### The release note's wording is guarded

The desktop section of the notes is the installation instruction that travels with each release. Tests hold these properties:

- The unsigned macOS paragraph offers **System Settings > Privacy & Security > Open Anyway** beside the `xattr` command, because recent macOS versions have no Control-click bypass.
- The provenance check comes **before** both ways around Gatekeeper. A reader who follows the note from the top would otherwise have bypassed Gatekeeper before reaching the check that justifies it.
- The quarantine workaround appears only when the `.dmg` is unsigned.
- The Linux half speaks for itself. "Your OS will warn you" is false for a `.deb`.

## What is not built

- **AppImage**, on purpose: its bundler downloads third-party artifacts at build time, among them shell scripts from a `master` ref.
- **Windows**: issue [#2829](https://github.com/vfarcic/dot-agent-deck/issues/2829). A Windows app could not reach a remote daemon today, because `ssh -L` forwards to a local Unix socket and the app's transport on Windows is a named pipe ([the alternative](desktop-gui-remote-decks.md#why-ssh--l-and-what-was-rejected)). `prepare-sidecar.sh` already handles the `.exe` suffix, and `xtask/linkage-check/src/sidecar_staging.rs` covers it.

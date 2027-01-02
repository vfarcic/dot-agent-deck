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

## The Windows installer

No release publishes it yet, for the reason the CLI's Windows builds are not published ([Native Windows](windows.md)). `.github/actions/windows-desktop-build` builds it as `dot-agent-deck-desktop-windows-amd64.exe`, and `ci.yml`'s `build-windows-desktop` runs that action [on a dispatch](ci-on-demand.md#where-build-windows-desktop-runs). A release that publishes it calls the same action.

- **What it is:** one unsigned x86_64 NSIS installer that installs for the current user, without administrator rights, into `%LOCALAPPDATA%\DOT Deck`. The app, the matching `dot-agent-deck.exe`, `uninstall.exe` and [the console the panes run in](#the-console-the-panes-run-in) are in that folder. The app finds its CLI there, because it looks beside its own program before it looks on `PATH`.
- **Its name is DOT Deck everywhere**, because `tauri.windows.conf.json` sets `productName`. Tauri merges that file over `tauri.conf.json` in every Windows build, so it needs no `--config`. macOS and Linux keep `Agent Deck`, by which the updater finds them.
- **Its options are Tauri's:** `/S` is silent, `/P` shows progress only, `/D=<folder>` comes last and picks the folder ([not every one](#what-runs-from-the-installed-copy)), `/R` starts the app afterwards. `/UPDATE` leaves the shortcuts as they are. An installer that asks nothing (`/S` or `/P`) leaves an open app open, on the old version until it is restarted; one with a window asks before it closes the app. No install touches the daemon.
- **The app updates itself with it** ([The desktop app on Windows](self-upgrade.md#the-desktop-app-on-windows)).

### What the build downloads

| Download | How it is checked |
|---|---|
| NSIS, the installer compiler | SHA-256 in the action, which hands it to Tauri through `NSIS_PATH`. Without that, Tauri uses the `makensis` on the runner's `PATH`, or downloads the same file and checks its SHA-1. When Tauri moves to another NSIS, move the version and the hash in the action with it |
| `nsis_tauri_utils`, Tauri's plugin | SHA-256, by Tauri |
| Microsoft's WebView2 bootstrapper | Its Authenticode signature, in the action. Microsoft publishes it at one address without a version, so there is no hash to pin |
| `Microsoft.Windows.Console.ConPTY`, from NuGet | SHA-256 of the package, then the Authenticode signature of the two files taken from it, in the action. To move to another version, change `CONPTY_VERSION` and `CONPTY_SHA256` together |

**Keep `webviewInstallMode` at `embedBootstrapper`.** With Tauri's default, `downloadBootstrapper`, the installer fetches the bootstrapper on the user's machine through NSISdl, which speaks plain HTTP, and runs it unchecked. The embedded bootstrapper downloads WebView2 itself, and only on a machine that has none.

### The console the panes run in

The installer puts Microsoft's `conpty.dll` and `OpenConsole.exe` (x64, MIT, with their licence in `conpty-LICENSE.txt`) beside `dot-agent-deck.exe`, because the console in Windows itself answers and repaints differently from one Windows version to the next (issue [#3024](https://github.com/vfarcic/dot-agent-deck/issues/3024)). No binary is committed: the action downloads them, and hands them to Tauri as `bundle.resources` in the configuration it writes for that build.

- **The deck uses the two only together**, by full path, from its own program's folder (`vendor/portable-pty/src/win/psuedocon.rs`). With either missing it uses Windows' own console. So it does not depend on the installer, and the CLI on its own does without them ([what is left to decide](windows.md#turning-publishing-on)).
- **It draws nothing again after a size change**, where Windows' own console draws its whole screen. So on Windows the daemon keeps the screen a pane had when its size changed and gives it, laid out for the new size, to a viewer that attaches afterwards (`src/replay_screen.rs`). It drops that screen once newer output has filled the pane's buffer. `tests/windows_shipped_console.rs` runs `cmd` and Windows PowerShell on both consoles; `build-windows` fetches the shipped one with the same action the installer build uses, `.github/actions/windows-console`.
- **A daemon that has run a pane holds `conpty.dll` open, and each pane holds `OpenConsole.exe`.** The installer sets them aside as it does the programs, as `dot-agent-deck-conpty.old-<16 hex digits>.exe` and `dot-agent-deck-console.old-<…>.exe`. Those names match the pattern the sign-in clean-up already deletes, so its command, and the longest folder the installer accepts, stay as they were. A failed install or update puts them back with the programs, and takes away new ones where the old version had none.
- **After an update, a daemon that still runs starts new panes with the old `conpty.dll` and the new `OpenConsole.exe`**, because the library looks for the console by its folder. When a package version changes what the two say to each other, that daemon's new panes are where it shows.
- **Uninstalling with a daemon running** sets aside what it cannot delete. That daemon's running panes keep their console, and `conpty.dll` starts Windows' own for new ones.

### What runs from the installed copy

Windows does not overwrite the file of a running program, and ending the daemon ends the user's agents. **So the installer never ends a daemon.** `desktop/src-tauri/windows/installer-hooks.nsh` does this instead:

- **Installing over a copy** renames `dot-agent-deck.exe` to `dot-agent-deck.old-<16 hex digits>.exe`, which Windows allows while it runs, and writes the new one. The daemon and its agents go on, on the old version. The app then treats that daemon as it does any older one, and the user decides when to replace it. `dot-agent-deck-desktop.exe` is renamed the same way, which is what lets the app stay open while it is updated. The renamed file goes when nothing runs from it: at the next start of the app, a daemon or a TUI from that folder (`src/self_upgrade/replace_running.rs`, which uses the same name), or at the next install. When either program could not be written, or the user cancels, both old ones and the version Windows lists are put back, and the installer exits with 3 for a file it could not replace.
- **The renamed file stays for as long as a daemon runs from it**, because that is how the uninstaller knows of that daemon. Windows would not keep it: the daemon hard-links its program as `claude.exe`, `codex.exe` and the other [agent shims](telemetry.md), and Windows deletes one name of a running program that has another. So the hooks and `replace_running.rs` first try to open the file for writing, which Windows refuses while a program runs from it under any name.
- **Uninstalling** says that the daemon is running and that the agents go on, and asks; **Cancel** is the default and changes nothing. A silent uninstall does not ask. The app, the shortcuts and the uninstall entry go. `dot-agent-deck.exe` stays while a daemon runs from that folder, because the agents' hooks and commands call it too, and a `RunOnce` entry deletes it with its folder at the next sign-in. That command does nothing when the app was installed again, and installing again removes the entry.
- **The folder has to be one that command can name.** `cmd.exe` replaces `%NAME%` in a path, quoted or not, and Windows runs no `RunOnce` command longer than 260 characters. `DeckCleanUpCommand` builds the command and gives none for a path with a `%`, one without a drive letter, or one that makes the command too long. The installer builds the longest command an uninstall could need and refuses such a folder with exit code 4 before it changes anything. That leaves room for the folder's path and its last name together of up to 104 characters. A folder renamed or moved after the installation can still be such a one: the uninstaller then registers nothing and says that the files stay.
- **A file that another program holds open**, such as a virus scanner, cannot be deleted at that moment. The uninstaller tries every file but the daemon's again for about five seconds, and then the folder. Whatever is left goes into the same `RunOnce` entry, an empty folder that a shell is still working in included. Files in the folder that are not DOT Deck's stay, and then so does the folder. The app's own file is different: Tauri's check for a running app takes any program that has it open for the app, and closes that program, without asking in a silent uninstall.
- **Uninstalling removes the logon task** that `dot-agent-deck daemon install` registered, when the task runs the CLI in this folder. The uninstaller calls that CLI's `daemon uninstall` with the hidden flag `--only-this-program`, which compares the program in the task's definition with itself. A task that runs another copy stays, and what a task started keeps running.
- **Uninstalling removes the agents' hooks that run the CLI in this folder**, with that CLI's `hooks uninstall --only-this-program`, also a hidden flag. It goes through every agent the deck installs hooks for, takes the trust Codex recorded with them, and leaves the hooks of another copy, such as Scoop's. An update leaves all of them. Pi's extension stays: it is one set of files for every copy and does nothing outside the deck. A daemon that keeps running until the sign-out writes the hooks again when it starts another agent. It happens after the last question, Tauri's about the open app included, so **Cancel** leaves the hooks. When the command fails, for example because a settings file is a link, the uninstall goes on and says so in one message at its end; a silent uninstall says nothing.
- **Settings and sessions stay**, in `%APPDATA%\dot-agent-deck` and `%LOCALAPPDATA%\dot-agent-deck`.

### What CI checks

`.github/scripts/windows-desktop-smoke.ps1` installs silently, reads the versions, the shortcuts and the uninstall entry, and starts the installed app with nothing but Windows' own programs on `PATH`. It presses **Start daemon** in the window and checks that the daemon runs from the installed CLI. It starts the app a second time, which must end by itself and leave the first one open. Then it installs over the running copy, uninstalls with the daemon running, runs the sign-in clean-up by hand, and compares what each step leaves. It also uninstalls while it holds `uninstall.exe` open for a moment, while it keeps that file open, and while a program works in the folder. After each uninstall it prints what is left in the folder and which programs hold it. It checks that a folder with a `%` and ones that are too long are refused, installs into the longest folder that is not, and uninstalls from a folder renamed to a variable's name beside the folder that variable names, which must stay as it is. It opens a `cmd` and a PowerShell pane in the app's window at two sizes, reads what they show, and right-clicks in them. It cancels the uninstaller at its last question, and answers the one that could not remove a linked settings file. Last, it uninstalls with hooks and a logon task that run the installed CLI, and with ones that run another copy.

`.github/scripts/windows-desktop-update.ps1` then installs an older version, built by the same action with `test-inputs: "true"`, and updates it to the first installer through the app's own window. `windows-release-fixture.ps1` offers that installer on `localhost` as a release would. A wrong checksum, a missing server and a program that another one holds open must each change nothing, the console files included. The first pane must run in the installed `OpenConsole.exe`. The real update must leave the app open, a running pane and its daemon alone, the settings as they were and a separate CLI untouched; after **Relaunch**, the new app must offer to restart the older daemon.

Neither covers a dialog of the installer's, a machine without WebView2, a real sign-out or SmartScreen.

### Trying an update by hand

`gh run download <run-id> -n ci-windows-desktop-update-test-attempt-<n>` gives the two installers, `versions.txt` and the release server, for 7 days. On a Windows machine that has no DOT Deck you want to keep:

1. Run `older-setup.exe`.
2. In PowerShell, in the folder with the files, run `powershell -ExecutionPolicy Bypass -File windows-release-fixture.ps1 -Installer newer-setup.exe -Version <the version versions.txt gives for it>`. Add `-WrongChecksum` to see the download refused.
3. It prints the commands that start the app so that it asks this server. Close the app, and run them in a second PowerShell window.
4. Open the update from the button in the window's rail.

The newer installer is what a release would carry, so once it is installed the app offers nothing more. Run `older-setup.exe` again to repeat the test. The older app is built with little optimisation, so do not judge speed by it.

**To compile the installer script on Linux**, put placeholder programs at `target/x86_64-pc-windows-msvc/release/dot-agent-deck-desktop.exe` and `desktop/src-tauri/binaries/dot-agent-deck-x86_64-pc-windows-msvc.exe`, set `NSIS_PATH` to the `bin` folder of nixpkgs' `nsis`, and run `pnpm exec tauri bundle --target x86_64-pc-windows-msvc --config src-tauri/tauri.bundle.conf.json --bundles nsis` in `desktop/`. It takes seconds and finds mistakes in the hooks' syntax. Remove the placeholders afterwards.

## What is not built

- **AppImage**, on purpose: its bundler downloads third-party artifacts at build time, among them shell scripts from a `master` ref.
- **Windows on ARM.** [The installer](#the-windows-installer) is x86_64 only.

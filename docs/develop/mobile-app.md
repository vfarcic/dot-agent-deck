# The mobile app

> **Developer / maintainer reference.** Not published. Read it to build the iOS and Android app in `mobile/`, or to change how CI builds it.

The app is a skeleton for [PRD #3113](https://github.com/vfarcic/dot-agent-deck/issues/3113): it starts and shows the logo, the name and its version. It has no screens, talks to no daemon and is not part of a release. What it could look like is in the [mock-ups](mobile-mockups/README.md).

It is a [Tauri 2](https://v2.tauri.app/) app of its own, not a build of `desktop/`: a React page in `mobile/src/` and a small Rust crate in `mobile/src-tauri/`. The crate does not link the root crate.

## In CI

`ci.yml` starts the jobs in `.github/workflows/mobile.yml` when a pull request or a push to `main` changes `mobile/` or one of the few files outside it that the app is built from; `scripts/ci-changes.sh` has the list. A manual run of `ci.yml` starts them when the branch changes one of those files since `main` ([which inputs skip them](ci-on-demand.md#the-inputs)).

| job | what it does | what it keeps |
| --- | --- | --- |
| `mobile-web` | `pnpm test` and `pnpm build` | the test results |
| `mobile-android` | `cargo fmt --check` and clippy on the Rust crate, builds a debug APK, starts it in an emulator | the APK, for arm64 phones and x86_64 emulators, and a screenshot |
| `mobile-ios` | builds the app for the simulator, starts it in one | the app, zipped, and a screenshot |

The two app jobs fail when the page does not show the version the build was given. They use no release signing and no secret: Gradle signs the APK with a debug key it makes, and the iOS app is built for the simulator, so it does not run on an iPhone.

**They are not required checks**, and no required job may wait for them: most changes never start them, and how they behave on a runner is not measured yet.

**A red on `main` turns that CI run red**, so whoever merged owns it, as for any other job, and `tag-release.yml` refuses to release that commit. The next merge that does not change the app starts no mobile job, so its run can be green while the app is still broken. `main-red-backstop.yml` therefore looks for an earlier mobile red that no later push has fixed, and messages the maintainer about it as about any other red. It looks at the newest 50 pushes to `main`. A check makes one API call for the list and one per red run in it; the worst case, 49 mobile reds in a row, is 101 reads, and the check that sends the message adds 49 writes to mark the commits. Those 150 calls, four times an hour, are 600 of the 1,000 an hour that all workflows share (`main_red_backstop_017` counts them). `tag-release.yml` does not look back like that: it releases a green commit even when the app is broken, and no release contains the app.

## Which checks cover it

`mobile/src-tauri` is a cargo workspace of its own, with its own `Cargo.lock`, so `cargo test-fast`, the clippy gate and the desktop build do not compile it. That also means **the gates of CLAUDE.md rule 2 do not check its Rust code**: `mobile-android` does. `cargo xtask affected-checks` therefore gives a change to the page only the xtask tests; run `pnpm test` and `pnpm build` in `mobile/` as well. The `security` job of `ci.yml` runs `cargo audit` on the app's lock file.

## On your computer

The page needs only Node and pnpm:

```sh
cd mobile
pnpm install
pnpm test
pnpm dev    # http://localhost:1430; the version is unknown in a browser
```

The app needs the toolchains in Tauri's [prerequisites for mobile](https://v2.tauri.app/start/prerequisites/#configure-for-mobile-targets), which devbox does not install: the Android SDK, an NDK and a JDK for Android, and a Mac with Xcode for iOS. `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME` have to be set for Android. The commands are the ones CI runs, from `mobile/`:

```sh
# Android
pnpm tauri android init
pnpm tauri icon ../assets/brand/logo.svg
pnpm tauri android build --debug --apk --target aarch64
adb install -r src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk

# iOS simulator, on a Mac with Apple silicon
pnpm tauri ios init
pnpm tauri icon ../assets/brand/logo.svg
pnpm tauri ios build --debug --no-sign --target aarch64-sim
DAD_VERSION=X.Y.Z scripts/start-ios.sh "src-tauri/gen/apple/build/arm64-sim/DOT Deck.app" screenshots/ios.png
```

`scripts/start-android.sh` does the same for an APK and a connected device. Give either script the version the build used. The Rust build goes to `mobile/src-tauri/target`, which `cargo xtask clean-targets` does not know about; delete it by hand.

## The version

The manifests carry the placeholder `0.1.0`, like the others in the repository ([where the version comes from](reported-version.md)). `pnpm tauri` runs `mobile/scripts/tauri.mjs`, which gives the build the real one: `DAD_VERSION` when it is set, otherwise the newest git tag before the commit. It accepts the versions `build.rs` accepts. Without a valid one it stops, because an iOS version field cannot hold the `+unknown` mark the other builds use. That field and the iOS build number take only `X.Y.Z`; the page and Android show the whole version. In CI `DAD_VERSION` is the newest release, as in `ci.yml`.

## The generated projects

The Xcode and Gradle projects in `mobile/src-tauri/gen/` are generated for each build and ignored by git. We change nothing in them yet, so a committed copy would only have to be kept in step with Tauri's templates. Commit them when the first native part is added, such as the notification extension on iOS, because that is an edit to the project itself.

The app's icons are generated from `assets/brand/logo.svg` at the same time.

## Before the first store release

- **Choose the final identifier.** `com.example.dotdeck` in `mobile/src-tauri/tauri.conf.json` is a placeholder. It cannot change after the first release in a store, because the stores treat a new one as another app. The maintainer decides it.
- **Add the app to the release run.** Signing, the store accounts and a leg in `release.yml` do not exist yet.

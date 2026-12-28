//! The name the desktop app shows its user, kept apart from the name its
//! files carry (issue #2664 follow-up, the maintainer's decision of
//! 2026-12-06).
//!
//! `tauri.conf.json`'s `productName` stays "Agent Deck" for macOS and Linux:
//! Tauri derives the
//! macOS bundle's directory (`Agent Deck.app`), the Debian package
//! (`agent-deck`) and the release's bundle file names from it, and the
//! updater ([`dot_agent_deck::self_upgrade::DESKTOP_APP_BUNDLE`],
//! [`dot_agent_deck::self_upgrade::DESKTOP_DEB_PACKAGE`]), the release
//! workflow and the install docs find the app by those names. What the user
//! reads is [`DISPLAY_NAME`], set per platform where the platform lets a
//! shown name differ from the file name:
//!
//! - macOS: `Info.plist` and `macos/en.lproj/InfoPlist.strings` (Finder, the
//!   Dock, Launchpad, Spotlight, the menu bar), and [`apply`] for the About
//!   panel, whose name Tauri's default menu takes from the compiled
//!   `productName` rather than from the bundle.
//! - Linux: `linux/desktop-entry.desktop`, the `.deb`'s desktop entry.
//! - Windows: `tauri.windows.conf.json`, which Tauri merges over
//!   `tauri.conf.json` in a Windows build, sets `productName` itself. Tauri
//!   takes the executable's file description, the install folder, the shortcuts
//!   and the uninstall entry from it and has no separate display-name setting.
//!   No released Windows app had another name (PRD #2829).
//!
//! The tests below read those files and fail when one of them drifts from the
//! others.

/// The product's name as the user sees it (CLAUDE.md rule 24). Code reads it
/// on macOS only; elsewhere the tests below hold the bundle files to it.
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "read by `apply` on macOS and by the tests")
)]
pub(crate) const DISPLAY_NAME: &str = "DOT Deck";

/// Point the compiled context's package name at [`DISPLAY_NAME`] where that
/// is what the user reads.
///
/// On macOS that name is the About panel's title (Tauri's default menu passes
/// it as the panel's application name). On Linux it stays `productName`:
/// Tauri names the window's desktop entry `<package name>.desktop` for the
/// launcher badge, and the `.deb` installs that file as `Agent Deck.desktop`.
/// No other platform's default menu shows it.
pub(crate) fn apply<R: tauri::Runtime>(context: &mut tauri::Context<R>) {
    #[cfg(target_os = "macos")]
    {
        context.package_info_mut().name = DISPLAY_NAME.to_string();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = context;
}

#[cfg(test)]
mod tests {
    use super::DISPLAY_NAME;
    use dot_agent_deck::self_upgrade::{DESKTOP_APP_BUNDLE, DESKTOP_DEB_PACKAGE};
    use std::path::{Path, PathBuf};

    fn src_tauri() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn read(relative: &str) -> String {
        let path = src_tauri().join(relative);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
    }

    fn json(relative: &str) -> serde_json::Value {
        serde_json::from_str(&read(relative)).unwrap_or_else(|e| panic!("parsing {relative}: {e}"))
    }

    /// The value of `<key>KEY</key>` in a plist written one element per line,
    /// as `Info.plist` is: the element after the key, `<string>…</string>` or
    /// `<true/>`/`<false/>`.
    fn plist_value(plist: &str, key: &str) -> Option<String> {
        let marker = format!("<key>{key}</key>");
        let after = &plist[plist.find(&marker)? + marker.len()..];
        let element = after.trim_start();
        if let Some(rest) = element.strip_prefix("<string>") {
            return rest.split_once("</string>").map(|(v, _)| v.to_string());
        }
        if element.starts_with("<true/>") {
            return Some("true".into());
        }
        if element.starts_with("<false/>") {
            return Some("false".into());
        }
        None
    }

    fn product_name() -> String {
        json("tauri.conf.json")["productName"]
            .as_str()
            .expect("tauri.conf.json has a productName")
            .to_string()
    }

    #[test]
    fn display_name_001_the_files_keep_the_name_the_updater_finds() {
        // The bundle, the package and the release file names come from
        // productName, so it must stay what the updater looks for.
        let product = product_name();
        assert_eq!(
            format!("{product}.app"),
            DESKTOP_APP_BUNDLE,
            "productName names the macOS bundle the updater replaces"
        );
        assert_eq!(
            product.to_lowercase().replace(' ', "-"),
            DESKTOP_DEB_PACKAGE,
            "Tauri kebab-cases productName into the .deb's package name"
        );
        assert_eq!(
            json("tauri.conf.json")["identifier"],
            "ai.devopstoolkit.agentdeck.desktop",
            "the bundle identifier is what macOS and the OS keychain know the app by"
        );
    }

    #[test]
    fn display_name_002_macos_shows_dot_deck_while_the_bundle_keeps_its_name() {
        let plist = read("Info.plist");
        assert_eq!(
            plist_value(&plist, "CFBundleName").as_deref(),
            Some(DISPLAY_NAME),
            "the menu bar's application menu reads CFBundleName"
        );
        // Finder shows the localized name only when this equals the bundle's
        // name on disk; see the comment in Info.plist.
        assert_eq!(
            plist_value(&plist, "CFBundleDisplayName"),
            Some(product_name()),
            "CFBundleDisplayName must equal the bundle's file name, or Finder ignores InfoPlist.strings"
        );
        assert_eq!(
            plist_value(&plist, "LSHasLocalizedDisplayName").as_deref(),
            Some("true")
        );

        let strings = read("macos/en.lproj/InfoPlist.strings");
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            let line = format!("{key} = \"{DISPLAY_NAME}\";");
            assert!(
                strings.lines().any(|l| l.trim() == line),
                "InfoPlist.strings localizes {key} to {DISPLAY_NAME}: expected the line {line:?}"
            );
        }

        let bundle = json("tauri.bundle.conf.json");
        let macos = &bundle["bundle"]["macOS"];
        assert_eq!(macos["infoPlist"], "Info.plist");
        let source = macos["files"]["Resources/en.lproj/InfoPlist.strings"]
            .as_str()
            .expect("bundle.macOS.files copies InfoPlist.strings into Contents/Resources/en.lproj");
        assert!(
            src_tauri().join(source).is_file(),
            "{source} exists beside the config"
        );
    }

    #[test]
    fn display_name_003_the_linux_desktop_entry_names_dot_deck_and_its_agents() {
        let bundle = json("tauri.bundle.conf.json");
        let template = bundle["bundle"]["linux"]["deb"]["desktopTemplate"]
            .as_str()
            .expect("the .deb uses this repo's desktop entry template");
        let entry = read(template);
        let value = |key: &str| {
            entry
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{key}=")))
                .unwrap_or_else(|| panic!("{template} has no {key}= line"))
                .to_string()
        };
        assert_eq!(value("Name"), DISPLAY_NAME);
        assert!(
            value("GenericName").contains("Agent"),
            "GenericName says it is about agents"
        );
        assert_eq!(
            value("Comment"),
            "{{comment}}",
            "Comment is bundle.shortDescription"
        );
        let keywords: Vec<String> = value("Keywords").split(';').map(str::to_string).collect();
        for keyword in ["agent", "ai", "claude", "codex", "opencode"] {
            assert!(
                keywords.iter().any(|k| k == keyword),
                "Keywords has {keyword}"
            );
        }
        // Tauri's own template's launch lines, kept so the launcher still
        // starts the app and matches its window to this entry.
        for line in [
            "Exec={{exec}}",
            "StartupWMClass={{exec}}",
            "Icon={{icon}}",
            "Type=Application",
        ] {
            assert!(entry.lines().any(|l| l == line), "{template} keeps {line}");
        }
        assert!(
            Path::new(template).is_relative(),
            "the template path is relative to src-tauri"
        );
    }

    #[test]
    fn display_name_004_descriptions_and_the_window_title_say_it_is_about_agents() {
        let conf = json("tauri.conf.json");
        assert_eq!(
            conf["app"]["windows"][0]["title"],
            "DOT Deck — Agent Control Deck"
        );
        for key in ["shortDescription", "longDescription"] {
            let text = conf["bundle"][key]
                .as_str()
                .unwrap_or_else(|| panic!("tauri.conf.json's bundle has a {key}"));
            assert!(
                text.contains("AI coding agents"),
                "{key} says it is about AI coding agents: {text:?}"
            );
            assert!(
                !text.contains("Agent Deck"),
                "{key} does not use the bare name (CLAUDE.md rule 24)"
            );
        }
        assert!(env!("CARGO_PKG_DESCRIPTION").contains("AI coding agents"));
    }

    // `MockRuntime` needs Tauri's `test` feature, which `Cargo.toml` enables
    // off Windows only (`appearance.rs`'s `wiring` module says why); Windows
    // installs no default menu either.
    #[cfg(not(windows))]
    #[test]
    fn display_name_005_the_about_panel_name_follows_the_platform() {
        let mut context = crate::app_context::<tauri::test::MockRuntime>();
        super::apply(&mut context);
        let expected = if cfg!(target_os = "macos") {
            DISPLAY_NAME.to_string()
        } else {
            // Linux finds the installed `Agent Deck.desktop` by this name.
            product_name()
        };
        assert_eq!(context.package_info().name, expected);
    }

    #[test]
    fn display_name_006_windows_installs_per_user_as_dot_deck() {
        let conf = json("tauri.windows.conf.json");
        assert_eq!(conf["productName"], DISPLAY_NAME);
        let windows = &conf["bundle"]["windows"];
        assert_eq!(
            windows["nsis"]["installMode"], "currentUser",
            "installing must not need an administrator"
        );
        assert_eq!(
            windows["webviewInstallMode"]["type"], "embedBootstrapper",
            "Tauri's default has the installer fetch WebView2's setup over plain HTTP and run it"
        );
        let hooks = windows["nsis"]["installerHooks"]
            .as_str()
            .expect("the installer has this repo's hooks");
        let hooks = read(hooks);
        for (define, value) in [
            ("DECK_CLI", "dot-agent-deck.exe"),
            ("DECK_CLI_ASIDE", "dot-agent-deck.old-*.exe"),
        ] {
            let line = format!("!define {define} \"{value}\"");
            assert!(hooks.lines().any(|l| l == line), "the hooks have {line}");
        }
        for ending in ["TerminateProcess", "KillProcess", "taskkill", "daemon stop"] {
            assert!(
                !hooks.contains(ending),
                "the installer must not end a daemon, and with it the user's agents: {ending}"
            );
        }
    }
}

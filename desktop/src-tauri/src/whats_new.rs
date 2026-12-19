//! PRD #2905: the desktop app's What's new dialog.
//!
//! RED tests only (tester, 2026-12-19): the coder implements this module to
//! them. The interface they pin, beside the Tauri commands that wrap it:
//!
//! - `launch_at(state, running, entries, earlier_version_ran)` records this
//!   launch in the shared seen-state at `state` and answers the webview's
//!   `{"due": notes | null, "problem": string | null}`;
//! - `notes_at(state, running, entries)` reads the list Settings reopens (the
//!   CLI's default range), recording nothing;
//! - `dismiss_at(state, running)` marks the list seen, in the file the TUI
//!   reads;
//! - `ask_seed(entry)` is the prompt "Ask your agent" seeds the new agent with.
//!
//! The notes are the shape `dot-agent-deck whats-new --json` prints:
//! `{"running", "since", "releases": [{"version", "entries": [{"kind",
//! "text", "page", "instead"}]}]}`, releases newest first.

#[cfg(test)]
mod tests {
    use super::*;

    use dot_agent_deck::whats_new::{EntriesFile, Entry, WhatsNewState, entries, parse_version};
    use serde_json::json;

    fn v(text: &str) -> semver::Version {
        parse_version(text).unwrap()
    }

    /// Three releases, newest first: 0.53.0 (new, removed, changed in file
    /// order), 0.52.0 (a removal with what to use instead) and 0.51.0.
    fn file() -> EntriesFile {
        entries::parse(
            r#"
[[release]]
version = "0.53.0"
[[release.entry]]
kind = "new"
text = "Schedules run on any deck."
page = "scheduling"
[[release.entry]]
kind = "removed"
text = "Voice control is removed from the desktop app."
page = "desktop/settings"
[[release.entry]]
kind = "changed"
text = "The dashboard groups agents by deck."
page = "dashboard"

[[release]]
version = "0.52.0"
[[release.entry]]
kind = "removed"
text = "The old filter syntax is removed."
page = "dashboard"
instead = "the search box's filter chips"

[[release]]
version = "0.51.0"
[[release.entry]]
kind = "new"
text = "Fifty-one."
page = "dashboard"
"#,
        )
        .unwrap()
    }

    fn launch(
        path: &std::path::Path,
        running: &str,
        earlier_version_ran: bool,
    ) -> serde_json::Value {
        serde_json::to_value(launch_at(path, &v(running), &file(), earlier_version_ran)).unwrap()
    }

    /// The TUI's launch on the same file, as the crate's `launch()` makes it.
    fn tui_launch(path: &std::path::Path, running: &str) -> bool {
        let mut state = WhatsNewState::load_from(path);
        state.record_launch(&v(running), false).unwrap();
        state.due(&v(running), &file()).is_some()
    }

    fn versions(notes: &serde_json::Value) -> Vec<String> {
        notes["releases"]
            .as_array()
            .expect("releases")
            .iter()
            .map(|r| r["version"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_first_install_shows_nothing_and_records_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        assert_eq!(
            launch(&path, "0.53.0", false),
            json!({"due": null, "problem": null})
        );
        let state = WhatsNewState::load_from(&path);
        assert_eq!(
            state.last_run(),
            Some(v("0.53.0")),
            "the launch was not recorded"
        );
        assert_eq!(state.seen_through(), Some(v("0.53.0")));
        assert_eq!(
            launch(&path, "0.53.0", false)["due"],
            json!(null),
            "a reload showed it"
        );
    }

    #[test]
    fn an_upgrade_answers_the_skipped_releases_newest_first_in_the_clis_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        assert_eq!(launch(&path, "0.51.0", false)["due"], json!(null));
        let answer = launch(&path, "0.53.0", false);
        assert_eq!(answer["problem"], json!(null));
        assert_eq!(
            answer["due"],
            json!({
                "running": "0.53.0",
                "since": "0.51.0",
                "releases": [
                    {"version": "0.53.0", "entries": [
                        {"kind": "new", "text": "Schedules run on any deck.", "page": "scheduling", "instead": null},
                        {"kind": "removed", "text": "Voice control is removed from the desktop app.", "page": "desktop/settings", "instead": null},
                        {"kind": "changed", "text": "The dashboard groups agents by deck.", "page": "dashboard", "instead": null},
                    ]},
                    {"version": "0.52.0", "entries": [
                        {"kind": "removed", "text": "The old filter syntax is removed.", "page": "dashboard", "instead": "the search box's filter chips"},
                    ]},
                ],
            })
        );
    }

    #[test]
    fn an_upgrade_from_before_whats_new_lists_the_running_release_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        let due = launch(&path, "0.53.0", true)["due"].clone();
        assert_eq!(versions(&due), ["0.53.0"]);
        assert_eq!(due["since"], json!(null));
    }

    #[test]
    fn dismissal_writes_the_shared_state_and_holds_in_both_clients() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        launch(&path, "0.51.0", false);
        assert_ne!(launch(&path, "0.53.0", false)["due"], json!(null));
        dismiss_at(&path, &v("0.53.0")).unwrap();
        assert_eq!(
            WhatsNewState::load_from(&path).seen_through(),
            Some(v("0.53.0")),
            "the dismissal is not in the shared file"
        );
        assert_eq!(
            launch(&path, "0.53.0", false)["due"],
            json!(null),
            "the desktop showed it again"
        );
        assert!(!tui_launch(&path, "0.53.0"), "the TUI showed it again");
    }

    #[test]
    fn a_dismissal_in_the_tui_holds_in_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        tui_launch(&path, "0.51.0");
        assert!(tui_launch(&path, "0.53.0"));
        WhatsNewState::load_from(&path)
            .dismiss(&v("0.53.0"))
            .unwrap();
        assert_eq!(launch(&path, "0.53.0", false)["due"], json!(null));
    }

    #[test]
    fn an_older_desktop_shows_nothing_and_moves_nothing_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        tui_launch(&path, "0.51.0");
        tui_launch(&path, "0.53.0");
        assert_eq!(launch(&path, "0.52.0", false)["due"], json!(null));
        assert_eq!(
            WhatsNewState::load_from(&path).last_run(),
            Some(v("0.53.0"))
        );
    }

    #[test]
    fn settings_reopens_the_list_after_dismissal_without_recording_anything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("whats-new-state.json");
        launch(&path, "0.52.0", false);
        launch(&path, "0.53.0", false);
        dismiss_at(&path, &v("0.53.0")).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let notes = serde_json::to_value(notes_at(&path, &v("0.53.0"), &file())).unwrap();
        assert_eq!(notes["running"], json!("0.53.0"));
        assert_eq!(notes["since"], json!("0.52.0"));
        assert_eq!(versions(&notes), ["0.53.0"]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "reopening wrote the state"
        );
    }

    #[test]
    fn the_ask_seed_names_the_item_and_its_docs_page() {
        let file = file();
        let entries: Vec<&Entry> = file
            .releases
            .iter()
            .flat_map(|r| r.entries.iter())
            .collect();
        let voice = entries
            .iter()
            .find(|e| e.page == "desktop/settings")
            .unwrap();
        let seed = ask_seed(voice);
        assert!(
            seed.contains("Voice control is removed from the desktop app."),
            "{seed}"
        );
        assert!(
            seed.contains("dot-agent-deck docs desktop/settings"),
            "{seed}"
        );

        let filters = entries.iter().find(|e| e.instead.is_some()).unwrap();
        let seed = ask_seed(filters);
        assert!(seed.contains("The old filter syntax is removed."), "{seed}");
        assert!(seed.contains("the search box's filter chips"), "{seed}");
        assert!(seed.contains("dot-agent-deck docs dashboard"), "{seed}");
    }
}

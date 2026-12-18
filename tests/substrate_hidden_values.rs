//! A Substrate setting that holds a hidden character is neither saved, used
//! nor shown.

use dot_agent_deck::substrate::{
    cli,
    cluster_deck::{Install, InstallSize},
    settings,
};
use spec::spec;
use std::path::Path;

dot_agent_deck_test_harness::link!();

/// Scenario: Save host names that look like another one but hold a line break or a direction character, read a settings file that already holds such values, and print the settings. The deck refuses to save each, uses none it finds in its file and says which settings are wrong without repeating a value, and `substrate show` prints every path and problem escaped.
#[spec("substrate/settings/004")]
#[test]
fn settings_004_a_hidden_character_is_neither_saved_used_nor_shown() {
    let mut typed = settings::SubstrateSettings::default();
    for twin in ["prod\n", "pr\u{202e}od"] {
        for key in ["git_hosts", "network.allow"] {
            let value = format!("{twin}.invalid");
            assert!(typed.apply(key, &value).is_err(), "{key} = {value:?}");
            assert_eq!(typed.get(key), None);
        }
    }

    // A value already in the file is not used, and its problem names the
    // setting and why, never the value.
    let stored = settings::parse(
        "git_hosts = \"pr\\u202eod.invalid\"\nsleep_after = \"legacy\\u001b[2J\"\n",
    )
    .unwrap();
    assert_eq!(stored.get("git_hosts"), None);
    assert_eq!(stored.get("sleep_after"), None);
    let problems = stored.problems();
    assert!(
        problems
            .iter()
            .any(|p| p.starts_with("git_hosts: ") && p.contains("direction of text")),
        "{problems:?}"
    );
    assert!(
        !problems
            .iter()
            .any(|p| p.contains("pr\u{202e}od") || p.contains("legacy")),
        "{problems:?}"
    );
    let install = Install {
        control_api: "api.ate-system.svc:443".into(),
        router: "atenet-router.ate-system.svc:8444".into(),
        atespace: "deck-1".into(),
        kubernetes_api: "https://kubernetes.default.svc".into(),
        agent_image: format!("r.example/agent@sha256:{}", "0".repeat(64)),
        default_size: InstallSize {
            cpu: "2".into(),
            memory: "4Gi".into(),
        },
    };
    let view = settings::view(
        &stored,
        Path::new("/synthetic/sub\u{202e}strate.toml"),
        &install,
        vec!["/synthetic/pr\u{202e}od: failed".into()],
    );
    let shown = cli::render_settings(&view);
    for hidden in ['\u{202e}', '\u{1b}'] {
        assert!(!shown.contains(hidden), "{hidden:?} in {shown}");
    }
    assert!(shown.contains("pr\\u{202e}od"), "{shown}");
}

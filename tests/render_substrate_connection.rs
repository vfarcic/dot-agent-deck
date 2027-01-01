//! L1 rendering contract for the Substrate connection form.
//!
//! The ui seam uses the same TestBackend wrapper as the other modal seams.
//! Accepted snapshots cover setting sources, check results and a deck outside a cluster.
//!
//! Expected seam in ui.rs:
//! render_substrate_connection_to_buffer(
//!     settings: Option<&SubstrateSettingsView>, report: Option<&SubstrateTestReport>,
//!     refusal: Option<&str>, supported: bool, width: u16, height: u16,
//! ) -> ratatui::buffer::Buffer

use dot_agent_deck::substrate::check::{CheckPiece, PieceId, PieceState, SubstrateTestReport};
use dot_agent_deck::substrate::cluster_deck::{Install, InstallSize, ONLY_IN_A_CLUSTER};
use dot_agent_deck::substrate::credential_list::CredentialList;
use dot_agent_deck::substrate::settings::{self, SettingSource, SubstrateSettings};
use dot_agent_deck::ui::render_substrate_connection_to_buffer;
use spec::spec;
use std::path::Path;

fn text(buffer: ratatui::buffer::Buffer) -> String {
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// Scenario: Draw Substrate connection with the rows the installation fixed (its agent image shortened, and a row for each credential), a shortened digest-pinned image labelled set, default and unset rows with none marked required, then show a connection check with pass, fail, skipped and information pieces plus its remedy. Draw a deck outside a cluster separately and require an explanation instead of an empty form.
#[spec("substrate/tui/002")]
#[test]
fn tui_002_substrate_form_sources_results_and_a_deck_outside_a_cluster() {
    let settings = SubstrateSettings {
        image: Some(
            concat!(
                "registry.example.test/agent:1@sha256:",
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            )
            .into(),
        ),
        ..Default::default()
    };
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
        credentials: CredentialList::from_flags(&[
            "anthropic=agent-secrets/anthropic/api-key".into(),
            "git:gitlab.example.com=agent-secrets/gitlab".into(),
        ])
        .unwrap(),
    };
    let view = settings::view(
        &settings,
        Path::new("/cfg/substrate.toml"),
        &install,
        vec![],
    );
    let mixed = text(render_substrate_connection_to_buffer(
        Some(&view),
        None,
        None,
        true,
        120,
        45,
    ));
    for expected in [
        "Substrate connection",
        "/cfg/substrate.toml",
        "control_api",
        "router",
        "atespace",
        "image",
        "size.cpu",
        "size.memory",
        "registry.example.test/agent:1@sha256:",
        "4Gi",
        "default",
        "unset",
        "set at install",
    ] {
        assert!(mixed.contains(expected), "missing {expected:?}:\n{mixed}");
    }
    let unset = settings::view(
        &SubstrateSettings::default(),
        Path::new("/cfg/substrate.toml"),
        &install,
        vec![],
    );
    let unset = text(render_substrate_connection_to_buffer(
        Some(&unset),
        None,
        None,
        true,
        120,
        45,
    ));
    assert!(
        unset.contains("unset") && !unset.contains("required"),
        "no image is set, and none is required:\n{unset}"
    );
    for entry in &view.entries {
        let line = mixed
            .lines()
            .find(|line| line.split_whitespace().any(|word| word == entry.key))
            .unwrap_or_else(|| panic!("missing {} row:\n{mixed}", entry.key));
        let source = match entry.source {
            SettingSource::Set => "set",
            SettingSource::Default => "default",
            SettingSource::Unset => "unset",
            SettingSource::Installed => "set at install",
        };
        assert!(
            line.trim_end_matches(['│', ' '])
                .ends_with(&format!(" {source}")),
            "{} must show its {source} source:\n{mixed}",
            entry.key
        );
        if let Some(value) = &entry.value {
            if entry.key == "image" {
                assert!(
                    line.contains("registry.example.test/agent:1@sha256:")
                        && line.contains('…')
                        && !line.contains(value),
                    "the long image must show its start and an ellipsis:\n{mixed}"
                );
            } else if entry.key == "agent_image" {
                assert!(
                    line.contains("r.example/agent@sha256:") && line.contains('…'),
                    "the installation's long image must show its start and an ellipsis:\n{mixed}"
                );
            } else {
                assert!(
                    line.contains(value),
                    "{} must show {value:?}:\n{mixed}",
                    entry.key
                );
            }
        }
    }
    let image = mixed
        .lines()
        .find(|line| line.contains("registry.example.test/agent:1"))
        .unwrap();
    assert!(
        image
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "set"),
        "the stored image is labelled set:\n{mixed}"
    );
    insta::assert_snapshot!("substrate_connection_mixed_sources", mixed);

    let piece = |id, state, message: &str, remedy: Option<&str>| CheckPiece {
        id,
        state,
        message: message.into(),
        remedy: remedy.map(str::to_owned),
    };
    let report = SubstrateTestReport::from_pieces(
        "deck-1".into(),
        vec![
            piece(
                PieceId::Settings,
                PieceState::Pass,
                "Every setting is valid.",
                None,
            ),
            piece(
                PieceId::ControlApi,
                PieceState::Fail,
                "The control API did not answer.",
                Some("Check that Substrate's control API is running."),
            ),
            piece(
                PieceId::Router,
                PieceState::Skipped,
                "The control API check failed.",
                None,
            ),
            piece(
                PieceId::RouterScope,
                PieceState::Info,
                "The router identity reaches every actor in the cluster.",
                None,
            ),
        ],
    );
    let checked = text(render_substrate_connection_to_buffer(
        Some(&view),
        Some(&report),
        None,
        true,
        120,
        45,
    ));
    for expected in [
        "[ok  ] Settings:",
        "[FAIL] Control API:",
        "[skip] Router:",
        "[note] Router identity's reach:",
        "Every setting is valid.",
        "The control API did not answer.",
        "The control API check failed.",
        "The router identity reaches every actor in the cluster.",
        "Check that Substrate's control API is running.",
        "The deck cannot use Substrate yet:",
    ] {
        assert!(
            checked.contains(expected),
            "missing {expected:?}:\n{checked}"
        );
    }
    insta::assert_snapshot!("substrate_connection_check_pieces", checked);

    let success = SubstrateTestReport::from_pieces(
        "deck-1".into(),
        vec![piece(
            PieceId::Settings,
            PieceState::Pass,
            "Every setting is valid.",
            None,
        )],
    );
    let passed = text(render_substrate_connection_to_buffer(
        Some(&view),
        Some(&success),
        None,
        true,
        120,
        45,
    ));
    assert!(passed.contains("The deck can reach Substrate."), "{passed}");

    let refusal = "size.memory: invalid size lots";
    let refused = text(render_substrate_connection_to_buffer(
        Some(&view),
        None,
        Some(refusal),
        true,
        120,
        45,
    ));
    assert!(
        refused.contains(refusal) && refused.contains("4Gi"),
        "{refused}"
    );
    let outside = text(render_substrate_connection_to_buffer(
        None, None, None, false, 120, 24,
    ));
    assert!(outside.contains(ONLY_IN_A_CLUSTER), "{outside}");
    assert!(
        !outside.contains("size.memory"),
        "a deck outside a cluster has no rows:\n{outside}"
    );
    insta::assert_snapshot!("substrate_connection_outside_a_cluster", outside);
}

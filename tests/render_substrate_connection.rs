//! L1 rendering contract for the Substrate connection form.
//!
//! The ui seam uses the same TestBackend wrapper as the other modal seams.
//! Accepted snapshots cover setting sources, check results and older-daemon guidance.
//!
//! Expected seam in ui.rs:
//! render_substrate_connection_to_buffer(
//!     settings: Option<&SubstrateSettingsView>, report: Option<&SubstrateTestReport>,
//!     refusal: Option<&str>, supported: bool, width: u16, height: u16,
//! ) -> ratatui::buffer::Buffer

use dot_agent_deck::substrate::check::{CheckPiece, PieceId, PieceState, SubstrateTestReport};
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

/// Scenario: Draw Substrate connection with a shortened digest-pinned image labelled set, default and missing required rows, then show a connection check with pass, fail, skipped and information pieces plus its remedy. Draw an older daemon's view separately and require an explanation instead of an empty form.
#[spec("substrate/tui/002")]
#[test]
fn tui_002_substrate_form_sources_results_and_older_daemon() {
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
    let view = settings::view(
        &settings,
        Path::new("/cfg/substrate.toml"),
        "snapshot",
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
        "kubeconfig",
        "context",
        "token_file",
        "atespace",
        "image",
        "size.cpu",
        "size.memory",
        "size.disk",
        "registry.example.test/agent:1@sha256:",
        "4Gi",
        "default",
        "unset",
        "required",
    ] {
        assert!(mixed.contains(expected), "missing {expected:?}:\n{mixed}");
    }
    for entry in &view.entries {
        let line = mixed
            .lines()
            .find(|line| line.split_whitespace().any(|word| word == entry.key))
            .unwrap_or_else(|| panic!("missing {} row:\n{mixed}", entry.key));
        let source = match entry.source {
            SettingSource::Set => "set",
            SettingSource::Default => "default",
            SettingSource::Unset => "unset",
            SettingSource::Installed => "installed",
        };
        assert!(
            line.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == source),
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
            } else {
                assert!(
                    line.contains(value),
                    "{} must show {value:?}:\n{mixed}",
                    entry.key
                );
            }
        }
        if entry.required && entry.source == SettingSource::Unset {
            assert!(
                line.contains("required"),
                "{} must be marked required:\n{mixed}",
                entry.key
            );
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
        missing: vec![],
    };
    let report = SubstrateTestReport::from_pieces(
        "dot-agent-deck-snapshot".into(),
        vec![
            piece(
                PieceId::Settings,
                PieceState::Pass,
                "Every required setting is set.",
                None,
            ),
            piece(
                PieceId::Cluster,
                PieceState::Fail,
                "The cluster refused this identity.",
                Some("Choose a kubeconfig that can reach the cluster."),
            ),
            piece(
                PieceId::Router,
                PieceState::Skipped,
                "The cluster check failed.",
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
        "[FAIL] Cluster:",
        "[skip] Router:",
        "[note] Router identity's reach:",
        "Every required setting is set.",
        "The cluster refused this identity.",
        "The cluster check failed.",
        "The router identity reaches every actor in the cluster.",
        "Choose a kubeconfig that can reach the cluster.",
        "The deck cannot use Substrate yet:",
    ] {
        assert!(
            checked.contains(expected),
            "missing {expected:?}:\n{checked}"
        );
    }
    insta::assert_snapshot!("substrate_connection_check_pieces", checked);

    let success = SubstrateTestReport::from_pieces(
        "dot-agent-deck-snapshot".into(),
        vec![piece(
            PieceId::Settings,
            PieceState::Pass,
            "Every required setting is set.",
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
    let old = text(render_substrate_connection_to_buffer(
        None, None, None, false, 120, 24,
    ));
    assert!(old.contains("daemon is too old for Substrate"), "{old}");
    assert!(
        !old.contains("size.memory"),
        "an unsupported daemon cannot supply rows:\n{old}"
    );
    insta::assert_snapshot!("substrate_connection_older_daemon", old);
}

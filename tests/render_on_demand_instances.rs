//! Widget coverage; the PTY test covers selecting the live instance set.

use dot_agent_deck::ui::render_orchestration_frame_to_buffer;
use spec::spec;

fn frame(names: &[&str]) -> String {
    let buffer = render_orchestration_frame_to_buffer(names, 0, false, false, 120, 40);
    buffer
        .content
        .chunks(buffer.area.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scenario: Render the open orchestrator and two idle reviewer instances into TestBackend, then render the remaining pair after reviewer-1 closes. Each supplied instance has its own named Idle card; the flag-off frame still renders all declared roles.
#[test]
#[spec("orchestration/on-demand/010")]
fn on_demand_010_render_named_idle_instance_cards_and_flag_off_roles() {
    let before = frame(&["orchestrator", "reviewer-1", "reviewer-2"]);
    for name in ["orchestrator", "reviewer-1", "reviewer-2"] {
        assert!(
            before
                .lines()
                .any(|line| line.contains(name) && line.contains("Idle")),
            "each instance has its own named Idle card: {name}\n{before}"
        );
    }
    assert!(
        !before.contains("coder"),
        "an unstarted role is absent:\n{before}"
    );
    let after = frame(&["orchestrator", "reviewer-2"]);
    assert!(
        !after.contains("reviewer-1") && after.contains("reviewer-2"),
        "only the remaining instances have cards:\n{after}"
    );
    let eager = frame(&["orchestrator", "reviewer", "coder"]);
    assert!(
        eager.contains("reviewer") && eager.contains("coder"),
        "flag-off declared cards remain visible:\n{eager}"
    );
    insta::assert_snapshot!("on_demand_010_two_idle_instances", before);
    insta::assert_snapshot!("on_demand_010_after_close", after);
    insta::assert_snapshot!("on_demand_010_flag_off_declared_roles", eager);
}

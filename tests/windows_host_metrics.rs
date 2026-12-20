//! A Windows daemon tells its clients about the machine it runs on (PRD
//! #2828): the attach server on a real named pipe, asked by the client both
//! the TUI and the desktop app use. No agent is started.
#![cfg(windows)]

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

use std::sync::Arc;

use dot_agent_deck::agent_pty::AgentPtyRegistry;
use dot_agent_deck::daemon_client::{DaemonClient, HostMetricsReport};
use dot_agent_deck::daemon_protocol::{bind_attach_listener, serve_attach};
use spec::spec;

/// Scenario: Serve a deck on a named pipe and ask it for its host through the client library, which asks only a daemon that offers host metrics. The answer has the free and total space of all three folders and both memory figures, and says nothing about the load.
#[spec("protocol/host-metrics/018")]
#[tokio::test]
async fn protocol_host_metrics_018_a_windows_daemon_serves_its_host() {
    child_lifetime_bound::arm();
    let pipe = std::path::PathBuf::from(format!(
        r"\\.\pipe\dot-agent-deck-test-host-metrics-{}",
        std::process::id()
    ));
    let listener = bind_attach_listener(&pipe).expect("the attach pipe");
    let server = tokio::spawn(async move {
        let (events, _) = tokio::sync::broadcast::channel(16);
        serve_attach(listener, Arc::new(AgentPtyRegistry::new()), events).await
    });
    let report = DaemonClient::new(pipe)
        .host_metrics()
        .await
        .expect("an answer");
    server.abort();
    let HostMetricsReport::Available(metrics) = report else {
        panic!("the daemon does not offer host metrics");
    };
    let mut roles: Vec<_> = metrics.disks.iter().map(|d| d.role.as_str()).collect();
    roles.sort_unstable();
    assert_eq!(roles, ["temp_root", "working_root", "worktree_parent"]);
    for disk in &metrics.disks {
        assert!(
            disk.free_bytes.is_some() && disk.total_bytes.is_some(),
            "{disk:?}"
        );
    }
    assert!(metrics.memory_used_bytes.is_some() && metrics.memory_available_bytes.is_some());
    assert_eq!(metrics.load_per_cpu, None);
}

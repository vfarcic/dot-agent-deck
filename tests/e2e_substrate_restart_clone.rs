#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M9b: the daemon process is replaced while an agent's repository
//! is still being cloned on its host.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use std::path::PathBuf;

use dot_agent_deck::agent_pty::{LinkView, PlacementView};
use dot_agent_deck::daemon_client::{AttachConnection, DaemonClient};
use repository::*;
use spec::spec;

const GIT_SAYS: &str = "fatal: CONTROLLED-CLONE-FAILURE-2662";

/// A deck whose one agent's clone is held open by its git: the git writes its
/// pid to `entered`, waits while `hold` is there, and then fails when `fail`
/// is there.
struct HeldClone {
    deck: DeckProcess,
    rt: tokio::runtime::Runtime,
    client: DaemonClient,
    id: String,
    /// The agent's home on its host.
    home: PathBuf,
}

impl HeldClone {
    fn started() -> Self {
        let mut deck = DeckProcess::new();
        deck.fixture_repository();
        // Each line it reads goes to `got` before the pane shows it, so a
        // line the pane shows is already in the file.
        std::fs::write(
            deck.root.join("agent.sh"),
            "stty -echo\necho launched >> \"$HOME/launches\"\nprintf 'AGENT-READY '; stty size\n\
             while IFS= read -r line; do printf 'GOT:%s\\n' \"$line\" >> \"$HOME/got\"; printf 'GOT:%s\\n' \"$line\"; done\n",
        )
        .unwrap();
        let bin = deck.root.join("bin");
        std::fs::rename(bin.join("git"), bin.join("git-unheld")).unwrap();
        let at = |name: &str| {
            let path = deck.root.join(name);
            shlex::try_quote(path.to_str().unwrap())
                .unwrap()
                .into_owned()
        };
        executable(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\ncase \" $* \" in *' clone '*)\n  echo $$ > {entered}\n  \
                 while test -e {hold}; do sleep 0.05; done\n  \
                 if test -e {fail}; then echo '{GIT_SAYS}' >&2; exit 128; fi ;;\nesac\n\
                 exec {unheld} \"$@\"\n",
                entered = at("entered"),
                hold = at("hold"),
                fail = at("fail"),
                unheld = at("bin/git-unheld"),
            ),
        );
        std::fs::write(deck.root.join("hold"), "").unwrap();
        deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
        deck.spawn(false);
        deck.wait_ready();
        let id = started(&deck.socket, "pi", "clone-agent", URL);
        assert!(
            wait(|| deck
                .root
                .join("entered")
                .metadata()
                .is_ok_and(|m| m.len() > 0)),
            "the clone starts"
        );
        let host = std::fs::read_to_string(deck.root.join("state/sd/clone-agent.current"));
        Self {
            rt: runtime(),
            client: DaemonClient::new(deck.socket.clone()),
            id,
            home: PathBuf::from(host.unwrap().trim()).join("home"),
            deck,
        }
    }

    fn release(&self) {
        std::fs::remove_file(self.deck.root.join("hold")).unwrap();
    }

    /// The size the agent's host has for the agent's terminal.
    fn host_size(&self) -> serde_json::Value {
        let status = self
            .home
            .with_file_name(dot_agent_deck::agent_host::E2E_STATUS_FILE);
        let status = std::fs::read(status).unwrap_or_default();
        serde_json::from_slice::<serde_json::Value>(&status).unwrap_or_default()["size"].take()
    }

    fn placement(&self) -> Option<PlacementView> {
        crate::common::agent_records_on(&self.deck.socket)
            .into_iter()
            .find(|record| record.id == self.id)
            .and_then(|record| record.placement)
    }

    /// Replace the daemon with `signal`, and wait until the next one took the
    /// agent back.
    fn replace_daemon(&mut self, signal: i32) {
        self.deck.replace(signal, false);
        assert!(
            reported_restart(&self.deck.socket, &self.id).is_some(),
            "the deck reports the agent taken back"
        );
    }

    fn cloning(&self) -> bool {
        let pid = std::fs::read_to_string(self.deck.root.join("entered")).unwrap();
        std::path::Path::new("/proc").join(pid.trim()).exists()
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.home.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// What `pane` shows up to `marker`, or to its end when there is none.
    fn shown(&self, pane: &mut AttachConnection, marker: Option<&str>) -> String {
        self.rt.block_on(async {
            let mut seen = String::new();
            let read = tokio::time::timeout(LIMIT, async {
                while marker.is_none_or(|marker| !seen.contains(marker)) {
                    match pane.next_output().await.unwrap() {
                        Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                        None => break,
                    }
                }
            })
            .await;
            assert!(read.is_ok(), "waiting for {marker:?}, shown {seen:?}");
            if let Some(marker) = marker {
                assert!(
                    seen.contains(marker),
                    "ended before {marker:?}, shown {seen:?}"
                );
            }
            seen
        })
    }
}

/// Scenario: Start an agent from a repository whose clone is held open, type a line, and replace only the test's daemon, once with SIGTERM and once with SIGKILL. A client of another size attaches to the agent the next daemon took back and types again, and then the clone is let go: the pane shows the checkout, the agent starts once at that client's size, it gets the line typed after the restart exactly once and the earlier one at most once, and nothing calls its start failed.
#[spec("substrate/restart/054")]
#[test]
fn restart_054_a_start_still_cloning_goes_on_after_the_deck_is_replaced() {
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        let mut held = HeldClone::started();
        let mut old = held.rt.block_on(held.client.attach(&held.id)).unwrap();
        held.shown(&mut old, Some("cloning https://example.test"));
        held.rt.block_on(old.write_input(b"before\n")).unwrap();
        held.replace_daemon(signal);
        drop(old);

        let mut pane = held
            .rt
            .block_on(held.client.attach_as_viewer(&held.id, Some((31, 97))))
            .unwrap();
        held.rt.block_on(pane.write_input(b"after\n")).unwrap();
        // A busy machine can bring the client's size to the host only after
        // the clone, and the agent then starts at the old one.
        assert!(
            wait(|| held.host_size() == serde_json::json!([31, 97])),
            "the host has the client's size: {}",
            held.host_size()
        );
        held.release();
        let seen = held.shown(&mut pane, Some("GOT:after"));
        assert!(seen.contains("checked out feature at"), "{seen:?}");
        assert!(seen.contains("AGENT-READY 31 97"), "{seen:?}");
        held.rt.block_on(pane.write_input(b"last\n")).unwrap();
        held.shown(&mut pane, Some("GOT:last"));

        assert_eq!(held.lines("launches").len(), 1, "started once");
        let mut got = held.lines("got");
        if got.first().is_some_and(|line| line == "GOT:before") {
            got.remove(0);
        }
        assert_eq!(got, ["GOT:after", "GOT:last"], "each line once, in order");
        let placement = held.placement().expect("listed");
        assert_eq!(placement.link, LinkView::Connected);
        assert_eq!(placement.start_error, None);
        held.rt.block_on(held.client.stop_agent(&held.id)).unwrap();
    }
}

/// Scenario: Start an agent from a repository whose clone is held open, replace only the test's daemon, and let the clone fail. The pane ends saying the agent did not start and git's reason, the next daemon lists the agent with its start failed and the same reason, and the agent was never started.
#[spec("substrate/restart/055")]
#[test]
fn restart_055_a_clone_that_fails_after_the_deck_is_replaced_says_why() {
    let mut held = HeldClone::started();
    held.replace_daemon(libc::SIGKILL);
    let mut pane = held.rt.block_on(held.client.attach(&held.id)).unwrap();
    std::fs::write(held.deck.root.join("fail"), "").unwrap();
    held.release();
    let seen = held.shown(&mut pane, None);
    assert!(
        seen.contains("the agent did not start on its host") && seen.contains(GIT_SAYS),
        "{seen:?}"
    );
    let placement = held.placement().expect("listed until it is closed");
    assert_eq!(placement.link, LinkView::StartFailed);
    let why = placement.start_error.expect("its reason");
    assert!(seen.contains(&why) && why.contains(GIT_SAYS), "{why:?}");
    assert_eq!(held.lines("launches"), [""; 0], "never started");
}

/// Scenario: Start an agent from a repository whose clone is held open, replace only the test's daemon, and close the agent while the clone is still open. Its pane ends, the git at the clone is stopped, the agent leaves the list, and it was never started.
#[spec("substrate/restart/056")]
#[test]
fn restart_056_a_close_during_the_clone_after_a_restart_still_cancels_it() {
    let mut held = HeldClone::started();
    held.replace_daemon(libc::SIGTERM);
    let mut pane = held.rt.block_on(held.client.attach(&held.id)).unwrap();
    assert!(held.cloning(), "the restart left the clone alone");
    held.rt.block_on(held.client.stop_agent(&held.id)).unwrap();
    held.shown(&mut pane, None);
    assert!(wait(|| !held.cloning()), "the clone is stopped");
    assert!(wait(|| held.placement().is_none()), "no longer listed");
    assert_eq!(held.lines("launches"), [""; 0], "never started");
}

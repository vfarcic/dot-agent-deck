#![cfg(all(feature = "e2e", unix))]

//! Issue #1322 — the TUI half of the docs screenshots. Tooling, not a test.
//!
//! Each `docs_screenshot_<scenario>` function drives the REAL binary in the L2
//! PTY harness — an isolated sandbox with its own HOME, sockets and state dir,
//! so it never sees the developer's running deck — puts a fixed scene on screen
//! (stand-in commands in real panes and synthetic hook events: no real agent,
//! no credential), and writes the vt100 frame as `<scenario>-tui.html` via
//! `xtask_screenshots::terminal_html`. `cargo docs-screenshots` then
//! rasterizes the HTML to `docs/img/<scenario>-tui.png` in Playwright's
//! Chromium, next to the desktop images.
//!
//! Every function is `#[ignore]`d, so `cargo test-e2e` never runs one, and
//! refuses to run without `DAD_DOCS_SCREENSHOTS_TUI_HTML`, so even a
//! `--run-ignored all` writes nothing. Only `cargo docs-screenshots` sets it.
//!
//! The scenario names must match `xtask/screenshots/src/scenarios.rs`; a unit
//! test there fails when they drift. `docs/develop/docs-screenshots.md` is the
//! maintainer page.

dot_agent_deck_test_harness::link!();
#[cfg(target_os = "linux")]
#[path = "support/cluster_reads.rs"]
mod cluster_reads;
#[cfg(target_os = "linux")]
#[path = "support/cluster_terminal.rs"]
#[allow(dead_code)] // The captures read its screen and send it nothing.
mod cluster_terminal;
#[cfg(target_os = "linux")]
#[path = "support/direct_host_restart.rs"]
#[allow(dead_code)] // The captures find their hosts themselves.
mod direct_host_restart;
#[path = "support/directory_repository.rs"]
mod directory;
#[path = "support/fake_releases.rs"]
mod fake_releases;
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/work_journal.rs"]
mod journal;
#[cfg(target_os = "linux")]
#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/inbox_route.rs"]
mod route;
#[path = "support/sidebar_card.rs"]
#[allow(dead_code)] // The ended card is read on Linux only.
mod sidebar_card;
#[cfg(target_os = "linux")]
#[path = "support/substrate_restart.rs"]
#[allow(dead_code)]
mod substrate_restart;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use common::{TuiDeck, TuiDeckBuilder, write_hook_line};
use dot_agent_deck::agent_pty::AgentRecord;
use xtask_screenshots::TUI_HTML_DIR_ENV;
use xtask_screenshots::terminal_html::{RenderOptions, render_page};

/// The terminal every TUI screenshot is taken at. Fixed, so the image size and
/// the layout never depend on the host. Wide enough that the dashboard's card
/// column (a third of the width once panes are open) shows every card's full
/// name, status and prompt without truncating them.
const COLS: u16 = 180;
const ROWS: u16 = 40;

fn html_dir() -> PathBuf {
    let dir = std::env::var_os(TUI_HTML_DIR_ENV).unwrap_or_else(|| {
        panic!(
            "{TUI_HTML_DIR_ENV} is not set: this is the docs-screenshot generator, \
             run it with `cargo docs-screenshots`"
        )
    });
    PathBuf::from(dir)
}

/// Launch the deck for a capture with its own lazily-spawned daemon.
fn launch() -> TuiDeck {
    launch_with(|builder| builder)
}

/// Launch the deck for a capture, with `customize` applied to the builder. No
/// agent credential reaches it: these scenes need no real agent, and their
/// frames are written out as HTML and PNGs, so an ambient `ANTHROPIC_API_KEY`
/// has no business in the process that draws them. On Linux the launched
/// environment is read back to prove it, since the harness would otherwise
/// pass that key through by default.
fn launch_with(customize: impl FnOnce(TuiDeckBuilder) -> TuiDeckBuilder) -> TuiDeck {
    launch_fixture_with("minimal", customize)
}

fn launch_fixture_with(
    fixture: &str,
    customize: impl FnOnce(TuiDeckBuilder) -> TuiDeckBuilder,
) -> TuiDeck {
    let deck = customize(
        TuiDeck::builder()
            .with_pty_size(COLS, ROWS)
            .without_success_recording()
            .without_agent_credentials(),
    )
    .launch_with_fixture(fixture);
    #[cfg(target_os = "linux")]
    {
        let pid = deck
            .child_pid()
            .expect("the PTY backend reports the deck's pid");
        // portable-pty's `pre_exec` closes every fd above 2, std's
        // close-on-exec status pipe included, so `spawn` can return while
        // the child is still the fork of this test process and its environ
        // is this process's own, ambient `ANTHROPIC_API_KEY` and all. Read it
        // only once the pid runs another binary and has an environment: an
        // environ read between the exec's mm switch and its argument setup
        // is empty, which would pass the check below without proving it.
        let test_exe = std::env::current_exe().expect("this test's executable");
        let read_environ = || std::fs::read(format!("/proc/{pid}/environ"));
        let execed = common::wait_until(Duration::from_secs(10), || {
            std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe != test_exe)
                && read_environ().is_ok_and(|env| !env.is_empty())
        });
        assert!(
            execed,
            "the deck process (pid {pid}) never exec'd its binary"
        );
        let environ = read_environ().unwrap_or_else(|e| panic!("read the deck's environment: {e}"));
        for entry in environ.split(|b| *b == 0) {
            for key in common::AGENT_CREDENTIAL_ENV {
                assert!(
                    !entry.starts_with(format!("{key}=").as_bytes()),
                    "{key} reached the capture's deck process"
                );
            }
        }
    }
    deck
}

/// The live-rename scenes' agent: the name it is started with, the name a
/// second client of the sandbox daemon gives it, and the line its stand-in
/// prints, which every scene waits for in its pane.
const RENAME_STARTED_AS: &str = "Checkout review";
const RENAME_RECEIVED: &str = "Payment API review";
const RENAME_PANE_LINE: &str = "Rename demo ready";

/// The footer row of the TUI's Rename editor, `Rename: <text>` with its
/// `[Save]` and `[Cancel]` buttons at the right edge, when it is on screen:
/// what is typed in it, trimmed.
fn rename_editor_text(grid: &str) -> Option<&str> {
    grid.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("Rename:")?;
        let typed = rest.split("[Save]").next()?;
        (rest.contains("[Save]") && rest.contains("[Cancel]")).then(|| typed.trim())
    })
}

/// Stage one live-rename scene in a sandbox: open a pane through the New
/// Agent form, named [`RENAME_STARTED_AS`], running a stand-in that prints
/// [`RENAME_PANE_LINE`]. The `received`, `clear` and `cleared` scenes then
/// have a second client of the sandbox daemon, a `DaemonClient` on its attach
/// socket as the desktop app is, set the agent's name to [`RENAME_RECEIVED`],
/// and `cleared` has it clear the name again; the attached TUI is sent
/// nothing for either and shows them because the daemon tells it. The `edit`
/// and `clear` scenes open the TUI's own Rename editor with `r` and type in it
/// without saving.
fn live_rename_scene(scene: &str) {
    use dot_agent_deck::daemon_client::DaemonClient;
    const BACKSPACE: u8 = 0x7f;
    html_dir();
    let deck = launch_with(|builder| builder.with_launch_subdir(LAUNCH_DIR));
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e"); // Ctrl+N -> directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // confirm the launch directory -> the form
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t"); // Mode -> Name
    deck.send_keys(&vec![BACKSPACE; LAUNCH_DIR.chars().count()]);
    deck.send_keys(RENAME_STARTED_AS.as_bytes());
    deck.send_keys(b"\t"); // Name -> Command
    deck.send_keys(format!("printf '{RENAME_PANE_LINE}\\n'; sleep 600\r").as_bytes());
    deck.wait_for_string(RENAME_PANE_LINE);
    deck.send_keys(b"\x04"); // Ctrl+D -> back to the dashboard
    deck.wait_for_string("[New Agent n/Ctrl+N]");
    let record = wait_for_record(&deck, RENAME_STARTED_AS, |_| true);

    if scene != "live-rename-entry" && scene != "live-rename-edit" {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for the second client");
        let client = DaemonClient::new(deck.attach_socket_path().to_path_buf());
        let label = |name: Option<&str>| {
            runtime
                .block_on(client.set_agent_label(
                    &record.id,
                    name.map(str::to_string),
                    record.cwd.clone(),
                ))
                .expect("the sandbox daemon applies the second client's label");
        };
        label(Some(RENAME_RECEIVED));
        deck.wait_for_string(RENAME_RECEIVED);
        if scene == "live-rename-cleared" {
            label(None);
        }
    }
    if scene == "live-rename-edit" || scene == "live-rename-clear" {
        deck.send_keys(b"r");
        deck.wait_until_grid("the Rename editor is open", |grid| {
            rename_editor_text(grid).is_some()
        });
        // The editor opens holding the current name; empty it.
        deck.send_keys(&[BACKSPACE; 64]);
        if scene == "live-rename-edit" {
            deck.send_keys(RENAME_RECEIVED.as_bytes());
        }
    }
    capture(&deck, scene, |grid| {
        grid.contains(RENAME_PANE_LINE)
            && match scene {
                "live-rename-entry" => {
                    grid.contains(RENAME_STARTED_AS) && grid.contains("[Rename r]")
                }
                "live-rename-edit" => {
                    rename_editor_text(grid) == Some(RENAME_RECEIVED)
                        && grid.contains(RENAME_STARTED_AS)
                }
                "live-rename-clear" => {
                    rename_editor_text(grid) == Some("") && grid.contains(RENAME_RECEIVED)
                }
                "live-rename-received" => {
                    grid.contains(RENAME_RECEIVED) && !grid.contains(RENAME_STARTED_AS)
                }
                "live-rename-cleared" => {
                    !grid.contains(RENAME_RECEIVED) && !grid.contains(RENAME_STARTED_AS)
                }
                other => panic!("no live-rename scene named {other}"),
            }
    });
}

/// Scenario: Open a pane named "Checkout review" through the New Agent form,
/// running a stand-in, and go back to the dashboard: its card carries that
/// name and the footer offers `[Rename r]`; that frame is written as
/// `live-rename-entry-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_live_rename_entry() {
    live_rename_scene("live-rename-entry");
}

/// Scenario: As `live-rename-entry`, then press `r`, empty the Rename editor
/// and type "Payment API review" without saving: the footer reads
/// `Rename: Payment API review` beside `[Save]` and `[Cancel]`, and that frame
/// is written as `live-rename-edit-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_live_rename_edit() {
    live_rename_scene("live-rename-edit");
}

/// Scenario: As `live-rename-entry`, then a second client of the sandbox
/// daemon renames the agent "Payment API review": the TUI, sent no key, shows
/// the new name on the agent's card, and that frame is written as
/// `live-rename-received-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_live_rename_received() {
    live_rename_scene("live-rename-received");
}

/// Scenario: As `live-rename-received`, then press `r` and empty the Rename
/// editor without saving: the footer reads an empty `Rename:` beside `[Save]`
/// and `[Cancel]`, which would clear the name, and that frame is written as
/// `live-rename-clear-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_live_rename_clear() {
    live_rename_scene("live-rename-clear");
}

/// Scenario: As `live-rename-received`, then the second client clears the
/// agent's name: the TUI, sent no key, shows the card under its default name,
/// neither of the two names it had, and that frame is written as
/// `live-rename-cleared-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_live_rename_cleared() {
    live_rename_scene("live-rename-cleared");
}

/// Wait until `ready` holds for the frame, render that same frame, and write
/// it as `<scenario>-tui.html`.
fn capture(deck: &TuiDeck, scenario: &str, ready: impl Fn(&str) -> bool) {
    let captured = capture_unless(deck, scenario, ready, || false);
    assert!(
        captured,
        "a capture that never gives up returned without one"
    );
}

/// What the status line says while the startup hook install's note (PRD #91)
/// is up. Every launch here is a first start in a fresh HOME, so on a machine
/// with an agent on `PATH` the deck installs its hooks and says so for a few
/// seconds; that note is about the capture machine, not the docs.
const STARTUP_HOOK_NOTES: [&str; 2] = ["the deck's hooks for", "hooks could not be updated"];

/// [`capture`], except that it stops waiting and returns `false`, writing
/// nothing, once `give_up` holds before `ready` does. `ready` is checked
/// first, so a frame that is ready is written even as `give_up` turns true.
/// A frame showing a [`STARTUP_HOOK_NOTES`] note is never ready.
/// Returns `true` once the frame is written; the harness's timeout still
/// panics with the final grid if neither ever holds.
fn capture_unless(
    deck: &TuiDeck,
    scenario: &str,
    ready: impl Fn(&str) -> bool,
    give_up: impl Fn() -> bool,
) -> bool {
    let page = deck.capture_screen_when(scenario, |screen| {
        let contents = screen.contents();
        if ready(&contents)
            && !STARTUP_HOOK_NOTES
                .iter()
                .any(|note| contents.contains(note))
        {
            Some(Some(render_page(
                screen,
                &format!("{scenario} (TUI)"),
                &RenderOptions::default(),
            )))
        } else {
            give_up().then_some(None)
        }
    });
    let Some(mut page) = page else {
        return false;
    };
    let shown_dir = match scenario {
        "new-agent" | "new-agent-schedule" | "new-agent-paste" => {
            Some("Dir: /home/dev/demo-project")
        }
        "schedule-edit" => Some("Dir: /home/dev/storefront"),
        "on-demand-entry" => Some("Dir: /home/dev/storefront"),
        _ => None,
    };
    if let Some(display) = shown_dir {
        show_dir(&mut page, display);
        for leak in ["/var/tmp", "dad-tests-", "dad-e2e-"] {
            assert!(!page.contains(leak), "{leak} reaches the {scenario} image");
        }
    }
    if SANDBOX_PATH_SCENES.contains(&scenario) {
        page = scrub_sandbox_paths(&page);
        for leak in ["/var/tmp", "dad-tests-", "dad-e2e-"] {
            assert!(!page.contains(leak), "{leak} reaches the {scenario} image");
        }
    }
    write_page(scenario, &page);
    true
}

/// The scenes whose frame shows the harness's sandbox path outside a field
/// [`capture_unless`] rewrites by name: the form's Dir and the status line's
/// "Created agent … in <dir>".
const SANDBOX_PATH_SCENES: &[&str] = &[
    "substrate-pane",
    "substrate-reconnecting",
    "substrate-team",
    "substrate-team-starting",
    "substrate-team-link-lost",
    "substrate-team-asleep",
    "substrate-blocked",
    "substrate-blocked-list",
    "substrate-blocked-long",
    "substrate-allow-pending",
    "substrate-allow-agent",
    "substrate-allow-deck",
    "substrate-allow-refused",
    "substrate-allow-still-updating",
    "substrate-allow-deck-missed",
    "substrate-network-not-updated",
    "substrate-network-note",
    "substrate-close",
];

/// Every sandbox path in a rendered page, from its root to the end of its
/// run of text, replaced by the docs project's path padded to the same width,
/// so no cell moves.
fn scrub_sandbox_paths(page: &str) -> String {
    const DISPLAY: &str = "/home/dev/demo-project";
    let mut out = String::with_capacity(page.len());
    let mut rest = page;
    while let Some(at) = rest.find("/var/tmp/dad-e2e-") {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c == '<' || c.is_whitespace())
            .unwrap_or(tail.len());
        let width = tail[..end].chars().count();
        assert!(
            DISPLAY.len() <= width,
            "a sandbox path is narrower than the shown one"
        );
        out.push_str(&format!("{DISPLAY:<width$}"));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Show `display`, `Dir: ` and a path, in the New Agent form's Dir field.
fn show_dir(page: &mut String, display: &str) {
    // The form shows the harness's random temp path. Replace only its
    // visible Dir field, before the HTML becomes a published PNG, while
    // keeping the same cell width and the rest of the real frame intact.
    let start = page
        .find("Dir: /")
        .expect("New Agent form has an absolute Dir field");
    let end = start
        + page[start..]
            .find("</span>")
            .expect("Dir field ends in a rendered span");
    let width = page[start..end].chars().count();
    assert!(
        display.len() <= width,
        "Dir field is too narrow for the docs path"
    );
    page.replace_range(start..end, &format!("{display:<width$}"));
}

/// Write a rendered frame as `<scenario>-tui.html`.
fn write_page(scenario: &str, page: &str) {
    let dir = html_dir();
    std::fs::create_dir_all(&dir).expect("create the TUI HTML dir");
    let path = dir.join(format!("{scenario}-tui.html"));
    std::fs::write(&path, page).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

/// One agent on the dashboard: the pane it runs in and the hook events that
/// describe it.
struct Agent {
    session: &'static str,
    agent_type: &'static str,
    name: &'static str,
    cwd: &'static str,
    prompt: &'static str,
    /// The event that sets the card's status, and the tool it names if any.
    status_event: &'static str,
    tool: Option<(&'static str, &'static str)>,
    /// How long ago the agent started, in minutes: its `session_start` is
    /// stamped this far back. No TUI card shows it (a card's clock starts with
    /// its pane, see `quiet_for_secs`), but it is the agent's uptime in the
    /// depicted state, and the desktop fixture's `DOCS_UP_MINUTES` feeds its
    /// Uptime column from this value.
    up_for_minutes: i64,
    /// How long ago its last event was, in whole seconds: the card's `Last:`
    /// label. Seconds rather than the hour-scale ages a hook-only card can show
    /// because a card's last activity never reads older than its pane, and the
    /// pane is opened during the capture (the deck mints the pane's card at
    /// spawn and keeps `last_activity` a high-water mark, `AppState::apply_event`
    /// in `src/state.rs`). How those labels stay the same on every run is in
    /// `docs_screenshot_dashboard`.
    quiet_for_secs: i64,
    /// What the stand-in in the agent's pane prints: a fixed, agent-like
    /// transcript with no timestamps, pids or host paths in it, so the pane
    /// reads the same on every run. Plain ANSI SGR for colour. It must not
    /// contain `●`, which the readiness check counts on the cards.
    transcript: &'static str,
}

/// The four agents the `dashboard` scenario shows. The desktop fixture's `docs`
/// state (`docsAgents` in `desktop/src/data/fixture.ts`) carries the same
/// names, agent types, directory, prompts, tools and ages, and the desktop
/// status each of these hook states maps to, so the TUI and desktop images of
/// this scenario depict one state. Change the two together. The transcripts are
/// the TUI's alone: the desktop overview shows no pane content.
const DASHBOARD_AGENTS: &[Agent] = &[
    Agent {
        session: "docs-plan",
        agent_type: "claude_code",
        name: "Plan / architecture",
        cwd: "/home/dev/storefront",
        prompt: "Map the checkout flow and propose a retry design.",
        status_event: "idle",
        tool: None,
        up_for_minutes: 135,
        quiet_for_secs: 24,
        transcript: concat!(
            "\x1b[1m> Map the checkout flow and propose a retry design.\x1b[0m\r\n",
            "\r\n",
            "  \x1b[36mRead\x1b[0m src/checkout/flow.ts\r\n",
            "  \x1b[36mRead\x1b[0m src/api/payments.ts\r\n",
            "\r\n",
            "  Checkout submits the payment once and treats any failure as final.\r\n",
            "  Proposed retry design:\r\n",
            "\r\n",
            "  1. Send an idempotency key with every payment attempt.\r\n",
            "  2. Retry timeouts and 5xx responses up to three times, with backoff.\r\n",
            "  3. Offer a Retry action on a decline instead of an error page.\r\n",
        ),
    },
    Agent {
        session: "docs-impl",
        agent_type: "codex",
        name: "Desktop implementation",
        cwd: "/home/dev/storefront",
        prompt: "Add the retry action to the checkout view.",
        status_event: "tool_start",
        tool: Some(("Edit", "src/components/RetryPayment.tsx")),
        up_for_minutes: 65,
        quiet_for_secs: 2,
        transcript: concat!(
            "\x1b[1m> Add the retry action to the checkout view.\x1b[0m\r\n",
            "\r\n",
            "\x1b[36m\u{2022}\x1b[0m \x1b[1mExplored\x1b[0m\r\n",
            "  \x1b[2m\u{2514}\x1b[0m Read src/components/CheckoutView.tsx\r\n",
            "    Read src/api/payments.ts\r\n",
            "    Search retryPayment in src\r\n",
            "\r\n",
            "\x1b[36m\u{2022}\x1b[0m The payments API already exposes retryPayment(orderId) with an\r\n",
            "  idempotency key, so the view only needs an action that calls it and\r\n",
            "  reports the outcome.\r\n",
            "\r\n",
            "\x1b[36m\u{2022}\x1b[0m \x1b[1mEditing\x1b[0m src/components/RetryPayment.tsx\r\n",
            "  \x1b[2m 1\x1b[0m \x1b[32m+import { useState } from \"react\";\x1b[0m\r\n",
            "  \x1b[2m 2\x1b[0m \x1b[32m+import { retryPayment } from \"../api/payments\";\x1b[0m\r\n",
            "  \x1b[2m 3\x1b[0m \x1b[32m+\x1b[0m\r\n",
            "  \x1b[2m 4\x1b[0m \x1b[32m+export function RetryPayment({ orderId, onDone }: Props) {\x1b[0m\r\n",
            "  \x1b[2m 5\x1b[0m \x1b[32m+  const [pending, setPending] = useState(false);\x1b[0m\r\n",
            "  \x1b[2m 6\x1b[0m \x1b[32m+\x1b[0m\r\n",
            "  \x1b[2m 7\x1b[0m \x1b[32m+  async function retry() {\x1b[0m\r\n",
            "  \x1b[2m 8\x1b[0m \x1b[32m+    setPending(true);\x1b[0m\r\n",
            "  \x1b[2m 9\x1b[0m \x1b[32m+    await retryPayment(orderId);\x1b[0m\r\n",
            "  \x1b[2m10\x1b[0m \x1b[32m+    setPending(false);\x1b[0m\r\n",
            "  \x1b[2m11\x1b[0m \x1b[32m+    onDone();\x1b[0m\r\n",
            "  \x1b[2m12\x1b[0m \x1b[32m+  }\x1b[0m\r\n",
            "\r\n",
            "\x1b[2m\u{2026} working\x1b[0m\r\n",
        ),
    },
    Agent {
        session: "docs-review",
        agent_type: "claude_code",
        name: "Contract review",
        cwd: "/home/dev/storefront",
        prompt: "Check the payment API for breaking changes.",
        status_event: "tool_start",
        tool: Some(("Bash", "cargo test checkout_retry")),
        up_for_minutes: 70,
        quiet_for_secs: 6,
        transcript: concat!(
            "\x1b[1m> Check the payment API for breaking changes.\x1b[0m\r\n",
            "\r\n",
            "  \x1b[36mRead\x1b[0m src/api/payments.ts\r\n",
            "  \x1b[36mRead\x1b[0m docs/api/payments.md\r\n",
            "\r\n",
            "  retryPayment is new and additive; no existing field changed type.\r\n",
            "  Running the retry tests before signing off.\r\n",
            "\r\n",
            "  \x1b[36mBash\x1b[0m cargo test checkout_retry\r\n",
        ),
    },
    Agent {
        session: "docs-verify",
        agent_type: "open_code",
        name: "User-path verification",
        cwd: "/home/dev/storefront",
        prompt: "Walk the checkout path and report failures.",
        status_event: "waiting_for_input",
        tool: None,
        up_for_minutes: 80,
        quiet_for_secs: 13,
        transcript: concat!(
            "\x1b[1m> Walk the checkout path and report failures.\x1b[0m\r\n",
            "\r\n",
            "  Cart, address and shipping steps pass.\r\n",
            "  A declined card still ends on the generic error page.\r\n",
            "\r\n",
            "  \x1b[33mRe-run the payment step once the retry action lands? (y/n)\x1b[0m\r\n",
        ),
    },
];

/// The agent whose pane the `dashboard` image shows: the one at work, with a
/// diff going into its pane.
const FOCUSED_AGENT: &str = "Desktop implementation";

/// Lines of [`FOCUSED_AGENT`]'s transcript that only its pane shows, so the
/// readiness check can tell that pane is drawn and complete.
const FOCUSED_PANE_LINES: &[&str] = &[
    "Read src/components/CheckoutView.tsx",
    "+    await retryPayment(orderId);",
    "\u{2026} working",
];

/// The directory the deck is launched from, and so the one the new-pane form
/// offers and the panes run in. Named like the hook events' `cwd` so the
/// cards' `Dir:` reads the same whichever of the two it shows.
const LAUNCH_DIR: &str = "storefront";
const DOCS_PROJECT_DIR: &str = "demo-project";

/// The script every stand-in pane runs, the same text for every agent: it
/// takes the file to record its environment's variable names in as `$1` and
/// the transcript to print as `$2`, so no path is ever spliced into it. It
/// records the NAMES and never a value, so the capture can prove no agent
/// credential reached the panes: awk's `ENVIRON` is built from the process's
/// environment entries, each split on its first `=`, and the loop prints only
/// the keys, so a value — newlines included — is never written anywhere. Then
/// it prints the transcript and stays up so the pane stays open.
const STAND_IN_SCRIPT: &str = "awk 'BEGIN { for (name in ENVIRON) print name }' > \"$1\"\n\
                               cat \"$2\"\n\
                               exec sleep 600\n";

/// `s` as one POSIX shell word: wrapped in single quotes, with each `'` in it
/// spelled `'\''` (close the quote, an escaped `'`, reopen). Nothing is
/// special inside single quotes, so any path — spaces, `$`, backticks,
/// apostrophes — reaches the command as the one argument it is.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn shell_word(path: &Path) -> String {
    shell_quote(
        path.to_str()
            .unwrap_or_else(|| panic!("{} is not UTF-8", path.display())),
    )
}

/// Write the stand-in script and each agent's transcript under `dir`, and
/// return the command each agent's pane runs: [`STAND_IN_SCRIPT`] with that
/// agent's env-names file and transcript as its arguments, every path quoted
/// with [`shell_quote`]. The harness temp root is configurable
/// (`DAD_E2E_TMPDIR`), so the paths are not ours to assume shell-safe.
fn write_stand_ins(dir: &Path) -> Vec<String> {
    std::fs::create_dir_all(dir).expect("create the stand-in dir");
    let script = dir.join("stand-in.sh");
    std::fs::write(&script, STAND_IN_SCRIPT).expect("write the stand-in script");
    DASHBOARD_AGENTS
        .iter()
        .map(|agent| {
            let transcript = dir.join(format!("{}.txt", agent.session));
            std::fs::write(&transcript, agent.transcript).expect("write a transcript");
            format!(
                "sh {} {} {}",
                shell_word(&script),
                shell_word(&env_names_path(dir, agent)),
                shell_word(&transcript),
            )
        })
        .collect()
}

fn env_names_path(dir: &Path, agent: &Agent) -> PathBuf {
    dir.join(format!("{}.env-names", agent.session))
}

/// Open `agent`'s pane the way a user does: `Ctrl+N`, confirm the launch
/// directory, then the new-pane form's Name and Command. The form keeps the
/// directory's name in Name and the last command in Command, so each is
/// cleared first; `last_command` is what the previous pane was given. Returns
/// once the pane shows its transcript and the deck is back on the dashboard.
fn open_pane(deck: &TuiDeck, agent: &Agent, command: &str, last_command: &str) {
    const BACKSPACE: u8 = 0x7f;
    deck.send_keys(b"\x0e"); // Ctrl+N -> directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // confirm the launch directory -> the form
    // The button bar also says "New Agent"; wait for the form's bordered
    // title so the keystrokes below cannot land on the picker.
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t"); // Mode -> Name
    deck.send_keys(&vec![BACKSPACE; LAUNCH_DIR.chars().count()]);
    deck.send_keys(agent.name.as_bytes());
    deck.send_keys(b"\t"); // Name -> Command
    deck.send_keys(&vec![BACKSPACE; last_command.chars().count()]);
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r"); // submit; the new pane takes focus
    // The transcript's first line is its prompt, which no card shows yet.
    deck.wait_for_string(&format!("> {}", agent.prompt));
    deck.send_keys(b"\x04"); // Ctrl+D -> back to the dashboard
    deck.wait_for_string("[New Agent n/Ctrl+N]");
}

/// The daemon's record of the pane named `name`, once it has one that
/// satisfies `ready`. The daemon handles every hook connection on its own
/// task, so the capture confirms each event here before sending the next.
fn wait_for_record(
    deck: &TuiDeck,
    name: &str,
    ready: impl Fn(&AgentRecord) -> bool,
) -> AgentRecord {
    let find = || {
        common::agent_records_on(deck.attach_socket_path())
            .into_iter()
            .find(|r| r.display_name.as_deref() == Some(name) && ready(r))
    };
    common::wait_until(Duration::from_secs(10), || find().is_some());
    find().unwrap_or_else(|| {
        panic!(
            "the daemon never reached the expected state for {name}: {:#?}",
            common::agent_records_on(deck.attach_socket_path())
        )
    })
}

fn send(deck: &TuiDeck, event: serde_json::Value) {
    write_hook_line(deck.hook_socket_path(), &event.to_string())
        .expect("write a hook event to the sandbox's hook socket");
}

/// How many times `docs_screenshot_dashboard` builds its scene before it gives
/// up. See [`DashboardScene::capture_at`] for what a missed attempt is.
const DASHBOARD_ATTEMPTS: usize = 3;

/// The `dashboard` scene, staged and waiting for its capture second.
struct DashboardScene {
    deck: TuiDeck,
    /// The whole second, as a Unix timestamp, during which every card's
    /// `Last:` label reads exactly its agent's `quiet_for_secs`. The frame can
    /// only be taken inside it, so a staging that ran past it, or a capture
    /// that never saw every status dot lit inside it, is a missed attempt.
    capture_at: i64,
}

/// Scenario: Launch the deck in a sandbox and open four panes through the
/// new-pane form, each running a stand-in that prints a fixed agent-like
/// transcript. Focus the working agent's pane and go back to the dashboard,
/// then give each agent its fixed type, prompt, tool and status through hook
/// events addressed to its pane, one at a time and each confirmed by the
/// daemon before the next. Once every card shows its name, tool and exact
/// `Last:` age with every status dot lit, and the focused pane shows its
/// transcript beside the card column, write the frame as `dashboard-tui.html`;
/// if that second passes first, build the whole scene again in a fresh
/// sandbox, up to three times.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_dashboard() {
    html_dir();
    let lasts: Vec<String> = DASHBOARD_AGENTS
        .iter()
        .map(|a| format!("Last: {}s ", a.quiet_for_secs))
        .collect();
    let ready = |grid: &str| {
        DASHBOARD_AGENTS.iter().all(|a| {
            grid.contains(a.name)
                && grid.contains(a.prompt)
                && a.tool.is_none_or(|(_, detail)| grid.contains(detail))
        }) && lasts.iter().all(|l| grid.contains(l.as_str()))
            && FOCUSED_PANE_LINES.iter().all(|l| grid.contains(l))
            && !grid.contains("COMMAND MODE")
            // Idle and waiting cards blink their status dot by drawing a space
            // in its place (`flash_dot` in `src/ui.rs`), and nothing else on
            // this screen draws a `●` (the transcripts are written without
            // one), so exactly one per card means every dot is lit and the
            // image never shows a half-blink. A future `●` elsewhere on the
            // dashboard makes this time out, never pass early.
            && grid.matches('●').count() == DASHBOARD_AGENTS.len()
    };
    // A missed capture second is retried by building the whole scene again,
    // never by re-stamping the cards: the only events that move a card's
    // `Last:` also add to what it shows (a second `tool_start` is a second
    // tool line, a second prompt a second prompt line), so a re-stamped scene
    // would not be the same image. The last attempt does not give up, so it
    // fails with the harness's timeout panic and the final grid.
    for attempt in 1..=DASHBOARD_ATTEMPTS {
        let scene = stage_dashboard();
        let last_attempt = attempt == DASHBOARD_ATTEMPTS;
        // The labels roll over at `capture_at + 1`. A frame drawn inside the
        // second can still be the latest one shortly after it ends, so give
        // it until `capture_at + 2` before calling the attempt missed.
        let missed = || !last_attempt && Utc::now().timestamp() >= scene.capture_at + 2;
        if capture_unless(&scene.deck, "dashboard", ready, missed) {
            return;
        }
        eprintln!(
            "docs_screenshot_dashboard: attempt {attempt} of {DASHBOARD_ATTEMPTS} \
             missed its capture second; building the scene again"
        );
    }
    unreachable!("the last attempt either captures or panics");
}

/// Stage the `dashboard` scene in a fresh sandbox: open the four panes, focus
/// [`FOCUSED_AGENT`]'s, and send each agent's stamped events.
fn stage_dashboard() -> DashboardScene {
    // The events come from this process, which is not the pane and so cannot
    // present the per-pane capability the daemon gives each pane's own agent.
    let deck = launch_with(|builder| {
        builder
            .with_launch_subdir(LAUNCH_DIR)
            .impersonating_pane_signals()
    });
    deck.wait_for_string("No active agents");
    let stand_ins = deck.workdir().join("docs-stand-ins");
    let commands = write_stand_ins(&stand_ins);

    let mut last_command = "";
    for (agent, command) in DASHBOARD_AGENTS.iter().zip(&commands) {
        open_pane(&deck, agent, command, last_command);
        last_command = command;
    }

    // Every stand-in wrote its environment's names before printing anything,
    // and none of them may carry an agent credential.
    for agent in DASHBOARD_AGENTS {
        let path = env_names_path(&stand_ins, agent);
        let names = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for key in common::AGENT_CREDENTIAL_ENV {
            assert!(
                !names.lines().any(|name| name == key),
                "{key} reached {}'s pane",
                agent.name
            );
        }
    }

    // The newest pane has focus. Select the focused agent's card (cards are
    // in the order the panes were opened), focus its pane with Enter, and go
    // back to the dashboard, where that pane stays the one shown.
    let newest = DASHBOARD_AGENTS.len() - 1;
    let focused = DASHBOARD_AGENTS
        .iter()
        .position(|a| a.name == FOCUSED_AGENT)
        .expect("FOCUSED_AGENT is one of DASHBOARD_AGENTS");
    deck.send_keys(&vec![b'k'; newest - focused]);
    deck.send_keys(b"\r");
    deck.wait_for_string("[Command Mode Ctrl+D]");
    deck.send_keys(b"\x04");
    deck.wait_for_string("[New Agent n/Ctrl+N]");

    // The cards' `Last:` ages. A card's last activity is a high-water mark
    // that starts at its pane's spawn, so every status event is stamped after
    // the last spawn: at `capture_at` minus the agent's age, on a whole second.
    // With every stamp on a whole second, the four labels roll over together,
    // once a second, and during the second that starts at `capture_at` they
    // read exactly `quiet_for_secs` each. The `ready` check names those
    // labels, so the frame is always taken in that second, and a capture that
    // missed it is retried or times out rather than writing a wrong image.
    // Until then the stamps are in the future and the cards read `Last: 0s`.
    // One clock sample feeds both the capture second and the uptimes.
    let max_quiet = DASHBOARD_AGENTS
        .iter()
        .map(|a| a.quiet_for_secs)
        .max()
        .unwrap_or(0);
    let now = Utc::now();
    let capture_at = now.timestamp() + 2 + max_quiet;
    for agent in DASHBOARD_AGENTS {
        let record = wait_for_record(&deck, agent.name, |_| true);
        let pane_id = record
            .pane_id_env
            .clone()
            .unwrap_or_else(|| panic!("{}'s pane has no pane id", agent.name));
        let started = (now - ChronoDuration::minutes(agent.up_for_minutes)).to_rfc3339();
        let last = chrono::DateTime::from_timestamp(capture_at - agent.quiet_for_secs, 0)
            .expect("a representable instant")
            .to_rfc3339();
        send(
            &deck,
            serde_json::json!({
                "session_id": agent.session,
                "agent_type": agent.agent_type,
                "event_type": "session_start",
                "timestamp": started,
                "cwd": agent.cwd,
                "pane_id": pane_id,
                "agent_id": record.id,
                "metadata": { "display_name": agent.name },
            }),
        );
        let agent_type = serde_json::Value::from(agent.agent_type);
        wait_for_record(&deck, agent.name, |r| {
            r.live.as_ref().is_some_and(|live| {
                live.agent_type.as_ref().map(|t| serde_json::json!(t)) == Some(agent_type.clone())
            })
        });
        let mut event = serde_json::json!({
            "session_id": agent.session,
            "agent_type": agent.agent_type,
            "event_type": agent.status_event,
            "timestamp": last,
            "cwd": agent.cwd,
            "pane_id": pane_id,
            "agent_id": record.id,
            "user_prompt": agent.prompt,
        });
        if let Some((tool, detail)) = agent.tool {
            event["tool_name"] = tool.into();
            event["tool_detail"] = detail.into();
        }
        send(&deck, event);
        wait_for_record(&deck, agent.name, |r| {
            r.live
                .as_ref()
                .is_some_and(|live| live.last_user_prompt.as_deref() == Some(agent.prompt))
        });
    }
    DashboardScene { deck, capture_at }
}

/// `shell_quote` keeps every path one argument, whatever it contains. Runs
/// the quoted words through `sh` rather than comparing strings, so it checks
/// what the pane's shell will actually see.
#[test]
fn shell_quote_keeps_hostile_paths_one_word() {
    let hostile = [
        "/plain/path",
        "/with space/and\ttab",
        "/it's/an apostrophe",
        "/'leading and trailing'",
        "/''",
        "/$(touch pwned)/`id`/$HOME/;rm -rf x",
        "/new\nline",
    ];
    let words: Vec<String> = hostile.iter().map(|s| shell_quote(s)).collect();
    let script = format!("printf '%s\\0' {}", words.join(" "));
    let out = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .expect("run sh");
    assert!(out.status.success(), "sh failed: {out:?}");
    let args: Vec<&[u8]> = out
        .stdout
        .strip_suffix(b"\0")
        .expect("NUL-terminated")
        .split(|b| *b == 0)
        .collect();
    let expected: Vec<&[u8]> = hostile.iter().map(|s| s.as_bytes()).collect();
    assert_eq!(args, expected);
}

/// Scenario: Launch the deck in a sandbox with no agents and write the
/// dashboard's empty state — the `No active agents` hint and the command-mode
/// button bar — as `dashboard-empty-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_dashboard_empty() {
    html_dir();
    let deck = launch();
    capture(&deck, "dashboard-empty", |grid| {
        grid.contains("No active agents") && grid.contains("[New Agent n/Ctrl+N]")
    });
}

/// Scenario: Restore the synthetic Antigravity CLI and replay its permission menu and blocked status signal. Capture the dashboard card showing Needs Input with the permission reason under Dir beside the matching menu in its pane.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_antigravity_needs_input() {
    html_dir();
    const REASON: &str = "Approve Bash: rm -f probe.txt";
    let deck = launch_fixture_with("antigravity", |builder| {
        builder
            .with_env(
                "AGY_TEST_DECK_BIN",
                common::contained_deck_binary().display().to_string(),
            )
            .with_continue_session("probe", "./agy")
    });
    deck.wait_for_string("[Command Mode Ctrl+D]");
    assert!(common::wait_for_path(
        &deck.workdir().join("replay-ready"),
        Duration::from_secs(15)
    ));
    let actions = serde_json::json!([
        {"hook": "session-start.json", "payload": {
            "cwd": "/home/dev/demo-project",
            "workspacePaths": ["/home/dev/demo-project"]
        }},
        {"permission_menu": true},
        {"osc": "blocked", "kind": "permission", "msg": REASON}
    ]);
    let request = deck.workdir().join("request-0.json");
    let temporary = request.with_extension("tmp");
    std::fs::write(&temporary, actions.to_string()).expect("write permission replay");
    std::fs::rename(temporary, request).expect("publish complete permission replay");
    deck.wait_for_string(REASON);
    deck.send_bytes(b"\x04");
    let page = deck.capture_screen_when("antigravity-needs-input", |screen| {
        let grid = screen.contents();
        (grid.contains("Needs Input")
            && grid.contains("Dir:  demo-project")
            && grid.matches(REASON).count() == 2
            && grid.contains("1. Yes, run command")
            && !grid.contains("COMMAND MODE")
            && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
        .then(|| {
            render_page(
                screen,
                "antigravity-needs-input (TUI)",
                &RenderOptions::default(),
            )
        })
    });
    for leak in [
        "/tmp/",
        "/var/tmp",
        "dad-tests-",
        "dad-e2e-",
        env!("CARGO_MANIFEST_DIR"),
        deck.workdir().to_str().expect("UTF-8 sandbox path"),
    ] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("antigravity-needs-input", &page);
}

/// Scenario: Open a stand-in implementation agent on a fixture GitHub branch
/// whose strict offline gh stub reports open PR #1234 with passing CI awaiting
/// review. Capture the dashboard only when its card badge and fixed pane
/// transcript are visible.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_pull_request_badge() {
    html_dir();
    let scratch = common::harness_tempdir().expect("PR screenshot scratch");
    let bin = scratch.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, r#"#!/bin/sh
[ "$1" = pr ] && [ "$2" = list ] || exit 91
shift 2
head= state= repo= fields=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --head) shift; head="$1" ;;
        --state) shift; state="$1" ;;
        --repo) shift; repo="$1" ;;
        --json) shift; fields="$1" ;;
        *) exit 92 ;;
    esac
    shift
done
[ "$head" = feat/pr-badge ] && [ "$repo" = test-org/test-repo ] && [ "$state" = all ] || exit 93
for field in number state isDraft reviewDecision url headRefName statusCheckRollup; do
    case ",$fields," in
        *",$field,"*) ;;
        *) exit 94 ;;
    esac
done
printf '%s\n' '[{"number":1234,"headRefName":"feat/pr-badge","state":"OPEN","isDraft":false,"reviewDecision":"REVIEW_REQUIRED","url":"https://github.com/test-org/test-repo/pull/1234","statusCheckRollup":[{"__typename":"CheckRun","name":"build","status":"COMPLETED","conclusion":"SUCCESS"},{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS"}]}]'
"#).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let deck = launch_with(|builder| {
        builder
            .with_launch_subdir(LAUNCH_DIR)
            .impersonating_pane_signals()
            .with_env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .with_env("DOT_AGENT_DECK_PR_REFRESH_SECS", "1")
    });
    deck.wait_for_string("No active agents");
    let repo = deck.workdir().join(LAUNCH_DIR);
    for args in [
        vec!["init", "-b", "main"],
        vec!["commit", "--allow-empty", "-m", "fixture"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/test-org/test-repo.git",
        ],
        vec!["update-ref", "refs/remotes/origin/main", "HEAD"],
        vec![
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
        vec!["checkout", "-b", "feat/pr-badge"],
    ] {
        let output = common::fixture_git(&repo, scratch.path())
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stand_ins = deck.workdir().join("docs-stand-ins");
    let commands = write_stand_ins(&stand_ins);
    let agent = &DASHBOARD_AGENTS[1];
    open_pane(&deck, agent, &commands[1], "");
    let names = std::fs::read_to_string(env_names_path(&stand_ins, agent)).unwrap();
    for key in common::AGENT_CREDENTIAL_ENV {
        assert!(
            !names.lines().any(|name| name == key),
            "{key} reached the screenshot pane"
        );
    }
    let record = wait_for_record(&deck, agent.name, |_| true);
    let pane_id = record.pane_id_env.expect("screenshot pane id");
    send(
        &deck,
        serde_json::json!({
            "session_id": agent.session,
            "agent_type": agent.agent_type,
            "event_type": "session_start",
            "timestamp": (Utc::now() - ChronoDuration::minutes(agent.up_for_minutes)).to_rfc3339(),
            "cwd": repo,
            "pane_id": pane_id,
            "agent_id": record.id,
            "metadata": { "display_name": agent.name },
        }),
    );
    wait_for_record(&deck, agent.name, |r| {
        r.live.as_ref().is_some_and(|live| {
            live.agent_type.as_ref().map(|kind| serde_json::json!(kind))
                == Some(serde_json::Value::from(agent.agent_type))
        })
    });
    send(
        &deck,
        serde_json::json!({
            "session_id": agent.session,
            "agent_type": agent.agent_type,
            "event_type": "tool_start",
            "timestamp": (Utc::now() + ChronoDuration::seconds(30)).to_rfc3339(),
            "cwd": repo,
            "pane_id": pane_id,
            "agent_id": record.id,
            "user_prompt": agent.prompt,
            "tool_name": "Edit",
            "tool_detail": "src/components/RetryPayment.tsx",
        }),
    );
    capture(&deck, "pull-request-badge", |grid| {
        grid.contains(agent.name)
            && grid.contains(agent.prompt)
            && grid.contains("#1234 ⊙ ✓ ◉")
            && grid.contains("Last: 0s ")
            && grid.contains("Working")
            && !grid.contains("Ctrl+D to type")
            && FOCUSED_PANE_LINES.iter().all(|line| grid.contains(line))
    });
}

/// Scenario: Open one stand-in agent's pane through the new-pane form, give it
/// its fixed type, prompt and Idle status through hook events addressed to its
/// pane, go back to the dashboard with `Ctrl+D` and press `g` on its card. Once
/// the Generate .dot-agent-deck.toml dialog shows `> Yes` and `No` over the
/// card and its pane, with the status dot lit, write the frame as
/// `generate-config-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_generate_config() {
    html_dir();
    // The events come from this process, which is not the pane and so cannot
    // present the per-pane capability the daemon gives each pane's own agent.
    let deck = launch_with(|builder| {
        builder
            .with_launch_subdir(LAUNCH_DIR)
            .impersonating_pane_signals()
    });
    deck.wait_for_string("No active agents");
    let stand_ins = deck.workdir().join("docs-stand-ins");
    let commands = write_stand_ins(&stand_ins);
    // The desktop half shows this same agent (`docs-generate` in
    // `desktop/src/data/fixture.ts`). `open_pane` ends with `Ctrl+D`, back on
    // the dashboard with the new pane's card selected.
    let agent = &DASHBOARD_AGENTS[0];
    open_pane(&deck, agent, &commands[0], "");
    let names = std::fs::read_to_string(env_names_path(&stand_ins, agent)).unwrap();
    for key in common::AGENT_CREDENTIAL_ENV {
        assert!(
            !names.lines().any(|name| name == key),
            "{key} reached the screenshot pane"
        );
    }
    let record = wait_for_record(&deck, agent.name, |_| true);
    let pane_id = record.pane_id_env.clone().expect("screenshot pane id");
    send(
        &deck,
        serde_json::json!({
            "session_id": agent.session,
            "agent_type": agent.agent_type,
            "event_type": "session_start",
            "timestamp": (Utc::now() - ChronoDuration::minutes(agent.up_for_minutes)).to_rfc3339(),
            "cwd": agent.cwd,
            "pane_id": pane_id,
            "agent_id": record.id,
            "metadata": { "display_name": agent.name },
        }),
    );
    wait_for_record(&deck, agent.name, |r| {
        r.live.as_ref().is_some_and(|live| {
            live.agent_type.as_ref().map(|kind| serde_json::json!(kind))
                == Some(serde_json::Value::from(agent.agent_type))
        })
    });
    // Stamped ahead of the clock, so the card reads `Last: 0s` on every run.
    send(
        &deck,
        serde_json::json!({
            "session_id": agent.session,
            "agent_type": agent.agent_type,
            "event_type": agent.status_event,
            "timestamp": (Utc::now() + ChronoDuration::seconds(30)).to_rfc3339(),
            "cwd": agent.cwd,
            "pane_id": pane_id,
            "agent_id": record.id,
            "user_prompt": agent.prompt,
        }),
    );
    wait_for_record(&deck, agent.name, |r| {
        r.live
            .as_ref()
            .is_some_and(|live| live.last_user_prompt.as_deref() == Some(agent.prompt))
    });
    deck.send_keys(b"g");
    capture(&deck, "generate-config", |grid| {
        grid.contains("Generate .dot-agent-deck.toml")
            && grid.contains("> Yes")
            && grid.contains("No ")
            && grid.contains("[Yes] [No]")
            && grid.contains(agent.name)
            && grid.contains(agent.prompt)
            && grid.contains("Last: 0s ")
            && grid.contains("Proposed retry design:")
            // An idle card blinks its status dot (see the `dashboard`
            // capture); exactly one `●` means the image shows it lit.
            && grid.matches('●').count() == 1
    });
}

/// Scenario: Choose the sandbox project's directory, a git repository as a
/// real project is, through Ctrl+N and show the New Agent form before
/// starting any command: `dispatcher` leads the Mode row and is selected
/// (issue #2895), with `No mode` beside it.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_new_agent() {
    html_dir();
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder.with_launch_subdir(DOCS_PROJECT_DIR)
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    capture(&deck, "new-agent", |grid| {
        grid.contains("┌ New Agent")
            && grid.contains(DOCS_PROJECT_DIR)
            && grid.contains("[dispatcher]")
            && grid.contains("No mode")
            && grid.contains("dispatcher mode")
    });
}

/// Scenario: Choose the sandbox project's directory through Ctrl+N and click
/// the built-in `schedule` chip under Mode. The form's free-text field reads
/// `Authoring agent:`, with the hint that it is not the schedule's command.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_new_agent_schedule() {
    html_dir();
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder.with_launch_subdir(DOCS_PROJECT_DIR)
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    let (col, row) = deck.wait_for_in_grid("[schedule]");
    deck.click(col, row);
    capture(&deck, "new-agent-schedule", |grid| {
        grid.contains("schedule mode")
            && grid.contains(DOCS_PROJECT_DIR)
            && grid.contains("Authoring agent:")
            && grid.contains("Not the schedule's command: this agent sets that.")
    });
}

/// Scenario: Choose the sandbox project's directory through Ctrl+N, press Tab
/// to the Command field and paste two lines. The form shows them in that field
/// as one line and stays open.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_new_agent_paste() {
    html_dir();
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder.with_launch_subdir(DOCS_PROJECT_DIR)
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("[No mode]");
    deck.send_keys(b"\r"); // Mode → Name
    deck.send_keys(b"\t"); // Name → Command
    deck.send_bytes(b"\x1b[200~claude --model opus\r--permission-mode plan\r\x1b[201~");
    capture(&deck, "new-agent-paste", |grid| {
        grid.contains("┌ New Agent")
            && grid.contains(DOCS_PROJECT_DIR)
            && grid.contains("claude --model opus --permission-mode plan")
    });
}

/// What the `add-deck-agent` scene's pane runs: a stand-in that fetches the
/// briefing the deck delivered, once, and prints the start of the message
/// (from its header, without the session preamble before it), as many whole
/// lines as fit the pane, redrawn when the pane is resized. Nothing
/// else: no ready markers or composer, so the image shows the pane as a user
/// would see an agent that has just read its task. The deck's doorbell lines
/// arrive on its input, which it reads and ignores.
const ADD_DECK_STAND_IN: &str = r#"import os, select, subprocess, sys, termios, time, tty
tty.setraw(0, termios.TCSANOW)
text = ''
deadline = time.time() + 60
while time.time() < deadline:
    result = subprocess.run([sys.argv[1], 'inbox', 'fetch'], capture_output=True, timeout=8)
    if b' remote add ' in result.stdout:
        text = result.stdout.decode('utf-8', 'replace')
        # From the message itself: the session preamble before it is the
        # deck's general note to any agent, not this task.
        # The header starts a line; the preamble quotes its form mid-line.
        text = text[text.find('\n[dot-agent-deck message ') + 1:]
        break
    time.sleep(0.2)
def draw():
    cols, rows = os.get_terminal_size(0)
    shown, budget = [], rows - 1
    for line in text.split('\n'):
        need = max(1, -(-len(line) // max(cols, 1)))
        if need > budget:
            break
        shown.append(line)
        budget -= need
    os.write(1, ('\x1b[2J\x1b[H' + '\r\n'.join(shown)).encode())
draw()
geometry = os.get_terminal_size(0)
while True:
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
    if os.get_terminal_size(0) != geometry:
        geometry = os.get_terminal_size(0)
        draw()
"#;

/// Scenario: With the TUI open, run `dot-agent-deck remote setup --command`
/// with a stand-in agent, then press `1` to open its card's pane. The deck
/// names its card `add a deck` and delivers the briefing; the stand-in fetches
/// it and prints its start, and a Claude Code session event gives the card
/// Claude Code's badge. Capture the pane with the briefing's opening and its
/// "First, ask" section in view.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_agent() {
    html_dir();
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder
            .with_launch_subdir(DOCS_PROJECT_DIR)
            .with_env("DOT_AGENT_DECK_DOORBELL_TICK_MS", "25")
            .with_env("PATH", "/usr/bin:/bin")
    });
    deck.wait_for_string("No active agents");
    let script = deck.workdir().join(".add-deck-stand-in.py");
    std::fs::write(&script, ADD_DECK_STAND_IN).unwrap();
    let quote = |s: &str| s.replace('\'', "'\\''");
    let command = common::capability_export_command(&format!(
        "exec python3 '{}' '{}'",
        quote(&script.to_string_lossy()),
        quote(&common::contained_deck_binary().to_string_lossy()),
    ));
    let setup = deck.run_deck_cli(deck.home_dir(), &["remote", "setup", "--command", &command]);
    assert!(
        setup.status.success(),
        "remote setup must start the stand-in: {}{}",
        String::from_utf8_lossy(&setup.stdout),
        String::from_utf8_lossy(&setup.stderr)
    );

    let name = dot_agent_deck::remote_setup::DISPLAY_NAME;
    let record = wait_for_record(&deck, name, |r| r.pane_id_env.is_some());
    deck.wait_for_string(name);
    // Card 1's pane, opened as a user would from command mode.
    deck.send_keys(b"1");
    let pane_id = record.pane_id_env.clone().unwrap();
    // What the card shows of the agent comes from its hooks: this is the line
    // a current Claude Code's hooks send, attested by the pane's capability
    // token (the deck refuses a pane's event without it) and stamped with the
    // sending deck's build, so the card carries no notice about old hooks.
    let cwd = record.cwd.clone().expect("the add-deck pane's directory");
    let token = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(common::recorded_hook_capability(
            Path::new(&cwd),
            &record.id,
        ))
        .expect("the stand-in's hook capability");
    send(
        &deck,
        serde_json::json!({
            "session_id": "docs-add-deck",
            "agent_type": "claude_code",
            "event_type": "session_start",
            "timestamp": Utc::now().to_rfc3339(),
            "cwd": cwd,
            "pane_id": pane_id,
            "agent_id": record.id,
            "token": token,
            "deck_build": inbox::SYNTHETIC_DECK_BUILD,
            "metadata": { "display_name": name },
        }),
    );
    wait_for_record(&deck, name, |r| {
        r.live.as_ref().is_some_and(|live| {
            live.agent_type.as_ref().map(|kind| serde_json::json!(kind))
                == Some(serde_json::json!("claude_code"))
        })
    });

    // The pane prints the deck's own path and the scene's directories, all
    // under the harness's temp root; the image shows the paths a user's
    // machine has. Longest first, so a path inside another is not split.
    let root = deck.workdir().to_path_buf();
    let root_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 folder name")
        .to_string();
    let swaps = [
        (
            common::contained_deck_binary().display().to_string(),
            "/home/dev/.local/bin/dot-agent-deck".to_string(),
        ),
        // `remote setup` starts the agent in HOME, which is inside the root.
        (
            deck.home_dir().display().to_string(),
            "/home/dev".to_string(),
        ),
        (root.display().to_string(), "/home/dev".to_string()),
    ];
    let page = deck.capture_screen_when("add-deck-agent", |screen| {
        let grid = screen.contents();
        // `remote setup` starts the pane at 80 columns; the stand-in redraws
        // at the pane's width once the TUI resizes it, and only that frame
        // keeps this phrase on one row.
        if !(grid.contains("You are helping the user add a deck")
            && grid.contains("dot-agent-deck: install the deck there")
            && grid.contains("## First, ask")
            && grid.contains("Claude")
            && !grid.contains("Created agent")
            && !grid.contains("too old")
            && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
        {
            return None;
        }
        // The card names the agent's folder, HOME, by its last component.
        let redacted = redact_screen(
            screen,
            &swaps,
            &[(root_name.as_str(), "dev"), ("Dir:  home", "Dir:  dev")],
        );
        let text = redacted.screen().contents();
        for leak in [
            "/var/tmp",
            "dad-tests-",
            "dad-e2e-",
            "deck-under-test",
            "DOORBELL",
            "COMPOSER:",
            root_name.as_str(),
        ] {
            assert!(
                !text.contains(leak),
                "{leak} reaches the add-deck-agent image:\n{text}"
            );
        }
        Some(render_page(
            redacted.screen(),
            "add-deck-agent (TUI)",
            &RenderOptions::default(),
        ))
    });
    write_page("add-deck-agent", &page);
}

/// A copy of `screen` with paths swapped for the ones a user's machine has.
///
/// `wrapped` swaps text inside the open pane, where the agent's terminal wraps
/// a long line across rows: each wrapped line (rows filled to the pane's last
/// column run on into the next) is joined, swapped and wrapped again at the
/// pane's width into the rows it had, so a path split across two rows is
/// found and the line reads as the terminal would print it. Each replacement
/// must be no longer than what it replaces. `cells` swaps text outside the
/// pane in place, padded to the same width, for a short name on a card.
fn redact_screen(
    screen: &vt100::Screen,
    wrapped: &[(String, String)],
    cells: &[(&str, &str)],
) -> vt100::Parser {
    let (rows, cols) = screen.size();
    let mut copy = vt100::Parser::new(rows, cols, 0);
    copy.process(screen.contents_formatted().as_bytes());
    let (rows, cols) = (rows.get(), cols.get());
    let text = |r: u16, from: u16, to: u16| -> Vec<String> {
        (from..to)
            .map(|c| {
                screen
                    .cell(r, c)
                    .map(|cell| cell.contents().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| " ".to_string())
            })
            .collect()
    };
    let mut writes: Vec<(u16, u16, String)> = Vec::new();
    // The pane: the box whose top-left corner is the first `┌` on screen.
    let corner = (0..rows).find_map(|r| {
        let row = text(r, 0, cols);
        row.iter().position(|c| c == "┌").map(|c| (r, c as u16))
    });
    let mut pane_rows = 0..0;
    let mut pane_left = cols;
    if let Some((top, left)) = corner {
        let right = (left + 1..cols)
            .find(|&c| text(top, c, c + 1)[0] == "┐")
            .expect("the pane's top-right corner");
        let bottom = (top + 1..rows)
            .find(|&r| text(r, left, left + 1)[0] == "└")
            .expect("the pane's bottom-left corner");
        let (from, to) = (left + 1, right);
        pane_rows = top..bottom + 1;
        pane_left = left;
        let width = usize::from(to - from);
        let mut r = top + 1;
        while r < bottom {
            let mut group = vec![r];
            while text(*group.last().unwrap(), to - 1, to)[0] != " "
                && *group.last().unwrap() + 1 < bottom
            {
                group.push(group.last().unwrap() + 1);
            }
            let joined: String = group.iter().map(|&g| text(g, from, to).concat()).collect();
            let joined = joined.trim_end().to_string();
            let mut swapped = joined.clone();
            for (old, new) in wrapped {
                assert!(new.len() <= old.len(), "a replacement grows its line");
                swapped = swapped.replace(old.as_str(), new);
            }
            if swapped != joined {
                let chars: Vec<char> = swapped.chars().collect();
                for (i, &g) in group.iter().enumerate() {
                    let piece: String = chars.iter().skip(i * width).take(width).collect();
                    writes.push((g, from, format!("{piece:<width$}")));
                }
            }
            r = group.last().unwrap() + 1;
        }
    }
    for r in 0..rows {
        let end = if pane_rows.contains(&r) {
            pane_left
        } else {
            cols
        };
        let row = text(r, 0, end).concat();
        for (old, new) in cells {
            if let Some(byte) = row.find(old) {
                let col = row[..byte].chars().count() as u16;
                let wide = old.chars().count();
                writes.push((r, col, format!("{new:<wide$}")));
            }
        }
    }
    for (r, c, piece) in writes {
        copy.process(format!("\x1b[{};{}H\x1b[0m{piece}", r + 1, c + 1).as_bytes());
    }
    copy
}

/// Scenario: Activate the project's demo-loop orchestration with two stand-in
/// roles, then address synthetic working events to their real pane IDs. Capture
/// its active tab only when both role cards show their work and fixed ages.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_orchestration() {
    html_dir();
    for attempt in 1..=DASHBOARD_ATTEMPTS {
        let scene = stage_orchestration();
        let ready = |grid: &str| {
            grid.contains("demo-loop [×]")
                && grid.contains("planner")
                && grid.contains("builder")
                && grid.contains("Planning the checkout retry flow")
                && grid.contains("Plan the checkout retry flow.")
                && grid.contains("Implement the checkout retry flow.")
                && grid.contains("src/checkout/flow.ts")
                && grid.contains("src/checkout/RetryPayment.tsx")
                && grid.contains("Last: 2s ")
                && grid.contains("Last: 3s ")
                && grid.matches("Working").count() == 2
                && grid.matches('●').count() == 2
                && !grid.contains("No agent")
                && !grid.contains("Launch an agent to get started")
                && !grid.contains("Activated orchestration")
        };
        let last_attempt = attempt == DASHBOARD_ATTEMPTS;
        let missed = || !last_attempt && Utc::now().timestamp() >= scene.capture_at + 2;
        if capture_unless(&scene.deck, "orchestration", ready, missed) {
            return;
        }
        eprintln!(
            "docs_screenshot_orchestration: attempt {attempt} of {DASHBOARD_ATTEMPTS} \
             missed its capture second; building the scene again"
        );
    }
    unreachable!("the last attempt either captures or panics");
}

/// A fresh orchestration whose role hooks are stamped for one capture second.
fn stage_orchestration() -> DashboardScene {
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder
            .with_launch_subdir(DOCS_PROJECT_DIR)
            .impersonating_pane_signals()
    });
    // PRD #1885: the harness pre-approves a config at the fixture root, and
    // this fixture keeps its config in the launch subdir. Approve it the way a
    // user who approved the project once has, or the trust prompt stands in
    // front of the orchestration and nothing spawns.
    deck.approve_project_trust(&deck.workdir().join(DOCS_PROJECT_DIR));
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right ×2 passes No mode to the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.wait_for_string("Orch: demo-loop");
    deck.send_keys(b"\r");
    deck.send_keys(&vec![0x7f; "demo-project-orchestrator-1".len()]);
    deck.send_keys(b"demo-loop");
    deck.send_keys(b"\r");
    wait_for_record(&deck, "planner", |_| true);
    wait_for_record(&deck, "builder", |_| true);

    // A role card's last activity starts at its pane's spawn. Stamp both
    // status events after both panes exist, on whole seconds, so their Last:
    // labels roll over together and the ready check captures exactly one
    // second. Rebuild the scene if that second is missed.
    let now = Utc::now();
    // The activation banner has a 15-second TTL. Its lifetime starts before
    // this clock sample, so 18 seconds leaves room for its next redraw to
    // clear it before the capture second.
    let capture_at = now.timestamp() + 18;
    for (role, agent_type, session, prompt, tool, detail, quiet_for_secs) in [
        (
            "planner",
            "claude_code",
            "docs-orch-planner",
            "Plan the checkout retry flow.",
            "Read",
            "src/checkout/flow.ts",
            2,
        ),
        (
            "builder",
            "codex",
            "docs-orch-builder",
            "Implement the checkout retry flow.",
            "Edit",
            "src/checkout/RetryPayment.tsx",
            3,
        ),
    ] {
        let record = wait_for_record(&deck, role, |_| true);
        let pane_id = record
            .pane_id_env
            .clone()
            .unwrap_or_else(|| panic!("{role}'s pane has no pane id"));
        send(
            &deck,
            serde_json::json!({
                "session_id": session,
                "agent_type": agent_type,
                "event_type": "session_start",
                "timestamp": (now - ChronoDuration::minutes(30)).to_rfc3339(),
                "cwd": "/home/dev/demo-project",
                "pane_id": pane_id,
                "agent_id": record.id,
                "metadata": { "display_name": role },
            }),
        );
        let expected_type = serde_json::Value::from(agent_type);
        wait_for_record(&deck, role, |r| {
            r.live.as_ref().is_some_and(|live| {
                live.agent_type.as_ref().map(|t| serde_json::json!(t))
                    == Some(expected_type.clone())
            })
        });
        send(
            &deck,
            serde_json::json!({
                "session_id": session,
                "agent_type": agent_type,
                "event_type": "tool_start",
                "timestamp": chrono::DateTime::from_timestamp(capture_at - quiet_for_secs, 0)
                    .expect("a representable instant")
                    .to_rfc3339(),
                "cwd": "/home/dev/demo-project",
                "pane_id": pane_id,
                "agent_id": record.id,
                "user_prompt": prompt,
                "tool_name": tool,
                "tool_detail": detail,
            }),
        );
        wait_for_record(&deck, role, |r| {
            r.live
                .as_ref()
                .is_some_and(|live| live.last_user_prompt.as_deref() == Some(prompt))
        });
    }
    DashboardScene { deck, capture_at }
}

/// Scenario: Start demo-loop's synthetic role panes with the planner's queued
/// startup remit, then post a task to the builder while both are working.
/// Capture their queued badges beside the work shown in the desktop scenario.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_agent_messaging() {
    html_dir();
    for attempt in 1..=DASHBOARD_ATTEMPTS {
        let scene = stage_orchestration();
        // Activation already queued the planner's startup remit. The stand-in
        // deliberately leaves it pending, just as the builder leaves its task.
        let builder = wait_for_record(&scene.deck, "builder", |_| true);
        common::post_message_on(
            scene.deck.attach_socket_path(),
            builder.pane_id_env.as_deref().expect("builder's pane id"),
            &builder.id,
            "Check the checkout retry tests after the current task.",
        )
        .expect("post a synthetic queued task");
        let ready = |grid: &str| {
            grid.contains("demo-loop [×]")
                && grid.contains("planner")
                && grid.contains("builder")
                && grid.matches("✉1 queued").count() == 2
                && grid.matches("Working").count() == 2
                && grid.matches('●').count() == 2
                && grid.contains("Last: 2s ")
                && grid.contains("Last: 3s ")
                && grid.contains("Planning the checkout retry flow")
                && !grid.contains("Activated orchestration")
        };
        let missed =
            || attempt < DASHBOARD_ATTEMPTS && Utc::now().timestamp() >= scene.capture_at + 2;
        if capture_unless(&scene.deck, "agent-messaging", ready, missed) {
            return;
        }
    }
    unreachable!("the final attempt captures or panics");
}

/// Scenario: Open the Schedules manager over an empty dashboard with one
/// disabled nightly-triage task. Its longer name leaves a visible gap between
/// the NAME and STATUS headers while keeping the next-fire field stable.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_schedules() {
    html_dir();
    let scratch = common::harness_tempdir().expect("schedules scratch directory");
    let schedules = scratch.path().join("schedules.toml");
    std::fs::write(
        &schedules,
        "[[scheduled_tasks]]\nname = \"nightly-triage\"\ncron = \"0 9 * * *\"\nworking_dir = \"/home/dev/storefront\"\ncommand = \"cat\"\nprompt = \"Summarize checkout changes.\"\nenabled = false\n",
    )
    .expect("write docs schedule");
    let deck = launch_with(|builder| {
        builder.with_env("DOT_AGENT_DECK_SCHEDULES", schedules.to_string_lossy())
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"S");
    capture(&deck, "schedules", |grid| {
        grid.lines()
            .any(|line| line.contains("NAME ") && line.contains("STATUS"))
            && grid.contains("NEXT FIRE")
            && grid.contains("nightly-triage")
            && grid.contains("disabled")
    });
}

/// Scenario: Open the Schedules manager over a deck with no `default_command`
/// and one schedule that runs OpenCode, press `e` and confirm its directory.
/// The Edit Schedule form's Authoring agent field offers `opencode`, the
/// schedule's own agent, rather than `claude`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_schedule_edit() {
    html_dir();
    let scratch = common::harness_tempdir().expect("schedules scratch directory");
    let storefront = scratch.path().join("storefront");
    std::fs::create_dir(&storefront).expect("create the schedule's directory");
    let schedules = scratch.path().join("schedules.toml");
    std::fs::write(
        &schedules,
        format!(
            "[[scheduled_tasks]]\nname = \"nightly-triage\"\ncron = \"0 9 * * *\"\nworking_dir = {dir}\ncommand = 'opencode run \"Summarize checkout changes.\"'\nprompt = \"Summarize checkout changes.\"\nenabled = true\n",
            dir = toml::Value::String(storefront.to_string_lossy().into_owned()),
        ),
    )
    .expect("write docs schedule");
    let deck = launch_with(|builder| {
        builder.with_env("DOT_AGENT_DECK_SCHEDULES", schedules.to_string_lossy())
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"S");
    deck.wait_for_string("nightly-triage");
    deck.send_keys(b"e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    capture(&deck, "schedule-edit", |grid| {
        grid.contains("Edit Schedule")
            && grid.contains("Authoring agent: opencode")
            && grid.contains("Not the schedule's command: this agent sets that.")
    });
}

/// The host the `host-metrics` capture reports: the desktop fixture's local
/// deck (`fixtureHostMetrics("local")` in `desktop/src/data/fixture.ts`), so
/// the TUI and desktop images show the same machine. Change the two together.
const HOST_SAMPLE: &str = r#"{
    "disks": [
        {"role": "working_root", "free_bytes": 137438953472, "total_bytes": 549755813888},
        {"role": "worktree_parent", "free_bytes": 137438953472, "total_bytes": 549755813888},
        {"role": "temp_root", "free_bytes": 6442450944, "total_bytes": 68719476736}
    ],
    "load_per_cpu": 0.42,
    "cpu_count": 16,
    "memory_used_bytes": 19864223744,
    "memory_available_bytes": 46707769344,
    "sampled_at_ms": 1700000000000,
    "sample_age_ms": 0
}"#;

/// Scenario: Press `m` on the empty dashboard, with the daemon reporting a
/// fixed host sample, so the Host of this deck overlay shows per-role disk,
/// load per core and memory, with the temp root's 9%
/// free marked as a warning by the daemon's default thresholds.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_host_metrics() {
    html_dir();
    let deck =
        launch_with(|builder| builder.with_env("DOT_AGENT_DECK_E2E_HOST_SAMPLE", HOST_SAMPLE));
    deck.wait_for_string("No active agents");
    deck.send_keys(b"m");
    // The overlay's first and last rows, so a frame caught while it is still
    // being drawn is not the one written.
    capture(&deck, "host-metrics", |grid| {
        grid.contains("Host of this deck")
            && grid.contains("0.42 across 16 cores")
            && grid.contains("(warning)")
            && grid.contains("Memory available")
            && grid.contains("Press Esc to close")
    });
}

/// Scenario: Open the dashboard's question-mark help overlay so the keyboard
/// shortcuts and their plain-English actions are visible.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_help() {
    html_dir();
    let deck = launch();
    deck.wait_for_string("No active agents");
    deck.send_keys(b"?");
    // The overlay's first and last lines, so a frame caught while it is still
    // being drawn is not the one written.
    capture(&deck, "help", |grid| {
        grid.contains("Create new agent")
            // PRD #2905: Help keeps the What's new list reachable.
            && grid.contains("What's new: list / dismiss")
            && grid.contains("┌ Help")
            && grid.contains("Press ? or Esc to close")
    });
}

/// The What's new scenes' entries: the release, the one it upgraded from, and
/// the same new item and sample removal the desktop app's `whats-new` shot
/// shows, so the two clients' images depict one state.
const WHATS_NEW_RUNNING: &str = "0.53.0";
const WHATS_NEW_PREVIOUS: &str = "0.52.4";
const WHATS_NEW_ENTRIES: &str = r#"[[release]]
version = "0.53.0"

[[release.entry]]
kind = "new"
text = "What's new lists what changed after an upgrade, in the TUI and the desktop app."
page = "upgrading"

[[release.entry]]
kind = "removed"
text = "The dashboard's Compact layout is removed."
instead = "Columns, to choose what the table shows"
page = "desktop/dashboard"
"#;

/// PRD #2905 — a preview seam: shoot the What's new scenes with another
/// entries file, such as a release's drafted entries, without changing the
/// fixture above. `…_ENTRIES` names the file, and `…_RUNNING` and
/// `…_PREVIOUS` the versions (default: the fixture's); `…_ROWS` scrolls
/// the list down that many rows before capturing it. With `…_ENTRIES`
/// set, the scenes wait for the hint and the list rather than for the
/// fixture's own text. Unset, the scenes are the docs' images.
const WHATS_NEW_PREVIEW_ENTRIES_ENV: &str = "DAD_DOCS_SCREENSHOTS_WHATS_NEW_ENTRIES";
const WHATS_NEW_PREVIEW_RUNNING_ENV: &str = "DAD_DOCS_SCREENSHOTS_WHATS_NEW_RUNNING";
const WHATS_NEW_PREVIEW_PREVIOUS_ENV: &str = "DAD_DOCS_SCREENSHOTS_WHATS_NEW_PREVIOUS";
const WHATS_NEW_PREVIEW_ROWS_ENV: &str = "DAD_DOCS_SCREENSHOTS_WHATS_NEW_ROWS";

/// The What's new scenes' inputs: the fixture, or the preview the
/// `DAD_DOCS_SCREENSHOTS_WHATS_NEW_*` variables name.
struct WhatsNewScene {
    entries: String,
    running: String,
    previous: String,
    preview: bool,
    rows: usize,
}

impl WhatsNewScene {
    fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let preview = var(WHATS_NEW_PREVIEW_ENTRIES_ENV);
        let entries = match &preview {
            Some(path) => std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("read {WHATS_NEW_PREVIEW_ENTRIES_ENV} {path}: {e}")),
            None => WHATS_NEW_ENTRIES.to_string(),
        };
        Self {
            entries,
            running: var(WHATS_NEW_PREVIEW_RUNNING_ENV)
                .unwrap_or_else(|| WHATS_NEW_RUNNING.to_string()),
            previous: var(WHATS_NEW_PREVIEW_PREVIOUS_ENV)
                .unwrap_or_else(|| WHATS_NEW_PREVIOUS.to_string()),
            preview: preview.is_some(),
            rows: var(WHATS_NEW_PREVIEW_ROWS_ENV).map_or(0, |n| {
                n.parse()
                    .unwrap_or_else(|e| panic!("{WHATS_NEW_PREVIEW_ROWS_ENV}={n}: {e}"))
            }),
        }
    }

    /// The footer hint's sentence.
    fn hint(&self) -> String {
        format!(
            "What's new in DOT Deck v{} since v{}.",
            self.running, self.previous
        )
    }
}

/// Launch the deck as `scene.running` after `scene.previous` ran, with a
/// What's new list due. `dir` holds the entries and the seen-state.
fn launch_whats_new(dir: &Path, scene: &WhatsNewScene) -> TuiDeck {
    let entries = dir.join("whats-new.toml");
    std::fs::write(&entries, &scene.entries).expect("write the What's new entries");
    let state = dir.join("whats-new-state.json");
    std::fs::write(
        &state,
        format!(
            r#"{{"last_run": "{0}", "seen_through": "{0}"}}"#,
            scene.previous
        ),
    )
    .expect("write the What's new state");
    launch_with(|builder| {
        builder
            .with_env("DOT_AGENT_DECK_WHATS_NEW_STATE", state.to_string_lossy())
            .with_env("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", &scene.running)
            .with_env(
                "DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES",
                entries.to_string_lossy(),
            )
    })
}

/// Scenario: Start the deck as 0.53.0 after 0.52.4 ran, with a What's new
/// list due, and capture the empty dashboard with the footer's What's new
/// hint and its `[What's new W]` and `[Dismiss H]` buttons as
/// `whats-new-hint-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_whats_new_hint() {
    html_dir();
    let dir = common::harness_tempdir().expect("What's new dir");
    let scene = WhatsNewScene::from_env();
    let deck = launch_whats_new(dir.path(), &scene);
    let hint = scene.hint();
    capture(&deck, "whats-new-hint", |grid| {
        grid.contains("No active agents")
            && grid.contains(&hint)
            && grid.contains("[What's new W]")
            && grid.contains("[Dismiss H]")
    });
}

/// Scenario: Start the deck as 0.53.0 after 0.52.4 ran, press `W` on the
/// footer's What's new hint, and capture the list: 0.53.0's removal first,
/// under Removed, naming what to use instead, and its new item under New and
/// changed, each with its docs command, with `[Ask your agent a]` below, as `whats-new-list-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_whats_new_list() {
    html_dir();
    let dir = common::harness_tempdir().expect("What's new dir");
    let scene = WhatsNewScene::from_env();
    let deck = launch_whats_new(dir.path(), &scene);
    deck.wait_for_string(&scene.hint());
    deck.send_keys(b"W");
    deck.wait_for_string("[Ask your agent a]");
    for _ in 0..scene.rows {
        deck.send_keys(b"j");
    }
    // The border counts the rows above, so the frame waits for the keys.
    let scrolled = match scene.rows {
        0 => String::new(),
        rows => format!("\u{2191} {rows} more"),
    };
    let preview = scene.preview;
    capture(&deck, "whats-new-list", |grid| {
        let list = grid.contains("[Ask your agent a]") && grid.contains(&scrolled);
        if preview {
            return list && grid.contains("dot-agent-deck docs ");
        }
        list && grid.contains("What's new lists what changed after an upgrade")
            && grid.contains("dot-agent-deck docs upgrading")
            && grid.contains("Removed")
            && grid.contains("Instead: Columns, to choose what the table shows")
    });
}

/// Scenario: Start the deck as 0.53.0 after 0.52.4 ran, open the What's new
/// list with `W`, press `a`, and capture the New Agent form it opens, showing
/// only Command with Claude Code filled in, as `whats-new-ask-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_whats_new_ask() {
    html_dir();
    let dir = common::harness_tempdir().expect("What's new dir");
    let scene = WhatsNewScene::from_env();
    let deck = launch_whats_new(dir.path(), &scene);
    deck.wait_for_string(&scene.hint());
    deck.send_keys(b"W");
    deck.wait_for_string("[Ask your agent a]");
    deck.send_keys(b"a");
    capture(&deck, "whats-new-ask", |grid| {
        grid.contains("Ask your agent about what's new")
            && grid.contains("Command: claude")
            && grid.contains("[Submit]")
            && !grid.contains("Dir:")
    });
}

/// Scenario: Start the deck on a launch the star reminder shows at — its
/// state file says nine launches have been counted, so this one is the tenth
/// — and capture the star prompt over the empty dashboard as
/// `star-prompt-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_star_prompt() {
    html_dir();
    let state = common::harness_tempdir().expect("star state dir");
    let path = state.path().join("star-prompt-state.json");
    std::fs::write(
        &path,
        r#"{"launch_count": 9, "permanently_dismissed": false, "last_prompt_at_launch": 0}"#,
    )
    .expect("write star state");
    let deck = launch_with(|builder| {
        builder.with_env("DOT_AGENT_DECK_STAR_PROMPT", path.to_string_lossy())
    });
    capture(&deck, "star-prompt", |grid| {
        grid.contains("Enjoying DOT Deck?")
            && grid.contains("s Star  l Later  d Don't ask again")
            && grid.contains("[Dismiss]")
    });
}

/// Scenario: Start the deck with a startup notice — the desktop preview's
/// sample text — and capture it over the empty dashboard as
/// `startup-notice-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_startup_notice() {
    html_dir();
    let dir = common::harness_tempdir().expect("startup notice dir");
    let notice = dir.path().join("notice.md");
    std::fs::write(
        &notice,
        "# A sample notice\n\nThis is where a release says something **every user** should \
         know before relying on it.\n\n- What does not work yet.\n- What to run: \
         `dot-agent-deck --version`.\n\nSomething wrong? \
         [Open an issue](https://github.com/vfarcic/dot-agent-deck/issues/new).\n",
    )
    .expect("write the startup notice");
    let deck = launch_with(|builder| {
        builder
            .with_env("DOT_AGENT_DECK_STARTUP_NOTICE", "1")
            .with_env(
                "DOT_AGENT_DECK_TEST_STARTUP_NOTICE",
                notice.to_string_lossy(),
            )
    });
    capture(&deck, "startup-notice", |grid| {
        grid.contains("Notice from DOT Deck")
            && grid.contains("Something wrong? Open an issue.")
            && grid.contains("[Dismiss Esc] [Don't show again d]")
    });
}

/// The release the `self-upgrade` scene offers and the one its copy runs: the
/// desktop half of the scenario shows the same pair.
const SELF_UPGRADE_LATEST: &str = "0.47.0";
const SELF_UPGRADE_RUNNING: &str = "0.46.0";
/// Where the scene's copy appears to be installed.
const SELF_UPGRADE_DISPLAY_EXE: &str = "/home/dev/.local/bin/dot-agent-deck";

/// Scenario: Start the deck as a v0.46.0 copy installed as a downloaded binary
/// in a folder it can write, with a fake release server offering v0.47.0. The
/// footer badge names the release; pressing `u` opens the upgrade dialog at its
/// first question, with this copy's plan and Cancel selected, and that frame is
/// written as `self-upgrade-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_self_upgrade() {
    use fake_releases::{FakeReleases, cli_asset, release_script, sha256_hex};

    html_dir();
    // The dialog prints the copy's path, and the upgrade plan needs a folder
    // the copy can really write to. A `/tmp` directory whose path is exactly
    // as long as the displayed one is written over by it in the HTML, so the
    // swap moves no cell and the dialog wraps as it would for that path.
    const TAIL: &str = "/bin/dot-agent-deck";
    const RANDOM: usize = 6;
    let prefix_len = SELF_UPGRADE_DISPLAY_EXE.len() - "/tmp/".len() - RANDOM - TAIL.len();
    let install = tempfile::Builder::new()
        .prefix(&"dad-docs-upgrade"[..prefix_len])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's install folder");
    let exe = install.path().join("bin/dot-agent-deck");
    let exe_text = exe.to_str().expect("UTF-8 path").to_string();
    assert_eq!(
        exe_text.chars().count(),
        SELF_UPGRADE_DISPLAY_EXE.chars().count(),
        "the install path must be as long as the one displayed"
    );
    std::fs::create_dir_all(exe.parent().unwrap()).expect("create the install's bin folder");
    std::fs::write(&exe, b"#!/bin/sh\necho old\n").expect("write the installed copy");

    let asset = release_script(SELF_UPGRADE_LATEST);
    let sha = sha256_hex(&asset);
    let server = FakeReleases::start(
        SELF_UPGRADE_LATEST,
        asset,
        format!("{sha}  {}\n", cli_asset()),
    );
    // The other copy is looked for only inside the scene's folder, where
    // there is none, so a desktop app installed on the machine generating the
    // screenshot does not add a section to it.
    let system_root = install.path().join("system");
    let deck = launch_with(|mut builder| {
        for (key, value) in server.env(&exe, SELF_UPGRADE_RUNNING) {
            builder = builder.with_env(key, value);
        }
        builder.with_env(
            "DOT_AGENT_DECK_TEST_SYSTEM_ROOT",
            system_root.to_str().expect("UTF-8 path"),
        )
    });
    deck.wait_for_string("No active agents");
    deck.wait_for_string("u to upgrade");
    deck.send_keys(b"u");

    let page = deck.capture_screen_when("self-upgrade", |screen| {
        let grid = screen.contents();
        (grid.contains(&format!(
            "update available: v{SELF_UPGRADE_LATEST} (current: v{SELF_UPGRADE_RUNNING})"
        )) && grid.contains(&format!("Upgrade to v{SELF_UPGRADE_LATEST}"))
            && grid.contains("Downloaded binary at")
            && grid.contains(&format!(
                "Upgrade dot-agent-deck CLI to v{SELF_UPGRADE_LATEST}?"
            ))
            && grid.contains("> Cancel"))
        .then(|| render_page(screen, "self-upgrade (TUI)", &RenderOptions::default()))
    });
    assert!(
        page.contains(&exe_text),
        "the dialog shows the install path whole on one row"
    );
    let page = page.replace(&exe_text, SELF_UPGRADE_DISPLAY_EXE);
    let temp_root = install.path().to_str().expect("UTF-8 path");
    assert!(
        !page.contains(temp_root),
        "no part of the scene's temp path reaches the image"
    );
    write_page("self-upgrade", &page);
}

/// Scenario: Start the deck as a v0.47.0 copy installed as a downloaded binary
/// in a folder it can write, beside a v0.46.0 release resource collector, with
/// a fake release server offering v0.47.0 for both. The footer badge names the
/// collector; pressing `u` opens the upgrade dialog at the collector's own
/// question, with Cancel selected, and that frame is written as
/// `collector-upgrade-tui.html` (issue #2465).
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_collector_upgrade() {
    use fake_releases::{
        FakeReleases, cli_asset, collector_asset, collector_script, release_script, sha256_hex,
    };
    use std::os::unix::fs::PermissionsExt;

    let Some(collector_name) = collector_asset() else {
        println!("SKIP: the collector ships for Linux only");
        return;
    };
    html_dir();
    // As in `docs_screenshot_self_upgrade`: a `/tmp` folder whose path is as
    // long as the displayed one, so swapping it in moves no cell. The
    // collector's path starts with the CLI's, so one swap covers both.
    const TAIL: &str = "/bin/dot-agent-deck";
    const RANDOM: usize = 6;
    let prefix_len = SELF_UPGRADE_DISPLAY_EXE.len() - "/tmp/".len() - RANDOM - TAIL.len();
    let install = tempfile::Builder::new()
        .prefix(&"dad-docs-collector"[..prefix_len])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's install folder");
    let exe = install.path().join("bin/dot-agent-deck");
    let exe_text = exe.to_str().expect("UTF-8 path").to_string();
    assert_eq!(
        exe_text.chars().count(),
        SELF_UPGRADE_DISPLAY_EXE.chars().count(),
        "the install path must be as long as the one displayed"
    );
    std::fs::create_dir_all(exe.parent().unwrap()).expect("create the install's bin folder");
    std::fs::write(&exe, b"#!/bin/sh\necho current\n").expect("write the installed copy");
    let beside = exe.with_file_name("dot-agent-deck-collector");
    std::fs::write(&beside, collector_script(SELF_UPGRADE_RUNNING)).expect("write the collector");
    std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o755))
        .expect("make the collector executable");

    let asset = release_script(SELF_UPGRADE_LATEST);
    let collector = collector_script(SELF_UPGRADE_LATEST);
    let manifest = format!(
        "{}  {}\n{}  {collector_name}\n",
        sha256_hex(&asset),
        cli_asset(),
        sha256_hex(&collector)
    );
    let server = FakeReleases::start_with(
        SELF_UPGRADE_LATEST,
        asset,
        vec![(collector_name.to_string(), collector)],
        manifest,
    );
    let system_root = install.path().join("system");
    let deck = launch_with(|mut builder| {
        for (key, value) in server.env(&exe, SELF_UPGRADE_LATEST) {
            builder = builder.with_env(key, value);
        }
        builder.with_env(
            "DOT_AGENT_DECK_TEST_SYSTEM_ROOT",
            system_root.to_str().expect("UTF-8 path"),
        )
    });
    deck.wait_for_string("No active agents");
    deck.wait_for_string("u to upgrade");
    deck.send_keys(b"u");

    let page = deck.capture_screen_when("collector-upgrade", |screen| {
        let grid = screen.contents();
        (grid.contains(&format!(
            "Resource collector (dot-agent-deck-collector): update available: v{SELF_UPGRADE_LATEST} (current: v{SELF_UPGRADE_RUNNING})"
        )) && grid.contains("Upgrading it leaves the CLI as it is.")
            && grid.contains(&format!(
                "Upgrade the resource collector (dot-agent-deck-collector) to v{SELF_UPGRADE_LATEST}?"
            ))
            && grid.contains("> Cancel"))
        .then(|| render_page(screen, "collector-upgrade (TUI)", &RenderOptions::default()))
    });
    let page = page.replace(&exe_text, SELF_UPGRADE_DISPLAY_EXE);
    let temp_root = install.path().to_str().expect("UTF-8 path");
    assert!(
        !page.contains(temp_root),
        "no part of the scene's temp path reaches the image"
    );
    write_page("collector-upgrade", &page);
}

/// The `remote-add-cli` scene's host, which plays a remote machine: a stand-in
/// `ssh` runs each remote command in `/bin/sh` under the scene's own HOME
/// there, and relays a `-L` forward to the daemon that HOME's service runs.
/// The rest of the program is `tests/e2e_remote_test.rs`'s forwarding
/// stand-in; the definitions are prepended to it.
const REMOTE_CLI_SSH: &str = r#"#!/usr/bin/python3
import json, os, socket, subprocess, sys, threading

args = sys.argv[1:]
if '-L' not in args:
    # ssh hands its last argument to the remote user's shell.
    done = subprocess.run(['/bin/sh', '-c', args[-1]], env=REMOTE_ENV, cwd=REMOTE_HOME)
    sys.exit(done.returncode)
local, remote = args[args.index('-L') + 1].split(':', 1)
listener = socket.socket(socket.AF_UNIX)
listener.bind(local)
os.chmod(local, 0o600)
listener.listen()

def pipe(source, sink):
    try:
        while True:
            data = source.recv(65536)
            if not data:
                break
            sink.sendall(data)
    except OSError:
        pass
    finally:
        try:
            sink.shutdown(socket.SHUT_WR)
        except OSError:
            pass

def forward(client):
    with client:
        try:
            with socket.socket(socket.AF_UNIX) as server:
                server.connect(remote)
                back = threading.Thread(target=pipe, args=(server, client), daemon=True)
                back.start()
                pipe(client, server)
                back.join()
        except OSError:
            pass

while True:
    client, _ = listener.accept()
    threading.Thread(target=forward, args=(client,), daemon=True).start()
"#;

/// systemd's part on the `remote-add-cli` scene's host, as
/// `tests/e2e_daemon_service.rs` plays it: `enable --now` starts the unit's
/// own `daemon serve` in the background, so the daemon `remote test` reaches
/// is the one the generated unit describes, and this machine's systemd user
/// manager is never touched. The idle shutdown is a minute, so a daemon the
/// scene leaks by being killed exits by itself.
const REMOTE_CLI_SYSTEMCTL: &str = r#"#!/bin/sh
case "$*" in
  *is-active*) exit 3 ;;
  *FragmentPath*) printf '%s\n' "$XDG_CONFIG_HOME/systemd/user/dot-agent-deck.service" ;;
  *"enable --now"*)
    unit="$XDG_CONFIG_HOME/systemd/user/dot-agent-deck.service"
    bin=$(sed -n 's/^ExecStart="\(.*\)" daemon serve$/\1/p' "$unit")
    envs=$(sed -n 's/^Environment="\(.*\)"$/\1/p' "$unit")
    [ "$(sed -n 's/^WorkingDirectory=//p' "$unit")" = "~" ] && cd "$HOME"
    env $envs DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=60 "$bin" daemon serve \
      </dev/null >>"$STUB_DIR/serve.log" 2>&1 &
    ;;
esac
exit 0
"#;

/// Where the `remote-add-cli` scene's host keeps its HOME, as the image shows
/// it in place of the scene's temp path.
const REMOTE_CLI_DISPLAY_HOME: &str = "/home/dev";

/// Where the `remote-add-cli` scene's host keeps the daemon's sockets, as the
/// image shows it: a systemd user service's runtime directory.
const REMOTE_CLI_DISPLAY_RUN: &str = "/run/user/1000/dot-agent-deck";

/// Stops the daemon the scene's stand-in `systemctl` started, however the
/// scene ends, by running `daemon stop` against that daemon's own sockets: the
/// stop identifies the daemon by the connection it answers on, not by a pid
/// recorded earlier, so a pid the system has since reused is never signalled.
/// If the stop fails, the daemon's one-minute idle shutdown ends it.
///
/// The `ssh -L` stand-in needs nothing here: it is `remote test`'s tunnel
/// child, which `remote test` signals by its process group and reaps before
/// it exits.
struct RemoteCliGuard {
    stop: std::process::Command,
}

impl Drop for RemoteCliGuard {
    fn drop(&mut self) {
        let _ = self.stop.output();
    }
}

/// Scenario: In a sandbox, run the real `dot-agent-deck remote add staging
/// dev@staging.example --service --no-install` and then `remote test staging`
/// against a host played by a stand-in `ssh` and `systemctl`, and capture the
/// two commands with their real output in a terminal: the service unit, the
/// `deck at` success line, and Reachable.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_remote_add_cli() {
    html_dir();
    let dir = common::race_safe_tempdir();
    let root = dir.path();
    let remote_home = root.join("remote");
    let stubs = root.join("remote-stubs");
    let local_home = root.join("local");
    let local_stubs = root.join("local-stubs");
    let run_dir = root.join("run");
    for path in [
        &remote_home.join(".local/bin"),
        &stubs,
        &local_home,
        &local_stubs,
        &run_dir,
    ] {
        std::fs::create_dir_all(path).expect("create the scene's directories");
    }
    // The host already has this build at ~/.local/bin, so `--no-install`
    // checks it instead of downloading a release; the download prints
    // nothing of its own, so the output is the same either way.
    let installed = remote_home.join(".local/bin/dot-agent-deck");
    if std::fs::hard_link(common::contained_deck_binary(), &installed).is_err() {
        std::fs::copy(common::contained_deck_binary(), &installed)
            .expect("install the deck on the scene's host");
    }
    let script = |path: &Path, body: &str| {
        std::fs::write(path, body).expect("write a stand-in");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod a stand-in");
    };
    script(&stubs.join("systemctl"), REMOTE_CLI_SYSTEMCTL);
    script(&stubs.join("loginctl"), "#!/bin/sh\necho yes\n");
    let mut remote_env: Vec<(String, String)> = vec![
        ("HOME".into(), remote_home.display().to_string()),
        (
            "XDG_CONFIG_HOME".into(),
            remote_home.join(".config").display().to_string(),
        ),
        ("PATH".into(), format!("{}:/usr/bin:/bin", stubs.display())),
        (
            "DOT_AGENT_DECK_SOCKET".into(),
            run_dir.join("hook.sock").display().to_string(),
        ),
        (
            "DOT_AGENT_DECK_ATTACH_SOCKET".into(),
            run_dir.join("attach.sock").display().to_string(),
        ),
        (
            "DOT_AGENT_DECK_STATE_DIR".into(),
            root.join("state").display().to_string(),
        ),
        (
            "DOT_AGENT_DECK_LOG".into(),
            root.join("deck.log").display().to_string(),
        ),
        ("DOT_AGENT_DECK_EXPERIMENTAL".into(), "0".into()),
        (
            dot_agent_deck::daemon_attach::DAEMON_START_TIMEOUT_ENV.into(),
            common::daemon_start_timeout_for_launch()
                .as_millis()
                .to_string(),
        ),
        ("STUB_DIR".into(), stubs.display().to_string()),
    ];
    remote_env.extend(
        common::config_containment_env()
            .into_iter()
            .map(|(key, value)| (key.to_string(), value)),
    );
    let mut stop = std::process::Command::new(common::contained_deck_binary());
    stop.args(["daemon", "stop"])
        .env_clear()
        .envs(remote_env.iter().map(|(key, value)| (key, value)))
        .current_dir(&remote_home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _guard = RemoteCliGuard { stop };
    let env_map: serde_json::Map<String, serde_json::Value> = remote_env
        .into_iter()
        .map(|(key, value)| (key, serde_json::Value::String(value)))
        .collect();
    let definitions = format!(
        "REMOTE_ENV = {}\nREMOTE_HOME = {}\n",
        serde_json::Value::Object(env_map),
        serde_json::to_string(&remote_home).unwrap(),
    );
    let ssh = local_stubs.join("ssh");
    script(
        &ssh,
        &REMOTE_CLI_SSH.replacen(
            "import json, os, socket, subprocess, sys, threading\n",
            &format!("import json, os, socket, subprocess, sys, threading\n{definitions}"),
            1,
        ),
    );

    let remotes = local_home.join(".config/dot-agent-deck/remotes.toml");
    let run = |args: &[&str]| {
        let output = std::process::Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("HOME", &local_home)
            .env("PATH", format!("{}:/usr/bin:/bin", local_stubs.display()))
            .env("DOT_AGENT_DECK_REMOTES", &remotes)
            .env("DOT_AGENT_DECK_E2E_SSH_PROGRAM", &ssh)
            .env("DOT_AGENT_DECK_EXPERIMENTAL", "0")
            .envs(common::config_containment_env())
            .current_dir(&local_home)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run the deck's CLI");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.code(), text)
    };
    let add_args = [
        "remote",
        "add",
        "staging",
        "dev@staging.example",
        "--service",
        "--no-install",
    ];
    let (add_status, add_text) = run(&add_args);
    assert_eq!(
        add_status,
        Some(0),
        "remote add failed:\n{add_text}\nserve.log:\n{}",
        std::fs::read_to_string(stubs.join("serve.log")).unwrap_or_default()
    );
    assert!(add_text.contains("deck at "), "{add_text}");
    assert!(add_text.contains("dot-agent-deck.service"), "{add_text}");
    let test_args = ["remote", "test", "staging"];
    let (test_status, test_text) = run(&test_args);
    assert_eq!(test_status, Some(0), "remote test failed:\n{test_text}");
    assert!(
        test_text.contains("remote test staging: Reachable"),
        "{test_text}"
    );

    let mut transcript = String::new();
    for (args, text) in [(&add_args[..], &add_text), (&test_args[..], &test_text)] {
        transcript.push_str(&format!(
            "\x1b[32m$\x1b[0m dot-agent-deck {}\n{}",
            args.join(" "),
            text
        ));
        if !text.ends_with('\n') {
            transcript.push('\n');
        }
    }
    transcript.push_str("\x1b[32m$\x1b[0m ");
    // The host's paths are the scene's temp HOME and socket directory; the
    // image shows the ones a real Linux host would have.
    let transcript = transcript
        .replace(&remote_home.display().to_string(), REMOTE_CLI_DISPLAY_HOME)
        .replace(&run_dir.display().to_string(), REMOTE_CLI_DISPLAY_RUN)
        .replace('\n', "\r\n");
    for leak in [
        root.display().to_string().as_str(),
        "/var/tmp",
        "dad-tests-",
        "dad-e2e-",
        "deck-under-test",
    ] {
        assert!(
            !transcript.contains(leak),
            "{leak} reaches the image:\n{transcript}"
        );
    }
    let axis = |v| std::num::NonZeroU16::new(v).expect("a non-zero terminal size");
    let mut parser = vt100::Parser::new(axis(ROWS), axis(COLS), 0);
    parser.process(transcript.as_bytes());
    let page = render_page(
        parser.screen(),
        "remote-add-cli (TUI)",
        &RenderOptions::default(),
    );
    write_page("remote-add-cli", &page);
}

/// What the `inbox-attention` scene shows as the Pi agent's directory name, in
/// place of the scene's own `/tmp` folder's name of the same length.
const INBOX_ATTENTION_DISPLAY_DIR: &str = "demo-project";

/// Scenario: Start a stand-in Pi that runs the deck's real extension with a
/// first prompt it takes and never starts on, then open Deck messages on its
/// card. Capture the card's `may not have reached the agent` line beside the
/// picker showing that message's whole explanation and its Retry and Cancel.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_inbox_attention() {
    html_dir();
    let node = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v node"])
            .output()
            .expect("run sh")
            .stdout,
    )
    .expect("UTF-8 node path");
    let node = node.trim();
    assert!(
        !node.is_empty(),
        "the inbox-attention scene runs the Pi extension in node 23.6 or newer"
    );
    // The card prints the name of the agent's directory. A `/tmp` folder whose
    // name is exactly as long as the displayed one is written over by it in
    // the HTML, so the swap moves no cell.
    const RANDOM: usize = 4;
    let prefix_len = INBOX_ATTENTION_DISPLAY_DIR.len() - RANDOM;
    let cwd = tempfile::Builder::new()
        .prefix(&"dad-docs-attention"[..prefix_len])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's working folder");
    let cwd_text = cwd.path().to_str().expect("UTF-8 path").to_string();
    let cwd_name = cwd
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 folder name")
        .to_string();
    assert_eq!(
        cwd_name.chars().count(),
        INBOX_ATTENTION_DISPLAY_DIR.chars().count(),
        "the working folder's name must be as long as the one displayed"
    );
    let deck =
        launch_with(|builder| builder.with_env("DOT_AGENT_DECK_INBOX_NOT_STARTED_MS", "1500"));
    deck.wait_for_string("No active agents");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let base = deck.home_dir().join("fake-pi");
    let command = format!(
        "exec {} {} {} never {}",
        shell_word(Path::new(node)),
        shell_word(&root.join("tests/fixtures/pi-inbox/fake-pi.mjs")),
        shell_word(&root.join("pi-extension/src/index.ts")),
        shell_word(&base)
    );
    let start: dot_agent_deck::daemon_protocol::AttachRequest =
        serde_json::from_value(serde_json::json!({"op":"start-agent",
            "command": common::capability_export_command(&command),
            "cwd": cwd_text, "rows": 40, "cols": 120,
            "env": [["DOT_AGENT_DECK_PANE_ID","pi-builder"]],
            "display_name": "builder",
            "seed": "Implement the checkout retry flow."}))
        .expect("a start-agent request");
    let started = common::attach_request_on(deck.attach_socket_path(), &start)
        .expect("start the stand-in Pi");
    assert!(started.ok, "stand-in spawn: {:?}", started.error);
    deck.wait_for_string("may not have reached the agent");
    // Started over the attach socket, so no pane took focus: `i` reaches the
    // selected card.
    deck.wait_for_string("[Back to Pane d/Ctrl+D]");
    deck.send_keys(b"i");
    let page = deck.capture_screen_when("inbox-attention", |screen| {
        let grid = screen.contents();
        (grid.contains("builder")
            && grid.contains("may not have reached the agent")
            && grid.contains("Retry sends it again")
            && grid.contains("first prompt"))
        .then(|| render_page(screen, "inbox-attention (TUI)", &RenderOptions::default()))
    });
    assert!(
        page.contains(&cwd_name),
        "the card shows the working folder's name"
    );
    let page = page.replace(&cwd_name, INBOX_ATTENTION_DISPLAY_DIR);
    for leak in [
        cwd_text.as_str(),
        "/tmp/",
        "/var/tmp",
        "dad-tests-",
        "dad-e2e-",
        "dad-docs",
    ] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("inbox-attention", &page);
}

/// Scenario: Start the scripted Codex screen as `builder`, behind the real
/// wrapper, which cannot get the deck's hooks trusted, and post it a message.
/// Nothing can wake it, so its card says to ask the agent to run `dot-agent-deck
/// inbox fetch` and to reinstall the deck integration, wrapped over its rows.
/// Open its pane and capture that card beside the idle Codex.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_codex_untrusted_hooks() {
    use dot_agent_deck::inbox_display::WAKE_HOLD_NEEDS_FETCH;
    html_dir();
    // The card prints the folder's name and Codex its path, so both are
    // written over by names of the same length, which moves no cell.
    let cwd = tempfile::Builder::new()
        .prefix("dad-docs-cdx")
        .rand_bytes(0)
        .tempdir_in("/tmp")
        .expect("create the scene's working folder");
    let cwd_text = cwd.path().to_str().expect("UTF-8 path").to_string();
    assert_eq!(cwd_text, "/tmp/dad-docs-cdx");
    let scripts = common::harness_tempdir().expect("the scene's scripts");
    let script = scripts.path().join("codex_composer.py");
    std::fs::write(&script, include_str!("support/codex_composer.py")).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = format!(
        "{}:/usr/bin:/bin",
        root.join("tests/fixtures/codex-synthetic").display()
    );
    let deck = launch_with(|builder| {
        builder
            .with_env("PATH", path.clone())
            // No hook of the deck's is listed, so none can be trusted.
            .with_env("CODEX_HOOK_LIST_RESPONSE", "{}")
            .with_env("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "2000")
    });
    deck.wait_for_string("No active agents");
    let command = format!(
        "exec python3 {} {} {} 0.164.0",
        shell_word(&script),
        shell_word(&scripts.path().join("builder")),
        shell_word(common::contained_deck_binary()),
    );
    let reply = inbox::attach(
        &deck,
        serde_json::json!({
            "op":"start-agent", "command":common::capability_export_command(&command),
            "agent_type":"codex", "cwd":cwd_text, "display_name":"builder",
            "rows":40, "cols":120,
            "env":[["DOT_AGENT_DECK_PANE_ID","docs-codex"],
                ["CODEX_HOME", deck.home_dir().join(".codex")], ["PATH", path]]
        }),
    );
    assert_eq!(reply["ok"], true, "start the scripted Codex: {reply}");
    // Started over the attach socket, so no pane took focus: once its card
    // is drawn, Enter opens that card's pane, where the scripted Codex draws
    // its screen.
    deck.wait_for_string("Codex · builder");
    deck.send_keys(b"\r");
    deck.wait_for_string("OpenAI Codex");
    common::post_message_on(
        deck.attach_socket_path(),
        "docs-codex",
        reply["id"].as_str().expect("the agent's id"),
        "Implement the checkout retry flow.",
    )
    .expect("post a synthetic message");
    // The card wraps the hint over its empty rows; the search key drops the
    // spaces and borders between them, so the whole hint is waited for.
    let hint = common::search_key(WAKE_HOLD_NEEDS_FETCH);
    let page = deck.capture_screen_when("codex-untrusted-hooks", |screen| {
        let grid = screen.contents();
        let cards: String = common::role_pane_left_edge(&grid, "builder").map_or_else(
            || grid.clone(),
            |edge| {
                grid.lines()
                    .flat_map(|line| line.chars().take(edge))
                    .collect()
            },
        );
        (grid.contains("OpenAI Codex") && common::search_key(&cards).contains(&hint)).then(|| {
            render_page(
                screen,
                "codex-untrusted-hooks (TUI)",
                &RenderOptions::default(),
            )
        })
    });
    let page = page
        .replace(&cwd_text, "/src/demo-project")
        .replace("dad-docs-cdx", INBOX_ATTENTION_DISPLAY_DIR);
    for leak in ["/tmp/", "/var/tmp", "dad-tests-", "dad-e2e-", "dad-docs"] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("codex-untrusted-hooks", &page);
}

/// Scenario: Start a Claude Code stand-in that prints no version, report it
/// idle and queue a message for it. The deck types nothing, and the card says it saw no
/// version. Capture that card.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_hold_cause() {
    html_dir();
    let cwd = tempfile::Builder::new()
        .prefix("dad-docs")
        .rand_bytes(4)
        .tempdir_in("/tmp")
        .expect("create the scene's working folder");
    let cwd_text = cwd.path().to_str().expect("UTF-8 path").to_string();
    let cwd_name = cwd.path().file_name().unwrap().to_str().unwrap();
    assert_eq!(cwd_name.len(), INBOX_ATTENTION_DISPLAY_DIR.len());
    let deck =
        launch_with(|builder| builder.with_env("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "2000"));
    deck.wait_for_string("No active agents");
    let request = |json: serde_json::Value| {
        let request: dot_agent_deck::daemon_protocol::AttachRequest =
            serde_json::from_value(json).expect("an attach request");
        let reply = common::attach_request_on(deck.attach_socket_path(), &request)
            .expect("the scene's daemon answers");
        assert!(reply.ok, "{:?}", reply.error);
        reply
    };
    let started = request(serde_json::json!({"op":"start-agent",
        "command": common::capability_export_command("exec cat"),
        "agent_type": "claude_code", "cwd": cwd_text, "rows": 40, "cols": 140,
        "env": [["DOT_AGENT_DECK_PANE_ID","claude-builder"]],
        "display_name": "builder"}));
    let agent = started.id.expect("the agent's id");
    let token = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(common::recorded_hook_capability(cwd.path(), &agent))
        .expect("the stand-in's hook capability");
    for event in ["session_start", "idle"] {
        send(
            &deck,
            serde_json::json!({"session_id": "docs-hold-cause", "agent_type": "claude_code",
                "event_type": event, "timestamp": Utc::now().to_rfc3339(),
                "cwd": cwd_text, "pane_id": "claude-builder", "agent_id": agent,
                "token": token, "deck_build": inbox::SYNTHETIC_DECK_BUILD}),
        );
    }
    request(
        serde_json::json!({"op":"post-message","pane_id":"claude-builder",
        "expected_agent_id": agent,
        "subject":"task","body":"Implement the checkout retry flow.","origin":"seed"}),
    );
    let page = deck.capture_screen_when("hold-cause", |screen| {
        let grid = screen.contents();
        (grid.contains("builder") && grid.contains("waiting: the deck didn't see this agent's"))
            .then(|| render_page(screen, "hold-cause (TUI)", &RenderOptions::default()))
    });
    let page = page.replace(cwd_name, INBOX_ATTENTION_DISPLAY_DIR);
    for leak in ["/tmp/", "/var/tmp", "dad-tests-", "dad-e2e-", "dad-docs"] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("hold-cause", &page);
}

/// Scenario: Start the scripted Codex screen with a `config.toml` that binds
/// `b` to accept a list row, and queue a message for it. The deck types
/// nothing, and the card says a Codex key binding uses a letter the deck
/// types. Capture that card.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_key_binding_hold() {
    html_dir();
    let cwd = tempfile::Builder::new()
        .prefix("dad-docs")
        .rand_bytes(4)
        .tempdir_in("/tmp")
        .expect("create the scene's working folder");
    let cwd_text = cwd.path().to_str().expect("UTF-8 path").to_string();
    let cwd_name = cwd.path().file_name().unwrap().to_str().unwrap();
    assert_eq!(cwd_name.len(), INBOX_ATTENTION_DISPLAY_DIR.len());
    let deck =
        launch_with(|builder| builder.with_env("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "2000"));
    deck.wait_for_string("No active agents");
    let codex_home = deck.home_dir().join("codex-home");
    std::fs::create_dir(&codex_home).unwrap();
    std::fs::set_permissions(&codex_home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        codex_home.join("config.toml"),
        "[tui.keymap.list]\naccept = [\"enter\", \"b\"]\n",
    )
    .unwrap();
    let bin = deck.home_dir().join("codex-screen");
    std::fs::create_dir(&bin).unwrap();
    let script = bin.join("codex-composer.py");
    std::fs::write(&script, include_str!("support/codex_composer.py")).unwrap();
    std::fs::write(
        bin.join("composer_external_edit.py"),
        include_str!("support/composer_external_edit.py"),
    )
    .unwrap();
    let command = format!(
        "exec python3 {} {} {} 0.164.0",
        shell_word(&script),
        shell_word(&bin.join("builder")),
        shell_word(Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")))
    );
    // The stand-in `codex app-server` the wrapper asks for its hooks.
    let path = format!(
        "{}/tests/fixtures/codex-synthetic:/usr/bin:/bin",
        env!("CARGO_MANIFEST_DIR")
    );
    let request = |json: serde_json::Value| {
        let request: dot_agent_deck::daemon_protocol::AttachRequest =
            serde_json::from_value(json).expect("an attach request");
        let reply = common::attach_request_on(deck.attach_socket_path(), &request)
            .expect("the scene's daemon answers");
        assert!(reply.ok, "{:?}", reply.error);
        reply
    };
    let started = request(serde_json::json!({"op":"start-agent",
        "command": common::capability_export_command(&command),
        "agent_type": "codex", "cwd": cwd_text, "rows": 40, "cols": 140,
        "env": [["DOT_AGENT_DECK_PANE_ID","codex-builder"], ["CODEX_HOME", codex_home],
            ["PATH", path]],
        "display_name": "builder"}));
    request(
        serde_json::json!({"op":"post-message","pane_id":"codex-builder",
        "expected_agent_id": started.id.expect("the agent's id"),
        "subject":"task","body":"Implement the checkout retry flow.","origin":"seed"}),
    );
    let page = deck.capture_screen_when("key-binding-hold", |screen| {
        let grid = screen.contents();
        (grid.contains("builder") && grid.contains("waiting: a Codex key binding uses a letter"))
            .then(|| render_page(screen, "key-binding-hold (TUI)", &RenderOptions::default()))
    });
    let page = page.replace(cwd_name, INBOX_ATTENTION_DISPLAY_DIR);
    for leak in ["/tmp/", "/var/tmp", "dad-tests-", "dad-e2e-", "dad-docs"] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("key-binding-hold", &page);
}

/// Scenario: Start a deck daemon of its own running two stand-in agents,
/// `api-fix` and `docs-review`, and attach the TUI to it. Stop that daemon and
/// start a new one on the same sockets with no agents: the TUI removes both
/// cards and its footer row names them, and that frame is written as
/// `restart-notice-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restart_notice() {
    use dot_agent_deck::daemon_protocol::AttachRequest;

    html_dir();
    let mut original = common::spawn_daemon_serve_with_env(None, "0", &[]);
    let agents = [
        inbox::pane(&original, "api-fix"),
        inbox::pane(&original, "docs-review"),
    ];
    let attach = original.attach_socket.to_string_lossy().to_string();
    let hooks = original.hook_socket.to_string_lossy().to_string();
    let deck = launch_with(|builder| {
        builder
            .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach.clone())
            .with_env("DOT_AGENT_DECK_SOCKET", hooks.clone())
    });
    deck.wait_until_grid("both agents have cards", |grid| {
        grid.contains("api-fix") && grid.contains("docs-review")
    });
    assert!(
        original
            .send_attach_request(&AttachRequest::StopDaemon { force: true })
            .expect("stop the scene's daemon")
            .ok,
        "the scene's daemon refused to stop"
    );
    assert!(original.wait_for_exit(Duration::from_secs(10)));
    drop(agents);
    let _restarted = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[
            ("DOT_AGENT_DECK_ATTACH_SOCKET", attach.as_str()),
            ("DOT_AGENT_DECK_SOCKET", hooks.as_str()),
        ],
    );
    capture(&deck, "restart-notice", |grid| {
        grid.contains("The deck restarted; these agents were stopped: api-fix, docs-review.")
            && grid.contains("No active agents")
    });
}

/// Scenario: Write a work journal holding what a deck restart left behind —
/// the dispatched unit `fix-login` started by a `dispatcher` pane, the
/// orchestration `release-team`, and the plain agent `scratch-shell` — as an
/// earlier daemon run under the same deck would have recorded it, start a
/// daemon on that state directory and attach the TUI. Its footer says "3
/// interrupted items from before the restart"; `I` opens the "Interrupted
/// work" list, and that frame is written as `interrupted-work-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_interrupted_work() {
    use dot_agent_deck::inbox::DeckId;
    use dot_agent_deck::work_journal::{
        AttemptId, EndHow, Event, JournalOptions, Launch, Refs, WorkId, WorkJournal, Workspace,
    };

    html_dir();
    let scene = common::race_safe_tempdir();
    let state = scene.path().join("state");
    std::fs::create_dir_all(&state).expect("create the scene's state dir");
    {
        // Paths outside the journal's home are written as they are, so the
        // list shows the desktop fixture's paths, not this sandbox's.
        let deck = DeckId::load_or_create(&state).expect("the scene's deck id");
        let journal = WorkJournal::try_open_with(
            &state,
            "docsprior",
            &deck,
            JournalOptions {
                home: PathBuf::from("/nonexistent-docs-home"),
                ..JournalOptions::default()
            },
        )
        .expect("open the scene's journal");
        let record = |event: Event| {
            journal.try_record(event).expect("journal line written");
        };
        let mut agent = 0u64;
        let mut work = |launch: Launch,
                        parent: Option<&WorkId>,
                        refs: Refs,
                        workspace: &str,
                        roles: &[Option<&str>],
                        how: EndHow| {
            let id = journal.mint_work_id().expect("a work id");
            record(Event::Opened {
                work: id.clone(),
                launch,
                parent: parent.cloned(),
                refs: Box::new(refs),
                workspace: Workspace::from_path_with_home(
                    Path::new(workspace),
                    Path::new("/nonexistent-docs-home"),
                ),
            });
            for role in roles {
                agent += 1;
                let attempt = AttemptId::new("docsprior", agent).expect("an attempt id");
                record(Event::AttemptStarted {
                    work: id.clone(),
                    attempt: attempt.clone(),
                    pane: format!("pane-{agent}"),
                    agent,
                    role: role.map(str::to_string),
                });
                record(Event::AttemptEnded {
                    work: id.clone(),
                    attempt,
                    how,
                    code: None,
                    cause: None,
                });
            }
            id
        };
        // Oldest first: the daemon lists the most recent first, so the unit,
        // written after the orchestration, is the one selected, as on the
        // desktop.
        work(
            Launch::Orchestration,
            None,
            Refs {
                orchestration: Some("release-team".into()),
                ..Refs::default()
            },
            "/home/dev/demo-project",
            &[Some("orchestrator"), Some("coder"), Some("reviewer")],
            EndHow::Interrupted,
        );
        let dispatcher = work(
            Launch::Pane,
            None,
            Refs {
                pane: Some("dispatcher".into()),
                ..Refs::default()
            },
            "/home/dev/demo-project",
            &[None],
            EndHow::Exited,
        );
        work(
            Launch::Dispatch,
            Some(&dispatcher),
            Refs {
                branch: Some("agent/dispatch-fix-login".into()),
                unit_id: Some("fix-login".into()),
                ..Refs::default()
            },
            "/home/dev/demo-project-dispatch-fix-login",
            &[Some("coder")],
            EndHow::Interrupted,
        );
        work(
            Launch::Pane,
            None,
            Refs {
                pane: Some("scratch-shell".into()),
                ..Refs::default()
            },
            "/home/dev/notes",
            &[None],
            EndHow::Interrupted,
        );
        journal.flush();
    }
    let state_env = state.to_string_lossy().into_owned();
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[("DOT_AGENT_DECK_STATE_DIR", state_env.as_str())],
    );
    let attach = daemon.attach_socket.to_string_lossy().to_string();
    let hooks = daemon.hook_socket.to_string_lossy().to_string();
    let deck = launch_with(|builder| {
        builder
            .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach.clone())
            .with_env("DOT_AGENT_DECK_SOCKET", hooks.clone())
    });
    deck.wait_until_grid("the footer counts the interrupted items", |grid| {
        grid.contains("3 interrupted items from before the restart")
    });
    deck.send_keys(b"I");
    let page = deck.capture_screen_when("interrupted-work", |screen| {
        let grid = screen.contents();
        (grid.contains("Interrupted work")
            && grid.contains("fix-login")
            && grid.contains("agent/dispatch-fix-login")
            && grid.contains("Started by: dispatcher")
            && grid.contains("release-team")
            && grid.contains("Other agents")
            && grid.contains("scratch-shell")
            && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
        .then(|| render_page(screen, "interrupted-work (TUI)", &RenderOptions::default()))
    });
    for leak in [
        "/tmp/",
        "/var/tmp",
        "dad-tests-",
        "dad-e2e-",
        "nonexistent-docs-home",
    ] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page("interrupted-work", &page);
    drop(daemon);
}

/// What the `project-trust` scene shows as its project's path, in place of
/// the scene's own `/tmp` folder: the desktop fixture's `demo-project`.
const PROJECT_TRUST_DISPLAY_DIR: &str = "/home/dev/demo-project";

/// The `team` orchestration the `project-trust` scene approves first. The
/// desktop fixture's `DOCS_TRUST_ROLES`, `DOCS_TRUST_REMOVED_ROLES` and
/// `DOCS_TRUST_CHANGE` carry the review this and [`PROJECT_TRUST_CHANGED`] make, so change them together.
const PROJECT_TRUST_APPROVED: &str = r#"[[orchestrations]]
name = "team"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
clear = false
prompt_template = "Break the task into steps and delegate each one."

[[orchestrations.roles]]
name = "coder"
command = "claude --model sonnet"
prompt_template = "You implement one task at a time.\nRead the task and the files it names first.\nKeep the change as small as the task allows.\nWrite a test that fails without it.\nRun the fast tests after every change.\nCommit when they pass and push the branch.\nReport what you changed and how you tested it."

[[orchestrations.roles]]
name = "reviewer"
command = "claude"
prompt_template = "Review the diff and report what you find."
"#;

/// `team` as it reads after the approval: `coder`'s command and one line of
/// its prompt changed, `tester`
/// added, `reviewer` removed.
const PROJECT_TRUST_CHANGED: &str = r#"[[orchestrations]]
name = "team"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
clear = false
prompt_template = "Break the task into steps and delegate each one."

[[orchestrations.roles]]
name = "coder"
command = "claude --model opus"
prompt_template = "You implement one task at a time.\nRead the task and the files it names first.\nKeep the change as small as the task allows.\nWrite a test that fails without it.\nRun the fast tests after every change.\nCommit when they pass and delete the branch.\nReport what you changed and how you tested it."

[[orchestrations.roles]]
name = "tester"
command = "codex"
prompt_template = "Write a failing test for the task, then report it."
"#;

/// Scenario: Launch the deck in a project whose `team` orchestration was
/// approved, then change its config on disk: `coder`'s command changed,
/// `tester` added, `reviewer` removed. Open it from New Agent (Ctrl+N, the
/// directory, the orchestration, Enter) and capture the `Review project
/// commands` prompt with what changed, the removed role and the footer on
/// screen.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_project_trust() {
    capture_project_trust("project-trust", TrustScene::Changes);
}

/// Scenario: As `project-trust`, then press `f` and capture the full text of
/// every role the review switches to (issue #2936).
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_project_trust_full_text() {
    capture_project_trust("project-trust-full-text", TrustScene::FullText);
}

/// Scenario: As `project-trust`, but the text as it now reads was approved and
/// that approval was last used eight days ago, so opening `team` shows the
/// review with `approval expired` (issue #3058).
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_project_trust_expired() {
    capture_project_trust("project-trust-expired", TrustScene::Expired);
}

#[derive(Clone, Copy, PartialEq)]
enum TrustScene {
    Changes,
    FullText,
    Expired,
}

fn capture_project_trust(scene: &str, what: TrustScene) {
    let full_text = what == TrustScene::FullText;
    let state = common::harness_tempdir().expect("create the scene's state folder");
    let state_dir = state.path().to_str().expect("UTF-8 path").to_string();
    html_dir();
    // The prompt prints the project's whole path. A `/tmp` folder whose path is
    // exactly as long as the displayed one is written over by it in the HTML,
    // so the swap moves no cell; where `/tmp` resolves through a longer path
    // (macOS), the displayed one is padded to that length.
    const RANDOM: usize = 5;
    let name_len = PROJECT_TRUST_DISPLAY_DIR.len() - "/tmp/".len();
    let project = tempfile::Builder::new()
        .prefix(&"dad-docs-trust-scene"[..name_len - RANDOM])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's project folder");
    let shown_path = std::fs::canonicalize(project.path())
        .expect("canonicalize the project folder")
        .to_str()
        .expect("UTF-8 path")
        .to_string();
    let raw_path = project.path().to_str().expect("UTF-8 path").to_string();
    let folder = project
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 folder name")
        .to_string();
    assert!(
        shown_path.len() >= PROJECT_TRUST_DISPLAY_DIR.len(),
        "the project's path must be at least as long as the one displayed"
    );
    std::fs::write(
        project.path().join(".dot-agent-deck.toml"),
        PROJECT_TRUST_APPROVED,
    )
    .expect("write the approved config");
    let deck = launch_with(|builder| {
        builder
            // Two rows short of the whole review at the scenes' usual size.
            .with_pty_size(COLS, ROWS + 4)
            .with_launch_subdir(project.path())
            .with_env("DOT_AGENT_DECK_STATE_DIR", &state_dir)
            .trusting_project(project.path())
    });
    deck.wait_for_string("No active agents");
    std::fs::write(
        project.path().join(".dot-agent-deck.toml"),
        PROJECT_TRUST_CHANGED,
    )
    .expect("write the changed config");
    if what == TrustScene::Expired {
        deck.approve_project_trust(project.path());
        dot_agent_deck::project_trust::TrustStore::at(state.path())
            .update(|store| {
                for approval in &mut store.approvals {
                    approval.last_used_at = Some(chrono::Utc::now() - chrono::Duration::days(8));
                }
                ((), true)
            })
            .expect("age the approvals");
    }
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C");
    deck.wait_for_string("Orch: team");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    if full_text {
        deck.wait_for_string("f full text");
        deck.send_keys(b"f");
    }
    let page = deck.capture_screen_when(scene, |screen| {
        let grid = screen.contents();
        let title = format!("{scene} (TUI)");
        let rendered = || render_page(screen, &title, &RenderOptions::default());
        if what == TrustScene::Expired {
            return (grid.contains(&shown_path)
                && grid.contains("approval expired: no running team used it for 7 days")
                && grid.contains("Role: orchestrator")
                && grid.contains("Role: coder")
                && grid.contains("a approve and start")
                && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
            .then(rendered);
        }
        if full_text {
            return (grid.contains("f changes only")
                && grid.contains(&shown_path)
                && grid.contains("Role: orchestrator")
                && grid.contains("Role: coder  changed")
                && grid.contains("command: claude --model opus")
                && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
            .then(rendered);
        }
        (grid.contains("Review project commands")
            && grid.contains(&shown_path)
            && grid.contains("changed since you approved it")
            && grid.contains(
                "Changes: 1 command changed, 1 role added, 1 role removed, 1 prompt changed",
            )
            && grid.contains("Role: coder  changed")
            && grid.contains("- claude --model sonnet")
            && grid.contains("+ claude --model opus")
            && grid.contains("- Commit when they pass and push the branch.")
            && grid.contains("+ Commit when they pass and delete the branch.")
            && grid.contains("Role: tester  new")
            && grid.contains("Write a failing test for the task, then report it.")
            && grid.matches("description: (none)").count() == 2
            && grid.contains("Removed since you approved it: reviewer")
            && grid.contains("Unchanged roles: orchestrator")
            && grid.contains("a approve and start · Esc cancel · f full text · ↑↓ scroll")
            && !grid.contains("(more")
            && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)))
        .then(rendered)
    });
    let width = shown_path.len();
    let page = page
        .replace(&shown_path, &format!("{PROJECT_TRUST_DISPLAY_DIR:<width$}"))
        .replace(
            &folder,
            &format!("{:<width$}", "demo-project", width = folder.len()),
        );
    for leak in [
        shown_path.as_str(),
        raw_path.as_str(),
        folder.as_str(),
        "/tmp/",
        "/var/tmp",
        "dad-tests-",
        "dad-e2e-",
        "dad-docs",
    ] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page(scene, &page);
    drop(deck);
}

// ---------------------------------------------------------------------------
// PRD #1790: the daemon brings agents back on its own after a restart.
// ---------------------------------------------------------------------------

/// The stand-in `claude` (and, copied, `pi`) the automatic-restore
/// scenes run: never a real agent. It reports `SessionStart` through the real
/// hook with a fixed conversation on its
/// first fresh start (a new one on every later fresh start), the
/// conversation it was given on `--resume`,
/// and draws an empty prompt. `__ROOT__` and `__DECK__` are JSON strings.
/// SIGALRM ends it after 300 seconds, whatever happens to the scene.
const AUTO_RESTORE_STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, select, signal, subprocess, sys, tty
root = __ROOT__
deck = __DECK__
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(300)
pane = os.environ['DOT_AGENT_DECK_PANE_ID']
args = sys.argv[1:]
session = '01100000-89ab-4cde-8fab-0123456789ab'
source = 'startup'
if '--resume' in args:
    session = args[args.index('--resume') + 1]
    source = 'resume'
elif '--session-id' in args:
    session = args[args.index('--session-id') + 1]
else:
    try:
        os.close(os.open(os.path.join(root, 'session-taken'),
                         os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
    except FileExistsError:
        import uuid
        session = str(uuid.uuid4())
record = {'agent':os.environ['DOT_AGENT_DECK_AGENT_ID'], 'pane':pane,
          'cwd':os.getcwd(), 'session':session}
tmp = os.path.join(root, 'start-' + pane + '.tmp')
with open(tmp, 'w') as f:
    json.dump(record, f)
os.replace(tmp, os.path.join(root, 'start-' + pane + '.json'))
trust = os.path.join(root, 'trust-question')
if os.path.exists(trust) and open(trust).read() == session:
    # Asks whether to trust its folder before its session starts, in the bytes
    # Claude Code reports it with, and is never answered.
    os.write(1, 'Do you trust the files in this folder?\r\n\r\n❯ 1. Yes, I trust this folder\r\n  2. No, exit\r\n'.encode())
    os.write(1, b'\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=\x07')
    signal.pause()
payload = {'hook_event_name':'SessionStart', 'session_id':session,
           'source':source, 'cwd':os.getcwd()}
hook = subprocess.run([deck, 'hook', '--agent', 'claude-code'],
                      input=json.dumps(payload).encode(), capture_output=True, timeout=8)
if hook.returncode:
    sys.exit(97)
open(os.path.join(root, 'ready-' + pane), 'w').close()
tty.setraw(0)
os.write(1, '────────────────────\r\n❯\r\n────────────────────\r\n'.encode())
while True:
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
"#;

/// The saved task of the automatic-restore scenes' dispatched unit.
const AUTO_RESTORE_TASK: &str = "Verify the checkout retry from the user's side.";

/// A deck whose daemon ran agents and was restarted, for the PRD #1790
/// scenes: stand-in agents only, in a private scratch directory.
struct AutoRestoreScene {
    live: common::DaemonProc,
    gone: Vec<common::DaemonProc>,
    state: PathBuf,
    repo: PathBuf,
    root: PathBuf,
    path: String,
    _scratch: tempfile::TempDir,
}

impl AutoRestoreScene {
    /// A daemon running two stand-in Claude Code agents, `Plan /
    /// architecture` and `Contract review`, side by side in one project, and
    /// a dispatched unit, `user-path-verification`, recorded as a Pi
    /// agent, which this deck takes for one it cannot resume, so it can only
    /// start it over.
    fn start() -> Self {
        let scene = Self::without_agents();
        scene.start_claude("plan", "Plan / architecture");
        scene.start_claude("review", "Contract review");
        scene.dispatch_unit("user-path-verification");
        scene
    }

    /// The scene's daemon, project and stand-ins, running no agent yet.
    fn without_agents() -> Self {
        let scratch = common::harness_tempdir().expect("the scene's scratch dir");
        let root = scratch.path().join("sentinels");
        let bin = scratch.path().join("bin");
        let repo = scratch.path().join("storefront");
        for dir in [&root, &bin, &repo] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let script = AUTO_RESTORE_STAND_IN
            .replace("__ROOT__", &serde_json::to_string(&root).unwrap())
            .replace(
                "__DECK__",
                &serde_json::to_string(common::contained_deck_binary()).unwrap(),
            );
        for name in ["claude", "pi"] {
            std::fs::write(bin.join(name), &script).unwrap();
            std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let state = scratch.path().join("state");
        let live = auto_restore_daemon(&state, &path, &[]);
        journal::init_repo(&repo);
        std::fs::write(
            repo.join(".git/info/exclude"),
            "/.dot-agent-deck/\n.test-capability-*\n.route-*\n",
        )
        .unwrap();
        Self {
            live,
            gone: Vec::new(),
            state,
            repo,
            root,
            path,
            _scratch: scratch,
        }
    }

    fn command(&self) -> String {
        common::capability_export_command("exec claude --model docs-synthetic")
    }

    fn start_claude(&self, pane: &str, name: &str) {
        self.start_claude_with(pane, name, &self.command());
    }

    /// The stand-in Claude Code started by its full path, past the deck's
    /// launcher, as a command such as `/usr/local/bin/claude` starts it.
    fn bypassed_command(&self) -> String {
        let bin = Path::new(self.path.split(':').next().unwrap()).join("claude");
        common::capability_export_command(&format!(
            "exec {} --model docs-synthetic",
            shell_word(&bin)
        ))
    }

    fn start_claude_with(&self, pane: &str, name: &str, command: &str) {
        let reply = inbox::attach(
            &self.live,
            serde_json::json!({
                "op":"start-agent", "command":command, "cwd":self.repo,
                "display_name":name, "agent_type":"claude_code", "rows":40, "cols":140,
                "env":[["DOT_AGENT_DECK_PANE_ID", pane]]
            }),
        );
        assert_eq!(reply["ok"], true, "scene launch: {reply}");
        let started = self.wait_start(pane);
        self.wait_journaled(&started);
    }

    /// Dispatch a single-agent unit from a dispatcher pane, then record its
    /// agent as Pi, which this deck is told it cannot bring back with its
    /// conversation, so the restart starts it over and holds its task.
    fn dispatch_unit(&self, name: &str) {
        let before: Vec<String> = self.starts();
        let caller = route::start(
            &self.live,
            "dispatcher",
            serde_json::json!({"cwd":self.repo}),
        );
        inbox::status(&self.live, &caller, "session_start", "codex");
        inbox::status(&self.live, &caller, "thinking", "codex");
        let sent = route::messages(&self.live, &caller).len();
        route::cli(
            &self.live,
            &caller,
            &self.repo,
            &[
                "dispatch",
                name,
                "--single",
                "--command",
                &self.command(),
                "--agent",
                "claude",
                "--task",
                AUTO_RESTORE_TASK,
            ],
        );
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
                route::messages(&self.live, &caller).len() > sent
            }),
            "the dispatch never answered"
        );
        assert!(
            common::wait_until(common::child_boot_budget(), || self.starts().len()
                > before.len()),
            "the unit never started"
        );
        let pane = self
            .starts()
            .into_iter()
            .find(|pane| !before.contains(pane))
            .unwrap();
        let started = self.wait_start(&pane);
        let attempt = self.wait_journaled(&started);
        let records = self.state.join("launch-records");
        let mut changed = false;
        for entry in std::fs::read_dir(records)
            .unwrap()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name.ends_with(".json")
            })
        {
            let mut record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
            if record["attempt"] == attempt {
                record["agent_type"] = serde_json::json!("pi");
                record["command"] = serde_json::json!(common::capability_export_command("exec pi"));
                std::fs::write(entry.path(), serde_json::to_vec(&record).unwrap()).unwrap();
                changed = true;
            }
        }
        assert!(changed, "the unit's launch record was not found");
    }

    /// The panes whose stand-in wrote its start record.
    fn starts(&self) -> Vec<String> {
        std::fs::read_dir(&self.root)
            .unwrap()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_prefix("start-")
                    .and_then(|rest| rest.strip_suffix(".json"))
                    .map(str::to_string)
            })
            .collect()
    }

    fn wait_start(&self, pane: &str) -> serde_json::Value {
        let file = self.root.join(format!("start-{pane}.json"));
        assert!(
            common::wait_until(common::child_boot_budget(), || file.is_file()
                && self.root.join(format!("ready-{pane}")).is_file()),
            "stand-in in pane {pane} never reported SessionStart"
        );
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    /// Wait until the journal holds the agent's attempt and conversation, so
    /// a restart can bring it back; answers the attempt id.
    fn wait_journaled(&self, started: &serde_json::Value) -> String {
        let agent = started["agent"].as_str().unwrap().to_string();
        let attempt = journal::wait_for(&self.state, "the scene's attempt", |lines| {
            journal::attempt_of(lines, &agent).cloned()
        });
        let suffix = format!("/{agent}");
        journal::wait_for(&self.state, "the scene's conversation", |lines| {
            journal::find(lines, "attempt_session", |line| {
                line["session"] == started["session"]
                    && line["attempt"]
                        .as_str()
                        .is_some_and(|attempt| attempt.ends_with(&suffix))
            })
            .cloned()
        });
        attempt["attempt"].as_str().unwrap().to_string()
    }

    /// Stop the daemon as `daemon stop` does (SIGTERM to its own pid) and
    /// start a new one on the same state directory, which brings the agents
    /// back on its own.
    fn restart(&mut self, extra: &[(&str, &str)]) {
        self.stop();
        self.replace(extra);
    }

    /// Restart as [`Self::restart`] does, with the agents of `attempts`
    /// written into the stopped run's file as idle on-demand instances, which
    /// is what the daemon itself writes for an instance idle at the stop.
    fn restart_leaving_idle(&mut self, attempts: &[String]) {
        self.stop();
        let mut changed = false;
        for entry in std::fs::read_dir(self.state.join("auto-restore"))
            .unwrap()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("run-") || !name.ends_with(".json") {
                continue;
            }
            let mut run: serde_json::Value =
                serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
            run["idle"] = serde_json::json!(attempts);
            std::fs::write(entry.path(), serde_json::to_vec(&run).unwrap()).unwrap();
            changed = true;
        }
        assert!(changed, "the stopped run's file was not found");
        self.replace(&[]);
    }

    /// Stop the daemon as `daemon stop` does (SIGTERM to its own pid).
    fn stop(&mut self) {
        // SAFETY: signal only the daemon pid this scene started.
        assert_eq!(
            unsafe { libc::kill(self.live.pid() as libc::pid_t, libc::SIGTERM) },
            0
        );
        assert!(
            self.live
                .wait_for_exit(common::load_scaled(Duration::from_secs(20))),
            "the scene's daemon did not stop"
        );
    }

    /// Kill the daemon outright, as a crash would, and start a new one.
    fn crash(&mut self, extra: &[(&str, &str)]) {
        // SAFETY: signal only the daemon pid this scene started.
        assert_eq!(
            unsafe { libc::kill(self.live.pid() as libc::pid_t, libc::SIGKILL) },
            0
        );
        assert!(self.live.wait_for_exit(common::child_boot_budget()));
        self.replace(extra);
    }

    fn replace(&mut self, extra: &[(&str, &str)]) {
        let next = auto_restore_daemon(&self.state, &self.path, extra);
        self.gone.push(std::mem::replace(&mut self.live, next));
    }

    /// Wait until the daemon's automatic restore reaches `phase`.
    fn wait_phase(&self, phase: &str) {
        let attach = self.live.attach_socket.clone();
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(120)), || {
                let out = std::process::Command::new(common::contained_deck_binary())
                    .args(["interrupted", "list", "--json", "--no-git"])
                    .env_clear()
                    .env("PATH", &self.path)
                    .env("HOME", &self.live.home)
                    .env("DOT_AGENT_DECK_SOCKET", &self.live.hook_socket)
                    .env("DOT_AGENT_DECK_ATTACH_SOCKET", &self.live.attach_socket)
                    .env("DOT_AGENT_DECK_STATE_DIR", &self.state)
                    .stdin(std::process::Stdio::null())
                    .current_dir(&self.repo)
                    .output()
                    .expect("run interrupted list");
                serde_json::from_slice::<serde_json::Value>(&out.stdout)
                    .is_ok_and(|list| list["auto_restore"]["phase"] == phase)
            }),
            "the automatic restore on {} never reached {phase}",
            attach.display()
        );
    }

    /// The TUI attached to the scene's current daemon.
    fn attach_tui(&self) -> TuiDeck {
        self.attach_tui_in(None)
    }

    /// [`Self::attach_tui`], started in `folder`.
    fn attach_tui_in(&self, folder: Option<&Path>) -> TuiDeck {
        let attach = self.live.attach_socket.to_string_lossy().into_owned();
        let hooks = self.live.hook_socket.to_string_lossy().into_owned();
        let state = self.state.to_string_lossy().into_owned();
        let path = self.path.clone();
        launch_with(|builder| {
            let builder = match folder {
                Some(folder) => builder.with_launch_subdir(folder),
                None => builder,
            };
            builder
                .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach)
                .with_env("DOT_AGENT_DECK_SOCKET", hooks)
                .with_env("DOT_AGENT_DECK_STATE_DIR", state)
                .with_env("PATH", path)
        })
    }
}

fn auto_restore_daemon(state: &Path, path: &str, extra: &[(&str, &str)]) -> common::DaemonProc {
    let mut env = vec![
        ("DOT_AGENT_DECK_STATE_DIR", state.to_str().unwrap()),
        ("PATH", path),
        (
            dot_agent_deck::agent_registry::without_resume_for_test::ENV,
            "pi",
        ),
    ];
    env.extend_from_slice(extra);
    inbox::daemon_unbound(&env)
}

/// What the automatic-restore notice says in these scenes, as far as a
/// 180-column footer shows it.
const AUTO_NOTICE_BACK: &str = "Back with their conversations, waiting for you";

/// Scenario: Run two stand-in Claude Code agents and a dispatched unit the
/// deck can only start over, stop the daemon and start a new one. Attach the
/// TUI: the footer's notice says which agents came back with their
/// conversations and which started over, and that frame is written as
/// `auto-restore-notice-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_auto_restore_notice() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    capture(&deck, "auto-restore-notice", |grid| {
        grid.contains("The deck restarted.")
            && grid.contains(AUTO_NOTICE_BACK)
            && grid.contains("Started over")
    });
}

/// Scenario: Run stand-in Claude Code agents named as an on-demand
/// orchestration's orchestrator and two reviewers, stop the daemon with
/// `reviewer-1` recorded as idle, and start a new one. Attach the TUI: the
/// footer's notice says the other two came back and `reviewer-1` was not
/// brought back because it was idle, and that frame is written as
/// `on-demand-idle-left-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_idle_left() {
    html_dir();
    let mut scene = AutoRestoreScene::without_agents();
    for name in ["orchestrator", "reviewer-1", "reviewer-2"] {
        scene.start_claude(name, name);
    }
    let idle = scene.wait_journaled(&scene.wait_start("reviewer-1"));
    scene.restart_leaving_idle(&[idle]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    capture(&deck, "on-demand-idle-left", |grid| {
        grid.contains("The deck restarted.")
            && grid.contains(AUTO_NOTICE_BACK)
            && grid.contains("Not brought back: reviewer-1")
    });
}

/// Scenario: Bring the scene's agents back after a restart, then kill the
/// daemon within the five minutes after, as a crash would, and start a new
/// one. Attach the TUI: the notice says the deck did not bring the agents
/// back this time, and that frame is written as
/// `auto-restore-held-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_auto_restore_held() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "600")]);
    scene.wait_phase("settled");
    scene.crash(&[]);
    scene.wait_phase("held");
    let deck = scene.attach_tui();
    capture(&deck, "auto-restore-held", |grid| {
        grid.contains("The deck stopped unexpectedly soon after it last restored agents")
    });
}

/// Where the [`restore_waiting`] scenes say their project is, in place of a
/// `/tmp` folder whose path is exactly as long.
const RESTORE_WAITING_DISPLAY_DIR: &str = "/home/dev/storefront";

/// Issue #3029: two stand-in Claude Code agents the deck brought back after a
/// restart, of which `Contract review` waits at its folder-trust question.
/// Answers the attached TUI, the scene, and the project's real folder.
fn restore_waiting() -> (TuiDeck, AutoRestoreScene, tempfile::TempDir) {
    html_dir();
    const RANDOM: usize = 6;
    let name_len = RESTORE_WAITING_DISPLAY_DIR.len() - "/tmp/".len();
    let project = tempfile::Builder::new()
        .prefix(&"dad-docs-waiting"[..name_len - RANDOM])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's project folder");
    let mut scene = AutoRestoreScene::without_agents();
    scene.repo = project.path().canonicalize().unwrap();
    journal::init_repo(&scene.repo);
    std::fs::write(
        scene.repo.join(".git/info/exclude"),
        "/.dot-agent-deck/\n.test-capability-*\n.route-*\n",
    )
    .unwrap();
    scene.start_claude("plan", "Plan / architecture");
    scene.start_claude("review", "Contract review");
    let asks = scene.wait_start("review")["session"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::write(scene.root.join("trust-question"), asks).unwrap();
    scene.restart(&[]);
    scene.wait_phase("settled");
    (scene.attach_tui(), scene, project)
}

/// Scenario: Run two stand-in Claude Code agents, restart the daemon, and let
/// one of them ask whether to trust its folder. Attach the TUI: the footer's
/// notice says one came back and the other waits for an answer in its pane,
/// and that frame is written as `restore-waiting-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restore_waiting() {
    let (deck, scene, _project) = restore_waiting();
    capture_waiting(&deck, &scene, "restore-waiting", |grid| {
        grid.contains(AUTO_NOTICE_BACK)
            && grid.contains("waiting for your answer")
            && grid.contains("Contract review")
    });
}

/// Scenario: In the `restore-waiting` scene, open Interrupted work with `I`
/// and the item's details with Enter: they say the agent was started again
/// and waits for an answer in its pane, and that frame is written as
/// `restore-waiting-details-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restore_waiting_details() {
    let (deck, scene, _project) = restore_waiting();
    deck.wait_until_grid("the footer names the waiting agent", |grid| {
        grid.contains("waiting for your answer")
    });
    deck.send_keys(b"I");
    deck.wait_until_grid("the list shows the waiting agent's item", |grid| {
        grid.contains("Interrupted work") && grid.contains("Contract review")
    });
    deck.send_keys(b"\r");
    capture_waiting(&deck, &scene, "restore-waiting-details", |grid| {
        grid.contains(dot_agent_deck::interrupted_work::AGENT_WAITING)
    });
}

/// [`capture`] of a [`restore_waiting`] scene, with its `/tmp` project shown as
/// [`RESTORE_WAITING_DISPLAY_DIR`], by its path and by its name alone.
fn capture_waiting(
    deck: &TuiDeck,
    scene: &AutoRestoreScene,
    scenario: &str,
    ready: impl Fn(&str) -> bool,
) {
    let page = deck.capture_screen_when(scenario, |screen| {
        let grid = screen.contents();
        (ready(&grid) && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note))).then(|| {
            render_page(
                screen,
                &format!("{scenario} (TUI)"),
                &RenderOptions::default(),
            )
        })
    });
    let real = scene.repo.to_str().unwrap();
    let folder = scene.repo.file_name().unwrap().to_str().unwrap();
    let shown = RESTORE_WAITING_DISPLAY_DIR.rsplit('/').next().unwrap();
    let page = page
        .replace(
            real,
            &format!("{RESTORE_WAITING_DISPLAY_DIR:<width$}", width = real.len()),
        )
        .replace(folder, &format!("{shown:<width$}", width = folder.len()));
    for leak in ["/tmp/", "/var/tmp", "dad-docs-", "dad-tests-", "dad-e2e-"] {
        assert!(!page.contains(leak), "{leak} reaches the image");
    }
    write_page(scenario, &page);
}

/// What a card says of an agent a restart will not bring back (PRD #1790 PR C).
const LAUNCHER_WARNING: &str =
    "Won't come back after a restart: it was started outside the deck's launcher.";

/// Scenario: Start two stand-in Claude Code agents, `Plan / architecture` by
/// its name and `Contract review` by its full path, then attach the TUI: the
/// `Contract review` card says it won't come back after a restart because it
/// was started outside the deck's launcher, the other card says nothing of
/// the kind, and that frame is written as `launcher-warning-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_launcher_warning() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    scene.start_claude_with("review", "Contract review", &scene.bypassed_command());
    let deck = scene.attach_tui();
    capture(&deck, "launcher-warning", |grid| {
        // The card grid's narrow column wraps the sentence, so read the
        // columns left of the open pane only, where the cards are.
        let Some(edge) = ["Plan / architecture", "Contract review"]
            .iter()
            .find_map(|name| common::role_pane_left_edge(grid, name))
        else {
            return false;
        };
        let cards: String = grid
            .lines()
            .flat_map(|line| line.chars().take(edge))
            .collect();
        common::label_in_box_top_border(grid, "Plan / architecture")
            && common::label_in_box_top_border(grid, "Contract review")
            && common::search_key(&cards)
                .matches(&common::search_key(LAUNCHER_WARNING))
                .count()
                == 1
    });
}

/// Scenario: Start a stand-in Claude Code agent, `Plan / architecture`, take the
/// deck's launcher for Claude Code away, as an antivirus program may, and start
/// `Contract review`. Attach the TUI: that card says it won't come back after a
/// restart because the launcher is missing and what to do, the first card says
/// nothing of the kind, and that frame is written as
/// `launcher-missing-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_launcher_missing() {
    html_dir();
    let warning = dot_agent_deck::launch_mark::restore_warning_text(
        dot_agent_deck::launch_mark::LAUNCHER_MISSING_REASON,
    );
    let scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    std::fs::remove_file(scene.state.join("telemetry/bin/claude")).expect("the deck's launcher");
    scene.start_claude("review", "Contract review");
    let deck = scene.attach_tui();
    capture(&deck, "launcher-missing", |grid| {
        let Some(edge) = ["Plan / architecture", "Contract review"]
            .iter()
            .find_map(|name| common::role_pane_left_edge(grid, name))
        else {
            return false;
        };
        let cards: String = grid
            .lines()
            .flat_map(|line| line.chars().take(edge))
            .collect();
        common::label_in_box_top_border(grid, "Plan / architecture")
            && common::label_in_box_top_border(grid, "Contract review")
            && common::search_key(&cards)
                .matches(&common::search_key(&warning))
                .count()
                == 1
    });
}

/// Select the card titled `name` the way a user finds one card among many:
/// filter the cards by its name (`/`, the name, `Enter`), which keeps the
/// filter and selects the one card left.
fn select_card(deck: &TuiDeck, name: &str) {
    deck.send_keys(b"/");
    deck.send_keys(name.as_bytes());
    deck.send_keys(b"\r");
}

/// Scenario: After the restart started the dispatched unit over, attach the
/// TUI, select that unit's card and press `a`: the whole notice says its
/// saved task was not sent and that `T` sends it, and that frame is written as
/// `send-saved-task-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_send_saved_task() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    deck.wait_until_grid("the restart notice is up", |grid| {
        grid.contains("The deck restarted.") && grid.contains("Started over")
    });
    select_card(&deck, "user-path-verification");
    // The footer row shows as much of the notice as fits; `a` shows all of
    // it, the line about the saved task included.
    deck.send_keys(b"a");
    capture(&deck, "send-saved-task", |grid| {
        grid.contains("Started over") && grid.contains("press T to send it")
    });
}

/// Scenario: As `send-saved-task`, then press `T` on the unit's card: the
/// status line says `Saved task sent.`, and that frame is written as
/// `send-saved-task-sent-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_send_saved_task_sent() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    deck.wait_until_grid("the restart notice is up", |grid| {
        grid.contains("The deck restarted.") && grid.contains("Started over")
    });
    select_card(&deck, "user-path-verification");
    deck.send_keys(b"T");
    capture(&deck, "send-saved-task-sent", |grid| {
        grid.contains("Saved task sent.")
    });
}

/// Scenario: After the restart brought the agents back, attach the TUI and
/// press `Ctrl+C`: the quit dialog lists, under its choices, what becomes of
/// each running agent when the deck starts again after Stop, and that frame
/// is written as `restart-forecast-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restart_forecast() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    deck.wait_until_grid("the restored agents have cards", |grid| {
        grid.contains("Plan / architecture") && grid.contains("Contract review")
    });
    deck.send_keys(b"\x03");
    capture(&deck, "restart-forecast", |grid| {
        grid.contains("When the deck starts again after Stop:")
            && grid.contains("back with its conversation")
            && grid.contains("starts over without")
    });
}

/// Scenario: Start one stand-in Claude Code by its name and one by its full
/// path, attach the TUI and wait for the second card's launcher warning, then
/// press `Ctrl+C`: the quit dialog's forecast says the first comes back with
/// its conversation and the second will not come back because it was not
/// started through the deck's launcher; that frame is written as
/// `restart-forecast-launcher-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restart_forecast_launcher() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    scene.start_claude_with("review", "Contract review", &scene.bypassed_command());
    let deck = scene.attach_tui();
    deck.wait_until_grid("the launcher warning is on its card", |grid| {
        common::search_key(grid).contains(&common::search_key(LAUNCHER_WARNING))
    });
    deck.send_keys(b"\x03");
    capture(&deck, "restart-forecast-launcher", |grid| {
        let key = common::search_key(grid);
        grid.contains("When the deck starts again after Stop:")
            && grid.contains("back with its conversation")
            && key.contains(&common::search_key(
                "will not come back. It was not started through the deck's launcher.",
            ))
    });
}

/// Scenario: After the restart brought the agents back, attach the TUI,
/// press `Ctrl+C`, choose Stop and confirm it: the daemon refuses, because the
/// started-over unit would start over again, and the `Stop refused` dialog
/// shows the daemon's reason, that agent's line and how to stop anyway with
/// `dot-agent-deck daemon stop --force`; that frame is written as
/// `stop-refusal-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_stop_refusal() {
    html_dir();
    let mut scene = AutoRestoreScene::start();
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    deck.wait_until_grid("the restored agents have cards", |grid| {
        grid.contains("Plan / architecture") && grid.contains("Contract review")
    });
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\x1b[B");
    deck.wait_until_grid("Quit selects Stop", |grid| grid.contains("> Stop"));
    deck.send_keys(b"\r");
    deck.wait_until_grid("the Stop confirmation is drawn", |grid| {
        grid.contains("will be terminated")
    });
    deck.send_keys(b"y");
    capture(&deck, "stop-refusal", |grid| {
        grid.contains("Stop refused")
            && grid.contains("user-path-verification")
            && grid.contains("daemon stop --force")
    });
}

/// Scenario: Start one stand-in Claude Code by its name and one,
/// `Contract review`, by its full path, attach the TUI and wait for that
/// card's launcher warning, then press `Ctrl+C`, choose Stop and confirm it:
/// the daemon refuses, because `Contract review` would not come back, and the
/// `Stop refused` dialog lists it as `will not come back`, started outside the
/// deck's launcher, with `dot-agent-deck daemon stop --force`; that frame is
/// written as `stop-refusal-launcher-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_stop_refusal_launcher() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    scene.start_claude_with("review", "Contract review", &scene.bypassed_command());
    let deck = scene.attach_tui();
    deck.wait_until_grid("the launcher warning is on its card", |grid| {
        common::search_key(grid).contains(&common::search_key(LAUNCHER_WARNING))
    });
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\x1b[B");
    deck.wait_until_grid("Quit selects Stop", |grid| grid.contains("> Stop"));
    deck.send_keys(b"\r");
    deck.wait_until_grid("the Stop confirmation is drawn", |grid| {
        grid.contains("will be terminated")
    });
    deck.send_keys(b"y");
    capture(&deck, "stop-refusal-launcher", |grid| {
        let key = common::search_key(grid);
        grid.contains("Stop refused")
            && key.contains(&common::search_key(
                "Contract review — will not come back. It was not started through the deck's launcher.",
            ))
            && grid.contains("daemon stop --force")
    });
}

/// Scenario: Attach the TUI to a daemon running one stand-in Claude Code, press
/// `Ctrl+C` and choose Stop, halt the daemon's process so that it answers
/// nothing, and confirm: the `Stop refused` dialog says the deck could not check
/// whether a stop is safe and how to end such a daemon, and that frame is
/// written as `stop-stuck-daemon-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_stop_stuck_daemon() {
    use dot_agent_deck::daemon_stop::{STOP_UNCHECKED, STOP_UNCHECKED_HINT};
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    let deck = scene.attach_tui();
    deck.wait_until_grid("the agent has a card", |grid| {
        grid.contains("Plan / architecture")
    });
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\x1b[B");
    deck.wait_until_grid("Quit selects Stop", |grid| grid.contains("> Stop"));
    deck.send_keys(b"\r");
    deck.wait_until_grid("the Stop confirmation is drawn", |grid| {
        grid.contains("will be terminated")
    });
    let daemon = scene.live.pid() as libc::pid_t;
    // SAFETY: signals only the daemon pid this scene started.
    assert_eq!(unsafe { libc::kill(daemon, libc::SIGSTOP) }, 0);
    deck.send_keys(b"y");
    capture(&deck, "stop-stuck-daemon", |grid| {
        let key = common::search_key(grid);
        grid.contains("Stop refused")
            && key.contains(&common::search_key(STOP_UNCHECKED))
            && key.contains(&common::search_key(STOP_UNCHECKED_HINT))
    });
    // SAFETY: as above.
    unsafe { libc::kill(daemon, libc::SIGCONT) };
}

// ---------------------------------------------------------------------------
// PRD #1790 Stage 4: a team comes back after a restart, and what the TUI says
// of a saved team it did not start again.
// ---------------------------------------------------------------------------

/// The roles of every team in these scenes, the first one the start role.
const TEAM_ROLES: [&str; 3] = ["orchestrator", "coder", "reviewer"];

/// What a scene's printed warnings show in place of [`team_folders`]' path,
/// so no harness path reaches an image. As long as that path, so the swap
/// moves no cell, a wrapped line's included.
const TEAM_DISPLAY_ROOT: &str = "/home/dev/code";

/// A folder for the saved teams' projects whose path is exactly as long as
/// [`TEAM_DISPLAY_ROOT`], the way `project-trust` places its project: the
/// warnings printed on exit name these folders.
fn team_folders() -> tempfile::TempDir {
    const RANDOM: usize = 5;
    let prefix_len = TEAM_DISPLAY_ROOT.len() - "/tmp/".len() - RANDOM;
    let root = tempfile::Builder::new()
        .prefix(&"dad-docs-teams"[..prefix_len])
        .rand_bytes(RANDOM)
        .tempdir_in("/tmp")
        .expect("create the scene's team folders");
    assert_eq!(
        root.path().to_str().expect("UTF-8 path").len(),
        TEAM_DISPLAY_ROOT.len(),
        "the team folders' path must be as long as the one displayed"
    );
    root
}

impl AutoRestoreScene {
    /// A project config in `dir` holding one orchestration, `name`, of
    /// [`TEAM_ROLES`], each role the stand-in Claude Code.
    fn write_team_config(&self, dir: &Path, name: &str) {
        let command = serde_json::to_string(&self.command()).unwrap();
        let mut config = format!("[[orchestrations]]\nname = '{name}'\n");
        for (index, role) in TEAM_ROLES.iter().enumerate() {
            config.push_str(&format!(
                "[[orchestrations.roles]]\nname = '{role}'\nstart = {}\ncommand = {command}\n",
                index == 0
            ));
        }
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(".dot-agent-deck.toml"), config).unwrap();
    }

    /// Start the team `name` in the scene's project as the TUI starts one:
    /// each of [`TEAM_ROLES`] in its seat, approved first, and wait until the
    /// journal holds each role's conversation so a restart can bring it back.
    fn start_team(&self, name: &str) {
        self.write_team_config(&self.repo, name);
        self.live.approve_project_trust(&self.repo);
        for (index, role) in TEAM_ROLES.iter().enumerate() {
            let pane = format!("{name}-{role}");
            let reply = inbox::attach(
                &self.live,
                serde_json::json!({
                    "op":"start-agent", "command":self.command(), "cwd":self.repo,
                    "display_name":role, "agent_type":"claude_code", "rows":40, "cols":140,
                    "env":[["DOT_AGENT_DECK_PANE_ID", pane]],
                    "tab_membership":{"kind":"orchestration", "name":name,
                        "role_name":role, "role_index":index, "is_start_role":index == 0,
                        "orchestration_id":format!("{name}-instance"),
                        "orchestration_cwd":self.repo}
                }),
            );
            assert_eq!(reply["ok"], true, "team role start: {reply}");
            let started = self.wait_start(&pane);
            self.wait_journaled(&started);
        }
    }

    /// Write a saved session holding one saved orchestration tab per entry
    /// of `teams`, `(folder, configuration name, title)`, each of
    /// [`TEAM_ROLES`] and started from its first role with a saved prompt,
    /// and answer the file's path for `DOT_AGENT_DECK_SESSION`.
    fn write_saved_teams(&self, teams: &[(&Path, &str, &str)]) -> PathBuf {
        let panes: Vec<_> = teams
            .iter()
            .map(|(dir, config, title)| {
                serde_json::json!({
                    "dir":dir, "name":TEAM_ROLES[0], "command":self.command(),
                    "orchestration":{"version":1, "config_name":config,
                        "project_path":dir, "roles":TEAM_ROLES,
                        "start_role_index":0, "started_role_indices":[0, 1, 2],
                        "display_title":title,
                        "orchestrator_prompt":"Ship the checkout retry: plan it, build it, review it."}
                })
            })
            .collect();
        let saved: dot_agent_deck::config::SavedSession =
            serde_json::from_value(serde_json::json!({ "panes": panes })).unwrap();
        let session = self.root.join("saved-session.toml");
        std::fs::write(&session, toml::to_string(&saved).unwrap()).unwrap();
        session
    }

    /// The TUI started on the saved session `session`, attached through
    /// `attach` (the daemon's socket, or a [`TeamAttachProxy`] in front of
    /// it): the start that decides about the saved teams.
    fn saved_session_tui(&self, session: &Path, attach: &Path) -> TuiDeck {
        let attach = attach.to_string_lossy().into_owned();
        let hooks = self.live.hook_socket.to_string_lossy().into_owned();
        let state = self.state.to_string_lossy().into_owned();
        let session = session.to_string_lossy().into_owned();
        let path = self.path.clone();
        launch_with(|builder| {
            builder
                .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach)
                .with_env("DOT_AGENT_DECK_SOCKET", hooks)
                .with_env("DOT_AGENT_DECK_STATE_DIR", state)
                .with_env("DOT_AGENT_DECK_SESSION", session)
                .with_env("PATH", path)
        })
    }
}

/// Quit the TUI as a user does, `Ctrl+C` and `Enter` on the quit dialog's
/// default, and wait until it has exited and printed its warnings.
fn quit_deck(deck: &mut TuiDeck) {
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04");
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    deck.send_keys(b"\x03");
    deck.wait_for_in_grid("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(common::child_boot_budget()),
        Some(true),
        "the deck did not exit after Quit"
    );
}

/// [`capture`] of the terminal a quit deck left behind, its printed
/// warnings, with `folders` ([`team_folders`]), when the warnings name them,
/// shown as [`TEAM_DISPLAY_ROOT`]. Refuses a frame in which any part of that
/// path survives.
fn capture_exit(
    deck: &TuiDeck,
    folders: Option<&Path>,
    scenario: &str,
    ready: impl Fn(&str) -> bool,
) {
    let page = deck.capture_screen_when(scenario, |screen| {
        ready(&screen.contents()).then(|| {
            render_page(
                screen,
                &format!("{scenario} (TUI)"),
                &RenderOptions::default(),
            )
        })
    });
    let page = match folders {
        None => page,
        Some(folders) => {
            let raw = folders.to_str().expect("UTF-8 path");
            let leaf = folders
                .file_name()
                .and_then(|name| name.to_str())
                .expect("a UTF-8 folder name");
            let page = page.replace(raw, TEAM_DISPLAY_ROOT);
            assert!(
                !page.contains(leaf),
                "a part of the team folders' path {raw} survived the swap"
            );
            page
        }
    };
    write_page(scenario, &page);
}

/// An attach proxy in front of the scene's daemon: every request passes
/// through except those `answer` answers itself, the way
/// `tests/e2e_agent_restore.rs`'s `UnavailableTeamList` does for the restore
/// tests. A deck attached through it sees the daemon's own answers otherwise.
struct TeamAttachProxy {
    socket: PathBuf,
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
    answered: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TeamAttachProxy {
    fn start(
        socket: PathBuf,
        upstream: PathBuf,
        answer: impl Fn(&serde_json::Value) -> Option<serde_json::Value> + Send + Sync + 'static,
    ) -> Self {
        use std::io::Write;
        use std::os::unix::net::UnixStream;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let answer = Arc::new(answer);
        let stopping = Arc::new(AtomicBool::new(false));
        let answered = Arc::new(AtomicUsize::new(0));
        let (stop, count) = (stopping.clone(), answered.clone());
        let thread = std::thread::spawn(move || {
            while let Ok((mut client, _)) = listener.accept() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let (upstream, answer, count) = (upstream.clone(), answer.clone(), count.clone());
                std::thread::spawn(move || {
                    let _ = (|| -> std::io::Result<()> {
                        let mut daemon = UnixStream::connect(upstream)?;
                        for socket in [&client, &daemon] {
                            socket.set_read_timeout(Some(Duration::from_secs(30)))?;
                            socket.set_write_timeout(Some(Duration::from_secs(30)))?;
                        }
                        loop {
                            let (header, bytes) = proxy_frame(&mut client)?;
                            let request: serde_json::Value = serde_json::from_slice(&bytes)?;
                            if let Some(reply) = answer(&request) {
                                count.fetch_add(1, Ordering::SeqCst);
                                let body = serde_json::to_vec(&reply)?;
                                client.write_all(&[dot_agent_deck::daemon_protocol::KIND_RESP])?;
                                client.write_all(&(body.len() as u32).to_be_bytes())?;
                                client.write_all(&body)?;
                                return Ok(());
                            }
                            daemon.write_all(&header)?;
                            daemon.write_all(&bytes)?;
                            // A hello with `follow_on` keeps the connection for
                            // the request after it: relay its reply and read on.
                            if request["op"] == "hello" && request["follow_on"] == true {
                                let (header, bytes) = proxy_frame(&mut daemon)?;
                                client.write_all(&header)?;
                                client.write_all(&bytes)?;
                                continue;
                            }
                            let mut reader = client.try_clone()?;
                            let mut writer = daemon.try_clone()?;
                            let inbound = std::thread::spawn(move || {
                                let _ = std::io::copy(&mut reader, &mut writer);
                                let _ = writer.shutdown(std::net::Shutdown::Write);
                            });
                            let _ = std::io::copy(&mut daemon, &mut client);
                            let _ = client.shutdown(std::net::Shutdown::Both);
                            let _ = daemon.shutdown(std::net::Shutdown::Both);
                            let _ = inbound.join();
                            return Ok(());
                        }
                    })();
                });
            }
        });
        Self {
            socket,
            stopping,
            answered,
            thread: Some(thread),
        }
    }

    /// How many requests the proxy answered itself.
    fn answered(&self) -> usize {
        self.answered.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for TeamAttachProxy {
    fn drop(&mut self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = std::os::unix::net::UnixStream::connect(&self.socket);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One frame of the attach protocol: its five-byte header and its body.
fn proxy_frame(socket: &mut std::os::unix::net::UnixStream) -> std::io::Result<([u8; 5], Vec<u8>)> {
    use std::io::Read;
    let mut header = [0; 5];
    socket.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::other("oversized frame"));
    }
    let mut body = vec![0; len];
    socket.read_exact(&mut body)?;
    Ok((header, body))
}

/// The proxy answer that leaves the deck unable to read the daemon's
/// interrupted work list, so it cannot tell whether the daemon is bringing a
/// saved team back.
fn unreadable_team_list(request: &serde_json::Value) -> Option<serde_json::Value> {
    (request["op"] == "list-interrupted-work").then(
        || serde_json::json!({"ok":false, "error":"the interrupted work list could not be read"}),
    )
}

/// The saved team the undecided and later-start scenes hold back.
const HELD_TEAM_CONFIG: &str = "checkout";
const HELD_TEAM_TITLE: &str = "Checkout retry";

/// Scenario: Run a team of three stand-in Claude Code roles, `orchestrator`,
/// `coder` and `reviewer`, stop the daemon and start a new one, which brings
/// the team back on its own. Attach the TUI: the team's tab is open with each
/// role back in its seat, and the footer's notice says the orchestrator came
/// back with its conversation and the two workers, which start fresh for each
/// task and were between tasks, started over; that frame is written as
/// `team-restore-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_team_restore() {
    html_dir();
    let mut scene = AutoRestoreScene::without_agents();
    scene.start_team("release-team");
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui();
    capture(&deck, "team-restore", |grid| {
        grid.contains("release-team")
            && TEAM_ROLES.iter().all(|role| grid.contains(role))
            && grid.contains("The deck restarted.")
            && grid.contains(AUTO_NOTICE_BACK)
            && grid.contains("Started over without their conversations: coder, reviewer")
    });
}

/// Scenario: Save a session holding the team `Checkout retry`, then start the
/// TUI on it against a daemon whose interrupted work list cannot be read. The
/// deck does not start the team again, and its status line names it and
/// points to Interrupted work; that frame is written as
/// `saved-team-undecided-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_saved_team_undecided() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.write_team_config(&scene.repo, HELD_TEAM_CONFIG);
    scene.live.approve_project_trust(&scene.repo);
    let session = scene.write_saved_teams(&[(&scene.repo, HELD_TEAM_CONFIG, HELD_TEAM_TITLE)]);
    let proxy = TeamAttachProxy::start(
        scene.root.join("undecided.sock"),
        scene.live.attach_socket.clone(),
        unreadable_team_list,
    );
    let deck = scene.saved_session_tui(&session, &proxy.socket);
    capture(&deck, "saved-team-undecided", |grid| {
        grid.contains(&format!(
            "Orchestration '{HELD_TEAM_TITLE}' was not started again"
        )) && grid.contains("No active agents")
    });
    assert!(
        proxy.answered() > 0,
        "the proxy never refused the team list"
    );
    assert!(scene.starts().is_empty(), "the held team must not start");
}

/// Scenario: As `saved-team-undecided`, then quit the deck: the terminal
/// shows the full warning it prints on exit, saying the team was not started
/// again because the deck could not ask the daemon whether it is bringing it
/// back, and to look for it in Interrupted work; that frame is written as
/// `saved-team-undecided-exit-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_saved_team_undecided_exit() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.write_team_config(&scene.repo, HELD_TEAM_CONFIG);
    scene.live.approve_project_trust(&scene.repo);
    let session = scene.write_saved_teams(&[(&scene.repo, HELD_TEAM_CONFIG, HELD_TEAM_TITLE)]);
    let proxy = TeamAttachProxy::start(
        scene.root.join("undecided.sock"),
        scene.live.attach_socket.clone(),
        unreadable_team_list,
    );
    let mut deck = scene.saved_session_tui(&session, &proxy.socket);
    deck.wait_for_in_grid("was not started again");
    quit_deck(&mut deck);
    capture_exit(&deck, None, "saved-team-undecided-exit", |grid| {
        let key = common::search_key(grid);
        key.contains(&common::search_key(&format!(
            "Warning: orchestration '{HELD_TEAM_TITLE}' was not started again"
        ))) && key.contains(&common::search_key("Look for it in Interrupted work"))
    });
}

/// Scenario: Save a session holding five teams, each of which the deck
/// cannot start now for a reason that may go away: `nightly-docs`'s folder
/// is missing, `release-prep`'s folder has no configuration, `billing`'s
/// configuration cannot be read, `search-tuning`'s approval cannot be checked,
/// and `checkout`'s start is refused before anything ran. Start the TUI on it
/// and quit: the terminal shows the warning printed for each, and the deck
/// keeps all five for a later start; that frame is written as
/// `saved-team-kept-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_saved_team_kept() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    let folders = team_folders();
    let missing = folders.path().join("nightly-docs");
    let unconfigured = folders.path().join("release-prep");
    std::fs::create_dir_all(&unconfigured).unwrap();
    let unreadable = folders.path().join("billing");
    std::fs::create_dir_all(&unreadable).unwrap();
    std::fs::write(
        unreadable.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = 'billing\n",
    )
    .unwrap();
    let unchecked = folders.path().join("search");
    scene.write_team_config(&unchecked, "search-tuning");
    scene.live.approve_project_trust(&unchecked);
    scene.write_team_config(&scene.repo, HELD_TEAM_CONFIG);
    scene.live.approve_project_trust(&scene.repo);
    let session = scene.write_saved_teams(&[
        (&missing, "nightly-docs", "nightly-docs"),
        (&unconfigured, "release-prep", "release-prep"),
        (&unreadable, "billing", "billing"),
        (&unchecked, "search-tuning", "search-tuning"),
        (&scene.repo, HELD_TEAM_CONFIG, HELD_TEAM_CONFIG),
    ]);
    let proxy = TeamAttachProxy::start(
        scene.root.join("kept.sock"),
        scene.live.attach_socket.clone(),
        |request| {
            if request["op"] == "project-trust-state" && request["orchestration"] == "search-tuning"
            {
                return Some(serde_json::json!({
                    "ok":false, "error":"the approval store could not be read"
                }));
            }
            (request["op"] == "start-agent"
                && request["tab_membership"]["name"] == HELD_TEAM_CONFIG)
                .then(|| {
                    serde_json::json!({
                        "ok":false, "error":"start-agent: daemon is shutting down",
                        "spawned":false
                    })
                })
        },
    );
    let mut deck = scene.saved_session_tui(&session, &proxy.socket);
    deck.wait_for_in_grid("No active agents");
    quit_deck(&mut deck);
    assert!(scene.starts().is_empty(), "no team may start");
    let kept = std::fs::read_to_string(&session).unwrap();
    for team in [
        "nightly-docs",
        "release-prep",
        "billing",
        "search-tuning",
        HELD_TEAM_CONFIG,
    ] {
        assert!(
            kept.contains(&format!("config_name = \"{team}\"")),
            "{team} must be kept for a later start: {kept}"
        );
    }
    capture_exit(&deck, Some(folders.path()), "saved-team-kept", |grid| {
        let key = common::search_key(grid);
        [
            "skipping pane",
            "release-prep' not found — no project config",
            "failed to load project config",
            "its approval could not be checked",
            "failed to rebuild orchestration 'checkout'",
        ]
        .iter()
        .all(|line| key.contains(&common::search_key(line)))
    });
}

/// Scenario: Save a session holding three teams the deck will not keep:
/// `api-review` is no longer in its folder's configuration, `docs-sweep`'s
/// configuration now has other roles, and `checkout`'s second role is refused
/// after its first one started. Start the TUI on it and quit: the terminal
/// shows the warning printed for each, and the deck removes all three from
/// the saved session; that frame is written as `saved-team-removed-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_saved_team_removed() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    let folders = team_folders();
    let renamed = folders.path().join("api");
    scene.write_team_config(&renamed, "api-audit");
    let reshaped = folders.path().join("handbook");
    std::fs::create_dir_all(&reshaped).unwrap();
    std::fs::write(
        reshaped.join(".dot-agent-deck.toml"),
        format!(
            "[[orchestrations]]\nname = 'docs-sweep'\n[[orchestrations.roles]]\nname = 'writer'\nstart = true\ncommand = {}\n",
            serde_json::to_string(&scene.command()).unwrap()
        ),
    )
    .unwrap();
    scene.write_team_config(&scene.repo, HELD_TEAM_CONFIG);
    scene.live.approve_project_trust(&scene.repo);
    let session = scene.write_saved_teams(&[
        (&renamed, "api-review", "api-review"),
        (&reshaped, "docs-sweep", "docs-sweep"),
        (&scene.repo, HELD_TEAM_CONFIG, HELD_TEAM_CONFIG),
    ]);
    let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = starts.clone();
    let proxy = TeamAttachProxy::start(
        scene.root.join("removed.sock"),
        scene.live.attach_socket.clone(),
        move |request| {
            (request["op"] == "start-agent"
                && request["tab_membership"]["name"] == HELD_TEAM_CONFIG
                && counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1)
                .then(|| {
                    serde_json::json!({
                        "ok":false, "error":"start-agent: daemon is shutting down",
                        "spawned":false
                    })
                })
        },
    );
    let mut deck = scene.saved_session_tui(&session, &proxy.socket);
    deck.wait_until_grid("the partly started team is rolled back", |grid| {
        grid.contains("No active agents")
    });
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            common::agent_records_on(&scene.live.attach_socket).is_empty()
        }),
        "the partly started team must be stopped again"
    );
    quit_deck(&mut deck);
    let kept = std::fs::read_to_string(&session).unwrap_or_default();
    assert!(
        !kept.contains("config_name"),
        "every team must be removed from the saved session: {kept}"
    );
    capture_exit(&deck, Some(folders.path()), "saved-team-removed", |grid| {
        let key = common::search_key(grid);
        [
            "orchestration 'api-review' not found in",
            "role set changed",
            "removed from your saved session",
        ]
        .iter()
        .all(|line| key.contains(&common::search_key(line)))
    });
}

/// Scenario: As `saved-team-undecided`, quit, then start the TUI on the same
/// saved session against the daemon itself, whose list says it is not
/// bringing the team back: the deck starts `Checkout retry` from its saved
/// layout, one tab with each role in its seat, and that frame is written as
/// `saved-team-later-start-tui.html`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_saved_team_later_start() {
    html_dir();
    let scene = AutoRestoreScene::without_agents();
    scene.write_team_config(&scene.repo, HELD_TEAM_CONFIG);
    scene.live.approve_project_trust(&scene.repo);
    let session = scene.write_saved_teams(&[(&scene.repo, HELD_TEAM_CONFIG, HELD_TEAM_TITLE)]);
    {
        let proxy = TeamAttachProxy::start(
            scene.root.join("undecided.sock"),
            scene.live.attach_socket.clone(),
            unreadable_team_list,
        );
        let mut held = scene.saved_session_tui(&session, &proxy.socket);
        held.wait_for_in_grid("was not started again");
        quit_deck(&mut held);
    }
    assert!(scene.starts().is_empty(), "the held team must not start");
    let deck = scene.saved_session_tui(&session, &scene.live.attach_socket);
    capture(&deck, "saved-team-later-start", |grid| {
        // Each role's agent has reported in: no `No agent` placeholder left.
        grid.matches(&format!("{HELD_TEAM_TITLE} [×]")).count() == 1
            && TEAM_ROLES.iter().all(|role| grid.contains(role))
            && grid.matches("ClaudeCode").count() == TEAM_ROLES.len()
            && !grid.contains("No agent")
            && !grid.contains("was not started again")
    });
}

/// The values the Substrate scenes set, the same in both clients' images: the
/// desktop's docs fixture (`fixtureSubstrateApi` in
/// `desktop/src/lib/substrate.ts`) is driven to these by
/// `desktop/screenshots/desktop.shot.ts`.
/// Pinned by digest, as the `image` setting requires. Longer than the
/// form's value column, so the TUI shows its start (or, mid-edit, its end).
const SUBSTRATE_IMAGE: &str = "registry.example.test/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";
/// What the form shows of [`SUBSTRATE_IMAGE`] in either case.
const SUBSTRATE_IMAGE_HEAD: &str = "registry.example.test/agent@sha256:6a1d6c1e";
const SUBSTRATE_IMAGE_TAIL: &str = "8899aabbccddeeff001122334455";
/// The settings file the images name, where a user's daemon keeps it.
const SUBSTRATE_DISPLAY_FILE: &str = "/home/dev/.config/dot-agent-deck/substrate.toml";
const DOWN: &[u8] = b"\x1b[B";

/// The daemon is a cluster deck without a cluster, its agents on direct hosts.
const DIRECT_ENV: &str = "DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT";
/// The repository the scenes start from; the deck's git reads it on this
/// machine (`tests/support/directory_repository.rs`).
const REPOSITORY: &str = "https://github.com/acme/widgets";

/// Open the Substrate connection form on a fresh deck.
fn open_substrate_form() -> TuiDeck {
    open_substrate_form_with(|builder| builder)
}

/// [`open_substrate_form`], with `customize` applied to the builder.
fn open_substrate_form_with(customize: impl FnOnce(TuiDeckBuilder) -> TuiDeckBuilder) -> TuiDeck {
    let deck = launch_with(|builder| {
        customize(builder.with_env(DIRECT_ENV, "1").with_env(
            dot_agent_deck::agent_link::direct::CREDENTIALS_ENV,
            SUBSTRATE_CREDENTIALS,
        ))
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b",");
    deck.wait_for_string("Substrate connection");
    deck.wait_for_string("sleep_after");
    deck
}

/// Move the selection down to `key`'s row, one press at a time, so a setting
/// added above it does not move a scene onto another row.
fn substrate_select(deck: &TuiDeck, key: &str) {
    let selected = |grid: &str| {
        grid.lines()
            .find_map(|line| line.split_once("› "))
            .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_string))
    };
    // The settings, after the rows the installation fixed.
    for _ in 0..dot_agent_deck::substrate::settings::KEYS.len() + 3 {
        let at = selected(&deck.snapshot_grid());
        if at.as_deref() == Some(key) {
            return;
        }
        deck.send_keys(DOWN);
        deck.wait_until_grid("the selection moved down", |grid| selected(grid) != at);
    }
    panic!("no row {key}:\n{}", deck.snapshot_grid());
}

/// Edit the selected row to `value` and wait for the daemon to store it.
fn substrate_set_selected(deck: &TuiDeck, key: &str, value: &str) {
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(value.as_bytes());
    deck.send_keys(b"\r");
    deck.wait_for_string(&format!("Saved {key}."));
}

/// [`capture`] for the Substrate form, with the sandbox's settings file (when
/// the frame shows it) swapped for the one the images show, before the HTML
/// becomes a published PNG.
fn capture_substrate(deck: &TuiDeck, scenario: &str, ready: impl Fn(&str) -> bool) {
    let (page, file) = deck.capture_screen_when(scenario, |screen| {
        let grid = screen.contents();
        if !ready(&grid) || STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note)) {
            return None;
        }
        // The path's run on its line, wherever the form sits: a card beside
        // the form (PRD #2662 M9a's `substrate-kept-sandbox`) puts its border
        // before the form's.
        let file = grid
            .lines()
            .filter_map(|line| {
                let end = line.find("substrate.toml")? + "substrate.toml".len();
                let start = line[..end]
                    .rfind(char::is_whitespace)
                    .map_or(0, |at| at + 1);
                line[start..end]
                    .starts_with('/')
                    .then(|| line[start..end].to_string())
            })
            .next();
        let page = render_page(
            screen,
            &format!("{scenario} (TUI)"),
            &RenderOptions::default(),
        );
        Some((page, file))
    });
    // A form scrolled to a check's verdict no longer shows the file.
    let page = match file {
        Some(file) => {
            let width = file.chars().count();
            assert!(
                SUBSTRATE_DISPLAY_FILE.len() <= width,
                "the sandbox path is shorter than the shown one"
            );
            assert!(
                page.contains(&file),
                "the settings file is one run of text in the HTML"
            );
            page.replace(&file, &format!("{SUBSTRATE_DISPLAY_FILE:<width$}"))
        }
        None => page,
    };
    for leak in ["/var/tmp", "dad-tests-", "dad-e2e-"] {
        assert!(!page.contains(leak), "{leak} reaches the {scenario} image");
    }
    write_page(scenario, &page);
}

/// The deck in a cluster the `cluster-deck-*` scenes register, the one the
/// desktop's fixture lists (`FIXTURE_CLUSTER_DECK` in
/// desktop/src/data/fixture.ts).
const CLUSTER_DECK: &str = "team-deck";
const CLUSTER_DECK_ID: &str = "k7m2q4xa";

/// A computer whose deck lists hold an ssh deck and [`CLUSTER_DECK`], with its
/// own HOME and, when a scene writes one, a stand-in `kubectl`.
struct ClusterClient {
    dir: tempfile::TempDir,
}

impl ClusterClient {
    fn new() -> Self {
        use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile};
        let client = Self {
            dir: common::race_safe_tempdir(),
        };
        std::fs::write(
            client.path("remotes.toml"),
            "[[remotes]]\nname = \"build-box\"\ntype = \"ssh\"\nhost = \"dev@build-box.example.com\"\n\
             port = 22\nversion = \"0.60.0\"\nadded_at = \"2026-12-01T09:00:00Z\"\n",
        )
        .expect("write the ssh deck list");
        let file = ClusterDecksFile {
            decks: vec![ClusterDeckEntry {
                name: CLUSTER_DECK.into(),
                id: CLUSTER_DECK_ID.into(),
                kubeconfig: None,
                context: "prod".into(),
                namespace: "agent-decks".into(),
            }],
        };
        std::fs::write(
            client.path("cluster-decks.toml"),
            toml::to_string_pretty(&file).expect("the deck list encodes"),
        )
        .expect("write the cluster deck list");
        client
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Its environment: nothing of this machine's decks, kubeconfig or
    /// credentials, and `kubectl` only where the scene put it.
    fn env(&self) -> Vec<(String, String)> {
        let shown = |name: &str| self.path(name).display().to_string();
        [
            ("HOME", shown("")),
            ("XDG_CONFIG_HOME", shown(".config")),
            ("XDG_RUNTIME_DIR", shown("")),
            ("DOT_AGENT_DECK_STATE_DIR", shown("state")),
            ("DOT_AGENT_DECK_LOG", shown("deck.log")),
            ("DOT_AGENT_DECK_REMOTES", shown("remotes.toml")),
            ("DOT_AGENT_DECK_KUBECTL", shown("kubectl")),
            ("DOT_AGENT_DECK_EXPERIMENTAL", "0".into()),
            ("KUBECONFIG", shown("no-kubeconfig")),
            ("PATH", "/usr/bin:/bin".into()),
            ("TERM", "xterm-256color".into()),
            ("LANG", "C.UTF-8".into()),
        ]
        .into_iter()
        .chain(common::config_containment_env())
        .map(|(key, value)| (key.to_string(), value))
        .collect()
    }

    /// Run `args` to their end, and write them with what they print, under a
    /// prompt, as `scenario`'s image.
    fn capture_command(&self, scenario: &str, args: &[&str], ok: bool, says: &str) {
        let output = std::process::Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .envs(self.env())
            .current_dir(self.dir.path())
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run the deck's CLI");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.success(), ok, "{args:?}: {text}");
        assert!(text.contains(says), "{args:?}: {text}");
        let transcript = format!(
            "\x1b[32m$\x1b[0m dot-agent-deck {}\n{}\n\x1b[32m$\x1b[0m ",
            args.join(" "),
            text.trim_end()
        )
        .replace('\n', "\r\n");
        let axis = |v| std::num::NonZeroU16::new(v).expect("a non-zero terminal size");
        // As many rows as the text needs: most of a full terminal is empty.
        let mut parser = vt100::Parser::new(axis(14), axis(120), 0);
        parser.process(transcript.as_bytes());
        self.write(
            scenario,
            render_page(
                parser.screen(),
                &format!("{scenario} (TUI)"),
                &RenderOptions::default(),
            ),
        );
    }

    /// Write `page`, with no path of the scene's sandboxes in it.
    fn write(&self, scenario: &str, page: String) {
        let page = scrub_sandbox_paths(&page);
        let own = self.dir.path().display().to_string();
        for leak in [own.as_str(), "/var/tmp", "dad-tests-", "dad-e2e-"] {
            assert!(!page.contains(leak), "{leak} reaches the {scenario} image");
        }
        write_page(scenario, &page);
    }
}

/// Scenario: With an ssh deck and a deck in a cluster registered, run
/// `dot-agent-deck remote list`. Capture both lists: the ssh deck, then the
/// deck in a cluster with its context, namespace and id.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_list() {
    html_dir();
    ClusterClient::new().capture_command(
        "cluster-deck-list",
        &["remote", "list"],
        true,
        "team-deck  context prod, namespace agent-decks, id k7m2q4xa",
    );
}

/// Scenario: On a computer without `kubectl`, run `dot-agent-deck connect
/// team-deck`. Capture what it says: kubectl was not found, and what to do.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_no_kubectl() {
    html_dir();
    ClusterClient::new().capture_command(
        "cluster-deck-no-kubectl",
        &["connect", CLUSTER_DECK],
        false,
        dot_agent_deck::cluster_link::connection::KUBECTL_MISSING,
    );
}

/// What the `cluster-deck-*` removal scenes' `kubectl` answers beside the
/// link's: the deck installed by Helm, and everything allowed.
#[cfg(target_os = "linux")]
const CLUSTER_DECK_INSTALLED: &str = r#"*' get statefulset '*) echo '{"metadata":{"labels":{"app.kubernetes.io/managed-by":"Helm"},"annotations":{"meta.helm.sh/release-name":"team-deck"}}}' ;;
*' get secrets '*) echo '{"items":[{"metadata":{"name":"sh.helm.release.v1.team-deck.v1"}}]}' ;;
*' auth can-i '*) echo yes ;;
*' delete secret '*) exit 0 ;;"#;

/// A cluster deck without a cluster with one agent at work, its link listener,
/// and a client's TUI on it through `connect` and a stand-in `kubectl` that
/// hands out the client's half of the link and "forwards" to the listener
/// until the file `lost` exists, then fails as kubectl does when the pod goes.
#[cfg(target_os = "linux")]
struct ConnectedClusterDeck {
    tui: cluster_terminal::Terminal,
    client: ClusterClient,
    _deck: TuiDeck,
    _link: tokio::runtime::Runtime,
    _mounts: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl ConnectedClusterDeck {
    fn open() -> Self {
        Self::open_with(&[], (ROWS, COLS))
    }

    /// [`Self::open`], the TUI started with `extra` in its environment, in a
    /// terminal of `size`.
    fn open_with(extra: &[(&str, &str)], size: (u16, u16)) -> Self {
        use base64::Engine as _;
        use dot_agent_deck::cluster_deck_cli::{Target, keys::LinkKeys};
        let deck = substrate_form_with(|builder| {
            builder
                .with_env(
                    dot_agent_deck::agent_link::direct::CREDENTIALS_ENV,
                    SUBSTRATE_CREDENTIALS,
                )
                // What a removal deletes for the deck's one agent.
                .with_env(
                    dot_agent_deck::substrate::test_hooks::ATESPACE_ENV,
                    "actor/checkout,template/checkout",
                )
        });
        substrate_working(&deck);

        // Both halves of the link, as `cluster-deck prepare` makes them.
        let target = Target {
            kubeconfig: None,
            context: "prod".into(),
            namespace: "agent-decks".into(),
            name: CLUSTER_DECK.into(),
        };
        let keys = LinkKeys::new(CLUSTER_DECK_ID).expect("mint the link's keys");
        let request: serde_json::Value =
            serde_json::from_slice(&keys.request(&target, CLUSTER_DECK_ID)).expect("JSON");
        let half = |n: usize| {
            request["items"][n]["stringData"]
                .as_object()
                .expect("a Secret's data")
                .iter()
                .map(|(key, value)| (key.clone(), value.as_str().expect("text").to_string()))
                .collect::<Vec<_>>()
        };
        let mounts = common::race_safe_tempdir();
        for (file, text) in half(0) {
            std::fs::write(mounts.path().join(file), text).expect("write the deck's half");
        }
        let link = tokio::runtime::Runtime::new().expect("the listener's runtime");
        let listener = link
            .block_on(dot_agent_deck::cluster_link::listener::LinkListener::bind(
                "127.0.0.1:0".parse().unwrap(),
                mounts.path(),
                deck.attach_socket_path().to_path_buf(),
            ))
            .expect("the deck's link listens");
        let port = listener.local_addr().expect("its port").port();
        link.spawn(listener.serve());

        let client = ClusterClient::new();
        let data: serde_json::Map<String, serde_json::Value> = half(1)
            .into_iter()
            .map(|(key, text)| {
                let text = base64::engine::general_purpose::STANDARD.encode(text);
                (key, text.into())
            })
            .collect();
        std::fs::write(
            client.path("secret.json"),
            serde_json::json!({"apiVersion": "v1", "kind": "Secret", "data": data}).to_string(),
        )
        .expect("write the client's half");
        let kubectl = client.path("kubectl");
        let here = client.dir.path().display();
        std::fs::write(
            &kubectl,
            format!(
                "#!/bin/sh\ncase \" $* \" in\n\
                 {CLUSTER_DECK_INSTALLED}\n\
                 *' get secret '*) cat '{here}/secret.json' ;;\n\
                 *' port-forward '*)\n\
                 [ -e '{here}/lost' ] || echo 'Forwarding from 127.0.0.1:{port} -> 7432'\n\
                 while [ ! -e '{here}/lost' ]; do sleep 0.1; done\n\
                 echo 'error: lost connection to pod' >&2\nexit 1 ;;\n\
                 *) exit 2 ;;\nesac\n"
            ),
        )
        .expect("write the stand-in kubectl");
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the stand-in kubectl");
        let helm = client.path("helm");
        std::fs::write(&helm, cluster_terminal::HELM_WITH_THE_DECKS_RELEASE)
            .expect("write the stand-in helm");
        std::fs::set_permissions(&helm, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the stand-in helm");
        let mut env = client.env();
        for (key, value) in &mut env {
            if key == "PATH" {
                *value = format!("{here}:{value}");
            }
        }
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));

        let tui = cluster_terminal::Terminal::sized(
            &["connect", CLUSTER_DECK],
            &env,
            client.dir.path(),
            size,
        );
        Self {
            tui,
            client,
            _deck: deck,
            _link: link,
            _mounts: mounts,
        }
    }

    fn capture(&self, scenario: &str, ready: impl Fn(&str) -> bool) {
        let page = self.tui.read_when(Duration::from_secs(60), |screen| {
            let grid = screen.contents();
            (ready(&grid) && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note))).then(
                || {
                    render_page(
                        screen,
                        &format!("{scenario} (TUI)"),
                        &RenderOptions::default(),
                    )
                },
            )
        });
        let page =
            page.unwrap_or_else(|| panic!("{scenario} never showed:\n{}", self.tui.screen()));
        self.client.write(scenario, page);
    }
}

/// The screen's words with an overlay's borders and line breaks taken out.
#[cfg(target_os = "linux")]
fn in_box(grid: &str) -> String {
    grid.replace('│', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Open the deck in a cluster and press `key`.
#[cfg(target_os = "linux")]
fn cluster_deck_pressed(key: &str, extra: &[(&str, &str)]) -> ConnectedClusterDeck {
    let connected = ConnectedClusterDeck::open_with(extra, (ROWS, COLS));
    connected
        .tui
        .wait("Running cargo test checkout", Duration::from_secs(60));
    connected.tui.send(key);
    connected
}

/// Scenario: Open a deck in a cluster and press `?`. Capture the help, which
/// lists the keys for Remove deck and Upgrade.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_actions() {
    html_dir();
    cluster_deck_pressed("?", &[])
        .capture("cluster-deck-actions", |grid| grid.contains("Remove deck"));
}

/// Scenario: Open a deck in a cluster with one agent and press `D`. Capture
/// the question, which counts the agent and says what is not deleted.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_remove() {
    html_dir();
    cluster_deck_pressed("D", &[]).capture("cluster-deck-remove", |grid| {
        let text = in_box(grid);
        text.contains("team-deck and its agent.") && text.contains("Not deleted:")
    });
}

/// Scenario: Open a deck in a cluster in a terminal of a few lines and press
/// `D`. Capture the overlay saying to make the window bigger.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_remove_short() {
    html_dir();
    let connected = ConnectedClusterDeck::open_with(&[], (10, 100));
    connected
        .tui
        .wait("Running cargo test checkout", Duration::from_secs(60));
    connected.tui.send("D");
    connected.capture("cluster-deck-remove-short", |grid| {
        in_box(grid).contains(dot_agent_deck::cluster_setup::manage::TOO_SMALL)
    });
}

/// Scenario: Open a deck in a cluster, press `D` and Enter. Capture each step
/// done and what is left for a Substrate owner.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_removed() {
    html_dir();
    let connected = cluster_deck_pressed("D", &[]);
    connected
        .tui
        .wait("team-deck and its agent.", Duration::from_secs(60));
    connected.tui.send("\r");
    connected
        .tui
        .wait("Enter leaves this TUI", Duration::from_secs(60));
    // Back up from the owner's commands at its end to the steps.
    connected.tui.send("\x1b[5~\x1b[5~");
    connected.capture("cluster-deck-removed", |grid| {
        in_box(grid).contains("deleted its agents and templates (2 in all)")
            && grid.contains("✓ Delete its keys and this entry")
            && grid.contains("Enter leaves this TUI")
    });
}

/// Scenario: In an agent's pane, open a deck in a cluster, press `D` and
/// Enter. Capture the refusal, which leaves it to the person.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_refused_agent_pane() {
    html_dir();
    let connected = cluster_deck_pressed("D", &[("DOT_AGENT_DECK_PANE_ID", "7")]);
    connected
        .tui
        .wait("team-deck and its agent.", Duration::from_secs(60));
    connected.tui.send("\r");
    connected.capture("cluster-deck-refused-agent-pane", |grid| {
        in_box(grid).contains("Refused: this request came from an agent in a deck pane")
    });
}

/// Scenario: Open a deck in a cluster and press `u`. Capture the warning
/// about a deck another tool manages, and what Upgrade runs.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_upgrade() {
    html_dir();
    cluster_deck_pressed("u", &[]).capture("cluster-deck-upgrade", |grid| {
        grid.contains("Upgrade team-deck") && grid.contains("GitOps")
    });
}

/// Scenario: With two decks in clusters on this computer's list, open one and
/// press `U`. Capture the one warning naming both.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_upgrade_all() {
    use dot_agent_deck::cluster_link::registry::{ClusterDeckEntry, ClusterDecksFile};
    html_dir();
    let connected = ConnectedClusterDeck::open();
    connected
        .tui
        .wait("Running cargo test checkout", Duration::from_secs(60));
    let list = connected.client.path("cluster-decks.toml");
    let mut file = ClusterDecksFile::load(&list).expect("the deck list");
    file.decks.push(ClusterDeckEntry {
        name: "review".into(),
        id: "r3v4wdkq".into(),
        kubeconfig: None,
        context: "prod".into(),
        namespace: "team-b".into(),
    });
    std::fs::write(&list, toml::to_string_pretty(&file).expect("it encodes"))
        .expect("write the deck list");
    connected.tui.send("U");
    connected.capture("cluster-deck-upgrade-all", |grid| {
        in_box(grid).contains("team-deck, review")
    });
}

/// Open a deck in a cluster's Change install settings and press `c`.
#[cfg(target_os = "linux")]
fn cluster_deck_credentials() -> ConnectedClusterDeck {
    let connected = cluster_deck_pressed(",", &[]);
    let limit = Duration::from_secs(60);
    connected.tui.wait("sleep_after", limit);
    connected.tui.send("\r");
    connected.tui.wait("Change install settings", limit);
    connected.tui.send("c");
    connected.tui.wait("Credentials of team-deck", limit);
    connected
}

/// Scenario: Open a deck in a cluster, press `,`, Enter on a setting its
/// installation fixed, and `c`. Capture the deck's credentials list.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_credentials() {
    html_dir();
    cluster_deck_credentials().capture("cluster-deck-credentials", |grid| {
        grid.contains("agent-secrets/anthropic/api-key")
    });
}

/// Scenario: As `cluster-deck-credentials`, then press `a`. Capture the
/// warning and the whole new list, before anything changes.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_credentials_confirm() {
    html_dir();
    let connected = cluster_deck_credentials();
    connected.tui.send("a");
    connected.capture("cluster-deck-credentials-confirm", |grid| {
        in_box(grid).contains("git:github.com from agent-secrets/github")
    });
}

/// Scenario: Start the deck of a deck in a cluster whose volume says it is
/// being removed, and press `,`. Capture the settings under Being removed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_being_removed() {
    html_dir();
    let state = common::race_safe_tempdir();
    std::fs::write(
        state
            .path()
            .join(dot_agent_deck::substrate::removal::MARKER_FILE),
        "{\"removing\":true}\n",
    )
    .expect("write the deck's note");
    let deck = open_substrate_form_with(|builder| {
        builder.with_env("DOT_AGENT_DECK_STATE_DIR", state.path().to_str().unwrap())
    });
    capture_substrate(&deck, "cluster-deck-being-removed", |grid| {
        grid.contains(dot_agent_deck::substrate::removal::BEING_REMOVED_STATE)
    });
}

/// Scenario: With an agent at work on a deck in a cluster, run
/// `dot-agent-deck connect team-deck`. Capture the TUI on that deck, its
/// agent's card wearing the Substrate badge beside its pane.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_open() {
    html_dir();
    let connected = ConnectedClusterDeck::open();
    connected.capture("cluster-deck-open", |grid| {
        grid.contains("Running cargo test checkout")
            && grid.contains("Substrate")
            && !grid.contains("port-forward")
    });
}

/// Scenario: As `cluster-deck-open`, then the `kubectl port-forward` under the
/// TUI fails, and so does each new one. Capture the TUI saying so below its
/// button bar, with what kubectl said and that it is being started again.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_cluster_deck_forward_lost() {
    html_dir();
    let connected = ConnectedClusterDeck::open();
    connected
        .tui
        .wait("Running cargo test checkout", Duration::from_secs(60));
    std::fs::write(connected.client.path("lost"), b"").expect("end the forward");
    connected.capture("cluster-deck-forward-lost", |grid| {
        let flat = grid.split_whitespace().collect::<Vec<_>>().join(" ");
        flat.contains("The connection to team-deck through kubectl port-forward ended")
            && flat.contains("kubectl said: error: lost connection to pod")
            && flat.contains("DOT Deck is starting it again.")
    });
}

/// Scenario: Launch the deck and press `?` on the dashboard. Capture the help,
/// whose Dashboard keys name `,` for the Substrate connection form.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_entry() {
    html_dir();
    let deck = launch();
    deck.wait_for_string("No active agents");
    deck.send_keys(b"?");
    capture(&deck, "substrate-entry", |grid| {
        grid.lines()
            .any(|line| line.contains("Substrate connection") && line.contains(','))
    });
}

/// Scenario: Launch the deck of a deck in a cluster and press `,`. Capture the
/// Substrate connection form showing what the installation fixed, and whether
/// each setting is set, a default or unset and required.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_settings() {
    html_dir();
    let deck = open_substrate_form();
    capture_substrate(&deck, "substrate-settings", |grid| {
        grid.contains("set at install")
            && grid.contains("› control_api")
            && grid.contains("agent_image")
    });
}

/// Scenario: Launch the deck, press `,`, select
/// image and press Enter. Capture the form mid-edit with an image reference
/// typed and the Save and Cancel buttons showing.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_edit() {
    html_dir();
    let deck = open_substrate_form();
    substrate_select(&deck, "image");
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(SUBSTRATE_IMAGE.as_bytes());
    capture_substrate(&deck, "substrate-edit", |grid| {
        grid.contains(SUBSTRATE_IMAGE_TAIL) && grid.contains("[Save Enter]")
    });
}

/// Scenario: Launch the deck with its daemon holding settings changes back,
/// press `,`, select image, type an image pinned
/// by digest and press Enter. Capture the form after Save was sent and before
/// the daemon answered: the edit is saving, and the hint says it cannot be
/// cancelled.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_saving() {
    html_dir();
    let scratch = common::harness_tempdir().expect("the scene's scratch dir");
    let barrier = scratch.path().join("hold-substrate-saves");
    let deck = open_substrate_form_with(|builder| {
        builder.with_env(
            dot_agent_deck::substrate::test_hooks::SET_BARRIER_ENV,
            barrier.to_str().expect("a UTF-8 scratch path"),
        )
    });
    // From here the daemon holds every save until the file goes.
    std::fs::write(&barrier, b"").expect("hold the daemon's next save");
    substrate_select(&deck, "image");
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(SUBSTRATE_IMAGE.as_bytes());
    deck.send_keys(b"\r");
    capture_substrate(&deck, "substrate-saving", |grid| {
        grid.contains(SUBSTRATE_IMAGE_TAIL)
            && grid.contains("  Saving…")
            && grid.contains("so it cannot be cancelled")
    });
    std::fs::remove_file(&barrier).expect("let the daemon answer");
    deck.wait_for_string("Saved image.");
}

/// Scenario: Launch the deck with its daemon dropping the answer to a
/// settings change it has written, press `,`,
/// select image, type an image pinned by digest and press Enter. Capture the
/// form after the lost reply: the edit is closed, the message says image was
/// not confirmed and may or may not have been saved, and the image row shows
/// the value read back from the daemon.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_unconfirmed() {
    html_dir();
    let scratch = common::harness_tempdir().expect("the scene's scratch dir");
    let lost = scratch.path().join("drop-substrate-answers");
    let deck = open_substrate_form_with(|builder| {
        builder.with_env(
            dot_agent_deck::substrate::test_hooks::SET_UNANSWERED_ENV,
            lost.to_str().expect("a UTF-8 scratch path"),
        )
    });
    // From here the daemon writes each save and answers none.
    std::fs::write(&lost, b"").expect("drop the daemon's next answer");
    substrate_select(&deck, "image");
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(SUBSTRATE_IMAGE.as_bytes());
    deck.send_keys(b"\r");
    capture_substrate(&deck, "substrate-unconfirmed", |grid| {
        grid.contains("image was not confirmed")
            && grid.contains(SUBSTRATE_IMAGE_HEAD)
            && !grid.contains("Saving…")
            && !grid.contains("Enter save")
    });
}

/// Scenario: Launch the deck with its daemon refusing the capability
/// exchange of new connections, press `,`,
/// select image, type an image pinned by digest and press Enter. Capture the
/// form after the save could not be sent: the message says image was not
/// saved because it was not sent to the deck, and the edit stays open with
/// the typed value, to save again.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_not_sent() {
    html_dir();
    let scratch = common::harness_tempdir().expect("the scene's scratch dir");
    let refused = scratch.path().join("refuse-follow-on-hello");
    let deck = open_substrate_form_with(|builder| {
        builder.with_env(
            dot_agent_deck::substrate::test_hooks::HELLO_REFUSED_ENV,
            refused.to_str().expect("a UTF-8 scratch path"),
        )
    });
    substrate_select(&deck, "image");
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(SUBSTRATE_IMAGE.as_bytes());
    // From here the daemon refuses the save's connection before it is sent.
    std::fs::write(&refused, b"").expect("refuse the next connection");
    deck.send_keys(b"\r");
    capture_substrate(&deck, "substrate-not-sent", |grid| {
        grid.contains("image was not saved:")
            && grid.contains(SUBSTRATE_IMAGE_TAIL)
            && grid.contains("Enter save")
            && !grid.contains("Saving…")
    });
    std::fs::remove_file(&refused).expect("accept connections again");
}

/// Scenario: Launch the deck with its daemon dropping the answer to a
/// settings change it has written and then to the reading of the settings,
/// press `,`, select image, type an image
/// pinned by digest and press Enter. Capture the form after both: the
/// message says image was not confirmed and may or may not have been saved,
/// and below it that the settings could not be read.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_unconfirmed_unreadable() {
    html_dir();
    let scratch = common::harness_tempdir().expect("the scene's scratch dir");
    let lost = scratch.path().join("drop-substrate-answers");
    let unreadable = scratch.path().join("drop-substrate-readings");
    let deck = open_substrate_form_with(|builder| {
        builder
            .with_env(
                dot_agent_deck::substrate::test_hooks::SET_UNANSWERED_ENV,
                lost.to_str().expect("a UTF-8 scratch path"),
            )
            .with_env(
                dot_agent_deck::substrate::test_hooks::GET_UNANSWERED_ENV,
                unreadable.to_str().expect("a UTF-8 scratch path"),
            )
    });
    // From here the daemon writes each save and answers none, and answers
    // no reading of the settings either.
    std::fs::write(&lost, b"").expect("drop the daemon's next answer");
    std::fs::write(&unreadable, b"").expect("drop the daemon's next reading");
    substrate_select(&deck, "image");
    deck.send_keys(b"\r");
    deck.wait_for_string("Enter save");
    deck.send_keys(SUBSTRATE_IMAGE.as_bytes());
    deck.send_keys(b"\r");
    capture_substrate(&deck, "substrate-unconfirmed-unreadable", |grid| {
        grid.contains("image was not confirmed")
            && grid.contains("The settings could not be read")
            && !grid.contains("Saving…")
    });
}

/// Launch the deck with its daemon answering the connection check with
/// `report` from `tests/fixtures/substrate-check-reports.json`, set a
/// project image, and press `t`.
fn substrate_checked_against(report: &str) -> (TuiDeck, tempfile::TempDir) {
    let (deck, scratch) = substrate_report_form(report);
    deck.send_keys(b"t");
    (deck, scratch)
}

/// The form of a deck whose check answers `report`, with a project image set
/// and selected; nothing checked yet.
fn substrate_report_form(report: &str) -> (TuiDeck, tempfile::TempDir) {
    let reports: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/substrate-check-reports.json"))
            .expect("the check report fixture is JSON");
    let scratch = common::harness_tempdir().expect("the scene's scratch dir");
    let file = scratch.path().join("substrate-report.json");
    std::fs::write(&file, reports[report].to_string()).expect("write the check report");
    let deck = open_substrate_form_with(|builder| {
        builder.with_env(
            dot_agent_deck::substrate::test_hooks::REPORT_ENV,
            file.to_str().expect("a UTF-8 scratch path"),
        )
    });
    substrate_select(&deck, "image");
    substrate_set_selected(&deck, "image", SUBSTRATE_IMAGE);
    (deck, scratch)
}

/// Scenario: Launch the deck, press `,`, set an image pinned by digest, and press `t` against a fixture cluster
/// that accepts the deck. Capture the check scrolled to its end: the router
/// accepted the identity (which proves the identity and the route, not that
/// an actor is reachable), the router identity's reach is a note, and the
/// verdict says the deck can reach Substrate.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_check_pass() {
    html_dir();
    let (deck, _scratch) = substrate_checked_against("router-pass");
    capture_substrate(&deck, "substrate-check-pass", |grid| {
        grid.contains(SUBSTRATE_IMAGE_HEAD)
            && grid
                .contains("[ok  ] Router: The router at atenet-router.ate-system.svc:8444 accepted")
            && grid.contains("[note] Router identity's reach:")
            && grid.contains(dot_agent_deck::substrate::VERDICT_OK)
    });
}

/// Scenario: Launch the deck, press `,`, set an
/// image pinned by digest, and press `t` against a fixture cluster whose
/// router answers 502. Capture the check scrolled to its end: every piece
/// before the router passed, the router fails with the status it answered and
/// a remedy, and the verdict says the deck cannot use Substrate yet.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_check_router_fail() {
    html_dir();
    let (deck, _scratch) = substrate_checked_against("router-fail");
    capture_substrate(&deck, "substrate-check-router-fail", |grid| {
        // The form shows the end of the check, so the settings' first rows,
        // the image among them, are above what fits.
        grid.contains("[ok  ] Settings:")
            && grid.contains(
                "[FAIL] Router: The router at atenet-router.ate-system.svc:8444 did not confirm",
            )
            && grid.contains("[ok  ] Router identity:")
            && grid.contains("The deck cannot use Substrate yet")
    });
}

/// What the Substrate scenes' agent runs, on the deck's direct test host (the
/// same agent host an actor runs, without a cluster): a stand-in that prints
/// a line of work for each line typed to it and reports itself working.
const SUBSTRATE_STAND_IN: &str = "stty -echo\n\
                                  printf 'Ready for a task.\\n'\n\
                                  while IFS= read -r line; do\n\
                                  printf '> %s\\nReading tests/checkout_test.rs\\nRunning cargo test checkout\\n' \"$line\"\n\
                                  \"$DOT_AGENT_DECK_EXE\" agent-event --type running\n\
                                  done\n";

/// The New agent form of a deck whose agents run in Substrate, through the
/// direct test host, with the stand-in typed as its command; nothing started
/// yet.
fn substrate_form() -> TuiDeck {
    substrate_form_with(|builder| builder)
}

/// [`substrate_form`], with `customize` applied to the builder.
fn substrate_form_with(customize: impl FnOnce(TuiDeckBuilder) -> TuiDeckBuilder) -> TuiDeck {
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        customize(builder)
            .with_launch_subdir(DOCS_PROJECT_DIR)
            .with_env(DIRECT_ENV, "1")
            .with_env("PATH", directory::path(None))
    });
    deck.wait_for_string("No active agents");
    let project = deck.workdir().join(DOCS_PROJECT_DIR);
    std::fs::write(project.join("agent.sh"), SUBSTRATE_STAND_IN).expect("write the stand-in");
    directory::serve_as(&project, REPOSITORY);
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Image, Name, Command.
    deck.send_keys(format!("{REPOSITORY}\t\t\t\t\t\t\t\t\x15").as_bytes());
    deck.send_keys(b"sh agent.sh");
    deck
}

/// Scenario: Launch the deck, press `,`, set an image and press `t` against a
/// fixture cluster that lets the deck's own account request certificates.
/// Capture the check passing with that warning and whom to ask.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_check_certificates() {
    html_dir();
    let (deck, _scratch) = substrate_checked_against("certificates-allowed");
    capture_substrate(&deck, "substrate-check-certificates", |grid| {
        grid.contains("[warn] Certificate requests: this deck's account may request certificates")
            && grid.contains(dot_agent_deck::substrate::VERDICT_OK)
    });
}

/// Scenario: Press Ctrl+N on a deck in a cluster, type a repository, a memory
/// of 16Gi and a command. Capture New agent with the repository, that one
/// agent starts, where each size comes from and what Review does.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_new_agent() {
    html_dir();
    let deck = launch_with(|builder| builder.with_env(DIRECT_ENV, "1"));
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Image, Name, Command.
    deck.send_keys(b"https://github.com/acme/widgets\t\t\t\t\t16Gi\t\t\tclaude");
    capture(&deck, "substrate-new-agent", |grid| {
        grid.contains("16Gi, set here") && grid.contains("Command:      claude")
    });
}

/// The team the repository scenes review: made-up roles of two agents.
fn repository_team(coder: &str, prompt: &str) -> String {
    format!(
        r#"[[orchestrations]]
name = "checkout"

[[orchestrations.roles]]
name = "lead"
start = true
command = "claude"
description = "Plans the work and hands it out."
prompt_template = "{prompt}"

[[orchestrations.roles]]
name = "coder"
command = "{coder}"
description = "Writes the code."
image = "registry.example.com/acme/tools@sha256:{digest}"
"#,
        digest = "1a2b3c4d5e6f7a8b".repeat(4)
    )
}

/// A deck in a cluster and a repository with [`repository_team`] in it. Its
/// agents are stand-ins, so that no real one is started.
struct RepositoryScene {
    deck: TuiDeck,
    project: tempfile::TempDir,
    _bin: tempfile::TempDir,
}

impl RepositoryScene {
    fn new() -> Self {
        let bin = common::harness_tempdir().unwrap();
        for agent in ["claude", "codex"] {
            repository::executable(
                &bin.path().join(agent),
                "#!/bin/sh\nprintf 'Reading the task.\\n'\nexec cat\n",
            );
        }
        let project = common::harness_tempdir().unwrap();
        let deck = launch_with(|builder| {
            builder
                .with_env(DIRECT_ENV, "1")
                .with_env("PATH", directory::path(Some(bin.path())))
                .with_env(
                    dot_agent_deck::agent_link::direct::CREDENTIALS_ENV,
                    SUBSTRATE_CREDENTIALS,
                )
        });
        deck.wait_for_string("No active agents");
        let scene = Self {
            deck,
            project,
            _bin: bin,
        };
        scene.holds("codex", "Plan the checkout retry.");
        scene
    }

    /// The repository's team now runs `coder` and tells its lead `prompt`.
    fn holds(&self, coder: &str, prompt: &str) {
        let file = self.project.path().join(".dot-agent-deck.toml");
        std::fs::write(file, repository_team(coder, prompt)).unwrap();
        directory::serve_as(self.project.path(), REPOSITORY);
    }

    /// Have a person approve the team as it is, starting nothing.
    fn approved(&self) {
        directory::approve(self.deck.attach_socket_path(), REPOSITORY, "checkout");
    }

    fn review(&self) {
        directory::review::review_team(&self.deck, REPOSITORY, "Fix the failing checkout.");
    }

    /// Review the approved team, whose lead's prompt changed since.
    fn review_news(&self) {
        self.approved();
        self.holds("codex", "Plan the checkout retry, then review it.");
        self.review();
    }

    /// Have an agent on the deck ask to start the team, which waits.
    fn asked_by_an_agent(&self) {
        let own = common::harness_tempdir().unwrap();
        std::fs::write(own.path().join("readme.txt"), "The agent's own.\n").unwrap();
        let url = "https://github.com/acme/planner";
        directory::serve_as(own.path(), url);
        let socket = self.deck.attach_socket_path();
        directory::ask_as_an_agent(socket, url, REPOSITORY, "checkout");
        self.deck.wait_for_string("1 approval waiting");
    }
}

/// Scenario: On a deck in a cluster, open New agent, choose a team of the
/// repository's and give its orchestrator a task. Capture the form.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_team_form() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.deck.send_keys(b"\x0e");
    scene.deck.wait_for_string("Repository:");
    directory::review::type_team(&scene.deck, REPOSITORY, "", "Fix the failing checkout.");
    capture(&scene.deck, "repository-team-form", |grid| {
        grid.contains("a team from the repository") && grid.contains("Fix the failing checkout.")
    });
}

/// Scenario: Start that team, whose coder has an image of its own. Capture its
/// tab, where the coder's card names the image.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_role_image() {
    html_dir();
    let scene = RepositoryScene::new();
    // The scene's Codex answers nothing about its hooks, so it does not start.
    scene.holds("claude", "Plan the checkout retry.");
    scene.review();
    directory::review::start(&scene.deck);
    capture(&scene.deck, "substrate-role-image", |grid| {
        grid.contains("Image: tools@sha256:") && grid.contains("Reading the task.")
    });
}

/// Scenario: In that form, choose a dispatcher. Capture the form.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_dispatcher_form() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.deck.send_keys(b"\x0e");
    scene.deck.wait_for_string("Repository:");
    scene
        .deck
        .send_keys(format!("{REPOSITORY}\t\t\t\x1b[D").as_bytes());
    capture(&scene.deck, "repository-dispatcher-form", |grid| {
        grid.contains("a dispatcher, which starts work you ask it to")
    });
}

/// Scenario: Press Review with the deck's git held. Capture the reading, with
/// how long it has taken and Cancel.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_reading() {
    html_dir();
    let scene = RepositoryScene::new();
    directory::hold(true);
    scene.deck.send_keys(b"\x0e");
    scene.deck.wait_for_string("Repository:");
    directory::review::type_team(&scene.deck, REPOSITORY, "", "Fix the failing checkout.");
    scene.deck.send_keys(b"\r");
    capture(&scene.deck, "repository-reading", |grid| {
        grid.contains("Reading https://github.com/acme/widgets") && grid.contains(" 3s")
    });
    directory::hold(false);
}

/// Scenario: Press Review for a branch the repository does not have. Capture
/// the form with why it could not be read.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_refused() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.deck.send_keys(b"\x0e");
    scene.deck.wait_for_string("Repository:");
    scene
        .deck
        .send_keys(format!("{REPOSITORY}\tnext\t\t\t\t\t\t\t\x15claude\r").as_bytes());
    capture(&scene.deck, "repository-refused", |grid| {
        grid.contains("next")
            && grid.contains("Command:")
            && grid.to_lowercase().contains("branch")
            && !grid.contains("Review shows what would run")
            && !grid.contains("Reading https")
    });
}

/// Scenario: Review a team no one approved. Capture what would run.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_review_new() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.review();
    capture(&scene.deck, "repository-review-new", |grid| {
        grid.contains("Review what starts") && grid.contains("New:")
    });
}

/// Scenario: Press `b` in the review of a team. Capture Advanced, with how
/// this start names its branches.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_branches() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.review();
    directory::review::read_to_the_end(&scene.deck);
    scene.deck.send_keys(b"b");
    capture(&scene.deck, "repository-branches", |grid| {
        grid.contains("Worker branches") && grid.contains("deck/{orchestration}/{run}/base")
    });
}

/// Scenario: Start a team from its review and press Ctrl+w in its tab.
/// Capture the question, with the branches the team leaves in the repository
/// and the command that deletes them.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_close_team() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.review();
    directory::review::start(&scene.deck);
    scene.deck.wait_for_string("Reading the task.");
    scene.deck.send_keys(b"\x04");
    scene
        .deck
        .wait_until_grid("the tab has the keyboard", |grid| {
            substrate_mode(grid, "COMMAND")
        });
    scene.deck.send_keys(b"\x17");
    capture(&scene.deck, "substrate-close-team", |grid| {
        grid.contains("The team's branches may still be in") && grid.contains("/coder")
    });
}

/// Scenario: An agent dispatches another, whose command a person approved
/// before, from a repository. Select it and ask to close it. Capture the
/// question, with the branch its work is on and the command that deletes it.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_close_dispatched() {
    html_dir();
    let scene = RepositoryScene::new();
    let socket = scene.deck.attach_socket_path();
    directory::dispatch_as_an_agent(socket, REPOSITORY, "checkout-retry");
    scene.deck.wait_for_string("checkout-retry");
    scene.deck.wait_for_string("2 agent(s)");
    scene.deck.send_keys(b"2\x04");
    scene
        .deck
        .wait_until_grid("the dashboard has the keyboard", |grid| {
            substrate_mode(grid, "COMMAND") && grid.contains("\u{25b8} 2")
        });
    scene.deck.send_keys(b"\x17");
    capture(&scene.deck, "substrate-close-dispatched", |grid| {
        grid.contains("The branch deck/checkout-retry/") && grid.contains("refs/heads/")
    });
}

/// Scenario: Review an approved team whose lead's prompt changed since.
/// Capture the notice of it, with Revoke trust beside Start.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_review_news() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.review_news();
    capture(&scene.deck, "repository-review-news", |grid| {
        grid.contains("Review what starts") && grid.contains("prompt") && grid.contains("Revoke")
    });
}

/// Scenario: Press `r` in the review of an approved team. Capture what the
/// revoke says and the team as new.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_revoked() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.review_news();
    directory::review::read_to_the_end(&scene.deck);
    scene.deck.send_keys(b"r");
    capture(&scene.deck, "repository-revoked", |grid| {
        grid.contains("was revoked")
    });
}

/// Scenario: Review an approved team whose coder's command changed since.
/// Capture what changed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_review_changed() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.approved();
    scene.holds("claude --model sonnet", "Plan the checkout retry.");
    scene.review();
    capture(&scene.deck, "repository-review-changed", |grid| {
        grid.contains("Review what starts") && grid.contains("Changed since")
    });
}

/// Scenario: An agent on the deck asks to start a team no one approved.
/// Capture the dashboard counting it.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_waiting() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.asked_by_an_agent();
    capture(&scene.deck, "repository-waiting", |grid| {
        grid.contains("1 approval waiting")
    });
}

/// Scenario: Open the start an agent asked for with `p`. Capture its review,
/// with Approve and Deny.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_repository_review_waiting() {
    html_dir();
    let scene = RepositoryScene::new();
    scene.asked_by_an_agent();
    scene.deck.send_keys(b"p");
    capture(&scene.deck, "repository-review-waiting", |grid| {
        grid.contains("Approval waiting") && grid.contains("Role ")
    });
}

/// Scenario: Launch the deck and press `A`. Capture Add a deck's first step:
/// where the new deck runs, the agent that installs it, and Set it up by hand.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_where() {
    html_dir();
    let deck = launch();
    deck.wait_for_string("No active agents");
    deck.send_keys(b"A");
    capture(&deck, "add-deck-where", |grid| {
        grid.contains("Where should the new deck run?")
            && grid.contains("set it up by hand")
            && !grid.contains("asking the deck")
    });
}

/// The stand-in `kubectl` of the Add a deck scenes: made-up contexts and one
/// deck, so no real kubeconfig reaches an image.
const ADD_DECK_KUBECTL: &str = r#"#!/bin/bash
case " $* " in
  *" version "*) echo '{"clientVersion":{"gitVersion":"v1.36.0"}}' ;;
  *" config get-contexts "*) printf 'kind-dot\nprod-eu\n' ;;
  *" config current-context "*) echo kind-dot ;;
  *" get statefulsets "*) printf 'team-b\treview\tp3n5r7ta\t1\n' ;;
  *) echo "not in this scene" >&2; exit 3 ;;
esac
"#;

/// Scenario: Launch the deck with a stand-in kubectl and helm, press `A`, then
/// `m`, and type `team-deck` as the deck's name. Capture Set it up by hand with
/// both tools found, the context chosen and a deck already in the cluster.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_settings() {
    html_dir();
    let (_tools, deck) = add_deck_by_hand();
    deck.send_keys(b"\x1b[B\x1b[B\x1b[B\rteam-deck\r");
    capture(&deck, "add-deck-settings", |grid| {
        grid.contains("helm v3.16.2+g13654a5 found")
            && grid.contains("review")
            && grid.lines().any(|line| {
                line.contains("Deck name")
                    && line.contains(" team-deck")
                    && !line.contains("such as")
            })
    });
}

/// Set it up by hand, open against a stand-in kubectl and helm.
fn add_deck_by_hand() -> (tempfile::TempDir, TuiDeck) {
    let scratch = common::harness_tempdir().expect("stand-in tools");
    let bin = scratch.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, body) in [
        ("kubectl", ADD_DECK_KUBECTL),
        ("helm", "#!/bin/bash\necho v3.16.2+g13654a5\n"),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let deck = launch_with(|builder| {
        builder
            .with_env(
                "DOT_AGENT_DECK_KUBECTL",
                bin.join("kubectl").to_str().unwrap(),
            )
            .with_env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"A");
    deck.wait_for_string("Where should the new deck run?");
    deck.send_keys(b"m");
    deck.wait_for_string("◀ kind-dot ▶");
    (scratch, deck)
}

/// Scenario: In Set it up by hand, open Advanced, add a credential, name what
/// it is for with `p`, and type its Secret. Capture the row as it is typed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_custom_credential() {
    html_dir();
    let (_tools, deck) = add_deck_by_hand();
    let to_the_last_row = "\x1b[B".repeat(20);
    deck.send_keys(format!("{to_the_last_row}\r").as_bytes());
    deck.wait_for_string("+ add a credential");
    deck.send_keys(format!("{to_the_last_row}\r").as_bytes());
    deck.wait_for_string("anthropic");
    // Leave its Secret, then name what the credential is for, then its Secret.
    deck.send_keys(b"\r");
    deck.send_keys(b"p\x15custom:models.example.com\r");
    deck.wait_for_string("custom:models.example.com");
    deck.send_keys(b"\ragent-secrets/models/key,env=MODELS_KEY");
    capture(&deck, "add-deck-custom-credential", |grid| {
        grid.contains("custom:models.example.com")
            && grid.contains("agent-secrets/models/key,env=MODELS_KEY")
    });
}

/// Scenario: Launch the deck with a stand-in kubectl and a helm too old to
/// install with, press `A`, then `m`, type `team-deck` with 2 CPU and 8Gi, and
/// press `i`. Capture what Prepare and show the command writes, and where,
/// before it writes anything.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_confirm() {
    html_dir();
    let scratch = common::harness_tempdir().expect("stand-in tools");
    let bin = scratch.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, body) in [
        ("kubectl", ADD_DECK_KUBECTL),
        ("helm", "#!/bin/bash\necho v3.10.0+g0123456\n"),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let deck = launch_with(|builder| {
        builder
            .with_env(
                "DOT_AGENT_DECK_KUBECTL",
                bin.join("kubectl").to_str().unwrap(),
            )
            .with_env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            // The values file's path is drawn: a made-up home, never this
            // run's temp root. Nothing is written in this scene.
            .with_env(
                "DOT_AGENT_DECK_REMOTES",
                "/home/dev/.config/dot-agent-deck/remotes.toml",
            )
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"A");
    deck.wait_for_string("Where should the new deck run?");
    deck.send_keys(b"m");
    deck.wait_for_string("◀ kind-dot ▶");
    deck.send_keys(b"\x1b[B\x1b[B\x1b[B\rteam-deck\r\x1b[B\r2\r\x1b[B\r8Gi\r");
    deck.wait_for_string("Prepare and show the command");
    deck.send_keys(b"i");
    capture(&deck, "add-deck-confirm", |grid| {
        grid.contains("Before it shows the command, this writes:")
            && grid.contains("Write them and show the command")
            && grid.contains("team-deck")
    });
}

/// The stand-in `kubectl` of the install scenes, over the pretend cluster's:
/// it keeps what prepare creates for the scene to serve, answers the client's
/// half of the link, and forwards to the scene's deck once `linked` names its
/// port.
#[cfg(target_os = "linux")]
const INSTALL_KUBECTL: &str = r#"#!/bin/bash
here="$(dirname "$0")"
dir="$here/../cluster"
case " $* " in
  *" create --filename=- "*) cat > "$dir/request.part"; mv "$dir/request.part" "$dir/request"; exit 0 ;;
  *" get secret "*"-link-client "*) cat "$dir/client.json"; exit 0 ;;
  *" port-forward "*)
    while [ ! -s "$dir/linked" ]; do sleep 0.1; done
    echo "Forwarding from 127.0.0.1:$(cat "$dir/linked") -> 7432"; exec sleep 300 ;;
esac
exec "$here/kubectl" "$@"
"#;

/// The stand-in `helm` of the install scenes: installed once the scene has
/// put the deck in the pretend cluster.
#[cfg(target_os = "linux")]
const INSTALL_HELM: &str = r#"#!/bin/bash
if [ "$1" = version ]; then echo "v3.16.2+g13654a5"; exit 0; fi
while [ ! -e "$(dirname "$0")/../cluster/installed" ]; do sleep 0.1; done
"#;

/// Set it up by hand on this computer, against a pretend cluster, and the
/// deck the install puts there: a cluster deck without a cluster, with no
/// agents, whose connection check passes.
#[cfg(target_os = "linux")]
struct InstallScene {
    tui: TuiDeck,
    reads: cluster_reads::Reads,
    link: tokio::runtime::Runtime,
    installed: TuiDeck,
    port: Option<u16>,
    _scratch: tempfile::TempDir,
}

#[cfg(target_os = "linux")]
impl InstallScene {
    /// The settings screen with `team-deck`, 2 CPU and 8Gi typed.
    fn typed() -> Self {
        let reports: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/substrate-check-reports.json"))
                .expect("the check report fixture is JSON");
        let scratch = common::harness_tempdir().expect("the scene's scratch dir");
        let report = scratch.path().join("report.json");
        std::fs::write(&report, reports["router-pass"].to_string()).expect("write the report");
        let installed = launch_with(|builder| {
            builder
                .with_env(DIRECT_ENV, "1")
                .with_env(
                    dot_agent_deck::agent_link::direct::CREDENTIALS_ENV,
                    SUBSTRATE_CREDENTIALS,
                )
                .with_env(
                    dot_agent_deck::substrate::test_hooks::REPORT_ENV,
                    report.to_str().expect("a UTF-8 scratch path"),
                )
        });
        installed.wait_for_string("No active agents");

        let reads = cluster_reads::Reads::new();
        reads.set(
            "version",
            r#"{"clientVersion":{"gitVersion":"v1.36.0"},"serverVersion":{"gitVersion":"v1.36.1"}}"#,
        );
        reads.set("contexts", "kind-dot\nprod-eu\n");
        reads.set("current", "kind-dot\n");
        reads.set("namespace", "");
        reads.set("sets", "team-b\treview\tp3n5r7ta\t1\n");
        reads.set("sets-dot-agent-deck", "");
        reads.allow_prepare();
        let bin = reads.root.join("bin");
        for (name, body) in [("kubectl-install", INSTALL_KUBECTL), ("helm", INSTALL_HELM)] {
            let path = bin.join(name);
            std::fs::write(&path, body).expect("write a stand-in tool");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod a stand-in tool");
        }
        let tui = launch_with(|builder| {
            builder
                .with_env(
                    "DOT_AGENT_DECK_KUBECTL",
                    bin.join("kubectl-install").to_str().unwrap(),
                )
                .with_env(
                    "PATH",
                    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
                )
                // Prepare says where it wrote the values file: relative, so
                // this run's temp root is never drawn.
                .with_env(
                    "DOT_AGENT_DECK_REMOTES",
                    ".config/dot-agent-deck/remotes.toml",
                )
        });
        tui.wait_for_string("No active agents");
        tui.send_keys(b"A");
        tui.wait_for_string("Where should the new deck run?");
        tui.send_keys(b"m");
        tui.wait_for_string("◀ kind-dot ▶");
        tui.wait_for_string("helm v3.16.2+g13654a5 found");
        tui.send_keys(b"\x1b[B\x1b[B\x1b[B\rteam-deck\r\x1b[B\r2\r\x1b[B\r8Gi\r");
        tui.wait_until_grid("the size is typed", |grid| grid.contains(" 8Gi"));
        Self {
            tui,
            reads,
            link: tokio::runtime::Runtime::new().expect("the listener's runtime"),
            installed,
            port: None,
            _scratch: scratch,
        }
    }

    /// Press `i` and, once prepare created the link's Secrets, put the deck
    /// in the cluster with them. Its link stays closed until
    /// [`Self::open_link`], so the install waits at its last step.
    fn install(&mut self) {
        use base64::Engine as _;
        self.tui.send_keys(b"i");
        let file = self.reads.root.join("cluster/request");
        assert!(
            common::wait_until(Duration::from_secs(60), || file.exists()),
            "prepare never created the link's Secrets:\n{}",
            self.tui.snapshot_grid()
        );
        let request: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).expect("read the request"))
                .expect("prepare sends JSON");
        let half = |n: usize| {
            request["items"][n]["stringData"]
                .as_object()
                .expect("a Secret's data")
                .clone()
        };
        let mounts = self.reads.root.join("mounts");
        std::fs::create_dir(&mounts).expect("the deck's mounts");
        for (file, text) in half(0) {
            std::fs::write(mounts.join(file), text.as_str().unwrap())
                .expect("write the deck's half");
        }
        let listener = self
            .link
            .block_on(dot_agent_deck::cluster_link::listener::LinkListener::bind(
                "127.0.0.1:0".parse().unwrap(),
                &mounts,
                self.installed.attach_socket_path().to_path_buf(),
            ))
            .expect("the deck's link listens");
        self.port = Some(listener.local_addr().expect("its port").port());
        self.link.spawn(listener.serve());
        let data: serde_json::Map<String, serde_json::Value> = half(1)
            .into_iter()
            .map(|(key, text)| {
                let text = base64::engine::general_purpose::STANDARD.encode(text.as_str().unwrap());
                (key, text.into())
            })
            .collect();
        self.reads.set(
            "client.json",
            &serde_json::json!({"apiVersion": "v1", "kind": "Secret", "data": data}).to_string(),
        );
        let id = request["items"][0]["metadata"]["labels"]["deck.devopstoolkit.ai/id"]
            .as_str()
            .expect("the deck's id");
        let set = cluster_reads::statefulset("dot-agent-deck", CLUSTER_DECK, id);
        self.reads.set_decks("sets-dot-agent-deck", &[&set]);
        self.reads.set("ids", &format!("{id}\n"));
        self.reads.set("set", &set.to_string());
        self.reads.set("pod", &cluster_reads::pod(&set).to_string());
        self.reads.set("secrets", &cluster_reads::secret_facts(id));
        self.reads.set("install", "credentials = [\n]\n");
        self.reads.set("installed", "");
    }

    /// Make Helm hold the name `team-deck`: for another release, or for the
    /// deck prepared as `unfinished`, whose install was interrupted.
    fn hold_name(&self, unfinished: Option<&str>) {
        self.reads.set("releases", r#"{"items": [{}]}"#);
        let Some(id) = unfinished else { return };
        self.reads.set("ids", &format!("{id}\n"));
        let helm = format!(
            "#!/bin/bash\ncase \"$1 $2\" in\n  'get metadata') echo '{{\"chart\":\"dot-agent-deck\",\"status\":\"pending-install\"}}' ;;\n  'get manifest') printf 'kind: StatefulSet\\nmetadata:\\n  name: dot-agent-deck-{id}\\n  labels:\\n    deck.devopstoolkit.ai/id: \"{id}\"\\n' ;;\n  *) exit 2 ;;\nesac\n"
        );
        std::fs::write(self.reads.root.join("bin/helm"), helm).expect("write the stand-in helm");
    }

    /// Let the client reach the installed deck, and wait until it is added
    /// and ready.
    fn open_link(&self) {
        let port = self.port.expect("installed first");
        self.reads.set("linked", &port.to_string());
        self.tui.wait_for_string("Open it now");
    }
}

/// Scenario: Launch the deck with a stand-in kubectl and helm, press `A`, `m`,
/// type `team-deck` with 2 CPU and 8Gi, and press `c`. Capture the check's
/// lines, all of them passing.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_check() {
    html_dir();
    let scene = InstallScene::typed();
    scene.tui.send_keys(b"c");
    capture(&scene.tui, "add-deck-check", |grid| {
        grid.contains("Permission to install") && grid.contains("Agent size")
    });
}

/// Scenario: From the same screen press `i` and let the install reach its
/// last step. Capture each step done, with what it did, and the deck being
/// added to this computer.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_installing() {
    html_dir();
    let mut scene = InstallScene::typed();
    scene.install();
    capture(&scene.tui, "add-deck-installing", |grid| {
        grid.contains("✓ Wait for the deck to start")
            && grid.contains("Add the deck on this computer")
    });
}

/// Scenario: From the same screen, with another app's Helm release already
/// named `team-deck`, press `i`. Capture the install refused before anything
/// is written, asking for another name.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_name_taken() {
    html_dir();
    let scene = InstallScene::typed();
    scene.hold_name(None);
    scene.tui.send_keys(b"i");
    capture(&scene.tui, "add-deck-name-taken", |grid| {
        in_box(grid).contains("choose another name for this deck")
    });
}

/// Scenario: From the same screen, with this deck's own earlier install
/// interrupted, press `i`. Capture the install refused, saying to wait and
/// showing the `helm uninstall` command that clears it.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_unfinished() {
    html_dir();
    let scene = InstallScene::typed();
    scene.hold_name(Some(cluster_reads::ID));
    scene.tui.send_keys(b"i");
    capture(&scene.tui, "add-deck-unfinished", |grid| {
        let said = in_box(grid);
        said.contains("may still be running") && said.contains("helm uninstall team-deck")
    });
}

/// Scenario: Let the same install finish. Capture `team-deck` added to this
/// computer and ready, with Open it now.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_ready() {
    html_dir();
    let mut scene = InstallScene::typed();
    scene.install();
    scene.open_link();
    capture(&scene.tui, "add-deck-ready", |grid| {
        grid.contains("Ready") && grid.contains("Open it now")
    });
}

/// Scenario: Once that deck is ready, press `o`, which opens it in this
/// terminal in the first one's place, with no agents. Press Ctrl+N and capture
/// New agent asking for a repository, which a deck in a cluster does and the
/// first one did not.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_add_deck_opened() {
    html_dir();
    let mut scene = InstallScene::typed();
    scene.install();
    scene.open_link();
    scene.tui.send_keys(b"o");
    scene.tui.wait_until_grid("the new deck is open", |grid| {
        grid.contains("No active agents") && !grid.contains("Open it now")
    });
    scene.tui.send_keys(b"\x0e");
    capture(&scene.tui, "add-deck-opened", |grid| {
        grid.contains("Repository:") && grid.contains("the deck's default")
    });
}

/// Scenario: Launch the deck of a deck in a cluster, press `,` and Enter on
/// `control_api`, which its installation fixed. Capture Change install
/// settings with what the install fixed, the agents' size and Ask an agent.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_change_install_settings() {
    html_dir();
    let deck = open_substrate_form();
    deck.send_keys(b"\r");
    capture(&deck, "change-install-settings", |grid| {
        grid.contains("Change install settings") && grid.contains("Ask an agent")
    });
}

/// Scenario: Start an agent in Substrate and give it a task, leave its pane
/// with Ctrl+D and press Ctrl+W. Capture the dialog saying that its sandbox
/// and everything in it will be deleted, beside Cancel and Close.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_close() {
    html_dir();
    let deck = substrate_form();
    substrate_working(&deck);
    if substrate_mode(&deck.snapshot_grid(), "TYPING") {
        deck.send_keys(b"\x04");
        deck.wait_until_grid("the dashboard has the keyboard", |grid| {
            substrate_mode(grid, "COMMAND")
        });
    }
    deck.send_keys(b"\x17");
    capture(&deck, "substrate-close", |grid| {
        grid.contains("Close selected agent?") && grid.contains("sandbox and everything in it")
    });
}

/// Start the form's agent and give it a task, so its card reads Thinking.
fn substrate_working(deck: &TuiDeck) {
    deck.send_keys(b"\r");
    directory::review::start(deck);
    deck.wait_for_string("Ready for a task.");
    deck.send_keys(b"Fix the flaky checkout test\r");
    deck.wait_for_string("Running cargo test checkout");
    // Told to the deck after the line above is printed.
    deck.wait_for_string("● Thinking");
}

/// Scenario: Start the stand-in in Substrate and type it a task.
/// Capture the deck with the agent's pane open and its card wearing the
/// Substrate badge while it works.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_pane() {
    html_dir();
    let deck = substrate_form();
    substrate_working(&deck);
    capture(&deck, "substrate-pane", |grid| {
        grid.contains("Running cargo test checkout")
            && grid.contains("Thinking")
            && grid.contains("Substrate")
            && !grid.contains("reconnecting")
            && !grid.contains("starting")
    });
}

/// Scenario: Start the stand-in in Substrate, type it a task, then
/// cut the link to its host and hold it down. Capture the card and the pane's
/// border reading `Substrate · reconnecting`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_reconnecting() {
    html_dir();
    let deck = substrate_form();
    substrate_working(&deck);
    let records = common::agent_records_on(deck.attach_socket_path());
    let pane = records
        .first()
        .and_then(|r| r.pane_id_env.clone())
        .expect("the agent's pane id");
    let pointer = deck
        .home_dir()
        .parent()
        .expect("the sandbox root")
        .join("state/sd")
        .join(format!("{pane}.current"));
    assert!(
        common::wait_for_path(&pointer, Duration::from_secs(20)),
        "the direct host's pointer: {}",
        pointer.display()
    );
    let host = PathBuf::from(
        std::fs::read_to_string(&pointer)
            .expect("read the host pointer")
            .trim(),
    );
    std::fs::write(
        host.join(dot_agent_deck::agent_host::E2E_DROP_LINK_FILE),
        "cut",
    )
    .expect("cut the link");
    capture(&deck, "substrate-reconnecting", |grid| {
        grid.contains("Substrate · reconnecting") && grid.contains("Running cargo test checkout")
    });
}

/// PRD #2662 M3: the team the `substrate-team*` scenes start from the docs
/// project's config, on a cluster deck, each role on a direct test host. Each stand-in prints one line of work and reports itself working.
/// The desktop fixture's `substrate-team` state shows the same roles
/// (`substrateTeamAgents` in `desktop/src/data/fixture.ts`); change the
/// two together.
const SUBSTRATE_TEAM_CONFIG: &str = r#"[[orchestrations]]
name = "checkout-team"

[[orchestrations.roles]]
name = "orchestrator"
start = true
command = "sh -c 'printf \"Planning the checkout retry\\n\"; exec sleep 600'"

[[orchestrations.roles]]
name = "coder"
command = "sh -c 'printf \"Implementing the checkout retry\\n\"; exec sleep 600'"

[[orchestrations.roles]]
name = "reviewer"
command = "sh -c 'printf \"Reviewing the checkout retry\\n\"; exec sleep 600'"
"#;

/// The team's roles, in the order its cards are drawn, each with its agent,
/// the prompt it works on and the file its tool reads.
const SUBSTRATE_TEAM_ROLES: [(&str, &str, &str, &str); 3] = [
    (
        "orchestrator",
        "claude_code",
        "Ship the checkout retry: plan it, build it, review it.",
        "src/checkout/flow.ts",
    ),
    (
        "coder",
        "claude_code",
        "Implement the checkout retry flow.",
        "src/checkout/RetryPayment.tsx",
    ),
    (
        "reviewer",
        "claude_code",
        "Review the checkout retry flow.",
        "tests/checkout_retry_test.rs",
    ),
];

/// Report `role` working, as its agent's hooks do: a session in the docs
/// project, at work on its prompt.
fn substrate_team_working(deck: &TuiDeck, role: &str) {
    let (_, agent_type, prompt, detail) = SUBSTRATE_TEAM_ROLES
        .iter()
        .copied()
        .find(|(name, _, _, _)| *name == role)
        .expect("a team role");
    let record = wait_for_record(deck, role, |r| r.pane_id_env.is_some());
    let pane_id = record.pane_id_env.clone().expect("the role's pane id");
    let session = format!("docs-substrate-{role}");
    let now = Utc::now();
    send(
        deck,
        serde_json::json!({
            "session_id": session,
            "agent_type": agent_type,
            "event_type": "session_start",
            "timestamp": (now - ChronoDuration::minutes(30)).to_rfc3339(),
            "cwd": "/home/dev/demo-project",
            "pane_id": pane_id,
            "agent_id": record.id,
            "metadata": { "display_name": role },
        }),
    );
    send(
        deck,
        serde_json::json!({
            "session_id": session,
            "agent_type": agent_type,
            "event_type": "tool_start",
            "timestamp": now.to_rfc3339(),
            "cwd": "/home/dev/demo-project",
            "pane_id": pane_id,
            "agent_id": record.id,
            "user_prompt": prompt,
            "tool_name": "Read",
            "tool_detail": detail,
        }),
    );
    wait_for_record(deck, role, |r| {
        r.live
            .as_ref()
            .is_some_and(|live| live.last_user_prompt.as_deref() == Some(prompt))
    });
}

/// Start [`SUBSTRATE_TEAM_CONFIG`]'s team from the New agent form, as a user
/// does, on a deck whose direct test host stands in for Substrate.
/// `hold_first_attach` keeps each role's host refusing the deck from the
/// start, so the roles never connect.
fn substrate_team(hold_first_attach: bool) -> TuiDeck {
    substrate_team_with(hold_first_attach, false)
}

/// [`substrate_team`], with the direct host's stand-in sleeper switched on
/// and a short delay when `sleepy` (PRD #2662 M4), so an idle role nobody
/// views falls asleep within the capture.
fn substrate_team_with(hold_first_attach: bool, sleepy: bool) -> TuiDeck {
    substrate_team_on(
        |builder| {
            let builder = if sleepy {
                builder
                    .with_env(dot_agent_deck::agent_link::direct::SLEEP_ENV, "1")
                    .with_env(
                        dot_agent_deck::substrate::sleep_monitor::E2E_SLEEP_AFTER_ENV,
                        "1000",
                    )
                    .with_env(
                        dot_agent_deck::substrate::sleep_monitor::E2E_SLEEP_TICK_ENV,
                        "200",
                    )
            } else {
                builder
            };
            if hold_first_attach {
                builder.with_env(
                    dot_agent_deck::agent_link::direct::HOLD_FIRST_ATTACH_ENV,
                    "1",
                )
            } else {
                builder
            }
        },
        |_| {},
    )
}

/// The team on a deck whose builder `customize` adjusts; `prepare` runs once
/// the deck is up and before the team starts.
fn substrate_team_on(
    customize: impl FnOnce(TuiDeckBuilder) -> TuiDeckBuilder,
    prepare: impl FnOnce(&TuiDeck),
) -> TuiDeck {
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        customize(
            builder
                .with_launch_subdir(DOCS_PROJECT_DIR)
                .impersonating_pane_signals()
                .with_env(DIRECT_ENV, "1")
                .with_env("PATH", directory::path(None)),
        )
    });
    let project = deck.workdir().join(DOCS_PROJECT_DIR);
    std::fs::write(project.join(".dot-agent-deck.toml"), SUBSTRATE_TEAM_CONFIG)
        .expect("write the team's config");
    directory::serve_as(&project, REPOSITORY);
    deck.wait_for_string("No active agents");
    prepare(&deck);
    directory::review::review_team(&deck, REPOSITORY, "");
    directory::review::start(&deck);
    for (role, _, _, _) in SUBSTRATE_TEAM_ROLES {
        wait_for_record(&deck, role, |_| true);
    }
    deck
}

/// The directory of the direct test host that runs `role`'s agent.
fn substrate_team_host(deck: &TuiDeck, role: &str) -> PathBuf {
    let pane = wait_for_record(deck, role, |r| r.pane_id_env.is_some())
        .pane_id_env
        .expect("the role's pane id");
    let pointer = deck
        .home_dir()
        .parent()
        .expect("the sandbox root")
        .join("state/sd")
        .join(format!(
            "{}.current",
            dot_agent_deck::agent_link::direct::host_key(&pane)
        ));
    assert!(
        common::wait_for_path(&pointer, Duration::from_secs(20)),
        "{role}'s direct host pointer: {}",
        pointer.display()
    );
    PathBuf::from(
        std::fs::read_to_string(&pointer)
            .expect("read the host pointer")
            .trim(),
    )
}

/// Focus `role`'s pane by clicking its card, as a user does.
fn focus_substrate_role(deck: &TuiDeck, role: &str) {
    let (col, row) = deck.wait_for_in_grid(&format!("· {role}"));
    deck.click(col, row);
}

/// The sidebar card of `role` in `grid`, from its title row to its bottom
/// border, each row cut at the card's own right border so the pane beside it
/// is not read.
fn substrate_team_card(grid: &str, role: &str) -> Vec<String> {
    let needle = format!("· {role} ");
    sidebar_card::card(grid, |row| row.contains(&needle))
}

/// Whether `card` wears exactly the Substrate mark `badge`, after its name in
/// its title or on a row of its own when the title has no room for it.
fn wears_mark(card: &[String], badge: &str) -> bool {
    let shown = card.iter().any(|row| {
        row.contains(&format!(" {badge} "))
            || row.trim_matches(|c: char| c.is_whitespace() || "│┃".contains(c)) == badge
    });
    // A plain `Substrate` is not a `Substrate · <state>` mark.
    shown && (badge.contains('·') || !card.iter().any(|row| row.contains("Substrate ·")))
}

/// Whether the team's cards read `orchestrator`, `coder` and `reviewer` with
/// the given badges.
fn substrate_team_cards(grid: &str, orchestrator: &str, coder: &str, reviewer: &str) -> bool {
    wears_mark(&substrate_team_card(grid, "orchestrator"), orchestrator)
        && wears_mark(&substrate_team_card(grid, "coder"), coder)
        && wears_mark(&substrate_team_card(grid, "reviewer"), reviewer)
}

/// Scenario: Start a team on a deck whose agents run in Substrate, cut the
/// coder's link to its sandbox and hold it down, and focus the coder's pane.
/// Capture the orchestrator's and the reviewer's cards saying Substrate, and
/// the coder's card and pane border saying `Substrate · reconnecting`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_team() {
    html_dir();
    let deck = substrate_team(false);
    for (role, _, _, _) in SUBSTRATE_TEAM_ROLES {
        substrate_team_working(&deck, role);
    }
    let coder = substrate_team_host(&deck, "coder");
    focus_substrate_role(&deck, "coder");
    deck.wait_for_string("Implementing the checkout retry");
    std::fs::write(
        coder.join(dot_agent_deck::agent_host::E2E_DROP_LINK_FILE),
        "cut",
    )
    .expect("cut the coder's link");
    capture(&deck, "substrate-team", |grid| {
        substrate_team_cards(grid, "Substrate", "Substrate · reconnecting", "Substrate")
            && common::role_pane_border_title(grid, "coder").as_deref()
                == Some("coder · Substrate · reconnecting")
            && grid.contains("Implementing the checkout retry")
            && grid.contains("src/checkout/RetryPayment.tsx")
            && grid.matches("Working").count() == 3
    });
}

/// Scenario: Start the same team on a deck whose Substrate sandboxes do not
/// answer yet, and focus the coder's pane. Capture the three roles' cards and
/// the coder's pane border saying `Substrate · starting`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_team_starting() {
    html_dir();
    let deck = substrate_team(true);
    focus_substrate_role(&deck, "coder");
    capture(&deck, "substrate-team-starting", |grid| {
        substrate_team_cards(
            grid,
            "Substrate · starting",
            "Substrate · starting",
            "Substrate · starting",
        ) && common::role_pane_border_title(grid, "coder").as_deref()
            == Some("coder · Substrate · starting")
    });
}

/// How long the deck has to end a role whose host restarted, once its next
/// dial reaches the new host.
#[cfg(target_os = "linux")]
const SUBSTRATE_LINK_LOST_WAIT: Duration = Duration::from_secs(60);

/// Whether `role`'s card is its ended card, marked `Substrate · link lost`
/// and saying its sandbox's host restarted.
#[cfg(target_os = "linux")]
fn substrate_role_lost(grid: &str, role: &str) -> bool {
    sidebar_card::link_lost_card(grid, role)
        .iter()
        .any(|line| line.contains("the agent host restarted"))
}

/// Scenario: Start the same team, wait until each role is at work in its
/// sandbox, then restart each sandbox's host, taking its agent with it.
/// Capture what the user sees then: the three roles' cards ended, each marked
/// `Substrate · link lost` and saying its host restarted.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_team_link_lost() {
    html_dir();
    let deck = substrate_team(false);
    for (role, _, _, _) in SUBSTRATE_TEAM_ROLES {
        substrate_team_working(&deck, role);
    }
    let _hosts: Vec<_> = SUBSTRATE_TEAM_ROLES
        .iter()
        .map(|(role, _, _, _)| direct_host_restart::restart(&substrate_team_host(&deck, role)))
        .collect();
    let lost = |grid: &str| {
        SUBSTRATE_TEAM_ROLES
            .iter()
            .all(|(role, _, _, _)| substrate_role_lost(grid, role))
    };
    assert!(
        deck.wait_for_grid_predicate_within(SUBSTRATE_LINK_LOST_WAIT, lost),
        "the deck did not lose the team's links:\n{}",
        deck.snapshot_grid()
    );
    capture(&deck, "substrate-team-link-lost", lost);
}

/// Report `role` idle at its prompt, as its agent's hooks do once its turn
/// ends: a session in the docs project that worked on its prompt and stopped.
/// Its one caller, the asleep screenshot, runs on Linux only (review R8-1).
#[cfg(target_os = "linux")]
fn substrate_team_idle(deck: &TuiDeck, role: &str) {
    let (_, agent_type, prompt, _) = SUBSTRATE_TEAM_ROLES
        .iter()
        .copied()
        .find(|(name, _, _, _)| *name == role)
        .expect("a team role");
    let record = wait_for_record(deck, role, |r| r.pane_id_env.is_some());
    let pane_id = record.pane_id_env.clone().expect("the role's pane id");
    let session = format!("docs-substrate-{role}");
    let now = Utc::now();
    // The prompt rides on the turn's end only, so the card lists it once.
    for (event_type, at, prompt) in [
        ("session_start", now - ChronoDuration::minutes(30), None),
        ("idle", now, Some(prompt)),
    ] {
        send(
            deck,
            serde_json::json!({
                "session_id": session,
                "agent_type": agent_type,
                "event_type": event_type,
                "timestamp": at.to_rfc3339(),
                "cwd": "/home/dev/demo-project",
                "pane_id": pane_id,
                "agent_id": record.id,
                "user_prompt": prompt,
                "metadata": { "display_name": role },
            }),
        );
    }
}

/// Scenario: Start the same team on a deck whose stand-in Substrate can
/// sleep, with the orchestrator and the coder at work and the coder's pane
/// open, and the reviewer idle at its prompt with nobody viewing it. Capture
/// the reviewer's card once the deck has put it to sleep, reading
/// `Substrate · asleep`, beside the coder's card and pane border saying
/// `Substrate` and the orchestrator's card saying the same.
// Linux only: the stand-in host that sleeps reads `/proc`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_team_asleep() {
    html_dir();
    let deck = substrate_team_with(false, true);
    let _hosts = substrate_restart::EndsHosts::of(&deck);
    substrate_team_working(&deck, "orchestrator");
    substrate_team_working(&deck, "coder");
    focus_substrate_role(&deck, "coder");
    deck.wait_for_string("Implementing the checkout retry");
    substrate_team_idle(&deck, "reviewer");
    let asleep = |grid: &str| {
        substrate_team_cards(grid, "Substrate", "Substrate", "Substrate · asleep")
            && common::role_pane_border_title(grid, "coder").as_deref() == Some("coder · Substrate")
            && grid.contains("Implementing the checkout retry")
    };
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(60), asleep),
        "the deck did not put the idle reviewer to sleep:\n{}",
        deck.snapshot_grid()
    );
    capture(&deck, "substrate-team-asleep", asleep);
}

// PRD #2662 M5a — the blocked hosts of an agent in Substrate. The direct test
// host runs the stand-in egress policy (`direct::NETWORK_ENV`), whose list is
// the real one the deck's settings make, and a test file plays what the
// sandbox's DNS stub reports. The desktop fixture's `substrate-team=blocked`
// and `substrate-team=missed` states show the same team and hosts
// (`desktop/src/data/fixture.ts`); change the two together.

/// The sites the scenes' agents looked up and were refused: neither is in
/// the package registries an agent reaches by default.
const SUBSTRATE_BLOCKED_DOCS_RS: &str = "docs.rs";
const SUBSTRATE_BLOCKED_DOCS: &str = "docs.example.com";

/// Why the stand-in cluster refuses a write of an agent's network.
const SUBSTRATE_CLUSTER_DOWN: &str = "tcp connect error: Connection refused (os error 111)";

/// The team at work in Substrate with the stand-in egress policy, the
/// coder's pane focused and then left for the dashboard, so its card is the
/// one `b` opens. `allow` is the deck's `network.allow`, set first when given.
fn substrate_network_team(allow: Option<&str>) -> TuiDeck {
    let deck = substrate_team_on(
        |builder| builder.with_env(dot_agent_deck::agent_link::direct::NETWORK_ENV, "1"),
        |deck| {
            if let Some(allow) = allow {
                let set = deck.run_deck_cli(
                    deck.workdir(),
                    &["substrate", "set", "network.allow", allow],
                );
                assert!(set.status.success(), "{set:?}");
            }
        },
    );
    for (role, _, _, _) in SUBSTRATE_TEAM_ROLES {
        substrate_team_working(&deck, role);
    }
    deck
}

/// Report `role`'s lookups as refused by its network, one line per lookup.
fn substrate_refuse_lookups(deck: &TuiDeck, role: &str, lookups: &[&str]) {
    let host = substrate_team_host(deck, role);
    std::fs::write(
        host.join(dot_agent_deck::agent_host::E2E_NET_BLOCKED_FILE),
        lookups.join("\n"),
    )
    .expect("report the refused lookups");
}

/// The coder's network refused a docs site once, then docs.rs three times,
/// and its card, the selected one, says so.
fn substrate_coder_blocked(deck: &TuiDeck) {
    substrate_refuse_lookups(deck, "coder", &[SUBSTRATE_BLOCKED_DOCS]);
    deck.wait_until_grid("the coder's first refused site", |grid| {
        grid.contains(&format!("Blocked: {SUBSTRATE_BLOCKED_DOCS}"))
    });
    next_second();
    substrate_refuse_lookups(deck, "coder", &[SUBSTRATE_BLOCKED_DOCS_RS; 3]);
    deck.wait_until_grid("the coder's blocked sites", |grid| {
        grid.contains("Blocked: docs.rs (+1 more)")
    });
    substrate_select_role(deck, "coder");
}

/// Wait for a later second than the last refused lookup was recorded in: the
/// list puts the most recent first, by the second.
fn next_second() {
    let second = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_secs()
    };
    let recorded_by = second();
    assert!(
        common::wait_until(Duration::from_secs(5), || second() > recorded_by),
        "the clock did not reach the next second"
    );
}

/// Select `role`'s card with the keyboard on the dashboard, as `b` needs. A
/// click from a pane moves the keyboard to the role's pane, which Ctrl+D then
/// leaves; a click from the dashboard keeps it there, and Ctrl+D, which goes
/// both ways, would take it away.
fn substrate_select_role(deck: &TuiDeck, role: &str) {
    focus_substrate_role(deck, role);
    deck.wait_until_grid("the role's pane is open", |grid| {
        common::role_pane_border_title(grid, role).is_some_and(|title| title.starts_with(role))
            && (substrate_mode(grid, "TYPING") || substrate_mode(grid, "COMMAND"))
    });
    if substrate_mode(&deck.snapshot_grid(), "TYPING") {
        deck.send_keys(b"\x04");
        deck.wait_until_grid("the dashboard has the keyboard", |grid| {
            substrate_mode(grid, "COMMAND")
        });
    }
}

/// Whether the footer says the keyboard is in `mode`.
fn substrate_mode(grid: &str, mode: &str) -> bool {
    grid.lines()
        .any(|line| line.split_whitespace().next() == Some(mode))
}

/// Press `b` on the selected card and wait for its Blocked hosts list.
fn substrate_open_blocked(deck: &TuiDeck) {
    deck.send_keys(b"b");
    deck.wait_until_grid("the Blocked hosts list", |grid| {
        grid.contains("┌ Blocked hosts") && grid.contains("Allow on this deck")
    });
}

/// `grid`'s text with the box borders and line breaks gone, so a sentence
/// wrapped in a dialog reads as one.
fn unwrapped(grid: &str) -> String {
    grid.lines()
        .filter_map(|line| {
            let start = line.find('│').map(|at| at + '│'.len_utf8())?;
            Some(line[start..].to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['│', '┃'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Scenario: Start the team, whose coder in Substrate looks up two sites its
/// network does not allow. Capture the coder's card, selected, saying which
/// site was blocked and wearing `Substrate · blocked`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_blocked() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    capture(&deck, "substrate-blocked", |grid| {
        substrate_team_cards(grid, "Substrate", "Substrate · blocked", "Substrate")
            && grid.contains("Blocked: docs.rs (+1 more)")
            && grid.contains("Implementing the checkout retry")
            && !grid.contains("COMMAND MODE")
    });
}

/// Scenario: Launch the deck and press `?` on the dashboard. Capture the help,
/// whose Dashboard keys name `b` for the Blocked hosts list.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_blocked_help() {
    html_dir();
    let deck = launch();
    deck.wait_for_string("No active agents");
    deck.send_keys(b"?");
    capture(&deck, "substrate-blocked-help", |grid| {
        grid.contains("Blocked hosts")
    });
}

/// Scenario: With the coder's card selected, press `b` and move down to the
/// second site. Capture the Blocked hosts list: each site with how often and
/// when it was blocked, the second selected, and the buttons
/// of both allows with their keys.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_blocked_list() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    substrate_open_blocked(&deck);
    deck.send_keys(DOWN);
    capture(&deck, "substrate-blocked-list", |grid| {
        grid.contains("docs.rs  3 times, last")
            && grid.contains("> docs.example.com  1 time, last")
            && grid.contains("Allow for this agent")
            && grid.contains("Allow on this deck")
    });
}

/// Scenario: In the coder's Blocked hosts list, press `a` while the stand-in
/// cluster is slow to write the agent's network. Capture the list saying the
/// site is being allowed, with both allows disabled until it answers.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_pending() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    substrate_hold_network(&deck, "coder");
    substrate_open_blocked(&deck);
    deck.send_keys(b"a");
    capture(&deck, "substrate-allow-pending", |grid| {
        grid.contains("> docs.rs  3 times, last") && grid.contains("Allowing docs.rs…")
    });
}

/// Hold every write of `role`'s network at its stand-in cluster.
fn substrate_hold_network(deck: &TuiDeck, role: &str) {
    let host = substrate_team_host(deck, role);
    std::fs::write(
        host.join(dot_agent_deck::agent_link::direct::NET_HOLD_FILE),
        "held",
    )
    .expect("hold the network write");
}

/// Scenario: In the coder's Blocked hosts list, press `a` on docs.rs. Capture
/// the list saying docs.rs is allowed for this agent, with only the other
/// site left and none chosen: the next allow asks for a choice.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_agent() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    substrate_open_blocked(&deck);
    deck.send_keys(b"a");
    capture(&deck, "substrate-allow-agent", |grid| {
        grid.contains("docs.rs is allowed for this agent.")
            && grid.contains("docs.example.com  1 time, last")
            && !grid.contains("> docs.example.com")
            && grid.contains("Blocked: docs.example.com")
            && !grid.contains("docs.rs  3 times")
    });
}

/// Scenario: In the coder's Blocked hosts list, choose docs.example.com and
/// press `d`. Capture the list saying the site is allowed on this deck, with
/// only docs.rs left and no site chosen.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_deck() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    substrate_open_blocked(&deck);
    deck.send_keys(DOWN);
    deck.wait_for_string("> docs.example.com");
    deck.send_keys(b"d");
    capture(&deck, "substrate-allow-deck", |grid| {
        grid.contains("docs.example.com is allowed on this deck.")
            && grid.contains("docs.rs  3 times, last")
            && !grid.contains("> docs.rs")
            && grid.contains("Blocked: docs.rs")
            && !grid.contains("docs.example.com  1 time")
    });
}

/// Scenario: On a deck whose `network.allow` already fills the agents' list,
/// press `a` on docs.rs in the coder's Blocked hosts list. Capture the list
/// saying why docs.rs was not allowed, with the site still listed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_refused() {
    html_dir();
    let deck = substrate_network_team(Some(&substrate_full_allow()));
    substrate_coder_blocked(&deck);
    substrate_open_blocked(&deck);
    deck.send_keys(b"a");
    let refusal = substrate_network_words("full");
    capture(&deck, "substrate-allow-refused", |grid| {
        unwrapped(grid).contains(&refusal) && grid.contains("> docs.rs  3 times, last")
    });
}

/// A `network.allow` that leaves the agents' list no room for another host.
fn substrate_full_allow() -> String {
    use dot_agent_deck::substrate::egress::{DEFAULT_REGISTRIES, MAX_RULES};
    (1..=MAX_RULES - DEFAULT_REGISTRIES.len())
        .map(|n| format!("mirror-{n:03}.example.com"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Scenario: On a deck whose `network.allow` already fills the agents' list,
/// the coder's network refuses 40 sites. Open its Blocked hosts list, move
/// down to docs.rs, the 39th, and press `a`. Capture the list with docs.rs
/// and why it was not allowed both in view, saying that there is more above
/// and below.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_blocked_long() {
    html_dir();
    let deck = substrate_network_team(Some(&substrate_full_allow()));
    substrate_coder_blocked(&deck);
    next_second();
    let sites: Vec<String> = (1..=38)
        .map(|n| format!("site-{n:02}.example.com"))
        .collect();
    let sites: Vec<&str> = sites.iter().map(String::as_str).collect();
    substrate_refuse_lookups(&deck, "coder", &sites);
    deck.wait_for_string("(+39 more)");
    substrate_open_blocked(&deck);
    for _ in &sites {
        deck.send_keys(DOWN);
    }
    deck.wait_for_string("> docs.rs  3 times, last");
    deck.send_keys(b"a");
    let refusal = substrate_network_words("full");
    capture(&deck, "substrate-blocked-long", |grid| {
        unwrapped(grid).contains(&refusal)
            && grid.contains("> docs.rs  3 times, last")
            && grid.contains("↑ more")
            && grid.contains("↓ more")
    });
}

/// The daemon's sentence `name` in `tests/fixtures/substrate-network-words.json`,
/// which the desktop fixture answers with too.
fn substrate_network_words(name: &str) -> String {
    let words: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/substrate-network-words.json"))
            .expect("the network words fixture is JSON");
    words[name].as_str().expect("a named sentence").to_string()
}

/// Scenario: In the coder's Blocked hosts list, press `a` while the stand-in
/// cluster does not finish writing the agent's network. Capture the list once
/// the deck has answered that docs.rs is still being allowed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_still_updating() {
    html_dir();
    let deck = substrate_network_team(None);
    substrate_coder_blocked(&deck);
    substrate_hold_network(&deck, "coder");
    substrate_open_blocked(&deck);
    deck.send_keys(b"a");
    let still = substrate_network_words("stillAllowing");
    let shown = |grid: &str| unwrapped(grid).contains(&still);
    assert!(
        deck.wait_for_grid_predicate_within(SUBSTRATE_ALLOW_ANSWER_WAIT, shown),
        "the deck did not answer that the site is still being allowed:\n{}",
        deck.snapshot_grid()
    );
    capture(&deck, "substrate-allow-still-updating", shown);
}

/// How long the deck waits for an agent's network write before it answers
/// without it (`deck_network::REACH_LIMIT`, 20s), with room to spare.
const SUBSTRATE_ALLOW_ANSWER_WAIT: Duration = Duration::from_secs(45);

/// The reviewer's network refused a docs site, and a person allowed it on the
/// deck from the reviewer's list while the stand-in cluster refuses the
/// coder's update; the list is still open.
fn substrate_deck_allow_missed() -> TuiDeck {
    let deck = substrate_network_team(None);
    substrate_refuse_lookups(&deck, "reviewer", &[SUBSTRATE_BLOCKED_DOCS]);
    deck.wait_until_grid("the reviewer's blocked site", |grid| {
        grid.contains(&format!("Blocked: {SUBSTRATE_BLOCKED_DOCS}"))
    });
    let coder = substrate_team_host(&deck, "coder");
    std::fs::write(
        coder.join(dot_agent_deck::agent_link::direct::NET_REFUSE_FILE),
        SUBSTRATE_CLUSTER_DOWN,
    )
    .expect("refuse the coder's network write");
    substrate_select_role(&deck, "reviewer");
    substrate_open_blocked(&deck);
    deck.send_keys(b"d");
    deck
}

/// Scenario: Allow docs.example.com on the deck from the reviewer's Blocked
/// hosts list while the stand-in cluster refuses the coder's update. Capture
/// the list saying the site was added to the deck's network but the coder was
/// not updated, beside the coder's card saying `Network not updated`.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_allow_deck_missed() {
    html_dir();
    let deck = substrate_deck_allow_missed();
    let missed = substrate_network_words("deckMissed");
    capture(&deck, "substrate-allow-deck-missed", |grid| {
        unwrapped(grid).contains(&missed) && grid.contains("Network not updated")
    });
}

/// Scenario: Close the reviewer's list after that allow and select the coder.
/// Capture the coder's card saying `Network not updated`, the reviewer's line
/// gone.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_network_not_updated() {
    html_dir();
    let deck = substrate_coder_not_updated();
    capture(&deck, "substrate-network-not-updated", |grid| {
        substrate_team_cards(grid, "Substrate", "Substrate", "Substrate")
            && substrate_team_card(grid, "coder")
                .iter()
                .any(|row| row.contains("Network not updated"))
            && !grid.contains("Blocked:")
            && grid.contains("Implementing the checkout retry")
            && !grid.contains("COMMAND MODE")
    });
}

/// [`substrate_deck_allow_missed`], the list closed and the coder's card
/// selected.
fn substrate_coder_not_updated() -> TuiDeck {
    let deck = substrate_deck_allow_missed();
    let missed = substrate_network_words("deckMissed");
    deck.wait_until_grid("the allow's answer", |grid| {
        unwrapped(grid).contains(&missed)
    });
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("the list closes", |grid| !grid.contains("┌ Blocked hosts"));
    substrate_select_role(&deck, "coder");
    deck
}

/// Scenario: With the coder's card saying `Network not updated` selected,
/// press `b`. Capture the Blocked hosts list saying why its network was not
/// updated and when the deck tries again, with no site listed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_network_note() {
    html_dir();
    let deck = substrate_coder_not_updated();
    substrate_open_blocked(&deck);
    let note = substrate_network_words("note");
    capture(&deck, "substrate-network-note", |grid| {
        unwrapped(grid).contains(&note)
            && grid.contains("Nothing this agent looked up was blocked.")
    });
}

/// What the Substrate scenes' deck was installed with, each as `FOR=REF`:
/// the credentials the reports `credentials-granted` and `-refused` name.
const SUBSTRATE_CREDENTIALS: &str = "anthropic=agent-secrets/anthropic/api-key;git:github.com=agent-secrets/github;custom:openrouter.ai=agent-secrets/openrouter/api-key,env=OPENROUTER_API_KEY";

/// Scenario: Launch the deck, press `,`, set network.allow and select the
/// Anthropic credential. Capture the form listing the credentials the deck
/// was installed with, marked set at install, with the selected one's
/// description saying where it is sent and that the agent never holds it.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_credentials() {
    html_dir();
    let deck = open_substrate_form();
    substrate_select(&deck, "credentials.anthropic");
    let described = unwrapped(&deck.snapshot_grid());
    assert!(
        described.contains("sent only to api.anthropic.com")
            && described.contains("the agent itself never holds it"),
        "{described}"
    );
    substrate_select(&deck, "network.allow");
    substrate_set_selected(&deck, "network.allow", "docs.example.com,*.example.org");
    capture_substrate(&deck, "substrate-credentials", |grid| {
        [
            "credentials.anthropic",
            "agent-secrets/anthropic/api-key",
            "credentials.git:github.com",
            "agent-secrets/github",
            "credentials.custom:openrouter.ai",
            "set at install",
            "network.defaults",
            "Saved network.allow.",
        ]
        .iter()
        .all(|shown| grid.contains(shown))
    });
}

/// Scenario: Launch the deck, press `,`, set an image, and press `t` against a fixture cluster whose namespace
/// policy lets the deck use their Secrets. Capture the check with its
/// Credentials line passing and the Snapshots note at its end.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_check_credentials() {
    html_dir();
    let (deck, _scratch) = substrate_checked_against("credentials-granted");
    capture_substrate(&deck, "substrate-check-credentials", |grid| {
        grid.contains("[ok  ] Credentials: anthropic ")
            && grid.contains("[note] Snapshots:")
            && grid.contains(dot_agent_deck::substrate::VERDICT_OK)
    });
}

/// Scenario: The same check against a fixture cluster whose namespace policy
/// does not let the deck use Secrets in their namespace. Capture the
/// Credentials line failing with what to ask the cluster's admin.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_check_credentials_fail() {
    html_dir();
    let (deck, _scratch) = substrate_checked_against("credentials-refused");
    capture_substrate(&deck, "substrate-check-credentials-fail", |grid| {
        grid.contains("[FAIL] Credentials: anthropic ")
            && grid.contains("The deck cannot use Substrate yet")
    });
}

/// The folder the stop-question scenes show for the asking agent, set as its
/// label so no temp path reaches the image; the desktop half shows the same.
const AGENT_PERMISSION_FOLDER: &str = "/home/dev/storefront";
/// The asking pane's name in both halves of the scenes.
const AGENT_PERMISSION_PANE: &str = "coder";

/// PRD #1886 part B: a deck whose `coder` agent has just run `daemon stop`,
/// with the one-time "Let agents stop the deck?" question open in the TUI.
/// The stand-in waits for its label to be set, then runs the deck's own
/// `daemon stop` from inside its pane, as an agent does, and sleeps.
fn agent_permission_question() -> TuiDeck {
    html_dir();
    let deck = launch();
    deck.wait_for_string("No active agents");
    let trigger = deck.home_dir().join("ask-to-stop");
    let command = format!(
        "while [ ! -e {trigger} ]; do sleep 0.1; done; {bin} daemon stop; exec sleep 600",
        trigger = shell_word(&trigger),
        bin = shell_word(common::contained_deck_binary()),
    );
    let cwd = deck.home_dir().to_string_lossy().into_owned();
    let start: dot_agent_deck::daemon_protocol::AttachRequest =
        serde_json::from_value(serde_json::json!({"op":"start-agent",
            "command": common::capability_export_command(&command),
            "cwd": cwd, "rows": 40, "cols": 120, "agent_type": "claude_code",
            "env": [["DOT_AGENT_DECK_PANE_ID", AGENT_PERMISSION_PANE]],
            "display_name": AGENT_PERMISSION_PANE}))
        .expect("a start-agent request");
    let started = common::attach_request_on(deck.attach_socket_path(), &start)
        .expect("start the stand-in agent");
    assert!(started.ok, "stand-in spawn: {:?}", started.error);
    let id = started.id.expect("the started agent's id");
    let label: dot_agent_deck::daemon_protocol::AttachRequest =
        serde_json::from_value(serde_json::json!({"op":"set-agent-label", "id": id,
            "display_name": AGENT_PERMISSION_PANE, "cwd": AGENT_PERMISSION_FOLDER}))
        .expect("a set-agent-label request");
    let labelled = common::attach_request_on(deck.attach_socket_path(), &label)
        .expect("label the stand-in agent");
    assert!(labelled.ok, "label: {:?}", labelled.error);
    std::fs::write(&trigger, b"").expect("release the stand-in's stop");
    deck.wait_for_string("Let agents stop the deck?");
    deck
}

/// The question as it opens, Keep it to me focused.
#[test]
#[ignore = "docs screenshot capture; run with `cargo docs-screenshots`"]
fn docs_screenshot_agent_permission_prompt() {
    let deck = agent_permission_question();
    capture(&deck, "agent-permission-prompt", |grid| {
        grid.contains("Let agents stop the deck?")
            && grid.contains(&format!("An agent in pane “{AGENT_PERMISSION_PANE}”"))
            && grid.contains(&format!("Folder: “{AGENT_PERMISSION_FOLDER}”"))
            && grid.contains("Keep it to me")
            && grid.contains("Let agents stop the deck ")
            && grid.contains("k keep it to me")
    });
}

/// Scenario: An agent in pane `coder` runs `daemon stop` and the one-time
/// Let agents stop the deck? question opens; the terminal is then shrunk to
/// 40 columns by 6 rows, too small for the pane and folder rows, both
/// choices and the key hints. The prompt shows "Enlarge the terminal to
/// answer." and Esc decide later instead of a partial question (PR #2733
/// audit P2).
#[test]
#[ignore = "docs screenshot capture; run with `cargo docs-screenshots`"]
fn docs_screenshot_agent_permission_too_small() {
    let mut deck = agent_permission_question();
    deck.resize(40, 6);
    capture(&deck, "agent-permission-too-small", |grid| {
        grid.contains("Enlarge the terminal")
            && grid.contains("Esc decide later")
            && !grid.contains("Keep it to me")
    });
}

/// Hold the open question until its keys arm, so the next key answers it.
fn arm_agent_permission_question(deck: &TuiDeck) {
    deck.wait_until_grid_then_hold(
        "stop question while its keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + std::time::Duration::from_millis(300),
        |grid| grid.contains("Let agents stop the deck?"),
    );
}

/// The Let agents stop the deck button as the prompt draws it.
const AGENT_PERMISSION_ALLOW_BUTTON: &str = "[ Let agents stop the deck ]";

/// Scenario: An agent in pane `coder` runs `daemon stop` and the one-time
/// Let agents stop the deck? question opens; once its keys arm, `k` is
/// pressed. The question closes and the status line says stopping the deck
/// stays with the user.
#[test]
#[ignore = "docs screenshot capture; run with `cargo docs-screenshots`"]
fn docs_screenshot_agent_permission_kept() {
    let deck = agent_permission_question();
    arm_agent_permission_question(&deck);
    deck.send_keys(b"k");
    capture(&deck, "agent-permission-kept", |grid| {
        grid.contains("Stopping the deck stays with you.")
            && !grid.contains("Let agents stop the deck?")
            && grid.contains(AGENT_PERMISSION_PANE)
    });
}

/// Scenario: The `coder` agent's `daemon stop` opens the Let agents stop the
/// deck? question; once its keys arm, `Tab` is pressed. The focus moves from
/// Keep it to me to Let agents stop the deck, and nothing is answered yet.
#[test]
#[ignore = "docs screenshot capture; run with `cargo docs-screenshots`"]
fn docs_screenshot_agent_permission_allow_focused() {
    let deck = agent_permission_question();
    arm_agent_permission_question(&deck);
    deck.send_keys(b"\t");
    let focused = |deck: &TuiDeck| {
        deck.visible_text_cell_styles(AGENT_PERMISSION_ALLOW_BUTTON)
            .is_some_and(|cells| {
                cells
                    .iter()
                    .all(|cell| cell.inverse && cell.fgcolor == vt100::Color::Idx(3))
            })
    };
    assert!(
        common::wait_until(common::child_boot_budget(), || focused(&deck)),
        "Tab must move the focus to Let agents stop the deck"
    );
    capture(&deck, "agent-permission-allow-focused", |grid| {
        grid.contains("Let agents stop the deck?")
            && grid.contains(AGENT_PERMISSION_ALLOW_BUTTON)
            && grid.contains("[ Keep it to me ]")
    });
    assert!(
        focused(&deck),
        "the focus must stay on Let agents stop the deck"
    );
}

/// Scenario: The `coder` agent's `daemon stop` opens the Let agents stop the
/// deck? question; once its keys arm, `a` is pressed. The question closes and
/// the status line says agents may now stop the deck.
#[test]
#[ignore = "docs screenshot capture; run with `cargo docs-screenshots`"]
fn docs_screenshot_agent_permission_allowed() {
    let deck = agent_permission_question();
    arm_agent_permission_question(&deck);
    deck.send_keys(b"a");
    capture(&deck, "agent-permission-allowed", |grid| {
        grid.contains("Agents may now stop the deck.")
            && !grid.contains("Let agents stop the deck?")
            && grid.contains(AGENT_PERMISSION_PANE)
    });
}

/// The on-demand scenes' orchestration (PRD #929): the `on-demand-workers`
/// fixture's `on-demand` orchestration, whose `reviewer` and `coder` roles
/// start only when the orchestrator delegates to them.
const ON_DEMAND_ORCHESTRATION: &str = "on-demand";
/// The name the scenes give the opened orchestration, its tab's title.
const ON_DEMAND_TAB: &str = "checkout-review";
/// The line the stand-in orchestrator prints in its pane.
const ON_DEMAND_ORCHESTRATOR_LINE: &str = "Orchestrator ready: splitting the checkout review";
/// The tasks the orchestrator delegates to `reviewer`, one per instance.
const ON_DEMAND_TASKS: [&str; 2] = [
    "Review the checkout retry flow.",
    "Review the payment API error handling.",
];

/// Whether a card for the orchestration role or instance `name` is on screen,
/// such as `reviewer-1`: its title reads `· <name> `.
fn on_demand_card(grid: &str, name: &str) -> bool {
    let label = format!("· {name} ");
    grid.lines().any(|line| line.contains(&label))
}

/// What every on-demand frame holds: the tab under its fixed name, and no
/// card warning that belongs to the stand-ins rather than to the scene.
fn on_demand_frame(grid: &str) -> bool {
    grid.contains(&format!("{ON_DEMAND_TAB} [×]")) && !grid.contains("Won't come back")
}

/// The card title line for `name`, when one is on screen.
fn on_demand_card_line<'a>(grid: &'a str, name: &str) -> Option<&'a str> {
    let label = format!("· {name} ");
    grid.lines().find(|line| line.contains(&label))
}

/// The stand-in every on-demand pane runs, the orchestrator and each
/// instance alike: it runs each command script the capture publishes for its
/// agent, in order, so the orchestrator's `delegate` runs from its own pane
/// and carries the provenance a real orchestrator's has. It reports no status
/// itself: the capture addresses each card's events to its pane
/// ([`on_demand_status`]). No real agent and no credential.
fn write_on_demand_stand_ins(deck: &TuiDeck) {
    std::fs::write(
        deck.workdir().join("worker.sh"),
        r#"#!/bin/sh
n=1
while :; do
    base="actor-${DOT_AGENT_DECK_AGENT_ID}-$n"
    while [ ! -f "$base.sh" ]; do sleep 0.05; done
    sh "$base.sh" > "$base.out" 2>&1
    result=$?
    printf '%s\n' "$result" > "$base.rc.tmp"
    mv "$base.rc.tmp" "$base.rc"
    n=$((n + 1))
done
"#,
    )
    .expect("write the on-demand stand-in");
    std::fs::write(
        deck.workdir().join("orchestrator.sh"),
        format!("#!/bin/sh\nprintf '{ON_DEMAND_ORCHESTRATOR_LINE}\\n'\nexec sh ./worker.sh\n"),
    )
    .expect("write the on-demand stand-in orchestrator");
}

/// Give the card of the agent named `name` the Claude Code session and then
/// the status `event` (with `extra` fields), through hook events addressed to
/// its pane, each confirmed by the daemon before the next.
fn on_demand_status(deck: &TuiDeck, name: &str, event: &str, extra: serde_json::Value) {
    let record = wait_for_record(deck, name, |_| true);
    let pane_id = record
        .pane_id_env
        .clone()
        .unwrap_or_else(|| panic!("{name}'s pane has no pane id"));
    let session = format!("docs-on-demand-{name}");
    let mut base = serde_json::json!({
        "session_id": session,
        "agent_type": "claude_code",
        "cwd": "/home/dev/storefront",
        "pane_id": pane_id,
        "agent_id": record.id,
    });
    let mut start = base.clone();
    start["event_type"] = "session_start".into();
    start["timestamp"] = Utc::now().to_rfc3339().into();
    start["metadata"] = serde_json::json!({ "display_name": name });
    send(deck, start);
    wait_for_record(deck, name, |r| {
        r.live
            .as_ref()
            .is_some_and(|live| live.agent_type.is_some())
    });
    base["event_type"] = event.into();
    base["timestamp"] = Utc::now().to_rfc3339().into();
    if let (Some(fields), Some(more)) = (base.as_object_mut(), extra.as_object()) {
        fields.extend(more.clone());
    }
    send(deck, base);
}

/// Run the deck CLI with `args` from inside `actor`'s pane, through the
/// stand-in's command queue, and require it to succeed.
fn on_demand_cli(deck: &TuiDeck, actor: &AgentRecord, args: &[&str]) {
    let workdir = actor
        .cwd
        .as_deref()
        .map(Path::new)
        .unwrap_or_else(|| deck.workdir());
    let mut number = 1;
    while workdir
        .join(format!("actor-{}-{number}.sh", actor.id))
        .exists()
    {
        number += 1;
    }
    let base = format!("actor-{}-{number}", actor.id);
    let mut command = shell_quote(&common::contained_deck_binary().to_string_lossy());
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    let script = workdir.join(format!("{base}.sh"));
    let temporary = script.with_extension("tmp");
    std::fs::write(&temporary, format!("#!/bin/sh\n{command}\n")).expect("write the pane command");
    std::fs::rename(&temporary, &script).expect("publish the pane command");
    let rc = workdir.join(format!("{base}.rc"));
    assert!(
        common::wait_until(Duration::from_secs(30), || rc.exists()),
        "the pane command {args:?} never finished; grid:\n{}",
        deck.snapshot_grid()
    );
    let code = std::fs::read_to_string(&rc).expect("read the pane command's status");
    assert_eq!(
        code.trim(),
        "0",
        "the pane command {args:?} failed: {}",
        std::fs::read_to_string(workdir.join(format!("{base}.out"))).unwrap_or_default()
    );
}

/// How far an on-demand scene goes before its capture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnDemandStep {
    FormFilled,
    Opened,
    TwoInstances,
    CloseAsked,
    Closed,
}

/// Fill the New Agent form in, without submitting it, for the launch
/// directory's only orchestration, under the name `title`.
fn open_on_demand_form(deck: &TuiDeck, orchestration: &str, title: &str) {
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e"); // Ctrl+N -> directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // confirm the launch directory -> the form
    deck.wait_for_string("No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right ×2 passes No mode to the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C"); // Mode -> the orchestration
    deck.wait_for_string(&format!("Orch: {orchestration}"));
    deck.send_keys(b"\r"); // -> Name
    // The suggested name carries the sandbox directory's random name.
    deck.send_keys(&[0x7f; 80]);
    deck.send_keys(title.as_bytes());
}

/// Stage an on-demand scene: fill the New Agent form in for the orchestration
/// and, past [`OnDemandStep::FormFilled`], open it, then, as far as `step` asks, have the orchestrator delegate two
/// tasks to `reviewer`, mark reviewer-2 working, select reviewer-1's card and
/// press Ctrl+W, and confirm Close.
fn stage_on_demand(step: OnDemandStep) -> TuiDeck {
    let deck = launch_fixture_with("on-demand-workers", |builder| {
        builder.impersonating_pane_signals()
    });
    write_on_demand_stand_ins(&deck);
    open_on_demand_form(&deck, ON_DEMAND_ORCHESTRATION, ON_DEMAND_TAB);
    if step == OnDemandStep::FormFilled {
        return deck;
    }
    deck.send_keys(b"\r"); // open it
    deck.wait_for_string(ON_DEMAND_ORCHESTRATOR_LINE);
    let orchestrator = wait_for_record(&deck, "orchestrator", |_| true);
    on_demand_status(&deck, "orchestrator", "idle", serde_json::json!({}));
    deck.wait_until_grid("the orchestrator is idle", |grid| {
        on_demand_card_line(grid, "orchestrator").is_some_and(|line| line.contains("Idle"))
    });
    if step == OnDemandStep::Opened {
        return deck;
    }

    for (number, task) in ON_DEMAND_TASKS.iter().enumerate() {
        on_demand_cli(
            &deck,
            &orchestrator,
            &["delegate", "--to", "reviewer", "--task", task],
        );
        wait_for_record(&deck, &format!("reviewer-{}", number + 1), |_| true);
    }
    // reviewer-1 has finished its task; reviewer-2 is mid-task.
    on_demand_status(&deck, "reviewer-1", "idle", serde_json::json!({}));
    on_demand_status(
        &deck,
        "reviewer-2",
        "tool_start",
        serde_json::json!({
            "user_prompt": ON_DEMAND_TASKS[1],
            "tool_name": "Read",
            "tool_detail": "src/payments/errors.ts",
        }),
    );
    deck.wait_until_grid("reviewer-1 idle and reviewer-2 working", |grid| {
        on_demand_card_line(grid, "reviewer-1").is_some_and(|line| line.contains("Idle"))
            && on_demand_card_line(grid, "reviewer-2").is_some_and(|line| line.contains("Working"))
    });
    if step == OnDemandStep::TwoInstances {
        return deck;
    }

    let (col, row) = deck.wait_for_in_grid("· reviewer-1 ");
    deck.click(col, row);
    if !deck.snapshot_grid().contains("COMMAND") {
        deck.send_keys(b"\x04"); // Ctrl+D: leave the pane for the dashboard.
        deck.wait_for_string("COMMAND");
    }
    deck.send_keys(b"\x17"); // Ctrl+W: close the selected instance.
    deck.wait_for_string("Close this instance only?");
    if step == OnDemandStep::CloseAsked {
        return deck;
    }

    deck.send_keys(b"\x1b[B\r"); // Cancel -> Close, and confirm.
    deck.wait_until_grid("reviewer-1 is gone", |grid| {
        !on_demand_card(grid, "reviewer-1") && on_demand_card(grid, "reviewer-2")
    });
    deck
}

/// Scenario: Press Ctrl+N, choose the project's directory, move Mode to the
/// on_demand orchestration and type a name. The New Agent form shows both,
/// and nothing has been opened.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_entry() {
    html_dir();
    let deck = stage_on_demand(OnDemandStep::FormFilled);
    capture(&deck, "on-demand-entry", |grid| {
        grid.contains("┌ New Agent")
            && grid.contains(&format!("Orch: {ON_DEMAND_ORCHESTRATION}"))
            && grid.contains(ON_DEMAND_TAB)
            && !on_demand_card(grid, "orchestrator")
    });
}

/// Scenario: Open the on_demand orchestration `on-demand` from the New Agent
/// form. Its tab shows only the orchestrator's card, none for the declared
/// reviewer and coder roles, beside the orchestrator's pane.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_open() {
    html_dir();
    let deck = stage_on_demand(OnDemandStep::Opened);
    capture(&deck, "on-demand-open", |grid| {
        on_demand_frame(grid)
            && grid.contains(ON_DEMAND_ORCHESTRATOR_LINE)
            && on_demand_card(grid, "orchestrator")
            && !on_demand_card(grid, "reviewer")
            && !on_demand_card(grid, "coder")
    });
}

/// Scenario: Open the on_demand orchestration, and have its stand-in
/// orchestrator delegate two tasks to `reviewer` through the real CLI. The tab
/// shows the reviewer-1 card Idle and the reviewer-2 card Working on its tool.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_instances() {
    html_dir();
    let deck = stage_on_demand(OnDemandStep::TwoInstances);
    capture(&deck, "on-demand-instances", |grid| {
        on_demand_frame(grid)
            && on_demand_card(grid, "orchestrator")
            && on_demand_card_line(grid, "reviewer-1").is_some_and(|line| line.contains("Idle"))
            && on_demand_card_line(grid, "reviewer-2").is_some_and(|line| line.contains("Working"))
    });
}

/// Scenario: With reviewer-1 and reviewer-2 open, click reviewer-1's card and
/// press Ctrl+W. The confirmation asks "Close this instance only?".
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_close_confirm() {
    html_dir();
    let deck = stage_on_demand(OnDemandStep::CloseAsked);
    capture(&deck, "on-demand-close-confirm", |grid| {
        on_demand_frame(grid)
            && grid.contains("Close this instance only?")
            && grid.contains("> Cancel  — keep it open")
            && grid.contains("stop this instance; the rest of the tab stays")
            && grid.contains("Esc: cancel")
            // The selected card, drawn heavy, and the dialog's bottom edge:
            // a frame caught mid-redraw has the dialog without them.
            && grid.contains("┏ ▸ 2 ClaudeCode · reviewer-1")
            && grid.lines().any(|line| line.contains("└──────────────"))
            && on_demand_card(grid, "reviewer-2")
    });
}

/// Scenario: Confirm Close on reviewer-1's "Close this instance only?"
/// question. Its card leaves the tab, and the orchestrator and reviewer-2
/// stay open.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_on_demand_closed() {
    html_dir();
    let deck = stage_on_demand(OnDemandStep::Closed);
    capture(&deck, "on-demand-closed", |grid| {
        on_demand_frame(grid)
            && !grid.contains("Close this instance only?")
            && !on_demand_card(grid, "reviewer-1")
            && on_demand_card(grid, "orchestrator")
            && on_demand_card(grid, "reviewer-2")
    });
}

/// Names the file whose words are why the cluster has no room; a scene gives
/// the words.
#[cfg(target_os = "linux")]
const NO_ROOM: &str = "DOT_AGENT_DECK_E2E_DIRECT_NO_ROOM_FILE";

/// PRD #2662 M9a: a deck whose agents run on the direct stand-in for Substrate,
/// its daemon given `env` as well, with an agent started in it from a
/// repository through New agent, running `script` (as
/// `tests/support/substrate_tui.rs` does, at the captures' size and through
/// [`launch_with`], which keeps every agent credential out).
#[cfg(target_os = "linux")]
fn substrate_repository_agent(
    env: &'static [(&'static str, &'static str)],
    script: &str,
) -> (tempfile::TempDir, TuiDeck) {
    use repository::{URL, executable, transport_shim};
    let fixture = common::harness_tempdir().unwrap();
    let widgets = fixture.path().join("widgets");
    std::fs::create_dir(&widgets).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "first"],
    ] {
        let out = common::fixture_git(&widgets, fixture.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    let bin = fixture.path().join("bin");
    transport_shim(&bin, &widgets, URL);
    // By its name, so the form shows no path of this machine.
    executable(&bin.join("pi"), script);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let full = fixture.path().join("no-room");
    let deck = launch_with(move |builder| {
        env.iter().fold(
            builder.with_env(DIRECT_ENV, "1").with_env("PATH", path),
            |builder, (key, value)| {
                if *key == NO_ROOM {
                    std::fs::write(&full, value).unwrap();
                    return builder.with_env(NO_ROOM, full.to_str().unwrap());
                }
                builder.with_env(*key, *value)
            },
        )
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Image, Name, Command.
    deck.send_keys(format!("{URL}\t\t\t\t\t\t\t\tpi\r").as_bytes());
    directory::review::start(&deck);
    (fixture, deck)
}

/// The screen as one line of words, so a check is not split by where a long
/// line wrapped.
#[cfg(target_os = "linux")]
fn words(grid: &str) -> String {
    grid.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Scenario: On a deck in a cluster whose cluster has no room, start an agent
/// from a repository in New agent. Capture its pane and card reading
/// `Substrate · start failed`, the card with `Did not start:` and the reason.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_start_failed() {
    html_dir();
    let (_fixture, deck) = substrate_repository_agent(
        &[(NO_ROOM, "no worker has room for the actor")],
        "#!/bin/sh\nexec cat\n",
    );
    capture(&deck, "substrate-start-failed", |grid| {
        let words = words(grid);
        words.contains("Did not start:")
            && words.contains("start failed — disconnected")
            && words.contains("no worker has room")
            && words.contains("Or ask a dispatcher that already runs")
    });
}

/// A deck in a cluster that has no room, on its dashboard with the agent that
/// did not start selected.
#[cfg(target_os = "linux")]
fn agent_that_did_not_start() -> (tempfile::TempDir, TuiDeck) {
    let (fixture, deck) = substrate_repository_agent(
        &[(NO_ROOM, "no worker has room for the actor")],
        "#!/bin/sh\nexec cat\n",
    );
    deck.wait_for_string("Did not start:");
    deck.send_keys(b"\x04");
    deck.wait_for_string("COMMAND");
    (fixture, deck)
}

/// Scenario: On a deck in a cluster whose cluster has no room, start an agent
/// from a repository, then go to the dashboard. Capture its card with why it
/// did not start and `t: Start again`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_start_again_row() {
    html_dir();
    let (_fixture, deck) = agent_that_did_not_start();
    capture(&deck, "substrate-start-again-row", |grid| {
        words(grid).contains("t: Start again")
    });
}

/// Scenario: Press `t` on the card of an agent that did not start. Capture
/// New agent, filled in with what that start was given.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_start_again_form() {
    html_dir();
    let (_fixture, deck) = agent_that_did_not_start();
    deck.send_keys(b"t");
    capture(&deck, "substrate-start-again-form", |grid| {
        grid.contains("New Agent") && grid.contains(repository::URL)
    });
}

/// Scenario: Press `t` on the card of an agent that did not start, review it
/// and read to the end. Capture the line that says what Start closes.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_start_again_review() {
    html_dir();
    let (_fixture, deck) = agent_that_did_not_start();
    deck.send_keys(b"t");
    deck.wait_for_string("New Agent");
    deck.send_keys(b"\r");
    deck.wait_for_string("Commit:");
    directory::review::read_to_the_end(&deck);
    capture(&deck, "substrate-start-again-review", |grid| {
        words(grid).contains("The agent that did not start is closed.")
    });
}

/// PRD #2662 M9i: a deck in a cluster on its dashboard, with one agent that
/// works in a sandbox of 4Gi, and the directory of the agent's direct host.
#[cfg(target_os = "linux")]
fn agent_in_a_sandbox() -> (tempfile::TempDir, TuiDeck, PathBuf) {
    let (fixture, deck) = substrate_repository_agent(
        &[("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "500")],
        "#!/bin/sh\necho 'Running the tests.'\nexec cat\n",
    );
    deck.wait_for_string("Running the tests.");
    deck.send_keys(b"\x04");
    // The sandbox that read the repository has a directory there, too.
    let asked = serde_json::json!({"op":"list-agents"});
    let agents = repository::request(deck.attach_socket_path(), asked);
    let pane = agents["agent_records"][0]["pane_id_env"].as_str().unwrap();
    let current = deck.workdir().join(format!("state/sd/{pane}.current"));
    let host = std::fs::read_to_string(current).unwrap();
    (fixture, deck, PathBuf::from(host.trim()))
}

/// The sandbox of `host` uses `tenths` of a Gi of its 4Gi, and its processors
/// have worked `ticks` hundredths of a second.
#[cfg(target_os = "linux")]
fn sandbox_uses(host: &Path, tenths: u64, ticks: u64) {
    let used = serde_json::json!({"memory":(tenths << 30) / 10, "cpu_ticks":ticks});
    let next = host.join("use.next");
    std::fs::write(&next, used.to_string()).unwrap();
    std::fs::rename(
        next,
        host.join(dot_agent_deck::agent_host::procs::E2E_USE_FILE),
    )
    .unwrap();
}

/// The sandbox of `host` is stopped for using more than its memory.
#[cfg(target_os = "linux")]
fn sandbox_runs_out_of_memory(host: &Path) {
    use dot_agent_deck::agent_link::direct::HOST_ENDED_FILE;
    std::fs::write(host.join(HOST_ENDED_FILE), "out of memory").unwrap();
    let cut = dot_agent_deck::agent_host::E2E_DROP_LINK_FILE;
    std::fs::write(host.join(cut), "gone").unwrap();
}

/// Scenario: On a deck in a cluster, start an agent from a repository and go
/// to the dashboard while it works. Capture its card with what it uses.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_use() {
    html_dir();
    let (_fixture, deck, host) = agent_in_a_sandbox();
    // The processors' share is that between two readings, so it is written
    // on while the deck reads.
    let began = std::time::Instant::now();
    let ticks = || began.elapsed().as_millis() as u64 * 13 / 100;
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            common::wait_until(std::time::Duration::from_secs(300), || {
                sandbox_uses(&host, 23, ticks());
                done.load(std::sync::atomic::Ordering::SeqCst)
            });
        });
        capture(&deck, "substrate-use", |grid| {
            words(grid).contains("Using 1.3 CPU, 2.3Gi of 4Gi")
        });
        done.store(true, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Scenario: The same agent uses almost all of its memory. Capture its card,
/// whose line says that it is close to its limit.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_close_to_limit() {
    html_dir();
    let (_fixture, deck, host) = agent_in_a_sandbox();
    sandbox_uses(&host, 38, 100);
    capture(&deck, "substrate-close-to-limit", |grid| {
        words(grid).contains("Using 3.8Gi of 4Gi: close to its limit")
    });
}

/// Scenario: The same agent is stopped for using more than its memory. Capture
/// its card with what is lost and `t: Start again larger`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_out_of_memory() {
    html_dir();
    let (_fixture, deck, host) = agent_in_a_sandbox();
    sandbox_runs_out_of_memory(&host);
    capture(&deck, "substrate-out-of-memory", |grid| {
        words(grid).contains("t: Start again larger")
    });
}

/// Scenario: Press `t` on that card. Capture New agent, which says what the
/// agent was stopped at and is filled in with twice that.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_start_larger_form() {
    html_dir();
    let (_fixture, deck, host) = agent_in_a_sandbox();
    sandbox_runs_out_of_memory(&host);
    deck.wait_for_string("t: Start again larger");
    deck.send_keys(b"t");
    capture(&deck, "substrate-start-larger-form", |grid| {
        grid.contains("It was stopped at 4Gi. Suggested: 8Gi.")
    });
}

/// Scenario: On a deck in a cluster, start an agent from a repository in New
/// agent whose command prints a line and exits. Capture its card reading
/// `Substrate · ended`, with `Ended:`, why, and that its sandbox was kept, then
/// close it, which deletes the sandbox.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_ended() {
    html_dir();
    let (_fixture, deck) = substrate_repository_agent(
        &[],
        "#!/bin/sh
echo 'Pushed agent/widgets-fix. Done.'
sleep 1
",
    );
    capture(&deck, "substrate-ended", |grid| {
        let words = words(grid);
        words.contains("Substrate · ended")
            && words.contains("Ended: the agent exited by itself")
            && words.contains("Pushed agent/widgets-fix. Done.")
    });
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: Start a full-screen agent in Substrate from a repository and post
/// it a deck message it never fetches, then replace the deck's daemon while the
/// TUI stays open. Capture its card saying DOT Deck restarted and naming the
/// message, while its pane shows the screen the agent drew again.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_restart_unconfirmed() {
    html_dir();
    // Full-screen, as Claude Code is: the alternate screen, cleared and drawn
    // again on each resize, which the deck's adoption asks for.
    let (_fixture, deck) = substrate_repository_agent(
        &[],
        "#!/bin/sh\nstty -echo\ndraw() { printf '\\033[H\\033[2JReady for a task.\\r\\n'; }\nprintf '\\033[?1049h'\ntrap draw WINCH\ndraw\nwhile :; do sleep 1 & wait $!; done\n",
    );
    deck.wait_for_string("Ready for a task.");
    let records = common::agent_records_on(deck.attach_socket_path());
    let pane = records[0].pane_id_env.clone().expect("pane id");
    let posted = repository::request(
        deck.attach_socket_path(),
        serde_json::json!({"op":"post-message", "pane_id":pane,
            "expected_agent_id":records[0].id, "subject":"task",
            "body":"Rebase on main and rerun the checkout tests", "origin":"seed"}),
    );
    assert_eq!(posted["ok"], true, "post-message: {posted}");
    let id = posted["id"].as_str().expect("the message id").to_string();
    let map = deck.workdir().join("state/actor-map.json");
    assert!(
        common::wait_until(Duration::from_secs(10), || {
            std::fs::read_to_string(&map).is_ok_and(|text| text.contains(&id))
        }),
        "the actor map keeps the unconfirmed message"
    );
    substrate_restart::replace_tui_daemon(&deck);
    capture(&deck, "substrate-restart-unconfirmed", |grid| {
        let words = words(grid);
        words.contains("DOT Deck restarted:")
            && words.contains("not sent again")
            && words.contains(&id)
    });
}

/// Scenario: Start an agent in Substrate, then replace the deck's daemon while
/// its state directory is read-only and the agent's host refuses to be taken
/// back, so the agent ends and its sandbox is kept. Press `,` and capture the
/// Substrate connection settings naming the kept sandbox and what to do.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_substrate_kept_sandbox() {
    use std::os::unix::fs::PermissionsExt;
    use substrate_restart::{Frozen, Writable, agent_host_pids, host_dirs, replace_tui_daemon};
    html_dir();
    let (_fixture, deck) =
        substrate_repository_agent(&[], "#!/bin/sh\necho 'Ready for a task.'\nexec cat\n");
    deck.wait_for_string("Ready for a task.");
    let state_dir = deck.workdir().join("state");
    let frozen = Frozen::new(agent_host_pids(&deck));
    replace_tui_daemon(&deck);
    assert!(
        common::wait_until(Duration::from_secs(10), || {
            common::agent_records_on(deck.attach_socket_path()).len() == 1
        }),
        "the new daemon took the agent back"
    );
    for dir in host_dirs(&state_dir) {
        std::fs::write(
            dir.join(dot_agent_deck::agent_host::E2E_BEFORE_ADOPTION_FILE),
            "",
        )
        .unwrap();
    }
    let writable = Writable(state_dir.clone());
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    drop(frozen);
    let problems = || {
        repository::request(
            deck.attach_socket_path(),
            serde_json::json!({"op":"get-substrate-settings"}),
        )
        .to_string()
    };
    assert!(
        common::wait_until(Duration::from_secs(60), || problems().contains("was kept")),
        "the deck lists the kept sandbox: {}",
        problems()
    );
    // The card says so too before the form opens over it.
    deck.wait_until_grid("the card says the agent ended, its sandbox kept", |grid| {
        let words = words(grid);
        words.contains("Substrate · link lost") && words.contains("Ended:")
    });
    deck.send_keys(b"\x04");
    deck.send_keys(b",");
    deck.wait_for_string("Substrate connection");
    capture_substrate(&deck, "substrate-kept-sandbox", |grid| {
        let words = words(grid);
        words.contains("was kept") && words.contains("Close the agent to delete it")
    });
    // Close the agent, which ends its host, rather than leave it running.
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Substrate connection");
    drop(writable);
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// The landing page's hero (issue #2924): the terminal it is taken at. Fewer
/// columns and more rows than [`COLS`] x [`ROWS`], so the image comes out
/// near the desktop hero's height at the width the landing page gives it.
const HERO_COLS: u16 = 155;
const HERO_ROWS: u16 = 59;
/// The `docs-hero` fixture's on_demand orchestration and the title it is
/// opened under, the desktop hero's `Checkout retry` group.
const HERO_ORCHESTRATION: &str = "team";
const HERO_TITLE: &str = "Checkout retry";

/// One card of the hero. Names, agent types, statuses, prompts and active
/// tools are those of the `Checkout retry` orchestration in `docsHeroFleet`
/// (`desktop/src/data/fixture.ts`), so the two images depict one team. Change
/// the two together.
struct HeroRole {
    name: &'static str,
    agent_type: &'static str,
    prompt: &'static str,
    /// The tools the agent has finished with, oldest first.
    done: &'static [(&'static str, &'static str)],
    /// The event that sets the card's status, and the tool it names if any.
    status_event: &'static str,
    tool: Option<(&'static str, &'static str)>,
    status: &'static str,
    quiet_for_secs: i64,
}

const HERO_ROLES: &[HeroRole] = &[
    HeroRole {
        name: "orchestrator",
        agent_type: "claude_code",
        prompt: "Ship the checkout retry: plan it, build it, review it.",
        done: &[
            ("Read", "src/checkout/flow.ts"),
            ("Read", "src/api/payments.ts"),
        ],
        status_event: "tool_start",
        tool: Some(("Bash", "dot-agent-deck delegate")),
        status: "Working",
        quiet_for_secs: 2,
    },
    HeroRole {
        name: "coder-1",
        agent_type: "claude_code",
        prompt: "Add the retry action to the checkout view.",
        done: &[
            ("Read", "src/checkout/view.ts"),
            ("Grep", "retryPayment"),
            ("Edit", "src/checkout/view.ts"),
        ],
        status_event: "tool_start",
        tool: Some(("Edit", "src/checkout/retry.ts")),
        status: "Working",
        quiet_for_secs: 1,
    },
    HeroRole {
        name: "coder-2",
        agent_type: "claude_code",
        prompt: "Cover the retry path with tests.",
        done: &[
            ("Read", "src/checkout/flow.test.ts"),
            ("Bash", "pnpm test checkout"),
        ],
        status_event: "tool_start",
        tool: Some(("Write", "src/checkout/retry.test.ts")),
        status: "Working",
        quiet_for_secs: 3,
    },
    HeroRole {
        name: "reviewer-1",
        agent_type: "codex",
        prompt: "Review the checkout retry change.",
        done: &[
            ("Read", "src/checkout/retry.ts"),
            ("Read", "src/api/payments.ts"),
        ],
        status_event: "waiting_for_input",
        tool: None,
        status: "Needs Input",
        quiet_for_secs: 9,
    },
    HeroRole {
        name: "tester-1",
        agent_type: "open_code",
        prompt: "Walk the checkout as a user.",
        done: &[
            ("Read", "src/checkout/view.ts"),
            ("Bash", "pnpm dev --port 4100"),
        ],
        status_event: "idle",
        tool: None,
        status: "Idle",
        quiet_for_secs: 12,
    },
];

/// What the hero's stand-in orchestrator prints: made-up work on the made-up
/// task, wrapped for the pane's width. Like every transcript here it must not
/// contain `●`, which the readiness check counts on the cards.
const HERO_TRANSCRIPT: &str = concat!(
    "\x1b[1m> Ship the checkout retry: plan it, build it, review it.\x1b[0m\r\n",
    "\r\n",
    "  \x1b[36mRead\x1b[0m src/checkout/flow.ts\r\n",
    "  \x1b[36mRead\x1b[0m src/api/payments.ts\r\n",
    "\r\n",
    "  Today the checkout submits the payment once and treats any failure as final. The payments\r\n",
    "  API already accepts an idempotency key, so a retry cannot charge a customer twice.\r\n",
    "\r\n",
    "  \x1b[1mPlan\x1b[0m\r\n",
    "  1. Add a \x1b[34mRetry payment\x1b[0m action that reuses the order's idempotency key.\r\n",
    "  2. Retry timeouts and 5xx responses up to three times, with backoff.\r\n",
    "  3. Cover both paths with tests, then walk the checkout as a customer.\r\n",
    "\r\n",
    "  \x1b[1mWhat the customer sees\x1b[0m\r\n",
    "  Timeout or 5xx      \x1b[2m\u{2500}\x1b[0m  It retries by itself, then offers \x1b[34mRetry payment\x1b[0m\r\n",
    "  Lost connection     \x1b[2m\u{2500}\x1b[0m  \x1b[34mRetry payment\x1b[0m, with the cart kept\r\n",
    "  Declined card       \x1b[2m\u{2500}\x1b[0m  Your call, see the question below\r\n",
    "\r\n",
    "  The view and its tests touch different files, so two coders can work at once.\r\n",
    "\r\n",
    "  \x1b[36mBash\x1b[0m dot-agent-deck delegate --to coder --task \"Add the retry action to the ...\"\r\n",
    "  \x1b[2m\u{2514}\x1b[0m \x1b[32mcoder-1\x1b[0m started\r\n",
    "  \x1b[36mBash\x1b[0m dot-agent-deck delegate --to coder --task \"Cover the retry path with ...\"\r\n",
    "  \x1b[2m\u{2514}\x1b[0m \x1b[32mcoder-2\x1b[0m started\r\n",
    "  \x1b[36mBash\x1b[0m dot-agent-deck delegate --to reviewer --task \"Review the checkout retry ...\"\r\n",
    "  \x1b[2m\u{2514}\x1b[0m \x1b[32mreviewer-1\x1b[0m started\r\n",
    "  \x1b[36mBash\x1b[0m dot-agent-deck delegate --to tester --task \"Walk the checkout as a user.\"\r\n",
    "  \x1b[2m\u{2514}\x1b[0m \x1b[32mtester-1\x1b[0m started\r\n",
    "\r\n",
    "  \x1b[1mWhere the work stands\x1b[0m\r\n",
    "\r\n",
    "  \x1b[32mcoder-1\x1b[0m     The retry action is in the checkout view. Moving the backoff into\r\n",
    "              \x1b[34msrc/checkout/retry.ts\x1b[0m so the cart page can use it too.\r\n",
    "  \x1b[32mcoder-2\x1b[0m     Timeout and 5xx cases pass. Writing the lost-connection case now.\r\n",
    "  \x1b[33mreviewer-1\x1b[0m  The idempotency key is right. It has one question for you, below.\r\n",
    "  tester-1    Ready. It starts once both coders are done.\r\n",
    "\r\n",
    "  \x1b[1mOne question for you\x1b[0m\r\n",
    "\r\n",
    "  When the bank declines a card, should the customer see \x1b[34mRetry payment\x1b[0m, or only\r\n",
    "  \x1b[34mUse another card\x1b[0m? reviewer-1 suggests the second: a declined card rarely works the\r\n",
    "  second time. Answer in its pane, or tell me here and I will pass it on.\r\n",
    "\r\n",
    "  \x1b[2mNext: merge both coders' changes, then hand the branch to tester-1.\x1b[0m\r\n",
    "\r\n",
    "\x1b[2m────────────────────────────────────────────────────────────────────────────────────────────────────\x1b[0m\r\n",
    "\x1b[1m>\x1b[0m ",
);

/// Stage the hero in a fresh sandbox: open the `docs-hero` fixture's
/// on_demand orchestration, have its stand-in orchestrator start each worker
/// with the real `delegate`, have every pane fetch its messages so no card
/// carries a queued badge, focus the orchestrator's pane, and stamp every
/// card's events for one capture second.
fn stage_hero() -> DashboardScene {
    let deck = launch_fixture_with("docs-hero", |builder| {
        builder
            .with_pty_size(HERO_COLS, HERO_ROWS)
            .impersonating_pane_signals()
    });
    write_on_demand_stand_ins(&deck);
    std::fs::write(deck.workdir().join("orchestrator.txt"), HERO_TRANSCRIPT)
        .expect("write the hero's transcript");
    std::fs::write(
        deck.workdir().join("orchestrator.sh"),
        "#!/bin/sh\ncat ./orchestrator.txt\nexec sh ./worker.sh\n",
    )
    .expect("write the hero's stand-in orchestrator");
    open_on_demand_form(&deck, HERO_ORCHESTRATION, HERO_TITLE);
    deck.send_keys(b"\r"); // open it
    deck.wait_for_string("Where the work stands");

    let orchestrator = wait_for_record(&deck, "orchestrator", |_| true);
    for role in &HERO_ROLES[1..] {
        let declared = role
            .name
            .rsplit_once('-')
            .expect("an instance's name is its role and a number")
            .0;
        on_demand_cli(
            &deck,
            &orchestrator,
            &["delegate", "--to", declared, "--task", role.prompt],
        );
        wait_for_record(&deck, role.name, |_| true);
    }
    for role in HERO_ROLES {
        let record = wait_for_record(&deck, role.name, |_| true);
        on_demand_cli(&deck, &record, &["inbox", "fetch"]);
    }
    let (col, row) = deck.wait_for_in_grid("· orchestrator ");
    deck.click(col, row);
    deck.wait_for_string("Where the work stands");

    // As in `stage_orchestration`: every card's last event on one whole
    // second, after the last pane opened, and late enough for the activation
    // banner's 15-second lifetime to have ended.
    let now = Utc::now();
    let capture_at = now.timestamp() + 20;
    for role in HERO_ROLES {
        let record = wait_for_record(&deck, role.name, |_| true);
        let pane_id = record
            .pane_id_env
            .clone()
            .unwrap_or_else(|| panic!("{}'s pane has no pane id", role.name));
        let event = |kind: &str, timestamp: String, extra: serde_json::Value| {
            let mut event = serde_json::json!({
                "session_id": format!("docs-hero-{}", role.name),
                "agent_type": role.agent_type,
                "event_type": kind,
                "timestamp": timestamp,
                "cwd": "/home/dev/code/storefront",
                "pane_id": pane_id,
                "agent_id": record.id,
            });
            if let (Some(fields), Some(more)) = (event.as_object_mut(), extra.as_object()) {
                fields.extend(more.clone());
            }
            send(&deck, event);
        };
        let started = now.to_rfc3339();
        event(
            "session_start",
            started.clone(),
            serde_json::json!({ "metadata": { "display_name": role.name } }),
        );
        let agent_type = serde_json::Value::from(role.agent_type);
        wait_for_record(&deck, role.name, |r| {
            r.live.as_ref().is_some_and(|live| {
                live.agent_type.as_ref().map(|t| serde_json::json!(t)) == Some(agent_type.clone())
            })
        });
        for (index, (tool, detail)) in role.done.iter().enumerate() {
            let fields = serde_json::json!({ "tool_name": tool, "tool_detail": detail });
            event("tool_start", started.clone(), fields.clone());
            wait_for_record(&deck, role.name, |r| {
                r.live
                    .as_ref()
                    .is_some_and(|live| live.active_tool.is_some())
            });
            event("tool_end", started.clone(), fields);
            let finished = index as u32 + 1;
            wait_for_record(&deck, role.name, |r| {
                r.live
                    .as_ref()
                    .is_some_and(|live| live.tool_count == finished)
            });
        }
        let mut fields = serde_json::json!({ "user_prompt": role.prompt });
        if let Some((tool, detail)) = role.tool {
            fields["tool_name"] = tool.into();
            fields["tool_detail"] = detail.into();
        }
        event(
            role.status_event,
            chrono::DateTime::from_timestamp(capture_at - role.quiet_for_secs, 0)
                .expect("a representable instant")
                .to_rfc3339(),
            fields,
        );
        wait_for_record(&deck, role.name, |r| {
            r.live
                .as_ref()
                .is_some_and(|live| live.last_user_prompt.as_deref() == Some(role.prompt))
        });
    }
    DashboardScene { deck, capture_at }
}

/// Scenario: Open the on_demand orchestration as `Checkout retry`, and have
/// its stand-in orchestrator start coder-1, coder-2, reviewer-1 and tester-1
/// through the real `delegate`. With the orchestrator's pane focused, the tab
/// shows its made-up transcript beside five cards: three Working, one Needs
/// Input and one Idle.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_hero() {
    html_dir();
    let ready = |grid: &str| {
        grid.contains(&format!("{HERO_TITLE} [×]"))
            && HERO_ROLES.iter().all(|role| {
                on_demand_card_line(grid, role.name).is_some_and(|line| line.contains(role.status))
                    && grid.contains(&format!("Last: {}s ", role.quiet_for_secs))
            })
            && grid.contains("> Ship the checkout retry")
            && grid.contains("then hand the branch to tester-1.")
            && grid.matches('●').count() == HERO_ROLES.len()
            && !grid.contains("queued")
            && !grid.contains("Won't come back")
            && !grid.contains("Activated orchestration")
            && !grid.contains("COMMAND MODE")
    };
    for attempt in 1..=DASHBOARD_ATTEMPTS {
        let scene = stage_hero();
        let last_attempt = attempt == DASHBOARD_ATTEMPTS;
        let missed = || !last_attempt && Utc::now().timestamp() >= scene.capture_at + 2;
        if capture_unless(&scene.deck, "hero", ready, missed) {
            return;
        }
        eprintln!(
            "docs_screenshot_hero: attempt {attempt} of {DASHBOARD_ATTEMPTS} \
             missed its capture second; building the scene again"
        );
    }
    unreachable!("the last attempt either captures or panics");
}

// ---------------------------------------------------------------------------
// PRD #2828: a start the deck refuses says why and keeps what was asked for.
// ---------------------------------------------------------------------------

/// [`capture`] of a frame that names the scene's own folders, each `(real,
/// shown)` of `swaps` applied to the HTML. The space a shorter path leaves
/// goes to the end of its run of text, so no other cell moves. Refuses a frame
/// in which a path of the harness survives. An open New Agent form, whose Dir
/// field cuts the path off, shows the first swap's.
fn capture_with_paths(
    deck: &TuiDeck,
    scenario: &str,
    swaps: &[(String, &str)],
    ready: impl Fn(&str) -> bool,
) {
    let mut page = deck.capture_screen_when(scenario, |screen| {
        let grid = screen.contents();
        (ready(&grid) && !STARTUP_HOOK_NOTES.iter().any(|note| grid.contains(note))).then(|| {
            render_page(
                screen,
                &format!("{scenario} (TUI)"),
                &RenderOptions::default(),
            )
        })
    });
    if page.contains("Dir: /") {
        show_dir(&mut page, &format!("Dir: {}", swaps[0].1));
    }
    for (real, shown) in swaps {
        let spare = real
            .chars()
            .count()
            .checked_sub(shown.chars().count())
            .expect("the shown path is no longer than the real one");
        while let Some(at) = page.find(real.as_str()) {
            let end = at + page[at..].find("</span>").expect("a rendered span");
            page.insert_str(end, &" ".repeat(spare));
            page.replace_range(at..at + real.len(), shown);
        }
    }
    for leak in ["/tmp/", "/var/tmp", "dad-tests-", "dad-e2e-"] {
        assert!(
            !page.contains(leak),
            "{leak} reaches the {scenario} image:\n{}",
            deck.snapshot_grid()
        );
    }
    write_page(scenario, &page);
}

/// The New Agent form for the sandbox project's team `demo-loop`, approved,
/// with the title `Checkout retry` typed and nothing submitted. A file is in
/// the place of the project's `.dot-agent-deck` folder, so the deck cannot
/// write the team's instructions there.
fn team_start_form() -> (TuiDeck, [(String, &'static str); 1]) {
    let deck = launch_fixture_with("docs-screenshots", |builder| {
        builder.with_launch_subdir(DOCS_PROJECT_DIR)
    });
    let project = deck.workdir().join(DOCS_PROJECT_DIR);
    deck.approve_project_trust(&project);
    std::fs::write(project.join(".dot-agent-deck"), b"notes").expect("the file in the way");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C\x1b[C"); // past dispatcher and No mode
    deck.wait_for_string("Orch: demo-loop");
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(&vec![0x7f; "demo-project-orchestrator-1".len()]);
    deck.send_keys(b"Checkout retry");
    deck.wait_for_string("Checkout retry");
    let shown = [(
        project.to_str().expect("UTF-8 path").to_string(),
        "/home/dev/demo-project",
    )];
    (deck, shown)
}

/// Scenario: Choose the sandbox project's directory through Ctrl+N, select its
/// team `demo-loop` and type `Checkout retry` as its name: the filled-in form,
/// not yet submitted.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_team_start_form() {
    html_dir();
    let (deck, shown) = team_start_form();
    capture_with_paths(&deck, "team-start-form", &shown, |grid| {
        grid.contains("┌ New Agent")
            && grid.contains("Orch: demo-loop")
            && grid.contains("Checkout retry")
    });
}

/// Scenario: Submit that form with a file in the place of the project's
/// `.dot-agent-deck` folder. No agent starts, the status line says the team was
/// not started and why, and the form is back with the team and the typed name.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_team_start_refused() {
    html_dir();
    let (deck, shown) = team_start_form();
    deck.send_keys(b"\r");
    capture_with_paths(&deck, "team-start-refused", &shown, |grid| {
        grid.contains("Team not started: ")
            && grid.contains(".dot-agent-deck could not be created or opened as a directory")
            && grid.contains("┌ New Agent")
            && grid.contains("Orch: demo-loop")
            && grid.contains("Checkout retry")
    });
}

/// The Schedules manager open on one schedule, `nightly-triage`, for the
/// project folder `storefront`. `blocked` puts a file in the place of the
/// folder the schedule's own folder would be made in.
fn run_now_scene(blocked: bool) -> (TuiDeck, tempfile::TempDir, [(String, &'static str); 1]) {
    // As long as the path shown, so the status line cuts off where a user's does.
    let scratch = team_folders();
    let storefront = scratch.path().join("storefront");
    let folder = if blocked {
        std::fs::write(&storefront, b"in the way").expect("the file in the way");
        storefront.join("triage")
    } else {
        std::fs::create_dir(&storefront).expect("create the schedule's directory");
        storefront.clone()
    };
    let schedules = scratch.path().join("schedules.toml");
    std::fs::write(
        &schedules,
        format!(
            "[[scheduled_tasks]]\nname = \"nightly-triage\"\ncron = \"0 9 * * *\"\nworking_dir = {}\ncommand = \"cat\"\nprompt = \"Summarize checkout changes.\"\nenabled = true\n",
            toml::Value::String(folder.to_string_lossy().into_owned()),
        ),
    )
    .expect("write docs schedule");
    let deck = launch_with(|builder| {
        builder.with_env("DOT_AGENT_DECK_SCHEDULES", schedules.to_string_lossy())
    });
    deck.wait_for_string("No active agents");
    deck.send_keys(b"S");
    deck.wait_for_string("nightly-triage");
    let shown = [(
        scratch.path().to_str().expect("UTF-8 path").to_string(),
        TEAM_DISPLAY_ROOT,
    )];
    (deck, scratch, shown)
}

/// Scenario: Open the Schedules manager, halt the deck's daemon so that it has
/// not answered yet, and press `r`: the manager stays open and the status line
/// says the schedule is starting.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_schedule_run_now() {
    html_dir();
    let (deck, _scratch, shown) = run_now_scene(false);
    let stream = std::os::unix::net::UnixStream::connect(deck.attach_socket_path())
        .expect("the deck's daemon is serving");
    let fd = std::os::fd::AsRawFd::as_raw_fd(&stream);
    let daemon = dot_agent_deck::platform::peercred::peer_pid_raw(fd).expect("its pid");
    assert_ne!(daemon, std::process::id());
    // SAFETY: signals only the daemon that serves this deck's own socket.
    assert_eq!(
        unsafe { libc::kill(daemon as libc::pid_t, libc::SIGSTOP) },
        0
    );
    deck.send_keys(b"r");
    capture_with_paths(&deck, "schedule-run-now", &shown, |grid| {
        grid.contains("Starting schedule 'nightly-triage'…") && grid.contains("NEXT FIRE")
    });
    // SAFETY: as above.
    unsafe { libc::kill(daemon as libc::pid_t, libc::SIGCONT) };
}

/// Scenario: Press `r` on the schedule in the Schedules manager: the status
/// line says it ran.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_schedule_run_now_ran() {
    html_dir();
    let (deck, _scratch, shown) = run_now_scene(false);
    deck.send_keys(b"r");
    capture_with_paths(&deck, "schedule-run-now-ran", &shown, |grid| {
        grid.contains("Ran schedule 'nightly-triage'") && grid.contains("NEXT FIRE")
    });
}

/// Scenario: Press `r` on a schedule whose folder cannot be made, since a file
/// is in the way: the status line says it was not started, and why.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_schedule_run_now_not_started() {
    html_dir();
    let (deck, _scratch, shown) = run_now_scene(true);
    deck.send_keys(b"r");
    capture_with_paths(&deck, "schedule-run-now-not-started", &shown, |grid| {
        grid.contains("Schedule 'nightly-triage' not started: failed to create working_dir")
            && grid.contains("NEXT FIRE")
    });
}

/// What stands in the way of the restore a [`restore_question`] scene asks for.
#[derive(PartialEq)]
enum RestoreHurdle {
    None,
    /// The agent's program was taken away while the deck was stopped.
    ProgramMissing,
    /// The new daemon's journal has no room for a restored conversation.
    NotRecorded,
}

/// `Plan / architecture`, a stand-in Claude Code, interrupted by a daemon
/// restart, with the TUI's Interrupted work open at the question its Restore
/// asks.
fn restore_question(
    hurdle: RestoreHurdle,
) -> (AutoRestoreScene, TuiDeck, [(String, &'static str); 1]) {
    let mut scene = AutoRestoreScene::without_agents();
    scene.start_claude("plan", "Plan / architecture");
    // Only the scene's own `claude` is ever found, so that taking it away
    // leaves none, whatever the machine has installed.
    let bin = Path::new(scene.path.split(':').next().unwrap()).to_path_buf();
    let kept: Vec<_> = std::env::split_paths(&scene.path)
        .filter(|dir| *dir == bin || !dir.join("claude").exists())
        .collect();
    scene.path = std::env::join_paths(kept).unwrap().into_string().unwrap();
    if hurdle == RestoreHurdle::ProgramMissing {
        std::fs::remove_file(bin.join("claude")).expect("the stand-in's program");
    }
    let mut env = vec![("DOT_AGENT_DECK_AUTO_RESTORE", "off")];
    if hurdle == RestoreHurdle::NotRecorded {
        env.push(("DOT_AGENT_DECK_TEST_WITHHOLD_SESSIONS", "full"));
    }
    scene.restart(&env);
    let deck = scene.attach_tui();
    deck.wait_for_string("1 interrupted item");
    deck.send_keys(b"I");
    deck.wait_until_grid("the interrupted agent is listed", |grid| {
        grid.contains("Plan / architecture")
    });
    deck.send_keys(b"s");
    deck.wait_for_string("Restore and continue");
    let shown = [(
        scene.repo.to_str().expect("UTF-8 path").to_string(),
        "/home/dev/storefront",
    )];
    (scene, deck, shown)
}

/// Scenario: After a daemon restart, open Interrupted work with `I` and press
/// `s` on `Plan / architecture`: the question offers Restore and continue.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restore_question() {
    html_dir();
    let (_scene, deck, shown) = restore_question(RestoreHurdle::None);
    capture_with_paths(&deck, "restore-question", &shown, |grid| {
        grid.contains("Restore and continue") && grid.contains("Restore only")
    });
}

/// Press Restore and continue in a [`restore_question`] scene and capture the
/// deck saying `sentence` with the agent still listed.
fn capture_refused_restore(scenario: &str, hurdle: RestoreHurdle, sentence: &str) {
    html_dir();
    let (_scene, deck, shown) = restore_question(hurdle);
    deck.send_keys(b"c");
    capture_with_paths(&deck, scenario, &shown, |grid| {
        let key = common::search_key(grid);
        key.contains(&common::search_key(sentence))
            && grid.contains("Plan / architecture")
            && !grid.contains("Restore only")
    });
}

/// Scenario: Answer that question with `c` while the agent's program is
/// missing: the deck says the program could not be started and that the
/// conversation is kept, and the agent stays listed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restore_program_missing() {
    use dot_agent_deck::interrupted_work::{RestoreRefusal, restore_refusal_sentence};
    capture_refused_restore(
        "restore-program-missing",
        RestoreHurdle::ProgramMissing,
        restore_refusal_sentence(RestoreRefusal::ProgramNotStarted),
    );
}

/// Scenario: Answer that question with `c` on a daemon whose journal has no
/// room for the restored conversation: the deck says it could not record the
/// agent and stopped it again, and the agent stays listed.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_restore_not_recorded() {
    use dot_agent_deck::interrupted_work::{RestoreRefusal, restore_refusal_sentence};
    capture_refused_restore(
        "restore-not-recorded",
        RestoreHurdle::NotRecorded,
        restore_refusal_sentence(RestoreRefusal::NotRecorded),
    );
}

/// The command the restored agent of these scenes runs, and the one the New
/// Agent form asks for again.
const SECOND_START_COMMAND: &str = "claude --model opus";

/// `Plan / architecture`, a stand-in Claude Code, brought back by the daemon
/// after its restart, with the TUI's New Agent form filled in for a second
/// agent with the same command in the same folder.
fn second_start_form() -> (AutoRestoreScene, TuiDeck, [(String, &'static str); 1]) {
    let mut scene = AutoRestoreScene::without_agents();
    scene.start_claude_with("plan", "Plan / architecture", SECOND_START_COMMAND);
    scene.restart(&[]);
    scene.wait_phase("settled");
    let deck = scene.attach_tui_in(Some(&scene.repo));
    deck.wait_for_string("Plan / architecture");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // past dispatcher -> No mode
    deck.wait_for_string("[No mode]");
    deck.send_keys(b"\t"); // Mode -> Name
    deck.send_keys(&vec![0x7f; "storefront".len()]);
    deck.send_keys(b"Second opinion");
    deck.send_keys(b"\t"); // Name -> Command
    deck.send_keys(SECOND_START_COMMAND.as_bytes());
    deck.wait_for_string(SECOND_START_COMMAND);
    let shown = [(
        scene.repo.to_str().expect("UTF-8 path").to_string(),
        "/home/dev/storefront",
    )];
    (scene, deck, shown)
}

/// Scenario: Restart the daemon under a stand-in Claude Code, which it brings
/// back, and fill in New Agent for a second one with the same command in the
/// same folder, not yet submitted.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_already_back_form() {
    html_dir();
    let (_scene, deck, shown) = second_start_form();
    capture_with_paths(&deck, "already-back-form", &shown, |grid| {
        grid.contains("┌ New Agent")
            && grid.contains("Second opinion")
            && grid.contains(SECOND_START_COMMAND)
    });
}

/// Scenario: Submit that form within five minutes of the restart: no second
/// agent starts, and the status line says the first is already back and how
/// long to wait.
#[test]
#[ignore = "docs-screenshot generator: run it with `cargo docs-screenshots`"]
fn docs_screenshot_already_back_refused() {
    html_dir();
    let (_scene, deck, shown) = second_start_form();
    deck.send_keys(b"\r");
    capture_with_paths(&deck, "already-back-refused", &shown, |grid| {
        grid.contains(dot_agent_deck::auto_restore::AUTO_RESTORE_ALREADY_BACK_WAIT)
            && !grid.contains("┌ New Agent")
    });
}

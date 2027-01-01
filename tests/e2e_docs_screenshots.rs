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
#[path = "support/fake_releases.rs"]
mod fake_releases;
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/work_journal.rs"]
mod journal;
#[path = "support/inbox_route.rs"]
mod route;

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
    write_page(scenario, &page);
    true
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
            // in its place (`flash_dot` in `src/app/ui.rs`), and nothing else on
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
                    .all(|cell| cell.bgcolor == vt100::Color::Idx(3))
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

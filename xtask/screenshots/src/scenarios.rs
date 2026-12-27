//! The named docs-screenshot scenarios, and where each client's half lives.
//!
//! One registry for both clients, so "which screenshots exist" has one answer
//! and `cargo docs-screenshots --list` can print it. The capture code itself
//! lives with the client it drives:
//!
//! - a TUI half is an `#[ignore]`d test named `docs_screenshot_<name>` (with
//!   `-` spelled `_`) in [`TUI_CAPTURE_FILE`], which drives the real binary in
//!   the L2 PTY harness and writes `<name>-tui.html`;
//! - a desktop half is a `desktopScenario("<name>", …)` call in
//!   [`DESKTOP_CAPTURE_FILE`], which drives the production web build.
//!
//! The unit tests below read both files and fail when either one and this list
//! disagree, so a scenario cannot be registered without a capture, or captured
//! without being registered.

/// The file holding every scenario's TUI capture, relative to the repo root.
pub const TUI_CAPTURE_FILE: &str = "tests/e2e_docs_screenshots.rs";

/// The file holding every scenario's desktop capture, relative to the repo root.
pub const DESKTOP_CAPTURE_FILE: &str = "desktop/screenshots/desktop.shot.ts";

/// One of the two clients a scenario can be captured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Client {
    Tui,
    Desktop,
}

impl Client {
    pub const ALL: [Client; 2] = [Client::Tui, Client::Desktop];

    /// The spelling used on the command line and in file names.
    pub fn as_str(self) -> &'static str {
        match self {
            Client::Tui => "tui",
            Client::Desktop => "desktop",
        }
    }

    pub fn parse(text: &str) -> Option<Client> {
        Client::ALL.into_iter().find(|c| c.as_str() == text)
    }
}

/// One of the two themes a screenshot is taken in (PR #2491): a PR shows
/// every changed screen in both, side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 2] = [Theme::Light, Theme::Dark];

    /// The spelling used on the command line, in file names and in the
    /// Playwright test titles.
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    pub fn parse(text: &str) -> Option<Theme> {
        Theme::ALL.into_iter().find(|t| t.as_str() == text)
    }
}

/// How a run names its images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming {
    /// `<scenario>-<client>-<theme>.png`, one file per theme: the default, and
    /// what a pull request's screenshots use.
    Paired,
    /// `<scenario>-<client>.png` in one theme: the names the landing page and
    /// `docs/installation.md` already reference (`--single-theme`).
    Single,
}

impl Naming {
    /// The spelling `cargo docs-screenshots` hands the rasterizer.
    pub fn as_str(self) -> &'static str {
        match self {
            Naming::Paired => "paired",
            Naming::Single => "single",
        }
    }
}

/// A named screenshot, captured from one or both clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scenario {
    /// Kebab-case; the images are `<name>-<client>-<theme>.png`, or
    /// `<name>-<client>.png` in a single-theme run.
    pub name: &'static str,
    /// One line for `--list`.
    pub description: &'static str,
    pub clients: &'static [Client],
}

impl Scenario {
    pub fn has(&self, client: Client) -> bool {
        self.clients.contains(&client)
    }

    /// The PNG this scenario produces for `client` in a single-theme run.
    pub fn image_file(&self, client: Client) -> String {
        format!("{}-{}.png", self.name, client.as_str())
    }

    /// The PNG this scenario produces for `client` in `theme`, named as
    /// `naming` says.
    pub fn themed_image_file(&self, client: Client, theme: Theme, naming: Naming) -> String {
        match naming {
            Naming::Single => self.image_file(client),
            Naming::Paired => format!("{}-{}-{}.png", self.name, client.as_str(), theme.as_str()),
        }
    }

    /// Whether this host can capture `client`'s image of this scenario. A
    /// scenario in [`LINUX_ONLY_TUI`] has no TUI image on another host.
    pub fn captures_on_this_host(&self, client: Client) -> bool {
        self.has(client)
            && !(client == Client::Tui
                && !cfg!(target_os = "linux")
                && LINUX_ONLY_TUI.contains(&self.name))
    }

    /// The name of the test function holding the TUI capture.
    pub fn tui_test_name(&self) -> String {
        format!("docs_screenshot_{}", self.name.replace('-', "_"))
    }
}

/// Scenarios whose TUI capture runs on Linux only. `collector-upgrade` shows
/// the dialog offering the release resource collector, which is published for
/// Linux alone, so the TUI offers nothing to capture on another host.
pub const LINUX_ONLY_TUI: &[&str] = &[
    "collector-upgrade",
    // PRD #2662 M9a: staged with the agent-host processes and the daemon
    // replacement the Linux-only Substrate restart tests use.
    "substrate-start-failed",
    "substrate-ended",
    "substrate-restart-unconfirmed",
    "substrate-kept-sandbox",
    // The capture restarts each role's direct host, whose command line it
    // reads from `/proc`.
    "substrate-team-link-lost",
    // PRD #2662 M9b: each opens a deck through the agent's direct host of a
    // cluster deck without a cluster, and a stand-in `kubectl`.
    "cluster-deck-open",
    "cluster-deck-forward-lost",
    // PRD #2662 M9e: opened over the deck's link, as `cluster-deck-open` is.
    "cluster-deck-actions",
    "cluster-deck-remove",
    "cluster-deck-remove-short",
    "cluster-deck-removed",
    "cluster-deck-upgrade",
    "cluster-deck-upgrade-all",
    "cluster-deck-credentials",
    "cluster-deck-credentials-confirm",
    "cluster-deck-refused-agent-pane",
];

/// Every scenario, in `--list` order.
pub const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "dashboard",
        description: "The agent list with four agents in mixed states — the TUI dashboard (card column beside the focused agent's pane) and the desktop Dashboard.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "dashboard-empty",
        description: "The agent list with no agents running — each client's empty state.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "antigravity-needs-input",
        description: "An Antigravity agent waiting for permission, with its reason beneath the status.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "pull-request-badge",
        description: "An agent with open pull request #1234 awaiting review, on its TUI card and desktop Dashboard row.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "dashboard-fleet",
        description: "The desktop Dashboard with agents grouped under two connected daemons.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "hero",
        description: "The landing page's and the README's pair of hero images (issue #2924), one made-up fleet. Desktop: the Dashboard across three daemons at 1241×1022, standalone agents above two on-demand orchestrations listed under their orchestrators with their worker instances. TUI: one of those orchestrations, Checkout retry, in its tab at 155×59 cells, the orchestrator's pane beside the cards of coder-1, coder-2, reviewer-1 and tester-1.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "deck-order-menu",
        description: "The desktop Dashboard across two daemons with the second one's ⋯ menu open: Move up, and Move down disabled because it is last, beside the drag handle left of each daemon's name (issue #2801).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "deck-order-drag",
        description: "The desktop Dashboard across two daemons while the second is dragged by its handle over the top of the first: the dragged daemon dimmed and a line where it will land (issue #2801).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "deck-order-moved",
        description: "The desktop Dashboard after Move up on the second daemon: it now heads the Dashboard, above Local daemon (issue #2801).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "dashboard-filter",
        description: "The desktop Dashboard across two daemons, filtered to working agents, with the filter line and Show all.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards",
        description: "The desktop Dashboard's Cards view as a tree: an orchestrator opened to show its two roles beside a standalone agent, three needing you, every card with its checkbox and its action icons in a tinted group, Go ahead on three and Merge it on one (PRD #2374, issue #2418, PR #2491 review).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-action-hover",
        description: "A card's Merge it icon hovered in the desktop Cards view: its tooltip with the action's label and the exact text it sends (PR #2491 review).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-select",
        description: "The desktop Cards view selecting agents for a batch: the orchestrator root (which selects its two roles) and a standalone agent ticked, and the selection bar at the foot of the Dashboard with its count, Go ahead, Close and Merge it in the action group, and Clear (issue #2399, PR #2491 review).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-select-edit",
        description: "The desktop selection bar with two cards on one daemon ticked: after the action group and set apart from it, the Edit card actions sliders button under the pointer (PR #2491, 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "table-row-menu",
        description: "The desktop Table view with the last row of a daemon's section open on its ⋯ menu: Show card and the card's main action, both in full (issue #2379).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-select-edit-menu",
        description: "The desktop selection bar with a card ticked on each of two daemons: Edit card actions open on its menu naming both daemons (PR #2491, 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-card-tab-terminal",
        description: "An agent's pane opened from its card in the desktop Cards view, on its Terminal tab: the agent at work in its terminal, and beside Terminal the Card tab with its bell, because the agent needs you (PR #2491 decision 2026-11-26).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-card-tab",
        description: "The same agent pane on its Card tab, in the terminal's place: the deck-checked status and pull request, the agent's summary, why it needs you, its question with two answers, and its action icons (PR #2491 decision 2026-11-26).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-card-tab-narrow",
        description: "The same Card tab in a 375-pixel window, scrolled to its Actions with Edit beside the heading (PR #2491 decision 2026-11-26).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch",
        description: "The desktop Cards view's batch confirmation of Go ahead for four selected agents: three included, each with the exact text it gets, and one skipped with its reason (issue #2399).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch-many",
        description: "A batch confirmation over every agent of a large tree: the included agents' first names and +N more, and the skipped agents folded into one line counting them by reason (PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch-texts",
        description: "The same large batch with two agents that worded their own Go ahead: each distinct text quoted with its source mark (catalog, agent says), the catalog text's long list of names folded behind +N more, and the heading counting the agents and the 3 different texts (PR #2491 audit K1).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch-texts-unseen",
        description: "The same confirmation in a 1440 by 500 window, the two texts the agents wrote below the fold: Send disabled with \"Scroll to see all 3 texts\" and Show next text beside it, until each text has been in view (PR #2491 audit K1).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch-many-expanded",
        description: "The same confirmation with the skipped line pressed: the skipped agents listed, grouped by reason (PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-batch-results",
        description: "The same batch after Send: each agent's outcome, two queued for the agent and one failed with the daemon's reason (issue #2399).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-press-no-answer",
        description: "One card's Go ahead sent from its review on a deck that never answered: the review reads \"No answer\", says the deck may still deliver it, and offers only Close (issue #2490).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-actions-editor",
        description: "The desktop Card actions editor, opened from the daemon's ⋯ menu and titled with its name: the form for a new action, Deploy it, with its text over two lines and its icon grid open on the rocket; the listed actions are below it (PRD #2374 decision 2026-11-24, PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-wrapped",
        description: "The desktop Cards view with two trees open in one row, each in its own box captioned with its root: a dispatcher whose orchestration is opened inside it, and one whose seven agents wrap into two rows, each row hanging from the spine by its own line (issue #2533).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-cards-daemon-menu",
        description: "A daemon's ⋯ menu on the desktop Dashboard, open on Card actions, with the cards right under the top bar (PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "dashboard-more-menu",
        description: "The desktop Dashboard's ⋯ menu, right of Refresh, open on Needs you only, with the count of agents that need you on the ⋯ (PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "dashboard-needs-you-chip",
        description: "Needs you only on in the desktop Dashboard's Table view: the Needs you only chip beside Filter, and only the agents that need you with the agents above them (PR #2491 decision 2026-11-25).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "new-agent",
        description: "The New Agent form with a project directory selected.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "new-agent-schedule",
        description: "The New Agent form with the schedule mode chosen: its field reads Authoring agent, with the hint that it is not the schedule's command (issue #2900).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "orchestration",
        description: "An active orchestration with planner and builder roles.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "on-demand-entry",
        description: "The TUI's New Agent form with the project's on_demand orchestration chosen under Mode and a name typed, before it is opened (PRD #929).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "on-demand-open",
        description: "An on_demand orchestration just opened, in both clients (PRD #929): only the orchestrator is listed, not the declared reviewer and coder roles.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "on-demand-instances",
        description: "Open instances of an on_demand orchestration's `reviewer` role (PRD #929): the TUI's tab with the reviewer-1 card idle and the reviewer-2 card working, and the desktop Dashboard's rows reviewer-1, reviewer-2 and reviewer-10, in number order.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "on-demand-crashed",
        description: "The desktop Dashboard with the reviewer-2 instance exited, its reason and last output in a row of its own beside the live reviewer-1 (PRD #929).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "on-demand-stop-control",
        description: "The Close button on the reviewer-2 instance's desktop Dashboard row, under the pointer (PRD #929).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "on-demand-stop-confirm",
        description: "That button pressed: the desktop's confirmation naming reviewer-2 (PRD #929).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "on-demand-stopped",
        description: "The desktop Dashboard after Close agent: reviewer-2's row is gone, and the orchestrator, reviewer-1 and reviewer-10 stay (PRD #929).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "on-demand-idle-left",
        description: "After a deck restart, an on_demand orchestration without the worker that was idle: the notice in the TUI's footer row and the desktop's corner says the orchestrator and reviewer-2 came back with their conversations and reviewer-1 was not brought back because it was idle (issue #2951).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "on-demand-close-confirm",
        description: "Ctrl+W on the reviewer-1 instance's card (PRD #929): the confirmation asks Close this instance only?",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "on-demand-closed",
        description: "The on_demand orchestration's tab after reviewer-1 is closed (PRD #929): the orchestrator and reviewer-2 stay open.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "generate-config",
        description: "The Generate .dot-agent-deck.toml confirmation, Yes and No, opened on one agent: in the TUI with `g` on its card beside its pane, on the desktop from the Generate config button in its pane's header.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "agent-messaging",
        description: "Planner and builder working with one queued inbox message each.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "inbox-attention",
        description: "A Pi card whose first prompt may not have reached the agent: the TUI with Deck messages open, the desktop app with the agent's pane listing it.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "agent-pane",
        description: "The desktop agent pane over the Dashboard.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "settings-daemons",
        description: "Desktop Daemons settings with one remote configured.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-list",
        description: "A registered deck in a cluster beside an ssh one: `dot-agent-deck remote list` in a terminal, with its context and namespace, and the desktop's Daemon selector open on it.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-open",
        description: "The deck in a cluster opened: `dot-agent-deck connect team-deck` in the TUI, and chosen in the desktop's Daemon selector, each listing its agents.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-no-kubectl",
        description: "The same deck on a computer without kubectl: what `dot-agent-deck connect` says in the terminal, and the desktop's banner with Reconnect.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-forward-lost",
        description: "The same deck after its kubectl port-forward failed: the TUI's lines below its button bar, and the desktop's banner with Reconnect, with what kubectl said.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-actions",
        description: "What can be done with the deck in a cluster: the ⋯ menu of its section on the desktop's Dashboard, with Upgrade, Upgrade decks in a cluster and Remove deck, and the TUI's help with the keys for them.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-remove",
        description: "Remove deck's question on the deck in a cluster: what it deletes, how many agents that is, and what is not deleted.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-remove-short",
        description: "The same question in a window too short for it: it says to make the window bigger, and cannot be confirmed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-removed",
        description: "The deck in a cluster removed: each step done, and what is left for a Substrate owner.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-upgrade",
        description: "Upgrade's question on the deck in a cluster: the warning about a deck another tool manages, and what it runs.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-upgrade-all",
        description: "Upgrade decks in a cluster: the same warning once, naming every deck in a cluster on this computer's list.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-credentials",
        description: "Change credentials, opened from Change install settings: the deck's own list, each row naming a Secret.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-credentials-confirm",
        description: "Applying the credentials list: the warning, and the whole new list, before anything changes.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-being-removed",
        description: "The Substrate settings of a deck that is being removed: Being removed, and what it means, above everything else.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "cluster-deck-refused-agent-pane",
        description: "Remove deck confirmed in a client that an agent's pane started: refused, and left to the person.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-entry",
        description: "Where the Substrate connection settings open: the TUI help naming `,`, and the desktop Settings with its Substrate section.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-settings",
        description: "The Substrate settings of a deck in a cluster: what its installation fixed, and whether each setting was set, has a default or comes with the deck, the agent image among them.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-edit",
        description: "Editing the image setting in the Substrate connection settings.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-saving",
        description: "The Substrate connection settings just after Save, before the daemon has answered: the edit can no longer be cancelled.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-unconfirmed",
        description: "The Substrate connection settings after a save whose answer was lost: the edit closed, the image not confirmed and perhaps saved, and the settings read back from the daemon.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-not-sent",
        description: "The Substrate connection settings after a save that could not be sent: the image not saved, and the edit still open with the typed value.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-unconfirmed-unreadable",
        description: "The Substrate connection settings after a save whose answer was lost and a reading of the settings that failed: both messages shown.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-check-pass",
        description: "The Substrate connection check passing every piece, the router included, against a fixture cluster.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-check-router-fail",
        description: "The Substrate connection check reaching the router and failing it on an unexpected answer, with its remedy.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-check-certificates",
        description: "The Substrate connection check passing with a warning: the deck's account may request certificates from the cluster.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-new-agent",
        description: "New agent on a deck in a cluster: the repository to start from, the agent's size with where each number comes from, and that Review shows what would run before anything starts.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-team-form",
        description: "New agent on a deck in a cluster asking for a team from the repository, with a task for its orchestrator.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-reading",
        description: "The deck reading the repository after Review, with Cancel.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-refused",
        description: "A repository the deck could not read: New agent says why, and nothing was started.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-review-new",
        description: "The review of a team no person approved yet: each role with its agent, command and credential, and what Start approves.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-branches",
        description: "Advanced in that review: how this start names the team's branches.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-review-news",
        description: "The review of an approved team that changed in a way that does not ask again, with Revoke trust beside Start.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-revoked",
        description: "The same review after Revoke trust: what that does, and the team new again.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-review-changed",
        description: "The review of a team whose command changed since a person approved it.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-waiting",
        description: "A start an agent asked for, waiting for a person: the dashboard counts it.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "repository-review-waiting",
        description: "The review of that waiting start, with Approve and Deny.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-pane",
        description: "An agent in Substrate at work, its card and pane wearing the Substrate badge.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-reconnecting",
        description: "The same agent while the deck reconnects to its sandbox: the badge reads Substrate · reconnecting.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-team",
        description: "A cluster deck's team, its three roles in Substrate: the orchestrator and the reviewer marked Substrate, and the coder, whose pane is open, Substrate · reconnecting.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-team-cards",
        description: "The same team on the desktop's Cards view, each role's card wearing its badge.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "substrate-team-card",
        description: "The same team's coder opened on its Card tab in the desktop app, the badge reading Substrate · reconnecting.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "substrate-team-starting",
        description: "The same team just started, before the deck has reached its roles' sandboxes: all read Substrate · starting.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-team-link-lost",
        description: "The same team after each role's sandbox host restarted, taking its agent with it: every role ended, each Exited card or row marked Substrate · link lost and saying its host restarted.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-team-asleep",
        description: "The same team with its reviewer idle and nobody viewing it: the deck put it to sleep, and its card reads Substrate · asleep beside the coder at work in Substrate.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-close",
        description: "Closing an agent in Substrate: the question says that its sandbox and everything in it will be deleted.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-close-team",
        description: "Closing a team started from a repository: the branches it leaves there, and the command that deletes them.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-where",
        description: "Add a deck's first step: where the new deck runs, Kubernetes cluster (Substrate) chosen, the agent that installs it, and Set it up by hand.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-settings",
        description: "Set it up by hand for a deck in a cluster, `team-deck` typed as its name: the fields, kubectl and helm found, and a deck already in the cluster with Add.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-custom-credential",
        description: "Set it up by hand with a credential the list does not name being typed: what it is for and its Secret.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-confirm",
        description: "Set it up by hand without a usable helm, `team-deck` with its size typed, after Prepare and show the command: what it writes in the cluster and on this computer, before it writes, with Write them and show the command and Back.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-check",
        description: "Set it up by hand after Check: a line for the cluster, Substrate, permission to install, storage, the name and a size, each passing.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-installing",
        description: "Set it up by hand while Install runs: check, prepare, helm and the deck's start done, each with what it did, and the deck being added to this computer.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-name-taken",
        description: "Set it up by hand after Install when another Helm release has the deck's name: refused before anything is written, asking for another name.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-unfinished",
        description: "Set it up by hand after Install when this deck's own earlier install is unfinished: refused, saying to wait, with the helm uninstall command that clears it.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-ready",
        description: "Set it up by hand once the install is done: team-deck is on this computer and ready, with Open it now.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "add-deck-opened",
        description: "After Open it now: the new deck in the cluster open in the client, with no agents yet; in the TUI, New agent is open on it and asks for a repository.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "change-install-settings",
        description: "Change install settings on a deck in a cluster: what the install fixed, read-only, and the agents' size to edit, with Ask an agent.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-blocked",
        description: "The substrate-team coder after its network refused two sites: its card or row reads Blocked: docs.rs (+1 more) and Substrate · blocked.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-blocked-help",
        description: "The TUI help naming b for the Blocked hosts list.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "substrate-blocked-cards",
        description: "The same coder on the desktop's Cards view, the Blocked line at the foot of its card.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "substrate-blocked-pane",
        description: "The same coder's pane in the desktop app, whose tile carries the Blocked line.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "substrate-blocked-list",
        description: "The coder's Blocked hosts list with its second site chosen, how often and when each was blocked, and both allows.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-blocked-long",
        description: "The same list with 40 sites, scrolled to the chosen 39th, and why an allow of it was refused, both in view.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-pending",
        description: "Allow for this agent just pressed in that list: the site is being allowed, and both allows wait for the answer.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-agent",
        description: "The list after Allow for this agent: docs.rs is allowed for this agent and no longer listed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-deck",
        description: "The list after Allow on this deck: docs.example.com is allowed on this deck and no longer listed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-refused",
        description: "The list after an allow the agent has no room for: why docs.rs was not allowed, the site still listed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-still-updating",
        description: "The list after an allow the cluster has not finished writing: docs.rs is still being allowed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-allow-deck-missed",
        description: "The reviewer's list after Allow on this deck while the cluster refused the coder's update: the site was added and the coder was not updated.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-network-not-updated",
        description: "The dashboard after that allow: the coder's card or row reads Network not updated.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-network-not-updated-cards",
        description: "The same coder on the desktop's Cards view, Network not updated at the foot of its card.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "substrate-network-note",
        description: "The coder's Blocked hosts list opened from Network not updated: why, and when the deck tries again.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-credentials",
        description: "The Substrate connection settings with the credentials the deck was installed with, set at install, and network.allow saved.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-check-credentials",
        description: "The Substrate connection check with its Credentials line passing and its Snapshots note.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-check-credentials-fail",
        description: "The Substrate connection check failing its Credentials line, with what to ask the cluster's admin.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-start-failed",
        description: "An agent in Substrate whose start failed for good: its pane and card read `Substrate · start failed`, with `Did not start:` and the cluster's reason.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-ended",
        description: "An agent in Substrate that exited by itself: its card and pane read `Substrate · ended`, with `Ended:`, why, and that its sandbox was kept until the agent is closed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-restart-unconfirmed",
        description: "An agent in Substrate after the deck restarted: its TUI card and desktop pane header say DOT Deck restarted and name the messages sent before it that the agent had not confirmed.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-kept-sandbox",
        description: "The Substrate connection settings naming a sandbox the deck kept when its agent ended, and why, with what to do: close the agent.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "substrate-not-deleted",
        description: "The Substrate connection settings naming a closed agent whose sandbox could not be deleted, and that DOT Deck tries again each time it starts.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck",
        description: "The desktop Dashboard of several daemons scrolled to its foot, with the Add a deck button below the last daemon.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-picker",
        description: "The desktop Add a deck dialog with Claude Code, Codex and OpenCode installed and no default command, on Kubernetes cluster (Substrate): one button per agent and Other…, Codex pre-selected from the last time.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-starting",
        description: "The desktop Add a deck dialog just after Start the agent, with only Codex installed and Another machine (SSH) chosen: Starting the agent… naming `codex` and the home directory, until the agent has stayed up.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-single",
        description: "The desktop app once Add a deck, with only Codex installed and Another machine (SSH) chosen, has started Codex and it stayed up: the dialog gone and the briefed add a deck agent's pane open on this machine's daemon.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-none",
        description: "The desktop Add a deck dialog on Another machine (SSH) when no supported agent is installed: the explanation, the Install an agent link, `dot-agent-deck remote add` as the manual route, and Other….",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-other",
        description: "The desktop Add a deck dialog with Claude Code, Codex and OpenCode installed and Other… chosen, `devbox run claude` typed as the command.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-agent",
        description: "The TUI right after `dot-agent-deck remote setup` started an add a deck agent on its daemon: its `add a deck` card, and its pane, opened with `1`, showing the briefing the deck delivered, printed by a stand-in agent.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "add-deck-added-settings",
        description: "Desktop Settings → Daemons once Add a deck has registered `staging` (dev@staging.example), selected with its name and address.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "add-deck-added",
        description: "The desktop Dashboard once Add a deck has registered `staging`: this machine with the idle add a deck agent, and the staging daemon below it, answering with no agents.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "remote-add-cli",
        description: "A terminal running the real `dot-agent-deck remote add staging dev@staging.example --service --no-install` and `remote test staging` against a sandbox host played by a stand-in ssh: the service unit, the `deck at` line, and Reachable.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "upgrade-all",
        description: "The desktop Upgrade all daemons dialog over the upgrade fleet, stopped at the busy remote daemon's own restart question, with the other remote waiting its turn below and Keep current daemon and Restart now.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "daemon-upgrade",
        description: "The desktop Upgrade dialog for a remote daemon on an older release, stopped at the restart question that names the agents a restart would stop, with Keep current daemon and Restart now.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "self-upgrade",
        description: "The upgrade dialog open at its first question, one release behind v0.47.0: in the TUI, the footer's update badge naming the CLI and this CLI's plan as a downloaded binary, saying the running daemon is not restarted; on the desktop, the Dashboard with the app's newer-release banner and the rail's upgrade button, and the plan for the app from a .dmg.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "local-cli-upgrade",
        description: "The desktop Dashboard with the app current and a Homebrew CLI one release behind v0.47.0: no app-wide banner, Upgrade on the Local daemon section, and the dialog it opens with the CLI's plan, saying the daemon is not restarted, at its question.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "collector-upgrade",
        description: "The TUI as a current v0.47.0 CLI whose release resource collector beside it is one release behind: the footer's badge naming the collector, and the upgrade dialog it opens with the collector's own plan at its question, saying the CLI is left as it is (issue #2465).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "local-collector-upgrade",
        description: "The desktop Dashboard with the app and a downloaded Linux CLI current and the release resource collector beside the CLI one release behind: no app-wide banner, Upgrade the resource collector on the Local daemon section, and the dialog it opens with the collector's plan at its question (issue #2465).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-items",
        description: "The desktop Dashboard's Fleet view (experimental) with a dispatcher's view of three Items, a pull request, an issue and main's CI, each with the deck's checked title and badge, a summary, a recommendation, its buttons and Details, collapsed, and the Message the dispatcher field below (issue #2616).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-item-details",
        description: "The same Fleet view with the pull request Item's Details pressed, showing its timeline under it (issue #2616).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-reference-hover",
        description: "The same Fleet view with the pull request's checked reference under the pointer and keyboard focus: its title and badge are the button that opens it in the app's browser (issue #2616).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-reference-browser",
        description: "The app's own browser on pull request #412, opened by clicking its reference on the Fleet view (issue #2616).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-pressed",
        description: "The same Fleet view after Merge #412 was pressed: Merge #412 marked pressed and Hold #412 beside it held until the dispatcher's next view, the other Items' buttons usable, and the press's receipt (issue #2616).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-message-sent",
        description: "The Message the dispatcher field under the Fleet view after a message was sent: the field empty and ready for another, the receipt under it with the time it was sent, that it was typed into the dispatcher's input box and that it was delivered, and the line the deck adds to every press (issues #2616, #2620).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-press-waiting",
        description: "The Fleet view after Merge #412 was pressed while the dispatcher was working: the press waits, its line saying it is typed into the dispatcher's input box and waits because the dispatcher is busy, with a Cancel (issue #2620).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-press-delivered",
        description: "The same press once the dispatcher was idle again and took it: its line reads Delivered, and Cancel is gone (issue #2620).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page",
        description: "The Fleet view (experimental) with a page the dispatcher designed in HTML for release day: a headline, the two decisions waiting on the user with their buttons, the merge queue in order and the units at work, in the app's colours, full width, under the deck's line saying the view was composed 2m ago, with the deck's own badges for pull request #412 and the unit at work filled in and the Message the dispatcher box docked under it (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-switch",
        description: "The desktop Dashboard's Table with the Table | Cards | Fleet switch beside it, before Fleet (experimental) is pressed (issue #2953).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-update-requested",
        description: "Fleet just opened on a page three hours old: the last page stays on screen, and the deck's line above it says 3h ago and update requested with the time (issue #2953).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-hover",
        description: "The same page with Merge #412 under keyboard focus (the pointer shows the same): the dock under the page shows the exact prompt the button sends, before it is pressed (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-review",
        description: "The same page after Merge #412, a button the page marks for review, was pressed: nothing is sent yet, and the deck's own confirm step in the dock, outside the page, shows the exact text with Send this text and Cancel (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed",
        description: "The same page after Merge #412 was confirmed and sent while the dispatcher was working: the button itself shows the hourglass in the waiting colour, with no words on it, Hold, the other choice of its decision, is held, and the dock says the press waits, with the exact text that went out and a Cancel (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-hover",
        description: "The same waiting Merge #412 under keyboard focus: the Sends to box says why the press waits (the dispatcher is busy), above the exact text it sent (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-needs-you",
        description: "Start a fix pressed while the user has text in the dispatcher's input box: the button shows the alert icon with an amber edge and says \"You have text in its input box\" on itself, because only the user can clear it (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-working",
        description: "Start a fix delivered while the dispatcher works on it, before it has updated its page: the button shows the turning gear in the accent colour, with no words on it (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-working-update",
        description: "The dispatcher answered Start a fix with a section update that writes \"Working on it: reproducing the rounding failure on main\" next to the button, not in it; it is still working, so the button keeps its turning gear beside that line (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-asking",
        description: "Start a fix delivered, then the dispatcher stopped at a question in its pane: the button shows the alert icon with an amber edge and says \"The dispatcher is asking you something in its pane\" (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-finished",
        description: "The dispatcher worked on Start a fix and went idle without updating its page: the button shows the check in circling arrows, grey, and says Finished without an update: press Refresh (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-not-sent",
        description: "Start a fix not sent because the text was left in the dispatcher's input box: the button shows the red cross and says Not sent, and the dock under the page says why (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-pressed-not-confirmed",
        description: "Start a fix typed into the dispatcher's input box, but the deck could not confirm that it was taken: the button shows the question mark with an amber edge and says Not confirmed, and the press's line in the dock reads Typed, not confirmed with its I checked, clear this button (PRD #2737, issue #2876).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-page-open-agent",
        description: "The agent's pane open over Fleet after the page's Open its pane was pressed, a button whose target is that unit's agent (agent:2) (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-replies",
        description: "The same page with the dispatcher's two replies from Fleet beside the Message the dispatcher box, oldest first and newest last (PRD #2737).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "fleet-view-message-keys",
        description: "The Message the dispatcher box under the page with a two-line draft, and the line under it saying Enter sends and Shift+Enter adds a line (issue #2735).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-card-tab-press-waiting",
        description: "Contract review's Card tab at Sent from this card: an answer pressed while the agent is working waits to be typed into its input box, with its reason and a Cancel (issue #2620).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-card-review-full-text",
        description: "The review an answer the agent worded opens from its Card tab: the whole text it sends, nothing cut, with Send (issue #2620).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "schedules",
        description: "The TUI Schedules manager with one configured task.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "schedule-edit",
        description: "The TUI's Edit Schedule form for an OpenCode schedule with no default_command set: the Authoring agent field offers opencode (issue #2900).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "help",
        description: "The TUI keyboard shortcut help overlay.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "whats-new-hint",
        description: "The TUI's footer after an upgrade from v0.52.4 to v0.53.0: the What's new hint with its [What's new W] and [Dismiss H] buttons above the button bar (PRD #2905).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "whats-new-list",
        description: "The TUI's What's new list opened with W after an upgrade from v0.52.4: a sample v0.53.0 removal first, under Removed, naming what to use instead, the new item under New and changed, and [Ask your agent a] for the whole list beside [Dismiss H] (PRD #2905).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "host-metrics",
        description: "The host of a deck: the TUI's Host of this deck overlay and the desktop Dashboard's Host button opened, for one fixed sample.",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "restart-notice",
        description: "The deck restarted while the client was attached: the notice naming the two agents the restart stopped, api-fix and docs-review, in the TUI's footer row and the desktop's corner notice, over a deck now running none; the desktop's preview daemon also lists interrupted work, so its notice adds that line with a Show button (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "interrupted-work",
        description: "What a deck restart left behind: the Interrupted work list, opened with `I` in the TUI and from the dashboard banner in the desktop app, listing a dispatched unit, an orchestration and a plain agent under Other agents (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "auto-restore-notice",
        description: "The daemon brought its agents back on its own after a restart: the notice in the TUI's footer row and the desktop's corner says which came back with their conversations and which started over (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "launcher-warning",
        description: "An agent started by its full path rather than its name: its TUI card and its desktop dashboard row say it won't come back after a restart because it was started outside the deck's launcher, beside an agent started by its name with no warning (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "launcher-warning-pane",
        description: "The same agent, started by its full path, opened from its dashboard row in the desktop app: its pane's header says it won't come back after a restart because it was started outside the deck's launcher (PRD #1790). Desktop only: the TUI shows the card beside its open pane, in `launcher-warning`.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "auto-restore-held",
        description: "The deck stopped unexpectedly soon after it last brought agents back, so this start brought none back: the notice saying so, in both clients (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "send-saved-task",
        description: "A dispatched unit the restart started over, its saved task not yet sent: the TUI's notice telling you to press T on its selected card, and the desktop row's Send saved task button (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "send-saved-task-sent",
        description: "The same unit after Send saved task: `Saved task sent.` in the TUI's status line and on the desktop row, whose button is then disabled (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "restart-forecast",
        description: "What becomes of each agent after a restart, before it happens: the TUI's quit dialog under Stop, and the desktop's Upgrade restart question (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "restart-forecast-launcher",
        description: "An agent started by its full path in the restart forecast: the TUI's quit dialog under Stop and the desktop's Upgrade restart question say it will not come back because it was started outside the deck's launcher, beside an agent started by its name that comes back with its conversation (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "restart-forecast-launcher-upgrade-button",
        description: "Where the desktop's restart question starts: the dashboard with an agent started by its full path on dev@build-box, its row's launcher warning and that daemon's Upgrade button, before it is pressed (PRD #1790). Desktop only: the TUI asks on quit, under Stop.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "restart-forecast-launcher-upgrade-confirm",
        description: "Upgrade pressed on that daemon: the dialog's first step, saying what Upgrade installs and that each running agent is shown before anything is stopped, with Cancel and Upgrade; pressing Upgrade leads to `restart-forecast-launcher` (PRD #1790). Desktop only.",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "stop-refusal-launcher",
        description: "Stop refused because an agent started by its full path would not come back: the TUI's Stop and the desktop's Stop daemon show the `Stop refused` dialog with that agent's line, that it was started outside the deck's launcher, and `dot-agent-deck daemon stop --force` (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "stop-refusal",
        description: "Stop refused because an agent would start over or not come back: the same `Stop refused` dialog in the TUI's Stop and the desktop's Stop daemon, with the daemon's reason, each agent's line and `dot-agent-deck daemon stop --force` (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "team-restore",
        description: "A team the daemon brought back on its own after a restart: the TUI's orchestration tab with `orchestrator`, `coder` and `reviewer` back in their seats, and the desktop dashboard's rows for the same three; each client's restart notice says the orchestrator came back with its conversation and the two workers, idle between tasks, started over in their seats (PRD #1790).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "saved-team-undecided",
        description: "A saved team the deck did not start again because it could not tell whether the daemon is bringing it back: the TUI's status line naming it and pointing to Interrupted work (PRD #1790). TUI only: the saved session is the TUI's.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "saved-team-undecided-exit",
        description: "The same saved team after quitting the TUI: the full warning it prints on exit, saying why the team was not started again and to look for it in Interrupted work (PRD #1790). TUI only.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "saved-team-kept",
        description: "Saved teams the TUI could not start now and keeps for a later start, as its exit warnings list them: a missing folder, a missing and an unreadable configuration, an approval that could not be checked, and a start refused before anything ran (PRD #1790). TUI only.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "saved-team-removed",
        description: "Saved teams the TUI removed from the saved session, as its exit warnings list them: one gone from its configuration, one whose roles changed, and one whose start failed after part of it had started (PRD #1790). TUI only.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "saved-team-later-start",
        description: "A saved team held back at one start opens at the next, once the daemon's list says it is not bringing it back: one tab, each role in its seat (PRD #1790). TUI only.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "project-trust",
        description: "Review project commands for the orchestration `team`, changed since it was approved: `coder` changed, `tester` new, `reviewer` removed — opened from New Agent on what changed, in both clients (PRD #1885, issue #2936).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "project-trust-full-text",
        description: "The `project-trust` review switched to every role's full text: `f` in the TUI, Full text in the desktop app (issue #2936).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "star-prompt",
        description: "The star reminder at startup, on a launch it shows at, in both clients: the TUI's star prompt and the desktop app's Enjoying DOT Deck? dialog over an empty dashboard (PRD #2174).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "startup-notice",
        description: "The startup notice with a sample text, in both clients: Notice from DOT Deck over an empty dashboard, a heading, emphasis, a list, inline code and a link, with Dismiss and Don't show again (PRD #2974).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "whats-new",
        description: "The desktop app's What's new dialog at startup after an upgrade from v0.52.4: a sample v0.53.0 removal first, under Removed, naming what to use instead, then the new item under New and changed, and one Ask your agent for the whole list beside Dismiss (PRD #2905).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "whats-new-ask",
        description: "The New agent form What's new's Ask your agent opens, titled Ask your agent about what's new: only Command, filled in with the daemon's default agent, ready to create (PRD #2905).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "whats-new-settings",
        description: "Settings → What's new in the desktop app, with Show what's new, which reopens the list after it was dismissed (PRD #2905).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "whats-new-reopened",
        description: "The desktop What's new dialog reopened from Settings → What's new with Show what's new, Settings closed behind it (PRD #2905).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-permission-prompt",
        description: "The one-time Let agents stop the deck? question an agent's daemon stop raised, in both clients: the pane and folder that asked, the warning, and Keep it to me (focused) beside Let agents stop the deck (PRD #1886).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "agent-permission-too-small",
        description: "The TUI's Let agents stop the deck? question in a terminal shrunk to 40 columns by 6 rows, too small for its labels, both choices and the key hints: the Enlarge the terminal to answer. notice and Esc decide later instead of a partial question (PR #2733 audit P2).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "agent-permission-long-labels",
        description: "The desktop's Let agents stop the deck? question from a pane whose name and folder are as long as it shows, in wide characters: the deck line, each label cut on its own line, and the warning and both choices in place (PRD #1886).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-permission-small-window",
        description: "The desktop's Let agents stop the deck? question in the smallest window the app allows, 1024 by 680, at zoom 3.0 (341 by 226 CSS pixels): the compact layout shows the deck, pane and folder lines and both choices whole, the choices after the lines rather than over them, with Keep it to me focused (PR #2733 audit P2).",
        clients: &[Client::Desktop],
    },
    Scenario {
        name: "agent-permission-kept",
        description: "Right after Keep it to me (`k`), in both clients: the question closed and the TUI's status line, or the desktop's toast, saying stopping the deck stays with the user (PRD #1886).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "agent-permission-allow-focused",
        description: "The Let agents stop the deck? question after `Tab`, in both clients: Let agents stop the deck has the focus, not yet chosen (PRD #1886).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "agent-permission-allowed",
        description: "Right after Let agents stop the deck (`a`), in both clients: the question closed and the TUI's status line, or the desktop's toast, saying agents may now stop the deck (PRD #1886).",
        clients: &[Client::Tui, Client::Desktop],
    },
    Scenario {
        name: "live-rename-entry",
        description: "A sandbox agent named Checkout review on the TUI dashboard, with the footer's [Rename r] before any rename (PR #2660).",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "live-rename-edit",
        description: "The TUI's Rename editor holding a new name, Payment API review, beside [Save] and [Cancel], not yet saved.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "live-rename-received",
        description: "The TUI card after a second client of the sandbox daemon renamed the agent Payment API review, with no key sent to the TUI.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "live-rename-clear",
        description: "The TUI's Rename editor emptied after that rename: saving it would clear the name.",
        clients: &[Client::Tui],
    },
    Scenario {
        name: "live-rename-cleared",
        description: "The TUI card under its default name after the second client cleared the agent's name.",
        clients: &[Client::Tui],
    },
];

/// Look a scenario up by name.
pub fn find(name: &str) -> Option<&'static Scenario> {
    SCENARIOS.iter().find(|s| s.name == name)
}

/// Every `docs_screenshot_<x>` test function named in `source`, as `<x>`.
pub fn tui_captures_in(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in source.lines() {
        let line = line.trim_start();
        let Some(rest) = line.strip_prefix("fn docs_screenshot_") else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        found.push(name);
    }
    found
}

/// Every `desktopScenario("<x>"` call in `source`, as `<x>`.
pub fn desktop_captures_in(source: &str) -> Vec<String> {
    const CALL: &str = "desktopScenario(\"";
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find(CALL) {
        rest = &rest[at + CALL.len()..];
        if let Some(end) = rest.find('"') {
            found.push(rest[..end].to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn repo_file(relative: &str) -> String {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::read_to_string(root.join(relative))
            .unwrap_or_else(|e| panic!("read {relative}: {e}"))
    }

    #[test]
    fn names_are_unique_kebab_case_and_every_scenario_has_a_client() {
        let mut seen = BTreeSet::new();
        for s in SCENARIOS {
            assert!(seen.insert(s.name), "duplicate scenario {}", s.name);
            assert!(!s.clients.is_empty(), "{} has no client", s.name);
            assert!(
                !s.name.is_empty()
                    && s.name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    && !s.name.starts_with('-')
                    && !s.name.ends_with('-'),
                "{} is not kebab-case",
                s.name
            );
        }
    }

    #[test]
    fn file_and_test_names_follow_the_convention() {
        let s = find("dashboard-empty").unwrap();
        assert_eq!(s.image_file(Client::Tui), "dashboard-empty-tui.png");
        assert_eq!(s.image_file(Client::Desktop), "dashboard-empty-desktop.png");
        assert_eq!(s.tui_test_name(), "docs_screenshot_dashboard_empty");
        assert_eq!(Client::parse("tui"), Some(Client::Tui));
        assert_eq!(Client::parse("gui"), None);
    }

    #[test]
    fn a_paired_run_names_one_file_per_theme_and_a_single_run_keeps_the_old_name() {
        let s = find("dashboard").unwrap();
        assert_eq!(
            s.themed_image_file(Client::Tui, Theme::Light, Naming::Paired),
            "dashboard-tui-light.png"
        );
        assert_eq!(
            s.themed_image_file(Client::Desktop, Theme::Dark, Naming::Paired),
            "dashboard-desktop-dark.png"
        );
        for theme in Theme::ALL {
            assert_eq!(
                s.themed_image_file(Client::Desktop, theme, Naming::Single),
                "dashboard-desktop.png"
            );
        }
        assert_eq!(Theme::parse("light"), Some(Theme::Light));
        assert_eq!(Theme::parse("dark"), Some(Theme::Dark));
        assert_eq!(Theme::parse("system"), None);
    }

    #[test]
    fn the_scanners_find_what_they_are_meant_to() {
        let rust =
            "#[test]\n#[ignore = \"x\"]\nfn docs_screenshot_dashboard_empty() {}\nfn other() {}\n";
        assert_eq!(tui_captures_in(rust), vec!["dashboard_empty"]);
        let ts = "desktopScenario(\"dashboard\", async () => {});\n  desktopScenario(\"b-c\", f);";
        assert_eq!(desktop_captures_in(ts), vec!["dashboard", "b-c"]);
    }

    #[test]
    fn the_collector_scene_is_captured_in_the_tui_on_linux_only() {
        let s = find("collector-upgrade").unwrap();
        assert_eq!(
            s.captures_on_this_host(Client::Tui),
            cfg!(target_os = "linux")
        );
        assert!(!s.captures_on_this_host(Client::Desktop));
        for name in LINUX_ONLY_TUI {
            assert!(find(name).is_some_and(|s| s.has(Client::Tui)), "{name}");
        }
        let dashboard = find("dashboard").unwrap();
        assert!(dashboard.captures_on_this_host(Client::Tui));
        assert!(dashboard.captures_on_this_host(Client::Desktop));
    }

    /// The registry and the TUI capture file name the same scenarios.
    #[test]
    fn every_tui_scenario_has_exactly_one_capture_and_vice_versa() {
        let captured: Vec<String> = tui_captures_in(&repo_file(TUI_CAPTURE_FILE));
        let captured_set: BTreeSet<_> = captured.iter().cloned().collect();
        assert_eq!(
            captured.len(),
            captured_set.len(),
            "a TUI capture is defined twice"
        );
        let registered: BTreeSet<String> = SCENARIOS
            .iter()
            .filter(|s| s.has(Client::Tui))
            .map(|s| s.name.replace('-', "_"))
            .collect();
        assert_eq!(
            registered, captured_set,
            "SCENARIOS and {TUI_CAPTURE_FILE} disagree"
        );
    }

    /// The registry and the desktop capture file name the same scenarios.
    #[test]
    fn every_desktop_scenario_has_exactly_one_capture_and_vice_versa() {
        let captured = desktop_captures_in(&repo_file(DESKTOP_CAPTURE_FILE));
        let captured_set: BTreeSet<_> = captured.iter().cloned().collect();
        assert_eq!(
            captured.len(),
            captured_set.len(),
            "a desktop capture is defined twice"
        );
        let registered: BTreeSet<String> = SCENARIOS
            .iter()
            .filter(|s| s.has(Client::Desktop))
            .map(|s| s.name.to_string())
            .collect();
        assert_eq!(
            registered, captured_set,
            "SCENARIOS and {DESKTOP_CAPTURE_FILE} disagree"
        );
    }
}

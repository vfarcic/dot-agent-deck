import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { expect, type FrameLocator, type Locator, type Page } from "@playwright/test";

import type { WhatsNewNotes } from "../src/lib/whatsNew";
import type { AgentStatus, FleetDispatcher } from "../src/types";
import { desktopScenario, SHOT_OPTIONS } from "./support";

/** The string constant `name` of a Rust file, so an image cannot show words the deck no longer says. */
function rustString(file: string, name: string): string {
  const match = readFileSync(resolve("..", file), "utf8").match(new RegExp(`pub const ${name}: &str =\\s*"([^"\\\\]*)";`));
  if (match === null) throw new Error(`${file} has no ${name}`);
  return match[1];
}
const LAUNCHER_MISSING_REASON = rustString("src/launch_mark.rs", "LAUNCHER_MISSING_REASON");
const FORECAST_OUTSIDE_LAUNCHER = rustString("src/interrupted_work.rs", "FORECAST_OUTSIDE_LAUNCHER");

/** The one string literal of a Rust file that starts with `opening`, its `{…}` filled in from `values` in order. */
function rustFormat(file: string, opening: string, values: string[]): string {
  const literals = [...readFileSync(resolve("..", file), "utf8").matchAll(/"([^"\\\n]*)"/g)].map((match) => match[1]).filter((text) => text.startsWith(opening));
  if (literals.length !== 1) throw new Error(`${file} has ${literals.length} strings that start with ${opening}`);
  const left = [...values];
  const text = literals[0].replace(/\{[^}]*\}/g, () => left.shift() ?? "");
  if (left.length > 0 || (literals[0].match(/\{[^}]*\}/g)?.length ?? 0) !== values.length) throw new Error(`${literals[0]} does not take ${values.length} values`);
  return text;
}

/**
 * The desktop half of the docs screenshots (issue #1322): the production web
 * build in fixture mode — no daemon, no agent, no credential. Each scenario
 * name must also be in `xtask/screenshots/src/scenarios.rs`.
 */

/** Load a fixture state and open the agent dashboard through its rail control. */
async function overview(page: Page, state: "docs" | "docs-fleet" | "docs-hero" | "docs-added" | "docs-pr" | "docs-generate" | "docs-restart" | "empty", query = ""): Promise<void> {
  await page.goto(`/?fixture=1&state=${state}${query}`);
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
}

// The same four agents, in the same states, the TUI `dashboard` image shows —
// the fixture's `docs` state, never the shared `connected` one.
desktopScenario("dashboard", async (page) => {
  await overview(page, "docs");
  await expect(page.locator(".overview-row")).toHaveCount(4);
});

desktopScenario("dashboard-empty", async (page) => {
  await overview(page, "empty");
  await expect(page.getByTestId("overview-first-run")).toBeVisible();
});

// The same synthetic permission stop as the TUI capture: one Antigravity
// agent, with its own wording beneath the tile's Needs Input status.
// Use xterm's supported DOM renderer: the sandbox's headless WebGL canvas
// stays blank, or is drawn at the wrong scale, even when its buffer holds the
// agent's output.
async function useDomTerminal(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const getContext = HTMLCanvasElement.prototype.getContext;
    Object.defineProperty(HTMLCanvasElement.prototype, "getContext", {
      value(...args: unknown[]) {
        if (typeof args[0] === "string" && args[0].includes("webgl")) return null;
        return Reflect.apply(getContext, this, args);
      },
    });
  });
}

desktopScenario("antigravity-needs-input", async (page) => {
  await useDomTerminal(page);
  await page.goto("/?fixture=1&state=docs-antigravity");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByRole("row", { name: "Open probe agent" }).click({ position: { x: 4, y: 4 } });
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  const tile = page.getByTestId("agent-tile-antigravity");
  await expect(tile).toBeVisible();
  await expect(tile.getByTestId("status-reason-1")).toHaveText("Approve Bash: rm -f probe.txt");
  await expect(tile.getByText("needs input", { exact: true })).toBeVisible();
  await expect(tile.getByTestId("question-badge-1")).toBeVisible();
  await expect(tile.getByTestId("question-badge-1")).toContainText("QUESTION");
  await expect(tile.locator(".xterm-rows")).toContainText("Esc to cancel");
});

desktopScenario("pull-request-badge", async (page) => {
  await overview(page, "docs-pr");
  await expect(page.locator(".overview-row")).toHaveCount(1);
  const badge = page.getByTestId("overview-pr-badge");
  await expect(badge).toHaveAccessibleName("Pull request #1234: open, review required; CI: 24 passing");
  await expect(badge).toHaveAttribute("data-pr-state", "open");
  await expect(badge).toHaveAttribute("data-pr-checks", "passing");
  await expect(badge).toHaveAttribute("data-pr-review", "review_required");
});

desktopScenario("dashboard-fleet", async (page) => {
  await overview(page, "docs-fleet");
  await page.getByTestId("deck-selector-toggle").click();
  await page.getByTestId("deck-selector-option-all").click();
  await expect(page.getByTestId("deck-selector-current")).toHaveText("All daemons");
  await expect(page.getByTestId("daemon-group")).toHaveCount(2);
  await expect(page.getByTestId("overview-count-decks")).toContainText("2/2");
  await expect(page.locator(".overview-row")).toHaveCount(6);
  await expect(page.getByText("API implementation", { exact: true })).toBeVisible();
});

// Issue #2924 — the landing page's hero: the Dashboard across all three
// daemons of the `docs-hero` state, at the hero's 2482×2044 pixels (1241×1022
// CSS pixels at the config's scale factor of 2). The TUI attaches to one
// daemon at a time, so its `hero` shows one of these orchestrations, Checkout
// retry, in its tab instead.
desktopScenario("hero", async (page) => {
  await page.setViewportSize({ width: 1241, height: 1022 });
  await overview(page, "docs-hero");
  await page.getByTestId("deck-selector-toggle").click();
  await page.getByTestId("deck-selector-option-all").click();
  await expect(page.getByTestId("deck-selector-current")).toHaveText("All daemons");
  await expect(page.getByTestId("daemon-group")).toHaveCount(3);
  await expect(page.getByTestId("overview-count-decks")).toContainText("3/3");
  await expect(page.locator(".overview-row")).toHaveCount(18);
  await expect(page.getByText("coder-2", { exact: true })).toBeVisible();
  await page.evaluate(() => window.scrollTo(0, 0));
});

// Issue #2801 — desktop-only: the TUI attaches to one daemon at a time, so a
// Dashboard of several daemons, and their order, exists only here. The same
// two daemons as `dashboard-fleet`; each scene starts with no saved order.
async function allDaemons(page: Page): Promise<Locator> {
  await overview(page, "docs-fleet");
  await page.getByTestId("deck-selector-toggle").click();
  await page.getByTestId("deck-selector-option-all").click();
  const groups = page.getByTestId("daemon-group");
  await expect(groups).toHaveCount(2);
  await expect(groups.first()).toContainText("Local daemon");
  return groups;
}

// The second daemon's ⋯ menu opened: Move up, and Move down disabled because
// it is already last. The drag handle sits left of each daemon's name.
desktopScenario("deck-order-menu", async (page) => {
  const groups = await allDaemons(page);
  const second = groups.nth(1);
  await second.scrollIntoViewIfNeeded();
  await second.getByTestId("daemon-more").click();
  await expect(page.getByTestId("daemon-move-up")).toBeEnabled();
  await expect(page.getByTestId("daemon-move-down")).toBeDisabled();
});

// The second daemon dragged by its handle over the upper half of the first:
// the dragged section dims and a line marks where it will land.
desktopScenario("deck-order-drag", async (page) => {
  const groups = await allDaemons(page);
  const handle = groups.nth(1).getByTestId("daemon-drag-handle");
  const transfer = await page.evaluateHandle(() => new DataTransfer());
  await handle.dispatchEvent("dragstart", { dataTransfer: transfer });
  await expect(groups.nth(1)).toHaveClass(/is-dragged/);
  const box = await groups.first().boundingBox();
  if (!box) throw new Error("the first daemon's section has no box");
  await groups.first().dispatchEvent("dragover", { dataTransfer: transfer, clientY: box.y + 4 });
  await expect(groups.first()).toHaveAttribute("data-drop", "before");
  await page.evaluate(() => window.scrollTo(0, 0));
});

// After Move up on the second daemon: it now heads the Dashboard, and stays
// there across a Refresh and a restart.
desktopScenario("deck-order-moved", async (page) => {
  const groups = await allDaemons(page);
  await groups.nth(1).getByTestId("daemon-more").click();
  await page.getByTestId("daemon-move-up").click();
  await expect(groups.first()).not.toContainText("Local daemon");
  await expect(groups.nth(1)).toContainText("Local daemon");
  await page.evaluate(() => window.scrollTo(0, 0));
});

// Issue #1496 — desktop-only: the TUI's dashboard has no filter. The same two
// daemons as `dashboard-fleet`, filtered to Working through the Filter menu.
desktopScenario("dashboard-filter", async (page) => {
  await overview(page, "docs-fleet");
  await page.getByTestId("deck-selector-toggle").click();
  await page.getByTestId("deck-selector-option-all").click();
  await expect(page.getByTestId("daemon-group")).toHaveCount(2);
  await page.getByTestId("dashboard-filter-toggle").click();
  await page.getByTestId("dashboard-filter-statuses-working").check();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("dashboard-filter-menu")).toHaveCount(0);
  await expect(page.getByTestId("dashboard-filter-line")).toContainText("Working");
  await expect(page.getByRole("button", { name: "Show all" })).toBeVisible();
});

// The Filter menu open, with the agents it lists.
desktopScenario("dashboard-filter-menu", async (page) => {
  await overview(page, "docs-fleet");
  await page.getByTestId("dashboard-filter-toggle").click();
  const menu = page.getByTestId("dashboard-filter-menu");
  // The agent types are at the end of a menu taller than its box.
  await menu.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect(menu.getByText("Antigravity", { exact: true })).toBeInViewport({ ratio: 1 });
});

// PR #2491 decision 2026-11-25 — the Dashboard's ⋯ menu, right of Refresh,
// open on Needs you only (not ticked), with the count of agents that need
// you on the ⋯.
desktopScenario("dashboard-more-menu", async (page) => {
  await overview(page, "docs-fleet");
  await expect(page.getByTestId("overview-needs-you-count")).toBeVisible();
  await page.getByRole("button", { name: "More", exact: true }).click();
  const menu = page.getByTestId("overview-more-menu");
  await expect(menu.getByRole("menuitemcheckbox", { name: "Needs you only" })).toHaveAttribute("aria-checked", "false");
  await expect(menu).toBeInViewport({ ratio: 1 });
});

// PR #2491 decision 2026-11-25 — Needs you only on, in the Table view: the
// chip beside Filter, and only the agents whose status asks for the user.
desktopScenario("dashboard-needs-you-chip", async (page) => {
  await overview(page, "docs-fleet");
  await page.getByRole("button", { name: "More", exact: true }).click();
  await page.getByRole("menuitemcheckbox", { name: "Needs you only" }).click();
  await expect(page.getByTestId("overview-more-menu")).toHaveCount(0);
  await expect(page.getByTestId("needs-you-chip")).toBeVisible();
  for (const row of await page.getByRole("row", { name: /^Open .* agent$/ }).all()) await expect(row).toContainText(/needs input|blocked/i);
  await page.mouse.move(0, 0);
});

// PRD #1258 — the same fixed host the TUI `host-metrics` image shows
// (`HOST_SAMPLE` in `tests/e2e_docs_screenshots.rs`), on the `docs` deck.
// The host button beside the deck's name, opened: its popover is what the
// image shows, with the temp root's warning and its X (PR #1672 round 10).
desktopScenario("host-metrics", async (page) => {
  await overview(page, "docs");
  await expect(page.getByTestId("host-metrics-button")).toHaveAttribute("data-level", "warn");
  await page.getByTestId("host-metrics-button").click();
  await expect(page.getByTestId("host-metrics")).toContainText("0.42 across 16 cores");
  await expect(page.getByTestId("host-metrics")).toContainText("6 GiB free of 64 GiB total (warning)");
  await expect(page.getByTestId("host-metrics")).toContainText("Memory available43.5 GiB");
  await expect(page.getByTestId("host-metrics-popover").getByRole("button", { name: "Close host" })).toBeVisible();
});

// PRD #2119 — the Generate config confirmation the TUI `generate-config` image
// shows, opened from the Plan / architecture agent's pane (issue #2454 took the
// button off the Dashboard row): the fixture's `docs-generate` state, whose one
// agent has a pane.
desktopScenario("generate-config", async (page) => {
  await overview(page, "docs-generate");
  await expect(page.locator(".overview-row")).toHaveCount(1);
  await page.getByRole("row", { name: "Open Plan / architecture agent" }).click({ position: { x: 4, y: 4 } });
  await page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Generate config", exact: true }).click();
  const dialog = page.getByRole("alertdialog", { name: "Generate .dot-agent-deck.toml" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("No orchestration config found for this project.");
  await expect(dialog.getByRole("button", { name: "Yes", exact: true })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "No", exact: true })).toBeVisible();
});

// The two agents the TUI `restart-notice` image names, stopped by a restart of
// the fixture's `docs-restart` deck after its first listing was shown. The
// preview daemon also lists interrupted work (`interrupted=1`), so the notice
// carries its line and Show button (PRD #1790 stage 2).
desktopScenario("restart-notice", async (page) => {
  await overview(page, "docs-restart", "&interrupted=1");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("The deck restarted; these agents were stopped: api-fix, docs-review.");
  await expect(toast.getByTestId("restart-toast-interrupted")).toContainText("3 interrupted items from before the restart");
  await expect(toast.getByTestId("restart-toast-interrupted-show")).toBeVisible();
  await expect(page.locator(".overview-row")).toHaveCount(0);
});

// PRD #1790 stage 2 — the "Interrupted work" dialog over the docs dashboard,
// opened from the deck's banner: the preview daemon's three items
// (`desktop/src/data/fixtureInterrupted.ts`), the unit `fix-login` selected.
desktopScenario("interrupted-work", async (page) => {
  await page.goto("/?fixture=1&state=docs&interrupted=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByTestId("interrupted-banner")).toContainText("3 interrupted items from before the restart");
  await page.getByTestId("interrupted-banner-show").click();
  const dialog = page.getByTestId("interrupted-dialog");
  await expect(dialog.getByTestId("interrupted-row")).toHaveCount(3);
  await dialog.getByTestId("interrupted-row").filter({ hasText: "fix-login" }).click();
  await expect(dialog.getByTestId("interrupted-reclaim")).toBeVisible();
  await expect(dialog.getByTestId("interrupted-other-agents")).toHaveText("Other agents");
});

// PRD #2828 — Interrupted work's Restore on `Plan / architecture`
// (`interrupted=restore-docs`): the question, and the two answers in which the
// agent stays listed, its program missing and its restore not recorded
// (`restore-refusal=`).
async function restoreQuestion(page: Page, refusal?: string): Promise<Locator> {
  await overview(page, "docs", `&interrupted=restore-docs${refusal ? `&restore-refusal=${refusal}` : ""}`);
  await page.getByTestId("interrupted-banner-show").click();
  const dialog = page.getByTestId("interrupted-dialog");
  await dialog.getByTestId("interrupted-row").click();
  await dialog.getByTestId("interrupted-restore").click();
  await expect(dialog.getByTestId("interrupted-restore-continue")).toBeEnabled();
  return dialog;
}
async function refusedRestore(page: Page, refusal: string, opening: string): Promise<void> {
  const dialog = await restoreQuestion(page, refusal);
  await dialog.getByTestId("interrupted-restore-continue").click();
  await expect(dialog.getByTestId("interrupted-message")).toContainText(rustFormat("src/interrupted_work.rs", opening, []));
  await expect(dialog.getByTestId("interrupted-row")).toHaveCount(1);
  await expect(dialog.getByTestId("interrupted-restore")).toBeEnabled();
}
desktopScenario("restore-question", async (page) => {
  await restoreQuestion(page);
});
desktopScenario("restore-program-missing", async (page) => {
  await refusedRestore(page, "program-not-started", "The deck could not start the agent's program: it may be missing");
});
desktopScenario("restore-not-recorded", async (page) => {
  await refusedRestore(page, "not-recorded", "The agent started, but the deck could not record it");
});

// PRD #1790 — the daemon brought the `docs` agents back on its own after a
// restart (`interrupted=auto-docs`): the two Claude Code agents and the Codex
// with their conversations, the Pi unit started over, its saved task held. The corner notice says so, as the TUI's footer does.
desktopScenario("auto-restore-notice", async (page) => {
  await overview(page, "docs", "&interrupted=auto-docs");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("The deck restarted. Back with their conversations, waiting for you: Plan / architecture, Desktop implementation, Contract review.");
  await expect(toast).toContainText("Started over without their conversations: User-path verification.");
  await expect(page.locator(".overview-row")).toHaveCount(4);
});

// Issue #3029 — the daemon brought the `docs` agents back after a restart and
// Contract review asked whether to trust its folder
// (`interrupted=auto-waiting`): the corner notice says it waits, as the TUI's
// footer does.
desktopScenario("restore-waiting", async (page) => {
  await overview(page, "docs", "&interrupted=auto-waiting");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("Back with their conversations, waiting for you: Plan / architecture.");
  await expect(toast).toContainText("Started, and waiting for your answer in their panes before they continue: Contract review.");
});

// Issue #3029 — the same agent's item in Interrupted work: its details say it
// was started again and waits for an answer.
desktopScenario("restore-waiting-details", async (page) => {
  await overview(page, "docs", "&interrupted=auto-waiting");
  await page.getByTestId("interrupted-banner-show").click();
  const dialog = page.getByTestId("interrupted-dialog");
  await dialog.getByTestId("interrupted-row").filter({ hasText: "Contract review" }).click();
  await dialog.getByTestId("interrupted-details").click();
  await expect(dialog.getByTestId("interrupted-agent")).toContainText("Started again, and waiting for your answer in its pane.");
});

// PRD #1790 Stage 4 — the daemon brought a team back on its own after a
// restart (`interrupted=auto-team`): `release-team`'s three roles in their
// seats, the orchestrator with its conversation and the two workers, idle
// between tasks, started over. The corner notice says so, as the TUI's
// footer does in `team-restore`.
desktopScenario("team-restore", async (page) => {
  await overview(page, "docs", "&interrupted=auto-team");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("The deck restarted. Back with their conversations, waiting for you: orchestrator.");
  await expect(toast).toContainText("Started over without their conversations: coder, reviewer.");
  await expect(page.locator(".overview-row")).toHaveCount(3);
  await expect(page.getByText("ORCHESTRATOR", { exact: true })).toBeVisible();
});

// Issue #2951 — an on-demand team after a restart (`interrupted=auto-idle`):
// the orchestrator and reviewer-2 back, and reviewer-1, idle at the restart,
// named in the corner notice as not brought back, with the reason.
desktopScenario("on-demand-idle-left", async (page) => {
  await overview(page, "docs", "&interrupted=auto-idle");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("The deck restarted. Back with their conversations, waiting for you: orchestrator, reviewer-2.");
  await expect(toast).toContainText("Not brought back: reviewer-1");
  await expect(page.locator(".overview-row")).toHaveCount(2);
});

// PRD #1790 PR C — an agent started by its full path, on the dashboard: its
// row says a restart will not bring it back (`launcher=bypassed`).
desktopScenario("launcher-warning", async (page) => {
  await overview(page, "docs", "&launcher=bypassed");
  await expect(page.locator(".overview-row")).toHaveCount(2);
  const warning = page.getByTestId("overview-restore-warning");
  await expect(warning).toHaveCount(1);
  await expect(warning).toHaveText("Won't come back after a restart: it was started outside the deck's launcher.");
  await expect(page.locator(".overview-row").filter({ has: warning })).toContainText("Contract review");
});

// PRD #2828 — an agent started while the deck's launcher was gone
// (`launcher=missing`): its row says so, and what to do.
desktopScenario("launcher-missing", async (page) => {
  await overview(page, "docs", "&launcher=missing");
  await expect(page.locator(".overview-row")).toHaveCount(2);
  const warning = page.getByTestId("overview-restore-warning");
  await expect(warning).toHaveCount(1);
  await expect(warning).toHaveText(`Won't come back after a restart: ${LAUNCHER_MISSING_REASON}`);
  await expect(page.locator(".overview-row").filter({ has: warning })).toContainText("Contract review");
});

// PRD #1790 PR C — the same agent opened from its row: its pane's header
// carries the warning its row gives.
desktopScenario("launcher-warning-pane", async (page) => {
  await useDomTerminal(page);
  await overview(page, "docs", "&launcher=bypassed");
  await expect(page.locator(".overview-row")).toHaveCount(2);
  await page.getByRole("row", { name: "Open Contract review agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  const warning = pane.locator('[data-testid^="restore-warning-"]');
  await expect(warning).toHaveCount(1);
  await expect(warning).toHaveText("Won't come back after a restart: it was started outside the deck's launcher.");
  await expect(pane.getByRole("button", { name: "Close agent", exact: true })).toBeVisible();
});

// PRD #1790 — the deck stopped unexpectedly soon after it brought agents
// back, so this start brought none back (`interrupted=auto-held`).
desktopScenario("auto-restore-held", async (page) => {
  await overview(page, "docs", "&interrupted=auto-held");
  await expect(page.getByTestId("restart-toast")).toContainText("The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back.");
  await expect(page.locator(".overview-row")).toHaveCount(0);
});

// PRD #1790 decision D4 — the started-over unit's row offers Send saved task.
desktopScenario("send-saved-task", async (page) => {
  await overview(page, "docs", "&interrupted=auto-docs");
  await page.getByRole("button", { name: "Dismiss restart notice" }).click();
  await expect(page.getByTestId("restart-toast")).toHaveCount(0);
  const send = page.getByTestId("overview-send-saved-task");
  await expect(send).toHaveCount(1);
  await expect(send).toBeEnabled();
  await expect(page.locator(".overview-row").filter({ has: send })).toContainText("User-path verification");
});

// PRD #1790 decision D4 — the same row after Send saved task was pressed.
desktopScenario("send-saved-task-sent", async (page) => {
  await overview(page, "docs", "&interrupted=auto-docs");
  await page.getByRole("button", { name: "Dismiss restart notice" }).click();
  await expect(page.getByTestId("restart-toast")).toHaveCount(0);
  const send = page.getByTestId("overview-send-saved-task");
  await send.click();
  await expect(page.getByTestId("overview-saved-task").getByRole("status")).toHaveText("Saved task sent.");
  await expect(send).toBeDisabled();
});

// PRD #1790 — before a restart, the deck says what becomes of each agent:
// the Upgrade dialog's restart question on the `upgrade` fixture with the
// forecast on (`forecast=1`).
desktopScenario("restart-forecast", async (page) => {
  await page.goto("/?fixture=1&state=upgrade&forecast=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  const buildBox = page.getByTestId("daemon-group").filter({ has: page.getByTestId("daemon-identity").getByText("dev@build-box", { exact: true }) });
  await buildBox.getByTestId("daemon-upgrade").click();
  await page.getByTestId("upgrade-start").click();
  await expect(page.getByTestId("upgrade-decision")).toBeVisible();
  await expect(page.getByTestId("upgrade-at-stake")).toContainText("back with its conversation, waiting for you");
  await expect(page.getByTestId("upgrade-at-stake")).toContainText("starts over without its conversation; its saved task is not sent. The agent cannot be restored with its conversation yet.");
});

// PRD #1790 PR C — the same restart question for an agent started by its
// full path: it will not come back, for the reason its tile gives.
desktopScenario("restart-forecast-launcher", async (page) => {
  await page.goto("/?fixture=1&state=upgrade&forecast=1&launcher=bypassed");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  const buildBox = page.getByTestId("daemon-group").filter({ has: page.getByTestId("daemon-identity").getByText("dev@build-box", { exact: true }) });
  await buildBox.getByTestId("daemon-upgrade").click();
  await page.getByTestId("upgrade-start").click();
  await expect(page.getByTestId("upgrade-decision")).toBeVisible();
  await expect(page.getByTestId("upgrade-at-stake")).toContainText("Plan / architecture (in /home/dev/code/dot-agent-deck) — back with its conversation, waiting for you");
  await expect(page.getByTestId("upgrade-at-stake")).toContainText(`Contract review (in /home/dev/code/scratch) — will not come back. ${FORECAST_OUTSIDE_LAUNCHER}`);
});

// PRD #1790 PR C — the step before `restart-forecast-launcher`'s question:
// the same deck's dashboard, Contract review's row carrying its launcher
// warning and dev@build-box's Upgrade button not yet pressed.
async function launcherUpgradeDeck(page: Page): Promise<Locator> {
  await page.goto("/?fixture=1&state=upgrade&forecast=1&launcher=bypassed");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  return page.getByTestId("daemon-group").filter({ has: page.getByTestId("daemon-identity").getByText("dev@build-box", { exact: true }) });
}

desktopScenario("restart-forecast-launcher-upgrade-button", async (page) => {
  const buildBox = await launcherUpgradeDeck(page);
  const warning = buildBox.getByTestId("overview-restore-warning");
  await expect(warning).toHaveText("Won't come back after a restart: it was started outside the deck's launcher.");
  await expect(buildBox.locator(".overview-row").filter({ has: page.getByTestId("overview-restore-warning") })).toContainText("Contract review");
  await expect(buildBox.getByTestId("daemon-upgrade")).toBeVisible();
  await expect(buildBox.getByTestId("daemon-upgrade")).toBeEnabled();
  await expect(page.getByTestId("upgrade-dialog")).toHaveCount(0);
});

// PRD #1790 PR C — Upgrade pressed: the dialog's first step, before Upgrade
// in it starts the install that ends at the restart question.
desktopScenario("restart-forecast-launcher-upgrade-confirm", async (page) => {
  const buildBox = await launcherUpgradeDeck(page);
  await buildBox.getByTestId("daemon-upgrade").click();
  const dialog = page.getByTestId("upgrade-dialog");
  await expect(dialog).toHaveAttribute("data-phase", "confirm");
  await expect(dialog.getByTestId("upgrade-confirm-body")).toContainText("you are shown each one and asked before anything is stopped");
  await expect(dialog.getByTestId("upgrade-start")).toBeEnabled();
  await expect(dialog.getByTestId("upgrade-cancel")).toBeVisible();
});

/**
 * Load the live app on `snapshot`, its one deck, with Tauri's IPC mocked:
 * Stop daemon is rejected with `refusedStop`, and Test connection reports
 * `test`. `endpoints` is the settings' daemon list. The fixture preview has
 * neither answer to give, which is why the scenes that need one are live.
 */
async function liveDeck(page: Page, snapshot: unknown, answers: { refusedStop?: unknown; test?: unknown; endpoints?: unknown }): Promise<void> {
  await page.addInitScript(([initial, { refusedStop, test, endpoints }]) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    let next = 0;
    Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {
      transformCallback: (callback: (event: unknown) => void) => { const id = ++next; callbacks.set(id, callback); return id; },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") return args.handler;
        if (command === "plugin:event|unlisten") return;
        if (command === "desktop_bootstrap" || command === "desktop_get_snapshot") return initial;
        if (command === "desktop_get_settings") {
          const mode = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
          return { settings: { version: 1, appearance: { mode }, zoom: { level: 1 }, ...(endpoints ? { endpoints } : {}) }, path: "/home/dev/.config/dot-agent-deck/desktop.toml" };
        }
        if (command === "desktop_set_zoom") return args.level;
        if (command === "desktop_test_endpoint" && test) return test;
        if (command === "desktop_run_action" && refusedStop && (args.action as { type?: string } | undefined)?.type === "stop_daemon") throw refusedStop;
        return { ok: true };
      },
    } });
    Object.defineProperty(window, "__TAURI_EVENT_PLUGIN_INTERNALS__", {
      value: { unregisterListener: (_event: string, id: number) => callbacks.delete(id) },
    });
  }, [snapshot, answers] as const);
  await page.goto("/?live=1");
}

/**
 * A live remote deck with Tauri's IPC mocked, whose daemon refuses Stop daemon
 * with the agents in `heldBy`, then Stop daemon pressed and confirmed: the
 * `Stop refused` dialog, returned once its heading is drawn. The rejection is
 * the object `DesktopActionError::StopRefused` serialises to. `stuck` is this
 * machine's daemon not answering whether a stop is safe.
 */
async function refusedStop(page: Page, agents: Record<string, unknown>[], heldBy: string[], stuck?: { summary: string; hint: string }): Promise<Locator> {
  const deck = "deck-0000000000001790";
  const summary = stuck?.summary ?? `daemon has ${heldBy.length} managed agent(s) running; pass --force to terminate them`;
  const snapshot = {
    connection: {
      status: "connected", deckKind: stuck ? "local" : "remote", deckId: deck, socketPath: stuck ? "/run/user/1000/dot-agent-deck-attach.sock" : "deploy@build-box",
      clientProtocolVersion: 10, serverProtocolVersion: 10, clientBuildVersion: "0.51.0", daemonBuildVersion: "0.51.0",
      daemonDetected: true, runningAgentCount: agents.length,
    },
    agents: agents.map((agent) => ({ ...agent, paneId: `pane-${agent.id}`, toolCount: 0, rows: 32, cols: 120, incarnation: `refusal-${agent.id}`, tab: { kind: "dashboard" } })),
    protocolVersion: 10, source: "daemon", fleet: [deck],
  };
  const refusal = { message: [summary, ...heldBy, "To stop anyway, run: dot-agent-deck daemon stop --force"].join("\n"), summary, stopHeldBy: heldBy, ...(stuck ? { message: `${stuck.summary} ${stuck.hint}`, hint: stuck.hint } : {}) };
  await liveDeck(page, snapshot, { refusedStop: refusal });
  const card = page.locator(`[data-testid="daemon-group"][data-daemon-id="${deck}"]`);
  await expect(card).toHaveAttribute("data-deck-connected", "yes");
  await card.getByTestId("daemon-stop").click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop daemon" }).click();
  const refused = page.getByTestId("confirm-refusal");
  await expect(refused.getByRole("heading")).toHaveText("Stop refused");
  return refused;
}

// PRD #1790 review R10 — Stop daemon refused, in the TUI's words, with two
// agents that hold it up.
desktopScenario("stop-refusal", async (page) => {
  const refused = await refusedStop(page, [
    { id: "7", displayName: "reviewer", agentType: "pi", status: "idle" },
    { id: "8", displayName: "scratch-shell", agentType: "shell", status: "idle" },
  ], [
    "reviewer — starts over without its conversation; its saved task is not sent. The agent cannot be restored with its conversation yet.",
    "scratch-shell — will not come back. The pane ran a shell, not an agent, so there is no conversation to restore.",
  ]);
  await expect(refused.getByRole("listitem")).toHaveCount(2);
  await expect(refused).toContainText("dot-agent-deck daemon stop --force");
});

// PRD #1790 PR C — the same refusal for the TUI `stop-refusal-launcher` deck:
// Plan / architecture, started by its name, comes back with its conversation
// and holds nothing up; Contract review, started by its full path, will not
// come back, for the reason its row gives.
desktopScenario("stop-refusal-launcher", async (page) => {
  const refused = await refusedStop(page, [
    { id: "1", displayName: "Plan / architecture", agentType: "claude_code", status: "idle" },
    { id: "2", displayName: "Contract review", agentType: "claude_code", status: "idle", restoreWarning: "it was started outside the deck's launcher." },
  ], [
    `Contract review — will not come back. ${FORECAST_OUTSIDE_LAUNCHER}`,
  ]);
  await expect(refused.getByRole("listitem")).toHaveCount(1);
  await expect(refused.getByRole("listitem")).toHaveText(`Contract review — will not come back. ${FORECAST_OUTSIDE_LAUNCHER}`);
  await expect(refused).toContainText("dot-agent-deck daemon stop --force");
});

// PRD #2828 — Stop daemon on this machine's daemon, which does not answer: the
// dialog says how to end it, in the TUI's words.
desktopScenario("stop-stuck-daemon", async (page) => {
  const stuck = { summary: rustString("src/daemon_stop.rs", "STOP_UNCHECKED"), hint: rustString("src/daemon_stop.rs", "STOP_UNCHECKED_HINT") };
  const refused = await refusedStop(page, [
    { id: "1", displayName: "Plan / architecture", agentType: "claude_code", status: "idle" },
  ], [], stuck);
  await expect(refused.getByText(stuck.summary)).toBeVisible();
  await expect(refused.getByText(stuck.hint)).toBeVisible();
  await expect(refused.getByRole("listitem")).toHaveCount(0);
});

/** Select the fixture project's directory in the shared New agent form. */
async function projectInNewAgent(page: Page, query = ""): Promise<void> {
  await page.goto(`/?fixture=1&state=docs${query}`);
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-new-agent").click();
  await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/dev");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/dev/demo-project");
  await page.keyboard.press(" ");
  await expect(page.getByTestId("new-agent-dir")).toHaveText("/home/dev/demo-project");
}

desktopScenario("new-agent", async (page) => {
  await projectInNewAgent(page);
  await expect(page.getByTestId("new-agent-dialog")).toBeVisible();
  await expect(page.getByTestId("new-agent-name")).toHaveValue("demo-project");
  await page.getByTestId("new-agent-name").evaluate((input) => (input as HTMLInputElement).blur());
});

// PRD #2828 — a team the deck cannot start because a file is in the place of
// the project's `.dot-agent-deck` folder (`start-refusal=`): the form before
// it is submitted, then the refusal with the form as it was typed.
// The dialog shows the refusal without the code in front of it.
const TEAM_CODE = rustString("src/daemon_protocol.rs", "PROJECT_ERR_PUBLISH_FAILED");
const TEAM_REFUSAL = rustFormat("src/orchestrator_context.rs", "{dir} could not be created or opened", ["/home/dev/demo-project/.dot-agent-deck"]);
async function teamStartForm(page: Page, query = ""): Promise<void> {
  await projectInNewAgent(page, query);
  await page.getByTestId("new-agent-mode-orch:demo-loop").click();
  await page.getByTestId("new-agent-name").fill("Checkout retry");
  await expect(page.getByTestId("new-agent-start")).toBeEnabled();
}
desktopScenario("team-start-form", async (page) => {
  await teamStartForm(page);
  await page.getByTestId("new-agent-name").evaluate((input) => (input as HTMLInputElement).blur());
});
desktopScenario("team-start-refused", async (page) => {
  await teamStartForm(page, `&start-refusal=${encodeURIComponent(`${TEAM_CODE}: ${TEAM_REFUSAL}`)}`);
  await page.getByTestId("new-agent-start").click();
  await expect(page.getByTestId("new-agent-error")).toHaveText(TEAM_REFUSAL);
  await expect(page.getByTestId("new-agent-name")).toHaveValue("Checkout retry");
  await page.getByTestId("new-agent-error").scrollIntoViewIfNeeded();
});

// PRD #2828 — a second start of the agent the deck just brought back, with the
// same command in the same folder: the form, then the refusal that says how
// long to wait.
const ALREADY_BACK = rustString("src/interrupted_work.rs", "AUTO_RESTORE_ALREADY_BACK_WAIT");
async function secondStartForm(page: Page, query = ""): Promise<void> {
  await projectInNewAgent(page, query);
  await page.getByTestId("new-agent-mode-none").click();
  await page.getByTestId("new-agent-name").fill("Second opinion");
  await page.getByTestId("new-agent-command").fill("claude --model opus");
  await expect(page.getByTestId("new-agent-start")).toBeEnabled();
}
desktopScenario("already-back-form", async (page) => {
  await secondStartForm(page);
  await page.getByTestId("new-agent-command").evaluate((input) => (input as HTMLInputElement).blur());
});
desktopScenario("already-back-refused", async (page) => {
  await secondStartForm(page, `&start-refusal=${encodeURIComponent(`start-agent: ${ALREADY_BACK}`)}`);
  await page.getByTestId("new-agent-start").click();
  await expect(page.getByTestId("new-agent-error")).toHaveText(ALREADY_BACK);
  await expect(page.getByTestId("new-agent-command")).toHaveValue("claude --model opus");
  await page.getByTestId("new-agent-error").scrollIntoViewIfNeeded();
});

desktopScenario("new-agent-schedule", async (page) => {
  await projectInNewAgent(page);
  await page.getByTestId("new-agent-mode-schedule").click();
  await expect(page.getByTestId("new-agent-command-label")).toHaveText("Authoring agent");
  await expect(page.getByTestId("new-agent-command-hint")).toHaveText("Not the schedule's command: this agent sets that.");
  await page.getByTestId("new-agent-command").evaluate((input) => (input as HTMLInputElement).blur());
});

desktopScenario("orchestration", async (page) => {
  await projectInNewAgent(page);
  await page.getByTestId("new-agent-mode-orch:demo-loop").click();
  await page.getByTestId("new-agent-name").fill("demo-loop");
  await page.getByTestId("new-agent-start").click();
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  /* The new agent's pane opens with the keyboard in its terminal, where
     Escape is the agent's key, so the pane closes from its Back button. */
  await page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Back to dashboard" }).click();
  await expect(page.getByTestId("agent-pane-overlay")).toHaveCount(0);
  await expect(page.locator(".overview-row").getByText("ORCHESTRATOR", { exact: true })).toBeVisible();
  await expect(page.locator(".overview-row")).toHaveCount(6);
});

// PRD #929 — an on-demand orchestration on the Dashboard, from the preview
// data of `on-demand=<scene>`: its rows, in the order the Dashboard puts them.
async function onDemandOverview(page: Page, scene: "open" | "instances" | "crashed", rows: readonly string[]): Promise<void> {
  await overview(page, "docs", `&on-demand=${scene}`);
  await expectOnDemandRows(page, rows);
}

// The live rows only: an exited role's row is asserted where it is shown.
async function expectOnDemandRows(page: Page, names: readonly string[]): Promise<void> {
  const live = page.locator(".overview-row:not(.overview-row-ended)");
  await expect(live).toHaveCount(names.length);
  for (const [index, name] of names.entries()) await expect(live.nth(index)).toHaveAccessibleName(`Open ${name} agent`);
  await expect(page.getByText("checkout-review", { exact: true }).first()).toBeVisible();
}

desktopScenario("on-demand-open", async (page) => {
  await onDemandOverview(page, "open", ["orchestrator"]);
});

desktopScenario("on-demand-instances", async (page) => {
  await onDemandOverview(page, "instances", ["orchestrator", "reviewer-1", "reviewer-2", "reviewer-10"]);
});

desktopScenario("on-demand-crashed", async (page) => {
  await onDemandOverview(page, "crashed", ["orchestrator", "reviewer-1"]);
  const ended = page.getByTestId("overview-ended-role");
  await expect(ended).toHaveCount(1);
  await expect(ended).toContainText("reviewer-2");
  await expect(ended).toContainText("Exited");
  await expect(ended).toContainText("its command exited (code 1)");
});

// The row's own Close button, under the pointer.
desktopScenario("on-demand-stop-control", async (page) => {
  await onDemandOverview(page, "instances", ["orchestrator", "reviewer-1", "reviewer-2", "reviewer-10"]);
  // The shot hides the preview's banner, which moves the rows up: hide it
  // before hovering, so the pointer is still on this row in the image.
  await page.addStyleTag({ content: SHOT_OPTIONS.style });
  await expect(page.locator(".fixture-bar")).toBeHidden();
  const close = page.getByRole("button", { name: "Close reviewer-2 agent" });
  await close.hover();
  expect(await close.evaluate((node) => node.matches(":hover"))).toBe(true);
}, { hover: true });

async function askToStopReviewer2(page: Page): Promise<Locator> {
  await onDemandOverview(page, "instances", ["orchestrator", "reviewer-1", "reviewer-2", "reviewer-10"]);
  await page.getByRole("button", { name: "Close reviewer-2 agent" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("reviewer-2");
  await expect(dialog.getByRole("button", { name: "Close agent" })).toBeVisible();
  return dialog;
}

desktopScenario("on-demand-stop-confirm", async (page) => {
  const dialog = await askToStopReviewer2(page);
  await expect(dialog.getByRole("heading")).toHaveText("Close this instance only?");
});

desktopScenario("on-demand-stopped", async (page) => {
  const dialog = await askToStopReviewer2(page);
  await dialog.getByRole("button", { name: "Close agent" }).click();
  await expect(dialog).toHaveCount(0);
  await expectOnDemandRows(page, ["orchestrator", "reviewer-1", "reviewer-10"]);
  await expect(page.getByTestId("overview-ended-role")).toHaveCount(0);
});

// PRD #1885 — the same review the TUI `project-trust` image shows: `team` in
// `demo-project`, changed since it was approved (`?trust=changed`, whose roles
// are `DOCS_TRUST_ROLES` in `desktop/src/data/fixture.ts`), opened by starting
// it from the New agent dialog. A taller window than the other scenes, because
// at the type scale's sizes (issue #2312) the review of four roles scrolls in a
// 1280×800 one, and the image has to show every change, the removed role included.
async function changedReview(page: Page) {
  return trustReview(page, "changed", "changed since you approved it");
}

async function trustReview(page: Page, trust: "changed" | "expired", state: string) {
  await page.setViewportSize({ width: 1280, height: 1240 });
  await projectInNewAgent(page, `&trust=${trust}`);
  await page.getByTestId("new-agent-mode-orch:team").click();
  await page.getByTestId("new-agent-name").fill("team");
  await page.getByTestId("new-agent-start").click();
  const dialog = page.getByTestId("project-trust-dialog");
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("project-trust-state")).toHaveText(state);
  await expect(page.getByTestId("project-trust-deck")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Approve and start" })).toBeVisible();
  return dialog;
}

desktopScenario("project-trust", async (page) => {
  await changedReview(page);
  await expect(page.getByTestId("project-trust-summary")).toHaveText("1 command changed, 1 role added, 1 role removed, 1 prompt changed");
  await expect(page.getByTestId("project-trust-role")).toHaveCount(2);
  await expect(page.getByTestId("project-trust-removed")).toContainText("reviewer");
  await expect(page.getByTestId("project-trust-unchanged")).toBeInViewport();
});

// Issue #2936 — the same review after Full text, as the TUI
// `project-trust-full-text` image shows it after `f`.
desktopScenario("project-trust-full-text", async (page) => {
  const dialog = await changedReview(page);
  await dialog.getByRole("button", { name: "Full text" }).click();
  await expect(page.getByTestId("project-trust-role")).toHaveCount(3);
  await expect(dialog.getByRole("button", { name: "Changes only" })).toBeVisible();
});

// Issue #3058 — `team` unchanged, but its approval expired (`?trust=expired`).
desktopScenario("project-trust-expired", async (page) => {
  await trustReview(page, "expired", "approval expired: no running team used it for 7 days");
  await expect(page.getByTestId("project-trust-role")).toHaveCount(3);
});

// PRD #2174 — the star reminder the TUI `star-prompt` image shows, on a launch
// it shows at (`?star=1`), over the empty dashboard.
desktopScenario("star-prompt", async (page) => {
  await page.goto("/?fixture=1&state=empty&star=1");
  const dialog = page.getByRole("alertdialog", { name: "Enjoying DOT Deck?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "s Star" })).toBeInViewport();
});

// PRD #2974 — the startup notice the TUI `startup-notice` image shows, with the
// preview's sample text (`?startup-notice=1`), over the empty dashboard.
desktopScenario("startup-notice", async (page) => {
  await page.goto("/?fixture=1&state=empty&startup-notice=1");
  const dialog = page.getByRole("dialog", { name: "Notice from DOT Deck" });
  await expect(dialog.getByRole("heading", { name: "A sample notice" })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "d Don't show again" })).toBeInViewport();
});

/**
 * PRD #2905 — a preview seam: `DAD_DOCS_SCREENSHOTS_WHATS_NEW_NOTES` names a
 * JSON file holding a What's new list (the desktop's `WhatsNewNotes`, which is
 * `dot-agent-deck whats-new --json` plus `empty`), such as a release's drafted
 * entries, and the What's new scenes show it instead of the fixture's. Unset,
 * the scenes are the docs' images.
 */
const WHATS_NEW_PREVIEW = process.env.DAD_DOCS_SCREENSHOTS_WHATS_NEW_NOTES
  ? JSON.parse(readFileSync(process.env.DAD_DOCS_SCREENSHOTS_WHATS_NEW_NOTES, "utf8")) as WhatsNewNotes
  : undefined;

async function useWhatsNewPreview(page: Page): Promise<void> {
  if (WHATS_NEW_PREVIEW === undefined) return;
  await page.addInitScript((notes) => {
    (window as Window & { __dadFixtureWhatsNew?: unknown }).__dadFixtureWhatsNew = notes;
  }, WHATS_NEW_PREVIEW);
}

/** The dialog shows every release and entry of the previewed list, which must have some. */
async function expectPreviewed(dialog: Locator, notes: WhatsNewNotes): Promise<void> {
  expect(notes.releases.length, "the previewed list names no release").toBeGreaterThan(0);
  const releases = dialog.getByTestId("whats-new-release");
  await expect(releases).toHaveCount(notes.releases.length);
  for (const [index, { version, entries }] of notes.releases.entries()) {
    expect(entries.length, `the previewed v${version} has no entry`).toBeGreaterThan(0);
    const release = releases.nth(index);
    await expect(release.getByRole("heading", { name: `v${version}`, exact: true })).toBeVisible();
    await expect(release.getByRole("listitem")).toHaveCount(entries.length);
    for (const { kind, text, instead } of entries) {
      const section = release.getByTestId(kind === "removed" ? "whats-new-removals" : "whats-new-changes");
      await expect(section).toContainText(text);
      if (instead !== null) await expect(section).toContainText(`Instead: ${instead}`);
    }
  }
}

// PRD #2905 — What's new at startup after an upgrade: the preview's
// `whats-new=1` plays a launch with a list due, one new item and one removal.
desktopScenario("whats-new", async (page) => {
  await useWhatsNewPreview(page);
  await page.goto("/?fixture=1&state=docs&whats-new=1");
  const dialog = page.getByRole("dialog", { name: "What's new in DOT Deck" });
  await expect(dialog).toBeVisible();
  if (WHATS_NEW_PREVIEW !== undefined) {
    await expectPreviewed(dialog, WHATS_NEW_PREVIEW);
  } else {
    await expect(dialog.getByTestId("whats-new-changes")).toContainText("What's new lists what changed after an upgrade");
    await expect(dialog.getByTestId("whats-new-removals")).toContainText("Instead: Columns, to choose what the table shows");
  }
  await expect(dialog.getByRole("button", { name: "Ask your agent" })).toHaveCount(1);
  await expect(dialog.getByRole("button", { name: "Ask your agent" })).toBeInViewport();
  await expect(dialog.getByRole("button", { name: "Dismiss" })).toBeInViewport();
});

// PRD #2905 — Ask your agent in that dialog: the list closes and the New
// agent form opens showing only Command, the daemon's default agent filled in.
desktopScenario("whats-new-ask", async (page) => {
  await useWhatsNewPreview(page);
  await page.goto("/?fixture=1&state=docs&whats-new=1");
  await page.getByRole("dialog", { name: "What's new in DOT Deck" }).getByRole("button", { name: "Ask your agent" }).click();
  const form = page.getByRole("dialog", { name: "Ask your agent about what's new" });
  await expect(form).toBeVisible();
  await expect(page.getByRole("dialog", { name: "What's new in DOT Deck" })).toHaveCount(0);
  await expect(form.getByRole("textbox")).toHaveCount(1);
  await expect(form.getByTestId("new-agent-modes")).toHaveCount(0);
  await expect(form.getByTestId("new-agent-directory-panel")).toHaveCount(0);
  await expect(form.getByTestId("new-agent-command")).not.toHaveValue("");
  await expect(form.getByTestId("new-agent-command")).toBeFocused();
  await expect(form.getByRole("button", { name: "Create agent" })).toBeEnabled();
});

/** PRD #2905 — Settings open on its What's new section. */
async function whatsNewSettings(page: Page) {
  await useWhatsNewPreview(page);
  await page.goto("/?fixture=1&state=docs");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-settings").click();
  await page.getByTestId("settings-section-whats-new").click();
  const panel = page.getByTestId("settings-panel-whats-new");
  await expect(panel.getByRole("button", { name: "Show what's new" })).toBeVisible();
  return panel;
}

desktopScenario("whats-new-settings", async (page) => {
  await whatsNewSettings(page);
});

desktopScenario("whats-new-reopened", async (page) => {
  const panel = await whatsNewSettings(page);
  await panel.getByRole("button", { name: "Show what's new" }).click();
  const dialog = page.getByRole("dialog", { name: "What's new in DOT Deck" });
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("settings-panel")).toHaveCount(0);
  await expect(dialog.getByTestId("whats-new-release")).toHaveCount(WHATS_NEW_PREVIEW?.releases.length ?? 1);
});

// PRD #1886 part B — the one-time stop question the TUI
// `agent-permission-prompt` image shows, raised by the `coder` agent, with
// Keep it to me focused.
desktopScenario("agent-permission-prompt", async (page) => {
  await page.goto("/?fixture=1&state=empty&stop-question=ask");
  const dialog = page.getByRole("alertdialog", { name: "Let agents stop the deck?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText("An agent in pane “coder” asked to stop the deck.")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "k Keep it to me" })).toBeFocused();
  await expect(dialog.getByTestId("agent-permission-deck")).toHaveText("Deck: “Local daemon” (/tmp/dot-agent-deck.sock)");
});

/** PRD #1886 — the stop question open, its keys armed, so the next key answers it. */
async function armedStopQuestion(page: Page) {
  await page.goto("/?fixture=1&state=empty&stop-question=ask");
  const dialog = page.getByRole("alertdialog", { name: "Let agents stop the deck?" });
  await expect(dialog).toHaveAttribute("data-keys-ready", "true");
  return dialog;
}

// PRD #1886 — `k` (Keep it to me), as the TUI `agent-permission-kept` image:
// the question closed and the toast saying stopping the deck stays with you.
desktopScenario("agent-permission-kept", async (page) => {
  const dialog = await armedStopQuestion(page);
  await page.keyboard.press("k");
  await expect(dialog).toBeHidden();
  await expect(page.getByTestId("trust-request-toast")).toHaveText("Stopping the deck stays with you. DOT Deck won't ask again.");
});

// PRD #1886 — `Tab` in the question, as the TUI `agent-permission-allow-focused`
// image: Let agents stop the deck has the focus, nothing answered yet.
desktopScenario("agent-permission-allow-focused", async (page) => {
  const dialog = await armedStopQuestion(page);
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "a Let agents stop the deck" })).toBeFocused();
  await expect(dialog).toBeVisible();
});

// PRD #1886 — `a` (Let agents stop the deck), as the TUI `agent-permission-allowed`
// image: the question closed and the toast saying agents may now stop the deck.
desktopScenario("agent-permission-allowed", async (page) => {
  const dialog = await armedStopQuestion(page);
  await page.keyboard.press("a");
  await expect(dialog).toBeHidden();
  await expect(page.getByTestId("trust-request-toast")).toHaveText("Agents may now stop the deck. DOT Deck won't ask again.");
});

// PRD #1886 audit A5 — the same question from a pane whose name and folder
// are as long as the dialog shows, in wide characters: each label stays one
// line, cut with an ellipsis, and the warning and both choices stay in view.
desktopScenario("agent-permission-long-labels", async (page) => {
  await page.goto("/?fixture=1&state=empty&stop-question=long");
  const dialog = page.getByRole("alertdialog", { name: "Let agents stop the deck?" });
  await expect(dialog).toBeVisible();
  for (const id of ["agent-permission-deck", "agent-permission-pane", "agent-permission-folder"]) {
    const box = await dialog.getByTestId(id).boundingBox();
    expect(box?.height ?? 0).toBeLessThan(40);
  }
  await expect(dialog.locator("#agent-permission-body")).toBeInViewport();
  await expect(dialog.getByRole("button", { name: "k Keep it to me" })).toBeInViewport();
  await expect(dialog.getByRole("button", { name: "a Let agents stop the deck" })).toBeInViewport();
});

// PR #2733 audit P2 — the stop question in the smallest window the app allows,
// 1024 by 680, at the largest zoom, 3.0: the page lays out in 341 by 226 CSS
// pixels, as the webview's zoom divides the window by the level. The compact
// layout shows the whole question, every identifying line and both choices,
// with the choices after the lines rather than over them, so the keys answer.
desktopScenario("agent-permission-small-window", async (page) => {
  await page.setViewportSize({ width: 341, height: 226 });
  const dialog = await armedStopQuestion(page);
  await expect(dialog).toHaveAttribute("data-whole", "true");
  await expect(dialog.getByTestId("agent-permission-too-small")).toHaveCount(0);
  for (const id of ["agent-permission-deck", "agent-permission-pane", "agent-permission-folder"]) {
    await expect(dialog.getByTestId(id)).toBeInViewport({ ratio: 1 });
  }
  await expect(dialog.getByRole("button", { name: "k Keep it to me" })).toBeInViewport({ ratio: 1 });
  await expect(dialog.getByRole("button", { name: "a Let agents stop the deck" })).toBeInViewport({ ratio: 1 });
  await expect(dialog.getByRole("button", { name: "k Keep it to me" })).toBeFocused();
});

desktopScenario("agent-pane", async (page) => {
  await overview(page, "docs");
  await page.getByRole("row", { name: "Open Desktop implementation agent" }).click({ position: { x: 4, y: 4 } });
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  await expect(page.locator(".xterm-screen canvas").first()).toBeVisible();
  await expect(page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Close agent", exact: true })).toBeVisible();
});

desktopScenario("agent-messaging", async (page) => {
  await overview(page, "docs", "&messaging=1");
  await page.getByRole("row", { name: "Open planner agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByTestId("inbox-badge-1")).toHaveText("✉1 queued");
  await expect(pane.locator(".xterm-screen canvas").first()).toBeVisible();
});

desktopScenario("inbox-attention", async (page) => {
  await overview(page, "docs", "&messaging=attention");
  await page.getByRole("row", { name: "Open builder agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByTestId("inbox-attention-m-k3xzq2ab-0000000000000001")).toBeVisible();
  await expect(pane.getByTestId("inbox-attention-tui-1")).toBeVisible();
});

// PRD #2828 — a Codex that does not trust the deck's hooks, with a message
// waiting: its pane's header says how to get it the message.
desktopScenario("codex-untrusted-hooks", async (page) => {
  await overview(page, "docs", "&messaging=codex-untrusted");
  await page.getByRole("row", { name: "Open builder agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByTestId("inbox-notice-1")).toContainText("waiting: ask the agent to run dot-agent-deck inbox fetch; reinstall the deck integration");
});

desktopScenario("hold-cause", async (page) => {
  await overview(page, "docs", "&messaging=hold-cause");
  await page.getByRole("row", { name: "Open builder agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByText("waiting: the deck didn't see this agent's version when it started.").first()).toBeVisible();
});

desktopScenario("key-binding-hold", async (page) => {
  await overview(page, "docs", "&messaging=key-binding");
  await page.getByRole("row", { name: "Open builder agent" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByText("waiting: a Codex key binding uses a letter the deck types.").first()).toBeVisible();
});

desktopScenario("settings-daemons", async (page) => {
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.desktop-settings", JSON.stringify({
      version: 1,
      appearance: { mode: "dark" },
      zoom: { level: 1 },
      // Issue #1426: a named deck, so the chooser shows the name with the
      // address beside it and the Daemon name field is filled in.
      endpoints: { remote: [{ host: "build-box", id: "deck0000000000aa", name: "build", port: 22 }], selection: "deck0000000000aa" },
    }));
  });
  await page.goto("/?fixture=1&state=docs");
  await page.getByTestId("open-settings").click();
  await page.getByTestId("settings-section-decks").click();
  await expect(page.getByTestId("settings-panel-decks")).toBeVisible();
  await expect(page.getByTestId("deck-choice-deck0000000000aa")).toContainText("build-box");
  await expect(page.getByLabel("Daemon name")).toHaveValue("build");
});

// PRD #2828 — Test connection on a remote daemon that takes the connection and
// never answers, in the words the app gives it. Desktop-only: the TUI has no
// daemon list, and `dot-agent-deck remote test` is a command.
desktopScenario("test-connection-stuck-daemon", async (page) => {
  const [id, deck] = ["deck0000000000aa", "dev@build-box"];
  const message = rustFormat("src/remote_test.rs", "ssh reached {deck}, but the daemon there did not answer", [deck, "15"]);
  const detail = rustFormat("desktop/src-tauri/src/daemon_bridge.rs", "the daemon took the connection but did not answer {what}", ["the handshake", "15"]);
  await liveDeck(page, {
    connection: {
      status: "disconnected", deckKind: "remote", deckId: deck, socketPath: deck, message: detail,
      clientProtocolVersion: 10, clientBuildVersion: "0.51.0", daemonDetected: false,
    },
    agents: [], protocolVersion: 10, source: "daemon", fleet: [deck],
  }, {
    endpoints: { remote: [{ id, name: "build", host: "build-box", user: "dev", port: 22, socket: "/run/user/1000/dot-agent-deck-attach.sock" }], selection: id },
    test: {
      endpointId: id, deck, state: "deck_not_answering", ok: false, message, detail,
      disclosureKnown: true, forwards: [], knownHosts: ["~/.ssh/known_hosts"],
      clientProtocolVersion: 10, clientBuildVersion: "0.51.0",
    },
  });
  await page.getByTestId("open-settings").click();
  await page.getByTestId("settings-section-decks").click();
  await expect(page.getByTestId(`deck-choice-${id}`)).toContainText("build-box");
  await page.getByTestId("test-connection").click();
  const result = page.getByTestId("deck-result");
  await expect(result).toHaveAttribute("data-state", "deck_not_answering");
  await expect(result.getByTestId("deck-result-message")).toHaveText(message);
  await result.scrollIntoViewIfNeeded();
  await expect(result.getByTestId("deck-result-detail")).toBeInViewport();
});

// Issue #2663 — desktop-only: the TUI attaches to one daemon at a time, so a
// Dashboard of several daemons exists only here. Add a deck sits at the foot
// of the Dashboard, below the last daemon.
desktopScenario("add-deck", async (page) => {
  await overview(page, "docs-fleet");
  const button = page.getByTestId("overview-add-deck");
  await button.scrollIntoViewIfNeeded();
  await expect(button).toBeInViewport();
});

// Issue #2663 — Add a deck with three agents installed on this machine and no
// default command, so it asks which; Codex was the last choice and is
// pre-selected, and nothing starts until Start is pressed.
desktopScenario("add-deck-picker", async (page) => {
  await page.addInitScript(() => window.localStorage.setItem("dot-agent-deck.add-deck.agent", "codex"));
  await overview(page, "docs", "&installed=claude,codex,opencode");
  await page.getByTestId("overview-add-deck").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck" });
  await expect(dialog.getByTestId("add-deck-agent-codex")).toHaveAttribute("aria-pressed", "true");
  await expect(dialog.getByTestId("add-deck-start")).toBeEnabled();
});

/** Add a deck opened on Another machine (SSH), with the first choice chosen, and Start the agent pressed (PRD #2662 M9d: nothing starts by itself). */
async function startOnSsh(page: Page): Promise<Locator> {
  await page.getByTestId("overview-add-deck").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck" });
  await dialog.getByTestId("add-deck-where-ssh").check();
  await expect(dialog.getByTestId("add-deck-start")).toBeEnabled();
  await dialog.getByTestId("add-deck-start").click();
  return dialog;
}

// Issue #2663 — Add a deck with only Codex installed and no default command,
// Start the agent pressed on Another machine (SSH). Reported 2026-12-07: the
// dialog stays on Starting the agent… until the agent has stayed up, so a
// launch that fails at once is shown rather than closed over.
desktopScenario("add-deck-starting", async (page) => {
  await overview(page, "docs", "&installed=codex");
  const dialog = await startOnSsh(page);
  await expect(dialog.getByTestId("add-deck-waiting")).toContainText("codex");
});

// Issue #2663 — the same start, once the agent has stayed up: the dialog hands
// over to the briefed `add a deck` agent's pane on this machine's daemon.
desktopScenario("add-deck-single", async (page) => {
  await overview(page, "docs", "&installed=codex");
  await startOnSsh(page);
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible({ timeout: 20_000 });
  await expect(pane).toContainText("add a deck");
  await expect(page.getByRole("dialog", { name: "Add a deck" })).toHaveCount(0);
});

// Issue #2663 — Add a deck when no supported agent is installed: the
// explanation, the Install an agent link and the manual `remote add` route,
// with Other… offered and nothing chosen.
desktopScenario("add-deck-none", async (page) => {
  await overview(page, "docs", "&installed=");
  await page.getByTestId("overview-add-deck").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck" });
  await dialog.getByTestId("add-deck-where-ssh").check();
  await expect(dialog.getByTestId("add-deck-none")).toBeVisible();
  await expect(dialog.getByRole("link", { name: "Install an agent" })).toBeVisible();
  await expect(dialog.getByTestId("add-deck-other")).toHaveAttribute("aria-pressed", "false");
  await expect(dialog.getByTestId("add-deck-command")).toHaveCount(0);
});

// Issue #2663 — Other… with a typed launcher, beside the installed agents.
desktopScenario("add-deck-other", async (page) => {
  await overview(page, "docs", "&installed=claude,codex,opencode");
  await page.getByTestId("overview-add-deck").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck" });
  await dialog.getByTestId("add-deck-other").click();
  await dialog.getByTestId("add-deck-command").fill("devbox run claude");
  await expect(dialog.getByTestId("add-deck-other")).toHaveAttribute("aria-pressed", "true");
  await expect(dialog.getByTestId("add-deck-agent-claude")).toHaveText("Claude Code");
  await expect(dialog.getByTestId("add-deck-start")).toBeEnabled();
});

// PRD #2662 M9d — Add a deck's first step, the TUI's `add-deck-where`: the
// cluster chosen, the agents installed here with Codex first, and Set it up
// by hand.
desktopScenario("add-deck-where", async (page) => {
  await page.addInitScript(() => window.localStorage.setItem("dot-agent-deck.add-deck.agent", "codex"));
  await overview(page, "docs", "&installed=claude,codex,opencode");
  await page.getByTestId("overview-add-deck").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck" });
  await expect(dialog.getByTestId("add-deck-where-cluster")).toBeChecked();
  await expect(dialog.getByTestId("add-deck-start")).toBeEnabled();
  await expect(dialog.getByTestId("add-deck-by-hand")).toBeEnabled();
});

// PRD #2662 M9d — Set it up by hand, the TUI's `add-deck-settings`: the
// fixture cluster's contexts, kubectl and helm found, the deck the cluster
// already holds, and `team-deck` typed as the name.
desktopScenario("add-deck-settings", async (page) => {
  await overview(page, "docs", "&installed=claude,codex,opencode");
  await page.getByTestId("overview-add-deck").click();
  await page.getByRole("dialog", { name: "Add a deck" }).getByTestId("add-deck-by-hand").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck in a Kubernetes cluster" });
  await expect(dialog.getByTestId("cluster-setup-tool-helm")).toContainText("helm v3.16.2");
  await expect(dialog.getByTestId("cluster-setup-found-r3v13wdk")).toContainText("review");
  await dialog.getByLabel("Deck name").fill("team-deck");
  await dialog.getByLabel("Deck name").blur();
});

// A credential the list does not name, typed: what it is for, and its Secret
// with the variable and the header it is sent in.
desktopScenario("add-deck-custom-credential", async (page) => {
  await overview(page, "docs", "&installed=claude,codex,opencode");
  await page.getByTestId("overview-add-deck").click();
  await page.getByRole("dialog", { name: "Add a deck" }).getByTestId("add-deck-by-hand").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck in a Kubernetes cluster" });
  await dialog.getByTestId("cluster-setup-advanced").click();
  await dialog.getByTestId("cluster-setup-add-credential").click();
  await dialog.getByLabel("What credential 1 is for").fill("custom:models.example.com");
  const secret = dialog.getByLabel("Secret of credential 1");
  await secret.fill("agent-secrets/models/key,env=MODELS_KEY");
  await secret.scrollIntoViewIfNeeded();
  await expect(secret).toBeFocused();
});

// PRD #2662 M9d — Prepare and show the command, the TUI's
// `add-deck-confirm`: without a usable helm, what it writes in the cluster
// and on this computer, before it writes.
desktopScenario("add-deck-confirm", async (page) => {
  await overview(page, "docs", "&installed=claude,codex,opencode&cluster-helm=missing");
  await page.getByTestId("overview-add-deck").click();
  await page.getByRole("dialog", { name: "Add a deck" }).getByTestId("add-deck-by-hand").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck in a Kubernetes cluster" });
  await expect(dialog.getByTestId("cluster-setup-found-r3v13wdk")).toContainText("review");
  await dialog.getByLabel("Deck name").fill("team-deck");
  await dialog.getByLabel("Agent CPU").fill("2");
  await dialog.getByLabel("Agent memory").fill("8Gi");
  await dialog.getByLabel("Agent memory").blur();
  await expect(dialog.getByTestId("cluster-setup-install")).toHaveText(/Prepare and show the command/);
  await dialog.getByTestId("cluster-setup-install").click();
  await expect(dialog.getByTestId("cluster-setup-confirm-writes")).toContainText("Before it shows the command, this writes:");
});

/** Set it up by hand with `team-deck` and its size typed, on a preview with `query`. */
async function setUpByHand(page: Page, query = ""): Promise<Locator> {
  await overview(page, "docs", `&installed=claude,codex,opencode${query}`);
  await page.getByTestId("overview-add-deck").click();
  await page.getByRole("dialog", { name: "Add a deck" }).getByTestId("add-deck-by-hand").click();
  const dialog = page.getByRole("dialog", { name: "Add a deck in a Kubernetes cluster" });
  await expect(dialog.getByTestId("cluster-setup-found-r3v13wdk")).toContainText("review");
  await dialog.getByLabel("Deck name").fill("team-deck");
  await dialog.getByLabel("Agent CPU").fill("2");
  await dialog.getByLabel("Agent memory").fill("8Gi");
  await dialog.getByLabel("Agent memory").blur();
  return dialog;
}

// PRD #2662 M9d — Check, the TUI's `add-deck-check`: its lines in place.
desktopScenario("add-deck-check", async (page) => {
  const dialog = await setUpByHand(page);
  await dialog.getByTestId("cluster-setup-check-button").click();
  const lines = dialog.getByTestId("cluster-setup-check");
  await expect(lines).toContainText("Permission to install");
  await lines.scrollIntoViewIfNeeded();
  await expect(lines).toBeInViewport();
});

// PRD #2662 M9d — Install, the TUI's `add-deck-installing`: each step done,
// the last one running.
desktopScenario("add-deck-installing", async (page) => {
  const dialog = await setUpByHand(page, "&cluster-install=held");
  await dialog.getByTestId("cluster-setup-install").click();
  const steps = dialog.getByTestId("cluster-setup-progress");
  await expect(steps.locator("li.is-pass")).toHaveCount(4);
  await expect(dialog.getByTestId("cluster-setup-back")).toBeDisabled();
});

// PRD #2662 M9d — Install refused because another Helm release has the name,
// the TUI's `add-deck-name-taken`.
desktopScenario("add-deck-name-taken", async (page) => {
  const dialog = await setUpByHand(page, "&cluster-name=taken");
  await dialog.getByTestId("cluster-setup-install").click();
  const steps = dialog.getByTestId("cluster-setup-progress");
  await expect(steps).toContainText("choose another name for this deck");
  await steps.scrollIntoViewIfNeeded();
});

// PRD #2662 M9d — Install refused because this deck's own earlier install is
// unfinished, with the command that clears it: the TUI's
// `add-deck-unfinished`.
desktopScenario("add-deck-unfinished", async (page) => {
  const dialog = await setUpByHand(page, "&cluster-name=unfinished");
  await dialog.getByTestId("cluster-setup-install").click();
  const steps = dialog.getByTestId("cluster-setup-progress");
  await expect(steps).toContainText("clear it with helm uninstall team-deck --kube-context kind-dot --namespace dot-agent-deck --wait");
  await steps.scrollIntoViewIfNeeded();
});

// PRD #2662 M9d — the installed deck ready, with Open it now: the TUI's
// `add-deck-ready`.
desktopScenario("add-deck-ready", async (page) => {
  const dialog = await setUpByHand(page, "&cluster-added=ready");
  await dialog.getByTestId("cluster-setup-install").click();
  await expect(dialog.getByTestId("cluster-readiness")).toContainText("Ready");
  await expect(dialog.getByTestId("cluster-setup-open")).toBeEnabled();
});

// PRD #2662 M9d — Open it now pressed, the TUI's `add-deck-opened`: the
// Dashboard on the new deck, which has no agents yet.
desktopScenario("add-deck-opened", async (page) => {
  const dialog = await setUpByHand(page, "&cluster=added&cluster-added=ready");
  await dialog.getByTestId("cluster-setup-install").click();
  await dialog.getByTestId("cluster-setup-open").click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByTestId("daemon-identity")).toContainText("team-deck");
  await expect(page.locator(".overview-row")).toHaveCount(0);
});

// PRD #2662 M9d — Change install settings, the TUI's
// `change-install-settings`, opened from agent_image in Settings → Substrate.
desktopScenario("change-install-settings", async (page) => {
  const panel = await openSubstrateSettings(page);
  await panel.getByRole("button", { name: "Change install settings: agent_image" }).click();
  const view = panel.getByTestId("substrate-install-settings");
  await expect(view.getByTestId("substrate-install-row-agent_image")).toContainText("set at install");
  await expect(view.getByTestId("substrate-row-size.memory")).toBeVisible();
});

// Issue #2663 — what Add a deck leaves behind: the deck the agent registered
// with `remote add staging dev@staging.example --service`, which reaches the
// app's deck list as `remotes.toml` changes. These are those settings.
const ADDED_DECK_SETTINGS = {
  version: 1,
  appearance: { mode: "dark" },
  zoom: { level: 1 },
  endpoints: {
    remote: [{ host: "staging.example", user: "dev", id: "deck0000000000bb", name: "staging", port: 22, socket: "/run/user/1000/dot-agent-deck/attach.sock" }],
    selection: "all",
  },
};

desktopScenario("add-deck-added-settings", async (page) => {
  await page.addInitScript((settings) => {
    window.localStorage.setItem("dot-agent-deck.desktop-settings", JSON.stringify(settings));
  }, ADDED_DECK_SETTINGS);
  await page.goto("/?fixture=1&state=docs-added");
  await page.getByTestId("open-settings").click();
  await page.getByTestId("settings-section-decks").click();
  await expect(page.getByTestId("settings-panel-decks")).toBeVisible();
  const choice = page.getByTestId("deck-choice-deck0000000000bb");
  await expect(choice).toContainText("staging");
  await choice.click();
  await expect(page.getByLabel("Daemon name")).toHaveValue("staging");
});

desktopScenario("add-deck-added", async (page) => {
  await page.addInitScript((settings) => {
    window.localStorage.setItem("dot-agent-deck.desktop-settings", JSON.stringify(settings));
  }, ADDED_DECK_SETTINGS);
  await overview(page, "docs-added");
  const staging = page.getByTestId("daemon-group").filter({ has: page.getByTestId("daemon-identity").getByText("staging", { exact: true }) });
  await expect(staging).toBeVisible();
  await expect(page.locator(".overview-row").filter({ hasText: "add a deck" })).toBeVisible();
  await staging.scrollIntoViewIfNeeded();
});

// PRD #1487 — Upgrade on a remote daemon older than the app, stopped at the
// question the daemon asks while agents are running: the fixture's `upgrade`
// fleet, whose dev@build-box deck runs an older release with agents on it.
desktopScenario("daemon-upgrade", async (page) => {
  await page.goto("/?fixture=1&state=upgrade");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  const buildBox = page.getByTestId("daemon-group").filter({ has: page.getByTestId("daemon-identity").getByText("dev@build-box", { exact: true }) });
  await buildBox.getByTestId("daemon-upgrade").click();
  await page.getByTestId("upgrade-start").click();
  await expect(page.getByTestId("upgrade-decision")).toBeVisible();
  await expect(page.getByTestId("upgrade-stage-installing")).toHaveAttribute("data-state", "done");
  await expect(page.getByTestId("upgrade-at-stake").getByRole("listitem").first()).toBeVisible();
});

// Issue #1600 — Upgrade all from the Dashboard's top bar over the `upgrade`
// fleet, stopped at dev@build-box's own question while ci@runner-7 waits.
// Nothing is installed; the fixture bridge plays the crate's batch.
desktopScenario("upgrade-all", async (page) => {
  await page.goto("/?fixture=1&state=upgrade");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-upgrade-all").click();
  await expect(page.getByTestId("upgrade-all-start")).toBeVisible();
  await page.getByTestId("upgrade-all-start").click();
  await expect(page.getByTestId("upgrade-all-decision")).toBeVisible();
  await expect(page.getByTestId("upgrade-all-at-stake").getByRole("listitem").first()).toBeVisible();
});

// Issue #1635 — upgrading the app: the `docs` dashboard behind the
// newer-release banner and the rail's upgrade button, and the dialog the
// banner opens, stopped at its question. The fixture's stand-in plays a
// `.dmg` app and a Homebrew CLI on v0.46.0 with v0.47.0 out; since issue
// #2062 the banner's dialog covers the CLI too, after the app. Nothing is
// installed.
desktopScenario("self-upgrade", async (page) => {
  await page.goto("/?fixture=1&state=docs&selfupgrade=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.locator(".overview-row")).toHaveCount(4);
  await expect(page.getByTestId("self-upgrade-rail")).toBeVisible();
  await page.getByTestId("self-upgrade-banner-open").click();
  await expect(page.getByTestId("self-upgrade-dialog")).toHaveAttribute("data-phase", "confirm");
  await expect(page.getByTestId("self-upgrade-confirm")).toHaveAttribute("data-copy", "app");
  await expect(page.getByTestId("self-upgrade-plan-cli")).toBeVisible();
  await expect(page.getByTestId("self-upgrade-then")).toBeVisible();
});

// Issue #1753 — upgrading this machine's CLI from the Local daemon section:
// the app is current, so there is no banner, and the Homebrew CLI is one
// release behind; the dialog Upgrade opens, stopped at its question.
desktopScenario("local-cli-upgrade", async (page) => {
  await page.goto("/?fixture=1&state=docs&selfupgrade=cli");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.locator(".overview-row")).toHaveCount(4);
  await expect(page.getByTestId("self-upgrade-banner")).toHaveCount(0);
  await page.getByRole("button", { name: "Upgrade the CLI on this machine" }).click();
  await expect(page.getByTestId("self-upgrade-dialog")).toHaveAttribute("data-phase", "confirm");
  await expect(page.getByTestId("self-upgrade-confirm")).toHaveAttribute("data-copy", "cli");
  await expect(page.getByTestId("self-upgrade-then")).toBeVisible();
});

// Issue #2465 — a release resource collector behind a current CLI, offered on
// its own from the Local daemon section: the app and the CLI are current, so
// there is no banner; the dialog Upgrade opens, stopped at its question.
desktopScenario("local-collector-upgrade", async (page) => {
  await page.goto("/?fixture=1&state=docs&selfupgrade=collector");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.locator(".overview-row")).toHaveCount(4);
  await expect(page.getByTestId("self-upgrade-banner")).toHaveCount(0);
  await page.getByRole("button", { name: "Upgrade the resource collector on this machine" }).click();
  await expect(page.getByTestId("self-upgrade-dialog")).toHaveAttribute("data-phase", "confirm");
  await expect(page.getByTestId("self-upgrade-plan-cli")).toHaveAttribute("data-action", "upgrade-collector");
  await expect(page.getByTestId("self-upgrade-then")).toBeVisible();
});

// PRD #3014 — desktop-only: the TUI has no Brief. An agent's page, in the Brief
// tab beside its Terminal, on the fixture's Brief scene
// (`/?fixture=1&state=docs&brief=…`): "Plan / architecture", an ordinary agent
// the user started, holds a design decision for the user. The scenes follow the
// user's path: Terminal with the Brief tab beside it, Brief before the first
// page, the page, a button's preview, its press, the agent asking in its
// terminal, a deck too old for Brief, and the Dashboard's notice of a press
// whose agent was closed before it was confirmed.
const BRIEF_AGENT = "Plan / architecture";
const BRIEF_PROMPT = "Go with option A, the retry queue. Write the plan, then ask me before you change the payments API.";

// The page the agent designed, in HTML. It uses only the deck's theme
// variables, so it follows the app's light or dark theme, and runs no script of
// its own.
const BRIEF_PAGE_HTML = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Checkout retry</title>
<style>
  body { margin: 0; padding: 18px 22px 22px; background: var(--deck-bg); color: var(--deck-text); font: 14px/1.5 var(--deck-font); }
  .eyebrow { color: var(--deck-muted); font-size: 12px; letter-spacing: .08em; text-transform: uppercase; }
  h1 { margin: 4px 0 6px; font-size: 24px; line-height: 1.2; }
  h1 em { font-style: normal; color: var(--deck-attention); }
  .lede { margin: 0 0 16px; color: var(--deck-muted); max-width: 70ch; }
  h2 { font-size: 12px; letter-spacing: .08em; text-transform: uppercase; color: var(--deck-muted); margin: 0 0 8px; }
  .cards { display: grid; grid-template-columns: repeat(2, 1fr); gap: 14px; margin-bottom: 18px; }
  .card { background: var(--deck-surface); border: 1px solid var(--deck-line); border-top: 3px solid var(--deck-line); border-radius: var(--deck-radius); padding: 14px; display: flex; flex-direction: column; gap: 8px; }
  .card.pick { border-top-color: var(--deck-accent); }
  .card h3 { margin: 0; font-size: 16px; }
  .card p { margin: 0; color: var(--deck-muted); }
  .pill { font-size: 11px; font-weight: 600; padding: 1px 8px; border-radius: 99px; background: var(--deck-ok-soft); color: var(--deck-ok); margin-left: 6px; }
  .actions { margin-top: auto; padding-top: 4px; }
  button { font: inherit; font-weight: 600; border-radius: var(--deck-radius); padding: 6px 12px; cursor: pointer; border: 1px solid var(--deck-line); background: var(--deck-sunken); color: var(--deck-text); }
  button.primary { background: var(--deck-accent); border-color: var(--deck-accent); color: var(--deck-bg); }
  ul { margin: 0; padding-left: 20px; }
  li { margin: 3px 0; }
  code { font-family: var(--deck-mono); font-size: 13px; }
</style></head>
<body>
  <section id="headline">
    <div class="eyebrow">Checkout retry · storefront</div>
    <h1>The design is ready. <em>One decision is yours.</em></h1>
    <p class="lede">A failed payment loses the order today: the checkout view shows an error and forgets the basket. Both options below keep the basket and let the customer try again.</p>
  </section>
  <section id="decision">
    <h2>Where should the retry live?</h2>
    <div class="cards">
      <div class="card pick">
        <h3>A. A retry queue on the server <span class="pill">recommended</span></h3>
        <p>Retries survive a closed tab, and one place holds the back-off. It adds a field to the payments API.</p>
        <div class="actions"><button id="option-a" class="primary" data-fleet-decision="retry" data-fleet-prompt="${BRIEF_PROMPT}">Go with A</button></div>
      </div>
      <div class="card">
        <h3>B. A retry button in the browser</h3>
        <p>Smaller, and the API stays as it is. A customer who closes the tab still loses the order.</p>
        <div class="actions"><button id="option-b" data-fleet-decision="retry" data-fleet-prompt="Go with option B, the retry button in the browser. Write the plan.">Go with B</button></div>
      </div>
    </div>
  </section>
  <section id="read">
    <h2>What I read</h2>
    <ul>
      <li><code>src/components/CheckoutView.tsx</code>: drops the basket when a payment fails</li>
      <li><code>src/api/payments.ts</code>: safe to call twice for one order</li>
    </ul>
  </section>
</body></html>`;

/** Open {@link BRIEF_AGENT}'s pane, on its Terminal tab, from its Dashboard row. `scene` is the fixture's `brief=` value; none is a deck too old for Brief. */
async function openBriefAgent(page: Page, scene?: "page" | "empty"): Promise<Locator> {
  await useDomTerminal(page);
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await overview(page, "docs", scene === undefined ? "" : `&brief=${scene}`);
  await page.getByRole("row", { name: `Open ${BRIEF_AGENT} agent`, exact: true }).locator(".overview-state .status-label").click();
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane.getByRole("tab", { name: "Terminal", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(pane.getByRole("tab", { name: "Brief", exact: true })).toBeVisible();
  return pane;
}

/** What the deck lists next for {@link BRIEF_AGENT}, through the fixture's own hook: its status, the page it holds and when the deck asked for a fresh one. */
async function relistBrief(page: Page, change: { status?: AgentStatus; html?: string; scripts?: boolean; askedAt?: string; refs?: FleetDispatcher["checkedRefs"] }): Promise<void> {
  await page.evaluate(({ status, html, scripts, askedAt, refs }) => {
    type Hook = { snapshot: () => FleetDispatcher; push: (next: FleetDispatcher) => void; setStatus: (status: AgentStatus) => void };
    // Through unknown: the browser specs declare the hook on Window with a type of their own.
    const hook = (window as unknown as { __dadFixtureBrief: Hook }).__dadFixtureBrief;
    if (status !== undefined) hook.setStatus(status);
    const next = hook.snapshot();
    // A Brief row carries the daemon's own word, where the agent's record says `running`.
    if (status === "running") next.status = "working";
    if (askedAt !== undefined) next.askedAt = askedAt;
    if (refs !== undefined) next.checkedRefs = refs;
    if (html !== undefined) {
      next.view = {
        revision: 5,
        viewId: "fixture-brief-5-89abcdef01234567",
        composedAt: "2026-09-01T11:42:00Z",
        messages: [
          { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json" } },
          { version: "1.0", updateComponents: { surfaceId: "fleet", components: [{ id: "root", component: scripts ? "ScriptPage" : "HtmlPage", html }] } },
        ],
      };
      // As the fixture's own page has it; the row's type does not name it.
      Object.assign(next.view, { catalogVersion: scripts ? 4 : 3 });
    }
    hook.push(next);
  }, change);
}

/** {@link BRIEF_AGENT}'s Brief open on the page it designed, composed 18 minutes ago, with a fresh one asked for as Brief opened. */
async function openBriefPage(page: Page): Promise<{ pane: Locator; frame: FrameLocator }> {
  const pane = await openBriefAgent(page, "page");
  await relistBrief(page, { html: BRIEF_PAGE_HTML, askedAt: "2026-09-01T12:00:00Z" });
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  const holder = pane.getByTestId("fleet-view-page-root");
  const frame = holder.frameLocator("iframe");
  await expect(frame.getByRole("heading", { name: /The design is ready/ })).toBeVisible();
  // The bridge has sized the frame to its page: no scroll bar inside it.
  await expect.poll(async () => holder.locator("iframe").evaluate((node) => {
    const drawn = (node as HTMLIFrameElement).getBoundingClientRect().height;
    return drawn > 300;
  })).toBe(true);
  // The page's buttons send nothing for the half second a user needs to read what just came in.
  await expect(frame.locator("html:not([data-deck-fresh]):not([data-fleet-brought])")).toHaveCount(1);
  return { pane, frame };
}

/** Go with A pressed while the agent was idle, so the deck delivered it at once, and the agent now works on it. */
async function pressBriefOption(page: Page): Promise<{ pane: Locator; frame: FrameLocator }> {
  const { pane, frame } = await openBriefPage(page);
  const option = frame.locator("#option-a");
  await option.click();
  await expect(option).toHaveAttribute("data-fleet-stage", "delivered");
  await relistBrief(page, { status: "running" });
  await expect(option).toHaveAttribute("data-fleet-stage", "working");
  // The press leaves the button focused and under the pointer, which shows its preview over the dock: these pictures are of the press.
  await option.blur();
  await page.mouse.move(0, 0);
  await expect(pane.getByTestId("fleet-view-page-hover-root")).toHaveCount(0);
  return { pane, frame };
}

// The way in: the agent's pane on Terminal, with the Brief tab beside it.
desktopScenario("brief-terminal", async (page) => {
  const pane = await openBriefAgent(page, "page");
  await expect(pane.locator(".xterm-rows")).toContainText("The retry design is ready for your decision.");
});

// Brief just opened on an agent that has sent no page: the deck asked for one,
// and the waiting picture stands where it will show.
desktopScenario("brief-empty", async (page) => {
  const pane = await openBriefAgent(page, "empty");
  await relistBrief(page, { askedAt: "2026-09-01T12:00:00Z" });
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  await expect(pane.getByTestId("brief-waiting")).toBeVisible();
  await expect(pane.getByTestId("fleet-view-header")).toContainText(/no page yet.*page requested \d\d:\d\d/);
  await expect(pane.getByRole("button", { name: "Refresh", exact: true })).toBeVisible();
});

// The same Brief once the agent stopped at a question in its terminal before it
// sent its first page: no waiting picture, and the way to its terminal.
desktopScenario("brief-empty-needs-you", async (page) => {
  const pane = await openBriefAgent(page, "empty");
  await relistBrief(page, { askedAt: "2026-09-01T12:00:00Z" });
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  await relistBrief(page, { status: "needs_input" });
  await expect(pane.getByTestId("brief-terminal-needs-you").getByRole("button", { name: "Open Terminal" })).toBeVisible();
  await expect(pane.getByTestId("brief-waiting")).toHaveCount(0);
});

// The page the agent designed, under the deck's own line: when it was composed,
// how long ago, that a fresh one was asked for, and Refresh.
desktopScenario("brief-page", async (page) => {
  const { pane, frame } = await openBriefPage(page);
  await expect(frame.getByRole("button", { name: "Go with A" })).toBeVisible();
  await expect(pane.getByTestId("fleet-view-age")).toHaveText("18m ago");
  await expect(pane.getByTestId("fleet-view-header")).toContainText(/update requested \d\d:\d\d/);
  await expect(pane.getByRole("button", { name: "Refresh", exact: true })).toBeVisible();
});

// A page with a form of its own, opened in a browser, which has no view to run
// it in: a note says to open it in the desktop app (PRD #3038). The page itself
// is a native view, so its pictures come from the real window.
desktopScenario("brief-scripts-browser", async (page) => {
  const pane = await openBriefAgent(page, "page");
  await relistBrief(page, { html: "<h1>Roll out</h1><form><input id=\"share\"><button>Start</button></form><script>/* the form's own */</script>", scripts: true });
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  await expect(pane.getByTestId("fleet-view-page-needs-app-root")).toBeVisible();
});

// The badges the deck fills in, each of which opens what it names, with the
// keyboard's focus on the first.
desktopScenario("brief-badges", async (page) => {
  const pane = await openBriefAgent(page, "page");
  const reference = (kind: string, number: number, title: string, result: Record<string, unknown>) => ({ type: "reference", kind, claim: `acme/storefront#${number}`, repo: "acme/storefront", number, url: `https://github.com/acme/storefront/${kind === "issue" ? "issues" : "pull"}/${number}`, result: { status: "checked", title, stale: false, ...result } });
  await relistBrief(page, {
    html: `<!doctype html><html><head><style>body{margin:0;padding:18px 22px 22px;background:var(--deck-bg);color:var(--deck-text);font:14px/1.5 var(--deck-font)} h1{margin:0 0 12px;font-size:24px} li{margin:8px 0}</style></head><body><h1>Checkout retry is ready to review</h1><ul><li>The change: <span data-fleet-ref="pr:214"></span></li><li>What it fixes: <span data-fleet-ref="issue:198"></span></li><li>Who tests it: <span data-fleet-ref="agent:tester"></span></li></ul></body></html>`,
    refs: {
      "pr:214": reference("pull_request", 214, "Keep the basket when a payment fails", { state: "open", verdict: "needs_review" }),
      "issue:198": reference("issue", 198, "A failed payment loses the order", { state: "open" }),
      "agent:tester": { type: "agent", agent: "tester", agent_id: "tester", status: "working" },
    },
  });
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  const frame = pane.getByTestId("fleet-view-page-root").frameLocator("iframe");
  await expect(frame.getByRole("link")).toHaveText([/#214/, /#198/, /tester/]);
  await frame.getByRole("heading").click();
  await page.keyboard.press("Tab");
  await expect(frame.getByRole("link", { name: /#214/ })).toBeFocused();
  await expect(pane.getByTestId("fleet-view-page-hover-root")).toHaveText("Opens pull request #214 in your browser");
});

// Go with A under keyboard focus: the dock under the page shows the exact text
// the button sends, before it is pressed. The pointer shows the same; focus is
// used because the capture parks the pointer off the page.
desktopScenario("brief-press-preview", async (page) => {
  const { pane, frame } = await openBriefPage(page);
  const option = frame.getByRole("button", { name: "Go with A" });
  await page.keyboard.press("Shift");
  await option.focus();
  expect(await option.evaluate((node) => node.matches(":focus-visible"))).toBe(true);
  await expect(pane.getByTestId("fleet-view-page-hover-root")).toContainText(BRIEF_PROMPT);
});

// The same button pressed and delivered, the agent working on it: the button
// shows the turning gear, and the dock says the press was delivered, with the
// exact text that went out.
desktopScenario("brief-press-progress", async (page) => {
  const { pane, frame } = await pressBriefOption(page);
  await expect(frame.locator("#option-a [data-deck-icon=gear]")).toBeVisible();
  const progress = pane.getByTestId("fleet-view-page-progress-root");
  await expect(progress).toContainText("Delivered");
  await expect(progress).toContainText(BRIEF_PROMPT);
});

// The agent then stopped at a question in its terminal while the user is on
// Brief: the Terminal tab says Needs you, and the dock has Open Terminal.
desktopScenario("brief-needs-you", async (page) => {
  const { pane, frame } = await pressBriefOption(page);
  await relistBrief(page, { status: "needs_input" });
  await expect(pane.getByRole("tab", { name: "Terminal, Needs you", exact: true })).toBeVisible();
  await expect(pane.getByRole("tab", { name: "Brief", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(pane.getByTestId("brief-terminal-needs-you").getByRole("button", { name: "Open Terminal" })).toBeInViewport();
  await expect(frame.locator("#option-a")).toHaveAttribute("data-fleet-stage", "needs-you");
});

// Brief chosen on a deck too old for it: what to do about it, and that nothing
// was sent to the agent.
desktopScenario("brief-older-deck", async (page) => {
  const pane = await openBriefAgent(page);
  await pane.getByRole("tab", { name: "Brief", exact: true }).click();
  await expect(pane.getByTestId("brief-needs-update")).toBeVisible();
});

// Go with A pressed while the agent was busy, so the press waited, and the
// agent then closed: its pane is gone, so the Dashboard has the warning, with
// the agent's name, the exact text and Dismiss.
desktopScenario("brief-lost-press", async (page) => {
  const { pane, frame } = await openBriefPage(page);
  await relistBrief(page, { status: "running" });
  const option = frame.locator("#option-a");
  await option.click();
  await expect(option).toHaveAttribute("data-fleet-stage", "waiting");
  // From Terminal: a selected Brief keeps the pane open once its agent is gone.
  await pane.getByRole("tab", { name: "Terminal", exact: true }).click();
  await pane.getByRole("button", { name: "Close agent", exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Close agent", exact: true }).click();
  await expect(pane).toHaveCount(0);
  await expect(page.getByRole("row", { name: `Open ${BRIEF_AGENT} agent`, exact: true })).toHaveCount(0);
  const notice = page.getByTestId("overview-lost-press");
  await expect(notice).toHaveCount(1);
  await expect(notice).toContainText(BRIEF_AGENT);
  await expect(notice).toContainText(BRIEF_PROMPT);
  await expect(notice.getByRole("button", { name: "Dismiss" })).toBeVisible();
});

// PRD #2662 — the Substrate settings of a deck in a cluster. The values are the TUI
// captures' (`SUBSTRATE_*` in tests/e2e_docs_screenshots.rs), so the two
// clients' images show the same settings and the same check.
// Pinned by digest, as the image setting requires.
const SUBSTRATE_IMAGE = "registry.example.test/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";

// `scene` adds the fixture's Substrate options (`substrateFixtureOptions` in
// desktop/src/lib/bridge.ts): a held save, an unanswered one, or a named check
// report.
async function openSubstrateSettings(page: Page, scene = ""): Promise<Locator> {
  await page.goto(`/?fixture=1&state=docs&substrate=1${scene}`);
  await page.getByTestId("open-settings").click();
  await page.getByTestId("settings-section-substrate").click();
  const panel = page.getByTestId("settings-panel-substrate");
  await expect(panel.getByTestId("substrate-row-size.memory")).toBeVisible();
  return panel;
}

async function setSubstrate(panel: Locator, key: string, value: string): Promise<void> {
  await panel.getByRole("button", { name: `Edit ${key}`, exact: true }).click();
  await panel.getByLabel(`New value for ${key}`).fill(value);
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.getByText(`Saved ${key}.`)).toBeVisible();
}

// PRD #2662 M9b — a deck in a cluster in the Daemon selector, and what choosing
// it shows (`cluster=<scene>`, `fixtureClusterScene` in desktop/src/data/fixture.ts).
// The deck is the one the TUI captures connect to (`CLUSTER_DECK` in
// tests/e2e_docs_screenshots.rs).
async function listClusterDeck(page: Page, scene: string): Promise<Locator> {
  await page.goto(`/?fixture=1&state=docs&cluster=${scene}`);
  await page.getByTestId("deck-selector-toggle").click();
  const deck = page.getByTestId("deck-selector-option-cluster:k7m2q4xa");
  await expect(deck).toContainText("team-deck");
  // Its address is the option's tooltip, which no screenshot shows.
  await expect(deck).toHaveAttribute("title", "kubectl: prod, namespace agent-decks");
  return deck;
}

async function chooseClusterDeck(page: Page, scene: string): Promise<void> {
  await (await listClusterDeck(page, scene)).click();
  await expect(page.getByTestId("deck-selector-current")).toHaveText("team-deck");
}

desktopScenario("cluster-deck-list", async (page) => {
  await (await listClusterDeck(page, "open")).hover();
});

desktopScenario("cluster-deck-open", async (page) => {
  await chooseClusterDeck(page, "open");
  await expect(page.locator(".overview-row")).toHaveCount(2);
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate");
});

desktopScenario("cluster-deck-no-kubectl", async (page) => {
  await chooseClusterDeck(page, "no-kubectl");
  const note = page.getByTestId("overview-disconnected");
  await expect(note).toContainText("kubectl was not found");
  await expect(note.getByRole("button", { name: "Reconnect" })).toBeVisible();
});

desktopScenario("cluster-deck-forward-lost", async (page) => {
  await chooseClusterDeck(page, "forward-lost");
  const note = page.getByTestId("overview-disconnected");
  await expect(note).toContainText("kubectl said: error: lost connection to pod");
  await expect(note.getByRole("button", { name: "Reconnect" })).toBeVisible();
});

// PRD #2662 M9e — what can be done with that deck, from the ⋯ menu of its
// section on the Dashboard. `scene` adds the cluster setup fixture's options.
async function openClusterDeckMenu(page: Page, scene = ""): Promise<void> {
  await chooseClusterDeck(page, `open${scene}`);
  await page.getByTestId("daemon-more").click();
  await expect(page.getByTestId("daemon-cluster-remove")).toBeVisible();
}

async function askToRemove(page: Page, scene = ""): Promise<Locator> {
  await openClusterDeckMenu(page, scene);
  await page.getByTestId("daemon-cluster-remove").click();
  const dialog = page.getByTestId("cluster-manage-dialog");
  await expect(dialog.getByTestId("cluster-manage-warning")).toContainText("its 2 agents");
  return dialog;
}

desktopScenario("cluster-deck-actions", async (page) => {
  await openClusterDeckMenu(page);
  await expect(page.getByTestId("daemon-cluster-upgrade-all")).toBeVisible();
});

desktopScenario("cluster-deck-remove", async (page) => {
  await expect((await askToRemove(page)).getByTestId("cluster-manage-confirm")).toBeEnabled();
});

desktopScenario("cluster-deck-remove-short", async (page) => {
  const dialog = await askToRemove(page);
  let height = 260;
  const { width } = page.viewportSize()!;
  const confirm = dialog.getByTestId("cluster-manage-confirm");
  // Short enough to cut the dialog off, and just tall enough to show its disabled button.
  await expect(async () => {
    height += 4;
    await page.setViewportSize({ width, height });
    await expect(confirm).toBeInViewport({ ratio: 1, timeout: 100 });
  }).toPass({ intervals: [0], timeout: 20_000 });
  await expect(dialog.getByTestId("cluster-manage-too-small")).toBeInViewport({ ratio: 1 });
  await expect(confirm).toBeDisabled();
});

desktopScenario("cluster-deck-removed", async (page) => {
  const dialog = await askToRemove(page);
  await dialog.getByTestId("cluster-manage-confirm").click();
  await expect(dialog.getByTestId("cluster-manage-result")).toContainText("A Substrate owner runs these.");
  // Back up from the owner's commands at its end to the steps.
  await dialog.getByTestId("cluster-manage-log").evaluate((log) => { log.scrollTop = 0; });
  await expect(dialog.getByText("✓ Check your access")).toBeInViewport();
});

desktopScenario("cluster-deck-refused-agent-pane", async (page) => {
  const dialog = await askToRemove(page, "&cluster-removal=agent");
  await dialog.getByTestId("cluster-manage-confirm").click();
  await expect(dialog.getByTestId("cluster-manage-result")).toContainText("Refused: this request came from an agent");
});

desktopScenario("cluster-deck-upgrade", async (page) => {
  await openClusterDeckMenu(page);
  await page.getByTestId("daemon-cluster-upgrade").click();
  await expect(page.getByTestId("cluster-manage-warning")).toContainText("GitOps");
  await expect(page.getByTestId("cluster-manage-confirm")).toBeEnabled();
});

desktopScenario("cluster-deck-upgrade-all", async (page) => {
  await openClusterDeckMenu(page);
  await page.getByTestId("daemon-cluster-upgrade-all").click();
  await expect(page.getByTestId("cluster-manage-detail")).toContainText("review");
  await expect(page.getByTestId("cluster-manage-confirm")).toBeEnabled();
});

async function openChangeCredentials(page: Page): Promise<Locator> {
  const panel = await openSubstrateSettings(page);
  await panel.getByRole("button", { name: "Change install settings: agent_image" }).click();
  await panel.getByTestId("substrate-change-credentials").click();
  const dialog = page.getByTestId("cluster-manage-dialog");
  await expect(dialog.getByTestId("cluster-manage-apply")).toBeVisible();
  return dialog;
}

desktopScenario("cluster-deck-credentials", async (page) => {
  await openChangeCredentials(page);
});

desktopScenario("cluster-deck-credentials-confirm", async (page) => {
  const dialog = await openChangeCredentials(page);
  await dialog.getByTestId("cluster-manage-apply").click();
  await expect(dialog.getByTestId("cluster-manage-detail")).toContainText("git:github.com from agent-secrets/github");
  await expect(dialog.getByTestId("cluster-manage-confirm")).toBeEnabled();
});

desktopScenario("cluster-deck-being-removed", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-removing=1");
  await expect(panel.getByText("Being removed")).toBeVisible();
});

desktopScenario("substrate-entry", async (page) => {
  await page.goto("/?fixture=1&state=docs&substrate=1");
  await page.getByTestId("open-settings").click();
  await expect(page.getByTestId("settings-section-substrate")).toBeVisible();
  await page.getByTestId("settings-section-substrate").hover();
});

desktopScenario("substrate-settings", async (page) => {
  const panel = await openSubstrateSettings(page);
  await expect(panel.getByTestId("substrate-row-control_api")).toContainText("set at install");
});

desktopScenario("substrate-edit", async (page) => {
  const panel = await openSubstrateSettings(page);
  await panel.getByRole("button", { name: "Edit image", exact: true }).click();
  await panel.getByLabel("New value for image").fill(SUBSTRATE_IMAGE);
  await expect(panel.getByRole("button", { name: "Save", exact: true })).toBeVisible();
});

// The daemon has the save and has not answered (`substrate-hold=image`): the
// edit stays open, saving, with Cancel disabled.
desktopScenario("substrate-saving", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-hold=image");
  await panel.getByRole("button", { name: "Edit image", exact: true }).click();
  await panel.getByLabel("New value for image").fill(SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  const row = panel.getByTestId("substrate-row-image");
  await expect(row.getByRole("button", { name: "Saving…" })).toBeDisabled();
  await expect(row.getByRole("button", { name: "Cancel" })).toBeDisabled();
});

// The daemon wrote the save and its answer was lost
// (`substrate-unanswered=image`): the edit is closed, the message says the
// image was not confirmed, and the row shows the value read back.
desktopScenario("substrate-unconfirmed", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-unanswered=image");
  await panel.getByRole("button", { name: "Edit image", exact: true }).click();
  await panel.getByLabel("New value for image").fill(SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.getByTestId("substrate-unconfirmed")).toContainText("image was not confirmed");
  await expect(panel.getByTestId("substrate-row-image")).toContainText(SUBSTRATE_IMAGE);
  await expect(panel.getByLabel("New value for image")).toHaveCount(0);
  await panel.getByTestId("substrate-unconfirmed").scrollIntoViewIfNeeded();
});

// The save's connection is refused before anything is sent
// (`substrate-unsent=image`): the edit stays open with the typed value, and
// the message says the image was not saved because it was not sent.
desktopScenario("substrate-not-sent", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-unsent=image");
  await panel.getByRole("button", { name: "Edit image", exact: true }).click();
  await panel.getByLabel("New value for image").fill(SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  const row = panel.getByTestId("substrate-row-image");
  await expect(row.getByRole("alert")).toContainText("image was not saved: it was not sent to the deck");
  await expect(panel.getByLabel("New value for image")).toHaveValue(SUBSTRATE_IMAGE);
  await expect(row.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
  await row.getByRole("alert").scrollIntoViewIfNeeded();
});

// The daemon wrote the save, its answer was lost, and the reading after it
// failed too (`substrate-unanswered=image&substrate-unreadable=1`): the panel
// says both, that the image was not confirmed and that the settings could
// not be read.
desktopScenario("substrate-unconfirmed-unreadable", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-unanswered=image&substrate-unreadable=1");
  await panel.getByRole("button", { name: "Edit image", exact: true }).click();
  await panel.getByLabel("New value for image").fill(SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Save", exact: true }).click();
  await expect(panel.getByTestId("substrate-unconfirmed")).toContainText("image was not confirmed");
  await expect(panel.getByText("The settings could not be read:", { exact: false })).toBeVisible();
  await panel.getByTestId("substrate-unconfirmed").scrollIntoViewIfNeeded();
});

// Every setting set, then Test connection against the fixture's
// report `report` (tests/fixtures/substrate-check-reports.json), with the
// router's line in view.
async function checkSubstrateAgainst(page: Page, report: string): Promise<Locator> {
  const panel = await openSubstrateSettings(page, `&substrate-check=${report}`);
  await setSubstrate(panel, "image", SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Test connection", exact: true }).click();
  return panel.getByTestId("substrate-report");
}

desktopScenario("substrate-check-pass", async (page) => {
  const report = await checkSubstrateAgainst(page, "router-pass");
  await expect(report.getByTestId("substrate-piece-router")).toContainText("accepted the deck's identity");
  await expect(report).toContainText("The deck can reach Substrate.");
  await report.getByTestId("substrate-piece-router").scrollIntoViewIfNeeded();
});

desktopScenario("substrate-check-router-fail", async (page) => {
  const report = await checkSubstrateAgainst(page, "router-fail");
  await expect(report.getByTestId("substrate-piece-router")).toContainText("did not confirm the deck's identity");
  await expect(report).toContainText("The deck cannot use Substrate yet");
  await report.getByTestId("substrate-piece-router").scrollIntoViewIfNeeded();
});

// PRD #2662 M9b: the check's warning that the deck's account may request
// certificates, which does not fail the check.
desktopScenario("substrate-check-certificates", async (page) => {
  const report = await checkSubstrateAgainst(page, "certificates-allowed");
  const piece = report.getByTestId("substrate-piece-certificate_requests");
  await expect(piece).toContainText("may request certificates cluster-wide");
  await expect(report).toContainText("The deck can reach Substrate.");
  await piece.scrollIntoViewIfNeeded();
});

// PRD #2662 M9a — New agent on a deck in a cluster, whose fixture reports an
// agent's link as `state` (`1` for connected), filled in as the TUI's image is.
async function repositoryInNewAgent(page: Page, state: string): Promise<void> {
  await page.goto(`/?fixture=1&state=docs&substrate=${state}`);
  await page.getByTestId("overview-new-agent").click();
  await page.getByTestId("new-agent-repository").fill("https://github.com/acme/widgets");
  await page.getByTestId("new-agent-memory").fill("16Gi");
  await page.getByTestId("new-agent-command").fill("claude");
  await page.getByTestId("new-agent-command").evaluate((input) => (input as HTMLInputElement).blur());
}

desktopScenario("substrate-new-agent", async (page) => {
  await repositoryInNewAgent(page, "1");
  await expect(page.getByTestId("new-agent-cpu-source")).toHaveText("2, the deck's default");
  await expect(page.getByTestId("new-agent-memory-source")).toHaveText("set here");
});

// PRD #2662 M9f — press Review and wait for what would run to take answers.
async function reviewStart(page: Page): Promise<Locator> {
  await page.getByTestId("new-agent-start").click();
  const review = page.getByTestId("repository-review");
  await expect(review.getByTestId("repository-review-body")).toBeVisible();
  await expect(review).toHaveAttribute("data-keys-ready", "true");
  return review;
}

async function startReviewed(page: Page): Promise<void> {
  const review = await reviewStart(page);
  await review.getByRole("button", { name: "Start" }).click();
}

// The same form asking for a team of the repository's, `scene` being what the
// preview's repository answers.
async function teamInNewAgent(page: Page, scene: string): Promise<void> {
  await page.goto(`/?fixture=1&state=docs&substrate=1&repository=${scene}`);
  await page.getByTestId("overview-new-agent").click();
  await page.getByTestId("new-agent-repository").fill("https://github.com/acme/widgets");
  await page.getByTestId("new-agent-team").click();
  await page.getByTestId("new-agent-task").fill("Fix the failing checkout.");
  await page.getByTestId("new-agent-task").evaluate((input) => (input as HTMLInputElement).blur());
}

desktopScenario("repository-team-form", async (page) => {
  await teamInNewAgent(page, "new");
  await expect(page.getByTestId("new-agent-review-first")).toBeVisible();
});

// That team running: its coder has an image of its own, which its pane's
// header names.
desktopScenario("substrate-role-image", async (page) => {
  await useDomTerminal(page);
  await teamInNewAgent(page, "new");
  const review = await reviewStart(page);
  await expect(review.getByTestId("repository-review-role").nth(1)).toContainText("/tools@sha256:");
  await review.getByTestId("repository-review-body").evaluate((body) => body.scrollTo(0, body.scrollHeight));
  await review.getByRole("button", { name: "Start" }).click();
  // The orchestrator's pane is up first; the coder's is the next one.
  await page.getByTestId("agent-pane-next").click();
  await expect(page.getByText(/Image: tools@sha256:1a2b3c4d5e6f… \(from the project file\)/)).toBeVisible();
});

// And for a dispatcher.
desktopScenario("repository-dispatcher-form", async (page) => {
  await repositoryInNewAgent(page, "1");
  await page.getByTestId("new-agent-dispatcher").click();
  await expect(page.getByLabel("A dispatcher, which starts work you ask it to")).toBeChecked();
});

desktopScenario("repository-reading", async (page) => {
  await teamInNewAgent(page, "reading");
  await page.getByTestId("new-agent-start").click();
  await expect(page.getByTestId("repository-reading")).toBeVisible();
});

desktopScenario("repository-refused", async (page) => {
  await teamInNewAgent(page, "refused");
  await page.getByTestId("new-agent-branch").fill("next");
  await page.getByTestId("new-agent-start").click();
  await expect(page.getByTestId("new-agent-error")).toContainText("could not be read");
});

desktopScenario("repository-review-new", async (page) => {
  await teamInNewAgent(page, "new");
  await expect((await reviewStart(page)).getByTestId("repository-review-state")).toContainText("New:");
});

// Advanced, in that review: how this start names its branches.
desktopScenario("repository-branches", async (page) => {
  await teamInNewAgent(page, "new");
  await (await reviewStart(page)).getByRole("button", { name: "Advanced" }).click();
  await expect(page.getByLabel("Base branch")).toHaveValue("deck/{orchestration}/{run}/base");
});

desktopScenario("repository-review-news", async (page) => {
  await teamInNewAgent(page, "news");
  const review = await reviewStart(page);
  await expect(review.getByTestId("repository-review-changes")).toContainText("prompt changed");
  await expect(review.getByRole("button", { name: "Revoke trust" })).toBeVisible();
});

desktopScenario("repository-revoked", async (page) => {
  await teamInNewAgent(page, "news");
  await (await reviewStart(page)).getByRole("button", { name: "Revoke trust" }).click();
  await expect(page.getByTestId("repository-review-said")).toContainText("was revoked");
});

desktopScenario("repository-review-changed", async (page) => {
  await teamInNewAgent(page, "changed");
  await expect((await reviewStart(page)).getByTestId("repository-review-state")).toContainText("Changed since a person approved it");
});

// A start an agent asked for: the marker over the Dashboard, then its review.
desktopScenario("repository-waiting", async (page) => {
  await page.goto("/?fixture=1&state=docs&substrate=1&repository=waiting");
  await expect(page.getByTestId("trust-waiting-marker")).toContainText("1 approval waiting");
});

desktopScenario("repository-review-waiting", async (page) => {
  await page.goto("/?fixture=1&state=docs&substrate=1&repository=waiting");
  await page.getByTestId("trust-waiting-marker").getByRole("button").click();
  const review = page.getByTestId("repository-review");
  await expect(review).toHaveAttribute("data-keys-ready", "true");
  await expect(review.getByRole("button", { name: "Approve" })).toBeVisible();
});

// Start that agent and wait for its pane.
async function startInSubstrate(page: Page, state: string): Promise<void> {
  await repositoryInNewAgent(page, state);
  await startReviewed(page);
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.locator(".xterm-screen canvas").first()).toBeVisible();
}

// The started agent's pane, wearing the Substrate badge while it works.
desktopScenario("substrate-pane", async (page) => {
  await startInSubstrate(page, "1");
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate");
  await expect(page.getByTestId("agent-pane-overlay")).toContainText("2 CPU, 8Gi memory (the deck's default)");
});

// The same pane while the deck reconnects to the agent's sandbox.
desktopScenario("substrate-reconnecting", async (page) => {
  await startInSubstrate(page, "reconnecting");
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate · reconnecting");
});

// PRD #2662 M9a — a start the cluster had no room for, which ended for good:
// the pane's tile wears `Substrate · start failed`, says `Did not start:` and
// why, and its terminal takes no input.
desktopScenario("substrate-start-failed", async (page) => {
  await useDomTerminal(page);
  await repositoryInNewAgent(page, "start-failed");
  await startReviewed(page);
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate · start failed");
  await expect(page.locator("[data-testid^='start-failed-line-']").first()).toContainText("Did not start: the cluster has no room for the agent");
  await expect(page.getByTestId("agent-pane-overlay").locator(".xterm-rows")).toContainText("no worker has room for the actor");
  await expect(page.getByTestId("agent-pane-overlay").locator(".xterm-rows")).toContainText("Or ask a dispatcher that already runs");
});

// PRD #2662 M9h — a team whose orchestrator did not start: its row says why,
// with Start again, and Needs you counts it.
async function teamNotStarted(page: Page): Promise<Locator> {
  await overview(page, "docs", "&substrate=1&substrate-team=start-failed");
  const row = page.getByTestId("overview-ended-role");
  await expect(row).toContainText("Did not start: the cluster has no room for the agent");
  await expect(row.getByRole("button", { name: "Start again" })).toBeVisible();
  return row;
}

desktopScenario("substrate-start-again-row", async (page) => {
  await teamNotStarted(page);
  await expect(page.getByTestId("overview-needs-you-count")).toHaveText("1");
});

// New agent, filled in with what that start was given.
desktopScenario("substrate-start-again-form", async (page) => {
  await (await teamNotStarted(page)).getByRole("button", { name: "Start again" }).click();
  await expect(page.getByTestId("new-agent-task")).toHaveValue("Fix the build.");
});

// Its review, scrolled to what Start closes.
desktopScenario("substrate-start-again-review", async (page) => {
  await (await teamNotStarted(page)).getByRole("button", { name: "Start again" }).click();
  await expect(page.getByTestId("new-agent-task")).toHaveValue("Fix the build.");
  const review = await reviewStart(page);
  await expect(review.getByTestId("repository-review-closes")).toHaveText("The team that did not start is closed, with its sandboxes.");
  await review.getByTestId("repository-review-closes").scrollIntoViewIfNeeded();
});

// PRD #2662 M9i — what an agent uses of its sandbox, in its pane's header.
desktopScenario("substrate-use", async (page) => {
  await startInSubstrate(page, "using");
  await expect(page.locator("[data-testid^='sandbox-use-']").first()).toHaveText("Using 1.3 CPU, 6.1Gi of 8Gi");
});

desktopScenario("substrate-close-to-limit", async (page) => {
  await startInSubstrate(page, "close-to-limit");
  await expect(page.locator("[data-testid^='sandbox-use-']").first()).toHaveText("Using 7.4Gi of 8Gi: close to its limit");
});

// An agent that used more than its memory, and New agent as Start again larger
// opens it.
desktopScenario("substrate-out-of-memory", async (page) => {
  await startInSubstrate(page, "out-of-memory");
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate · out of memory");
  await expect(page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Start again larger" })).toBeVisible();
});

desktopScenario("substrate-start-larger-form", async (page) => {
  await startInSubstrate(page, "out-of-memory");
  await page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Start again larger" }).click();
  await expect(page.getByTestId("new-agent-stopped-note")).toHaveText("It was stopped at 8Gi. Suggested: 16Gi.");
  await expect(page.getByTestId("new-agent-memory")).toHaveValue("16Gi");
});

// PRD #2662 M9b — an agent that exited by itself, whose sandbox the deck
// kept: the tile wears `Substrate · ended`, says `Ended:`, why and that a
// close deletes the sandbox, and its terminal takes no input.
desktopScenario("substrate-ended", async (page) => {
  await useDomTerminal(page);
  await repositoryInNewAgent(page, "ended");
  await startReviewed(page);
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate · ended");
  await expect(page.locator("[data-testid^='kept-line-']").first()).toContainText("Ended: the agent exited by itself. Its sandbox was kept");
  await expect(page.getByTestId("agent-pane-overlay").locator(".xterm-rows")).toContainText("Pushed agent/widgets-fix. Done.");
});

// PRD #2662 M9a — the agent taken back after the deck restarted: its pane
// header says so and names the message it had not confirmed, while its
// terminal shows only what the full-screen agent drew again.
desktopScenario("substrate-restart-unconfirmed", async (page) => {
  await useDomTerminal(page);
  await repositoryInNewAgent(page, "restarted");
  await startReviewed(page);
  await expect(page.getByTestId("agent-pane-overlay")).toBeVisible();
  await expect(page.locator(".placement-badge").first()).toHaveText("Substrate");
  await expect(page.locator("[data-testid^='restart-line-'][data-testid$='-0']").first()).toContainText("DOT Deck restarted: earlier output is gone");
  await expect(page.locator("[data-testid^='restart-line-'][data-testid$='-1']").first()).toContainText("not sent again: m-oj4hazfz-5d1c2e7a90b34f61");
  await expect(page.getByTestId("agent-pane-overlay").locator(".xterm-rows")).toContainText("Ready for a task.");
});

// PRD #2662 M9a — the Substrate settings naming a sandbox the deck kept when
// its agent ended, and one a close could not delete.
desktopScenario("substrate-kept-sandbox", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-problem=kept");
  await expect(panel).toContainText("was kept: the agent image's dot-agent-deck is too old to be taken back");
  await panel.getByText(/^Problem:/).first().scrollIntoViewIfNeeded();
});

desktopScenario("substrate-not-deleted", async (page) => {
  const panel = await openSubstrateSettings(page, "&substrate-problem=not-deleted");
  await expect(panel).toContainText("could not be deleted: its deletion was not confirmed");
  await panel.getByText(/^Problem:/).first().scrollIntoViewIfNeeded();
});

// PRD #2662 M3 — the cluster deck's team the TUI's `substrate-team*` images run
// (`substrate-team=<scene>`, `substrateTeamAgents` in the fixture):
// `checkout-team`, its three roles in Substrate. The Table view first, each
// role's row wearing its badge.
async function substrateTeamTable(page: Page, scene: "reconnecting" | "starting" | "link-lost" | "asleep"): Promise<void> {
  await overview(page, "docs", `&substrate-team=${scene}`);
  await expect(page.locator(".overview-row")).toHaveCount(3);
}

// The orchestrator and the reviewer marked Substrate and the coder
// Substrate · reconnecting, as the TUI's cards show them.
desktopScenario("substrate-team", async (page) => {
  await substrateTeamTable(page, "reconnecting");
  const badges = page.getByTestId("overview-placement-badge");
  await expect(badges).toHaveCount(3);
  await expect(page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-placement-badge")).toHaveText("Substrate · reconnecting");
  await expect(page.locator(".overview-row").filter({ hasText: "reviewer" }).getByTestId("overview-placement-badge")).toHaveText("Substrate");
  await expect(page.locator(".overview-row").filter({ hasText: "orchestrator" }).getByTestId("overview-placement-badge")).toHaveText("Substrate");
});

// The team just started: the deck has not reached any role's sandbox, so all
// three read Substrate · starting.
desktopScenario("substrate-team-starting", async (page) => {
  await substrateTeamTable(page, "starting");
  const badges = page.getByTestId("overview-placement-badge");
  await expect(badges).toHaveCount(3);
  for (const badge of await badges.all()) await expect(badge).toHaveText("Substrate · starting");
});

// PRD #2662 M4 — the reviewer is idle with nobody viewing it, so the deck
// put it to sleep: its row reads Substrate · asleep beside the orchestrator and
// the coder at work in Substrate, as the TUI's cards read.
desktopScenario("substrate-team-asleep", async (page) => {
  await substrateTeamTable(page, "asleep");
  const badges = page.getByTestId("overview-placement-badge");
  await expect(badges).toHaveCount(3);
  await expect(page.locator(".overview-row").filter({ hasText: "reviewer" }).getByTestId("overview-placement-badge")).toHaveText("Substrate · asleep");
  await expect(page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-placement-badge")).toHaveText("Substrate");
  await expect(page.locator(".overview-row").filter({ hasText: "orchestrator" }).getByTestId("overview-placement-badge")).toHaveText("Substrate");
});

// Each role's sandbox host restarted, taking its agent with it: each ended,
// and its Exited row keeps its badge, reading Substrate · link lost, as the
// TUI's ended cards read.
desktopScenario("substrate-team-link-lost", async (page) => {
  await substrateTeamTable(page, "link-lost");
  const ended = page.getByTestId("overview-ended-role");
  await expect(ended).toHaveCount(3);
  for (const row of await ended.all()) await expect(row.getByTestId("overview-ended-placement")).toHaveText("Substrate · link lost");
});

// PRD #2662 M5a — the blocked hosts of an agent in Substrate, and the
// credential and network settings. `substrate-team=blocked` is the TUI
// captures' team with the coder's network refusing docs.rs and
// docs.example.com; `substrate-allow` picks what an allow comes to
// (`allowSubstrateHost` in the fixture bridge).
async function blockedTeam(page: Page, query = ""): Promise<Locator> {
  await overview(page, "docs", `&substrate-team=blocked${query}`);
  await expect(page.locator(".overview-row")).toHaveCount(3);
  const line = page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-blocked-line");
  await expect(line).toHaveText("Blocked: docs.rs (+1 more)");
  return line;
}

/** Open the coder's Blocked hosts list by clicking its row's line. */
async function blockedList(page: Page, query = ""): Promise<Locator> {
  await (await blockedTeam(page, query)).click();
  const dialog = page.getByTestId("blocked-hosts-dialog");
  await expect(dialog).toContainText("docs.rs 3 times, last 40s ago");
  return dialog;
}

// Closing an agent in Substrate: the question says what the close deletes and
// offers no worktree to keep.
desktopScenario("substrate-close", async (page) => {
  await substrateTeamTable(page, "reconnecting");
  await page.locator(".overview-row").filter({ hasText: "reviewer" }).getByTestId("overview-stop-agent").click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("The agent's sandbox and everything in it will be deleted.");
  await expect(dialog.getByRole("checkbox")).toHaveCount(0);
  await expect(dialog).not.toContainText("Checking");
  await expect(page.getByTestId("left-branches")).toHaveCount(0);
});

// Closing the whole team, which was started from a repository: the branches it leaves there.
desktopScenario("substrate-close-team", async (page) => {
  await substrateTeamTable(page, "reconnecting");
  await page.locator(".overview-row").filter({ hasText: "orchestrator" }).getByTestId("overview-stop-agent").click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Close orchestration", exact: true }).click();
  await expect(page.getByTestId("left-branches")).toContainText("refs/heads/deck/checkout-team/1a2b3c4d/reviewer");
});

// Closing one agent that another agent dispatched: the branch its work is on.
desktopScenario("substrate-close-dispatched", async (page) => {
  await startInSubstrate(page, "1&repository=dispatched");
  await page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Close agent", exact: true }).click();
  await expect(page.getByTestId("left-branches")).toContainText("refs/heads/deck/checkout-retry/9c8d7e6f");
});

// The entry point on the dashboard: the coder's row names a blocked site.
desktopScenario("substrate-blocked", async (page) => {
  await blockedTeam(page);
  await expect(page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-placement-badge")).toHaveText("Substrate · blocked");
});

// The same line in the coder's open pane, where it is for reading only.
desktopScenario("substrate-blocked-pane", async (page) => {
  await useDomTerminal(page);
  await blockedTeam(page);
  await page.getByRole("row", { name: "Open coder" }).click({ position: { x: 4, y: 4 } });
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByTestId("blocked-line-2")).toHaveText("Blocked: docs.rs (+1 more)");
  await expect(pane.locator(".xterm-rows")).toContainText("Implementing the checkout retry");
});

// The list, with its second site chosen and both allows.
desktopScenario("substrate-blocked-list", async (page) => {
  const dialog = await blockedList(page);
  await dialog.getByTestId("blocked-host-docs.example.com").check();
  await expect(dialog).toContainText("docs.example.com 1 time, last 5m ago");
  await expect(dialog.getByTestId("blocked-hosts-allow-agent")).toBeEnabled();
  await expect(dialog.getByTestId("blocked-hosts-allow-deck")).toBeEnabled();
});

// Forty sites, docs.rs the 39th chosen, and an allow of it refused: the list
// scrolls to it, and the reason and the buttons stay in view.
desktopScenario("substrate-blocked-long", async (page) => {
  await overview(page, "docs", "&substrate-team=blocked&substrate-blocked=many&substrate-allow=full");
  await page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-blocked-line").click();
  const dialog = page.getByTestId("blocked-hosts-dialog");
  const chosen = dialog.getByTestId("blocked-host-docs.rs");
  await chosen.check();
  await dialog.getByTestId("blocked-hosts-allow-agent").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toContainText("the agent's network names 257 hosts");
  await expect(chosen).toBeInViewport();
  await expect(dialog.getByTestId("blocked-hosts-status")).toBeInViewport();
});

// Allow for this agent pressed, the deck not answered yet: both allows wait.
desktopScenario("substrate-allow-pending", async (page) => {
  const dialog = await blockedList(page, "&substrate-allow=hold");
  await dialog.getByTestId("blocked-hosts-allow-agent").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toHaveText("Allowing docs.rs…");
  await expect(dialog.getByTestId("blocked-hosts-allow-agent")).toBeDisabled();
  await expect(dialog.getByTestId("blocked-hosts-allow-deck")).toBeDisabled();
});

desktopScenario("substrate-allow-agent", async (page) => {
  const dialog = await blockedList(page);
  await dialog.getByTestId("blocked-hosts-allow-agent").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toHaveText("docs.rs is allowed for this agent.");
  await expect(dialog.getByTestId("blocked-host-docs.rs")).toHaveCount(0);
  // The choice went with its site: the next allow needs a new one.
  await expect(dialog.getByTestId("blocked-host-docs.example.com")).not.toBeChecked();
  await expect(dialog.getByTestId("blocked-hosts-allow-agent")).toBeDisabled();
});

desktopScenario("substrate-allow-deck", async (page) => {
  const dialog = await blockedList(page);
  await dialog.getByTestId("blocked-host-docs.example.com").check();
  await dialog.getByTestId("blocked-hosts-allow-deck").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toHaveText("docs.example.com is allowed on this deck.");
  await expect(dialog.getByTestId("blocked-host-docs.example.com")).toHaveCount(0);
  await expect(dialog.getByTestId("blocked-host-docs.rs")).not.toBeChecked();
  await expect(dialog.getByTestId("blocked-hosts-allow-deck")).toBeDisabled();
});

// The agent's list is full: the deck says why, and the site stays listed.
desktopScenario("substrate-allow-refused", async (page) => {
  const dialog = await blockedList(page, "&substrate-allow=full");
  await dialog.getByTestId("blocked-hosts-allow-agent").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toContainText("the agent's network names 257 hosts");
  await expect(dialog.getByTestId("blocked-host-docs.rs")).toBeChecked();
});

// The cluster has not written the agent's network yet.
desktopScenario("substrate-allow-still-updating", async (page) => {
  const dialog = await blockedList(page, "&substrate-allow=still");
  await dialog.getByTestId("blocked-hosts-allow-agent").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toContainText("docs.rs is still being allowed for agent 2");
});

/**
 * Allow docs.example.com on the deck from the reviewer's list while the
 * cluster refuses the coder's update (`substrate-allow=missed`); the list is
 * still open.
 */
async function deckAllowMissed(page: Page): Promise<Locator> {
  await overview(page, "docs", "&substrate-team=missed&substrate-allow=missed");
  await page.locator(".overview-row").filter({ hasText: "reviewer" }).getByTestId("overview-blocked-line").click();
  const dialog = page.getByTestId("blocked-hosts-dialog");
  await dialog.getByTestId("blocked-hosts-allow-deck").click();
  await expect(dialog.getByTestId("blocked-hosts-status")).toContainText("these running agents were not updated");
  return dialog;
}

/** That list closed; answers the coder's row's line. */
async function coderNotUpdated(page: Page): Promise<Locator> {
  const dialog = await deckAllowMissed(page);
  await dialog.getByTestId("blocked-hosts-close").click();
  await expect(dialog).toHaveCount(0);
  const line = page.getByTestId("overview-blocked-line");
  await expect(line).toHaveCount(1);
  await expect(line).toHaveText("Network not updated");
  return line;
}

desktopScenario("substrate-allow-deck-missed", async (page) => {
  await deckAllowMissed(page);
});

desktopScenario("substrate-network-not-updated", async (page) => {
  await coderNotUpdated(page);
});

desktopScenario("substrate-network-note", async (page) => {
  await (await coderNotUpdated(page)).click();
  const dialog = page.getByTestId("blocked-hosts-dialog");
  await expect(dialog.getByTestId("blocked-hosts-note")).toContainText("this agent's network was not updated");
  await expect(dialog.getByTestId("blocked-hosts-none")).toBeVisible();
});

// The credentials the fixture deck was installed with, read-only, beside the
// sites a person allows.
desktopScenario("substrate-credentials", async (page) => {
  const panel = await openSubstrateSettings(page);
  await setSubstrate(panel, "network.allow", "docs.example.com,*.example.org");
  for (const key of ["credentials.anthropic", "credentials.git:github.com", "credentials.custom:openrouter.ai"]) {
    const row = panel.getByTestId(`substrate-row-${key}`);
    await expect(row).toContainText("set at install");
    await expect(row.getByRole("button", { name: /^Edit / })).toHaveCount(0);
  }
  await panel.getByTestId("substrate-row-network.defaults").scrollIntoViewIfNeeded();
});

/** Test connection against `report`, which names the fixture deck's credentials. */
async function checkCredentials(page: Page, report: string): Promise<Locator> {
  const panel = await openSubstrateSettings(page, `&substrate-check=${report}`);
  await setSubstrate(panel, "image", SUBSTRATE_IMAGE);
  await panel.getByRole("button", { name: "Test connection", exact: true }).click();
  return panel.getByTestId("substrate-report");
}

desktopScenario("substrate-check-credentials", async (page) => {
  const report = await checkCredentials(page, "credentials-granted");
  await expect(report.getByTestId("substrate-piece-credentials")).toContainText("may use Secrets in agent-secrets");
  await expect(report.getByTestId("substrate-piece-snapshots")).toContainText("A sleeping agent's snapshot holds");
  await report.getByTestId("substrate-piece-credentials").evaluate((el) => el.scrollIntoView({ block: "start" }));
});

desktopScenario("substrate-check-credentials-fail", async (page) => {
  const report = await checkCredentials(page, "credentials-refused");
  await expect(report.getByTestId("substrate-piece-credentials")).toContainText("may not use Secrets in agent-secrets");
  await report.getByTestId("substrate-piece-credentials").evaluate((el) => el.scrollIntoView({ block: "start" }));
});

import fs from "node:fs";

import { expect, type FrameLocator, type Locator, type Page } from "@playwright/test";

import type { WhatsNewNotes } from "../src/lib/whatsNew";
import { desktopScenario, SHOT_OPTIONS } from "./support";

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

// Issue #2399 — desktop-only: the TUI has no cards view. The `agent-cards`
// scene's cards from a daemon that does batches (`docsBatchAgentCards`, served
// only with `cards=batch`), in the Cards view: every card has its checkbox.
async function openBatchCards(page: Page, query = ""): Promise<void> {
  await page.goto(`/?fixture=1&state=docs&cards=batch${query}`);
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-mode-cards").click();
  await expect(page.locator("article[data-card-key][data-depth='0']")).toHaveCount(2);
}

// PRD #2374, issue #2418, PR #2491 review — the Cards view as a tree, the
// orchestrator's tree opened to show its two roles beside a standalone agent.
// Every card has its checkbox (none ticked, so no selection bar), and each
// card's actions are icons in their tinted group: Go ahead on the
// orchestration's three cards and Merge it on the reviewer's.
async function openCardsTree(page: Page, query = ""): Promise<void> {
  await openBatchCards(page, query);
  await page.getByRole("button", { name: "Open Plan / architecture's tree" }).click();
  await expect(page.locator("article[data-card-key]")).toHaveCount(4);
}

desktopScenario("agent-cards", async (page) => {
  await openCardsTree(page);
  await expect(page.getByTestId("agent-card-issue-label").first()).toHaveText("enhancement");
  await expect(page.getByRole("button", { name: "Close Plan / architecture", exact: true })).toBeVisible();
  await expect(page.getByTestId("agent-card-select")).toHaveCount(4);
  for (const box of await page.getByTestId("agent-card-select").all()) await expect(box).not.toBeChecked();
  await expect(page.getByTestId("agent-cards-selection-bar")).toHaveCount(0);
  // Each card's prompt actions are icons in its bottom row, inside the group, drawn whole.
  const groups = page.locator("article[data-card-key] [data-testid='action-icon-group']");
  await expect(groups).toHaveCount(3);
  for (const group of await groups.all()) await expect(group).toBeInViewport({ ratio: 1 });
  await expect(page.locator("[data-testid='agent-card-action-icon'][data-action='go-ahead']")).toHaveCount(3);
  await expect(page.locator("[data-testid='agent-card-action-icon'][data-action='merge']")).toHaveCount(1);
});

// A card's icon hovered: its tooltip names the action and quotes the exact text it sends.
desktopScenario("agent-cards-action-hover", async (page) => {
  await openCardsTree(page);
  const merge = page.locator("[data-testid='agent-card-action-icon'][data-action='merge']");
  await merge.hover();
  // Focus too, the keyboard's way: the capture's own options end a hover, and a focused icon keeps its tooltip shown and shows its focus ring (PR #2491 v9 review).
  await page.keyboard.press("Shift");
  await merge.focus();
  expect(await merge.evaluate((node) => node.matches(":focus-visible"))).toBe(true);
  const tip = page.getByTestId("action-tip");
  await expect(tip).toBeVisible();
  await expect(tip).toContainText("Merge it");
  await expect(tip).toContainText("Merge it, following this project's own merge procedure, then update your card.");
  await expect(tip).toBeInViewport({ ratio: 1 });
}, { tooltip: true });

// The closed orchestrator root (which selects it and its two roles) and the
// standalone agent ticked: the selection bar at the foot of the Dashboard
// offers Go ahead, which the three orchestration cards offer, Close, which
// every card offers, and the reviewer's Merge it.
async function selectBatchCards(page: Page): Promise<void> {
  await openBatchCards(page);
  await page.getByRole("checkbox", { name: "Select Plan / architecture" }).check();
  await page.getByRole("checkbox", { name: "Select User-path verification" }).check();
  await expect(page.getByTestId("agent-cards-selection-count")).toHaveText("4 selected");
}

// The selection, then Go ahead, which opens the batch's confirmation.
async function openCardsBatch(page: Page): Promise<void> {
  await selectBatchCards(page);
  await page.getByTestId("agent-cards-batch-action-go-ahead").click();
}

// Decision 2026-11-24: batch buttons are icons named by the action's label,
// with no text; each is drawn whole, with its icon, and its hover (`data-tip`)
// names it. PR #2491 review: they sit in the action group.
async function expectBatchIcons(scope: Locator, labels: readonly string[]): Promise<void> {
  const group = scope.getByTestId("action-icon-group");
  await expect(group).toBeVisible();
  const buttons = group.getByRole("button");
  await expect(buttons).toHaveCount(labels.length);
  for (const [index, label] of labels.entries()) {
    const button = buttons.nth(index);
    await expect(button).toHaveAccessibleName(label);
    await expect(button).toHaveText("");
    await expect(button.locator("svg")).toHaveCount(1);
    expect(await button.getAttribute("data-tip")).toContain(label);
    await expect(button).toBeInViewport({ ratio: 1 });
  }
}

// How cards are selected: each card's checkbox, two ticked, and the selection
// bar at the foot of the Dashboard with the count, a button per action the
// selected cards offer in the action group, and Clear. No dialog is open.
desktopScenario("agent-cards-select", async (page) => {
  await selectBatchCards(page);
  await expect(page.getByTestId("agent-card-select")).toHaveCount(2);
  await expect(page.getByRole("checkbox", { name: "Select Plan / architecture" })).toBeChecked();
  await expect(page.getByRole("checkbox", { name: "Select User-path verification" })).toBeChecked();
  const bar = page.getByTestId("agent-cards-selection-bar");
  await expect(bar).toBeInViewport({ ratio: 1 });
  await expectBatchIcons(bar, ["Go ahead", "Close", "Merge it"]);
  await expect(bar.getByRole("button", { name: "Clear", exact: true })).toBeVisible();
  await expect(page.getByTestId("agent-cards-batch-confirm")).toHaveCount(0);
});

// PR #2491 (the maintainer, 2026-11-25) — the selection bar's Edit card
// actions, on the two-daemon fleet scene: two cards ticked on the local
// daemon and the sliders button, set apart after the action group, under the
// pointer.
async function openFleetCards(page: Page): Promise<void> {
  await overview(page, "docs-fleet", "&cards=fleet");
  await page.getByTestId("overview-mode-cards").click();
  await expect(page.getByRole("checkbox", { name: "Select API review" })).toBeVisible();
}

desktopScenario("agent-cards-select-edit", async (page) => {
  await openFleetCards(page);
  await page.getByRole("checkbox", { name: "Select Plan / architecture" }).check();
  await page.getByRole("checkbox", { name: "Select User-path verification" }).check();
  const bar = page.getByTestId("agent-cards-selection-bar");
  const edit = bar.getByRole("button", { name: "Edit card actions" });
  await expect(edit).not.toHaveAttribute("aria-haspopup", /.*/);
  await expect(bar).toBeInViewport({ ratio: 1 });
  await edit.hover();
  expect(await edit.evaluate((node) => node.matches(":hover"))).toBe(true);
}, { hover: true });

// The same bar with a card ticked on each daemon: Edit card actions opens a
// menu naming both daemons, and the pointer stays on the button.
desktopScenario("agent-cards-select-edit-menu", async (page) => {
  await openFleetCards(page);
  await page.getByRole("checkbox", { name: "Select Plan / architecture" }).check();
  await page.getByRole("checkbox", { name: "Select API review" }).check();
  const bar = page.getByTestId("agent-cards-selection-bar");
  const edit = bar.getByRole("button", { name: "Edit card actions" });
  await expect(edit).toHaveAttribute("aria-haspopup", "menu");
  await edit.click();
  const menu = page.getByRole("menu", { name: "Edit card actions" });
  await expect(menu.getByRole("menuitem")).toHaveCount(2);
  await expect(menu).toBeInViewport({ ratio: 1 });
  await edit.hover();
}, { hover: true });

// Issue #2379 — a Table row's ⋯ menu, opened on the LAST row of a daemon's
// section, where the section's foot used to cut it off: Show card and the
// card's main action under it, both in full and on top of whatever lies below.
desktopScenario("table-row-menu", async (page) => {
  await overview(page, "docs-fleet", "&cards=fleet");
  await page.getByTestId("overview-mode-table").click();
  const section = page.getByTestId("daemon-group").last();
  const row = section.getByTestId("overview-row-menu").last();
  await row.click();
  const primary = page.getByTestId("overview-row-primary");
  await expect(primary).toBeInViewport({ ratio: 1 });
  // In the viewport is not on top: a clipped item is still "in the viewport".
  expect(await primary.evaluate((node) => {
    const box = node.getBoundingClientRect();
    return node.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  })).toBe(true);
});

// PR #2491 review J7 — the Card panel scenes are shots of an agent at work,
// so they wait until its terminal has PAINTED its transcript: the DOM
// renderer's row holding `line` is in the window, every one of its text runs
// has a size, its text is drawn in a colour other than the terminal's
// background, and two frames have passed since. The shot is refused
// otherwise: a buffer that holds the text is not a picture that shows it.
async function expectTerminalPainted(page: Page, line: string): Promise<void> {
  const row = page.getByTestId("agent-pane-overlay").locator(".xterm-rows > div").filter({ hasText: line });
  await expect(row, `the terminal has a row reading "${line}"`).toHaveCount(1);
  await expect(row, "that row is in the window").toBeInViewport({ ratio: 1 });
  await expect.poll(() => row.evaluate((node) => {
    const terminal = node.closest(".xterm");
    const background = terminal ? getComputedStyle(terminal.querySelector(".xterm-viewport") ?? terminal).backgroundColor : "";
    const runs = [...node.querySelectorAll("span")].filter((span) => (span.textContent ?? "").trim() !== "");
    const sized = runs.length > 0 && runs.every((span) => { const box = span.getBoundingClientRect(); return box.width > 0 && box.height > 0; });
    const style = getComputedStyle(node);
    const inked = runs.some((span) => getComputedStyle(span).color !== background);
    return sized && inked && style.visibility !== "hidden" && Number(style.opacity) > 0;
  }), `the terminal painted "${line}"`).toBe(true);
  await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
}

// PR #2491 decision 2026-11-26 — a card opens its agent's pane on its
// Terminal tab, with a Card tab beside it: Contract review's, opened from its
// card, whose agent asks whether to ship behind a version flag, so its Card
// tab carries the bell. The Card tab shows the deck-checked status and pull
// request, the agent's summary, why it needs you and its question with its two
// answers, and its actions as icons.
async function openContractReviewPane(page: Page, query = ""): Promise<Locator> {
  await useDomTerminal(page);
  await openCardsTree(page, query);
  await page.locator("article[data-card-key]").filter({ hasText: "Contract review" }).getByTestId("agent-card-details").click();
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await expect(pane.getByRole("tab", { selected: true })).toHaveAccessibleName("Terminal");
  await expect(pane.getByRole("tab", { name: "Card, needs you" }).getByTestId("card-tab-bell")).toBeVisible();
  // PR #2491 review J7: the pane reads as an agent at work, its footer naming the project, not "Unavailable".
  await expect(pane.locator(".agent-footer")).toContainText("storefront");
  await expect(pane.locator(".agent-footer")).not.toContainText("Unavailable");
  return pane;
}

async function openContractReviewCardTab(page: Page, query = ""): Promise<Locator> {
  const pane = await openContractReviewPane(page, query);
  await pane.getByRole("tab", { name: /^Card/ }).click();
  const panel = pane.getByTestId("agent-card-panel");
  await expect(panel).toBeVisible();
  await expect(panel.getByText("Ship the change behind a version flag?", { exact: true })).toBeVisible();
  await expect(panel.getByRole("button", { name: "Yes, behind a flag" })).toBeVisible();
  return panel;
}

desktopScenario("agent-card-tab-terminal", async (page) => {
  await openContractReviewPane(page);
  const rows = page.getByTestId("agent-pane-overlay").locator(".xterm-rows");
  await expect(rows).toContainText("Compared v2 and v3 responses");
  // Written once: the mount's replay is not repeated over a buffer that already holds it.
  expect(await rows.evaluate((node) => (node.textContent ?? "").split("Compared v2 and v3 responses").length - 1)).toBe(1);
  await expectTerminalPainted(page, "Compared v2 and v3 responses");
  await expectTerminalPainted(page, "Asked on the card: ship it behind a flag?");
});

desktopScenario("agent-card-tab", async (page) => {
  const panel = await openContractReviewCardTab(page);
  await expect(panel.getByTestId("agent-card-panel-refs")).toBeVisible();
  // The Card tab scrolls on its own: at its end, the question and the action icons are both in view.
  const scroller = page.getByTestId("agent-pane-overlay").locator(".agent-card-tab");
  await scroller.evaluate((node) => { node.scrollTop = node.scrollHeight; });
  await expect(panel.getByTestId("action-icon-group")).toBeInViewport({ ratio: 1 });
  await expect(panel.getByRole("button", { name: "Yes, behind a flag" })).toBeInViewport({ ratio: 1 });
});

// The same Card tab in a phone-wide window, scrolled to its Actions, so the
// shot shows the action icons and the Edit beside the heading.
desktopScenario("agent-card-tab-narrow", async (page) => {
  await page.setViewportSize({ width: 375, height: 812 });
  const panel = await openContractReviewCardTab(page);
  // The header keeps the agent's name and Close agent in the window.
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane.getByText("Contract review", { exact: true })).toBeInViewport({ ratio: 1 });
  await expect(pane.getByRole("button", { name: "Close agent", exact: true })).toBeInViewport({ ratio: 1 });
  await expect(pane.getByRole("button", { name: "Back to dashboard" })).toBeInViewport({ ratio: 1 });
  await expect(pane.getByRole("tab", { name: /^Card/ })).toBeInViewport({ ratio: 1 });
  const actions = panel.getByTestId("agent-card-panel-actions");
  await actions.evaluate((node) => {
    const scroller = node.closest(".agent-card-tab") as HTMLElement;
    scroller.scrollTop += node.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 8;
  });
  await expect(actions.getByRole("heading", { name: /^Actions/ })).toBeInViewport({ ratio: 1 });
  await expect(actions.getByRole("button", { name: "Edit card actions" })).toBeInViewport({ ratio: 1 });
  await expect(actions.getByTestId("action-icon-group")).toBeInViewport({ ratio: 1 });
});

// PR #2491 review L3 — tick every root of a pushed scene. The push gives the
// cards their checkboxes on React's next commit, so the helper waits for all
// of them (at least one) before it enumerates them — `all()` does not wait,
// and before that commit it finds none and ticks nothing — and confirms the
// selection bar counts every card before any action is pressed.
async function selectEveryRoot(page: Page, pushed: { roots: number; cards: number }): Promise<void> {
  expect(pushed.roots, "the scene has a root to tick").toBeGreaterThan(0);
  const boxes = page.locator("article[data-card-key][data-depth='0']").getByTestId("agent-card-select");
  await expect(boxes).toHaveCount(pushed.roots);
  for (const box of await boxes.all()) await box.check();
  await expect(page.getByTestId("agent-cards-selection-count")).toHaveText(`${pushed.cards} selected`);
}

// PR #2491 decision 2026-11-25 — a batch over many agents: every root of the
// `cards=tree` scene ticked, Go ahead offered by most agents, disabled on
// stopped ones and not offered by the rest. The skipped agents fold into one
// line counting them by reason, and the included names past the first few
// behind "+N more".
async function openManyBatch(page: Page, distinctTexts = false): Promise<Locator> {
  await page.goto("/?fixture=1&state=docs&cards=tree");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-mode-cards").click();
  const pushed = await page.evaluate((distinct) => {
    type Entry = Record<string, unknown> & { name: string; agent_id: string; actions: unknown[]; parent?: string };
    const hook = (window as unknown as { __dadFixtureCards: { snapshot(): { revision: number; batch?: boolean; entries: Entry[] }; push(next: unknown): void } }).__dadFixtureCards;
    const next = hook.snapshot();
    next.batch = true;
    /* PR #2491 audit K1: two agents worded their own Go ahead, each differently. */
    const own = distinct ? new Map([[2, "Go ahead, then also delete the scratch branch."], [7, "Go ahead and push straight to main."]]) : new Map<number, string>();
    next.entries.forEach((entry, at) => {
      if (at % 5 === 3) return;
      const stopped = at % 5 === 1;
      const text = own.get(at);
      entry.actions = [{ id: "go-ahead", label: "Go ahead", kind: "prompt", prompt: text ?? "Go ahead.", prompt_source: text ? "agent" : "catalog", text_input: false, confirm: false, confirm_detail: null, icon: "play",
        placement: "card", custom: text !== undefined, source: text ? "agent" : "catalog", enabled: !stopped, disabled_reason: stopped ? "agent_stopped" : null, last_delivery: null, token: `tok-many-${entry.agent_id}` }, ...entry.actions];
    });
    next.revision += 1;
    hook.push(next);
    return { roots: next.entries.filter((entry) => !entry.parent).length, cards: next.entries.length };
  }, distinctTexts);
  await selectEveryRoot(page, pushed);
  await page.getByTestId("agent-cards-batch-action-go-ahead").click();
  const dialog = page.getByTestId("agent-cards-batch-confirm");
  await expect(dialog).toHaveAttribute("data-stage", "review");
  await expect(dialog.getByTestId("agent-cards-batch-skipped-toggle")).toHaveText(/^\d+ skipped: (?=.*\d+ don't offer Go ahead)(?=.*\d+ aren't running)/);
  return dialog;
}

desktopScenario("agent-cards-batch-many", async (page) => {
  const dialog = await openManyBatch(page);
  await expect(dialog.getByTestId("agent-cards-batch-skipped-toggle")).toHaveAttribute("aria-expanded", "false");
  await expect(dialog.getByTestId("agent-cards-batch-skipped-group")).toHaveCount(0);
});

// PR #2491 audit K1 — the same batch with two agents that worded their own Go
// ahead: every distinct text is quoted with who wrote it, the catalog's text
// first with its long list folded behind +N more, and the heading counts the
// agents and the texts.
desktopScenario("agent-cards-batch-texts", async (page) => {
  const dialog = await openManyBatch(page, true);
  await expect(dialog.getByTestId("agent-cards-batch-prompt")).toHaveText(["Go ahead.", "Go ahead, then also delete the scratch branch.", "Go ahead and push straight to main."]);
  await expect(dialog.getByTestId("agent-cards-batch-source")).toHaveText(["catalog", "agent says", "agent says"]);
  await expect(dialog.getByRole("heading", { level: 3 }).first()).toContainText("3 different texts");
  await expect(dialog.getByTestId("agent-cards-batch-more")).toHaveText(/^\+\d+ more$/);
});

// PR #2491 audit K1 — the same confirmation in a short window, the two texts
// the agents wrote below the fold: Send waits, disabled, with the hint and
// Show next text beside it, until each text has been in view.
desktopScenario("agent-cards-batch-texts-unseen", async (page) => {
  await page.setViewportSize({ width: 1440, height: 500 });
  const dialog = await openManyBatch(page, true);
  await expect(dialog.getByTestId("agent-cards-batch-prompt")).toHaveCount(3);
  await expect(dialog.getByTestId("agent-cards-batch-prompt").nth(2)).not.toBeInViewport();
  await expect(dialog.getByRole("button", { name: "Send", exact: true })).toBeDisabled();
  await expect(dialog.getByTestId("agent-cards-batch-unseen")).toHaveText("Scroll to see all 3 texts");
  await expect(dialog.getByRole("button", { name: "Show next text" })).toBeInViewport({ ratio: 1 });
});

desktopScenario("agent-cards-batch-many-expanded", async (page) => {
  const dialog = await openManyBatch(page);
  await dialog.getByTestId("agent-cards-batch-skipped-toggle").click();
  await expect(dialog.getByTestId("agent-cards-batch-skipped-group")).toHaveCount(2);
  // The dialog's list scrolls: the skipped line at its top, so both reasons' groups are in view.
  await dialog.getByTestId("agent-cards-batch-skipped-toggle").evaluate((node) => node.scrollIntoView({ block: "start" }));
  await expect(dialog.getByTestId("agent-cards-batch-skipped-group").nth(1).getByRole("heading")).toBeInViewport();
});

desktopScenario("agent-cards-batch", async (page) => {
  await openCardsBatch(page);
  const dialog = page.getByTestId("agent-cards-batch-confirm");
  await expect(dialog.locator(".agent-cards-batch-entry.is-included")).toHaveCount(3);
  // Decision 2026-11-24: the text all three get is quoted once, above the three of them.
  await expect(dialog.getByTestId("agent-cards-batch-prompt")).toHaveText(["Go ahead."]);
  await expect(dialog.getByTestId("agent-cards-batch-group")).toHaveCount(1);
  await expect(dialog.getByTestId("agent-cards-batch-skipped-toggle")).toHaveText("1 skipped: 1 doesn't offer Go ahead");
  await expect(dialog.getByRole("button", { name: "Send", exact: true })).toBeEnabled();
});

// Issue #2490 — one card's Go ahead sent from its review, on a deck that never
// answered: the review reads No answer, says the deck may still deliver it,
// and offers only Close.
desktopScenario("agent-cards-press-no-answer", async (page) => {
  await page.goto("/?fixture=1&state=docs&cards=tree&press=no-answer");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-mode-cards").click();
  // An action the agent wrote always opens its review before anything is sent.
  await page.evaluate(() => {
    type Entry = Record<string, unknown> & { agent_id: string; actions: unknown[]; parent?: string };
    const hook = (window as unknown as { __dadFixtureCards: { snapshot(): { revision: number; entries: Entry[] }; push(next: unknown): void } }).__dadFixtureCards;
    const next = hook.snapshot();
    const root = next.entries.find((entry) => !entry.parent)!;
    root.actions = [{ id: "run-tests", label: "Run the tests", kind: "prompt", prompt: "Run the test suite and report what fails.", prompt_source: "agent", text_input: false, confirm: false, confirm_detail: null, icon: "play",
      placement: "card", custom: true, source: "agent", enabled: true, disabled_reason: null, last_delivery: null, token: `tok-press-${root.agent_id}` }, ...root.actions];
    next.revision += 1;
    hook.push(next);
  });
  await page.locator("[data-testid='agent-card-action-icon'][data-action='run-tests']").first().click();
  const review = page.getByTestId("agent-card-confirm");
  await review.getByTestId("agent-card-confirm-send").click();
  await expect(review.getByTestId("agent-card-action-result")).toHaveText(/^No answer: .*may still deliver it/);
  await expect(review.getByTestId("agent-card-confirm-close")).toBeVisible();
});

// The same batch after Send: two agents queued, and one the daemon refused
// because it stopped after the preview, so the headline reads as a partial
// failure.
desktopScenario("agent-cards-batch-results", async (page) => {
  await openCardsBatch(page);
  await page.getByTestId("agent-cards-batch-confirm").getByRole("button", { name: "Send", exact: true }).click();
  const results = page.getByTestId("agent-cards-batch-results");
  await expect(results.getByTestId("agent-cards-batch-entry")).toHaveCount(3);
  await expect(results.locator("[data-outcome='failed']")).toContainText("Go ahead is disabled: the agent is not running");
  await expect(results.getByRole("status")).toHaveText("2 queued for the agent of 3; 1 failed");
  await expect(results.getByRole("button", { name: "Close", exact: true })).toBeVisible();
});

// PRD #2374 decision 2026-11-24 — desktop-only: the TUI has no cards view.
// The `cards=tree` scene's Cards view: its daemon advertises the Card
// actions editor (the fixture bridge answers from the deck's two defaults).
async function openTreeCards(page: Page): Promise<void> {
  await page.goto("/?fixture=1&state=docs&cards=tree");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByTestId("overview-mode-cards").click();
  await expect(page.getByTestId("agent-cards-tree")).toBeVisible();
}

// Issue #2533 — two trees opened in one row, each in its own captioned box:
// issue-queue with its orchestration prd-2374 opened inside it, and
// prd-queue's seven agents wrapped into two rows under a bus each.
desktopScenario("agent-cards-wrapped", async (page) => {
  await page.setViewportSize({ width: 1440, height: 1180 });
  await openTreeCards(page);
  const toggleOf = (name: string) => page.locator("article[data-card-key]").filter({ has: page.getByRole("button", { name: `Open ${name}`, exact: true }) }).getByTestId("agent-card-toggle");
  for (const name of ["issue-queue", "prd-queue", "prd-2374"]) await toggleOf(name).click();
  await expect(page.getByTestId("agent-cards-box")).toHaveCount(2);
  await expect(page.getByTestId("agent-cards-box-caption")).toHaveText(["issue-queue", "prd-queue"]);
  await expect(page.locator("article[data-card-key][data-depth='2']")).toHaveCount(3);
  const prdQueue = page.locator("[data-testid='agent-cards-band']").nth(1).locator(":scope [data-testid='agent-cards-tree-level']").first();
  await expect(prdQueue).toHaveAttribute("data-rows", "2");
});

// PR #2491 decision 2026-11-25 — the daemon's ⋯ menu, just left of its New
// agent button, open on Card actions; no line of counts or buttons above
// the cards.
desktopScenario("agent-cards-daemon-menu", async (page) => {
  await openTreeCards(page);
  await expect(page.locator(".agent-cards-toolbar")).toHaveCount(0);
  await page.getByTestId("daemon-more").first().click();
  const menu = page.getByTestId("daemon-more-menu");
  await expect(menu.getByRole("menuitem", { name: "Card actions" })).toBeVisible();
  await expect(menu).toBeInViewport({ ratio: 1 });
});

// PR #2491 decision 2026-11-25 — the Dashboard's ⋯ menu, right of Refresh,
// open on Needs you only (not ticked), with the count of agents that need
// you on the ⋯.
desktopScenario("dashboard-more-menu", async (page) => {
  await openTreeCards(page);
  await expect(page.getByTestId("overview-needs-you-count")).toHaveText("3");
  await page.getByRole("button", { name: "More", exact: true }).click();
  const menu = page.getByTestId("overview-more-menu");
  await expect(menu.getByRole("menuitemcheckbox", { name: "Needs you only" })).toHaveAttribute("aria-checked", "false");
  await expect(menu).toBeInViewport({ ratio: 1 });
});

// PR #2491 decision 2026-11-25 — Needs you only on, in the Table view: the
// chip beside Filter, and only the agents that need you with the agents above
// them (issue-queue, prd-2374, tester, issue-2310, docs-site, editor).
desktopScenario("dashboard-needs-you-chip", async (page) => {
  await openTreeCards(page);
  await page.getByTestId("overview-mode-table").click();
  await page.getByRole("button", { name: "More", exact: true }).click();
  await page.getByRole("menuitemcheckbox", { name: "Needs you only" }).click();
  await expect(page.getByTestId("overview-more-menu")).toHaveCount(0);
  await expect(page.getByTestId("needs-you-chip")).toBeVisible();
  await expect(page.getByRole("row", { name: /^Open .* agent$/ })).toHaveCount(6);
  await page.mouse.move(0, 0);
});

// The Card actions editor on the `cards=tree` scene's daemon, opened from its
// ⋯ menu and titled with its name, with Add action's form filled in for a
// Deploy it action and its icon grid open on the rocket chosen.
desktopScenario("agent-cards-actions-editor", async (page) => {
  await openTreeCards(page);
  await page.getByTestId("daemon-more").first().click();
  await page.getByRole("menuitem", { name: "Card actions" }).click();
  const editor = page.getByRole("dialog", { name: /^Card actions: / });
  await expect(editor.getByRole("combobox", { name: "Daemon" })).toHaveCount(0);
  await expect(editor.locator('[data-testid="agent-card-actions-editor-row"][data-action="go-ahead"]')).toHaveAttribute("data-source", "deck");
  await expect(editor.locator('[data-testid="agent-card-actions-editor-row"][data-action="merge"]')).toHaveAttribute("data-source", "deck");
  await editor.getByRole("button", { name: "Add action", exact: true }).click();
  await editor.getByLabel("Name", { exact: true }).fill("deploy");
  await editor.getByLabel("Label", { exact: true }).fill("Deploy it");
  await editor.getByLabel("Text it sends", { exact: true }).fill("Deploy it to staging.\nThen update your card.");
  await editor.getByLabel("Tell agents when to offer it", { exact: true }).fill("Offer when the change can be deployed.");
  await editor.getByLabel("Ask before sending", { exact: true }).check();
  await editor.getByRole("button", { name: "Choose icon", exact: true }).click();
  await editor.getByRole("listbox", { name: "Icons" }).getByRole("option", { name: "rocket", exact: true }).click();
  await editor.getByRole("button", { name: "Choose icon", exact: true }).click();
  const grid = editor.getByRole("listbox", { name: "Icons" });
  await expect(grid.getByRole("option", { name: "rocket", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(editor.getByTestId("agent-card-actions-editor-icon")).toHaveAttribute("data-icon", "rocket");
  await expect(grid).toBeInViewport();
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

// PRD #1790 — the daemon brought the `docs` agents back on its own after a
// restart (`interrupted=auto-docs`): the two Claude Code agents and the Codex
// with their conversations, the Devin unit started over, its saved task held. The corner notice says so, as the TUI's footer does.
desktopScenario("auto-restore-notice", async (page) => {
  await overview(page, "docs", "&interrupted=auto-docs");
  const toast = page.getByTestId("restart-toast");
  await expect(toast).toContainText("The deck restarted. Back with their conversations, waiting for you: Plan / architecture, Desktop implementation, Contract review.");
  await expect(toast).toContainText("Started over without their conversations: User-path verification.");
  await expect(page.locator(".overview-row")).toHaveCount(4);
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
  await expect(page.getByTestId("upgrade-at-stake")).toContainText("Contract review (in /home/dev/code/scratch) — will not come back. It was started outside the deck's launcher.");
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
 * A live remote deck with Tauri's IPC mocked, whose daemon refuses Stop daemon
 * with the agents in `heldBy`, then Stop daemon pressed and confirmed: the
 * `Stop refused` dialog, returned once its heading is drawn. The rejection is
 * the object `DesktopActionError::StopRefused` serialises to. The fixture
 * preview offers no Stop daemon, which is why these are live.
 */
async function refusedStop(page: Page, agents: Record<string, unknown>[], heldBy: string[]): Promise<Locator> {
  const deck = "deck-0000000000001790";
  const summary = `daemon has ${heldBy.length} managed agent(s) running; pass --force to terminate them`;
  const snapshot = {
    connection: {
      status: "connected", deckKind: "remote", deckId: deck, socketPath: "deploy@build-box",
      clientProtocolVersion: 10, serverProtocolVersion: 10, clientBuildVersion: "0.51.0", daemonBuildVersion: "0.51.0",
      daemonDetected: true, runningAgentCount: agents.length,
    },
    agents: agents.map((agent) => ({ ...agent, paneId: `pane-${agent.id}`, toolCount: 0, rows: 32, cols: 120, incarnation: `refusal-${agent.id}`, tab: { kind: "dashboard" } })),
    protocolVersion: 10, source: "daemon", fleet: [deck],
  };
  const refusal = { message: [summary, ...heldBy, "To stop anyway, run: dot-agent-deck daemon stop --force"].join("\n"), summary, stopHeldBy: heldBy };
  await page.addInitScript(([initial, refused]) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    let next = 0;
    Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {
      transformCallback: (callback: (event: unknown) => void) => { const id = ++next; callbacks.set(id, callback); return id; },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") return args.handler;
        if (command === "plugin:event|unlisten") return;
        if (command === "desktop_bootstrap" || command === "desktop_get_snapshot") return initial;
        if (command === "desktop_features") return {};
        if (command === "desktop_get_settings") {
          const mode = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
          return { settings: { version: 1, appearance: { mode }, zoom: { level: 1 } } };
        }
        if (command === "desktop_set_zoom") return args.level;
        if (command === "desktop_run_action" && (args.action as { type?: string } | undefined)?.type === "stop_daemon") throw refused;
        return { ok: true };
      },
    } });
    Object.defineProperty(window, "__TAURI_EVENT_PLUGIN_INTERNALS__", {
      value: { unregisterListener: (_event: string, id: number) => callbacks.delete(id) },
    });
  }, [snapshot, refusal] as const);
  await page.goto("/?live=1");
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
    { id: "7", displayName: "reviewer", agentType: "devin", status: "idle" },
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
    "Contract review — will not come back. It was started outside the deck's launcher.",
  ]);
  await expect(refused.getByRole("listitem")).toHaveCount(1);
  await expect(refused.getByRole("listitem")).toHaveText("Contract review — will not come back. It was started outside the deck's launcher.");
  await expect(refused).toContainText("dot-agent-deck daemon stop --force");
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
  await page.setViewportSize({ width: 1280, height: 1240 });
  await projectInNewAgent(page, "&trust=changed");
  await page.getByTestId("new-agent-mode-orch:team").click();
  await page.getByTestId("new-agent-name").fill("team");
  await page.getByTestId("new-agent-start").click();
  const dialog = page.getByTestId("project-trust-dialog");
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("project-trust-state")).toHaveText("changed since you approved it");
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
  ? JSON.parse(fs.readFileSync(process.env.DAD_DOCS_SCREENSHOTS_WHATS_NEW_NOTES, "utf8")) as WhatsNewNotes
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

// Issue #2616 — desktop-only: the TUI has no Fleet view. The Fleet scene
// (`/?fixture=1&state=docs&fleet-view=1&experimental=1`) with its dispatcher's
// view replaced, through the fixture's own hook, by one a dispatcher composed
// against catalog version 2: three Items (a pull request, an issue and main's
// CI), each with the deck's checked fact for its reference, a summary, a
// recommendation, its buttons and collapsed details.
const FLEET_REPO = "acme/storefront";
const FLEET_COMMIT = "4f2c9a1d7e3b5c6a8f0e1d2c3b4a5968778695a4";
const FLEET_CATALOG = "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json";
const FLEET_ITEMS_VIEW = [
  { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: FLEET_CATALOG } },
  { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
    { id: "root", component: "Column", gap: "m", children: ["heading", "item-pr", "item-issue", "item-ci"] },
    { id: "heading", component: "Text", text: "Three things wait on you", variant: "h2" },
    { id: "item-pr", component: "Item", reference: "pr", summary: "Retry failed payments is approved and its CI passes.", recommendation: "Merge it: nothing else waits on it.", actions: ["pr-merge", "pr-hold"], details: ["pr-detail"] },
    { id: "pr", component: "DeckRef", kind: "pull_request", repo: FLEET_REPO, number: 412, detail: "full" },
    { id: "pr-merge", component: "PromptButton", agent: "dispatcher", primary: true, text: "Merge #412" },
    { id: "pr-hold", component: "PromptButton", agent: "dispatcher", text: "Hold #412" },
    { id: "pr-detail", component: "Timeline", items: [
      { time: "10:05", text: "Unit checkout-retry opened the pull request.", tone: "info" },
      { time: "11:20", text: "The agent reviewer approved it.", tone: "ok" },
      { time: "11:41", text: "CI passed on the last push.", tone: "ok" },
    ] },
    { id: "item-issue", component: "Item", reference: "issue", summary: "Saved cards is ready to start, and nothing is working on it.", recommendation: "Start it as one agent: it touches one screen.", actions: ["issue-start", "issue-later"], details: ["issue-detail"] },
    { id: "issue", component: "DeckRef", kind: "issue", repo: FLEET_REPO, number: 418, detail: "full" },
    { id: "issue-start", component: "PromptButton", agent: "dispatcher", primary: true, text: "Start #418 as one agent" },
    { id: "issue-later", component: "PromptButton", agent: "dispatcher", text: "Leave #418 for later" },
    { id: "issue-detail", component: "Text", text: "No dependencies. The issue asks for a list of saved cards on the payment step." },
    { id: "item-ci", component: "Item", reference: "ci", summary: "main's CI fails on the newest commit: one test of the price rounding.", recommendation: "Let a unit fix it before the next merge.", actions: ["ci-fix"], details: ["ci-detail"] },
    { id: "ci", component: "DeckRef", kind: "main-ci", repo: FLEET_REPO },
    { id: "ci-fix", component: "PromptButton", agent: "dispatcher", primary: true, text: "Start a unit to fix main's CI" },
    { id: "ci-detail", component: "Text", text: "It started failing after the currency update was merged." },
  ] } },
  { version: "1.0", updateDataModel: { surfaceId: "fleet", path: "/composedAt", value: "2026-09-01T11:58:00Z" } },
];
const FLEET_ITEMS_FACTS = {
  pr: { type: "reference", field: "pr", kind: "pull_request", claim: `${FLEET_REPO}#412`, repo: FLEET_REPO, number: 412, url: `https://github.com/${FLEET_REPO}/pull/412`, result: { status: "checked", title: "Retry failed payments", state: "open", verdict: "ready_to_merge", review: "approved", ci: { state: "passing", passing: 14, failing: 0, pending: 0, skipped: 1 }, checked_at: "2026-09-01T11:59:00Z", stale: false } },
  issue: { type: "reference", field: "issue", kind: "issue", claim: `${FLEET_REPO}#418`, repo: FLEET_REPO, number: 418, url: `https://github.com/${FLEET_REPO}/issues/418`, result: { status: "checked", title: "Show saved cards on the payment step", state: "open", labels: [{ name: "enhancement", color: "a2eeef" }], checked_at: "2026-09-01T11:59:00Z", stale: false } },
  ci: { type: "main_ci", repo: FLEET_REPO, result: { status: "checked", branch: "main", commit: FLEET_COMMIT, url: `https://github.com/${FLEET_REPO}/commit/${FLEET_COMMIT}`, state: "failing", checked_at: "2026-09-01T11:59:00Z", stale: false } },
};

/** Open Fleet on the Fleet scene and replace the dispatcher's view with {@link FLEET_ITEMS_VIEW}; answers the dispatcher's element. */
async function openFleetItems(page: Page): Promise<Locator> {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await page.goto("/?fixture=1&state=docs&fleet-view=1&experimental=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByRole("radio", { name: "Fleet", exact: true }).click();
  const pane = await page.evaluate(({ messages, facts }) => {
    type Hook = { snapshot: () => { dispatchers: { dispatcherPaneId: string; view: { revision: number; viewId: string; composedAt: string; messages: unknown[] } | null; checkedRefs: Record<string, unknown> }[] }; push: (views: unknown) => void };
    const hook = (window as Window & { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    const row = next.dispatchers[0];
    row.view = { revision: 4, viewId: "fixture-dispatcher-4-89abcdef01234567", composedAt: "2026-09-01T11:58:00Z", messages };
    Object.assign(row.view, { catalogVersion: 2 });
    row.checkedRefs = facts;
    hook.push(next);
    return row.dispatcherPaneId;
  }, { messages: FLEET_ITEMS_VIEW, facts: FLEET_ITEMS_FACTS });
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
  await expect(dispatcher.getByTestId("fleet-view-item-item-pr")).toBeVisible();
  await expect(dispatcher.getByTestId("fleet-view-item-item-ci")).toBeVisible();
  return dispatcher;
}

// The view with every Item collapsed: each one's checked reference and title,
// summary, recommendation, buttons and Details.
desktopScenario("fleet-view-items", async (page) => {
  const dispatcher = await openFleetItems(page);
  await expect(dispatcher.getByText("Retry failed payments", { exact: true })).toBeVisible();
  await expect(dispatcher.getByText("Show saved cards on the payment step", { exact: true })).toBeVisible();
  await expect(dispatcher.getByTestId("fleet-view-item-details-item-pr")).toBeHidden();
  await expect(dispatcher.getByRole("button", { name: "Details" })).toHaveCount(3);
});

// The pull request's Item with Details pressed: its timeline shown under it.
desktopScenario("fleet-view-item-details", async (page) => {
  const dispatcher = await openFleetItems(page);
  const item = dispatcher.getByTestId("fleet-view-item-item-pr");
  await item.getByRole("button", { name: "Details" }).click();
  await expect(item.getByRole("button", { name: "Details" })).toHaveAttribute("aria-expanded", "true");
  await expect(item.getByText("The agent reviewer approved it.", { exact: true })).toBeVisible();
});

// The pull request's reference under the pointer and keyboard focus: its
// checked title and badge are the opener, which the app opens in its own
// browser.
desktopScenario("fleet-view-reference-hover", async (page) => {
  const dispatcher = await openFleetItems(page);
  const opener = dispatcher.getByTestId("fleet-view-ref-pr").locator(".fleet-ref-open");
  await expect(opener).toHaveAttribute("title", "Open pull request #412 in the app's browser");
  await opener.hover();
  await page.keyboard.press("Shift");
  await opener.focus();
  expect(await opener.evaluate((node) => node.matches(":focus-visible"))).toBe(true);
}, { hover: true });

// The app's own browser opened by clicking the pull request's reference.
desktopScenario("fleet-view-reference-browser", async (page) => {
  const dispatcher = await openFleetItems(page);
  await dispatcher.getByTestId("fleet-view-ref-pr").locator(".fleet-ref-open").click();
  const browser = page.getByTestId("pr-browser");
  await expect(browser).toBeVisible();
  await expect(browser).toContainText("#412");
});

// Merge #412 pressed: it shows a check and a Pressed tag on its border, Hold
// #412 beside it is faded and dashed, and the other Items' buttons stay
// usable; the tag and check take no room and the press's receipt is under the
// Item's row of buttons, so Hold #412 has not moved.
desktopScenario("fleet-view-pressed", async (page) => {
  const dispatcher = await openFleetItems(page);
  const item = dispatcher.getByTestId("fleet-view-item-item-pr");
  const hold = item.getByRole("button", { name: "Hold #412" });
  const before = await hold.boundingBox();
  await item.getByRole("button", { name: "Merge #412" }).click();
  const merge = item.getByRole("button", { name: "Merge #412" });
  await expect(merge).toHaveAttribute("aria-pressed", "true");
  await expect(merge).toBeDisabled();
  await expect(merge.locator(".fleet-prompt-pressed-mark")).toBeVisible();
  await expect(hold).toBeDisabled();
  await expect(hold).toHaveClass(/is-held/);
  await expect(dispatcher.getByRole("button", { name: "Start #418 as one agent" })).toBeEnabled();
  const receipt = dispatcher.getByTestId("fleet-view-delivery-pr-merge");
  await expect(receipt).toBeVisible();
  await expect(item.locator(".fleet-row-receipts").getByTestId("fleet-view-delivery-pr-merge")).toBeVisible();
  // Neither the pressed button's tag and check nor the receipt moves its neighbour.
  const after = await hold.boundingBox();
  expect(Math.abs((after?.x ?? 0) - (before?.x ?? 0))).toBeLessThan(2);
  expect(Math.abs((after?.y ?? 0) - (before?.y ?? 0))).toBeLessThan(2);
});

// A message typed under the view and sent: the field is empty and ready for
// another, and the receipt says when it went, where it is and what it said.
desktopScenario("fleet-view-message-sent", async (page) => {
  const dispatcher = await openFleetItems(page);
  const field = dispatcher.getByRole("textbox", { name: "Message the dispatcher" });
  await field.scrollIntoViewIfNeeded();
  await field.fill("Show each unit's progress on its own item, and leave out Renovate's pull requests.");
  await dispatcher.getByRole("button", { name: "Send", exact: true }).click();
  const receipt = dispatcher.locator("[data-testid^='fleet-view-message-receipt-']");
  await expect(receipt).toBeVisible();
  await expect(receipt).toContainText("Sent");
  // Issue #2620 (review D3) — the receipt shows the message it is about.
  await expect(receipt).toContainText("Show each unit's progress on its own item");
  await expect(field).toHaveValue("");
  await expect(field).toBeEditable();
  await receipt.scrollIntoViewIfNeeded();
});

// PRD #2737 — a page the dispatcher designed for release day, in HTML, as the
// usefulness gate asks: a headline, the decisions waiting on the user with the
// exact prompt each button sends, a merge queue in order and the units at
// work. It uses only the deck's theme variables, so it follows the app's
// light or dark theme, and runs no script of its own.
const FLEET_PAGE_HTML = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Release day</title>
<style>
  body { margin: 0; padding: 20px 24px 28px; background: var(--deck-bg); color: var(--deck-text); font: 14px/1.5 var(--deck-font); }
  .eyebrow { color: var(--deck-muted); font-size: 12px; letter-spacing: .08em; text-transform: uppercase; }
  h1 { margin: 4px 0 6px; font-size: 26px; line-height: 1.2; }
  h1 em { font-style: normal; color: var(--deck-attention); }
  .lede { margin: 0 0 18px; color: var(--deck-muted); max-width: 70ch; }
  .train { display: flex; gap: 0; margin: 0 0 22px; }
  .stop { flex: 1; text-align: center; font-size: 12px; color: var(--deck-muted); border-top: 3px solid var(--deck-line); padding-top: 6px; }
  .stop.done { border-color: var(--deck-ok); }
  .stop.now { border-color: var(--deck-attention); color: var(--deck-text); font-weight: 600; }
  h2 { font-size: 12px; letter-spacing: .08em; text-transform: uppercase; color: var(--deck-muted); margin: 0 0 10px; }
  .cards { display: grid; grid-template-columns: repeat(2, 1fr); gap: 14px; margin-bottom: 22px; }
  .card { background: var(--deck-surface); border: 1px solid var(--deck-line); border-top: 3px solid var(--deck-attention); border-radius: var(--deck-radius); padding: 14px; display: flex; flex-direction: column; gap: 8px; }
  .card h3 { margin: 0; font-size: 16px; }
  .card p { margin: 0; color: var(--deck-muted); }
  .ref { font: 12px var(--deck-mono); color: var(--deck-muted); }
  .actions { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 4px; }
  button { font: inherit; font-weight: 600; border-radius: var(--deck-radius); padding: 6px 12px; cursor: pointer; border: 1px solid var(--deck-line); background: var(--deck-sunken); color: var(--deck-text); }
  button.primary { background: var(--deck-accent); border-color: var(--deck-accent); color: var(--deck-bg); }
  ol { margin: 0 0 22px; padding-left: 20px; }
  ol li { margin: 4px 0; }
  .pill { font-size: 11px; padding: 1px 8px; border-radius: 99px; background: var(--deck-ok-soft); color: var(--deck-ok); margin-left: 6px; }
  .pill.wait { background: var(--deck-attention-soft); color: var(--deck-attention); }
  a { color: var(--deck-accent); }
  table { border-collapse: collapse; width: 100%; font-size: 13px; }
  td { padding: 6px 8px; border-top: 1px solid var(--deck-line); }
  td:first-child { font-family: var(--deck-mono); color: var(--deck-muted); }
</style></head>
<body>
  <section id="headline">
    <div class="eyebrow">Release 1.8 · storefront</div>
    <h1>Two decisions stand between you and <em>the release</em>.</h1>
    <p class="lede">Retry failed payments is approved and green. The currency update broke one rounding test on main; a unit can fix it before the next merge. Everything else is moving on its own.</p>
    <div class="train"><div class="stop done">Freeze</div><div class="stop done">Approvals</div><div class="stop now">Merge queue</div><div class="stop">Tag 1.8</div><div class="stop">Announce</div></div>
  </section>
  <section id="decisions">
    <h2>Waiting on you</h2>
    <div class="cards">
      <div class="card">
        <span class="ref">pull request <span data-fleet-ref="pr:412">#412</span></span>
        <h3>Retry failed payments</h3>
        <p>Approved by the agent reviewer, CI passes, nothing else waits on it. Read the retry back-off in <code>checkout/retry.ts</code> before you merge.</p>
        <div class="actions">
          <button id="merge-412" class="primary" data-fleet-review data-fleet-decision="pr-412" data-fleet-prompt="Merge #412 now, then tell me when main's CI is green">Merge #412</button>
          <button id="hold-412" data-fleet-decision="pr-412" data-fleet-prompt="Hold #412 until main's CI is fixed">Hold</button>
          <button id="open-412" data-fleet-open="https://github.com/acme/storefront/pull/412">Open on GitHub</button>
        </div>
      </div>
      <div class="card">
        <span class="ref">main CI</span>
        <h3>Price rounding fails after the currency update</h3>
        <p>One test, <code>rounds_half_cents_up</code>, fails on the newest commit. Merging anything else before it is fixed hides the next failure.</p>
        <div class="actions">
          <button id="fix-ci" class="primary" data-fleet-prompt="Start a unit to fix the price rounding test on main">Start a fix</button>
          <button id="why-ci" data-fleet-prompt="Show me the failing assertion and the commit that broke it">Why did it break?</button>
        </div>
      </div>
    </div>
  </section>
  <section id="queue">
    <h2>Merge queue, in order</h2>
    <ol>
      <li>#412 Retry failed payments <span class="pill wait">needs you</span></li>
      <li>#415 Show order totals with tax <span class="pill">ready after #412</span></li>
      <li>#419 Faster product search <span class="pill wait">review running</span></li>
    </ol>
  </section>
  <section id="units">
    <h2>Units at work</h2>
    <table>
      <tr><td><span data-fleet-ref="agent:2">saved-cards</span></td><td>Writing the list of saved cards on the payment step</td><td>3 of 5 steps</td><td><button id="open-unit" data-fleet-open="agent:2">Open its pane</button></td></tr>
      <tr><td>search-speed</td><td>Waiting for the agent reviewer on #419</td><td>review</td><td></td></tr>
    </table>
  </section>
</body></html>`;

const FLEET_PAGE_VIEW = [
  { version: "1.0", createSurface: { surfaceId: "fleet", catalogId: FLEET_CATALOG } },
  { version: "1.0", updateComponents: { surfaceId: "fleet", components: [
    { id: "root", component: "HtmlPage", html: FLEET_PAGE_HTML },
  ] } },
];

/**
 * PRD #2737 — the facts the deck checked for the page's deck targets, keyed by
 * the target as the page writes it: the badge of pull request #412 and of
 * the unit at work, and what the unit's Open its pane opens.
 */
const FLEET_PAGE_FACTS = {
  "pr:412": FLEET_ITEMS_FACTS.pr,
  // As the desktop's DTO sends an agent fact (`fleet_checked_ref` in desktop/src-tauri/src/dto.rs): for a page
  // target the deck names the agent by its display name, and the target (here its id) matches the fact's agent id.
  "agent:2": { kind: "agent", agent: "Desktop implementation", agentId: "2", paneId: "docs-pane-2", status: "working" },
};

/** PRD #2737 — what the dispatcher answered from Fleet, as the deck keeps it beside the message box. */
const FLEET_PAGE_REPLIES = [
  { text: "Queued #415 behind #412 as you asked. It merges once #412 is in and main's CI is green again.", at: "2026-09-01T11:55:00Z" },
  { text: "Started a unit on the rounding test. I'll show its fix in the main CI card when it is ready.", at: "2026-09-01T11:58:00Z", answers: "fleet-message-1" },
];

/** Fleet with the dispatcher's release-day page drawn in its frame. */
async function openFleetPage(page: Page, status?: string, replies: readonly unknown[] = []): Promise<{ dispatcher: Locator; frame: FrameLocator }> {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await page.goto("/?fixture=1&state=docs&fleet-view=1&experimental=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await page.getByRole("radio", { name: "Fleet", exact: true }).click();
  const pane = await page.evaluate(({ messages, status, facts, replies }) => {
    type Hook = { snapshot: () => { dispatchers: { dispatcherPaneId: string; status: string; view: { revision: number; viewId: string; composedAt: string; messages: unknown[] } | null; checkedRefs: Record<string, unknown>; replies?: unknown[] }[] }; push: (views: unknown) => void };
    // Through unknown: the e2e specs declare the hook on Window with a row type that has no replies.
    const hook = (window as unknown as { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    const row = next.dispatchers[0];
    row.view = { revision: 5, viewId: "fixture-dispatcher-5-89abcdef01234567", composedAt: "2026-09-01T11:58:00Z", messages };
    Object.assign(row.view, { catalogVersion: 3 });
    row.checkedRefs = facts;
    if (replies.length > 0) row.replies = [...replies];
    if (status !== undefined) row.status = status;
    hook.push(next);
    return row.dispatcherPaneId;
  }, { messages: FLEET_PAGE_VIEW, status, facts: FLEET_PAGE_FACTS, replies });
  const dispatcher = page.getByTestId(`fleet-view-dispatcher-${pane}`);
  const holder = dispatcher.getByTestId("fleet-view-page-root");
  await expect(holder).toBeVisible();
  const frame = holder.frameLocator("iframe");
  await expect(frame.getByRole("heading", { name: /Two decisions stand between you/ })).toBeVisible();
  // The bridge has sized the frame to its page: no scroll bar inside it.
  await expect.poll(async () => holder.locator("iframe").evaluate((node) => (node as HTMLIFrameElement).getBoundingClientRect().height)).toBeGreaterThan(600);
  // The deck has filled the page's badges from its own checked facts.
  await expect(frame.locator("[data-fleet-ref='pr:412']")).toHaveText("#412 · open · ready to merge");
  await expect(frame.locator("[data-fleet-ref='agent:2']")).toHaveText("Desktop implementation · working");
  // The page came into a Fleet view already open, so its buttons send nothing for the half second the user needs to read them.
  await expect(frame.locator("html:not([data-deck-fresh]):not([data-fleet-brought])")).toHaveCount(1);
  return { dispatcher, frame };
}

// The page as the dispatcher designed it, full width under the deck's header
// line, which says how long ago it was composed, with the deck's own badges
// for pull request #412 and the unit at work filled in, and the message box
// docked under it.
desktopScenario("fleet-view-page", async (page) => {
  const { dispatcher, frame } = await openFleetPage(page);
  await expect(frame.getByRole("button", { name: "Merge #412" })).toBeVisible();
  await expect(dispatcher.getByTestId("fleet-view-age")).toHaveText("2m ago");
  await expect(dispatcher.getByRole("textbox", { name: "Message the dispatcher" })).toBeVisible();
});

// The way in: the Dashboard's Table with the Fleet choice beside it, before
// it is pressed (issue #2953).
desktopScenario("fleet-view-switch", async (page) => {
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.addInitScript(() => {
    window.localStorage.setItem("dot-agent-deck.overview.mode", "table");
  });
  await page.goto("/?fixture=1&state=docs&fleet-view=1&experimental=1");
  await expect(page.getByRole("complementary", { name: "Primary navigation" })).toBeVisible();
  await page.getByTestId("open-overview").click();
  await expect(page.getByRole("radio", { name: "Fleet", exact: true })).toBeVisible();
  await page.mouse.move(0, 0);
});

// Fleet just opened on a page three hours old: the last page stays, with its
// age and that the deck asked the dispatcher for a fresh one (issue #2953).
desktopScenario("fleet-view-update-requested", async (page) => {
  const { dispatcher, frame } = await openFleetPage(page);
  await page.evaluate(() => {
    type Hook = { snapshot: () => { dispatchers: { askedAt?: string | null; view: { composedAt: string } | null }[] }; push: (views: unknown) => void };
    const hook = (window as unknown as { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    next.dispatchers[0].view!.composedAt = "2026-09-01T09:00:00Z";
    next.dispatchers[0].askedAt = "2026-09-01T12:00:00Z";
    hook.push(next);
  });
  await expect(dispatcher.getByTestId("fleet-view-age")).toHaveText("3h ago");
  await expect(dispatcher.getByTestId("fleet-view-header")).toContainText(/update requested \d\d:\d\d/);
  await expect(frame.getByRole("button", { name: "Merge #412" })).toBeVisible();
});

// Merge #412 under keyboard focus: the dock under the page shows the exact
// prompt the button sends before it is pressed. The pointer shows the same;
// focus is used because the capture's own reflow moves the pointer off the
// page, which takes a pointer-only preview away.
desktopScenario("fleet-view-page-hover", async (page) => {
  const { dispatcher, frame } = await openFleetPage(page);
  const merge = frame.getByRole("button", { name: "Merge #412" });
  await page.keyboard.press("Shift");
  await merge.focus();
  expect(await merge.evaluate((node) => node.matches(":focus-visible"))).toBe(true);
  const hover = dispatcher.getByTestId("fleet-view-page-hover-root");
  await expect(hover).toContainText("Merge #412 now, then tell me when main's CI is green");
});

// PRD #2737 — Merge #412 is marked for review, so pressing it sends nothing
// yet: the deck's own confirm step, in the dock and outside the page, shows
// the exact text with Send this text and Cancel.
async function reviewMerge(page: Page, status?: string): Promise<{ dispatcher: Locator; frame: FrameLocator; review: Locator }> {
  const { dispatcher, frame } = await openFleetPage(page, status);
  await frame.getByRole("button", { name: "Merge #412" }).click();
  const review = dispatcher.getByTestId("fleet-view-page-review-root");
  await expect(review).toContainText("Merge #412 now, then tell me when main's CI is green");
  await expect(review.getByRole("button", { name: "Send this text" })).toBeVisible();
  return { dispatcher, frame, review };
}

desktopScenario("fleet-view-page-review", async (page) => {
  await reviewMerge(page);
  await page.mouse.move(0, 0);
});

// Merge #412 confirmed and sent while the dispatcher is working: the button
// itself shows the hourglass in the waiting colour, with no words on it, Hold
// (the other choice of the decision) is held, and the dock says why it waits,
// with the exact text that went out and a Cancel.
async function pressMergeWaiting(page: Page): Promise<{ dispatcher: Locator; frame: FrameLocator }> {
  const { dispatcher, frame, review } = await reviewMerge(page, "working");
  await review.getByRole("button", { name: "Send this text" }).click();
  await expect(frame.locator("#merge-412")).toHaveAttribute("data-fleet-stage", "waiting");
  await expect(frame.locator("#merge-412 [data-deck-icon=hourglass]")).toBeVisible();
  await expect(frame.locator("#merge-412 [data-deck=stage]")).toHaveCount(0);
  await expect(frame.locator("#hold-412")).toHaveAttribute("aria-disabled", "true");
  const progress = dispatcher.getByTestId("fleet-view-page-progress-root");
  await expect(progress).toContainText("Waiting: the dispatcher is busy.");
  await expect(progress).toContainText("Merge #412 now, then tell me when main's CI is green");
  await expect(progress.getByRole("button", { name: "Cancel" })).toBeVisible();
  return { dispatcher, frame };
}

desktopScenario("fleet-view-page-pressed", async (page) => {
  await pressMergeWaiting(page);
  await page.mouse.move(0, 0);
});

// The waiting Merge #412 under keyboard focus: the Sends to box says why the
// press waits, above the exact text it sent.
desktopScenario("fleet-view-page-pressed-hover", async (page) => {
  const { dispatcher, frame } = await pressMergeWaiting(page);
  const merge = frame.locator("#merge-412");
  await page.keyboard.press("Shift");
  await merge.focus();
  const hover = dispatcher.getByTestId("fleet-view-page-hover-root");
  await expect(hover.getByTestId("fleet-view-page-hover-stage-root")).toHaveText("Waiting: the dispatcher is busy. It is sent when the dispatcher is idle.");
  await expect(hover).toContainText("Merge #412 now, then tell me when main's CI is green");
});

/**
 * PRD #2737 — what the deck lists next for the last press the page made, as a
 * daemon would: the dispatcher's status, the press's delivery fields, and a new
 * revision of the page when the dispatcher updated it.
 */
async function relistPress(page: Page, change: { status?: string; delivery?: Record<string, unknown>; html?: string }): Promise<void> {
  const messages = change.html === undefined ? undefined : FLEET_PAGE_VIEW.map((message) => "updateComponents" in message
    ? { ...message, updateComponents: { ...message.updateComponents, components: [{ id: "root", component: "HtmlPage", html: change.html }] } }
    : message);
  await page.evaluate(({ status, delivery, messages }) => {
    type Row = { status: string; deliveries: { requestId: string }[]; view: { revision: number; composedAt: string; messages: unknown[] } | null };
    type Hook = { snapshot: () => { dispatchers: Row[] }; push: (views: unknown) => void; calls: () => { controls: { requestId: string }[] } };
    const hook = (window as unknown as { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    const row = next.dispatchers[0];
    const last = hook.calls().controls.at(-1);
    if (status !== undefined) row.status = status;
    if (delivery !== undefined && last !== undefined) row.deliveries = row.deliveries.map((entry) => (entry.requestId === last.requestId ? { ...entry, ...delivery } : entry));
    if (messages !== undefined && row.view !== null) row.view = { ...row.view, revision: row.view.revision + 1, composedAt: "2026-09-01T11:59:30Z", messages };
    hook.push(next);
  }, { status: change.status, delivery: change.delivery, messages });
}

/** The pointer off the page and the Sends to box gone, its grace period over: the picture is of the button, and the hover has its own. */
async function previewGone(page: Page): Promise<void> {
  await page.mouse.move(0, 0);
  await expect(page.locator("[data-testid=fleet-view-page-hover-root]")).toHaveCount(0);
}

/** PRD #2737 — Start a fix pressed while the dispatcher is idle, so the deck delivers it at once. */
async function pressStartFix(page: Page, status: string): Promise<FrameLocator> {
  const { frame } = await openFleetPage(page, status);
  await frame.getByRole("button", { name: "Start a fix" }).click();
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", /.+/);
  /* The press leaves the button focused, which shows its preview over the dock: this picture is of the button. */
  await frame.locator("#fix-ci").blur();
  return frame;
}

// Start a fix pressed while there is text in the dispatcher's input box: the
// button shows the alert icon with its amber edge and says so on itself,
// because only the user can clear it.
desktopScenario("fleet-view-page-pressed-needs-you", async (page) => {
  const frame = await pressStartFix(page, "working");
  await relistPress(page, { status: "idle", delivery: { typedState: "waiting", state: "queued", waitReason: "input_not_empty" } });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "needs-you");
  await expect(frame.locator("#fix-ci [data-deck-icon=alert]")).toBeVisible();
  await expect(frame.locator("#fix-ci [data-deck=stage]")).toHaveText("You have text in its input box");
  await previewGone(page);
});

// Start a fix delivered and the dispatcher working on it: the button shows
// the turning gear in the accent colour, before the dispatcher has updated
// its page.
async function startFixWorking(page: Page): Promise<FrameLocator> {
  const frame = await pressStartFix(page, "idle");
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "delivered");
  await relistPress(page, { status: "working" });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "working");
  await expect(frame.locator("#fix-ci [data-deck-icon=gear]")).toBeVisible();
  return frame;
}

desktopScenario("fleet-view-page-pressed-working", async (page) => {
  await startFixWorking(page);
  await previewGone(page);
});

// The dispatcher then answers the press as the catalog asks: a section update
// that writes "Working on it: …" next to Start a fix, not in it. It is still
// working, so the button keeps its gear beside the dispatcher's line.
desktopScenario("fleet-view-page-pressed-working-update", async (page) => {
  const frame = await startFixWorking(page);
  const line = '<span class="pill wait" id="fix-ci-progress">Working on it: reproducing the rounding failure on main</span>';
  await relistPress(page, { html: FLEET_PAGE_HTML.replace('Start a fix</button>', `Start a fix</button>${line}`) });
  await expect(frame.locator("#fix-ci-progress")).toHaveText(/Working on it/);
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "working");
  await expect(frame.locator("#fix-ci [data-deck-icon=gear]")).toBeVisible();
  await previewGone(page);
});

// Start a fix delivered, and the dispatcher then stops at a question in its
// pane: the button shows the alert icon with its amber edge and says the
// dispatcher is asking you something in its pane.
desktopScenario("fleet-view-page-pressed-asking", async (page) => {
  const frame = await startFixWorking(page);
  await relistPress(page, { status: "waiting_for_input" });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "needs-you");
  await expect(frame.locator("#fix-ci [data-deck-icon=alert]")).toBeVisible();
  await expect(frame.locator("#fix-ci [data-deck=stage]")).toHaveText("The dispatcher is asking you something in its pane");
  await previewGone(page);
});

// The dispatcher worked on Start a fix and went idle without updating its
// page: the button shows the check in circling arrows, grey, and says
// Finished without an update: press Refresh.
desktopScenario("fleet-view-page-pressed-finished", async (page) => {
  const frame = await startFixWorking(page);
  await relistPress(page, { status: "idle" });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "finished-no-update");
  await expect(frame.locator("#fix-ci [data-deck=stage]")).toHaveText("Finished without an update: press Refresh");
  await previewGone(page);
});

// Start a fix not sent, because the text was left in the dispatcher's input
// box: the button shows the red cross and says Not sent, and the dock under
// the page says why.
desktopScenario("fleet-view-page-pressed-not-sent", async (page) => {
  const frame = await pressStartFix(page, "working");
  await relistPress(page, { status: "idle", delivery: { typedState: "failed", state: "not_delivered", failReason: "left_in_input", waitReason: undefined } });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "not-sent");
  await expect(frame.locator("#fix-ci [data-deck-icon=cross]")).toBeVisible();
  await expect(frame.locator("#fix-ci [data-deck=stage]")).toHaveText("Not sent");
  await previewGone(page);
});

// Start a fix typed, but the deck could not confirm that the dispatcher took
// it: the button says Not confirmed, and the press's line in the dock has
// "I checked, clear this", the way to press the button again (issue #2876).
desktopScenario("fleet-view-page-pressed-not-confirmed", async (page) => {
  const frame = await pressStartFix(page, "working");
  await relistPress(page, { status: "idle", delivery: { typedState: "unconfirmed", state: "uncertain", waitReason: undefined } });
  await expect(frame.locator("#fix-ci")).toHaveAttribute("data-fleet-stage", "not-confirmed");
  await expect(frame.locator("#fix-ci [data-deck=stage]")).toHaveText("Not confirmed");
  await expect(page.getByText(/Typed, not confirmed/)).toBeVisible();
  await expect(page.getByRole("button", { name: "I checked, clear this" })).toHaveCount(1);
  await expect(page.getByRole("button", { name: "I checked, clear this" })).toBeInViewport();
  await previewGone(page);
});

// PRD #2737 — the page's Open its pane, whose target is the unit's agent
// (`agent:2`): the agent's pane opens over Fleet, as an AgentRef opens it.
desktopScenario("fleet-view-page-open-agent", async (page) => {
  const { frame } = await openFleetPage(page);
  await frame.getByRole("button", { name: "Open its pane" }).click();
  await expect(page.getByTestId("agent-pane-overlay")).toContainText("Desktop implementation");
  await page.mouse.move(0, 0);
});

// PRD #2737 — what the dispatcher answered from Fleet, beside the message
// box under the page, oldest first and newest last.
desktopScenario("fleet-view-replies", async (page) => {
  const { dispatcher } = await openFleetPage(page, undefined, FLEET_PAGE_REPLIES);
  const replies = dispatcher.getByTestId("fleet-view-replies-docs-pane-1");
  await expect(replies).toContainText(FLEET_PAGE_REPLIES[0].text);
  await expect(replies).toContainText(FLEET_PAGE_REPLIES[1].text);
  await expect(dispatcher.getByRole("textbox", { name: "Message the dispatcher" })).toBeVisible();
});

// The message box under the page with a draft: Enter sends it, Shift+Enter
// adds a line, as the line under the box says (issue #2735).
desktopScenario("fleet-view-message-keys", async (page) => {
  const { dispatcher } = await openFleetPage(page);
  const field = dispatcher.getByRole("textbox", { name: "Message the dispatcher" });
  await field.fill("Put the merge queue first,\nand show how long each review has taken.");
  await expect(dispatcher.getByText("Enter sends; Shift+Enter adds a line.", { exact: true })).toBeVisible();
});

// Issue #2620 — desktop-only, as Fleet and the Card tab are. Merge #412
// pressed while the dispatcher is working: the press waits, its line says it
// is typed into the dispatcher's input box and waits because the dispatcher
// is busy, with a Cancel.
async function pressWhileBusy(page: Page): Promise<Locator> {
  const dispatcher = await openFleetItems(page);
  await page.evaluate(() => {
    type Hook = { snapshot: () => { dispatchers: { status: string }[] }; push: (views: unknown) => void };
    const hook = (window as Window & { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    next.dispatchers[0].status = "working";
    hook.push(next);
  });
  await dispatcher.getByTestId("fleet-view-item-item-pr").getByRole("button", { name: "Merge #412" }).click();
  const receipt = dispatcher.getByTestId("fleet-view-delivery-pr-merge");
  await expect(receipt).toContainText("Waiting: the dispatcher is busy. It is sent when the dispatcher is idle.");
  await expect(receipt).toContainText("typed into its input box");
  await expect(receipt.getByRole("button", { name: "Cancel" })).toBeVisible();
  return dispatcher;
}

desktopScenario("fleet-view-press-waiting", async (page) => {
  await pressWhileBusy(page);
});

// The same press once the dispatcher is idle again and took it: it reads
// Delivered, and Cancel is gone.
desktopScenario("fleet-view-press-delivered", async (page) => {
  const dispatcher = await pressWhileBusy(page);
  await page.evaluate(() => {
    type Delivery = { sourceComponentId: string; state: string; typedState?: string; waitReason?: string };
    type Hook = { snapshot: () => { dispatchers: { status: string; deliveries: Delivery[] }[] }; push: (views: unknown) => void };
    const hook = (window as Window & { __dadFixtureFleetView?: Hook }).__dadFixtureFleetView!;
    const next = hook.snapshot();
    next.dispatchers[0].status = "idle";
    next.dispatchers[0].deliveries = next.dispatchers[0].deliveries.map((delivery) => {
      return delivery.sourceComponentId === "pr-merge" ? { ...delivery, state: "delivered", typedState: "delivered" } : delivery;
    });
    hook.push(next);
  });
  const receipt = dispatcher.getByTestId("fleet-view-delivery-pr-merge");
  await expect(receipt).toContainText("Delivered");
  await expect(receipt.getByRole("button", { name: "Cancel" })).toHaveCount(0);
});

// Contract review's Card tab, scrolled to Sent from this card: the answer
// pressed while the agent works waits, typed into its input box once it is
// idle, with a Cancel.
desktopScenario("agent-card-tab-press-waiting", async (page) => {
  const panel = await openContractReviewCardTab(page, "&card-press=typed");
  const sent = panel.getByTestId("agent-card-deliveries");
  await sent.scrollIntoViewIfNeeded();
  await expect(sent.getByTestId("agent-card-delivery-state")).toHaveText("Waiting: Contract review is busy. It is sent when Contract review is idle. (typed into its input box)");
  await expect(sent.getByRole("button", { name: "Cancel" })).toBeInViewport({ ratio: 1 });
});

// The review an answer the agent worded opens: the whole text it types,
// nothing cut, before Send.
desktopScenario("agent-card-review-full-text", async (page) => {
  const panel = await openContractReviewCardTab(page);
  await panel.getByRole("button", { name: "Yes, behind a flag" }).click();
  const prompt = page.getByTestId("agent-card-confirm-prompt");
  await expect(prompt).toHaveText("Answer to your question \"Ship the change behind a version flag?\": Yes, behind a flag");
  await expect(page.getByTestId("agent-card-confirm-send")).toBeVisible();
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

// Desktop-only: the TUI has no Cards view. The same team's cards, the
// orchestrator's tree opened to show its two other roles.
async function substrateTeamCardsView(page: Page): Promise<void> {
  await substrateTeamTable(page, "reconnecting");
  await page.getByTestId("overview-mode-cards").click();
  await page.getByRole("button", { name: "Open orchestrator's tree" }).click();
  await expect(page.locator("article[data-card-key]")).toHaveCount(3);
}

desktopScenario("substrate-team-cards", async (page) => {
  await substrateTeamCardsView(page);
  const card = (name: string) => page.locator("article[data-card-key]").filter({ hasText: name });
  await expect(card("coder").getByTestId("agent-card-placement")).toHaveText("Substrate · reconnecting");
  await expect(card("reviewer").getByTestId("agent-card-placement")).toHaveText("Substrate");
  await expect(card("orchestrator").getByTestId("agent-card-placement")).toHaveText("Substrate");
});

// Desktop-only: the coder's card opened on its Card tab, the badge beside its status.
desktopScenario("substrate-team-card", async (page) => {
  await useDomTerminal(page);
  await substrateTeamCardsView(page);
  await page.locator("article[data-card-key]").filter({ hasText: "coder" }).getByTestId("agent-card-details").click();
  const pane = page.getByTestId("agent-pane-overlay");
  await expect(pane).toBeVisible();
  await pane.getByRole("tab", { name: /^Card/ }).click();
  const panel = pane.getByTestId("agent-card-panel");
  await expect(panel).toBeVisible();
  await expect(panel.getByTestId("agent-card-panel-placement")).toHaveText("Substrate · reconnecting");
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
});

// Closing the whole team, which was started from a repository: the branches it leaves there.
desktopScenario("substrate-close-team", async (page) => {
  await substrateTeamTable(page, "reconnecting");
  await page.locator(".overview-row").filter({ hasText: "orchestrator" }).getByTestId("overview-stop-agent").click();
  await expect(page.getByTestId("left-branches")).toContainText("refs/heads/deck/checkout-team/1a2b3c4d/reviewer");
});

// The entry point in the Table view: the coder's row names a blocked site.
desktopScenario("substrate-blocked", async (page) => {
  await blockedTeam(page);
  await expect(page.locator(".overview-row").filter({ hasText: "coder" }).getByTestId("overview-placement-badge")).toHaveText("Substrate · blocked");
});

// The same line at the foot of the coder's card.
desktopScenario("substrate-blocked-cards", async (page) => {
  await blockedTeam(page);
  await page.getByTestId("overview-mode-cards").click();
  await page.getByRole("button", { name: "Open orchestrator's tree" }).click();
  const card = page.locator("article[data-card-key]").filter({ hasText: "coder" });
  await expect(card.getByTestId("agent-card-blocked-line")).toHaveText("Blocked: docs.rs (+1 more)");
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

desktopScenario("substrate-network-not-updated-cards", async (page) => {
  await coderNotUpdated(page);
  await page.getByTestId("overview-mode-cards").click();
  await page.getByRole("button", { name: "Open orchestrator's tree" }).click();
  const card = page.locator("article[data-card-key]").filter({ hasText: "coder" });
  await expect(card.getByTestId("agent-card-blocked-line")).toHaveText("Network not updated");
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

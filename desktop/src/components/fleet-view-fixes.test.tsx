import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { BriefOverview as AgentOverview } from "../test/briefView";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { COMPOSED_AT, DECK, PANE, SENT_AT, fleetRuntime, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

/*
 * Issue #2616 — the review and audit fixes that need no protocol change:
 * a badge-style DeckRef still shows the deck-checked title (review finding R5),
 * and a pressed control reads as pressed while its receipt sits under the
 * actions row rather than in the button's slot (the pressed-state review).
 */

beforeEach(() => { window.localStorage.clear(); setDashboardFilter(clearDashboardFilter()); });
afterEach(() => { cleanup(); window.localStorage.clear(); });

const REPO = "o/r";
const CHECKED_TITLE = "Deck-checked title long enough that a badge has to cut it short";
const START = "Start this decision";
const HOLD = "Hold this decision";
const OTHER = "Act on another decision";

const dispatcher = () => screen.getByTestId(`fleet-view-dispatcher-${PANE}`);
const button = (text: string) => within(dispatcher()).getByRole("button", { name: text });
const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

function draw(views: FleetViews) {
  const runtime = fleetRuntime(views);
  const tree = (current: FleetViews) => <AgentOverview runtime={{ ...runtime, fleetViews: { [DECK]: current } }} onNavigate={() => undefined} />;
  const drawn = render(tree(views));
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  return { runtime, update: (current: FleetViews) => drawn.rerender(tree(current)) };
}

function withRoot(messages: unknown[], children: string[]) {
  (messages[1] as { updateComponents: { components: { children?: string[] }[] } }).updateComponents.components[0].children = children;
  return messages;
}

describe("desktop/fleet-view — a badge reference shows its checked title (issue #2616, review R5)", () => {
  /// Scenario: open Brief in the agent pane with a badge-style issue or pull request reference whose composition supplies its own title. The deck-checked title is drawn next to the badge, cut to one short line, and the whole title is in the opener's accessible name and its tooltip; the view's title is not shown.
  it.each(["issue", "pull_request"] as const)("a badge %s shows the deck-checked title compactly", (kind) => {
    const views = fleetViews(messagesWith([{ id: "reference", component: "DeckRef", kind, repo: REPO, number: 7, detail: "badge", title: "DISPATCHER-FAKE-TITLE" }]));
    views.dispatchers[0].checkedRefs = {
      reference: {
        type: "reference", field: "reference", kind, claim: `${REPO}#7`, repo: REPO, number: 7,
        url: `https://github.com/${REPO}/${kind === "issue" ? "issues" : "pull"}/7`,
        result: { status: "checked", title: CHECKED_TITLE, state: "open", verdict: "needs_review", checked_at: COMPOSED_AT, stale: false },
      },
    } as never;
    draw(views);
    const reference = screen.getByTestId("fleet-view-ref-reference");
    expect(reference).not.toHaveTextContent("DISPATCHER-FAKE-TITLE");
    const title = reference.querySelector(".fleet-ref-title");
    expect(title, "a badge reference draws the checked title").not.toBeNull();
    expect(title).toHaveClass("is-compact");
    expect(title?.textContent).toBe(CHECKED_TITLE);
    expect(title).toHaveAttribute("title", CHECKED_TITLE);
    expect(within(reference).getByRole("button")).toHaveAccessibleName(new RegExp(escaped(CHECKED_TITLE)));
  });

  /// Scenario: open Brief in the agent pane with a full-detail reference. Its checked title is drawn whole, not in the compact badge style.
  it("a full reference keeps its whole title unclipped", () => {
    const views = fleetViews(messagesWith([{ id: "reference", component: "DeckRef", kind: "issue", repo: REPO, number: 7 }]));
    views.dispatchers[0].checkedRefs = {
      reference: { type: "reference", field: "reference", kind: "issue", claim: `${REPO}#7`, repo: REPO, number: 7, url: `https://github.com/${REPO}/issues/7`, result: { status: "checked", title: CHECKED_TITLE, state: "open", checked_at: COMPOSED_AT, stale: false } },
    } as never;
    draw(views);
    const title = screen.getByTestId("fleet-view-ref-reference").querySelector(".fleet-ref-title");
    expect(title?.textContent).toBe(CHECKED_TITLE);
    expect(title).not.toHaveClass("is-compact");
  });
});

type Layout = "Item" | "Row";

/** Two decisions: `first` (Start and Hold side by side) and `second` (Other), drawn as Items or as Cards whose buttons sit in a Row. */
function decisionViews(layout: Layout) {
  const components = layout === "Item"
    ? [
      { id: "first", component: "Item", reference: "first-ref", summary: "first", recommendation: "Choose an action", actions: ["start", "hold"], details: [] },
      { id: "second", component: "Item", reference: "second-ref", summary: "second", recommendation: "Choose an action", actions: ["other"], details: [] },
      { id: "first-ref", component: "AgentRef", agent: "fleet-dispatcher" },
      { id: "second-ref", component: "AgentRef", agent: "fleet-dispatcher" },
    ]
    : [
      { id: "first", component: "Card", children: ["first-row"] },
      { id: "first-row", component: "Row", children: ["start", "hold"] },
      { id: "second", component: "Card", children: ["other"] },
    ];
  const messages = withRoot(messagesWith([
    ...components,
    { id: "start", component: "PromptButton", agent: "dispatcher", text: START },
    { id: "hold", component: "PromptButton", agent: "dispatcher", text: HOLD },
    { id: "other", component: "PromptButton", agent: "dispatcher", text: OTHER },
  ]), ["first", "second"]);
  const views = fleetViews(messages);
  Object.assign(views.dispatchers[0].view!, { catalogVersion: 2 });
  return views;
}

function delivered(views: FleetViews, requestId: string): FleetViews {
  const next = structuredClone(views);
  next.dispatchers[0].deliveries = [{ requestId, sourceComponentId: "start", text: START, sentAt: SENT_AT, state: "delivered" }];
  return next;
}

describe("desktop/fleet-view — a pressed control reads as pressed (issue #2616)", () => {
  /// Scenario: press Start where Hold sits beside it, in an Item's actions or in a card's row. Start shows a check and the pressed style with its text unchanged, Hold shows the held style, the other decision's button shows neither, and the receipt is drawn under the row rather than in Start's slot.
  it.each(["Item", "Row"] as const)("pressed and held differ at a glance and the %s's receipt sits under its row", async (layout) => {
    const views = decisionViews(layout);
    const { runtime, update } = draw(views);
    await act(async () => { fireEvent.click(button(START)); });
    update(delivered(views, runtime.sendFleetControl.mock.calls[0][0].requestId));
    await waitFor(() => expect(screen.getByTestId("fleet-view-delivery-start")).toHaveTextContent("delivered"));

    const start = button(START);
    expect(start).toHaveAttribute("aria-pressed", "true");
    expect(start).toHaveClass("is-pressed");
    expect(start).not.toHaveClass("is-held");
    expect(start.querySelector(".fleet-prompt-pressed-mark")).not.toBeNull();
    expect(start.textContent).toBe(START);
    expect(start).toHaveAccessibleName(START);

    const hold = button(HOLD);
    expect(hold).toBeDisabled();
    expect(hold).toHaveClass("is-held");
    expect(hold).not.toHaveClass("is-pressed");
    expect(hold.querySelector(".fleet-prompt-pressed-mark")).toBeNull();

    const other = button(OTHER);
    expect(other).toBeEnabled();
    expect(other).not.toHaveClass("is-pressed");
    expect(other).not.toHaveClass("is-held");

    const receipt = screen.getByTestId("fleet-view-delivery-start");
    const slot = start.closest(".fleet-prompt")!;
    expect(slot.contains(receipt), "the receipt does not widen the pressed button's slot").toBe(false);
    const receipts = receipt.closest(".fleet-row-receipts");
    expect(receipts, "the receipt is drawn under the row").not.toBeNull();
    const row = receipts!.previousElementSibling;
    expect(row).toHaveClass(layout === "Item" ? "fleet-item-actions" : "fleet-row");
    expect(row!.contains(start) && row!.contains(hold)).toBe(true);
  });

  /// Scenario: a lone button in a card, not beside any other control, keeps its receipt directly under itself.
  it("a button on its own keeps its receipt under it", async () => {
    const views = decisionViews("Row");
    const { runtime, update } = draw(views);
    await act(async () => { fireEvent.click(button(OTHER)); });
    const next = structuredClone(views);
    next.dispatchers[0].deliveries = [{ requestId: runtime.sendFleetControl.mock.calls[0][0].requestId, sourceComponentId: "other", text: OTHER, sentAt: SENT_AT, state: "delivered" }];
    update(next);
    await waitFor(() => expect(screen.getByTestId("fleet-view-delivery-other")).toBeInTheDocument());
    expect(button(OTHER).closest(".fleet-prompt")!.contains(screen.getByTestId("fleet-view-delivery-other"))).toBe(true);
  });

  /// Scenario: read the stylesheet the app ships. A pressed control carries a visible "Pressed" tag and check outside the layout flow so its neighbours stay in place; the pressed control is not faded, and a held one is faded and dashed.
  it("the stylesheet tags a pressed control and fades a held one", () => {
    const css = readFileSync(resolve("src/styles.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    expect(css).toMatch(/\.fleet-prompt-button\.is-pressed::after\s*\{[^}]*content:\s*"Pressed"/);
    expect(css, "the Pressed tag must not widen the button and shift its neighbours").toMatch(/\.fleet-prompt-button\.is-pressed::after\s*\{[^}]*position:\s*absolute/);
    expect(css, "the check mark must not add width to the pressed button").toMatch(/\.fleet-prompt-pressed-mark\s*\{[^}]*position:\s*absolute/);
    expect(css).toMatch(/\.fleet-prompt-button\.is-pressed:disabled[^{]*\{[^}]*opacity:\s*1/);
    expect(css).toMatch(/\.fleet-prompt-button\.is-held:disabled\s*\{[^}]*opacity:\s*\.45[^}]*border-style:\s*dashed/);
  });
});

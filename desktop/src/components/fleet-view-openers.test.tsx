import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS, type DesktopSettingsDto } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { PrBrowserHostContext, type PrBrowserHost } from "../lib/prBrowser";
import { COMPOSED_AT, fleetRuntime, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "../App";

/*
 * Issue #2616, PR #2622 review — what a Fleet view's checked reference opens
 * in the app's browser:
 *
 * - GitHub answers an issue number that is really a pull request with the
 *   pull request's page, so the deck's check of an issue reference can carry
 *   a `/pull/<n>` address. That address opens, by click, when
 *   its repository and number are the checked reference's own; any other
 *   pull request address on an issue reference stays refused (Qodo, App.tsx).
 * - The default branch's CI is titled by the branch the deck checked, not as
 *   `main` (Qodo, PullRequestBrowser.tsx).
 */

const REPO = "o/r";
const TITLE = "Openers issue resolved to a pull request";

function issueFact(url: string, { repo = REPO, number = 7 }: { repo?: string; number?: number } = {}) {
  return {
    type: "reference", field: "reference", kind: "issue", claim: `${REPO}#7`, repo, number, url,
    result: { status: "checked", title: TITLE, state: "open", checked_at: COMPOSED_AT, stale: false },
  };
}

function referenceViews(fact: Record<string, unknown>): FleetViews {
  const views = fleetViews(messagesWith([{ id: "reference", component: "DeckRef", kind: "issue", repo: REPO, number: 7 }]));
  views.dispatchers[0].checkedRefs = { reference: fact };
  return views;
}

function mainCiViews(branch: string | undefined): { views: FleetViews; url: string } {
  const commit = "b".repeat(40);
  const url = `https://github.com/${REPO}/commit/${commit}`;
  const views = fleetViews(messagesWith([{ id: "main", component: "DeckRef", kind: "main-ci", repo: REPO }]));
  views.dispatchers[0].checkedRefs = { main: { type: "main_ci", repo: REPO, result: { status: "checked", ...(branch === undefined ? {} : { branch }), commit, url, state: "passing", checked_at: COMPOSED_AT, stale: false } } };
  return { views, url };
}

function browserHost() {
  return {
    available: true, open: vi.fn(async () => undefined), setBounds: vi.fn(async () => undefined),
    setVisible: vi.fn(async () => undefined), back: vi.fn(async () => undefined),
    openExternal: vi.fn(async () => undefined), close: vi.fn(async () => undefined), signOut: vi.fn(async () => undefined),
    onClosed: vi.fn(() => () => undefined),
  } satisfies PrBrowserHost;
}

function settingsStore() {
  let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS };
  return {
    getSettings: vi.fn(async () => ({ settings: structuredClone(document), path: undefined })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => { document = structuredClone(next); return structuredClone(document); }),
  };
}

/** The real shell on Fleet, with a fake in-app browser host. */
function drawShell(views: FleetViews) {
  const runtime = { ...fleetRuntime(views), ...settingsStore() };
  const host = browserHost();
  render(<PrBrowserHostContext.Provider value={host}><DeckShell runtime={runtime} initialView={{ kind: "overview" }} /></PrBrowserHostContext.Provider>);
  fireEvent.click(screen.getByRole("radio", { name: "Fleet" }));
  return { host };
}

function opener(reference: HTMLElement): HTMLElement {
  const target = reference.matches("button, a[href], [role=button], [role=link]") ? reference : within(reference).queryByRole("button") ?? within(reference).queryByRole("link");
  expect(target, "a deck-checked reference offers an accessible opener").not.toBeNull();
  return target!;
}

describe("desktop/fleet-view — what a checked reference opens (issue #2616, PR #2622 review)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/?fixture=1&experimental=1");
    window.localStorage.clear();
    window.sessionStorage.clear();
    setDashboardFilter(clearDashboardFilter());
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
      addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
    })));
  });
  afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

  /// Scenario: click an issue reference checked at its own repository's pull request page. The in-app browser opens that checked page without a stale-reference warning.
  it("desktop/fleet-view/026: an issue reference the deck checked at its own repository's pull request page opens on click", async () => {
    const url = `https://github.com/${REPO}/pull/7`;
    const { host } = drawShell(referenceViews(issueFact(url)));
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    expect(screen.getByTestId("pr-browser")).toBeInTheDocument();
    await waitFor(() => expect(host.open).toHaveBeenCalledWith(url, expect.any(Object)));
    expect(screen.queryByText(/no longer names this page/)).toBeNull();
  });

  /// Scenario: click a checked issue reference whose pull request URL uses another case for the repository name. The in-app browser opens the checked URL.
  it("desktop/fleet-view/026: a GitHub repository name in another case is the same repository", async () => {
    const url = "https://github.com/O/R/pull/7";
    const { host } = drawShell(referenceViews(issueFact(url)));
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    await waitFor(() => expect(host.open).toHaveBeenCalledWith(url, expect.any(Object)));
  });

  /// Scenario: attempt to open an issue reference checked at a mismatched or nested pull request page. The app offers no successful browser navigation.
  it.each([
    ["another number", `https://github.com/${REPO}/pull/8`, {}],
    ["another repository", "https://github.com/someone/else/pull/7", {}],
    ["a repository the check does not name", `https://github.com/${REPO}/pull/7`, { repo: "" }],
    ["a page below the pull request", `https://github.com/${REPO}/pull/7/files`, {}],
  ] as const)("desktop/fleet-view/026: an issue reference checked at a pull request page with %s is refused", async (_case, url, overrides) => {
    const { host } = drawShell(referenceViews(issueFact(url, overrides)));
    const reference = screen.getByTestId("fleet-view-ref-reference");
    const button = reference.matches("button, a[href], [role=button], [role=link]") ? reference : within(reference).queryByRole("button") ?? within(reference).queryByRole("link");
    if (button) await act(async () => { fireEvent.click(button); });
    expect(screen.queryByTestId("pr-browser")).toBeNull();
    expect(host.open).not.toHaveBeenCalled();
  });

  /// Scenario: click the checked CI reference for a repository whose default branch is trunk. The in-app browser names trunk and opens the checked commit page.
  it("desktop/fleet-view/019: the default branch's CI is titled by the branch the deck checked", async () => {
    const { views, url } = mainCiViews("trunk");
    const { host } = drawShell(views);
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-main"))); });
    const frame = screen.getByTestId("pr-browser");
    expect(frame).toHaveAccessibleName(/^CI for trunk for /);
    expect(within(frame).getByText("CI for trunk")).toBeInTheDocument();
    expect(frame).not.toHaveTextContent(/main branch/i);
    await waitFor(() => expect(host.open).toHaveBeenCalledWith(url, expect.any(Object)));
  });

  /// Scenario: click a checked CI reference that has no branch name. The browser title says default branch without guessing main.
  it("desktop/fleet-view/019: with no branch in the check, the title names the default branch without guessing it", async () => {
    const { views } = mainCiViews(undefined);
    drawShell(views);
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-main"))); });
    const frame = screen.getByTestId("pr-browser");
    expect(frame).toHaveAccessibleName(/^Default branch CI for /);
    expect(frame).not.toHaveTextContent(/main branch/i);
  });
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS, type DesktopSettingsDto } from "../lib/bridge";
import { clearDashboardFilter, setDashboardFilter } from "../lib/dashboardFilter";
import { COMPOSED_AT, fleetRuntime, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { BriefShell as DeckShell, briefRuntime } from "../test/briefView";

/*
 * Issue #2616, PR #2622 review — what a Fleet view's checked reference opens
 * in the user's browser:
 *
 * - GitHub answers an issue number that is really a pull request with the
 *   pull request's page, so the deck's check of an issue reference can carry
 *   a `/pull/<n>` address. That address opens, by click, when
 *   its repository and number are the checked reference's own; any other
 *   pull request address on an issue reference stays refused (Qodo, App.tsx).
 * - The default branch's CI opens whichever branch the deck checked, and with
 *   none named.
 * - A page that does not open says why under its dispatcher (issue #3015).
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

function settingsStore() {
  let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS };
  return {
    getSettings: vi.fn(async () => ({ settings: structuredClone(document), path: undefined })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => { document = structuredClone(next); return structuredClone(document); }),
  };
}

/** The real shell on Fleet. */
function drawShell(views: FleetViews, overrides: Partial<ReturnType<typeof fleetRuntime>> = {}) {
  const openGithubPage = vi.fn(async (_url: string): Promise<string | undefined> => undefined);
  const runtime = { ...briefRuntime(views), ...settingsStore(), openGithubPage, ...overrides };
  if (overrides.requestFleetView) runtime.requestBrief = vi.fn(async (pane, _agent, force, deck) => overrides.requestFleetView!(pane, force, deck));
  render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  return { openGithubPage };
}

function opener(reference: HTMLElement): HTMLElement {
  const target = reference.matches("button, a[href], [role=button], [role=link]") ? reference : within(reference).queryByRole("button") ?? within(reference).queryByRole("link");
  expect(target, "a deck-checked reference offers an accessible opener").not.toBeNull();
  return target!;
}

describe("desktop/fleet-view — what a checked reference opens (issue #2616, PR #2622 review)", () => {
  beforeEach(() => {
    window.history.replaceState({}, "", "/?fixture=1");
    window.localStorage.clear();
    window.sessionStorage.clear();
    setDashboardFilter(clearDashboardFilter());
    vi.stubGlobal("matchMedia", vi.fn((query: string) => ({
      matches: false, media: query, onchange: null, addListener: vi.fn(), removeListener: vi.fn(),
      addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn(),
    })));
  });
  afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); window.localStorage.clear(); });

  /// Scenario: click an issue reference checked at its own repository's pull request page. The user's browser opens that checked page without a stale-reference warning.
  it("desktop/fleet-view/026: an issue reference the deck checked at its own repository's pull request page opens on click", async () => {
    const url = `https://github.com/${REPO}/pull/7`;
    const { openGithubPage } = drawShell(referenceViews(issueFact(url)));
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(url));
    expect(screen.queryByText(/no longer names this page/)).toBeNull();
  });

  /// Scenario: click a checked issue reference whose pull request URL uses another case for the repository name. The user's browser opens the checked URL.
  it("desktop/fleet-view/026: a GitHub repository name in another case is the same repository", async () => {
    const url = "https://github.com/O/R/pull/7";
    const { openGithubPage } = drawShell(referenceViews(issueFact(url)));
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    await waitFor(() => expect(openGithubPage).toHaveBeenCalledWith(url));
  });

  /// Scenario: attempt to open an issue reference checked at a mismatched or nested pull request page. The app offers no successful browser navigation.
  it.each([
    ["another number", `https://github.com/${REPO}/pull/8`, {}],
    ["another repository", "https://github.com/someone/else/pull/7", {}],
    ["a repository the check does not name", `https://github.com/${REPO}/pull/7`, { repo: "" }],
    ["a page below the pull request", `https://github.com/${REPO}/pull/7/files`, {}],
  ] as const)("desktop/fleet-view/026: an issue reference checked at a pull request page with %s is refused", async (_case, url, overrides) => {
    const { openGithubPage } = drawShell(referenceViews(issueFact(url, overrides)));
    const reference = screen.getByTestId("fleet-view-ref-reference");
    const button = reference.matches("button, a[href], [role=button], [role=link]") ? reference : within(reference).queryByRole("button") ?? within(reference).queryByRole("link");
    if (button) await act(async () => { fireEvent.click(button); });
    expect(openGithubPage).not.toHaveBeenCalled();
  });

  /// Scenario: click the checked CI reference of a repository whose default branch is trunk, and of one whose check names no branch. Each opens the checked commit page in the user's browser.
  it.each(["trunk", undefined])("desktop/fleet-view/019: the default branch's CI opens for branch %s", async (branch) => {
    const { views, url } = mainCiViews(branch);
    const { openGithubPage } = drawShell(views);
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-main"))); });
    expect(openGithubPage).toHaveBeenCalledExactlyOnceWith(url);
  });

  /// Scenario: click a checked reference while the user's browser does not start. The reason shows under the dispatcher, and goes once a click works.
  it("desktop/fleet-view/026: a page that does not open says why under its dispatcher", async () => {
    const { openGithubPage } = drawShell(referenceViews(issueFact(`https://github.com/${REPO}/issues/7`)));
    openGithubPage.mockResolvedValueOnce("Your browser did not open.");
    const click = () => act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    await click();
    expect(screen.getByText("Your browser did not open.")).toBeVisible();
    await click();
    expect(screen.queryByText("Your browser did not open.")).toBeNull();
  });

  /// Scenario: click a checked reference twice while the browser is slow. The second click fails, then the first one opens. The second's reason stays under the dispatcher.
  it("desktop/fleet-view/026: an earlier click that opens late leaves a later click's reason", async () => {
    const { openGithubPage } = drawShell(referenceViews(issueFact(`https://github.com/${REPO}/issues/7`)));
    const answers: ((why: string | undefined) => void)[] = [];
    openGithubPage.mockImplementation(() => new Promise((resolve) => { answers.push(resolve); }));
    const click = () => act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    await click();
    await click();
    await act(async () => { answers[1]("The second did not open."); });
    await act(async () => { answers[0](undefined); });
    expect(screen.getByText("The second did not open.")).toBeVisible();
  });

  /// Scenario: press Refresh while the deck still waits on the last one, so a warning shows under the dispatcher. Click a checked reference that opens. The Refresh warning stays.
  it("desktop/fleet-view/026: a reference that opens leaves a Refresh warning in place", async () => {
    const requestFleetView = vi.fn(async () => ({ asked: false }));
    const { openGithubPage } = drawShell(referenceViews(issueFact(`https://github.com/${REPO}/issues/7`)), { requestFleetView } as unknown as Partial<ReturnType<typeof fleetRuntime>>);
    const dispatcher = screen.getByTestId(/^fleet-view-dispatcher-/);
    await act(async () => { fireEvent.click(within(dispatcher).getByRole("button", { name: "Refresh" })); });
    expect(screen.getByText(/^The dispatcher was not asked again/)).toBeVisible();
    await act(async () => { fireEvent.click(opener(screen.getByTestId("fleet-view-ref-reference"))); });
    expect(openGithubPage).toHaveBeenCalledOnce();
    expect(screen.getByText(/^The dispatcher was not asked again/)).toBeVisible();
  });
});

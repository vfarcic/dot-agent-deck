import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS, mapDesktopSnapshot, type DesktopAgentDto, type DesktopSettingsDto, type PullRequestInfoDto } from "./lib/bridge";
import { PrBrowserHostContext, type PrBrowserHost } from "./lib/prBrowser";
import { PullRequestBadge } from "./components/PullRequestBadge";
import { pullRequestFromDto, pullRequestLabel } from "./lib/pullRequest";
import type { DeckActionResult, DeckRuntimeState } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

const DECK = "deck-000000000000dec1";
const PR_URL = "https://github.com/vfarcic/dot-agent-deck/pull/12345";

function fakeHost() {
  let closedListener: (() => void) | undefined;
  const host = {
    available: true,
    open: vi.fn(async () => undefined),
    setBounds: vi.fn(async () => undefined),
    setVisible: vi.fn(async () => undefined),
    back: vi.fn(async () => undefined),
    openExternal: vi.fn(async () => undefined),
    close: vi.fn(async () => undefined),
    signOut: vi.fn(async () => undefined),
    onClosed: vi.fn((listener: () => void) => {
      closedListener = listener;
      return () => { closedListener = undefined; };
    }),
  } satisfies PrBrowserHost;
  return { host, closeFromPage: () => closedListener?.() };
}

function settingsStore() {
  let document: DesktopSettingsDto = { ...DEFAULT_DESKTOP_SETTINGS };
  return {
    getSettings: vi.fn(async () => ({ settings: structuredClone(document), path: undefined })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => {
      document = structuredClone(next);
      return structuredClone(document);
    }),
  };
}

function agent(id: string, pullRequest?: PullRequestInfoDto): DesktopAgentDto {
  return { id, displayName: `Coder ${id}`, cwd: "/tmp/project", rows: 32, cols: 120, agentType: "claude_code", status: "working", toolCount: 3, tab: { kind: "dashboard" }, ...(pullRequest ? { pullRequest } : {}) };
}

function runtime(agents: DesktopAgentDto[], overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const snapshot = mapDesktopSnapshot({
    connection: { status: "connected", deckId: DECK, socketPath: "/tmp/deck.sock", deckKind: "local", clientProtocolVersion: 8, serverProtocolVersion: 8, clientBuildVersion: "0.1.0", daemonBuildVersion: "0.1.0" },
    agents,
    protocolVersion: 8,
    source: "daemon",
  });
  const settings = settingsStore();
  return {
    mode: "live",
    snapshot,
    fleet: [snapshot],
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true }) as DeckActionResult),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: settings.getSettings,
    saveSettings: settings.saveSettings,
    ...overrides,
  } as unknown as DeckRuntimeState;
}

const withPr = agent("7", { number: 12345, url: PR_URL, state: "open", review: "review_required" });
const agentView = { kind: "agent" as const, deckId: DECK, agentId: "7", from: "overview" as const };

/** The pull request badge on Coder `id`'s row of the agent dashboard. */
const overviewBadge = (id: string) => within(screen.getByRole("row", { name: `Open Coder ${id} agent`, hidden: true })).getByTestId("overview-pr-badge");

function renderShell(host: PrBrowserHost, agents: DesktopAgentDto[] = [withPr]) {
  const result = render(
    <PrBrowserHostContext.Provider value={host}>
      <DeckShell runtime={runtime(agents)} initialView={agentView} />
    </PrBrowserHostContext.Provider>,
  );
  return {
    ...result,
    rerenderWith: (next: DesktopAgentDto[]) => result.rerender(
      <PrBrowserHostContext.Provider value={host}>
        <DeckShell runtime={runtime(next)} initialView={agentView} />
      </PrBrowserHostContext.Provider>,
    ),
  };
}

describe("PRD #1401 — the pull request badge", () => {
  /**
   * Scenario: an agent the daemon found an open pull request for, still
   * waiting on a review. Its screen shows `#12345` with the state and review
   * icons, named in words for a screen reader and a tooltip.
   */
  it("shows the number, the state and the review on the agent's screen", () => {
    const { host } = fakeHost();
    renderShell(host);
    const badge = screen.getByTestId("pr-badge-7");

    expect(badge).toHaveTextContent("#12345");
    expect(badge).toHaveAttribute("data-pr-state", "open");
    expect(badge).toHaveAttribute("data-pr-review", "review_required");
    expect(badge).toHaveAccessibleName("Pull request #12345: open, review required");
    expect(badge.getAttribute("title")).toContain("Pull request #12345: open, review required");
    expect(badge.querySelectorAll("svg")).toHaveLength(2);
  });

  /** Scenario: an agent with no pull request shows nothing new. */
  it("shows nothing for an agent with no pull request", () => {
    const { host } = fakeHost();
    renderShell(host, [agent("7")]);
    expect(screen.queryByTestId("pr-badge-7")).not.toBeInTheDocument();
    expect(screen.queryByText(/Pull request #/)).not.toBeInTheDocument();
  });

  /** Scenario: a pull request whose state is unknown uses a different glyph from an open request, with its unknown meaning named for readers. */
  it("distinguishes an unknown PR state from the open PR icon", () => {
    render(<>
      <PullRequestBadge pullRequest={{ number: 9, state: "open" }} testId="open-badge" />
      <PullRequestBadge pullRequest={{ number: 9, state: "unknown" }} testId="unknown-badge" />
    </>);
    const unknown = screen.getByTestId("unknown-badge");
    expect(unknown).toHaveAccessibleName("Pull request #9: state unknown");
    const glyph = (badge: HTMLElement) => badge.querySelector("svg")!.innerHTML;
    expect(glyph(unknown), "Unknown must not show the open pull request glyph").not.toBe(glyph(screen.getByTestId("open-badge")));
  });

  it.each([
    ["open", undefined, "Pull request #9: open"],
    ["draft", "review_required", "Pull request #9: draft, review required"],
    ["merged", "approved", "Pull request #9: merged, approved"],
    ["closed", "changes_requested", "Pull request #9: closed, changes requested"],
    ["unknown", "unknown", "Pull request #9: state unknown, review status unknown"],
  ] as const)("names a %s pull request with review %s", (state, review, label) => {
    const pullRequest = pullRequestFromDto({ number: 9, url: "https://github.com/o/r/pull/9", state, ...(review ? { review } : {}) })!;
    render(<PullRequestBadge pullRequest={pullRequest} testId="badge" />);
    const badge = screen.getByTestId("badge");

    expect(badge).toHaveAccessibleName(label);
    expect(badge).toHaveAttribute("data-pr-state", state);
    expect(badge.className).toContain(`pr-state-${state}`);
    // One icon for the state, and one for the review only when there is one.
    expect(badge.querySelectorAll("svg")).toHaveLength(review ? 2 : 1);
    // Without an opener it is a label, not a control.
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  /**
   * Scenario: a pull request with CI checks shows GitHub's mark for their
   * result between the number and the review — a bare check, cross or dot —
   * while the review sits in a filled circle, and the tooltip says the counts
   * in words (issue #1781).
   */
  it.each([
    ["passing", { passing: 24 }, "CI: 24 passing"],
    ["failing", { failing: 1, passing: 24 }, "CI: 1 failing, 24 passing"],
    ["pending", { pending: 2, passing: 3, skipped: 1 }, "CI: 2 pending, 3 passing, 1 skipped"],
    ["unknown", { passing: 1 }, "CI: status unknown"],
  ] as const)("shows %s CI beside the review", (state, counts, words) => {
    const pullRequest = pullRequestFromDto({ number: 9, url: "https://github.com/o/r/pull/9", state: "open", review: "approved", checks: { state, ...counts } })!;
    render(<PullRequestBadge pullRequest={pullRequest} testId="badge" />);
    const badge = screen.getByTestId("badge");

    expect(badge).toHaveAccessibleName(`Pull request #9: open, approved; ${words}`);
    expect(badge.getAttribute("title")).toBe(`Pull request #9: open, approved; ${words}`);
    expect(badge).toHaveAttribute("data-pr-checks", state);
    expect(badge.className).toContain(`pr-checks-${state}`);
    // State, CI, review — in that order, on the badge's one line.
    const icons = [...badge.querySelectorAll("svg")];
    expect(icons).toHaveLength(3);
    const checks = badge.querySelector(".pr-badge-checks")!;
    const review = badge.querySelector(".pr-badge-review")!;
    expect(checks.compareDocumentPosition(review) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(badge.querySelector(".pr-badge-number")!.compareDocumentPosition(checks) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // An approval and passing CI are both a check on GitHub; only the review is filled.
    expect(checks.tagName.toLowerCase()).toBe("svg");
    expect(review.tagName.toLowerCase()).toBe("span");
    expect(review.querySelector("svg")).not.toBeNull();
  });

  /** Scenario: the CI mark uses a different glyph for each result, so the result never rests on colour alone. */
  it("draws a distinct CI glyph for each result", () => {
    const glyphs = (["passing", "failing", "pending", "unknown"] as const).map((state) => {
      const { unmount } = render(<PullRequestBadge pullRequest={{ number: 9, state: "open", checks: { state, passing: 1, failing: 0, pending: 0, skipped: 0 } }} testId="badge" />);
      const glyph = screen.getByTestId("badge").querySelector(".pr-badge-checks")!.innerHTML;
      unmount();
      return glyph;
    });
    expect(new Set(glyphs).size).toBe(4);
  });

  /** Scenario: a pull request without checks, as an older daemon sends it, shows no CI mark and no CI words. */
  it("shows no CI mark for a pull request without checks", () => {
    render(<PullRequestBadge pullRequest={pullRequestFromDto({ number: 9, url: PR_URL, state: "open", review: "review_required" })!} testId="badge" />);
    const badge = screen.getByTestId("badge");
    expect(badge.querySelector(".pr-badge-checks")).toBeNull();
    expect(badge).not.toHaveAttribute("data-pr-checks");
    expect(badge.getAttribute("aria-label")).not.toContain("CI");
  });

  /** A CI result or count from a newer or broken daemon is read safely rather than shown as sent. */
  it("reads a CI result it does not know as unknown and a bad count as none", () => {
    const pr = pullRequestFromDto({ number: 3, url: PR_URL, state: "open", checks: { state: "awaiting" as never, passing: -1, failing: 2.5, pending: "3" as never } })!;
    expect(pr.checks).toEqual({ state: "unknown", passing: 0, failing: 0, pending: 0, skipped: 0 });
    expect(pullRequestFromDto({ number: 3, url: PR_URL, state: "open", checks: null as never })!.checks).toBeUndefined();
  });

  /** A value from a newer daemon reads as unknown rather than failing the record. */
  it("reads a state or review it does not know as unknown, and refuses a URL off github.com", () => {
    const odd = pullRequestFromDto({ number: 3, url: "https://github.com.evil.example/o/r/pull/3", state: "queued" as never, review: "dismissed" as never })!;
    expect(odd).toEqual({ number: 3, state: "unknown", review: "unknown" });
    expect(pullRequestLabel(odd)).toBe("Pull request #3: state unknown, review status unknown");
    expect(pullRequestFromDto({ number: 0, url: PR_URL, state: "open" })).toBeUndefined();
    expect(pullRequestFromDto({ number: 1.5, url: PR_URL, state: "open" })).toBeUndefined();
    expect(pullRequestFromDto(undefined)).toBeUndefined();
    for (const bad of ["javascript:alert(1)", "http://github.com/o/r/pull/1", "https://github.com/o/r/issues/1", "https://user@github.com/o/r/pull/1", "https://github.com:8443/o/r/pull/1"]) {
      expect(pullRequestFromDto({ number: 1, url: bad, state: "open" })?.url, bad).toBeUndefined();
    }
  });

  /** Scenario: a badge whose address is not a github.com pull request opens nothing. */
  it("is not a control when its address is not one the app can open", () => {
    const { host } = fakeHost();
    renderShell(host, [agent("7", { number: 5, url: "https://example.com/o/r/pull/5", state: "open" })]);
    const badge = screen.getByTestId("pr-badge-7");
    expect(badge.tagName).toBe("SPAN");
    fireEvent.click(badge);
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(host.open).not.toHaveBeenCalled();
  });
});

describe("PRD #1401 — the in-app pull request browser", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  /**
   * Scenario: on the agent's screen, click the badge. GitHub's page opens in
   * the app over the agent's screen, with the app's toolbar around it, and the
   * agent's pane is still there underneath.
   */
  it("opens over the agent's screen from the badge", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));

    const browser = screen.getByTestId("pr-browser");
    expect(browser).toHaveAccessibleName("Pull request #12345 for Coder 7");
    expect(host.open).toHaveBeenCalledTimes(1);
    expect(host.open).toHaveBeenCalledWith(PR_URL, expect.objectContaining({ x: expect.any(Number), y: expect.any(Number), width: expect.any(Number), height: expect.any(Number), viewportWidth: expect.any(Number), viewportHeight: expect.any(Number) }));
    for (const name of ["Back", "Open in browser", "Close pull request"]) {
      expect(within(browser).getByRole("button", { name })).toBeVisible();
    }
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
    // MutationObserver in the still-mounted pane must have had a chance to
    // notice the new sibling. fireEvent itself does not respect inert.
    await act(async () => { await Promise.resolve(); });
    expect.soft(browser.closest("[inert]") !== null, "The frontmost PR browser must accept pointer and keyboard input").toBe(false);
    for (const name of ["Back", "Open in browser", "Close pull request"]) {
      expect.soft(within(browser).getByRole("button", { name }).closest("[inert]") !== null, `${name} must be reachable`).toBe(false);
    }
    expect(screen.getByTestId("agent-pane-overlay").closest("[inert]")).not.toBeNull();
  });

  /** Scenario: the toolbar's Back steps the page back and leaves it open. */
  it("steps the page back from the toolbar", () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    fireEvent.click(screen.getByRole("button", { name: "Back" }));

    expect(host.back).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("pr-browser")).toBeInTheDocument();
  });

  /** Scenario: Open in browser hands the page to the system browser and closes it in the app. */
  it("hands the page to the system browser and closes", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Open in browser" })); });

    expect(host.openExternal).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /** Scenario: the system browser refuses to open the page; the app keeps the PR and explains the failure so the user can retry. */
  it("keeps the PR open and shows a failed system-browser handoff", async () => {
    const { host } = fakeHost();
    host.openExternal.mockRejectedValueOnce(new Error("System browser launch failed"));
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Open in browser" })); });

    expect.soft(screen.queryByTestId("pr-browser"), "A failed handoff must preserve the page").toBeInTheDocument();
    expect.soft(screen.queryByRole("alert"), "The launch error must be visible").toHaveTextContent("System browser launch failed");
    expect(host.close).not.toHaveBeenCalled();
  });

  /** Scenario: Back cannot navigate the native PR page; the toolbar leaves it open and shows the navigation error. */
  it("surfaces a rejected Back command", async () => {
    const { host } = fakeHost();
    host.back.mockRejectedValueOnce(new Error("PR page cannot go back"));
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Back" })); });
    expect(host.back).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("pr-browser")).toBeInTheDocument();
    expect(screen.queryByRole("alert"), "Back errors must be visible").toHaveTextContent("PR page cannot go back");
  });

  /**
   * Scenario: Close returns to exactly the agent's screen, with focus back on
   * the badge the browser was opened from, and the page is closed.
   */
  it("closes back to the agent's screen and the control that opened it", async () => {
    const { host } = fakeHost();
    renderShell(host);
    const badge = screen.getByTestId("pr-badge-7");
    badge.focus();
    fireEvent.click(badge);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });

    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(host.close).toHaveBeenCalled();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByTestId("pr-badge-7"));
  });

  /**
   * Scenario: Escape in the app closes the browser and ONLY the browser — the
   * agent's pane underneath stays — and a second Escape then closes the pane.
   */
  it("closes on Escape before anything under it", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));

    await act(async () => { fireEvent.keyDown(window, { key: "Escape" }); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
  });

  /** Scenario: Escape inside the page closed it; the app forgets it and keeps the agent's pane. */
  it("forgets a page that closed itself", () => {
    const { host, closeFromPage } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    act(() => closeFromPage());

    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /** Scenario: the agent ends while its pull request is open; the browser closes with it. */
  it("closes when the agent is gone from a daemon that is answering", async () => {
    const { host } = fakeHost();
    const shell = renderShell(host, [withPr, agent("8")]);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    expect(screen.getByTestId("pr-browser")).toBeInTheDocument();

    await act(async () => { shell.rerenderWith([agent("8")]); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(host.close).toHaveBeenCalled();
  });

  /** Scenario: leaving the agent's screen (its own Back to dashboard) closes the browser too. */
  it("closes when the screen it was opened over is left", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Back to dashboard" })); });

    expect(screen.queryByTestId("agent-pane-overlay")).not.toBeInTheDocument();
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
  });

  /**
   * Scenario: a dialog of the app's opens over the browser. The page — drawn
   * by a native webview above the whole document — is hidden while it is up,
   * and Escape is left to that dialog.
   */
  it("hides the page while one of the app's dialogs is over it", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    expect(host.setVisible).toHaveBeenLastCalledWith(true);

    const dialog = document.createElement("div");
    dialog.setAttribute("aria-modal", "true");
    await act(async () => { document.body.appendChild(dialog); });
    expect(host.setVisible).toHaveBeenLastCalledWith(false);
    expect(screen.getByTestId("pr-browser")).toHaveAttribute("data-covered", "true");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.getByTestId("pr-browser")).toBeInTheDocument();

    await act(async () => { dialog.remove(); });
    expect(host.setVisible).toHaveBeenLastCalledWith(true);
  });
});

describe("PRD #1401 — the pull request browser when the host refuses", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  const OTHER_URL = "https://github.com/vfarcic/dot-agent-deck/pull/23456";
  const otherPr = agent("8", { number: 23456, url: OTHER_URL, state: "open" });

  /** Two agents with pull requests on the agent dashboard, so a second row's badge can switch the open page. */
  function renderDashboard(host: PrBrowserHost) {
    return render(
      <PrBrowserHostContext.Provider value={host}>
        <DeckShell runtime={runtime([withPr, otherPr])} initialView={{ kind: "overview" }} />
      </PrBrowserHostContext.Provider>,
    );
  }

  /**
   * Scenario: the platform refuses to close the page. The frame and its
   * toolbar stay, saying why, so Close can try again; once a close succeeds
   * the frame goes.
   */
  it("keeps the page and its Close when the host refuses to close it", async () => {
    const { host } = fakeHost();
    host.close.mockRejectedValueOnce(new Error("The pull request page did not close: refused"));
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });

    expect.soft(screen.queryByTestId("pr-browser"), "A refused close must leave the frame, or nothing can close the page").toBeInTheDocument();
    expect.soft(screen.queryByRole("button", { name: "Close pull request" })).toBeInTheDocument();
    expect(screen.queryAllByText(/did not close: refused/).length, "The refusal must be visible").toBeGreaterThan(0);

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /** Scenario: Escape meets a refused close; the frame stays with the reason, and the next Escape closes it. */
  it("retries a refused close on the next Escape", async () => {
    const { host } = fakeHost();
    host.close.mockRejectedValueOnce(new Error("The pull request page did not close: refused"));
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { fireEvent.keyDown(window, { key: "Escape" }); });

    expect.soft(screen.queryByTestId("pr-browser")).toBeInTheDocument();
    expect(screen.queryAllByText(/did not close: refused/).length).toBeGreaterThan(0);

    await act(async () => { fireEvent.keyDown(window, { key: "Escape" }); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
  });

  /**
   * Scenario: the agent ends while its pull request is open, and the page will
   * not close (its pane closing too tries again, and is refused again); the
   * frame stays with the reason, and Close retries once the platform lets it.
   */
  it("keeps the frame when the page will not close after its agent ended", async () => {
    const { host } = fakeHost();
    host.close.mockRejectedValue(new Error("The pull request page did not close: refused"));
    const shell = renderShell(host, [withPr, agent("8")]);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { shell.rerenderWith([agent("8")]); });

    expect(host.close).toHaveBeenCalled();
    expect.soft(screen.queryByTestId("pr-browser"), "A page that did not close must keep its frame").toBeInTheDocument();
    expect(screen.queryAllByText(/did not close: refused/).length).toBeGreaterThan(0);

    host.close.mockResolvedValue(undefined);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
  });

  /**
   * Scenario: with Coder 7's pull request open, open Coder 8's, and the host
   * cannot switch the page. The toolbar still names the pull request on screen
   * (#12345 for Coder 7), and says why the switch did not happen.
   */
  it("keeps the shown pull request when a switch to another fails", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    host.open.mockRejectedValueOnce(new Error("The pull request browser could not open: navigate failed"));
    await act(async () => { fireEvent.click(overviewBadge("8")); });

    expect(host.open).toHaveBeenLastCalledWith(OTHER_URL, expect.any(Object));
    const browser = screen.getByTestId("pr-browser");
    expect.soft(browser, "The toolbar must name the pull request the page still shows").toHaveAccessibleName("Pull request #12345 for Coder 7");
    expect(screen.queryAllByText(/navigate failed/).length, "The failed switch must be visible").toBeGreaterThan(0);
  });

  /**
   * Scenario: Close is pressed while a switch to Coder 8's pull request is
   * still under way. The frame goes once the page has closed, and the switch
   * settling afterwards does not bring it back.
   */
  it("stays closed when a switch settles after Close", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    let finishSwitch: () => void = () => undefined;
    host.open.mockImplementationOnce(() => new Promise<undefined>((resolve) => { finishSwitch = () => resolve(undefined); }));
    fireEvent.click(overviewBadge("8"));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();

    await act(async () => { finishSwitch(); });
    expect(screen.queryByTestId("pr-browser"), "A late switch must not reopen a closed frame").not.toBeInTheDocument();
  });

  /** Scenario: a first open the host refuses is said in the frame; a switch that then succeeds shows its page, not the old failure. */
  it("clears a failed first open once a switch succeeds", async () => {
    const { host } = fakeHost();
    host.open.mockRejectedValueOnce(new Error("The pull request browser could not open: no window"));
    renderDashboard(host);
    await act(async () => { fireEvent.click(overviewBadge("7")); });
    expect(screen.getByTestId("pr-browser-frame")).toHaveTextContent("no window");

    await act(async () => { fireEvent.click(overviewBadge("8")); });
    expect(screen.getByTestId("pr-browser")).toHaveAccessibleName("Pull request #23456 for Coder 8");
    expect(screen.getByTestId("pr-browser-frame")).not.toHaveTextContent("no window");
  });

  /** Scenario: the page cannot be moved with its frame; the reason is shown under the toolbar. */
  it("says when the page cannot follow its frame", async () => {
    const { host } = fakeHost();
    host.setBounds.mockRejectedValue(new Error("The pull request page could not move"));
    renderShell(host);
    await act(async () => { fireEvent.click(screen.getByTestId("pr-badge-7")); });
    expect(screen.queryAllByText(/could not move/).length, "A page left behind its frame must say so").toBeGreaterThan(0);
  });

  /** Scenario: one of the app's dialogs comes up and the page cannot be hidden under it; the reason is shown, and goes once hiding works. */
  it("says when the page cannot be hidden under a dialog", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    host.setVisible.mockRejectedValueOnce(new Error("The pull request page could not be hidden"));
    const dialog = document.createElement("div");
    dialog.setAttribute("aria-modal", "true");
    try {
      await act(async () => { document.body.appendChild(dialog); });
      expect(screen.queryAllByText(/could not be hidden/).length, "A page left over a dialog must say so").toBeGreaterThan(0);
    } finally {
      // Outside the rendered tree, so `cleanup` would leave it covering the next test's browser.
      await act(async () => { dialog.remove(); });
    }
    expect(screen.queryAllByText(/could not be hidden/)).toHaveLength(0);
  });

  /** Scenario: the same switch succeeds; the toolbar names Coder 8's pull request once the page shows it. */
  it("names the new pull request once a switch succeeds", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    await act(async () => { fireEvent.click(overviewBadge("8")); });

    expect(host.open).toHaveBeenCalledTimes(2);
    expect(host.open).toHaveBeenLastCalledWith(OTHER_URL, expect.any(Object));
    expect(screen.getByTestId("pr-browser")).toHaveAccessibleName("Pull request #23456 for Coder 8");
  });
});

/**
 * PR #1680 review (Qodo) — a failure belongs to the frame on screen and to the
 * call that failed, not to the toolbar's session object at the time it was
 * asked: an earlier switch that lands first replaces that object.
 */
describe("PRD #1401 — a failure after a queued switch has landed", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  const OTHER_URL = "https://github.com/vfarcic/dot-agent-deck/pull/23456";
  const otherPr = agent("8", { number: 23456, url: OTHER_URL, state: "open" });

  function deferred() {
    let resolve: () => void = () => undefined;
    let reject: (error: Error) => void = () => undefined;
    const promise = new Promise<undefined>((done, fail) => { resolve = () => done(undefined); reject = fail; });
    return { promise, resolve, reject };
  }

  function renderDashboard(host: PrBrowserHost) {
    render(
      <PrBrowserHostContext.Provider value={host}>
        <DeckShell runtime={runtime([withPr, otherPr])} initialView={{ kind: "overview" }} />
      </PrBrowserHostContext.Provider>,
    );
  }

  /**
   * Scenario: with Coder 7's pull request open, ask for Coder 8's and, before
   * the page is there, for Coder 7's again. The switch to Coder 8's lands and
   * the switch back fails: the toolbar names Coder 8's, the page on screen,
   * and says why the switch back did not happen.
   */
  it("shows a later switch's failure once an earlier one has landed", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    const toOther = deferred();
    const back = deferred();
    host.open.mockImplementationOnce(() => toOther.promise).mockImplementationOnce(() => back.promise);
    await act(async () => { fireEvent.click(overviewBadge("8")); });
    await act(async () => { fireEvent.click(overviewBadge("7")); });
    expect(host.open).toHaveBeenCalledTimes(3);

    await act(async () => { toOther.resolve(); });
    await act(async () => { back.reject(new Error("The pull request browser could not open: navigate back failed")); });

    expect.soft(screen.getByTestId("pr-browser")).toHaveAccessibleName("Pull request #23456 for Coder 8");
    expect(screen.queryAllByText(/navigate back failed/).length, "The failed switch back must be visible on the page on screen").toBeGreaterThan(0);
  });

  /**
   * Scenario: with Coder 7's pull request open, ask for Coder 8's and press
   * Close before the page is there. The switch lands and the close is refused:
   * the frame stays on Coder 8's page and says why it did not close.
   */
  it("shows a close's failure once an earlier switch has landed", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    const toOther = deferred();
    const closing = deferred();
    host.open.mockImplementationOnce(() => toOther.promise);
    host.close.mockImplementationOnce(() => closing.promise);
    await act(async () => { fireEvent.click(overviewBadge("8")); });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });

    await act(async () => { toOther.resolve(); });
    await act(async () => { closing.reject(new Error("The pull request page did not close: refused")); });

    expect.soft(screen.getByTestId("pr-browser")).toHaveAccessibleName("Pull request #23456 for Coder 8");
    expect(screen.queryAllByText(/did not close: refused/).length, "The refused close must be visible on the page on screen").toBeGreaterThan(0);
  });

  /**
   * Scenario: a failure that arrives for a frame that has since closed and
   * been opened again is not said on the new one.
   */
  it("does not say an old frame's failure on a new one", async () => {
    const { host } = fakeHost();
    renderDashboard(host);
    fireEvent.click(overviewBadge("7"));
    await act(async () => { await Promise.resolve(); });
    const stale = deferred();
    host.back.mockImplementationOnce(() => stale.promise);
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Close pull request" })); });
    expect(screen.queryByTestId("pr-browser")).not.toBeInTheDocument();
    fireEvent.click(overviewBadge("8"));
    await act(async () => { await Promise.resolve(); });

    await act(async () => { stale.reject(new Error("The old page could not go back")); });
    expect(screen.getByTestId("pr-browser")).toHaveAccessibleName("Pull request #23456 for Coder 8");
    expect(screen.queryAllByText(/could not go back/)).toHaveLength(0);
  });
});

/**
 * PR #1680 review (Qodo, finding 13) — what the page last failed to do is the
 * failure of the LAST thing asked of it. A newer action clears the problem, and
 * an older one that fails afterwards does not bring it back.
 */
describe("PRD #1401 — an older failure after a newer action", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  function deferred() {
    let reject: (error: Error) => void = () => undefined;
    const promise = new Promise<undefined>((_done, fail) => { reject = fail; });
    return { promise, reject };
  }

  /**
   * Scenario: press Back on the pull request page, and press it again before
   * the first answers. The second Back works; the first then fails. Nothing is
   * said under the toolbar, because the page did what was last asked of it.
   */
  it("does not say an older Back's failure after a newer Back worked", async () => {
    const { host } = fakeHost();
    renderShell(host);
    fireEvent.click(screen.getByTestId("pr-badge-7"));
    await act(async () => { await Promise.resolve(); });
    const older = deferred();
    host.back.mockImplementationOnce(() => older.promise);
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Back" })); });
    expect(host.back).toHaveBeenCalledTimes(2);

    await act(async () => { older.reject(new Error("The older Back could not go back")); });
    expect(within(screen.getByTestId("pr-browser")).queryByRole("alert"), "an older failure must not outlive a newer action").toBeNull();
  });

});

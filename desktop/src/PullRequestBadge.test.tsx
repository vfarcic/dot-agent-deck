import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS, mapDesktopSnapshot, type DesktopAgentDto, type DesktopSettingsDto, type PullRequestInfoDto } from "./lib/bridge";
import { PullRequestBadge } from "./components/PullRequestBadge";
import { pullRequestFromDto, pullRequestLabel } from "./lib/pullRequest";
import type { DeckActionResult, DeckRuntimeState } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

const DECK = "deck-000000000000dec1";
const PR_URL = "https://github.com/vfarcic/dot-agent-deck/pull/12345";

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

function renderShell(agents: DesktopAgentDto[] = [withPr], openGithubPage: DeckRuntimeState["openGithubPage"] = vi.fn(async () => undefined)) {
  render(<DeckShell runtime={runtime(agents, { openGithubPage })} initialView={agentView} />);
  return { openGithubPage };
}

describe("PRD #1401 — the pull request badge", () => {
  /**
   * Scenario: an agent the daemon found an open pull request for, still
   * waiting on a review. Its screen shows `#12345` with the state and review
   * icons, named in words for a screen reader and a tooltip.
   */
  it("shows the number, the state and the review on the agent's screen", () => {
    renderShell();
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
    renderShell([agent("7")]);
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
    const { openGithubPage } = renderShell([agent("7", { number: 5, url: "https://example.com/o/r/pull/5", state: "open" })]);
    const badge = screen.getByTestId("pr-badge-7");
    expect(badge.tagName).toBe("SPAN");
    fireEvent.click(badge);
    expect(openGithubPage).not.toHaveBeenCalled();
  });
});

describe("issue #3015 — a pull request opens in the user's browser", () => {
  /** Scenario: click the badge on the agent's screen, then the one on its dashboard row. Each opens the pull request in the user's browser once, and the agent's pane stays as it was with nothing drawn over it. */
  it("opens from the agent's screen and from the dashboard row", async () => {
    const { openGithubPage } = renderShell();
    const badge = screen.getByTestId("pr-badge-7");
    expect(badge).toHaveAttribute("title", expect.stringContaining("open it in your browser"));
    await act(async () => { fireEvent.click(badge); });
    expect(openGithubPage).toHaveBeenCalledExactlyOnceWith(PR_URL);

    await act(async () => { fireEvent.click(overviewBadge("7")); });
    expect(openGithubPage).toHaveBeenCalledTimes(2);
    expect(openGithubPage).toHaveBeenLastCalledWith(PR_URL);
    expect(screen.getByTestId("agent-pane-overlay").closest("[inert]")).toBeNull();
    expect(screen.queryByTestId("link-toast")).toBeNull();
  });

  /** Scenario: the browser does not start, and then the app cannot be asked at all. The app says why each time; a click that works afterwards clears the message, and so does its X. */
  it("says why nothing opened, until it works or is dismissed", async () => {
    const open = vi.fn(async (): Promise<string | undefined> => "Your browser did not open.");
    renderShell([withPr], open);
    const click = () => act(async () => { fireEvent.click(screen.getByTestId("pr-badge-7")); });
    await click();
    expect(screen.getByTestId("link-toast")).toHaveTextContent("Your browser did not open.");
    open.mockResolvedValueOnce(undefined);
    await click();
    expect(screen.queryByTestId("link-toast")).toBeNull();
    open.mockRejectedValueOnce(new Error("no bridge"));
    await click();
    expect(screen.getByTestId("link-toast")).toHaveTextContent("Not opened: no bridge");
    fireEvent.click(screen.getByRole("button", { name: "Dismiss link message" }));
    expect(screen.queryByTestId("link-toast")).toBeNull();
  });

  /** Scenario: click the badge twice. The second click fails at once, then the first one's browser opens: the failure stays. Click twice again, and this time the first click fails last: its failure shows, although the later click worked. */
  it("keeps a failure when answers arrive out of click order", async () => {
    const answers: ((why: string | undefined) => void)[] = [];
    renderShell([withPr], vi.fn(() => new Promise<string | undefined>((resolve) => { answers.push(resolve); })));
    const click = () => act(async () => { fireEvent.click(screen.getByTestId("pr-badge-7")); });
    const answer = (index: number, why?: string) => act(async () => { answers[index](why); });
    await click();
    await click();
    await answer(1, "The second did not open.");
    await answer(0);
    expect(screen.getByTestId("link-toast")).toHaveTextContent("The second did not open.");
    await click();
    expect(screen.queryByTestId("link-toast"), "a click clears the last answer").toBeNull();
    await click();
    await answer(3);
    await answer(2, "The third did not open.");
    expect(screen.getByTestId("link-toast")).toHaveTextContent("The third did not open.");
  });
});

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { OVERLAY_LAYER, useInertBackground } from "./hooks/useInertBackground";
import {
  APPROVE,
  APPROVE_AND_START,
  ASKED_BY_LABEL,
  DENY,
  REQUEST_INTRO,
  REQUEST_KEYS_ARM_MS,
  requestAnsweredElsewhereNotice,
  requestDeniedNotice,
  TRUST_TITLE,
  type ProjectTrust,
  type ProjectTrustView,
  type ProjectTrustTarget,
} from "./lib/projectTrust";
import { pendingTrustRequests, TRUST_REQUEST_RETRY_MS, type TrustRequestRuntime } from "./lib/trustRequests";
import { ProjectTrustDialog } from "./components/ProjectTrustDialog";
import { TrustRequestGate } from "./components/TrustRequestGate";
import { clickArmed } from "./test/clickArmed";
import type { DeckFleet, DeckRuntimeState, DeckSnapshot, TrustRequest } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";
import { APPROVE_ONLY, deckChanged, denied, fixtureRepositoryStartApi, LOOK_AGAIN, settled } from "./lib/repositoryStart";

/**
 * Issue #2330 — a deck refused to start an orchestration that is not approved
 * as its config now reads, and lists a request; the app shows the review for
 * it, names the deck that asked, and Approve or Deny answers that deck.
 */

const LOCAL = "deck-local";
const REMOTE = "deck-remote";

function request(id: number, overrides: Partial<TrustRequest> = {}): TrustRequest {
  return { id, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch", ...overrides };
}

/** A connected deck listing `requests`: the local deck, or a remote one at `deploy@build-box`. */
function deck(deckId: string, requests: TrustRequest[], incarnation = "process-a"): DeckSnapshot {
  const snapshot = createFixtureSnapshot("connected");
  const remote = deckId === REMOTE;
  return {
    ...snapshot,
    connection: {
      ...snapshot.connection,
      status: "connected",
      deckId,
      socketPath: remote ? "deploy@build-box" : "/tmp/attach.sock",
      deckKind: remote ? "remote" : "local",
      incarnation,
      ...(requests.length ? { trustRequests: requests } : {}),
    },
  };
}

/** The deck's answer for an orchestration: not approved before, with one role. */
function review(target: ProjectTrustTarget, state: "never_approved" | "approved" = "never_approved"): ProjectTrust {
  return { kind: "review", project: target.path, orchestration: target.orchestration, state, roles: [{ name: "coder", command: "claude", start: true, clear: false }], removedRoles: [], digest: "ab12" };
}

function runtimeOf(overrides: Partial<TrustRequestRuntime> = {}) {
  return {
    projectTrustState: vi.fn(async (target: ProjectTrustTarget) => review(target)),
    approveProjectTrust: vi.fn(async (target: ProjectTrustTarget) => review(target, "approved")),
    denyTrustRequest: vi.fn(async () => undefined),
    ...overrides,
  };
}

/** An overlay already open when the request arrives, standing in for any dialog the user is in. */
function Other() {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.dialog);
  return <div ref={ref} data-testid="other">other</div>;
}

function Gate({ runtime, fleet, other = false, ready = true, onNotice }: { runtime: TrustRequestRuntime; fleet: DeckFleet; other?: boolean; ready?: boolean; onNotice: (notice: { message: string } | undefined) => void }) {
  return <>
    {other && <Other />}
    <TrustRequestGate runtime={runtime} fleet={fleet} ready={ready} onNotice={onNotice} />
  </>;
}

/** Wait until the dialog answers keys (`REQUEST_KEYS_ARM_MS` after it is drawn). */
async function keysReady(dialog: HTMLElement): Promise<void> {
  await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: REQUEST_KEYS_ARM_MS * 5 });
}

describe("an in-deck approval request", () => {
  /** Scenario: the remote deck, which is not the selected one, lists a request while nothing is open. Its review opens naming that deck and what asked, with the TUI's sentence, and its buttons are Deny and Approve. */
  it("opens the review when nothing is open, naming the deck that asked", async () => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, []), deck(REMOTE, [request(3, { askedBy: "schedule nightly", configDir: "/srv/demo-wt" })])]} onNotice={vi.fn()} />);
    const dialog = await screen.findByRole("alertdialog", { name: TRUST_TITLE });
    expect(runtime.projectTrustState).toHaveBeenCalledExactlyOnceWith({ deckId: REMOTE, path: "/srv/demo-wt", orchestration: "team" });
    expect(within(dialog).getByTestId("project-trust-deck")).toHaveTextContent("deploy@build-box");
    expect(within(dialog).getByTestId("project-trust-asked-by")).toHaveTextContent("schedule nightly");
    expect(dialog).toHaveTextContent(`${ASKED_BY_LABEL}:`);
    expect(within(dialog).getByTestId("project-trust-request-intro")).toHaveTextContent(REQUEST_INTRO);
    expect(within(dialog).getByRole("button", { name: DENY })).toBeVisible();
    expect(within(dialog).getByRole("button", { name: APPROVE })).toBeVisible();
    expect(within(dialog).queryByRole("button", { name: APPROVE_AND_START })).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  /** Scenario: a request arrives while another dialog is open. No review opens over it, and a marker says "1 approval waiting"; once that dialog closes, the review opens by itself and the marker goes. */
  it("waits while another overlay is open, saying so", async () => {
    const runtime = runtimeOf();
    const fleet = [deck(LOCAL, [request(1)])];
    const { rerender } = render(<Gate runtime={runtime} fleet={fleet} other onNotice={vi.fn()} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(runtime.projectTrustState).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /^1 approval waiting/ })).toBeVisible();
    rerender(<Gate runtime={runtime} fleet={fleet} onNotice={vi.fn()} />);
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
    expect(screen.queryByTestId("trust-waiting-marker")).toBeNull();
  });

  /** Scenario: two decks each ask for an approval while a dialog is open. The marker says "2 approvals waiting"; clicking it opens the first review over the dialog, and once that is answered the marker says "1 approval waiting" for the other. */
  it("counts the waiting requests, and opens them over the dialog one at a time", async () => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)]), deck(REMOTE, [request(2, { orchestration: "other", digest: "cd34" })])]} other onNotice={vi.fn()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^2 approvals waiting/ }));
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(screen.getByTestId("other")).toBeInTheDocument();
    expect(screen.queryByTestId("trust-waiting-marker")).toBeNull();
    await clickArmed(within(dialog).getByRole("button", { name: DENY }));
    await waitFor(() => expect(runtime.denyTrustRequest).toHaveBeenCalledExactlyOnceWith(LOCAL, 1, "ab12"));
    expect(await screen.findByRole("button", { name: /^1 approval waiting/ })).toBeVisible();
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
  });

  /** Scenario: a request arrives while the shell is not ready for a review (the connection banner is up, say) and nothing is open. The marker says so, and clicking it opens the review. */
  it("says an approval is waiting while the shell holds the review back", async () => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} ready={false} onNotice={vi.fn()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^1 approval waiting/ }));
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
  });

  /** Scenario: the user clicks the marker, but the deck does not answer when the app reads the review. The app says why, the marker comes back, and the retry after the back-off does not open the review over the dialog unasked. */
  it("asks once per click: a review that could not be read brings the marker back", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let fail = true;
      const runtime = runtimeOf({
        projectTrustState: vi.fn(async (target: ProjectTrustTarget) => {
          if (fail) throw new Error("timed out");
          return review(target);
        }),
      });
      const onNotice = vi.fn();
      render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} other onNotice={onNotice} />);
      fireEvent.click(await screen.findByRole("button", { name: /^1 approval waiting/ }));
      await waitFor(() => expect(onNotice).toHaveBeenCalledOnce());
      expect(await screen.findByRole("button", { name: /^1 approval waiting/ })).toBeVisible();
      fail = false;
      await act(async () => { vi.advanceTimersByTime(TRUST_REQUEST_RETRY_MS * 2); });
      await act(async () => { await Promise.resolve(); });
      expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
      expect(runtime.projectTrustState).toHaveBeenCalledOnce();
      fireEvent.click(screen.getByRole("button", { name: /^1 approval waiting/ }));
      expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
    } finally {
      vi.useRealTimers();
    }
  });

  /** Scenario: the user approves a request. The approval carries the digest of the text shown, nothing is started, the review closes leaving no notice (it clears an earlier one), and a later snapshot still listing the request opens no second review. */
  it("approves, starts nothing, and opens no second review for the same request", async () => {
    const runtime = runtimeOf();
    const onNotice = vi.fn();
    const fleet = [deck(LOCAL, [request(5, { askedBy: "pane restart" })])];
    const { rerender } = render(<Gate runtime={runtime} fleet={fleet} onNotice={onNotice} />);
    await clickArmed(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: APPROVE }));
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(runtime.approveProjectTrust).toHaveBeenCalledExactlyOnceWith({ deckId: LOCAL, path: "/srv/demo", orchestration: "team" }, "ab12");
    expect(onNotice).toHaveBeenCalledExactlyOnceWith(undefined);
    expect(runtime.denyTrustRequest).not.toHaveBeenCalled();
    rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(5, { askedBy: "pane restart" })])]} onNotice={onNotice} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(runtime.projectTrustState).toHaveBeenCalledOnce();
  });

  /** Scenario: the user clicks Deny. The deck that asked is told, by the request's number and the digest of its text, and the review closes with the TUI's sentence. */
  it("denies on Deny", async () => {
    const runtime = runtimeOf();
    const onNotice = vi.fn();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, []), deck(REMOTE, [request(9)])]} onNotice={onNotice} />);
    await clickArmed(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: DENY }));
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    await waitFor(() => expect(onNotice).toHaveBeenCalledExactlyOnceWith({ message: requestDeniedNotice("team") }));
    expect(runtime.denyTrustRequest).toHaveBeenCalledExactlyOnceWith(REMOTE, 9, "ab12");
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
  });

  /** Scenario: the user clicks Deny and the deck refuses to record it. The app says why in the deck's sentence, without the request's name in front, as the TUI does. */
  it("tells a refused decline in the deck's sentence", async () => {
    const runtime = runtimeOf({
      denyTrustRequest: vi.fn(async () => {
        throw new Error("daemon returned error: deny-trust-request: this daemon raises no approval requests");
      }),
    });
    const onNotice = vi.fn();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} onNotice={onNotice} />);
    await clickArmed(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: DENY }));
    await waitFor(() => expect(onNotice).toHaveBeenCalledWith({ message: "this daemon raises no approval requests" }));
  });

  /** Scenario: two approvals are waiting, and the user double-clicks Approve (or Deny) on the first. The second review is drawn with its buttons in the same place, and the second click lands on the same button there. It answers nothing: the second review stays up, and answers once it has been on screen a moment. */
  it.each([APPROVE, DENY])("lets no double click on %s answer the review that follows", async (label) => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1), request(2, { orchestration: "other", digest: "cd34" })])]} onNotice={vi.fn()} />);
    const answers = label === APPROVE ? runtime.approveProjectTrust : runtime.denyTrustRequest;
    const first = await screen.findByTestId("project-trust-dialog");
    await keysReady(first);
    fireEvent.click(within(first).getByRole("button", { name: label }), { detail: 1 });
    await waitFor(() => expect(screen.getByTestId("project-trust-orchestration")).toHaveTextContent("other"));
    const second = screen.getByTestId("project-trust-dialog");
    const button = within(second).getByRole("button", { name: label });
    fireEvent.click(button, { detail: 2 });
    fireEvent.click(button, { detail: 1 });
    await act(async () => { await Promise.resolve(); });
    expect(answers).toHaveBeenCalledOnce();
    expect(screen.getByTestId("project-trust-dialog")).toBe(second);
    await keysReady(second);
    fireEvent.click(button, { detail: 2 });
    expect(answers).toHaveBeenCalledOnce();
    fireEvent.click(button, { detail: 1 });
    await waitFor(() => expect(answers).toHaveBeenCalledTimes(2));
  });

  /** Scenario: the config changes while its review is open, and the user double-clicks Approve. The first click is refused and the new text is drawn in the same dialog; the second does not approve the new text, which waits a moment of its own before it can be approved. */
  it("lets no double click approve a text that changed under it", async () => {
    const runtime = runtimeOf({
      approveProjectTrust: vi.fn(async (target: ProjectTrustTarget, digest: string) => (digest === "ab12" ? { ...review(target), digest: "ef56" } : review(target, "approved")) as ProjectTrust),
    });
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} onNotice={vi.fn()} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    await keysReady(dialog);
    const approve = within(dialog).getByRole("button", { name: APPROVE });
    fireEvent.click(approve, { detail: 1 });
    await screen.findByTestId("project-trust-notice");
    expect(dialog).toHaveAttribute("data-keys-ready", "false");
    fireEvent.click(approve, { detail: 2 });
    fireEvent.click(approve, { detail: 1 });
    expect(runtime.approveProjectTrust).toHaveBeenCalledOnce();
    await keysReady(dialog);
    fireEvent.click(approve, { detail: 1 });
    await waitFor(() => expect(runtime.approveProjectTrust).toHaveBeenLastCalledWith(expect.anything(), "ef56"));
  });

  /** Scenario: the review opens while the user is at the keyboard. Tab reaches Approve at once, and Space there (the click a key makes) approves nothing yet. When the button becomes available it still has the focus, and Space then approves. */
  it("keeps focus on Approve while it becomes available, and lets Space approve only then", async () => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} onNotice={vi.fn()} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    const approve = within(dialog).getByRole("button", { name: APPROVE });
    approve.focus();
    expect(approve).toHaveFocus();
    expect(approve).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(approve, { detail: 0 });
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    await keysReady(dialog);
    expect(approve).toHaveFocus();
    expect(approve).not.toHaveAttribute("aria-disabled");
    fireEvent.click(approve, { detail: 0 });
    await waitFor(() => expect(runtime.approveProjectTrust).toHaveBeenCalledOnce());
  });

  /** Scenario: the review opens while the user is typing, and the next key is Esc, then a held Esc repeats. Neither declines it; once it has been on screen a moment, Esc does. Enter never approves. */
  it("ignores Esc as it opens and a held key's repeats, then Esc denies", async () => {
    const runtime = runtimeOf();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(2)])]} onNotice={vi.fn()} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(runtime.denyTrustRequest).not.toHaveBeenCalled();
    await keysReady(dialog);
    fireEvent.keyDown(dialog, { key: "Escape", repeat: true });
    fireEvent.keyDown(dialog, { key: "Enter" });
    expect(runtime.denyTrustRequest).not.toHaveBeenCalled();
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(runtime.denyTrustRequest).toHaveBeenCalledExactlyOnceWith(LOCAL, 2, "ab12"));
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
  });

  /** Scenario: a review the deck asked for opens while the user presses a key, or clicks Approve or Deny, every 300 ms. Nothing is answered, the `Esc` that comes well after its first moment on screen included; after a pause `Esc` denies. */
  it.each(["typing", "clicking on Approve", "clicking on Deny"])("answers nothing until the %s pauses", (how) => {
    vi.useFakeTimers();
    try {
      const onApprove = vi.fn();
      const onCancel = vi.fn();
      const target: ProjectTrustTarget = { deckId: LOCAL, path: "/srv/demo", orchestration: "team" };
      render(<ProjectTrustDialog review={{ id: 1, target, start: vi.fn(), view: review(target) as ProjectTrustView, busy: false, request: { id: 1, askedBy: "dispatch" } }} onApprove={onApprove} onCancel={onCancel} />);
      const dialog = screen.getByRole("alertdialog", { name: TRUST_TITLE });
      const button = within(dialog).getByRole("button", { name: how === "clicking on Deny" ? DENY : APPROVE });
      const step = () => act(() => { vi.advanceTimersByTime(REQUEST_KEYS_ARM_MS - 100); });
      for (const key of ["b", "u", "Enter", "x"]) {
        step();
        if (how === "typing") fireEvent.keyDown(dialog, { key });
        else fireEvent.click(button, { detail: 1 });
      }
      step();
      fireEvent.keyDown(dialog, { key: "Escape" });
      expect(onApprove).not.toHaveBeenCalled();
      expect(onCancel).not.toHaveBeenCalled();
      act(() => { vi.advanceTimersByTime(REQUEST_KEYS_ARM_MS); });
      fireEvent.keyDown(dialog, { key: "Escape" });
      expect(onCancel).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  /** Scenario: while the review is open the request leaves its deck's list (answered in the TUI). The review closes and the app says it was answered elsewhere; nothing is sent to the deck. */
  it("closes when the request is answered elsewhere", async () => {
    const runtime = runtimeOf();
    const onNotice = vi.fn();
    const { rerender } = render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(4)])]} onNotice={onNotice} />);
    await screen.findByTestId("project-trust-dialog");
    rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [])]} onNotice={onNotice} />);
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(onNotice).toHaveBeenCalledExactlyOnceWith({ message: requestAnsweredElsewhereNotice("team") });
    expect(runtime.denyTrustRequest).not.toHaveBeenCalled();
    expect(runtime.approveProjectTrust).not.toHaveBeenCalled();
  });

  /** Scenario: the deck disconnects while the review is open, then reconnects with a list that no longer has the request. The review stays while the deck is away, and closes as answered elsewhere when it is back. */
  it("closes when its deck reconnects without the request", async () => {
    const runtime = runtimeOf();
    const onNotice = vi.fn();
    const { rerender } = render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(4)])]} onNotice={onNotice} />);
    await screen.findByTestId("project-trust-dialog");
    const away = deck(LOCAL, []);
    away.connection = { ...away.connection, status: "disconnected" };
    rerender(<Gate runtime={runtime} fleet={[away]} onNotice={onNotice} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.getByTestId("project-trust-dialog")).toBeVisible();
    rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [], "process-b")]} onNotice={onNotice} />);
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(onNotice).toHaveBeenCalledExactlyOnceWith({ message: requestAnsweredElsewhereNotice("team") });
  });

  /** Scenario: the deck lists a request for an orchestration that is approved by the time the app asks. No review opens, and the next request opens instead. */
  it("opens nothing for a request the deck answers approved", async () => {
    const runtime = runtimeOf({
      projectTrustState: vi.fn(async (target: ProjectTrustTarget) => review(target, target.orchestration === "solo" ? "approved" : "never_approved")),
    });
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1, { orchestration: "solo" }), request(2, { orchestration: "team", digest: "cd34" })])]} onNotice={vi.fn()} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(within(dialog).getByTestId("project-trust-orchestration")).toHaveTextContent("team");
    expect(runtime.projectTrustState).toHaveBeenCalledTimes(2);
  });

  /** Scenario: a deck that is not connected, and a runtime that cannot decline, show no request. */
  it("shows nothing from a deck that is not connected, or without a way to decline", async () => {
    const away = deck(LOCAL, [request(1)]);
    away.connection = { ...away.connection, status: "disconnected" };
    expect(pendingTrustRequests([away])).toEqual([]);
    const { denyTrustRequest: _deny, ...cannotDeny } = runtimeOf();
    render(<Gate runtime={cannotDeny} fleet={[deck(LOCAL, [request(1)])]} onNotice={vi.fn()} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    expect(cannotDeny.projectTrustState).not.toHaveBeenCalled();
  });

  /** Scenario: the deck's daemon restarted and raised the same request again after the user had declined it. The app shows it again. */
  it("shows a restarted deck's request again", async () => {
    const runtime = runtimeOf();
    const { rerender } = render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} onNotice={vi.fn()} />);
    await clickArmed(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: DENY }));
    await waitFor(() => expect(runtime.denyTrustRequest).toHaveBeenCalledOnce());
    rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)], "process-b")]} onNotice={vi.fn()} />);
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
  });

  /** Scenario: the deck does not answer when the app reads a request's review. No review opens and the app says why once; it does not ask again at once, and asks again after the back-off, when the review opens. */
  it("asks again after a back-off when the review cannot be read", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let fail = true;
      const runtime = runtimeOf({
        projectTrustState: vi.fn(async (target: ProjectTrustTarget) => {
          if (fail) throw new Error("timed out");
          return review(target);
        }),
      });
      const onNotice = vi.fn();
      const fleet = [deck(LOCAL, [request(1)])];
      const { rerender } = render(<Gate runtime={runtime} fleet={fleet} onNotice={onNotice} />);
      await waitFor(() => expect(onNotice).toHaveBeenCalledOnce());
      expect(onNotice.mock.calls[0]?.[0].message).toContain("timed out");
      expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
      // A later snapshot inside the back-off asks nothing.
      rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1)])]} onNotice={onNotice} />);
      await act(async () => { await Promise.resolve(); });
      expect(runtime.projectTrustState).toHaveBeenCalledOnce();
      // A second failure after the back-off is not said again.
      await act(async () => { vi.advanceTimersByTime(TRUST_REQUEST_RETRY_MS); });
      await waitFor(() => expect(runtime.projectTrustState).toHaveBeenCalledTimes(2));
      expect(onNotice).toHaveBeenCalledOnce();
      fail = false;
      await act(async () => { vi.advanceTimersByTime(TRUST_REQUEST_RETRY_MS); });
      expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
      expect(runtime.projectTrustState).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  /** Scenario: a request names an orchestration with a bidi override in its name and directory. The review is read with the name and directory exactly as the deck sent them, and the declined sentence names the orchestration as the review shows it, escaped. */
  it("opens the review with the request's identifiers verbatim and names the reviewed orchestration", async () => {
    const shownName = "te\\u{202e}am";
    const runtime = runtimeOf({
      projectTrustState: vi.fn(async (target: ProjectTrustTarget) => ({ ...review(target), orchestration: shownName })),
    });
    const onNotice = vi.fn();
    render(<Gate runtime={runtime} fleet={[deck(LOCAL, [request(1, { orchestration: "te\u202eam", configDir: "/srv/de\u202emo" })])]} onNotice={onNotice} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(runtime.projectTrustState).toHaveBeenCalledExactlyOnceWith({ deckId: LOCAL, path: "/srv/de\u202emo", orchestration: "te\u202eam" });
    expect(within(dialog).getByTestId("project-trust-orchestration")).toHaveTextContent(shownName);
    await clickArmed(within(dialog).getByRole("button", { name: DENY }));
    await waitFor(() => expect(onNotice).toHaveBeenCalledExactlyOnceWith({ message: requestDeniedNotice(shownName) }));
  });
});

describe("an in-deck approval request in the app", () => {
  function shellRuntime(overrides: Partial<DeckRuntimeState>): DeckRuntimeState {
    const local = deck(LOCAL, []);
    const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
    return {
      mode: "live",
      desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
      terminalData: {},
      clearError: vi.fn(),
      runAction: vi.fn(async () => ({ ok: true })),
      sendTerminalInput: vi.fn(async () => undefined),
      resizeTerminal: vi.fn(async () => undefined),
      setShownTerminals: vi.fn(async () => undefined),
      reconnect: vi.fn(async () => undefined),
      setZoom: vi.fn(async (level: number) => level),
      getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
      saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
      snapshot: local,
      fleet: [local, deck(REMOTE, [request(7, { askedBy: "dispatch" })])],
      ...runtimeOf(),
      ...overrides,
    } as unknown as DeckRuntimeState;
  }

  /** Scenario: under All decks the app shows the dashboard while the remote deck lists a request. The review opens over the dashboard naming the remote deck; Approve sends the approval and closes the review, and no toast appears. No agent is started. */
  it("opens over the dashboard, and approving leaves no toast", async () => {
    const runtime = shellRuntime({});
    render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(within(dialog).getByTestId("project-trust-deck")).toHaveTextContent("deploy@build-box");
    await clickArmed(within(dialog).getByRole("button", { name: APPROVE }));
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    expect(runtime.approveProjectTrust).toHaveBeenCalledExactlyOnceWith({ deckId: REMOTE, path: "/srv/demo", orchestration: "team" }, "ab12");
    expect(runtime.runAction).not.toHaveBeenCalled();
    expect(screen.queryByTestId("trust-request-toast")).toBeNull();
    expect(screen.queryByText(/Approved orchestration/)).toBeNull();
  });

  /** Scenario: on the dashboard the user denies a request; the toast says it was declined, and its button dismisses it. */
  it("leaves the declined sentence in the toast", async () => {
    const runtime = shellRuntime({});
    render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
    await clickArmed(within(await screen.findByTestId("project-trust-dialog")).getByRole("button", { name: DENY }));
    const toast = await screen.findByTestId("trust-request-toast");
    expect(toast).toHaveTextContent(requestDeniedNotice("team"));
    expect(runtime.denyTrustRequest).toHaveBeenCalledExactlyOnceWith(REMOTE, 7, "ab12");
    fireEvent.click(within(toast).getByRole("button", { name: "Dismiss approval request message" }));
    expect(screen.queryByTestId("trust-request-toast")).toBeNull();
  });
});

describe("an in-deck approval request while the user is in something", () => {
  function paneRuntime(): DeckRuntimeState {
    const listed = deck(LOCAL, []);
    /* The fixture's agents, as this deck's own, so the pane can open on one. */
    const local = { ...listed, agents: listed.agents.map((agent) => ({ ...agent, daemonId: LOCAL })) };
    const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
    return {
      mode: "live",
      desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
      terminalData: {},
      clearError: vi.fn(),
      runAction: vi.fn(async () => ({ ok: true })),
      sendTerminalInput: vi.fn(async () => undefined),
      resizeTerminal: vi.fn(async () => undefined),
      setShownTerminals: vi.fn(async () => undefined),
      reconnect: vi.fn(async () => undefined),
      setZoom: vi.fn(async (level: number) => level),
      getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
      saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
      snapshot: local,
      fleet: [local, deck(REMOTE, [request(7, { askedBy: "dispatch" })])],
      ...runtimeOf(),
    } as unknown as DeckRuntimeState;
  }
  const PANE = { kind: "agent", deckId: LOCAL, agentId: "planner", from: "overview" } as const;

  /** Scenario: the user is in an agent's pane when a deck asks for an approval. The pane stays as it is, and a marker saying "1 approval waiting" is on screen; clicking it opens the review over the pane, naming the deck that asked. */
  it("says an approval is waiting while an agent's pane is open, and opens the review when clicked", async () => {
    render(<DeckShell runtime={paneRuntime()} initialView={PANE} />);
    expect(await screen.findByTestId("agent-pane-overlay")).toBeVisible();
    const marker = await screen.findByRole("button", { name: /1 approval waiting/ });
    expect(marker).toBeVisible();
    expect(marker).not.toHaveAttribute("inert");
    expect(marker.closest("[inert]")).toBeNull();
    expect(screen.queryByTestId("project-trust-dialog")).toBeNull();
    fireEvent.click(marker);
    const dialog = await screen.findByTestId("project-trust-dialog");
    expect(within(dialog).getByTestId("project-trust-deck")).toHaveTextContent("deploy@build-box");
    expect(screen.getByTestId("agent-pane-overlay")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /approval waiting/ })).toBeNull();
  });

  /** Scenario: a keyboard user moves focus to the marker over an agent's pane, and the app renders again (a new snapshot). Focus stays on the marker rather than being pulled back into the pane. */
  it("keeps focus on the marker when the pane renders again", async () => {
    const rt = paneRuntime();
    const { rerender } = render(<DeckShell runtime={rt} initialView={PANE} />);
    const marker = await screen.findByRole("button", { name: /1 approval waiting/ });
    act(() => { marker.focus(); });
    expect(document.activeElement).toBe(marker);
    rerender(<DeckShell runtime={{ ...rt, fleet: [...rt.fleet] }} initialView={PANE} />);
    await act(async () => { await Promise.resolve(); });
    expect(document.activeElement).toBe(screen.getByRole("button", { name: /1 approval waiting/ }));
  });

  /** Scenario: a deck asks for an approval while the user is in an agent's pane, and the user goes back to the dashboard without touching the marker. The review opens by itself. */
  it("opens the held review by itself once the pane closes", async () => {
    render(<DeckShell runtime={paneRuntime()} initialView={PANE} />);
    await screen.findByRole("button", { name: /1 approval waiting/ });
    fireEvent.click(within(screen.getByTestId("agent-pane-overlay")).getByRole("button", { name: "Back to dashboard" }));
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
    expect(screen.queryByRole("button", { name: /approval waiting/ })).toBeNull();
  });
});

describe("a start from a repository an agent asked for (PRD #2662 M9f)", () => {
  const URL = "https://github.com/acme/widgets";
  const asked = () => request(4, { project: URL, orchestration: "team build", askedBy: "planner", fromRepository: true });
  const opened = async (runtime: TrustRequestRuntime, onNotice = vi.fn()) => {
    const view = render(<Gate runtime={runtime} fleet={[deck(REMOTE, [asked()])]} onNotice={onNotice} />);
    expect(screen.queryByTestId("repository-review")).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: /1 approval waiting/ }));
    const dialog = await screen.findByTestId("repository-review");
    return { ...view, dialog, onNotice };
  };
  const withApi = (api = fixtureRepositoryStartApi()) => ({ ...runtimeOf(), repositoryStart: api });

  /** Scenario: A cluster deck lists a start an agent asked for. The app counts it and opens nothing by itself; opened, the same review as a person's start shows with Approve and Deny, and Approve approves what is shown, starts nothing here and leaves no notice (it clears an earlier one). */
  it("substrate/trust/014: it waits to be opened, and Approve approves what is shown", async () => {
    const runtime = withApi();
    const waiting = vi.spyOn(runtime.repositoryStart, "waiting");
    const { dialog, onNotice } = await opened(runtime);
    await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
    expect(dialog).toHaveTextContent("Approval waiting");
    expect(dialog).toHaveTextContent(APPROVE_ONLY);
    expect(within(dialog).queryByRole("button", { name: "Start" })).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(onNotice).toHaveBeenLastCalledWith(undefined));
    expect(waiting.mock.calls).toEqual([[REMOTE, asked()], [REMOTE, asked(), 0]]);
    expect(screen.queryByTestId("repository-review")).toBeNull();
  });

  /** Scenario: Open a waiting start and close it: it keeps waiting. Open it again and press Deny: the deck is told which request, and the app says what a denial does. */
  it("substrate/trust/014: Close leaves it waiting and Deny answers it", async () => {
    const runtime = withApi();
    const { dialog, onNotice } = await opened(runtime);
    fireEvent.click(within(dialog).getByRole("button", { name: /Close|Cancel/ }));
    fireEvent.click(await screen.findByRole("button", { name: /1 approval waiting/ }));
    const again = await screen.findByTestId("repository-review");
    await waitFor(() => expect(again).toHaveAttribute("data-keys-ready", "true"));
    fireEvent.click(within(again).getByRole("button", { name: "Deny" }));
    await waitFor(() => expect(runtime.denyTrustRequest).toHaveBeenCalledWith(REMOTE, 4, "ab12"));
    expect(onNotice).toHaveBeenCalledWith({ message: denied("team build") });
  });

  /** Scenario: With a start waiting and nothing open, `p` typed in a field opens nothing, and pressed on the Dashboard it opens the review, as on the TUI's. `d` denies it, and `a` in the next one approves it. While its answer is under way the review stays open although the request already left the list, and says so when the approval did not count. */
  it("substrate/trust/014: p opens it, and a and d answer it", async () => {
    const runtime = withApi();
    const onNotice = vi.fn();
    const gate = (requests: TrustRequest[]) => <><input aria-label="field" /><Gate runtime={runtime} fleet={[deck(REMOTE, requests)]} onNotice={onNotice} /></>;
    const { rerender } = render(gate([asked()]));
    await screen.findByRole("button", { name: /1 approval waiting/ });
    fireEvent.keyDown(screen.getByLabelText("field"), { key: "p" });
    fireEvent.keyDown(document.body, { key: "p", repeat: true });
    expect(screen.queryByTestId("repository-review")).toBeNull();
    const openByKey = async () => {
      fireEvent.keyDown(document.body, { key: "p" });
      const dialog = await screen.findByTestId("repository-review");
      await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
      return dialog;
    };
    fireEvent.keyDown(await openByKey(), { key: "d" });
    await waitFor(() => expect(onNotice).toHaveBeenCalledWith({ message: denied("team build") }));
    const { waiting } = runtime.repositoryStart;
    let answer = () => {};
    const dialog = await openByKey();
    runtime.repositoryStart.waiting = (deckId, request) => new Promise((done) => { answer = () => { void waiting(deckId, request).then(done); }; });
    fireEvent.keyDown(dialog, { key: "a" });
    expect(await within(dialog).findByText("Approving…")).toBeVisible();
    rerender(gate([]));
    expect(screen.getByTestId("repository-review")).toBe(dialog);
    rerender(gate([asked()]));
    answer();
    expect(await within(dialog).findByTestId("repository-review-said")).toHaveTextContent(LOOK_AGAIN);
    runtime.repositoryStart.waiting = waiting;
    await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
    fireEvent.keyDown(dialog, { key: "a" });
    await waitFor(() => expect(onNotice).toHaveBeenLastCalledWith(undefined));
  });

  /** Scenario: A waiting start is answered in another client while its review is open here. The review closes and the app says that it no longer waits. */
  it("substrate/trust/014: one answered elsewhere closes its review", async () => {
    const runtime = withApi();
    const { rerender, onNotice } = await opened(runtime);
    rerender(<Gate runtime={runtime} fleet={[deck(REMOTE, [])]} onNotice={onNotice} />);
    await waitFor(() => expect(screen.queryByTestId("repository-review")).toBeNull());
    expect(onNotice).toHaveBeenCalledWith({ message: settled("team build") });
  });

  /** Scenario: The deck disconnects while the review of a waiting start is being opened, or is open. The review stays and nothing is said to be answered; an answer given meanwhile fails with the reason, in the review. The deck is back with the same start, and Approve approves it. */
  it.each([true, false])("substrate/trust/014: a deck that disconnects has answered nothing (while it is read: %s)", async (reading) => {
    const runtime = withApi();
    const { waiting } = runtime.repositoryStart;
    let answer = () => {};
    if (reading) runtime.repositoryStart.waiting = (deckId, asked) => new Promise((done) => { answer = () => { void waiting(deckId, asked).then(done); }; });
    const { rerender, dialog, onNotice } = await opened(runtime);
    const ready = () => waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"));
    if (!reading) await ready();
    const connected = deck(REMOTE, []);
    const gone: DeckSnapshot = { ...connected, connection: { ...connected.connection, status: "disconnected" } };
    rerender(<Gate runtime={runtime} fleet={[gone]} onNotice={onNotice} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.getByTestId("repository-review")).toBe(dialog);
    if (reading) {
      answer();
      await ready();
    }
    runtime.repositoryStart.waiting = async () => { throw new Error("that daemon is not connected"); };
    fireEvent.click(within(dialog).getByRole("button", { name: "Approve" }));
    expect(await within(dialog).findByTestId("repository-review-said")).toHaveTextContent("that daemon is not connected");
    expect(onNotice).not.toHaveBeenCalled();
    runtime.repositoryStart.waiting = waiting;
    rerender(<Gate runtime={runtime} fleet={[deck(REMOTE, [asked()])]} onNotice={onNotice} />);
    fireEvent.click(within(dialog).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(onNotice).toHaveBeenLastCalledWith(undefined));
  });

  /** Scenario: The app stops showing the deck whose waiting start is being reviewed. The review closes and says that the start keeps waiting. */
  it("substrate/trust/014: a deck the app no longer shows closes its review", async () => {
    const runtime = withApi();
    const { rerender, onNotice } = await opened(runtime);
    rerender(<Gate runtime={runtime} fleet={[deck(LOCAL, [])]} onNotice={onNotice} />);
    await waitFor(() => expect(screen.queryByTestId("repository-review")).toBeNull());
    expect(onNotice).toHaveBeenCalledWith({ message: deckChanged("team build") });
  });

  /** Scenario: The deck cannot read the repository of a waiting start. The review says why and that it keeps waiting, and offers no answer. */
  it("substrate/trust/014: one that cannot be read keeps waiting", async () => {
    const { dialog } = await opened(withApi(fixtureRepositoryStartApi("refused")));
    expect(await within(dialog).findByTestId("repository-unread")).toHaveTextContent("could not be read");
    expect(dialog).toHaveTextContent("It keeps waiting.");
    expect(within(dialog).queryByRole("button", { name: "Approve" })).toBeNull();
  });
});

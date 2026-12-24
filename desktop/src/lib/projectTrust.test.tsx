import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ProjectTrustDialog } from "../components/ProjectTrustDialog";
import {
  APPROVAL_IN_FLIGHT_NOTE,
  APPROVE_AND_START,
  CLEAR_FALSE,
  CLEAR_TRUE,
  START_FALSE,
  START_TRUE,
  TRUST_INTRO,
  TRUST_INTRO_APPROVE_ONLY,
  useProjectTrustReview,
  type ProjectTrust,
  type ProjectTrustRuntime,
  type ProjectTrustTarget,
  type ProjectTrustView,
  type TrustChange,
} from "./projectTrust";

/**
 * PRD #1885 review — the review flow's own guarantees, through the hook and
 * the dialog together: what an approval is bound to (the review on screen,
 * identified by its number and digest), when a start may still happen (only
 * while the review it was asked for is on screen), which config revision the
 * start gets, and what the dialog shows of each role's flags.
 */

type Review = Extract<ProjectTrust, { kind: "review" }>;

const TARGET_A: ProjectTrustTarget = { deckId: "deck-a", path: "/work/a", orchestration: "team" };
const TARGET_B: ProjectTrustTarget = { deckId: "deck-a", path: "/work/b", orchestration: "team" };

function reviewOf(target: ProjectTrustTarget, digest: string, extra: Partial<Review> = {}): Review {
  return {
    kind: "review",
    project: target.path,
    orchestration: target.orchestration,
    state: "never_approved",
    roles: [{ name: "orchestrator", command: `run ${target.path}`, start: true, clear: true }],
    removedRoles: [],
    digest,
    ...extra,
  };
}

/** A promise the test settles. */
function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  let reject: (cause: unknown) => void = () => {};
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

/** The hook and its dialog, with buttons that open a review of A or B the way a screen's launch does. */
function Harness({ runtime, starts }: { runtime: ProjectTrustRuntime; starts: { target: ProjectTrustTarget; approved: ProjectTrustView }[] }) {
  const trust = useProjectTrustReview(runtime);
  const open = (target: ProjectTrustTarget) => {
    void trust.check(target, (approved) => { starts.push({ target, approved }); }, { deckName: "build-box" });
  };
  return <>
    <button type="button" onClick={() => open(TARGET_A)}>open A</button>
    <button type="button" onClick={() => open(TARGET_B)}>open B</button>
    {trust.shown && <ProjectTrustDialog review={trust.shown} onApprove={(token) => { void trust.approve(token); }} onCancel={trust.cancel} />}
  </>;
}

function runtimeWith(states: Map<string, Review>, approve: ProjectTrustRuntime["approveProjectTrust"]) {
  return {
    projectTrustState: vi.fn(async (target: ProjectTrustTarget): Promise<ProjectTrust> => structuredClone(states.get(target.path)!)),
    approveProjectTrust: vi.fn(approve),
  };
}

const dialog = () => screen.findByTestId("project-trust-dialog");

afterEach(() => {
  cleanup();
});

describe("useProjectTrustReview (PRD #1885 review)", () => {

  /** Scenario: the deck refuses the approval check with a code in front of its sentence. The reason shows the sentence alone, as the TUI's refusals do (PRD #2828). */
  it("tells a refused check in the deck's sentence", async () => {
    const runtime = runtimeWith(new Map(), async () => { throw new Error("not asked"); });
    runtime.projectTrustState.mockRejectedValue(new Error("daemon returned error: invalid-path: /work/a does not exist"));
    const { result } = renderHook(() => useProjectTrustReview(runtime));
    await expect(result.current.check(TARGET_A, () => {})).resolves.toEqual({
      kind: "refused",
      reason: "Nothing was started: the orchestration's approval could not be checked (/work/a does not exist).",
    });
  });

  /** Scenario: the deck refuses the approval itself, once because its store cannot be written and once because the text changed and its new text cannot be read. The dialog shows each sentence without the code, as the TUI's status line does (PRD #2828). */
  it.each([
    ["unresolved: the approval store could not be read or written", "the approval store could not be read or written"],
    ["trust-text-changed: the commands changed, so nothing was approved", "the commands changed, so nothing was approved"],
  ])("tells a refused approval in the deck's sentence: %s", async (refusal, sentence) => {
    const runtime = runtimeWith(new Map([[TARGET_A.path, reviewOf(TARGET_A, "aa")]]), async () => {
      runtime.projectTrustState.mockRejectedValue(new Error("daemon returned error: busy: try again"));
      throw new Error(`daemon returned error: ${refusal}`);
    });
    const { result } = renderHook(() => useProjectTrustReview(runtime));
    await act(async () => { await result.current.check(TARGET_A, () => {}); });
    await act(async () => { await result.current.approve(); });
    expect(result.current.shown?.error).toBe(sentence);
  });

  /**
   * Reviewer 2. Scenario: Approve and start is pressed against a slow deck;
   * while the approval is on its way the dialog says Cancel will start
   * nothing, and the user cancels. When the deck's answer arrives, nothing
   * starts.
   */
  it("starts nothing when the review is cancelled while its approval is in flight", async () => {
    const states = new Map([[TARGET_A.path, reviewOf(TARGET_A, "aa")]]);
    const pending = deferred<ProjectTrust>();
    const runtime = runtimeWith(states, () => pending.promise);
    const starts: { target: ProjectTrustTarget; approved: ProjectTrustView }[] = [];
    render(<Harness runtime={runtime} starts={starts} />);

    fireEvent.click(screen.getByText("open A"));
    fireEvent.click(within(await dialog()).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(runtime.approveProjectTrust).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("project-trust-in-flight")).toHaveTextContent(APPROVAL_IN_FLIGHT_NOTE);

    fireEvent.keyDown(await dialog(), { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("project-trust-dialog")).toBeNull());
    await act(async () => { pending.resolve({ ...states.get(TARGET_A.path)!, state: "approved" }); await Promise.resolve(); });

    expect(starts).toEqual([]);
  });

  /**
   * Reviewer 2. Scenario: the screen hosting the review closes (unmounts)
   * while the approval is in flight. When the deck's answer arrives, nothing
   * starts.
   */
  it("starts nothing when the screen unmounts while its approval is in flight", async () => {
    const states = new Map([[TARGET_A.path, reviewOf(TARGET_A, "aa")]]);
    const pending = deferred<ProjectTrust>();
    const runtime = runtimeWith(states, () => pending.promise);
    const starts: { target: ProjectTrustTarget; approved: ProjectTrustView }[] = [];
    const { unmount } = render(<Harness runtime={runtime} starts={starts} />);

    fireEvent.click(screen.getByText("open A"));
    fireEvent.click(within(await dialog()).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(runtime.approveProjectTrust).toHaveBeenCalledTimes(1));
    unmount();
    await act(async () => { pending.resolve({ ...states.get(TARGET_A.path)!, state: "approved" }); await Promise.resolve(); });

    expect(starts).toEqual([]);
  });

  /**
   * Reviewer 4. Scenario: the deck answers the approval with the config
   * revision it read. The start is handed that view, so the launch can use
   * the revision of the text the user approved.
   */
  it("hands the start the deck's view of what it approved, with its config revision", async () => {
    const states = new Map([[TARGET_A.path, reviewOf(TARGET_A, "aa", { configRevision: "rev-shown" })]]);
    const runtime = runtimeWith(states, async () => ({ ...states.get(TARGET_A.path)!, state: "approved", configRevision: "rev-approved" }));
    const starts: { target: ProjectTrustTarget; approved: ProjectTrustView }[] = [];
    render(<Harness runtime={runtime} starts={starts} />);

    fireEvent.click(screen.getByText("open A"));
    fireEvent.click(within(await dialog()).getByRole("button", { name: APPROVE_AND_START }));

    await waitFor(() => expect(starts).toHaveLength(1));
    expect(starts[0].approved.configRevision).toBe("rev-approved");
  });

  /**
   * Reviewer 3, desktop half, and auditor 4's "show which deck". Scenario: a
   * changed orchestration whose only change is a worker's `clear` flag. The
   * dialog names the deck and shows both flags of every role, in the TUI's
   * words, so the change the user approves is visible.
   */
  it("shows the deck and each role's start and clear flags", async () => {
    const changed = reviewOf(TARGET_A, "aa", {
      state: "changed",
      roles: [
        { name: "orchestrator", command: "cat", start: true, clear: true },
        { name: "coder", change: "changed", command: "cat", start: false, clear: false },
      ],
    });
    const runtime = runtimeWith(new Map([[TARGET_A.path, changed]]), async () => ({ ...changed, state: "approved" }));
    render(<Harness runtime={runtime} starts={[]} />);

    fireEvent.click(screen.getByText("open A"));
    const shown = await dialog();
    expect(within(shown).getByTestId("project-trust-deck")).toHaveTextContent("build-box");
    const roles = within(shown).getAllByTestId("project-trust-role");
    expect(within(roles[0]).getByTestId("project-trust-start")).toHaveTextContent(START_TRUE);
    expect(within(roles[0]).getByTestId("project-trust-clear")).toHaveTextContent(CLEAR_TRUE);
    expect(within(roles[1]).getByTestId("project-trust-start")).toHaveTextContent(START_FALSE);
    expect(within(roles[1]).getByTestId("project-trust-clear")).toHaveTextContent(CLEAR_FALSE);
    expect(within(roles[1]).getByTestId("project-trust-role-change")).toHaveTextContent("changed");
    fireEvent.click(within(shown).getByRole("button", { name: "Cancel" }));
  });
});

describe("the review's intro sentence (issue #824)", () => {
  function IntroHarness({ runtime, approveOnly }: { runtime: ProjectTrustRuntime; approveOnly: boolean }) {
    const trust = useProjectTrustReview(runtime);
    return <>
      <button type="button" onClick={() => { void trust.check(TARGET_A, () => {}, { deckName: "build-box", approveOnly }); }}>open A</button>
      {trust.shown && <ProjectTrustDialog review={trust.shown} onApprove={(token) => { void trust.approve(token); }} onCancel={trust.cancel} />}
    </>;
  }

  /**
   * Scenario: the review opened from the role-commands editor after a save,
   * whose Approve starts nothing, says that approving lets the next start run
   * the commands; the review before a start keeps saying starting runs them.
   */
  it.each([
    [true, TRUST_INTRO_APPROVE_ONLY],
    [false, TRUST_INTRO],
  ])("approveOnly=%s says %s", async (approveOnly, intro) => {
    const states = new Map([[TARGET_A.path, reviewOf(TARGET_A, "aa")]]);
    const runtime = runtimeWith(states, async (target) => ({ ...states.get(target.path)!, state: "approved" }));
    render(<IntroHarness runtime={runtime} approveOnly={approveOnly} />);
    fireEvent.click(screen.getByText("open A"));
    expect(within(await dialog()).getByTestId("project-trust-intro")).toHaveTextContent(intro);
    fireEvent.click(within(await dialog()).getByRole("button", { name: "Cancel" }));
  });
});

describe("a review of changed text (issue #2936)", () => {
  const CHANGE: TrustChange = {
    summary: "1 command changed, 1 role removed",
    runs: true,
    roles: [{
      name: "coder",
      index: 1,
      change: "changed",
      fields: [{
        label: "command",
        runs: true,
        notes: ["this is what runs as you"],
        rows: [
          { kind: "removed", parts: [{ text: "claude --model ", changed: false }, { text: "sonnet", changed: true }] },
          { kind: "added", parts: [{ text: "claude --model ", changed: false }, { text: "opus", changed: true }] },
        ],
      }],
      same: ["start", "clear", "prompt"],
    }],
    removed: [{ name: "reviewer", command: "codex", start: false, clear: true }],
    unchanged: ["orchestrator"],
  };
  const changedReview = (extra: Partial<Review> = {}) => reviewOf(TARGET_A, "aa", {
    state: "changed",
    roles: [
      { name: "orchestrator", command: "claude", start: true, clear: false },
      { name: "coder", change: "changed", command: "claude --model opus", start: false, clear: true, prompt: ["Write the code."] },
    ],
    removedRoles: ["reviewer"],
    change: CHANGE,
    ...extra,
  });

  async function openReview(review: Review, approve: ProjectTrustRuntime["approveProjectTrust"] = async () => ({ ...review, state: "approved" })) {
    const runtime = runtimeWith(new Map([[TARGET_A.path, review]]), approve);
    render(<Harness runtime={runtime} starts={[]} />);
    fireEvent.click(screen.getByText("open A"));
    return { runtime, shown: await dialog() };
  }

  /**
   * Scenario: a role's command changed and another role is gone. The review
   * opens on that: the summary, the old and new command marked `-` and `+`,
   * what the removed role ran, and only the name of the role that did not
   * change.
   */
  it("opens on what changed", async () => {
    const { shown } = await openReview(changedReview());
    expect(within(shown).getByTestId("project-trust-summary")).toHaveTextContent("1 command changed, 1 role removed");
    expect(within(shown).getAllByTestId("project-trust-role")).toHaveLength(1);
    const field = within(shown).getByTestId("project-trust-field-change");
    expect(field).toHaveTextContent("command (this is what runs as you):");
    expect(within(field).getAllByTestId("project-trust-diff-row").map((row) => row.textContent)).toEqual(["-claude --model sonnet", "+claude --model opus"]);
    expect(within(shown).getByTestId("project-trust-removed")).toHaveTextContent("Removed since you approved it: reviewer");
    expect(within(shown).getByTestId("project-trust-removed")).toHaveTextContent("command: codex");
    expect(within(shown).getByTestId("project-trust-same")).toHaveTextContent("unchanged: start, clear, prompt");
    expect(within(shown).getByTestId("project-trust-unchanged")).toHaveTextContent("Unchanged roles: orchestrator");
    expect(shown).not.toHaveTextContent("Write the code.");
  });

  /**
   * Scenario: the Full text button, and `f` as in the TUI, show every role's
   * full text and then the changes again. A chord with `f` is not the key,
   * and an approval carries the same digest from either.
   */
  it("switches to the full text and back with the button and with f", async () => {
    const { runtime, shown } = await openReview(changedReview());
    fireEvent.keyDown(shown, { key: "f", ctrlKey: true });
    fireEvent.keyDown(shown, { key: "f", metaKey: true });
    expect(within(shown).queryByRole("button", { name: "Full text" })).not.toBeNull();
    fireEvent.click(within(shown).getByRole("button", { name: "Full text" }));
    expect(within(shown).getAllByTestId("project-trust-role")).toHaveLength(2);
    expect(shown).toHaveTextContent("Write the code.");
    expect(within(shown).queryByTestId("project-trust-field-change")).toBeNull();
    expect(within(shown).getByTestId("project-trust-removed")).toHaveTextContent("command: codex");
    fireEvent.keyDown(shown, { key: "f" });
    expect(within(shown).getAllByTestId("project-trust-role")).toHaveLength(1);
    fireEvent.keyDown(shown, { key: "f" });
    fireEvent.click(within(shown).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(runtime.approveProjectTrust).toHaveBeenCalledWith(TARGET_A, "aa"));
  });

  /** Scenario: only the roles' order moved. The review says so and shows both orders. */
  it("says an order-only change", async () => {
    const { shown } = await openReview(changedReview({
      removedRoles: [],
      change: { summary: "only the order of the roles changed", runs: false, roles: [], removed: [], order: { before: "a, b", after: "b, a" }, unchanged: ["b", "a"] },
    }));
    const order = within(shown).getByTestId("project-trust-order");
    expect(order).toHaveTextContent("Order of the roles:");
    expect(within(order).getAllByTestId("project-trust-diff-row").map((row) => row.textContent)).toEqual(["-a, b", "+b, a"]);
  });

  /** Scenario: a deck too old to send the approved text. The full text shows, with no summary, no button, and `f` doing nothing. */
  it("falls back to the full text for an older deck", async () => {
    const { shown } = await openReview(changedReview({ change: undefined }));
    expect(within(shown).getAllByTestId("project-trust-role")).toHaveLength(2);
    expect(within(shown).getByTestId("project-trust-removed")).toHaveTextContent("Removed since you approved it: reviewer");
    expect(within(shown).queryByTestId("project-trust-summary")).toBeNull();
    fireEvent.keyDown(shown, { key: "f" });
    expect(within(shown).queryByRole("button", { name: "Full text" })).toBeNull();
    expect(within(shown).getAllByTestId("project-trust-role")).toHaveLength(2);
  });

  /**
   * Scenario: the full text is on screen when the config changes again under
   * the approval. The new text opens on its own changes, not on the full text
   * chosen for the text before it.
   */
  it("shows the changes of text that moved while the full text was open", async () => {
    const states = new Map([[TARGET_A.path, changedReview()]]);
    const runtime = runtimeWith(states, async () => {
      states.set(TARGET_A.path, changedReview({ digest: "bb" }));
      throw new Error("trust-text-changed: the text changed");
    });
    render(<Harness runtime={runtime} starts={[]} />);
    fireEvent.click(screen.getByText("open A"));
    const shown = await dialog();
    fireEvent.click(within(shown).getByRole("button", { name: "Full text" }));
    fireEvent.click(within(shown).getByRole("button", { name: APPROVE_AND_START }));
    await waitFor(() => expect(within(shown).getByTestId("project-trust-notice")).toBeInTheDocument());
    expect(within(shown).getAllByTestId("project-trust-field-change")).toHaveLength(1);
  });
});

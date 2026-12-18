import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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

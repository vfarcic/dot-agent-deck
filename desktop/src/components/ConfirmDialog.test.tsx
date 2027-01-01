import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { ConfirmDialog, type ConfirmState } from "./ConfirmDialog";
import type { WorktreeCloseReport } from "../lib/worktreeClose";

const STATE: ConfirmState = {
  title: "Close coder?",
  body: "This sends a stop request to coder. Unsaved terminal work may be interrupted.",
  label: "Close agent",
  busyLabel: "Stopping…",
  action: async () => undefined,
};

/** An overlay already on the stack, standing in for the agent's pane. */
function Page() {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.pane);
  return <div ref={ref} data-testid="page">agent</div>;
}

/* Issue #1709 — the confirmation is on the overlay stack, so it fences the rest of the window. */
describe("ConfirmDialog on the overlay stack", () => {
  /** Scenario: With a confirmation open, the rest of the window is inert, a page it is drawn over included; once it is gone the window is live again. */
  it("fences the window while it is open", () => {
    const { rerender } = render(<><button data-testid="rail">Daemons</button><Page /><ConfirmDialog state={STATE} onClose={vi.fn()} /></>);
    expect(screen.getByTestId("rail")).toHaveAttribute("inert");
    expect(screen.getByTestId("page")).toHaveAttribute("inert");
    expect(screen.getByRole("alertdialog")).not.toHaveAttribute("inert");

    rerender(<><button data-testid="rail">Daemons</button></>);
    expect(screen.getByTestId("rail")).not.toHaveAttribute("inert");
  });

  /** Scenario: while a worktree preview is pending, Cancel remains available but Close waits. Replacing that question ignores its late answer, and a failed preview lets the new close proceed without claiming that a worktree will be kept. */
  it("waits for the worktree hint without applying a cancelled hint to another close", async () => {
    let settle!: (report: WorktreeCloseReport) => void;
    const action = vi.fn(async () => {});
    const first = { ...STATE, action, worktreePreview: () => new Promise<WorktreeCloseReport>((resolve) => { settle = resolve; }) };
    const onClose = vi.fn();
    const { rerender } = render(<ConfirmDialog state={first} onClose={onClose} />);
    const pending = screen.getByRole("button", { name: "Checking worktree…" });
    expect(pending).toBeDisabled();
    fireEvent.click(pending);
    expect(action).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledOnce();
    const second = { ...STATE, title: "Close tester?", action, worktreePreview: async () => { throw new Error("daemon unavailable"); } };
    rerender(<ConfirmDialog state={second} onClose={onClose} />);
    await act(async () => settle({ kept: { path: "/old/dirty", confirmed_dirty: true }, keepWorktree: "/old/dirty" }));
    expect(screen.getByRole("alertdialog")).not.toHaveTextContent("/old/dirty");
    expect(screen.getByRole("button", { name: "Close agent" })).toBeEnabled();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close agent" })));
    expect(action).toHaveBeenCalledOnce();
  });

  /** Scenario: close a team started from a repository. The question says what stays there and shows the command that deletes it; one with nothing left says neither. */
  it("substrate/branches/006: says which branches a team leaves, and how to delete them", async () => {
    const command = "git push https://github.com/acme/widgets --delete \\\n  refs/heads/deck/build/1a2b3c4d/base";
    const left: ConfirmState = { ...STATE, worktreePreview: async () => ({ kept: null, keepWorktree: null, leftBranches: { note: "The team's branches stay.", command } }) };
    const { rerender } = render(<ConfirmDialog state={left} onClose={vi.fn()} />);
    const shown = await screen.findByTestId("left-branches");
    expect(shown).toHaveTextContent("The team's branches stay.");
    expect(shown.querySelector("pre")?.textContent).toBe(command);
    rerender(<ConfirmDialog state={{ ...STATE, worktreePreview: async () => ({ kept: null, keepWorktree: null, leftBranches: null }) }} onClose={vi.fn()} />);
    expect(await screen.findByRole("button", { name: "Close agent" })).toBeEnabled();
    expect(screen.queryByTestId("left-branches")).toBeNull();
  });

  /**
   * Scenario (issues #1958 and #2436): a close whose preview names a worktree
   * the deck can keep shows an unticked "Keep the worktree" checkbox under the
   * preview, beside two buttons; pressing Close with it ticked runs the close
   * with the keep, and closes the confirmation. Without a named worktree — or
   * for a confirmation that cannot keep one — there is no checkbox.
   */
  it("offers the keep-worktree checkbox only when the preview names a worktree to keep", async () => {
    const action = vi.fn(async () => {});
    const offered: ConfirmState = { ...STATE, action, keepWorktree: true, worktreePreview: async () => ({ kept: null, keepWorktree: "/w/unit" }) };
    const onClose = vi.fn();
    const first = render(<ConfirmDialog state={offered} onClose={onClose} />);
    expect(screen.queryByRole("checkbox")).toBeNull();
    const keep = await screen.findByRole("checkbox", { name: "Keep the worktree" });
    expect(keep).not.toBeChecked();
    expect(keep.closest("label")).toHaveAttribute("title", "Keeps /w/unit");
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close agent"]);
    fireEvent.click(keep);
    expect(keep).toBeChecked();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close agent" })));
    expect(action).toHaveBeenCalledExactlyOnceWith({ keepWorktree: true });
    expect(onClose).toHaveBeenCalledOnce();

    first.unmount();

    /* A newer confirmation starts unticked, and an unticked close does not keep. */
    const fresh = vi.fn(async () => {});
    const unticked: ConfirmState = { ...offered, title: "Close tester?", action: fresh };
    const { rerender } = render(<ConfirmDialog state={offered} onClose={onClose} />);
    fireEvent.click(await screen.findByRole("checkbox", { name: "Keep the worktree" }));
    rerender(<ConfirmDialog state={unticked} onClose={onClose} />);
    expect(await screen.findByRole("checkbox", { name: "Keep the worktree" })).not.toBeChecked();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close agent" })));
    expect(fresh).toHaveBeenCalledExactlyOnceWith({ keepWorktree: false });
    rerender(<></>);

    for (const state of [
      { ...STATE, action, keepWorktree: true, worktreePreview: async () => ({ kept: null, keepWorktree: null }) },
      { ...STATE, action, keepWorktree: true, worktreePreview: async () => { throw new Error("daemon unavailable"); } },
      { ...STATE, action, worktreePreview: async () => ({ kept: null, keepWorktree: "/w/unit" }) },
      { ...STATE, action, keepWorktree: true },
    ] satisfies ConfirmState[]) {
      rerender(<ConfirmDialog state={state} onClose={onClose} />);
      await screen.findByRole("button", { name: "Close agent" });
      await act(async () => undefined);
      expect(screen.queryByRole("checkbox")).toBeNull();
      expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close agent"]);
    }
  });

  /**
   * Scenario (issue #2436, PRD #2662): a confirmation with a second close
   * shows three buttons in one row — Cancel, the close and the second close —
   * and fills whichever the opener leads with. Pressing the second close runs
   * nothing and asks its own question in the same dialog, with an unticked
   * keep-worktree box of its own, whose answer its action gets.
   */
  it("offers a second close and leads with the one the opener chose", async () => {
    const action = vi.fn(async () => {});
    const whole = vi.fn(async () => {});
    const state: ConfirmState = { ...STATE, action, keepWorktree: true, worktreePreview: async () => ({ kept: null, keepWorktree: "/w/unit" }) };
    const question: ConfirmState = { ...state, title: "Close the team?", label: "Close all 2 roles", action: whole };
    state.alternative = { label: "Close orchestration", question };
    const onClose = vi.fn();
    const { rerender } = render(<ConfirmDialog state={state} onClose={onClose} />);
    await screen.findByRole("checkbox", { name: "Keep the worktree" });
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close agent", "Close orchestration"]);
    expect(screen.getByRole("button", { name: "Close agent" })).toHaveClass("leads");
    expect(screen.getByRole("button", { name: "Close orchestration" })).not.toHaveClass("leads");

    const led: ConfirmState = { ...state, alternative: { label: "Close orchestration", question, primary: true } };
    rerender(<ConfirmDialog state={led} onClose={onClose} />);
    expect(await screen.findByRole("button", { name: "Close orchestration" })).toHaveClass("leads");
    expect(screen.getByRole("button", { name: "Close agent" })).not.toHaveClass("leads");
    fireEvent.click(await screen.findByRole("checkbox", { name: "Keep the worktree" }));
    fireEvent.click(screen.getByRole("button", { name: "Close orchestration" }));
    expect(whole).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("alertdialog", { name: "Close the team?" })).toHaveFocus();
    const keep = await screen.findByRole("checkbox", { name: "Keep the worktree" });
    expect(keep).not.toBeChecked();
    fireEvent.click(keep);
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Cancel", "Close all 2 roles"]);
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close all 2 roles" })));
    expect(whole).toHaveBeenCalledExactlyOnceWith({ keepWorktree: true });
    expect(action).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledOnce();
  });

  /** Scenario: Confirm runs the action and, once it settles, closes the confirmation it ran for. */
  it("closes once its own action settles", async () => {
    const onClose = vi.fn();
    render(<ConfirmDialog state={STATE} onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Close agent" }));
    await act(async () => undefined);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Press Close agent on a confirmation whose action is slow, then Cancel while it runs; a newer confirmation opens before the old action settles. The old action settling does not close the newer one, whether it opens in a new dialog or in the same one. */
  it("does not let a dismissed action close a newer confirmation", async () => {
    let settle!: () => void;
    const slow: ConfirmState = { ...STATE, action: () => new Promise<void>((resolve) => { settle = resolve; }) };
    const second: ConfirmState = { ...STATE, title: "Close tester?" };
    const onClose = vi.fn();
    const { rerender } = render(<ConfirmDialog state={slow} onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Close agent" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(<></>);
    rerender(<ConfirmDialog state={second} onClose={onClose} />);
    await act(async () => { settle(); });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Close tester?");

    /* The same instance given a newer confirmation directly is not closed either. */
    let settleAgain!: () => void;
    rerender(<ConfirmDialog state={{ ...STATE, action: () => new Promise<void>((resolve) => { settleAgain = resolve; }) }} onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Close agent" }));
    rerender(<ConfirmDialog state={second} onClose={onClose} />);
    await act(async () => { settleAgain(); });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Confirm runs an action the daemon refuses. The dialog stays open and shows the refusal in place of the question: its title, the refusal, one line per thing holding it up and how to proceed anyway, with OK as its only button; OK closes it, and a newer confirmation shows its own question. */
  it("shows a refusal in place of the question until OK (PRD #1790 R10)", async () => {
    const refusal = { title: "Stop refused", summary: "daemon has 1 managed agent(s) running", lines: ["coder — will not come back"], hint: "To stop anyway, run: dot-agent-deck daemon stop --force" };
    const onClose = vi.fn();
    const refused = { ...STATE, action: async () => refusal };
    const { rerender } = render(<ConfirmDialog state={refused} onClose={onClose} />);
    fireEvent.click(screen.getByRole("button", { name: "Close agent" }));
    await act(async () => undefined);
    expect(onClose).not.toHaveBeenCalled();
    const dialog = screen.getByTestId("confirm-refusal");
    expect(dialog).toHaveTextContent("Stop refused");
    expect(dialog).toHaveTextContent(refusal.summary);
    expect(screen.getByRole("listitem")).toHaveTextContent("coder — will not come back");
    expect(dialog).toHaveTextContent(refusal.hint);
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["OK"]);
    fireEvent.click(screen.getByRole("button", { name: "OK" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(<ConfirmDialog state={{ ...STATE }} onClose={onClose} />);
    expect(screen.queryByTestId("confirm-refusal")).toBeNull();
    expect(screen.getByRole("button", { name: "Close agent" })).toBeEnabled();
  });

});

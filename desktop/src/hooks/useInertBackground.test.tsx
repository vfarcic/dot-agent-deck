import { cleanup, render, screen } from "@testing-library/react";
import { useState } from "react";
import { flushSync } from "react-dom";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { OVERLAY_LAYER, useInertBackground, useOverlaySheet } from "./useInertBackground";

let commit: () => void;

function Pane() {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.pane);
  const [, count] = useState(0);
  commit = () => flushSync(() => count((was) => was + 1));
  return (
    <div ref={ref} role="dialog" aria-label="Pane" tabIndex={-1}>
      <button type="button">First</button>
      <button type="button">Second</button>
    </div>
  );
}

/** A sheet under the pane, as Settings is, which `closeSheet` closes while the pane stays open. */
let closeSheet: () => void;
function PaneOverSheet() {
  const [open, setOpen] = useState(true);
  const sheet = useOverlaySheet<HTMLDivElement>(open);
  closeSheet = () => flushSync(() => setOpen(false));
  return (
    <>
      {open && <div ref={sheet} data-testid="sheet" />}
      <Pane />
    </>
  );
}

const named = (name: string) => screen.getByRole("button", { name });
const pane = () => screen.getByRole("dialog", { name: "Pane" });

/** Runs `what` while the focus is on its way: it has left one control, and the next does not have it yet. */
function onTheWay(type: "blur" | "focusout", what: () => void) {
  document.addEventListener(type, () => {
    expect(document.activeElement).toBe(document.body);
    what();
  }, { once: true, capture: true });
}

/** Runs what the hook put off until a move is over: taking the focus back if the move did not arrive. */
const moveIsOver = () => vi.runAllTimers();

beforeEach(() => { vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] }); });
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("an overlay keeps the keyboard focus inside it (issue #3136)", () => {
  /// Scenario: the keyboard focus is on a pane's first button and moves to its second. The pane is drawn again in the moment between the two. The second button has the focus, as the user asked, and keeps it once the move is over; the pane as a whole does not take it.
  test.each(["blur", "focusout"] as const)("a commit during a move inside it (%s) does not take the focus", (type) => {
    render(<Pane />);
    named("First").focus();
    onTheWay(type, () => commit());
    named("Second").focus();
    expect(document.activeElement).toBe(named("Second"));
    moveIsOver();
    expect(document.activeElement).toBe(named("Second"));
  });

  /// Scenario: a sheet is open under the pane, and it closes while the keyboard focus moves from the pane's first button to its second. The second button has the focus and keeps it once the move is over: the sheet's closing does not make the pane forget the move.
  test.each(["blur", "focusout"] as const)("another overlay closing during the move (%s) does not take the focus", (type) => {
    render(<PaneOverSheet />);
    named("First").focus();
    onTheWay(type, () => closeSheet());
    named("Second").focus();
    expect(screen.queryByTestId("sheet")).toBeNull();
    expect(document.activeElement).toBe(named("Second"));
    moveIsOver();
    expect(document.activeElement).toBe(named("Second"));
  });

  /// Scenario: the focus leaves the first button for the second and does not arrive, and the pane is drawn again meanwhile. The pane has the focus a moment later, so the next Tab starts inside it.
  test("a move that never arrives leaves the focus with the pane", () => {
    render(<Pane />);
    named("First").focus();
    named("First").blur();
    named("First").dispatchEvent(new FocusEvent("blur", { relatedTarget: named("Second") }));
    commit();
    expect(document.activeElement).toBe(document.body);
    moveIsOver();
    expect(document.activeElement).toBe(pane());
  });

  /// Scenario: the focus is on no control at all, and the pane is drawn again. The pane takes it at once.
  test("a commit with the focus nowhere gives it to the pane", () => {
    render(<Pane />);
    named("First").focus();
    named("First").blur();
    commit();
    expect(document.activeElement).toBe(pane());
    moveIsOver();
    expect(document.activeElement).toBe(pane());
  });
});

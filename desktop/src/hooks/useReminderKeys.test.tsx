import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState, type ReactElement } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentPermissionDialog } from "../components/AgentPermissionDialog";
import { AntigravityNoticeDialog } from "../components/AntigravityNoticeDialog";
import { StarPromptDialog } from "../components/StarPromptDialog";
import { WHATS_NEW_KEYS_ARM_MS, WhatsNewDialog } from "../components/WhatsNewDialog";
import { NOTICE_KEYS_ARM_MS } from "../lib/antigravityNotice";
import { AGENT_PERMISSION_KEYS_ARM_MS } from "../lib/agentPermissions";
import { STAR_KEYS_ARM_MS } from "../lib/starPrompt";
import { OVERLAY_LAYER, useInertBackground } from "./useInertBackground";

/**
 * PRD #211 — regressions for `useReminderKeys`, the keyboard the Antigravity
 * notice and the star reminder share: the exception to its window-wide fence
 * (an overlay drawn over the reminder), and that
 * reminders shown one after another leave no window listener behind.
 */

/** An agent asking to stop the deck. */
const STOP_REQUEST = { requestId: "0a".repeat(16), key: "stop-deck", paneId: "p-1", paneName: "coder", folder: "/srv/app", askedAt: "2026-12-08T00:00:00Z" };

/** Wait until a reminder's keys choose. */
async function keysReady(dialog: HTMLElement): Promise<void> {
  await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: Math.max(NOTICE_KEYS_ARM_MS, STAR_KEYS_ARM_MS) * 5 });
}

/** An overlay drawn over the reminder, with a field of its own that takes keys. */
function Above({ onKey }: { onKey: (key: string) => void }) {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.dialog);
  return <div ref={ref} data-testid="above"><input data-testid="above-field" onKeyDown={(event) => onKey(event.key)} /></div>;
}

describe("a reminder's keyboard", () => {
  /** Scenario: the Antigravity notice is open and armed, and another dialog is drawn over it. The user types `d`, `l` and `Escape` into that dialog's field: each reaches the field, and the notice makes no choice. */
  it("leaves its keys to an overlay drawn over it", async () => {
    const onChoose = vi.fn();
    const onKey = vi.fn();
    function Host() {
      const [covered, setCovered] = useState(false);
      return <>
        <AntigravityNoticeDialog onChoose={onChoose} />
        <button data-testid="cover" onClick={() => setCovered(true)}>cover</button>
        {covered && <Above onKey={onKey} />}
      </>;
    }
    render(<Host />);
    const dialog = screen.getByRole("alertdialog");
    await keysReady(dialog);
    fireEvent.click(screen.getByTestId("cover"), { detail: 1 });
    const field = screen.getByTestId("above-field");
    for (const key of ["d", "l", "Escape"]) fireEvent.keyDown(field, { key });
    expect(onKey.mock.calls.map(([key]) => key)).toEqual(["d", "l", "Escape"]);
    expect(onChoose).not.toHaveBeenCalled();
  });

  describe("while the user goes on typing or clicking", () => {
    afterEach(() => { vi.useRealTimers(); });

    /** Each dialog that opens by itself with these keys, a key that answers it, and its wait. */
    const dialogs: [string, (onChoose: () => void) => ReactElement, string, number][] = [
      ["the star reminder", (onChoose) => <StarPromptDialog onChoose={onChoose} />, "d", STAR_KEYS_ARM_MS],
      ["the Antigravity notice", (onChoose) => <AntigravityNoticeDialog onChoose={onChoose} />, "d", NOTICE_KEYS_ARM_MS],
      ["What's new", (onChoose) => <WhatsNewDialog notes={{ running: "0.52.0", since: "0.51.0", releases: [] }} onDismiss={onChoose} />, "Escape", WHATS_NEW_KEYS_ARM_MS],
    ];

    /** Scenario: the dialog opens while the user types a key every 100 ms, the last one a key that answers it, well after its first moment on screen. Nothing is chosen; after a pause that key chooses. */
    it.each(dialogs)("%s takes no key until the typing pauses", (_, dialogOf, answer, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      for (const key of ["b", "u", "i", "x", answer]) {
        act(() => { vi.advanceTimersByTime(100); });
        fireEvent.keyDown(window, { key });
      }
      expect(onChoose).not.toHaveBeenCalled();
      act(() => { vi.advanceTimersByTime(armMs); });
      fireEvent.keyDown(window, { key: answer });
      expect(onChoose).toHaveBeenCalledOnce();
    });

    /** Scenario: the dialog opens under the pointer while the user clicks every 300 ms, each a click of its own. None of the clicks on its button chooses; after a pause a click does. */
    it.each(dialogs)("%s takes no click until the clicking pauses", (_, dialogOf, _answer, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      const button = screen.getAllByRole("button")[0];
      for (let click = 0; click < 4; click += 1) {
        act(() => { vi.advanceTimersByTime(armMs - 100); });
        fireEvent.click(button, { detail: 1 });
      }
      expect(onChoose).not.toHaveBeenCalled();
      act(() => { vi.advanceTimersByTime(armMs); });
      fireEvent.click(button, { detail: 1 });
      expect(onChoose).toHaveBeenCalledOnce();
    });
  });

  describe("a press held while it arms", () => {
    afterEach(() => { vi.useRealTimers(); });

    const dialogs: [string, (onChoose: () => void) => ReactElement, number][] = [
      ["the star reminder", (onChoose) => <StarPromptDialog onChoose={onChoose} />, STAR_KEYS_ARM_MS],
      ["the Antigravity notice", (onChoose) => <AntigravityNoticeDialog onChoose={onChoose} />, NOTICE_KEYS_ARM_MS],
      ["What's new", (onChoose) => <WhatsNewDialog notes={{ running: "0.52.0", since: "0.51.0", releases: [] }} onDismiss={onChoose} />, WHATS_NEW_KEYS_ARM_MS],
      ["the stop question", (onChoose) => <AgentPermissionDialog request={STOP_REQUEST} onAnswer={onChoose} onDismiss={onChoose} />, AGENT_PERMISSION_KEYS_ARM_MS],
    ];
    const cases = dialogs.flatMap(([name, dialogOf, armMs]) => (["Space", "pointer"] as const).map((how) => [name, how, dialogOf, armMs] as const));

    /** Scenario: Enter goes down before the dialog takes an answer and the window loses focus, so its release never arrives. A Space pressed on the last button once the dialog takes an answer chooses. */
    it.each(dialogs)("%s: a release the window never saw blocks no later key", (_name, dialogOf, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      const button = screen.getAllByRole("button").at(-1)!;
      fireEvent.keyDown(button, { key: "Enter" });
      fireEvent.blur(window);
      act(() => { vi.advanceTimersByTime(armMs); });
      fireEvent.keyDown(button, { key: " " });
      fireEvent.keyUp(button, { key: " " });
      fireEvent.click(button, { detail: 0 });
      expect(onChoose).toHaveBeenCalledOnce();
    });

    /** Scenario: Cmd+Enter is pressed before the dialog takes an answer, and only the release of Cmd arrives, as on macOS. A Space pressed on the last button once the dialog takes an answer chooses. */
    it.each(dialogs)("%s: an Enter let go under Command blocks no later key", (_name, dialogOf, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      const button = screen.getAllByRole("button").at(-1)!;
      fireEvent.keyDown(button, { key: "Meta", metaKey: true });
      fireEvent.keyDown(button, { key: "Enter", metaKey: true });
      fireEvent.keyUp(button, { key: "Meta" });
      act(() => { vi.advanceTimersByTime(armMs); });
      fireEvent.keyDown(button, { key: " " });
      fireEvent.keyUp(button, { key: " " });
      fireEvent.click(button, { detail: 0 });
      expect(onChoose).toHaveBeenCalledOnce();
    });

    /** Scenario: Space goes down on the last button before the dialog takes an answer, Command is tapped while it is down, and Space is let go after the dialog takes an answer. Nothing is chosen. */
    it.each(dialogs)("%s: tapping Command does not let a held Space choose", (_name, dialogOf, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      const button = screen.getAllByRole("button").at(-1)!;
      fireEvent.keyDown(button, { key: " " });
      fireEvent.keyDown(button, { key: "Meta", metaKey: true });
      fireEvent.keyUp(button, { key: "Meta" });
      act(() => { vi.advanceTimersByTime(armMs); });
      fireEvent.keyUp(button, { key: " " });
      fireEvent.click(button, { detail: 0 });
      expect(onChoose).not.toHaveBeenCalled();
    });

    /** Scenario: Space, or the mouse button, goes down on the dialog's last button before it takes an answer and is let go after it does: nothing is chosen. The same press begun after that chooses at once. */
    it.each(cases)("%s: %s let go after it arms chooses nothing", (_name, how, dialogOf, armMs) => {
      vi.useFakeTimers();
      const onChoose = vi.fn();
      render(dialogOf(onChoose));
      const button = screen.getAllByRole("button").at(-1)!;
      const hold = () => (how === "Space" ? fireEvent.keyDown(button, { key: " " }) : fireEvent.pointerDown(button));
      const release = () => {
        if (how === "Space") fireEvent.keyUp(button, { key: " " });
        else fireEvent.pointerUp(button);
        fireEvent.click(button, { detail: how === "Space" ? 0 : 1 });
      };
      hold();
      act(() => { vi.advanceTimersByTime(armMs); });
      expect(button).not.toHaveAttribute("aria-disabled");
      release();
      expect(onChoose).not.toHaveBeenCalled();

      act(() => { vi.advanceTimersByTime(50); });
      hold();
      release();
      expect(onChoose).toHaveBeenCalledOnce();
    });
  });

  describe("its window listeners", () => {
    /** The capture-phase keydown and keyup listeners on `window` now, kept by wrapping its add and remove. */
    const capture = { keydown: new Set<EventListenerOrEventListenerObject>(), keyup: new Set<EventListenerOrEventListenerObject>() };
    const isCapture = (options?: boolean | AddEventListenerOptions | EventListenerOptions) => (typeof options === "boolean" ? options : options?.capture === true);

    afterEach(() => {
      vi.restoreAllMocks();
      capture.keydown.clear();
      capture.keyup.clear();
    });

    /** Scenario: the Antigravity notice and the star reminder each open and are answered with `l`, twice in turn. Each one on screen adds one capture keydown and one capture keyup listener to the window, each answer takes them away again, and once all four are gone a window shortcut gets its key. */
    it("leaves none behind across reminders shown one after another", async () => {
      const add = window.addEventListener.bind(window);
      const remove = window.removeEventListener.bind(window);
      vi.spyOn(window, "addEventListener").mockImplementation((type, listener, options) => {
        if ((type === "keydown" || type === "keyup") && isCapture(options)) capture[type].add(listener);
        add(type, listener, options);
      });
      vi.spyOn(window, "removeEventListener").mockImplementation((type, listener, options) => {
        if ((type === "keydown" || type === "keyup") && isCapture(options)) capture[type].delete(listener);
        remove(type, listener, options);
      });
      const counts = () => [capture.keydown.size, capture.keyup.size];

      const order = ["notice", "star", "notice", "star"] as const;
      function Host() {
        const [at, setAt] = useState(0);
        const next = () => setAt((value) => value + 1);
        if (order[at] === "notice") return <AntigravityNoticeDialog onChoose={next} />;
        if (order[at] === "star") return <StarPromptDialog onChoose={next} />;
        return <p data-testid="none">none</p>;
      }

      const baseline = counts();
      render(<Host />);
      for (const shown of order) {
        const dialog = screen.getByRole("alertdialog");
        expect(dialog.dataset.testid === "star-prompt-dialog", shown).toBe(shown === "star");
        expect(counts(), `${shown} on screen`).toEqual([baseline[0] + 1, baseline[1] + 1]);
        await keysReady(dialog);
        fireEvent.keyDown(dialog, { key: "l" });
      }
      expect(screen.getByTestId("none")).toBeVisible();
      expect(counts(), "after the last answer").toEqual(baseline);

      const shortcut = vi.fn();
      window.addEventListener("keydown", shortcut);
      try {
        fireEvent.keyDown(document.body, { key: "?" });
        expect(shortcut).toHaveBeenCalledOnce();
      } finally {
        window.removeEventListener("keydown", shortcut);
      }
    });
  });
});

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import type { AgentPageEvent, AgentPageNative } from "../lib/agentPage";
import { FleetControlUnanswered } from "../lib/bridge";
import { createFleetPressStore } from "../lib/fleetPresses";
import { BriefShell, briefRuntime } from "../test/briefView";
import { fleetViews, messagesWith } from "../test/fleetView";

const pages = vi.hoisted(() => ({
  listeners: new Set<(event: AgentPageEvent) => void>(),
  native: { open: vi.fn(), setBounds: vi.fn(), setVisible: vi.fn(), close: vi.fn(), subscribe: vi.fn(), tell: vi.fn(), update: vi.fn(), focus: vi.fn() },
}));
vi.mock("../lib/agentPageNative", () => ({ createAgentPageNative: () => pages.native as unknown as AgentPageNative }));

const FORM = '<section id="ask"><input id="typed"></section><button id="ship" data-fleet-prompt="Ship it" data-fleet-decision="release">Ship</button><script>/* a form */</script>';

beforeEach(() => {
  vi.clearAllMocks();
  pages.listeners.clear();
  let serial = 0;
  for (const call of Object.values(pages.native)) call.mockResolvedValue(undefined);
  pages.native.open.mockImplementation(async () => `v${++serial}`);
  pages.native.update.mockResolvedValue(true);
  pages.native.subscribe.mockImplementation(async (listener: (event: AgentPageEvent) => void) => { pages.listeners.add(listener); return () => { pages.listeners.delete(listener); }; });
  window.localStorage.clear();
  vi.stubGlobal("matchMedia", vi.fn((media: string) => ({ matches: false, media, addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn() })));
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal("isTauri", true);
});
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(20); });

/** The Brief of an agent whose view is `components`, with a page's scripts able to speak. */
async function brief(components: Record<string, unknown>[] = [{ id: "page", component: "ScriptPage", html: FORM }], send = vi.fn(async (_control: { text: string }) => undefined)) {
  vi.useFakeTimers();
  /* As in the app, the presses outlive the views. */
  const fleetPresses = createFleetPressStore();
  const runtimeOf = (list: Record<string, unknown>[], revision: number) => {
    const views = fleetViews(messagesWith(list as never));
    Object.assign(views.dispatchers[0].view!, { catalogVersion: 4, revision, viewId: `view-${revision}` });
    return Object.assign(briefRuntime(views), { mode: "live", sendFleetControl: send, fleetPresses });
  };
  const drawn = render(<BriefShell runtime={runtimeOf(components, 7)} />);
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  await settle();
  const question = () => screen.queryByRole("dialog", { name: /asks to/ });
  return {
    send, question,
    async next(list: Record<string, unknown>[], revision: number) { drawn.rerender(<BriefShell runtime={runtimeOf(list, revision)} />); await settle(); },
    async says(message: Record<string, unknown>) {
      await act(async () => { for (const listener of [...pages.listeners]) listener({ pageId: `v${pages.native.open.mock.calls.length}`, kind: "message", message: JSON.stringify(message) }); });
      await settle();
    },
    async press(name: string) {
      await act(async () => { await vi.advanceTimersByTimeAsync(600); });
      await act(async () => { fireEvent.click(within(question()!).getByRole("button", { name })); });
      await settle();
    },
    answers: () => pages.native.tell.mock.calls.map(([, told]) => told as { type: string; status?: string; reason?: string }).filter(({ type }) => type === "answer"),
    shown: () => pages.native.setVisible.mock.calls.at(-1)?.[1] as boolean | undefined,
  };
}

function Covering() {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.dialog);
  return <div ref={ref} role="dialog" aria-label="An app dialog" />;
}

describe("desktop/agent-page — a page with scripts in the Brief", () => {
  /// Scenario: a form in a page asks to send a typed text. Nothing goes out until the user presses Send in the deck's question; then exactly that text goes to the page's agent, and the page hears that it was sent.
  it("sends a form's text once the user confirms it", async () => {
    const app = await brief();
    await app.says({ type: "send", id: 1, text: "Roll out to 10%", decision: "share" });
    expect(app.question()!.textContent).toContain("Roll out to 10%");
    expect(app.send).not.toHaveBeenCalled();
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(1);
    expect(app.send.mock.calls[0][0]).toMatchObject({ text: "Roll out to 10%", sourceComponentId: "page", viewId: "view-7" });
    expect(app.answers()).toEqual([{ type: "answer", id: 1, status: "sent" }]);
  });

  /// Scenario: the deck's answer to a form's text is lost, so it may have arrived. The page asks to send the same text again, in that view and in the agent's next one, and the user confirms: nothing goes out a second time.
  it("does not send a form's text twice while the first may still arrive", async () => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new FleetControlUnanswered("no answer"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%" });
    await app.press("Send");
    expect(send).toHaveBeenCalledTimes(1);
    expect(app.answers().at(-1)?.reason).toMatch(/^Not confirmed/);
    await app.press("Cancel");
    for (const revision of [7, 8]) {
      if (revision === 8) await app.next([{ id: "page", component: "ScriptPage", html: FORM.replace("<input", "<p>New</p><input") }], 8);
      await app.says({ type: "send", id: revision, text: "Roll out to 10%" });
      await app.press("Send");
      expect(send, `revision ${revision}`).toHaveBeenCalledTimes(1);
      expect(app.answers().at(-1)).toMatchObject({ status: "refused", reason: expect.stringMatching(/^Nothing was sent/) });
      await app.press("Cancel");
    }
  });

  /// Scenario: the agent sends the page's next version, under a new view id and revision. It is merged into the open native view, which is neither closed nor opened anew.
  it("keeps the open page across the agent's versions", async () => {
    const app = await brief();
    const html = FORM.replace("<input", "<p>Two</p><input");
    await app.next([{ id: "page", component: "ScriptPage", html }], 8);
    expect(pages.native.update).toHaveBeenCalledWith("v1", html);
    expect(pages.native.open).toHaveBeenCalledTimes(1);
    expect(pages.native.close).not.toHaveBeenCalled();
  });

  /// Scenario: the user goes to Terminal and back, and then a dialog of the app opens over the pane. The native view, which would cover both, is hidden each time and stays open.
  it("hides the page behind Terminal and under a dialog", async () => {
    const app = await brief();
    expect(app.shown()).toBe(true);
    fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
    await settle();
    expect(app.shown()).toBe(false);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    await settle();
    expect(app.shown()).toBe(true);
    const dialog = render(<Covering />);
    await settle();
    expect(app.shown()).toBe(false);
    dialog.unmount();
    await settle();
    expect(app.shown()).toBe(true);
    expect(pages.native.open).toHaveBeenCalledTimes(1);
  });

  /// Scenario: a page asks to open a pull request the deck has not checked. The user agrees, and the deck's own question says why nothing was opened.
  it("opens a deck target only from the deck's own fact", async () => {
    const app = await brief();
    await app.says({ type: "open", address: "pr:4242" });
    await app.press("Open");
    expect(app.question()!.textContent).toContain("Nothing was opened");
  });

  /// Scenario: an agent sends a page with scripts beside a text. The text is drawn in an area of its own, and the page beside that area, in none that scrolls.
  it("puts the other components in an area of their own", async () => {
    await brief([{ id: "note", component: "Text", text: "Beside the page" }, { id: "page", component: "ScriptPage", html: FORM }]);
    const area = document.querySelector(".fleet-beside")!;
    expect(area.textContent).toBe("Beside the page");
    expect(area.querySelector(".agent-page")).toBeNull();
    expect(document.querySelector(".fleet-surface > .fleet-page .agent-page")).not.toBeNull();
    expect(pages.native.open).toHaveBeenCalledTimes(1);
  });
});

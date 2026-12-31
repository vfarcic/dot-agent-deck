import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentPageEvent } from "./agentPage";
import { createAgentPageNative } from "./agentPageNative";

const BOUNDS = { x: 1, y: 2, width: 3, height: 4 };
const READY: AgentPageEvent = { pageId: "7", kind: "message", message: '{"type":"ready"}' };

afterEach(() => document.documentElement.removeAttribute("data-theme"));

/** The adapter over stand-ins for Tauri's two calls, and what it asked of the crate. */
async function native(beforeOpened?: AgentPageEvent) {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  let handler!: (event: { payload: AgentPageEvent }) => void;
  const heard: AgentPageEvent[] = [];
  const views = createAgentPageNative(async () => ({
    invoke: async <T,>(command: string, args: Record<string, unknown> = {}) => {
      calls.push({ command: command.replace("desktop_agent_page_", ""), args });
      if (command.endsWith("_open") && beforeOpened) handler({ payload: beforeOpened });
      return (command.endsWith("_open") ? "7" : undefined) as T;
    },
    listen: async <T,>(name: string, listener: (event: { payload: T }) => void) => {
      expect(name).toBe("desktop://agent-page");
      handler = listener as unknown as typeof handler;
      return () => undefined;
    },
  }));
  await views.subscribe((event) => heard.push(event));
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  return { views, calls, heard, settle, emit: (payload: AgentPageEvent) => handler({ payload }), told: () => calls.filter(({ command }) => command === "tell").map(({ args }) => JSON.parse(args.message as string) as Record<string, unknown>) };
}

describe("desktop/agent-page — the native views, through the app's commands", () => {
  /// Scenario: open a page, move it several times at once, hide it, show it and close it. The crate gets the agent's HTML with the deck's parts in it, then the calls in the order they were made with only the latest place.
  it("desktop/agent-page/022: calls about a page arrive in order", async () => {
    const { views, calls, settle } = await native();
    const id = await views.open({ html: "<p>Hi</p><script>run()</script>", bounds: BOUNDS });
    expect(id).toBe("7");
    expect(calls[0]).toMatchObject({ command: "open", args: { bounds: BOUNDS } });
    expect(calls[0].args.html).toMatch(/^<!doctype html>\n<html[^>]*><head><script data-deck="send">[\s\S]*run\(\)[\s\S]*<script data-deck="bridge">/);
    for (const x of [10, 20, 30]) void views.setBounds(id, { ...BOUNDS, x });
    void views.setVisible(id, false);
    void views.setVisible(id, true);
    await views.close(id);
    await settle();
    expect(calls.slice(1).map(({ command, args }) => [command, args.bounds ?? args.visible ?? null])).toEqual([
      ["set_bounds", { ...BOUNDS, x: 30 }], ["set_visible", false], ["set_visible", true], ["close", null],
    ]);
  });

  /// Scenario: the agent sends another version, and the user changes the app's theme, before and after the page says that it listens. The page is told each version once, from the one it has, and only from then on; a version with other scripts is left for a new view.
  it.each([["after the open", undefined], ["during it", READY]])("desktop/agent-page/022: versions and themes are merged once the page listens, %s", async (_when, early) => {
    document.documentElement.setAttribute("data-theme", "light");
    const { views, told, emit, settle } = await native(early);
    const id = await views.open({ html: "<p>One</p><script>run()</script>", bounds: BOUNDS });
    expect(await views.update!(id, "<p>Two</p><script>run()</script>")).toBe(true);
    await settle();
    expect(told()).toHaveLength(early ? 1 : 0);
    if (!early) emit(READY);
    await settle();
    expect(told()).toHaveLength(1);
    expect(told()[0].before).toContain("One</p>");
    expect(told()[0].html).toContain("Two</p>");
    document.documentElement.setAttribute("data-theme", "dark");
    await settle();
    expect(told()).toHaveLength(2);
    expect(told()[1].before).toBe(told()[0].html);
    expect(told()[1].html).toContain("deck-dark");
    expect(await views.update!(id, "<p>Two</p><script>other()</script>")).toBe(false);
    await views.close(id);
    document.documentElement.setAttribute("data-theme", "light");
    await settle();
    expect(told()).toHaveLength(2);
  });

  /// Scenario: a page over the size limit is opened. It is refused with the limit in words, and never reaches the crate.
  it("desktop/agent-page/022: a page over the size limit is not opened", async () => {
    const { views, calls } = await native();
    await expect(views.open({ html: "x".repeat(131073), bounds: BOUNDS })).rejects.toMatchObject({ kind: "failed", detail: expect.stringContaining("128 KiB") });
    expect(calls).toEqual([]);
  });

  /// Scenario: the page ends. Later calls about it go nowhere, and a listener still hears that it ended.
  it("desktop/agent-page/022: nothing is asked of a page that is over", async () => {
    const { views, calls, heard, emit, settle } = await native();
    const id = await views.open({ html: "<script></script>", bounds: BOUNDS });
    emit({ pageId: id, kind: "ended", reason: "crashed" });
    await views.setVisible(id, true);
    await views.tell!(id, { type: "answer", id: 1, status: "sent" });
    await settle();
    expect(calls).toHaveLength(1);
    expect(heard).toHaveLength(1);
    expect(vi.isMockFunction(views.open)).toBe(false);
  });
});

const SOURCES = import.meta.glob<string>("../**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true });

/// Scenario: read every source file of the app. None imports a library that only pages may load, so none of them can be in the app's own bundle.
it("desktop/agent-page/022: the pages' libraries stay out of the app's bundle", () => {
  expect(Object.keys(SOURCES).length).toBeGreaterThan(100);
  const imports = /(?:from|import|require)\s*\(?\s*["'](?:mermaid|chart\.js|d3)(?:\/[^"']*)?["']/;
  expect(imports.test('import * as d3 from "d3"')).toBe(true);
  expect(Object.entries(SOURCES).filter(([, source]) => imports.test(source.replace(`'import * as d3 from "d3"'`, ""))).map(([file]) => file)).toEqual([]);
});

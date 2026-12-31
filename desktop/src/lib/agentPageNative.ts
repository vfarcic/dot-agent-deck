/*
 * PRD #3038 — the native views of pages with scripts, as the app's commands
 * give them (`desktop/src-tauri/src/agent_page.rs`): what `AgentPageHost` is
 * handed in the desktop app.
 */

import { agentPageAsk, type AgentPageBounds, type AgentPageEvent, type AgentPageNative, type AgentPageTold } from "./agentPage";
import { agentPageDocument, agentPageScripts } from "./agentPageDocument";
import { FLEET_PAGE_MAX_BYTES, fleetPageDark, fleetPageTheme, fleetPageTooLarge, type FleetPageTheme } from "./fleetPage";

const AGENT_PAGE_EVENT = "desktop://agent-page";

/** The two calls of Tauri's this uses, so a test can stand in for them. */
export interface AgentPageCalls {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  listen<T>(event: string, handler: (event: { payload: T }) => void): Promise<() => void>;
}

async function tauri(): Promise<AgentPageCalls> {
  const [{ invoke }, { listen }] = await Promise.all([import("@tauri-apps/api/core"), import("@tauri-apps/api/event")]);
  return { invoke, listen };
}

/** One open view. */
interface Open {
  /** The agent's HTML, and the theme it is drawn in. */
  html: string;
  theme: FleetPageTheme;
  /** The version the document in the view is, and the scripts it has. */
  holds: string;
  scripts: string;
  /** The page's bridge has said that it listens. */
  ready: boolean;
  /** The calls about this view, one after another: two sent at once may arrive the wrong way round. */
  calls: Promise<unknown>;
  /** The place it is to have, not sent yet. */
  bounds?: AgentPageBounds;
}

/** Calls `changed` when the app is drawn in its other theme. Answers how to stop. */
function onTheme(changed: () => void): () => void {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  const system = window.matchMedia?.("(prefers-color-scheme: dark)");
  system?.addEventListener("change", changed);
  return () => {
    observer.disconnect();
    system?.removeEventListener("change", changed);
  };
}

export function createAgentPageNative(load: () => Promise<AgentPageCalls> = tauri): AgentPageNative {
  let loaded: Promise<AgentPageCalls> | undefined;
  const calls = () => (loaded ??= load());
  const views = new Map<string, Open>();
  /** The pages that said they listen before the call that opened them was answered. */
  const early = new Set<string>();
  let stopTheme: (() => void) | undefined;

  const call = (pageId: string, command: string, args: () => Record<string, unknown> | undefined): Promise<void> => {
    const view = views.get(pageId);
    if (view === undefined) return Promise.resolve();
    const made = view.calls.then(async () => {
      const given = args();
      if (given !== undefined) await (await calls()).invoke(`desktop_agent_page_${command}`, { pageId, ...given });
    });
    view.calls = made.catch(() => undefined);
    return made;
  };
  const tell = (pageId: string, told: AgentPageTold) => call(pageId, "tell", () => ({ message: JSON.stringify(told) }));

  /** Brings the document in the view to the version it should be. */
  const merge = (pageId: string, view: Open) => {
    if (!view.ready) return;
    const next = agentPageDocument(view.html, view.theme, true);
    if (next === view.holds) return;
    const before = view.holds;
    view.holds = next;
    tell(pageId, { type: "page", before, html: next }).catch(() => undefined);
  };
  const forget = (pageId: string) => {
    views.delete(pageId);
    if (views.size > 0) return;
    stopTheme?.();
    stopTheme = undefined;
  };
  const follow = () => {
    for (const [pageId, view] of views) {
      if (view.theme.dark === fleetPageDark()) continue;
      view.theme = fleetPageTheme();
      merge(pageId, view);
    }
  };
  const hear = (event: AgentPageEvent) => {
    const { pageId, kind } = event;
    if (kind === "ended" || kind === "not-ended") {
      early.delete(pageId);
      forget(pageId);
    } else if (kind === "message" && agentPageAsk(event.message)?.kind === "ready") {
      const view = views.get(pageId);
      if (view === undefined) early.add(pageId);
      else if (!view.ready) {
        view.ready = true;
        merge(pageId, view);
      }
    }
  };

  return {
    async open({ html, bounds }) {
      if (fleetPageTooLarge(html)) throw { kind: "failed", detail: `Its HTML is over the size limit of ${FLEET_PAGE_MAX_BYTES / 1024} KiB.` };
      const theme = fleetPageTheme();
      const pageId = await (await calls()).invoke<string>("desktop_agent_page_open", { html: agentPageDocument(html, theme), bounds });
      views.set(pageId, { html, theme, holds: agentPageDocument(html, theme, true), scripts: agentPageScripts(html), ready: early.delete(pageId), calls: Promise.resolve() });
      stopTheme ??= onTheme(follow);
      follow();
      return pageId;
    },
    setBounds(pageId, bounds) {
      const view = views.get(pageId);
      if (view === undefined) return Promise.resolve();
      const waiting = view.bounds !== undefined;
      view.bounds = bounds;
      if (waiting) return Promise.resolve();
      return call(pageId, "set_bounds", () => {
        const latest = view.bounds;
        view.bounds = undefined;
        return { bounds: latest };
      });
    },
    setVisible: (pageId, visible) => call(pageId, "set_visible", () => ({ visible })),
    focus: (pageId) => call(pageId, "focus", () => ({})),
    tell,
    async update(pageId, html) {
      const view = views.get(pageId);
      if (view === undefined || fleetPageTooLarge(html) || agentPageScripts(html) !== view.scripts) return false;
      view.html = html;
      merge(pageId, view);
      return true;
    },
    close(pageId) {
      const closed = call(pageId, "close", () => ({}));
      forget(pageId);
      return closed;
    },
    async subscribe(listener) {
      return (await calls()).listen<AgentPageEvent>(AGENT_PAGE_EVENT, ({ payload }) => {
        hear(payload);
        listener(payload);
      });
    },
  };
}

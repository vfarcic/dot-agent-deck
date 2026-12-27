/*
 * PRD #3038 — a page with scripts that is over or closed while its process runs
 * on. The app keeps trying to end it, and says so for as long as it runs, also
 * once the place the page was shown in is gone.
 */

import { useCallback, useEffect, useState } from "react";

import type { AgentPageEvent, AgentPageNative } from "./agentPage";
import { createAgentPageNative } from "./agentPageNative";

/** What the app says while the processes of `pages` closed pages run on. */
export function agentPageLeftText(pages: number): string | undefined {
  if (pages === 0) return undefined;
  if (pages === 1) return "DOT Deck closed a page but could not stop it, so it may still be running. It keeps trying.";
  return `DOT Deck closed ${pages} pages but could not stop them, so they may still be running. It keeps trying.`;
}

/** Nothing where there are no native views, as in a browser. */
const appNative = () => (window.__TAURI_INTERNALS__ ? createAgentPageNative() : undefined);

/** What to say of such pages now, until the user closes the notice or another one is left. */
export function useAgentPageLeft(create: () => Pick<AgentPageNative, "subscribe"> | undefined = appNative): { text?: string; dismiss: () => void } {
  const [left, setLeft] = useState<{ pages: ReadonlySet<string>; dismissed: boolean }>({ pages: new Set(), dismissed: false });
  useEffect(() => {
    let over = false;
    let stop: (() => void) | undefined;
    const hear = ({ pageId, kind }: AgentPageEvent) => {
      if (kind !== "still-running" && kind !== "gone") return;
      setLeft((was) => {
        if (was.pages.has(pageId) === (kind === "still-running")) return was;
        const pages = new Set(was.pages);
        if (kind === "gone") pages.delete(pageId);
        else pages.add(pageId);
        return { pages, dismissed: was.dismissed && kind === "gone" };
      });
    };
    create()?.subscribe(hear).then((unsubscribe) => {
      if (over) unsubscribe();
      else stop = unsubscribe;
    }, () => undefined);
    return () => {
      over = true;
      stop?.();
    };
  }, [create]);
  const dismiss = useCallback(() => setLeft((was) => ({ ...was, dismissed: true })), []);
  return { text: left.dismissed ? undefined : agentPageLeftText(left.pages.size), dismiss };
}

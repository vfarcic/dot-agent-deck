/*
 * PRD #3038 — the app's one adapter to the native views of pages with scripts.
 * One, because it keeps what it knows of each open view: a second one would
 * not know the pages the first opened.
 */

import type { AgentPageNative } from "./agentPage";
import { createAgentPageNative } from "./agentPageNative";

let native: AgentPageNative | undefined;

/** `undefined` where there are no native views, as in a browser. */
export function appAgentPageNative(): AgentPageNative | undefined {
  if (!window.__TAURI_INTERNALS__) return undefined;
  return (native ??= createAgentPageNative());
}

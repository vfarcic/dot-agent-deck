import type { ComponentType } from "react";
import { expect, vi } from "vitest";

/** Test-facing contract for the native boundary; no Tauri or native view is mocked globally. */
export interface AgentPageBounds { x: number; y: number; width: number; height: number }
export interface AgentPageRequest { text: string; decision?: string }
export type AgentPageSendResult = { ok: true } | { ok: false; reason: string };
export type AgentPageSendCallback = (request: AgentPageRequest) => Promise<AgentPageSendResult>;
export type AgentPageEndReason = "unresponsive" | "flooded" | "message-too-long" | "too-much-memory" | "crashed" | "unprotected";
export type AgentPageEvent =
  | { pageId: string; kind: "loaded" }
  | { pageId: string; kind: "message"; message: string }
  | { pageId: string; kind: "ended" | "not-ended"; reason: AgentPageEndReason; detail?: string };

export interface AgentPageNative {
  open(page: { html: string; bounds: AgentPageBounds }): Promise<string>;
  setBounds(pageId: string, bounds: AgentPageBounds): Promise<void>;
  setVisible(pageId: string, visible: boolean): Promise<void>;
  close(pageId: string): Promise<void>;
  subscribe(listener: (event: AgentPageEvent) => void): Promise<() => void>;
}

export interface AgentPageSendProps {
  request: AgentPageRequest;
  onSend: AgentPageSendCallback;
  onCancel(): void;
}

export interface AgentPageHostProps {
  page: { key: string; html: string };
  visible: boolean;
  /** An app dialog or menu covers the native view. */
  obscured: boolean;
  native: AgentPageNative;
  onSend: AgentPageSendCallback;
}

// Discover the real modules, without an executable production stub or a mock
// implementation. Missing modules fail each collected test explicitly rather
// than aborting suite collection. The coder can replace these loaders with
// ordinary imports after adding the modules; the interfaces above fix the API.
const modules = import.meta.glob([
  "../lib/agentPage.ts",
  "../components/AgentPageHost.tsx",
  "../components/AgentPageSend.tsx",
]);

async function load(path: string, name: string): Promise<unknown> {
  const module = modules[path];
  expect(module, `${path} is missing: implement ${name} to exercise this behavior`).toBeTypeOf("function");
  const exports = await module() as Record<string, unknown>;
  expect(exports[name], `${path} must export ${name}`).toBeDefined();
  return exports[name];
}

export async function pageHasScripts(): Promise<(html: string) => boolean> {
  return await load("../lib/agentPage.ts", "agentPageHasScripts") as (html: string) => boolean;
}

export async function sendPanel(): Promise<ComponentType<AgentPageSendProps>> {
  return await load("../components/AgentPageSend.tsx", "AgentPageSend") as ComponentType<AgentPageSendProps>;
}

export async function pageHost(): Promise<ComponentType<AgentPageHostProps>> {
  return await load("../components/AgentPageHost.tsx", "AgentPageHost") as ComponentType<AgentPageHostProps>;
}

/** Gives a page's place a size, as jsdom lays nothing out and a place of no size shows no page. For `beforeEach`, which takes the answer as its clean-up. */
export function pageRoom(): () => void {
  const real = Element.prototype.getBoundingClientRect;
  const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    return this.closest(".agent-page") ? DOMRect.fromRect({ width: 640, height: 360 }) : real.call(this);
  });
  return () => spy.mockRestore();
}

/** A raw native Message(String), not a trusted user action. */
export function sendEvent(pageId: string, request: AgentPageRequest): AgentPageEvent {
  return { pageId, kind: "message", message: JSON.stringify({ type: "send", ...request }) };
}

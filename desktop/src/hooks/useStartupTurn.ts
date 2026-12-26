/**
 * The one rule for the prompts that open by themselves over the app — the
 * startup notice, the Antigravity notice, What's new, the trust review a deck asks for and the
 * star reminder: at most one opens at a time, in {@link ORDER}, and one that
 * waits opens once the one on screen is answered.
 *
 * **Why the overlay stack is not enough.** Each gate also waits for an empty
 * stack (`useInertBackground.ts`), but a dialog is on the stack only after it
 * is drawn. Two prompts whose answers arrived in the same instant were drawn
 * in one render, each reading the stack as empty. So a prompt asks first: a
 * layout effect records that it is ready, and it is drawn on the render that
 * follows, before the browser paints, when every prompt ready in that instant
 * has been recorded and the first of them is known.
 *
 * A prompt the user asked for (Settings → What's new, the marker of a waiting
 * trust review) is `forced`: drawn at once, over another prompt if there is
 * one, and counted as on screen so nothing else opens by itself meanwhile.
 */
import { useLayoutEffect, useSyncExternalStore } from "react";

/** The prompts, the one that opens first when several are ready first. */
const ORDER = ["notice", "antigravity", "whatsNew", "trust", "star"] as const;
export type StartupPrompt = (typeof ORDER)[number];

/** Ready to open, not on screen. */
const ready = new Set<StartupPrompt>();
/** On screen: one, or more when the user asked for one over another. */
const shown = new Set<StartupPrompt>();
const listeners = new Set<() => void>();

function changed(): void {
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/**
 * Where `prompt` stands: `shown`; `turn`, recorded as ready and first in line;
 * `free`, not recorded but nothing on screen or ahead of it; or `wait`.
 */
type Standing = "shown" | "turn" | "free" | "wait";

function standing(prompt: StartupPrompt): Standing {
  if (shown.has(prompt)) return "shown";
  if (shown.size > 0) return "wait";
  const first = ORDER.find((candidate) => candidate === prompt || ready.has(candidate));
  if (first !== prompt) return "wait";
  return ready.has(prompt) ? "turn" : "free";
}

/** Whether no other of these prompts is on screen or ahead of `prompt`: for one that has to fetch what it shows first. */
export function useStartupClear(prompt: StartupPrompt): boolean {
  return useSyncExternalStore(subscribe, () => standing(prompt) !== "wait");
}

/**
 * Whether `prompt` is to be drawn now.
 *
 * `due`: it has something to show. `mayOpen`: nothing else it waits behind is
 * in the way. `forced`: the user asked for it. Once open it stays open until
 * it is no longer due.
 */
export function useStartupTurn(prompt: StartupPrompt, { due, mayOpen, forced = false }: { due: boolean; mayOpen: boolean; forced?: boolean }): boolean {
  const now = useSyncExternalStore(subscribe, () => standing(prompt));
  const asking = due && mayOpen;
  const open = due && (forced || now === "shown" || (now === "turn" && mayOpen));
  useLayoutEffect(() => {
    if (!asking) return;
    ready.add(prompt);
    changed();
    return () => { ready.delete(prompt); changed(); };
  }, [asking, prompt]);
  useLayoutEffect(() => {
    if (!open) return;
    shown.add(prompt);
    changed();
    return () => { shown.delete(prompt); changed(); };
  }, [open, prompt]);
  return open;
}

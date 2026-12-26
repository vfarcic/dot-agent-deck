import { useSyncExternalStore } from "react";

import type { AppControls } from "./appControls";

/**
 * What the agent pane needs from the dashboard to move between agents: the
 * overview holds the order and the pane is its sibling in the shell, so the
 * overview publishes this here and the pane reads it ({@link usePaneSteps}).
 */
export interface PaneSteps {
  controls: Pick<AppControls, "stepAgent" | "reportRefused">;
  /** Why the last move did not happen, said in the pane, which covers the dashboard's banner. */
  notice: string | undefined;
}

/** One shell's channel: the overview writes, the pane reads. */
export interface PaneStepsChannel {
  get: () => PaneSteps | undefined;
  set: (steps: PaneSteps | undefined) => void;
  subscribe: (listener: () => void) => () => void;
}

export function createPaneStepsChannel(): PaneStepsChannel {
  let current: PaneSteps | undefined;
  const listeners = new Set<() => void>();
  return {
    get: () => current,
    set: (steps) => {
      if (steps === current) return;
      current = steps;
      listeners.forEach((listener) => listener());
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

const NOTHING = () => () => undefined;
const NONE = () => undefined;

/** The moves the overview published, re-read whenever it publishes; `undefined` with no channel or before the first. */
export function usePaneSteps(channel: PaneStepsChannel | undefined): PaneSteps | undefined {
  return useSyncExternalStore(channel?.subscribe ?? NOTHING, channel?.get ?? NONE, channel?.get ?? NONE);
}

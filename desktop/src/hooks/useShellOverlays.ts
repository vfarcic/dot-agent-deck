import { useCallback, useState } from "react";
import type { DeckOverlay } from "../lib/voiceActions";

/** The screen the rail sits beside. An agent pane is drawn OVER it. */
export type RailScreen = "overview";

/**
 * Everything the rail can show as open over the screen: Settings, and Add a
 * deck (issue #2663, in PRD #2274's Add a daemon slot), which opens through its
 * own registry entry and context member (`addDaemon`, `openAddDaemon`) rather
 * than as a {@link DeckOverlay}.
 */
export type ShellOverlay = DeckOverlay | "addDaemon";

export type ShellOverlayState = Partial<Record<ShellOverlay, boolean>>;

const NONE: ShellOverlayState = {};

/**
 * Issue #1197 — the overlay booleans, held where the ONE rail is rendered,
 * because the rail shows them as active.
 */
export function useShellOverlays() {
  // voice-registry-exempt: the overlay booleans themselves; the setter leaves this hook only as `setOverlay` and `closeOverlays`, which `App.tsx`'s action contexts name, so linkage-check rule 18 checks the `set*` writes there
  const [open, setState] = useState<ShellOverlayState>(NONE);

  /** Stable, so a listener that closed over the first render's copy keeps working. */
  const setOverlay = useCallback((overlay: ShellOverlay, value: boolean) => {
    setState((current) => ({ ...current, [overlay]: value }));
  }, []);
  const closeOverlays = useCallback(() => setState(NONE), []);

  return { open, setOverlay, closeOverlays };
}

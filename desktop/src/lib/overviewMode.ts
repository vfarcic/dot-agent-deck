/** Which view the overview shows: PRD #2557 adds Fleet, offered only behind the experimental flag. */
export type OverviewMode = "table" | "fleet";

/** Where the overview remembers the mode, per client (this window's storage). */
export const OVERVIEW_MODE_STORAGE_KEY = "dot-agent-deck.overview.mode";

/** The removed Cards view's record of which cards were open (issue #3013). Nothing reads it; {@link readOverviewMode} deletes it. */
export const REMOVED_CARDS_OPEN_STORAGE_KEY = "dot-agent-deck.cards.open";

/** The remembered mode; `table` when nothing usable is stored (the removed Cards view included, issue #3013) or storage is unavailable. */
export function readOverviewMode(): OverviewMode {
  try {
    window.localStorage.removeItem(REMOVED_CARDS_OPEN_STORAGE_KEY);
    const stored = window.localStorage.getItem(OVERVIEW_MODE_STORAGE_KEY);
    return stored === "fleet" ? stored : "table";
  } catch {
    return "table";
  }
}

/** Remember `mode`; a storage that refuses the write leaves the choice for this session only. */
export function writeOverviewMode(mode: OverviewMode): void {
  try {
    window.localStorage.setItem(OVERVIEW_MODE_STORAGE_KEY, mode);
  } catch {
    // Unavailable or full storage: the mode still applies until the window closes.
  }
}

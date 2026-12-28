/** Where an earlier app remembered the dashboard's view, per window: the table, or the removed Cards (issue #3013) and Fleet (PRD #3014) views. */
export const OVERVIEW_MODE_STORAGE_KEY = "dot-agent-deck.overview.mode";

/** The removed Cards view's record of which cards were open (issue #3013). */
const REMOVED_CARDS_OPEN_STORAGE_KEY = "dot-agent-deck.cards.open";

/** Compatibility: the dashboard is its table, whatever a window remembered of a view since removed, and what it remembered is deleted. */
export function readOverviewMode(): "table" {
  try {
    window.localStorage.removeItem(OVERVIEW_MODE_STORAGE_KEY);
    window.localStorage.removeItem(REMOVED_CARDS_OPEN_STORAGE_KEY);
  } catch {
    // Unavailable storage remembers nothing to delete.
  }
  return "table";
}

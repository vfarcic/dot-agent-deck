import { createContext } from "react";

/**
 * Open one agent's pull request in the user's browser — what the badge calls.
 * Provided by the shell; absent elsewhere (a dashboard rendered on its own in a
 * test), where the badge opens nothing.
 */
export const OpenPullRequest = createContext<((target: { deckId: string; agentId: string }) => void) | undefined>(undefined);

/**
 * Issue #2616 — an issue, pull request or default branch CI a dispatcher's
 * Fleet view names, at the address the deck checked: the dispatcher's deck,
 * pane and agent, and the component the view names it with. The shell opens
 * it only while that dispatcher's listing still holds that checked fact.
 */
export type FleetReferenceTarget = { deckId: string; dispatcherPaneId: string; agentId: string; componentId: string; kind: "pull_request" | "issue" | "main_ci"; number?: number; url: string };

/** Why nothing opened, or `undefined`: at once when the reference is refused, and once the browser was asked otherwise. */
export type LinkAnswer = string | undefined | Promise<string | undefined>;

/** Issue #2616 — open a {@link FleetReferenceTarget} in the user's browser. Provided by the shell. */
export const OpenFleetReference = createContext<((target: FleetReferenceTarget) => LinkAnswer) | undefined>(undefined);

/**
 * One place that says why a link did not open, for clicks whose answers can
 * arrive in any order. Call the result once per click, for the function that
 * takes that click's answer. The click clears what the last one said. A link
 * that opened says nothing, so it never hides another link's failure, and a
 * failure is shown unless a later click's failure was shown first.
 */
export function linkAnswers(show: (why: string | undefined) => void): () => (why: string | undefined) => void {
  let clicks = 0;
  let shown = 0;
  return () => {
    const click = ++clicks;
    show(undefined);
    return (why) => {
      if (why === undefined || click < shown) return;
      shown = click;
      show(why);
    };
  };
}

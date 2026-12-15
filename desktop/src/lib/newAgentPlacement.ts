/*
 * PRD #2662 (e2efix round 3): the one place the New agent dialog decides
 * where its agent runs — what Run in shows, and whether and where a start
 * goes — from three things kept apart:
 *
 * - what the form starts (a plain agent, a mode's agent, an orchestration),
 * - where the person asked the agent to run (the deck's default until they
 *   choose a chip, or the Set up Substrate guide's Finish chooses Substrate),
 * - what the deck's newest options read says (out, answered or failed, and
 *   what the options it last answered offer).
 *
 * The Start button, a submit and a spoken start all read the same answer, and
 * so does the renderer, so the dialog never sends Local unless it shows
 * Local, or the deck offers no Substrate and none was asked for. The TUI's
 * `decide_placement` (`src/ui.rs`) is the same table.
 */

export type RunIn = "local" | "substrate";

/** What the form starts. */
export type PlacementFormKind = "plain" | "mode" | "orchestration";

/** Where the person asked the agent to run; `default` until they chose. */
export type RequestedPlacement = "default" | RunIn;

/** The deck's newest options read, and what the options it last answered offer. */
export type PlacementAvailability = {
  /** The newest read: still out, answered, or failed. */
  read: "pending" | "answered" | "failed";
  /** Whether any options are known for the deck chosen (an earlier read's included). */
  hasOptions: boolean;
  /** What the last answered options offer: Substrate, Set up Substrate…, or neither. */
  offer: "offered" | "setup" | "none";
  /** The deck's `default_runs_in`, when its offer names one. */
  defaultRunsIn?: RunIn;
};

/** What Run in shows. `asked`: Substrate asked for and not confirmed by the newest read. */
export type RunInRow = "hidden" | "choice" | "setup" | "asked";

/** Why a start is refused, as a kind the dialog words. */
export type PlacementRefusal =
  | "options-pending"
  | "options-unread"
  | "substrate-pending"
  | "substrate-unverified"
  | "substrate-not-offered";

export type PlacementDecision = {
  row: RunInRow;
  /** The chip the row shows chosen; `local` when the row is hidden. */
  shown: RunIn;
  /** A mode's agent runs here on a deck where Substrate is in play: the form says so in place of Run in. */
  modeRunsLocally: boolean;
  /** Start, naming `runsIn` (absent for an orchestration, whose roles are placed by their configuration), or refuse. */
  start: { ok: true; runsIn?: RunIn } | { ok: false; why: PlacementRefusal };
};

export function decidePlacement(kind: PlacementFormKind, requested: RequestedPlacement, availability: PlacementAvailability): PlacementDecision {
  const { read, hasOptions, offer, defaultRunsIn } = availability;
  const hidden = { row: "hidden" as const, shown: "local" as const };
  if (kind === "mode") {
    // A mode's agent runs on this machine whatever the deck offers. While
    // nothing is known about the deck, the form says so too: Substrate may be
    // in play there (e2efix round 4, R3-1).
    return { ...hidden, modeRunsLocally: !hasOptions || offer !== "none" || requested === "substrate", start: { ok: true, runsIn: "local" } };
  }
  if (!hasOptions) {
    // Nothing is known about the deck yet: neither a plain agent nor an orchestration starts.
    return { ...hidden, modeRunsLocally: false, start: { ok: false, why: read === "failed" ? "options-unread" : "options-pending" } };
  }
  if (kind === "orchestration") return { ...hidden, modeRunsLocally: false, start: { ok: true } };
  const confirmed = read === "answered" && offer === "offered";
  const row: RunInRow = requested === "substrate" && !confirmed ? "asked" : offer === "offered" ? "choice" : offer === "setup" ? "setup" : "hidden";
  const shown: RunIn = row === "asked" ? "substrate" : row === "choice" ? (requested === "default" ? defaultRunsIn ?? "local" : requested) : "local";
  if (requested === "local") return { row, shown, modeRunsLocally: false, start: { ok: true, runsIn: "local" } };
  if (requested === "substrate") {
    if (confirmed) return { row, shown, modeRunsLocally: false, start: { ok: true, runsIn: "substrate" } };
    const why: PlacementRefusal = read === "pending" ? "substrate-pending" : read === "failed" ? "substrate-unverified" : "substrate-not-offered";
    return { row, shown, modeRunsLocally: false, start: { ok: false, why } };
  }
  if (read === "pending") return { row, shown, modeRunsLocally: false, start: { ok: false, why: "options-pending" } };
  if (read === "failed") return { row, shown, modeRunsLocally: false, start: { ok: false, why: "options-unread" } };
  return { row, shown, modeRunsLocally: false, start: { ok: true, runsIn: shown } };
}

/** Where the agent the row shows would run: Substrate only while the row offers it and shows it chosen. */
export function effectivePlacement(decision: PlacementDecision): RunIn {
  return decision.row === "choice" ? decision.shown : "local";
}

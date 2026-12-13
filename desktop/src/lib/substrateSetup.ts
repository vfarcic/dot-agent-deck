/**
 * PRD #2662 M5c — the **Set up Substrate…** guide's placement choice, as voice
 * and the guide's own buttons reach it, and the words both use.
 *
 * The guide (`SubstrateSetupGuide`) registers its chooser while it is mounted,
 * so `chooseDefaultPlacement` (its two buttons and the `choose_default_placement`
 * row) and `setDefaultPlacement` (the `set_default_placement` row) choose in
 * the guide the person is looking at, which saves `default_runs_in` there and
 * shows it chosen. With no guide open, `setDefaultPlacement` saves the
 * selected deck's `default_runs_in` directly instead.
 */

/** Where a deck's new agents run unless the person chooses otherwise: the daemon's `default_runs_in` words. */
export type Placement = "local" | "substrate";

/** The placement step's two choices, in the TUI guide's words (`PLACE_LOCAL_LABEL`, `PLACE_SUBSTRATE_LABEL`). */
export const PLACEMENT_CHOICES: readonly { id: Placement; label: string }[] = [
  { id: "local", label: "This machine" },
  { id: "substrate", label: "Substrate" },
];

/** Voice named no place a new agent can run, or named both. */
export const PLACEMENT_NOT_HEARD = "I could not tell whether new agents should run on this machine or in Substrate, so nothing was changed.";
/** `choose_default_placement` with no guide open. */
export const GUIDE_NOT_OPEN = "The Set up Substrate guide is not open, so nothing was chosen. Say “set up Substrate” to open it.";

/**
 * The place a spoken phrase names: `substrate` for Substrate (or the cluster
 * it runs in), `local` for this machine, and `undefined` when it names
 * neither or both. The words come from the transcript (`command_text`), so
 * they are matched as words, case-insensitively.
 */
export function placementOf(words: string | undefined): Placement | undefined {
  const text = ` ${(words ?? "").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
  const substrate = /\s(substrate|cluster|kubernetes)\s/.test(text);
  const local = /\s(local|locally|here)\s/.test(text) || text.includes(" this machine ") || text.includes(" this computer ");
  if (substrate === local) return undefined;
  return substrate ? "substrate" : "local";
}

type Chooser = (place: Placement) => string | undefined;
let chooser: Chooser | undefined;

/** The open guide's side: choose `place` there. Answers the unregister. */
export function registerGuidePlacement(choose: Chooser): () => void {
  chooser = choose;
  return () => {
    if (chooser === choose) chooser = undefined;
  };
}

/** Whether a Set up Substrate guide is open (it registers its chooser while mounted). */
export function substrateGuideOpen(): boolean {
  return chooser !== undefined;
}

/** Choose `place` in the open guide; answers why not when no guide is open. */
export function chooseGuidePlacement(place: Placement): string | undefined {
  if (!chooser) return GUIDE_NOT_OPEN;
  return chooser(place);
}

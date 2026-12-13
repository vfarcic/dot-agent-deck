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

/** Where New agent starts a deck's agents unless the person chooses otherwise: the daemon's `default_runs_in` words. */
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

type Tester = () => string | undefined;
let tester: Tester | undefined;

/**
 * PRD #2662 M5c fix round 2 (R2-1) — the open guide's side of the connection
 * check: `test_substrate_connection` and the guide's Test connection button
 * run the check there, and the guide answers why not when it cannot (still
 * reading, no such step, saving, a check already running). Answers the
 * unregister.
 */
export function registerGuideTest(run: Tester): () => void {
  tester = run;
  return () => {
    if (tester === run) tester = undefined;
  };
}

/** Run the check in the open guide; answers why not, or `undefined` once it runs. */
export function testInGuide(): string | undefined {
  if (!tester) return GUIDE_NOT_OPEN_FOR_CHECK;
  return tester();
}

/** `testInGuide` with no guide open. */
export const GUIDE_NOT_OPEN_FOR_CHECK = "The Set up Substrate guide is not open, so the check did not run.";

/**
 * PRD #2662 M5c review R1-1 — a surface that opens the guide on the deck it
 * shows: New agent (on the deck chosen in it) and Settings → Substrate (on
 * the deck its selector shows). Each registers while it is mounted, so the
 * shell's `open_substrate_setup` opens the guide of the surface the person
 * is looking at, whose own close then runs (New agent reads its options again
 * and, after Finish, chooses Substrate), and opens its own guide on the
 * selected deck only when no such surface is open. The guide's open/closed
 * state stays with the surface that owns it; this holds only the openers.
 */
export interface SetupHost {
  /** Which surface: New agent ranks above the Substrate section when both are open and uncovered. */
  kind: "new-agent" | "substrate-section";
  /** Open the guide there; answers why not, as the surface's own button would. */
  open: () => string | undefined;
  /** Whether another overlay is drawn over this surface. */
  covered: () => boolean;
}

const HOST_RANK: Record<SetupHost["kind"], number> = { "new-agent": 0, "substrate-section": 1 };
const hosts = new Set<SetupHost>();

/** A surface's side: register its opener while mounted. Answers the unregister. */
export function registerSetupHost(host: SetupHost): () => void {
  hosts.add(host);
  return () => {
    hosts.delete(host);
  };
}

/**
 * The shell's `open_substrate_setup`: open the guide in the open surface on
 * top (one no other overlay covers, New agent first), else in any open
 * surface by rank, else `openOnSelected` (the shell's own guide on the
 * selected deck). Answers the opener's refusal, or `undefined` once open.
 */
export function openSubstrateSetupFromShell(openOnSelected: () => string | undefined): string | undefined {
  const ranked = [...hosts].sort((a, b) => HOST_RANK[a.kind] - HOST_RANK[b.kind]);
  const host = ranked.find((candidate) => !candidate.covered()) ?? ranked[0];
  return host ? host.open() : openOnSelected();
}

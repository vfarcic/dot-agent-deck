import { Fragment, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { ArrowUp, Check, Folder, FolderGit2, Loader2, Plus, Server, Trash2, X } from "lucide-react";
import { LaunchCleanupError } from "../lib/actionError";
import { CleanupWarning } from "./CleanupWarning";
import { ProjectTrustDialog } from "./ProjectTrustDialog";
import { RepositoryReviewDialog } from "./RepositoryReviewDialog";
import { replacesWords, shortImage, stoppedNote, type AskedRepositoryStart, type DeckRepositoryStart, type FailedStart, type PreparedRepositoryStart, type ReviewedRepository } from "../lib/repositoryStart";
import type { StartAgainTarget } from "../lib/startAgain";
import { EMPTY_REPOSITORY_START, NO_COMMAND, NO_REPOSITORY, REVIEW_FIRST, RepositoryStartFields, repositoryRequest, type DeckSizes } from "./RepositoryStartFields";
import { Prose } from "./Prose";
import { isNotApproved, useProjectTrustReview, type ProjectTrustView } from "../lib/projectTrust";
import { DISPLAY_LIMITS, displayText, displayTitle } from "../lib/displayText";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import {
  ambiguousOrchestrationReason,
  AUTHORING_MODES,
  authoringModes,
  commandField,
  deckChoices,
  directoryLabel,
  directoryListingOptions,
  filterDirectoryEntries,
  fleetLists,
  isDeckGoneError,
  liveOrchestrationDirectories,
  liveOrchestrationTitles,
  NEW_AGENT_APPEAR_TIMEOUT_MS,
  ORCHESTRATION_TITLE_TAKEN,
  orchestrationModeId,
  orchestrationModes,
  orchestrationRunTitle,
  preselectedDeck,
  resolveAuthoringCommand,
  SAME_DIRECTORY_ORCHESTRATION,
  seedCommand,
  suggestOrchestrationName,
  type DeckChoice,
} from "../lib/newAgent";
import { startRefusalWords } from "../lib/startRefusal";
import type { AuthoringKind, DaemonOrchestration, DeckAction, DeckDirectoryEntry, DeckDirectoryListing, DeckRuntimeState, NewAgentOption, NewAgentOptions, NewAgentOrchestrations } from "../types";
import { draftHasEdits, draftWorthKeeping, type NO_MODE_ID, type NewAgentDraft, type RepositoryStart } from "../lib/newAgentDraft";
import { announceNewAgentStart } from "../lib/antigravityNotice";
import { ADD_DECK_AGENT_NAME, ADD_DECK_KIND } from "./AddDeck";
import type { WhatsNewRelease } from "../lib/whatsNew";

/**
 * What the dialog needs from the runtime. The two queries are REQUIRED here
 * although they are optional on `DeckRuntimeState`: the overview renders no
 * entry point into this dialog for a runtime without them.
 */
export type NewAgentRuntime = Pick<DeckRuntimeState, "fleet" | "runAction" | "clearError"> & Required<Pick<DeckRuntimeState, "listDirectories" | "newAgentOptions">> & Pick<DeckRuntimeState, "newAgentOrchestrations" | "projectTrustState" | "approveProjectTrust" | "substrate" | "repositoryStart">;

export interface NewAgentDialogProps {
  /** PRD #2662 M9h — the failed start that `draft` was filled in from: starting closes that agent. */
  again?: StartAgainTarget & { start: FailedStart };
  runtime: NewAgentRuntime;
  /** The deck the flow was opened from — a deck header's affordance — which the deck field preselects — and chooses — when it can take a spawn. */
  initialDeckId?: string;
  /**
   * Issue #1247 — what the form held when it was last closed without being
   * discarded, replayed on open against fresh answers from the deck (see
   * the open effect's "A saved draft"). Read once, on mount.
   */
  draft?: NewAgentDraft;
  /**
   * Every way out: `draft` is what to keep for the next open, or `undefined`
   * when there is nothing to keep — the form was discarded, it was empty, or
   * it had already been started. The caller stores it; the dialog holds no
   * state across mounts. See `lib/newAgentDraft.ts` for which actions keep it.
   */
  onClose: (draft?: NewAgentDraft) => void;
  /**
   * The started agent is listed by its deck: the caller opens its pane, bound
   * to `incarnation` — the daemon process that answered the start (PRD #1666
   * part 2, G-fix7), never whichever process lists the id by then.
   */
  onAppeared: (target: { deckId: string; agentId: string; incarnation: string | undefined }) => void;
  /** The deck accepted the start and has not listed the agent within the bound. */
  onNotAppeared: (report: { deckName: string; agentName: string }) => void;
  /** Test seam; production uses {@link NEW_AGENT_APPEAR_TIMEOUT_MS}. */
  appearTimeoutMs?: number;
  /**
   * PRD #2905 — a form whose caller fixes and hides some of its fields
   * (What's new's Ask your agent is one). Absent, the form is the ordinary
   * New agent form, exactly as before. See {@link NewAgentDialog}'s
   * "A variant" section.
   */
  variant?: NewAgentVariant;
}

/** A field a {@link NewAgentVariant} can hide; Command is always shown. */
export type NewAgentField = "deck" | "directory" | "name" | "mode";

/**
 * PRD #2905 — what a caller fixes on the New agent form, and which fields it
 * hides. A hidden field takes the value given here and cannot be changed:
 *
 * - `deck`: hidden once its deck is chosen; `local` offers only this
 *   machine's deck (the field shows, with `noDeck`, while it cannot be
 *   chosen).
 * - `directory`: `directory` is the path, used as given: the deck is not
 *   asked to list it, so one that cannot list directories still starts the
 *   agent. `null` with `noDirectory` says why there is none, and the form
 *   then starts nothing.
 * - `name`: `name` is the agent's Name.
 * - `mode`: a plain agent, with no Mode at all (no dispatcher,
 *   orchestration or schedule, and no orchestrations query).
 *
 * `intro` shows its backticked spans as code. `agentCommand` prefills Command
 * with the deck's `askCommand`, the crate's choice of an agent, and a blank
 * one starts it. `start` is added to the start action. A variant keeps no
 * draft: every close is a Cancel.
 */
export interface NewAgentVariant {
  /** For tests and screenshots: the dialog's `data-variant`. */
  id: string;
  title: string;
  /** One line under the title, saying what the form starts. */
  intro?: string;
  hidden: ReadonlySet<NewAgentField>;
  deck?: "local";
  noDeck?: string;
  directory?: string | null;
  noDirectory?: string;
  name?: string;
  agentCommand?: true;
  start?: { whatsNew?: readonly WhatsNewRelease[] };
  /** The close button's accessible name. */
  closeLabel?: string;
}

type Listing = Extract<DeckDirectoryListing, { kind: "listing" }>;

/** One row of the directory panel: the parent (`..`), or a subdirectory. */
type DirectoryRow = { kind: "up"; path: string } | { kind: "entry"; entry: DeckDirectoryEntry };

/** #1247 — the part of a saved draft that hangs off its deck, replayed once that deck answers. */
type Resume = Pick<NewAgentDraft, "browsing" | "directory" | "mode" | "modeTouched">;

/**
 * What became of one listing request: it landed and is on screen, it failed,
 * the deck cannot list at all, or a later request (or the deck leaving)
 * superseded it — in which case nothing it would have done is done.
 */
type ListingOutcome = { kind: "listed"; listing: Listing } | { kind: "failed" } | { kind: "unsupported" } | { kind: "stale" };

/**
 * Issue #1240 — how long the filter waits after the last keystroke before it
 * asks the deck to search a directory its cap truncated. Short enough to feel
 * live, long enough that typing a word is one request rather than one per key.
 */
export const DECK_SEARCH_DEBOUNCE_MS = 250;

/**
 * Which row a listing that lands should put the cursor on: a path, and — for
 * a row the user was on — its name too. Issue #1240 made the name matter: a
 * symlink is listed by its target, so a link and the directory it leads to (or
 * two links to one place) share a path and differ only by name.
 */
type Focus = { path: string; name?: string };

/**
 * The index in `entries` of `focus`, or -1: the exact row when a name is
 * given, and otherwise the real directory at that path before any link to it —
 * the directory just left, when going up, is the real one.
 */
function focusIndex(entries: readonly DeckDirectoryEntry[], focus: Focus | undefined): number {
  if (!focus) return -1;
  if (focus.name !== undefined) return entries.findIndex((entry) => entry.path === focus.path && entry.displayName === focus.name);
  const real = entries.findIndex((entry) => entry.path === focus.path && !entry.isSymlink);
  return real >= 0 ? real : entries.findIndex((entry) => entry.path === focus.path);
}

/** PRD #2905 — what a variant's agent command is while the deck's options, which carry the crate's `askCommand`, could not be read: Claude Code, the crate's last resort too. */
const NO_ASK_COMMAND = "claude";

/** Issue #1240 — the truncation hints, in the dialog's own words. */
export const TRUNCATED_NO_SEARCH = "Not every subdirectory is listed: the daemon stopped at its limit, and the ones past it cannot be chosen here.";
export const TRUNCATED_SEARCHABLE = "Not every subdirectory is listed: the daemon stopped at its limit. Filter by name and the daemon searches all of them.";
export const SEARCH_TRUNCATED = "More subdirectories match this filter than the daemon lists at once. Narrow the filter to find the one you want.";

/**
 * The Mode row's first chip — a plain agent. Then, in the TUI cycler's order,
 * one chip per orchestration the directory's project defines on the deck (PRD
 * #1223 M6, from {@link orchestrationModes}), then the authoring kinds the deck
 * can start (PRD #1223 M7, from {@link authoringModes}).
 */
// The literal, not `NO_MODE_ID`. The `satisfies` makes `tsc` refuse the two
// drifting apart, which would make `draftHasEdits` count No mode as an edit and show
// `DRAFT_RESTORED` on a reopen that put nothing back.
const NO_MODE = { id: "none", label: "No mode" } as const satisfies { id: typeof NO_MODE_ID; label: string };

type ModeId = typeof NO_MODE.id | AuthoringKind | ReturnType<typeof orchestrationModeId>;
/** Issue #2895 — the dispatcher's Mode id: first in the row, and the default in a git repository. */
const DISPATCHER_KIND = "dispatcher" as const satisfies AuthoringKind;
/** Whether a Mode id names an orchestration chip, which belongs to one directory's project. */
const isOrchestrationModeId = (id: ModeId | undefined): boolean => id?.startsWith("orch:") === true;

/** Why the dialog cannot be closed during a start (PRD #1223 audit F5). */
const STARTING_CLOSE_BLOCKED = "Waiting for the daemon to answer the start. The dialog can be closed once it has.";

/*
  Issue #1247 — what a reopened dialog says about the form it put back. Each
  names what was restored or why a saved choice was not, because a restore
  that silently dropped a directory would read as the draft having been lost.
*/
/** Something the user chose or typed was put back. */
export const DRAFT_RESTORED = "Restored what was entered when this form was last closed. Discard clears it.";
/** The saved directory could not be listed again on its deck. */
export const DRAFT_DIRECTORY_GONE = "The directory chosen last time could not be listed on this daemon any more, so it was not chosen again.";
/** The saved Mode chip is not offered on the restored form. */
export const DRAFT_MODE_GONE = "The Mode chosen last time is not offered on this form any more, so the form is back to No mode.";
/** The form was opened for a deck other than the saved one, which wins. */
export const draftOtherDeck = (savedDeck: string) => `This form was opened for another daemon, so the directory chosen on ${savedDeck} last time was not restored.`;
/** The saved deck cannot take a new agent now, or has left the fleet. */
export const draftDeckGone = (savedDeck: string, hadDirectory: boolean) => `${savedDeck}, the daemon chosen last time, cannot take a new agent now, so ${hadDirectory ? "it and its directory were" : "it was"} not restored.`;


/** The deck field's one line when the fleet has no deck at all. */
const NO_DECK_CONFIGURED = "No daemon is configured.";
/** The deck field's one line when every deck in the fleet cannot take a new agent (PR #1451 round 3). */
const NO_DECK_CAN_TAKE_AGENT = "No daemon can take a new agent now.";

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * PRD #1223 M4/M5 — the desktop's New agent flow: the TUI's `Ctrl+n` with a
 * deck field in front of it, because the desktop drives several decks.
 *
 * ONE surface, every field mounted at once (PRD #1223). It used to be a
 * three-step wizard, where each step's meaning depended on the one before it.
 * Here every field is its own control, and changing one re-derives only its
 * dependents —
 * deck → listing and options; directory → orchestration chips; agent →
 * Command.
 *
 * 1. **Deck** — the decks in the fleet that can take a spawn. One that cannot
 *    is not listed at all (PR #1451 round 3): its explanation and buttons
 *    stay on the overview.
 * 2. **Directory** — that deck's filesystem, browsed one level per request with
 *    the TUI picker's keys, in a panel of its own. Browsing is the only way to
 *    choose one (PRD #1223 U1 removed the typed path), so a deck without the
 *    listing verb cannot take a spawn and is left out of the deck field.
 * 3. **Form** — Mode, Name and Command, prefilled in the TUI's order and
 *    enabled once a directory is chosen.
 *    Mode offers a plain agent; one `Orch: <name>` chip per orchestration the
 *    directory's project defines on that deck (PRD #1223 M6); and, on a deck
 *    that can compose their seeds, the TUI's `schedule` and `dispatcher`
 *    authoring agents (PRD #1223 M7) — whose blank Command resolves the way
 *    the TUI's does, because a blank one would start the deck's default
 *    shell.
 *
 * # An orchestration (PRD #1223 M6)
 *
 * The TUI's rules, against the chosen deck. While one is selected and the Name
 * is untouched, the Name is the next free `<basename>-orchestrator-N` over the
 * titles live on that deck; a Name equal to one of those titles refuses the
 * start; and Command is hidden, because each role runs the command its config
 * gives it — on the deck, which reads that config. The launch prepares with no
 * task and starts every role there, and the START role's pane is the one
 * opened afterwards, as the TUI focuses it.
 *
 * # The deck is captured once
 *
 * Choosing a deck captures its wire `deckId`, and every later request —
 * listing, options, orchestrations, start — carries that value. Nothing reads
 * the selected deck. A request refused because the deck has left the fleet
 * clears the directory panel and the form, puts focus back on the deck field
 * and shows the refusal there, rather than aiming the next request anywhere
 * else.
 *
 * # No path is built here
 *
 * Every path the flow sends is one the deck returned — a listing's `path`,
 * `parent`, or an entry's `path`. The
 * Name prefill is the last component of the deck's canonical path, which is a
 * label and is never sent back as a path.
 *
 * # After the start
 *
 * The pane is not opened on the start's reply: `paneAgentRetired` in `App.tsx`
 * closes a pane whose connected deck does not list its agent. The dialog waits
 * until the target deck's fleet entry lists `(deckId, agentId)`, bounded by
 * {@link NEW_AGENT_APPEAR_TIMEOUT_MS}, and hands the identity to `onAppeared`.
 *
 * # A variant (PRD #2905)
 *
 * With `variant`, the caller fixes and hides fields ({@link NewAgentVariant}):
 * the form still chooses its deck, takes the fixed directory and starts
 * through the same start, bounds and errors, but shows only what the
 * caller left. What's new's Ask your agent shows only Command. Without one,
 * nothing here changes.
 */
export function NewAgentDialog({ runtime, initialDeckId, draft, again, onClose, onAppeared, onNotAppeared, appearTimeoutMs = NEW_AGENT_APPEAR_TIMEOUT_MS, variant }: NewAgentDialogProps) {
  const titleId = useId();
  const commandHintId = useId();
  /** PRD #2905: what a variant hides, and the deck it is limited to. */
  const hides = (field: NewAgentField) => variant?.hidden.has(field) === true;
  const localOnly = variant?.deck === "local";
  const plainOnly = hides("mode");
  const choicesOf = useCallback((fleet: NewAgentRuntime["fleet"]) => deckChoices(fleet).filter((choice) => !localOnly || choice.deckKind === "local"), [localOnly]);
  const choices = useMemo(() => choicesOf(runtime.fleet), [choicesOf, runtime.fleet]);
  /**
   * What the deck field LISTS: only the decks that can take a spawn (PR #1451
   * round 3, change 6). Filtered here, at render.
   */
  const usable = useMemo(() => choices.filter((choice) => choice.reason === undefined), [choices]);
  /** The draft this mount was opened with (#1247) — read once, by the open effect. */
  const savedDraft = useRef(draft);
  /**
   * The deck field's cursor — moved by `j`/`k`, and not a choice until Enter or a click.
   *
   * On open it is the deck the flow was opened FOR, when it names one — a deck
   * header's button — and otherwise
   * the saved draft's deck (#1247): an explicit request outranks a draft, whose
   * directory is then not restored (the open effect says so).
   */
  const [highlight, setHighlight] = useState<string | undefined>(() => preselectedDeck(choicesOf(runtime.fleet), initialDeckId ?? draft?.deckId));
  /**
   * A highlighted deck that stops being usable while the dialog is open leaves
   * the list, so the highlight must not stay on it: Enter would then act on a
   * row nobody can see. It moves to the first deck still listed, or clears
   * when none is.
   */
  useEffect(() => {
    if (highlight === undefined || usable.some((choice) => choice.deckId === highlight)) return;
    setHighlight(usable[0]?.deckId);
  }, [usable, highlight]);
  /** What the open put back and what it could not (#1247); absent for a fresh form. */
  const [restoreNotes, setRestoreNotes] = useState<string[]>();
  const [deckNotice, setDeckNotice] = useState<string>();
  /** The deck the flow is about — captured once per choice of it, in the deck field. */
  const [deck, setDeck] = useState<DeckChoice>();
  /** PRD #2662 M9a — the chosen deck runs its agents in a cluster: it starts them from a repository, at a size of their own. */
  const inCluster = deck?.clusterDeck === true;
  /**
   * Where focus goes next, once that control can take it: the one-shot
   * replacement for the wizard's per-step focus effects. `browser` waits for
   * the listing it is about to show.
   */
  const [focusRequest, setFocusRequest] = useState<{ to: "deck" | "browser" | "form" }>();

  // -- directory panel ----------------------------------------------------------
  const [listing, setListing] = useState<Listing>();
  const [listingState, setListingState] = useState<"idle" | "loading" | "ready" | "unsupported" | "failed">("idle");
  const [listingError, setListingError] = useState<string>();
  const [cursor, setCursor] = useState(0);
  const [filter, setFilter] = useState("");
  /** Drops the reply of any listing request a later one has superseded. */
  const listingSeq = useRef(0);
  /** Issue #1240: list `.`-named directories too, on a deck that honours listing options. */
  const [showHidden, setShowHidden] = useState(false);
  /**
   * Issue #1240: the deck's answer to the filter, for a listing its cap
   * truncated — the same directory searched deck-side, before the cap. Shown
   * only while `path` and `filter` are still the ones on screen.
   */
  const [searched, setSearched] = useState<{ path: string; filter: string; listing: Listing }>();
  const [searchError, setSearchError] = useState<string>();
  /** Drops a search reply a later keystroke or listing has superseded. */
  const searchSeq = useRef(0);

  // -- form -----------------------------------------------------------------------
  /** The chosen directory, and whether the deck reports it inside a git working tree (issue #2895). */
  const [target, setTarget] = useState<{ path: string; displayPath: string; inGitRepo: boolean }>();
  const [options, setOptions] = useState<NewAgentOptions>();
  const [optionsError, setOptionsError] = useState<string>();
  /**
   * The Mode chip a person chose (or a draft restored), or `undefined` while
   * the row follows its default (issue #2895): `dispatcher` in a git
   * repository on a deck that offers it, otherwise No mode. A choice is kept
   * while the row still offers it, across a change of directory too.
   */
  const [modeChoice, setModeChoice] = useState<ModeId>();
  /** The Name a fresh form starts with: blank, or What's new's `whats-new` (PRD #2905). */
  const freshName = variant?.name ?? "";
  const [name, setName] = useState(freshName);
  const [command, setCommand] = useState("");
  /** PRD #2662 M9a — what a start on a deck in a cluster asks for in place of a directory and a Mode. */
  const [repository, setRepository] = useState<RepositoryStart>(EMPTY_REPOSITORY_START);
  /** PRD #2662 M9h — the failed start that this one is made in place of, until the deck has closed it. */
  const [failed, setFailed] = useState(again);
  /* Another deck knows nothing of it. */
  const replacing = failed && deck?.deckId === failed.deckId ? failed : undefined;
  /** PRD #2662 M9f — what the deck reads and the review shows; absent while the form is what is up. */
  const [reviewing, setReviewing] = useState<AskedRepositoryStart>();
  const taskRef = useRef<HTMLInputElement>(null);
  /** That deck's own CPU, memory and image, once it has answered. */
  const [deckSizes, setDeckSizes] = useState<DeckSizes>({});
  const commandTouched = useRef(false);
  /** Drops an options reply for a directory the user has since left. */
  const optionsSeq = useRef(0);
  const [formError, setFormError] = useState<string>();
  /**
   * The roles a failed launch could not confirm are stopped (PRD #1223 audit
   * F6) — carried as data by the crate, shown before `formError`'s clamped copy.
   */
  const [formCleanup, setFormCleanup] = useState<readonly string[]>();
  /** The deck's orchestrations for the chosen directory (PRD #1223 M6). */
  const [orchestrations, setOrchestrations] = useState<NewAgentOrchestrations>();
  const [orchestrationsError, setOrchestrationsError] = useState<string>();
  /** Drops an orchestrations reply for a directory the user has since left. */
  const orchestrationsSeq = useRef(0);
  /** An orchestrations query is in flight — the Mode row may still grow. */
  const [orchestrationsPending, setOrchestrationsPending] = useState(false);
  /**
   * #1247 — the saved directory and Mode not yet replayed: set when the open
   * chooses the saved deck, cleared once the deck has answered for them, and
   * dropped by anything that supersedes the restore (another deck, the user
   * browsing, the deck leaving). While it is set, a close keeps it, so a
   * dialog closed again before the deck answered still has its draft.
   */
  const resumePending = useRef<Resume | undefined>(undefined);
  /**
   * #1247 — the saved Mode chip, waiting for the Mode row to offer it: the
   * authoring chips come with the deck's options and the orchestration chips
   * with the directory's orchestrations, so the chip may appear a reply after
   * the directory does. Chosen as a click chooses it once it is offered, and
   * dropped with a note once every answer is in and it is not.
   */
  const pendingMode = useRef<string | undefined>(undefined);
  /** A human edited Name — a generated default may replace a generated default, never an edit. */
  const nameTouched = useRef(false);
  /**
   * Whether each path the deck listed holds a project, from the listings seen
   * so far — the marker that decides whether the deck is asked for
   * orchestrations at all. A directory reached another way (by going up) has
   * no entry here and is asked, and the deck's `not_project` answer covers it.
   *
   * Keyed by path alone, so it is DECK-SCOPED data and `clearDeckDependents`
   * drops it: two decks can expose the same path with different project status
   * (a remote deck's `/work` and a local one's), and keeping the previous
   * deck's `false` would suppress the orchestrations query on the new deck and
   * silently remove mode choices the user does have (Qodo on PR #1235). The
   * cost of dropping it is one extra query on a path revisited after a deck
   * switch; the cost of keeping it is a wrong answer.
   */
  const projectMarks = useRef(new Map<string, boolean>());
  const [phase, setPhase] = useState<"idle" | "starting" | "waiting">("idle");
  /**
   * The start being waited for: the id the deck minted AND the process that
   * minted it (G-fix7), so a restarted deck listing an unrelated agent under
   * the same id does not end the wait as if the started one had appeared.
   */
  const [awaiting, setAwaiting] = useState<{ deckId: string; agentId: string; incarnation: string | undefined; deckName: string; agentName: string }>();

  const deckListRef = useRef<HTMLUListElement>(null);
  const directoryListRef = useRef<HTMLUListElement>(null);
  const chipsRef = useRef<HTMLDivElement>(null);
  const filterRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const commandRef = useRef<HTMLInputElement>(null);
  const repositoryRef = useRef<HTMLInputElement>(null);

  /**
   * Everything that hangs off the chosen deck, dropped: the directory panel,
   * the chosen directory, the deck's options and orchestrations, the project
   * markers its listings produced, and every reply still in flight for them. `keepEdits` keeps a Name or Command the
   * user typed — a voluntary change of deck — and otherwise the form is
   * cleared as well.
   */
  const clearDeckDependents = useCallback((keepEdits: boolean) => {
    listingSeq.current += 1;
    optionsSeq.current += 1;
    orchestrationsSeq.current += 1;
    projectMarks.current.clear();
    resumePending.current = undefined;
    pendingMode.current = undefined;
    setOrchestrationsPending(false);
    setListing(undefined);
    setListingState("idle");
    setListingError(undefined);
    setFilter("");
    searchSeq.current += 1;
    setSearched(undefined);
    setSearchError(undefined);
    setCursor(0);
    setTarget(undefined);
    setOptions(undefined);
    setOptionsError(undefined);
    setOrchestrations(undefined);
    setOrchestrationsError(undefined);
    setModeChoice(undefined);
    setFormError(undefined);
    setFormCleanup(undefined);
    if (!keepEdits || !nameTouched.current) {
      setName(freshName);
      nameTouched.current = false;
    }
    if (!keepEdits || !commandTouched.current) {
      setCommand("");
      commandTouched.current = false;
    }
    setDeckSizes({});
    if (!keepEdits) setRepository(EMPTY_REPOSITORY_START);
  }, [freshName]);

  /**
   * The chosen deck is no longer one this app observes. What the wizard did by
   * going back to its deck step, without the navigation: the directory panel
   * and the form are cleared, focus goes back to the deck field, and the
   * refusal is shown there. The highlight is recomputed over the fleet as it is
   * now — never carried over to another deck — and nothing is chosen for the
   * user.
   */
  const deckGone = useCallback((message: string) => {
    clearDeckDependents(false);
    setDeck(undefined);
    setDeckNotice(message);
    setPhase("idle");
    setAwaiting(undefined);
    setHighlight(preselectedDeck(choicesOf(runtime.fleet)));
    setFocusRequest({ to: "deck" });
  }, [choicesOf, clearDeckDependents, runtime.fleet]);

  /**
   * PRD #1223 audit F5 — whether this dialog is still mounted. A start's reply
   * can outlive the dialog (the overview can drop it for its own reasons), and
   * the failure handler below must then touch nothing: not local state, which
   * is gone, and above all not the runtime's global error, which is by then the
   * ONLY copy of the failure — and, for a launch whose rollback could not
   * confirm every stop, the only place the user can learn that roles may
   * still be running.
   */
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /** PRD #1885 — the review of an orchestration's commands and prompts before it starts. */
  const trust = useProjectTrustReview(runtime);
  const approveTrust = trust.approve;
  const approveReviewed = useCallback((token: string) => { void approveTrust(token); }, [approveTrust]);

  /**
   * Every way out of the dialog — the header's close button, Esc, a backdrop
   * click and the directory panel's `q`, all of which keep the form as a
   * draft (#1247), and
   * Discard, which does not — and none of them works while
   * a start is in flight (PRD #1223 audit F5). Closing then would unmount the
   * one place a failure is explained, while the action itself carries on.
   *
   * The wait is bounded instead, with ONE exception (audit W6 — this comment
   * said "every deck call a start makes is bounded", which audit V1 had
   * deliberately made false): each role start, each rollback stop, and the two
   * reads an orchestration launch makes before it prepares anything get
   * `DECK_REPLY_TIMEOUT`, but `PrepareOrchestration` gets no client-side deadline at
   * all, because dropping that future cannot stop the publish the deck has
   * already begun. So a deck that takes the connection and never answers a
   * PREPARATION does hold this dialog open — which is the trade audit V1 made,
   * against a preparation reported as timed out that publishes afterwards over
   * a retry's context. A failure that lands after the dialog is gone for some
   * other reason is reported on the runtime's global toast, which both screens
   * render (audit W2).
   *
   * Once the deck has answered — the "waiting for the fleet" phase included —
   * closing works as before.
   */
  const starting = phase === "starting";
  /**
   * #1247 — the form as a draft to keep: the CHOICES on it, never the deck's
   * answers (see `lib/newAgentDraft.ts`). A restore still in progress is kept
   * as it was saved, so closing a reopened dialog before the deck answered
   * loses nothing. Nothing is kept once a start has been accepted — the
   * "waiting for the deck to list it" phase — because that form has been
   * started, and reopening it would invite starting it twice.
   */
  const snapshot = (): NewAgentDraft | undefined => {
    if (phase !== "idle") return undefined;
    const resume = resumePending.current;
    const directory = target ?? resume?.directory;
    const browsing = listing?.path ?? resume?.browsing;
    const kept: NewAgentDraft = {
      ...(deck ? { deckId: deck.deckId, deckName: deck.name } : {}),
      ...(browsing !== undefined ? { browsing } : {}),
      ...(directory ? { directory: { path: directory.path, displayPath: directory.displayPath } } : {}),
      mode: resume && !target ? resume.mode : pendingMode.current ?? mode,
      // Issue #2895: whether that Mode was chosen (or restored as chosen), so a
      // reopen pins only a choice and a default keeps following the directory.
      modeTouched: resume && !target ? resume.modeTouched !== false : pendingMode.current !== undefined || modeChoice !== undefined,
      name,
      nameTouched: nameTouched.current,
      command,
      commandTouched: commandTouched.current,
      ...((Object.keys(repository) as (keyof RepositoryStart)[]).some((key) => repository[key] !== EMPTY_REPOSITORY_START[key]) ? { repository } : {}),
    };
    return draftWorthKeeping(kept) ? kept : undefined;
  };
  /**
   * Close, unless a start is in flight. It KEEPS the form as a draft (#1247):
   * Esc or a stray backdrop click used to throw a filled form away.
   */
  const requestClose = () => {
    if (starting) return;
    // PRD #1885: the review of a project's commands is on top of the form, so
    // closing closes the review and leaves the form open.
    if (trust.shown) {
      trust.cancel();
      return;
    }
    // PRD #2905: the What's new form keeps no draft; closing it is Cancel.
    onClose(variant ? undefined : snapshot());
  };
  /**
   * The Discard button (#1247): close, and keep nothing. Blocked during a
   * start for `requestClose`'s reason.
   */
  const requestDiscard = () => {
    if (starting) return;
    onClose(undefined);
  };

  /**
   * A start the deck refused. The runtime files a failed action under its
   * global error as well; a MOUNTED dialog says it here, beside the values, so
   * that copy is dropped. An unmounted one leaves it alone — see `mounted`.
   */
  const failStart = (cause: unknown) => {
    if (!mounted.current) return;
    runtime.clearError();
    const message = messageOf(cause);
    // PRD #1223 audit V3: the structured cleanup is read FIRST. Deck loss
    // clears the form and shows the refusal as prose beside the deck field and
    // nothing else, so classifying such a failure as deck loss would drop the
    // roles that may still be running —
    // and `isDeckGoneError` reads the start of the message for the same
    // reason, since a role name is interpolated into this sentence.
    const cleanup = cause instanceof LaunchCleanupError ? cause.unconfirmedStops : undefined;
    if (cleanup === undefined && isDeckGoneError(message)) {
      deckGone(message);
      return;
    }
    setFormError(startRefusalWords(message));
    setFormCleanup(cleanup);
    setPhase("idle");
  };

  /** Issue #1240: the deck's search of this directory for this filter, when that is what is on screen. */
  const searchedHere = searched !== undefined && listing !== undefined && filter !== "" && searched.path === listing.path && searched.filter === filter ? searched.listing : undefined;
  const rows = useMemo<DirectoryRow[]>(() => {
    if (!listing) return [];
    const up: DirectoryRow[] = listing.parent === undefined ? [] : [{ kind: "up", path: listing.parent }];
    return [...up, ...filterDirectoryEntries((searchedHere ?? listing).entries, filter).map((entry): DirectoryRow => ({ kind: "entry", entry }))];
  }, [filter, listing, searchedHere]);

  /*
    Issue #1240: what `loadListing` needs to know about the browser at the
    moment it asks — which decks honour listing options, and whether Show
    hidden is on — rewritten every render, and by `toggleHidden` directly so a
    reload it starts sees the new value before the next render does.
  */
  const browse = useRef<{ showHidden: boolean; filter: string; supports: Set<string>; cursor: number; row?: Focus }>({ showHidden, filter, supports: new Set<string>(), cursor });
  const cursorRow = rows[cursor];
  browse.current = {
    showHidden,
    filter,
    supports: new Set(choices.flatMap((choice) => (choice.listingOptions ? [choice.deckId] : []))),
    cursor,
    // The row the cursor is on, by identity — what a reload that lands after
    // the user moved puts the cursor back on.
    ...(cursorRow?.kind === "entry" ? { row: { path: cursorRow.entry.path, name: cursorRow.entry.displayName } } : {}),
  };
  /**
   * Issue #1240: where a search that lands after a Show hidden reload should
   * put the cursor — and the cursor that reload left, so a user who has moved
   * since is not moved back.
   */
  const searchFocus = useRef<{ focus: Focus; cursor: number } | undefined>(undefined);

  /**
   * List `path` on the captured deck (its home when absent), then put the
   * cursor on `focusPath` — the directory just left, when going up — or else
   * on the first subdirectory rather than on `..`.
   *
   * `onFailure` says what a failure that is not deck loss does. `report`
   * shows it in the panel. `home` is the deck's configured default
   * directory's fallback (PRD #1223): the deck vetted that path when it
   * answered the options query, but it can vanish before the listing lands,
   * and a browser that opened on an error would be a worse start than the home
   * it replaces. `quiet` shows nothing and leaves the next request to the
   * caller — a draft's restore (#1247), which falls back to where a fresh
   * form starts and says why in its own words.
   *
   * The answer is what became of the request, for a caller that has more to
   * do once it lands; every other caller ignores it.
   */
  const loadListing = useCallback(async (deckId: string, path?: string, focusPath?: string | Focus, onFailure: "report" | "home" | "quiet" = "report", keepFilter = false): Promise<ListingOutcome> => {
    const seq = ++listingSeq.current;
    /** Where the cursor was when this reload began, so one the user moves during it is kept. */
    const startCursor = browse.current.cursor;
    setListingError(undefined);
    setListingState((current) => (current === "ready" ? current : "loading"));
    try {
      const options = directoryListingOptions(browse.current.supports.has(deckId), browse.current.showHidden);
      const reply = await (options ? runtime.listDirectories(deckId, path, options) : runtime.listDirectories(deckId, path));
      if (seq !== listingSeq.current) return { kind: "stale" };
      if (reply.kind === "unsupported") {
        setListing(undefined);
        setListingState("unsupported");
        return { kind: "unsupported" };
      }
      for (const entry of reply.entries) projectMarks.current.set(entry.path, entry.isProject);
      setListing(reply);
      setListingState("ready");
      // Issue #1240: a Show hidden reload keeps the filter the user typed —
      // and, on a truncated listing, the deck search re-runs for it with the
      // new setting — so the cursor is placed among the rows it leaves.
      const kept = keepFilter ? browse.current.filter : "";
      if (!keepFilter) setFilter("");
      searchSeq.current += 1;
      setSearched(undefined);
      setSearchError(undefined);
      // A Show hidden reload is of the directory on screen, which stays
      // browsable meanwhile: if the user moved while it was out, the row they
      // are on NOW is the one to keep, not the one the toggle was on.
      const moved = keepFilter && browse.current.cursor !== startCursor;
      const requested = typeof focusPath === "string" ? { path: focusPath } : focusPath;
      const focus = moved ? browse.current.row : requested;
      const shown = filterDirectoryEntries(reply.entries, kept);
      const offset = reply.parent === undefined ? 0 : 1;
      const focused = focusIndex(shown, focus);
      const landed = focused >= 0 ? focused + offset : shown.length > 0 ? offset : 0;
      searchFocus.current = keepFilter && focus ? { focus, cursor: landed } : undefined;
      setCursor(landed);
      return { kind: "listed", listing: reply };
    } catch (cause) {
      if (seq !== listingSeq.current) return { kind: "stale" };
      const message = messageOf(cause);
      if (isDeckGoneError(message)) {
        deckGone(message);
        return { kind: "stale" };
      }
      if (onFailure === "home" && path !== undefined) {
        void loadListing(deckId);
        return { kind: "failed" };
      }
      if (onFailure === "quiet") return { kind: "failed" };
      setListingError(message);
      setListingState((current) => (current === "ready" ? current : "failed"));
      return { kind: "failed" };
    }
  }, [deckGone, runtime]);

  /**
   * Choosing a deck in the deck field: capture its wire id — once, here — and
   * ask THAT deck for its new-agent options and then its first listing. Choosing
   * the deck already chosen changes nothing and only moves on to the browser,
   * so Enter on a preselected deck does what the wizard's one keystroke did.
   *
   * **The listing waits for the options, deliberately** (PRD #1223): the
   * options carry the deck's configured `defaultDir`, and the browser opens
   * THERE when the deck names one — the folder most agents on that deck are
   * started under — and in the daemon user's home otherwise. Listing home in
   * parallel and then jumping would flash one directory and land on another.
   * `..` still walks above the default; it is a starting point, not a root.
   * An options query that fails for any reason but a lost deck still lists
   * home, so the browser never waits on a setting.
   *
   * `resume` is a saved draft's directory and Mode (#1247), replayed through
   * {@link resumeDraft} once the options have answered, in place of the
   * default directory.
   */
  const chooseDeck = (choice: DeckChoice | undefined, resume?: Resume) => {
    if (!choice || choice.reason !== undefined || phase !== "idle") return;
    setHighlight(choice.deckId);
    setFocusRequest({ to: choice.clusterDeck ? "form" : "browser" });
    if (deck?.deckId === choice.deckId) return;
    clearDeckDependents(true);
    setDeck(choice);
    setDeckNotice(undefined);
    const deckId = choice.deckId;
    const seq = ++optionsSeq.current;
    if (choice.clusterDeck) {
      // PRD #2662 M9a: no directory of this deck's is offered, so none is
      // listed, and its own sizes stand beside the ones typed here. A deck
      // that does not say them leaves the fields naming no number.
      void runtime.substrate?.settings(deckId).then((reply) => {
        if (seq !== optionsSeq.current || reply.state !== "answered") return;
        const size = (key: string) => reply.answer.entries.find((entry) => entry.key === key)?.value;
        // The setting, or what the deck was installed with.
        const image = size("image") ?? size("agent_image");
        setDeckSizes({ cpu: size("size.cpu"), memory: size("size.memory"), image: image && shortImage(image) });
      }, () => undefined);
    } else {
      setListingState("loading");
      resumePending.current = resume;
    }
    void (async () => {
      let startAt: string | undefined;
      try {
        const answer = await runtime.newAgentOptions(deckId);
        if (seq !== optionsSeq.current) return;
        setOptions(answer);
        if (answer.kind === "deck") startAt = answer.defaultDir;
        if (!commandTouched.current) {
          // PRD #2905: What's new's agent is the crate's choice, which
          // passes over a last command that could not act on the seed.
          if (variant?.agentCommand) setCommand(answer.askCommand ?? NO_ASK_COMMAND);
          else setCommand(answer.kind === "deck" ? seedCommand(answer.defaultCommand, answer.lastCommand) : seedCommand(undefined, answer.lastCommand));
        }
      } catch (cause) {
        if (seq !== optionsSeq.current) return;
        const message = messageOf(cause);
        if (isDeckGoneError(message)) {
          deckGone(message);
          return;
        }
        setOptionsError(message);
      }
      if (choice.clusterDeck) return;
      if (variant?.hidden.has("directory")) chooseFixedDirectory(deckId, variant.directory ?? null);
      else if (resume) void resumeDraft(deckId, resume, startAt);
      else void loadListing(deckId, startAt, undefined, startAt !== undefined ? "home" : "report");
    })();
  };

  /**
   * PRD #2905 — a variant's fixed directory, chosen for the user once its
   * deck's options have answered. It is not listed: the caller named it, and
   * the form shows neither the path nor a Mode, all a listing would add.
   * `null` (the caller has none) leaves nothing chosen: the form says why
   * ({@link NewAgentVariant}'s `noDirectory`) and starts nothing.
   */
  const chooseFixedDirectory = (deckId: string, path: string | null) => {
    setListingState("idle");
    if (path !== null) confirmDirectory(path, path, false, { deckId, mode: undefined });
  };

  /**
   * #1247 — a saved draft's directory, replayed against the deck as it is NOW.
   *
   * The chosen directory (or, with none chosen, where the browser was) is
   * listed afresh: a directory the deck still lists is chosen again exactly as
   * Use this directory chooses it, by the path the deck returns now, which
   * re-asks for its orchestrations; one it cannot list is dropped with a note
   * and the browser opens where a fresh form would. Its saved Mode waits in
   * {@link pendingMode} for the Mode row to offer it.
   *
   * **Anything the user does meanwhile wins.** Choosing another deck, or the
   * deck leaving, clears {@link resumePending}; browsing makes this listing
   * stale. Either way nothing here is applied over it.
   *
   * No path is built here either: every path sent is one the deck returned
   * when the draft was made.
   */
  const resumeDraft = async (deckId: string, resume: Resume, startAt?: string) => {
    const wanted = resume.directory?.path ?? resume.browsing;
    const fresh = () => void loadListing(deckId, startAt, undefined, startAt !== undefined ? "home" : "report");
    if (wanted === undefined) {
      resumePending.current = undefined;
      fresh();
      return;
    }
    const outcome = await loadListing(deckId, wanted, undefined, "quiet");
    if (resumePending.current !== resume) return;
    resumePending.current = undefined;
    if (outcome.kind === "failed" || outcome.kind === "unsupported") {
      // Everything that hung off the directory goes with it, and each loss is
      // named: its Mode too, since a Mode is chosen for a directory.
      const dropped = resume.directory ? [DRAFT_DIRECTORY_GONE, ...(resume.modeTouched !== false && resume.mode !== NO_MODE.id ? [DRAFT_MODE_GONE] : [])] : [];
      if (dropped.length > 0) setRestoreNotes((notes) => [...(notes ?? []), ...dropped]);
      // A deck that cannot list at all leaves the panel saying so, as a fresh
      // form on it does; listing its default directory would say the same twice.
      if (outcome.kind === "failed") fresh();
      return;
    }
    if (outcome.kind === "listed" && resume.directory) {
      confirmDirectory(outcome.listing.path, outcome.listing.displayPath, outcome.listing.inGitRepo === true, { deckId, mode: resume.modeTouched === false ? undefined : resume.mode });
    }
  };

  /**
   * The deck field's preselection — the only eligible deck, or the one whose
   * header opened the flow — is CHOSEN on open, so its listing loads at once
   * and there is no Next to press. Otherwise focus starts on the deck field,
   * the first control left unsatisfied.
   *
   * # A saved draft (#1247)
   *
   * Restoring is REPLAYING, not copying. A typed Name and an edited Command
   * are put back as they were — they are the user's own text, and no answer
   * from the deck can invalidate them. Everything else is re-derived: the deck
   * is chosen again only while it can still take a spawn, which re-asks it for
   * its options (so an untouched Command is seeded from what the deck says
   * NOW, and the agent registry is the current one); its directory is
   * re-listed and re-chosen only if the deck still lists it
   * ({@link resumeDraft}); and its Mode chip is chosen only once the fresh
   * answers offer it, which also regenerates an untouched orchestration Name
   * against the run titles live now. The project markers are not saved at
   * all: the fresh listing produces them, and an unmarked directory is asked
   * for its orchestrations anyway.
   *
   * A deck the flow was opened FOR — `initialDeckId` — outranks the draft's.
   * On another deck the draft keeps only its Name and Command, exactly as a
   * change of deck in the field does, and a note says what was not restored.
   */
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current) return;
    opened.current = true;
    const preselected = choices.find((choice) => choice.deckId === highlight);
    const eligible = preselected !== undefined && preselected.reason === undefined;
    const saved = savedDraft.current;
    let resume: Resume | undefined;
    if (saved) {
      if (saved.nameTouched) {
        nameTouched.current = true;
        setName(saved.name);
      }
      if (saved.commandTouched) {
        commandTouched.current = true;
        setCommand(saved.command);
      }
      if (saved.repository) setRepository(saved.repository);
      const notes = draftHasEdits(saved) && !again ? [DRAFT_RESTORED] : [];
      if (saved.deckId !== undefined) {
        const savedName = displayText(saved.deckName ?? "The daemon", DISPLAY_LIMITS.name);
        if (eligible && preselected.deckId === saved.deckId) {
          resume = {
            ...(saved.browsing !== undefined ? { browsing: saved.browsing } : {}),
            ...(saved.directory ? { directory: saved.directory } : {}),
            mode: saved.mode,
            ...(saved.modeTouched !== undefined ? { modeTouched: saved.modeTouched } : {}),
          };
        } else if (initialDeckId !== undefined && initialDeckId !== saved.deckId) {
          if (saved.directory) notes.push(draftOtherDeck(savedName));
        } else {
          notes.push(draftDeckGone(savedName, saved.directory !== undefined));
        }
      }
      if (notes.length > 0) setRestoreNotes(notes);
    }
    if (eligible) chooseDeck(preselected, resume);
    else setFocusRequest({ to: "deck" });
  });

  /**
   * A directory the deck returned, chosen: the Name follows it while untouched,
   * and the deck is asked for its orchestrations. Agent and Command stay — they
   * hang off the deck, not the directory.
   *
   * The Mode (issue #2895): a chip the user chose by hand is kept while the
   * row still offers it, except an orchestration, which belongs to the
   * project being left. Otherwise the row follows its default for the new
   * directory — `dispatcher` inside a git repository, No mode outside one. A
   * restored draft's Mode, No mode included, waits in {@link pendingMode} and
   * wins over that default.
   */
  const confirmDirectory = (path: string, displayPath: string, inGitRepo: boolean, restoring?: { deckId: string; mode: string | undefined }) => {
    // A restore (#1247) runs from the reply to a request this render did not
    // make, so it names the deck it captured rather than reading `deck`.
    const deckId = restoring?.deckId ?? deck?.deckId;
    if (deckId === undefined || phase !== "idle") return;
    setTarget({ path, displayPath, inGitRepo });
    const keptChoice = restoring || isOrchestrationModeId(modeChoice) ? undefined : modeChoice;
    if (keptChoice !== modeChoice) setModeChoice(undefined);
    // An untouched Name follows the Mode it keeps, as `selectMode` names it:
    // `add a deck` keeps its own name across a change of directory (Greptile
    // on PR #2909), every other mode takes the directory's.
    if (!nameTouched.current) setName(variant?.name !== undefined ? variant.name : keptChoice === ADD_DECK_KIND ? ADD_DECK_AGENT_NAME : directoryLabel(path));
    pendingMode.current = restoring?.mode;
    setOrchestrations(undefined);
    setOrchestrationsError(undefined);
    setFormError(undefined);
    setFormCleanup(undefined);
    setFocusRequest({ to: "form" });
    // PRD #1223 M6: the deck's orchestrations for this directory — asked unless
    // a listing already marked it as no project. The deck answers `not_project`
    // for an ordinary directory, so asking about an unmarked one is safe.
    const orchestrationsSeqNow = ++orchestrationsSeq.current;
    const queryOrchestrations = runtime.newAgentOrchestrations;
    // PRD #2905: a plain-only variant offers no orchestration, so it asks for none.
    const asking = !plainOnly && queryOrchestrations !== undefined && projectMarks.current.get(path) !== false;
    setOrchestrationsPending(asking);
    if (asking) {
      void (async () => {
        try {
          const answer = await queryOrchestrations(deckId, path);
          if (orchestrationsSeqNow !== orchestrationsSeq.current) return;
          setOrchestrations(answer);
          setOrchestrationsPending(false);
        } catch (cause) {
          if (orchestrationsSeqNow !== orchestrationsSeq.current) return;
          setOrchestrationsPending(false);
          const message = messageOf(cause);
          if (isDeckGoneError(message)) deckGone(message);
          else setOrchestrationsError(message);
        }
      })();
    }
  };

  const confirmCurrent = () => {
    if (listing) confirmDirectory(listing.path, listing.displayPath, listing.inGitRepo === true);
  };

  const goUp = () => {
    if (deck && listing?.parent !== undefined) void loadListing(deck.deckId, listing.parent, listing.path);
  };

  /**
   * Issue #1240 — Show hidden, on a deck that honours listing options: the
   * directory on screen is listed again with `.`-named directories included
   * (or left out). The filter stays, a deck search it had made is made again
   * with the new setting, and the cursor stays on the row it was on — by
   * name as well as path — when that row is still listed.
   */
  const toggleHidden = (next: boolean) => {
    if (!deck?.listingOptions || busy) return;
    setShowHidden(next);
    browse.current = { ...browse.current, showHidden: next };
    const current = rows[cursor];
    const focus = current?.kind === "entry" ? { path: current.entry.path, name: current.entry.displayName } : undefined;
    if (listing) void loadListing(deck.deckId, listing.path, focus, "report", true);
  };

  /*
    Issue #1240 — past the cap. When the deck's cap truncated the listing on
    screen, the filter cannot find a directory the listing never received, so
    once typing pauses the deck is asked to search the same directory for it:
    the deck applies the filter BEFORE its cap, and its answer replaces the
    listing's entries while that filter and that directory stay on screen. A
    listing that was not truncated is complete, so the filter keeps narrowing
    it here with no round trip. A deck without listing options is never asked.
  */
  /*
    Read through a ref rather than depended on: a fleet snapshot can replace
    both every 150 ms on a busy deck, and a dependency on either would restart
    the debounce each time, so the search might never be sent.
  */
  const searchDeps = useRef({ runtime, deckGone });
  searchDeps.current = { runtime, deckGone };
  useEffect(() => {
    if (!deck?.listingOptions || !listing?.truncated || filter === "") {
      // Nothing to search for (the filter was cleared, say): a request still
      // in flight answers nothing on screen, including its failure.
      searchSeq.current += 1;
      setSearchError(undefined);
      return;
    }
    if (searched && searched.path === listing.path && searched.filter === filter) return;
    const seq = ++searchSeq.current;
    const deckId = deck.deckId;
    const path = listing.path;
    const wanted = filter;
    const timer = setTimeout(() => {
      void (async () => {
        try {
          const options = directoryListingOptions(true, browse.current.showHidden, wanted);
          const reply = await searchDeps.current.runtime.listDirectories(deckId, path, options);
          if (seq !== searchSeq.current || reply.kind !== "listing") return;
          for (const entry of reply.entries) projectMarks.current.set(entry.path, entry.isProject);
          setSearchError(undefined);
          setSearched({ path, filter: wanted, listing: reply });
          const offset = listing.parent === undefined ? 0 : 1;
          const shown = filterDirectoryEntries(reply.entries, wanted);
          const pending = searchFocus.current;
          searchFocus.current = undefined;
          const focused = focusIndex(shown, pending?.focus);
          // On the row a Show hidden reload was on — unless the user has
          // moved since that reload — or else where the cursor is, kept inside
          // the rows this answer leaves.
          setCursor((current) => (focused >= 0 && pending?.cursor === current ? focused + offset : Math.max(0, Math.min(current, shown.length + offset - 1))));
        } catch (cause) {
          if (seq !== searchSeq.current) return;
          const message = messageOf(cause);
          if (isDeckGoneError(message)) searchDeps.current.deckGone(message);
          else setSearchError(message);
        }
      })();
    }, DECK_SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [deck, filter, listing, searched]);
  /** A search is on its way: the filter is on a truncated listing and the deck has not answered for it yet. */
  const searching = deck?.listingOptions === true && listing?.truncated === true && filter !== "" && searchedHere === undefined && searchError === undefined;

  /**
   * The Filter box's one change path: the text, a cleared search error, and
   * the cursor back at the top of the narrowed listing.
   */
  const changeFilter = (value: string) => {
    setFilter(value);
    setSearchError(undefined);
    setCursor(0);
  };

  /** The TUI picker's Enter / `l` / Right: a directory with no subdirectories is confirmed, otherwise the row under the cursor is entered. */
  const openRow = () => {
    if (!deck || !listing) return;
    if (listing.entries.length === 0) {
      confirmCurrent();
      return;
    }
    const row = rows[cursor];
    if (!row) return;
    if (row.kind === "up") goUp();
    else void loadListing(deck.deckId, row.entry.path);
  };

  const agents: NewAgentOption[] = options?.kind === "deck" ? options.agents : options?.kind === "unsupported" ? options.desktopAgents : [];
  const authoring = authoringModes(inCluster ? undefined : options);
  const orchestrationOffer = orchestrationModes(orchestrations);
  const orchestrationChips = orchestrationOffer.offered.map((orchestration) => ({
    id: orchestrationModeId(orchestration.name),
    label: `Orch: ${displayText(orchestration.displayName, DISPLAY_LIMITS.name)}`,
    orchestration,
  }));
  /**
   * Issue #2895: `dispatcher` leads the row, then No mode — one click or one
   * arrow key away — then the orchestrations and the other authoring agents,
   * the TUI's order. A deck that cannot compose a dispatcher offers none, and
   * the row starts at No mode.
   */
  const dispatcherChip = authoring.offered.filter((mode) => mode.kind === DISPATCHER_KIND).map((mode) => ({ id: mode.kind, label: mode.label }));
  const modes: { id: ModeId; label: string }[] = [
    ...dispatcherChip,
    NO_MODE,
    ...orchestrationChips.map(({ id, label }) => ({ id, label })),
    ...authoring.offered.filter((mode) => mode.kind !== DISPATCHER_KIND).map((mode) => ({ id: mode.kind, label: mode.label })),
  ];
  /**
   * PRD #1223 audit F2 — the project's namesake orchestrations, shown after
   * the ones that can be chosen and disabled with the reason. They are not in
   * `modes`, so neither a click nor the arrow keys can select one, and no
   * ambiguous name can reach the launch. One reason line per shared name.
   */
  const ambiguousChips = (orchestrationOffer.ambiguous ?? []).map((orchestration, index) => ({
    key: `ambiguous-${index}`,
    label: `Orch: ${displayText(orchestration.displayName, DISPLAY_LIMITS.name)}`,
    reason: ambiguousOrchestrationReason(orchestration.displayName),
  }));
  const ambiguousReasons = [...new Set(ambiguousChips.map((chip) => chip.reason))];
  /** Where the disabled namesakes sit in the Mode row: after the orchestrations that can be chosen. */
  const orchestrationEnd = dispatcherChip.length + 1 + orchestrationChips.length;
  /**
   * Issue #2895 — the row's default: `dispatcher` where it can work (the deck
   * reports the chosen directory inside a git repository, and offers the
   * dispatcher chip), and No mode otherwise, so the default never lands on a
   * choice that fails at launch.
   */
  const defaultMode: ModeId = target?.inGitRepo === true && dispatcherChip.length > 0 ? DISPATCHER_KIND : NO_MODE.id;
  /** The chip in force — the default whenever none was chosen, or the chosen one is not (or no longer) offered. */
  const mode: ModeId = plainOnly ? NO_MODE.id : modeChoice !== undefined && modes.some((candidate) => candidate.id === modeChoice) ? modeChoice : defaultMode;
  const selectedOrchestration: DaemonOrchestration | undefined = orchestrationChips.find((chip) => chip.id === mode)?.orchestration;
  const authoringKind: AuthoringKind | undefined = AUTHORING_MODES.find((candidate) => candidate.kind === mode)?.kind;
  const commandCopy = commandField(authoringKind);
  const defaultCommand = options?.kind === "deck" ? options.defaultCommand : undefined;
  /** The agent a blank Command starts where the agent has a seed to act on; absent where it starts the deck's default shell. */
  const blankStarts = authoringKind ? resolveAuthoringCommand("", defaultCommand, agents) : variant?.agentCommand ? (options?.askCommand ?? NO_ASK_COMMAND) : undefined;

  // PRD #1223 M6 — the TUI's Name rules, against the CHOSEN deck's own fleet
  // entry: never another deck's orchestrations, and never the selected deck's.
  const liveTitles = useMemo(() => (deck ? liveOrchestrationTitles(runtime.fleet, deck.deckId) : []), [deck, runtime.fleet]);
  const liveDirectories = useMemo(() => (deck ? liveOrchestrationDirectories(runtime.fleet, deck.deckId) : []), [deck, runtime.fleet]);
  const runTitle = selectedOrchestration ? orchestrationRunTitle(name, selectedOrchestration.name) : undefined;
  const titleTaken = runTitle !== undefined && liveTitles.includes(runTitle);
  const sameDirectory = selectedOrchestration !== undefined && orchestrations?.kind === "project" && liveDirectories.includes(orchestrations.path);

  /**
   * The TUI's `resuggest_name_for_selection` rules — landing on an
   * orchestration suggests the next free `<basename>-orchestrator-N`, and
   * landing on another mode restores the directory's basename — plus a
   * desktop-only case: landing on `add a deck`, which the TUI's form does not
   * offer, suggests `add a deck`. All only while the Name is untouched.
   */
  const selectMode = (id: ModeId) => {
    // A chip chosen by the user supersedes a draft's chip still waiting (#1247).
    pendingMode.current = undefined;
    setModeChoice(id);
    if (nameTouched.current || !target) return;
    const basename = directoryLabel(target.path);
    // Issue #2663: `add a deck` names the agent as the Add a deck button and
    // `remote setup` do.
    if (id === ADD_DECK_KIND) setName(ADD_DECK_AGENT_NAME);
    else setName(orchestrationChips.some((chip) => chip.id === id) ? suggestOrchestrationName(basename, liveTitles) : basename);
  };

  /**
   * #1247 — a draft's Mode chip, chosen as a click chooses it once the Mode row
   * offers it (so an untouched Name follows it, as the TUI's
   * `resuggest_name_for_selection` does), or dropped with a note once the
   * deck's options and the directory's orchestrations have both answered
   * without it. No dependency array: it reads this render's `modes`.
   */
  useEffect(() => {
    const wanted = pendingMode.current;
    if (wanted === undefined || !target) return;
    if (modes.some((candidate) => candidate.id === wanted)) {
      selectMode(wanted as ModeId);
      return;
    }
    const answered = (options !== undefined || optionsError !== undefined) && !orchestrationsPending;
    if (!answered) return;
    pendingMode.current = undefined;
    // The note says the form is back to No mode, so it is, even where the
    // row's default would be dispatcher (issue #2895).
    setModeChoice(NO_MODE.id);
    setRestoreNotes((notes) => [...(notes ?? []), DRAFT_MODE_GONE]);
  });

  /**
   * PRD #1223 M6 — launch the selected orchestration on the chosen deck. The
   * project path and the orchestration name are the deck's own spellings from
   * its answer; the Name is the run's title, sent only when it is not empty,
   * as the TUI sends it. The reply's `agentId` is the START role's.
   */
  /*
   * Whether the last press of Start was a pointer's click. Its review waits a
   * moment before it takes an answer, as the TUI's does after a click on
   * [Submit]: it can open under the pointer. `Enter` submits by a click with
   * `detail` 0 (or none at all), so a review the keyboard opened answers at once.
   */
  const startClicked = useRef(false);

  const submitOrchestration = async (orchestration: DaemonOrchestration) => {
    if (!deck || orchestrations?.kind !== "project" || titleTaken) return;
    setFormError(undefined);
    setFormCleanup(undefined);
    setPhase("starting");
    /*
     * PRD #1885 — ask the deck first. An approved, unchanged orchestration
     * starts exactly as before; otherwise the review dialog shows what it would
     * run, the form goes back to idle behind it, and nothing starts until the
     * user approves that text.
     */
    const launch = { deck, path: orchestrations.path, configRevision: orchestrations.configRevision, name };
    const checked = await trust.check({ deckId: deck.deckId, path: launch.path, orchestration: orchestration.name }, (approved) => launchOrchestration(orchestration, approvedLaunch(launch, approved), true), { deckName: deck.name, waits: startClicked.current });
    if (checked.kind === "approved") {
      await launchOrchestration(orchestration, launch, false);
      return;
    }
    if (!mounted.current) return;
    if (checked.kind === "refused") {
      failStart(new Error(checked.reason));
      return;
    }
    setPhase("idle");
  };

  /**
   * PRD #1885 review — the launch after the user approved the text the review
   * showed: with the config revision of THAT text, which the deck read when it
   * answered the approval, rather than the one the orchestrations were listed
   * at. After a `trust-text-changed` refresh those differ, and the listed one
   * would be refused as stale although the user approved the current text. A
   * config that moves again after the approval is still refused by the deck's
   * revision check.
   */
  const approvedLaunch = <T extends { configRevision?: string }>(launch: T, approved: ProjectTrustView): T => (
    approved.configRevision === undefined ? launch : { ...launch, configRevision: approved.configRevision }
  );

  /**
   * The launch itself, once the deck has said the orchestration is approved.
   * `afterReview` is true when it runs from the review's Approve and start: a
   * `not-approved` refusal then (the config changed yet again) is said rather
   * than reviewed once more, so the two can never loop.
   */
  const launchOrchestration = async (
    orchestration: DaemonOrchestration,
    launch: { deck: DeckChoice; path: string; configRevision?: string; name: string },
    afterReview: boolean,
  ) => {
    const { deck: chosen } = launch;
    if (mounted.current) {
      setFormError(undefined);
      setFormCleanup(undefined);
      setPhase("starting");
    }
    const title = orchestrationRunTitle(launch.name, orchestration.name);
    try {
      const result = await runtime.runAction({
        type: "start_orchestration",
        deckId: chosen.deckId,
        path: launch.path,
        orchestration: orchestration.name,
        ...(launch.name !== "" ? { displayTitle: launch.name } : {}),
        ...(launch.configRevision ? { configRevision: launch.configRevision } : {}),
      });
      if (result.agentId === undefined) {
        onNotAppeared({ deckName: chosen.name, agentName: title });
        return;
      }
      if (!mounted.current) return;
      setPhase("waiting");
      setAwaiting({ deckId: chosen.deckId, agentId: result.agentId, incarnation: result.agentIncarnation, deckName: chosen.name, agentName: title });
    } catch (cause) {
      // PRD #1885: the deck refused it as not approved — its config changed
      // after the check. Show the text it has now; nothing was started.
      if (!afterReview && mounted.current && isNotApproved(messageOf(cause))) {
        const checked = await trust.check({ deckId: chosen.deckId, path: launch.path, orchestration: orchestration.name }, (approved) => launchOrchestration(orchestration, approvedLaunch(launch, approved), true), { deckName: chosen.name, waits: startClicked.current });
        if (checked.kind === "review") {
          runtime.clearError();
          setPhase("idle");
          return;
        }
        if (checked.kind === "refused") {
          failStart(new Error(checked.reason));
          return;
        }
      }
      failStart(cause);
    }
  };

  /**
   * PRD #2662 M9f — have the repository on the form read and reviewed, on a
   * deck in a cluster. Only what the form itself needs is checked here: what
   * the deck takes as a repository or a size is the deck's to say.
   */
  const reviewRepository = () => {
    const missing = repository.url.trim() === "" ? NO_REPOSITORY : repository.starts !== "team" && command.trim() === "" ? NO_COMMAND : undefined;
    setFormError(missing);
    setFormCleanup(undefined);
    if (missing !== undefined) return;
    const task = repository.task.trim();
    setReviewing({ ...(replacing ? { replaces: replacing.agentId } : {}), ...(name.trim() ? { name: name.trim() } : {}), ...repositoryRequest(repository), ...(repository.starts === "team" ? (task ? { task } : {}) : { command }) });
  };

  const repositoryApi = runtime.repositoryStart;

  /** What the repository can start; the team that is started again with its branches named as they were. */
  const readRepository = async (deckId: string, asked: AskedRepositoryStart, api: NonNullable<typeof repositoryApi>): Promise<ReviewedRepository> => {
    const found = await api.resolve(deckId, asked);
    const named = replacing?.start.branches;
    const at = found.starts.findIndex(({ start }) => start.orchestration !== undefined && start.orchestration === replacing?.start.orchestration);
    if (!named || at < 0) return found;
    try {
      const same = await api.nameBranches(found, found.starts[at].start, named.base, named.role);
      return { ...found, starts: found.starts.map((one, index) => index === at ? same : one) };
    } catch {
      /* Its project file's names, which the review shows. */
      return found;
    }
  };

  /** Start what the review approved: the deck fills in what a team's roles run. */
  const startReviewed = (prepared: PreparedRepositoryStart, start: DeckRepositoryStart) => {
    setReviewing(undefined);
    /* It was closed. */
    setFailed(undefined);
    if (!deck) return;
    const from = { ...repositoryRequest(repository).repository, prepared: prepared.prepared };
    if (repository.starts !== "team") {
      void startAgent({ repository: from, command, ...(repository.starts === "dispatcher" ? { authoringKind: repository.starts } : {}) });
      return;
    }
    const title = orchestrationRunTitle(name, start.orchestration ?? "");
    setPhase("starting");
    void runtime.runAction({ type: "start_repository_team", deckId: deck.deckId, repository: from, projectDir: prepared.project_dir, start, ...(name.trim() ? { displayTitle: name.trim() } : {}) }).then((result) => {
      if (result.agentId === undefined) {
        onNotAppeared({ deckName: deck.name, agentName: title });
        return;
      }
      if (!mounted.current) return;
      setPhase("waiting");
      setAwaiting({ deckId: deck.deckId, agentId: result.agentId, incarnation: result.agentIncarnation, deckName: deck.name, agentName: title });
    }).catch(failStart);
  };

  const submit = async () => {
    if (!deck || phase !== "idle") return;
    if (inCluster) {
      reviewRepository();
      return;
    }
    if (!target) return;
    if (selectedOrchestration) {
      await submitOrchestration(selectedOrchestration);
      return;
    }
    setFormError(undefined);
    setFormCleanup(undefined);
    // An authoring agent's blank Command resolves here, where the TUI resolves
    // it, and the field keeps what the user typed. A variant's agent command
    // too (PRD #2905): its agent has a seed to act on.
    const startCommand = command.trim() ? command : (blankStarts ?? command);
    await startAgent({
      cwd: target.path,
      ...(startCommand.trim() ? { command: startCommand } : {}),
      ...(authoringKind ? { authoringKind } : {}),
      ...(variant?.start?.whatsNew ? { whatsNew: variant.start.whatsNew } : {}),
    });
  };

  /** Send one agent's start to the chosen deck and wait for the deck to list it, or show why it did not start. */
  const startAgent = async (start: Omit<Extract<DeckAction, { type: "start_agent" }>, "type" | "deckId" | "displayName">) => {
    if (!deck) return;
    setPhase("starting");
    // Trimmed, as the TUI's `resolve_display_name` trims a plain agent's Name
    // before it becomes `StartAgent.display_name`; a blank one is not sent.
    const agentName = name.trim();
    try {
      const result = await runtime.runAction({ type: "start_agent", deckId: deck.deckId, ...start, ...(agentName ? { displayName: agentName } : {}) });
      // PRD #211: a start the deck accepted counts towards the Antigravity
      // notice when it starts Antigravity — the crate decides that from the
      // command, as the TUI's New Agent submit does. Only this plain start
      // announces: an orchestration's roles, a restore and a dispatch do not.
      if (result.ok !== false) announceNewAgentStart(start.command);
      if (result.agentId === undefined) {
        onNotAppeared({ deckName: deck.name, agentName });
        return;
      }
      if (!mounted.current) return;
      setPhase("waiting");
      setAwaiting({ deckId: deck.deckId, agentId: result.agentId, incarnation: result.agentIncarnation, deckName: deck.name, agentName });
    } catch (cause) {
      failStart(cause);
    }
  };


  // -- the wait for the fleet (M5) --------------------------------------------
  const settled = useRef(false);
  const callbacks = useRef({ onAppeared, onNotAppeared });
  callbacks.current = { onAppeared, onNotAppeared };
  useEffect(() => {
    if (!awaiting || settled.current) return;
    if (fleetLists(runtime.fleet, awaiting.deckId, awaiting.agentId, awaiting.incarnation)) {
      settled.current = true;
      callbacks.current.onAppeared({ deckId: awaiting.deckId, agentId: awaiting.agentId, incarnation: awaiting.incarnation });
    }
  }, [awaiting, runtime.fleet]);
  useEffect(() => {
    if (!awaiting) return;
    const timer = window.setTimeout(() => {
      if (settled.current) return;
      settled.current = true;
      callbacks.current.onNotAppeared({ deckName: awaiting.deckName, agentName: awaiting.agentName });
    }, appearTimeoutMs);
    return () => window.clearTimeout(timer);
  }, [appearTimeoutMs, awaiting]);

  /**
   * `aria-modal="true"` below made true, the way the agent pane makes it true.
   *
   * The attribute says the rest of the interface is unavailable; without this
   * it was not. The overview stays mounted behind the backdrop, so Tab walked
   * straight out of the dialog and into it — the deck groups, the column
   * picker, Refresh, and the New agent button that opened this — and nothing
   * gave focus back to that button on the way out. `useInertBackground` is
   * PRD #1105's answer to exactly that on the agent pane, so this reuses it
   * rather than forking a second, keyboard-only trap beside it: it marks every
   * element that is not an ancestor of this dialog `inert`, which takes the
   * background out of the tab order AND out of hit testing, moves focus inside,
   * and restores it to the opener on close. See that hook for why it walks
   * siblings.
   *
   * The literal `true`: this component is mounted only while the flow is open
   * (`AgentOverview` renders it behind `newAgent &&`), so "open" is its whole
   * lifetime and closing is an unmount. The hook's restore runs from the
   * effect cleanup, which an unmount runs too.
   *
   * Declared BEFORE the focus effect below on purpose. Effects run in
   * declaration order, and the hook captures the opener in the first of its
   * own: called after that one, it would capture whichever control the dialog
   * had just focused and hand focus back to an element of this dialog's that is
   * about to be unmounted. (The open effect above focuses nothing itself: it
   * only files a request that the focus effect carries out.)
   */
  const dialogRef = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);

  // -- focus: the first unsatisfied control, then onward as each is satisfied --
  // On open, the deck field — or, with a deck preselected, the browser; after
  // choosing a deck, the browser; after confirming a directory, the form. Each
  // request is consumed once it lands, so a listing that arrives later (the
  // user browsing) moves nothing.
  useEffect(() => {
    if (!focusRequest) return;
    if (focusRequest.to === "deck") {
      deckListRef.current?.focus();
    } else if (focusRequest.to === "form") {
      // PRD #2662 M9h: a form that is filled in already waits at its last
      // field, as the TUI's does: Enter reviews it.
      const last = replacing ? commandRef.current ?? taskRef.current : null;
      // A variant that hides Name starts at Command (PRD #2905).
      (last ?? repositoryRef.current ?? nameRef.current ?? commandRef.current)?.focus();
    } else {
      if (listingState === "loading" || listingState === "idle") return;
      // With no listing there is nothing to choose, and another deck is the
      // one thing left to do.
      if (listingState === "unsupported" || listingState === "failed") deckListRef.current?.focus();
      // A listing that lands while the user is typing in the filter leaves the
      // caret where it is.
      else if (document.activeElement !== filterRef.current) directoryListRef.current?.focus();
    }
    setFocusRequest(undefined);
  }, [focusRequest, listing, listingState]);
  /**
   * A start in flight disables every control in the dialog at once (audit F5),
   * including the one that had focus — the pressed Start, or the Name field a
   * start by Enter left it in. A browser then blurs that control to `<body>`
   * at its next rendering update, AFTER the commit, and nothing commits again
   * until the daemon answers, so `useInertBackground`'s per-commit check never
   * sees focus leave: it sat on `<body>` behind an `aria-modal` dialog for the
   * whole start. Moving it to the dialog itself here, in the commit that
   * disables the controls and before that rendering update, keeps it on the
   * one element still focusable. Focus elsewhere — a review dialog beside this
   * one — is left where it is.
   *
   * A start that ends back in the form (refused, failed) gives focus back to
   * the control that had it, so the user carries on from there rather than
   * Tabbing in from the dialog's frame (PR #2301 review). Only while focus is
   * still on the frame and that control is still there and enabled: a review
   * dialog that took focus, or a refusal that cleared the form, keeps its own.
   */
  const focusBeforeStart = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const node = dialogRef.current;
    if (!node) return;
    if (starting) {
      const active = document.activeElement;
      if (active instanceof HTMLElement && active !== node && node.contains(active)) {
        focusBeforeStart.current = active;
        node.focus();
      }
      return;
    }
    const before = focusBeforeStart.current;
    focusBeforeStart.current = null;
    if (phase === "idle" && before?.isConnected && !before.matches(":disabled") && document.activeElement === node) before.focus();
  }, [starting, phase, dialogRef]);
  const activeRowId = `${titleId}-row-${cursor}`;
  useEffect(() => {
    document.getElementById(activeRowId)?.scrollIntoView?.({ block: "nearest" });
  }, [activeRowId, rows]);

  const busy = phase !== "idle";
  /** The form's fields wait for a directory: until one is chosen there is nothing to start in. */
  const formDisabled = busy || !(inCluster || target);


  // -- keys --------------------------------------------------------------------
  const onDeckKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    if (busy) return;
    const index = usable.findIndex((choice) => choice.deckId === highlight);
    if (event.key === "ArrowDown" || event.key === "j") {
      event.preventDefault();
      if (usable.length) setHighlight(usable[(index + 1) % usable.length].deckId);
    } else if (event.key === "ArrowUp" || event.key === "k") {
      event.preventDefault();
      if (usable.length) setHighlight(usable[(index <= 0 ? usable.length : index) - 1].deckId);
    } else if (event.key === "Enter") {
      event.preventDefault();
      chooseDeck(usable.find((choice) => choice.deckId === highlight));
    }
  };

  const onDirectoryKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    if (busy || event.ctrlKey || event.metaKey || event.altKey) return;
    switch (event.key) {
      case "ArrowDown":
      case "j":
        event.preventDefault();
        if (rows.length) setCursor((current) => (current + 1) % rows.length);
        return;
      case "ArrowUp":
      case "k":
        event.preventDefault();
        if (rows.length) setCursor((current) => (current <= 0 ? rows.length : current) - 1);
        return;
      case "Enter":
      case "ArrowRight":
      case "l":
        event.preventDefault();
        openRow();
        return;
      case "ArrowLeft":
      case "Backspace":
      case "h":
        event.preventDefault();
        goUp();
        return;
      case " ":
        event.preventDefault();
        confirmCurrent();
        return;
      case "/":
        event.preventDefault();
        filterRef.current?.focus();
        return;
      case ".":
        // Issue #1240: Show hidden, from the list, where the TUI picker's
        // other keys live — only on a deck that can show them.
        if (!deck?.listingOptions) return;
        event.preventDefault();
        toggleHidden(!showHidden);
        return;
      case "q":
        // Only here, in the browser's list: typed into Name, Command or the
        // filter, `q` is a letter.
        event.preventDefault();
        requestClose();
        return;
      case "Escape":
        // The TUI picker's Esc: a filter is cleared first, and only an
        // unfiltered list cancels.
        if (filter) {
          event.preventDefault();
          event.stopPropagation();
          setFilter("");
        }
        return;
      default:
    }
  };

  const onFilterKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (rows.length) setCursor((current) => (current + 1) % rows.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (rows.length) setCursor((current) => (current <= 0 ? rows.length : current) - 1);
    } else if (event.key === "Enter") {
      event.preventDefault();
      directoryListRef.current?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      setFilter("");
      directoryListRef.current?.focus();
    } else if (event.key === "Backspace" && filter === "") {
      event.preventDefault();
      directoryListRef.current?.focus();
    }
  };

  /** The TUI form's Left / Right on the Mode row: move to the previous or next chip, wrapping. */
  const onModeKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const index = modes.findIndex((candidate) => candidate.id === mode);
    const nextIndex = (index + (event.key === "ArrowRight" ? 1 : modes.length - 1)) % modes.length;
    const next = modes[nextIndex];
    selectMode(next.id);
    chipsRef.current?.querySelector<HTMLButtonElement>(`[data-mode="${next.id}"]`)?.focus();
  };

  const onDialogKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      requestClose();
    }
  };

  const ambiguousChipButtons = ambiguousChips.map((chip) => (
    <button type="button" key={chip.key} className="new-agent-chip is-disabled" disabled title={chip.reason} data-testid={`new-agent-mode-${chip.key}`}>
      {chip.label}
    </button>
  ));

  const highlighted = usable.find((choice) => choice.deckId === highlight);
  const noSubdirectories = listing !== undefined && listing.entries.length === 0;

  const deckField = (
    <section className="new-agent-section" aria-labelledby={`${titleId}-deck`} data-testid="new-agent-deck-field">
      <h3 id={`${titleId}-deck`}>Daemon</h3>
      {deckNotice && <p className="new-agent-error" role="alert" data-testid="new-agent-deck-notice">{displayText(deckNotice, DISPLAY_LIMITS.message)}</p>}
      <ul
        ref={deckListRef}
        className="new-agent-list is-decks"
        role="listbox"
        aria-labelledby={`${titleId}-deck`}
        aria-disabled={busy || undefined}
        tabIndex={busy ? -1 : 0}
        data-testid="new-agent-deck-list"
        aria-activedescendant={highlighted ? `${titleId}-deck-${usable.indexOf(highlighted)}` : undefined}
        aria-describedby={usable.length === 0 ? `${titleId}-no-deck` : undefined}
        onKeyDown={onDeckKeyDown}
      >
        {usable.map((choice, index) => {
          const chosen = choice.deckId === deck?.deckId;
          return (
            <li
              key={choice.deckId}
              id={`${titleId}-deck-${index}`}
              role="option"
              aria-selected={choice.deckId === highlight}
              aria-current={chosen || undefined}
              className={`new-agent-row${choice.deckId === highlight ? " is-active" : ""}${chosen ? " is-chosen" : ""}`}
              data-deck-id={choice.deckId}
              data-chosen={chosen || undefined}
              onClick={() => chooseDeck(choice)}
            >
              {chosen ? <Check size={13} aria-hidden="true" /> : <Server size={13} aria-hidden="true" />}
              <span className="new-agent-row-name">{choice.name}</span>
              <span className="new-agent-row-tag">{choice.deckKind}</span>
            </li>
          );
        })}
      </ul>
      {/* The list stays mounted when empty, so it still takes the dialog's opening focus and Escape still reaches the dialog. */}
      {usable.length === 0 && <p id={`${titleId}-no-deck`} className="new-agent-hint" data-testid="new-agent-no-deck">{localOnly && variant?.noDeck ? variant.noDeck : choices.length === 0 ? NO_DECK_CONFIGURED : NO_DECK_CAN_TAKE_AGENT}</p>}
    </section>
  );

  const directoryPanel = (
    <section className="new-agent-section new-agent-directory-panel" aria-labelledby={`${titleId}-directory`} data-testid="new-agent-directory-panel">
      <div className="new-agent-section-head">
        <h3 id={`${titleId}-directory`}>Directory</h3>
      </div>
      {!deck && <p className="new-agent-hint" data-testid="new-agent-directory-idle">Choose a daemon to browse its directories.</p>}
      {listingState === "unsupported" && <p className="new-agent-hint" data-testid="new-agent-no-browse">This daemon cannot list directories, so no directory can be chosen on it here. Choose another daemon.</p>}
      {listingError && <p className="new-agent-error" role="alert" data-testid="new-agent-directory-error">{displayText(listingError, DISPLAY_LIMITS.message)}</p>}
      {listingState === "loading" && <p className="new-agent-hint"><Loader2 className="spin" size={12} /> Listing…</p>}
      {listing && (
        <>
          <div className="new-agent-current">
            <strong data-testid="new-agent-current-path" title={displayText(listing.displayPath, DISPLAY_LIMITS.message)}>{displayText(listing.displayPath, DISPLAY_LIMITS.path)}</strong>
            <input
              ref={filterRef}
              aria-label="Filter"
              data-testid="new-agent-filter"
              value={filter}
              disabled={busy}
              placeholder="/ to filter"
              spellCheck={false}
              autoCapitalize="off"
              autoCorrect="off"
              onChange={(event) => changeFilter(event.target.value)}
              onKeyDown={onFilterKeyDown}
            />
            {deck?.listingOptions && (
              <label className="new-agent-toggle">
                <input type="checkbox" data-testid="new-agent-show-hidden" checked={showHidden} disabled={busy} onChange={(event) => toggleHidden(event.target.checked)} />
                Show hidden
              </label>
            )}
          </div>
          <ul
            ref={directoryListRef}
            className="new-agent-list is-directories"
            role="listbox"
            aria-label="Directories"
            aria-disabled={busy || undefined}
            tabIndex={busy ? -1 : 0}
            data-testid="new-agent-directory-list"
            aria-activedescendant={rows[cursor] ? activeRowId : undefined}
            onKeyDown={onDirectoryKeyDown}
          >
            {rows.map((row, index) => (
              <li
                // Name and path: a symlink shares its target's path (issue #1240).
                key={row.kind === "up" ? ".." : `${row.entry.displayName}\u0000${row.entry.path}`}
                id={`${titleId}-row-${index}`}
                role="option"
                aria-selected={index === cursor}
                className={`new-agent-row${index === cursor ? " is-active" : ""}`}
                data-path={row.kind === "up" ? row.path : row.entry.path}
                onClick={() => {
                  if (busy) return;
                  setCursor(index);
                  if (row.kind === "up") goUp();
                  else if (deck) void loadListing(deck.deckId, row.entry.path);
                }}
              >
                {row.kind === "up"
                  ? <><ArrowUp size={13} aria-hidden="true" /><span className="new-agent-row-name">..</span></>
                  : (
                    <>
                      {row.entry.isProject ? <FolderGit2 size={13} aria-hidden="true" /> : <Folder size={13} aria-hidden="true" />}
                      <span className="new-agent-row-name" title={displayTitle(row.entry.displayName)}>{displayText(row.entry.displayName, DISPLAY_LIMITS.name)}</span>
                      {row.entry.isProject && <span className="new-agent-row-tag" data-testid="new-agent-project-mark">project</span>}
                      {row.entry.isSymlink && <span className="new-agent-row-tag" data-testid="new-agent-link-mark" title="A symbolic link: opening it lists the directory it leads to">link</span>}
                    </>
                  )}
              </li>
            ))}
          </ul>
          {noSubdirectories && <p className="new-agent-hint">No subdirectories. Enter or Space uses this directory.</p>}
          {searching && <p className="new-agent-hint" data-testid="new-agent-searching"><Loader2 className="spin" size={12} /> Searching the daemon…</p>}
          {searchError && <p className="new-agent-error" role="alert" data-testid="new-agent-search-error">{displayText(searchError, DISPLAY_LIMITS.message)}</p>}
          {searchedHere
            ? searchedHere.truncated && <p className="new-agent-hint" data-testid="new-agent-truncated">{SEARCH_TRUNCATED}</p>
            : listing.truncated && <p className="new-agent-hint" data-testid="new-agent-truncated">{deck?.listingOptions ? TRUNCATED_SEARCHABLE : TRUNCATED_NO_SEARCH}</p>}
          <div className="new-agent-current">
            <p className="new-agent-keys">j/k move · l or Enter opens · h or Backspace goes up · Space uses this directory · / filters{deck?.listingOptions ? " · . shows hidden" : ""} · q closes</p>
            <button type="button" className="button secondary" data-testid="new-agent-use-directory" disabled={busy} onClick={confirmCurrent}><Check size={14} /> Use this directory</button>
          </div>
        </>
      )}
    </section>
  );

  const directoryFields = (
    <>
        {!hides("directory") && <div className="new-agent-field">
          <span>Dir</span>
          <strong data-testid="new-agent-dir" title={target ? displayText(target.displayPath, DISPLAY_LIMITS.message) : undefined}>{target ? displayText(target.displayPath, DISPLAY_LIMITS.path) : <span className="new-agent-unset">No directory chosen yet</span>}</strong>
        </div>}
        {!plainOnly && <div className="new-agent-field">
          <span id={`${titleId}-mode`}>Mode</span>
          <div
            ref={chipsRef}
            className="new-agent-chips"
            role="group"
            aria-labelledby={`${titleId}-mode`}
            data-testid="new-agent-modes"
            onKeyDown={formDisabled ? undefined : onModeKeyDown}
          >
            {modes.map((candidate, index) => (
              <Fragment key={candidate.id}>
                {index === orchestrationEnd && ambiguousChipButtons}
                <button
                  type="button"
                  className={`new-agent-chip${candidate.id === mode ? " is-active" : ""}`}
                  aria-pressed={candidate.id === mode}
                  data-mode={candidate.id}
                  data-testid={`new-agent-mode-${candidate.id}`}
                  disabled={formDisabled}
                  onClick={() => selectMode(candidate.id)}
                >
                  {candidate.label}
                </button>
              </Fragment>
            ))}
            {orchestrationEnd >= modes.length && ambiguousChipButtons}
          </div>
        </div>}
        {ambiguousReasons.map((reason) => <p key={reason} className="new-agent-hint" data-testid="new-agent-orchestration-ambiguous">{reason}</p>)}
        {orchestrationOffer.withheld && <p className="new-agent-hint" data-testid="new-agent-orchestrations-withheld">{displayText(orchestrationOffer.withheld, DISPLAY_LIMITS.message)}</p>}
        {orchestrationsError && <p className="new-agent-error" data-testid="new-agent-orchestrations-error">{displayText(orchestrationsError, DISPLAY_LIMITS.message)}</p>}
        {!plainOnly && authoring.withheld && <p className="new-agent-hint" data-testid="new-agent-authoring-withheld">{authoring.withheld}</p>}
    </>
  );

  /*
    PRD #2905 — a variant's fixed directory in place of the browser: nothing
    to choose, only why there is no directory, when there is none.
  */
  const fixedDirectory = variant?.directory === null && (
    <p className="new-agent-error" role="alert" data-testid="new-agent-no-directory">{displayText(variant.noDirectory ?? "No directory is set for this agent, so it cannot be started.", DISPLAY_LIMITS.message)}</p>
  );

  const form = (
    <form
      id={`${titleId}-form`}
      className={`new-agent-form new-agent-section${inCluster ? " is-repository" : ""}`}
      data-testid="new-agent-form"
      aria-disabled={!(inCluster || target) || undefined}
      onSubmit={(event) => {
        event.preventDefault();
        void submit().finally(() => {
          startClicked.current = false;
        });
      }}
    >
      {inCluster
        ? <RepositoryStartFields value={repository} sizes={deckSizes} disabled={formDisabled} firstRef={repositoryRef} onChange={setRepository} onDone={() => nameRef.current?.focus()} />
        : directoryFields}
      {optionsError && <p className="new-agent-error" data-testid="new-agent-options-error">{displayText(optionsError, DISPLAY_LIMITS.message)}</p>}
      {!hides("name") && <label className="new-agent-field">
        <span>Name</span>
        <input
          ref={nameRef}
          data-testid="new-agent-name"
          value={name}
          disabled={formDisabled}
          placeholder={inCluster ? (repository.starts === "team" ? "the team's name" : "the repository's name") : undefined}
          spellCheck={false}
          onChange={(event) => {
            nameTouched.current = true;
            setName(event.target.value);
          }}
          onKeyDown={(event) => {
            // The TUI form's Enter on Name: move to Command, which submits —
            // or, with Command hidden for an orchestration, submit.
            if (event.key === "Enter" && !selectedOrchestration) {
              event.preventDefault();
              (commandRef.current ?? taskRef.current)?.focus();
            }
          }}
        />
      </label>}
      {titleTaken && <p className="new-agent-error" role="alert" data-testid="new-agent-title-taken">{ORCHESTRATION_TITLE_TAKEN}</p>}
      {!titleTaken && sameDirectory && <p className="new-agent-hint" data-testid="new-agent-same-directory">{SAME_DIRECTORY_ORCHESTRATION}</p>}
      {!selectedOrchestration && !(inCluster && repository.starts === "team") && <label className="new-agent-field">
        <span data-testid="new-agent-command-label">{commandCopy.label}</span>
        <input
          ref={commandRef}
          data-testid="new-agent-command"
          aria-describedby={commandCopy.hint ? commandHintId : undefined}
          value={command}
          disabled={formDisabled}
          placeholder={inCluster ? "claude" : blankStarts === undefined ? "Empty starts the daemon's default shell" : `Empty starts ${blankStarts}`}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(event) => {
            commandTouched.current = true;
            setCommand(event.target.value);
          }}
        />
      </label>}
      {inCluster && repository.starts === "team" && <label className="new-agent-field">
        <span>Task</span>
        <input ref={taskRef} data-testid="new-agent-task" value={repository.task} disabled={formDisabled} placeholder="optional: what the orchestrator is asked to do" onChange={(event) => setRepository({ ...repository, task: event.target.value })} />
      </label>}
      {inCluster && <p className="new-agent-hint" data-testid="new-agent-review-first">{REVIEW_FIRST}</p>}
      {!selectedOrchestration && commandCopy.hint && <p id={commandHintId} className="new-agent-hint" data-testid="new-agent-command-hint">{commandCopy.hint}</p>}
      {formCleanup && formCleanup.length > 0 && <CleanupWarning stops={formCleanup} testId="new-agent-cleanup-warning" className="new-agent-error new-agent-cleanup" />}
      {formError && <p className="new-agent-error" role="alert" data-testid="new-agent-error">{displayText(formError, DISPLAY_LIMITS.message)}</p>}
      {formError && displayText(formError, DISPLAY_LIMITS.detail) !== displayText(formError, DISPLAY_LIMITS.message) && (
        <details className="new-agent-detail" data-testid="new-agent-error-detail">
          {/* "Detail", not "Full detail" (PRD #1223 audit V7): this copy is
              itself clamped at `DISPLAY_LIMITS.detail`, so a longer sentence
              is not shown in full here either. */}
          <summary>Detail</summary>
          <p>{displayText(formError, DISPLAY_LIMITS.detail)}</p>
        </details>
      )}
      {/*
          `role="status"`, because in this one phase there is nothing left to
          read it off. Audit F5 blocks every close route while a start is in
          flight by DISABLING the controls — the header's close button, the
          deck field, the directory panel, Discard, Start and the fields all at once —
          and a disabled button is neither focusable nor announced, so the
          close button's `title` explaining the block is invisible to a screen
          reader. Focus moves to the dialog itself (see `tabIndex` below, and
          the layout effect beside the focus effect, which moves it there before
          the disabled control is blurred), and this is what tells a listener
          why nothing answers.
          There is no Cancel button (PRD #1223 U2): it was the same close as the
          header's X, and no other dialog here has both. Discard (#1247) is not
          one: since every close keeps the form as a draft, it is the one
          control that throws the form away, which the X does not.
      */}
      {starting && <p className="new-agent-hint" role="status" data-testid="new-agent-starting"><Loader2 className="spin" size={12} /> {STARTING_CLOSE_BLOCKED}</p>}
      {phase === "waiting" && <p className="new-agent-hint" data-testid="new-agent-waiting"><Loader2 className="spin" size={12} /> Started. Waiting for the daemon to list it…</p>}
    </form>
  );

  return (
    <div className="dialog-backdrop" role="presentation" data-testid="new-agent-backdrop" onMouseDown={requestClose}>
      <section
        ref={dialogRef}
        className="new-agent-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-testid="new-agent-dialog"
        data-variant={variant?.id}
        /* A focus TARGET, never a tab stop, as on the agent pane: the hook puts
           focus here when it opens over a control that had it, and Tab then
           proceeds into the dialog's own controls. It is also where focus lands
           while a start is in flight, when every control inside is disabled and
           there is nothing else for it to hold. */
        tabIndex={-1}
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={onDialogKeyDown}
      >
        <header>
          <h2 id={titleId}>{variant?.title ?? "New agent"}</h2>
          {deck && <span className="new-agent-deck" data-testid="new-agent-chosen-deck">{deck.name}</span>}
          <button type="button" className="icon-button" aria-label={variant?.closeLabel ?? "Close new agent"} disabled={starting} title={starting ? STARTING_CLOSE_BLOCKED : undefined} onClick={requestClose}><X size={15} /></button>
        </header>
        {/* Top to bottom in the tab order the wizard's steps had: deck, the
            directory browser, then Mode, Name, Command and Start. */}
        <div className="new-agent-body">
          {restoreNotes && (
            <div className="new-agent-restored" role="status" data-testid="new-agent-restored">
              {restoreNotes.map((note) => <p key={note} className="new-agent-hint">{note}</p>)}
            </div>
          )}
          {variant?.intro && <p className="new-agent-hint" data-testid="new-agent-intro"><span><Prose text={variant.intro} /></span></p>}
          {/* A variant's hidden deck is named in the header once chosen: the field shows only while it cannot be. */}
          {(!hides("deck") || !deck) && deckField}
          {replacing && stoppedNote(replacing.start) !== undefined && <p className="new-agent-hint" data-testid="new-agent-stopped-note">{stoppedNote(replacing.start)}</p>}
          {hides("directory") ? fixedDirectory : !inCluster && directoryPanel}
          {form}
        </div>
        <footer>
          {/* #1247 — the one control that throws the form away; every close
              keeps it. */}
          {variant
            ? <button type="button" className="button secondary" data-testid="new-agent-discard" title={starting ? STARTING_CLOSE_BLOCKED : "Close without starting an agent"} disabled={starting} onClick={requestDiscard}>Cancel</button>
            : <button type="button" className="button secondary" data-testid="new-agent-discard" aria-label="Discard new agent" title={starting ? STARTING_CLOSE_BLOCKED : "Close and forget what was entered in this form"} disabled={starting} onClick={requestDiscard}>
              <Trash2 size={14} /> Discard
            </button>}
          <button type="submit" form={`${titleId}-form`} className="button primary" data-testid="new-agent-start" disabled={formDisabled || titleTaken} onClick={(event) => { startClicked.current = event.detail > 0; }}>
            {phase === "idle" ? <><Plus size={14} /> {inCluster ? "Review" : selectedOrchestration ? "Activate orchestration" : "Create agent"}</> : phase === "starting" ? "Starting…" : "Opening…"}
          </button>
        </footer>
      </section>
      {trust.shown && <ProjectTrustDialog review={trust.shown} onApprove={approveReviewed} onCancel={trust.cancel} />}
      {reviewing && deck && repositoryApi && (
        <RepositoryReviewDialog
          deckName={deck.name}
          url={reviewing.repository.url}
          {...(replacing ? { team: replacing.start.orchestration, closes: replacesWords(replacing.start) } : {})}
          read={() => readRepository(deck.deckId, reviewing, repositoryApi)}
          start={async (commit, start, approves) => {
            const answer = await repositoryApi.start(deck.deckId, reviewing, commit, start, approves);
            if ("review" in answer) return answer.review;
            if (mounted.current) startReviewed(answer.prepared, start);
          }}
          revoke={(url) => repositoryApi.revoke(deck.deckId, url)}
          nameBranches={repositoryApi.nameBranches}
          onBack={(refusal) => {
            setReviewing(undefined);
            if (refusal !== undefined) failStart(new Error(refusal));
          }}
        />
      )}
    </div>
  );
}

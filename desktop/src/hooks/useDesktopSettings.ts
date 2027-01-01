/**
 * The desktop app's own settings, loaded once at startup and written through
 * the bridge (PRD #803).
 *
 * Deliberately knows nothing about what any setting *means* — it holds the
 * document, the path, and why the document cannot be written when it cannot,
 * and nothing else. What the appearance choice does is `lib/appearance.ts`'s,
 * and #741's and #802's sections will add fields here without this file
 * changing at all.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { DEFAULT_DESKTOP_SETTINGS, isOlderSettings, newestSettingsRevision, type ClusterDeckDto, type DesktopSettingsDto } from "../lib/bridge";
import { PartialSettingsSaveError } from "../lib/settingsError";
import type { SaveOutcome } from "../lib/settingsContract";
import type { DeckRuntimeState } from "../types";

export interface DesktopSettingsState {
  settings: DesktopSettingsDto;
  /**
   * Where the document lives. Absent until the load resolves, in the browser
   * preview (which has no filesystem), and if the read failed.
   */
  path?: string;
  /** False until the first load resolves, so the UI can avoid claiming a value it has not read. */
  loaded: boolean;
  /**
   * PRD #2662 M9b: the decks in Kubernetes clusters the CLI registered, as the
   * last load read them. The app does not edit them.
   */
  clusterDecks?: readonly ClusterDeckDto[];
  /**
   * Whether `settings` holds a document somebody actually has — read from disk,
   * or changed in this session — rather than the placeholder this hook seeds
   * itself with. False from mount until one of those two happens, which on a
   * failed read and no interaction is for the life of the hook.
   *
   * Distinct from `loaded`, and issue #845 is why. `loaded` answers "has the
   * read settled"; a consumer that writes to global chrome needs "is this mode
   * one somebody chose". They part company in both directions:
   *
   * - A choice made *while* the read is in flight is chosen but not loaded.
   *   Gating such a consumer on `loaded` would leave that click unapplied until
   *   the read lands — the no-restart requirement PRD #743 puts on the
   *   appearance choice, and the race the `edited` guard below exists for.
   * - A read that **failed** is loaded but chose nothing. `settings` then holds
   *   the same placeholder it was seeded with, and treating that as a choice
   *   would let a transient IPC failure overwrite the palette the user actually
   *   stored — which this app has already applied, from the same file, before
   *   this bundle ran.
   */
  chosen: boolean;
  /**
   * Why the settings document cannot be written right now, as a complete
   * sentence ready to render. `undefined` when there is nothing wrong.
   *
   * **Two things land here, and issue #1072 is why they share one slot.**
   *
   * - The last **save** failed. The change stays applied for this session; what
   *   failed is making it survive a restart, and the sentence says so.
   * - The document on **disk cannot be read** — a syntax error, or a value this
   *   build's schema rejects. The app is then running on defaults and the Rust
   *   side refuses every save rather than publishing those defaults over the
   *   user's file, so this is set from the moment the load resolves, before any
   *   save has been attempted. This is what explains why a user's settings
   *   look reset; the footer carries the same sentence as `problem` below, in
   *   place of the path it would otherwise name (issue #829).
   *
   * A save failure wins while both are set: it is the newer answer, and the
   * refusal message carries the same locator the load problem does.
   */
  saveError?: string;
  /**
   * Why the document at `path` is not in use, when it is not — the load
   * problem alone, without a save failure folded in. `undefined` once a save
   * succeeds, because that proves the path usable.
   *
   * Separate from `saveError` because the footer answers a different question
   * from the panel's alert: "where are my settings kept?" A failed save does
   * not change that answer; a document the app refuses to use does (issue
   * #829), and the footer must not go on naming that path as the store.
   */
  problem?: string;
  /**
   * Persist `next`. `from` is the document `next` was derived from, when that
   * is not the one on screen — a write-back that runs after an `await` and
   * builds on a snapshot it kept. Omitted, the document on screen is assumed,
   * which is right for any handler reacting to the render it was given.
   *
   * The hook's own `save` resolves with what became of the write once it
   * settles (never rejects), for a caller that must act on it; everything else
   * ignores it. Typed as the panel contract's `onSave` is, so a hand-built
   * state in a test need not return one.
   */
  save: (next: DesktopSettingsDto, from?: DesktopSettingsDto) => void | Promise<SaveOutcome>;
  /**
   * Run a write that is NOT a save and adopt the document it resolves with
   * (issue #1426's rename, which the shared library performs and which a save
   * must never do).
   *
   * Queued behind any save still in flight, so the document it answers with is
   * the newest and a slower save cannot overwrite it on screen. Resolves with
   * that document; a rejection is handed back unchanged, for the caller to
   * show where the user asked, and leaves the document on screen as it was —
   * unless it is a {@link PartialSettingsSaveError}, whose document on disk is
   * adopted first (the rename's target changed elsewhere, so the window's copy
   * is stale).
   * Optional so a hand-built state in a test need not restate it.
   */
  apply?: (write: () => Promise<DesktopSettingsDto>) => Promise<DesktopSettingsDto>;
}

/**
 * A deck-list document the hook has not shown yet (issue #2663): the newest
 * deck-list event, held until it is shown, reconciled with an unsaved edit, or
 * superseded by a document read or written after it.
 */
interface DeferredDeckList {
  disk: DesktopSettingsDto;
  /** `newest` when it arrived: a save or write made after it has a higher ticket. */
  ticket: number;
  /** How many settings reads had been sent when it arrived: a later one has a higher order. */
  reads: number;
}

/**
 * Whether `doc` is newer than the held deck list: by revision when both carry
 * one, else by `position` against `heldPosition`, the two counted the same way
 * (a save's ticket against `held.ticket`, a read's order against `held.reads`).
 */
function supersedes(doc: DesktopSettingsDto, held: DeferredDeckList, position: number, heldPosition: number): boolean {
  if (doc.revision !== undefined && held.disk.revision !== undefined) return doc.revision >= held.disk.revision;
  return position > heldPosition;
}

/** Structural equality of two settings values; a key whose value is `undefined` counts as absent. */
function sameValue(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const aKeys = Object.keys(a).filter((key) => (a as Record<string, unknown>)[key] !== undefined);
  const bKeys = Object.keys(b).filter((key) => (b as Record<string, unknown>)[key] !== undefined);
  if (aKeys.length !== bKeys.length) return false;
  return aKeys.every((key) => sameValue((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
}

/**
 * A deck-list document `disk` shown while a failed save's edit (`base` →
 * `screen`) is still unsaved (issue #2663, auditor review R23).
 *
 * The deck section — the remote rows and the selection — is `disk`'s as it is,
 * in what is shown and in the next save's base alike: the failed edit's deck
 * change (an add, a removal, a selection, a rename) is dropped rather than
 * merged, so the user can make it again against the current list. Saying it
 * was not saved is the caller's: a failed save's error is this hook's
 * `saveError`, while a superseded save's error is not shown, and a refused
 * rename reaches the panel that asked for it, which says so above the form
 * when the deck list shown no longer puts that deck's field on screen. A `disk` with no deck section is a full
 * snapshot whose deck list is empty, so it is shown without one, which reads
 * as no remote decks and the local deck selected. Merging deck rows by id is
 * what this replaced: a same-named deck re-added elsewhere has the same id, so
 * a merge could turn the failed removal of one deck into the removal of its
 * replacement, past the backend's check of the row the edit was made against.
 *
 * Every other section the edit changed stays as `screen` has it, and the next
 * save's base holds it as `base` had it, so the next save's delta is that edit
 * and nothing the deck list changed outside the app. The rest — the revision
 * included — is `disk`'s.
 */
function rebaseUnsavedEdit(disk: DesktopSettingsDto, base: DesktopSettingsDto, screen: DesktopSettingsDto): { shown: DesktopSettingsDto; base: DesktopSettingsDto } {
  const shown: Record<string, unknown> = { ...disk };
  const rebased: Record<string, unknown> = { ...disk };
  const edit = screen as unknown as Record<string, unknown>;
  const before = base as unknown as Record<string, unknown>;
  for (const key of new Set([...Object.keys(before), ...Object.keys(edit)])) {
    if (key === "revision" || key === "endpoints" || sameValue(edit[key], before[key])) continue;
    if (edit[key] === undefined) delete shown[key];
    else shown[key] = edit[key];
    if (before[key] === undefined) delete rebased[key];
    else rebased[key] = before[key];
  }
  return { shown: shown as unknown as DesktopSettingsDto, base: rebased as unknown as DesktopSettingsDto };
}

export function useDesktopSettings(runtime: DeckRuntimeState): DesktopSettingsState {
  const { getSettings, saveSettings, subscribeDeckList, subscribeClusterDecks } = runtime;
  const [settings, setSettings] = useState<DesktopSettingsDto>(DEFAULT_DESKTOP_SETTINGS);
  // The document as last COMMITTED to the screen (issue #828). A save sends it
  // as the `base` its edit was made against, so the Rust side writes only what
  // this edit changed and leaves every other field as the file holds it — which
  // may be another app window's newer value.
  //
  // The committed document rather than the newest state, because a caller
  // derives `next` from the `settings` it was RENDERED with, and the base must
  // be that same snapshot. The two part company when a reply is applied and a
  // caller acts before the re-render reaches it: the newest state then already
  // holds another window's value, the caller's `next` still holds this
  // window's old one, and the difference would be read as an edit and written
  // over the newer value. A layout effect updates it after the commit and
  // before the browser dispatches another event, so a handler never sees it
  // ahead of the props it was rendered with.
  const rendered = useRef<DesktopSettingsDto>(DEFAULT_DESKTOP_SETTINGS);
  useLayoutEffect(() => {
    rendered.current = settings;
  }, [settings]);
  const [path, setPath] = useState<string>();
  const [clusterDecks, setClusterDecks] = useState<readonly ClusterDeckDto[]>();
  const [loaded, setLoaded] = useState(false);
  // Whether a document actually came back, which `loaded` does NOT answer:
  // `loaded` is true once the read has SETTLED, failure included. The two part
  // company only on the failure path, and that is exactly where the difference
  // is load-bearing — see `chosen`.
  const [read, setRead] = useState(false);
  const [saveFailure, setSaveFailure] = useState<string>();
  // Why the document on disk could not be read (issue #1072). Distinct from
  // `saveFailure` in the state even though the two share one output: this one is
  // a standing condition of the FILE rather than the outcome of one write, so it
  // must survive the `setSaveFailure(undefined)` every save begins with —
  // otherwise the explanation blinks out on the click and returns when the
  // refusal lands, which is the one moment the user is reading it.
  const [documentProblem, setDocumentProblem] = useState<string>();
  // Whether the user has already changed something. The initial load is async,
  // so without this a choice made before it resolves is silently overwritten by
  // the document that was on disk when the app started — the change appears to
  // take, then reverts a moment later.
  const edited = useRef(false);
  // Saves run one at a time, and only the newest one's outcome is applied.
  //
  // Without this, two rapid choices both went out at once: they could reach the
  // disk in either order, and whichever *response* arrived last replaced React
  // state — so a stale document could win twice over. Today the only
  // consequence is a stale appearance choice; it matters more once the document
  // holds a daemon endpoint (#741) or a backend selection (#802). The
  // cross-process half of the same problem — two app windows each saving a copy
  // loaded before the other's write — is #828, and the hook's part in that fix
  // is `rendered` above: each save names the document its edit was made against.
  const queue = useRef<Promise<void>>(Promise.resolve());
  const newest = useRef(0);
  // The base of a save that FAILED, carried to the next save that runs (issue
  // #828 review). Each save's base is the document its own edit was made
  // against, so after a failure the next one's base already contains the
  // failed edit — diffing against it would treat that edit as unchanged, leave
  // the file's old value in place, and the reply would then roll it back on
  // screen. Starting the next save from the failed one's base instead makes its
  // delta cover both edits, which is what sending the whole document did
  // before the base existed.
  const carried = useRef<DesktopSettingsDto | undefined>(undefined);
  // How many saves have come back accepted. A load that was already in flight
  // when one did describes the file as it was BEFORE that write, so its
  // `problem` is stale: the backend has since accepted the document, and
  // restoring the sentence would have the footer call a location unusable that
  // a save just proved usable (issue #829 review). A counter rather than a flag,
  // so a load that STARTS after the save still reports what it finds.
  const accepted = useRef(0);
  // Issue #2663: the newest settings revision this window has taken from the
  // core (`DesktopSettingsDto.revision`). A document the core stamped no newer
  // than it was read or published before one already taken — a deck-list
  // event read before a save that has since come back, a first load answered
  // after a newer event — so it is not shown over the newer one, whatever
  // order the deliveries, and the bridge's async work behind them, took.
  // Documents without a revision are unordered and keep the rules below.
  //
  // The watermark of what was ADOPTED, not of what was merely observed (issue
  // #2663 review R1). A document the hook decides not to show — a first load
  // answered after the user edited, a superseded save or rename reply — does
  // not advance it: otherwise a load stamped after a save, but refused by the
  // edit gate, would make that save's own reply look older on arrival, and the
  // optimistic document would stay on screen without what the save merged in.
  const revision = useRef<number | undefined>(undefined);
  /** Show `next` when `show` and it is no older than what was shown; only a shown document moves the watermark. */
  const takeNewer = useCallback((next: DesktopSettingsDto, show: boolean) => {
    if (!show || isOlderSettings(next, revision.current)) return;
    revision.current = newestSettingsRevision(revision.current, next);
    setSettings(next);
  }, []);
  // Issue #2663 (Qodo, PR #2676): the newest deck-list event not shown yet.
  // Held, rather than dropped, when a save or write made after it is still to
  // settle: that write's reply is the newer file only if the write succeeds.
  // So it goes when a document read or written after it is shown (a
  // successful save's or write's reply, a partial failure's disk document, a
  // fresh read), and is shown itself when the newest save or write fails
  // without a disk document. The event is announced once, so dropping it on a
  // failed save hid the new deck for the session.
  const deferred = useRef<DeferredDeckList | undefined>(undefined);
  // How many settings reads have been sent, for `DeferredDeckList.reads`.
  const readsSent = useRef(0);
  // The document the newest write that came back put on disk — a save's or a
  // write's reply, or a partial failure's disk document — shown or not
  // (auditor review R25). Writes run one at a time, so each reply replaces the
  // one before it. A reply superseded by a newer save or write is not shown,
  // and does not move the settings watermark (`revision`, issue #2663 review
  // R1), but it is still the file as written: when the newest write then
  // fails, a held deck list older than it must not be shown in its place, or
  // the saved choice would vanish from the screen while the file keeps it.
  const lastWrite = useRef<DeferredDeckList | undefined>(undefined);
  /** Record `doc` as what the write at `ticket` put on disk. */
  const recordWrite = useCallback((doc: DesktopSettingsDto, ticket: number) => {
    lastWrite.current = { disk: doc, ticket, reads: readsSent.current };
  }, []);
  /** The newer of the held deck list and the newest write's document, to show when no reply is coming to replace it. */
  const recoveryFor = useCallback((held: DeferredDeckList): DeferredDeckList => {
    const written = lastWrite.current;
    return written !== undefined && supersedes(written.disk, held, written.ticket, held.ticket) ? written : held;
  }, []);
  // The newest view of the FILE taken — its path and whether it can be read —
  // by revision, with the read send order as the fallback for a document
  // without one. Separate from the settings watermark (`revision`): a read
  // whose document the edit gate refuses still describes the file, and must
  // not move that watermark (issue #2663 review R1). A deck-list event shown
  // moves it too (auditor review R23): the backend's deck-list watch publishes
  // a document only when the file could be read, so an unreadable-file warning
  // from a read older than that event is refused, and one already shown is
  // cleared.
  const fileRevision = useRef<number | undefined>(undefined);
  const fileOrder = useRef(0);
  /** Forget the held deck list when `doc`, shown at `ticket`, is newer. */
  const supersede = useCallback((doc: DesktopSettingsDto, ticket: number) => {
    const held = deferred.current;
    if (held !== undefined && supersedes(doc, held, ticket, held.ticket)) deferred.current = undefined;
  }, []);
  /**
   * Show a held deck-list document. With no unsaved edit it is shown as it
   * is; with one — `carried` is the base of the save that failed, `screen`
   * the document showing its edit — it is shown and becomes the next save's
   * base through {@link rebaseUnsavedEdit}: its deck section as it is, and the
   * edit's other sections kept.
   */
  const adoptDeckList = useCallback((held: DeferredDeckList, screen: DesktopSettingsDto) => {
    const { disk } = held;
    if (isOlderSettings(disk, revision.current)) return;
    const unsaved = carried.current;
    if (unsaved === undefined) {
      takeNewer(disk, true);
    } else {
      const rebased = rebaseUnsavedEdit(disk, unsaved, screen);
      carried.current = rebased.base;
      takeNewer(rebased.shown, true);
    }
    setRead(true);
    // Placed after the reads sent before it arrived and before any sent later,
    // as `held.reads` counts them.
    const stamped = disk.revision;
    const newerFile = stamped !== undefined && fileRevision.current !== undefined ? stamped > fileRevision.current : held.reads >= fileOrder.current;
    if (newerFile) {
      fileRevision.current = stamped ?? fileRevision.current;
      fileOrder.current = Math.max(fileOrder.current, held.reads);
      setDocumentProblem(undefined);
    }
  }, [takeNewer]);

  // Issue #2663: a deck list changed outside this app — a deck registered from
  // a terminal or by the Add a deck agent, a socket `remote test` recorded —
  // arrives as the whole document the backend just put into force. Queued
  // behind any save in flight, so it lands after that save rather than being
  // overwritten by its reply. When a save or write was made after it arrived,
  // it is held (`deferred`) for that write's outcome instead of shown: a
  // successful reply is the newer file and replaces it, and a failure without
  // a disk document shows it ({@link rebaseUnsavedEdit}). Not an edit,
  // so it does not set `edited`; a save's base (issue #828) keeps a row this
  // window had not seen from being deleted by a later save either way.
  // Dropped when its revision is no newer than a document already taken: it
  // was read before that one, however late it was delivered.
  //
  // The backend sends each change once, so a change announced while the
  // listener was not registered yet reached no one (Greptile and Qodo, PR
  // #2676). So the settings are read twice: once straight away, so that loading
  // never waits on registering an optional live update (auditor review R18 —
  // the Tauri `listen` behind it has no deadline), and once more when the
  // listener is in place, so a change announced before that point is in the
  // second read and one announced after it reaches the listener. Without a
  // subscription, or if registering fails or never finishes, the first read
  // stands on its own.
  //
  // Each answer is adopted through the same guards as before: the revision
  // watermark (`takeNewer`), the edit gate and the accepted-save counter. The
  // two reads can answer in either order, and the order they were SENT in says
  // nothing about which saw the newer file: the backend reads each one, in
  // the order the commands reach it, under the order its writes take, and
  // stamps its revision after the read, so the revision follows the file each
  // one saw (auditor review R20 and Qodo, PR #2676). So the revision decides whenever both sides carry
  // one, and the send order is only the fallback for a document without one,
  // which the watermark cannot order: such a read answered after a later-sent
  // read already answered is not shown.
  //
  // What the read says about the FILE — its path and why it cannot be read —
  // is ordered the same way, but by its own watermark (`fileRevision`,
  // `fileOrder`), which a shown deck-list event also moves.
  useEffect(() => {
    let cancelled = false;
    let stop: (() => void) | undefined;
    // The highest send order answered; only ever raised.
    let answered = 0;
    // Whether a read's path has been taken.
    let pathTaken = false;
    // PRD #2662 M9b: the decks in clusters are ordered on their own, by the
    // revision the backend put them into force at, which snapshots and change
    // events both carry: a list is taken only when its revision is newer than
    // the one shown, however the replies and events arrive. A reply without a
    // revision, from a bridge that sends none, falls back to send order and
    // never replaces a list that carried one.
    let clusterRevision: number | undefined;
    let clusterOrder = 0;
    const takeClusterDecks = (decks: readonly ClusterDeckDto[] | undefined, revision: number | undefined, order: number) => {
      if (revision !== undefined) {
        if (clusterRevision !== undefined && revision <= clusterRevision) return;
        clusterRevision = revision;
      } else if (clusterRevision !== undefined || order <= clusterOrder) {
        return;
      }
      clusterOrder = Math.max(clusterOrder, order);
      setClusterDecks(decks);
    };
    const load = () => {
      const order = ++readsSent.current;
      // Taken when the read is sent, as it always was: a save accepted before
      // this point is already in the file the read sees.
      const generation = accepted.current;
      void getSettings()
        .then((snapshot) => {
          if (cancelled) return;
          const stamped = snapshot.settings.revision;
          const seen = revision.current;
          const newerSettings = stamped !== undefined && seen !== undefined ? stamped > seen : order > answered;
          const newerFile = stamped !== undefined && fileRevision.current !== undefined ? stamped > fileRevision.current : order > fileOrder.current;
          answered = Math.max(answered, order);
          // The path is always worth taking; the document is not, if the user
          // has already moved on from it. A deck-list event carries no path, so
          // a read that event made stale still supplies one when no read has.
          if (newerFile || !pathTaken) {
            pathTaken = true;
            setPath(snapshot.path);
          }
          if (snapshot.path !== undefined) takeClusterDecks(snapshot.clusterDecks, snapshot.clusterDecksRevision, order);
          if (newerFile) {
            fileRevision.current = stamped ?? fileRevision.current;
            fileOrder.current = Math.max(fileOrder.current, order);
            // The reason the document could not be read is worth taking: it describes the
            // file rather than the in-memory document, so an edit made while the
            // read was in flight does not make it stale — that edit is exactly
            // what the Rust side is about to refuse to save. A save ACCEPTED
            // while it was in flight does make it stale, which is what
            // `accepted` is for.
            if (accepted.current === generation) setDocumentProblem(snapshot.problem);
          }
          const show = newerSettings && !edited.current;
          // A read shown over the held deck list, and newer than it, has it.
          if (show && !isOlderSettings(snapshot.settings, revision.current)) {
            const held = deferred.current;
            if (held !== undefined && supersedes(snapshot.settings, held, order, held.reads)) deferred.current = undefined;
          }
          takeNewer(snapshot.settings, show);
          setRead(true);
        })
        // Swallowed, and `settings` keeps the defaults it was seeded with — a
        // desktop whose settings could not be read is still usable.
        //
        // This is the IPC failing, which is a different thing from the DOCUMENT
        // being unreadable: that one resolves normally and arrives as
        // `snapshot.problem` above (issue #1072). There is still no surface for
        // this one, and inventing a sentence for "the bridge did not answer" would
        // be inventing one for a condition the user cannot act on.
        //
        // This is now the ORDINARY failure path rather than an exotic one, and
        // issue #845 is what moved it: `TauriDeckBridge.getSettings` used to
        // answer an IPC failure with the same defaults itself, so a rejection
        // here could only be a bridge with no settings at all. It propagates now,
        // because a fabricated document saying mode "system" is indistinguishable
        // from a real one — which is exactly why `read` below is NOT set here.
        .catch(() => undefined)
        .finally(() => { if (!cancelled) setLoaded(true); });
    };
    load();
    if (subscribeDeckList) {
      subscribeDeckList((disk) => {
        if (cancelled || isOlderSettings(disk, revision.current)) return;
        // Only the newest event is held: one the core stamped no newer than
        // the one already held was read before it.
        const prior = deferred.current;
        if (prior !== undefined && isOlderSettings(disk, prior.disk.revision)) return;
        const held: DeferredDeckList = { disk, ticket: newest.current, reads: readsSent.current };
        deferred.current = held;
        queue.current = queue.current.then(() => {
          // Replaced by a newer event, superseded, or held for a save or
          // write made after it, whose outcome decides.
          if (cancelled || deferred.current !== held || newest.current !== held.ticket) return;
          deferred.current = undefined;
          // Prefer an undisplayed write reply when it is newer than the held
          // event.
          adoptDeckList(recoveryFor(held), rendered.current);
        });
      })
        .then((unsubscribe) => {
          if (cancelled) {
            unsubscribe();
            return;
          }
          stop = unsubscribe;
          load();
        })
        .catch(() => undefined);
    }
    // PRD #2662 M9b: the decks in clusters, again whenever their file changes
    // while the app is open. Once the listener is in place the settings are
    // read again, as for the deck list: a change announced before it was
    // installed reached no one, and the backend announces each change once.
    let stopClusters: (() => void) | undefined;
    if (subscribeClusterDecks) {
      subscribeClusterDecks((update) => {
        // Without a revision, newer than every read sent before it.
        if (!cancelled) takeClusterDecks(update.decks, update.revision, readsSent.current + 0.5);
      })
        .then((unsubscribe) => {
          if (cancelled) {
            unsubscribe();
            return;
          }
          stopClusters = unsubscribe;
          load();
        })
        .catch(() => undefined);
    }
    return () => {
      cancelled = true;
      stop?.();
      stopClusters?.();
    };
  }, [getSettings, subscribeDeckList, subscribeClusterDecks, takeNewer, adoptDeckList, recoveryFor]);

  const save = useCallback((next: DesktopSettingsDto, from?: DesktopSettingsDto) => {
    // Applied first, written behind it. PRD #743 requires the appearance change
    // to be visible with no restart, and waiting for a disk write to repaint
    // would put a round trip between the click and the theme.
    edited.current = true;
    // What this edit was made against: the document the caller says it derived
    // `next` from, or else the one on screen. The difference between the two
    // IS the edit, and it is all the Rust side writes. Captured here rather
    // than when the queued save runs: by then a response may have brought in
    // another window's value, and diffing `next` against that would read this
    // window's stale copy of it as a change.
    const base = from ?? rendered.current;
    setSettings(next);
    setSaveFailure(undefined);

    const ticket = newest.current + 1;
    newest.current = ticket;
    // Chained rather than fired: the next write starts only once this one has
    // settled, so the last choice made is the last one on disk. The inner
    // handlers never reject, so one failed save cannot break the chain for
    // every save after it.
    const outcome = queue.current.then((): Promise<SaveOutcome> => {
      // Read here, when this save runs, because only now is it known whether
      // the one before it failed.
      const sentBase = carried.current ?? base;
      carried.current = undefined;
      return saveSettings(next, sentBase)
        .then((written): SaveOutcome => {
          // Any save that came back at all means the document on disk is one this
          // build can read: `save_to` refuses before writing otherwise. True of a
          // superseded response too, so this is cleared before the ticket check —
          // the document's state is not a property of which write won.
          accepted.current += 1;
          setDocumentProblem(undefined);
          recordWrite(written, ticket);
          // A superseded response is dropped rather than applied — it is an
          // older document, and the user has already moved past it. The newest
          // one is the file as written, so applying it also shows what another
          // window saved meanwhile (issue #828), and replaces a held deck list
          // read before it.
          if (newest.current === ticket) supersede(written, ticket);
          takeNewer(written, newest.current === ticket);
          return { saved: true };
        })
        .catch((cause: unknown): SaveOutcome => {
          // Issue #1350's review: the deck edits reached the shared deck list
          // and `desktop.toml` did not — or the deck list changed outside the
          // app, so nothing was written and this window's list is stale.
          // Unlike a failure that leaves the screen's copy valid,
          // the screen is replaced with what is now on disk — the saved decks
          // and the unsaved rest as it was — so it shows reality rather than a
          // mix no file holds. That document is the base from here on, so the
          // edit is not carried: the next save diffs against what is on screen.
          if (cause instanceof PartialSettingsSaveError) {
            carried.current = undefined;
            recordWrite(cause.written, ticket);
            // Superseded: the screen is the newer save's to set, but the caller
            // still learns what is on disk, so a daemon add whose row is not
            // there does not count it stored. The newer save was diffed against
            // a base that already held that row, so it would not write it
            // either (Qodo, PR #2319).
            if (newest.current === ticket) supersede(cause.written, ticket);
            takeNewer(cause.written, newest.current === ticket);
            if (newest.current !== ticket) return { saved: false, disk: cause.written };
            setSaveFailure(cause.message);
            return { saved: false, disk: cause.written };
          }
          // The edit did not reach the file, so the next save must carry it —
          // superseded or not, which is exactly the case where it would
          // otherwise be lost. See `carried`.
          carried.current = sentBase;
          // Deliberately NOT reverted. The user asked for this and can see it;
          // what failed is making it survive a restart, and saying so is more
          // use than silently undoing a choice they just made.
          //
          // Superseded failures are dropped for the same reason as superseded
          // successes: the message would be about a choice no longer on screen.
          if (newest.current !== ticket) return { saved: false };
          const message = cause instanceof Error ? cause.message : String(cause);
          // The lead-in is composed here rather than in each panel, because a
          // panel now renders `saveError` verbatim: the other thing that reaches
          // that prop is a document problem, which is already a whole sentence and
          // must not acquire a "saving it failed" preamble it has not earned.
          setSaveFailure(`This change is applied, but saving it failed, so it will not survive a restart. ${message}`);
          // Issue #2663 (Qodo, PR #2676): a deck-list event held for this save
          // is shown now, since no reply is coming to replace it. Its deck
          // list replaces this save's deck change, and the edit's other
          // sections stay on screen, unsaved ({@link rebaseUnsavedEdit}). An
          // earlier save that succeeded after the event was read, superseded
          // by this one and so not shown, is the newer file and is shown
          // instead (auditor review R25).
          const held = deferred.current;
          if (held !== undefined) {
            deferred.current = undefined;
            adoptDeckList(recoveryFor(held), next);
          }
          return { saved: false };
        });
    });
    queue.current = outcome.then(() => undefined);
    return outcome;
  }, [saveSettings, takeNewer, supersede, adoptDeckList, recordWrite, recoveryFor]);

  const apply = useCallback((write: () => Promise<DesktopSettingsDto>) => {
    const ticket = newest.current + 1;
    newest.current = ticket;
    const done = queue.current.then(write).then((written) => {
      edited.current = true;
      accepted.current += 1;
      setDocumentProblem(undefined);
      setSaveFailure(undefined);
      recordWrite(written, ticket);
      if (newest.current === ticket) supersede(written, ticket);
      takeNewer(written, newest.current === ticket);
      return written;
    }, (cause: unknown) => {
      // Issue #1426: the rename's deck changed elsewhere, so nothing was
      // written and the window's list is stale — show the list as it is.
      if (cause instanceof PartialSettingsSaveError) {
        recordWrite(cause.written, ticket);
        if (newest.current === ticket) supersede(cause.written, ticket);
        takeNewer(cause.written, newest.current === ticket);
      } else if (newest.current === ticket && deferred.current !== undefined) {
        // Issue #2663: a deck-list event held for this write is shown now,
        // since no reply is coming to replace it — or, when an earlier save
        // came back newer than the event, that save's document (auditor
        // review R25).
        const held = deferred.current;
        deferred.current = undefined;
        adoptDeckList(recoveryFor(held), rendered.current);
      }
      throw cause;
    });
    // The queue carries on whatever this write did; the caller hears about it.
    queue.current = done.then(() => undefined, () => undefined);
    return done;
  }, [takeNewer, supersede, adoptDeckList, recordWrite, recoveryFor]);

  // `edited` is a ref, and this reads it during render — safe here, and only
  // here, because it is monotonic (false to true, never back) and every write
  // to it is paired with a `setSettings` in the same call, so the render that
  // observes the new value is one React was already going to perform.
  return { settings, path, clusterDecks, loaded, chosen: read || edited.current, saveError: saveFailure ?? documentProblem, problem: documentProblem, save, apply };
}

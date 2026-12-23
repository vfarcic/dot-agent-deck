import { createContext, useCallback, useEffect, useRef, useState } from "react";

/**
 * PRD #2905 — What's new: after an upgrade, the list of what changed since
 * the version last seen, shown at startup until it is dismissed (never on a
 * first install), dismissed in one click, and reopened from Settings → What's
 * new.
 *
 * The list and the record of what was seen are the crate's
 * (`desktop/src-tauri/src/whats_new.rs`, over `dot_agent_deck::whats_new`):
 * one record per machine, shared with the TUI, so a list dismissed in either
 * client stays dismissed in both until the next upgrade. The webview asks at
 * startup and reports the dismissal. Its Ask your agent dismisses the list
 * and opens the New agent form for it, whose start hands the list back to the
 * crate to become the agent's seed.
 */

/** The dialog's title. */
export const WHATS_NEW_TITLE = "What's new in DOT Deck";

/**
 * What an empty list says: the crate's line (`notes.empty`, from
 * `dot_agent_deck::whats_new::empty_message`, the copy the CLI and the TUI
 * read), so the clients cannot drift apart. Only a list that does not carry
 * one (a test double, an older crate) falls back to the same words made here:
 * a list that starts after a version names it, a list of the running
 * version's own items names that, and a list that knows no version says
 * nothing about one.
 */
export function nothingNew(notes: Pick<WhatsNewNotes, "running" | "since" | "empty">): string {
  if (notes.empty) return notes.empty;
  if (notes.since !== null) return `Nothing new since v${notes.since}.`;
  return notes.running ? `Nothing new in v${notes.running}.` : "Nothing new to show.";
}

/** The dialog's one Ask your agent, beside Dismiss: the TUI's `[Ask your agent a]`. */
export const WHATS_NEW_ASK_LABEL = "Ask your agent";
/** The title of the New agent form Ask your agent opens. */
export const WHATS_NEW_ASK_TITLE = "Ask your agent about what's new";
/** The Name of the agent it starts, as the TUI's names it. */
export const WHATS_NEW_AGENT_NAME = "whats-new";

/** One item. `page` is the `dot-agent-deck docs` topic that covers it. */
export type WhatsNewEntry = { kind: "new" | "changed" | "removed"; text: string; page: string; instead: string | null };
/** One release's items, in file order. `version` is bare (`0.53.0`). */
export type WhatsNewRelease = { version: string; entries: WhatsNewEntry[] };
/** Which releases a list covers, as `dot-agent-deck whats-new --json` names it. */
export type WhatsNewRange = "since" | "running" | "all";
/**
 * A list, newest release first: `dot-agent-deck whats-new --json`'s shape
 * (`range` included), plus `empty`, the crate's line for a list with nothing
 * in it. Both are optional because a runtime that does not send them (a test
 * double, an older crate) still has a list to show.
 */
export type WhatsNewNotes = { running: string; since: string | null; range?: WhatsNewRange; empty?: string; releases: readonly WhatsNewRelease[] };
/** What the launch found: the list due now, and why the record could not be read or saved. */
export type WhatsNewLaunch = { due: WhatsNewNotes | null; problem: string | null };

/**
 * What the crate says about Ask your agent's form: `intro`, the line above its
 * Command, and the folder it starts the agent in, or `problem`, why there is
 * none, in which case the form starts nothing.
 */
export type WhatsNewAsk = { intro: string } & ({ directory: string; problem: null } | { directory: null; problem: string });

/** The runtime calls What's new needs; a runtime without them never shows it. */
export type WhatsNewRuntime = {
  whatsNewLaunch?: () => Promise<WhatsNewLaunch>;
  whatsNewNotes?: () => Promise<WhatsNewNotes | null>;
  whatsNewDismiss?: () => Promise<void>;
  /** What the crate says about Ask your agent's form, asked at each Ask: it creates the folder when it is missing. */
  whatsNewAsk?: () => Promise<WhatsNewAsk>;
};

/** Whether a list has anything to ask about: Ask your agent is not offered on an empty one. */
export function hasEntries(notes: Pick<WhatsNewNotes, "releases">): boolean {
  return notes.releases.some((release) => release.entries.length > 0);
}

const KINDS = new Set(["new", "changed", "removed"]);

function entryFrom(value: unknown): WhatsNewEntry | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const { kind, text, page, instead } = value as Record<string, unknown>;
  if (typeof kind !== "string" || !KINDS.has(kind) || typeof text !== "string" || typeof page !== "string") return undefined;
  return { kind: kind as WhatsNewEntry["kind"], text, page, instead: typeof instead === "string" ? instead : null };
}

/**
 * The crate's list, read defensively: an answer of any other shape (an older
 * crate, a mocked IPC that answers every command alike) is no list, and an
 * item that is not one is left out.
 */
export function notesFrom(value: unknown): WhatsNewNotes | null {
  if (typeof value !== "object" || value === null) return null;
  const { running, since, range, empty, releases } = value as Record<string, unknown>;
  if (typeof running !== "string" || !Array.isArray(releases)) return null;
  return {
    running,
    since: typeof since === "string" ? since : null,
    ...(range === "since" || range === "running" || range === "all" ? { range } : {}),
    ...(typeof empty === "string" && empty !== "" ? { empty } : {}),
    releases: releases.flatMap((release: unknown) => {
      if (typeof release !== "object" || release === null) return [];
      const { version, entries } = release as Record<string, unknown>;
      if (typeof version !== "string" || !Array.isArray(entries)) return [];
      const items = entries.map(entryFrom).filter((entry): entry is WhatsNewEntry => entry !== undefined);
      return items.length > 0 ? [{ version, entries: items }] : [];
    }),
  };
}

/** The crate's launch answer, read as {@link notesFrom} reads a list. */
export function launchFrom(value: unknown): WhatsNewLaunch {
  if (typeof value !== "object" || value === null) return { due: null, problem: null };
  const { due, problem } = value as Record<string, unknown>;
  const notes = notesFrom(due);
  return { due: notes && notes.releases.length > 0 ? notes : null, problem: typeof problem === "string" ? problem : null };
}

/** The crate's answer about the form, read as {@link notesFrom} reads a list: an answer naming neither a folder nor a problem has no folder. */
export function askFrom(value: unknown): WhatsNewAsk {
  const { intro, directory, problem } = (typeof value === "object" && value !== null ? value : {}) as Record<string, unknown>;
  const said = typeof intro === "string" ? intro : "";
  if (typeof directory === "string" && directory !== "") return { intro: said, directory, problem: null };
  return { intro: said, directory: null, problem: typeof problem === "string" && problem !== "" ? problem : "Ask your agent did not start: the app did not name a folder to start the agent in." };
}

/** The message of a rejection, for the toast. */
function reason(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/**
 * What's new's flow, for the app shell.
 *
 * - `launched`: whether the startup ask has answered (or failed, or there is
 *   none to make). The star reminder counts its launch only after it, since a
 *   star launch counted first makes a first install read as an upgrade.
 * - `notes`: the ONE list to show, in the one What's new dialog, or `null`.
 *   A list the user asked for from Settings wins over the list the launch
 *   found: while a reopen is in flight the launch's list is held rather than
 *   shown, and once the asked-for list arrives it replaces it, so a startup
 *   reply and a reopen, in either order, never put two lists on screen (PR
 *   #2919 review).
 * - `asked`: whether `notes` is the asked-for list. The shell shows it at
 *   once; the launch's list waits until nothing it waits behind is open.
 * - `reopened`: a reopen is in flight or its list is open. The other startup
 *   prompts wait while it is, as they wait behind the launch's list, so none
 *   comes up in the moment between Settings closing and the list arriving.
 * - `ask`: Ask your agent. It dismisses the list, as Dismiss does (Settings →
 *   What's new reopens it), and answers the list that was on screen, which
 *   the shell opens the What's new New agent form for; `null` when no list
 *   with anything in it was open.
 *
 * `report` is given the launch's problem and why a dismissal could not be
 * saved.
 */
export function useWhatsNew(runtime: WhatsNewRuntime, report: (message: string) => void): {
  launched: boolean;
  notes: WhatsNewNotes | null;
  asked: boolean;
  reopened: boolean;
  dismiss: () => void;
  ask: () => WhatsNewNotes | null;
  reopen: () => void;
} {
  const launch = runtime.whatsNewLaunch;
  const [launched, setLaunched] = useState(!launch);
  const [due, setDue] = useState<WhatsNewNotes | null>(null);
  const [open, setOpen] = useState<WhatsNewNotes | null>(null);
  /* A reopen whose list has not arrived yet. */
  const [reopening, setReopening] = useState(false);
  /* Asked once per mount: the crate records the launch, and a second ask would only repeat the round trip. */
  const asked = useRef(false);
  /* A list was dismissed, or the asked-for one opened: a launch answer that
     arrives after that has no list left to show. A reopen that failed does
     not count, since it showed nothing. */
  const launchOutdated = useRef(false);
  useEffect(() => {
    if (asked.current || !launch) return;
    asked.current = true;
    void launch().then(
      (answer) => {
        const { due: notes, problem } = launchFrom(answer);
        if (problem) report(problem);
        if (notes && !launchOutdated.current) setDue(notes);
        setLaunched(true);
      },
      /* A launch the crate could not answer shows nothing, and says why in the console rather than nowhere. */
      (cause: unknown) => {
        console.warn("What's new's launch check failed:", cause);
        setLaunched(true);
      },
    );
  }, [launch, report]);

  const dismissList = runtime.whatsNewDismiss;
  /* Closing the list, however it was opened (at startup or from Settings),
     dismisses it, as the TUI's does: the crate marks everything up to the
     running version seen, and never moves the mark back. */
  const dismiss = useCallback(() => {
    launchOutdated.current = true;
    setDue(null);
    setOpen(null);
    setReopening(false);
    if (!dismissList) return;
    void dismissList().then(undefined, (cause: unknown) => report(reason(cause)));
  }, [dismissList, report]);

  const readNotes = runtime.whatsNewNotes;
  /* The reopen whose answer is current: an answer to an earlier one, or one
     that arrives after the list was dismissed, opens nothing. */
  const reopenSeq = useRef(0);
  const reopen = useCallback(() => {
    const empty = (): WhatsNewNotes => ({ running: "", since: null, releases: [] });
    /* The asked-for list replaces the launch's: dismissing either dismisses
       everything up to the running version, so the launch's list has nothing
       left to say once this one is open. */
    const show = (notes: WhatsNewNotes) => {
      launchOutdated.current = true;
      setOpen(notes);
      setDue(null);
      setReopening(false);
    };
    const seq = ++reopenSeq.current;
    if (!readNotes) {
      show(empty());
      return;
    }
    setReopening(true);
    void readNotes().then(
      (answer) => {
        if (seq === reopenSeq.current) show(notesFrom(answer) ?? empty());
      },
      (cause: unknown) => {
        if (seq !== reopenSeq.current) return;
        /* Nothing opened: the launch's list, if one is due, comes up as it would have. */
        setReopening(false);
        report(reason(cause));
      },
    );
  }, [readNotes, report]);
  /* A dismissal outdates any reopen in flight. */
  const dismissAll = useCallback(() => {
    reopenSeq.current += 1;
    dismiss();
  }, [dismiss]);

  const notes = open ?? (reopening ? null : due);
  /* The list on screen, read at the click rather than from a stale closure. */
  const shown = useRef(notes);
  shown.current = notes;
  const ask = useCallback((): WhatsNewNotes | null => {
    const asked = shown.current;
    if (!asked || !hasEntries(asked)) return null;
    dismissAll();
    return asked;
  }, [dismissAll]);
  return {
    launched,
    notes,
    asked: open !== null,
    reopened: reopening || open !== null,
    dismiss: dismissAll,
    ask,
    reopen,
  };
}

/**
 * How Settings → What's new reaches the shell's list: `show` reopens it, and
 * is absent where nothing can (a runtime without What's new), in which case
 * the panel still opens the dialog empty.
 */
export const WhatsNewContext = createContext<{ show?: () => void }>({});

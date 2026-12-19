import { createContext, useCallback, useEffect, useRef, useState } from "react";

import { announceNewAgentStart } from "./antigravityNotice";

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
 * startup, reports the dismissal, and asks for an agent about one item.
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

/** What Ask your agent says once the agent is started: the dialog stays open over it. */
export const WHATS_NEW_ASK_STARTED = "Started an agent to explain this item. It is on the dashboard.";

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

/** The runtime calls What's new needs; a runtime without them never shows it. */
export type WhatsNewRuntime = {
  whatsNewLaunch?: () => Promise<WhatsNewLaunch>;
  whatsNewNotes?: () => Promise<WhatsNewNotes | null>;
  whatsNewDismiss?: () => Promise<void>;
  /**
   * Starts the agent. A {@link WhatsNewAsked} answer names the command it was
   * started with (the deck's default agent), so a start of Antigravity counts
   * toward its notice as a New agent start does; any other answer counts
   * nothing ({@link askedFrom}).
   */
  whatsNewAsk?: (entry: WhatsNewEntry) => Promise<unknown>;
};

/** What Ask your agent started: the agent's id and the command it runs. */
export type WhatsNewAsked = { agentId: string; command: string };

/** The crate's answer to Ask your agent, read defensively; anything else is no answer. */
export function askedFrom(value: unknown): WhatsNewAsked | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const { agentId, command } = value as Record<string, unknown>;
  return typeof agentId === "string" && typeof command === "string" ? { agentId, command } : undefined;
}

/** One item's identity, for the set of items whose agent is being started. */
export function whatsNewEntryKey(entry: WhatsNewEntry): string {
  return JSON.stringify([entry.kind, entry.page, entry.text, entry.instead]);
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
 * - `pending`: any What's new list is due, asked for or open: what the star
 *   reminder waits for.
 * - `asking`: the items ({@link whatsNewEntryKey}) whose agent is being
 *   started; their Ask your agent waits until the start answers, so one click
 *   starts one agent.
 *
 * `report` is given the launch's problem, why a dismissal could not be saved,
 * and how Ask your agent went: {@link WHATS_NEW_ASK_STARTED}, or why no agent
 * was started.
 */
export function useWhatsNew(runtime: WhatsNewRuntime, report: (message: string) => void): {
  launched: boolean;
  notes: WhatsNewNotes | null;
  asked: boolean;
  reopened: boolean;
  pending: boolean;
  asking: ReadonlySet<string>;
  dismiss: () => void;
  ask: (entry: WhatsNewEntry) => void;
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
  useEffect(() => {
    if (asked.current || !launch) return;
    asked.current = true;
    void launch().then(
      (answer) => {
        const { due: notes, problem } = launchFrom(answer);
        if (problem) report(problem);
        if (notes) setDue(notes);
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
    setDue(null);
    setOpen(null);
    setReopening(false);
    if (!dismissList) return;
    void dismissList().then(undefined, (cause: unknown) => report(reason(cause)));
  }, [dismissList, report]);

  const askAgent = runtime.whatsNewAsk;
  const [asking, setAsking] = useState<ReadonlySet<string>>(() => new Set());
  /* The keys in flight, read synchronously: a second click before the re-render still finds its item busy. */
  const inFlight = useRef(new Set<string>());
  const ask = useCallback((entry: WhatsNewEntry) => {
    if (!askAgent) return;
    const key = whatsNewEntryKey(entry);
    if (inFlight.current.has(key)) return;
    inFlight.current.add(key);
    setAsking(new Set(inFlight.current));
    const settle = () => {
      inFlight.current.delete(key);
      setAsking(new Set(inFlight.current));
    };
    void askAgent(entry).then(
      (answer) => {
        settle();
        report(WHATS_NEW_ASK_STARTED);
        /* As the TUI's start does: an Antigravity default counts toward its notice. */
        const started = askedFrom(answer);
        if (started) announceNewAgentStart(started.command);
      },
      (cause: unknown) => {
        settle();
        report(reason(cause));
      },
    );
  }, [askAgent, report]);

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
  return {
    launched,
    notes,
    asked: open !== null,
    reopened: reopening || open !== null,
    pending: due !== null || open !== null || reopening,
    asking,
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

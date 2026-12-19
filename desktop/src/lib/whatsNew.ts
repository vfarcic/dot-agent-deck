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
 * - `due`: the list the launch found, until it is dismissed. The shell shows
 *   it once nothing it waits behind is open.
 * - `open`: a list the user asked for from Settings, shown at once.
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
  due: WhatsNewNotes | null;
  open: WhatsNewNotes | null;
  asking: ReadonlySet<string>;
  dismiss: () => void;
  ask: (entry: WhatsNewEntry) => void;
  reopen: () => void;
} {
  const launch = runtime.whatsNewLaunch;
  const [launched, setLaunched] = useState(!launch);
  const [due, setDue] = useState<WhatsNewNotes | null>(null);
  const [open, setOpen] = useState<WhatsNewNotes | null>(null);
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

  const notes = runtime.whatsNewNotes;
  const reopen = useCallback(() => {
    const empty = (): WhatsNewNotes => ({ running: "", since: null, releases: [] });
    if (!notes) {
      setOpen(empty());
      return;
    }
    void notes().then(
      (answer) => setOpen(notesFrom(answer) ?? empty()),
      (cause: unknown) => report(reason(cause)),
    );
  }, [notes, report]);

  return { launched, due, open, asking, dismiss, ask, reopen };
}

/**
 * How Settings → What's new reaches the shell's list: `show` reopens it, and
 * is absent where nothing can (a runtime without What's new), in which case
 * the panel still opens the dialog empty.
 */
export const WhatsNewContext = createContext<{ show?: () => void }>({});

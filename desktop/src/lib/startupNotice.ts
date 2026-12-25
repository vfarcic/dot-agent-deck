import { useCallback, useEffect, useRef, useState } from "react";

/**
 * PRD #2974 — the startup notice: one text built into the release, shown when
 * the app starts, before What's new, until the user hides it.
 *
 * The text, its parsing and the record of hidden notices are the crate's
 * (`desktop/src-tauri/src/startup_notice.rs`, over
 * `dot_agent_deck::startup_notice`), shared with the TUI. The webview asks
 * once and reports how the notice was closed.
 */

/** The dialog's words, the TUI's: a Rust test in the desktop crate reads this file to keep them so. */
export const STARTUP_NOTICE_TITLE = "Notice from DOT Deck";
export const STARTUP_NOTICE_DISMISS = "Dismiss";
export const STARTUP_NOTICE_HIDE = "Don't show again";

/** A piece of text in one style. */
export type NoticeRun = { text: string; strong: boolean; emphasis: boolean; strike: boolean; code: boolean };
export type NoticeInline =
  | ({ type: "text" } & NoticeRun)
  | { type: "link"; href: string; content: NoticeRun[] }
  | { type: "break" };
/** The crate's `Block`. */
export type NoticeBlock =
  | { type: "heading"; level: number; content: NoticeInline[] }
  | { type: "paragraph"; content: NoticeInline[] }
  | { type: "list"; start: number | null; items: NoticeBlock[][] }
  | { type: "quote"; blocks: NoticeBlock[] }
  | { type: "code"; text: string }
  | { type: "rule" };

/** What the launch found: the notice due now, and why it could not be read. */
export type StartupNoticeLaunch = { blocks: NoticeBlock[] | null; problem: string | null };

/** The runtime calls the notice needs; a runtime without them never shows it. */
export type StartupNoticeRuntime = {
  startupNoticeLaunch?: () => Promise<StartupNoticeLaunch>;
  startupNoticeClose?: (hide: boolean) => Promise<void>;
  openWebPage?: (url: string) => Promise<string | undefined>;
};

/** The crate's answer; one of any other shape (a mocked IPC that answers every command alike) is no notice. */
export function startupNoticeFrom(value: unknown): StartupNoticeLaunch {
  const { blocks, problem } = (typeof value === "object" && value !== null ? value : {}) as Record<string, unknown>;
  return {
    blocks: Array.isArray(blocks) && blocks.length > 0 ? (blocks as NoticeBlock[]) : null,
    problem: typeof problem === "string" ? problem : null,
  };
}

const reason = (cause: unknown): string => (cause instanceof Error ? cause.message : String(cause));

/**
 * The notice's flow, for the app shell. `launched`: the startup ask has
 * answered or failed, or there is none to make; the other startup prompts wait
 * for it, since the notice comes first. `report` is given what went wrong.
 */
export function useStartupNotice(runtime: StartupNoticeRuntime, report: (message: string) => void): {
  launched: boolean;
  blocks: NoticeBlock[] | null;
  close: (hide: boolean) => void;
  openLink: (href: string) => void;
} {
  const { startupNoticeLaunch: launch, startupNoticeClose: closeNotice, openWebPage } = runtime;
  const [launched, setLaunched] = useState(!launch);
  const [blocks, setBlocks] = useState<NoticeBlock[] | null>(null);
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current || !launch) return;
    asked.current = true;
    void launch().then((answer) => {
      if (answer.problem) report(answer.problem);
      setBlocks(answer.blocks);
      setLaunched(true);
    }, (cause: unknown) => {
      report(`The startup notice could not be checked: ${reason(cause)}`);
      setLaunched(true);
    });
  }, [launch, report]);
  const close = useCallback((hide: boolean) => {
    setBlocks(null);
    void closeNotice?.(hide).catch((cause: unknown) => report(reason(cause)));
  }, [closeNotice, report]);
  const openLink = useCallback((href: string) => {
    /* The address goes with the reason, so the user can open it another way. */
    const failed = (why: string) => report(`${why} Visit ${href}`);
    if (!openWebPage) return failed("This window cannot open your browser.");
    void openWebPage(href).then((why) => { if (why) failed(why); }, (cause: unknown) => failed(reason(cause)));
  }, [openWebPage, report]);
  return { launched, blocks, close, openLink };
}

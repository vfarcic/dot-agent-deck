import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { domIdentity } from "../lib/displayText";
import { FLEET_PAGE_MARKS, FLEET_PAGE_MAX_BYTES, FLEET_PAGE_SANDBOX, fleetPageDark, fleetPageHeight, fleetPageMessage, fleetPageSrcdoc, fleetPageTheme, fleetPageTooLarge, fleetPageUpdate, type FleetPageMessage } from "../lib/fleetPage";

/*
 * PRD #3014 — the page renderer of the Brief tab, one component behind one
 * boundary: it takes a page and the deck's marks for it (where each pressed
 * button is, what holds a decision, the badges of the checked facts), and
 * reports what the user pressed, followed or pointed at. It asks the deck
 * nothing and keeps nothing of a press: that is the tab's (`FleetView.tsx`).
 */

/** The deck's marks on a page: each pressed button's stage, the decisions its presses hold, and the badge of each checked fact. */
export interface FleetPageMarks {
  stages: readonly { key: string; stage: string; words: string; reason: string; text: string }[];
  holds: readonly { decision: string; except: string }[];
  refs: Readonly<Record<string, { text: string; tone: string; title: string }>>;
}

/** What the renderer reports of its page. Its height, its scrolling and that it runs are its own. */
export type FleetPageReport = Exclude<FleetPageMessage, { kind: "ready" } | { kind: "height" } | { kind: "scroll" }>;

/** The pages the frame's document holds: `now`, `undefined` until its bridge says it runs, and the one before it, which a click that landed as `now` was posted is of. */
export interface FleetPagesHeld {
  now: string | undefined;
  before: string | undefined;
}

/** The scroll region a page and the dock under it are drawn in: the Brief tab's own (`AgentTile`), or, beside a page with scripts, the part of it that scrolls (`FleetView.tsx`). */
export const BRIEF_SCROLL_REGION = ".fleet-beside, .agent-brief";

/*
 * PRD #2737 — the app's theme as a page is drawn in it: dark or light, and its
 * tokens. Read again when the user's theme setting or the system's changes,
 * so an open page follows it.
 */
function subscribeTheme(changed: () => void): () => void {
  const observer = typeof MutationObserver === "function" ? new MutationObserver(changed) : undefined;
  observer?.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  const media = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : undefined;
  media?.addEventListener?.("change", changed);
  return () => {
    observer?.disconnect();
    media?.removeEventListener?.("change", changed);
  };
}
function useFleetPageTheme() {
  const dark = useSyncExternalStore(subscribeTheme, fleetPageDark, () => false);
  return useMemo(() => fleetPageTheme(), [dark]);
}

/**
 * PRD #2737 (PR #2759 review) — a link to a part of a page was followed: the
 * frame is as tall as its page, so the region the frame is in scrolls to put
 * that part, `top` pixels below the top of what the frame shows, at its top.
 * The sandboxed page cannot scroll it itself in WebKit. Only the Brief tab's
 * own scroll region moves: with no such region around the frame, or one with
 * nothing to scroll, a page's link scrolls nothing, never the window and
 * never another container.
 */
function scrollFrameTo(frame: HTMLElement, top: number) {
  const region = frame.closest<HTMLElement>(BRIEF_SCROLL_REGION);
  if (region === null || region.scrollHeight <= region.clientHeight) return;
  const offset = Math.min(top, frame.clientHeight);
  region.scrollTop += frame.getBoundingClientRect().top + offset - region.getBoundingClientRect().top;
}

/**
 * PRD #2737 — a page an agent designed, drawn in a sandboxed frame whose own
 * content security policy lets the deck's bridge run and no script of the
 * agent's, and loads nothing from the network or the app (`lib/fleetPage.ts`).
 * A page whose scripts run is `AgentPageHost`'s (PRD #3038).
 * The frame is as tall as its page says it is. A page over the catalog's size
 * is not parsed at all: a sentence says so instead.
 *
 * The frame stays for the agent's later pages: each is posted to the page's
 * bridge, which merges it in by section id, so what the user opened, typed,
 * selected or focused in a part that did not change stays.
 *
 * `brought`: the page came into what the user already had open. `onDrawn` and
 * `onGone` tell the caller which frame is on the screen, so it can place a
 * preview beside a button, and which window a click posted as the frame went
 * comes from.
 */
export function BriefPageFrame({ componentId, html, name, brought, marks, onReport, onDrawn, onGone }: {
  componentId: string;
  html: string;
  name: string;
  brought: boolean;
  marks: FleetPageMarks;
  onReport: (message: FleetPageReport, held: FleetPagesHeld) => void;
  onDrawn: (frame: HTMLIFrameElement) => void;
  onGone: (frame: HTMLIFrameElement, win: Window | undefined, held: FleetPagesHeld) => void;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const theme = useFleetPageTheme();
  const tooLarge = useMemo(() => fleetPageTooLarge(html), [html]);
  /* The page the frame's document was loaded with: another is loaded only once a page over the size limit is followed by one within it. Every other page is merged into it, and so is the same page in a new theme: loading it again would take the keyboard focus, and what the user opened or typed in it. `brought`: the document came into a view the user already had open, so nothing says what its buttons took the place of, and the bridge holds them all back for a moment, as it does those a merge brings or moves. Those of the page the user opens Brief on work at once. */
  const [base, setBase] = useState({ html, theme, tooLarge, brought });
  if (base.tooLarge !== tooLarge) setBase({ html, theme, tooLarge, brought: true });
  const srcdoc = useMemo(() => (base.tooLarge ? "" : fleetPageSrcdoc(base.html, componentId, base.theme, base.brought)), [base, componentId]);
  const [height, setHeight] = useState<number | undefined>(undefined);
  const calls = useRef({ onReport, onDrawn, onGone });
  calls.current = { onReport, onDrawn, onGone };
  const marksText = JSON.stringify(marks);
  const marksNow = useRef(marksText);
  marksNow.current = marksText;
  /* What the frame's document holds now: the page it was loaded with until its bridge says it runs, then each page posted to it. */
  const pageHolds = useRef<string | undefined>(undefined);
  /* The page it held before that one: a click that landed as the new page was posted is of this one. */
  const pageBefore = useRef<string | undefined>(undefined);
  /* The theme that document is drawn in. */
  const themeHeld = useRef(base.theme);
  const htmlNow = useRef(html);
  htmlNow.current = html;
  const themeNow = useRef(theme);
  themeNow.current = theme;
  const postPage = () => {
    const target = frame.current?.contentWindow;
    if (!target || pageHolds.current === undefined || (pageHolds.current === htmlNow.current && themeHeld.current === themeNow.current) || fleetPageTooLarge(htmlNow.current)) return;
    if (pageHolds.current !== htmlNow.current) pageBefore.current = pageHolds.current;
    pageHolds.current = htmlNow.current;
    themeHeld.current = themeNow.current;
    target.postMessage(fleetPageUpdate(htmlNow.current, componentId, themeNow.current), "*");
  };
  const postMarks = () => {
    const target = frame.current?.contentWindow;
    if (!target || pageHolds.current === undefined) return;
    target.postMessage({ type: FLEET_PAGE_MARKS, componentId, ...JSON.parse(marksNow.current) as Record<string, unknown> }, "*");
  };
  /* A new document starts from the page it was loaded with, and is told nothing until its bridge says it runs. */
  useLayoutEffect(() => {
    if (pageHolds.current !== undefined) pageBefore.current = pageHolds.current;
    pageHolds.current = undefined;
  }, [srcdoc]);
  useEffect(() => {
    postPage();
    postMarks();
  }, [html, marksText, theme]);
  /* Attached as the frame is committed, before its page can post: a page whose bridge runs at once (nothing of its own to wait for) is heard from its first message. */
  useLayoutEffect(() => {
    const listen = (event: MessageEvent) => {
      const own = frame.current?.contentWindow;
      /* Only this frame's own page is heard: another frame's, or the app's, is not this page's press. */
      if (own === null || own === undefined || event.source !== own || event.origin !== "null") return;
      const message = fleetPageMessage(event.data);
      if (message === undefined) return;
      switch (message.kind) {
        case "ready":
          /* A document that has just run its bridge holds the page it was loaded with: it gets the page shown now, then the deck's marks. */
          pageHolds.current = base.html;
          themeHeld.current = base.theme;
          postPage();
          postMarks();
          return;
        case "height":
          setHeight(fleetPageHeight(message.height));
          return;
        case "scroll":
          if (frame.current) scrollFrameTo(frame.current, message.top);
          return;
        default:
          calls.current.onReport(message, { now: pageHolds.current, before: pageBefore.current });
      }
    };
    window.addEventListener("message", listen);
    const drawn = frame.current;
    const win = drawn?.contentWindow ?? undefined;
    if (drawn) calls.current.onDrawn(drawn);
    /* A browser's frame says it loaded after its bridge ran: the page and the marks follow, in case the bridge's own word came first. */
    const loaded = () => { postPage(); postMarks(); };
    drawn?.addEventListener("load", loaded);
    return () => {
      window.removeEventListener("message", listen);
      drawn?.removeEventListener("load", loaded);
      if (drawn) calls.current.onGone(drawn, win, { now: pageHolds.current ?? base.html, before: pageBefore.current });
    };
  }, [componentId, srcdoc]);
  if (tooLarge) return <p className="fleet-empty" role="note" data-testid={`fleet-view-page-too-large-${domIdentity(componentId)}`}>This page is too large to draw: its HTML is over Brief's size limit of {FLEET_PAGE_MAX_BYTES / 1024} KiB. Ask {name} for a smaller page.</p>;
  return (
    <iframe
      ref={frame}
      className="fleet-page-frame"
      title={`Page designed by ${name}`}
      sandbox={FLEET_PAGE_SANDBOX}
      referrerPolicy="no-referrer"
      srcDoc={srcdoc}
      style={height !== undefined ? { height: `${height}px` } : undefined}
    />
  );
}

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import {
  agentPageAsk, agentPageEnded, agentPageNotOpened, agentPageOpenError, agentPagePlace,
  type AgentPageAnswer, type AgentPageBounds, type AgentPageEvent, type AgentPageMarks, type AgentPageNative, type AgentPagePlace, type AgentPageRequest, type AgentPageSendCallback,
} from "../lib/agentPage";
import { AgentPageOpen, AgentPageSend } from "./AgentPageSend";

/** One native view, from the call that opens it until it is over. */
interface View {
  /** `undefined` until the native side says the view is there. */
  id?: string;
  /** The page it holds. */
  html: string;
  over: boolean;
}

/** A question of the page's before the user. */
type Question = { view: View; /** Its number, so the next one is a panel of its own and is read from the start. */ count: number } & (
  | { kind: "send"; id?: number; cut?: true; request: AgentPageRequest; /** The user pressed Send. */ sending: boolean }
  | { kind: "open"; address: string; place: AgentPagePlace | string }
);

/** What is said in the page's place once it is over, or did not open. */
interface Notice { text: string; detail?: string; reload: boolean }

function boundsOf(slot: HTMLElement): AgentPageBounds {
  const { x, y, width, height } = slot.getBoundingClientRect();
  return { x, y, width, height };
}

/** The app's notices drawn over the pane a page is in (`overlayLayers.test.ts` lists what is). A dialog hides the page instead. */
const COVERS = [".toast-stack", ".trust-waiting-marker"];

/** The least width and height, in CSS pixels, a page is still of use in. */
const LEAST_SIZE = 96;

/** How long, in milliseconds, the page's place goes unlooked at while the engine draws no frame. */
const LOOK_AGAIN_MS = 250;

/** What is left of the page's place to show it in: what is taken from each side of it, and whether the rest is enough. If not, `noticed` says whether it would be without the app's notices. */
interface Room { top: number; right: number; bottom: number; left: number; fits: boolean; noticed: boolean }

const ALL_ROOM: Room = { top: 0, right: 0, bottom: 0, left: 0, fits: true, noticed: false };

type Sides = Pick<DOMRect, "top" | "right" | "bottom" | "left">;

const bigEnough = ({ top, right, bottom, left }: Sides) => bottom - top >= LEAST_SIZE && right - left >= LEAST_SIZE;

/** What is to be seen of `place`: the part inside the window and inside each element around it that clips what is in it. The native view is clipped by none of them. */
function seenOf(place: HTMLElement): Sides {
  let { top, right, bottom, left } = place.getBoundingClientRect();
  const within = (clip: Sides, across: boolean, down: boolean) => {
    if (across) [left, right] = [Math.max(left, clip.left), Math.min(right, clip.right)];
    if (down) [top, bottom] = [Math.max(top, clip.top), Math.min(bottom, clip.bottom)];
  };
  within({ top: 0, left: 0, right: window.innerWidth, bottom: window.innerHeight }, true, true);
  for (let around = place.parentElement; around !== null && around !== document.body; around = around.parentElement) {
    const { overflowX, overflowY, position } = getComputedStyle(around);
    const clips = (overflow: string) => overflow !== "" && overflow !== "visible";
    if (clips(overflowX) || clips(overflowY)) within(around.getBoundingClientRect(), clips(overflowX), clips(overflowY));
    /* What is around a fixed element does not clip it. */
    if (position === "fixed") break;
  }
  return { top, right: Math.max(left, right), bottom: Math.max(top, bottom), left };
}

/** A native view is drawn over a notice, whatever its `z-index`, so the page gives up the whole width at the height of one: above it or below it, whichever leaves more. */
function roomIn(place: HTMLElement): Room {
  const box = place.getBoundingClientRect();
  const seen = seenOf(place);
  const { right, left } = seen;
  let { top, bottom } = seen;
  for (const cover of document.querySelectorAll(COVERS.join())) {
    const over = cover.getBoundingClientRect();
    if (over.width <= 0 || over.height <= 0 || over.right <= box.left || over.left >= box.right || over.bottom <= top || over.top >= bottom) continue;
    if (over.top - top >= bottom - over.bottom) bottom = Math.max(top, Math.floor(over.top));
    else top = Math.min(bottom, Math.ceil(over.bottom));
  }
  const fits = bigEnough({ top, right, bottom, left });
  if (fits && top === box.top && right === box.right && bottom === box.bottom && left === box.left) return ALL_ROOM;
  return { top: top - box.top, right: box.right - right, bottom: box.bottom - bottom, left: left - box.left, fits, noticed: !fits && bigEnough(seen) };
}

/** `slot`'s place as the native view is given it: without what is not to be seen or a notice covers, also before the layout has made way for that. */
function clearOf(place: HTMLElement, room: Room, slot: HTMLElement): AgentPageBounds {
  const bounds = boundsOf(slot);
  if (room === ALL_ROOM) return bounds;
  const box = place.getBoundingClientRect();
  const [x, y] = [Math.max(bounds.x, box.left + room.left), Math.max(bounds.y, box.top + room.top)];
  return {
    x, y,
    width: Math.max(0, Math.min(bounds.x + bounds.width, box.right - room.right) - x),
    height: Math.max(0, Math.min(bounds.y + bounds.height, box.bottom - room.bottom) - y),
  };
}

function sameBounds(a: AgentPageBounds | undefined, b: AgentPageBounds): boolean {
  return a !== undefined && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

/** A native call whose failure changes nothing here: a view that is gone says so with an event. */
function quietly(call: Promise<unknown> | undefined) {
  call?.catch(() => undefined);
}

/**
 * PRD #3038 — holds the place of a page with scripts in the app's layout. The
 * page itself is a native view laid over the app's window, so this keeps it on
 * its place, hides it while anything of the app's is to be seen there, and
 * asks the user about what the page asks for.
 *
 * The native view covers everything the app draws under it, and is not clipped
 * by what this element is in. So it is given only the part of its place that is
 * to be seen (`seenOf`), and the caller sets `obscured` while a dialog, menu or
 * popover is open over it, and gives this a place that does not scroll.
 *
 * Another `page.key` is another page: its view is opened anew. The same key
 * with other HTML is that page's next version, and is merged into the open
 * view where that can be done.
 */
export function AgentPageHost({ page, visible, obscured, native, onSend, onOpen, marks }: {
  page: { key: string; html: string };
  visible: boolean;
  /** An app dialog or menu covers the native view. */
  obscured: boolean;
  native: AgentPageNative;
  onSend: AgentPageSendCallback;
  /** Opens a place the user agreed to open. Answers why it could not. Without it a page's links do nothing. */
  onOpen?: (place: AgentPagePlace) => string | undefined | Promise<string | undefined>;
  marks?: AgentPageMarks;
}) {
  const place = useRef<HTMLDivElement>(null);
  const slot = useRef<HTMLDivElement>(null);
  const enter = useRef<HTMLButtonElement>(null);
  const view = useRef<View>(undefined);
  /* Which opening of the page this is: Reload, and a version that cannot be merged, make the next. */
  const [opening, setOpening] = useState(0);
  /* The view as drawing depends on it: which one is open. */
  const [open, setOpen] = useState<View>();
  const [question, setQuestion] = useState<Question>();
  const [notice, setNotice] = useState<Notice>();
  const asked = useRef<Question>(undefined);
  const count = useRef(0);
  /* The user answered a question the page asked, so the keyboard goes back to the page. */
  const goBack = useRef(false);
  asked.current = question;
  /* What of the place is left to show the page in. */
  const [room, setRoom] = useState(ALL_ROOM);
  const measure = useCallback((): Room => {
    const next = place.current ? roomIn(place.current) : ALL_ROOM;
    setRoom((was) => ((Object.keys(next) as (keyof Room)[]).every((side) => was[side] === next[side]) ? was : next));
    return next;
  }, []);
  const uncovered = visible && !obscured;
  const seen = uncovered && room.fits;
  const now = useRef({ page, seen, marks, onSend, onOpen });
  now.current = { page, seen, marks, onSend, onOpen };
  /* A page is opened the first time it is to be seen, and stays open while it is hidden. */
  const [wanted, setWanted] = useState<string>();
  if (seen && wanted !== page.key) setWanted(page.key);
  const opens = wanted === page.key;

  const answer = useCallback((of: View, id: number | undefined, said: AgentPageAnswer) => {
    if (id !== undefined && of.id !== undefined && !of.over) quietly(native.tell?.(of.id, { type: "answer", id, ...said }));
  }, [native]);

  /** Takes the question away. The page hears so, unless the user has pressed Send: then it hears what came of that. */
  const dismiss = useCallback(() => {
    const was = asked.current;
    asked.current = undefined;
    setQuestion(undefined);
    if (was?.kind === "send" && !was.sending) answer(was.view, was.id, { status: "cancelled" });
  }, [answer]);

  /** {@link dismiss}, by the user. */
  const done = useCallback(() => {
    goBack.current = true;
    dismiss();
  }, [dismiss]);

  /** Brings the open view to the version of the page shown now. */
  const update = useCallback((of: View) => {
    const { html } = now.current.page;
    if (of.over || of.id === undefined || of.html === html) return;
    of.html = html;
    dismiss();
    const merged = native.update?.(of.id, html) ?? Promise.resolve(false);
    merged.catch(() => false).then((merges) => {
      if (!merges && view.current === of && !of.over) setOpening((count) => count + 1);
    });
  }, [native, dismiss]);

  const heard = useCallback((of: View, event: AgentPageEvent) => {
    switch (event.kind) {
      case "message": {
        const ask = agentPageAsk(event.message);
        if (ask === undefined) return;
        if (ask.kind === "ready") {
          if (now.current.marks) quietly(native.tell?.(event.pageId, { type: "marks", ...now.current.marks }));
          return;
        }
        const id = ask.kind === "send" ? ask.id : undefined;
        if (!now.current.seen) return answer(of, id, { status: "refused", reason: "The page is not on the screen." });
        if (asked.current !== undefined) return answer(of, id, { status: "refused", reason: "The user has not answered the page's last question yet." });
        if (ask.kind === "open" && now.current.onOpen === undefined) return;
        const next: Question = ask.kind === "send"
          ? { view: of, count: ++count.current, kind: "send", ...(id !== undefined ? { id } : {}), ...(ask.cut ? { cut: ask.cut } : {}), request: ask.request, sending: false }
          : { view: of, count: ++count.current, kind: "open", address: ask.address, place: agentPagePlace(ask.address) };
        asked.current = next;
        setQuestion(next);
        return;
      }
      case "ended":
      case "not-ended":
        of.over = true;
        dismiss();
        setNotice({ text: agentPageEnded(event), detail: event.detail, reload: true });
        return;
      case "key":
        /* For the app's own handlers, as though it had been pressed beside the page. */
        slot.current?.dispatchEvent(new KeyboardEvent("keydown", { ...event.key, bubbles: true, cancelable: true }));
        return;
      case "left":
        enter.current?.focus({ preventScroll: true });
        return;
      case "loaded":
      /* Of a page that is over, and for the whole app (`agentPageLeft.ts`). */
      case "still-running":
      case "gone":
    }
  }, [native, answer, dismiss]);

  useEffect(() => {
    if (!opens || !slot.current) return;
    const at = slot.current;
    const mine: View = { html: now.current.page.html, over: false };
    view.current = mine;
    setNotice(undefined);
    /* What comes before the native side says which view it opened may be about that one. */
    const early: AgentPageEvent[] = [];
    const listen = (event: AgentPageEvent) => {
      if (mine.over) return;
      if (mine.id === undefined) early.push(event);
      else if (event.pageId === mine.id) heard(mine, event);
    };
    let unsubscribe: (() => void) | undefined;
    const start = async () => {
      unsubscribe = await native.subscribe(listen);
      if (mine.over) return unsubscribe();
      const id = await native.open({ html: mine.html, bounds: boundsOf(at) });
      if (mine.over) return quietly(native.close(id));
      mine.id = id;
      setOpen(mine);
      for (const event of early.splice(0)) listen(event);
      update(mine);
    };
    start().catch((error: unknown) => {
      if (mine.over) return;
      mine.over = true;
      const { kind, detail } = agentPageOpenError(error);
      setNotice({ text: agentPageNotOpened(kind), detail, reload: kind !== "unprotected" });
    });
    return () => {
      dismiss();
      const ended = mine.over;
      mine.over = true;
      unsubscribe?.();
      setOpen((current) => (current === mine ? undefined : current));
      if (mine.id !== undefined && !ended) quietly(native.close(mine.id));
    };
  }, [native, page.key, opens, opening, heard, dismiss, update]);

  useEffect(() => { if (view.current) update(view.current); }, [page.html, update]);

  /* A question asked of a user who has gone elsewhere is not there when they come back. */
  useEffect(() => { if (!visible) dismiss(); }, [visible, dismiss]);

  const marksText = marks === undefined ? undefined : JSON.stringify(marks);
  useEffect(() => {
    if (marksText !== undefined && open?.id !== undefined && !open.over) quietly(native.tell?.(open.id, { type: "marks", ...JSON.parse(marksText) as AgentPageMarks }));
  }, [native, open, marksText]);

  const asks = question !== undefined || notice !== undefined;
  const shown = seen && !asks;
  const shows = useRef<{ view?: View; shown?: boolean }>({});
  useLayoutEffect(() => {
    if (open?.id === undefined || open.over) return;
    /* A view opens hidden, and is shown once it is in the place it has by then. */
    const was = shows.current.view === open ? shows.current.shown : undefined;
    /* Measured anew: a notice may have come while the page was not shown. */
    const left = shown ? measure() : ALL_ROOM;
    const showing = shown && left.fits;
    shows.current = { view: open, shown: showing };
    if (was !== showing) {
      if (showing && place.current && slot.current) quietly(native.setBounds(open.id, clearOf(place.current, left, slot.current)));
      quietly(native.setVisible(open.id, showing));
    }
    if (showing && goBack.current) quietly(native.focus?.(open.id));
    if (showing) goBack.current = false;
  }, [native, open, shown, measure]);

  /* Looked at in every frame: a layout can move the page's place, and a notice come over it, without any event that says so. Also while there is no room for the page, to show it again, and with no view open: a page that came meanwhile is opened once there is room. The engine can stop drawing frames for a while, and the native view would then stay over a notice, so a timer looks as well. */
  useEffect(() => {
    if (!uncovered) return;
    let last: AgentPageBounds | undefined;
    let frame = 0;
    let timer = 0;
    const look = () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
      const left = measure();
      if (shows.current.shown === true && left.fits && place.current && slot.current && open?.id !== undefined && !open.over) {
        const bounds = clearOf(place.current, left, slot.current);
        if (!sameBounds(last, bounds)) {
          last = bounds;
          quietly(native.setBounds(open.id, bounds));
        }
      }
      frame = requestAnimationFrame(look);
      timer = window.setTimeout(look, LOOK_AGAIN_MS);
    };
    look();
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [native, open, uncovered, measure]);

  /** The user pressed Send. */
  const send = async (of: Extract<Question, { kind: "send" }>) => {
    if (of.view.over || asked.current !== of) return { ok: false as const, reason: "The page is gone, so this was not sent." };
    of.sending = true;
    let result: Awaited<ReturnType<AgentPageSendCallback>>;
    try {
      result = await now.current.onSend(of.request);
    } catch (error) {
      result = { ok: false, reason: `This could not be sent: ${error instanceof Error ? error.message : String(error)}` };
    }
    answer(of.view, of.id, result.ok ? { status: "sent" } : { status: "refused", reason: result.told ?? result.reason });
    if (result.ok && asked.current === of) done();
    return result;
  };

  /** The user pressed Open. */
  const go = async (of: Question, place: AgentPagePlace) => {
    const refused = await now.current.onOpen?.(place);
    if (refused === undefined && asked.current === of) done();
    return refused;
  };

  return (
    <div ref={place} className="agent-page" style={room.fits && room !== ALL_ROOM ? { paddingTop: room.top, paddingBottom: room.bottom } : undefined}>
      {native.focus && shown && open && (
        <button ref={enter} type="button" className="agent-page-enter button secondary compact" onClick={() => { if (open.id !== undefined) quietly(native.focus?.(open.id)); }}>
          Move the keyboard into the page (F6 brings it back)
        </button>
      )}
      <div ref={slot} className="agent-page-slot">
        {question?.kind === "send" && <AgentPageSend key={question.count} request={question.request} cut={question.cut} onSend={() => send(question)} onCancel={done} />}
        {question?.kind === "open" && (typeof question.place === "string"
          ? <AgentPageOpen key={question.count} address={question.address} problem={question.place} onOpen={async () => undefined} onCancel={done} />
          : <AgentPageOpen
              key={question.count}
              address={question.place.kind === "web" ? question.place.address : question.place.target.value}
              target={question.place.kind === "deck" ? question.place.target : undefined}
              onOpen={() => go(question, question.place as AgentPagePlace)}
              onCancel={done}
            />)}
        {uncovered && !room.fits && !asks && <p role="note" className="agent-page-notice">{room.noticed
          ? <>A notice of the app takes this page&apos;s place. The page comes back once the notice is gone.</>
          : <>There is too little room to show this page. Make the window larger, or zoom out.</>}</p>}
        {notice && (
          <div role="alert" className="agent-page-notice">
            <p>{notice.text}</p>
            {notice.detail && <p>{notice.detail}</p>}
            {notice.reload && <button type="button" className="button secondary compact" onClick={() => setOpening((count) => count + 1)}>Reload</button>}
          </div>
        )}
      </div>
    </div>
  );
}

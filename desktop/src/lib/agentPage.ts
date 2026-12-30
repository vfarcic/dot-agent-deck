/*
 * PRD #3038 — a page with scripts, as the app handles it: which pages need the
 * native view, what such a page may say, and what the app does about it.
 *
 * **Everything a page says is the page's word.** Its scripts can relabel a
 * button before the user presses it, press it themselves, or send any message
 * the deck's own bridge in the page could. So what it asks to send or
 * open becomes a question in the app's own document, which the page can neither
 * draw over nor press (`components/AgentPageHost.tsx`).
 *
 * `docs/develop/agent-page.md` has the whole design.
 */

import { FLEET_PAGE_MAX_DECISION, FLEET_PAGE_MAX_TEXT, fleetPageButtons, fleetPageTarget, fleetPageTooLarge, fleetWebAddress, isFleetScriptPage, type FleetPageTarget } from "./fleetPage";
import { fleetHalfCharacter, fleetLeadingCommandProblem, fleetTypedProblem } from "./fleetLimits";

/** Where a page is drawn, in CSS pixels of the app's document. */
export interface AgentPageBounds { x: number; y: number; width: number; height: number }

/** A text a page asks to send, the decision it says the text answers, and the key of the button it says was pressed. */
export interface AgentPageRequest { text: string; decision?: string; key?: string }
/** `told`: what the page hears in place of `reason`, where that is about what the deck shows outside the page. */
export type AgentPageSendResult = { ok: true } | { ok: false; reason: string; told?: string };
export type AgentPageSendCallback = (request: AgentPageRequest) => Promise<AgentPageSendResult>;

export type AgentPageEndReason = "unresponsive" | "flooded" | "message-too-long" | "too-much-memory" | "crashed" | "unprotected";

/** A key of the app's pressed while the keyboard was in the page. */
export interface AgentPageKey { key: string; code: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }

export type AgentPageEvent =
  | { pageId: string; kind: "loaded" }
  | { pageId: string; kind: "message"; message: string }
  | { pageId: string; kind: "ended" | "not-ended"; reason: AgentPageEndReason; detail?: string }
  /** The user pressed one of the app's own keys. The system saw it, so no script can have made it up. */
  | { pageId: string; kind: "key"; key: AgentPageKey }
  /** The user pressed F6: the keyboard is back in the app. */
  | { pageId: string; kind: "left" }
  /** The page is over or closed and its process runs on (said again with each try to end it), then no more (`agentPageLeft.ts`). */
  | { pageId: string; kind: "still-running" | "gone" };

/** What `open` is refused with. */
export interface AgentPageOpenError { kind: "unprotected" | "too-many" | "failed"; detail: string }

/** What the deck draws over a page's buttons and badges, from its own checked facts. */
export interface AgentPageMarks {
  stages: readonly { key: string; stage: string; words: string; reason: string; text: string }[];
  holds: readonly { decision: string; except: string }[];
  refs: Readonly<Record<string, { text: string; tone: string; title: string }>>;
}

export type AgentPageAnswer = { status: "sent" } | { status: "cancelled" } | { status: "refused"; reason: string };

/** What the deck tells a page. Data only: the page's bridge parses it, and no script element in it runs. */
export type AgentPageTold = ({ type: "answer"; id: number } & AgentPageAnswer) | ({ type: "marks" } & AgentPageMarks)
  /** The page's next version, or the same one in another theme, and the version the view has. */
  | { type: "page"; before: string; html: string };

/** The native views. The last three are absent where only the first five are needed, as in a test. */
export interface AgentPageNative {
  open(page: { html: string; bounds: AgentPageBounds }): Promise<string>;
  setBounds(pageId: string, bounds: AgentPageBounds): Promise<void>;
  setVisible(pageId: string, visible: boolean): Promise<void>;
  close(pageId: string): Promise<void>;
  subscribe(listener: (event: AgentPageEvent) => void): Promise<() => void>;
  tell?(pageId: string, told: AgentPageTold): Promise<void>;
  /** Merges the agent's next page into the open one. `false` when it has to be opened anew. */
  update?(pageId: string, html: string): Promise<boolean>;
  /** Puts the keyboard in the page. */
  focus?(pageId: string): Promise<void>;
}

const element = Element.prototype;

/**
 * Every element of a parsed page `selector` finds. Through the prototype,
 * because a page can name a control so that its form or the document answers
 * with that control in place of a method (`<img name="querySelectorAll">`).
 */
export function pageElements(page: Document, selector: string): Element[] {
  return Array.from(Document.prototype.querySelectorAll.call(page, selector)) as Element[];
}

/**
 * Whether a page needs the native view: it has a script element, an event
 * attribute or a `javascript:` address. The app's frame would show such a page
 * with its scripts dead.
 */
export function agentPageHasScripts(html: string): boolean {
  const page = new DOMParser().parseFromString(html, "text/html");
  const fragments: ParentNode[] = [];
  const scripted = (el: Element): boolean => {
    if (el instanceof HTMLTemplateElement) fragments.push(el.content);
    if (el.localName.toLowerCase() === "script") return true;
    return element.getAttributeNames.call(el).some((name) => {
      if (/^on/i.test(name)) return true;
      /* As a browser reads an address: without spaces and control characters ahead of it, or tabs and line breaks in it. */
      const value = (element.getAttribute.call(el, name) ?? "").replace(/[\t\n\r]/g, "").replace(/^[\0- ]+/, "");
      return /^javascript:/i.test(value) && /^(?:xlink:)?href$|^(?:form)?action$/i.test(name);
    });
  };
  if (pageElements(page, "*").some(scripted)) return true;
  for (let fragment = fragments.pop(); fragment; fragment = fragments.pop()) {
    if (Array.from(fragment.querySelectorAll("*")).some(scripted)) return true;
  }
  return false;
}

/** The answers for the pages asked about last, by their HTML: a page is asked about on each render. */
const SCRIPTED = new Map<string, boolean>();
const SCRIPTED_KEPT = 8;

/**
 * Whether a component of a view is a page to draw in the native view: a
 * `ScriptPage` with scripts. An `HtmlPage` never is, whatever it holds, so a
 * page composed before scripts ran is drawn as it always was. One over the
 * size limit is not either, and is not parsed to find out.
 */
export function agentPageNeedsNative(node: { component?: unknown; html?: unknown }): boolean {
  const { html } = node;
  if (!isFleetScriptPage(node) || typeof html !== "string" || fleetPageTooLarge(html)) return false;
  const known = SCRIPTED.get(html);
  if (known !== undefined) return known;
  const scripted = agentPageHasScripts(html);
  SCRIPTED.set(html, scripted);
  if (SCRIPTED.size > SCRIPTED_KEPT) SCRIPTED.delete(SCRIPTED.keys().next().value as string);
  return scripted;
}

/** What a page asked for, read from one of its messages. */
export type AgentPageAsk =
  | { kind: "ready" }
  /** `id`: the call to answer, for one made with `deck.send`. */
  /** `cut`: the text is only the beginning of one too long to send. */
  | { kind: "send"; id?: number; cut?: true; request: AgentPageRequest }
  | { kind: "open"; address: string };

/** One message of a page, or `undefined` for what is not one of the bridge's. */
export function agentPageAsk(message: string): AgentPageAsk | undefined {
  let read: unknown;
  try {
    read = JSON.parse(message);
  } catch {
    return undefined;
  }
  if (typeof read !== "object" || read === null) return undefined;
  const { type, id, text, decision, key, cut, address } = read as Record<string, unknown>;
  if (type === "ready") return { kind: "ready" };
  if (type === "open" && typeof address === "string") return { kind: "open", address };
  if (type !== "send" || typeof text !== "string") return undefined;
  const named = typeof decision === "string" && decision !== "";
  if (decision !== undefined && decision !== "" && (!named || Array.from(decision).length > FLEET_PAGE_MAX_DECISION)) return undefined;
  return {
    kind: "send",
    ...(typeof id === "number" && Number.isSafeInteger(id) ? { id } : {}),
    ...(cut === true ? { cut } : {}),
    request: { text, ...(named ? { decision } : {}), ...(typeof key === "string" && key !== "" ? { key } : {}) },
  };
}

/** Why a text cannot be sent under a decision whose name has half of a character. */
export const AGENT_PAGE_HALF_DECISION = "The name of the decision this answers has half of a character, so this cannot be sent. Ask the agent for another name.";

/** Why what a page asks to send cannot be, or `undefined` when it can. The same for every way it could be delivered. */
export function agentPageSendProblem({ text, decision }: AgentPageRequest): string | undefined {
  if (text.trim() === "") return "This is empty, so there is nothing to send.";
  if (decision !== undefined && fleetHalfCharacter(decision)) return AGENT_PAGE_HALF_DECISION;
  return fleetTypedProblem(text, true) ?? fleetLeadingCommandProblem(text);
}

/** Where a page asks to go, as the app reads it. */
export type AgentPagePlace = { kind: "web"; address: string } | { kind: "deck"; target: FleetPageTarget };

/** `address` as a place the app can open, else why it cannot. */
export function agentPagePlace(address: string): AgentPagePlace | string {
  if (address.length > FLEET_PAGE_MAX_TEXT) return "This address is too long, so it cannot be opened.";
  const target = fleetPageTarget(address);
  if (target !== undefined) return { kind: "deck", target };
  const web = fleetWebAddress(address);
  return web === undefined ? "This is not a web address, so it cannot be opened." : { kind: "web", address: web };
}

/** A press as the app's own press path takes it. */
export interface AgentPagePress { key: string; text: string; decision?: string }

/**
 * The press a page's request stands for, from the app's own copy of the page
 * and not from what the page says. Where a declared button
 * (`data-fleet-prompt`) sends exactly this text, the press is that button's,
 * decision included: a script cannot send that text under another decision's
 * name, or under none, to get past a decision that is held. A text no button
 * declares is the script's own, and only there is its word for the decision
 * taken.
 *
 * Several buttons may declare the same text and decision. The page's word for
 * which of those was pressed is taken, as each is the user's to press; its word
 * for any other button is not.
 */
export function agentPagePress(html: string, request: AgentPageRequest): AgentPagePress {
  const buttons = fleetPageButtons(html).filter((button) => button.text === request.text);
  const like = buttons.filter((one) => one.decision === request.decision);
  const button = like.find((one) => one.key === request.key) ?? like[0] ?? buttons[0];
  const { key, decision } = button ?? { key: `${OWN_KEY}${request.text}`, decision: request.decision };
  return { key, text: request.text, ...(decision !== undefined ? { decision } : {}) };
}

/** What the key of a text no button declares starts with. No button's key does (`fleetPageButtons`). */
const OWN_KEY = "~s";

/**
 * The press that sends again a text a script of the page asked to send, once
 * the user confirms it. `undefined` where the page declares the text, which is
 * then that button's to send, and where the press was of a button (`key`, when
 * the app knows it): one the page no longer has was withdrawn by the agent.
 */
export function agentPageOwnPress(html: string, choice: AgentPageRequest, key?: string): AgentPagePress | undefined {
  if (key !== undefined && !key.startsWith(OWN_KEY)) return undefined;
  const press = agentPagePress(html, choice);
  return press.key.startsWith(OWN_KEY) ? press : undefined;
}

/**
 * The host's `onSend`, ending in the app's own press path. `press` is that
 * path: it answers why the press was refused, or nothing when it was taken.
 * The text is checked here and not only there, because that path lets a
 * leading `/`, `!` or `#` through towards a deck that posts to an inbox.
 */
export function agentPageSend(html: string, press: (press: AgentPagePress) => string | undefined | Promise<string | undefined>): AgentPageSendCallback {
  return async (request) => {
    const problem = agentPageSendProblem(request);
    if (problem !== undefined) return { ok: false, reason: problem };
    const refused = await press(agentPagePress(html, request));
    return refused === undefined ? { ok: true } : { ok: false, reason: refused };
  };
}

const ENDED: Record<AgentPageEndReason, string> = {
  unresponsive: "This page stopped responding",
  flooded: "This page sent too many messages at once",
  "message-too-long": "This page sent a message too long to take",
  "too-much-memory": "This page used too much memory",
  crashed: "This page crashed",
  unprotected: "This page could not be protected",
};

/** What the app says of a page that is over. */
export function agentPageEnded(event: { kind: "ended" | "not-ended"; reason: AgentPageEndReason }): string {
  const what = ENDED[event.reason];
  if (event.kind === "not-ended") return `${what}. DOT Deck took it off the screen but could not stop it, so it may still be running.`;
  return event.reason === "crashed" ? `${what}.` : `${what}, so DOT Deck closed it.`;
}

/** What the app says of a page that did not open. */
export function agentPageNotOpened(kind: AgentPageOpenError["kind"]): string {
  if (kind === "unprotected") return "This page could not be protected, so DOT Deck did not open it.";
  if (kind === "too-many") return "Too many pages with scripts are open. Close a page, then reload this one.";
  return "This page could not be opened.";
}

/** Whatever `open` was refused with, as an {@link AgentPageOpenError}. */
export function agentPageOpenError(error: unknown): AgentPageOpenError {
  const { kind, detail } = (typeof error === "object" && error !== null ? error : {}) as Partial<AgentPageOpenError>;
  if (kind === "unprotected" || kind === "too-many" || kind === "failed") return { kind, detail: detail ?? "" };
  return { kind: "failed", detail: error instanceof Error ? error.message : typeof error === "string" ? error : "" };
}

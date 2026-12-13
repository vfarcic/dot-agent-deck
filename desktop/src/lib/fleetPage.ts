/*
 * PRD #2737 — the page a dispatcher designs in HTML (catalog version 3's
 * `HtmlPage`), as the Fleet view draws it: a sandboxed frame whose document
 * is the dispatcher's HTML with what the deck adds.
 *
 * - The page's own content security policy ({@link FLEET_PAGE_POLICY}), the
 *   first element of its head: the bridge runs by its hash and no script of
 *   the agent's does, and nothing loads from the network or the app.
 * - The theme: `class="deck-light"` or `class="deck-dark"` on `<html>` and the
 *   `--deck-*` CSS variables, read from the app's own tokens, so the page can
 *   follow the app's light and dark themes (`dot-agent-deck fleet catalog
 *   --catalog-version 3` lists them for the agent).
 * - The exact text each button sends as its hover title: a prompt button's
 *   `data-fleet-prompt`, a link button's `data-fleet-open`, an ordinary web
 *   link's address (an `<a>`, an image map's `<area>` or an SVG link).
 * - The bridge ({@link FLEET_PAGE_BRIDGE}): a click on a declared button or a
 *   link posts `{type: FLEET_PAGE_ACTION, componentId, actionId, kind,
 *   text | url}` to the app (a link's address as written, which the app opens
 *   when it is `http` or `https` and otherwise says why it did not; a link to
 *   a part of the page scrolls this document there instead, and posts
 *   {@link FLEET_PAGE_SCROLL} so the frame scrolls the view it is in there
 *   too), the button the pointer or focus is on is posted
 *   as {@link FLEET_PAGE_HOVER} with where it is in the frame (and
 *   `kind: "none"` once the pointer and focus have left it), so the frame can
 *   show the exact text it sends beside it, and the page's height is posted
 *   as it changes, so the frame is as tall as its page. While the frame says
 *   the focused button's preview has more than it shows
 *   ({@link FLEET_PAGE_PREVIEW}, heard only from the page's parent), Page Down
 *   and Page Up on that button post {@link FLEET_PAGE_PREVIEW_SCROLL} instead
 *   of scrolling; when the pointer has since cleared that button's preview or
 *   shown another's, the key first brings the focused button's back. The frame acts only on a message whose source is its own
 *   frame's window and whose origin is the sandbox's opaque `"null"`.
 *
 * The frame's sandbox allows scripts and nothing else: no same-origin access,
 * forms, popups or top navigation. A `srcdoc` document also inherits the
 * app's content security policy, which names the bridge's hash too
 * (`desktop/src-tauri/tauri.conf.json`); `fleetPage.test.ts` checks both stay
 * in step with the bridge. The browser fixture and the screenshot pipeline
 * run with no app policy, so there the page's own policy is the one that
 * applies. Hardening against a hostile page is PRD #2738's.
 */

/** The catalog component a dispatcher's page is. */
export const FLEET_PAGE_COMPONENT = "HtmlPage";
/** The message type a click on a page's button posts. */
export const FLEET_PAGE_ACTION = "dot-agent-deck:fleet-action";
/** The message type a page posts when the pointer or focus reaches or leaves one of its buttons. */
export const FLEET_PAGE_HOVER = "dot-agent-deck:fleet-hover";
/** The message type the frame posts to its page: whether the preview of the focused button has more text than it shows. */
export const FLEET_PAGE_PREVIEW = "dot-agent-deck:fleet-preview";
/** The message type a page posts when Page Down or Page Up on its focused button should scroll that button's preview. */
export const FLEET_PAGE_PREVIEW_SCROLL = "dot-agent-deck:fleet-preview-scroll";
/** The message type a page's height is posted as. */
export const FLEET_PAGE_HEIGHT = "dot-agent-deck:fleet-height";
/** The message type a page posts when a link to a part of it was followed: where that part now is, below the top of what the frame shows. */
export const FLEET_PAGE_SCROLL = "dot-agent-deck:fleet-scroll";
/** The frame's sandbox: scripts, for the bridge, and nothing else. */
export const FLEET_PAGE_SANDBOX = "allow-scripts";
/** The shortest and tallest the frame is drawn, in CSS pixels. */
export const FLEET_PAGE_MIN_HEIGHT = 120;
export const FLEET_PAGE_MAX_HEIGHT = 20000;
/** The longest prompt or address a page's message may carry, in UTF-16 code units (`String.length`). */
export const FLEET_PAGE_MAX_TEXT = 8192;
/** The most UTF-8 bytes a page's HTML may hold: the daemon's `MAX_HTML_BYTES`, 128 KiB. */
export const FLEET_PAGE_MAX_BYTES = 131072;

/**
 * The bridge the deck adds to every page. Constant text: its SHA-256 is
 * `FLEET_PAGE_BRIDGE_HASH`, which the page's own policy (`FLEET_PAGE_POLICY`)
 * and both of the app's content security policies name, so a change here
 * needs that constant and both app policies changed too (`fleetPage.test.ts`
 * says which).
 */
export const FLEET_PAGE_BRIDGE = `(function () {
  "use strict";
  var root = document.documentElement;
  var component = root.getAttribute("data-fleet-component") || "";
  function post(message) { parent.postMessage(message, "*"); }
  /* A hyperlink's address as written, always a string: an HTML or SVG <a>, or an image map's <area>, by href or SVG's xlink:href (the parser puts it in the XLink namespace). */
  function hrefOf(el) {
    var name = el.localName;
    if (name !== "a" && name !== "area") return null;
    var href = el.getAttribute("href");
    if (href === null) href = el.getAttributeNS("http://www.w3.org/1999/xlink", "href");
    return href === null ? null : String(href).trim();
  }
  function web(href) { return href !== null && /^https?:\\/\\//i.test(href) ? href : null; }
  /* The declared button or hyperlink an event's target is in. */
  function find(target) {
    for (var el = target instanceof Element ? target : null; el; el = el.parentElement) {
      if (el.hasAttribute("data-fleet-prompt") || el.hasAttribute("data-fleet-open") || hrefOf(el) !== null) return el;
    }
    return null;
  }
  function action(target) {
    var el = find(target);
    if (!el || el.hasAttribute("data-fleet-prompt") || el.hasAttribute("data-fleet-open")) return el;
    return web(hrefOf(el)) === null ? null : el;
  }
  /* A link to a part of the page scrolls this document there: a srcdoc page would otherwise resolve it against the app's address and leave. */
  function jump(fragment) {
    var id = fragment;
    try { id = decodeURIComponent(fragment); } catch (error) { id = fragment; }
    var target = id === "" ? null : document.getElementById(id) || document.getElementById(fragment);
    /* A fragment names an <a name=...> too, and no other element's name. */
    if (!target && id !== "") {
      var named = document.getElementsByName(id);
      for (var at = 0; at < named.length && !target; at++) if (named[at].localName === "a") target = named[at];
    }
    if (!target && id !== "" && id.toLowerCase() !== "top") return;
    if (target && typeof target.scrollIntoView === "function") target.scrollIntoView();
    else window.scrollTo(0, 0);
    /* The frame is as tall as its page, so what scrolls is usually the view the frame is in, which this sandboxed page cannot scroll: the frame scrolls it to the same place. */
    post({ type: "dot-agent-deck:fleet-scroll", componentId: component, top: target ? target.getBoundingClientRect().top : 0 });
  }
  document.addEventListener("click", function (event) {
    var el = find(event.target);
    if (!el) return;
    event.preventDefault();
    var prompt = el.getAttribute("data-fleet-prompt");
    var open = el.getAttribute("data-fleet-open");
    if (prompt !== null) { post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "prompt", text: prompt }); return; }
    if (open !== null) { post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "open", url: open }); return; }
    var href = hrefOf(el) || "";
    if (href.charAt(0) === "#") { jump(href.slice(1)); return; }
    /* Every other address goes to the frame as written: it opens an http or https one, and says why it opened nothing otherwise. */
    post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "open", url: href });
  }, true);
  document.addEventListener("submit", function (event) { event.preventDefault(); }, true);
  var hovered = null;
  function show(el) {
    if (el === hovered) return;
    hovered = el;
    /* What the frame said about the last preview is not about this one. */
    previewScrolls = false;
    if (!el) { post({ type: "dot-agent-deck:fleet-hover", componentId: component, kind: "none" }); return; }
    var prompt = el.getAttribute("data-fleet-prompt");
    /* Where the button is in the frame, so the frame draws its preview beside it and never over it. */
    var rect = el.getBoundingClientRect();
    if (prompt !== null) post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", kind: "prompt", text: prompt, top: rect.top, bottom: rect.bottom });
    else post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", kind: "open", url: el.hasAttribute("data-fleet-open") ? el.getAttribute("data-fleet-open") : web(hrefOf(el)), top: rect.top, bottom: rect.bottom });
  }
  /* The frame says whether the preview of the focused button has more text than it shows; while it does, Page Down and Page Up on that button scroll the preview instead of the view, so the whole text is read before a press. */
  var previewScrolls = false;
  window.addEventListener("message", function (event) {
    if (event.source !== parent || !event.data || event.data.type !== "dot-agent-deck:fleet-preview") return;
    previewScrolls = event.data.scrollable === true;
  });
  /* The keys follow the focused button, not the pointer: when the pointer has since cleared its preview or moved to another button's, the key brings the focused button's preview back first, and the next one scrolls it. */
  document.addEventListener("keydown", function (event) {
    if (event.altKey || event.ctrlKey || event.metaKey || (event.key !== "PageDown" && event.key !== "PageUp")) return;
    var el = action(document.activeElement);
    if (!el) return;
    if (el !== hovered) { event.preventDefault(); show(el); return; }
    if (!previewScrolls) return;
    event.preventDefault();
    post({ type: "dot-agent-deck:fleet-preview-scroll", componentId: component, by: event.key === "PageDown" ? 1 : -1 });
  }, true);
  document.addEventListener("mouseover", function (event) { show(action(event.target)); }, true);
  document.addEventListener("focusin", function (event) { show(action(event.target)); }, true);
  document.addEventListener("focusout", function (event) { show(action(event.relatedTarget)); }, true);
  document.addEventListener("mouseleave", function () { show(document.hasFocus() ? action(document.activeElement) : null); });
  window.addEventListener("blur", function () { show(null); });
  var last = -1;
  function size() {
    var body = document.body;
    var height = root.getBoundingClientRect().height;
    if (body) {
      var style = getComputedStyle(body);
      height = Math.max(height, body.getBoundingClientRect().bottom + (window.scrollY || 0) + (parseFloat(style.marginBottom) || 0));
    }
    height = Math.ceil(height);
    if (height !== last) { last = height; post({ type: "dot-agent-deck:fleet-height", componentId: component, height: height }); }
  }
  if (typeof ResizeObserver === "function") {
    var observer = new ResizeObserver(size);
    observer.observe(root);
    if (document.body) observer.observe(document.body);
  }
  window.addEventListener("load", size);
  size();
})();`;

/**
 * The SHA-256 of {@link FLEET_PAGE_BRIDGE}, as a CSP source. The page's own
 * policy and the app's (`desktop/src-tauri/tauri.conf.json`) both name it;
 * `fleetPage.test.ts` fails, naming the right value, when either is stale.
 */
export const FLEET_PAGE_BRIDGE_HASH = "'sha256-q8NSR4VA6NRuilza0WdFm1+WWDF4m1yhcuj35D+2FIk='";

/**
 * The page's own content security policy, the first element of its head:
 * nothing by default; the bridge by its hash and no other script; the page's
 * inline CSS and `data:` images, which the catalog's guidance offers; no
 * requests, frames, plugins, base address or form targets. A `srcdoc` frame
 * also inherits the app's policy, and a resource loads only when both allow it.
 */
export const FLEET_PAGE_POLICY = `default-src 'none'; script-src ${FLEET_PAGE_BRIDGE_HASH}; style-src 'unsafe-inline'; img-src data:; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'`;

/** The app's tokens a page's `--deck-*` variables are read from. */
const THEME_TOKENS: readonly (readonly [string, string])[] = [
  ["--deck-bg", "--paper"],
  ["--deck-surface", "--paper-strong"],
  ["--deck-sunken", "--paper-sunken"],
  ["--deck-text", "--ink"],
  ["--deck-muted", "--muted"],
  ["--deck-line", "--line"],
  ["--deck-accent", "--teal"],
  ["--deck-accent-soft", "--teal-soft"],
  ["--deck-ok", "--green"],
  ["--deck-ok-soft", "--green-soft"],
  ["--deck-attention", "--amber"],
  ["--deck-attention-soft", "--amber-soft"],
  ["--deck-danger", "--red"],
  ["--deck-danger-soft", "--red-soft"],
  ["--deck-radius", "--radius"],
];
const DECK_MONO = `"JetBrains Mono", "SFMono-Regular", Consolas, monospace`;
const DECK_FONT = `Geist, "IBM Plex Sans", "Avenir Next", system-ui, -apple-system, sans-serif`;

/** The theme a page is drawn in: dark or light, and the `--deck-*` values. */
export interface FleetPageTheme {
  dark: boolean;
  vars: readonly (readonly [string, string])[];
}

/** A CSS value read from the app's own stylesheet, kept only when it cannot end the style element it goes in. */
function safeCssValue(value: string): string | undefined {
  const trimmed = value.trim();
  return trimmed !== "" && /^[#(),.%\w\s"'+-]+$/.test(trimmed) ? trimmed : undefined;
}

/** Whether the app is drawn dark now: its own setting, else the system's. */
export function fleetPageDark(): boolean {
  if (typeof document === "undefined") return false;
  const chosen = document.documentElement.getAttribute("data-theme");
  if (chosen === "dark") return true;
  if (chosen === "light") return false;
  return typeof window !== "undefined" && typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

/** The theme the app is drawn in now, read from its tokens. */
export function fleetPageTheme(): FleetPageTheme {
  const vars: [string, string][] = [];
  if (typeof document !== "undefined" && typeof getComputedStyle === "function") {
    const style = getComputedStyle(document.documentElement);
    for (const [name, token] of THEME_TOKENS) {
      const value = safeCssValue(style.getPropertyValue(token));
      if (value !== undefined) vars.push([name, value]);
    }
  }
  vars.push(["--deck-font", DECK_FONT], ["--deck-mono", DECK_MONO]);
  return { dark: fleetPageDark(), vars };
}

/**
 * Whether `html` is over {@link FLEET_PAGE_MAX_BYTES} once encoded as UTF-8,
 * counted without encoding it, so a page from a daemon that let an oversized
 * one through is refused before any parsing.
 */
export function fleetPageTooLarge(html: string): boolean {
  if (html.length > FLEET_PAGE_MAX_BYTES) return true;
  if (html.length * 3 <= FLEET_PAGE_MAX_BYTES) return false;
  let bytes = 0;
  for (let i = 0; i < html.length; i++) {
    const unit = html.charCodeAt(i);
    if (unit < 0x80) bytes += 1;
    else if (unit < 0x800) bytes += 2;
    else if (unit >= 0xd800 && unit <= 0xdbff && i + 1 < html.length && (html.charCodeAt(i + 1) & 0xfc00) === 0xdc00) {
      bytes += 4;
      i++;
    } else bytes += 3;
    if (bytes > FLEET_PAGE_MAX_BYTES) return true;
  }
  return false;
}

/**
 * The document a page's frame shows: the dispatcher's HTML with its own CSS,
 * after the page's content security policy, a reset that holds `html` and
 * `body` at their content's height (`style[data-deck="base"]`), the deck's
 * theme, each button's exact text as its hover title, and the bridge.
 */
export function fleetPageSrcdoc(html: string, componentId: string, theme: FleetPageTheme): string {
  const page = new DOMParser().parseFromString(html, "text/html");
  const root = page.documentElement;
  root.classList.remove("deck-light", "deck-dark");
  root.classList.add(theme.dark ? "deck-dark" : "deck-light");
  root.setAttribute("data-fleet-component", componentId);
  root.style.setProperty("color-scheme", theme.dark ? "dark" : "light");
  for (const button of Array.from(page.querySelectorAll("[data-fleet-prompt]"))) {
    button.setAttribute("title", button.getAttribute("data-fleet-prompt") ?? "");
  }
  for (const link of Array.from(page.querySelectorAll("[data-fleet-open]"))) {
    if (!link.hasAttribute("data-fleet-prompt")) link.setAttribute("title", `Opens in your browser: ${link.getAttribute("data-fleet-open") ?? ""}`);
  }
  /* An ordinary web link opens in the browser too (the bridge), so it says so the same way. */
  for (const link of Array.from(page.querySelectorAll("a, area"))) {
    const href = (link.getAttribute("href") ?? link.getAttributeNS("http://www.w3.org/1999/xlink", "href") ?? "").trim();
    if (!link.hasAttribute("data-fleet-prompt") && !link.hasAttribute("data-fleet-open") && /^https?:\/\//i.test(href)) link.setAttribute("title", `Opens in your browser: ${href}`);
  }
  /* A page that reloads itself somewhere else is not the page the dispatcher sent. */
  for (const refresh of Array.from(page.querySelectorAll("meta[http-equiv]"))) {
    if ((refresh.getAttribute("http-equiv") ?? "").trim().toLowerCase() === "refresh") refresh.remove();
  }
  const head = page.head ?? root.insertBefore(page.createElement("head"), root.firstChild);
  const style = page.createElement("style");
  style.setAttribute("data-deck", "theme");
  style.textContent = `:root { ${theme.vars.map(([name, value]) => `${name}: ${value};`).join(" ")} }`;
  head.insertBefore(style, head.firstChild);
  /* The frame takes the page's height, so a root sized to the frame (100vh, height: 100%) would grow it without end: the page's html and body take their content's height. */
  const base = page.createElement("style");
  base.setAttribute("data-deck", "base");
  base.textContent = "html, body { height: auto !important; min-height: 0 !important; }";
  head.insertBefore(base, style);
  /* The page's own policy, first in its head so it applies before anything of the agent's loads. */
  const policy = page.createElement("meta");
  policy.setAttribute("http-equiv", "Content-Security-Policy");
  policy.setAttribute("content", FLEET_PAGE_POLICY);
  head.insertBefore(policy, base);
  const script = page.createElement("script");
  script.setAttribute("data-deck", "bridge");
  script.textContent = FLEET_PAGE_BRIDGE;
  (page.body ?? root).appendChild(script);
  return `<!doctype html>\n${root.outerHTML}`;
}

/** How many pages' prompts {@link fleetPagePrompts} keeps, most recently read first out last. */
const FLEET_PAGE_PROMPTS_KEPT = 16;
/* The prompts of the pages read most recently, by their HTML, so a page is parsed once while it is shown rather than on every render of every warning that asks (PR #2759 review). */
const PAGE_PROMPTS = new Map<string, readonly string[]>();

/**
 * The prompts a page's buttons send (`data-fleet-prompt`), exactly as its
 * bridge posts them, in document order; none for a page over the size limit.
 * Press again after a restart finds the button a lost press pressed by them.
 * Parsed once per page HTML while it is among the last
 * {@link FLEET_PAGE_PROMPTS_KEPT} pages asked about.
 */
export function fleetPagePrompts(html: string): readonly string[] {
  if (fleetPageTooLarge(html) || typeof DOMParser !== "function") return [];
  const cached = PAGE_PROMPTS.get(html);
  if (cached !== undefined) {
    PAGE_PROMPTS.delete(html);
    PAGE_PROMPTS.set(html, cached);
    return cached;
  }
  const page = new DOMParser().parseFromString(html, "text/html");
  const prompts = Object.freeze(Array.from(page.querySelectorAll("[data-fleet-prompt]"), (button) => button.getAttribute("data-fleet-prompt") ?? ""));
  PAGE_PROMPTS.set(html, prompts);
  if (PAGE_PROMPTS.size > FLEET_PAGE_PROMPTS_KEPT) PAGE_PROMPTS.delete(PAGE_PROMPTS.keys().next().value as string);
  return prompts;
}

/** What a page's frame posted, once checked: a prompt to send, an address to open, its height, or where a link to a part of it scrolled. */
export type FleetPageMessage =
  | { kind: "prompt"; actionId: string; text: string }
  | { kind: "open"; actionId: string; url: string }
  /* A press whose prompt or address is longer than a message may carry: nothing of it is kept, and the frame says why nothing went out. */
  | { kind: "prompt-too-long"; actionId: string }
  | { kind: "open-too-long"; actionId: string }
  | { kind: "height"; height: number }
  | { kind: "scroll"; top: number }
  | { kind: "hover"; hovered: ({ kind: "prompt"; text: string } | { kind: "open"; url: string }) & { at?: FleetPageButtonAt } | undefined }
  | { kind: "preview-scroll"; by: 1 | -1 };

/** Where a hovered or focused button is, in CSS pixels below the top of what its frame shows. */
export interface FleetPageButtonAt {
  top: number;
  bottom: number;
}

/** A button's place as its page posted it, when both edges are finite and in order, kept within the tallest frame. */
function buttonAt(record: Record<string, unknown>): { at?: FleetPageButtonAt } {
  const { top, bottom } = record;
  if (typeof top !== "number" || typeof bottom !== "number" || !Number.isFinite(top) || !Number.isFinite(bottom) || bottom < top) return {};
  const clamp = (value: number) => Math.min(FLEET_PAGE_MAX_HEIGHT, Math.max(-FLEET_PAGE_MAX_HEIGHT, value));
  return { at: { top: clamp(top), bottom: clamp(bottom) } };
}

/** A page's message, or `undefined` when it is not one the frame acts on. */
export function fleetPageMessage(data: unknown): FleetPageMessage | undefined {
  if (typeof data !== "object" || data === null) return undefined;
  const record = data as Record<string, unknown>;
  const actionId = typeof record.actionId === "string" ? record.actionId.slice(0, 200) : "";
  if (record.type === FLEET_PAGE_HEIGHT) {
    return typeof record.height === "number" && Number.isFinite(record.height) ? { kind: "height", height: record.height } : undefined;
  }
  if (record.type === FLEET_PAGE_SCROLL) {
    return typeof record.top === "number" && Number.isFinite(record.top) ? { kind: "scroll", top: Math.min(FLEET_PAGE_MAX_HEIGHT, Math.max(0, record.top)) } : undefined;
  }
  if (record.type === FLEET_PAGE_HOVER) {
    if (record.kind === "prompt" && typeof record.text === "string" && record.text.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "prompt", text: record.text, ...buttonAt(record) } };
    if (record.kind === "open" && typeof record.url === "string" && record.url.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "open", url: record.url, ...buttonAt(record) } };
    return { kind: "hover", hovered: undefined };
  }
  if (record.type === FLEET_PAGE_PREVIEW_SCROLL) {
    return record.by === 1 || record.by === -1 ? { kind: "preview-scroll", by: record.by } : undefined;
  }
  if (record.type !== FLEET_PAGE_ACTION) return undefined;
  if (record.kind === "prompt") {
    if (typeof record.text !== "string" || record.text.trim() === "") return undefined;
    /* Longer than any press may send (FLEET_LIMITS.sentText code points are at most twice as many UTF-16 units): refused with a reason, never dropped unexplained (PR #2759 review). */
    return record.text.length <= FLEET_PAGE_MAX_TEXT ? { kind: "prompt", actionId, text: record.text } : { kind: "prompt-too-long", actionId };
  }
  if (record.kind === "open") {
    const url = typeof record.url === "string" ? record.url : typeof record.text === "string" ? record.text : undefined;
    if (url === undefined) return undefined;
    return url.length <= FLEET_PAGE_MAX_TEXT ? { kind: "open", actionId, url } : { kind: "open-too-long", actionId };
  }
  return undefined;
}

/** The frame's height for a page that says it is `height` tall. */
export function fleetPageHeight(height: number): number {
  return Math.min(FLEET_PAGE_MAX_HEIGHT, Math.max(FLEET_PAGE_MIN_HEIGHT, Math.ceil(height)));
}

/** `url` when it is an absolute `http` or `https` address with a host, else `undefined`. */
export function fleetWebAddress(url: string): string | undefined {
  try {
    const parsed = new URL(url.trim());
    return (parsed.protocol === "https:" || parsed.protocol === "http:") && parsed.host !== "" && parsed.username === "" && parsed.password === "" ? parsed.href : undefined;
  } catch {
    return undefined;
  }
}

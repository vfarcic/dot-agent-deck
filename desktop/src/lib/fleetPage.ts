/*
 * PRD #2737 — the page a dispatcher designs in HTML (catalog version 3's
 * `HtmlPage`), as the Fleet view draws it: a sandboxed frame whose document
 * is the dispatcher's HTML with three things the deck adds.
 *
 * - The theme: `class="deck-light"` or `class="deck-dark"` on `<html>` and the
 *   `--deck-*` CSS variables, read from the app's own tokens, so the page can
 *   follow the app's light and dark themes (`dot-agent-deck fleet catalog
 *   --catalog-version 3` lists them for the agent).
 * - The exact text each button sends as its hover title: a prompt button's
 *   `data-fleet-prompt`, a link button's `data-fleet-open`.
 * - The bridge ({@link FLEET_PAGE_BRIDGE}): a click on a declared button posts
 *   `{type: FLEET_PAGE_ACTION, componentId, actionId, kind, text | url}` to
 *   the app, the button the pointer or focus is on is posted as
 *   {@link FLEET_PAGE_HOVER}, so the frame can show the exact text it sends,
 *   and the page's height is posted as it changes, so the frame is as tall as
 *   its page. The frame acts only on a message whose source is its
 *   own frame's window.
 *
 * The frame's sandbox allows scripts and nothing else: no same-origin access,
 * forms, popups or top navigation. The app's content security policy, which a
 * `srcdoc` document inherits, runs no script but the bridge, whose hash it
 * names (`desktop/src-tauri/tauri.conf.json`; `fleetPage.test.ts` checks the
 * two stay in step). Hardening against a hostile page is PRD #2738's.
 */

/** The catalog component a dispatcher's page is. */
export const FLEET_PAGE_COMPONENT = "HtmlPage";
/** The message type a click on a page's button posts. */
export const FLEET_PAGE_ACTION = "dot-agent-deck:fleet-action";
/** The message type a page posts when the pointer or focus reaches or leaves one of its buttons. */
export const FLEET_PAGE_HOVER = "dot-agent-deck:fleet-hover";
/** The message type a page's height is posted as. */
export const FLEET_PAGE_HEIGHT = "dot-agent-deck:fleet-height";
/** The frame's sandbox: scripts, for the bridge, and nothing else. */
export const FLEET_PAGE_SANDBOX = "allow-scripts";
/** The shortest and tallest the frame is drawn, in CSS pixels. */
export const FLEET_PAGE_MIN_HEIGHT = 120;
export const FLEET_PAGE_MAX_HEIGHT = 20000;
/** The longest prompt or address a page's message may carry, in characters. */
const FLEET_PAGE_MAX_TEXT = 8192;

/**
 * The bridge the deck adds to every page. Constant text: its SHA-256 is in the
 * app's content security policy, so a change here needs that hash changed too
 * (`fleetPage.test.ts` says which).
 */
export const FLEET_PAGE_BRIDGE = `(function () {
  "use strict";
  var root = document.documentElement;
  var component = root.getAttribute("data-fleet-component") || "";
  function post(message) { parent.postMessage(message, "*"); }
  document.addEventListener("click", function (event) {
    var target = event.target;
    if (!(target instanceof Element)) return;
    var el = target.closest("[data-fleet-prompt],[data-fleet-open],a[href]");
    if (!el) return;
    var prompt = el.getAttribute("data-fleet-prompt");
    var open = el.getAttribute("data-fleet-open");
    if (prompt === null && open === null) {
      var href = el.getAttribute("href") || "";
      if (href.charAt(0) === "#") return;
      event.preventDefault();
      if (/^https?:/i.test(el.href)) post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "open", url: el.href });
      return;
    }
    event.preventDefault();
    if (prompt !== null) post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "prompt", text: prompt });
    else post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "open", url: open });
  }, true);
  document.addEventListener("submit", function (event) { event.preventDefault(); }, true);
  var hovered = null;
  function hover(event) {
    var target = event.target;
    var el = target instanceof Element ? target.closest("[data-fleet-prompt],[data-fleet-open]") : null;
    if (el === hovered) return;
    hovered = el;
    if (!el) { post({ type: "dot-agent-deck:fleet-hover", componentId: component, kind: "none" }); return; }
    var prompt = el.getAttribute("data-fleet-prompt");
    if (prompt !== null) post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", kind: "prompt", text: prompt });
    else post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", kind: "open", url: el.getAttribute("data-fleet-open") });
  }
  document.addEventListener("mouseover", hover, true);
  document.addEventListener("focusin", hover, true);
  document.addEventListener("mouseleave", function () { hovered = null; hover({ target: document.activeElement }); });
  var last = -1;
  function size() {
    var body = document.body;
    var height = root.getBoundingClientRect().height;
    if (body) {
      var style = getComputedStyle(body);
      height = Math.max(height, body.getBoundingClientRect().bottom + (parseFloat(style.marginBottom) || 0));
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
 * The document a page's frame shows: the dispatcher's HTML, its own CSS
 * untouched, with the deck's theme, each button's exact text as its hover
 * title, and the bridge.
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
  const head = page.head ?? root.insertBefore(page.createElement("head"), root.firstChild);
  const style = page.createElement("style");
  style.setAttribute("data-deck", "theme");
  style.textContent = `:root { ${theme.vars.map(([name, value]) => `${name}: ${value};`).join(" ")} }`;
  head.insertBefore(style, head.firstChild);
  const script = page.createElement("script");
  script.setAttribute("data-deck", "bridge");
  script.textContent = FLEET_PAGE_BRIDGE;
  (page.body ?? root).appendChild(script);
  return `<!doctype html>\n${root.outerHTML}`;
}

/** What a page's frame posted, once checked: a prompt to send, an address to open, or its height. */
export type FleetPageMessage =
  | { kind: "prompt"; actionId: string; text: string }
  | { kind: "open"; actionId: string; url: string }
  | { kind: "height"; height: number }
  | { kind: "hover"; hovered: { kind: "prompt"; text: string } | { kind: "open"; url: string } | undefined };

/** A page's message, or `undefined` when it is not one the frame acts on. */
export function fleetPageMessage(data: unknown): FleetPageMessage | undefined {
  if (typeof data !== "object" || data === null) return undefined;
  const record = data as Record<string, unknown>;
  const actionId = typeof record.actionId === "string" ? record.actionId.slice(0, 200) : "";
  if (record.type === FLEET_PAGE_HEIGHT) {
    return typeof record.height === "number" && Number.isFinite(record.height) ? { kind: "height", height: record.height } : undefined;
  }
  if (record.type === FLEET_PAGE_HOVER) {
    if (record.kind === "prompt" && typeof record.text === "string" && record.text.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "prompt", text: record.text } };
    if (record.kind === "open" && typeof record.url === "string" && record.url.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "open", url: record.url } };
    return { kind: "hover", hovered: undefined };
  }
  if (record.type !== FLEET_PAGE_ACTION) return undefined;
  if (record.kind === "prompt") {
    return typeof record.text === "string" && record.text.trim() !== "" && record.text.length <= FLEET_PAGE_MAX_TEXT ? { kind: "prompt", actionId, text: record.text } : undefined;
  }
  if (record.kind === "open") {
    const url = typeof record.url === "string" ? record.url : typeof record.text === "string" ? record.text : undefined;
    return url !== undefined && url.length <= FLEET_PAGE_MAX_TEXT ? { kind: "open", actionId, url } : undefined;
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

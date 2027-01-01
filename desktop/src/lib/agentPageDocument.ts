/*
 * PRD #3038 — the document a page with scripts is opened with: the agent's
 * HTML, with `deck.send` ahead of its scripts and the deck's bridge after
 * them. The same bridge as the script-free frame's (`fleetPage.ts`), so a
 * declared button, a link, a badge and a merge work the same in both.
 *
 * None of this is a protection: a page's scripts can work around it and send
 * the app messages of their own, which the app checks (`agentPage.ts`).
 */

import { AGENT_PAGE_HALF_DECISION, pageElements } from "./agentPage";
import { FLEET_HALF_CHARACTER, FLEET_LIMITS, FLEET_TOO_LONG } from "./fleetLimits";
import { FLEET_PAGE_ACTION, FLEET_PAGE_MARKS, FLEET_PAGE_MARKS_CSS, FLEET_PAGE_MAX_DECISION, FLEET_PAGE_MAX_TEXT, FLEET_PAGE_READY, FLEET_PAGE_UPDATE, fleetPageBridge, fleetPageTitle, type FleetPageTheme } from "./fleetPage";

/** The event a page's document gets once the agent's next version, or the app's new theme, is in it. */
export const AGENT_PAGE_UPDATED = "deck-update";

/**
 * On each element of the agent's HTML. A page's scripts add elements of their
 * own (a chart, a tooltip), and a merge must neither take one for the agent's
 * nor remove it.
 */
const OWN = "data-deck-own";

/**
 * Declares `endOf(text, most)`: where the first `most` characters of a text
 * end, or -1 when it has no more. In code points, as the app and the daemon
 * count, and by index, as the page may have replaced a string's own methods.
 */
const END_OF = `function endOf(text, most) {
    if (text.length <= most) return -1;
    var at = 0;
    for (var points = 0; at < text.length; points++) {
      if (points === most) return at;
      at += text[at] >= "\\uD800" && text[at] <= "\\uDBFF" && text[at + 1] >= "\\uDC00" && text[at + 1] <= "\\uDFFF" ? 2 : 1;
    }
    return -1;
  }`;

/** Declares `halved(text)`: whether a text has half of a surrogate pair without the other. By index, as {@link END_OF}. */
const HALVED = `function halved(text) {
    for (var at = 0; at < text.length; at++) {
      if (text[at] < "\\uD800" || text[at] > "\\uDFFF") continue;
      if (text[at] > "\\uDBFF" || at + 1 === text.length || text[at + 1] < "\\uDC00" || text[at + 1] > "\\uDFFF") return true;
      at++;
    }
    return false;
  }`;

/**
 * `deck.send(text, { decision })`. First in the document, so what it uses is
 * the engine's own whatever the page replaces later, and `deck` cannot be
 * replaced. The answer is always one of three, so a form has one place to
 * react: it never rejects, whatever it is given.
 */
export const AGENT_PAGE_SEND = `(function () {
  "use strict";
  var ipc = window.ipc, Later = Promise, read = JSON.parse, write = JSON.stringify;
  var count = 0, waiting = null;
  function refused(reason) { return { status: "refused", reason: reason }; }
  ipc.listen(function (text) {
    var said = read(text);
    if (said.type !== "answer" || waiting === null || said.id !== waiting.id) return;
    var answer = waiting.answer;
    waiting = null;
    answer(said.status === "refused" ? refused(said.reason) : { status: said.status });
  });
  ${END_OF}
  ${HALVED}
  function send(text, options) {
    return new Later(function (answer) {
      var decision;
      try {
        decision = options === undefined || options === null ? undefined : options.decision;
      } catch (error) {
        return answer(refused("The options of this call could not be read."));
      }
      if (typeof text !== "string") return answer(refused("The text to send must be a string."));
      if (endOf(text, ${FLEET_LIMITS.sentText}) !== -1) return answer(refused(${JSON.stringify(FLEET_TOO_LONG)}));
      if (decision !== undefined && (typeof decision !== "string" || decision === "" || endOf(decision, ${FLEET_PAGE_MAX_DECISION}) !== -1)) return answer(refused("A decision must be a string of 1 to ${FLEET_PAGE_MAX_DECISION} characters."));
      if (halved(text)) return answer(refused(${JSON.stringify(FLEET_HALF_CHARACTER)}));
      if (decision !== undefined && halved(decision)) return answer(refused(${JSON.stringify(AGENT_PAGE_HALF_DECISION)}));
      if (waiting !== null) return answer(refused("The user has not answered the page's last question yet."));
      waiting = { id: ++count, answer: answer };
      try {
        /* Without a prototype, whose \`toJSON\` would be the page's. */
        ipc.postMessage(write({ __proto__: null, type: "send", id: count, text: text, decision: decision }));
      } catch (error) {
        waiting = null;
        answer(refused("This page could not reach the deck."));
      }
    });
  }
  Object.defineProperty(window, "deck", { value: Object.freeze({ send: send }), enumerable: true });
})();`;

/** The bridge, for a document that is a view's own and has the page's scripts in it. */
export const AGENT_PAGE_BRIDGE = fleetPageBridge({
  /* What a press, a link and readiness come to. A text longer than may be sent goes as its beginning, marked as cut, so the app can say why: whole, it could be longer than a message may be, which ends the page. Where the pointer is and how tall the page is are the frame's business, and would count against the messages a page may send. */
  post: `${END_OF}
  function post(message) {
    var said = null;
    if (message.type === "${FLEET_PAGE_READY}") said = { type: "ready" };
    else if (message.type === "${FLEET_PAGE_ACTION}" && message.kind === "open") said = { type: "open", address: message.url.slice(0, ${FLEET_PAGE_MAX_TEXT} + 1) };
    else if (message.type === "${FLEET_PAGE_ACTION}" && message.early !== true) {
      var end = endOf(message.text, ${FLEET_LIMITS.sentText});
      said = end === -1
        ? { type: "send", text: message.text, decision: message.decision || undefined, key: message.key || undefined }
        : { type: "send", text: message.text.slice(0, end), decision: message.decision || undefined, cut: true };
    }
    if (said !== null) window.ipc.postMessage(JSON.stringify(said));
  }
  var old = null;`,
  /* A link is the page's own until its scripts had the click: one that stopped it wanted something else. A link to a part of the page, or to a script, does what it does in a browser. */
  link: `    if (!declared(el) && opening(el) === null) {
      var address = web(hrefOf(el));
      if (address !== null) setTimeout(function () { if (!event.defaultPrevented) post({ type: "${FLEET_PAGE_ACTION}", kind: "open", url: address }); });
      return;
    }
`,
  hear: `window.ipc.listen(function (text) {
    var data = JSON.parse(text);
    if (data.type === "page") { sent = data.before; data = { type: "${FLEET_PAGE_UPDATE}", html: data.html }; }
    else if (data.type === "marks") data.type = "${FLEET_PAGE_MARKS}";
    else return;
    data.componentId = component;`,
  deck: `function deck(node) { return node.nodeType === 1 && (node.hasAttribute("data-deck") || !node.hasAttribute("${OWN}")); }`,
  /* What the scripts made of the document by now is not what the agent sent: the app says that with each version. */
  sent: '""',
  before: "sent",
  merged: "sent = html; old = before;",
  /* A script may have set some of its own, on elements that every page has and none names. */
  attribute: `    var was = live === root ? old.documentElement : old.body;
    var names = new Set(was.getAttributeNames().concat(next.getAttributeNames()));
    names.forEach(function (name) {
      var from = was.getAttribute(name), to = next.getAttribute(name);
      if (from === to) return;
      if (name === "class") {
        was.classList.forEach(function (one) { live.classList.remove(one); });
        next.classList.forEach(function (one) { live.classList.add(one); });
      } else if (to === null) live.removeAttribute(name);
      else live.setAttribute(name, to);
    });
    return;
`,
  style: `el.hasAttribute("${OWN}")`,
  done: `    document.dispatchEvent(new CustomEvent("${AGENT_PAGE_UPDATED}"));
`,
});

/**
 * `html` as a view is opened with it. Parsed and written out rather than put
 * together as text: the deck's parts must be where they belong in a page whose
 * markup is wrong, too.
 *
 * `version`: for a merge into an open view, so without the deck's own scripts,
 * which are in it.
 */
export function agentPageDocument(html: string, theme: FleetPageTheme, version = false): string {
  const page = new DOMParser().parseFromString(html, "text/html");
  const set = (el: Element, name: string, value: string) => Element.prototype.setAttribute.call(el, name, value);
  /* Not `page.head` and its like: an <img name="head"> answers for that. */
  const root = pageElements(page, "html")[0];
  const [head, body] = [pageElements(page, "html > head")[0], pageElements(page, "html > body, html > frameset")[0]];
  /* The view runs scripts, so it shows no <noscript>. A <link> can do nothing there but connect, which it is kept from. */
  for (const unused of pageElements(page, "noscript, link")) Element.prototype.remove.call(unused);
  for (const el of pageElements(page, "*")) {
    /* The deck's own words to its bridge, never the page's. */
    for (const word of ["data-deck", "data-deck-fresh", "data-fleet-brought", "data-fleet-component"]) Element.prototype.removeAttribute.call(el, word);
    if (el !== root && el !== head && el !== body) set(el, OWN, "");
    const title = fleetPageTitle(el);
    if (title !== undefined) set(el, "title", title);
  }
  root.classList.remove("deck-light", "deck-dark");
  root.classList.add(theme.dark ? "deck-dark" : "deck-light");
  const part = (name: "style" | "script", deck: string, text: string) => {
    const el = Document.prototype.createElement.call(page, name);
    el.setAttribute("data-deck", deck);
    el.textContent = text;
    return el;
  };
  head.prepend(part("style", "theme", `:root { color-scheme: ${theme.dark ? "dark" : "light"}; ${theme.vars.map(([name, value]) => `${name}: ${value};`).join(" ")} }`));
  head.append(part("style", "marks", FLEET_PAGE_MARKS_CSS));
  if (!version) {
    head.prepend(part("script", "send", AGENT_PAGE_SEND));
    body.append(part("script", "bridge", AGENT_PAGE_BRIDGE));
  }
  return `<!doctype html>\n${root.outerHTML}`;
}

/**
 * What of a page cannot be merged into it: its scripts. A script in a merged
 * page does not run, and one that is gone has run already, so a version with
 * other scripts is opened anew.
 */
export function agentPageScripts(html: string): string {
  const page = new DOMParser().parseFromString(html, "text/html");
  return JSON.stringify(pageElements(page, "script").map((script) => script.outerHTML));
}

/*
 * PRD #2737 — the page a dispatcher designs in HTML without scripts (catalog
 * version 3's `HtmlPage`), as the Brief tab draws it: a sandboxed frame whose
 * document is the dispatcher's HTML with what the deck adds. A page with
 * scripts (`ScriptPage`, PRD #3038) is not drawn here but in a native view
 * (`lib/agentPage.ts`).
 *
 * - The page's own content security policy ({@link FLEET_PAGE_POLICY}), the
 *   first element of its head: the bridge runs by its hash and no script of
 *   the agent's does, and nothing loads from the network or the app.
 * - The theme: `class="deck-light"` or `class="deck-dark"` on `<html>` and the
 *   `--deck-*` CSS variables, read from the app's own tokens, so the page can
 *   follow the app's light and dark themes (`dot-agent-deck fleet catalog
 *   --catalog-version 3` lists them for the agent).
 * - The exact text each button sends as its hover title: a prompt button's
 *   `data-fleet-prompt`, what a `data-fleet-open` opens, an ordinary web
 *   link's address (an `<a>`, an image map's `<area>` or an SVG link).
 * - The bridge ({@link FLEET_PAGE_BRIDGE}): a click on a declared button, a
 *   badge the deck filled in (issue #3152: it opens its target as
 *   `data-fleet-open` does) or a link posts `{type: FLEET_PAGE_ACTION, componentId, actionId, kind,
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
const FLEET_PAGE_COMPONENT = "HtmlPage";
/** PRD #3038 — the component of a page that may run scripts of its own (`SCRIPT_PAGE` in `src/fleet_view.rs`). */
const FLEET_SCRIPT_PAGE_COMPONENT = "ScriptPage";

/** Whether a component of a view is a page an agent designed in HTML, with scripts or without. */
export function isFleetPage(node: { component?: unknown } | undefined): boolean {
  return node?.component === FLEET_PAGE_COMPONENT || node?.component === FLEET_SCRIPT_PAGE_COMPONENT;
}

/** Whether a component is a page whose scripts may run. */
export function isFleetScriptPage(node: { component?: unknown }): boolean {
  return node.component === FLEET_SCRIPT_PAGE_COMPONENT;
}
/** The message type a click on a page's button posts. */
export const FLEET_PAGE_ACTION = "dot-agent-deck:fleet-action";
/** The message type a page posts when the pointer or focus reaches or leaves one of its buttons. */
export const FLEET_PAGE_HOVER = "dot-agent-deck:fleet-hover";
/** The message type the frame posts to its page: whether the preview of the focused button has more text than it shows. */
export const FLEET_PAGE_PREVIEW = "dot-agent-deck:fleet-preview";
/** The message type a page posts when Page Down or Page Up on its focused button should scroll that button's preview. */
export const FLEET_PAGE_PREVIEW_SCROLL = "dot-agent-deck:fleet-preview-scroll";
/** The message type the frame posts to its page with the dispatcher's next page, which the bridge merges in by section id (PRD #2737). */
export const FLEET_PAGE_UPDATE = "dot-agent-deck:fleet-page";
/** The message type the frame posts to its page with the deck's marks on it: each pressed button's stage, the decisions held, and the deck's badges (PRD #2737). */
export const FLEET_PAGE_MARKS = "dot-agent-deck:fleet-marks";
/** The message type a page posts once its bridge runs: it is ready for its marks, and for a newer page. */
export const FLEET_PAGE_READY = "dot-agent-deck:fleet-ready";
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
export const FLEET_PAGE_BRIDGE = fleetPageBridge({
  post: 'function post(message) { parent.postMessage(message, "*"); }',
  link: "",
  hear: `window.addEventListener("message", function (event) {
    var data = event.data;
    if (event.source !== parent || !data || typeof data !== "object") return;`,
  deck: 'function deck(node) { return node.nodeType === 1 && node.hasAttribute("data-deck"); }',
  sent: 'document.body ? bare(document.body) : ""',
  before: '"<!doctype html><html><head></head><body>" + sent + "</body></html>"',
  merged: "sent = page.body.innerHTML;",
  attribute: "",
  style: '!el.hasAttribute("data-deck")',
  done: "",
});

/** Where the bridge of a page with scripts (`agentPageDocument.ts`) differs from the frame's: pieces of its text. */
export interface FleetPageBridgeParts {
  /** Declares `post(message)`, which tells the deck something. */
  post: string;
  /** Runs for a click in `el`, a declared button or a link, before the bridge takes the click. */
  link: string;
  /** Opens the function that gets what the deck says, up to where `data` is it. */
  hear: string;
  /** Declares `deck(node)`: whether a node is not the agent's HTML, so that a merge leaves it. */
  deck: string;
  /** What the document was made from. */
  sent: string;
  /** From `sent`, the markup a merge compares the next page with. */
  before: string;
  /** Runs once `page`, made from `html`, was merged in: it is `sent` from now on. */
  merged: string;
  /** Runs first when the attributes of `live`, the root or the body, are brought to those of `next`. */
  attribute: string;
  /** Whether `el`, a `<style>` in the head, is of the agent's HTML. */
  style: string;
  /** Runs last in a merge. */
  done: string;
}

/** The bridge's text, for the frame or for a view of a page with scripts. */
export function fleetPageBridge(parts: FleetPageBridgeParts): string {
  return `(function () {
  "use strict";
  var root = document.documentElement;
  var component = root.getAttribute("data-fleet-component") || "";
  ${parts.post}
  /* A hyperlink's address as written, always a string: an HTML or SVG <a>, or an image map's <area>, by href or SVG's xlink:href (the parser puts it in the XLink namespace). */
  function hrefOf(el) {
    var name = el.localName;
    if (name !== "a" && name !== "area") return null;
    var href = el.getAttribute("href");
    if (href === null) href = el.getAttributeNS("http://www.w3.org/1999/xlink", "href");
    return href === null ? null : String(href).trim();
  }
  function web(href) { return href !== null && /^https?:\\/\\//i.test(href) ? href : null; }
  /* Whether an element does something of its own when pressed: a declared button or a hyperlink. */
  function acts(el) { return declared(el) || hrefOf(el) !== null; }
  /* Whether a badge is part of something else the user presses, whose press it is then: a declared button or a link, a control or a label of the browser's, or what the page says is one. */
  function within(el) {
    for (var up = el.parentElement; up; up = up.parentElement) {
      if (acts(up) || native(up) || up.localName === "label" || /^(button|checkbox|link|menuitem|option|radio|switch|tab)$/.test(up.getAttribute("role") || "")) return true;
    }
    return false;
  }
  /* The target a press of an element opens: the one it declares, or the one its badge names once the deck filled that in, which it does only for a target it can open. */
  function opening(el) {
    if (el.hasAttribute("data-fleet-prompt")) return null;
    var open = el.getAttribute("data-fleet-open");
    if (open !== null) return open;
    return badges.has(el) && !acts(el) && !within(el) ? el.getAttribute("data-fleet-ref") : null;
  }
  /* The declared button, badge or hyperlink an event's target is in. */
  function find(target) {
    for (var el = target instanceof Element ? target : null; el; el = el.parentElement) {
      if (acts(el) || opening(el) !== null) return el;
    }
    return null;
  }
  function action(target) {
    var el = find(target);
    if (!el || declared(el) || opening(el) !== null) return el;
    return web(hrefOf(el)) === null ? null : el;
  }
  /*
   * Each pressed button's own key, so the frame marks the button pressed and no other: its id, whole, else exactly what it
   * sends and its place among the buttons with no id that send the same. Nothing is shortened, so two buttons with
   * different ids, or that send different texts, never share one. It is the same button in the same page drawn again, whatever the user clicked first, so a press the deck kept
   * finds its own button after the overview is left and opened again.
   */
  function declared(el) { return el.hasAttribute("data-fleet-prompt") || el.hasAttribute("data-fleet-open"); }
  function sends(el) { var prompt = el.getAttribute("data-fleet-prompt"); return prompt !== null ? "p" + prompt : "o" + (el.getAttribute("data-fleet-open") || ""); }
  /* Every declared button with no id, by its key, and each one's key; of this document, or of from. */
  function unnamed(from) {
    var byKey = new Map();
    var ofEl = new Map();
    var counts = new Map();
    each("[data-fleet-prompt], [data-fleet-open]", function (el) {
      if (el.id) return;
      var what = sends(el);
      var seen = counts.get(what) || 0;
      counts.set(what, seen + 1);
      var key = "~" + what + "." + seen;
      byKey.set(key, el);
      ofEl.set(el, key);
    }, from);
    return { byKey: byKey, ofEl: ofEl };
  }
  function keyOf(el, known) {
    if (el.id) return "#" + el.id;
    return (known || unnamed()).ofEl.get(el) || "";
  }
  function byKey(key, known) {
    var el = key.charAt(0) === "#" ? document.getElementById(key.slice(1)) : (known || unnamed()).byKey.get(key);
    return el && el.isConnected && declared(el) ? el : null;
  }
  /*
   * The prompt buttons a page change brought, changed or moved, by key, each with when it was first on the screen (at, by
   * this frame's clock; null until then), so a click the user aimed at what was there before does not send what took its
   * place: for FRESH milliseconds from then a press of one is posted as too early, and the frame sends nothing. A button
   * the change left as and where it was is not among them, and works at once. FRESH is about the time it takes to see that
   * something else is there and to stop a click already under way, and is over before a button just read is pressed.
   */
  var FRESH = 500;
  /* A press time that still says too early this long after the button was first on the screen is not believed, so an input clock that is wrong cannot hold a button for good. */
  var FRESH_AT_MOST = 10000;
  var fresh = new Map();
  var looks = 0;
  function prompts(from) {
    var found = new Map();
    var known = unnamed(from);
    each("[data-fleet-prompt]", function (el) {
      var key = keyOf(el, known);
      if (found.has(key)) found.get(key).push(el);
      else found.set(key, [el]);
    }, from);
    return found;
  }
  /* The buttons of page that before did not have just so. One that was already among them keeps its time. */
  function compare(before, page) {
    var was = prompts(before);
    var next = new Map();
    prompts(page).forEach(function (els, key) {
      var old = was.get(key) || [];
      var same = els.every(function (el) { return old.some(function (one) { return one.isEqualNode(el); }); });
      if (!same) next.set(key, { at: null, cut: false });
      else if (fresh.has(key)) next.set(key, fresh.get(key));
    });
    fresh = next;
  }
  /* Every button waits, as in a document loaded anew: what the page shows changed in a way the places cannot tell. */
  function holdAll() { prompts().forEach(function (els, key) { fresh.set(key, { at: null, cut: false }); }); }
  /* How far, in CSS pixels, an edge of a button may move and the button still be where it was: less than the gap between two buttons or a line of text, so a pointer on the one before is not on the next. */
  var STAYED = 4;
  /* Where each prompt button was when the page began to change, by key, until the user had time to read the page or clicked in it: from then on what moves a button is the user's doing, such as a <details> opened, or the window's. */
  var were = null;
  function drawn(el, rect) {
    if (typeof el.checkVisibility === "function") return el.checkVisibility({ visibilityProperty: true, checkVisibilityCSS: true, opacityProperty: true, checkOpacity: true });
    /* A WebKit before 17.4 has no checkVisibility: what it checks for here is a box, a visibility, and no opacity of 0 on the button or anything around it. */
    if (rect.width <= 0 && rect.height <= 0) return false;
    if (window.getComputedStyle(el).visibility !== "visible") return false;
    for (var up = el; up; up = up.parentElement) if (window.getComputedStyle(up).opacity === "0") return false;
    return true;
  }
  /* Where each prompt button is in what the frame shows, by key; null for one that is not drawn. Measured with no scrollbar: a page that has just grown has one until the frame is as tall. */
  function places() {
    var style = root.getAttribute("style");
    root.style.setProperty("overflow", "hidden", "important");
    var found = new Map();
    prompts().forEach(function (els, key) {
      found.set(key, els.map(function (el) {
        var rect = el.getBoundingClientRect();
        return drawn(el, rect) ? [rect.left, rect.top, rect.right, rect.bottom] : null;
      }));
    });
    if (style === null) root.removeAttribute("style");
    else root.setAttribute("style", style);
    return found;
  }
  function stayed(place, old) {
    if (!place || !old) return !place === !old;
    return place.every(function (edge, at) { return Math.abs(edge - old[at]) <= STAYED; });
  }
  /* Hold back each button the page change moved, or drew where it was not drawn before, as one it changed. Answers whether there are any. */
  function moved() {
    if (were === null) return false;
    var any = false;
    places().forEach(function (now, key) {
      var old = were.get(key);
      if (old && now.length === old.length && now.every(function (place, at) { return stayed(place, old[at]); })) return;
      were.set(key, now);
      /* One that was not in the page before is new already (compare). */
      if (!old) return;
      fresh.set(key, { at: null, cut: false });
      any = true;
    });
    return any;
  }
  /*
   * Note when the buttons not yet seen are on the screen: an animation callback runs before its frame is drawn, so by the
   * second one the first is. The time is read then, so a frame that draws late starts late. A button below what the frame
   * shows is noted too (cut): the frame grows to its page a little later, and that button starts again (resize). What the
   * page's layout, or the deck's badges and marks on it, still move until the user could read it starts again as well.
   */
  function look() {
    var turn = ++looks;
    var waiting = [];
    fresh.forEach(function (entry, key) { if (entry.at === null) waiting.push({ entry: entry, key: key }); });
    /* For whoever watches the page from outside: it has buttons that do not send yet. */
    if (waiting.length > 0) root.setAttribute("data-deck-fresh", "");
    requestAnimationFrame(function () {
      requestAnimationFrame(function () {
        var now = performance.now();
        var known = unnamed();
        waiting.forEach(function (one) {
          var el = byKey(one.key, known);
          one.entry.at = now;
          one.entry.cut = el !== null && el.getBoundingClientRect().top >= window.innerHeight;
        });
        if (turn !== looks) return;
        if (moved()) { look(); return; }
        setTimeout(function () {
          if (turn !== looks) return;
          were = null;
          root.removeAttribute("data-deck-fresh");
        }, FRESH);
      });
    });
  }
  window.addEventListener("resize", function () {
    var again = moved();
    fresh.forEach(function (entry) { if (entry.cut) { entry.at = null; entry.cut = false; again = true; } });
    if (again) look();
  });
  /* The press under way, from the key or the pointer going down: a click comes later, and not every browser dates one made with a key by the key. */
  var began = null;
  document.addEventListener("pointerdown", function (event) { began = { at: event.timeStamp, key: false, on: event.target }; }, true);
  document.addEventListener("keydown", function (event) { if (event.key === "Enter" || event.key === " ") began = { at: event.timeStamp, key: true, on: event.target }; }, true);
  /* When the press that made click began, or null for a click with no key or pointer press of its own, as some assistive tools make: an older press says nothing about it. A pointer's click counts its clicks (detail), and a key's does not and is on the element the key went to. */
  function begun(click) {
    if (began === null || (began.key ? click.detail !== 0 || click.target !== began.on : click.detail === 0)) return null;
    return began.at;
  }
  /* Whether a press that began at down, and whose click is event, came before the user could read el. By when the press was made, not when a busy frame gets to it. */
  function tooEarly(el, event, down) {
    var entry = fresh.get(keyOf(el));
    if (!entry) return false;
    if (entry.at === null) return true;
    var now = performance.now();
    if (now - entry.at >= FRESH_AT_MOST) return false;
    return Math.min(now, event.timeStamp, down === null ? now : down) - entry.at < FRESH;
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
    var down = begun(event);
    began = null;
    /* What moves from here on may be this click's doing. */
    were = null;
    var el = find(event.target);
    if (!el) return;
${parts.link}    event.preventDefault();
    var prompt = el.getAttribute("data-fleet-prompt");
    var open = opening(el);
    /* The frame decides what a press does: a held button, one whose press is unsettled, and one marked for review each send nothing on their own. */
    if (prompt !== null) {
      var press = { type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", key: keyOf(el), decision: el.getAttribute("data-fleet-decision") || "", review: el.hasAttribute("data-fleet-review"), kind: "prompt", text: prompt };
      if (tooEarly(el, event, down)) press.early = true;
      post(press);
      return;
    }
    if (open !== null) { post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", key: keyOf(el), kind: "open", url: open }); return; }
    var href = hrefOf(el) || "";
    if (href.charAt(0) === "#") { jump(href.slice(1)); return; }
    /* Every other address goes to the frame as written: it opens an http or https one, and says why it opened nothing otherwise. */
    post({ type: "dot-agent-deck:fleet-action", componentId: component, actionId: el.id || "", kind: "open", url: href });
  }, true);
  /* Enter on an element the bridge made reachable presses it, as a browser does for a link. */
  document.addEventListener("keydown", function (event) {
    var el = event.target;
    if (event.key !== "Enter" || event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !(el instanceof Element) || native(el) || opening(el) === null) return;
    event.preventDefault();
    el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
  }, true);
  document.addEventListener("submit", function (event) { event.preventDefault(); }, true);
  var hovered = null;
  /* Each preview shown is named afresh, so the frame's word about one is never taken for another's. */
  var previews = 0;
  var preview = 0;
  function show(el) {
    if (el === hovered) return;
    hovered = el;
    /* What the frame said about the last preview is not about this one. */
    previewScrolls = false;
    if (!el) { preview = 0; post({ type: "dot-agent-deck:fleet-hover", componentId: component, kind: "none" }); return; }
    preview = ++previews;
    var prompt = el.getAttribute("data-fleet-prompt");
    /* Where the button is in the frame, so the frame draws its preview beside it and never over it. */
    var rect = el.getBoundingClientRect();
    /* Its key too, as a press posts it, so the frame's preview says where that button's press is, with or without an id. */
    var key = declared(el) ? keyOf(el) : "";
    if (prompt !== null) post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", key: key, kind: "prompt", text: prompt, top: rect.top, bottom: rect.bottom, preview: preview });
    else post({ type: "dot-agent-deck:fleet-hover", componentId: component, actionId: el.id || "", key: key, kind: "open", url: opening(el) !== null ? opening(el) : web(hrefOf(el)), top: rect.top, bottom: rect.bottom, preview: preview });
  }
  /* The frame says whether the preview of the focused button has more text than it shows; while it does, Page Down and Page Up on that button scroll the preview instead of the view, so the whole text is read before a press. */
  var previewScrolls = false;
  /* What the frame last said to draw over the page: each pressed button's stage, the decisions held, and the deck's badges. */
  var marks = { stages: [], holds: [], refs: {} };
  ${parts.hear}
    if (data.type === "dot-agent-deck:fleet-preview") {
      /* A word about a preview no longer shown is not about this one. */
      if (data.preview === undefined || data.preview === preview) previewScrolls = data.scrollable === true;
      return;
    }
    if (data.componentId !== component) return;
    if (data.type === "dot-agent-deck:fleet-page" && typeof data.html === "string") merge(data.html);
    else if (data.type === "dot-agent-deck:fleet-marks") {
      marks = { stages: Array.isArray(data.stages) ? data.stages : [], holds: Array.isArray(data.holds) ? data.holds : [], refs: data.refs && typeof data.refs === "object" ? data.refs : {} };
      mark();
      if (moved()) look();
    }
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
  /* The deck's own marks on the page: the stage of each pressed button, drawn on that button as an icon and a colour (with words where the user must act, and why in its description), the buttons of a decision held, and each badge filled with the deck's checked fact. */
  var badges = new Map();
  /* Whether the browser itself gives an element the keyboard, and a click for Enter. */
  function native(el) { return /^(a|area|button|input|select|summary|textarea)$/.test(el.localName) && !(/^(a|area)$/.test(el.localName) && hrefOf(el) === null); }
  /* Each element the bridge made reachable with the keyboard, with its own tabindex and role, given back when it opens nothing any more, unless the page has set another since. */
  var reached = new Map();
  function give(el, name, value) { if (value === null) el.removeAttribute(name); else if (el.getAttribute(name) !== value) el.setAttribute(name, value); }
  /* Whatever opens something takes the keyboard's focus, and says to a screen reader that it is a link; a part of a table or a list stays one. An element that keeps opening keeps what it was given, so it keeps the focus, and gets it again when a new page took it off. */
  function reach() {
    reached.forEach(function (was, el) {
      if (el.isConnected && opening(el) !== null) return;
      if (el.getAttribute("tabindex") === "0") give(el, "tabindex", was.tabindex);
      if (el.getAttribute("role") === "link") give(el, "role", was.role);
      reached.delete(el);
    });
    each("[data-fleet-open], [data-fleet-ref]", function (el) {
      var opens = opening(el) !== null;
      if (el.hasAttribute("data-fleet-ref")) give(el, "data-deck-opens", opens && badges.has(el) ? "" : null);
      if (!opens || native(el)) return;
      if (!reached.has(el)) reached.set(el, { tabindex: el.getAttribute("tabindex"), role: el.getAttribute("role") });
      if (el.tabIndex < 0) give(el, "tabindex", "0");
      if (!el.hasAttribute("role") && !/^(td|th|tr|li|dt|dd)$/.test(el.localName)) give(el, "role", "link");
    });
  }
  /* A page's own script may draw what opens something, or change what does, between two words from the deck. What reach() sets is not among what is watched. */
  new MutationObserver(reach).observe(root, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-fleet-open", "data-fleet-prompt", "data-fleet-ref", "href"] });
  /*
   * What keeps a stage label or icon shown and readable under the page's own rules, set on the element itself and
   * important: an inline important declaration wins over any rule of the page's, important or not, for the properties
   * listed here, though a transition under way still runs over it (the pressed button's own is turned off by PAINT).
   * What these lists leave out a page's rule can still change.
   */
  var LABEL_STYLE = [
    ["display", "inline-block"], ["visibility", "visible"], ["opacity", "1"], ["position", "static"], ["float", "none"],
    ["width", "auto"], ["height", "auto"], ["max-width", "none"], ["max-height", "none"], ["overflow", "visible"],
    ["clip-path", "none"], ["transform", "none"], ["text-indent", "0"], ["font-size", "max(0.8em, 11px)"],
    ["content-visibility", "visible"], ["filter", "none"]
  ];
  /* The icon's box, its drawing, the shape that moves and its strokes. The moving shape (the <g>) keeps only its display and visibility here: its transform and opacity are the marks' animations', so a page's important rule on those two can still freeze or hide it. */
  var ICON_STYLE = [
    ["display", "inline-block"], ["visibility", "visible"], ["opacity", "1"], ["position", "static"], ["float", "none"],
    ["width", "max(1.1em, 13px)"], ["height", "max(1.1em, 13px)"], ["max-width", "none"], ["max-height", "none"], ["min-width", "0"], ["min-height", "0"],
    ["overflow", "visible"], ["clip-path", "none"], ["transform", "none"], ["content-visibility", "visible"], ["filter", "none"],
    ["vertical-align", "-0.2em"], ["margin", "0 .4em 0 0"], ["padding", "0"], ["border", "0"], ["background", "none"]
  ];
  var DRAWING_STYLE = [["display", "block"], ["visibility", "visible"], ["opacity", "1"], ["width", "100%"], ["height", "100%"], ["overflow", "visible"], ["position", "static"], ["transform", "none"], ["filter", "none"], ["clip-path", "none"]];
  var SHAPE_STYLE = [["display", "inline"], ["visibility", "visible"]];
  var STROKE_STYLE = [
    ["display", "inline"], ["visibility", "visible"], ["opacity", "1"], ["fill", "none"], ["stroke", "currentColor"],
    ["stroke-width", "2.25"], ["stroke-opacity", "1"], ["stroke-linecap", "round"], ["stroke-linejoin", "round"], ["stroke-dasharray", "none"]
  ];
  /* Each stage's background colour, edge colour and edge style on the pressed button: set on the button itself, important, with PAINT's other properties, and the page's own given back when the mark goes. */
  var FILL = {
    sending: ["accent-soft", "accent", "solid"], working: ["accent-soft", "accent", "solid"], waiting: ["attention-soft", "attention", "dashed"],
    "needs-you": ["attention-soft", "attention", "solid"], "not-confirmed": ["attention-soft", "attention", "solid"], delivered: ["ok-soft", "ok", "solid"],
    "finished-no-update": ["sunken", "muted", "solid"], "not-sent": ["danger-soft", "danger", "solid"]
  };
  var LABEL_TONE = { "needs-you": "attention", "finished-no-update": "muted", "not-sent": "danger", "not-confirmed": "attention" };
  /*
   * Each stage's icon, by the name the page reads it as, and its tone: the shape says the stage without its colour.
   * Finished's name is written in two parts, so the frame's document never spells the word a meta reload is found by
   * (fleetPage.test.ts, 048).
   */
  var ICON = {
    sending: "spinner", waiting: "hourglass", "needs-you": "alert", working: "gear",
    "finished-no-update": "check-re" + "fresh", delivered: "check", "not-sent": "cross", "not-confirmed": "question"
  };
  var ICON_TONE = { sending: "accent", waiting: "attention", "needs-you": "attention", working: "accent", "finished-no-update": "muted", delivered: "ok", "not-sent": "danger", "not-confirmed": "attention" };
  /* Each stage's icon strokes on a 24-unit grid, drawn here: nothing is loaded. */
  var SHAPES = {
    sending: ["M21 12a9 9 0 1 1-6.22-8.56"],
    waiting: ["M5 22h14", "M5 2h14", "M17 22v-4.17a2 2 0 0 0-.59-1.42L12 12l-4.41 4.41A2 2 0 0 0 7 17.83V22", "M7 2v4.17a2 2 0 0 0 .59 1.42L12 12l4.41-4.41A2 2 0 0 0 17 6.17V2"],
    "needs-you": ["M21.73 18l-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3", "M12 9v4", "M12 17h.01"],
    working: ["M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z", "M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0"],
    "finished-no-update": ["M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8", "M21 3v5h-5", "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16", "M8 16H3v5", "M9 12l2 2 4-4"],
    delivered: ["M20 6L9 17l-5-5"],
    "not-sent": ["M18 6L6 18", "M6 6l12 12"],
    "not-confirmed": ["M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0", "M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3", "M12 17h.01"]
  };
  var SVG = "http://www.w3.org/2000/svg";
  function important(el, rules) { rules.forEach(function (rule) { el.style.setProperty(rule[0], rule[1], "important"); }); }
  function icon(stage, name, tone) {
    var box = document.createElement("span");
    box.setAttribute("data-deck", "icon");
    box.setAttribute("data-deck-icon", name);
    box.setAttribute("aria-hidden", "true");
    important(box, ICON_STYLE);
    box.style.setProperty("color", "var(--deck-" + tone + ")", "important");
    var svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "2.25");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("focusable", "false");
    important(svg, DRAWING_STYLE);
    svg.style.setProperty("color", "var(--deck-" + tone + ")", "important");
    var shape = document.createElementNS(SVG, "g");
    important(shape, SHAPE_STYLE);
    (own(SHAPES, stage) || []).forEach(function (d) {
      var path = document.createElementNS(SVG, "path");
      path.setAttribute("d", d);
      important(path, STROKE_STYLE);
      /* Where the engine reads a path's shape as a style (Chromium), the page cannot empty it either; an engine that does not ignores this. */
      path.style.setProperty("d", "path('" + d + "')", "important");
      shape.appendChild(path);
    });
    svg.appendChild(shape);
    box.appendChild(svg);
    return box;
  }
  function each(selector, run, from) { var found = (from || document).querySelectorAll(selector); for (var at = 0; at < found.length; at++) run(found[at]); }
  function own(record, key) { return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined; }
  /* Each marked button's own aria-describedby, given back when its mark goes. */
  var described = new Map();
  /* Each marked button's own style attribute, as the page wrote it, given back whole when its mark goes (longhands included), unless its inline style changed since the deck painted it. */
  var painted = new Map();
  /* No transition, so a page's cannot hold its own colour on the button for its duration, and no background image over the colour. */
  var PAINT = ["background-color", "border-color", "border-style", "background-image", "transition"];
  function paint(el, fill) {
    var was = el.getAttribute("style");
    var set = ["var(--deck-" + fill[0] + ")", "var(--deck-" + fill[1] + ")", fill[2], "none", "none"];
    PAINT.forEach(function (name, at) { el.style.setProperty(name, set[at], "important"); });
    painted.set(el, { was: was, set: el.getAttribute("style") });
  }
  function unpaint() {
    painted.forEach(function (entry, el) {
      if (el.getAttribute("style") !== entry.set) return;
      if (entry.was === null) el.removeAttribute("style");
      else el.setAttribute("style", entry.was);
    });
    painted.clear();
  }
  /* A reason's id: random, so a page cannot name an element of its own with it ahead of the deck's. */
  function reasonId() {
    var bytes = new Uint32Array(2);
    crypto.getRandomValues(bytes);
    return "deck-stage-reason-" + bytes[0].toString(36) + bytes[1].toString(36);
  }
  function mark() {
    var known = unnamed();
    each("[data-deck=stage], [data-deck=icon], [data-deck=stage-reason]", function (drawn) { if (drawn.parentNode) drawn.parentNode.removeChild(drawn); });
    each("[data-fleet-stage]", function (el) { el.removeAttribute("data-fleet-stage"); });
    unpaint();
    described.forEach(function (was, el) { if (was === null) el.removeAttribute("aria-describedby"); else el.setAttribute("aria-describedby", was); });
    described.clear();
    marks.stages.forEach(function (stage) {
      if (!stage || typeof stage.key !== "string" || typeof stage.stage !== "string") return;
      var el = byKey(stage.key, known);
      if (!el) return;
      /* A mark kept across pages lands only on a button that still sends what was pressed: a page may give its id to another button. */
      var prompt = el.getAttribute("data-fleet-prompt");
      if (typeof stage.text === "string" && stage.text !== "" && prompt !== stage.text) return;
      el.setAttribute("data-fleet-stage", stage.stage);
      var fill = own(FILL, stage.stage);
      if (fill) paint(el, fill);
      var beside = el.localName === "area" || el.localName === "input" || el.localName === "img";
      var put = function (drawn, first) {
        if (beside) el.parentNode.insertBefore(drawn, first ? el : el.nextSibling);
        else if (first) el.insertBefore(drawn, el.firstChild);
        else el.appendChild(drawn);
      };
      var name = own(ICON, stage.stage);
      if (name) put(icon(stage.stage, name, own(ICON_TONE, stage.stage) || "muted"), true);
      var words = typeof stage.words === "string" ? stage.words : "";
      if (words !== "") {
        var label = document.createElement("span");
        label.setAttribute("data-deck", "stage");
        /* The button keeps its own name; its description, and the dock's status line, say why to a screen reader. */
        label.setAttribute("aria-hidden", "true");
        label.textContent = words;
        /* On the element itself and important, so the page's rules, in its head or its body, cannot override the properties LABEL_STYLE lists. Set through the style object, which the frame's policy allows. */
        important(label, LABEL_STYLE);
        var tone = own(LABEL_TONE, stage.stage) || "muted";
        label.style.setProperty("color", "var(--deck-" + tone + ")", "important");
        label.style.setProperty("background", tone === "muted" ? "var(--deck-sunken)" : "var(--deck-" + tone + "-soft)", "important");
        put(label, false);
      }
      /* Why, in full, as the button's description: hidden from sight, read by a screen reader beside the button's own name. */
      var reason = typeof stage.reason === "string" ? stage.reason : "";
      if (reason !== "") {
        var why = document.createElement("span");
        why.setAttribute("data-deck", "stage-reason");
        why.hidden = true;
        why.style.setProperty("display", "none", "important");
        why.textContent = reason;
        put(why, false);
        /* The first element with an id is the one a description names: the deck's must be it. */
        for (var tries = 0; tries < 8; tries++) {
          why.id = reasonId();
          if (document.getElementById(why.id) === why) break;
        }
        var was = el.getAttribute("aria-describedby");
        described.set(el, was);
        el.setAttribute("aria-describedby", was ? why.id + " " + was : why.id);
      }
    });
    each("[data-deck-held]", function (el) { el.removeAttribute("data-deck-held"); el.removeAttribute("aria-disabled"); });
    each("[data-fleet-decision]", function (el) {
      var decision = el.getAttribute("data-fleet-decision");
      var held = marks.holds.some(function (hold) { return hold && hold.decision === decision && hold.except !== keyOf(el, known); });
      if (held) { el.setAttribute("data-deck-held", ""); el.setAttribute("aria-disabled", "true"); }
    });
    each("[data-fleet-ref]", function (el) {
      /* Keyed as the deck keys its facts: the target without ASCII whitespace at either end. */
      var badge = own(marks.refs, (el.getAttribute("data-fleet-ref") || "").replace(/^[\\t\\n\\f\\r ]+|[\\t\\n\\f\\r ]+$/g, ""));
      var drawn = badges.get(el);
      if (badge && typeof badge.text === "string") {
        if (drawn === undefined) badges.set(el, { nodes: Array.prototype.slice.call(el.childNodes), title: el.getAttribute("title") });
        el.textContent = badge.text;
        el.setAttribute("data-deck-badge", typeof badge.tone === "string" ? badge.tone : "");
        if (typeof badge.title === "string") el.setAttribute("title", badge.title);
      } else if (drawn !== undefined) {
        el.textContent = "";
        drawn.nodes.forEach(function (node) { el.appendChild(node); });
        el.removeAttribute("data-deck-badge");
        give(el, "title", drawn.title);
        badges.delete(el);
      }
    });
    reach();
  }
  /* What the page held as the deck last drew it, without the deck's own elements: a new page is compared with this, never with what the user changed since (an opened <details>, a typed field). */
  function markup(node) { return node.nodeType === 1 ? node.outerHTML : node.nodeType + ":" + node.nodeValue; }
  ${parts.deck}
  function bare(body) {
    var copy = body.cloneNode(true);
    var drawn = copy.querySelectorAll("[data-deck]");
    for (var at = 0; at < drawn.length; at++) if (drawn[at].parentNode) drawn[at].parentNode.removeChild(drawn[at]);
    return copy.innerHTML;
  }
  var sent = ${parts.sent};
  /* Whether two elements have the same start tag: the same name and the same attributes. */
  function sameTag(a, b) {
    if (a.nodeName !== b.nodeName || a.namespaceURI !== b.namespaceURI || a.attributes.length !== b.attributes.length) return false;
    for (var at = 0; at < a.attributes.length; at++) {
      var attribute = a.attributes[at];
      if (b.getAttributeNS(attribute.namespaceURI, attribute.localName) !== attribute.value) return false;
    }
    return true;
  }
  function sections(parent) {
    var found = new Map();
    for (var child = parent.firstChild; child; child = child.nextSibling) if (child.nodeType === 1 && child.id && !found.has(child.id)) found.set(child.id, child);
    return found;
  }
  function rest(parent, skip) {
    var found = [];
    for (var child = parent.firstChild; child; child = child.nextSibling) if (!(child.nodeType === 1 && child.id) && !(skip && deck(child))) found.push(child);
    return found;
  }
  /*
   * Bring live to next, keeping each child that was (the page as last drawn) already had: an element by its id, anything
   * else by its place. An element whose start tag is the same and that holds elements with an id is kept and brought up to
   * date the same way one level down, so a wrapper such as <main> keeps the sections in it, and only what changed is drawn
   * anew. An element with an id is marked as changed for a moment when it is new, or when anything of its own changed.
   * Answers whether anything here other than an element with an id changed.
   */
  function reconcile(live, was, next, changed) {
    var liveIds = sections(live);
    var wasIds = sections(was);
    var liveRest = rest(live, true);
    var wasRest = rest(was, false);
    var wanted = [];
    var place = 0;
    var own = false;
    for (var node = next.firstChild; node; node = node.nextSibling) {
      var id = node.nodeType === 1 && node.id ? node.id : "";
      var before = id ? wasIds.get(id) : wasRest[place];
      var current = id ? liveIds.get(id) : liveRest[place];
      if (!id) place++;
      var kept = null;
      if (before && current && current.nodeName === node.nodeName) {
        if (before.isEqualNode(node)) kept = current;
        else if (node.nodeType === 1 && before.nodeType === 1 && sameTag(before, node) && (node.querySelector("[id]") || before.querySelector("[id]"))) {
          kept = current;
          if (reconcile(current, before, node, changed)) {
            if (id) changed.push(current);
            else own = true;
          }
        }
      }
      if (kept && id) liveIds.delete(id);
      if (!kept) {
        kept = document.importNode(node, true);
        if (id) changed.push(kept);
        else own = true;
      }
      wanted.push(kept);
    }
    var keep = new Set(wanted);
    for (var child = live.firstChild; child;) {
      var after = child.nextSibling;
      if (!keep.has(child) && !deck(child)) {
        live.removeChild(child);
        own = true;
      }
      child = after;
    }
    var cursor = live.firstChild;
    for (var at = 0; at < wanted.length; at++) {
      /* The deck's own nodes stay where they are, such as the icon drawn beside a pressed <input>: what follows them is not moved, which would take the focus with it. */
      while (cursor && deck(cursor) && !keep.has(cursor)) cursor = cursor.nextSibling;
      if (wanted[at] === cursor) cursor = cursor.nextSibling;
      else live.insertBefore(wanted[at], cursor);
    }
    return own;
  }
  /* The page's own attributes on <html> or <body> follow it, and so does the deck's theme class, which each page is sent with; the page's component on <html> and the bridge's own mark stay. */
  function attributes(live, next, deckOwned) {
${parts.attribute}    for (var at = live.attributes.length - 1; at >= 0; at--) {
      var name = live.attributes[at].name;
      if (!deckOwned(name) && !next.hasAttribute(name)) live.removeAttribute(name);
    }
    for (var index = 0; index < next.attributes.length; index++) {
      var attribute = next.attributes[index];
      if (!deckOwned(attribute.name) && live.getAttribute(attribute.name) !== attribute.value) live.setAttribute(attribute.name, attribute.value);
    }
  }
  function rootAttributes(next) {
    attributes(root, next, function (name) { return name === "data-fleet-component" || name === "data-deck-fresh"; });
  }
  var shown = [];
  /* The dispatcher's next page, merged into this document rather than loaded: what the user opened, typed, selected or focused in a part the page did not change stays as it is. */
  function merge(html) {
    var page = new DOMParser().parseFromString(html, "text/html");
    var before = new DOMParser().parseFromString(${parts.before}, "text/html");
    /* A page that follows before the last one was read is compared with where the buttons were before that one, so many small moves are not missed. */
    if (were === null) were = places();
    compare(before, page);
    var changed = [];
    reconcile(document.body, before.body, page.body, changed);
    /* A part marked inside a part that is marked is outlined once, by the outer one. */
    var marked = new Set(changed);
    changed = changed.filter(function (el) {
      for (var up = el.parentNode; up && up !== document.body; up = up.parentNode) if (marked.has(up)) return false;
      return true;
    });
    ${parts.merged}
    var dark = root.classList.contains("deck-dark");
    rootAttributes(page.documentElement);
    /* A new theme: the page's own rules for it moved or showed what they liked before this merge could see where anything was, so every button waits, as in a document loaded anew. The focus, what the user opened and what they typed stay. */
    if (root.classList.contains("deck-dark") !== dark) holdAll();
    if (document.body) attributes(document.body, page.body, function () { return false; });
    /* The page's own styles follow it, and the deck's colours, which a new theme changes; the deck's policy and base stay. */
    var head = document.head;
    if (head && page.head) {
      var colours = head.querySelector("style[data-deck=theme]");
      var wanted = page.head.querySelector("style[data-deck=theme]");
      if (colours && wanted && colours.textContent !== wanted.textContent) colours.textContent = wanted.textContent;
      var styles = function (from) { return Array.prototype.filter.call(from.children, function (el) { return el.localName === "style" && ${parts.style}; }); };
      var now = styles(head);
      var next = styles(page.head);
      if (now.map(markup).join("") !== next.map(markup).join("")) {
        now.forEach(function (el) { head.removeChild(el); });
        /* Before the deck's marks, which stay last. */
        var deckMarks = head.querySelector("style[data-deck=marks]");
        next.forEach(function (el) { head.insertBefore(document.importNode(el, true), deckMarks); });
      }
    }
    if (hovered && !hovered.isConnected) show(null);
    badges.forEach(function (nodes, el) { if (!el.isConnected) badges.delete(el); });
    mark();
    shown.forEach(function (el) { el.removeAttribute("data-fleet-changed"); });
    changed.forEach(function (el) { el.setAttribute("data-fleet-changed", ""); });
    shown = changed;
    setTimeout(function () { changed.forEach(function (el) { el.removeAttribute("data-fleet-changed"); }); }, 1600);
    moved();
    size();
    look();
${parts.done}  }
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
  /* The frame says when the user had Fleet open before this document: what any of its buttons took the place of is not known here, so they all wait. */
  if (root.hasAttribute("data-fleet-brought")) holdAll();
  root.removeAttribute("data-fleet-brought");
  /*
   * The page's own rules for the system's settings follow the frame as those change: its colour scheme (in WebKit before
   * the merge that brings the deck's new theme, and with the app's theme set to Light or Dark with no merge at all), and
   * its motion, contrast, forced colours, inverted colours and transparency, which no merge brings. Any of them may have
   * moved or shown any button, so every button waits from the change.
   */
  var SETTINGS = [
    "(prefers-color-scheme: dark)", "(prefers-reduced-motion: reduce)", "(prefers-contrast: more)", "(prefers-contrast: less)",
    "(prefers-contrast: custom)",
    "(forced-colors: active)", "(inverted-colors: inverted)", "(prefers-reduced-transparency: reduce)"
  ];
  var settingChanged = function () { holdAll(); look(); };
  if (typeof matchMedia === "function") SETTINGS.forEach(function (query) {
    var setting = matchMedia(query);
    if (setting.addEventListener) setting.addEventListener("change", settingChanged);
    else if (setting.addListener) setting.addListener(settingChanged);
  });
  look();
  /* The frame hears that the page is ready for its marks and for a newer page. */
  post({ type: "dot-agent-deck:fleet-ready", componentId: component });
})();`;
}

/**
 * The SHA-256 of {@link FLEET_PAGE_BRIDGE}, as a CSP source. The page's own
 * policy and the app's (`desktop/src-tauri/tauri.conf.json`) both name it;
 * `fleetPage.test.ts` fails, naming the right value, when either is stale.
 */
export const FLEET_PAGE_BRIDGE_HASH = "'sha256-o5FMFv1DwZfA7r7oYnaJvWCyvdNKeraxYF5e4kmAKvQ='";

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
 * A page's HTML, parsed so that its elements keep the methods and properties every element has. A `<form>` answers for
 * its own with any of its controls or images of that name or id (`<input name="getAttribute">`), and a document with any
 * form, image or frame of that name, so reading such a page threw, which took the whole window with it. Every method and
 * property of those two is safe here, in the app and in the bridge, because no element is left that a form or the
 * document would answer with: each control says it belongs to no form, which a page that can submit none does not miss,
 * and the rest lose their name, or an id that is also a method's or property's name.
 */
function parsePage(html: string): Document {
  const page = new DOMParser().parseFromString(html, "text/html");
  const all = (selector: string) => Array.from(Document.prototype.querySelectorAll.call(page, selector)) as Element[];
  for (const control of all("button, fieldset, input, object, output, select, textarea")) control.setAttribute("form", "");
  for (const named of all("embed, form, iframe, img, object")) Element.prototype.removeAttribute.call(named, "name");
  for (const pictured of all("img, object")) {
    if (pictured.id in HTMLFormElement.prototype || pictured.id in Document.prototype) pictured.removeAttribute("id");
  }
  return page;
}

/**
 * The dispatcher's HTML with what the deck adds, as a parsed document: the
 * page's content security policy, a reset that holds `html` and `body` at
 * their content's height (`style[data-deck="base"]`), the deck's theme and
 * its marks' look (`style[data-deck="marks"]`), and each button's exact text
 * as its hover title. Everything but the bridge.
 */
function fleetPageDocument(html: string, componentId: string, theme: FleetPageTheme): Document {
  let page = fleetPageOwn(parsePage(html), componentId, theme);
  /*
   * The frame parses the page again from what is written here, and markup can be written that a second parse reads
   * otherwise than the first (a <style> inside MathML after a closed form or a table): what this one reads as style text,
   * the next reads as elements, so a <script>, a refresh or a control named like a method that {@link fleetPageOwn} never saw
   * would be in the frame. So the page is read again until it is written the same way twice, both as it parses and after
   * the strips: the frame then builds the tree that was checked, since its parse differs from this one only for elements
   * the strips remove, a <noscript> (it runs script) and a <template> that declares a shadow root (it attaches one).
   * Every layer of such markup takes one read more, and a page still changing after the last read is not shown.
   */
  for (let reads = 1; ; reads += 1) {
    const written = fleetPageWritten(page);
    const again = fleetPageOwn(parsePage(written), componentId, theme);
    /* The second test is the first's premise checked directly: what the frame parses, before any strip, is written the same way. */
    if (fleetPageWritten(again) === written && fleetPageWritten(parsePage(written)) === written) break;
    if (reads === FLEET_PAGE_READS) {
      page = fleetPageOwn(parsePage(FLEET_PAGE_UNSETTLED), componentId, theme);
      break;
    }
    page = again;
  }
  const head = page.head ?? page.documentElement.insertBefore(page.createElement("head"), page.documentElement.firstChild);
  const style = page.createElement("style");
  style.setAttribute("data-deck", "theme");
  style.textContent = `:root { ${theme.vars.map(([name, value]) => `${name}: ${value};`).join(" ")} }`;
  head.insertBefore(style, head.firstChild);
  /* The deck's marks on the page: a pressed button's stage, a held decision's buttons, a badge, and a section a new page changed. Last in the head, after the page's own styles, so a rule of the page's as strong as a mark's does not win over it (PR #2918 review); the stage label is also styled on the element itself (the bridge's `mark`). */
  const marks = page.createElement("style");
  marks.setAttribute("data-deck", "marks");
  marks.textContent = FLEET_PAGE_MARKS_CSS;
  head.appendChild(marks);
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
  return page;
}

/** How often {@link fleetPageDocument} reads a page again before it gives up on it: the pages in the tests settle after one read more, and one whose own markup needs mending (a <table> inside a <p> with no doctype) after two. */
const FLEET_PAGE_READS = 4;

/** What the frame shows for a page that still read otherwise after {@link FLEET_PAGE_READS} reads. */
const FLEET_PAGE_UNSETTLED = "<p>Brief does not show this page: it reads as a different page each time it is read. Ask the agent to send it again in plain HTML.</p>";

/** A page as the frame is given it, and parses it again. */
function fleetPageWritten(page: Document): string {
  return `<!doctype html>\n${page.documentElement.outerHTML}`;
}

/** The page's own part of {@link fleetPageDocument}: the deck's words on its root and buttons, and without what the frame must not get. The same page comes out the same however often it goes through. */
function fleetPageOwn(page: Document, componentId: string, theme: FleetPageTheme): Document {
  const root = page.documentElement;
  /* The deck's own words to its bridge (`fleetPageSrcdoc`), never the page's. */
  root.removeAttribute("data-fleet-brought");
  root.removeAttribute("data-deck-fresh");
  /* What the bridge keeps as the deck's own on a merge; one of the page's would be added again with each page. */
  for (const own of Array.from(page.querySelectorAll("[data-deck]"))) own.removeAttribute("data-deck");
  root.classList.remove("deck-light", "deck-dark");
  root.classList.add(theme.dark ? "deck-dark" : "deck-light");
  root.setAttribute("data-fleet-component", componentId);
  root.style.setProperty("color-scheme", theme.dark ? "dark" : "light");
  for (const el of Array.from(page.querySelectorAll("[data-fleet-prompt], [data-fleet-open], a, area"))) {
    const title = fleetPageTitle(el);
    if (title !== undefined) el.setAttribute("title", title);
  }
  /*
   * A <noscript> is read here with scripting off, as markup, but the frame runs the bridge and reads it as text up to the
   * first "</noscript>", wherever that falls, even inside an attribute: the two would not be the same page, and what this
   * check removes below could come back in the frame. The frame runs script, so it never shows a <noscript> anyway.
   */
  for (const hidden of Array.from(page.querySelectorAll("noscript"))) hidden.remove();
  /*
   * Nor is a <template>: its content is a fragment of its own, which the strips here do not reach and which is written
   * out with the page, so a <noscript> or a refresh inside one would come back in the frame. A page drawn here has no
   * script to use one, and a declarative shadow root, the one a frame would draw, is out of reach of the deck's marks.
   */
  for (const unused of Array.from(page.querySelectorAll("template"))) unused.remove();
  /* Nor is a <script>. The policy lets none of the page's run, but for one that is the bridge's own text, whose hash it names: a second bridge, run before the deck's, would take what the deck tells its own. One hidden in markup a second parse reads otherwise is not in the frame either, because the page is read until it settles ({@link fleetPageDocument}). */
  for (const script of Array.from(page.querySelectorAll("script"))) script.remove();
  /* Nor is a <link>: a `preconnect` opens a connection and looks a name up whatever the policy says, and a name can carry data out. The policy lets no style sheet or icon load through one either, so a page loses nothing. */
  for (const link of Array.from(page.querySelectorAll("link"))) link.remove();
  /* A page that reloads itself somewhere else is not the page the dispatcher sent. */
  for (const refresh of Array.from(page.querySelectorAll("meta[http-equiv]"))) {
    if ((refresh.getAttribute("http-equiv") ?? "").trim().toLowerCase() === "refresh") refresh.remove();
  }
  return page;
}

/** The hover title the deck gives a declared button or a web link: exactly what it sends, or where it goes. */
export function fleetPageTitle(el: Element): string | undefined {
  /* Through the prototype: a page with scripts is titled as it is, with a control in it that may be named like a method. */
  const attribute = (name: string) => Element.prototype.getAttribute.call(el, name);
  const prompt = attribute("data-fleet-prompt");
  if (prompt !== null) return prompt;
  const open = attribute("data-fleet-open");
  if (open !== null) return fleetPageOpenTitle(open);
  if (el.localName !== "a" && el.localName !== "area") return undefined;
  /* An ordinary web link opens in the browser too (the bridge), so it says so the same way. */
  const href = (attribute("href") ?? el.getAttributeNS("http://www.w3.org/1999/xlink", "href") ?? "").trim();
  return /^https?:\/\//i.test(href) ? `Opens in your browser: ${href}` : undefined;
}

/** What an element that opens something says of it, as its hover title and in the preview: a web address, an issue and a pull request open in the browser, an agent's pane in the app. */
export function fleetPageOpenTitle(target: string): string {
  const deck = fleetPageTarget(target);
  if (deck === undefined) return `Opens in your browser: ${target}`;
  return deck.kind === "agent" ? `Opens the pane of agent ${deck.value}` : `Opens ${deck.kind === "pr" ? "pull request" : "issue"} #${deck.value} in your browser`;
}

/**
 * PRD #2737 — what the deck draws over a page: a pressed button's stage
 * (`data-fleet-stage`: the button's own colour here, its icon and any words
 * drawn by the bridge's `mark`), the other buttons of a decision while
 * one of its presses is unsettled or taken (`data-deck-held`), a badge the
 * deck filled (`data-deck-badge`), and for a moment a section a new page
 * changed (`data-fleet-changed`). The colours are the frame's `--deck-*`
 * variables only, which {@link fleetPageTheme} always sets on the page's
 * `<html>`, so they follow the app's light or dark theme (PRD #743). The
 * spinner, the hourglass and the gear move; where the system asks for reduced
 * motion they only pulse their opacity, slowly.
 */
export const FLEET_PAGE_MARKS_CSS = [
  /* Issue #3010 — the page's controls show the hand the app's own buttons do, and the ones that cannot be used say so, without the page asking for it. A page's class can still set another on an ordinary control. */
  "button, summary, select, input:is([type=button], [type=submit], [type=reset], [type=checkbox], [type=radio]), [data-fleet-prompt], [data-fleet-open], [data-deck-opens] { cursor: pointer; }",
  "button:disabled, select:disabled, input:disabled, [data-fleet-prompt]:disabled, [data-fleet-open]:disabled, [aria-disabled=true] { cursor: not-allowed; }",
  "[data-deck=stage] { display: inline-block !important; visibility: visible !important; opacity: 1 !important; margin-left: .5em; padding: 0 .4em; border-radius: .8em; font: 600 .8em/1.6 var(--deck-font, system-ui); background: var(--deck-sunken); color: var(--deck-muted); white-space: normal; }",
  /* The pressed button itself takes its stage's colour, so the state reads at a glance beside its icon. */
  "[data-fleet-stage] { border-width: max(1px, .1em) !important; color: var(--deck-text) !important; }",
  /* Its background and edge colours and edge style are set on the button itself by the bridge's `mark` (`FILL`, `PAINT`): waiting's edge is dashed, so it reads lighter than needs-you's solid edge and ring. Finished's ring sets it apart from a button never pressed. */
  "[data-fleet-stage=needs-you], [data-fleet-stage=not-confirmed] { box-shadow: 0 0 0 1px var(--deck-attention) !important; }",
  "[data-fleet-stage=finished-no-update] { box-shadow: 0 0 0 1px var(--deck-muted) !important; }",
  "[data-deck-icon] g { transform-box: fill-box; transform-origin: center; }",
  "[data-deck-icon=spinner] g { animation: deck-spin 1s linear infinite; }",
  "[data-deck-icon=gear] g { animation: deck-spin 4s linear infinite; }",
  "[data-deck-icon=hourglass] g { animation: deck-flip 2.4s ease-in-out infinite; }",
  "@keyframes deck-spin { from { transform: rotate(0deg); } to { transform: rotate(360deg); } }",
  "@keyframes deck-flip { 0%, 40% { transform: rotate(0deg); } 50%, 90% { transform: rotate(180deg); } 100% { transform: rotate(360deg); } }",
  "@keyframes deck-pulse { 0%, 100% { opacity: 1; } 50% { opacity: .45; } }",
  "@media (prefers-reduced-motion: reduce) { [data-deck-icon=spinner] g, [data-deck-icon=gear] g, [data-deck-icon=hourglass] g { animation: deck-pulse 2s ease-in-out infinite; } }",
  "[data-deck-held] { opacity: .55; cursor: not-allowed; }",
  "[data-deck-badge] { display: inline-block; padding: 0 .45em; border: 1px solid var(--deck-line); border-radius: 999px; font: 600 .85em/1.6 var(--deck-font, system-ui); background: var(--deck-sunken); color: var(--deck-text); }",
  "[data-deck-badge=ok] { border-color: var(--deck-ok); color: var(--deck-ok); }",
  "[data-deck-badge=attention] { border-color: var(--deck-attention); color: var(--deck-attention); }",
  "[data-deck-badge=danger] { border-color: var(--deck-danger); color: var(--deck-danger); }",
  "[data-deck-badge=info] { border-color: var(--deck-accent); color: var(--deck-accent); }",
  /* Issue #3152 — a badge that opens what it names looks like it: underlined as a link is, and lit under the pointer or the keyboard's focus as the app's own pull request badge is. */
  "[data-deck-badge][data-deck-opens] { text-decoration: underline; text-decoration-thickness: 1px; text-underline-offset: .2em; }",
  "[data-deck-badge][data-deck-opens]:hover, [data-deck-badge][data-deck-opens]:focus-visible { border-color: var(--deck-accent); background: var(--deck-accent-soft); }",
  "[data-deck-badge][data-deck-opens]:focus-visible { outline: 2px solid var(--deck-accent); outline-offset: 2px; }",
  "[data-fleet-changed] { outline: 2px solid var(--deck-accent); outline-offset: 2px; border-radius: var(--deck-radius, 4px); }",
].join("\n");

/**
 * The document a page's frame shows: the dispatcher's HTML with what the
 * deck adds ({@link fleetPageDocument}) and the bridge. `brought` when the
 * user already had Fleet open, so its buttons send nothing until they could
 * be read.
 */
export function fleetPageSrcdoc(html: string, componentId: string, theme: FleetPageTheme, brought = false): string {
  const page = fleetPageDocument(html, componentId, theme);
  if (brought) page.documentElement.setAttribute("data-fleet-brought", "");
  const script = page.createElement("script");
  script.setAttribute("data-deck", "bridge");
  script.textContent = FLEET_PAGE_BRIDGE;
  (page.body ?? page.documentElement).appendChild(script);
  return `<!doctype html>\n${page.documentElement.outerHTML}`;
}

/**
 * PRD #2737 — what the frame posts to its page for the dispatcher's next
 * page, or for the same one in the app's new theme: that page with everything the deck adds but the bridge, which merges
 * it into the document by section id rather than loading it, so what the user
 * opened, typed, selected or focused in a part that did not change stays.
 */
export function fleetPageUpdate(html: string, componentId: string, theme: FleetPageTheme): { type: typeof FLEET_PAGE_UPDATE; componentId: string; html: string } {
  return { type: FLEET_PAGE_UPDATE, componentId, html: `<!doctype html>\n${fleetPageDocument(html, componentId, theme).documentElement.outerHTML}` };
}

/** A deck target a page's `data-fleet-open` or `data-fleet-ref` names: `agent:<agent id>`, `pr:<number>` or `issue:<number>`. */
export interface FleetPageTarget {
  kind: "agent" | "pr" | "issue";
  value: string;
}

/** `target` as a deck target, when it is written as one (`agent:`, `pr:` or `issue:`), whether or not what it names is valid; `undefined` for anything else, such as a web address. */
export function fleetPageTarget(target: string): FleetPageTarget | undefined {
  const match = /^(agent|pr|issue):(.*)$/is.exec(fleetPageTargetKey(target));
  if (!match) return undefined;
  return { kind: match[1].toLowerCase() as FleetPageTarget["kind"], value: match[2] };
}

/**
 * PRD #2737 (PR #2918 review) — a target as the deck reads it from a page, and keys its fact by: the attribute's value
 * (character references already decoded by the page's parse) without ASCII whitespace at either end. Whitespace inside
 * it is kept, and refused where a target is opened.
 */
export function fleetPageTargetKey(target: string): string {
  return target.replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, "");
}

/** PRD #2737 (PR #2918 review) — a target key ({@link fleetPageTargetKey}) the deck checks: the whole key, its kind and `:` included, passes its `valid_id` rule, 1 to 64 letters, digits, "-", "_", "." and ":". */
export function fleetPageTargetKeyValid(key: string): boolean {
  return /^[A-Za-z0-9._:-]{1,64}$/.test(key);
}

/** A button of a page that sends a prompt: its key as the page's bridge gives it, exactly the text it sends, its decision, and whether it is marked for review. */
export interface FleetPageButton {
  key: string;
  text: string;
  decision?: string;
  review?: true;
}

/** How many pages' buttons {@link fleetPageButtons} keeps, most recently read first out last. */
const FLEET_PAGE_BUTTONS_KEPT = 16;
/* The buttons of the pages read most recently, by their HTML, so a page is parsed once while it is shown rather than on every render of every warning that asks (PR #2759 review). */
const PAGE_BUTTONS = new Map<string, readonly FleetPageButton[]>();

/**
 * The buttons of a page that send a prompt (`data-fleet-prompt`), in document
 * order, each with the key the page's bridge posts for it (`keyOf` in
 * {@link FLEET_PAGE_BRIDGE}: `#<id>`, else `~p<text>.<n>`, the n-th of the
 * declared buttons with no id that send exactly that);
 * none for a page over the size limit. By them the app tells whether a
 * pressed button is still in the page, and which one Press again presses.
 * Parsed once per page HTML while it is among the last
 * {@link FLEET_PAGE_BUTTONS_KEPT} pages asked about.
 */
export function fleetPageButtons(html: string): readonly FleetPageButton[] {
  if (fleetPageTooLarge(html) || typeof DOMParser !== "function") return [];
  const cached = PAGE_BUTTONS.get(html);
  if (cached !== undefined) {
    PAGE_BUTTONS.delete(html);
    PAGE_BUTTONS.set(html, cached);
    return cached;
  }
  /* Read as the frame reads it: the document the deck builds, written out and parsed again, which changes a carriage return and some misnested markup. So a button has the key and the text here that the frame posts for it. */
  const page = parsePage(`<!doctype html>\n${fleetPageDocument(html, "", { dark: false, vars: [] }).documentElement.outerHTML}`);
  const counts = new Map<string, number>();
  const buttons: FleetPageButton[] = [];
  for (const el of Array.from(page.querySelectorAll("[data-fleet-prompt], [data-fleet-open]"))) {
    const text = el.getAttribute("data-fleet-prompt");
    let key: string;
    if (el.id !== "") key = `#${el.id}`;
    else {
      const what = text !== null ? `p${text}` : `o${el.getAttribute("data-fleet-open") ?? ""}`;
      const seen = counts.get(what) ?? 0;
      counts.set(what, seen + 1);
      key = `~${what}.${seen}`;
    }
    if (text === null) continue;
    const decision = el.getAttribute("data-fleet-decision") ?? "";
    buttons.push({ key, text, ...(decision !== "" ? { decision } : {}), ...(el.hasAttribute("data-fleet-review") ? { review: true as const } : {}) });
  }
  const read = Object.freeze(buttons);
  PAGE_BUTTONS.set(html, read);
  if (PAGE_BUTTONS.size > FLEET_PAGE_BUTTONS_KEPT) PAGE_BUTTONS.delete(PAGE_BUTTONS.keys().next().value as string);
  return read;
}

/** The decision every button of a page that sends exactly `text` names; `undefined` when they do not all name the same one, or none sends it. */
export function fleetPageDecisionOf(html: string, text: string): string | undefined {
  const sending = fleetPageButtons(html).filter((button) => button.text === text);
  return sending.every((button) => button.decision === sending[0].decision) ? sending[0]?.decision : undefined;
}

/** A choice a page offers: exactly the text its button sends, and the decision that button names, when it names one. */
export type FleetPageChoice = Pick<FleetPageButton, "text" | "decision">;

/** Whether two buttons, of one page or of two, are the same choice: the same text, and the same decision or neither naming one. A "Yes" to one question is never the "Yes" to another; where neither names a decision, the text alone tells them apart. */
function sameChoice(one: FleetPageChoice, other: FleetPageChoice): boolean {
  return one.text === other.text && one.decision === other.decision;
}

/**
 * PRD #2737 — the button of `html`, the page shown, that is the same choice as one made earlier ({@link sameChoice}): on
 * the page before it, or before the confirm step opened. The one with the key `key` if several are. `undefined` when the
 * page no longer has that choice, so nothing may be sent for it.
 */
export function fleetPageChoiceButton(html: string, choice: FleetPageChoice, key?: string): FleetPageButton | undefined {
  const same = fleetPageButtons(html).filter((button) => sameChoice(button, choice));
  return same.find((button) => button.key === key) ?? same[0];
}

/**
 * PRD #2737 — the button of `html` that a press the page's frame posted was made on: its key, its text and its decision
 * are that button's; a press with no key is of any button that is its choice. Its review mark is read from the page,
 * never from the message. `undefined` when no button matches.
 */
export function fleetPagePressed(html: string | undefined, press: FleetPageChoice & { key?: string }): FleetPageButton | undefined {
  if (html === undefined) return undefined;
  const could = fleetPageButtons(html).filter((button) => sameChoice(button, press) && (press.key === undefined || button.key === press.key));
  return could.find(({ review }) => review === true) ?? could[0];
}

/** Whether a page has a button that sends exactly `text`. */
export function fleetPageSends(html: string, text: string): boolean {
  return fleetPageButtons(html).some((button) => button.text === text);
}

/** What a page's frame posted, once checked: a prompt to send, an address to open, its height, or where a link to a part of it scrolled. */
export type FleetPageMessage =
  /* `early`: pressed before the user could read the button, which a page change had just brought, changed or moved. */
  | ({ kind: "prompt"; actionId: string; text: string; early?: true } & FleetPagePress)
  | ({ kind: "open"; actionId: string; url: string } & Pick<FleetPagePress, "key">)
  /* A press whose prompt or address is longer than a message may carry: nothing of it is kept, and the frame says why nothing went out. */
  | { kind: "prompt-too-long"; actionId: string }
  | { kind: "open-too-long"; actionId: string }
  | { kind: "height"; height: number }
  | { kind: "scroll"; top: number }
  | { kind: "hover"; hovered: ({ kind: "prompt"; text: string } | { kind: "open"; url: string }) & { at?: FleetPageButtonAt; preview?: number; key?: string } | undefined }
  | { kind: "preview-scroll"; by: 1 | -1 }
  /* PRD #2737 — the page's bridge runs: it is ready for the deck's marks, and for a newer page. */
  | { kind: "ready" };

/**
 * PRD #2737 — what a page's bridge says about the button pressed: its key, by
 * which the frame marks that button and no other (its id, or one the bridge
 * gave it), the decision it belongs to (`data-fleet-decision`), and whether
 * it is marked for review (`data-fleet-review`). Each only when the page
 * posted it.
 */
export interface FleetPagePress {
  key?: string;
  decision?: string;
  review?: true;
}

/**
 * The longest name of a decision, in characters (Unicode code points): the daemon's `MAX_BUTTON_NAME_CHARS`, which refuses a
 * page with a longer one. The name is read from a page whole, however long: cut or dropped, two decisions would read as
 * one. A press of a button whose name is longer, which only a deck from before that limit lets through, is refused, so
 * none is kept.
 */
export const FLEET_PAGE_MAX_DECISION = 256;

/** The press details a page's action message carries, each only when well formed. A key is taken whole, however long: a press goes only when it is that of a button the page has (`fleetPagePressed`). */
function pressOf(record: Record<string, unknown>): FleetPagePress {
  return {
    ...(typeof record.key === "string" && record.key !== "" ? { key: record.key } : {}),
    ...(typeof record.decision === "string" && record.decision !== "" ? { decision: record.decision } : {}),
    ...(record.review === true ? { review: true as const } : {}),
  };
}

/** The preview a hover names, when it names one: a positive whole number, new for each preview the page shows. */
function previewOf(record: Record<string, unknown>): { preview?: number } {
  return typeof record.preview === "number" && Number.isSafeInteger(record.preview) && record.preview > 0 ? { preview: record.preview } : {};
}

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
    const key = pressOf(record).key;
    const keyed = key !== undefined ? { key } : {};
    if (record.kind === "prompt" && typeof record.text === "string" && record.text.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "prompt", text: record.text, ...buttonAt(record), ...previewOf(record), ...keyed } };
    if (record.kind === "open" && typeof record.url === "string" && record.url.length <= FLEET_PAGE_MAX_TEXT) return { kind: "hover", hovered: { kind: "open", url: record.url, ...buttonAt(record), ...previewOf(record), ...keyed } };
    return { kind: "hover", hovered: undefined };
  }
  if (record.type === FLEET_PAGE_PREVIEW_SCROLL) {
    return record.by === 1 || record.by === -1 ? { kind: "preview-scroll", by: record.by } : undefined;
  }
  if (record.type === FLEET_PAGE_READY) return { kind: "ready" };
  if (record.type !== FLEET_PAGE_ACTION) return undefined;
  if (record.kind === "prompt") {
    if (typeof record.text !== "string" || record.text.trim() === "") return undefined;
    /* Longer than any press may send (FLEET_LIMITS.sentText code points are at most twice as many UTF-16 units): refused with a reason, never dropped unexplained (PR #2759 review). */
    return record.text.length <= FLEET_PAGE_MAX_TEXT ? { kind: "prompt", actionId, text: record.text, ...pressOf(record), ...(record.early === true ? { early: true as const } : {}) } : { kind: "prompt-too-long", actionId };
  }
  if (record.kind === "open") {
    const url = typeof record.url === "string" ? record.url : typeof record.text === "string" ? record.text : undefined;
    if (url === undefined) return undefined;
    const key = pressOf(record).key;
    return url.length <= FLEET_PAGE_MAX_TEXT ? { kind: "open", actionId, url, ...(key !== undefined ? { key } : {}) } : { kind: "open-too-long", actionId };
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

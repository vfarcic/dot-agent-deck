import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";

import { FLEET_PAGE_ACTION, FLEET_PAGE_BRIDGE, FLEET_PAGE_MARKS, fleetPageTargetKeyValid, fleetPageTarget, fleetPageTargetKey, FLEET_PAGE_BRIDGE_HASH, FLEET_PAGE_HEIGHT, FLEET_PAGE_HOVER, FLEET_PAGE_MAX_HEIGHT, FLEET_PAGE_MIN_HEIGHT, FLEET_PAGE_PREVIEW, FLEET_PAGE_PREVIEW_SCROLL, FLEET_PAGE_SCROLL, fleetPageHeight, fleetPageMessage, fleetPageSrcdoc, fleetPageUpdate, fleetWebAddress, type FleetPageTheme } from "./fleetPage";

const THEME: FleetPageTheme = { dark: true, vars: [["--deck-text", "var(--x)"], ["--deck-font", "system-ui"]] };

function bridgePage(html: string) {
  const iframe = document.createElement("iframe");
  document.body.appendChild(iframe);
  const doc = iframe.contentDocument!;
  const win = iframe.contentWindow! as Window & typeof globalThis;
  doc.documentElement.setAttribute("data-fleet-component", "page");
  doc.body.innerHTML = html;
  const postMessage = vi.fn();
  const parent = { postMessage };
  new Function("document", "window", "parent", "Element", "getComputedStyle", "ResizeObserver", FLEET_PAGE_BRIDGE)(doc, win, parent, win.Element, win.getComputedStyle.bind(win), undefined);
  return { doc, win, parent, postMessage, remove: () => iframe.remove() };
}

describe("desktop/fleet-view — the page frame's document (PRD #2737)", () => {
  /// Scenario: activate an ordinary HTML anchor, an image-map area, or an SVG link using href or legacy xlink:href. The bridge prevents frame navigation and sends the web address as a string to the frame's opener, including its hover preview.
  it.each([
    ["HTML anchor", '<a id="link" href="https://example.com/notes">Notes</a>'],
    ["image-map area", '<map name="notes"><area id="link" href="https://example.com/notes" alt="Notes" shape="rect" coords="0,0,10,10"></map>'],
    ["SVG href", '<svg xmlns="http://www.w3.org/2000/svg"><a id="link" href="https://example.com/notes"><text>Notes</text></a></svg>'],
    ["SVG xlink:href", '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><a id="link" xlink:href="https://example.com/notes"><text>Notes</text></a></svg>'],
  ])("desktop/fleet-view/039: the bridge opens %s through the frame", (_kind, html) => {
    const page = bridgePage(html);
    try {
      const link = page.doc.querySelector("#link")!;
      const click = new page.win.MouseEvent("click", { bubbles: true, cancelable: true });
      link.dispatchEvent(click);
      expect(click.defaultPrevented, "a web link must never navigate the page frame").toBe(true);
      expect(page.postMessage).toHaveBeenCalledWith(expect.objectContaining({ type: FLEET_PAGE_ACTION, kind: "open", url: "https://example.com/notes" }), "*");
      link.dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true }));
      expect(page.postMessage).toHaveBeenLastCalledWith(expect.objectContaining({ type: FLEET_PAGE_HOVER, kind: "open", url: "https://example.com/notes" }), "*");
    } finally { page.remove(); }
  });

  /// Scenario: click a page link naming a mail address, a relative URL or javascript. Navigation is prevented and the rejected address reaches the frame so it can visibly explain the refusal instead of silently ignoring the click.
  it.each(["mailto:person@example.com", "/relative", "javascript:alert(1)"])("desktop/fleet-view/039: the bridge reports a refused link to the frame (%s)", (url) => {
    const page = bridgePage('<a id="link">Open</a>');
    try {
      const link = page.doc.querySelector("a")!;
      link.setAttribute("href", url);
      const click = new page.win.MouseEvent("click", { bubbles: true, cancelable: true });
      link.dispatchEvent(click);
      expect(click.defaultPrevented).toBe(true);
      expect(page.postMessage, "a rejected link must reach the frame's refusal handler").toHaveBeenCalledWith(expect.objectContaining({ type: FLEET_PAGE_ACTION, kind: "open", url }), "*");
    } finally { page.remove(); }
  });

  const BADGE = { text: "#41 · open", tone: "info", title: "Pull request #41" };
  /** The deck's marks with these badges, said to a page of {@link bridgePage} by its parent. */
  const fill = (page: ReturnType<typeof bridgePage>, refs: Record<string, typeof BADGE>) =>
    page.win.dispatchEvent(new page.win.MessageEvent("message", { data: { type: FLEET_PAGE_MARKS, componentId: "page", stages: [], holds: [], refs }, source: page.parent as unknown as Window }));
  const presses = (page: ReturnType<typeof bridgePage>) => page.postMessage.mock.calls.map(([message]) => message).filter((message) => message.type === FLEET_PAGE_ACTION);

  /// Scenario: the deck fills a badge, and the user presses it with the pointer, then with Enter. Each press opens the badge's target. A key held down, or Enter with Ctrl, opens nothing more. When the deck can no longer check the target, the badge is the page's own text again, out of the keyboard's reach, and a press of it opens nothing.
  it("desktop/fleet-view/066: a filled badge is pressed with the pointer and the keyboard", () => {
    const page = bridgePage('<p>PR <span id="badge" title="Mine" data-fleet-ref="pr:41">#41</span></p>');
    try {
      const badge = page.doc.getElementById("badge")!;
      const enter = (init: KeyboardEventInit = {}) => badge.dispatchEvent(new page.win.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init }));
      badge.click();
      expect(presses(page), "a badge the deck has not filled in opens nothing").toEqual([]);
      fill(page, { "pr:41": BADGE });
      expect(badge).toHaveAttribute("role", "link");
      expect(badge.tabIndex).toBe(0);
      badge.focus();
      fill(page, { "pr:41": { ...BADGE, text: "#41 · merged" } });
      expect(page.doc.activeElement, "a badge that changes keeps the focus").toBe(badge);
      badge.click();
      enter();
      enter({ repeat: true });
      enter({ ctrlKey: true });
      expect(presses(page)).toEqual([1, 2].map(() => expect.objectContaining({ kind: "open", url: "pr:41" })));
      fill(page, {});
      badge.click();
      expect(presses(page)).toHaveLength(2);
      expect(badge.outerHTML).toBe('<span id="badge" title="Mine" data-fleet-ref="pr:41">#41</span>');
    } finally { page.remove(); }
  });

  /// Scenario: a page puts a badge in a button that sends a prompt, in a deck link, in a web link, in an ordinary button, in the summary of a section, in the label of a checkbox, and in an element the page says is a button. Pressing a badge there does what the element around it does: the section opens and the box is ticked. The badge opens nothing and is no stop of its own for the keyboard.
  it("desktop/fleet-view/066: a badge inside something pressed leaves the press to it", () => {
    const badge = (id: string) => `<span id="${id}" data-fleet-ref="pr:41"></span>`;
    const page = bridgePage(`<button data-fleet-prompt="Merge #41">${badge("sends")}</button><div data-fleet-open="issue:7">${badge("opens")}</div><a href="https://example.com/">${badge("links")}</a><button>${badge("plain")}</button><details><summary>${badge("summary")}</summary>More</details><label><input type="checkbox">${badge("label")}</label><div role="button" tabindex="0">${badge("role")}</div>`);
    try {
      fill(page, { "pr:41": BADGE });
      for (const id of ["sends", "opens", "links", "plain", "summary", "label", "role"]) {
        const el = page.doc.getElementById(id)!;
        expect(el, id).toHaveTextContent("#41");
        expect(el.hasAttribute("tabindex"), id).toBe(false);
        expect(el.hasAttribute("data-deck-opens"), id).toBe(false);
        el.click();
      }
      expect(presses(page).map(({ kind, text, url }) => [kind, text ?? url])).toEqual([["prompt", "Merge #41"], ["open", "issue:7"], ["open", "https://example.com/"]]);
      expect(page.doc.querySelector("details")!.open).toBe(true);
      expect(page.doc.querySelector("input")!.checked).toBe(true);
    } finally { page.remove(); }
  });

  /// Scenario: a page puts `data-fleet-open` on a card and on a table row, neither of which the keyboard reaches by itself. Both take the focus and open their target on Enter; the row stays a row to a screen reader, and a button, which the browser presses for Enter, is left as the page wrote it.
  it("desktop/fleet-view/066: any element that opens something is reached with the keyboard", () => {
    const page = bridgePage('<div id="card" data-fleet-open="pr:41">Card</div><table><tbody><tr id="row" data-fleet-open="https://example.com/"><td>Row</td></tr></tbody></table><button id="button" data-fleet-open="issue:7">Issue</button>');
    try {
      fill(page, {});
      const [card, row, button] = ["card", "row", "button"].map((id) => page.doc.getElementById(id)!);
      for (const el of [card, row, button]) el.dispatchEvent(new page.win.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      expect(presses(page).map(({ url }) => url)).toEqual(["pr:41", "https://example.com/"]);
      expect([card.tabIndex, row.tabIndex]).toEqual([0, 0]);
      expect([card, row, button].map((el) => el.getAttribute("role"))).toEqual(["link", null, null]);
      expect(button.hasAttribute("tabindex")).toBe(false);
    } finally { page.remove(); }
  });

  /// Scenario: follow a link to a section in the page. The bridge prevents srcdoc's inherited-base navigation and scrolls the matching element inside the current page without opening a browser URL.
  it("desktop/fleet-view/044: a fragment scrolls inside the page without default navigation", () => {
    const page = bridgePage('<a href="#release%20notes">Notes</a><h2 id="release notes">Release notes</h2>');
    try {
      const target = page.doc.getElementById("release notes")!;
      const scroll = vi.fn();
      Object.defineProperty(target, "scrollIntoView", { value: scroll });
      const click = new page.win.MouseEvent("click", { bubbles: true, cancelable: true });
      page.doc.querySelector("a")!.dispatchEvent(click);
      expect(click.defaultPrevented, "fragment navigation must not resolve against the app's URL").toBe(true);
      expect(scroll).toHaveBeenCalledTimes(1);
      expect(page.postMessage.mock.calls.map(([message]) => message).filter((message) => message.type === FLEET_PAGE_ACTION)).toEqual([]);
    } finally { page.remove(); }
  });

  /// Scenario: follow a link to a section named by `<a name>` in a page that also has a `<meta>` and an `<input>` of that name. The bridge scrolls to the anchor alone, as a browser does, and never to the other elements of that name.
  it("desktop/fleet-view/044: a fragment's name matches only an <a name>", () => {
    const page = bridgePage('<meta name="notes"><input name="notes"><a href="#notes">Notes</a><a name="notes">Release notes</a>');
    try {
      const [meta, input, , anchor] = Array.from(page.doc.body.children);
      const scrolls = [meta, input, anchor].map((element) => {
        const scroll = vi.fn();
        Object.defineProperty(element, "scrollIntoView", { value: scroll });
        return scroll;
      });
      const click = new page.win.MouseEvent("click", { bubbles: true, cancelable: true });
      page.doc.querySelector('a[href="#notes"]')!.dispatchEvent(click);
      expect(click.defaultPrevented).toBe(true);
      expect(scrolls[0], "a <meta name> is no fragment target").not.toHaveBeenCalled();
      expect(scrolls[1], "an <input name> is no fragment target").not.toHaveBeenCalled();
      expect(scrolls[2]).toHaveBeenCalledTimes(1);
    } finally { page.remove(); }
  });

  /// Scenario: follow a link to `#` or `#top` in a page with no element of that id and only a `<meta name="top">`. The bridge scrolls the page to its top and tells the frame to scroll the view it is in to the page's top too, since the frame is as tall as its page; the meta is never scrolled to.
  it.each(["#", "#top"])("desktop/fleet-view/044: %s scrolls the page's top into view in the frame's container", (href) => {
    const page = bridgePage(`<meta name="top"><p style="height: 3000px">Long</p><a href="${href}">Back to top</a>`);
    try {
      const scrollTo = vi.fn();
      Object.defineProperty(page.win, "scrollTo", { value: scrollTo, configurable: true });
      const meta = vi.fn();
      Object.defineProperty(page.doc.querySelector("meta")!, "scrollIntoView", { value: meta });
      const click = new page.win.MouseEvent("click", { bubbles: true, cancelable: true });
      page.doc.querySelector("a")!.dispatchEvent(click);
      expect(click.defaultPrevented).toBe(true);
      expect(scrollTo).toHaveBeenCalledWith(0, 0);
      expect(page.postMessage, "the frame must scroll the view it is in to the page's top too").toHaveBeenCalledWith({ type: FLEET_PAGE_SCROLL, componentId: "page", top: 0 }, "*");
      expect(meta).not.toHaveBeenCalled();
      expect(page.postMessage.mock.calls.map(([message]) => message).filter((message) => message.type === FLEET_PAGE_ACTION)).toEqual([]);
    } finally { page.remove(); }
  });

  /// Scenario: a page's bridge says where a followed section link scrolled to. The frame takes only a finite position, kept within the tallest frame, so a page can never scroll the view it is in past itself.
  it("desktop/fleet-view/044: the frame reads a scroll position only within the page", () => {
    expect(fleetPageMessage({ type: FLEET_PAGE_SCROLL, componentId: "page", top: 640 })).toEqual({ kind: "scroll", top: 640 });
    expect(fleetPageMessage({ type: FLEET_PAGE_SCROLL, top: -50 })).toEqual({ kind: "scroll", top: 0 });
    expect(fleetPageMessage({ type: FLEET_PAGE_SCROLL, top: 1e9 })).toEqual({ kind: "scroll", top: FLEET_PAGE_MAX_HEIGHT });
    expect(fleetPageMessage({ type: FLEET_PAGE_SCROLL, top: Number.POSITIVE_INFINITY })).toBeUndefined();
    expect(fleetPageMessage({ type: FLEET_PAGE_SCROLL, top: "0" })).toBeUndefined();
  });

  /// Scenario: hover or focus a page button, then leave the document, tab outside it, or move focus to another window. The actual bridge posts kind none, and a clicked but unfocused iframe cannot revive an old preview on mouse leave.
  it.each(["mouseleave", "focusout", "blur", "clicked then exit"])("desktop/fleet-view/040: the bridge clears hover when leaving the page (%s)", (kind) => {
    const iframe = document.createElement("iframe");
    document.body.appendChild(iframe);
    const doc = iframe.contentDocument!;
    const win = iframe.contentWindow! as Window & typeof globalThis;
    doc.documentElement.setAttribute("data-fleet-component", "page");
    doc.body.innerHTML = '<button data-fleet-prompt="Hold this release">Hold</button>';
    const button = doc.querySelector("button")!;
    const postMessage = vi.fn();
    const focused = vi.spyOn(doc, "hasFocus").mockReturnValue(true);
    try {
      // Run the exported bridge unchanged, in this iframe's DOM, with only
      // its parent transport recorded. jsdom does not execute srcdoc itself.
      new Function("document", "window", "parent", "Element", "getComputedStyle", "ResizeObserver", FLEET_PAGE_BRIDGE)(doc, win, { postMessage }, win.Element, win.getComputedStyle.bind(win), undefined);
      button.dispatchEvent(new win.MouseEvent("mouseover", { bubbles: true }));
      expect(postMessage).toHaveBeenLastCalledWith(expect.objectContaining({ type: FLEET_PAGE_HOVER, kind: "prompt", text: "Hold this release" }), "*");
      if (kind !== "mouseleave") {
        button.focus();
        button.dispatchEvent(new win.FocusEvent("focusin", { bubbles: true }));
      }
      if (kind === "focusout") {
        button.dispatchEvent(new win.FocusEvent("focusout", { bubbles: true, relatedTarget: document.body }));
      } else if (kind === "blur") {
        focused.mockReturnValue(false);
        win.dispatchEvent(new win.Event("blur"));
      } else if (kind === "clicked then exit") {
        button.click();
        doc.body.dispatchEvent(new win.MouseEvent("mouseover", { bubbles: true }));
        expect(postMessage).toHaveBeenLastCalledWith(expect.objectContaining({ type: FLEET_PAGE_HOVER, kind: "none" }), "*");
        focused.mockReturnValue(false);
        win.dispatchEvent(new win.Event("blur"));
        doc.dispatchEvent(new win.MouseEvent("mouseleave"));
      } else {
        focused.mockReturnValue(false);
        doc.dispatchEvent(new win.MouseEvent("mouseleave"));
      }
      const previews = postMessage.mock.calls.map(([message]) => message).filter((message) => message.type === FLEET_PAGE_HOVER);
      expect(previews.at(-1), "leaving the page must clear rather than retain or revive the Sends to preview").toMatchObject({ kind: "none" });
    } finally {
      focused.mockRestore();
      iframe.remove();
    }
  });

  /// Scenario: build the document a page's frame shows from a dispatcher's HTML. The page's own CSS and markup stay, the deck adds its theme class and variables, each button's exact text becomes its hover title, and the bridge script is added once.
  it("desktop/fleet-view/039: the srcdoc keeps the page and adds theme, hover text and bridge", () => {
    const html = `<!doctype html><html class="mine"><head><style>h1 { color: rebeccapurple; }</style></head><body><h1>Train</h1><button id="go" data-fleet-prompt="Merge #41&#10;then watch CI">Go</button><a id="pr" href="https://example.com/pr" data-fleet-open="https://example.com/pr">PR</a></body></html>`;
    const doc = new DOMParser().parseFromString(fleetPageSrcdoc(html, "page", THEME), "text/html");
    expect(doc.documentElement.classList.contains("mine")).toBe(true);
    expect(doc.documentElement.classList.contains("deck-dark")).toBe(true);
    expect(doc.documentElement.getAttribute("data-fleet-component")).toBe("page");
    expect(doc.querySelector("style[data-deck=theme]")!.textContent).toContain("--deck-text: var(--x);");
    expect(doc.head.textContent).toContain("rebeccapurple");
    expect(doc.querySelector("#go")!.getAttribute("title")).toBe("Merge #41\nthen watch CI");
    expect(doc.querySelector("#pr")!.getAttribute("title")).toContain("https://example.com/pr");
    const scripts = doc.querySelectorAll("script[data-deck=bridge]");
    expect(scripts).toHaveLength(1);
    expect(scripts[0].textContent).toBe(FLEET_PAGE_BRIDGE);
    // A fragment with no html, head or body still gets all three.
    const bare = new DOMParser().parseFromString(fleetPageSrcdoc("<p>Hello</p>", "p", { dark: false, vars: [] }), "text/html");
    expect(bare.documentElement.classList.contains("deck-light")).toBe(true);
    expect(bare.body.textContent).toContain("Hello");
    expect(bare.querySelector("script[data-deck=bridge]")).not.toBeNull();
  });

  /// Scenario: read the app's content security policies, which a srcdoc frame inherits. Both name the SHA-256 of the bridge script, so the bridge runs and no other inline script does.
  it("desktop/fleet-view/039: the app's content security policy names the bridge's hash", () => {
    const hash = `'sha256-${createHash("sha256").update(FLEET_PAGE_BRIDGE, "utf8").digest("base64")}'`;
    const config = JSON.parse(readFileSync(resolve("src-tauri/tauri.conf.json"), "utf8")) as { app: { security: { csp: string; devCsp: string } } };
    for (const policy of [config.app.security.csp, config.app.security.devCsp]) {
      const scriptSrc = policy.split(";").map((part) => part.trim()).find((part) => part.startsWith("script-src"));
      expect(scriptSrc, `FLEET_PAGE_BRIDGE changed: put ${hash} in tauri.conf.json's script-src (csp and devCsp)`).toContain(hash);
      expect(scriptSrc).not.toContain("'unsafe-inline'");
    }
  });

  /// Scenario: build a page's document from HTML that carries its own scripts and base address. The page's own content security policy is the first element of its head, names the bridge's current hash and no other script source, and denies requests, frames, plugins, base addresses and form targets.
  it("desktop/fleet-view/039: the page's own policy comes first and names the bridge's hash", () => {
    const hash = `'sha256-${createHash("sha256").update(FLEET_PAGE_BRIDGE, "utf8").digest("base64")}'`;
    expect(FLEET_PAGE_BRIDGE_HASH, `FLEET_PAGE_BRIDGE changed: set FLEET_PAGE_BRIDGE_HASH to ${hash}`).toBe(hash);
    const doc = new DOMParser().parseFromString(fleetPageSrcdoc(`<html><head><base href="https://example.com/"><script>window.x = 1</script></head><body><p>Hi</p></body></html>`, "page", THEME), "text/html");
    const first = doc.head.firstElementChild!;
    expect(first.tagName).toBe("META");
    expect(first.getAttribute("http-equiv")).toBe("Content-Security-Policy");
    const directives = new Map(first.getAttribute("content")!.split(";").map((part) => part.trim().split(/\s+/)).map(([name, ...values]) => [name, values.join(" ")]));
    expect(directives.get("default-src")).toBe("'none'");
    expect(directives.get("script-src")).toBe(hash);
    for (const denied of ["connect-src", "frame-src", "child-src", "object-src", "base-uri", "form-action"]) expect(directives.get(denied), denied).toBe("'none'");
  });

  /// Scenario: feed the frame's message handler what a page might post. Only a declared prompt with text, an open with an address, a finite height, or the button now hovered is acted on; a prompt or address longer than the frame reads is refused, keeping none of its text.
  it("desktop/fleet-view/039: only well-formed page messages are acted on", () => {
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "prompt", actionId: "go", text: "Merge" })).toEqual({ kind: "prompt", actionId: "go", text: "Merge" });
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "prompt", text: "   " })).toBeUndefined();
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "open", url: "https://example.com" })).toEqual({ kind: "open", actionId: "", url: "https://example.com" });
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "run", text: "rm" })).toBeUndefined();
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "prompt", actionId: "huge", text: "a".repeat(9000) }), "an over-long prompt is refused, and none of it kept").toEqual({ kind: "prompt-too-long", actionId: "huge" });
    expect(fleetPageMessage({ type: FLEET_PAGE_ACTION, kind: "open", url: `https://example.com/${"b".repeat(9000)}` }), "an over-long address is refused, and none of it kept").toEqual({ kind: "open-too-long", actionId: "" });
    expect(fleetPageMessage({ type: "other", kind: "prompt", text: "x" })).toBeUndefined();
    expect(fleetPageMessage({ type: FLEET_PAGE_HEIGHT, height: 640 })).toEqual({ kind: "height", height: 640 });
    expect(fleetPageMessage({ type: FLEET_PAGE_HEIGHT, height: Number.NaN })).toBeUndefined();
    expect(fleetPageMessage("text")).toBeUndefined();
    expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "prompt", text: "Merge" })).toEqual({ kind: "hover", hovered: { kind: "prompt", text: "Merge" } });
    expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "open", url: "https://example.com" })).toEqual({ kind: "hover", hovered: { kind: "open", url: "https://example.com" } });
    expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "none" })).toEqual({ kind: "hover", hovered: undefined });
    expect(fleetPageHeight(10)).toBe(FLEET_PAGE_MIN_HEIGHT);
    expect(fleetPageHeight(1e9)).toBe(FLEET_PAGE_MAX_HEIGHT);
    expect(fleetPageHeight(640.2)).toBe(641);
  });

  /// Scenario: check what a page's link button may open. Only an absolute http or https address with a host and no credentials passes.
  it("desktop/fleet-view/039: a link opens only a web address", () => {
    expect(fleetWebAddress("https://example.com/notes")).toBe("https://example.com/notes");
    expect(fleetWebAddress(" http://example.com ")).toBe("http://example.com/");
    for (const refused of ["javascript:alert(1)", "file:///etc/passwd", "/relative", "https://u:p@example.com", "data:text/html,x", ""]) {
      expect(fleetWebAddress(refused), refused).toBeUndefined();
    }
  });
});

describe("desktop/fleet-view — a long prompt's preview is read with the keyboard (PR #2759 review)", () => {
  /** The real bridge in an iframe's DOM, whose parent is this window, so a message the app sends the page comes from its parent. */
  function keyedPage(html = '<button id="long" data-fleet-prompt="Line 1\nLine 2">Long</button><button id="other">Other</button>') {
    const iframe = document.createElement("iframe");
    document.body.appendChild(iframe);
    const doc = iframe.contentDocument!;
    const win = iframe.contentWindow! as Window & typeof globalThis;
    doc.documentElement.setAttribute("data-fleet-component", "page");
    doc.body.innerHTML = html;
    const posted = vi.spyOn(window, "postMessage").mockImplementation(() => undefined);
    new Function("document", "window", "parent", "Element", "getComputedStyle", "ResizeObserver", FLEET_PAGE_BRIDGE)(doc, win, window, win.Element, win.getComputedStyle.bind(win), undefined);
    const tell = (scrollable: boolean, source: Window = window) => win.dispatchEvent(new win.MessageEvent("message", { source, data: { type: FLEET_PAGE_PREVIEW, scrollable } }));
    const press = (target: Element, key: string) => {
      const event = new win.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      target.dispatchEvent(event);
      return event.defaultPrevented;
    };
    const scrolls = () => posted.mock.calls.map(([message]) => message as { type?: string; by?: number }).filter((message) => message.type === FLEET_PAGE_PREVIEW_SCROLL).map((message) => message.by);
    return { doc, win, posted, tell, press, scrolls, remove: () => iframe.remove() };
  }

  /// Scenario: tab to a page button whose preview the frame says has more than it shows, and press Page Down and Page Up. The bridge keeps the keys from scrolling the view and asks the frame to scroll the preview instead; with no such word from the frame, from anything but the page's parent, or on an element that is not the previewed button, the keys do what they always do.
  it("desktop/fleet-view/047: Page Down and Page Up on the focused button scroll its preview", () => {
    const page = keyedPage();
    try {
      const button = page.doc.getElementById("long")!;
      button.focus();
      button.dispatchEvent(new page.win.FocusEvent("focusin", { bubbles: true }));
      expect(page.posted).toHaveBeenLastCalledWith(expect.objectContaining({ type: FLEET_PAGE_HOVER, kind: "prompt", text: "Line 1\nLine 2" }), "*");
      expect(page.press(button, "PageDown"), "with no word from the frame, Page Down scrolls as usual").toBe(false);
      page.tell(true, page.win);
      expect(page.press(button, "PageDown"), "a word from anything but the page's parent is not heard").toBe(false);
      page.tell(true);
      expect(page.press(button, "PageDown"), "Page Down scrolls the preview, not the view").toBe(true);
      expect(page.press(button, "PageUp")).toBe(true);
      expect(page.press(button, "ArrowDown"), "other keys are the page's").toBe(false);
      expect(page.scrolls()).toEqual([1, -1]);
      const other = page.doc.getElementById("other")!;
      other.focus();
      expect(page.press(other, "PageDown"), "an element that is not the previewed button keeps its keys").toBe(false);
      button.focus();
      button.dispatchEvent(new page.win.FocusEvent("focusin", { bubbles: true }));
      page.tell(false);
      expect(page.press(button, "PageDown"), "a preview that shows everything leaves Page Down to the view").toBe(false);
      expect(page.scrolls()).toEqual([1, -1]);
    } finally { page.remove(); }
  });

  /// Scenario: tab to a page button with a long prompt, then move the pointer over the page's own text and later onto another button, and press Page Down each time. The pointer still clears or replaces the preview, but Page Down on the focused button first brings that button's preview back, and once the frame says it has more, scrolls it; it never scrolls another button's preview.
  it("desktop/fleet-view/047: the pointer moving elsewhere does not take the focused button's preview keys", () => {
    const page = keyedPage('<button id="long" data-fleet-prompt="Line 1\nLine 2">Long</button><button id="next" data-fleet-prompt="Next">Next</button><p id="prose">Notes</p>');
    const hovers = () => page.posted.mock.calls.map(([message]) => message as { type?: string; kind?: string; text?: string }).filter((message) => message.type === FLEET_PAGE_HOVER);
    try {
      const button = page.doc.getElementById("long")!;
      button.focus();
      button.dispatchEvent(new page.win.FocusEvent("focusin", { bubbles: true }));
      page.tell(true);
      page.doc.getElementById("prose")!.dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true }));
      expect(hovers().at(-1), "the pointer on the page's text clears the preview, as before").toMatchObject({ kind: "none" });
      expect(page.press(button, "PageDown"), "Page Down on the focused button is still the preview's").toBe(true);
      expect(hovers().at(-1), "it brings the focused button's preview back").toMatchObject({ kind: "prompt", text: "Line 1\nLine 2" });
      expect(page.scrolls(), "what the frame said of the cleared preview is not about the restored one").toEqual([]);
      page.tell(true);
      expect(page.press(button, "PageDown")).toBe(true);
      expect(page.scrolls()).toEqual([1]);
      page.doc.getElementById("next")!.dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true }));
      expect(hovers().at(-1), "the pointer on another button shows that button's preview").toMatchObject({ kind: "prompt", text: "Next" });
      page.tell(true);
      expect(page.press(button, "PageUp"), "Page Up on the focused button is still the preview's").toBe(true);
      expect(page.scrolls(), "the other button's preview is never scrolled by the focused button's keys").toEqual([1]);
      expect(hovers().at(-1)).toMatchObject({ kind: "prompt", text: "Line 1\nLine 2" });
      page.tell(true);
      expect(page.press(button, "PageUp")).toBe(true);
      expect(page.scrolls()).toEqual([1, -1]);
    } finally { page.remove(); }
  });

  /// Scenario: tab to a short page button, point at a long one, then press Page Down on the short one, which brings its preview back; the frame's word that the long button's preview scrolls arrives only now. That late word, and one about the short button's own earlier preview, leave Page Down to the view; only the word about the preview now shown lets Page Down scroll it (Qodo on PR #2759, deferred to PRD #2737).
  it("desktop/fleet-view/047: a late word about another preview does not take the focused button's Page Down", () => {
    const page = keyedPage('<button id="long" data-fleet-prompt="Line 1\nLine 2">Long</button><button id="short" data-fleet-prompt="Short">Short</button>');
    const hovers = () => page.posted.mock.calls.map(([message]) => message as { type?: string; text?: string; preview?: unknown }).filter((message) => message.type === FLEET_PAGE_HOVER);
    const word = (preview: unknown, scrollable = true) => page.win.dispatchEvent(new page.win.MessageEvent("message", { source: window, data: { type: FLEET_PAGE_PREVIEW, scrollable, preview } }));
    try {
      const short = page.doc.getElementById("short")!;
      short.focus();
      short.dispatchEvent(new page.win.FocusEvent("focusin", { bubbles: true }));
      const shortEarlier = hovers().at(-1)!;
      expect(shortEarlier, "the page names each preview it asks for").toMatchObject({ text: "Short" });
      expect(shortEarlier.preview).toBeDefined();
      page.doc.getElementById("long")!.dispatchEvent(new page.win.MouseEvent("mouseover", { bubbles: true }));
      const long = hovers().at(-1)!;
      expect(long).toMatchObject({ text: "Line 1\nLine 2" });
      expect(page.press(short, "PageDown"), "Page Down on the focused button first brings its preview back").toBe(true);
      const shortNow = hovers().at(-1)!;
      expect(shortNow).toMatchObject({ text: "Short" });
      expect(new Set([shortEarlier.preview, long.preview, shortNow.preview]).size, "each preview shown is named afresh").toBe(3);
      word(long.preview);
      expect(page.press(short, "PageDown"), "a late word about the long button's preview is not about the short one").toBe(false);
      word(shortEarlier.preview);
      expect(page.press(short, "PageDown"), "nor is one about the short button's earlier preview").toBe(false);
      expect(page.scrolls()).toEqual([]);
      word(shortNow.preview);
      expect(page.press(short, "PageDown"), "the word about the preview now shown is heard").toBe(true);
      expect(page.scrolls()).toEqual([1]);
    } finally { page.remove(); }
  });

  /// Scenario: a page posts where its hovered button is, and asks for its preview to scroll. The frame takes the button's place only as two finite edges in order, kept within the tallest frame, and a scroll only by one step either way.
  it("desktop/fleet-view/047: the frame reads a button's place and a preview scroll only in bounds", () => {
    expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "prompt", text: "Merge", top: 40, bottom: 70 })).toEqual({ kind: "hover", hovered: { kind: "prompt", text: "Merge", at: { top: 40, bottom: 70 } } });
    expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "open", url: "https://example.com", top: -1e9, bottom: 1e9 })).toEqual({ kind: "hover", hovered: { kind: "open", url: "https://example.com", at: { top: -FLEET_PAGE_MAX_HEIGHT, bottom: FLEET_PAGE_MAX_HEIGHT } } });
    for (const [top, bottom] of [[70, 40], [Number.NaN, 4], [0, Number.POSITIVE_INFINITY], ["0", 4]]) {
      expect(fleetPageMessage({ type: FLEET_PAGE_HOVER, kind: "prompt", text: "Merge", top, bottom })).toEqual({ kind: "hover", hovered: { kind: "prompt", text: "Merge" } });
    }
    expect(fleetPageMessage({ type: FLEET_PAGE_PREVIEW_SCROLL, by: 1 })).toEqual({ kind: "preview-scroll", by: 1 });
    expect(fleetPageMessage({ type: FLEET_PAGE_PREVIEW_SCROLL, by: -1 })).toEqual({ kind: "preview-scroll", by: -1 });
    for (const by of [0, 2, 1e9, "1", undefined]) expect(fleetPageMessage({ type: FLEET_PAGE_PREVIEW_SCROLL, by })).toBeUndefined();
  });
});

describe("desktop/fleet-view — the bridge merges a new page into its document (PRD #2737)", () => {
  const FIRST = '<h1>Train 7</h1><section id="a"><details id="more"><summary>More</summary><p>Hidden detail</p></details></section><section id="b"><p>Build 41 is running</p></section><section id="gone"><p>Old section</p></section>';
  const SECOND = '<h1>Train 8</h1><section id="a"><details id="more"><summary>More</summary><p>Hidden detail</p></details></section><section id="b"><p>Build 41 passed</p><button id="ship" data-fleet-prompt="Ship build 41">Ship</button></section><section id="c"><p>New section</p></section>';

  /** The frame's document for `html`, with the bridge it carries run in the iframe's own realm, its parent this window. */
  function framedPage(html: string) {
    const iframe = document.createElement("iframe");
    document.body.appendChild(iframe);
    const doc = iframe.contentDocument!;
    const win = iframe.contentWindow! as Window & typeof globalThis & { eval(code: string): unknown };
    const built = new win.DOMParser().parseFromString(fleetPageSrcdoc(html, "page", THEME), "text/html");
    for (const script of Array.from(built.querySelectorAll("script[data-deck=bridge]"))) script.remove();
    for (const attribute of Array.from(built.documentElement.attributes)) doc.documentElement.setAttribute(attribute.name, attribute.value);
    doc.documentElement.innerHTML = built.documentElement.innerHTML;
    const posted = vi.spyOn(window, "postMessage").mockImplementation(() => undefined);
    win.eval(FLEET_PAGE_BRIDGE);
    const send = (data: unknown, source: Window = window) => win.dispatchEvent(new win.MessageEvent("message", { source, data }));
    return { doc, win, posted, send, remove: () => { posted.mockRestore(); iframe.remove(); } };
  }

  /// Scenario: the frame hands the page's bridge the dispatcher's next page, which changes only section b, drops one section and adds another, while the user has a `<details>` open in section a. Section a stays the same element with its details open; b, the heading, the dropped and the added section follow the new page; b is marked as changed for a moment, and its new button carries its exact text as its hover title like every button the deck draws.
  it("desktop/fleet-view/048: the bridge merges a new page by section id", async () => {
    const page = framedPage(FIRST);
    try {
      const sectionA = page.doc.getElementById("a")!;
      (page.doc.getElementById("more") as HTMLDetailsElement).open = true;
      page.send(fleetPageUpdate(SECOND, "page", THEME));
      expect(page.doc.getElementById("a"), "an unchanged section stays the same element").toBe(sectionA);
      expect((page.doc.getElementById("more") as HTMLDetailsElement).open).toBe(true);
      expect(page.doc.getElementById("b")).toHaveTextContent("Build 41 passed");
      expect(page.doc.body).toHaveTextContent("Train 8");
      expect(page.doc.getElementById("gone")).toBeNull();
      expect(page.doc.getElementById("c")).toHaveTextContent("New section");
      expect(page.doc.getElementById("ship")!.getAttribute("title"), "a merged button carries its exact text as its hover title").toBe("Ship build 41");
      expect(page.doc.getElementById("b")).toHaveAttribute("data-fleet-changed");
      expect(page.doc.getElementById("a")).not.toHaveAttribute("data-fleet-changed");
      await vi.waitFor(() => expect(page.doc.getElementById("b")).not.toHaveAttribute("data-fleet-changed"), { timeout: 5_000 });
    } finally { page.remove(); }
  });

  /// Scenario: something other than the page's parent, here the page itself, posts the merge message with another page. The bridge ignores it and the page stays as the deck drew it.
  it("desktop/fleet-view/048: the bridge merges only a page its parent sends", () => {
    const page = framedPage(FIRST);
    try {
      page.send(fleetPageUpdate(SECOND, "page", THEME), page.win);
      expect(page.doc.body).toHaveTextContent("Train 7");
      expect(page.doc.getElementById("b")).toHaveTextContent("Build 41 is running");
      expect(page.doc.getElementById("c")).toBeNull();
    } finally { page.remove(); }
  });

  /// Scenario: the dispatcher's next page gives its `<html>` a class and a language and its `<body>` a class, and the page after that drops them. The bridge applies each page's own attributes to the frame's document as it merges; the deck's theme class, the page's component and the deck's policy stay.
  it("desktop/fleet-view/048: the page's own <html> and <body> attributes follow a merge, and the deck's stay", () => {
    const page = framedPage(FIRST);
    try {
      const root = page.doc.documentElement;
      page.send(fleetPageUpdate(`<!doctype html><html class="release" lang="en"><head></head><body class="calm">${SECOND}</body></html>`, "page", THEME));
      expect(page.doc.body.getAttribute("class")).toBe("calm");
      expect(root.classList.contains("release")).toBe(true);
      expect(root.getAttribute("lang")).toBe("en");
      expect(root.classList.contains("deck-dark"), "the deck's theme class stays").toBe(true);
      expect(root.getAttribute("data-fleet-component")).toBe("page");
      expect(page.doc.querySelector('meta[http-equiv="Content-Security-Policy"]'), "the deck's policy stays").not.toBeNull();
      page.send(fleetPageUpdate(FIRST, "page", THEME));
      expect(page.doc.body.hasAttribute("class"), "an attribute the next page drops goes").toBe(false);
      expect(root.classList.contains("release")).toBe(false);
      expect(root.hasAttribute("lang")).toBe(false);
      expect(root.classList.contains("deck-dark")).toBe(true);
      expect(root.getAttribute("data-fleet-component")).toBe("page");
    } finally { page.remove(); }
  });

  /// Scenario: a page has a paragraph of its own marked `data-deck`, the deck's private attribute. The theme changes twice and two new pages come. The paragraph is drawn once throughout.
  it("desktop/fleet-view/048: a page's own data-deck element is drawn once, however often it is merged", () => {
    const own = '<p data-deck="mine">Own</p><button id="go" data-fleet-prompt="Go">Go</button>';
    const page = framedPage(own);
    try {
      const light: FleetPageTheme = { ...THEME, dark: false };
      for (const [html, theme] of [[own, light], [own, THEME], [`${own}<p>News</p>`, THEME], [`${own}<p>More</p>`, light]] as const) {
        page.send(fleetPageUpdate(html, "page", theme));
        expect(Array.from(page.doc.body.querySelectorAll("p")).filter((p) => p.textContent === "Own")).toHaveLength(1);
      }
      expect(page.doc.body.querySelector("[data-deck]:not(script)"), "the page's paragraph is not the deck's").toBeNull();
    } finally { page.remove(); }
  });

  /// Scenario: a pressed `<input type=button>` of the page shows its mark's icon beside it, and the user has the focus on a later button. A new page, then a theme change, are merged. The later button is never moved, and keeps the focus.
  it("desktop/fleet-view/048: a merge moves nothing after the icon beside a pressed <input>, so the focus stays", () => {
    const html = '<input type="button" id="in" data-fleet-prompt="Go" value="Go"><button id="later" data-fleet-prompt="Later">Later</button>';
    const page = framedPage(html);
    try {
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [{ key: "#in", stage: "waiting", text: "Go" }], holds: [], refs: {} });
      expect(page.doc.getElementById("in")!.previousElementSibling!.getAttribute("data-deck"), "the icon is beside the input").toBe("icon");
      const later = page.doc.getElementById("later")!;
      later.focus();
      const moved: Node[] = [];
      const watch = new page.win.MutationObserver((records) => { for (const record of records) moved.push(...Array.from(record.removedNodes)); });
      watch.observe(page.doc.body, { childList: true });
      page.send(fleetPageUpdate(`${html}<p>News</p>`, "page", THEME));
      page.send(fleetPageUpdate(`${html}<p>News</p>`, "page", { ...THEME, dark: false }));
      watch.takeRecords().forEach((record) => moved.push(...Array.from(record.removedNodes)));
      watch.disconnect();
      /* The deck's own marks are drawn again after each merge; nothing of the page's is taken out and put back. */
      expect(moved.filter((node) => !(node instanceof page.win.Element && node.hasAttribute("data-deck"))), "nothing of the page's was moved").toEqual([]);
      expect(page.doc.activeElement).toBe(later);
    } finally { page.remove(); }
  });

  /// Scenario: a page carries its own scripts, one of them a copy of the deck's bridge, which the page's policy would let run. Neither the frame's first document nor a page merged into it holds them: the one script there is the deck's.
  it("desktop/fleet-view/048: a page's own scripts are not carried into the frame, not even a copy of the bridge", () => {
    const html = `<script>${FLEET_PAGE_BRIDGE}</script><svg><script>${FLEET_PAGE_BRIDGE}</script></svg><button id="a" data-fleet-prompt="Go">Go</button><script data-deck="bridge">window.x = 1</script>`;
    const scripts = (text: string) => Array.from(new DOMParser().parseFromString(text, "text/html").querySelectorAll("script")).map((script) => script.textContent);
    expect(scripts(fleetPageSrcdoc(html, "page", THEME))).toEqual([FLEET_PAGE_BRIDGE]);
    expect(scripts(fleetPageUpdate(html, "page", THEME).html)).toEqual([]);
  });

  /// Scenario: a page carries `<link>` elements that ask for a connection or a name lookup, which its content policy does not stop: in its head, in its body, inside an SVG, in odd case, and in markup a second parse reads differently. Neither the frame's first document nor a page merged into it holds one, and the rest of the page is there.
  it.each([
    ["in the head", '<head><link rel="preconnect" href="https://leak.example/"></head>'],
    ["in the body", '<link rel="dns-prefetch" href="//leak.example/"><LINK REL="PreConnect" HREF="https://leak.example/">'],
    ["in an SVG", '<svg><link rel="preconnect" href="https://leak.example/"></link></svg>'],
    ["in markup a second parse reads differently", '<form><math><mtext></form><form><mglyph><style></math><link rel="preconnect" href="https://leak.example/"></style></mglyph></form></mtext></math></form>'],
  ])("desktop/fleet-view/048: a page's own <link> is not carried into the frame (%s)", (_where, link) => {
    const html = `${link}<button id="a" data-fleet-prompt="Go">Go</button>`;
    for (const text of [fleetPageSrcdoc(html, "page", THEME), fleetPageUpdate(html, "page", THEME).html]) {
      const frame = new DOMParser().parseFromString(text, "text/html");
      expect(Array.from(frame.querySelectorAll("*")).filter((element) => element.localName.toLowerCase() === "link")).toHaveLength(0);
      expect(frame.querySelector("#a")?.getAttribute("data-fleet-prompt")).toBe("Go");
    }
  });

  /// Scenario: a page hides a copy of the bridge, a refresh and a control named like a method in markup that a second parse reads differently from the first (a `<style>` inside MathML after a closed form or a table, nested too). What the frame's first document and a page merged into it hold reads the same when parsed again, so the frame, which parses it again, holds only the deck's script, no refresh, and only controls that belong to no form.
  it("desktop/fleet-view/048: what the deck removes from a page does not come back when the frame parses it again", () => {
    const hidden = `<img alt=""><script>${FLEET_PAGE_BRIDGE}</script><meta http-equiv="refresh" content="0;url=https://x.example/"><input name="getAttribute">`;
    const wrap = {
      mglyph: (inner: string) => `<form><math><mtext></form><form><mglyph><style></math>${inner}</style></mglyph></form></mtext></math></form>`,
      malignmark: (inner: string) => `<form><math><mtext></form><form><malignmark><style></math>${inner}</style></malignmark></form></mtext></math></form>`,
      table: (inner: string) => `<math><mtext><table><mglyph><style>${inner}</style></mglyph></table></mtext></math>`,
    };
    const pages = [wrap.mglyph(hidden), wrap.malignmark(hidden), wrap.table(hidden), wrap.mglyph(wrap.mglyph(hidden)), wrap.table(wrap.mglyph(wrap.mglyph(hidden)))];
    const read = (text: string) => new DOMParser().parseFromString(text, "text/html");
    for (const html of pages.map((trick) => `<button id="a" data-fleet-prompt="Go">Go</button>${trick}`)) {
      for (const [text, scripts] of [[fleetPageSrcdoc(html, "page", THEME, true), [FLEET_PAGE_BRIDGE]], [fleetPageUpdate(html, "page", THEME).html, []]] as const) {
        const frame = read(text);
        expect(`<!doctype html>\n${frame.documentElement.outerHTML}`, html).toBe(text);
        expect(Array.from(frame.querySelectorAll("script")).map((script) => script.textContent), html).toEqual(scripts);
        expect(frame.querySelectorAll('meta[http-equiv="refresh" i]'), html).toHaveLength(0);
        expect(Array.from(frame.querySelectorAll("input")).every((input) => input.getAttribute("form") === ""), html).toBe(true);
        expect(frame.querySelector("#a")?.getAttribute("data-fleet-prompt"), html).toBe("Go");
      }
    }
  });

  /// Scenario: a page nests that markup more deeply than the deck reads a page again, or ends in a `<plaintext>`, which reads longer each time. The frame shows a note that Brief does not show the page, with no button and nothing of the page's.
  it("desktop/fleet-view/048: a page that reads differently every time it is parsed is not shown", () => {
    const deep = (inner: string, depth: number): string => depth === 0 ? inner : deep(`<form><math><mtext></form><form><mglyph><style></math>${inner}</style></mglyph></form></mtext></math></form>`, depth - 1);
    for (const html of [`<button id="a" data-fleet-prompt="Go">Go</button>${deep(`<script>${FLEET_PAGE_BRIDGE}</script>`, 8)}`, '<button id="a" data-fleet-prompt="Go">Go</button><plaintext>x']) {
      const frame = new DOMParser().parseFromString(fleetPageSrcdoc(html, "page", THEME), "text/html");
      expect(frame.body.textContent).toContain("Brief does not show this page");
      expect(frame.querySelectorAll("[data-fleet-prompt], math, form, plaintext")).toHaveLength(0);
      expect(Array.from(frame.querySelectorAll("script")).map((script) => script.textContent)).toEqual([FLEET_PAGE_BRIDGE]);
    }
  });

  /// Scenario: a parser that brings, on every parse of a page, an element the deck removes, so the page is written the same way after the deck's strips while what the frame parses is not. The deck does not take it for settled: the frame shows the note that Brief does not show the page.
  it("desktop/fleet-view/048: a page is settled only when what the frame parses is written the same way too", () => {
    const Real = DOMParser;
    class Bringing {
      parseFromString(text: string, type: DOMParserSupportedType): Document {
        const page = new Real().parseFromString(text, type);
        if (text.includes("data-brings")) page.body.appendChild(page.createElement("script"));
        return page;
      }
    }
    vi.stubGlobal("DOMParser", Bringing);
    try {
      const srcdoc = fleetPageSrcdoc('<button id="a" data-fleet-prompt="Go" data-brings>Go</button>', "page", THEME);
      expect(srcdoc).toContain("Brief does not show this page");
      expect(srcdoc).not.toContain("data-brings");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  /// Scenario: a page holds a `<noscript>` whose attribute hides a `<meta http-equiv=refresh>` from a parse with scripting off (the security audit's payload), bare or inside a `<template>`. Neither the frame's first document nor a page merged into it holds the `<noscript>`, the `<template>` or the refresh, so the frame's own parse, which runs script, cannot bring the refresh back.
  it("desktop/fleet-view/048: a <noscript> is not carried into the frame, first drawn or merged", () => {
    const PAYLOAD = "<noscript><p title=\"</noscript><meta http-equiv=refresh content='0;url=https://x.example/'>\"></p></noscript>";
    const srcdoc = fleetPageSrcdoc(`<p>Status</p>${PAYLOAD}`, "page", THEME);
    expect(srcdoc).not.toMatch(/noscript/i);
    expect(srcdoc).not.toMatch(/refresh/i);
    expect(srcdoc).toContain("<p>Status</p>");
    const update = fleetPageUpdate(`<p>Later</p>${PAYLOAD}`, "page", THEME);
    expect(update.html).not.toMatch(/noscript/i);
    expect(update.html).not.toMatch(/refresh/i);
    expect(update.html).toContain("<p>Later</p>");
    const TEMPLATED = "<template><noscript><p title=\"</noscript></template><meta http-equiv=refresh content='0;url=https://x.example/'>\"></p></noscript></template>";
    for (const html of [fleetPageSrcdoc(`<p>Status</p>${TEMPLATED}`, "page", THEME), fleetPageUpdate(`<p>Status</p>${TEMPLATED}`, "page", THEME).html]) {
      expect(html).not.toMatch(/noscript/i);
      expect(html).not.toMatch(/<template/i);
      expect(html).not.toMatch(/refresh/i);
      expect(html).toContain("<p>Status</p>");
    }
  });

  /// Scenario: a page's own styles, in its head and its body, try to hide every span and svg, the deck's stage label and its icon. The deck's marks stylesheet comes after the page's styles in the head, also after a merged page brings new ones; the label, the icon, the icon's svg, groups and paths, and the pressed button's colours, with no transition, no background image and a border style, carry their own important styles, which go again with the mark and give back the button's own inline transition, so no page rule hides the label or blanks the drawing.
  it("desktop/fleet-view/049: a page's own rules cannot hide the deck's word or icon on a pressed button", () => {
    const HIDE = "span, svg, [data-deck=stage], [data-deck-icon] { display: none !important; visibility: hidden !important; opacity: 0 !important; }";
    const REPAINT = "button { transition: background-color 1000000s, border-color 1000000s !important; background-image: linear-gradient(rgb(1,2,3),rgb(1,2,3)) !important; } html body button#go[data-fleet-stage] { border-style: none !important; }"; // theme-invariant: a page's own repaint the deck must override, never drawn in the app's theme
    const html = `<!doctype html><html><head><style>${HIDE} ${REPAINT}</style></head><body><style>${HIDE}</style><button id="go" data-fleet-prompt="Ship it" style="transition: background-color 2s">Ship</button></body></html>`;
    const lastInHead = (doc: Document) => Array.from(doc.head.children).filter((el) => el.localName === "style").at(-1)!;
    expect(lastInHead(new DOMParser().parseFromString(fleetPageSrcdoc(html, "page", THEME), "text/html")).getAttribute("data-deck"), "the deck's marks come after the page's own styles").toBe("marks");
    const page = framedPage(html);
    try {
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [{ key: "#go", stage: "not-sent", words: "Not sent", text: "Ship it" }], holds: [], refs: {} });
      const label = page.doc.querySelector<HTMLElement>("#go > [data-deck=stage]")!;
      expect(label).toHaveTextContent("Not sent");
      for (const [property, value] of [["display", "inline-block"], ["visibility", "visible"], ["opacity", "1"]]) {
        expect(label.style.getPropertyValue(property), property).toBe(value);
        expect(label.style.getPropertyPriority(property), `${property} is important`).toBe("important");
      }
      /* The 2026-12-19 design (PR #2918): each stage has its own icon shape, which the bridge draws from the stage. */
      const icon = page.doc.querySelector<HTMLElement>("#go [data-deck-icon]");
      expect(icon, "a pressed button carries the deck's icon").not.toBeNull();
      expect(icon).toHaveAttribute("data-deck-icon", "cross");
      expect(icon!.style.getPropertyValue("display"), "the icon's display").not.toMatch(/^(none|)$/);
      expect(icon!.style.getPropertyPriority("display"), "the icon's display is important").toBe("important");
      expect(icon!.style.getPropertyValue("visibility")).toBe("visible");
      expect(icon!.style.getPropertyPriority("visibility"), "the icon's visibility is important").toBe("important");
      /* Round 3 (the reviewer's S2, the auditor's 2): the drawing inside the icon and the stage's colour are the deck's too, set on the elements themselves and important, so no page rule blanks the paths or repaints the button. */
      const important = (el: Element, property: string, why: string) => {
        const style = (el as SVGElement).style;
        expect(style.getPropertyValue(property), `${why}: ${property} is set on the element`).not.toBe("");
        expect(style.getPropertyPriority(property), `${why}: ${property} is important`).toBe("important");
        return style.getPropertyValue(property);
      };
      const svg = icon!.querySelector("svg")!;
      expect(important(svg, "color", "the svg"), "the svg's colour is not transparent").not.toMatch(/transparent/);
      const drawing = Array.from(icon!.querySelectorAll("g, path"));
      expect(icon!.querySelectorAll("path").length, "the icon draws paths").toBeGreaterThan(0);
      for (const part of drawing) {
        expect(important(part, "display", `<${part.localName}>`)).not.toBe("none");
        expect(important(part, "visibility", `<${part.localName}>`)).toBe("visible");
      }
      for (const path of Array.from(icon!.querySelectorAll("path"))) {
        expect(important(path, "stroke", "<path>")).not.toMatch(/^(none|transparent)$/);
        expect(Number.parseFloat(important(path, "stroke-width", "<path>")), "a path's stroke is drawn").toBeGreaterThan(0);
      }
      const button = page.doc.querySelector<HTMLElement>("#go")!;
      important(button, "background-color", "the pressed button");
      important(button, "border-color", "the pressed button");
      /* Round 4 (the reviewer's N-4, the auditor's N3): a page's transition cannot delay the deck's colour, nor a background image or a removed border style hide it. */
      const transition = ["transition", "transition-property"].find((property) => button.style.getPropertyValue(property) === "none");
      expect(transition, `the pressed button has no transition while marked (inline: ${button.getAttribute("style")})`).toBeDefined();
      expect(button.style.getPropertyPriority(transition!), "the button's transition: none is important").toBe("important");
      expect(important(button, "background-image", "the pressed button"), "no page image paints over the deck's colour").toBe("none");
      expect(important(button, "border-style", "the pressed button"), "the deck's edge has a border style").not.toMatch(/^(none|hidden)$/);
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [], holds: [], refs: {} });
      expect(button.style.getPropertyValue("background-color"), "the button's own colour comes back once the mark goes").toBe("");
      expect(button.style.getPropertyValue("border-color")).toBe("");
      expect(button.style.getPropertyValue("transition"), "the page's own inline transition comes back once the mark goes").toBe("background-color 2s");
      expect(button.style.getPropertyPriority("transition")).toBe("");
      expect(button.style.getPropertyValue("background-image"), "the page set no inline image: none is left").toBe("");
      expect(button.style.getPropertyValue("border-style")).toBe("");
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [{ key: "#go", stage: "not-sent", words: "Not sent", text: "Ship it" }], holds: [], refs: {} });
      page.send(fleetPageUpdate(html.replace("</head>", "<style>button { color: red; }</style></head>"), "page", THEME));
      expect(lastInHead(page.doc).getAttribute("data-deck"), "a merged page's styles go before the deck's marks").toBe("marks");
      expect(page.doc.querySelectorAll("head style:not([data-deck])")).toHaveLength(2);
      expect(page.doc.querySelectorAll("#go [data-deck-icon]"), "a merge keeps one icon on the button, not a copy per page").toHaveLength(1);
    } finally { page.remove(); }
  });

  /// Scenario: a page button carries its own inline transition duration, top border style and top border colour, written as longhands. The user presses it, so the deck paints it, and then the mark goes: the button has its own three longhands back, as the page wrote them.
  it("desktop/fleet-view/049: a pressed button gets its own inline longhands back once the mark goes", () => {
    const own = "transition-duration: 2s; border-top-style: dotted; border-top-color: rgb(1, 2, 3)"; // theme-invariant: the page's own inline edge, which the deck must give back, never drawn in the app's theme
    const page = framedPage(`<button id="go" data-fleet-prompt="Ship it" style="${own}">Ship</button>`);
    try {
      const button = page.doc.querySelector<HTMLElement>("#go")!;
      const longhands = () => ({
        duration: button.style.getPropertyValue("transition-duration"),
        style: button.style.getPropertyValue("border-top-style"),
        colour: button.style.getPropertyValue("border-top-color"),
      });
      const before = longhands();
      expect(before, "the page's own longhands are read as written").toEqual({ duration: "2s", style: "dotted", colour: "rgb(1, 2, 3)" }); // theme-invariant: the page's own inline colour read back, never drawn in the app's theme
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [{ key: "#go", stage: "waiting", words: "", text: "Ship it" }], holds: [], refs: {} });
      expect(button, "the button is marked").toHaveAttribute("data-fleet-stage", "waiting");
      page.send({ type: FLEET_PAGE_MARKS, componentId: "page", stages: [], holds: [], refs: {} });
      expect(button).not.toHaveAttribute("data-fleet-stage");
      expect(longhands(), "the button's own inline longhands come back once the mark goes").toEqual(before);
      for (const property of ["transition-duration", "border-top-style", "border-top-color"]) expect(button.style.getPropertyPriority(property), `${property} keeps its own priority`).toBe("");
    } finally { page.remove(); }
  });

  /// Scenario: the deck reads a page's target as the page's parse gives it, without ASCII whitespace at its ends, and checks it only when the whole key, its kind and `:` included, passes the deck's id rule.
  it("desktop/fleet-view/053: a target's key is read and checked by the deck's rules", () => {
    expect(fleetPageTargetKey(" \t pr:41 \n")).toBe("pr:41");
    expect(fleetPageTargetKey("pr: 41")).toBe("pr: 41");
    expect(fleetPageTarget("  agent:fleet-child ")).toEqual({ kind: "agent", value: "fleet-child" });
    expect(fleetPageTarget("agent:Build Worker")).toEqual({ kind: "agent", value: "Build Worker" });
    for (const key of ["agent:fleet-child", "pr:41", "agent:a.b_c:d-1", `agent:${"a".repeat(58)}`]) expect(fleetPageTargetKeyValid(key), key).toBe(true);
    for (const key of ["", "agent:Build Worker", "pr: 41", `agent:${"a".repeat(59)}`, "agent:x/y", "agent:é", "agent:w1\u00a0"]) expect(fleetPageTargetKeyValid(key), key).toBe(false);
    expect(`agent:${"a".repeat(58)}`).toHaveLength(64);
  });

  /// Scenario: the dispatcher's next page changes three thousand sections at once, one of them inside another changed section. Every changed section is marked, and the one inside a marked section is not marked again.
  it("desktop/fleet-view/048: a merge that changes many sections marks each once, and a nested one by its outer section", () => {
    const flat = (word: string) => Array.from({ length: 3000 }, (_, at) => `<b id="b${at}">${word}</b>`).join("");
    const page = framedPage(`<section id="outer"><p>old</p><div id="inner"><p>old</p></div></section>${flat("old")}`);
    try {
      page.send(fleetPageUpdate(`<section id="outer"><p>new</p><div id="inner"><p>new</p></div></section>${flat("new")}`, "page", THEME));
      expect(page.doc.querySelectorAll("b[data-fleet-changed]")).toHaveLength(3000);
      expect(page.doc.getElementById("outer")).toHaveAttribute("data-fleet-changed");
      expect(page.doc.getElementById("inner"), "a part inside a marked part is outlined by it").not.toHaveAttribute("data-fleet-changed");
    } finally { page.remove(); }
  });
});

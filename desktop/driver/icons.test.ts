// Issue #3065 — line icons keep their proportions when the real window is
// zoomed in.
//
// This is a driver scenario because the page zoom under test is the webview's
// own (`webview.set_zoom`), which the browser tier has no way to set.

import assert from "node:assert/strict";
import { test } from "node:test";
import { type Deck, waitFor, withDeck } from "./harness.ts";
import { CONTROL } from "./webdriver.ts";

type Icon = { key: string; width: number; ink: number };

/// Scenario: open a shell agent's pane and look at the line icons in the
/// window, then press Ctrl+= until the zoom is 250%. The icons are two and a
/// half times as large, and their strokes fill the same share of them as at
/// 100%, so the drawings stay recognisable instead of filling in.
test("icons_001 zooming in does not thicken the strokes of the line icons", async () => {
  await withDeck("icons_001", { daemonFirst: true }, async (deck) => {
    await deck.element('[data-testid="daemon-group"][data-deck-connected="yes"]', "the deck group to report connected");
    await deck.startAgent("bash --noprofile --norc", deck.project, "icons");
    await deck.session.click(await deck.element('[data-testid^="overview-agent-"] .overview-state .status-label', "the agent's row"));
    await deck.element(
      '[data-testid="agent-pane-overlay"] .agent-terminal-stack[data-terminal-state="attached"]',
      "the pane's terminal to attach",
    );

    const before = await settledIcons(deck);

    // By keyboard, as a person zooms. No click may follow: WebKitWebDriver
    // places pointer events without the zoom.
    for (const level of [1.1, 1.25, 1.5, 1.75, 2, 2.5]) {
      await deck.session.chord([CONTROL, "="]);
      await waitFor(`the page to be zoomed to ${level}`, async () =>
        Math.abs((await deck.session.execute<number>("return window.devicePixelRatio")) - level) < 0.01);
    }
    const after = new Map((await settledIcons(deck)).map((icon) => [icon.key, icon]));

    // The zoomed layout can drop or cover an icon, so only those drawn at both levels compare.
    const both = before.flatMap((icon) => {
      const zoomed = after.get(icon.key);
      return zoomed ? [{ ...icon, zoomed }] : [];
    });
    const report = both.map(({ key, ink, zoomed }) => `${key}: ${ink.toFixed(3)} -> ${zoomed.ink.toFixed(3)}`).join("\n");
    console.log(`icons_001: share of each icon that is inked, at 100% and at 250%\n${report}`);
    for (const tab of ["Terminal", "Brief"]) {
      assert.ok(both.some(({ key }) => key.startsWith(`${tab} `)), `the ${tab} tab's icon is drawn at both levels:\n${report}`);
    }
    for (const { key, width, ink, zoomed } of both) {
      // The control: the icon itself follows the zoom, strokes aside.
      assert.ok(Math.abs(zoomed.width / width - 2.5) < 0.15, `${key} is ${zoomed.width / width} times as wide at 250%`);
      assert.ok(ink > 0.02, `${key} is drawn at 100%: ${ink}`);
      assert.ok(zoomed.ink / ink < 1.25, `${key} fills in at 250%:\n${report}`);
      assert.ok(zoomed.ink / ink > 0.75, `${key} thins out at 250%:\n${report}`);
    }
  });
});

/**
 * The icons once the window holds still: two measurements in a row agree. The
 * layout goes on settling after a zoom, and an icon that moves between the
 * screenshot and the reading of its position is measured beside itself.
 */
async function settledIcons(deck: Deck): Promise<Icon[]> {
  let last = "";
  return waitFor("the icons to hold still", async () => {
    const icons = await drawnIcons(deck);
    const now = JSON.stringify(icons);
    const settled = icons.length > 0 && now === last;
    last = now;
    return settled ? icons : undefined;
  });
}

/**
 * Every line icon a person can see in the window, measured on a screenshot:
 * its width in screen pixels and how much of its box its strokes cover. Partly
 * covered pixels count for the part covered, so the share does not depend on
 * how many pixels the icon has.
 */
async function drawnIcons(deck: Deck): Promise<Icon[]> {
  const png = await deck.session.screenshot();
  await deck.session.execute(
    "const image = new Image(); image.src = 'data:image/png;base64,' + arguments[0]; window.__iconShot = image;",
    [png],
  );
  await waitFor("the screenshot to decode", () =>
    deck.session.execute<boolean>("return window.__iconShot.complete && window.__iconShot.naturalWidth > 0"));
  return deck.session.execute<Icon[]>(`
    const image = window.__iconShot;
    const canvas = document.createElement("canvas");
    canvas.width = image.naturalWidth;
    canvas.height = image.naturalHeight;
    const context = canvas.getContext("2d", { willReadFrequently: true });
    context.drawImage(image, 0, 0);
    const scale = image.naturalWidth / window.innerWidth;
    const seen = {};
    const icons = [];
    for (const svg of document.querySelectorAll("svg.lucide")) {
      const owner = svg.closest("button, a, [role]");
      const label = owner ? (owner.getAttribute("aria-label") || owner.innerText || "").trim().split("\\n")[0] : "";
      const name = label + " " + svg.getAttribute("class");
      seen[name] = (seen[name] || 0) + 1;
      const box = svg.getBoundingClientRect();
      if (box.width === 0 || box.left < 0 || box.top < 0 || box.right > window.innerWidth || box.bottom > window.innerHeight) continue;
      const top = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
      if (!top || !(svg.contains(top) || top.contains(svg))) continue;
      const width = Math.round(box.width * scale);
      const height = Math.round(box.height * scale);
      const { data } = context.getImageData(Math.round(box.left * scale), Math.round(box.top * scale), width, height);
      const [r, g, b] = getComputedStyle(svg).color.match(/[\\d.]+/g).map(Number);
      const contrast = Math.abs(r - data[0]) + Math.abs(g - data[1]) + Math.abs(b - data[2]);
      let covered = 0;
      for (let i = 0; i < data.length; i += 4) {
        covered += Math.abs(data[i] - data[0]) + Math.abs(data[i + 1] - data[1]) + Math.abs(data[i + 2] - data[2]);
      }
      icons.push({ key: name + " #" + seen[name], width: box.width * scale, ink: covered / contrast / (width * height) });
    }
    return icons;
  `);
}

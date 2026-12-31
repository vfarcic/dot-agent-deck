// Renders every image of README.md: from desktop/, after `pnpm install` and
// `pnpm exec playwright install chromium`, run
//   node ../docs/develop/mobile-mockups/render.mjs [image-name ...]
import { createRequire } from "node:module";
import { writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const { chromium } = createRequire(path.join(here, "../../../desktop/package.json"))("@playwright/test");
const page_url = pathToFileURL(path.join(here, "mockups.html")).href;

const browser = await chromium.launch();
const page = await browser.newPage({ deviceScaleFactor: 2, viewport: { width: 1400, height: 1000 } });
page.on("pageerror", (error) => { console.error(error); process.exitCode = 1; });
await page.goto(page_url);
const wanted = process.argv.slice(2);
const names = (await page.evaluate(() => Object.keys(IMAGES))).filter((name) => wanted.length === 0 || wanted.includes(name));
for (const name of names) {
  await page.goto(`${page_url}?image=${name}`, { waitUntil: "load" });
  for (const frame of page.frames()) {
    await frame.evaluate(() => document.fonts.ready);
    // A line that is wider than its box would be cut in the image.
    const cut = await frame.evaluate(() => [...document.querySelectorAll(".phone *, .desk .confirm-dialog *, .desk .settings-active *")]
      .filter((node) => node.scrollWidth > node.clientWidth + 1 && node.clientWidth > 0 && getComputedStyle(node).display !== "inline")
      .map((node) => `${node.className || node.tagName}: ${node.textContent.slice(0, 50)}`));
    if (cut.length > 0) console.warn(`${name}: wider than its box:`, cut);
  }
  const png = await page.locator(".board, .desk, .tui").first().screenshot({ animations: "disabled" });
  // WebP, encoded by the browser itself: about a third of the PNG's size.
  const webp = await page.evaluate(async (data) => {
    const picture = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
    const canvas = Object.assign(document.createElement("canvas"), { width: picture.width, height: picture.height });
    canvas.getContext("2d").drawImage(picture, 0, 0);
    return canvas.toDataURL("image/webp", 0.9).split(",")[1];
  }, png.toString("base64"));
  await writeFile(path.join(here, "images", `${name}.webp`), Buffer.from(webp, "base64"));
  console.log(name);
}
await browser.close();

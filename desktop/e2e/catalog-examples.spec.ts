import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { expect, type Page } from "@playwright/test";
import { build } from "esbuild";
import { test } from "./support/load-budget";

/**
 * PRD #3038 — the examples `brief catalog --catalog-version 4` shows an agent,
 * read from the files the catalog prints and run with the libraries the app
 * bundles, under the policy the native view serves a page with. An agent
 * copies what it is shown, so a library update that breaks one is red here.
 */

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const read = (file: string) => readFileSync(path.join(root, file), "utf8");
const example = (name: string) => read(`src/catalog_examples/${name}`);
const ADDRESS = "https://page.invalid/";
const POLICY = `default-src 'none'; script-src 'unsafe-inline' ${ADDRESS}lib/; style-src 'unsafe-inline'; img-src data:; font-src data:; sandbox allow-scripts allow-forms`;

/** The bundled libraries by the name a page loads each under, from the app's own list. */
const LIBRARIES = new Map([...read("src/page_libraries.rs").matchAll(/package: "([^"]+)",\s+file: "([^"]+)",\s+global: "[^"]+",\s+dist: "([^"]+)"/g)]
  .map(([, name, file, dist]) => [file, `desktop/node_modules/${name}/${dist}`]));

type Sent = { type: string; id?: number; text?: string; decision?: string };
type Viewed = Window & { said: string[]; tell(told: unknown): void };
type Documents = { agentPageDocument(html: string, theme: unknown, version?: boolean): string };

/** Shows `html` as the native view would. Answers what went wrong in it, what it asked to send, and a way to answer that. */
async function show(view: Page, html: string) {
  const { outputFiles } = await build({ entryPoints: [path.join(root, "desktop/src/lib/agentPageDocument.ts")], bundle: true, write: false, format: "iife", globalName: "documents" });
  const maker = await view.context().newPage();
  await maker.goto("about:blank");
  await maker.evaluate(`${outputFiles[0].text}; window.documents = documents;`);
  const make = (html: string, version: boolean) => maker.evaluate(
    ([source, version]) => (window as unknown as { documents: Documents }).documents.agentPageDocument(source as string, { dark: false, vars: [["--deck-accent", "#336699"], ["--deck-text", "#111111"]] }, version as boolean),
    [html, version] as const,
  );
  const body = await make(html, false);
  let holds = html;
  const wrong: string[] = [];
  view.on("pageerror", (error) => wrong.push(error.message));
  view.on("console", (message) => { if (message.type() === "error") wrong.push(message.text()); });
  await view.addInitScript(() => {
    const hears: ((text: string) => void)[] = [];
    const said: string[] = [];
    Object.assign(window, { said, tell: (told: unknown) => { for (const hear of hears) hear(JSON.stringify(told)); } });
    Object.defineProperty(window, "ipc", { value: Object.freeze({ postMessage: (text: string) => said.push(text), listen: (hear: (text: string) => void) => hears.push(hear) }) });
  });
  await view.route(`${ADDRESS}**`, (route) => {
    const file = LIBRARIES.get(new URL(route.request().url()).pathname.replace(/^\/lib\//, ""));
    if (file !== undefined) return route.fulfill({ contentType: "text/javascript", body: read(file) });
    return new URL(route.request().url()).pathname === "/"
      ? route.fulfill({ contentType: "text/html", headers: { "content-security-policy": POLICY }, body })
      : route.fulfill({ status: 404, body: "" });
  });
  await view.goto(ADDRESS);
  return {
    wrong,
    asked: () => view.evaluate(() => (window as unknown as Viewed).said.map((text) => JSON.parse(text) as Sent).filter(({ type }) => type === "send")),
    answer: (told: unknown) => view.evaluate((told) => (window as unknown as Viewed).tell(told), told),
    /** The agent's next version of the page: the same one with `was` replaced, merged into the open page as the native view merges it. */
    async update(was: string, is: string) {
      const next = holds.replace(was, () => is);
      expect(next).not.toBe(holds);
      const told = { type: "page", before: await make(holds, true), html: await make(next, true) };
      holds = next;
      await view.evaluate((told) => (window as unknown as Viewed).tell(told), told);
    },
  };
}

/** The labels of the drawing in `selector`, once it takes up room. */
async function drawn(view: Page, selector: string, labels: string[]) {
  const svg = view.locator(`${selector} svg`);
  await expect(svg).toBeVisible();
  for (const label of labels) await expect(svg).toContainText(label);
  const box = await svg.boundingBox();
  expect(box!.width).toBeGreaterThan(50);
  expect(box!.height).toBeGreaterThan(10);
}

/** Has the agent send a version that replaces the element at `selector`, and not only what is in it. */
async function replaced(view: Page, selector: string, update: () => Promise<void>) {
  const old = await view.locator(selector).elementHandle();
  await update();
  expect(await old!.evaluate((element) => element.isConnected), `${selector} is another element`).toBe(false);
}

/// Scenario: open the catalog's form beside a diagram as an agent would send it. The diagram is drawn; typing 30 and pressing Send asks the deck to send exactly that answer under its decision, and the page then shows what came of it. The agent then changes the diagram and the form: the new diagram is drawn, and the new form sends too. A version with another element for the diagram draws in that one.
test("desktop/agent-page/033: the catalog's form beside a diagram draws and sends", async ({ page }) => {
  const shown = await show(page, example("form-and-diagram.html"));
  await drawn(page, "#flow", ["Write", "Archive", "Delete"]);
  await page.locator("#days").fill("30");
  await page.getByRole("button", { name: "Send" }).click();
  await expect.poll(shown.asked).toMatchObject([{ text: "Keep 30 days of logs", decision: "log-retention" }]);
  const [{ id }] = await shown.asked();
  await shown.answer({ type: "answer", id, status: "refused", reason: "The deck is busy." });
  await expect(page.locator("#said")).toHaveText("The deck is busy.");
  // A later version of the page, whose scripts are the same, changes both parts.
  await shown.update("Write --> Archive --> Delete", "Write --> Compress --> Drop");
  await drawn(page, "#flow", ["Write", "Compress", "Drop"]);
  await shown.update('value="14"', 'value="21"');
  await expect(page.locator("#days")).toHaveValue("21");
  await page.getByRole("button", { name: "Send" }).click();
  await expect.poll(shown.asked).toHaveLength(2);
  const again = (await shown.asked())[1];
  expect(again).toMatchObject({ text: "Keep 21 days of logs", decision: "log-retention" });
  await shown.answer({ type: "answer", id: again.id, status: "sent" });
  await expect(page.locator("#said")).toHaveText("Sent.");
  await replaced(page, "#flow", () => shown.update('<pre id="flow"', '<pre id="flow" style="margin:0"'));
  await drawn(page, "#flow", ["Write", "Compress", "Drop"]);
  expect(shown.wrong).toEqual([]);
});

/// Scenario: open the same page with a diagram Mermaid cannot read, and once more with a library name the app does not bundle. The page says there is no diagram in the first case, and in both the form still asks the deck to send its answer.
for (const [what, change] of [
  ["a diagram that cannot be read", (html: string) => html.replace("Write --> Archive", "Write --> --> [")],
  ["a library that is not there", (html: string) => html.replace("lib/mermaid.js", "lib/missing.js")],
] as const) {
  test(`desktop/agent-page/033: the catalog's form works beside ${what}`, async ({ page }) => {
    const html = change(example("form-and-diagram.html"));
    expect(html).not.toBe(example("form-and-diagram.html"));
    const shown = await show(page, html);
    if (html.includes("lib/mermaid.js")) await expect(page.locator("#flow")).toContainText("No diagram:");
    await page.getByRole("button", { name: "Send" }).click();
    await expect.poll(shown.asked).toMatchObject([{ text: "Keep 14 days of logs", decision: "log-retention" }]);
  });
}

/// Scenario: open the catalog's Mermaid, Chart.js and D3 examples, each on a page of its own. Each draws with the bundled library: the diagram's steps, ink on the chart's canvas, and a labelled bar for each job. The agent then sends other data with the same scripts, and each draws that; then a version with another element for the drawing, and each draws in the new one.
test("desktop/agent-page/033: the catalog's Mermaid example draws", async ({ page }) => {
  const shown = await show(page, example("mermaid.html"));
  await drawn(page, "#stages", ["Build", "Test", "Release"]);
  await shown.update("Build --> Test --> Release", "Plan --> Ship");
  await drawn(page, "#stages", ["Plan", "Ship"]);
  await expect(page.locator("#stages svg")).toHaveCount(1);
  await replaced(page, "#stages", () => shown.update('<pre id="stages"', '<pre id="stages" style="margin:0"'));
  await drawn(page, "#stages", ["Plan", "Ship"]);
  expect(shown.wrong).toEqual([]);
});

/// Scenario: label an arrow the way the catalog says to when the label has punctuation, with text that Mermaid otherwise reads as a shape. The diagram is drawn with the whole label.
test("desktop/agent-page/033: a diagram takes the quoted label the catalog tells agents to write", async ({ page }) => {
  const label = /`Build -->\|\\"([^"\\]+)\\"\| Test`/.exec(read("src/fleet_view.rs"))?.[1];
  expect(label, "the catalog shows a quoted label").toBeDefined();
  expect(label).toMatch(/[{}%/]/);
  const shown = await show(page, example("mermaid.html").replace("Build --> Test", `Build -->|"${label}"| Test`));
  await drawn(page, "#stages", ["Build", label!, "Release"]);
  expect(shown.wrong).toEqual([]);
});

/// Scenario: colour a step of the Mermaid example the way the catalog says to, in hex. The diagram is drawn with that colour.
test("desktop/agent-page/033: a diagram takes the colour the catalog tells agents to write", async ({ page }) => {
  const colour = /`(style Build fill:#[0-9a-f]+)`/.exec(read("src/fleet_view.rs"))![1];
  const shown = await show(page, example("mermaid.html").replace("Test --> Release", `Test --> Release; ${colour}`));
  await drawn(page, "#stages", ["Build", "Test", "Release"]);
  expect(await page.locator("#stages .node rect").first().evaluate((step) => getComputedStyle(step).fill)).toBe("rgb(204, 221, 238)");
  expect(shown.wrong).toEqual([]);
});

test("desktop/agent-page/033: the catalog's Chart.js example draws", async ({ page }) => {
  const shown = await show(page, example("chart.html"));
  const ink = () => page.locator("#runs").evaluate((canvas: HTMLCanvasElement) => {
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    let ink = 0;
    for (let at = 3; at < data.length; at += 4) if (data[at] > 0) ink += 1;
    return ink / (data.length / 4);
  });
  await expect.poll(ink).toBeGreaterThan(0.05);
  expect((await page.locator("#runs").boundingBox())!.height).toBeGreaterThan(200);
  const bars = () => page.evaluate(() => {
    const { data } = (window as unknown as { Chart: { getChart(id: string): { data: { datasets: { data: unknown }[] } } } }).Chart.getChart("runs");
    return data.datasets[0].data;
  });
  expect(await bars()).toEqual({ Mon: 4, Tue: 1 });
  const before = await page.locator("#runs").screenshot();
  await shown.update('"Tue": 1', '"Tue": 9, "Wed": 2');
  expect(await bars()).toEqual({ Mon: 4, Tue: 9, Wed: 2 });
  await expect.poll(async () => (await page.locator("#runs").screenshot()).equals(before)).toBe(false);
  await replaced(page, "#runs", () => shown.update("height:240px", "height:300px"));
  await expect.poll(ink).toBeGreaterThan(0.05);
  expect(await bars()).toEqual({ Mon: 4, Tue: 9, Wed: 2 });
  expect((await page.locator("#runs").boundingBox())!.height).toBeGreaterThan(260);
  // The new chart takes later data too.
  await shown.update('"Wed": 2', '"Wed": 5');
  expect(await bars()).toEqual({ Mon: 4, Tue: 9, Wed: 5 });
  expect(shown.wrong).toEqual([]);
});

test("desktop/agent-page/033: the catalog's D3 example draws", async ({ page }) => {
  const shown = await show(page, example("d3.html"));
  await expect(page.locator("#jobs text")).toHaveText(["build 12 min", "test 30 min"]);
  const widths = await page.locator("#jobs rect").evaluateAll((bars) => bars.map((bar) => bar.getBoundingClientRect().width));
  expect(widths.map(Math.round)).toEqual([80, 200]);
  await shown.update('"minutes": 12 }', '"minutes": 15 }, { "name": "lint", "minutes": 3 }');
  await expect(page.locator("#jobs text")).toHaveText(["build 15 min", "lint 3 min", "test 30 min"]);
  await expect(page.locator("#jobs rect")).toHaveCount(3);
  expect((await page.locator("#jobs").boundingBox())!.height).toBe(90);
  await replaced(page, "#jobs", () => shown.update('width="320"', 'width="400"'));
  await expect(page.locator("#jobs text")).toHaveText(["build 15 min", "lint 3 min", "test 30 min"]);
  expect((await page.locator("#jobs").boundingBox())!.width).toBe(400);
  expect(shown.wrong).toEqual([]);
});

/// Scenario: open the page of the view the catalog prints as its example, tick a third choice and submit; then clear them all and submit. The first asks the deck to send all three names in one answer, the second asks nothing and says what is missing.
test("desktop/agent-page/033: the catalog's example view sends several answers at once", async ({ page }) => {
  const view = JSON.parse(example("view.json")) as { updateComponents?: { components: { component: string; html?: string }[] } }[];
  const html = view.flatMap(({ updateComponents }) => updateComponents?.components ?? []).find(({ component }) => component === "ScriptPage")!.html!;
  const shown = await show(page, html);
  await page.getByLabel(/menu_005/).check();
  await page.getByRole("button", { name: "Fix these" }).click();
  await expect.poll(shown.asked).toMatchObject([{ text: "Fix the flaky tests login_002, sync_011, menu_005", decision: "flaky-tests" }]);
  const [{ id }] = await shown.asked();
  await shown.answer({ type: "answer", id, status: "sent" });
  await expect(page.locator("#said")).toHaveText("Sent.");
  for (const box of await page.getByRole("checkbox").all()) await box.uncheck();
  await page.getByRole("button", { name: "Fix these" }).click();
  await expect(page.locator("#said")).toHaveText("Choose at least one.");
  expect(await shown.asked()).toHaveLength(1);
  // The agent's next version asks about other tests: the whole form is a new element.
  await shown.update('<label><input type="checkbox" value="menu_005"> menu_005, failed 1 of 20 runs</label>', '<label><input type="checkbox" value="save_007"> save_007, failed 2 of 20 runs</label>');
  await page.getByLabel(/login_002/).uncheck();
  await page.getByLabel(/save_007/).check();
  await page.getByRole("button", { name: "Fix these" }).click();
  await expect.poll(shown.asked).toHaveLength(2);
  expect((await shown.asked())[1]).toMatchObject({ text: "Fix the flaky tests sync_011, save_007", decision: "flaky-tests" });
  expect(shown.wrong).toEqual([]);
});

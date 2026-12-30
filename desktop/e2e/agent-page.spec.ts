import path from "node:path";
import { fileURLToPath } from "node:url";

import { expect } from "@playwright/test";
import { build } from "esbuild";
import { test } from "./support/load-budget";

/**
 * PRD #3038 — the document the deck makes of a page with scripts, in the two
 * engine families it is drawn by: served under the policy and the sandbox the
 * native view serves it with, and told a new version as the view tells it.
 * jsdom has the same merge under test (`src/lib/agent-page-bridge.test.ts`), but
 * neither a policy, nor a caret, nor a script that a browser would run again.
 */

type Told = { type: "page"; before: string; html: string };
type Documents = { agentPageDocument(html: string, theme: unknown, version?: boolean): string };
type Viewed = Window & { said: string[]; tell(told: Told): void; runs: number; deck: { send(text: string): Promise<{ status: string }> } };

const source = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "src", "lib", "agentPageDocument.ts");
const ADDRESS = "https://page.invalid/";
const POLICY = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; sandbox allow-scripts allow-forms";

const page = (state: string) => `<!doctype html><title>Plan</title><section id="state"><p>${state}</p></section>
  <section id="ask"><textarea id="note"></textarea></section><div id="drawing"></div>
  <button id="stay" data-fleet-prompt="Ship it">Ship the other</button>
  <button id="go" data-fleet-prompt="Ship it">Ship</button>
  <script>window.runs = (window.runs || 0) + 1; document.getElementById("drawing").innerHTML = "<svg width='20' height='20'><rect width='20' height='20'/></svg>";</script>`;

/// Scenario: serve a page with scripts under the deck's policy, type half a sentence into it and tell it a new version with another state. The new state is shown, the typed text and the caret stay where they were, the script's drawing stays and the script has run once; of two buttons that send the same text, the one that is pressed reaches the deck by its name.
test("desktop/agent-page/027: a new version of a page with scripts keeps the caret, the drawing and its one run", async ({ page: view, context }) => {
  const { outputFiles } = await build({ entryPoints: [source], bundle: true, write: false, format: "iife", globalName: "documents" });
  const maker = await context.newPage();
  await maker.goto("about:blank");
  await maker.evaluate(`${outputFiles[0].text}; window.documents = documents;`);
  const make = (html: string, version: boolean) => maker.evaluate(
    ([html, version]) => (window as unknown as { documents: Documents }).documents.agentPageDocument(html as string, { dark: false, vars: [] }, version as boolean),
    [html, version] as const,
  );

  const blocked: string[] = [];
  view.on("console", (message) => { if (/Content.Security.Policy/i.test(message.text())) blocked.push(message.text()); });
  await view.addInitScript(() => {
    const hears: ((text: string) => void)[] = [];
    const said: string[] = [];
    Object.assign(window, { said, tell: (told: unknown) => { for (const hear of hears) hear(JSON.stringify(told)); } });
    Object.defineProperty(window, "ipc", { value: Object.freeze({ postMessage: (text: string) => said.push(text), listen: (hear: (text: string) => void) => hears.push(hear) }) });
  });
  const first = await make(page("Building"), false);
  await view.route(`${ADDRESS}**`, (route) => route.fulfill({ contentType: "text/html", headers: { "content-security-policy": POLICY }, body: first }));
  await view.goto(ADDRESS);

  const note = view.locator("#note");
  await note.click();
  await view.keyboard.type("half a thought");
  for (let back = 0; back < 7; back += 1) await view.keyboard.press("ArrowLeft");
  const [before, html] = [await make(page("Building"), true), await make(page("Ready"), true)];
  await view.evaluate((told) => (window as unknown as Viewed).tell(told as Told), { type: "page", before, html });

  await expect(view.locator("#state")).toHaveText("Ready");
  await view.keyboard.type("new ");
  await expect(note).toHaveValue("half a new thought");
  await expect(view.locator("#drawing rect")).toHaveCount(1);
  expect(await view.evaluate(() => (window as unknown as Viewed).runs)).toBe(1);
  await view.locator("#go").click();
  await expect.poll(() => view.evaluate(() => (window as unknown as Viewed).said.map((text) => JSON.parse(text) as Record<string, unknown>).filter(({ type }) => type === "send"))).toEqual([{ type: "send", text: "Ship it", key: "#go" }]);
  expect(blocked).toEqual([]);
});

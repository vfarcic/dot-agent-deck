// @vitest-environment node
import { fileURLToPath } from "node:url";
import { createServer, isFileLoadingAllowed } from "vite";
import { afterAll, beforeAll, expect, it } from "vitest";

const repo = fileURLToPath(new URL("..", import.meta.url));
let server;
let origin;

beforeAll(async () => {
  server = await createServer({
    configFile: fileURLToPath(new URL("vite.config.ts", import.meta.url)),
    root: fileURLToPath(new URL(".", import.meta.url)),
    logLevel: "silent",
    optimizeDeps: { noDiscovery: true },
    server: { host: "127.0.0.1", port: 0, strictPort: false, ws: false },
  });
  await server.listen();
  origin = `http://127.0.0.1:${server.httpServer.address().port}`;
});
afterAll(() => server?.close());

it("serves the app and the logo it imports from outside its directory", async () => {
  for (const path of ["mobile/src/App.tsx", "assets/brand/logo.svg"]) {
    expect((await fetch(`${origin}/@fs${repo}${path}`)).status, path).toBe(200);
  }
});

it("refuses the rest of the repository", async () => {
  for (const path of ["CLAUDE.md", "assets/brand/lockup-dark.svg", "desktop/package.json"]) {
    for (const query of ["", "?raw", "?url"]) {
      const response = await fetch(`${origin}/@fs${repo}${path}${query}`);
      expect(response.status, path + query).toBe(403);
    }
  }
  // Not in every checkout, so asked of the same check the server uses.
  expect(isFileLoadingAllowed(server.config, `${repo}.dot-agent-deck/notes.md`)).toBe(false);
  expect(isFileLoadingAllowed(server.config, `${repo}assets/brand/logo.svg`)).toBe(true);
});

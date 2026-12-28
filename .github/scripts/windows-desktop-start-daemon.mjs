// Presses "Start daemon" in the running DOT Deck window and waits until the
// deck is connected. For `windows-desktop-smoke.ps1`, which starts the app with
// WebView2's remote debugging on.
//
//   node windows-desktop-start-daemon.mjs <debugging port>

const port = Number(process.argv[2]);
const deadline = Date.now() + 90_000;
const pause = () => new Promise((resolve) => setTimeout(resolve, 300));

async function page() {
  for (;;) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const found = targets.find((target) => target.type === "page");
      if (found) return found.webSocketDebuggerUrl;
    } catch (error) {
      if (Date.now() > deadline) throw new Error(`no window answers on port ${port}: ${error}`);
    }
    if (Date.now() > deadline) throw new Error(`the app opened no window on port ${port}`);
    await pause();
  }
}

const socket = new WebSocket(await page());
await new Promise((resolve, reject) => {
  socket.onopen = resolve;
  socket.onerror = () => reject(new Error("the window refused the debugging connection"));
});
const pending = new Map();
let nextId = 0;
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  pending.get(message.id)?.(message);
  pending.delete(message.id);
};

async function evaluate(expression) {
  const id = ++nextId;
  const answer = new Promise((resolve) => pending.set(id, resolve));
  socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, returnByValue: true } }));
  const { result, error } = await answer;
  if (error || result.exceptionDetails) throw new Error(JSON.stringify(error ?? result.exceptionDetails));
  return result.result.value;
}

async function until(what, expression) {
  while (!(await evaluate(expression))) {
    if (Date.now() > deadline) {
      throw new Error(`not in time: ${what}. The window shows:\n${await evaluate("document.body.innerText")}`);
    }
    await pause();
  }
  console.log(`   ok: ${what}`);
}

/** Presses the enabled button labelled `label` inside `scope`; false while there is none. */
const press = (scope, label) => `(() => {
  const button = [...document.querySelectorAll(${JSON.stringify(`${scope} button`)})]
    .find((candidate) => candidate.textContent.trim() === ${JSON.stringify(label)} && !candidate.disabled);
  button?.click();
  return button !== undefined;
})()`;

try {
  await until("the window offers Start daemon, and it was pressed", press("main", "Start daemon"));
  await until("its confirmation was accepted", press("[role=alertdialog]", "Start daemon"));
  await until(
    "the dialog closed and the deck is connected",
    `document.querySelector("[role=alertdialog]") === null
      && document.querySelector('[data-testid="daemon-stop"]:not(:disabled)') !== null`,
  );
} catch (error) {
  console.error(String(error.message ?? error));
  process.exitCode = 1;
}
socket.close();

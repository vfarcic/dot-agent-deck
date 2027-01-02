// Uses the running DOT Deck window as a person would, by pressing its buttons, or
// asks the app what a test needs to know. For the Windows desktop scripts here,
// which start the app with WebView2's remote debugging on.
//
//   node windows-desktop-drive.mjs <debugging port> <command> [argument]
//
//   start-daemon         press Start daemon and wait until the deck is connected
//   start-pane <command> start a pane that runs <command>
//   console-pane <shell> start a pane that runs cmd or powershell, open it in the
//                        window at two sizes, and check that it shows what the
//                        shell wrote at its start each time, and that a right click
//                        in it is about its text; then end it
//   zoom <level>         save a zoom level in the settings
//   expect-zoom <level>  check the settings the app reads back
//   offers               check what the app offers: itself through its installer, and
//                        the separate CLI, not the one it carries
//   update <words>       press Upgrade for the app; it must succeed when <words> is
//                        empty, and otherwise fail with <words> in what it says
//   relaunch             press Relaunch
//   offers-nothing       check that this build says there are no Windows builds
//   keep-daemon          press Upgrade for the daemon, read what the question names,
//                        and answer Keep current daemon

const port = Number(process.argv[2]);
const command = process.argv[3];
const argument = process.argv[4];
const deadline = Date.now() + 240_000;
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

function send(method, params = {}) {
  const id = ++nextId;
  const answer = new Promise((resolve) => pending.set(id, resolve));
  socket.send(JSON.stringify({ id, method, params }));
  return answer;
}

async function evaluate(expression) {
  const { result, error } = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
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

/** Presses the enabled element with this test id; false while there is none. */
const pressId = (id) => `(() => {
  const button = document.querySelector(${JSON.stringify(`[data-testid="${id}"]:not(:disabled)`)});
  button?.click();
  return button !== null;
})()`;
const textOf = (id) => evaluate(`document.querySelector(${JSON.stringify(`[data-testid="${id}"]`)})?.innerText ?? ""`);
const shown = (id) => `document.querySelector(${JSON.stringify(`[data-testid="${id}"]`)}) !== null`;
const invoke = (name, args = {}) =>
  evaluate(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(name)}, ${JSON.stringify(args)})`);

function check(condition, what) {
  if (!condition) throw new Error(`not so: ${what}`);
  console.log(`   ok: ${what}`);
}

/**
 * Runs in the page before the app does. A terminal is drawn on a canvas, so its
 * text is read from xterm.js, which the app puts into a Map of its own.
 */
const captureTerminals = `(() => {
  const set = Map.prototype.set;
  const terminals = (window.__smokeTerminals = []);
  Map.prototype.set = function (key, value) {
    if (value?.element instanceof HTMLElement && typeof value.onData === "function") terminals.push(value);
    return set.call(this, key, value);
  };
})()`;
/** The text of the terminal on screen, or "" while there is none. */
const terminalText = `(() => {
  const terminal = window.__smokeTerminals?.findLast((candidate) => candidate.element.isConnected);
  if (!terminal) return "";
  const buffer = terminal.buffer.active;
  return Array.from({ length: buffer.length }, (_, row) => buffer.getLine(row).translateToString(true)).join("\\n").trimEnd();
})()`;
/** The app is given only System32 on its PATH, which PowerShell is not in. */
const programs = {
  cmd: "cmd",
  powershell: String.raw`${process.env.SystemRoot}\System32\WindowsPowerShell\v1.0\powershell.exe`,
};
/** What each shell writes at its start, and its prompt behind it. */
const shells = {
  cmd: /Microsoft Windows \[[^\]]+\][^]*\n[A-Z]:\\[^\n]*>$/,
  powershell: /Windows PowerShell[^]*\nPS [A-Z]:\\[^\n]*>$/,
};

const commands = {
  async "start-daemon"() {
    await until("the window offers Start daemon, and it was pressed", press("main", "Start daemon"));
    await until("its confirmation was accepted", press("[role=alertdialog]", "Start daemon"));
    await until(
      "the dialog closed and the deck is connected",
      `document.querySelector("[role=alertdialog]") === null
        && document.querySelector('[data-testid="daemon-stop"]:not(:disabled)') !== null`,
    );
  },
  async "start-pane"() {
    const { connection } = await invoke("desktop_get_snapshot");
    const action = { type: "start_agent", deckId: connection.deckId, command: argument, cwd: process.env.USERPROFILE, displayName: "update test" };
    const { ok, agentId } = await invoke("desktop_run_action", { action });
    check(ok && agentId, `a pane was started (${agentId})`);
  },
  async "console-pane"() {
    const connected = `document.querySelector('[data-testid="daemon-stop"]:not(:disabled)') !== null`;
    await send("Page.enable");
    await send("Page.addScriptToEvaluateOnNewDocument", { source: captureTerminals });
    await send("Page.reload");
    await until("the window was loaded again", `window.__smokeTerminals !== undefined && ${connected}`);

    const { connection } = await invoke("desktop_get_snapshot");
    const name = `smoke ${argument}`;
    const action = { type: "start_agent", deckId: connection.deckId, command: programs[argument], cwd: process.env.USERPROFILE, displayName: name };
    const { ok, agentId, agentIncarnation: incarnation } = await invoke("desktop_run_action", { action });
    check(ok && agentId, `a pane that runs ${argument} was started (${agentId})`);
    // Its shell has written all it writes by itself, at the size panes start with.
    await new Promise((resolve) => setTimeout(resolve, 5000));

    for (const [width, height] of [[1100, 760], [1400, 900]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      await until("the pane was opened", `(() => {
        const row = [...document.querySelectorAll("[role=row]")].find((candidate) => candidate.getAttribute("aria-label") === ${JSON.stringify(`Open ${name} agent`)});
        row?.click();
        return row !== undefined;
      })()`);
      const end = Date.now() + 20_000;
      let text = "";
      while (!shells[argument].test(text) && Date.now() < end) {
        await pause();
        text = await evaluate(terminalText);
      }
      check(shells[argument].test(text), `at ${width}x${height} it shows the shell's first lines and its prompt:\n${text}\n  `);
      if (width === 1100) await rightClick();
      await until("the pane was closed", `(() => {
        const button = document.querySelector('[data-testid="agent-pane-overlay"] [aria-label="Back to dashboard"]');
        button?.click();
        return button !== null;
      })()`);
      await until("the dashboard is back", `!(${shown("agent-pane-overlay")})`);
    }
    await send("Emulation.clearDeviceMetricsOverride");
    const ended = await invoke("desktop_run_action", { action: { type: "stop_agent", deckId: connection.deckId, agentId, incarnation } });
    check(ended.ok, "the pane was ended");
  },
  async zoom() {
    const { settings } = await invoke("desktop_get_settings");
    const changed = { ...settings, zoom: { ...settings.zoom, level: Number(argument) } };
    await invoke("desktop_set_settings", { settings: changed, base: settings });
    await commands["expect-zoom"]();
  },
  async "expect-zoom"() {
    const { settings } = await invoke("desktop_get_settings");
    check(settings.zoom.level === Number(argument), `the zoom level is ${settings.zoom.level}`);
  },
  async offers() {
    const { app, cli } = await invoke("desktop_self_upgrade_check");
    const said = (plan) => plan?.lines.map((line) => line.text).join(" ");
    check(app.action === "run-installer" && app.actionable, `the app is offered through its installer: ${said(app)}`);
    check(cli?.action === "replace-binary" && said(cli).includes(argument), `the CLI in ${argument} is offered: ${said(cli)}`);
  },
  async update() {
    await until("the window offers the update, and it was opened", pressId("self-upgrade-rail"));
    await until("Upgrade was pressed for the app", `document.querySelector('[data-testid="self-upgrade-confirm"][data-copy="app"]') !== null && ${pressId("self-upgrade-start")}`);
    await until("it finished", shown("self-upgrade-result-app"));
    const ok = await evaluate(`document.querySelector('[data-testid="self-upgrade-result-app"]').dataset.ok`);
    const said = (await textOf("self-upgrade-result-app")).replaceAll("\n", " ");
    console.log(`   it says: ${said}`);
    check(ok === String(!argument), `the update ${argument ? "failed" : "succeeded"}`);
    if (argument) check(said.includes(argument), `it says "${argument}"`);
    // The separate CLI comes next. It is left as it is.
    await until("the CLI's own upgrade was declined", `document.querySelector('[data-testid="self-upgrade-confirm"][data-copy="cli"]') !== null && ${pressId("self-upgrade-cancel")}`);
    await until("the dialog is done", shown("self-upgrade-close"));
    check((await evaluate(shown("self-upgrade-relaunch"))) === !argument, `Relaunch is ${argument ? "not " : ""}offered`);
    if (argument) await until("the dialog closed", `${pressId("self-upgrade-close")} || !(${shown("self-upgrade-dialog")})`);
  },
  async relaunch() {
    // The window goes away with the answer.
    socket.send(JSON.stringify({ id: ++nextId, method: "Runtime.evaluate", params: { expression: pressId("self-upgrade-relaunch") } }));
    await new Promise((resolve) => setTimeout(resolve, 1000));
  },
  async "offers-nothing"() {
    let answer;
    // It asks GitHub, which can refuse a runner for a while.
    for (let attempt = 1; !answer && attempt <= 5; attempt += 1) {
      try {
        answer = await invoke("desktop_self_upgrade_check");
      } catch (error) {
        console.log(`   no answer: ${error.message}`);
        await new Promise((resolve) => setTimeout(resolve, 5000));
      }
    }
    if (!answer) {
      console.log("   GitHub did not answer, so what this build offers was not seen");
      return;
    }
    const said = answer.app.lines.map((line) => line.text).join(" ");
    check(!answer.app.actionable && said.includes("No Windows builds of DOT Deck are published"), `a shipped build offers nothing: ${said}`);
  },
  async "keep-daemon"() {
    await until("the older daemon is offered the restart, and it was pressed", `${pressId("daemon-upgrade")} || ${pressId("overview-upgrade")}`);
    await until("Upgrade was confirmed", pressId("upgrade-start"));
    await until("it asks before it stops anything", shown("upgrade-decision"));
    const question = (await textOf("upgrade-decision")).replaceAll("\n", " ");
    check(question.includes("update test"), `the question names the pane: ${question}`);
    await until("Keep current daemon was pressed", pressId("upgrade-keep-current"));
    await until("the dialog says what happened", shown("upgrade-outcome"));
    console.log(`   it says: ${(await textOf("upgrade-outcome")).replaceAll("\n", " ")}`);
    await until("the dialog closed", pressId("upgrade-close"));
  },
};

/** Right-clicks into the open terminal while its program writes, and checks what the menu is about. */
async function rightClick() {
  const at = await evaluate(`(() => {
    const box = document.querySelector(".terminal-host").getBoundingClientRect();
    window.addEventListener("contextmenu", (event) => {
      window.__smokeMenu = { field: event.target.matches(".xterm-helper-textarea"), kept: !event.defaultPrevented };
      // The menu itself would wait for somebody.
      event.preventDefault();
    });
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  })()`);
  const mouse = { ...at, button: "right", clickCount: 1 };
  await send("Input.dispatchMouseEvent", { ...mouse, type: "mousePressed", buttons: 2 });
  // As output does, it moves the text field to where the program writes.
  await evaluate(`new Promise((resolve) => window.__smokeTerminals.findLast((candidate) => candidate.element.isConnected).write("\\x1b7\\x1b[H\\x1b8", resolve))`);
  await pause();
  await send("Input.dispatchMouseEvent", { ...mouse, type: "mouseReleased", buttons: 0 });
  await until("a right click in the terminal asked for a menu", "window.__smokeMenu !== undefined");
  const { field, kept } = await evaluate("window.__smokeMenu");
  check(field && kept, `the menu is the text field's, and is not held back (${field}, ${kept})`);
}

try {
  if (!commands[command]) throw new Error(`no such command: ${command}`);
  await commands[command]();
} catch (error) {
  console.error(String(error.message ?? error));
  if (command !== "relaunch") console.error(`The window shows:\n${await evaluate("document.body.innerText").catch(() => "nothing")}`);
  process.exitCode = 1;
}
socket.close();

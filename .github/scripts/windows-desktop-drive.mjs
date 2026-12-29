// Uses the running DOT Deck window as a person would, by pressing its buttons, or
// asks the app what a test needs to know. For the Windows desktop scripts here,
// which start the app with WebView2's remote debugging on.
//
//   node windows-desktop-drive.mjs <debugging port> <command> [argument]
//
//   start-daemon         press Start daemon and wait until the deck is connected
//   start-pane <command> start a pane that runs <command>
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

async function evaluate(expression) {
  const id = ++nextId;
  const answer = new Promise((resolve) => pending.set(id, resolve));
  socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, returnByValue: true, awaitPromise: true } }));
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

try {
  if (!commands[command]) throw new Error(`no such command: ${command}`);
  await commands[command]();
} catch (error) {
  console.error(String(error.message ?? error));
  if (command !== "relaunch") console.error(`The window shows:\n${await evaluate("document.body.innerText").catch(() => "nothing")}`);
  process.exitCode = 1;
}
socket.close();

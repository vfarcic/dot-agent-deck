// Issue #3099 — a click on a question's system notification, in the real
// window: the click arrives over the session bus, in the notification plugin's
// Rust half, which no browser or unit test reaches.

import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { startAgent, waitFor, withDeck } from "./harness.ts";
import { NotificationServer } from "./notification-server.ts";

/// Scenario: with the window showing the dashboard and two agents running, one
/// of them asks for a permission and nobody answers until the app sends its
/// notification. With another window in front, click the notification: the app's
/// window takes the focus and the pane of the agent that asked opens.
test("notification_001 clicking a question's notification brings the window forward on the agent that asked", async () => {
  const server = await NotificationServer.start();
  try {
    await withDeck("notification_001", { daemonFirst: true, env: { DBUS_SESSION_BUS_ADDRESS: server.address } }, async (deck) => {
      await deck.element('[data-testid="daemon-group"][data-deck-connected="yes"]', "the deck group to report connected");
      // The page's clock runs ahead, so the question is ten minutes old to the
      // app as soon as it arrives. The daemon's clock is untouched.
      await deck.session.execute("const real = Date.now.bind(Date); Date.now = () => real() + 11 * 60_000;");

      const payload = join(deck.sandbox, "permission.json");
      await writeFile(payload, JSON.stringify({
        session_id: "driver-3099", hook_event_name: "PermissionRequest", cwd: deck.project,
        tool_name: "Bash", tool_input: { command: "touch driver-probe" },
      }));
      const socket = deck.env.DOT_AGENT_DECK_ATTACH_SOCKET as string;
      await startAgent(socket, "bash --noprofile --norc", deck.project, "bystander");
      // The hook an installed Claude Code runs, which holds the question open.
      // It reports for the pane its agent runs in, so the agent has a pane id.
      await startAgent(socket, `bash -c '"${deck.env.DOT_AGENT_DECK_BINARY}" hook --agent claude-code < "${payload}"; exec sleep 600'`, deck.project, "asker", [["DOT_AGENT_DECK_PANE_ID", "driver-asker"]]);

      const notification = await waitFor("the question's notification", async () => server.posted[0]);
      assert.match(notification.summary, /^Question waiting 1\dm/);
      assert.match(notification.body, /^asker: /);

      // The control: until the click, the dashboard is all there is.
      assert.equal(await deck.session.find('[data-testid="agent-pane-overlay"]'), null);
      await deck.setWindowFocus(false);
      server.click(notification);

      await deck.textOf('[data-testid="agent-pane-overlay"]', (text) => text.includes("asker"), "the pane of the agent that asked");
      await waitFor("the window to take the focus", async () => deck.session.execute<boolean>("return document.hasFocus()"));
      assert.equal(server.posted.length, 1, "one question, one notification");
    });
  } finally {
    await server.stop();
  }
});

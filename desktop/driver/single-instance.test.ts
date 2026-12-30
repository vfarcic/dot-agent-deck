// Issue #3101 — starting the app while it already runs. Only this tier has two
// real processes and a display to ask which window is in front. The build it
// drives embeds its bundle, so it behaves as an installed app here, which a
// `tauri dev` build does not (`src-tauri/src/single_instance.rs`).

import assert from "node:assert/strict";
import { test } from "node:test";
import { waitFor, withDeck } from "./harness.ts";

/// Scenario: open the app, move the focus away from its window, and start the
/// app again. The second start opens no window and exits, and the window that
/// was already open comes to the front, still connected to its deck.
test("single_instance_001 a second start brings the running app's window to the front", async () => {
  await withDeck("single_instance_001", { daemonFirst: true, sessionBus: true }, async (deck) => {
    const connected = '[data-testid="daemon-group"][data-deck-connected="yes"]';
    await deck.element(connected, "the deck group to report connected");
    await deck.setWindowFocus(false);

    assert.deepEqual(await deck.startAppAgain(), { exitCode: 0 }, "the second start exits and opens no window of its own");

    await waitFor("the running app's window to take the focus", () =>
      deck.session.execute<boolean>("return document.hasFocus()"),
    );
    await deck.element(connected, "the running app's deck group to still report connected");
  });
});

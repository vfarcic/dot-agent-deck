import { expect, test } from "@playwright/test";

import { nextControl, pressLeavingFocus, previousControl } from "./support/host";
import { openOverview } from "./support/overview";
import { captureTerminals, paneScreen, typedIntoPane } from "./support/terminal";

/**
 * PRD #1223 M4/M5 — the New agent flow, end to end on the fixture bridge: from
 * the overview, through the one dialog's deck field, a directory browsed on the
 * chosen deck and the form below it, to the new agent's pane open over the
 * overview. There are no steps: every field is on screen at once (PRD #1223).
 *
 * The vitest tier drives each field against a fake runtime; what only this tier
 * has is the production bundle, a real keyboard delivering the picker's keys to
 * the element that has focus, and the fixture deck adding the agent to its
 * fleet entry the way a live deck's snapshot does — so the pane opening here is
 * the flow's own wait for the fleet, not a stub standing in for it.
 */

/** The remote deck of the `fleet` scenario (`FIXTURE_REMOTE_DAEMON_ID`), copied rather than imported for `support/overview.ts`'s reason. */
const REMOTE_DECK = "dev@build-box";

test.describe("the New agent flow", () => {
  /**
   * Scenario: on the four-deck fleet, click New agent in the overview's top
   * bar. Only the two connected decks are listed — the unreachable and
   * pending ones cannot take a new agent, so the dialog leaves them out
   * (PR #1451 round 3) — and choose the remote deck. Its home lists a project directory and an ordinary one; move
   * to the ordinary one with `j`, enter it with Enter, and use it with Space.
   * The form names the agent after the directory and prefills the daemon's
   * configured command; Start opens the new agent's pane over the overview,
   * where typing reaches the new agent's terminal with no click.
   */
  test("starts an agent in a browsed directory and opens its pane", async ({ page }) => {
    await captureTerminals(page);
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    // One surface: the daemon field, the directory panel and the form are all
    // there before anything is chosen, the form waiting for a directory.
    await expect(page.getByTestId("new-agent-deck-list")).toBeFocused();
    await expect(page.getByTestId("new-agent-directory-idle")).toBeVisible();
    await expect(page.getByTestId("new-agent-name")).toBeDisabled();
    await expect(page.getByTestId("new-agent-start")).toBeDisabled();
    const decks = page.getByTestId("new-agent-deck-list").getByRole("option");
    await expect(decks).toHaveCount(2);
    await expect(decks.and(page.locator("[aria-disabled='true']"))).toHaveCount(0);
    await expect(dialog).not.toContainText("No daemon is listening");

    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();

    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build");
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await expect(directories.getByTestId("new-agent-project-mark")).toHaveCount(1);
    await page.keyboard.press("j");
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/scratch");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch");
    await page.keyboard.press(" ");

    await expect(page.getByTestId("new-agent-name")).toBeFocused();
    await expect(page.getByTestId("new-agent-dir")).toHaveText("/home/build/scratch");
    await expect(page.getByTestId("new-agent-name")).toHaveValue("scratch");
    await expect(page.getByTestId("new-agent-command")).toHaveValue("claude --model opus");
    await page.getByTestId("new-agent-start").click();

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay).toHaveAttribute("aria-label", "Claude agent");
    await expect(dialog).toHaveCount(0);
    // Issue #2685 — the new agent's terminal has the keyboard: typing reaches
    // it with no click.
    expect(await typedIntoPane(page, overlay, "first prompt")).toBe("first prompt");
    await expect.poll(() => paneScreen(overlay)).toContain("first prompt");

    // The remote deck's group now lists it; closing the pane lands back on
    // the overview, where it is a row of that daemon and of no other. Escape
    // would be the agent's now, so the pane's own button closes it.
    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);
    const remoteGroup = page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`);
    await expect(remoteGroup.getByRole("row", { name: "Open scratch agent", exact: true })).toBeVisible();
  });

  /**
   * Scenario (PRD #1223 U4): start an agent in `scratch` on the remote deck and
   * close its pane. On the overview, press Stop on its row: a confirmation
   * names the agent and the daemon. Confirm it, and the agent leaves that daemon's
   * group — the fixture deck drops it the way a live deck's agent list does.
   */
  /** Scenario: Stops an agent it started from the overview, and the agent leaves the fleet. */
  test("stops an agent it started from the overview, and the agent leaves the fleet", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await page.keyboard.press("j");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch");
    await page.keyboard.press(" ");
    await page.getByTestId("new-agent-start").click();
    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);

    const remoteGroup = page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`);
    await expect(remoteGroup.getByRole("row", { name: "Open scratch agent", exact: true })).toBeVisible();
    await remoteGroup.getByRole("button", { name: "Close scratch agent", exact: true }).click();
    const confirm = page.getByRole("alertdialog");
    await expect(confirm).toContainText("Close scratch?");
    await expect(confirm).toContainText(REMOTE_DECK);
    await confirm.getByRole("button", { name: "Close agent" }).click();

    await expect(confirm).toHaveCount(0);
    await expect(remoteGroup.getByRole("row", { name: "Open scratch agent", exact: true })).toHaveCount(0);
  });

  /**
   * Scenario (PRD #1223 U4): launch `demo-loop` in `demo-project` on the remote
   * deck and close the start role's pane. On the overview, press Close on the
   * orchestration's card: the confirmation says it stops every role and names
   * planner and builder. Confirm it, and both roles leave that daemon's group.
   */
  test("closes an orchestration it launched, and every role leaves the fleet", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    await expect(page.getByTestId("new-agent-directory-list")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/demo-project");
    await page.keyboard.press(" ");
    await page.getByTestId("new-agent-mode-orch:demo-loop").click();
    await expect(page.getByTestId("new-agent-name")).toHaveValue("demo-project-orchestrator-1");
    await page.getByTestId("new-agent-start").click();
    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);

    const remoteGroup = page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`);
    await expect(remoteGroup.getByRole("row", { name: "Open planner agent", exact: true })).toBeVisible();
    await remoteGroup.getByRole("button", { name: "Close demo-project-orchestrator-1 orchestration" }).click();
    const confirm = page.getByRole("alertdialog");
    await expect(confirm).toContainText("This stops every role of this orchestration");
    await expect(confirm).toContainText("planner, builder");
    await confirm.getByRole("button", { name: "Close all 2 roles" }).click();

    await expect(confirm).toHaveCount(0);
    await expect(remoteGroup.getByRole("row", { name: "Open planner agent", exact: true })).toHaveCount(0);
    await expect(remoteGroup.getByRole("row", { name: "Open builder agent", exact: true })).toHaveCount(0);
  });

  /**
   * Scenario (PRD #1223 M7): on the fleet, open New agent and choose the
   * remote deck. Use its home directory
   * with Space. The Mode row offers the three authoring agents (`add a deck`
   * since issue #2663, which the fixture deck advertises); move to
   * `schedule` with the arrow keys, clear the prefilled Command and
   * Start. The blank Command resolves to the deck's default command rather than the daemon's
   * default shell, and the new authoring agent's pane opens over the overview.
   */
  test("starts an authoring agent with its blank Command resolved and opens its pane", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build");
    await expect(page.getByTestId("new-agent-directory-list")).toBeFocused();
    await page.keyboard.press(" ");

    await expect(page.getByTestId("new-agent-name")).toBeFocused();
    const modes = page.getByTestId("new-agent-modes").getByRole("button");
    await expect(modes).toHaveText(["dispatcher", "No mode", "schedule", "add a deck"]);
    await expect(page.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true");
    await page.getByTestId("new-agent-mode-none").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("new-agent-mode-schedule")).toBeFocused();
    await page.getByTestId("new-agent-command").fill("");
    await expect(page.getByTestId("new-agent-command")).toHaveAttribute("placeholder", "Empty starts claude --model opus");
    await page.getByTestId("new-agent-start").click();

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay).toHaveAttribute("aria-label", "Claude agent");
    await expect(dialog).toHaveCount(0);
  });

  /**
   * Scenario (PRD #1223 M6): on the fleet, open New agent and choose the
   * remote deck. Its home marks `demo-project` as a project; enter it and use
   * it. It is a git repository, so the Mode row opens on dispatcher, first,
   * with No mode one arrow key to its right (issue #2895) and `Orch:
   * demo-loop` after that; select it with the arrow keys and the Name becomes
   * `demo-project-orchestrator-1` while Command
   * disappears. Start launches the orchestration on that daemon: the START
   * role's pane opens over the overview, and back on the overview both roles
   * are rows of the remote deck.
   */
  test("launches an orchestration in a project directory and opens its start role's pane", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build");
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/demo-project");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/demo-project");
    await page.keyboard.press(" ");

    await expect(page.getByTestId("new-agent-name")).toBeFocused();
    await expect(page.getByTestId("new-agent-name")).toHaveValue("demo-project");
    const modes = page.getByTestId("new-agent-modes").getByRole("button");
    await expect(modes).toHaveText(["dispatcher", "No mode", "Orch: demo-loop", "schedule", "add a deck"]);
    await expect(page.getByTestId("new-agent-mode-dispatcher")).toHaveAttribute("aria-pressed", "true");
    await page.getByTestId("new-agent-mode-dispatcher").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("new-agent-mode-none")).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("new-agent-mode-orch:demo-loop")).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("new-agent-name")).toHaveValue("demo-project-orchestrator-1");
    await expect(page.getByTestId("new-agent-command")).toHaveCount(0);
    await page.getByTestId("new-agent-start").click();

    const overlay = page.getByTestId("agent-pane-overlay");
    await expect(overlay).toBeVisible();
    await expect(overlay).toHaveAttribute("aria-label", "Claude agent");
    await expect(dialog).toHaveCount(0);

    await overlay.getByRole("button", { name: "Back to dashboard" }).click();
    await expect(overlay).toHaveCount(0);
    const remoteGroup = page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`);
    await expect(remoteGroup.getByRole("row", { name: "Open planner agent", exact: true })).toBeVisible();
    await expect(remoteGroup.getByRole("row", { name: "Open builder agent", exact: true })).toBeVisible();
  });

  /**
   * Scenario (issue #1240): on the fleet, open New agent on the remote deck and
   * browse into `scratch/notes`. Its symlink `latest` is listed with a `link`
   * mark and its hidden `.drafts` is not; `.` in the list shows hidden
   * directories, keeping the cursor on `latest`, and Enter on the link lists
   * the directory it leads to.
   */
  test("lists a symlinked directory, shows hidden ones on demand and opens a link's target", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build");
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await page.keyboard.press("j");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch");
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/scratch/notes");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch/notes");

    await expect(directories.getByTestId("new-agent-link-mark")).toHaveCount(1);
    await expect(directories.locator("[data-path='/home/build/scratch/notes/.drafts']")).toHaveCount(0);
    await expect(page.getByTestId("new-agent-show-hidden")).not.toBeChecked();
    await page.keyboard.press(".");
    await expect(page.getByTestId("new-agent-show-hidden")).toBeChecked();
    await expect(directories.locator("[data-path='/home/build/scratch/notes/.drafts']")).toHaveCount(1);
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/demo-project");

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/demo-project");
  });

  /**
   * Scenario (PRD #1223 audit F2): on the fleet, open New agent on the remote
   * deck and browse into `scratch/twin-project`, whose config defines
   * `twin-loop` twice and `solo-loop` once. The Mode row shows both
   * `twin-loop` chips disabled after `solo-loop`, with a line saying to rename
   * one; the arrow keys go from No mode to `solo-loop` and past the namesakes.
   */
  test("shows a project's namesake orchestrations disabled with the reason", async ({ page }) => {
    await openOverview(page, "fleet");

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build");
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await page.keyboard.press("j");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch");
    await page.keyboard.press("j");
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/scratch/twin-project");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/scratch/twin-project");
    await page.keyboard.press(" ");

    await expect(page.getByTestId("new-agent-name")).toBeFocused();
    const modes = page.getByTestId("new-agent-modes").getByRole("button");
    await expect(modes).toHaveText(["dispatcher", "No mode", "Orch: solo-loop", "Orch: twin-loop", "Orch: twin-loop", "schedule", "add a deck"]);
    await expect(page.getByTestId("new-agent-mode-ambiguous-0")).toBeDisabled();
    await expect(page.getByTestId("new-agent-mode-ambiguous-1")).toBeDisabled();
    await expect(page.getByTestId("new-agent-orchestration-ambiguous")).toHaveText("This project defines more than one orchestration named twin-loop; rename one to activate it here.");
    await page.getByTestId("new-agent-mode-none").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("new-agent-mode-orch:solo-loop")).toHaveAttribute("aria-pressed", "true");
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("new-agent-mode-schedule")).toHaveAttribute("aria-pressed", "true");
  });

  /**
   * Scenario (PRD #1223 M6): with the remote deck playing one built for a
   * non-Unix platform, open the flow from its header, browse into
   * `demo-project` and use it. The deck cannot start a role with its configured
   * command, so no orchestration chip is offered and the form says why.
   */
  test("withholds orchestrations on a daemon that cannot start configured roles", async ({ page }) => {
    await page.goto(`/?fixture=1&state=fleet&nonunix=${encodeURIComponent(REMOTE_DECK)}`);
    await page.getByTestId("open-overview").click();
    // Opened from the daemon's header, the daemon is chosen and its home listed
    // with no key pressed; focus is already in the browser.
    await page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`).getByTestId("daemon-new-agent").click();
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await expect(directories.locator("[aria-selected='true']")).toHaveAttribute("data-path", "/home/build/demo-project");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("new-agent-current-path")).toHaveText("/home/build/demo-project");
    await page.keyboard.press(" ");

    await expect(page.getByTestId("new-agent-orchestrations-withheld")).toContainText("configured commands");
    await expect(page.getByTestId("new-agent-modes").getByRole("button")).toHaveText(["dispatcher", "No mode", "schedule", "add a deck"]);
  });

  /**
   * Scenario (PRD #1223 U1, PR #1451 round 3): with the remote deck playing a
   * daemon from before PRD #1223, it has no directory listing, and browsing is
   * the only way the flow chooses a directory. Its header offers no New agent;
   * opened from the top bar, the daemon field does not list it at all, nor
   * shows its reason. The local deck — the one eligible deck, so chosen on
   * open — still lists its home.
   */
  test("leaves a daemon without the listing verb out of the daemon field", async ({ page }) => {
    await page.goto(`/?fixture=1&state=fleet&older=${encodeURIComponent(REMOTE_DECK)}`);
    await page.getByTestId("open-overview").click();
    await expect(page.locator(`[data-testid="daemon-group"][data-daemon-id="${REMOTE_DECK}"]`).getByTestId("daemon-new-agent")).toHaveCount(0);

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    await expect(page.getByTestId("new-agent-directory-list")).toBeFocused();
    await expect(page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`)).toHaveCount(0);
    await expect(page.getByTestId("new-agent-deck-list").getByRole("option")).toHaveCount(1);
    await expect(dialog).not.toContainText("too old to let this app browse its folders");
    await expect(page.getByTestId("new-agent-deck-list").locator("[data-chosen='true']")).toHaveCount(1);
    await expect(page.getByTestId("new-agent-path")).toHaveCount(0);
  });

  /**
   * Scenario (PR #1451 round 3, change 6): the only daemon is older than this
   * app, so the app refused it. The overview shows it with its full
   * explanation and buttons. Open New agent: the daemon field says in one
   * line that no daemon can take a new agent — no list, none of the
   * explanation, none of its buttons — and Start stays disabled. Close it and
   * the overview's explanation is still there.
   */
  test("shows no unusable daemon in the dialog, only a line saying none can take one", async ({ page }) => {
    await page.goto("/?fixture=1&state=error");
    // Not `selectOverview`: it waits for an agent table, and a refused daemon
    // has none — its group is the explanation instead.
    await page.getByTestId("open-overview").click();
    const note = page.getByTestId("overview-incompatible");
    await expect(note).toContainText("This daemon is older than this app");
    await expect(note.getByRole("button", { name: "Reconnect" })).toBeVisible();

    await page.getByTestId("overview-new-agent").click();
    const dialog = page.getByTestId("new-agent-dialog");
    await expect(page.getByTestId("new-agent-no-deck")).toHaveText("No daemon can take a new agent now.");
    await expect(dialog.getByRole("option")).toHaveCount(0);
    await expect(dialog).not.toContainText("older than this app");
    await expect(dialog.getByRole("button", { name: /reconnect|connect anyway|replace daemon/i })).toHaveCount(0);
    await expect(page.getByTestId("new-agent-start")).toBeDisabled();

    await page.getByRole("button", { name: "Close new agent" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(note).toContainText("This daemon is older than this app");
    await expect(note.getByRole("button", { name: "Reconnect" })).toBeVisible();
  });

  /**
   * Scenario (PRD #1223): open New agent from the top
   * bar and choose the remote deck by clicking it. Focus moves to its listing
   * without a Next; Space uses the home directory and focus moves on to Name.
   * Typing a `q` there types it — `q` closes only from the browser — and
   * Shift+Tab walks back up through Mode into the browser — there is no Agent
   * picker between them any more (PRD #1223). There,
   * `q` closes the dialog and focus returns to the button that opened it. In
   * WebKit on macOS, which neither focuses a button on click nor tabs to one,
   * the button is pressed from the keyboard and Shift+Option+Tab walks back
   * (`e2e/support/host.ts`, issue #2277).
   */
  test("moves focus field by field and scopes q to the browser", async ({ page }) => {
    await openOverview(page, "fleet");

    const opener = page.getByTestId("overview-new-agent");
    await pressLeavingFocus(page, opener);
    const dialog = page.getByTestId("new-agent-dialog");
    await page.getByTestId("new-agent-deck-list").locator(`[data-deck-id="${REMOTE_DECK}"]`).click();
    const directories = page.getByTestId("new-agent-directory-list");
    await expect(directories).toBeFocused();
    await page.keyboard.press(" ");

    const name = page.getByTestId("new-agent-name");
    await expect(name).toBeFocused();
    await expect(name).toHaveValue("build");
    await page.keyboard.press("q");
    await expect(name).toHaveValue("buildq");
    await expect(dialog).toBeVisible();

    await expect(page.getByTestId("new-agent-agent")).toHaveCount(0);
    await page.keyboard.press(previousControl(page));
    await expect(page.getByTestId("new-agent-modes").locator(":focus")).toHaveCount(1);
    await directories.focus();
    await page.keyboard.press("q");
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });

  /**
   * `aria-modal="true"` made true for this dialog, in the only tier that can
   * tell — the sibling of `agent-pane-modal.spec.ts`, which says the same for
   * the pane and explains why the claim is a security one there.
   *
   * Greptile's review of PR #1235 found the dialog declaring itself modal while
   * Tab still walked into the overview behind it, and nothing giving focus back
   * to the button that opened it. The fix reuses `useInertBackground` rather
   * than adding a keyboard-only trap, so the vitest tier can assert that the
   * marking happens and can assert nothing about what `inert` DOES: jsdom
   * implements no focus semantics for it. Both directions are pressed here,
   * because a trap that contains Tab and leaks Shift+Tab is still a leak.
   *
   * Scenario: open New agent from the overview's top bar, then press Tab
   * fifteen times and Shift+Tab fifteen times. Focus never lands on a control
   * outside the dialog — not the column picker, not
   * Refresh, not a daemon group's own New agent — the overview behind is inert
   * rather than merely unfocused, and Esc gives the screen back and returns
   * focus to the button that opened the dialog. In WebKit on macOS, which
   * neither focuses a button on click nor tabs to one, the button is pressed
   * from the keyboard and the walk uses Option+Tab (`e2e/support/host.ts`,
   * issue #2277).
   */
  test("contains Tab inside the dialog and gives focus back to its opener", async ({ page }) => {
    await openOverview(page, "fleet");

    const opener = page.getByTestId("overview-new-agent");
    const refresh = page.getByTestId("overview-refresh");
    await expect(refresh).toBeVisible();
    expect(await refresh.evaluate((node) => node.closest("[inert]") !== null)).toBe(false);

    await pressLeavingFocus(page, opener);
    const flow = page.getByTestId("new-agent-dialog");
    await expect(flow).toBeVisible();
    expect(await flow.evaluate((node) => node.contains(document.activeElement))).toBe(true);

    const escaped = async () => flow.evaluate((node) => {
      const active = document.activeElement;
      // `<body>` is where a browser parks focus when it wraps past the last tab
      // stop, and it is not a control — only a real element outside the dialog
      // would be an escape.
      if (active === null || active === document.body || node.contains(active)) return null;
      return active.getAttribute("data-testid") ?? active.tagName;
    });

    for (let press = 0; press < 15; press += 1) {
      await page.keyboard.press(nextControl(page));
      expect(await escaped(), `Tab #${press + 1} left the dialog`).toBeNull();
    }
    for (let press = 0; press < 15; press += 1) {
      await page.keyboard.press(previousControl(page));
      expect(await escaped(), `Shift+Tab #${press + 1} left the dialog`).toBeNull();
    }

    // Not merely unfocused: inert takes the background out of hit testing too,
    // so the overview cannot be clicked through the backdrop either.
    expect(await refresh.evaluate((node) => node.closest("[inert]") !== null)).toBe(true);

    await page.keyboard.press("Escape");
    await expect(flow).toHaveCount(0);
    expect(await refresh.evaluate((node) => node.closest("[inert]") !== null)).toBe(false);
    await expect(opener).toBeFocused();
  });
});

test.describe("Start again (PRD #2662 M9h)", () => {
  /** Scenario: a team's orchestrator did not start. In a wide window, the smallest one and a narrow one, its row shows Start again whole; `t` on it opens New agent over the Dashboard with the task it was given and the cursor in it, and Enter reviews it. */
  test("a team that did not start is started again from its row", async ({ page }) => {
    for (const [width, height] of [[1600, 1000], [1024, 680], [420, 700]]) {
      await page.setViewportSize({ width, height });
      await page.goto("/?fixture=1&state=docs&substrate=1&substrate-team=start-failed");
      const again = page.getByTestId("overview-ended-role").getByRole("button", { name: "Start again" });
      await again.scrollIntoViewIfNeeded();
      await expect(again).toBeInViewport({ ratio: 1 });
      await again.focus();
      await page.keyboard.press("t");
      await expect(page.getByTestId("new-agent-task")).toBeFocused();
      await expect(page.getByTestId("new-agent-task")).toHaveValue("Fix the build.");
      await page.keyboard.press("Enter");
      await expect(page.getByTestId("repository-review-closes")).toContainText("The team that did not start is closed");
    }
  });

  /** Scenario: an agent ran out of memory and its pane is open. `t` opens New agent over the pane, which says at what it was stopped and has twice that typed in, whole in a wide window and a narrow one; its review says that the stopped agent is closed. */
  test("an agent that ran out of memory is started again larger from its pane", async ({ page }) => {
    for (const [width, height] of [[1600, 1000], [420, 700]]) {
      await page.setViewportSize({ width, height });
      await page.goto("/?fixture=1&state=docs&substrate=out-of-memory");
      await page.getByTestId("overview-new-agent").click();
      await page.getByTestId("new-agent-repository").fill("https://github.com/acme/widgets");
      await page.getByTestId("new-agent-command").fill("claude");
      await page.getByTestId("new-agent-start").click();
      await expect(page.getByTestId("repository-review")).toHaveAttribute("data-keys-ready", "true");
      // The narrow window shows part of the review, and Start waits for its end.
      await page.getByTestId("repository-review-body").evaluate((body) => body.scrollTo(0, body.scrollHeight));
      await expect(page.getByTestId("repository-review").getByRole("button", { name: "Start" })).toBeEnabled();
      await page.keyboard.press("s");
      await expect(page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Start again larger" })).toBeInViewport({ ratio: 1 });
      await page.keyboard.press("t");
      const note = page.getByTestId("new-agent-stopped-note");
      await expect(note).toHaveText("It was stopped at 8Gi. Suggested: 16Gi.");
      await expect(note).toBeInViewport({ ratio: 1 });
      await expect(page.getByTestId("new-agent-memory")).toHaveValue("16Gi");
      await page.keyboard.press("Enter");
      await expect(page.getByTestId("repository-review-closes")).toContainText("The agent that was stopped is closed.");
    }
  });

  /** Scenario: type an image for a team in New agent, in a wide window and a narrow one. The field takes the form's width with where the image comes from under it, and the review shows the image whole. */
  test("an image is typed, reviewed and shown", async ({ page }) => {
    const image = `registry.example.com/acme/mine@sha256:${"0f1e2d3c".repeat(8)}`;
    for (const [width, height] of [[1600, 1000], [420, 700]]) {
      await page.setViewportSize({ width, height });
      await page.goto("/?fixture=1&state=docs&substrate=1");
      await page.getByTestId("overview-new-agent").click();
      await page.getByTestId("new-agent-repository").fill("https://github.com/acme/widgets");
      await page.getByTestId("new-agent-team").check();
      const [field, source, whole] = ["new-agent-image", "new-agent-image-source", "new-agent-repository"].map((id) => page.getByTestId(id));
      await expect(field).toHaveAttribute("placeholder", "each agent: the project file's, or the deck's default");
      expect((await field.boundingBox())?.width).toBe((await whole.boundingBox())?.width);
      await field.fill(image);
      await expect(source).toHaveText("for each agent");
      await page.getByTestId("new-agent-start").click();
      const roles = page.getByTestId("repository-review-role");
      await expect(roles).toHaveCount(2);
      for (const role of await roles.all()) await expect(role).toContainText(`${image} (given for this start)`);
      expect(await page.getByTestId("repository-review-body").evaluate((body) => body.scrollWidth <= body.clientWidth)).toBe(true);
    }
  });

  /** Scenario: one agent did not start and its pane is open, where the keyboard is after the start. `t` opens New agent over the pane, filled in with its command, and typing `t` there types it. */
  test("t in the pane of an agent that did not start opens the filled-in form", async ({ page }) => {
    await page.goto("/?fixture=1&state=docs&substrate=start-failed");
    await page.getByTestId("overview-new-agent").click();
    await page.getByTestId("new-agent-repository").fill("https://github.com/acme/widgets");
    await page.getByTestId("new-agent-command").fill("claude");
    await page.getByTestId("new-agent-start").click();
    await expect(page.getByTestId("repository-review")).toHaveAttribute("data-keys-ready", "true");
    // The window shows part of the review, and Start waits for its end.
    await page.getByTestId("repository-review-body").evaluate((body) => body.scrollTo(0, body.scrollHeight));
    await expect(page.getByTestId("repository-review").getByRole("button", { name: "Start" })).toBeEnabled();
    await page.keyboard.press("s");
    await expect(page.getByTestId("agent-pane-overlay").getByRole("button", { name: "Start again" })).toBeVisible();
    await page.keyboard.press("t");
    const command = page.getByTestId("new-agent-command");
    await expect(command).toBeFocused();
    await expect(command).toHaveValue("claude");
    await page.keyboard.press("t");
    await expect(command).toHaveValue("claudet");
    await expect(page.getByTestId("new-agent-dialog")).toHaveCount(1);
  });
});

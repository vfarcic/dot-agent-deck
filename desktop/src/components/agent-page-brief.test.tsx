import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import type { AgentPageEvent, AgentPageNative } from "../lib/agentPage";
import { FleetControlUnanswered } from "../lib/bridge";
import { boundAgentKey } from "../lib/agentKey";
import { ConfirmDialog } from "./ConfirmDialog";
import { AgentPermissionDialog } from "./AgentPermissionDialog";
import { SelfUpgradeDialog } from "./SelfUpgradeDialog";
import { NewAgentDialog } from "./NewAgentDialog";
import { InterruptedWorkDialog } from "./InterruptedWork";
import { UpgradeAllDialog } from "./UpgradeAllDialog";
import { UpgradeDialog } from "./UpgradeDialog";
import { ProjectTrustDialog } from "./ProjectTrustDialog";
import { AddDeckDialog } from "./AddDeck";
import { StarPromptDialog } from "./StarPromptDialog";
import { StartupNoticeDialog } from "./StartupNoticeDialog";
import { AntigravityNoticeDialog } from "./AntigravityNoticeDialog";
import { WhatsNewDialog } from "./WhatsNewDialog";
import { createFleetPressStore } from "../lib/fleetPresses";
import { pageRoom } from "../test/agentPage";
import { BriefShell, briefRuntime, visitBrief } from "../test/briefView";
import { DECK, fleetViews, messagesWith, type FleetViews } from "../test/fleetView";

const pages = vi.hoisted(() => ({
  listeners: new Set<(event: AgentPageEvent) => void>(),
  native: { open: vi.fn(), setBounds: vi.fn(), setVisible: vi.fn(), close: vi.fn(), subscribe: vi.fn(), tell: vi.fn(), update: vi.fn(), focus: vi.fn() },
}));
vi.mock("../lib/agentPageNative", () => ({ createAgentPageNative: () => pages.native as unknown as AgentPageNative }));

const FORM = '<section id="ask"><input id="typed"></section><button id="ship" data-fleet-prompt="Ship it" data-fleet-decision="release">Ship</button><script>/* a form */</script>';
const delivery = (requestId: string, text: string, state: "queued" | "uncertain" | "delivered" = "uncertain") => ({ requestId, sourceComponentId: "page", text, sentAt: new Date().toISOString(), revision: 7, messageId: `t-${requestId}`, state, route: "typed", typedState: state === "uncertain" ? "unconfirmed" : state === "delivered" ? "delivered" : "waiting" });

beforeEach(pageRoom);
beforeEach(() => {
  vi.clearAllMocks();
  pages.listeners.clear();
  let serial = 0;
  for (const call of Object.values(pages.native)) call.mockResolvedValue(undefined);
  pages.native.open.mockImplementation(async () => `v${++serial}`);
  pages.native.update.mockResolvedValue(true);
  pages.native.subscribe.mockImplementation(async (listener: (event: AgentPageEvent) => void) => { pages.listeners.add(listener); return () => { pages.listeners.delete(listener); }; });
  window.localStorage.clear();
  vi.stubGlobal("matchMedia", vi.fn((media: string) => ({ matches: false, media, addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn() })));
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal("isTauri", true);
});
afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(20); });

/** The Brief of an agent whose view is `components`, with a page's scripts able to speak. */
async function brief(components: Record<string, unknown>[] = [{ id: "page", component: "ScriptPage", html: FORM }], send = vi.fn(async (_control: { text: string }): Promise<unknown> => ({ messageId: "m-form" })), initial: Partial<FleetViews["dispatchers"][number]> & { approval?: boolean; typedPresses?: boolean; incarnation?: string } = {}) {
  vi.useFakeTimers();
  /* As in the app, the presses outlive the views. */
  let fleetPresses = createFleetPressStore();
  const openWebPage = vi.fn(async (_address: string): Promise<string | undefined> => undefined);
  const openGithubPage = vi.fn(async (_address: string): Promise<string | undefined> => undefined);
  let row = initial;
  const runtimeOf = (list: Record<string, unknown>[], revision: number) => {
    const views = fleetViews(messagesWith(list as never));
    Object.assign(views.dispatchers[0], row);
    Object.assign(views.dispatchers[0].view!, { catalogVersion: 4, revision, viewId: `view-${revision}` });
    const runtime = Object.assign(briefRuntime(views), { mode: "live", sendFleetControl: send, fleetPresses, openWebPage, openGithubPage, typedPressStatus: vi.fn(async () => ({ outcome: "unknown" as const })), denyTrustRequest: vi.fn(async () => undefined) });
    if (row.agentId) for (const deck of [runtime.snapshot, ...runtime.fleet]) deck.agents = deck.agents.map((agent, at) => at === 0 ? { ...agent, id: row.agentId!, displayName: row.name ?? "Fleet dispatcher" } : agent);
    if (row.incarnation) {
      for (const deck of [runtime.snapshot, ...runtime.fleet]) {
        deck.connection = { ...deck.connection, incarnation: row.incarnation };
        deck.agents = deck.agents.map(agent => ({ ...agent, incarnation: row.incarnation }));
      }
      runtime.briefViews = Object.fromEntries(Object.values(runtime.briefViews).map(value => [boundAgentKey({ deckId: DECK, agentId: value.agentId, incarnation: row.incarnation }), value]));
    }
    if (row.approval) for (const deck of [runtime.snapshot, ...runtime.fleet]) Object.assign(deck.connection, { trustRequests: [{ id: 3, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch" }] });
    return runtime;
  };
  let drawn = render(<BriefShell runtime={runtimeOf(components, 7)} />);
  fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
  await settle();
  const question = () => screen.queryByRole("dialog", { name: /asks to/ });
  return {
    send, question, openWebPage, openGithubPage,
    async next(list: Record<string, unknown>[], revision: number, patch: typeof initial = {}) { row = { ...row, ...patch }; drawn.rerender(<BriefShell runtime={runtimeOf(list, revision)} />); await settle(); },
    async restart(patch: typeof initial, list = components) {
      drawn.unmount(); await settle();
      fleetPresses = createFleetPressStore(); row = { ...row, ...patch };
      drawn = render(<BriefShell runtime={runtimeOf(list, 7)} />);
      fireEvent.click(screen.getByRole("tab", { name: "Brief" })); await settle();
    },
    async says(message: Record<string, unknown>) {
      await act(async () => { for (const listener of [...pages.listeners]) listener({ pageId: `v${pages.native.open.mock.calls.length}`, kind: "message", message: JSON.stringify(message) }); });
      await settle();
    },
    async press(name: string) {
      await act(async () => { await vi.advanceTimersByTimeAsync(600); });
      await act(async () => { fireEvent.click(within(question()!).getByRole("button", { name })); });
      await settle();
    },
    answers: () => pages.native.tell.mock.calls.map(([, told]) => told as { type: string; status?: string; reason?: string }).filter(({ type }) => type === "answer"),
    shown: () => pages.native.setVisible.mock.calls.at(-1)?.[1] as boolean | undefined,
    async event(event: AgentPageEvent) { await act(async () => { for (const listener of [...pages.listeners]) listener(event); }); await settle(); },
  };
}

function Covering() {
  const ref = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.dialog);
  return <div ref={ref} role="dialog" aria-label="An app dialog" />;
}

const DIALOGS = ["AgentPermission", "SelfUpgrade", "NewAgent", "InterruptedWork", "UpgradeAll", "Upgrade", "ProjectTrust", "AddDeck", "StarPrompt", "StartupNotice", "Confirm", "AntigravityNotice", "WhatsNew"] as const;
function appDialog(name: typeof DIALOGS[number]) {
  const close = vi.fn();
  const unavailable = async (): Promise<never> => { throw new Error("this fixture offers no action"); };
  const runtime = Object.assign(briefRuntime(), {
    listDirectories: vi.fn(async () => ({ kind: "listing" as const, path: "/fleet", displayPath: "/fleet", entries: [], truncated: false })),
    newAgentOptions: vi.fn(async () => ({ kind: "deck" as const, agents: [], authoringKinds: [] })),
  });
  switch (name) {
    case "AgentPermission": return <AgentPermissionDialog request={{ requestId: "0a".repeat(16), key: "stop-deck", paneId: "pane", paneName: "coder", folder: "/fleet", askedAt: new Date().toISOString() }} onAnswer={close} onDismiss={close} />;
    case "SelfUpgrade": return <SelfUpgradeDialog check={{ checkId: 1, latest: "1.0.0", updateAvailable: false, notice: null, installed: null, app: { copy: "app", label: "DOT Deck", headline: "Up to date", current: "1.0.0", latest: "1.0.0", action: "up-to-date", actionable: false, confirmQuestion: null, provenance: { checked: true, reason: null }, lines: [] }, cli: null, recheckAfterSecs: 3600 }} api={{ check: unavailable, run: unavailable, relaunch: unavailable }} copies={["app"]} onClose={close} />;
    case "NewAgent": return <NewAgentDialog runtime={runtime} onClose={close} onAppeared={close} onNotAppeared={close} />;
    case "InterruptedWork": return <InterruptedWorkDialog deckLabel="Local daemon" deck={{ instance: "process-a", list: { items: [] } }} target={{ deckId: DECK, instance: "process-a" }} runtime={{ decks: {}, hidden: () => false, hide: close, reveal: close, refresh: unavailable, show: unavailable, reclaim: unavailable, dismiss: unavailable, restore: unavailable, startOver: unavailable, busy: () => false, openDialog: () => true, closeDialog: close }} />;
    case "UpgradeAll": return <UpgradeAllDialog runtime={{}} onClose={close} />;
    case "Upgrade": return <UpgradeDialog target={{ deckId: DECK, deckName: "Local daemon", kind: "upgrade", offer: { kind: "offered", from: "1.0.0", to: "1.1.0" } }} runtime={{}} onClose={close} />;
    case "ProjectTrust": return <ProjectTrustDialog review={{ id: 1, target: { deckId: DECK, path: "/fleet", orchestration: "team" }, view: { project: "/fleet", orchestration: "team", state: "never_approved", roles: [{ name: "coder", command: "claude", start: true, clear: false }], removedRoles: [], digest: "ab12" }, start: close, busy: false }} onApprove={close} onCancel={close} />;
    case "AddDeck": return <AddDeckDialog runtime={runtime} onClose={close} />;
    case "StarPrompt": return <StarPromptDialog onChoose={close} />;
    case "StartupNotice": return <StartupNoticeDialog blocks={[{ type: "code", text: "A startup notice" }]} onClose={close} onOpenLink={close} />;
    case "Confirm": return <ConfirmDialog state={{ title: "A confirmation", body: "Check the action", label: "Continue", busyLabel: "Waiting", action: unavailable }} onClose={close} />;
    case "AntigravityNotice": return <AntigravityNoticeDialog onChoose={close} />;
    case "WhatsNew": return <WhatsNewDialog notes={{ running: "1.0.0", since: null, releases: [] }} onDismiss={close} />;
  }
}

describe("desktop/agent-page — a page with scripts in the Brief", () => {
  /// Scenario: a scripted Brief is open when each app dialog named by the connection plan is mounted. Its shared overlay registration hides the native page; removing that actual dialog shows the same page again without reopening it.
  it.each(DIALOGS)("hides the connected native page under the actual %s dialog", async name => {
    const app = await brief();
    expect(app.shown()).toBe(true);
    const dialog = render(appDialog(name)); await settle();
    expect(app.shown(), `${name} must register above the agent pane`).toBe(false);
    dialog.unmount(); await settle();
    expect(app.shown()).toBe(true);
    expect(pages.native.open).toHaveBeenCalledTimes(1);
  });
  /// Scenario: a form in a page asks to send a typed text. Nothing goes out until the user presses Send in the deck's question; then exactly that text goes to the page's agent, and the page hears that it was sent.
  it.each(["typed", "inbox"])("sends a form's text once the user confirms it (%s receipt)", async (route) => {
    const app = await brief(undefined, undefined, { typedPresses: true });
    await app.says({ type: "send", id: 1, text: "Roll out to 10%", decision: "share" });
    expect(app.question()!.textContent).toContain("Roll out to 10%");
    expect(app.send).not.toHaveBeenCalled();
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(1);
    expect(app.send.mock.calls[0][0]).toMatchObject({ text: "Roll out to 10%", sourceComponentId: "page", viewId: "view-7" });
    expect(app.answers()).toEqual([{ type: "answer", id: 1, status: "sent" }]);
    const requestId = (app.send.mock.calls[0][0] as { text: string; requestId: string }).requestId;
    const listed = { ...delivery(requestId, "Roll out to 10%", "delivered"), route, typedState: route === "typed" ? "delivered" : undefined };
    await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { deliveries: [listed] });
    expect(document.querySelector(".fleet-dock")!.textContent).toMatch(/sent|inbox/i);
    await app.says({ type: "send", id: 2, text: "Roll out to 90%", decision: "share" });
    await app.press("Send");
    expect(app.send, "a different form answer cannot answer a held decision").toHaveBeenCalledTimes(1);
    expect(app.question()!.textContent).toContain("Nothing was sent");
    expect(app.question()!.textContent).toContain("Roll out to 10%");
    await app.press("Cancel");
    await app.says({ type: "send", id: 3, text: "Cancel this form" });
    await app.press("Cancel");
    expect(app.send).toHaveBeenCalledTimes(1);
    expect(app.answers().at(-1)).toMatchObject({ status: "cancelled" });
  });

  /// Scenario: the deck's answer to a form's text is lost, so it may have arrived. The page asks to send the same text again, in that view and in the agent's next one, and the user confirms: nothing goes out a second time.
  it("does not send a form's text twice while the first may still arrive", async () => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new FleetControlUnanswered("no answer"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%" });
    await app.press("Send");
    expect(send).toHaveBeenCalledTimes(1);
    expect(app.answers().at(-1)?.reason).toMatch(/^Not confirmed/);
    await app.press("Cancel");
    for (const revision of [7, 8, 9]) {
      if (revision > 7) await app.next([{ id: "page", component: "ScriptPage", html: FORM.replace("<input", "<p>New</p><input") + (revision === 9 ? '<button id="moved" data-fleet-prompt="Roll out to 10%">Moved answer</button>' : "") }], revision);
      await app.says({ type: "send", id: revision, text: "Roll out to 10%" });
      await app.press("Send");
      expect(send, `revision ${revision}`).toHaveBeenCalledTimes(1);
      expect(app.answers().at(-1)).toMatchObject({ status: "refused", reason: expect.stringMatching(/^Nothing was sent/) });
      await app.press("Cancel");
    }
    await app.restart({ deliveries: [delivery("from-another-app", "Roll out to 10%", "queued")] });
    await app.says({ type: "send", id: 10, text: "Roll out to 10%" });
    await app.press("Send");
    expect(send, "the listed press holds the same form text after app restart").toHaveBeenCalledTimes(1);
    expect(app.question()!.textContent).toContain("Nothing was sent");
  });

  /// Scenario: the deck's answer to a form's text is lost. The page, which can show only what it is told, gets a short reason that is true inside it; the deck's own question and its line under the page keep the whole one.
  it("tells the page of an unconfirmed send in words of its own", async () => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new FleetControlUnanswered("no answer"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%" });
    await app.press("Send");
    const { status, reason } = app.answers().at(-1)!;
    expect(status).toBe("refused");
    expect(reason).toMatch(/^Not confirmed: .*may have been sent/);
    expect(reason).not.toMatch(/below|button|Check again/);
    expect(reason!.length).toBeLessThan(120);
    expect(app.question()!.textContent).toContain("Check again asks the deck about this same press");
    await app.press("Cancel");
    expect(document.querySelector(".fleet-dock")!.textContent).toContain("Check again asks the deck about this same press");
  });

  /// Scenario: a page has two independent buttons with the same text. The user presses the second, then the first while the second's press may still arrive: each press is its own button's, both go out, and pressing the second again sends nothing.
  it("keeps two independent buttons with the same text apart", async () => {
    const html = '<button id="one" data-fleet-prompt="Retry">1</button><button id="two" data-fleet-prompt="Retry">2</button><script></script>';
    const app = await brief([{ id: "page", component: "ScriptPage", html }]);
    const stages = () => (pages.native.tell.mock.calls.map(([, told]) => told as { type: string; stages: { key: string }[] }).filter(({ type }) => type === "marks").at(-1)!).stages.map(({ key }) => key);
    await app.says({ type: "send", text: "Retry", key: "#two" });
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(1);
    expect(stages()).toEqual(["#two"]);
    await app.says({ type: "send", text: "Retry", key: "#one" });
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(2);
    expect(stages().sort()).toEqual(["#one", "#two"]);
    await app.says({ type: "send", text: "Retry", key: "#two" });
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(2);
    expect(app.question()!.textContent).toContain("Nothing was sent");
  });

  /// Scenario: a form's first send is refused by the deck. Its exact reason remains in the deck's question, and Cancel closes it without trying another send.
  it("keeps the deck's refusal in the form's question", async () => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new Error("the agent's terminal is gone"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%" });
    await app.press("Send");
    expect(app.question(), "a refused send must keep its question visible").not.toBeNull();
    expect(app.question()!.textContent).toContain("the agent's terminal is gone");
    expect(send).toHaveBeenCalledTimes(1);
    await app.press("Cancel");
    expect(app.question()).toBeNull();
    expect(send).toHaveBeenCalledTimes(1);
  });

  /// Scenario: an uncertain form send is listed by the deck after an app restart. Another answer to that same decision must stay held, just as a declared button's decision does.
  it("keeps a form decision held after the app restarts", async () => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new FleetControlUnanswered("no answer"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%", decision: "share" });
    await app.press("Send"); await app.press("Cancel");
    const requestId = (send.mock.calls[0][0] as { text: string; requestId: string }).requestId;
    await app.restart({ deliveries: [Object.assign(delivery(requestId, "Roll out to 10%", "queued"), { decision: "share" })] });
    await app.says({ type: "send", id: 2, text: "Roll out to 90%", decision: "share" });
    await app.press("Send");
    expect(send, "app restart must preserve the hold of a form's decision").toHaveBeenCalledTimes(1);
    expect(app.question()!.textContent).toContain("Nothing was sent");
    expect(app.question()!.textContent).toContain("Roll out to 10%");
  });

  /// Scenario: the user confirms a form's answer that names its decision. The deck is sent the decision with the text and lists it with the press, so after the app restarts, and in an app that never made the press, another answer to that decision is refused over the first; an answer to another decision still goes out.
  it("holds a form's decision that the deck lists with the press", async () => {
    const app = await brief();
    await app.says({ type: "send", id: 1, text: "Keep 14 days", decision: "retention" });
    await app.press("Send");
    const sent = app.send.mock.calls[0][0] as { text: string; requestId: string; decision?: string };
    expect(sent.decision).toBe("retention");
    await app.restart({ deliveries: [Object.assign(delivery(sent.requestId, sent.text, "delivered"), { decision: sent.decision })] });
    await app.says({ type: "send", id: 2, text: "Keep 90 days", decision: "retention" });
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(1);
    expect(app.question()!.textContent).toContain("Nothing was sent");
    expect(app.question()!.textContent).toContain("Keep 14 days");
    await app.press("Cancel");
    await app.says({ type: "send", id: 3, text: "Archive them", decision: "archive" });
    await app.press("Send");
    expect(app.send).toHaveBeenCalledTimes(2);
    await app.says({ type: "send", id: 4, text: "No decision" });
    await app.press("Send");
    expect(app.send.mock.calls[2][0]).not.toHaveProperty("decision");
  });

  /// Scenario: a form send is not confirmed, then Check again cannot say whether it arrived. Press again in the same or next view, or after the app restarts, must show the exact text outside the page; Cancel keeps the warning and Send retries once.
  it.each(["same view", "next version", "agent restarted", "app restarted"])("confirms Press again for a form's own text: %s", async (when) => {
    const send = vi.fn(async (_control: { text: string }): Promise<undefined> => { throw new FleetControlUnanswered("no answer"); });
    const app = await brief(undefined, send);
    await app.says({ type: "send", id: 1, text: "Roll out to 10%" });
    await app.press("Send"); await app.press("Cancel");
    fireEvent.click(screen.getByRole("button", { name: /^Check again/ })); await settle();
    if (when === "next version") await app.next([{ id: "page", component: "ScriptPage", html: FORM.replace("<input", "<p>New</p><input") }], 8);
    if (when === "agent restarted") {
      await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { agentId: "replacement-agent" });
      visitBrief("Fleet dispatcher"); await settle();
    }
    if (when === "app restarted") {
      const requestId = (send.mock.calls[0][0] as { text: string; requestId: string }).requestId;
      await app.restart({ deliveries: [delivery(requestId, "Roll out to 10%")] });
    }
    const check = screen.queryByRole("button", { name: /^Check again/ });
    if (check) { fireEvent.click(check); await settle(); }
    const retry = () => screen.queryByRole("button", { name: "Press again: Roll out to 10%" });
    expect(retry(), `the form must keep Press again after ${when}; shown: ${document.querySelector(".agent-brief")!.textContent}`).not.toBeNull();
    fireEvent.click(retry()!); await settle();
    const review = () => document.querySelector<HTMLElement>(".fleet-dock .fleet-page-review");
    expect(review(), `Press again must confirm a form's exact text; shown: ${document.body.textContent}`).not.toBeNull();
    expect(review()!.textContent).toContain("Roll out to 10%");
    expect(send).toHaveBeenCalledTimes(1);
    fireEvent.click(within(review()!).getByRole("button", { name: "Cancel" })); await settle();
    expect(send).toHaveBeenCalledTimes(1);
    fireEvent.click(retry()!); await settle();
    send.mockResolvedValueOnce(undefined);
    fireEvent.click(within(review()!).getByRole("button", { name: /^Send/ })); await settle();
    expect(send.mock.calls.map(([control]) => control.text)).toEqual(["Roll out to 10%", "Roll out to 10%"]);
    await app.says({ type: "send", id: 3, text: "Roll out to 10%" }); await app.press("Send");
    expect(send, "the retry keeps the original text's hold").toHaveBeenCalledTimes(2);
  });

  /// Scenario: the agent sends the page's next version, under a new view id and revision. It is merged into the open native view, which is neither closed nor opened anew.
  it("keeps the open page across the agent's versions", async () => {
    const app = await brief();
    const html = FORM.replace("<input", "<p>Two</p><input");
    await app.next([{ id: "page", component: "ScriptPage", html }], 8);
    expect(pages.native.update).toHaveBeenCalledWith("v1", html);
    expect(pages.native.open).toHaveBeenCalledTimes(1);
    expect(pages.native.close).not.toHaveBeenCalled();
  });

  /// Scenario: the agent changes its scripts, which the native adapter cannot merge, another agent takes its pane, then the daemon restarts. Each opens a fresh page; an ordinary section update in the same agent keeps the prior view.
  it("opens a fresh page for changed scripts, another agent and another incarnation", async () => {
    const app = await brief();
    pages.native.update.mockResolvedValueOnce(false);
    await app.next([{ id: "page", component: "ScriptPage", html: FORM.replace("/* a form */", "/* another script */") }], 8);
    expect(pages.native.open).toHaveBeenCalledTimes(2);
    expect(pages.native.close).toHaveBeenCalledWith("v1");
    await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { agentId: "replacement-agent" });
    visitBrief("Fleet dispatcher"); await settle();
    expect(pages.native.open).toHaveBeenCalledTimes(3);
    expect(pages.native.close).toHaveBeenCalledWith("v2");
    await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { incarnation: "another-daemon-process" });
    visitBrief("Fleet dispatcher"); await settle();
    expect(pages.native.open).toHaveBeenCalledTimes(4);
    expect(pages.native.close).toHaveBeenCalledWith("v3");
  });

  /// Scenario: the user goes to Terminal and back, and then a dialog of the app opens over the pane. The native view, which would cover both, is hidden each time and stays open.
  it("hides the page behind Terminal and under a dialog", async () => {
    const app = await brief();
    expect(app.shown()).toBe(true);
    fireEvent.click(screen.getByRole("tab", { name: /^Terminal/ }));
    await settle();
    expect(app.shown()).toBe(false);
    fireEvent.click(screen.getByRole("tab", { name: "Brief" }));
    await settle();
    expect(app.shown()).toBe(true);
    const dialog = render(<Covering />);
    await settle();
    expect(app.shown()).toBe(false);
    dialog.unmount();
    await settle();
    expect(app.shown()).toBe(true);
    expect(pages.native.open).toHaveBeenCalledTimes(1);
    const confirm = render(<ConfirmDialog state={{ title: "A confirmation", body: "Check the action", label: "Continue", busyLabel: "Waiting", action: async () => undefined }} onClose={() => undefined} />);
    await settle(); expect(app.shown()).toBe(false);
    confirm.unmount(); await settle(); expect(app.shown()).toBe(true);
  });

  /// Scenario: the app shows its page-still-running toast or an approval-waiting marker over a Brief page. The view reserves their overlapping height, stays shown when enough remains, and hides when the notice leaves no usable place.
  it.each(["toast", "approval"] as const)("keeps %s visible by reserving its overlap with the native page", async (kind) => {
    let coverTop = 500;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this.matches(".toast-stack")) return DOMRect.fromRect({ x: 200, y: coverTop, width: 470, height: 600 - coverTop });
      if (this.matches(".trust-waiting-marker")) return DOMRect.fromRect({ x: 200, y: 80, width: 470, height: 80 });
      return DOMRect.fromRect({ x: 100, y: 100, width: 640, height: 500 });
    });
    try {
      const app = await brief(undefined, undefined, { approval: kind === "approval" });
      if (kind === "toast") await app.event({ pageId: "closed-page", kind: "still-running" });
      const peer = document.querySelector<HTMLElement>(kind === "toast" ? ".toast-stack" : ".trust-waiting-marker");
      expect(peer, "the real app must draw the notice first").not.toBeNull();
      expect(peer!.textContent).toMatch(kind === "toast" ? /may still be running/ : /approval waiting/);
      await act(async () => { await vi.advanceTimersByTimeAsync(100); });
      expect(app.shown(), "a small notice must keep the page usable").toBe(true);
      const bounds = pages.native.setBounds.mock.calls.at(-1)![1] as { y: number; height: number };
      const overlap = kind === "toast" ? bounds.y + bounds.height - coverTop : 160 - bounds.y;
      expect(overlap, `native page must leave ${kind} fully exposed`).toBeLessThanOrEqual(0);
      if (kind === "toast") {
        coverTop = 110;
        fireEvent(window, new Event("resize"));
        await act(async () => { await vi.advanceTimersByTimeAsync(100); });
        expect(app.shown(), "hide when the notice leaves no usable page height").toBe(false);
        await app.event({ pageId: "closed-page", kind: "gone" });
        expect(app.shown()).toBe(true);
      }
    } finally { vi.restoreAllMocks(); }
  });

  /// Scenario: a page asks to open a pull request the deck has not checked. The user agrees, and the deck's own question says why nothing was opened.
  it("opens a deck target only from the deck's own fact", async () => {
    const app = await brief();
    await app.says({ type: "open", address: "pr:4242" });
    await app.press("Open");
    expect(app.question()!.textContent).toContain("Nothing was opened");
    expect(app.openWebPage).not.toHaveBeenCalled();
    expect(app.openGithubPage).not.toHaveBeenCalled();
    await app.press("Cancel");
    for (const [prefix, kind, path] of [["pr", "pull_request", "pull"], ["issue", "issue", "issues"]]) {
      const url = `https://github.com/o/r/${path}/41`;
      await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { checkedRefs: { [`${prefix}:41`]: { type: "reference", field: "reference", kind, claim: "o/r#41", repo: "o/r", number: 41, url, result: { status: "checked", title: "The checked target", state: "open", verdict: "needs_review", checked_at: new Date().toISOString(), stale: false } } } });
      const count = app.openGithubPage.mock.calls.length;
      await app.says({ type: "open", address: `${prefix}:41` });
      expect(app.openGithubPage).toHaveBeenCalledTimes(count);
      await app.press("Open");
      expect(app.openGithubPage).toHaveBeenLastCalledWith(url);
      expect(app.question()).toBeNull();
    }
    await app.next([{ id: "page", component: "ScriptPage", html: FORM }], 7, { checkedRefs: { "agent:fleet-child": { type: "agent", agent: "Owned unit must not be listed", agent_id: "fleet-child", pane_id: "pane-fleet-child", status: "working" } } });
    await app.says({ type: "open", address: "agent:fleet-child" });
    expect(screen.getByTestId("agent-pane-overlay").textContent).toContain("Fleet dispatcher");
    await app.press("Open");
    expect(screen.getByTestId("agent-pane-overlay").textContent).toContain("Owned unit must not be listed");
    expect(app.openWebPage).not.toHaveBeenCalled();
  });

  /// Scenario: a page requests a web address, and nothing opens until the user presses Open. An opener refusal stays in that deck question, and Cancel makes no second attempt.
  it("opens web links after confirmation and shows an opener refusal", async () => {
    const app = await brief();
    const address = "https://example.com/the-whole-address?view=release#notes";
    await app.says({ type: "open", address });
    expect(app.question()!.textContent).toContain(address);
    expect(app.openWebPage).not.toHaveBeenCalled();
    await app.press("Open");
    expect(app.openWebPage).toHaveBeenCalledExactlyOnceWith(address);
    expect(app.question()).toBeNull();
    app.openWebPage.mockRejectedValueOnce(new Error("the browser refused this address"));
    await app.says({ type: "open", address }); await app.press("Open");
    expect(app.question(), "an opener refusal must keep the deck's question visible").not.toBeNull();
    expect(app.question()!.textContent).toContain("the browser refused this address");
    await app.press("Cancel");
    expect(app.openWebPage).toHaveBeenCalledTimes(2);
  });

  /// Scenario: an agent sends a page with scripts beside a text. The text is drawn in an area of its own, and the page beside that area, in none that scrolls.
  it("puts the other components in an area of their own", async () => {
    await brief([{ id: "note", component: "Text", text: "Beside the page" }, { id: "page", component: "ScriptPage", html: FORM }]);
    const area = document.querySelector(".fleet-beside")!;
    expect(area, "components beside a native page need their own scroll area").not.toBeNull();
    expect(area.textContent).toBe("Beside the page");
    expect(area.querySelector(".agent-page")).toBeNull();
    expect(document.querySelector(".fleet-surface > .fleet-page .agent-page")).not.toBeNull();
    expect(pages.native.open).toHaveBeenCalledTimes(1);
  });
});

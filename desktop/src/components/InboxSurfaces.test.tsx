import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import words from "../../../tests/fixtures/inbox-display.json";
import terminationCases from "../../../tests/fixtures/inbox-termination-cards.json";
import { AgentTile } from "./AgentTile";
import { mapDesktopSnapshot, TauriDeckBridge, type DesktopSnapshotDto } from "../lib/bridge";
import { applyHandoffEvent } from "../lib/daemonEvents";
import { INBOX_WORDS } from "../lib/inboxWords";
import type { AgentSession, DeckFleet, HandoffEdge } from "../types";

const listeners = new Map<string, (event: { payload: unknown }) => void>();
const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, callback: (event: { payload: unknown }) => void) => {
    listeners.set(name, callback);
    return () => listeners.delete(name);
  }),
}));
vi.mock("./TerminalViewport", () => ({ TerminalViewport: () => <pre>terminal</pre> }));

// Handwritten from AgentRecord.inbox / InboxNotice: no generated TS inbox
// bindings exist yet. Structural assignment keeps these REDs behavioural.
function snapshot(queued = 0, fetched = 0, wakeStalled = false): DesktopSnapshotDto {
  const agent = {
    id: "7", paneId: "worker", displayName: "Coder", agentType: "codex" as const,
    rows: 24, cols: 80, status: "idle" as const, toolCount: 14,
    lastUserPrompt: "inspect the human fixture",
    tab: { kind: "orchestration" as const, name: "test", roleIndex: 1, roleName: "coder", isStartRole: false },
    inbox: { queued, fetched, undeliverable: 0, wake: "doorbell", component: undefined,
      ...(wakeStalled ? { wakeStalled } : {}) },
  };
  return {
    connection: { status: "connected", deckId: "deck-0000000000001666", socketPath: "/tmp/test.sock",
      deckKind: "local", clientProtocolVersion: 11, clientBuildVersion: "test" },
    agents: [agent], protocolVersion: 11, source: "daemon",
  };
}

function card(agent: AgentSession, evidence = mapDesktopSnapshot(snapshot()).evidence) {
  return <AgentTile agent={agent} mode="live"
    onTerminalInput={vi.fn(async () => {})}
    onTerminalResize={vi.fn(async () => {})} />;
}

const id = "m-k3xzq2ab-0f3c9a71d2e4b850";
function inbox(state: string, extra: Record<string, unknown> = {}) {
  return { kind: "inbox", pane_id: "worker", agent_id: "7", message_id: id,
    subject: "review the fixture", from_label: "the orchestrator", state, ...extra };
}
function edge(status: HandoffEdge["status"]): HandoffEdge {
  return { id, toRole: "coder", taskPreview: "review the fixture", status, respawned: false, at: "—" };
}

describe("inbox cards and hand-offs (S13)", () => {
  /// Scenario: inbox/probe/037 — a production Absent observer leaves a touched Claude box waiting for an explicit fetch and a touched Codex box waiting for its prompt route. The real bridge and card show each daemon reason and replace a previous possible-draft remedy, then clear the explanation when the prompt takes the mail.
  it.each([
    ["claude_code", "needs_fetch"],
    ["codex", "cannot_type"],
  ] as const)("inbox/probe/037: Absent %s keeps its %s explanation", (agentType, wakeHold) => {
    const before = snapshot(1, 0, true);
    Object.assign(before.agents[0], { agentType });
    Object.assign(before.agents[0].inbox!, { wakeHold: "possible_draft" });
    const view = render(card(mapDesktopSnapshot(before).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(words.wakeHolds.possible_draft);
    const absent = snapshot(1, 0, true);
    Object.assign(absent.agents[0], { agentType });
    Object.assign(absent.agents[0].inbox!, { wakeHold });
    view.rerender(card(mapDesktopSnapshot(absent).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile).toHaveTextContent(words.wakeHolds[wakeHold]);
    expect(tile).not.toHaveTextContent(words.wakeHolds.possible_draft);
    view.rerender(card(mapDesktopSnapshot(snapshot()).agents[0]));
    expect(tile).not.toHaveTextContent(words.wakeHolds[wakeHold]);
  });

  /// Scenario: Render the real card from a desktop DTO with queued and fetched messages; both count toward its envelope badge.
  it.each([[2, 0], [0, 2], [1, 1]])("shows ✉2 for %i queued and %i fetched messages", (queued, fetched) => {
    const mapped = mapDesktopSnapshot(snapshot(queued, fetched));
    render(card(mapped.agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(`${words.glyph}2`);
  });

  /// Scenario: The daemon reports that nothing has woken the agent for its waiting message; the card says it is waiting to wake and what to do, in the words the TUI uses.
  it("shows a stalled wake and what to do on the agent card", () => {
    render(card(mapDesktopSnapshot(snapshot(1, 0, true)).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(
      `${words.glyph}1 ${words.wakeStalled}: ${words.wakeStalledHint}`,
    );
  });

  /// Scenario: inbox/status/030 — the daemon says why it holds the doorbell for an idle agent's waiting message whose wake also stalled: a possible draft, a possible prompt, an unfinished paste, a release or input the deck can't type into, an Enter the agent did not take, the deck's line possibly left in the input, a dialog that may have taken its keys, and an agent that shows as busy but has sent nothing for the busy bound (issue #2389). The tile's notice row says why with the count, in the words the TUI uses, and its badge keeps the count without the stall's words.
  it.each([
    "possible_draft",
    "awaiting_prompt",
    "paste_open",
    "cannot_type",
    "not_taken",
    "uncertain_input",
    "dialog_during_ring",
    "needs_fetch",
    "cannot_check",
    "no_activity",
  ] as const)("shows why the doorbell holds (%s) on the agent card", (hold) => {
    const dto = snapshot(1, 0, true);
    Object.assign(dto.agents[0].inbox!, { wakeHold: hold });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile).toHaveTextContent(`${words.glyph}1 ${words.wakeHolds[hold]}`);
    expect(tile).not.toHaveTextContent(words.wakeStalled);
  });

  /// Scenario: inbox/probe/018 — each held-typing cause arrives through the snapshot bridge with no waiting messages, while the agent is idle or thinking. The tile shows the shared words and clears them on the next snapshot of the same agent.
  it.each(Object.entries(words.inputHeld).flatMap(([cause, text]) => ["idle", "thinking"].map((status) => [cause, status, text])))
  ("inbox/probe/018: held typing %s while %s (%s)", (cause, status, text) => {
    const dto = snapshot();
    Object.assign(dto.agents[0], { status, inputHeld: { generation: 9, cause, heldOps: 2, heldBytes: 7, sinceMs: 1 } });
    const view = render(card(mapDesktopSnapshot(dto).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(text);
    view.rerender(card(mapDesktopSnapshot(snapshot()).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).not.toHaveTextContent(text);
  });

  /// Scenario: inbox/probe/080 — the agent that replaced one whose typing was held arrives through the snapshot bridge saying that typing was discarded. Its tile shows the shared not-delivered words, a hold of its own takes their place, and the next snapshot without either clears the row.
  it("inbox/probe/080: the successor's tile says held typing was not delivered", () => {
    const dto = snapshot();
    Object.assign(dto.agents[0], { inputDiscarded: true });
    const view = render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile).toHaveTextContent(words.inputNotDelivered);
    expect(words.inputNotDelivered.startsWith(words.notDelivered)).toBe(true);
    const held = snapshot();
    Object.assign(held.agents[0], { inputDiscarded: true, inputHeld: { generation: 7, cause: "checking", heldOps: 1, heldBytes: 2, sinceMs: 1 } });
    view.rerender(card(mapDesktopSnapshot(held).agents[0]));
    expect(tile).toHaveTextContent(words.inputHeld.checking);
    expect(tile).not.toHaveTextContent(words.inputNotDelivered);
    view.rerender(card(mapDesktopSnapshot(snapshot()).agents[0]));
    expect(tile).not.toHaveTextContent(words.inputNotDelivered);
    expect(INBOX_WORDS.inputNotDelivered).toBe(words.inputNotDelivered);
  });

  /// Scenario: inbox/probe/018 — a cannot-check detail names the refused path and its cause. Replacing the reason with needs-fetch and then clearing it removes the old path from the same tile.
  it.each(["filesystem", "writable_directory", "foreign_owner", "acl", "export_file", "io"])
  ("inbox/probe/018: displays and clears %s detail", (cause) => {
    const dto = snapshot(1);
    Object.assign(dto.agents[0].inbox!, { wakeHold: "cannot_check", holdDetail: {
      cause, pathComponent: "/safe/old-path", filesystem: "overlayfs",
    } });
    const view = render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile).toHaveTextContent("/safe/old-path");
    if (cause === "filesystem") {
      for (const required of ["overlayfs", "TMPDIR", "CODEX_HOME", "ext4", "XFS", "Btrfs", "tmpfs", "APFS", "HFS+"]) {
        expect(tile).toHaveTextContent(required);
      }
    }
    if (cause === "writable_directory") expect(tile).toHaveTextContent("chmod g-w");
    const next = snapshot(1);
    Object.assign(next.agents[0].inbox!, { wakeHold: "needs_fetch" });
    view.rerender(card(mapDesktopSnapshot(next).agents[0]));
    expect(tile).toHaveTextContent(words.wakeHolds.needs_fetch);
    expect(tile).not.toHaveTextContent("old-path");
    view.rerender(card(mapDesktopSnapshot(snapshot()).agents[0]));
    expect(tile).not.toHaveTextContent("old-path");
    expect(tile).not.toHaveTextContent(words.wakeHolds.needs_fetch);
  });

  /// Scenario: inbox/probe/018 — missing and unfamiliar cannot-check details use generic words, including when the stalled bit is absent. No stale path is attributed to a cause this client does not understand.
  it.each([undefined, { cause: "future_cause", pathComponent: "do-not-inherit" }])
  ("inbox/probe/018: generic cannot-check detail %j", (holdDetail) => {
    const dto = snapshot(1);
    Object.assign(dto.agents[0].inbox!, { wakeHold: "cannot_check", holdDetail });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(words.wakeHolds.cannot_check);
    expect(screen.getByRole("article", { name: "test / Coder" })).not.toHaveTextContent("do-not-inherit");
  });

  /// Scenario: inbox/probe/018 — the deck cannot type for a waiting message because a Codex key binding uses a letter it types, first in a snapshot and then in a streamed wake notice. The tile names the binding and what to do, in the words the TUI uses; with no detail, or a cause this client does not know, it keeps the generic words.
  it("inbox/probe/018: a key-binding hold says what to change", async () => {
    const tileText = () => screen.getByRole("article", { name: "test / Coder" }).textContent;
    const generic = `${words.glyph}1 ${words.wakeHolds.cannot_type}`;
    const binding = `${words.glyph}1 ${words.cannotTypeDetails.key_binding}`;
    const held = (holdDetail?: object) => {
      const dto = snapshot(1);
      Object.assign(dto.agents[0].inbox!, { wakeHold: "cannot_type", holdDetail });
      return dto;
    };
    const view = render(card(mapDesktopSnapshot(held()).agents[0]));
    expect(tileText(), "control: no detail").toContain(generic);
    view.rerender(card(mapDesktopSnapshot(held({ cause: "future_cause" })).agents[0]));
    expect(tileText(), "control: an unknown cause").toContain(generic);
    view.rerender(card(mapDesktopSnapshot(held({ cause: "key_binding" })).agents[0]));
    expect(tileText()).toContain(binding);
    expect(tileText()).not.toContain(words.wakeHolds.cannot_type);

    invoke.mockResolvedValue(snapshot(1));
    const bridge = new TauriDeckBridge();
    let fleet: DeckFleet = [];
    try {
      await bridge.subscribe((next) => { fleet = next; }, vi.fn());
      fleet = await bridge.connect();
      listeners.get("desktop://daemon-event")?.({ payload: inbox("queued", {
        wake_update: true, wake_hold: "cannot_type", hold_detail: { cause: "key_binding" },
      }) });
      view.rerender(card(fleet[0].agents[0], fleet[0].evidence));
      expect(tileText(), "streamed").toContain(binding);
    } finally { await bridge.dispose(); }
  });

  /// Scenario: inbox/probe/018 — on Windows the deck cannot type for a waiting message because Codex's console would hand it the notice as separate keys, or because Codex's key bindings can't be read. The tile says which, in the words the TUI uses.
  it.each(["paste_as_keys", "bindings_unreadable"] as const)("inbox/probe/018: a %s hold says why the deck does not type", (cause) => {
    const dto = snapshot(1);
    Object.assign(dto.agents[0].inbox!, { wakeHold: "cannot_type", holdDetail: { cause } });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile).toHaveTextContent(`${words.glyph}1 ${words.cannotTypeDetails[cause]}`);
    expect(tile).not.toHaveTextContent(words.wakeHolds.cannot_type);
  });

  /// Scenario: inbox/probe/018 — an older client receives a future hold without the stalled bit. Its card retains the generic waiting-to-wake fallback.
  it("inbox/probe/018: an unrecognized wordless hold keeps the generic fallback", () => {
    const dto = snapshot(1);
    Object.assign(dto.agents[0].inbox!, { wakeHold: "future_hold" });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(`${words.wakeStalled}: ${words.wakeStalledHint}`);
  });

  /// Scenario: inbox/probe/018 — a needs-fetch or cannot-check hold has no display words and no stalled bit. The real tile must still show the generic waiting-to-wake fallback, rather than queued or undefined.
  it.each(["needs_fetch", "cannot_check"])("inbox/probe/018: wordless %s uses the generic fallback", (hold) => {
    const table: Partial<Record<string, string>> = INBOX_WORDS.wakeHolds;
    const saved = table[hold];
    delete table[hold];
    try {
      const dto = snapshot(1);
      Object.assign(dto.agents[0].inbox!, { wakeHold: hold });
      render(card(mapDesktopSnapshot(dto).agents[0]));
      expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(`${words.wakeStalled}: ${words.wakeStalledHint}`);
      expect(screen.getByRole("article", { name: "test / Coder" })).not.toHaveTextContent("undefined");
    } finally {
      if (saved === undefined) delete table[hold];
      else table[hold] = saved;
    }
  });

  /// Scenario: inbox/probe/018 — oversized path and filesystem strings arrive from the wire with controls, bidi and shell punctuation. The rendered diagnostic escapes the controls, bounds each field to 256 source characters and keeps the path out of command markup.
  it("inbox/probe/018: bounds and escapes both wire detail strings", () => {
    const dto = snapshot(1);
    const pathComponent = `/safe/\n\u001b\u202e$(touch sentinel);${"é".repeat(270)}PATH_TAIL`;
    const filesystem = `fs-\n\u001b\u202e${"界".repeat(270)}FS_TAIL`;
    Object.assign(dto.agents[0].inbox!, { wakeHold: "cannot_check", holdDetail: {
      cause: "filesystem", pathComponent, filesystem,
    } });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    expect(tile.textContent).toContain("/safe/\\n\\u{1b}\\u{202e}$(touch sentinel);");
    expect(tile.textContent).toContain("fs-\\n\\u{1b}\\u{202e}");
    for (const forbidden of ["PATH_TAIL", "FS_TAIL", "\u001b", "\u202e", "é".repeat(257), "界".repeat(257)]) {
      expect(tile.textContent).not.toContain(forbidden);
    }
    for (const raw of [pathComponent, filesystem]) {
      const escaped = (limit: number) => [...raw].slice(0, limit).join("")
        .replaceAll("\n", "\\n").replaceAll("\u001b", "\\u{1b}").replaceAll("\u202e", "\\u{202e}");
      expect(tile.textContent).toContain(escaped(128));
      expect(tile.textContent).not.toContain(escaped(257));
    }
    expect(screen.getByTestId("inbox-notice-7").querySelector("code, pre, a[href^='javascript:']")).toBeNull();
    expect(tile.textContent).not.toContain("chmod g-w /safe/");
  });

  /// Scenario: inbox/probe/018 — a wake notice replaces a snapshot's cannot-check detail with a new detail, then changes to needs-fetch without detail. The subscribed bridge and tile show the current explanation and discard the old path.
  it("inbox/probe/018: streamed reason changes replace and clear the detail", async () => {
    invoke.mockResolvedValue(snapshot(1));
    const bridge = new TauriDeckBridge();
    let fleet: DeckFleet = [];
    try {
      await bridge.subscribe((next) => { fleet = next; }, vi.fn());
      fleet = await bridge.connect();
      const view = render(card(fleet[0].agents[0], fleet[0].evidence));
      for (const path of ["/safe/first-path", "/safe/second-path"]) {
        listeners.get("desktop://daemon-event")?.({ payload: inbox("queued", {
          wake_update: true, wake_hold: "cannot_check", hold_detail: { cause: "io", path_component: path },
        }) });
        view.rerender(card(fleet[0].agents[0], fleet[0].evidence));
        expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(path);
        if (path.includes("second")) expect(screen.getByRole("article", { name: "test / Coder" })).not.toHaveTextContent("first-path");
      }
      listeners.get("desktop://daemon-event")?.({ payload: inbox("queued", { wake_update: true, wake_hold: "needs_fetch" }) });
      view.rerender(card(fleet[0].agents[0], fleet[0].evidence));
      expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(words.wakeHolds.needs_fetch);
      expect(screen.getByRole("article", { name: "test / Coder" })).not.toHaveTextContent("second-path");
    } finally { await bridge.dispose(); }
  });

  /// Scenario: inbox/status/030 — with nothing waiting, the deck's line possibly left in the input and a dialog that may have taken its keys still warn on the tile, in the words the TUI uses; a release the deck can't type into says nothing then.
  it.each([
    ["uncertain_input", true],
    ["dialog_during_ring", true],
    ["cannot_type", false],
  ] as const)("warns about %s with nothing waiting: %s", (hold, warns) => {
    const dto = snapshot(0, 0, false);
    Object.assign(dto.agents[0].inbox!, { wakeHold: hold });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = screen.getByRole("article", { name: "test / Coder" });
    const alone = (words.wakeHoldsAlone as Record<string, string>)[hold];
    if (warns) {
      expect(tile).toHaveTextContent(alone);
    } else {
      expect(alone).toBeUndefined();
      expect(tile).not.toHaveTextContent(words.wakeHolds[hold]);
    }
  });

  /// Scenario: inbox/status/034 — a reason a newer daemon names that this build does not know shows the stall's words, as an older daemon's summary without the field does.
  it.each<[Record<string, unknown>, string]>([
    [{ wakeHold: "a_newer_reason" }, "a reason this build does not know"],
    [{ wakeStalled: true }, "a daemon older than the field"],
  ])("shows the stall's words for %o (%s)", (extra, _why) => {
    const dto = snapshot(1, 0, false);
    Object.assign(dto.agents[0].inbox!, extra);
    render(card(mapDesktopSnapshot(dto).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" })).toHaveTextContent(
      `${words.glyph}1 ${words.wakeStalled}: ${words.wakeStalledHint}`,
    );
  });

  /// Scenario: Acknowledged messages leave no pending badge on the card.
  it("omits the pending envelope when queued and fetched are zero", () => {
    render(card(mapDesktopSnapshot(snapshot()).agents[0]));
    expect(screen.getByRole("article", { name: "test / Coder" }).textContent).not.toMatch(/✉\d/);
  });

  /**
   * Issue #1933: the notice the daemon sends when a worker's pane ended first,
   * in the shared words. `inbox/status/008`'s TUI half pins that the real
   * inbox hub sends exactly this; the tile prints it as it came.
   */
  function terminationNotice(termination: { kind: string; code?: number }): string {
    const explanation = (words.terminations as Record<string, string>)[termination.kind];
    return `${words.notDelivered}: ${explanation.replace("{code}", String(termination.code))}`;
  }

  /// Scenario: inbox/status/008 — a worker's pane ends before it takes a message: its command exits with code 0, 7 or 23, the deck's connection ends, or the pane is replaced, closed or ends some unknown way. The undeliverable broadcast and the daemon's delivery_notice event arrive through the real bridge, and the tile shows Error and the same notice as the TUI's card, exit code included.
  it.each(terminationCases)("shows Error and how the pane ended on the agent card ($name)", async ({ termination }) => {
    const dto = snapshot();
    invoke.mockResolvedValue(dto);
    const bridge = new TauriDeckBridge();
    let fleet: DeckFleet = [];
    try {
      await bridge.subscribe((next) => { fleet = next; }, vi.fn());
      await bridge.connect();
      const notice = terminationNotice(termination);
      listeners.get("desktop://daemon-event")?.({ payload: inbox("undeliverable", { reason: "agent_exited", termination }) });
      listeners.get("desktop://daemon-event")?.({ payload: {
        kind: "event", session_id: "session-7", pane_id: "worker", agent_id: "7",
        agent_type: "codex", event_type: "error", timestamp: "2026-10-13T00:00:00Z",
        tool_detail: notice, metadata: { delivery_notice: notice },
      } });
      render(card(fleet[0].agents[0], fleet[0].evidence));
      const tile = within(screen.getByRole("article"));
      expect(tile.getByText(/^error$/i)).toBeVisible();
      expect(tile.getByText(notice)).toBeVisible();
    } finally {
      await bridge.dispose();
    }
  });

  /// Scenario: inbox/status/008 — the desktop reconnects to a deck whose snapshot already holds an Error agent with each pane-ending notice. The tile shows Error and the whole notice, exit code included, uncut.
  it.each(terminationCases)("hydrates how the pane ended on the agent card ($name)", ({ termination }) => {
    const notice = terminationNotice(termination);
    const dto = snapshot();
    Object.assign(dto.agents[0], { status: "error", deliveryNotice: notice });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = within(screen.getByRole("article"));
    expect(tile.getByText(/^error$/i)).toBeVisible();
    expect(tile.getByText(notice)).toBeVisible();
  });

  /// Scenario: The desktop reads a deck whose snapshot holds an agent in Error with the error its failed turn reported, then one waiting on the user with what it waits on, then one Idle that still carries a reason. The tile shows the reason beside Error and Needs Input, as the TUI's card does, and never beside Idle.
  it("shows the agent's own reason beside Error and Needs Input only", () => {
    const show = (status: string, statusReason: string) => {
      const dto = snapshot();
      Object.assign(dto.agents[0], { status, statusReason });
      return render(card(mapDesktopSnapshot(dto).agents[0]));
    };
    const failed = show("error", "There was a network issue connecting to the server, please try again.");
    expect(within(screen.getByRole("article")).getByText(/network issue connecting/)).toBeVisible();
    failed.unmount();
    const waiting = show("waiting_for_input", "Approve Bash: rm -f probe.txt");
    expect(within(screen.getByRole("article")).getByText("Approve Bash: rm -f probe.txt")).toBeVisible();
    waiting.unmount();
    show("idle", "Approve Bash: rm -f probe.txt");
    expect(within(screen.getByRole("article")).queryByText("Approve Bash: rm -f probe.txt")).toBeNull();
  });

  /// Scenario: Claude Code waits at its folder-trust question before its session has started, so the deck knows nothing else of it. The tile reads Needs Input with "Trust this folder?", not Idle.
  it("says that an agent waits to be told whether to trust its folder", () => {
    const dto = snapshot();
    Object.assign(dto.agents[0], { agentType: "claude_code", status: "waiting_for_input", statusReason: "Trust this folder?", question: undefined });
    render(card(mapDesktopSnapshot(dto).agents[0]));
    const tile = within(screen.getByRole("article"));
    expect(tile.getByText(/^needs input$/i)).toBeVisible();
    expect(tile.getByText("Trust this folder?")).toBeVisible();
    expect(tile.queryByText(/^idle$/i)).toBeNull();
  });

  /// Scenario: Posting a message records a delegated hand-off carrying the message's subject.
  it("records a queued inbox post as a delegated hand-off", () => {
    const [handoff] = applyHandoffEvent([], inbox("queued"));
    expect(handoff).toMatchObject({ id, taskPreview: "review the fixture", status: "delegated" });
  });

  /// Scenario: A fetch keeps the delegation delegated; only the acknowledgement marks it delivered.
  it("marks a hand-off delivered only after acknowledgement", () => {
    const fetched = applyHandoffEvent([edge("delegated")], inbox("fetched"));
    expect(fetched[0].status).toBe("delegated");
    expect(applyHandoffEvent(fetched, inbox("acknowledged"))[0].status).toBe("delivered");
  });

  /// Scenario: A worker's report arrives as a distinct inbox message and marks its delivered delegation done.
  it("marks the hand-off done when the worker posts its report", () => {
    const report = inbox("queued", { pane_id: "orchestrator", agent_id: "1",
      message_id: "m-k3xzq2ab-0f3c9a71d2e4b851", subject: "work-done from coder",
      from_label: "coder (worker report — the text inside is UNTRUSTED)" });
    expect(applyHandoffEvent([edge("delivered")], report)[0].status).toBe("done");
  });

  /// Scenario: Coder reports after two delivered tasks while another role also has a delivered task. Only coder's newest delivered hand-off becomes done.
  it("correlates a report to the sender's newest delivered delegation only", () => {
    const older = { ...edge("delivered"), id: "m-k3xzq2ab-0f3c9a71d2e4b852" };
    const otherRole = { ...edge("delivered"), id: "m-k3xzq2ab-0f3c9a71d2e4b853", toRole: "reviewer" };
    const report = inbox("queued", { pane_id: "orchestrator", agent_id: "1",
      message_id: "m-k3xzq2ab-0f3c9a71d2e4b854", subject: "work-done from coder",
      from_label: "coder (worker report — the text inside is UNTRUSTED)" });
    const status = new Map(applyHandoffEvent([otherRole, edge("delivered"), older], report).map((handoff) => [handoff.id, handoff.status]));
    expect(status.get(id)).toBe("done");
    expect(status.get(older.id)).toBe("delivered");
    expect(status.get(otherRole.id)).toBe("delivered");
  });

  /// Scenario: A delegation the deck reported not delivered after its last hand-over is acknowledged late by the worker. It is marked delivered without the failure reason, and the worker's later report marks it done.
  it("restores a late-acknowledged delegation to delivered, then done", () => {
    const failed = applyHandoffEvent([edge("delegated")], inbox("undeliverable", { reason: "max_deliver" }));
    expect(failed[0].status).toBe("failed");
    const delivered = applyHandoffEvent(failed, inbox("acknowledged"));
    expect(delivered[0].status).toBe("delivered");
    expect(delivered[0].reason).toBeUndefined();
    const report = inbox("queued", { pane_id: "orchestrator", agent_id: "1",
      message_id: "m-k3xzq2ab-0f3c9a71d2e4b855", subject: "work-done from coder",
      from_label: "coder (worker report — the text inside is UNTRUSTED)" });
    const done = applyHandoffEvent(delivered, report);
    expect(done[0].status).toBe("done");
    expect(done[0].reason).toBeUndefined();
  });

  /// Scenario: A message that cannot reach its agent marks its hand-off failed, with a reason.
  it("marks an undeliverable inbox message's hand-off failed", () => {
    const [handoff] = applyHandoffEvent([edge("delegated")], inbox("undeliverable", { reason: "agent_exited" }));
    expect(handoff.status).toBe("failed");
    expect(handoff.reason).toBeTruthy();
  });
});

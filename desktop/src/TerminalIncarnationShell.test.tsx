import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { useEffect } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import type { DeckRuntimeState, DeckSnapshot } from "./types";

/*
 * Every viewport the shell mounts, with the identity it was given. A mount is
 * one xterm and one feed subscription, so a viewport that survives a change of
 * daemon process keeps the previous process's terminal on screen.
 */
const { mounts } = vi.hoisted(() => ({ mounts: [] as { agentId: string; deckId?: string; incarnation?: string }[] }));

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId, deckId, incarnation, label }: { agentId: string; deckId?: string; incarnation?: string; label: string }) => {
    useEffect(() => {
      mounts.push({ agentId, deckId, incarnation });
    }, [agentId, deckId, incarnation]);
    return <pre data-testid={`terminal-${agentId}`} data-incarnation={incarnation} aria-label={`${label} terminal`}>terminal</pre>;
  },
}));

import { DeckShell } from "./App";

/**
 * PRD #1666 part 2 (G-fix7) — a terminal on screen belongs to the daemon
 * process that listed its agent. After a deck restart that reuses an agent id,
 * an agent pane opened from the overview gets a viewport for the
 * successor's process, never the one that showed the previous process's
 * output. (`TerminalIncarnation.test.tsx` pins what such a viewport reads.)
 */
function deckOf(process: "process-a" | "process-b"): DeckSnapshot {
  const snapshot = createFixtureSnapshot("connected");
  return {
    ...snapshot,
    connection: { ...snapshot.connection, incarnation: process },
    agents: snapshot.agents.map((agent) => ({
      ...agent,
      incarnation: process,
      ...(process === "process-b" && agent.id === "planner" ? { role: "Successor", displayName: "Successor run" } : {}),
      ...(agent.id === "planner" ? { status: "running" as const, writeLease: "write" as const } : {}),
    })),
  };
}

function harness() {
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  const setShownTerminals = vi.fn(async () => undefined);
  const sendTerminalInput = vi.fn(async () => undefined);
  const base = {
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput,
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals,
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
  };
  const runtime = (process: "process-a" | "process-b"): DeckRuntimeState => {
    const deck = deckOf(process);
    return { ...base, snapshot: deck, fleet: [deck] } as unknown as DeckRuntimeState;
  };
  /** Every target the shell declared shown, flattened. */
  const declared = () => (setShownTerminals.mock.calls as unknown as [{ deckId: string; agentId: string; incarnation?: string }[]][]).flatMap(([targets]) => targets);
  return { runtime, setShownTerminals, sendTerminalInput, declared };
}

const planners = () => mounts.filter((mount) => mount.agentId === "planner");

describe("terminal viewports across a deck restart that reuses an agent id", () => {
  beforeEach(() => {
    window.localStorage.clear();
    mounts.length = 0;
  });

  /** Scenario: after a restart the user opens the successor's Planner row from the overview. Its pane's terminal is mounted, and declared shown, for process B, not for the process that listed the id before. */
  it("opens the successor's pane with a terminal for its own process", async () => {
    const deck = harness();
    const { rerender } = render(<DeckShell runtime={deck.runtime("process-a")} initialView={{ kind: "overview" }} />);
    await act(async () => { rerender(<DeckShell runtime={deck.runtime("process-b")} initialView={{ kind: "overview" }} />); });
    fireEvent.click(screen.getByRole("row", { name: "Open Successor run agent" }));
    const pane = screen.getByTestId("agent-pane-overlay");
    expect(within(pane).getByTestId("terminal-planner")).toHaveAttribute("data-incarnation", "process-b");
    expect(planners().every((mount) => mount.incarnation === "process-b")).toBe(true);
    expect(deck.declared().filter((target) => target.agentId === "planner").at(-1)).toMatchObject({ incarnation: "process-b" });
  });
});

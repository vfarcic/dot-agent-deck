import type { ComponentProps } from "react";
import { vi } from "vitest";
import { DeckShell } from "../App";
import { boundAgentKey } from "../lib/agentKey";
import { DEFAULT_DESKTOP_SETTINGS } from "../lib/bridge";
import type { DeckRuntimeState, FleetDispatcher, FleetViewRequestAnswer } from "../types";
import { ASKED_AT, DECK, PANE, fleetRuntime, fleetViews, type FleetViews } from "./fleetView";

vi.mock("../components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>Retained terminal contents</pre>,
}));

/** Test-facing backend contract. The production shell owns all tab and page behaviour. */
export interface BriefMethods {
  getBrief(paneId: string, agentId: string, deckId?: string): Promise<FleetDispatcher>;
  requestBrief(paneId: string, agentId: string, force: boolean, deckId?: string): Promise<FleetViewRequestAnswer>;
  briefViews: Record<string, FleetDispatcher>;
}

const BACKENDS = new WeakMap<object, { rows: Record<string, FleetDispatcher>; getBrief: ReturnType<typeof vi.fn<BriefMethods["getBrief"]>>; requestBrief: ReturnType<typeof vi.fn<BriefMethods["requestBrief"]>> }>();

export function briefRuntime(views = fleetViews(), capable = true) {
  const runtime = fleetRuntime(views, false, capable);
  const rows = new Map(views.dispatchers.map((row) => [row.agentId, row]));
  return {
    ...runtime,
    snapshot: { ...runtime.snapshot, connection: { ...runtime.snapshot.connection, brief: capable } },
    fleet: runtime.fleet.map((deck) => ({ ...deck, connection: { ...deck.connection, brief: capable } })),
    getSettings: vi.fn(async () => ({ settings: DEFAULT_DESKTOP_SETTINGS, path: undefined })),
    getBrief: vi.fn(async (pane: string, agent: string, _deck?: string) => (rows.get(agent) ?? { dispatcherPaneId: pane, agentId: agent, name: agent, status: "working", view: null, checkedRefs: {}, askedAt: ASKED_AT, notAnswering: false, deliveries: [] }) as unknown as FleetDispatcher),
    requestBrief: vi.fn(async (_pane: string, _agent: string, _force: boolean, _deck?: string): Promise<FleetViewRequestAnswer> => ({ asked: true, askedAt: ASKED_AT })),
    briefViews: Object.fromEntries(views.dispatchers.map((row) => [boundAgentKey({ deckId: DECK, agentId: row.agentId, incarnation: runtime.snapshot.connection.incarnation }), row])),
    // Ordinary agents never appear in ListFleetViews. Tests must use their own Brief row.
    fleetViews: { [DECK]: { dispatchers: [], unownedAgents: [] } },
  };
}

/** The deck-wide listing and request the page tests still describe their agents with, which the app's own runtime no longer has. */
type PageRuntime = DeckRuntimeState & { fleetViews?: Record<string, FleetViews>; requestFleetView?: (paneId: string, force: boolean, deckId?: string) => Promise<FleetViewRequestAnswer> };
const capability = (connection: DeckRuntimeState["snapshot"]["connection"]) => (connection as { fleetView?: boolean }).fleetView;

/** Adapt old page fixtures into per-agent backend data, without rendering a replacement UI. */
function pageRuntime(runtime: PageRuntime): DeckRuntimeState {
  if (!window.matchMedia) window.matchMedia = vi.fn((media: string) => ({ matches: false, media, onchange: null, addListener: vi.fn(), removeListener: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn(), dispatchEvent: vi.fn() }));
  if ("briefViews" in runtime) return runtime;
  const listings = runtime.fleetViews as unknown as Record<string, FleetViews> | undefined;
  const rows = Object.entries(listings ?? {}).flatMap(([deckId, views]) => views.dispatchers.map((row) => [boundAgentKey({ deckId, agentId: row.agentId, incarnation: (row as { incarnation?: string }).incarnation ?? (views as { incarnation?: string }).incarnation ?? runtime.fleet.find((deck) => deck.connection.deckId === deckId)?.connection.incarnation }), row]));
  const identity = runtime.requestFleetView ?? runtime;
  let backend = BACKENDS.get(identity);
  if (!backend) {
    const state = { rows: {} as Record<string, FleetDispatcher> };
    backend = Object.assign(state, {
      getBrief: vi.fn<BriefMethods["getBrief"]>(async (pane, agent) => Object.values(state.rows).find((row) => row.agentId === agent && row.dispatcherPaneId === pane)!),
      requestBrief: vi.fn<BriefMethods["requestBrief"]>(async (pane, _agent, force, deck) => runtime.requestFleetView!(pane, force, deck)),
    });
    BACKENDS.set(identity, backend);
  }
  backend.rows = Object.fromEntries(rows);
  return { ...runtime, getBrief: backend.getBrief, requestBrief: backend.requestBrief, briefViews: backend.rows, snapshot: { ...runtime.snapshot, connection: { ...runtime.snapshot.connection, brief: capability(runtime.snapshot.connection) } }, fleet: runtime.fleet.map((deck) => ({ ...deck, connection: { ...deck.connection, brief: capability(deck.connection) } })) } as DeckRuntimeState;
}

type ShellProps = Omit<ComponentProps<typeof DeckShell>, "runtime"> & { runtime: PageRuntime };
/** Existing page assertions now run in the actual agent pane. */
export function BriefShell({ runtime, initialView, ...props }: ShellProps) {
  return <DeckShell {...props} runtime={pageRuntime(runtime)} initialView={initialView?.kind === "overview" || !initialView ? { kind: "agent", deckId: DECK, agentId: "fleet-dispatcher", from: "overview" } : initialView} />;
}

export function BriefOverview({ runtime }: { runtime: PageRuntime; onNavigate?: unknown }) {
  return <BriefShell runtime={runtime} />;
}

export { DECK, PANE };

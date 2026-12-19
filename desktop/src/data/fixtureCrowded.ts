import type { DaemonOrchestration, DeckDirectoryEntry, DeckSnapshot } from "../types";

/** Issue #1494 — a browser-only fleet crowded enough to fill the New agent dialog: six usable daemons and an unusable seventh, a home folder with thirty folders, and a project with twelve orchestrations. */
const CROWDED_HOME = "/home/dev";
const CROWDED_DIRECTORY_NAMES = Array.from({ length: 30 }, (_, index) =>
  index === 27 ? "docs" : `folder-${String(index + 1).padStart(2, "0")}`,
);

export function crowdedNewAgentFleet(base: DeckSnapshot): DeckSnapshot[] {
  const connected = Array.from({ length: 6 }, (_, index): DeckSnapshot => {
    const deckId = index === 0 ? base.connection.deckId! : `dev@crowded-${index + 1}`;
    const agents = index === 0 ? base.agents : base.agents.slice(0, 2);
    return {
      ...base,
      runId: `run_crowded_${index}`,
      connection: { status: "connected", deckId, socketPath: deckId, message: "Daemon responding", deckKind: index === 0 ? "local" : "remote" },
      agents: agents.map((agent) => ({ ...agent, daemonId: deckId })),
      totalNodes: agents.length,
    };
  });
  const unusableId = "dev@crowded-offline";
  return [...connected, {
    ...base,
    runId: "run_crowded_offline",
    connection: { status: "disconnected", deckId: unusableId, socketPath: unusableId, message: "No daemon is listening on the configured socket.", deckKind: "remote" },
    agents: [],
    totalNodes: 0,
  }];
}

/** Issue #1494 — `folder-01` holds only these, each too long for one column of a wide page, short enough for the whole width. */
const CROWDED_FEW_DIRECTORY = `${CROWDED_HOME}/folder-01`;
const CROWDED_FEW_DIRECTORY_NAMES = [
  "customer-onboarding-service-integration-tests",
  "payments-reconciliation-batch-worker-archive",
  "observability-dashboards-and-alerting-rules",
];

/** The home listing is long; `folder-01` holds three long names and every other child folder is empty, so browsing remains deterministic. */
export function crowdedNewAgentDirectory(path: string): { path: string; parent?: string; entries: DeckDirectoryEntry[]; inGitRepo?: boolean } | undefined {
  if (path === CROWDED_HOME) return {
    path,
    parent: "/home",
    entries: CROWDED_DIRECTORY_NAMES.map((name) => ({ path: `${CROWDED_HOME}/${name}`, displayName: name, isProject: name === "docs" })),
  };
  if (path === CROWDED_FEW_DIRECTORY) return {
    path,
    parent: CROWDED_HOME,
    entries: CROWDED_FEW_DIRECTORY_NAMES.map((name) => ({ path: `${path}/${name}`, displayName: name, isProject: false })),
  };
  if (CROWDED_FEW_DIRECTORY_NAMES.some((name) => path === `${CROWDED_FEW_DIRECTORY}/${name}`)) return { path, parent: CROWDED_FEW_DIRECTORY, entries: [] };
  if (CROWDED_DIRECTORY_NAMES.some((name) => path === `${CROWDED_HOME}/${name}`)) return { path, parent: CROWDED_HOME, entries: [] };
  return undefined;
}

/** The project gives the mode row enough real selectable chips to overflow a short dialog. */
export function crowdedNewAgentOrchestrations(path: string): DaemonOrchestration[] | undefined {
  if (path !== `${CROWDED_HOME}/docs`) return undefined;
  return Array.from({ length: 12 }, (_, index) => ({
    name: `loop-${index + 1}`,
    displayName: `loop-${index + 1}`,
    default: index === 0,
    roles: [{ name: "planner", displayName: "planner", start: true }],
  }));
}

/**
 * PRD #2662 — connecting a deck to Agent Substrate, as the webview sees it.
 *
 * The settings belong to the deck's daemon (its `substrate.toml`, on the deck's
 * own machine), so every call here names the deck and goes to its daemon
 * through the Tauri commands `substrate_settings`, `substrate_set` and
 * `substrate_test` (`src-tauri/src/substrate.rs`). Nothing is kept in
 * `desktop.toml` or `localStorage`: a value lives in the daemon's file and
 * nowhere else, and no setting holds a secret (each is an address, a path or a
 * name).
 *
 * The words — each setting's description, the source words `set` / `default` /
 * `unset` / `installed`, the check's piece labels, marks and verdict, and the sentence for a
 * daemon that predates the settings — all come from the daemon or the Rust
 * bridge, so the TUI, the CLI and this app say the same thing.
 */

/** Where the value a deck uses for a setting came from. */
export type SubstrateSource = "set" | "default" | "unset" | "installed";

/**
 * PRD #2662 M5c — the step of the **Set up Substrate…** guide that asks for a
 * setting, as the daemon numbers and names it (`SETUP_STEPS` in
 * `src/substrate/settings.rs`), so both clients group and order the guide the
 * same way.
 */
export interface SubstrateSetupStep {
  order: number;
  title: string;
}

/** PRD #2662 M5c — one step of the guide with the sentence that introduces it. */
export interface SubstrateSetupStepInfo extends SubstrateSetupStep {
  intro: string;
}

export interface SubstrateEntry {
  key: string;
  /** The value in effect; absent when neither stored nor known before connecting. */
  value?: string;
  source: SubstrateSource;
  required: boolean;
  description: string;
  /** PRD #2662 M5c — the guide step that asks for it; absent for a key the guide does not ask for, and from an older daemon. */
  step?: SubstrateSetupStep;
}

export interface SubstrateSettingsView {
  /** The settings file on the deck's machine. */
  file: string;
  entries: SubstrateEntry[];
  /** Stored values the daemon refuses, as `key: reason`. */
  problems: string[];
  /** PRD #2662 M5c — the guide's steps in order; empty from a daemon predating the guide. */
  steps?: SubstrateSetupStepInfo[];
}

/** PRD #2662 M5c — the contexts of a kubeconfig on the deck's machine, for the guide's Cluster step. */
export interface SubstrateKubeContexts {
  /** The files read, in `KUBECONFIG`'s merge order. */
  files: string[];
  contexts: string[];
  /** The merged `current-context`, when one is set. */
  current?: string;
  /** Why a file could not be read, one sentence each. */
  problems: string[];
}

/** PRD #2662 M5c — what the cluster exposes for the guide's Addresses step; each address is a proposal. */
export interface SubstrateDiscovery {
  controlApi?: string;
  router?: string;
  /** What the person should know about the proposal, one sentence each. */
  notes: string[];
}

export type SubstratePieceState = "pass" | "fail" | "skipped" | "info";

export interface SubstratePiece {
  id: string;
  /** The CLI's label: `Control API`, `Router identity's reach`. */
  label: string;
  /** The CLI's mark: `ok  `, `FAIL`, `skip` or `note`. */
  mark: string;
  state: SubstratePieceState;
  message: string;
  remedy?: string;
}

export interface SubstrateReport {
  ok: boolean;
  atespace: string;
  pieces: SubstratePiece[];
  /** The last sentence: the deck can reach Substrate, or it cannot yet. */
  verdict: string;
}

/** A deck's answer, or that its daemon predates the settings (`message` says what to do). */
export type SubstrateReply<T> = { state: "answered"; answer: T } | { state: "unsupported"; message: string };

/**
 * A change's answer: also `unconfirmed` when the request went out and no
 * readable answer came back in time, so it may or may not have been saved
 * (`message` is the TUI's sentence for it).
 */
export type SubstrateSetReply = SubstrateReply<SubstrateSettingsView> | { state: "unconfirmed"; message: string };

/** The daemon verbs, per deck. A refusal rejects with the daemon's reason. */
export interface SubstrateApi {
  settings(deckId: string): Promise<SubstrateReply<SubstrateSettingsView>>;
  set(deckId: string, key: string, value: string): Promise<SubstrateSetReply>;
  test(deckId: string): Promise<SubstrateReply<SubstrateReport>>;
  /**
   * PRD #2662 M5c — the contexts of the kubeconfig the guide's Cluster step
   * leaves in effect on the deck's machine: `kubeconfig` is the field as
   * typed, an empty one the setting cleared, so the daemon's own lookup (fix
   * round 6); absent, the saved setting, else that lookup. `unsupported` from
   * a daemon that cannot look them up: the guide then asks for a typed
   * context. Optional: a runtime without it proposes nothing.
   */
  kubeContexts?(deckId: string, kubeconfig?: string): Promise<SubstrateReply<SubstrateKubeContexts>>;
  /**
   * PRD #2662 M5c fix round 6 — save the Cluster step's kubeconfig (absent:
   * keep the saved one) and context as one choice. The deck refuses a context
   * the kubeconfig does not offer when it can read the kubeconfig, and saves
   * neither then. With no context (fix round 7, A7-1), the deck's stored
   * values decide it: the saved context goes with the kubeconfig only when
   * that is the saved kubeconfig, which the guide cannot tell from the
   * escaped and shortened text it shows. Optional: without
   * it the guide saves the two one at a time.
   */
  setCluster?(deckId: string, kubeconfig: string | undefined, context: string | undefined): Promise<SubstrateSetReply>;
  /** PRD #2662 M5c — the cluster's control API and router addresses, as proposals; `unsupported` as `kubeContexts`. */
  discover?(deckId: string): Promise<SubstrateReply<SubstrateDiscovery>>;
}

/** The decks the panel can choose from: the ones the app is showing. */
export interface SubstrateDeckChoice {
  id: string;
  label: string;
}

/**
 * The decks the Substrate panel offers, from the app's fleet in its order,
 * with the selected deck first: the panel opens on the first, so the settings
 * it shows, saves and checks (a voice-asked check included) are the selected
 * deck's. A deck with no id yet is left out.
 */
export function substrateDeckChoices(fleet: readonly { id?: string; label: string }[], selectedId?: string): SubstrateDeckChoice[] {
  const choices = fleet.filter((deck): deck is SubstrateDeckChoice => !!deck.id).map(({ id, label }) => ({ id, label }));
  const selected = choices.findIndex((deck) => deck.id === selectedId);
  if (selected <= 0) return choices;
  return [choices[selected], ...choices.slice(0, selected), ...choices.slice(selected + 1)];
}

const SOURCES: readonly SubstrateSource[] = ["set", "default", "unset", "installed"];
const STATES: readonly SubstratePieceState[] = ["pass", "fail", "skipped", "info"];

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value);
const str = (value: unknown): string => (typeof value === "string" ? value : "");

/** A guide step from the wire, or `undefined` when it is not one. */
function stepOf(value: unknown): SubstrateSetupStep | undefined {
  if (!isRecord(value) || typeof value.order !== "number" || !Number.isInteger(value.order) || value.order < 1) return undefined;
  return { order: value.order, title: str(value.title) };
}

function entryOf(value: unknown): SubstrateEntry | undefined {
  if (!isRecord(value) || typeof value.key !== "string") return undefined;
  const source = SOURCES.find((s) => s === value.source);
  if (!source) return undefined;
  const step = stepOf(value.step);
  return {
    key: value.key,
    value: typeof value.value === "string" ? value.value : undefined,
    source,
    required: value.required === true,
    description: str(value.description),
    ...(step ? { step } : {}),
  };
}

const strings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : []);

/** A settings view from the wire, or a throw naming what was wrong with it. */
export function normalizeSettingsView(value: unknown): SubstrateSettingsView {
  if (!isRecord(value) || !Array.isArray(value.entries)) throw new Error("the deck answered no Substrate settings");
  const entries = value.entries.map(entryOf).filter((e): e is SubstrateEntry => e !== undefined);
  const problems = strings(value.problems);
  const steps = (Array.isArray(value.steps) ? value.steps : [])
    .map((step): SubstrateSetupStepInfo | undefined => {
      const shown = stepOf(step);
      return shown && isRecord(step) ? { ...shown, intro: str(step.intro) } : undefined;
    })
    .filter((step): step is SubstrateSetupStepInfo => step !== undefined);
  return { file: str(value.file), entries, problems, ...(steps.length > 0 ? { steps } : {}) };
}

/** PRD #2662 M5c — a kubeconfig's contexts from the wire, or a throw. */
export function normalizeKubeContexts(value: unknown): SubstrateKubeContexts {
  if (!isRecord(value) || !Array.isArray(value.contexts)) throw new Error("the deck answered no kubeconfig contexts");
  return {
    files: strings(value.files),
    contexts: strings(value.contexts),
    ...(typeof value.current === "string" ? { current: value.current } : {}),
    problems: strings(value.problems),
  };
}

/** PRD #2662 M5c — the cluster's addresses from the wire (the daemon's `control_api`), or a throw. */
export function normalizeDiscovery(value: unknown): SubstrateDiscovery {
  if (!isRecord(value)) throw new Error("the deck answered no Substrate addresses");
  return {
    ...(typeof value.control_api === "string" ? { controlApi: value.control_api } : {}),
    ...(typeof value.router === "string" ? { router: value.router } : {}),
    notes: strings(value.notes),
  };
}

function pieceOf(value: unknown): SubstratePiece | undefined {
  if (!isRecord(value) || typeof value.id !== "string") return undefined;
  const state = STATES.find((s) => s === value.state);
  if (!state) return undefined;
  return {
    id: value.id,
    label: str(value.label) || value.id,
    mark: str(value.mark),
    state,
    message: str(value.message),
    remedy: typeof value.remedy === "string" ? value.remedy : undefined,
  };
}

/** A check report from the wire, or a throw. */
export function normalizeReport(value: unknown): SubstrateReport {
  if (!isRecord(value) || !Array.isArray(value.pieces)) throw new Error("the deck answered no connection report");
  return {
    ok: value.ok === true,
    atespace: str(value.atespace),
    pieces: value.pieces.map(pieceOf).filter((p): p is SubstratePiece => p !== undefined),
    verdict: str(value.verdict),
  };
}

/** A reply from the wire, with its answer normalized by `answer`. */
export function normalizeReply<T>(value: unknown, answer: (value: unknown) => T): SubstrateReply<T> {
  if (isRecord(value) && value.state === "unsupported") return { state: "unsupported", message: str(value.message) };
  if (isRecord(value) && value.state === "answered") return { state: "answered", answer: answer(value.answer) };
  throw new Error("the deck's answer could not be read");
}

/** A change's reply from the wire: an unconfirmed change, or any other reply. */
export function normalizeSetReply(value: unknown): SubstrateSetReply {
  if (isRecord(value) && value.state === "unconfirmed") return { state: "unconfirmed", message: str(value.message) };
  return normalizeReply(value, normalizeSettingsView);
}

type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

/** The live API, over the Tauri commands. */
export function tauriSubstrateApi(invoke: () => Promise<Invoke>): SubstrateApi {
  return {
    async kubeContexts(deckId, kubeconfig) {
      return normalizeReply(await (await invoke())<unknown>("substrate_kube_contexts", { deckId, kubeconfig: kubeconfig ?? null }), normalizeKubeContexts);
    },
    async discover(deckId) {
      return normalizeReply(await (await invoke())<unknown>("substrate_discover", { deckId }), normalizeDiscovery);
    },
    async settings(deckId) {
      return normalizeReply(await (await invoke())<unknown>("substrate_settings", { deckId }), normalizeSettingsView);
    },
    async set(deckId, key, value) {
      return normalizeSetReply(await (await invoke())<unknown>("substrate_set", { deckId, key, value }));
    },
    async setCluster(deckId, kubeconfig, context) {
      return normalizeSetReply(await (await invoke())<unknown>("substrate_set_cluster", { deckId, kubeconfig: kubeconfig ?? null, context: context ?? null }));
    },
    async test(deckId) {
      return normalizeReply(await (await invoke())<unknown>("substrate_test", { deckId }), normalizeReport);
    },
  };
}

/** The keys in the order the daemon answers them, with the fixture's descriptions. */
/** The fixture deck's atespace: the default a deck with id `k7m2q4xa` gets.
 * The TUI's docs screenshots show their deck's random id as this one, so the
 * two clients' images read the same. */
const FIXTURE_ATESPACE = "dot-agent-deck-k7m2q4xa";

const FIXTURE_KEYS: ReadonlyArray<[string, boolean, string | undefined, string]> = [
  ["control_api", true, undefined, "The address (host:port) of Substrate's control API, as this deck's daemon reaches it."],
  ["router", true, undefined, "The address (host:port) of Substrate's router (its CONNECT-TLS listener), as this deck's daemon reaches it."],
  ["kubeconfig", false, undefined, "The kubeconfig file on the daemon's machine that holds the cluster's credentials. Default: the daemon's KUBECONFIG, then ~/.kube/config."],
  ["context", false, undefined, "The kubeconfig context to use. Default: the kubeconfig's current context."],
  ["token_file", false, undefined, "A file on the daemon's machine holding a control API token with the editor role on the atespace. Default: a token minted through the kubeconfig for Substrate's ate-client service account."],
  ["atespace", false, FIXTURE_ATESPACE, "The atespace that holds this deck's agents, one per deck. Default: named from the deck's id."],
  ["image", true, undefined, "The container image an agent runs in by default, pinned by digest (name@sha256:…), as Substrate requires."],
  ["anthropic_key_secret", false, undefined, "The Kubernetes Secret holding the Anthropic API key for OpenCode agents, and for Claude Code agents unless claude_sign_in is subscription, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to Anthropic; the agent itself never holds it."],
  ["claude_sign_in", false, "api_key", "How Claude Code agents in Substrate sign in to Anthropic: api_key uses anthropic_key_secret; subscription uses claude_token_secret, a token made with claude setup-token. OpenCode keeps anthropic_key_secret for Anthropic models. Applies from the next agent start. Default: api_key."],
  ["claude_token_secret", false, undefined, "The Kubernetes Secret holding a Claude subscription token made with claude setup-token, as namespace/secret/key, for Claude Code agents when claude_sign_in is subscription. Substrate's gateway adds it to the agent's requests to Anthropic; the agent itself never holds it."],
  ["openai_key_secret", false, undefined, "The Kubernetes Secret holding the OpenAI API key for Codex and OpenCode agents, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to OpenAI; the agent itself never holds it."],
  ["git_token_secret", false, undefined, "The Kubernetes Secret holding a git token for every agent's git and gh, as namespace/secret. It holds two keys: basic, the value git sends (base64 of x-access-token:<token> for GitHub), and token, the token itself for gh. Substrate's gateway adds them to the agent's requests; the agent itself never holds them."],
  ["git_hosts", false, "github.com", "The git hosts the git token is sent to, comma-separated (github.com, gitlab.example.com). Default: github.com."],
  ["network.allow", false, undefined, "Hosts every agent in Substrate may reach, comma-separated, beside the package registries: docs.example.com, *.internal.example.com (a * replaces one leftmost label). A role adds its own with network = [...] in .dot-agent-deck.toml."],
  ["network.defaults", false, "on", "on lets every agent reach the common package registries and code hosts (npm, PyPI, crates.io, the Go proxy, GitHub, ghcr.io, Debian); off leaves only the credential and git hosts and network.allow. Default: on."],
  ["size.cpu", false, "2", "The CPU of each agent by default, in cores (2) or millicores (500m)."],
  ["size.memory", false, "4Gi", "The memory of each agent by default (4Gi)."],
  ["size.disk", false, "20Gi", "The disk of each agent by default (20Gi). Not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default."],
  ["checkout.max_bundle", false, "256Mi", "The most an agent's project may add for commits its git remote does not have, when it starts in Substrate and when its work comes back (256Mi, 1Gi). A start past it is refused; push the commits or raise it."],
  ["checkout.import_memory", false, "2Gi", "The memory at which the deck stops the git processes that read an agent's work back into your repository, counted together on the deck's machine (2Gi), or 0 for no limit; the save is then refused. It is a stop threshold, not a ceiling: git can use more before the deck sees it, more so on a busy machine."],
  ["sleep_after", false, "5m", "How long an idle agent in Substrate waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep (90s, 5m, 1h; at least 1m), or off to keep agents awake. Mail, typing in its pane or opening it wakes it."],
  ["default_runs_in", false, "local", "Where this deck's New agent starts an agent unless you choose otherwise: local (this machine) or substrate. Orchestration roles keep their own runs_in. Default: local."],
];

const DEFAULTED = new Set(["kubeconfig", "context", "token_file", "atespace", "size.cpu", "size.memory", "size.disk", "sleep_after", "git_hosts", "network.defaults", "checkout.max_bundle", "checkout.import_memory", "default_runs_in", "claude_sign_in"]);

/**
 * PRD #2662 M5c — the guide's steps as the daemon serves them
 * (`SETUP_STEPS` and `step_of` in `src/substrate/settings.rs`), for the
 * preview and the tests. The last asks for no setting: it runs the check.
 */
const FIXTURE_SETUP_STEPS: readonly SubstrateSetupStepInfo[] = [
  { order: 1, title: "Cluster", intro: "Which kubeconfig and context on the deck's machine reach the cluster that runs Substrate." },
  { order: 2, title: "Addresses", intro: "Where the deck's daemon reaches Substrate's control API and router; the deck proposes what it finds in the cluster." },
  { order: 3, title: "Atespace", intro: "The atespace that holds this deck's agents; the default is named from the deck." },
  { order: 4, title: "Image", intro: "The container image an agent runs in, pinned by digest (name@sha256:…)." },
  { order: 5, title: "Credentials", intro: "The Kubernetes Secrets that hold the agents' model and git keys, and how Claude Code signs in. Each Secret is optional; an agent whose key is not named here cannot reach its provider." },
  { order: 6, title: "Where agents run", intro: "Where does New agent start this deck's agents by default?" },
  { order: 7, title: "Test connection", intro: "Check the connection from the deck's machine. Finish once the check passes, or save without testing." },
];

/** The daemon's `step_of`: the guide step that asks for `key`. */
function fixtureStepOf(key: string): SubstrateSetupStep | undefined {
  const order = ({
    kubeconfig: 1, context: 1, token_file: 1,
    control_api: 2, router: 2,
    atespace: 3,
    image: 4,
    anthropic_key_secret: 5, claude_sign_in: 5, claude_token_secret: 5, openai_key_secret: 5, git_token_secret: 5, git_hosts: 5,
    default_runs_in: 6,
  } as Record<string, number | undefined>)[key];
  const step = order === undefined ? undefined : FIXTURE_SETUP_STEPS[order - 1];
  return step && { order: step.order, title: step.title };
}

/** The contexts the preview's kubeconfig names, and the addresses its cluster exposes. */
const FIXTURE_KUBE_CONTEXTS: SubstrateKubeContexts = { files: ["/home/dev/.kube/config"], contexts: ["substrate", "kind-dev"], current: "substrate", problems: [] };
const FIXTURE_DISCOVERY: SubstrateDiscovery = {
  controlApi: "substrate.example.test:443",
  router: "router.example.test:443",
  notes: ["Found both as LoadBalancer Services in ate-system."],
};

/** The keys that name a Secret as namespace/secret/key. */
const SECRET_REFS = new Set(["anthropic_key_secret", "claude_token_secret", "openai_key_secret"]);

/** The keys that take a size in bytes. */
const SIZES = new Set(["size.memory", "size.disk", "checkout.max_bundle", "checkout.import_memory"]);

/** The fixture's subset of the daemon's validation (`src/substrate/settings.rs`), in its words, enough for the preview and the docs screenshots. */
/** The settings the daemon judges as given (`IDENTIFIER_KEYS` in `src/substrate/settings.rs`). */
const FIXTURE_IDENTIFIER_KEYS = new Set(["kubeconfig", "context", "control_api", "router"]);
const FIXTURE_SPACES = "it has spaces at either end, which would make it name another value";
/** A control or direction character, which the daemon refuses in any value. */
const FIXTURE_HIDDEN = /[\p{Cc}\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;
/** A whole Anthropic or OpenAI key, a subset of the daemon's `CREDENTIAL_TOKENS`. */
const FIXTURE_TOKEN = /^(sk-ant-[A-Za-z0-9_-]{73,}|sk-proj-[A-Za-z0-9_-]{42,})$/;

/** What the daemon shows in place of a saved value it withholds because it is not valid (`WITHHELD_VALUE` in `src/substrate/settings.rs`). A client never offers it for editing. */
export const WITHHELD_VALUE = "(not shown: the saved value is not valid)";

function fixtureRefusal(key: string, value: string): string | undefined {
  if (!FIXTURE_KEYS.some(([k]) => k === key)) return `unknown Substrate setting "${key}"`;
  if ((key === "control_api" || key === "router") && value.includes("://")) return "give host:port, without a scheme such as https://";
  // The daemon never repeats a value it refuses (MD1 fix round 3), and neither does the fixture: the person's field shows what they typed.
  if ((key === "control_api" || key === "router") && !/^[^\s:]+:\d+$/.test(value)) return "give host:port";
  if (SIZES.has(key) && !/^\d+(\.\d+)?(Ki|Mi|Gi|Ti|K|M|G|T)?$/.test(value)) return "it is not a size: give it as 4Gi, 512Mi, 20Gi or similar";
  if (SIZES.has(key) && Number.parseFloat(value) === 0 && !(key === "checkout.import_memory" && value === "0")) return "it is not a usable size";
  if (key === "size.cpu" && !/^\d+(\.\d+)?m?$/.test(value)) return "it is not a CPU amount: give cores (2, 1.5) or millicores (500m)";
  if (key === "image") return imageRefusal(value);
  if (key === "sleep_after") return sleepAfterRefusal(value);
  if (key === "default_runs_in" && !/^(local|substrate)$/i.test(value)) return "it is not local or substrate";
  if (key === "claude_sign_in" && !/^(api_key|subscription)$/i.test(value)) return "it takes api_key or subscription";
  if (SECRET_REFS.has(key) && FIXTURE_TOKEN.test(value)) return "give the Secret that holds the key (namespace/secret/key), never the key itself";
  return undefined;
}

/** The daemon's `parse_sleep_after`: off, or a delay of at least a minute. */
function sleepAfterRefusal(value: string): string | undefined {
  if (value.toLowerCase() === "off") return undefined;
  const match = /^(\d+)([smh])$/.exec(value);
  if (!match) return "it is not a delay: give it as 90s, 5m or 1h (at least 1m), or off";
  const seconds = Number(match[1]) * { s: 1, m: 60, h: 3600 }[match[2] as "s" | "m" | "h"];
  if (seconds < 60) return "it is shorter than a minute: an agent that sleeps that soon would be suspended and woken over and over";
  return undefined;
}

/** How a person finds an image's digest: `IMAGE_DIGEST_HINT` in `src/substrate/settings.rs`. */
const IMAGE_DIGEST_HINT = "find its digest with `docker buildx imagetools inspect <image>` or `crane digest <image>`";

/** The daemon's `validate_image`: an image must be pinned by digest, as Substrate requires. */
function imageRefusal(value: string): string | undefined {
  if (/\s/.test(value)) return "an image reference has no spaces";
  const at = value.lastIndexOf("@");
  if (at < 0) return `it is not pinned by digest: Substrate runs an image only by its digest, so give it as <image>@sha256:<digest>; ${IMAGE_DIGEST_HINT}`;
  const name = value.slice(0, at);
  const digest = value.slice(at + 1);
  if (!name || name.includes("@")) return "it is not an image reference: give it as name@sha256:<digest>";
  if (!/^sha256:[0-9a-f]{64}$/.test(digest)) return `its digest is not a sha256 digest: give sha256: and 64 lowercase hex digits; ${IMAGE_DIGEST_HINT}`;
  return undefined;
}

/** The check's piece labels and marks, as `src/substrate/check.rs` and `piece_mark` write them. */
const PIECE_LABELS: Readonly<Record<string, string>> = {
  settings: "Settings",
  kubeconfig: "Kubeconfig",
  cluster: "Cluster",
  control_api: "Control API",
  atespace: "Atespace",
  router_identity: "Router identity",
  router: "Router",
  router_scope: "Router identity's reach",
  credentials: "Credentials",
  snapshots: "Snapshots",
  unknown: "Other",
};
const PIECE_MARKS: Readonly<Record<SubstratePieceState, string>> = { pass: "ok  ", fail: "FAIL", skipped: "skip", info: "note" };
const VERDICT_OK = "The deck can reach Substrate.";
const VERDICT_NOT_YET = "The deck cannot use Substrate yet: fix what failed above, then test again.";

type DaemonPiece = { id: string; state: SubstratePieceState; message: string; remedy?: string };
type DaemonReport = { ok: boolean; atespace: string; pieces: DaemonPiece[] };

/** Names of the check reports the fixture can answer instead of its own (`substrate-check=<name>`). */
export type FixtureCheckReport = "router-pass" | "router-fail" | "disk-not-applied" | "credentials-granted" | "credentials-refused";

const FIXTURE_ROUTER_IDENTITY = "spiffe://cluster.local/ns/ate-system/sa/atenet-client";
const FIXTURE_PRINCIPAL = "system:serviceaccount:ate-system:ate-client";
const FIXTURE_SCOPE: DaemonPiece = {
  id: "router_scope",
  state: "info",
  message: `The router identity (${FIXTURE_ROUTER_IDENTITY}) reaches every actor in the cluster, in every atespace, not only this deck's (${FIXTURE_ATESPACE}): Substrate's router checks the identity, not the atespace. Whoever can use this deck's kubeconfig can obtain the same identity.`,
};
/** The settings piece when size.disk is set (`DISK_NOT_APPLIED` in src/substrate/check.rs). */
const FIXTURE_DISK_NOT_APPLIED: DaemonPiece = {
  id: "settings",
  state: "pass",
  message: "Every required setting is set. size.disk is not applied yet: Substrate 1.0.1 cannot size an agent's durable disk, so each agent gets the cluster's default.",
};
/** The note every check ends with (`snapshots_piece` in src/substrate/check.rs). */
const FIXTURE_SNAPSHOTS: DaemonPiece = {
  id: "snapshots",
  state: "info",
  message: `A sleeping agent's snapshot holds its conversation, its files and its terminal, but no credential the deck gives through Secrets; whoever can read this cluster's snapshot storage can read it, and Substrate 1.0.1 does not encrypt it per agent. \`dot-agent-deck docs substrate-credentials\` says more.`,
};
/** The credentials piece with the Anthropic key and the git token named, their namespace granted to the deck's atespace (`credentials_piece`). */
const FIXTURE_CREDENTIALS_GRANTED: DaemonPiece = {
  id: "credentials",
  state: "pass",
  message: `anthropic_key_secret (agent-secrets/anthropic/api-key) serves Claude Code and OpenCode; git_token_secret (agent-secrets/github) serves every agent's git and gh. Atespace ${FIXTURE_ATESPACE} may use Secrets in agent-secrets.`,
};
/** The same piece when the namespace is not granted. */
const FIXTURE_CREDENTIALS_REFUSED: DaemonPiece = {
  id: "credentials",
  state: "fail",
  message: `anthropic_key_secret (agent-secrets/anthropic/api-key) serves Claude Code and OpenCode; git_token_secret (agent-secrets/github) serves every agent's git and gh. Atespace ${FIXTURE_ATESPACE} may not use Secrets in agent-secrets, so the credentials kept there are not given to its agents.`,
  remedy: `Ask the cluster's admin to list agent-secrets under atespace ${FIXTURE_ATESPACE}'s allowedNamespaces in the namespace-policy.yaml of ConfigMap ate-system/k8s-credential-provider-namespace-policy, then restart deployment/k8s-credential-provider there.`,
};
/** Every piece before the router, passing: the daemon's words for the docs' cluster. */
const FIXTURE_REACHED_ROUTER: DaemonPiece[] = [
  { id: "settings", state: "pass", message: "Every required setting is set." },
  { id: "kubeconfig", state: "pass", message: "Using /home/dev/.kube/config, context substrate, with a client certificate." },
  { id: "cluster", state: "pass", message: "The Kubernetes API at https://substrate.example.test:6443 answered (Kubernetes v1.37.0)." },
  {
    id: "control_api",
    state: "pass",
    message: `The control API at substrate.example.test:443 answered over verified TLS, authenticating as ${FIXTURE_PRINCIPAL}. In Substrate's default install that account is a bootstrap owner of the whole Substrate install, far more than the editor role on this deck's atespace; to give the deck a narrower token, set token_file (\`dot-agent-deck substrate set token_file <path>\`) to a token with the editor role on the atespace only.`,
  },
  { id: "atespace", state: "pass", message: `Atespace ${FIXTURE_ATESPACE} exists (0 actors now) and ${FIXTURE_PRINCIPAL} can create and manage actors in it (editor).` },
  { id: "router_identity", state: "pass", message: `Obtained a client certificate for ${FIXTURE_ROUTER_IDENTITY} from a PodCertificateRequest in ate-system (512 ms).` },
];

/** The router accepting the deck's identity. */
const FIXTURE_ROUTER_PASS: DaemonPiece = {
  id: "router",
  state: "pass",
  message: "The router at router.example.test:443 accepted the deck's identity: it answered 200 (OK) to a CONNECT for a test actor that does not exist. That proves the identity and the route to the router, not that any actor is reachable.",
};

/** A whole check that reached the router, with `credentials` after the atespace, where the daemon puts it. */
function fixtureReached(credentials: DaemonPiece): DaemonPiece[] {
  const [settings, kubeconfig, cluster, control, atespace, identity] = FIXTURE_REACHED_ROUTER;
  return [settings!, kubeconfig!, cluster!, control!, atespace!, credentials, identity!, FIXTURE_ROUTER_PASS, FIXTURE_SCOPE, FIXTURE_SNAPSHOTS];
}

/**
 * The connection check reports the docs screenshots show, in the daemon's
 * shape. `tests/fixtures/substrate-check-reports.json` holds the same, which
 * the TUI capture's daemon answers and `substrate/check/005` rebuilds from the
 * daemon's verdict functions; `substrate.test.ts` pins this copy to that file.
 */
export const FIXTURE_CHECK_REPORTS: Readonly<Record<FixtureCheckReport, DaemonReport>> = {
  "router-pass": {
    ok: true,
    atespace: FIXTURE_ATESPACE,
    pieces: [...FIXTURE_REACHED_ROUTER, FIXTURE_ROUTER_PASS, FIXTURE_SCOPE],
  },
  // Every piece passing with size.disk set: the settings piece says the disk is not applied yet.
  "disk-not-applied": {
    ok: true,
    atespace: FIXTURE_ATESPACE,
    pieces: [FIXTURE_DISK_NOT_APPLIED, ...FIXTURE_REACHED_ROUTER.slice(1), FIXTURE_ROUTER_PASS, FIXTURE_SCOPE],
  },
  "router-fail": {
    ok: false,
    atespace: FIXTURE_ATESPACE,
    pieces: [
      ...FIXTURE_REACHED_ROUTER,
      {
        id: "router",
        state: "fail",
        message: "The router at router.example.test:443 did not confirm the deck's identity: it answered 502 (Bad Gateway), where Substrate's router answers 200 once it accepts the identity",
        remedy: "Check that router (`dot-agent-deck substrate set router <host:port>`) points at Substrate's router's CONNECT-TLS listener; if it does, test again: a 5xx is the router's own trouble.",
      },
      FIXTURE_SCOPE,
    ],
  },
  // PRD #2662 M5a: the Anthropic key and the git token named, the namespace holding them granted to the deck's atespace or not.
  "credentials-granted": {
    ok: true,
    atespace: FIXTURE_ATESPACE,
    pieces: fixtureReached(FIXTURE_CREDENTIALS_GRANTED),
  },
  "credentials-refused": {
    ok: false,
    atespace: FIXTURE_ATESPACE,
    pieces: fixtureReached(FIXTURE_CREDENTIALS_REFUSED),
  },
};

/**
 * PRD #2662 M5a: what the daemon answers an allow with, and says of a network
 * it could not update, in the docs screenshots. The TUI captures wait for the
 * same sentences from the real daemon; `substrate.test.ts` pins this copy to
 * `tests/fixtures/substrate-network-words.json`, which holds them.
 */
export const FIXTURE_NETWORK_WORDS = {
  full: "the agent's network names 257 hosts, more than the 256 Substrate takes in one policy; shorten network.allow or the role's network",
  stillAllowing: "docs.rs is still being allowed for agent 2: it is starting, or another change to its network is being written, and the allow goes on once that is done.",
  deckMissed: "docs.example.com was added to the deck's network, but these running agents were not updated, and their cards say so: 2: the agent's network was not updated: tcp connect error: Connection refused (os error 111)",
  note: "The deck's network changed (change 1) and this agent's network was not updated (the agent's network was not updated: tcp connect error: Connection refused (os error 111)). The deck tries again when a site is next allowed on the deck, when another agent starts and when this agent restarts; allow a host for this agent to reach it now.",
} as const;

/**
 * Why a change is unconfirmed when the daemon wrote it and closed the
 * connection without answering: the Rust client's `ClientError::Unanswered`
 * around its `Malformed` read, as the TUI capture's daemon makes it
 * (`substrate-unconfirmed`).
 */
const FIXTURE_LOST_REPLY =
  "no answer was read after the request was sent (malformed daemon response: daemon closed connection before sending RESP); unknown whether the daemon acted on it";

/** The bridge's sentence for an unconfirmed change (`save_unconfirmed_sentence` in src/substrate/mod.rs), for a lost reply. */
export function fixtureUnconfirmed(key: string): string {
  return `${key} was not confirmed: ${FIXTURE_LOST_REPLY}. It may or may not have been saved; the settings shown are read again from the deck.`;
}

/**
 * Why a change was not sent when the daemon refused its connection's
 * capability exchange, as the TUI capture's daemon does
 * (`HELLO_REFUSED_MESSAGE` in src/substrate/test_hooks.rs), in the bridge's
 * words (`save_not_sent_reason` in src/substrate/mod.rs).
 */
export const FIXTURE_NOT_SENT =
  "it was not sent to the deck (daemon returned error: the deck is not accepting new connections right now). The edit is still open: save it again.";

/** Why a reading of the settings failed when the daemon closed it without an answer, as the bridge words it. */
export const FIXTURE_UNREADABLE =
  "no answer was read after the request was sent (malformed daemon response: daemon closed connection before sending RESP); unknown whether the daemon acted on it";

/** A daemon report as the Rust bridge hands it to the webview: each piece with its label and mark, and the verdict. */
function bridged(report: DaemonReport): SubstrateReport {
  return {
    ok: report.ok,
    atespace: report.atespace,
    pieces: report.pieces.map((piece) => ({ ...piece, label: PIECE_LABELS[piece.id] ?? piece.id, mark: PIECE_MARKS[piece.state] })),
    verdict: report.ok ? VERDICT_OK : VERDICT_NOT_YET,
  };
}

/**
 * The browser preview's API: an in-memory settings file per deck, the
 * daemon's piece order and wording for a deck that is missing settings, and
 * `older` decks (every deck, when `true`) answering as a daemon that predates
 * the settings. `checkReport` makes every check answer that report instead,
 * a save of a key in `heldSaves` is sent and never answered, as a daemon
 * still writing it would leave it, a save of a key in `unansweredSaves`
 * is stored and answered as unconfirmed, as the bridge answers a write whose
 * reply was lost, and a save of a key in `unsentSaves` is refused as never
 * sent (`FIXTURE_NOT_SENT`), storing nothing. With `unreadableAfterUnconfirmed`,
 * every reading after an unconfirmed save fails (`FIXTURE_UNREADABLE`).
 */
export function fixtureSubstrateApi(
  options: {
    older?: boolean | ReadonlySet<string>;
    file?: string;
    checkReport?: FixtureCheckReport;
    heldSaves?: ReadonlySet<string>;
    unansweredSaves?: ReadonlySet<string>;
    unsentSaves?: ReadonlySet<string>;
    unreadableAfterUnconfirmed?: boolean;
  } = {},
): SubstrateApi {
  const stored = new Map<string, Map<string, string>>();
  const file = options.file ?? "/home/dev/.config/dot-agent-deck/substrate.toml";
  const OLDER = "This deck's daemon is too old for Substrate: restart it on this version (dot-agent-deck daemon restart), then open this again.";
  const of = (deckId: string) => {
    let map = stored.get(deckId);
    if (!map) stored.set(deckId, (map = new Map()));
    return map;
  };
  const view = (deckId: string): SubstrateSettingsView => ({
    file,
    problems: [],
    entries: FIXTURE_KEYS.map(([key, required, fallback, description]): SubstrateEntry => {
      const value = of(deckId).get(key);
      const step = fixtureStepOf(key);
      const stepped = step ? { step } : {};
      if (value !== undefined) return { key, value, source: "set", required, description, ...stepped };
      if (DEFAULTED.has(key)) return { key, value: fallback, source: "default", required, description, ...stepped };
      return { key, source: "unset", required, description, ...stepped };
    }),
    steps: FIXTURE_SETUP_STEPS.map((step) => ({ ...step })),
  });
  const older = (deckId: string) => (typeof options.older === "boolean" ? options.older : options.older?.has(deckId) ?? false);
  let unconfirmedOnce = false;
  return {
    async settings(deckId) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      if (options.unreadableAfterUnconfirmed && unconfirmedOnce) throw new Error(FIXTURE_UNREADABLE);
      return { state: "answered", answer: view(deckId) };
    },
    async set(deckId, key, value) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      if (options.heldSaves?.has(key)) return new Promise<never>(() => {});
      if (options.unsentSaves?.has(key)) throw new Error(FIXTURE_NOT_SENT);
      // As the daemon does: a control or direction character refuses any value, before it is trimmed.
      if (FIXTURE_HIDDEN.test(value)) throw new Error("it contains a control character or a line break");
      const trimmed = value.trim();
      // As the daemon does (PRD #2662 M5c fix round 5): a kubeconfig, context
      // or address is judged as given, and refused with spaces at either end.
      if (trimmed && trimmed !== value && FIXTURE_IDENTIFIER_KEYS.has(key)) throw new Error(FIXTURE_SPACES);
      if (trimmed) {
        const refusal = fixtureRefusal(key, trimmed);
        if (refusal) throw new Error(refusal);
        // The daemon stores a placement in lower case (`runs_in_word`).
        of(deckId).set(key, key === "default_runs_in" || key === "claude_sign_in" ? trimmed.toLowerCase() : trimmed);
      } else {
        of(deckId).delete(key);
      }
      if (options.unansweredSaves?.has(key)) {
        unconfirmedOnce = true;
        return { state: "unconfirmed", message: fixtureUnconfirmed(key) };
      }
      return { state: "answered", answer: view(deckId) };
    },
    async setCluster(deckId, kubeconfig, typedContext) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      // No context (fix round 7, A7-1): the saved one goes with the saved
      // kubeconfig, judged on the stored values, as the bridge does; an empty
      // kubeconfig is the saved one when none is saved (R7-1).
      const savedKubeconfig = of(deckId).get("kubeconfig");
      const unchanged = kubeconfig === undefined || (savedKubeconfig === undefined ? /^ *$/.test(kubeconfig) : kubeconfig === savedKubeconfig);
      const context = typedContext ?? (unchanged ? of(deckId).get("context") ?? "" : "");
      // As the daemon does (fix round 6): the pair is judged before either is
      // saved, each value as a save of it alone would be, and then a context
      // the kubeconfig the pair leaves in effect does not offer is refused,
      // unless that kubeconfig could not be read at all.
      for (const [key, value] of [["kubeconfig", kubeconfig], ["context", context]] as const) {
        if (value !== undefined && value.trim() !== "" && value.trim() !== value) throw new Error(FIXTURE_SPACES);
        if (value !== undefined && FIXTURE_HIDDEN.test(value)) throw new Error(`${key}: it contains a control character or a line break`);
      }
      if (context.trim() !== "" && this.kubeContexts) {
        const listed = await this.kubeContexts(deckId, kubeconfig);
        // A kubeconfig none of whose files could be read lists nothing to judge against.
        const unread = listed.state === "answered" && listed.answer.contexts.length === 0 && listed.answer.problems.length > 0;
        if (listed.state === "answered" && !unread && !listed.answer.contexts.includes(context)) {
          throw new Error(`the context is not one ${listed.answer.files.join(", ")} offers (it offers ${listed.answer.contexts.join(", ")}). Choose one of its contexts, or leave the context empty for its current-context.`);
        }
      }
      if (kubeconfig !== undefined) {
        const reply = await this.set(deckId, "kubeconfig", kubeconfig);
        if (reply.state !== "answered") return reply;
      }
      return this.set(deckId, "context", context);
    },
    async kubeContexts(deckId, kubeconfig) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      // The kubeconfig the step leaves in effect, as the daemon reads it (fix
      // round 6): the fixture's own file lists its contexts; any other path
      // is a file the fixture machine does not have.
      const path = kubeconfig ?? of(deckId).get("kubeconfig") ?? "";
      if (path.trim() === "" || path === FIXTURE_KUBE_CONTEXTS.files[0]) return { state: "answered", answer: structuredClone(FIXTURE_KUBE_CONTEXTS) };
      return { state: "answered", answer: { files: [path], contexts: [], problems: [`${path} could not be read: No such file or directory (os error 2)`] } };
    },
    async discover(deckId) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      return { state: "answered", answer: structuredClone(FIXTURE_DISCOVERY) };
    },
    async test(deckId) {
      if (older(deckId)) return { state: "unsupported", message: OLDER };
      if (options.checkReport) return { state: "answered", answer: bridged(FIXTURE_CHECK_REPORTS[options.checkReport]) };
      const missing = ["control_api", "router", "image"].filter((key) => !of(deckId).has(key));
      const settings: SubstratePiece = missing.length
        ? {
            id: "settings",
            label: "Settings",
            mark: "FAIL",
            state: "fail",
            message: `Not set: ${missing.join(", ")}.`,
            remedy: `Set each one with \`dot-agent-deck substrate set <key> <value>\`, e.g. \`dot-agent-deck substrate set ${missing[0]} <value>\`.`,
          }
        : { id: "settings", label: "Settings", mark: "ok  ", state: "pass", message: "Every required setting is set." };
      const kubeconfig: SubstratePiece = {
        id: "kubeconfig",
        label: "Kubeconfig",
        mark: "FAIL",
        state: "fail",
        message: "there is no kubeconfig at /home/dev/.kube/config",
        remedy: "Point the deck at a kubeconfig on the daemon's machine: `dot-agent-deck substrate set kubeconfig /path/to/kubeconfig`.",
      };
      const skipped = (id: string, label: string, why: string): SubstratePiece => ({ id, label, mark: "skip", state: "skipped", message: why });
      const pieces: SubstratePiece[] = [
        settings,
        kubeconfig,
        skipped("cluster", "Cluster", "Not checked: the kubeconfig is not usable."),
        skipped("control_api", "Control API", "Not checked: the kubeconfig is not usable."),
        skipped("atespace", "Atespace", "Not checked: the kubeconfig is not usable."),
        // The preview's settings name no credential Secret when this check runs.
        {
          id: "credentials",
          label: "Credentials",
          mark: "note",
          state: "info",
          message: "No credential Secret is set, so agents in Substrate get no model key or git token from the deck. Name one with `dot-agent-deck substrate set anthropic_key_secret <namespace/secret/key>` (or openai_key_secret, git_token_secret).",
        },
        skipped("router_identity", "Router identity", "Not checked: the kubeconfig is not usable."),
        skipped("router", "Router", "Not checked: the kubeconfig is not usable."),
        {
          id: "router_scope",
          label: "Router identity's reach",
          mark: "note",
          state: "info",
          message: `The router identity (spiffe://cluster.local/ns/ate-system/sa/atenet-client) reaches every actor in the cluster, in every atespace, not only this deck's (${FIXTURE_ATESPACE}): Substrate's router checks the identity, not the atespace. Whoever can use this deck's kubeconfig can obtain the same identity.`,
        },
        { ...FIXTURE_SNAPSHOTS, label: "Snapshots", mark: "note" },
      ];
      return {
        state: "answered",
        answer: { ok: false, atespace: FIXTURE_ATESPACE, pieces, verdict: VERDICT_NOT_YET },
      };
    },
  };
}

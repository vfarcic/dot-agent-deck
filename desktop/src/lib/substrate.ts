/**
 * PRD #2662 — connecting a deck to Agent Substrate, as the webview sees it.
 *
 * The settings belong to the deck's daemon (its `substrate.toml`, on the deck's
 * own machine), so every call here names the deck and goes to its daemon
 * through the Tauri commands `substrate_settings`, `substrate_set` and
 * `substrate_test` (`src-tauri/src/substrate.rs`). Nothing is kept in
 * `desktop.toml` or `localStorage`: a value lives in the daemon's file and
 * nowhere else, and no setting holds a secret (each is a name, a size or a
 * choice).
 *
 * The words — each setting's description, the source words `set` / `default` /
 * `unset` / `installed`, the check's piece labels, marks and verdict, and the
 * sentence for a deck outside a cluster — all come from the daemon or the Rust
 * bridge, so the TUI, the CLI and this app say the same thing.
 */

/** What closing one agent in Substrate, or a `team` of them, deletes: the TUI's words (`closing_deletes` in `src/agent_pty.rs`). */
export function closingDeletes(team: boolean): string {
  return team ? "The agents' sandboxes and everything in them will be deleted." : "The agent's sandbox and everything in it will be deleted.";
}

/** Where the value a deck uses for a setting came from. */
type SubstrateSource = "set" | "default" | "unset" | "installed";

export interface SubstrateEntry {
  key: string;
  /** The value in effect; absent when the setting has none. */
  value?: string;
  source: SubstrateSource;
  description: string;
}

export interface SubstrateSettingsView {
  /** The settings file on the deck's machine. */
  file: string;
  entries: SubstrateEntry[];
  /** Stored values the daemon refuses, as `key: reason`. */
  problems: string[];
}

type SubstratePieceState = "pass" | "fail" | "skipped" | "info" | "warn";

interface SubstratePiece {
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

/** A deck's answer, or that it is not a deck in a cluster (`message` says so). */
type SubstrateReply<T> = { state: "answered"; answer: T } | { state: "unsupported"; message: string };

/**
 * A change's answer: also `unconfirmed` when the request went out and no
 * readable answer came back in time, so it may or may not have been saved
 * (`message` is the TUI's sentence for it).
 */
type SubstrateSetReply = SubstrateReply<SubstrateSettingsView> | { state: "unconfirmed"; message: string };

/** The daemon verbs, per deck. A refusal rejects with the daemon's reason. */
export interface SubstrateApi {
  settings(deckId: string): Promise<SubstrateReply<SubstrateSettingsView>>;
  set(deckId: string, key: string, value: string): Promise<SubstrateSetReply>;
  test(deckId: string): Promise<SubstrateReply<SubstrateReport>>;
}

/** What the app says when Substrate is asked for and no deck it shows is one in a cluster: `ONLY_IN_A_CLUSTER` in `src/substrate/cluster_deck.rs`. */
export const ONLY_IN_A_CLUSTER = "Agents run in Substrate only on a deck installed in the cluster.";

/** The decks the panel can choose from: the ones in a cluster that the app is showing. */
export interface SubstrateDeckChoice {
  id: string;
  label: string;
}

/**
 * The decks the Substrate panel offers, from the app's fleet in its order,
 * with the selected deck first: the panel opens on the first, so the settings
 * it shows, saves and checks are the selected deck's. A deck outside a cluster has no Substrate settings and is left out, as
 * is one with no id yet.
 */
export function substrateDeckChoices(fleet: readonly { id?: string; label: string; clusterDeck?: boolean }[], selectedId?: string): SubstrateDeckChoice[] {
  const choices = fleet.filter((deck): deck is typeof deck & SubstrateDeckChoice => !!deck.id && deck.clusterDeck === true).map(({ id, label }) => ({ id, label }));
  const selected = choices.findIndex((deck) => deck.id === selectedId);
  if (selected <= 0) return choices;
  return [choices[selected], ...choices.slice(0, selected), ...choices.slice(selected + 1)];
}

const SOURCES: readonly SubstrateSource[] = ["set", "default", "unset", "installed"];
const STATES: readonly SubstratePieceState[] = ["pass", "fail", "skipped", "info", "warn"];

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value);
const str = (value: unknown): string => (typeof value === "string" ? value : "");

function entryOf(value: unknown): SubstrateEntry | undefined {
  if (!isRecord(value) || typeof value.key !== "string") return undefined;
  const source = SOURCES.find((s) => s === value.source);
  if (!source) return undefined;
  return {
    key: value.key,
    value: typeof value.value === "string" ? value.value : undefined,
    source,
    description: str(value.description),
  };
}

const strings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : []);

/** A settings view from the wire, or a throw naming what was wrong with it. */
export function normalizeSettingsView(value: unknown): SubstrateSettingsView {
  if (!isRecord(value) || !Array.isArray(value.entries)) throw new Error("the deck answered no Substrate settings");
  const entries = value.entries.map(entryOf).filter((e): e is SubstrateEntry => e !== undefined);
  const problems = strings(value.problems);
  return { file: str(value.file), entries, problems };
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
function normalizeReport(value: unknown): SubstrateReport {
  if (!isRecord(value) || !Array.isArray(value.pieces)) throw new Error("the deck answered no connection report");
  return {
    ok: value.ok === true,
    atespace: str(value.atespace),
    pieces: value.pieces.map(pieceOf).filter((p): p is SubstratePiece => p !== undefined),
    verdict: str(value.verdict),
  };
}

/** A reply from the wire, with its answer normalized by `answer`. */
function normalizeReply<T>(value: unknown, answer: (value: unknown) => T): SubstrateReply<T> {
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
    async settings(deckId) {
      return normalizeReply(await (await invoke())<unknown>("substrate_settings", { deckId }), normalizeSettingsView);
    },
    async set(deckId, key, value) {
      return normalizeSetReply(await (await invoke())<unknown>("substrate_set", { deckId, key, value }));
    },
    async test(deckId) {
      return normalizeReply(await (await invoke())<unknown>("substrate_test", { deckId }), normalizeReport);
    },
  };
}

/** The fixture deck's atespace, the one the TUI's docs screenshots show. */
const FIXTURE_ATESPACE = "deck-k7m2q4xa";
/** The agent image the fixture deck was installed with. */
const FIXTURE_AGENT_IMAGE = "ghcr.io/vfarcic/dot-agent-deck/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";

/** What the fixture's installation fixed, as the daemon lists it first (`INSTALL` in `src/agent_link/direct.rs`). */
const FIXTURE_INSTALL: ReadonlyArray<[string, string, string]> = [
  ["control_api", "api.ate-system.svc:443", "The address (host:port) of Substrate's control API, as this deck's daemon reaches it."],
  ["router", "atenet-router.ate-system.svc:8444", "The address (host:port) of Substrate's router (its CONNECT-TLS listener), as this deck's daemon reaches it."],
  ["atespace", FIXTURE_ATESPACE, "The atespace that holds this deck's agents, one per deck."],
  ["agent_image", FIXTURE_AGENT_IMAGE, "The container image this deck's agents run in unless image names another, pinned by digest: the one the deck was installed with."],
];

/** The keys in the order the daemon answers them, with the default each takes when unset and the fixture's descriptions. */
const FIXTURE_KEYS: ReadonlyArray<[string, string | undefined, string]> = [
  ["image", undefined, "A project's own container image for this deck's agents, in place of agent_image, pinned by digest (name@sha256:…), as Substrate requires."],
  ["anthropic_key_secret", undefined, "The Kubernetes Secret holding the Anthropic API key for OpenCode agents, and for Claude Code agents unless claude_sign_in is subscription, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to Anthropic; the agent itself never holds it."],
  ["claude_sign_in", "api_key", "How Claude Code agents in Substrate sign in to Anthropic: api_key uses anthropic_key_secret; subscription uses claude_token_secret, a token made with claude setup-token. OpenCode keeps anthropic_key_secret for Anthropic models. Applies from the next agent start. Default: api_key."],
  ["claude_token_secret", undefined, "The Kubernetes Secret holding a Claude subscription token made with claude setup-token, as namespace/secret/key, for Claude Code agents when claude_sign_in is subscription. Substrate's gateway adds it to the agent's requests to Anthropic; the agent itself never holds it."],
  ["openai_key_secret", undefined, "The Kubernetes Secret holding the OpenAI API key for Codex and OpenCode agents, as namespace/secret/key. Substrate's gateway adds the key to the agent's requests to OpenAI; the agent itself never holds it."],
  ["git_token_secret", undefined, "The Kubernetes Secret holding a git token for every agent's git and gh, as namespace/secret. It holds two keys: basic, the value git sends (base64 of x-access-token:<token> for GitHub), and token, the token itself for gh. Substrate's gateway adds them to the agent's requests; the agent itself never holds them."],
  ["git_hosts", "github.com", "The git hosts the git token is sent to, comma-separated (github.com, gitlab.example.com). Default: github.com."],
  ["network.allow", undefined, "Hosts every agent in Substrate may reach, comma-separated, beside the package registries: docs.example.com, *.internal.example.com (a * replaces one leftmost label)."],
  ["network.defaults", "on", "on lets every agent reach the common package registries and code hosts (npm, PyPI, crates.io, the Go proxy, GitHub, ghcr.io, Debian); off leaves only the credential and git hosts and network.allow. Default: on."],
  // The fixture deck was installed with 2 CPU and 4Gi as its first default size.
  ["size.cpu", "2", "The CPU of each agent, in cores (2) or millicores (500m), unless its start names another: the deck's default, saved from its installation at its first start and changed only here."],
  ["size.memory", "4Gi", "The memory of each agent (8Gi), unless its start names another: the deck's default, saved from its installation at its first start and changed only here."],
  ["sleep_after", "5m", "How long an idle agent in Substrate waits, with nobody viewing it and no work queued for it, before the deck puts it to sleep (90s, 5m, 1h; at least 1m), or off to keep agents awake. Mail, typing in its pane or opening it wakes it."],
];

const DEFAULTED = new Set(["size.cpu", "size.memory", "sleep_after", "git_hosts", "network.defaults", "claude_sign_in"]);

/** The keys that name a Secret as namespace/secret/key. */
const SECRET_REFS = new Set(["anthropic_key_secret", "claude_token_secret", "openai_key_secret"]);

/** The keys that take a size in bytes. */
const SIZES = new Set(["size.memory"]);

/** The daemon's `CPU_PATTERN`, `CPU_ZERO_PATTERN`, `MEMORY_PATTERN` and `MEMORY_ZERO_PATTERN` (`src/substrate/settings.rs`), which the chart's schema carries too. */
const FIXTURE_CPU = /^([0-9]+(\.[0-9]{1,3})?|[0-9]+m)$/;
const FIXTURE_CPU_ZERO = /^0+(\.0+)?m?$/;
const FIXTURE_MEMORY = /^([0-9]+|[0-9]+(\.[0-9]{1,3})?(Ki|K|k|Mi|M|Gi|G|Ti|T))$/;
const FIXTURE_MEMORY_ZERO = /^0+(\.0+)?[A-Za-z]*$/;

/** A control or direction character, which the daemon refuses in any value. */
const FIXTURE_HIDDEN = /[\p{Cc}\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;
/** A whole Anthropic or OpenAI key, a subset of the daemon's `CREDENTIAL_TOKENS`. */
const FIXTURE_TOKEN = /^(sk-ant-[A-Za-z0-9_-]{73,}|sk-proj-[A-Za-z0-9_-]{42,})$/;

/** What the daemon shows in place of a saved value it withholds because it is not valid (`WITHHELD_VALUE` in `src/substrate/settings.rs`). A client never offers it for editing. */
export const WITHHELD_VALUE = "(not shown: the saved value is not valid)";

/** The fixture's subset of the daemon's validation (`src/substrate/settings.rs`), in its words, enough for the preview and the docs screenshots. It checks a size's form only, not whether the deck can count it. */
function fixtureRefusal(key: string, value: string): string | undefined {
  if (FIXTURE_INSTALL.some(([k]) => k === key)) return `${key} is fixed when the deck is installed in its cluster`;
  if (!FIXTURE_KEYS.some(([k]) => k === key)) return `unknown Substrate setting "${key}"`;
  // The daemon never repeats a value it refuses (MD1 fix round 3), and neither does the fixture: the person's field shows what they typed.
  if (SIZES.has(key) && !FIXTURE_MEMORY.test(value)) return "it is not a size: give it as 4Gi, 512Mi, 20Gi or similar";
  if (SIZES.has(key) && FIXTURE_MEMORY_ZERO.test(value)) return "it is not a usable size";
  if (key === "size.cpu" && !FIXTURE_CPU.test(value)) return "it is not a CPU amount: give cores (2, 1.5) or millicores (500m)";
  if (key === "size.cpu" && FIXTURE_CPU_ZERO.test(value)) return "it is not more than zero";
  if (key === "image") return imageRefusal(value);
  if (key === "sleep_after") return sleepAfterRefusal(value);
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
  control_api: "Control API",
  atespace: "Atespace",
  router_identity: "Router identity",
  router: "Router",
  router_scope: "Router identity's reach",
  credentials: "Credentials",
  certificate_requests: "Certificate requests",
  snapshots: "Snapshots",
  unknown: "Other",
};
const PIECE_MARKS: Readonly<Record<SubstratePieceState, string>> = { pass: "ok  ", fail: "FAIL", skipped: "skip", info: "note", warn: "warn" };
const VERDICT_OK = "The deck can reach Substrate.";
const VERDICT_NOT_YET = "The deck cannot use Substrate yet: fix what failed above, then test again.";

type DaemonPiece = { id: string; state: SubstratePieceState; message: string; remedy?: string };
type DaemonReport = { ok: boolean; atespace: string; pieces: DaemonPiece[] };

/** Names of the check reports the fixture can answer instead of its own (`substrate-check=<name>`). */
export type FixtureCheckReport = "router-pass" | "router-fail" | "credentials-granted" | "credentials-refused" | "certificates-allowed";

const FIXTURE_ROUTER_IDENTITY = "spiffe://cluster.local/ns/deck-k7m2q4xa/sa/dot-agent-deck";
const FIXTURE_PRINCIPAL = "system:serviceaccount:deck-k7m2q4xa:dot-agent-deck";
const FIXTURE_SCOPE: DaemonPiece = {
  id: "router_scope",
  state: "info",
  message: `The router identity (${FIXTURE_ROUTER_IDENTITY}) reaches every actor in the cluster, in every atespace, not only this deck's (${FIXTURE_ATESPACE}): Substrate's router checks the identity, not the atespace. Whoever can read the files of the deck's pod can use it.`,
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
  { id: "settings", state: "pass", message: "Every setting is valid." },
  { id: "control_api", state: "pass", message: `The control API at api.ate-system.svc:443 answered over verified TLS, authenticating as ${FIXTURE_PRINCIPAL}.` },
  { id: "atespace", state: "pass", message: `Atespace ${FIXTURE_ATESPACE} exists (0 actors now) and ${FIXTURE_PRINCIPAL} can create and manage actors in it (editor).` },
  { id: "router_identity", state: "pass", message: "The deck has its router certificate." },
];

/** The router accepting the deck's identity. */
const FIXTURE_ROUTER_PASS: DaemonPiece = {
  id: "router",
  state: "pass",
  message: "The router at atenet-router.ate-system.svc:8444 accepted the deck's identity: it answered 200 (OK) to a CONNECT for a test actor that does not exist. That proves the identity and the route to the router, not that any actor is reachable.",
};

/** A whole check that reached the router, with `credentials` after the atespace, where the daemon puts it. */
function fixtureReached(credentials: DaemonPiece): DaemonPiece[] {
  const [settings, control, atespace, identity] = FIXTURE_REACHED_ROUTER;
  return [settings!, control!, atespace!, credentials, identity!, FIXTURE_ROUTER_PASS, FIXTURE_SCOPE, FIXTURE_SNAPSHOTS];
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
  "router-fail": {
    ok: false,
    atespace: FIXTURE_ATESPACE,
    pieces: [
      ...FIXTURE_REACHED_ROUTER,
      {
        id: "router",
        state: "fail",
        message: "The router at atenet-router.ate-system.svc:8444 did not confirm the deck's identity: it answered 502 (Bad Gateway), where Substrate's router answers 200 once it accepts the identity",
        remedy: "Check that the address the deck was installed with is the CONNECT-TLS listener of Substrate's router; if it is, test again: a 5xx is the router's own trouble.",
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
  // PRD #2662 M9b: a deck whose account may request certificates, which the check warns of.
  "certificates-allowed": {
    ok: true,
    atespace: FIXTURE_ATESPACE,
    pieces: [
      ...FIXTURE_REACHED_ROUTER.slice(0, 3),
      {
        id: "certificate_requests",
        state: "warn",
        message: "this deck's account may request certificates cluster-wide (CertificateSigningRequests), which lets it pass as any part of Substrate. Ask your cluster's administrator to remove that permission.",
      },
      ...FIXTURE_REACHED_ROUTER.slice(3),
      FIXTURE_ROUTER_PASS,
      FIXTURE_SCOPE,
    ],
  },
};

/**
 * PRD #2662 M5a: what the daemon answers an allow with, and says of a network
 * it could not update, in the docs screenshots. The TUI captures wait for the
 * same sentences from the real daemon; `substrate.test.ts` pins this copy to
 * `tests/fixtures/substrate-network-words.json`, which holds them.
 */
export const FIXTURE_NETWORK_WORDS = {
  full: "the agent's network names 257 hosts, more than the 256 Substrate takes in one policy; shorten network.allow",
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
 * daemon's piece order and wording.
 * `checkReport` makes every check answer that report instead,
 * a save of a key in `heldSaves` is sent and never answered, as a daemon
 * still writing it would leave it, a save of a key in `unansweredSaves`
 * is stored and answered as unconfirmed, as the bridge answers a write whose
 * reply was lost, and a save of a key in `unsentSaves` is refused as never
 * sent (`FIXTURE_NOT_SENT`), storing nothing. With `unreadableAfterUnconfirmed`,
 * every reading after an unconfirmed save fails (`FIXTURE_UNREADABLE`).
 * `problems` are listed with every reading, as the daemon lists the sandboxes
 * it could not delete or kept (PRD #2662 M9a).
 */
export function fixtureSubstrateApi(
  options: {
    file?: string;
    checkReport?: FixtureCheckReport;
    heldSaves?: ReadonlySet<string>;
    unansweredSaves?: ReadonlySet<string>;
    unsentSaves?: ReadonlySet<string>;
    unreadableAfterUnconfirmed?: boolean;
    problems?: readonly string[];
  } = {},
): SubstrateApi {
  const stored = new Map<string, Map<string, string>>();
  const file = options.file ?? "/home/dev/.config/dot-agent-deck/substrate.toml";
  const of = (deckId: string) => {
    let map = stored.get(deckId);
    // A cluster deck saves the installation's size at its first start (PRD #2662 M9b), so a fixture deck starts with it stored.
    if (!map) stored.set(deckId, (map = new Map(FIXTURE_KEYS.filter(([key]) => key === "size.cpu" || key === "size.memory").map(([key, fallback]) => [key, fallback] as [string, string]))));
    return map;
  };
  const view = (deckId: string): SubstrateSettingsView => ({
    file,
    problems: [...(options.problems ?? [])],
    entries: [...FIXTURE_INSTALL.map(([key, value, description]): SubstrateEntry => ({ key, value, source: "installed", description })), ...FIXTURE_KEYS.map(([key, fallback, description]): SubstrateEntry => {
      const value = of(deckId).get(key);
      if (value !== undefined) return { key, value, source: "set", description };
      if (DEFAULTED.has(key)) return { key, value: fallback, source: "default", description };
      return { key, source: "unset", description };
    })],
  });
  let unconfirmedOnce = false;
  return {
    async settings(deckId) {
      if (options.unreadableAfterUnconfirmed && unconfirmedOnce) throw new Error(FIXTURE_UNREADABLE);
      return { state: "answered", answer: view(deckId) };
    },
    async set(deckId, key, value) {
      if (options.heldSaves?.has(key)) return new Promise<never>(() => {});
      if (options.unsentSaves?.has(key)) throw new Error(FIXTURE_NOT_SENT);
      // As the daemon does: a control or direction character refuses any value, before it is trimmed.
      if (FIXTURE_HIDDEN.test(value)) throw new Error("it contains a control character or a line break");
      const trimmed = value.trim();
      if (trimmed) {
        const refusal = fixtureRefusal(key, trimmed);
        if (refusal) throw new Error(refusal);
        // The daemon stores a sign-in word in lower case.
        of(deckId).set(key, key === "claude_sign_in" ? trimmed.toLowerCase() : trimmed);
      } else if (key === "size.cpu" || key === "size.memory") {
        // As the daemon's `cluster_deck_edit_refusal`: the deck always has a default size.
        throw new Error(`${key} is the deck's default size, which it always has: give it a new value instead of clearing it`);
      } else {
        of(deckId).delete(key);
      }
      if (options.unansweredSaves?.has(key)) {
        unconfirmedOnce = true;
        return { state: "unconfirmed", message: fixtureUnconfirmed(key) };
      }
      return { state: "answered", answer: view(deckId) };
    },
    async test(deckId) {
      if (options.checkReport) return { state: "answered", answer: bridged(FIXTURE_CHECK_REPORTS[options.checkReport]) };
      // The fixture stores only values it accepted, so every one is valid.
      const settings: SubstratePiece = { id: "settings", label: "Settings", mark: "ok  ", state: "pass", message: "Every setting is valid." };
      const reached = (id: string): SubstratePiece => ({ ...FIXTURE_REACHED_ROUTER.find((piece) => piece.id === id)!, label: PIECE_LABELS[id]!, mark: PIECE_MARKS.pass });
      const pieces: SubstratePiece[] = [
        settings,
        reached("control_api"),
        reached("atespace"),
        // The preview's settings name no credential Secret when this check runs.
        {
          id: "credentials",
          label: "Credentials",
          mark: "note",
          state: "info",
          message: "No credential Secret is set, so agents in Substrate get no model key or git token from the deck. Name one with `dot-agent-deck substrate set anthropic_key_secret <namespace/secret/key>` (or openai_key_secret, git_token_secret).",
        },
        reached("router_identity"),
        { ...FIXTURE_ROUTER_PASS, label: "Router", mark: PIECE_MARKS.pass },
        { ...FIXTURE_SCOPE, label: "Router identity's reach", mark: "note" },
        { ...FIXTURE_SNAPSHOTS, label: "Snapshots", mark: "note" },
      ];
      return {
        state: "answered",
        answer: { ok: settings.state === "pass", atespace: FIXTURE_ATESPACE, pieces, verdict: settings.state === "pass" ? VERDICT_OK : VERDICT_NOT_YET },
      };
    },
  };
}

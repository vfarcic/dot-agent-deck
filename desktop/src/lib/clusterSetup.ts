/**
 * PRD #2662 M9d — Add a deck in a Kubernetes cluster, as the webview sees it,
 * and a cluster deck's readiness.
 *
 * Every field, check, install step and word is the shared library's
 * (`src/cluster_setup/` in the crate), which the TUI draws too. The Tauri
 * commands in `src-tauri/src/cluster_setup.rs` run it; this file only names
 * their answers. The words come from `cluster-setup-words.json`, a copy of
 * the shared ones that a test on the Rust side compares with them.
 *
 * Nothing here checks a value itself: what a field is refused for, and
 * whether its value looks like a credential and so is not shown, is the
 * deck's answer (`review`).
 */
import { fixtureAgentRegistry } from "../data/fixture";
import COMMANDS from "./cluster-setup-commands.json";
import WORDS from "./cluster-setup-words.json";

/** The shared words: labels, sentences and templates (`{name}`, `{path}`, `{seconds}`). */
export const CLUSTER_SETUP_WORDS = WORDS;

/** `template` with `{key}` replaced by `value`, as the shared `words::fill` does. */
export function fillWords(template: string, key: string, value: string): string {
  return template.split(`{${key}}`).join(value);
}

export type SetupField = "kubeconfig" | "cluster" | "namespace" | "name" | "cpu" | "memory" | "storage_class" | "credentials";

export interface CredentialInput {
  /** `anthropic`, `claude-subscription`, `openai` or `git:<host>`. */
  purpose: string;
  /** `namespace/name/key`, or `namespace/name` for a git host. */
  secret: string;
}

/** What the user typed, spelled as the shared `SetupForm` is. */
export interface SetupForm {
  kubeconfig: string;
  context: string;
  namespace: string;
  name: string;
  cpu: string;
  memory: string;
  storage_class: string;
  credentials: CredentialInput[];
}

export function emptySetupForm(): SetupForm {
  return { kubeconfig: "", context: "", namespace: WORDS.defaultNamespace, name: "", cpu: "", memory: "", storage_class: "", credentials: [] };
}

export type ToolState = { state: "found"; version: string } | { state: "missing" } | { state: "too_old"; version: string } | { state: "unread"; why: string };

export interface ToolView {
  state: ToolState;
  usable: boolean;
  /** What to do about it, when it stops something. */
  problem?: string;
  /** The line shown when it is ready. */
  found?: string;
}

export type InstallButtonKind = "install" | "install_anyway" | "show_command" | "show_command_anyway";

/** Whether the button prepares the cluster and shows the command, which first says what it writes. */
export function showsCommand(button: InstallButtonKind): boolean {
  return button === "show_command" || button === "show_command_anyway";
}

export interface InstallButtonView {
  button: InstallButtonKind;
  label: string;
}

export interface Tools {
  kubectl: ToolView;
  helm: ToolView;
  /** The main button before any check ran. */
  install: InstallButtonView;
}

export interface Contexts {
  names: string[];
  current?: string;
}

export interface Refusal {
  field: SetupField;
  /** The credential row, from 0. */
  row?: number;
  message: string;
}

export interface Review {
  check: Refusal[];
  install: Refusal[];
  hidden: { fields: SetupField[]; purposes: number[]; secrets: number[] };
}

export interface CheckLine {
  title: string;
  state: "pass" | "fail" | "skipped" | "info" | "warn";
  /** The CLI's mark: `ok  `, `FAIL`, `skip`, `note` or `warn`. */
  mark: string;
  message: string;
  remedy?: string;
}

export type Checked =
  | { state: "refused"; refusals: Refusal[] }
  | { state: "failed"; why: string }
  | { state: "checked"; lines: CheckLine[]; install: InstallButtonView };

export interface FoundDeck {
  name: string;
  namespace: string;
  id: string;
  running: boolean;
  /** Its name on this computer, when it is already added. */
  here?: string;
  addable: boolean;
}

export interface FoundList {
  decks: FoundDeck[];
  unread?: string;
}

/** A deck now on this computer: its name as it is shown, and what names it, the Daemon selector's token for it (`cluster:<deck id>`). */
export interface AddedDeck {
  name: string;
  selection: string;
}

export interface ShownCommand {
  helm: string;
  valuesFile: string;
  values: string;
  add: string;
  owner: string;
}

export type Installed = { outcome: "added"; deck: AddedDeck } | { outcome: "shown"; shown: ShownCommand };

export type InstallStep = "check" | "prepare" | "helm" | "start" | "add";

export type StepUpdate = { update: "running" } | { update: "note"; text: string } | { update: "done"; text: string } | { update: "failed"; text: string };

export interface InstallProgress {
  step: InstallStep;
  update: StepUpdate;
}

export interface Readiness {
  ready: boolean;
  /** Whether the deck's check could be asked at all. */
  checked: boolean;
  headline: string;
  lines: CheckLine[];
  /** Who does the Substrate owner's step and the command that prints it, when that is missing. */
  owner?: string;
}

/** What the screens ask of this computer and of a deck. A failure rejects with words to show. */
export interface ClusterSetupApi {
  tools(): Promise<Tools>;
  contexts(kubeconfig: string): Promise<Contexts>;
  review(form: SetupForm): Promise<Review>;
  check(form: SetupForm): Promise<Checked>;
  found(kubeconfig: string, context: string): Promise<FoundList>;
  addFound(kubeconfig: string, context: string, id: string): Promise<AddedDeck>;
  /** What Prepare and show the command writes, and where, before it runs; rejects with the fields that stop it. */
  showCommandWrites(form: SetupForm): Promise<string[]>;
  install(form: SetupForm, button: InstallButtonKind, onProgress: (progress: InstallProgress) => void): Promise<Installed>;
  /** The Added screen's: the registered deck `selection` names ({@link AddedDeck}), through its link. */
  readiness(selection: string): Promise<Readiness>;
  /** A cluster deck's section's, from the connected deck itself. */
  deckReadiness(deckId: string): Promise<Readiness>;
  /** Why the setup agent would refuse `command`, before it is started; undefined when it would not. */
  blanketApproval(command: string): Promise<string | undefined>;
}

/** The step's label, the shared one. */
export function stepLabel(step: InstallStep): string {
  return WORDS.steps.find((entry) => entry.step === step)?.label ?? step;
}

/** The field's label and placeholder, the shared ones. */
export function fieldWords(field: SetupField): { label: string; placeholder: string; advanced: boolean } {
  const found = WORDS.fields.find((entry) => entry.field === field);
  return found ? { label: found.label, placeholder: found.placeholder, advanced: found.advanced } : { label: field, placeholder: "", advanced: false };
}

/** How often an added deck's readiness is asked again until it is ready: the TUI's. */
export const ADDED_READINESS_POLL_MS = 15_000;
/** How often a cluster deck's section asks again until it is ready: the TUI's bottom line's. */
export const DECK_READINESS_POLL_MS = 60_000;

type Invoke = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The live API, over the Tauri commands. */
export function tauriClusterSetupApi(invoke: () => Promise<Invoke>): ClusterSetupApi {
  const call = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
    try {
      return await (await invoke())<T>(command, args);
    } catch (error) {
      throw new Error(messageOf(error));
    }
  };
  return {
    tools: () => call<Tools>("cluster_setup_tools"),
    contexts: (kubeconfig) => call<Contexts>("cluster_setup_contexts", { kubeconfig }),
    review: (form) => call<Review>("cluster_setup_review", { form }),
    check: (form) => call<Checked>("cluster_setup_check", { form }),
    found: (kubeconfig, context) => call<FoundList>("cluster_setup_found", { kubeconfig, context }),
    addFound: (kubeconfig, context, id) => call<AddedDeck>("cluster_setup_add_found", { kubeconfig, context, id }),
    showCommandWrites: (form) => call<string[]>("cluster_setup_show_command_writes", { form }),
    async install(form, button, onProgress) {
      const { Channel } = await import("@tauri-apps/api/core");
      const channel = new Channel<InstallProgress>();
      channel.onmessage = onProgress;
      return call<Installed>("cluster_setup_install", { form, button, onProgress: channel });
    },
    readiness: (selection) => call<Readiness>("cluster_setup_readiness", { selection }),
    deckReadiness: (deckId) => call<Readiness>("cluster_setup_deck_readiness", { deckId }),
    async blanketApproval(command) {
      return (await call<string | null>("cluster_setup_blanket_approval", { command })) ?? undefined;
    },
  };
}

/** The fixture's two contexts, the TUI capture's. */
const FIXTURE_CONTEXTS: Contexts = { names: ["kind-dot", "prod-eu"], current: "kind-dot" };
/** The deck the fixture cluster already holds, the TUI capture's. */
const FIXTURE_FOUND: FoundDeck = { name: "review", namespace: "team-b", id: "r3v13wdk", running: true, addable: true };
/** The fixture's stand-in for the deck's token check: made-up keys of the shapes the tests type. */
const FIXTURE_TOKEN = /(ghp_|github_pat_|sk-ant-|sk-proj-)[A-Za-z0-9_-]{20,}/;
/** The fixture's stand-in for the blanket-approval check: some of the options that skip an agent's questions. */
const FIXTURE_BLANKET = /(--dangerously-[a-z-]+|--yolo|--full-auto|bypassPermissions)/;
/** Whether `name` is one of the agents' npm packages, with a version or a tag or without. */
function isAgentPackage(name: string): boolean {
  const at = name.lastIndexOf("@");
  if (at <= 0) return COMMANDS.packages.includes(name);
  const version = name.slice(at + 1);
  return COMMANDS.packages.includes(name.slice(0, at)) && /^[\w+~^-][\w.+~^-]*$/.test(version) && !/\.(tgz|tar|tar\.gz)$/i.test(version);
}

/** Whether `words`, what follows a package runner, start an agent: its options, then an agent's package or program name, and nothing else. */
function runnerStartsKnownAgent(words: string[], flags: string[], windows: boolean): boolean {
  const named: string[] = [];
  let at = 0;
  for (; words[at]?.startsWith("-") && words[at].length > 1; at += 1) {
    const option = words[at];
    if (option === "--") { at += 1; break; }
    if (flags.includes(option)) continue;
    if (option === "-p" || option === "--package") named.push(words[(at += 1)] ?? "");
    else if (option.startsWith("--package=")) named.push(option.slice("--package=".length));
    else if (/^-p/.test(option)) named.push(option.slice(2));
    else return false;
  }
  const word = windows ? words[at]?.toLowerCase() : words[at];
  if (!word) return false;
  return (named.length === 0 && isAgentPackage(word)) || (named.every(isAgentPackage) && fixtureAgentRegistry().some((agent) => agent.id === word));
}

/**
 * Whether the fixture reads `command` as starting an agent the deck knows, directly or behind a bare
 * `devbox run`, `env`, `nohup`, `exec`, `command` or `sudo`, or a package runner. The real check
 * (`src/blanket_approval.rs`) follows more (a launcher's options, a shell's `-c`, quotes, most
 * `NAME=value` assignments); the fixture refuses those. Behind a package runner the two agree on the
 * cases in `cluster-setup-commands.json`, which a test on each side reads.
 */
export function fixtureStartsKnownAgent(command: string, windows = false): boolean {
  if (/(^|\s)[A-Za-z_]\w*=/.test(command) || command.includes("*") || (windows && command.includes("^"))) return false;
  const words = command.trim().replace(/^((devbox\s+run|env|nohup|exec|command|sudo)\s+)*/, "").split(/\s+/);
  if (words[0].startsWith("@")) return false;
  const file = words[0].split(/[\\/]/).pop()!.replace(/(.)\.(exe|cmd|bat)$/i, "$1");
  const program = windows ? file.toLowerCase() : file;
  if (["npx", "pnpx", "bunx"].includes(program)) return runnerStartsKnownAgent(words.slice(1), ["-y", "--yes", "--no", "-q", "--quiet"], windows);
  if (["pnpm", "yarn"].includes(program)) return words[1] === "dlx" && runnerStartsKnownAgent(words.slice(2), ["--silent"], windows);
  return fixtureAgentRegistry().some((agent) => agent.id === program);
}
const FIXTURE_DNS = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/;

/** The fixture's values file: the shared name's shape, namespace, name and a hash of the whole target. */
function fixtureValuesFile(form: SetupForm): string {
  return `/home/dev/.config/dot-agent-deck/cluster-values/${form.namespace.trim()}.${form.name.trim()}.3f9c2a7d41e08b56.yaml`;
}

/** The fixture's check, in the CLI's marks and words: a cluster that passes. */
function fixtureCheckLines(form: SetupForm): CheckLine[] {
  return [
    { title: "Cluster", state: "pass", mark: "ok  ", message: `${form.context} answered: Kubernetes v1.36.0, kubectl v1.36.0` },
    { title: "Substrate", state: "pass", mark: "ok  ", message: "Agent Substrate v1.0.1 is installed" },
    { title: "Permission to install", state: "pass", mark: "ok  ", message: `you may create everything the deck needs in namespace ${form.namespace}` },
    { title: "Storage", state: "pass", mark: "ok  ", message: "the default storage class standard is used" },
    { title: "Name", state: "pass", mark: "ok  ", message: `no deck named ${form.name} in namespace ${form.namespace}` },
    { title: "Agent size", state: "info", mark: "note", message: "the largest worker pool's nodes have 8 CPU and 32Gi: 2 CPU and 8Gi per agent fit four agents on each" },
  ];
}

/**
 * The browser preview's and the screenshots' API: the TUI capture's stand-in
 * cluster. `helm: "missing"` makes the button Prepare and show the command;
 * `substrate: "unread"` makes the check's Substrate line a warning, so the
 * button says anyway; `deckReady` makes every cluster deck's section ready
 * (the default), and `false` waits for the Substrate owner's step.
 */
export function fixtureClusterSetupApi(options: { helm?: "found" | "missing"; substrate?: "unread"; deckReady?: boolean; addedReady?: boolean } = {}): ClusterSetupApi {
  const helmFound = options.helm !== "missing";
  const label = (button: InstallButtonKind) => WORDS.buttons.find((entry) => entry.button === button)?.label ?? button;
  const buttonFor = (checked: boolean): InstallButtonView => {
    const anyway = checked && options.substrate === "unread";
    const button: InstallButtonKind = helmFound ? (anyway ? "install_anyway" : "install") : anyway ? "show_command_anyway" : "show_command";
    return { button, label: label(button) };
  };
  const ownerWaiting = (name: string): Readiness => ({
    ready: false,
    checked: true,
    headline: WORDS.waitingForOwner,
    lines: [{ title: "Atespace", state: "fail", mark: "FAIL", message: `atespace deck-k7m2q4xa does not exist yet`, remedy: "A Substrate owner creates it with the commands owner-commands prints." }],
    owner: `A Substrate owner runs the commands this prints, then the deck checks again on its own: dot-agent-deck cluster-deck owner-commands --context kind-dot --namespace dot-agent-deck --name ${name}`,
  });
  const ready: Readiness = { ready: true, checked: true, headline: "Ready", lines: [] };
  const review = (form: SetupForm): Review => {
    const hidden: Review["hidden"] = { fields: [], purposes: [], secrets: [] };
    const check: Refusal[] = [];
    const fields: [SetupField, string][] = [["kubeconfig", form.kubeconfig], ["cluster", form.context], ["namespace", form.namespace], ["name", form.name], ["cpu", form.cpu], ["memory", form.memory], ["storage_class", form.storage_class]];
    for (const [field, value] of fields) {
      if (FIXTURE_TOKEN.test(value)) {
        hidden.fields.push(field);
        check.push({ field, message: "it looks like a credential, which is never typed here" });
      }
    }
    form.credentials.forEach((row, index) => {
      if (FIXTURE_TOKEN.test(row.purpose)) hidden.purposes.push(index);
      if (FIXTURE_TOKEN.test(row.secret)) hidden.secrets.push(index);
      if (FIXTURE_TOKEN.test(row.purpose) || FIXTURE_TOKEN.test(row.secret)) check.push({ field: "credentials", row: index, message: "it looks like a credential, which is never typed here" });
    });
    if (!form.context.trim() && !check.some((r) => r.field === "cluster")) check.push({ field: "cluster", message: "choose a context of your kubeconfig" });
    if (!hidden.fields.includes("namespace") && !FIXTURE_DNS.test(form.namespace.trim())) check.push({ field: "namespace", message: form.namespace.trim() ? "it is not a DNS label: lowercase letters, digits and hyphens" : "give the namespace the deck goes in" });
    if (!hidden.fields.includes("name") && !FIXTURE_DNS.test(form.name.trim())) check.push({ field: "name", message: form.name.trim() ? "it is not a DNS label: lowercase letters, digits and hyphens" : "give the deck a name" });
    const install = [...check];
    if (!form.cpu.trim()) install.push({ field: "cpu", message: "give the CPU an agent gets, such as 2" });
    if (!form.memory.trim()) install.push({ field: "memory", message: "give the memory an agent gets, such as 8Gi" });
    const order = WORDS.fields.map((entry) => entry.field);
    install.sort((a, b) => order.indexOf(a.field) - order.indexOf(b.field));
    return { check, install, hidden };
  };
  let found: FoundDeck[] = [{ ...FIXTURE_FOUND }];
  /** The decks added here, by what names them. */
  const names = new Map<string, string>();
  const added = (name: string, id: string): AddedDeck => {
    const selection = `cluster:${id}`;
    names.set(selection, name);
    return { name, selection };
  };
  return {
    async tools() {
      return {
        kubectl: { state: { state: "found", version: "v1.36.0" }, usable: true, found: "kubectl v1.36.0 found: Check, Install and the list of decks run it" },
        helm: helmFound
          ? { state: { state: "found", version: "v3.16.2+g13654a5" }, usable: true, found: "helm v3.16.2+g13654a5 found: Install runs it" }
          : { state: { state: "missing" }, usable: false, problem: "helm was not found, so the button prepares the cluster and shows the command and the values file instead, to run or commit. To install from here, install helm 3.14 or later (https://helm.sh/docs/intro/install/) and open this screen again." },
        install: buttonFor(false),
      };
    },
    async contexts() {
      return structuredClone(FIXTURE_CONTEXTS);
    },
    async review(form) {
      return review(form);
    },
    async check(form) {
      const refusals = review(form).check;
      if (refusals.length) return { state: "refused", refusals };
      const lines = fixtureCheckLines(form).map((line) => (line.title === "Substrate" && options.substrate === "unread" ? { ...line, state: "warn" as const, mark: "warn", message: "its version could not be read: the image carries no version tag", remedy: `${label(helmFound ? "install_anyway" : "show_command_anyway")} goes on regardless.` } : line));
      return { state: "checked", lines, install: buttonFor(true) };
    },
    async found() {
      return { decks: structuredClone(found) };
    },
    async showCommandWrites(form) {
      const refusals = review(form).install;
      if (refusals.length) throw new Error(refusals.map((r) => `${fieldWords(r.field).label}: ${r.message}`).join("; "));
      return [
        `In the cluster of context ${form.context}: the namespace ${form.namespace}, created if it is missing, and labelled ate.dev/api-access=true if it is not, so the deck can reach Substrate's control API.`,
        `In namespace ${form.namespace}: the deck's two link Secrets, which hold its keys, created when neither exists yet.`,
        `On this computer: the values file ${fixtureValuesFile(form)}, which names the deck, its size and its credentials' Secrets.`,
      ];
    },
    async addFound(_kubeconfig, _context, id) {
      const deck = found.find((candidate) => candidate.id === id);
      if (!deck) throw new Error("That deck is no longer in the cluster.");
      if (deck.here) throw new Error(fillWords(WORDS.alreadyHere, "name", deck.here));
      found = found.map((candidate) => (candidate.id === id ? { ...candidate, here: candidate.name } : candidate));
      return added(deck.name, deck.id);
    },
    async install(form, button, onProgress) {
      const refusals = review(form).install;
      if (refusals.length) {
        const why = refusals.map((r) => `${fieldWords(r.field).label}: ${r.message}`).join("; ");
        onProgress({ step: "check", update: { update: "failed", text: why } });
        throw new Error(why);
      }
      const step = (step: InstallStep, done: string) => {
        onProgress({ step, update: { update: "running" } });
        onProgress({ step, update: { update: "done", text: done } });
      };
      step("check", "nothing in the check stops the install");
      onProgress({ step: "prepare", update: { update: "running" } });
      onProgress({ step: "prepare", update: { update: "note", text: `namespace ${form.namespace} created` } });
      onProgress({ step: "prepare", update: { update: "done", text: "deck id k7m2q4xa" } });
      const name = form.name.trim();
      if (showsCommand(button)) {
        return {
          outcome: "shown",
          shown: {
            helm: `helm upgrade --install ${name} oci://ghcr.io/vfarcic/charts/dot-agent-deck --kube-context ${form.context} --namespace ${form.namespace} --values ${fixtureValuesFile(form)}`,
            valuesFile: fixtureValuesFile(form),
            values: `name: ${name}\nid: k7m2q4xa\nsize:\n  cpu: "${form.cpu}"\n  memory: ${form.memory}\n`,
            add: `dot-agent-deck remote add ${name} --kubernetes --context ${form.context} --namespace ${form.namespace}`,
            owner: `dot-agent-deck cluster-deck owner-commands --context ${form.context} --namespace ${form.namespace} --name ${name}`,
          },
        };
      }
      step("helm", `release ${name} installed in namespace ${form.namespace}`);
      step("start", "the deck's pod runs as the chart made it");
      step("add", `added as ${name}: dot-agent-deck connect ${name} opens it`);
      return { outcome: "added", deck: added(name, "k7m2q4xa") };
    },
    async readiness(selection) {
      const name = names.get(selection);
      if (name === undefined) throw new Error("That deck is not on this computer.");
      return options.addedReady ? ready : ownerWaiting(name);
    },
    async deckReadiness() {
      return options.deckReady === false ? ownerWaiting("team-deck") : ready;
    },
    async blanketApproval(command) {
      if (!fixtureStartsKnownAgent(command)) return WORDS.setupAgentUnplaced;
      const option = FIXTURE_BLANKET.exec(command)?.[1];
      return option ? `the agent that sets up a deck in a cluster is not started with an option that lets it run commands without asking: start it with a command without ${option}` : undefined;
    },
  };
}

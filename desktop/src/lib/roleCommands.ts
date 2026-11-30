import { modeScopedKey } from "./bridge";
import { escapeControlAndBidi } from "./displayText";
import { normalizeAgentProfile, resolveProfileCommand } from "./profileCommands";
import type { ProjectTrustRole, ProjectTrustView } from "./projectTrust";
import type { AgentProfile } from "../types";

/**
 * Issue #824 — the role-commands editor's words and decisions, kept apart from
 * the sheet so they can be tested without rendering it.
 *
 * The editor reads one orchestration's roles from the deck's review of the
 * project's commands (`projectTrustState`), and writes the commands the user
 * changed back into the project's `.dot-agent-deck.toml` through the deck
 * (`setProjectRoleCommands`), naming the config revision it read. It edits
 * and sends each role's raw `edit` text, never the escaped display strings. Nothing is
 * kept on this device: the agent profiles an earlier version kept are read
 * once, for the migration banner, and are never written again.
 */

/** Which orchestration of which project, on which deck. The editor always names its deck. */
export interface RoleCommandsTarget {
  deckId: string;
  path: string;
  orchestration: string;
}

/**
 * One role's new command, as the deck takes it. `agent` is sent only when the
 * user chose another agent for the role (or the migration banner mapped a
 * saved profile to one): absent, the deck leaves the role's `agent` as it is.
 */
export interface RoleCommandEdit {
  name: string;
  command: string;
  agent?: string;
}

/** One agent the role's Agent selector offers: the deck's registry, by its `agent = "…"` name. */
export interface RoleAgentChoice {
  id: string;
  displayName: string;
}

/**
 * Where an earlier version kept its agent profiles. Read by the migration
 * banner only, and removed only when the user chooses Forget saved commands.
 */
const LEGACY_PROFILES_KEY = modeScopedKey("dot-agent-deck.desktop.agent-profiles.v1");

/** What the editor says above the roles, every time. */
export const WRITES_PROJECT_FILE = "Saving writes these commands into the project's .dot-agent-deck.toml on the daemon's machine, keeping its comments. It is an uncommitted change in that repository.";
/** What it says when the orchestration runs on this daemon now. */
export const LIVE_ORCHESTRATION_WARNING = "This project runs an orchestration on this daemon now. Saving changes its commands, so until you approve them again its roles cannot be restarted.";
/** What it says once a save is written. */
export const SAVED_NOTICE = "Saved to the project's .dot-agent-deck.toml. The new commands need your approval before they run.";
/** What it says once a save that changed nothing is answered. */
export const NOTHING_TO_SAVE = "No command changed, so nothing was written.";
/** The re-approval button after a save. */
export const REVIEW_AND_APPROVE = "Review and approve";
/** The reload button after a stale save, or a save whose outcome is not known. */
export const RELOAD = "Reload";
/** The button that reads the file again after a failed reload. */
export const RETRY = "Retry";
/** What the Agent selector shows for a role that declares no agent. */
export const NO_AGENT_DECLARED = "Not declared";
/** What it says once a save is written but the daemon could not read the new text back. */
export const SAVED_UNREAD_NOTICE = "Saved to the project's .dot-agent-deck.toml, but the daemon could not read the new text back. Reload to see it. The new commands need your approval before they run.";
/** The code the app answers a save with when it was written but not read back (`ROLE_COMMANDS_SAVED_UNREAD` in the desktop crate). */
export const SAVED_UNREAD_CODE = "saved-unread";

/** What it says when reading the orchestration again failed: the last text and the user's changes stay. */
export function reloadFailedSentence(reason: string): string {
  return `The commands could not be read again, so this is still the text read before (${reason}). Your changes are kept. Retry to read the file again.`;
}
/** What it says under a role whose command it cannot show as written. */
export const EDIT_IN_FILE = "This command has a line break or another character this editor cannot show as written, so it is read-only here. Edit it in the project's .dot-agent-deck.toml.";

/** The role's command as the editor edits it, or `undefined` when it is read-only here. */
export function editableCommand(role: Pick<ProjectTrustRole, "edit">): string | undefined {
  return role.edit?.command;
}

/*
 * Issue #824 re-review N1: the drafts are keyed by role names the project
 * spells, and `constructor`, `toString` and `__proto__` are valid ones. So a
 * drafts record has no prototype, is only read by its own properties
 * (`draftOf`) and is only written by copying (`withDraft`): an inherited
 * property or the `__proto__` setter would otherwise stand in for a role.
 */

/** A drafts record with no prototype, holding `entries` as its own properties. */
function draftRecord(entries: Iterable<readonly [string, string]> = []): Record<string, string> {
  const record = Object.create(null) as Record<string, string>;
  for (const [name, command] of entries) Object.defineProperty(record, name, { value: command, enumerable: true, writable: true, configurable: true });
  return record;
}

/** `record`'s own entries as a drafts record with no prototype. */
export function draftsOf(record: Readonly<Record<string, string>>): Record<string, string> {
  return draftRecord(Object.entries(record));
}

/** The draft kept for role `name`, read as an own property only. */
export function draftOf(drafts: Readonly<Record<string, string>>, name: string): string | undefined {
  return Object.hasOwn(drafts, name) ? drafts[name] : undefined;
}

/** `drafts` with role `name`'s draft set to `command`, as a new record. */
export function withDraft(drafts: Readonly<Record<string, string>>, name: string, command: string): Record<string, string> {
  return draftRecord([...Object.entries(drafts), [name, command]]);
}

/** The agent the role declares now, as the Agent selector holds it: `""` when it declares none. */
export function declaredAgent(role: Pick<ProjectTrustRole, "agent">): string {
  return role.agent ?? "";
}

/** The commands the editor starts from: each editable role's, by its raw name, with `kept` laid over them. */
export function initialDrafts(view: Pick<ProjectTrustView, "roles">, kept: Readonly<Record<string, string>> = {}): Record<string, string> {
  const entries: [string, string][] = [];
  for (const role of view.roles) {
    const command = editableCommand(role);
    if (role.edit && command !== undefined) entries.push([role.edit.name, draftOf(kept, role.edit.name) ?? command]);
  }
  return draftRecord(entries);
}

/** The deck's refusal codes the editor words (`src/daemon_protocol.rs`). */
const REFUSALS: readonly { code: string; sentence: (orchestration: string, reason: string) => string }[] = [
  { code: "stale-revision", sentence: () => "The project's .dot-agent-deck.toml changed since it was read, so nothing was saved. Reload to read the new text: your changes are kept, so you can check them and save again." },
  { code: "not-approved", sentence: (orchestration) => `Nothing was saved: the commands of ${orchestration} are not approved as the file now reads. Approve them first (activate the orchestration and approve the review), then save again.` },
  { code: "role-not-in-block", sentence: (orchestration, reason) => `Nothing was saved: role ${reason || "that role"} is not written in ${orchestration}'s own section of the file (it comes from the orchestration it extends). Edit it there, or add the role to this orchestration's section by hand.` },
  { code: "config-write-failed", sentence: (_orchestration, reason) => `Nothing was saved: the daemon could not write the project's .dot-agent-deck.toml${reason ? ` (${reason})` : ""}.` },
  { code: "unresolved", sentence: () => "Nothing was saved: the daemon could not read this project's .dot-agent-deck.toml. Check that it still exists and parses." },
  { code: "no-such-orchestration", sentence: (orchestration) => `Nothing was saved: the project no longer defines ${orchestration}. Reload to see what it defines now.` },
  { code: "ambiguous-orchestration", sentence: (orchestration) => `Nothing was saved: more than one orchestration in the file is named ${orchestration}. Rename one of them in an editor.` },
  { code: "invalid", sentence: (_orchestration, reason) => `Nothing was saved: ${reason || "the daemon refused these commands"}.` },
];

/**
 * The sentence the editor shows for a save that did not answer with the new
 * text, and whether Reload is the remedy. A refusal arrives code first
 * (`stale-revision: …`), and only the deck's own refusal codes say nothing was
 * saved. Anything else — the app giving up waiting, a lost connection, a
 * message without a known code — does not say whether the file changed, so the
 * editor says the outcome is not known and offers Reload (issue #824, Qodo).
 */
export function refusalSentence(message: string, orchestration: string): { sentence: string; reload: boolean } {
  for (const refusal of REFUSALS) {
    if (message === refusal.code || message.startsWith(`${refusal.code}:`)) {
      const reason = message.slice(refusal.code.length + 1).trim();
      return { sentence: refusal.sentence(orchestration, reason), reload: refusal.code === "stale-revision" || refusal.code === "no-such-orchestration" };
    }
  }
  return { sentence: `It is not known whether the commands were saved (${message}). Reload to read the file as it is now: your changes are kept, so you can check them and save again.`, reload: true };
}

/** Whether a save's error is the app saying the file was written but not read back. */
export function isSavedUnread(message: string): boolean {
  return message === SAVED_UNREAD_CODE || message.startsWith(`${SAVED_UNREAD_CODE}:`);
}

/**
 * The roles whose command or agent the user changed, in the review's order,
 * by their raw names. `agents` holds the Agent selector's choices; a role's
 * `agent` is sent only when the choice is another agent than it declares, and
 * its command, changed or not, goes with it.
 */
export function changedRoles(view: Pick<ProjectTrustView, "roles">, drafts: Readonly<Record<string, string>>, agents: Readonly<Record<string, string>> = {}): RoleCommandEdit[] {
  const edits: RoleCommandEdit[] = [];
  for (const role of view.roles) {
    const command = editableCommand(role);
    if (!role.edit || command === undefined) continue;
    const draft = draftOf(drafts, role.edit.name);
    const agent = draftOf(agents, role.edit.name);
    const agentChanged = agent !== undefined && agent !== "" && agent !== declaredAgent(role);
    if ((draft !== undefined && draft !== command) || agentChanged) {
      edits.push({ name: role.edit.name, command: draft ?? command, ...(agentChanged ? { agent } : {}) });
    }
  }
  return edits;
}

/**
 * The user's changes to roles a save did not write, to lay over the text the
 * save answered with: a save, or a migration write, that names some roles
 * leaves the others' edits in the form (issue #824, Greptile).
 */
export function unwrittenDrafts(drafts: Readonly<Record<string, string>>, written: readonly RoleCommandEdit[]): Record<string, string> {
  const names = new Set(written.map((edit) => edit.name));
  return draftRecord(Object.entries(drafts).filter(([name]) => !names.has(name)));
}

/** One stored profile, as the migration banner lists it. */
export interface LegacyProfileCommand {
  /** The role name the profile was matched by. */
  role: string;
  /** The command it would have launched. */
  command: string;
  /** Why it cannot be written, when it cannot (an empty or oversized command). */
  issue?: string;
  /** The last path part of the profile's CLI executable, when it set one: what may name its agent. */
  cli?: string;
  /** The CLI the profile's provider launches by default (`claude` for Anthropic, …), when it has one. */
  providerCli?: string;
}

/** The CLI an earlier version launched for each provider by default. */
const PROVIDER_CLI: Readonly<Record<string, string>> = { Anthropic: "claude", OpenAI: "codex", OpenCode: "opencode" };

/**
 * The agent profiles an earlier version kept on this device, or `undefined`
 * when none are kept. Read as untrusted data: anything that does not parse is
 * treated as nothing kept, and is left where it is.
 */
export function readLegacyProfiles(): LegacyProfileCommand[] | undefined {
  let raw: string | null;
  try {
    raw = window.localStorage.getItem(LEGACY_PROFILES_KEY);
  } catch {
    return undefined;
  }
  return parseLegacyProfiles(raw);
}

/** {@link readLegacyProfiles}'s parse, apart from the storage read. */
export function parseLegacyProfiles(raw: string | null): LegacyProfileCommand[] | undefined {
  if (!raw) return undefined;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return undefined;
  }
  if (!Array.isArray(parsed)) return undefined;
  const commands: LegacyProfileCommand[] = [];
  for (const entry of parsed) {
    if (typeof entry !== "object" || entry === null) continue;
    const profile = entry as Partial<AgentProfile>;
    if (typeof profile.id !== "string" || typeof profile.role !== "string" || typeof profile.command !== "string") continue;
    if (!["string", "undefined"].includes(typeof profile.roleId)) continue;
    const role = profile.roleId || profile.id.replace(/^profile-/, "");
    if (!role || commands.some((known) => known.role === role)) continue;
    // A custom profile's command is its exact text; a generated one is what
    // its fields generate — the command it would have launched.
    const resolution = resolveProfileCommand(normalizeAgentProfile({ ...(profile as AgentProfile), roleId: role }));
    const cli = typeof profile.cli === "string" ? profile.cli.trim().split("/").pop() ?? "" : "";
    const providerCli = typeof profile.provider === "string" && Object.hasOwn(PROVIDER_CLI, profile.provider) ? PROVIDER_CLI[profile.provider] : undefined;
    commands.push({
      role,
      command: resolution.command,
      ...(resolution.issue ? { issue: resolution.issue } : {}),
      ...(cli ? { cli } : {}),
      ...(providerCli ? { providerCli } : {}),
    });
  }
  return commands.length ? commands : undefined;
}

/** Forget the profiles an earlier version kept. Only the banner's Forget calls this. */
export function forgetLegacyProfiles(): void {
  try {
    window.localStorage.removeItem(LEGACY_PROFILES_KEY);
  } catch {
    // Storage that cannot be written keeps them; the banner stays.
  }
}

/**
 * The migration banner's rows for one orchestration: the profiles it can use,
 * and the ones it cannot. Issue #824 re-review N2: `role`, `stored` and
 * `current` are raw, for matching and writing back, and are never rendered;
 * the banner shows the `…Shown` twins, escaped the way the deck's review
 * escapes config text.
 */
export interface LegacyProfilePlan {
  /** A stored command per role this orchestration has, beside the config's current one. */
  matching: {
    /** The role's raw name, which a write sends. */
    role: string;
    /** The review's escaped name for that role. */
    roleShown: string;
    /** The stored command, raw. */
    stored: string;
    /** The stored command, escaped. */
    storedShown: string;
    /** The config's current command, raw when the editor can edit it. */
    current: string;
    /** The review's escaped twin of the config's current command. */
    currentShown: string;
    issue?: string;
    /** The agent a write sends for the role: set only when the profile names one agent and the role declares another. */
    agent?: string;
    /** What the row says about the role's agent. */
    agentNote: string;
  }[];
  /** Stored roles this orchestration does not have, escaped: listed, never written. */
  unused: string[];
}

/**
 * The registry agent a stored profile names, or `undefined` when it names none
 * or two: its CLI's name when that is an agent, else its provider's default
 * CLI's, and nothing when both name an agent and they differ.
 */
export function legacyProfileAgent(profile: Pick<LegacyProfileCommand, "cli" | "providerCli">, agents: readonly RoleAgentChoice[]): string | undefined {
  const known = (name: string | undefined) => (name && agents.some((agent) => agent.id === name) ? name : undefined);
  const byCli = known(profile.cli);
  const byProvider = known(profile.providerCli);
  if (byCli && byProvider && byCli !== byProvider) return undefined;
  return byCli ?? byProvider;
}

/** What a migration row says about the role's agent, and the agent a write sends. */
function legacyAgentPlan(profile: LegacyProfileCommand, role: Pick<ProjectTrustRole, "agent">, agents: readonly RoleAgentChoice[]): { agent?: string; agentNote: string } {
  const declared = declaredAgent(role);
  const mapped = legacyProfileAgent(profile, agents);
  if (mapped === undefined) {
    return { agentNote: declared ? `Agent stays ${declared}: the saved profile does not name one agent.` : "Agent stays undeclared: the saved profile does not name one agent." };
  }
  if (mapped === declared) return { agentNote: `Agent stays ${declared}, as the saved profile names.` };
  return { agent: mapped, agentNote: declared ? `Agent: ${mapped} (the file declares ${declared}).` : `Agent: ${mapped} (the file declares none).` };
}

export function planLegacyProfiles(stored: readonly LegacyProfileCommand[], view: Pick<ProjectTrustView, "roles">, agents: readonly RoleAgentChoice[] = []): LegacyProfilePlan {
  const matching: LegacyProfilePlan["matching"] = [];
  const unused: string[] = [];
  for (const profile of stored) {
    // Matched by the raw name the config spells, which is what a profile kept.
    const role = view.roles.find((candidate) => candidate.edit?.name === profile.role);
    if (!role) {
      unused.push(escapeControlAndBidi(profile.role));
      continue;
    }
    const current = editableCommand(role);
    const issue = profile.issue ?? (current === undefined ? EDIT_IN_FILE : undefined);
    const agent = legacyAgentPlan(profile, role, agents);
    matching.push({
      role: profile.role,
      roleShown: role.name,
      stored: profile.command,
      storedShown: escapeControlAndBidi(profile.command),
      current: current ?? role.command,
      currentShown: role.command,
      ...(issue ? { issue } : {}),
      ...(agent.agent ? { agent: agent.agent } : {}),
      agentNote: agent.agentNote,
    });
  }
  return { matching, unused };
}

/**
 * What Write to this orchestration sends: each matching profile that can be
 * written and differs from the config in its command or its agent, with the
 * agent it maps to when that differs from the declared one.
 */
export function legacyEdits(plan: LegacyProfilePlan): RoleCommandEdit[] {
  return plan.matching
    .filter((row) => !row.issue && row.stored.trim() !== "" && (row.stored !== row.current || row.agent !== undefined))
    .map((row) => ({ name: row.role, command: row.stored, ...(row.agent ? { agent: row.agent } : {}) }));
}

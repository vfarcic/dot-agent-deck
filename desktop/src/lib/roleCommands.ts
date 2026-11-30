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

/** One role's new command, as the deck takes it. `agent` is never sent by this editor. */
export interface RoleCommandEdit {
  name: string;
  command: string;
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
/** The reload button after a stale save. */
export const RELOAD = "Reload";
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

/** The draft kept for role `name`, read as an own property only. */
export function draftOf(drafts: Readonly<Record<string, string>>, name: string): string | undefined {
  return Object.hasOwn(drafts, name) ? drafts[name] : undefined;
}

/** `drafts` with role `name`'s draft set to `command`, as a new record. */
export function withDraft(drafts: Readonly<Record<string, string>>, name: string, command: string): Record<string, string> {
  return draftRecord([...Object.entries(drafts), [name, command]]);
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
 * The sentence the editor shows for a save the deck refused, and whether
 * Reload is the remedy. A refusal arrives code first (`stale-revision: …`);
 * anything without a known code is shown as the deck said it.
 */
export function refusalSentence(message: string, orchestration: string): { sentence: string; reload: boolean } {
  for (const refusal of REFUSALS) {
    if (message === refusal.code || message.startsWith(`${refusal.code}:`)) {
      const reason = message.slice(refusal.code.length + 1).trim();
      return { sentence: refusal.sentence(orchestration, reason), reload: refusal.code === "stale-revision" || refusal.code === "no-such-orchestration" };
    }
  }
  return { sentence: `Nothing was saved: ${message}`, reload: false };
}

/** The roles whose command the user changed, in the review's order, by their raw names. */
export function changedRoles(view: Pick<ProjectTrustView, "roles">, drafts: Readonly<Record<string, string>>): RoleCommandEdit[] {
  const edits: RoleCommandEdit[] = [];
  for (const role of view.roles) {
    const command = editableCommand(role);
    if (!role.edit || command === undefined) continue;
    const draft = draftOf(drafts, role.edit.name);
    if (draft !== undefined && draft !== command) edits.push({ name: role.edit.name, command: draft });
  }
  return edits;
}

/** One stored profile, as the migration banner lists it. */
export interface LegacyProfileCommand {
  /** The role name the profile was matched by. */
  role: string;
  /** The command it would have launched. */
  command: string;
  /** Why it cannot be written, when it cannot (an empty or oversized command). */
  issue?: string;
}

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
    commands.push({ role, command: resolution.command, ...(resolution.issue ? { issue: resolution.issue } : {}) });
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
  }[];
  /** Stored roles this orchestration does not have, escaped: listed, never written. */
  unused: string[];
}

export function planLegacyProfiles(stored: readonly LegacyProfileCommand[], view: Pick<ProjectTrustView, "roles">): LegacyProfilePlan {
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
    matching.push({
      role: profile.role,
      roleShown: role.name,
      stored: profile.command,
      storedShown: escapeControlAndBidi(profile.command),
      current: current ?? role.command,
      currentShown: role.command,
      ...(issue ? { issue } : {}),
    });
  }
  return { matching, unused };
}

/** What Write to this orchestration sends: each matching profile that can be written and differs from the config. */
export function legacyEdits(plan: LegacyProfilePlan): RoleCommandEdit[] {
  return plan.matching
    .filter((row) => !row.issue && row.stored.trim() !== "" && row.stored !== row.current)
    .map((row) => ({ name: row.role, command: row.stored }));
}

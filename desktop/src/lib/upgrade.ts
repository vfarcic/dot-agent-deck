import { forecastLine, type ComesBackKind } from "./agentIdentity";
/**
 * PRD #1487 M5 — the desktop's half of upgrading a daemon: the shapes the
 * desktop crate sends, whether to offer the action, and what the user reads.
 *
 * Nothing here decides anything about an upgrade. Whether a daemon is older
 * than the app is worked out in Rust (`daemon_upgrade::upgrade_offer`) and
 * arrives as `connection.upgradeOffer`; what happens to running agents is the
 * daemon's policy, asked through the decision event. This module only renders.
 */
import type { ConnectionView } from "../types";

/** `daemon_upgrade::UpgradeOffer`, as each deck's connection carries it. */
export type UpgradeOffer =
  | { kind: "offered"; from: string; to: string }
  | { kind: "current" }
  | { kind: "daemon-newer"; daemon: string }
  | { kind: "unknown" };

export type UpgradeStage = "installing" | "restarting" | "verifying";

/** One agent a restart would stop (or stopped). */
interface UpgradeStopAgent {
  id: string;
  label: string;
  paneId?: string;
  cwd?: string;
  /** PRD #1790 — what the restart does to this agent; absent when nothing said. */
  comesBack?: { kind: ComesBackKind; reason?: string };
  /** PRD #2662 M5b — what the restart lost of this agent's work; absent when nothing. */
  lostWork?: string;
}

/** One orchestration role a restart would stop (or stopped). */
interface UpgradeStopRole {
  paneId: string;
  role: string;
  orchestration: string;
  isOrchestrator: boolean;
}

export interface UpgradeStopSet {
  agents: UpgradeStopAgent[];
  roles: UpgradeStopRole[];
}

type NotRestartedReason =
  | { kind: "kept-by-user"; atStake: UpgradeStopSet }
  | { kind: "no-one-to-ask"; atStake: UpgradeStopSet }
  | { kind: "stale-confirmation"; atStake: UpgradeStopSet }
  | { kind: "another-restart-in-progress" }
  | { kind: "no-daemon-running" }
  | { kind: "installed-build-too-old" }
  | { kind: "older-daemon-busy"; atStake: UpgradeStopSet };

/** `desktop_upgrade_daemon`'s answer — every arm of `UpgradeOutcome`. */
export type UpgradeOutcome =
  | { outcome: "restarted"; fromVersion: string; toVersion: string; stopped: UpgradeStopSet }
  | { outcome: "installed-not-restarted"; fromVersion?: string; installedVersion: string; reason: NotRestartedReason }
  | { outcome: "installed-daemon-too-old"; installedVersion: string; daemonVersion?: string; remedy: string }
  | { outcome: "failed"; stage: UpgradeStage; reason: string; installedVersion?: string; oldDaemonGone?: boolean }
  /** The run stopped without an outcome, so how far it got is not known. */
  | { outcome: "interrupted" };

/**
 * Whether an upgrade ended the deck's terminal sessions with the daemon that
 * was running — after a restart, and after a failure the crate marks
 * `oldDaemonGone` (the old daemon accepted, or stopped answering as itself),
 * and after a run that stopped unexpectedly, which may have got that far. The
 * crate detaches them on the same answer (`settle_run`).
 */
export function upgradeEndedDeckSessions(outcome: UpgradeOutcome): boolean {
  return outcome.outcome === "restarted"
    || outcome.outcome === "interrupted"
    || (outcome.outcome === "failed" && outcome.oldDaemonGone === true);
}

/** `desktop://upgrade-progress`. */
export interface UpgradeProgressEvent {
  deckId: string;
  /**
   * The id the caller chose for this upgrade before starting it; the bridge
   * hands a run's caller only the events carrying its own (Qodo 4208054166).
   */
  attemptId: string;
  upgradeId: string;
  progress: { stage: UpgradeStage; detail?: string | null };
}

/** `desktop://upgrade-decision`: "restarting stops these — restart now?". */
export interface UpgradeDecisionEvent {
  deckId: string;
  attemptId: string;
  upgradeId: string;
  /**
   * This question's own id. Asked again (what would stop changed), it is a new
   * one, and an answer must name the question it answers (Greptile 4208066960).
   */
  questionId: number;
  atStake: UpgradeStopSet;
  /** What would stop changed since the last time this upgrade asked. */
  stale: boolean;
}

export type UpgradeEvent =
  | ({ type: "progress" } & UpgradeProgressEvent)
  | ({ type: "decision" } & UpgradeDecisionEvent);

export type UpgradeChoice = "restart-now" | "keep-current";

/** What a second Upgrade of a deck reads while one is already running in this app. */
export const UPGRADE_ALREADY_RUNNING = "An upgrade of this daemon is already running in this app. Wait for it to finish.";

/**
 * Which flow the dialog runs: **Upgrade** on a remote deck installs this app's
 * version on that machine; **Upgrade** on the local deck (issue #1636) and
 * **Replace daemon** on an incompatible local deck both start the build that
 * came with this app. One procedure underneath, three ways to say it.
 */
export type UpgradeKind = "upgrade" | "local-upgrade" | "replace";

type OfferedConnection = ConnectionView & { upgradeOffer: Extract<UpgradeOffer, { kind: "offered" }> };

/**
 * Whether a deck's card, banner or screen shows **Upgrade** (PRD #1487 D8, D9):
 * a deck whose daemon the crate says is older than this app. A remote deck is
 * offered it whatever its status, beside the Incompatible daemon note too. The
 * local deck is offered it only while it is connected (issue #1636): a refused
 * local daemon's remedy is Replace daemon, the same restart under the name the
 * note gives it.
 */
export function upgradeOffered(connection: ConnectionView): connection is OfferedConnection {
  if (connection.upgradeOffer?.kind !== "offered") return false;
  return connection.deckKind === "remote" || connection.status === "connected";
}

/** Which Upgrade a deck offers: an install on a remote deck, a restart onto this app's build on the local one. */
export function upgradeKindOf(connection: Pick<ConnectionView, "deckKind">): Extract<UpgradeKind, "upgrade" | "local-upgrade"> {
  return connection.deckKind === "remote" ? "upgrade" : "local-upgrade";
}

/**
 * Issue #1636: the local deck the app upgrades on its own, as the TUI does at
 * launch — connected, compatible, and running an older release than this app.
 * Returned with the key the app remembers it by, so one daemon version is
 * upgraded (or asked about) at most once while the app runs: a Keep current
 * daemon answer, or a failure, is not asked again in a loop. The key is the
 * daemon's version and build rather than its process, so a daemon of that
 * same version started again later is not either.
 */
export function localUpgradeAtStart(fleet: readonly { connection: ConnectionView }[]): { connection: OfferedConnection & { deckId: string }; key: string } | undefined {
  for (const { connection } of fleet) {
    if (connection.deckKind === "remote" || connection.deckId === undefined || !upgradeOffered(connection)) continue;
    return {
      connection: connection as OfferedConnection & { deckId: string },
      key: `${connection.deckId}\n${connection.upgradeOffer.from}\n${connection.daemonBuildVersion ?? ""}`,
    };
  }
  return undefined;
}

/** The stage list the progress view walks, in order. */
export const UPGRADE_STAGES: readonly UpgradeStage[] = ["installing", "restarting", "verifying"];

/** What each stage is called while it runs. */
export function stageLabel(stage: UpgradeStage, kind: UpgradeKind): string {
  switch (stage) {
    case "installing":
      return kind === "upgrade" ? "Installing the new version" : "Preparing this app's daemon";
    case "restarting":
      return "Restarting the daemon";
    case "verifying":
      return "Checking the new daemon answers";
  }
}

/** One line per agent and role, for the decision dialog and the outcome. */
export function stopSetLines(set: UpgradeStopSet): string[] {
  const agents = set.agents.map((agent) => {
    const place = [agent.paneId ? `pane ${agent.paneId}` : undefined, agent.cwd ? `in ${agent.cwd}` : undefined].filter(Boolean);
    const line = place.length ? `Agent ${agent.label} (${place.join(", ")})` : `Agent ${agent.label}`;
    /* PRD #1790 — what the restart does to it, in the TUI's words. */
    const forecast = forecastLine(line, agent.comesBack);
    return agent.lostWork ? `${forecast}; ${agent.lostWork}` : forecast;
  });
  const roles = set.roles.map((role) => `Role ${role.role} of ${role.orchestration}, pane ${role.paneId}${role.isOrchestrator ? " (the orchestrator)" : ""}`);
  return [...agents, ...roles];
}

/** How many things a stop set names, as words: "2 agents and 1 orchestration role". */
export function stopSetCount(set: UpgradeStopSet): string {
  const parts: string[] = [];
  if (set.agents.length) parts.push(`${set.agents.length} ${set.agents.length === 1 ? "agent" : "agents"}`);
  if (set.roles.length) parts.push(`${set.roles.length} orchestration ${set.roles.length === 1 ? "role" : "roles"}`);
  return parts.join(" and ") || "nothing";
}

type OutcomeTone = "success" | "neutral" | "failure";

/** What the dialog shows when an upgrade finishes. */
export interface OutcomeView {
  tone: OutcomeTone;
  title: string;
  /** Sentences, in reading order. */
  body: string[];
  /** Agents and roles the outcome names (stopped, or still running). */
  list?: string[];
}

/**
 * `text` with its first letter upper-cased, to open a sentence: a failed
 * install's `installedVersion` can be prose ("an unverified build", when the
 * check after the binary was replaced read no version) rather than a number.
 */
function sentenceStart(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/**
 * The outcome in plain words (CLAUDE.md rule 21): what happened, what is
 * running now, and what the user can do — for every arm, so no result renders
 * as a blank dialog.
 */
export function outcomeView(outcome: UpgradeOutcome, deck: string, kind: UpgradeKind): OutcomeView {
  /* The local deck installs nothing: the app starts the build it came with. */
  const local = kind !== "upgrade";
  const where = local ? "this machine" : deck;
  const button = kind === "replace" ? "Replace daemon" : "Upgrade";
  switch (outcome.outcome) {
    case "restarted": {
      const stopped = outcome.stopped.agents.length + outcome.stopped.roles.length > 0;
      return {
        tone: "success",
        title: kind === "replace" ? "Daemon replaced" : "Daemon upgraded",
        body: [
          `The daemon on ${where} now runs ${outcome.toVersion} (it was ${outcome.fromVersion}).`,
          stopped ? "These were stopped by the restart:" : "Nothing was running, so nothing was stopped.",
        ],
        ...(stopped ? { list: stopSetLines(outcome.stopped) } : {}),
      };
    }
    case "installed-not-restarted": {
      const installed = local ? "" : `${outcome.installedVersion} is installed on ${where}. `;
      const keeps = outcome.fromVersion ? `The daemon keeps running ${outcome.fromVersion}` : "The daemon keeps running";
      const reason = outcome.reason;
      switch (reason.kind) {
        case "kept-by-user":
          return {
            tone: "neutral",
            title: "Daemon kept running",
            body: [`${installed}${keeps}, as you chose, so these keep running:`, local ? `Press ${button} again when they have finished.` : "It switches to the new version the next time it restarts. Press Upgrade again when they have finished."],
            list: stopSetLines(reason.atStake),
          };
        case "no-one-to-ask":
          return {
            tone: "neutral",
            title: "Daemon kept running",
            body: [`${installed}${keeps}, because nobody confirmed stopping these:`, "Try again and choose Restart now, or wait until they have finished."],
            list: stopSetLines(reason.atStake),
          };
        case "stale-confirmation":
          return {
            tone: "neutral",
            title: "Daemon kept running",
            body: [`${installed}${keeps}, because what was running kept changing while you were asked. Running now:`, "Try again once it settles."],
            list: stopSetLines(reason.atStake),
          };
        case "another-restart-in-progress":
          return {
            tone: "neutral",
            title: "Another restart is already running",
            body: [`${installed}Someone else is already restarting this daemon, so it was not restarted from here. Reconnect in a moment to see the result.`],
          };
        case "no-daemon-running":
          return {
            tone: "neutral",
            title: local ? "No daemon was running" : "Installed — no daemon was running",
            body: [local ? `There was no daemon to ${kind === "replace" ? "replace" : "upgrade"}. Start daemon starts the one that came with this app.` : `${installed}No daemon was running there, so nothing was restarted; the next one to start runs the new version.`],
          };
        case "installed-build-too-old":
          return {
            tone: "neutral",
            title: "Installed — the daemon was not restarted",
            body: [
              `${installed}That version is too old to restart the daemon from this app, so ${keeps.charAt(0).toLowerCase()}${keeps.slice(1)}.`,
              `To switch to ${outcome.installedVersion}, run \`dot-agent-deck connect ${deck}\` in a terminal: the TUI on that machine restarts the daemon onto it, asking first when agents are running.`,
            ],
          };
        case "older-daemon-busy":
          return {
            tone: "neutral",
            title: "Daemon kept running",
            body: [
              `${keeps}. It is too old to restart itself, so it is replaced only when nothing is running on it, and these are running:`,
              `Stop them, or let them finish, then press ${button} again.`,
            ],
            list: stopSetLines(reason.atStake),
          };
      }
      break;
    }
    case "installed-daemon-too-old":
      return {
        tone: "neutral",
        title: "Installed — the daemon could not restart itself",
        body: [
          `${outcome.installedVersion} is installed on ${where}, but the daemon running there${outcome.daemonVersion ? ` (${outcome.daemonVersion})` : ""} is too old to be restarted from this app, so it keeps running the old version.`,
          outcome.remedy,
        ],
      };
    case "failed": {
      const doing = outcome.stage === "installing"
        ? (local ? "preparing this app's daemon" : "installing the new version")
        : outcome.stage === "restarting" ? "restarting the daemon" : "checking the restarted daemon";
      // A failed install can still have put the new version in place (the
      // hooks or the deck list failed after it landed), so "nothing changed"
      // is never claimed: the text says what is installed and what runs.
      // A daemon that may have stopped (the restart's reply was lost and it no
      // longer answers as itself) is never said to keep running (Qodo
      // 4201244671).
      const mayHaveStopped = "The daemon that was running may have stopped; Reconnect shows what is answering now.";
      const after = outcome.stage === "verifying"
        ? "The old daemon was asked to restart; Reconnect shows whatever is answering now."
        : outcome.oldDaemonGone === true
          ? outcome.installedVersion && !local
            ? `${sentenceStart(outcome.installedVersion)} is installed. ${mayHaveStopped}`
            : mayHaveStopped
        : outcome.installedVersion && !local
          ? outcome.stage === "installing"
            ? `${sentenceStart(outcome.installedVersion)} is installed, but the upgrade stopped before restarting the daemon, so the daemon that was running keeps running. Press Upgrade again to finish.`
            : `${sentenceStart(outcome.installedVersion)} is installed; the daemon that was running keeps running.`
          : local && outcome.stage === "restarting"
            ? "Reconnect shows which daemon is answering now."
            : "The daemon that was running keeps running.";
      return {
        tone: "failure",
        title: kind === "replace" ? "Replace daemon failed" : "Upgrade failed",
        body: [`It failed while ${doing}: ${outcome.reason}`, after],
      };
    }
    case "interrupted":
      // It may have installed the new version or restarted the daemon before
      // it stopped, so nothing is claimed either way (PRD #1487, Qodo #15).
      return {
        tone: "failure",
        title: kind === "replace" ? "Replace daemon stopped unexpectedly" : "Upgrade stopped unexpectedly",
        body: [
          kind === "replace"
            ? "Replacing the daemon stopped unexpectedly, so it is not known whether the daemon was replaced."
            : local
              ? "The upgrade stopped unexpectedly, so it is not known whether the daemon restarted."
              : `The upgrade stopped unexpectedly, so it is not known whether the new version was installed on ${where} or the daemon restarted.`,
          `Reconnect shows which daemon is answering on ${where} now.`,
        ],
      };
  }
  // Unreachable for a well-formed outcome; an unknown arm from a newer crate
  // still says something true rather than rendering nothing.
  return { tone: "neutral", title: "Upgrade finished", body: ["Reconnect to see what the daemon is running now."] };
}

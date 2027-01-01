import { createContext } from "react";

import { NO_MODE_ID, type NewAgentDraft } from "./newAgentDraft";
import type { FailedStart } from "./repositoryStart";

/**
 * PRD #2662 M9h — **Start again**, on an agent of a deck in a cluster that did
 * not start, or (M9i) was stopped at its memory limit: New agent opens filled in with what that start was given. The
 * TUI's is `t` on the card (`src/ui_repository_form.rs`).
 */
export const START_AGAIN = "Start again";

/** PRD #2662 M9i — the same for an agent that was stopped at its memory limit: the form suggests more. */
export const START_AGAIN_LARGER = "Start again larger";

/** What the button on `agent` says. */
export function startAgainLabel(agent: { outOfMemory?: boolean }): string {
  return agent.outOfMemory ? START_AGAIN_LARGER : START_AGAIN;
}

/** The agent that is started again. */
export interface StartAgainTarget {
  deckId: string;
  agentId: string;
}

/** Opens the filled-in form; absent where no deck can be asked. */
export const StartAgainContext = createContext<((target: StartAgainTarget) => void) | undefined>(undefined);

/** Whether a key is Start again's: `t`, by itself. */
export function isStartAgainKey(event: Pick<KeyboardEvent, "key" | "repeat" | "ctrlKey" | "metaKey" | "altKey">): boolean {
  return event.key === "t" && !event.repeat && !event.ctrlKey && !event.metaKey && !event.altKey;
}

/** `was` as New agent's fields. */
export function startAgainDraft(deckId: string, was: FailedStart): NewAgentDraft {
  const { url, branch, subdirectory } = was.repository;
  return {
    deckId,
    mode: NO_MODE_ID,
    name: was.name ?? "",
    nameTouched: Boolean(was.name),
    command: was.command ?? "",
    commandTouched: Boolean(was.command),
    repository: {
      url,
      branch: branch ?? "",
      subdirectory: subdirectory ?? "",
      starts: was.orchestration !== undefined ? "team" : was.dispatcher ? "dispatcher" : "agent",
      cpu: was.size?.cpu ?? "",
      memory: was.size?.memory ?? "",
      image: was.size?.image ?? "",
      task: was.task ?? "",
    },
  };
}

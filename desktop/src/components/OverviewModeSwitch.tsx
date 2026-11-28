import { useEffect } from "react";
import { LayoutGrid, LayoutList, Network } from "lucide-react";

import type { OverviewMode } from "../lib/agentCards";
import { VOICE_ACTIONS, type VoiceActionContext } from "../lib/voiceActions";

/**
 * PRD #2374 — the agent dashboard's Table | Cards switch, and (PRD #2557)
 * Fleet when the caller offers it. Rendered while the
 * runtime offers cards; each half dispatches through the registry, so "show
 * cards" by voice and a click are one action.
 *
 * It is also where the app starts consuming cards: mounting it calls
 * `consumeCards` (the runtime's `consumeAgentCards`), and until something
 * does, no daemon is subscribed to or read for cards.
 */
export function OverviewModeSwitch({ mode, controls, consumeCards, fleet = false }: { mode: OverviewMode; controls: Pick<VoiceActionContext, "setOverviewMode">; consumeCards?: () => void; fleet?: boolean }) {
  useEffect(() => {
    consumeCards?.();
  }, [consumeCards]);
  return (
    <div className="overview-mode-switch" role="radiogroup" aria-label="Dashboard view" data-testid="overview-mode-switch">
      <button
        type="button"
        role="radio"
        aria-checked={mode === "table"}
        className={mode === "table" ? "is-selected" : undefined}
        data-testid="overview-mode-table"
        aria-label="Table"
        title="Table"
        onClick={() => VOICE_ACTIONS.setOverviewMode.run(controls, { overviewMode: "table" })}
      ><LayoutList size={13} aria-hidden="true" /><span>Table</span></button>
      <button
        type="button"
        role="radio"
        aria-checked={mode === "cards"}
        className={mode === "cards" ? "is-selected" : undefined}
        data-testid="overview-mode-cards"
        aria-label="Cards"
        title="Cards"
        onClick={() => VOICE_ACTIONS.setOverviewMode.run(controls, { overviewMode: "cards" })}
      ><LayoutGrid size={13} aria-hidden="true" /><span>Cards</span></button>
      {/* PRD #2557 — Fleet, offered by the caller only behind the experimental flag and against a daemon with fleet views. */}
      {fleet && (
        <button
          type="button"
          role="radio"
          aria-checked={mode === "fleet"}
          className={mode === "fleet" ? "is-selected" : undefined}
          data-testid="overview-mode-fleet"
          aria-label="Fleet"
          title="Fleet: each dispatcher's view of the work it runs"
          onClick={() => VOICE_ACTIONS.setOverviewMode.run(controls, { overviewMode: "fleet" })}
        ><Network size={13} aria-hidden="true" /><span>Fleet</span></button>
      )}
    </div>
  );
}

import { useEffect } from "react";
import { LayoutList, Network } from "lucide-react";

import type { OverviewMode } from "../lib/overviewMode";
import { reportRefusal, type AppControls } from "../lib/appControls";

/**
 * PRD #2557 — the agent dashboard's Table | Fleet switch, rendered while the
 * caller offers Fleet (the experimental flag, and a daemon with fleet views).
 *
 * It is also where the app starts consuming fleet views: mounting it calls
 * `consume` (the runtime's `consumeFleetViews`), and until something does, no
 * daemon is subscribed to for their doorbells.
 */
export function OverviewModeSwitch({ mode, controls, consume }: { mode: OverviewMode; controls: Pick<AppControls, "setOverviewMode"> & Partial<Pick<AppControls, "reportRefused">>; consume?: () => void }) {
  useEffect(() => {
    consume?.();
  }, [consume]);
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
        onClick={() => reportRefusal(controls.setOverviewMode("table"), controls.reportRefused)}
      ><LayoutList size={13} aria-hidden="true" /><span>Table</span></button>
      <button
        type="button"
        role="radio"
        aria-checked={mode === "fleet"}
        className={mode === "fleet" ? "is-selected" : undefined}
        data-testid="overview-mode-fleet"
        aria-label="Fleet"
        title="Fleet: each dispatcher's view of the work it runs"
        onClick={() => reportRefusal(controls.setOverviewMode("fleet"), controls.reportRefused)}
      ><Network size={13} aria-hidden="true" /><span>Fleet</span></button>
    </div>
  );
}

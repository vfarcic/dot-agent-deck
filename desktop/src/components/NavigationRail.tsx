import type { ReactNode } from "react";
import { LayoutList, Settings2 } from "lucide-react";
import type { ConnectionView } from "../types";
import type { RailScreen, ShellOverlayState } from "../hooks/useShellOverlays";
import { DISPLAY_LIMITS, displayText } from "../lib/displayText";
import { VOICE_ACTIONS, type VoiceActionContext } from "../lib/voiceActions";
import logoUrl from "../assets/logo.svg";

/** What the rail's entries dispatch against — the registry members they need, and no more. */
export type RailContext = Pick<VoiceActionContext, "navigate" | "openOverlay" | "closeOverlays">;

/**
 * Issue #1197 — the app's ONE navigation rail.
 *
 * It used to be rendered twice, by the deck and by the overview, with different
 * entries: the overview's offered Deck and Overview alone, so selecting it made
 * Settings and the deck's panels vanish. It is now rendered once, by whichever
 * shell owns the screens, with the same entries on every screen; only which one
 * is current changes.
 *
 * `aria-current="page"` names the Dashboard while no overlay is open, and the
 * overlay's own entry while one is. An agent pane opened from the overview
 * keeps Dashboard current, because the overview is what stays mounted beneath
 * it.
 *
 * Every entry still dispatches through the action registry (PRD #802 M2).
 * Settings opens over the Dashboard.
 */
export function NavigationRail({ screen, overlays, context, connection, update }: { screen: RailScreen; overlays: ShellOverlayState; context: RailContext; connection: ConnectionView; /** Issue #1635: the newer-release notice, which renders nothing while there is none. */ update?: ReactNode }) {
  const overlayOpen = Boolean(overlays.settings);
  return (
    <aside className="rail" aria-label="Primary navigation">
      {/* Issue #746: `assets/logo.svg` is a copy of assets/brand/logo.svg written by
          scripts/brand-icons.sh — edit the master and rerun that, never this copy. */}
      <img className="brand-mark" src={logoUrl} alt="DOT Deck" width={36} height={36} />
      <nav>
        <RailButton icon={LayoutList} label="Dashboard" active={screen === "overview" && !overlayOpen} onClick={() => VOICE_ACTIONS.openOverview.run(context)} testId="open-overview" />
        <RailButton icon={Settings2} label="Settings" active={overlays.settings} onClick={() => VOICE_ACTIONS.openSettings.run(context)} testId="open-settings" />
      </nav>
      <div className="rail-bottom">
        {update}
        {/* PRD #741 final audit F5: `connection.message` is daemon-supplied —
            it embeds the REMOTE daemon's `build_version`, which is an
            unvalidated string on the wire — and `safe_message` on the Rust
            side covers category `Cc` only, so the bidi controls reach here
            intact. Same seam treatment as every other daemon string. */}
        <span className={`connection-lamp connection-${connection.status}`} title={connection.message ? displayText(connection.message, DISPLAY_LIMITS.message) : undefined} />
      </div>
    </aside>
  );
}

function RailButton({ icon: Icon, label, active, onClick, testId }: { icon: typeof LayoutList; label: string; active?: boolean; onClick: () => void; testId?: string }) {
  return <button className={active ? "is-active" : ""} aria-current={active ? "page" : undefined} title={label} onClick={onClick} data-testid={testId}><Icon size={18} /><span>{label}</span></button>;
}

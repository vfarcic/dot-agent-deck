/**
 * PRD #2905 — the What's new section: **Show what's new** opens the list that
 * is still due, or, once it was dismissed, the list of what changed since the
 * version run before this one. Reading the list records nothing, and closing
 * it dismisses it as closing the startup list does; it then shows again at
 * startup only after the next upgrade. The section stores nothing in the
 * settings document, which is why it implements `SettingsPanelProps` and reads
 * none of it.
 */
import { useContext } from "react";
import { Sparkles } from "lucide-react";
import type { SettingsPanelProps } from "../lib/settingsContract";
import { WhatsNewContext } from "../lib/whatsNew";

export function WhatsNewPanel(_props: SettingsPanelProps) {
  const { show } = useContext(WhatsNewContext);
  return (
    <div className="settings-body">
      <div className="settings-row">
        <span className="settings-row-label" id="whats-new-show-label">What changed in this version</span>
        <button type="button" aria-describedby="whats-new-show-label" className="button secondary" disabled={!show} onClick={() => show?.()}>
          <Sparkles size={13} aria-hidden="true" />
          Show what's new
        </button>
      </div>
      <p className="settings-hint">The list shows by itself after each upgrade, until you dismiss it. The list's Ask your agent button starts one agent that explains everything in it.</p>
    </div>
  );
}

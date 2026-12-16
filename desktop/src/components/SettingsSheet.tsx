/**
 * The settings surface (PRD #803 M3): the sixth overlay and the footer line
 * that answers "where did that go?".
 *
 * A pure rendering component. The section registry it renders lives in
 * `lib/settingsRegistry.ts`, so a feature adding a section never opens this
 * file — which is what makes the contract in `lib/settingsContract.ts` true
 * rather than aspirational.
 *
 * A `config-sheet` rather than a screen, matching the four panels in
 * `ConfigurationPanels.tsx`. The app has no navigation model on `main` — one
 * always-mounted deck with five overlay booleans over it — and the sheet is
 * what a user of this app already recognises. It also keeps this independent of
 * PR #779's landing, which introduces the first `DeckView` union; if that turns
 * the rail into real navigation, Settings becomes a view and the panel
 * components move unchanged.
 *
 * **The section column appears only once there are at least two sections.** A
 * 232px list holding one entry beside ~700px of panel reads as unfinished work
 * rather than as a deliberate scope boundary, and the alternative — a footnote
 * naming what will land there later — would bake an opinion about the
 * container's future contents into the container, which is the specific thing
 * PRD #803 exists to avoid. Collapsing bakes in nothing: the registry still
 * drives the layout, so the column returns by itself the moment #741 or #802
 * adds a row. `SettingsSheet.test.tsx` pins both directions with stub sections,
 * so the column is provably real rather than asserted in a comment.
 */
import { useEffect, useState } from "react";
import { FileCog, X } from "lucide-react";
import { useOverlaySheet } from "../hooks/useInertBackground";
import type { DesktopSettingsDto } from "../lib/bridge";
import type { SettingsPanelProps, SettingsSection } from "../lib/settingsContract";
import { SETTINGS_SECTIONS } from "../lib/settingsRegistry";
import { onSettingsSection } from "../lib/settingsRequests";
import type { RuntimeMode } from "../types";

interface SettingsSheetProps {
  open: boolean;
  onClose: () => void;
  settings: DesktopSettingsDto;
  onSave: SettingsPanelProps["onSave"];
  saveError?: string;
  /** Where the document lives; absent in the browser preview and if the read failed. */
  path?: string;
  /**
   * Why the document at `path` is not in use, as the backend reported it
   * (issue #1072). Present, the footer renders this instead of the path.
   */
  problem?: string;
  loaded: boolean;
  mode: RuntimeMode;
  /**
   * The registry to render. Defaults to `SETTINGS_SECTIONS` from
   * `lib/settingsRegistry.ts`; the app leaves Substrate out of it while it shows
   * no deck in a cluster (PRD #2662). It also makes the two-section layout
   * testable while the real registry holds one row — the
   * collapse below is otherwise a claim no test can reach until #741 or #802
   * lands.
   */
  sections?: SettingsSection[];
}

export function SettingsSheet({ open, onClose, settings, onSave, saveError, path, problem, loaded, mode, sections = SETTINGS_SECTIONS }: SettingsSheetProps) {
  const [activeId, setActiveId] = useState(sections[0]?.id ?? "");
  // PRD #2662: a command that opens Settings on one section (`open_substrate_settings`)
  // asks for it here; a section this sheet does not hold is ignored.
  useEffect(
    () =>
      onSettingsSection((id) => {
        if (sections.some((section) => section.id === id)) setActiveId(id);
      }),
    [sections],
  );
  const sheet = useOverlaySheet<HTMLElement>(open, onClose);
  if (!open) return null;

  const active = sections.find((section) => section.id === activeId) ?? sections[0];
  const Panel = active?.component;
  // One section is a full-width panel with no column to choose from; two or
  // more is a list beside a panel. See the note at the top of this file.
  const withColumn = sections.length > 1;

  return (
    <div className={sheet.raised ? "sheet-backdrop is-raised" : "sheet-backdrop"} role="presentation" onMouseDown={onClose}>
      <section
        ref={sheet.ref}
        tabIndex={-1}
        className="config-sheet settings-sheet"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
        data-testid="settings-panel"
        onMouseDown={(event) => event.stopPropagation()}
      >
        {/* One line: the title and the close button. The `APPLICATION SETTINGS`
            eyebrow that used to sit over it was the same word twice, and the
            description under it went in the round before (see the text rule in
            `docs/develop/desktop-gui.md`), which left the shared
            `.sheet-header` reserving 92px for a stack of three to hold one. The
            modifier is what scopes the override away from the four
            `ConfigurationPanels` sheets, which all still carry the full stack. */}
        <header className="sheet-header is-title-only">
          <h2 id="settings-title">Settings</h2>
          <button className="icon-button" aria-label="Close settings" onClick={onClose}><X size={18} /></button>
        </header>

        <div className={withColumn ? "settings-layout" : "settings-layout is-single"} data-testid="settings-layout">
          {withColumn && (
            <aside className="settings-sections">
              <nav aria-label="Settings sections">
                {sections.map((section) => {
                  const Icon = section.icon;
                  const selected = section.id === active?.id;
                  return (
                    <button
                      key={section.id}
                      className={selected ? "is-selected" : ""}
                      aria-current={selected ? "page" : undefined}
                      data-testid={`settings-section-${section.id}`}
                      onClick={() => setActiveId(section.id)}
                    >
                      <Icon size={15} />
                      <span>{section.label}</span>
                    </button>
                  );
                })}
              </nav>
            </aside>
          )}

          <div className="settings-active" data-testid={active ? `settings-panel-${active.id}` : undefined}>
            {Panel ? <Panel settings={settings} onSave={onSave} saveError={saveError} mode={mode} /> : <div className="configuration-empty">No settings sections are registered.</div>}
          </div>
        </div>

        <footer className="sheet-footer settings-footer">
          <span>
            <FileCog size={13} />
            <SettingsLocation mode={mode} path={path} problem={problem} loaded={loaded} />
          </span>
        </footer>
      </section>
    </div>
  );
}

/**
 * Where the settings live, said honestly in each of the four cases.
 *
 * The browser preview genuinely has no file — `FixtureDeckBridge` keeps
 * settings in `localStorage` and structurally cannot reach the filesystem — so
 * it must not print a plausible-looking path for something that does not exist.
 *
 * A `problem` means the app is on defaults and refuses to save to `path` —
 * because the path is unusable (relative, a directory, a symlink, a FIFO…) or
 * because the document there cannot be read. "Stored in <path>" is false in
 * both, so the footer says what is wrong instead (issue #829). The sentence is
 * `SettingsDocumentProblem::public`, which the backend builds without the path;
 * the app's log carries the half that names it.
 */
function SettingsLocation({ mode, path, problem, loaded }: { mode: RuntimeMode; path?: string; problem?: string; loaded: boolean }) {
  if (mode === "fixture") {
    return <span data-testid="settings-location">Browser preview — kept in this browser's local storage, not in a file.</span>;
  }
  if (problem) {
    return <span data-testid="settings-location" className="is-problem">{problem}</span>;
  }
  if (path) {
    return <span data-testid="settings-location">Stored in <code>{path}</code></span>;
  }
  return <span data-testid="settings-location">{loaded ? "Settings file location unavailable." : "Locating the settings file…"}</span>;
}

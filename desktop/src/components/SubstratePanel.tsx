/**
 * PRD #2662 — the Substrate section: the settings of a deck in a cluster,
 * whose agents run in Agent Substrate. Settings shows it only when the app shows
 * such a deck.
 *
 * The settings belong to the deck's daemon and live in its `substrate.toml`,
 * on the deck's own machine, so this panel reads and writes them through that
 * daemon (`useSettingsBridge().substrate`) and keeps nothing in the settings
 * document it is handed: it implements `SettingsPanelProps` and reads none of
 * it. When the app shows several decks, a Deck row chooses whose settings are
 * shown; each deck has its own. It opens on the first deck it is given, which
 * the app makes the selected one (`substrateDeckChoices`).
 *
 * Once Save is sent, the edit cannot be cancelled until the daemon answers,
 * as in the TUI: the daemon may already have written it. A save's answer
 * changes only the edit that sent it. A save that got no answer in time is
 * not called refused: as in the TUI, the panel says it was not confirmed,
 * closes the edit and reads the stored settings again, and says so still if
 * that reading fails. A save that never left the app (the deck could not be
 * reached, or the request was too big) is refused as not sent, and the edit
 * stays open.
 *
 * What it shows is what the TUI's Substrate connection form shows, in the same
 * words: each setting with its value and where the value comes from (`set`,
 * `default`, `unset` or `set at install`), the
 * daemon's own refusal when a value is refused, the connection check's lines
 * with the CLI's marks, labels and remedies. What the installation fixed, the
 * credentials list among it, is shown without an Edit button.
 *
 * Its controls: Edit, which opens a setting's value for typing in place, and
 * Test connection, which runs the check on the deck shown.
 *
 * PRD #2662 M9d: a setting the installation fixed offers **Change install
 * settings**, the TUI's screen of the same name (Enter on such a row there):
 * what the install fixed, read-only, then the agents' default size, edited
 * in place and saved to the deck at once, and **Ask an agent**. This app can
 * reach this computer's deck, so Ask an agent opens Add a deck on the cluster
 * choice, which starts the setup agent there; where no shell is around the
 * panel to open it, it shows the command to run on this computer instead, as
 * the TUI (attached to the cluster deck, with no way to reach this computer's
 * deck) always does. **Change credentials** (PRD #2662 M9e, `c` as in the
 * TUI) opens the credentials list to change and apply. A deck being removed
 * says so above its settings.
 */
import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { AlertTriangle, ArrowLeft, Bot, KeyRound, Pencil, PlugZap, SlidersHorizontal } from "lucide-react";
import { CLUSTER_SETUP_WORDS as WORDS } from "../lib/clusterSetup";
import { AddDeckOpener } from "./AddDeck";
import { ClusterManageOpener } from "./ClusterManageDialog";
import type { SettingsPanelProps } from "../lib/settingsContract";
import { useSettingsBridge } from "../lib/settingsBridge";
import type { SubstrateEntry, SubstrateReport, SubstrateSettingsView } from "../lib/substrate";
import { credentialRows, sourceWord, WITHHELD_VALUE } from "../lib/substrate";

type Loaded =
  | { state: "loading" }
  | { state: "unsupported"; message: string }
  | { state: "failed"; reason: string }
  | { state: "ready"; view: SubstrateSettingsView };

type Check = { state: "idle" } | { state: "running" } | { state: "failed"; reason: string } | { state: "done"; report: SubstrateReport };

type Edit = { key: string; value: string; saving: boolean; refusal?: string };

const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The settings Change install settings edits: the agents' default size, which the install seeds and the deck keeps (`INSTALL_SIZES` in the TUI). */
const INSTALL_SIZES = ["size.cpu", "size.memory"];

export function SubstratePanel(_props: SettingsPanelProps) {
  const bridge = useSettingsBridge();
  const api = bridge?.substrate;
  const decks = bridge?.substrateDecks ?? [];
  const [deckId, setDeckId] = useState<string | undefined>(decks[0]?.id);
  const deck = decks.find((choice) => choice.id === deckId) ?? decks[0];
  const shownDeck = deck?.id;
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  const [edit, setEdit] = useState<Edit | undefined>(undefined);
  const [saved, setSaved] = useState<string | undefined>(undefined);
  /** The last save the daemon did not confirm, in the TUI's words. */
  const [unconfirmed, setUnconfirmed] = useState<string | undefined>(undefined);
  const [check, setCheck] = useState<Check>({ state: "idle" });
  /** PRD #2662 M9d: Change install settings is open, and whether Ask an agent was pressed there. */
  const [installView, setInstallView] = useState(false);
  const [askedAgent, setAskedAgent] = useState(false);
  const openAddDeck = useContext(AddDeckOpener);
  /* Ask an agent: Add a deck on the cluster where this window has it, or the command to run. */
  const askAgent = () => {
    if (openAddDeck) openAddDeck({ where: "cluster", intro: WORDS.askAgentHere });
    else setAskedAgent(true);
  };
  const openClusterManage = useContext(ClusterManageOpener);
  /** Counts the changes applied to the deck, after which its settings are read again. */
  const [applied, setApplied] = useState(0);
  const changeCredentials = () => {
    if (!openClusterManage || !shownDeck || loaded.state !== "ready" || edit !== undefined) return;
    openClusterManage({ request: { kind: "credentials", selection: shownDeck, rows: credentialRows(loaded.view.entries) }, onDone: (done) => { if (done.ok) setApplied((count) => count + 1); } });
  };
  /** Counts the deck choices, so an answer for an earlier deck is dropped. */
  const generation = useRef(0);
  /** Counts the saves sent, so a save's answer changes only the edit that sent it. */
  const saveRound = useRef(0);
  /**
   * The save round the settings shown are known to be at least as new as: a
   * reading asked for before a later save's answer was shown is dropped,
   * whether it read the settings or failed to, as in the TUI.
   */
  const viewRound = useRef(0);

  useEffect(() => {
    if (!api || !shownDeck) return;
    const asked = ++generation.current;
    setLoaded({ state: "loading" });
    setEdit(undefined);
    setSaved(undefined);
    setUnconfirmed(undefined);
    setCheck({ state: "idle" });
    setInstallView(false);
    setAskedAgent(false);
    viewRound.current = saveRound.current;
    api.settings(shownDeck).then(
      (reply) => {
        if (asked !== generation.current) return;
        setLoaded(reply.state === "unsupported" ? { state: "unsupported", message: reply.message } : { state: "ready", view: reply.answer });
      },
      (error: unknown) => {
        if (asked === generation.current) setLoaded({ state: "failed", reason: reasonOf(error) });
      },
    );
  }, [api, shownDeck, applied]);

  const runTest = useCallback(() => {
    if (!api || !shownDeck) return;
    const asked = generation.current;
    setCheck({ state: "running" });
    setSaved(undefined);
    api.test(shownDeck).then(
      (reply) => {
        if (asked !== generation.current) return;
        if (reply.state === "unsupported") setLoaded({ state: "unsupported", message: reply.message });
        else setCheck({ state: "done", report: reply.answer });
      },
      (error: unknown) => {
        if (asked === generation.current) setCheck({ state: "failed", reason: reasonOf(error) });
      },
    );
  }, [api, shownDeck]);

  const save = () => {
    if (edit) saveEdit(edit);
  };

  const saveEdit = (edit: Edit) => {
    if (!api || !shownDeck || edit.saving) return;
    const asked = generation.current;
    const round = ++saveRound.current;
    const current = () => asked === generation.current && round === saveRound.current;
    const { key, value } = edit;
    setEdit({ ...edit, saving: true, refusal: undefined });
    setUnconfirmed(undefined);
    api.set(shownDeck, key, value).then(
      (reply) => {
        if (!current()) return;
        if (reply.state === "unsupported") {
          setEdit(undefined);
          setLoaded({ state: "unsupported", message: reply.message });
          return;
        }
        if (reply.state === "unconfirmed") {
          // The daemon may have written it: say so, close the edit and show
          // what is stored, as the TUI does.
          setUnconfirmed(reply.message);
          setEdit(undefined);
          setCheck({ state: "idle" });
          // Read after this save: dropped once a later save's answer is shown.
          const readable = () => asked === generation.current && round >= viewRound.current;
          api.settings(shownDeck).then(
            (stored) => {
              if (!readable()) return;
              viewRound.current = round;
              setLoaded(stored.state === "unsupported" ? { state: "unsupported", message: stored.message } : { state: "ready", view: stored.answer });
            },
            (error: unknown) => {
              if (readable()) setLoaded({ state: "failed", reason: reasonOf(error) });
            },
          );
          return;
        }
        const entry = reply.answer.entries.find((e) => e.key === key);
        setSaved(entry?.source === "set" ? `Saved ${key}.` : `Cleared ${key}.`);
        setEdit(undefined);
        viewRound.current = round;
        setLoaded({ state: "ready", view: reply.answer });
        // What the check said was about the settings before the edit.
        setCheck({ state: "idle" });
      },
      (error: unknown) => {
        if (current()) setEdit((open) => open && open.key === key ? { ...open, saving: false, refusal: `${key} was not saved: ${reasonOf(error)}` } : open);
      },
    );
  };

  const beginEdit = (entry: SubstrateEntry) => {
    setSaved(undefined);
    setUnconfirmed(undefined);
    // Start from the stored value; a default is not stored, so saving an
    // untouched edit does not pin it. A withheld value is not the value
    // (MD1 fix round 3, R3-L5): the person types a new one.
    const stored = entry.source === "set" ? (entry.value ?? "") : "";
    setEdit({ key: entry.key, value: stored === WITHHELD_VALUE ? "" : stored, saving: false });
  };

  if (!api) {
    return (
      <div className="settings-body">
        <p className="settings-hint">Substrate settings are read from a deck's daemon, which this window cannot reach.</p>
      </div>
    );
  }

  return (
    <div className="settings-body substrate-panel">
      <p className="settings-hint">A deck in a cluster runs its agents in Agent Substrate. These settings belong to that deck and are kept on it.</p>
      {decks.length > 1 ? (
        <div className="settings-row">
          <label htmlFor="substrate-deck">Deck</label>
          <select id="substrate-deck" value={deck?.id ?? ""} onChange={(event) => setDeckId(event.target.value)}>
            {decks.map((choice) => (
              <option key={choice.id} value={choice.id}>{choice.label}</option>
            ))}
          </select>
        </div>
      ) : deck ? (
        <div className="settings-row">
          <span className="settings-row-label">Deck</span>
          <p className="settings-value">{deck.label}</p>
        </div>
      ) : (
        <p className="settings-hint">No deck is connected.</p>
      )}

      {loaded.state === "loading" && deck && <p className="settings-hint" role="status">Reading the deck's Substrate settings…</p>}
      {loaded.state === "unsupported" && (
        <p className="settings-error" role="alert" data-testid="substrate-unsupported">
          <AlertTriangle size={13} />
          <span>{loaded.message}</span>
        </p>
      )}
      {/* A save that may have been written stays in view when the settings could not be read back after it. */}
      {loaded.state === "failed" && unconfirmed && (
        <p className="settings-error" role="alert" data-testid="substrate-unconfirmed">
          <AlertTriangle size={13} />
          <span>{unconfirmed}</span>
        </p>
      )}
      {loaded.state === "failed" && (
        <p className="settings-error" role="alert">
          <AlertTriangle size={13} />
          <span>{`The settings could not be read: ${loaded.reason}`}</span>
        </p>
      )}

      {loaded.state === "ready" && loaded.view.beingRemoved && (
        <p className="settings-error" role="alert" data-testid="substrate-being-removed">
          <AlertTriangle size={13} />
          <span><strong>{`${WORDS.beingRemovedState}:`}</strong> {WORDS.beingRemoved}</span>
        </p>
      )}

      {loaded.state === "ready" && installView && (
        <div
          className="substrate-install-settings"
          data-testid="substrate-install-settings"
          onKeyDown={(event) => {
            /* `a` asks an agent and `c` changes the credentials, as in the TUI's Change install settings; a letter typed into a field is typing. */
            if ((event.key !== "a" && event.key !== "c") || event.altKey || event.ctrlKey || event.metaKey || edit !== undefined) return;
            const target = event.target;
            if (target instanceof HTMLElement && (target.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName))) return;
            event.preventDefault();
            if (event.key === "a") askAgent();
            else changeCredentials();
          }}
        >
          <h3>{WORDS.changeInstallSettings}</h3>
          <p className="settings-hint">{WORDS.installSettingsLead}</p>
          <table className="substrate-settings" data-testid="substrate-install-fixed">
            <tbody>
              {loaded.view.entries.filter((entry) => entry.source === "installed").map((entry, index) => (
                <tr key={`${entry.key}-${index}`} data-testid={`substrate-install-row-${entry.key}`}>
                  <th scope="row" title={entry.description}><code>{entry.key}</code></th>
                  <td><span className="substrate-value is-muted">{entry.value ?? "—"}</span></td>
                  <td><span className="substrate-source is-installed">{sourceWord(entry.source)}</span></td>
                </tr>
              ))}
            </tbody>
          </table>
          <h4>{WORDS.agentSize}</h4>
          <table className="substrate-settings" data-testid="substrate-install-sizes">
            <tbody>
              {loaded.view.entries.filter((entry) => INSTALL_SIZES.includes(entry.key)).map((entry) => {
                const editing = edit?.key === entry.key ? edit : undefined;
                return (
                  <tr key={entry.key} data-testid={`substrate-row-${entry.key}`} className={editing ? "is-editing" : undefined}>
                    <th scope="row" title={entry.description}><code>{entry.key}</code></th>
                    <td colSpan={editing ? 3 : undefined}>
                      {editing ? (
                        <form className="substrate-edit" onSubmit={(event) => { event.preventDefault(); save(); }}>
                          <input
                            className="settings-input"
                            aria-label={`New value for ${entry.key}`}
                            autoFocus
                            value={editing.value}
                            disabled={editing.saving}
                            placeholder={entry.value}
                            onChange={(event) => setEdit({ ...editing, value: event.target.value, refusal: undefined })}
                            onKeyDown={(event) => {
                              if (event.key === "Escape") {
                                event.stopPropagation();
                                if (!editing.saving) setEdit(undefined);
                              }
                            }}
                          />
                          <button type="submit" className="button primary" disabled={editing.saving}>{editing.saving ? "Saving…" : "Save"}</button>
                          <button type="button" className="button secondary" disabled={editing.saving} onClick={() => setEdit(undefined)}>Cancel</button>
                        </form>
                      ) : (
                        <span className={entry.source === "set" ? "substrate-value" : "substrate-value is-muted"}>{entry.value ?? "—"}</span>
                      )}
                      {editing?.refusal && (
                        <p className="settings-error substrate-refusal" role="alert">
                          <AlertTriangle size={13} />
                          <span>{editing.refusal}</span>
                        </p>
                      )}
                    </td>
                    {!editing && <td><span className={`substrate-source is-${entry.source}`}>{sourceWord(entry.source)}</span></td>}
                    {!editing && (
                      <td>
                        <button type="button" className="icon-button" aria-label={`Edit ${entry.key}`} disabled={edit !== undefined} onClick={() => beginEdit(entry)}>
                          <Pencil size={13} />
                        </button>
                      </td>
                    )}
                  </tr>
                );
              })}
            </tbody>
          </table>
          {unconfirmed ? (
            <p className="settings-error" role="alert" data-testid="substrate-unconfirmed">
              <AlertTriangle size={13} />
              <span>{unconfirmed}</span>
            </p>
          ) : (
            saved && <p className="settings-hint" role="status">{saved}</p>
          )}
          {askedAgent && (
            <div className="substrate-ask-agent" data-testid="substrate-ask-agent" role="status">
              <p>{WORDS.askAgentElsewhere}</p>
              <pre className="cluster-setup-command">{WORDS.setupCommand}</pre>
            </div>
          )}
          <div className="substrate-check-head">
            <button type="button" className="button secondary" data-testid="substrate-install-back" disabled={edit?.saving === true} onClick={() => { setEdit(undefined); setAskedAgent(false); setInstallView(false); }}>
              <ArrowLeft size={13} aria-hidden="true" /> Back
            </button>
            <button
              type="button"
              className="button secondary"
              data-testid="substrate-ask-agent-button"
              disabled={edit !== undefined}
              onClick={askAgent}
            >
              <Bot size={13} aria-hidden="true" /> {WORDS.askAnAgent}
            </button>
            {openClusterManage && (
              <button type="button" className="button secondary" data-testid="substrate-change-credentials" disabled={edit !== undefined} onClick={changeCredentials}>
                <KeyRound size={13} aria-hidden="true" /> {WORDS.changeCredentials}
              </button>
            )}
          </div>
        </div>
      )}

      {loaded.state === "ready" && !installView && (
        <>
          <p className="settings-hint">
            Settings file: <code>{loaded.view.file}</code>
          </p>
          <table className="substrate-settings" data-testid="substrate-settings">
            <thead>
              <tr>
                <th scope="col">Setting</th>
                <th scope="col">Value</th>
                <th scope="col">Source</th>
                <th scope="col"><span className="overview-sr-only">Edit</span></th>
              </tr>
            </thead>
            <tbody>
              {loaded.view.entries.map((entry, index) => {
                const editing = edit?.key === entry.key ? edit : undefined;
                const source = <span className={`substrate-source is-${entry.source}`}>{sourceWord(entry.source)}</span>;
                return (
                  <tr key={`${entry.key}-${index}`} data-testid={`substrate-row-${entry.key}`} className={editing ? "is-editing" : undefined}>
                    <th scope="row" title={entry.description}>
                      <code>{entry.key}</code>
                      <span id={`substrate-description-${entry.key}`} className="overview-sr-only">{entry.description}</span>
                    </th>
                    {/* The row being edited gives the form the Source and Edit columns too, or a long value would not fit in the drawer. */}
                    <td colSpan={editing ? 3 : undefined}>
                      {editing ? (
                        <form
                          className="substrate-edit"
                          onSubmit={(event) => {
                            event.preventDefault();
                            save();
                          }}
                        >
                          <input
                            className="settings-input"
                            aria-label={`New value for ${entry.key}`}
                            aria-describedby={`substrate-description-${entry.key}`}
                            autoFocus
                            value={editing.value}
                            disabled={editing.saving}
                            placeholder={entry.value}
                            onChange={(event) => setEdit({ ...editing, value: event.target.value, refusal: undefined })}
                            onKeyDown={(event) => {
                              if (event.key === "Escape") {
                                event.stopPropagation();
                                if (!editing.saving) setEdit(undefined);
                              }
                            }}
                          />
                          <button type="submit" className="button primary" disabled={editing.saving}>{editing.saving ? "Saving…" : "Save"}</button>
                          {/* Not once Save is sent: the daemon may already have written it. */}
                          <button type="button" className="button secondary" disabled={editing.saving} onClick={() => setEdit(undefined)}>Cancel</button>
                          {source}
                          {/* The TUI shows the selected setting's description; this shows the one being edited. */}
                          <p className="substrate-description" data-testid="substrate-description">{entry.description}</p>
                        </form>
                      ) : (
                        <span className={entry.source === "set" ? "substrate-value" : "substrate-value is-muted"}>{entry.value ?? "—"}</span>
                      )}
                      {editing?.refusal && (
                        <p className="settings-error substrate-refusal" role="alert">
                          <AlertTriangle size={13} />
                          <span>{editing.refusal}</span>
                        </p>
                      )}
                    </td>
                    {!editing && <td>{source}</td>}
                    {!editing && (
                      <td>
                        {entry.source === "installed" ? (
                          <button
                            type="button"
                            className="icon-button"
                            aria-label={`${WORDS.changeInstallSettings}: ${entry.key}`}
                            title={WORDS.changeInstallSettings}
                            data-testid={`substrate-change-install-${entry.key}`}
                            disabled={edit !== undefined || check.state === "running"}
                            onClick={() => { setSaved(undefined); setUnconfirmed(undefined); setAskedAgent(false); setInstallView(true); }}
                          >
                            <SlidersHorizontal size={13} />
                          </button>
                        ) : (
                          <button
                            type="button"
                            className="icon-button"
                            aria-label={`Edit ${entry.key}`}
                            aria-describedby={`substrate-description-${entry.key}`}
                            disabled={edit !== undefined || check.state === "running"}
                            onClick={() => beginEdit(entry)}
                          >
                            <Pencil size={13} />
                          </button>
                        )}
                      </td>
                    )}
                  </tr>
                );
              })}
            </tbody>
          </table>
          {loaded.view.problems.map((problem) => (
            <p key={problem} className="settings-error" role="alert">
              <AlertTriangle size={13} />
              <span>{`Problem: ${problem}`}</span>
            </p>
          ))}
          {unconfirmed ? (
            <p className="settings-error" role="alert" data-testid="substrate-unconfirmed">
              <AlertTriangle size={13} />
              <span>{unconfirmed}</span>
            </p>
          ) : (
            saved && <p className="settings-hint" role="status">{saved}</p>
          )}

          <div className="substrate-check-head">
            <button
              type="button"
              className="button secondary"
              disabled={check.state === "running" || edit !== undefined}
              onClick={runTest}
            >
              <PlugZap size={13} aria-hidden="true" />
              {check.state === "running" ? "Testing…" : "Test connection"}
            </button>
          </div>
          {check.state === "failed" && (
            <p className="settings-error" role="alert">
              <AlertTriangle size={13} />
              <span>{`The check did not finish: ${check.reason}`}</span>
            </p>
          )}
          {check.state === "done" && (
            <div className="substrate-report" data-testid="substrate-report" role="status">
              <ul>
                {/* Review R13-3: a daemon newer than this app can send several
                    pieces it reads as `unknown`, so the key carries the
                    position too. */}
                {check.report.pieces.map((piece, index) => (
                  <li key={`${piece.id}-${index}`} className={`is-${piece.state}`} data-testid={`substrate-piece-${piece.id}`}>
                    <code className="substrate-mark">{`[${piece.mark}]`}</code> <strong>{`${piece.label}:`}</strong> {piece.message}
                    {piece.remedy && <span className="substrate-remedy">{`→ ${piece.remedy}`}</span>}
                  </li>
                ))}
              </ul>
              <p className={check.report.ok ? "substrate-verdict is-ok" : "substrate-verdict is-not-yet"}>{check.report.verdict}</p>
            </div>
          )}
        </>
      )}
    </div>
  );
}

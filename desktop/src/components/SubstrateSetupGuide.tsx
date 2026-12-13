/**
 * PRD #2662 M5c — the **Set up Substrate…** guide: a deck's Substrate
 * settings asked for one step at a time, as the TUI's guide asks for them.
 *
 * The steps, their order, titles and introductions, and which setting each
 * step asks for, are the daemon's (`SETUP_STEPS` and each entry's `step`), so
 * both clients show the same guide. Each setting is a field named by its key;
 * **Next** saves the fields whose value changed, through the same daemon verb
 * the Substrate section's Edit uses, and moves on only once the deck accepted
 * them. A field the deck proposed a value for (the kubeconfig's current
 * context on Cluster, the addresses the cluster exposes on Addresses) starts
 * with that value, so Next saves it unless the person changes it. **Back**
 * shows the previous step and saves nothing; **Leave** closes the guide, and
 * what Next already saved stays saved.
 *
 * Where agents run is two buttons, **This machine** and **Substrate**, each
 * saving `default_runs_in` when pressed. The last step runs the connection
 * check; **Finish** is enabled once a check passes, and **Save without
 * testing** closes the guide without one.
 *
 * Voice: the two placement buttons dispatch `VOICE_ACTIONS.chooseDefaultPlacement`
 * (the `choose_default_placement` row), and Test connection dispatches
 * `VOICE_ACTIONS.testSubstrateConnection`, which runs the check here while the
 * guide is open. "close" leaves the guide.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, Cloud, PlugZap } from "lucide-react";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { onSubstrateTest } from "../lib/settingsRequests";
import type { SubstrateApi, SubstrateEntry, SubstrateReport, SubstrateSettingsView, SubstrateSetupStepInfo } from "../lib/substrate";
import { PLACEMENT_CHOICES, registerGuidePlacement, type Placement } from "../lib/substrateSetup";
import { VOICE_ACTIONS } from "../lib/voiceActions";

/** How the guide ended: Finish after a passing check, Save without testing, or Leave. */
export type SubstrateSetupOutcome = "finished" | "saved" | "left";

export interface SubstrateSetupGuideProps {
  api: SubstrateApi;
  deckId: string;
  /** The deck's name, shown in the title when the app shows several decks. */
  deckName?: string;
  onClose: (outcome: SubstrateSetupOutcome) => void;
}

type Loaded =
  | { state: "loading" }
  | { state: "unsupported"; message: string }
  | { state: "failed"; reason: string }
  | { state: "ready"; view: SubstrateSettingsView };

type Check = { state: "idle" } | { state: "running" } | { state: "failed"; reason: string } | { state: "done"; report: SubstrateReport };

/** The step that asks for `default_runs_in`, which the guide shows as two buttons rather than a field. */
const PLACEMENT_KEY = "default_runs_in";

const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** A daemon too old to number the guide's steps cannot be guided through. */
const NO_STEPS = "This deck's daemon does not describe the guide's steps: it is older than this app. Edit the settings in Settings → Substrate, or restart the daemon on this version (dot-agent-deck daemon restart).";

/** The value a field starts with: what is in effect, else empty. */
const initialValue = (entry: SubstrateEntry) => entry.value ?? "";

/** The settings asked for on step `order`, in the daemon's order. */
const entriesOf = (view: SubstrateSettingsView, order: number) => view.entries.filter((entry) => entry.step?.order === order);

/** The required settings still unset, for the last step's warning. */
const stillUnset = (view: SubstrateSettingsView) => view.entries.filter((entry) => entry.required && entry.source === "unset").map((entry) => entry.key);

export function SubstrateSetupGuide({ api, deckId, deckName, onClose }: SubstrateSetupGuideProps) {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  const [index, setIndex] = useState(0);
  /** Each field's text, by key. */
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  /** The values the fields started with, so Next saves only what changed. */
  const initial = useRef<Record<string, string>>({});
  const [saving, setSaving] = useState(false);
  const [refusal, setRefusal] = useState<string | undefined>(undefined);
  const [contexts, setContexts] = useState<{ contexts: string[]; problems: string[] } | undefined>(undefined);
  const [notes, setNotes] = useState<string[]>([]);
  const [check, setCheck] = useState<Check>({ state: "idle" });
  const [passed, setPassed] = useState(false);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);

  const leave = useCallback(() => onClose("left"), [onClose]);
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, leave);

  const show = useCallback((view: SubstrateSettingsView) => {
    setLoaded({ state: "ready", view });
    const values: Record<string, string> = {};
    for (const entry of view.entries) values[entry.key] = initialValue(entry);
    initial.current = values;
    setDrafts((current) => {
      const next = { ...values };
      // A field the person typed into and the deck has not saved keeps the typing.
      for (const [key, value] of Object.entries(current)) if (value !== (initial.current[key] ?? "") && view.entries.find((e) => e.key === key)?.source !== "set") next[key] = value;
      return next;
    });
  }, []);

  useEffect(() => {
    api.settings(deckId).then(
      (reply) => {
        if (!mounted.current) return;
        if (reply.state === "unsupported") setLoaded({ state: "unsupported", message: reply.message });
        else show(reply.answer);
      },
      (error: unknown) => {
        if (mounted.current) setLoaded({ state: "failed", reason: reasonOf(error) });
      },
    );
  }, [api, deckId, show]);

  const steps: SubstrateSetupStepInfo[] = loaded.state === "ready" ? loaded.view.steps ?? [] : [];
  const step = steps[index];
  const last = steps.length > 0 && index === steps.length - 1;

  /** Fill a field the deck proposed a value for, unless the person already typed one. */
  const propose = useCallback((key: string, value: string | undefined) => {
    if (!value) return;
    setDrafts((current) => ((current[key] ?? "") === "" ? { ...current, [key]: value } : current));
  }, []);

  // Cluster lists the kubeconfig's contexts; Addresses asks the cluster for
  // its addresses. Each is asked once per visit to its step.
  const stepOrder = step?.order;
  useEffect(() => {
    if (loaded.state !== "ready" || stepOrder === undefined) return;
    const keys = entriesOf(loaded.view, stepOrder).map((entry) => entry.key);
    let cancelled = false;
    if (keys.includes("context") && api.kubeContexts) {
      setContexts(undefined);
      api.kubeContexts(deckId).then(
        (reply) => {
          if (cancelled || reply.state !== "answered") return;
          setContexts({ contexts: reply.answer.contexts, problems: reply.answer.problems });
          propose("context", reply.answer.current);
        },
        () => undefined,
      );
    }
    if ((keys.includes("control_api") || keys.includes("router")) && api.discover) {
      setNotes([]);
      api.discover(deckId).then(
        (reply) => {
          if (cancelled || reply.state !== "answered") return;
          propose("control_api", reply.answer.controlApi);
          propose("router", reply.answer.router);
          setNotes(reply.answer.notes);
        },
        (error: unknown) => {
          if (!cancelled) setNotes([`The deck could not look the addresses up: ${reasonOf(error)}`]);
        },
      );
    }
    return () => { cancelled = true; };
    // Asked when the step changes, not on every reading of the settings.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, deckId, stepOrder, loaded.state, propose]);

  /** Save `key` as `value` on the deck; answers the deck's refusal, or `undefined` once saved. */
  const save = useCallback(async (key: string, value: string): Promise<string | undefined> => {
    try {
      const reply = await api.set(deckId, key, value);
      if (reply.state === "answered") {
        if (mounted.current) show(reply.answer);
        return undefined;
      }
      return reply.message;
    } catch (error) {
      return reasonOf(error);
    }
  }, [api, deckId, show]);

  const next = async () => {
    if (loaded.state !== "ready" || !step || saving) return;
    setRefusal(undefined);
    setSaving(true);
    for (const entry of entriesOf(loaded.view, step.order)) {
      if (entry.key === PLACEMENT_KEY) continue;
      const value = (drafts[entry.key] ?? "").trim();
      if (value === "" || value === (initial.current[entry.key] ?? "").trim()) continue;
      const refused = await save(entry.key, value);
      if (!mounted.current) return;
      if (refused !== undefined) {
        setSaving(false);
        setRefusal(`${entry.key}: ${refused}`);
        return;
      }
    }
    setSaving(false);
    setIndex((current) => Math.min(current + 1, steps.length - 1));
  };

  const back = () => {
    setRefusal(undefined);
    setIndex((current) => Math.max(current - 1, 0));
  };

  const choosePlacement = useCallback((place: Placement): string | undefined => {
    setRefusal(undefined);
    void save(PLACEMENT_KEY, place).then((refused) => {
      if (refused !== undefined && mounted.current) setRefusal(`${PLACEMENT_KEY}: ${refused}`);
    });
    return undefined;
  }, [save]);
  // Voice's choice lands here while the guide is open (`choose_default_placement`).
  useEffect(() => registerGuidePlacement(choosePlacement), [choosePlacement]);

  const runCheck = useCallback(() => {
    setCheck({ state: "running" });
    setPassed(false);
    api.test(deckId).then(
      (reply) => {
        if (!mounted.current) return;
        if (reply.state === "unsupported") {
          setCheck({ state: "failed", reason: reply.message });
          return;
        }
        setCheck({ state: "done", report: reply.answer });
        setPassed(reply.answer.ok);
      },
      (error: unknown) => {
        if (mounted.current) setCheck({ state: "failed", reason: reasonOf(error) });
      },
    );
  }, [api, deckId]);
  // Test connection, by its button or by voice, runs the check here.
  useEffect(() => onSubstrateTest(() => runCheck()), [runCheck]);

  const placement = loaded.state === "ready" ? loaded.view.entries.find((entry) => entry.key === PLACEMENT_KEY)?.value ?? "local" : "local";
  const unset = loaded.state === "ready" ? stillUnset(loaded.view) : [];
  const fields = loaded.state === "ready" && step ? entriesOf(loaded.view, step.order).filter((entry) => entry.key !== PLACEMENT_KEY) : [];
  const asksPlacement = loaded.state === "ready" && step ? entriesOf(loaded.view, step.order).some((entry) => entry.key === PLACEMENT_KEY) : false;

  return createPortal(
    <div
      className="dialog-backdrop"
      role="presentation"
      data-testid="substrate-setup-backdrop"
      /* A portal's events still bubble to the React tree it was opened from
         (New agent's backdrop, Settings' sheet), which would close those too. */
      onMouseDown={(event) => {
        event.stopPropagation();
        leave();
      }}
    >
      <section
        ref={ref}
        tabIndex={-1}
        className="add-daemon-dialog substrate-setup-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="substrate-setup-title"
        data-testid="substrate-setup"
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key !== "Escape") return;
          event.stopPropagation();
          leave();
        }}
      >
        <header>
          <Cloud size={16} aria-hidden="true" />
          <h2 id="substrate-setup-title">{deckName ? `Set up Substrate on ${deckName}` : "Set up Substrate"}</h2>
        </header>
        {loaded.state === "loading" && <p className="add-deck-status" role="status">Reading this deck's Substrate settings…</p>}
        {loaded.state === "unsupported" && <p className="settings-error" role="alert">{loaded.message}</p>}
        {loaded.state === "failed" && <p className="settings-error" role="alert">{`The deck's Substrate settings could not be read: ${loaded.reason}`}</p>}
        {loaded.state === "ready" && !step && <p className="settings-error" role="alert">{NO_STEPS}</p>}
        {loaded.state === "ready" && step && (
          <>
            <p className="substrate-setup-step" data-testid="substrate-setup-step">
              {`Step ${index + 1} of ${steps.length} · `}
              <strong>{step.title}</strong>
            </p>
            <p className="add-daemon-lead">{step.intro}</p>
            {fields.map((entry) => (
              <label key={entry.key} className="add-deck-command substrate-setup-field">
                <span><code>{entry.key}</code>{entry.required ? " (required)" : ""}</span>
                <input
                  aria-label={entry.key}
                  value={drafts[entry.key] ?? ""}
                  placeholder={entry.source === "default" && entry.value === undefined ? "decided when connecting" : undefined}
                  disabled={saving}
                  spellCheck={false}
                  autoCapitalize="off"
                  autoCorrect="off"
                  onChange={(event) => setDrafts((current) => ({ ...current, [entry.key]: event.target.value }))}
                />
                <span className="substrate-setup-help">{entry.description}</span>
              </label>
            ))}
            {fields.some((entry) => entry.key === "context") && contexts && (
              <div className="add-deck-picker" data-testid="substrate-setup-contexts">
                {contexts.contexts.length > 0 && <p>The kubeconfig's contexts:</p>}
                <div className="add-deck-choices" role="group" aria-label="Contexts">
                  {contexts.contexts.map((name) => (
                    <button
                      key={name}
                      type="button"
                      className="button secondary"
                      aria-pressed={(drafts.context ?? "") === name}
                      disabled={saving}
                      onClick={() => setDrafts((current) => ({ ...current, context: name }))}
                    >
                      {name}
                    </button>
                  ))}
                </div>
                {contexts.problems.map((problem) => <p key={problem} className="settings-hint">{problem}</p>)}
              </div>
            )}
            {notes.length > 0 && fields.some((entry) => entry.key === "control_api" || entry.key === "router") && (
              <ul className="substrate-setup-notes" data-testid="substrate-setup-notes">
                {notes.map((note) => <li key={note}>{note}</li>)}
              </ul>
            )}
            {asksPlacement && (
              <div className="add-deck-choices" role="group" aria-label="Where agents run" data-testid="substrate-setup-placement">
                {PLACEMENT_CHOICES.map((choice) => (
                  <button
                    key={choice.id}
                    type="button"
                    className="button secondary"
                    aria-pressed={placement === choice.id}
                    disabled={saving}
                    onClick={() => VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: choosePlacement }, { commandText: choice.id })}
                  >
                    {choice.label}
                  </button>
                ))}
              </div>
            )}
            {last && (
              <>
                {unset.length > 0 && (
                  <p className="settings-error" role="alert" data-testid="substrate-setup-unset">
                    <AlertTriangle size={13} />
                    <span>{`Still unset: ${unset.join(", ")}`}</span>
                  </p>
                )}
                <div className="substrate-check-head">
                  <button type="button" className="button secondary" disabled={check.state === "running"} onClick={() => VOICE_ACTIONS.testSubstrateConnection.run({})}>
                    <PlugZap size={13} aria-hidden="true" />
                    {check.state === "running" ? "Testing…" : "Test connection"}
                  </button>
                </div>
                {check.state === "failed" && <p className="settings-error" role="alert">{`The check did not finish: ${check.reason}`}</p>}
                {check.state === "done" && (
                  <div className="substrate-report" role="status" data-testid="substrate-setup-report">
                    <ul>
                      {check.report.pieces.map((piece, at) => (
                        <li key={`${piece.id}-${at}`} className={`is-${piece.state}`}>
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
            {refusal && <p className="settings-error" role="alert" data-testid="substrate-setup-refusal">{refusal}</p>}
          </>
        )}
        <div className="add-daemon-actions">
          <button type="button" className="button secondary" onClick={leave}>Leave</button>
          {loaded.state === "ready" && step && index > 0 && <button type="button" className="button secondary" disabled={saving} onClick={back}>Back</button>}
          {loaded.state === "ready" && step && !last && <button type="button" className="button primary" disabled={saving} onClick={() => void next()}>{saving ? "Saving…" : "Next"}</button>}
          {last && <button type="button" className="button secondary" onClick={() => onClose("saved")}>Save without testing</button>}
          {last && <button type="button" className="button primary" disabled={!passed} onClick={() => onClose("finished")}>Finish</button>}
        </div>
      </section>
    </div>,
    document.body,
  );
}

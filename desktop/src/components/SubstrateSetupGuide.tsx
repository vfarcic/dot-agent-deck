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
 * saving `default_runs_in` when pressed. Credentials opens with the same kind
 * of choice when the deck offers it (PRD #2662 MD1): **Claude Code signs in
 * with: API key | Subscription**, saving `claude_sign_in` when pressed, and
 * the `claude_token_secret` field shows only while Subscription is chosen. The last step runs the connection
 * check; **Finish** is enabled once a check passes, and **Save without
 * testing** closes the guide without one.
 *
 * Saving any setting drops the last check's report and disables Finish until
 * the check is run again, and a check still running when a setting is saved
 * is not shown when it answers: it tested the settings as they were.
 *
 * Voice: the two placement buttons dispatch `VOICE_ACTIONS.chooseDefaultPlacement`
 * (the `choose_default_placement` row), the two sign-in buttons
 * `VOICE_ACTIONS.setClaudeSignIn` (the `set_claude_sign_in` row), and Test connection dispatches
 * `VOICE_ACTIONS.testSubstrateConnection`, which runs the check here while the
 * guide is open. Said on another step, each first moves the guide to the step
 * that shows it (Where agents run, Test connection), so what voice did is on
 * screen; like Back, that move saves nothing typed on the step left. "close"
 * leaves the guide.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, Cloud, PlugZap } from "lucide-react";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import type { SubstrateApi, SubstrateEntry, SubstrateReport, SubstrateSetReply, SubstrateSettingsView, SubstrateSetupStepInfo } from "../lib/substrate";
import { WITHHELD_VALUE } from "../lib/substrate";
import { PLACEMENT_CHOICES, registerGuidePlacement, registerGuideSignIn, registerGuideTest, SIGN_IN_CHOICES, SIGN_IN_KEY, SIGN_IN_OPENCODE_NOTE, SIGN_IN_PROMPT, TOKEN_SECRET_KEY, type ClaudeSignIn, type Placement } from "../lib/substrateSetup";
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

/** A sign-in said while the guide cannot show it being chosen (an older deck offers no choice). */
const SIGN_IN_NOT_SHOWN = "The Set up Substrate guide has no Claude Code sign-in to choose on this deck: its daemon is older than this app, so nothing was chosen.";

/** How long after the last keystroke in the kubeconfig field its contexts are asked for. */
const CONTEXTS_AFTER_TYPING_MS = 400;

const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** A placement said while the guide cannot show it being chosen. */
const PLACEMENT_NOT_SHOWN = "The Set up Substrate guide has no Where agents run step to show this choice on, so nothing was chosen.";
const GUIDE_STILL_READING = "The Set up Substrate guide is still reading the deck's settings, so nothing was chosen. Say it again in a moment.";
/** A placement asked for while Next saves a step's answers (fix round 2, R2-2). */
const PLACEMENT_WHILE_SAVING = "The Set up Substrate guide is still saving this step's answers, so nothing was chosen. Say it again once they are saved.";
/** A choice asked for while the last one is still being saved (fix round 3, R3-1). */
const CHOICE_WHILE_CHOOSING = "The Set up Substrate guide is still saving your last choice, so nothing else was chosen. Say it again once it is saved.";
/**
 * e2efix review round 1, finding 3: a choice the deck may have saved, whose
 * settings could not be read back. The step's fields depend on it, so Next
 * waits until choosing it again (or a later save) shows what the deck holds.
 */
export const CHOICE_UNREAD = "The deck's settings could not be read back, so this step does not know which fields the choice brings. Choose it again to save it, then press Next.";
/** Why the guide did not run the connection check (fix round 2, R2-1 and V1). */
const CHECK_STILL_READING = "The Set up Substrate guide is still reading the deck's settings, so the check did not run. Say it again in a moment.";
const CHECK_NOT_SHOWN = "The Set up Substrate guide has no Test connection step to show the check on, so it did not run.";
const CHECK_WHILE_SAVING = "The Set up Substrate guide is still saving this step's answers, so the check did not run: it would test the settings before them. Say it again once they are saved.";
const CHECK_ALREADY_RUNNING = "The connection check is already running in the Set up Substrate guide.";

/** A daemon too old to number the guide's steps cannot be guided through. */
const NO_STEPS = "This deck's daemon does not describe the guide's steps: it is older than this app. Edit the settings in Settings → Substrate, or restart the daemon on this version (dot-agent-deck daemon restart).";

/**
 * Whether a field's text is empty or only spaces, which saving clears
 * (fix round 6, R6-4): a tab or a line break is not blank, and the deck
 * refuses it rather than this guide dropping it.
 */
const blank = (value: string) => /^ *$/.test(value);

/**
 * Whether the kubeconfig field's text reads as the saved kubeconfig's: equal,
 * or both empty or only spaces, which each leave the deck's own lookup in
 * effect (fix round 7, R7-1). It decides what the context field shows, and
 * what a runtime that cannot save the pair saves; with a runtime that can,
 * whether the saved context goes with a typed kubeconfig is the deck's to
 * decide from what it stores (A7-1), since the text here is escaped and
 * shortened, so two kubeconfigs can read the same.
 */
const sameKubeconfig = (typed: string, saved: string) => typed === saved || (blank(typed) && blank(saved));

/** Whether pasted text holds a line break, a control or a direction character, which the deck neither offers nor saves. */
const HIDDEN = /[\p{Cc}\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;

/** Why a paste into the kubeconfig or context field was not put in it (fix round 6, A6-3), never repeating the paste, which may be a credential (MD1 fix round 3, R3-L1). */
const pasteRefused = (key: string) =>
  `The pasted ${key} is not used: it holds control or direction characters, or a line break. Choose or type another value.`;

/** The value a field starts with: what is in effect, else empty; never the placeholder for a withheld value (MD1 fix round 3, R3-L5). */
const initialValue = (entry: SubstrateEntry) => (entry.value === WITHHELD_VALUE ? "" : (entry.value ?? ""));

/** The settings asked for on step `order`, in the daemon's order. */
const entriesOf = (view: SubstrateSettingsView, order: number) => view.entries.filter((entry) => entry.step?.order === order);

/** How Claude Code signs in on this deck, as the daemon holds it; `undefined` from a daemon that offers no choice. */
const chosenSignIn = (view: SubstrateSettingsView): ClaudeSignIn | undefined => {
  const entry = view.entries.find((candidate) => candidate.key === SIGN_IN_KEY);
  if (!entry) return undefined;
  // Trimmed and case-blind, as the daemon reads it (`parse_claude_sign_in`).
  return entry.value?.trim().toLowerCase() === "subscription" ? "subscription" : "api_key";
};

/**
 * Where new agents start by default, as the daemon reads it (`parse_runs_in`:
 * trimmed and case-blind): Local for anything else, a withheld value
 * included, as the terminal's guide shows it (MD1 fix round 4, R4-L1).
 */
const chosenPlacement = (view: SubstrateSettingsView): "local" | "substrate" =>
  view.entries.find((entry) => entry.key === PLACEMENT_KEY)?.value?.trim().toLowerCase() === "substrate" ? "substrate" : "local";

/**
 * The fields step `order` shows: never the two choices the guide shows as
 * buttons, and the subscription token's Secret only while Subscription is
 * chosen (PRD #2662 MD1).
 */
const fieldsOf = (view: SubstrateSettingsView, order: number) => {
  const subscription = chosenSignIn(view) === "subscription";
  return entriesOf(view, order).filter((entry) => entry.key !== PLACEMENT_KEY && entry.key !== SIGN_IN_KEY && (entry.key !== TOKEN_SECRET_KEY || subscription));
};

/** The required settings still unset, for the last step's warning. */
const stillUnset = (view: SubstrateSettingsView) => view.entries.filter((entry) => entry.required && entry.source === "unset").map((entry) => entry.key);

export function SubstrateSetupGuide({ api, deckId, deckName, onClose: closeNow }: SubstrateSetupGuideProps) {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  const [index, setIndex] = useState(0);
  /** Each field's text, by key. */
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  /**
   * The fields the person typed into or picked a value for since the deck
   * last saved them (fix round 5, R5-2, A5-4). Next saves such a field
   * whatever its text, and a proposal never replaces it: the text a field
   * starts with is the saved value as shown, escaped, which is not the value
   * itself when that holds a hidden character, so comparing a choice with it
   * cannot tell whether the choice changed anything.
   */
  const chosen = useRef<Set<string>>(new Set());
  /** The values the fields started with, so Next can tell which changed. */
  const initial = useRef<Record<string, string>>({});
  /** What the context field shows for kubeconfig field text `kubeconfig` when the person has not chosen a context. */
  const inheritedContext = useCallback(
    (kubeconfig: string | undefined) =>
      kubeconfig === undefined || !chosen.current.has("kubeconfig") || sameKubeconfig(kubeconfig, initial.current.kubeconfig ?? "") ? initial.current.context ?? "" : "",
    [],
  );
  const edit = useCallback((key: string, value: string) => {
    chosen.current.add(key);
    setDrafts((current) => {
      const next = { ...current, [key]: value };
      // The kubeconfig and the context are one choice (fix round 6): the
      // saved context named one of the saved kubeconfig's contexts, so with
      // another kubeconfig the field starts empty, for that one's
      // current-context, unless the person chose a context themselves; the
      // TUI and the CLI clear it the same way when they save another
      // kubeconfig. Back to what reads as the saved kubeconfig, it shows the
      // saved context, which Next leaves to the deck ([`sameKubeconfig`]).
      if (key === "kubeconfig" && !chosen.current.has("context")) next.context = inheritedContext(value);
      return next;
    });
  }, [inheritedContext]);
  const [saving, setSaving] = useState(false);
  const [refusal, setRefusal] = useState<string | undefined>(undefined);
  /**
   * The contexts a lookup offered, with the kubeconfig field's text it was
   * asked for (`undefined`: the saved kubeconfig, the field untouched). They
   * are shown, and can be chosen, only while the field still holds that text
   * (fix round 6, A6-1).
   */
  const [contexts, setContexts] = useState<{ asked: string | undefined; contexts: string[]; problems: string[] } | undefined>(undefined);
  /** Why the deck could not list the kubeconfig's contexts, shown on Cluster. */
  const [contextsError, setContextsError] = useState<string | undefined>(undefined);
  const [notes, setNotes] = useState<string[]>([]);
  const [check, setCheck] = useState<Check>({ state: "idle" });
  const [passed, setPassed] = useState(false);
  /** Counts the checks run and the saves sent and answered, so a check that answers after a later save is dropped. */
  const checkRound = useRef(0);
  /** The round of the check running, if one is. */
  const running = useRef<number | undefined>(undefined);
  /** Whether Next is saving a step's answers. Read by voice, which can arrive between renders. */
  const busy = useRef(false);
  /**
   * How many placement and sign-in choices are being saved. The check and
   * another choice wait for them, and so does Next on a step with fields
   * (MD1 fix round 1, R1-1): the fields it would save depend on the choice.
   */
  const placing = useRef(0);
  /** `placing` for the buttons, which wait for it too (fix round 3, R3-1). */
  const [placingNow, setPlacingNow] = useState(false);
  /**
   * e2efix review round 1, finding 3: a placement or sign-in choice was saved
   * unconfirmed and its settings could not be read back, so the fields shown
   * may be another choice's. Next on a step with fields waits until a reply
   * shows the stored settings: a readback, or a later save the deck answers.
   */
  const unread = useRef(false);
  const [unreadNow, setUnreadNow] = useState(false);
  const setUnread = useCallback((value: boolean) => {
    unread.current = value;
    setUnreadNow(value);
  }, []);
  const setBusy = useCallback((value: boolean) => {
    busy.current = value;
    setSaving(value);
  }, []);
  /** The last save sent, and the latest one whose reply the guide shows: an earlier reply arriving later is not shown over it (MD1 fix round 1, R1-1). */
  const sentRound = useRef(0);
  const shownRound = useRef(0);
  const mounted = useRef(true);
  // Set on every mount: StrictMode's rehearsal unmount would otherwise leave it false and drop every answer.
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  /**
   * e2efix security audit F3: a close (Escape, the scrim, Leave, Save without
   * testing, Finish) while a choice or a step is still being saved waits for
   * the save to land, so whoever opened the guide reads the settings after it,
   * not before: a placement saved after New agent read the options again would
   * leave that form starting where the deck no longer starts agents. The
   * first close asked for is the one made.
   */
  const closeAfter = useRef<SubstrateSetupOutcome | undefined>(undefined);
  const [closingNow, setClosingNow] = useState(false);
  const onClose = useCallback((outcome: SubstrateSetupOutcome) => {
    if (closeAfter.current !== undefined) return;
    if (!busy.current && placing.current === 0) {
      closeNow(outcome);
      return;
    }
    closeAfter.current = outcome;
    setClosingNow(true);
  }, [closeNow]);
  useEffect(() => {
    if (saving || placingNow || closeAfter.current === undefined) return;
    if (busy.current || placing.current > 0) return;
    const outcome = closeAfter.current;
    closeAfter.current = undefined;
    closeNow(outcome);
  }, [saving, placingNow, closingNow, closeNow]);
  const leave = useCallback(() => onClose("left"), [onClose]);
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, leave);

  /** Show `view`; `saved` names the keys a save just stored, whose fields take the stored values. */
  const show = useCallback((view: SubstrateSettingsView, saved: readonly string[] = []) => {
    setLoaded({ state: "ready", view });
    const values: Record<string, string> = {};
    for (const entry of view.entries) values[entry.key] = initialValue(entry);
    const before = initial.current;
    initial.current = values;
    for (const key of saved) chosen.current.delete(key);
    setDrafts((current) => {
      const next = { ...values };
      // A field the person typed into and the deck has not saved keeps the
      // typing, whether or not the deck held a value for it (fix round 2, R2-2).
      for (const [key, value] of Object.entries(current)) if (!saved.includes(key) && value !== (before[key] ?? "")) next[key] = value;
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
  const ready = loaded.state === "ready" && steps.length > 0;

  /** What the guide last proposed for each field, which a later reply's proposal replaces; a typed value it does not. */
  const proposed = useRef<Record<string, string | undefined>>({});
  /**
   * Propose `value` for `key` from the deck's latest reply (the kubeconfig's
   * current context, or an address the cluster gave), or take the last
   * proposal back with `undefined`. The lookups take it back when they start,
   * fail or are not supported, so a field holds a proposal only from the
   * answer for what the step shows now (fix rounds 4 and 5, R4-1, A4-3,
   * R5-1, A5-1): it goes back to what the deck holds, while a value the
   * person typed or picked ([`chosen`]) stays.
   */
  const propose = useCallback((key: string, value: string | undefined) => {
    const previous = proposed.current[key];
    proposed.current[key] = value || undefined;
    if (chosen.current.has(key)) return;
    setDrafts((current) => {
      const shown = current[key] ?? "";
      const stillProposed = previous !== undefined && shown === previous;
      if (value) return shown === "" || stillProposed ? { ...current, [key]: value } : current;
      // Taken back, the context goes to what the kubeconfig field leaves it,
      // not to the saved one of another kubeconfig (fix round 7, R7-L1).
      const back = key === "context" ? inheritedContext(current.kubeconfig) : initial.current[key] ?? "";
      return stillProposed ? { ...current, [key]: back } : current;
    });
  }, [inheritedContext]);

  // Cluster lists the contexts of the kubeconfig the step leaves in effect:
  // once when the step shows, and again, a moment after the typing stops,
  // when the person changes the kubeconfig field (fix round 6, R6-2, A6-2:
  // an emptied field is the saved setting cleared, so the deck's own lookup,
  // never the kubeconfig still saved).
  const stepOrder = step?.order;
  const onCluster = loaded.state === "ready" && stepOrder !== undefined && entriesOf(loaded.view, stepOrder).some((entry) => entry.key === "context");
  const kubeconfigDraft = drafts.kubeconfig ?? "";
  /** The kubeconfig the contexts were last asked for on this visit to Cluster; `undefined` off it, or before the first answer. */
  const contextsAsked = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!onCluster || !api.kubeContexts) {
      contextsAsked.current = undefined;
      return;
    }
    const before = contextsAsked.current;
    const first = before === undefined;
    const list = api.kubeContexts.bind(api);
    // What the last kubeconfig offered is taken back now, not when this one
    // answers (fix round 5, R5-1, A5-1; fix round 6, A6-1): Next, or a click
    // on a listed context, while the lookup waits or runs must not pair it
    // with another kubeconfig.
    propose("context", undefined);
    setContexts(undefined);
    setContextsError(undefined);
    // The field as the person typed it (fix round 5, A5-3); one they have not
    // touched is the saved value as shown, so the deck reads the kubeconfig it
    // resolves itself (R5-3).
    const explicit = chosen.current.has("kubeconfig") ? kubeconfigDraft : undefined;
    let cancelled = false;
    let asked = false;
    let answered = false;
    const ask = () => {
      asked = true;
      contextsAsked.current = kubeconfigDraft;
      list(deckId, explicit).then(
        (reply) => {
          answered = true;
          if (cancelled) return;
          if (reply.state !== "answered") {
            propose("context", undefined);
            return;
          }
          setContexts({ asked: explicit, contexts: reply.answer.contexts, problems: reply.answer.problems });
          propose("context", reply.answer.current);
        },
        (error: unknown) => {
          answered = true;
          if (cancelled) return;
          propose("context", undefined);
          setContextsError(reasonOf(error));
        },
      );
    };
    const timer = first ? undefined : setTimeout(ask, CONTEXTS_AFTER_TYPING_MS);
    if (first) ask();
    return () => {
      cancelled = true;
      if (timer !== undefined) clearTimeout(timer);
      // A lookup dropped unanswered does not count as asked, so the next one is not delayed for it.
      if (asked && !answered) contextsAsked.current = before;
    };
  }, [api, deckId, onCluster, kubeconfigDraft, propose]);

  // Addresses asks the cluster for its addresses, once per visit to the step.
  useEffect(() => {
    if (loaded.state !== "ready" || stepOrder === undefined) return;
    const keys = entriesOf(loaded.view, stepOrder).map((entry) => entry.key);
    let cancelled = false;
    if ((keys.includes("control_api") || keys.includes("router")) && api.discover) {
      setNotes([]);
      // What an earlier visit found, perhaps for another cluster, is taken
      // back before this lookup answers (fix round 5, R5-1, A5-1).
      const takeBack = () => {
        propose("control_api", undefined);
        propose("router", undefined);
      };
      takeBack();
      api.discover(deckId).then(
        (reply) => {
          if (cancelled) return;
          if (reply.state !== "answered") return takeBack();
          propose("control_api", reply.answer.controlApi);
          propose("router", reply.answer.router);
          setNotes(reply.answer.notes);
        },
        (error: unknown) => {
          if (cancelled) return;
          takeBack();
          setNotes([`The deck could not look the addresses up: ${reasonOf(error)}`]);
        },
      );
    }
    return () => { cancelled = true; };
    // Asked when the step changes, not on every reading of the settings.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, deckId, stepOrder, loaded.state, propose]);

  /** Send a save of `keys` on the deck; answers the deck's refusal, or `undefined` once saved. */
  const saveWith = useCallback(async (keys: readonly string[], send: () => Promise<SubstrateSetReply>): Promise<string | undefined> => {
    // A check ran against the settings before this save: its report, and a
    // check still running, no longer say whether these connect.
    const stale = () => {
      checkRound.current += 1;
      running.current = undefined;
      setCheck({ state: "idle" });
      setPassed(false);
    };
    stale();
    const round = ++sentRound.current;
    try {
      const reply = await send();
      if (reply.state === "answered") {
        if (mounted.current && round > shownRound.current) {
          shownRound.current = round;
          show(reply.answer, keys);
          // What the deck holds is on screen again.
          setUnread(false);
        }
        return undefined;
      }
      if (reply.state === "unconfirmed") {
        // The deck may have written it (review finding r4927408266): read the
        // settings back before anything depends on them, so the guide shows
        // what is stored, as the Substrate panel and the TUI do. A sign-in
        // saved this way then brings its own fields. The sentence still says
        // the save is unconfirmed.
        // Unread (finding 3), a choice's fields stay unsettled until a
        // reply shows the stored settings: Next on a step with fields waits.
        const choice = keys.includes(SIGN_IN_KEY) || keys.includes(PLACEMENT_KEY);
        try {
          const stored = await api.settings(deckId);
          if (stored.state === "answered") {
            if (mounted.current && round > shownRound.current) {
              shownRound.current = round;
              show(stored.answer, keys);
              setUnread(false);
            }
          } else if (choice && mounted.current && round > shownRound.current) setUnread(true);
        } catch {
          if (choice && mounted.current && round > shownRound.current) setUnread(true);
        }
      }
      return reply.message;
    } catch (error) {
      return reasonOf(error);
    } finally {
      // A check begun while this save was outstanding may have read the
      // settings before it (fix round 2, V1).
      if (mounted.current) stale();
    }
  }, [api, deckId, show, setUnread]);
  /** Save `key` as `value` on the deck. */
  const save = useCallback((key: string, value: string) => saveWith([key], () => api.set(deckId, key, value)), [api, deckId, saveWith]);
  /**
   * Save the Cluster step's kubeconfig (`undefined`: keep the saved one) and
   * context as one choice (fix round 6): the deck refuses a context that
   * kubeconfig, read, does not offer, and saves neither. A deck that cannot save the
   * pair is sent the two one at a time.
   */
  /** Save the pair; no `context` leaves whether the saved one goes with the kubeconfig to the deck (fix round 7, A7-1). */
  const saveCluster = useCallback(async (kubeconfig: string | undefined, context: string | undefined): Promise<string | undefined> => {
    if (api.setCluster) {
      const setCluster = api.setCluster.bind(api);
      return saveWith(kubeconfig === undefined ? ["context"] : ["kubeconfig", "context"], () => setCluster(deckId, kubeconfig, context));
    }
    if (kubeconfig !== undefined) {
      const refused = await save("kubeconfig", kubeconfig);
      if (refused !== undefined) return refused;
    }
    // Saved one at a time, by a runtime that cannot save the pair: the
    // context the field shows.
    return save("context", context ?? inheritedContext(kubeconfig));
  }, [api, deckId, inheritedContext, save, saveWith]);

  const next = async () => {
    if (loaded.state !== "ready" || !step || busy.current) return;
    // A choice still being saved decides which fields this step saves (R1-1).
    if (placing.current > 0 && fieldsOf(loaded.view, step.order).length > 0) return;
    // Nor do they while a choice's settings went unread (finding 3).
    if (unread.current && fieldsOf(loaded.view, step.order).length > 0) {
      setRefusal(CHOICE_UNREAD);
      return;
    }
    setRefusal(undefined);
    setBusy(true);
    const entries = entriesOf(loaded.view, step.order);
    // The kubeconfig and the context are one choice (fix round 6): saved
    // together, before the step's other fields, whenever either changed.
    const context = entries.find((entry) => entry.key === "context");
    if (context) {
      const kubeconfig = chosen.current.has("kubeconfig") ? drafts.kubeconfig ?? "" : undefined;
      const value = drafts.context ?? "";
      const changed = chosen.current.has("context") || value !== (initial.current.context ?? "");
      // The saved context, still showing beside a typed kubeconfig, is the
      // deck's to keep or clear (fix round 7, A7-1): the field cannot tell
      // that kubeconfig from the saved one, the deck can.
      const inherited = kubeconfig !== undefined && !chosen.current.has("context") && !blank(value) && value === (initial.current.context ?? "");
      if (kubeconfig !== undefined || (changed && !(blank(value) && context.source !== "set"))) {
        const refused = await saveCluster(kubeconfig, inherited ? undefined : value);
        if (!mounted.current) return;
        if (refused !== undefined) {
          setBusy(false);
          setRefusal(`${kubeconfig === undefined ? "context" : "kubeconfig and context"}: ${refused}`);
          return;
        }
      }
    }
    for (const entry of fieldsOf(loaded.view, step.order)) {
      if (context && (entry.key === "kubeconfig" || entry.key === "context")) continue;
      // As typed (fix round 5, A5-3): the deck judges the value, and refuses
      // one with spaces at either end rather than saving it without them.
      const value = drafts[entry.key] ?? "";
      // A field the person typed into or picked a value for is saved
      // whatever its text (R5-2, A5-4); another only when it changed.
      if (!chosen.current.has(entry.key) && value === (initial.current[entry.key] ?? "")) continue;
      // An emptied field clears a saved value; one that held no saved value saves nothing.
      if (blank(value) && entry.source !== "set") continue;
      const refused = await save(entry.key, value);
      if (!mounted.current) return;
      if (refused !== undefined) {
        setBusy(false);
        setRefusal(`${entry.key}: ${refused}`);
        return;
      }
    }
    setBusy(false);
    setIndex((current) => Math.min(current + 1, steps.length - 1));
  };

  const back = () => {
    setRefusal(undefined);
    setIndex((current) => Math.max(current - 1, 0));
  };

  /** The step that asks where agents run, or -1. */
  const placementStep = loaded.state === "ready" ? steps.findIndex((candidate) => entriesOf(loaded.view, candidate.order).some((entry) => entry.key === PLACEMENT_KEY)) : -1;
  const choosePlacement = useCallback((place: Placement): string | undefined => {
    // In testHere's order (fix round 3, R3-2): once the settings are read, a
    // deck with no steps has no step to show the choice on.
    if (loaded.state === "loading") return GUIDE_STILL_READING;
    if (!ready || placementStep < 0) return PLACEMENT_NOT_SHOWN;
    if (busy.current) return PLACEMENT_WHILE_SAVING;
    // One choice at a time (fix round 3, R3-1): two saves in flight could land in either order.
    if (placing.current > 0) return CHOICE_WHILE_CHOOSING;
    // Said on another step, the guide first moves to the one that shows the choice.
    setIndex(placementStep);
    setRefusal(undefined);
    placing.current += 1;
    setPlacingNow(true);
    void save(PLACEMENT_KEY, place).then((refused) => {
      placing.current -= 1;
      if (!mounted.current) return;
      setPlacingNow(placing.current > 0);
      if (refused !== undefined) setRefusal(unread.current ? `${PLACEMENT_KEY}: ${refused} ${CHOICE_UNREAD}` : `${PLACEMENT_KEY}: ${refused}`);
    });
    return undefined;
  }, [loaded.state, ready, placementStep, save]);
  // Voice's choice lands here while the guide is open (`choose_default_placement`).
  useEffect(() => registerGuidePlacement(choosePlacement), [choosePlacement]);

  /** The step that asks how Claude Code signs in, or -1 (a deck that offers no choice). */
  const signInStep = loaded.state === "ready" ? steps.findIndex((candidate) => entriesOf(loaded.view, candidate.order).some((entry) => entry.key === SIGN_IN_KEY)) : -1;
  const chooseSignIn = useCallback((method: ClaudeSignIn): string | undefined => {
    // choosePlacement's order (fix round 3, R3-2): once the settings are read,
    // a deck with no steps or no sign-in has nowhere to show the choice.
    if (loaded.state === "loading") return GUIDE_STILL_READING;
    if (!ready || signInStep < 0) return SIGN_IN_NOT_SHOWN;
    if (busy.current) return PLACEMENT_WHILE_SAVING;
    // One choice at a time, placement or sign-in (fix round 3, R3-1).
    if (placing.current > 0) return CHOICE_WHILE_CHOOSING;
    // Said on another step, the guide first moves to Credentials, which shows the choice.
    setIndex(signInStep);
    setRefusal(undefined);
    placing.current += 1;
    setPlacingNow(true);
    void save(SIGN_IN_KEY, method).then((refused) => {
      placing.current -= 1;
      if (!mounted.current) return;
      setPlacingNow(placing.current > 0);
      if (refused !== undefined) setRefusal(unread.current ? `${SIGN_IN_KEY}: ${refused} ${CHOICE_UNREAD}` : `${SIGN_IN_KEY}: ${refused}`);
    });
    return undefined;
  }, [loaded.state, ready, signInStep, save]);
  // Voice's `set_claude_sign_in` lands here while the guide is open.
  useEffect(() => registerGuideSignIn(chooseSignIn), [chooseSignIn]);

  const runCheck = useCallback(() => {
    const round = ++checkRound.current;
    running.current = round;
    setCheck({ state: "running" });
    setPassed(false);
    const current = () => {
      if (running.current === round) running.current = undefined;
      return mounted.current && round === checkRound.current;
    };
    api.test(deckId).then(
      (reply) => {
        if (!current()) return;
        if (reply.state === "unsupported") {
          setCheck({ state: "failed", reason: reply.message });
          return;
        }
        setCheck({ state: "done", report: reply.answer });
        setPassed(reply.answer.ok);
      },
      (error: unknown) => {
        if (current()) setCheck({ state: "failed", reason: reasonOf(error) });
      },
    );
  }, [api, deckId]);
  // Test connection, by its button or by voice, runs the check here. Said on
  // another step, the guide first moves to Test connection, where the report
  // shows. It answers why not while the guide is still reading, has no such
  // step, is saving answers the check would not see, or is already checking.
  const lastStep = steps.length - 1;
  const testHere = useCallback((): string | undefined => {
    if (loaded.state === "loading") return CHECK_STILL_READING;
    if (!ready || lastStep < 0) return CHECK_NOT_SHOWN;
    if (busy.current || placing.current > 0) return CHECK_WHILE_SAVING;
    if (running.current !== undefined) return CHECK_ALREADY_RUNNING;
    setIndex(lastStep);
    setRefusal(undefined);
    runCheck();
    return undefined;
  }, [loaded.state, ready, lastStep, runCheck]);
  useEffect(() => registerGuideTest(testHere), [testHere]);

  /** The scrolling body, back at its top on each new step. */
  const body = useRef<HTMLDivElement>(null);
  useEffect(() => {
    body.current?.scrollTo?.({ top: 0 });
  }, [index]);

  const placement = loaded.state === "ready" ? chosenPlacement(loaded.view) : "local";
  const unset = loaded.state === "ready" ? stillUnset(loaded.view) : [];
  const fields = loaded.state === "ready" && step ? fieldsOf(loaded.view, step.order) : [];
  const signInEntry = loaded.state === "ready" && step ? entriesOf(loaded.view, step.order).find((entry) => entry.key === SIGN_IN_KEY) : undefined;
  const signIn = loaded.state === "ready" ? chosenSignIn(loaded.view) : undefined;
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
        {loaded.state === "ready" && step && (
          <p className="substrate-setup-step" data-testid="substrate-setup-step">
            {`Step ${index + 1} of ${steps.length} · `}
            <strong>{step.title}</strong>
          </p>
        )}
        {/* The step's body scrolls between the title (with the step's number) and the actions, which stay in view. */}
        <div ref={body} className="substrate-setup-body" data-testid="substrate-setup-body">
          {loaded.state === "loading" && <p className="add-deck-status" role="status">Reading this deck's Substrate settings…</p>}
          {loaded.state === "unsupported" && <p className="settings-error" role="alert">{loaded.message}</p>}
          {loaded.state === "failed" && <p className="settings-error" role="alert">{`The deck's Substrate settings could not be read: ${loaded.reason}`}</p>}
          {loaded.state === "ready" && !step && <p className="settings-error" role="alert">{NO_STEPS}</p>}
          {loaded.state === "ready" && step && (
            <>
              <p className="add-daemon-lead">{step.intro}</p>
              {/* What is wrong with the saved settings, a value the deck does not use included (fix round 4, A4-2), as the TUI and the CLI show it. */}
              {loaded.view.problems.map((problem) => <p key={problem} className="settings-hint" data-testid="substrate-setup-problem">{problem}</p>)}
              {signInEntry && (
                <div className="add-deck-picker" data-testid="substrate-setup-sign-in">
                  <p>{SIGN_IN_PROMPT}</p>
                  <div className="add-deck-choices" role="group" aria-label="Claude Code signs in with">
                    {SIGN_IN_CHOICES.map((choice) => (
                      <button
                        key={choice.id}
                        type="button"
                        className="button secondary"
                        aria-pressed={signIn === choice.id}
                        disabled={saving || placingNow}
                        onClick={() => VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: chooseSignIn, reportRefused: setRefusal }, { commandText: choice.id })}
                      >
                        {choice.label}
                      </button>
                    ))}
                  </div>
                  <p className="substrate-setup-help">{signInEntry.description}</p>
                  {signIn === "subscription" && <p className="substrate-setup-help" data-testid="substrate-setup-sign-in-note">{SIGN_IN_OPENCODE_NOTE}</p>}
                </div>
              )}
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
                    onChange={(event) => edit(entry.key, event.target.value)}
                    /* A single-line field turns a pasted line break into a
                       space, or drops it, before onChange sees the text, so
                       the deck would judge another name than the one pasted
                       (fix round 6, A6-3). The kubeconfig and context fields
                       read the clipboard's own text and refuse such a paste.
                       A keystroke into a field, as onChange is; outside rule
                       14's handler list, which does not name onPaste. */
                    onPaste={entry.key === "kubeconfig" || entry.key === "context" ? (event) => {
                      const text = event.clipboardData.getData("text");
                      if (!HIDDEN.test(text)) return;
                      event.preventDefault();
                      setRefusal(pasteRefused(entry.key));
                    } : undefined}
                  />
                  <span className="substrate-setup-help">{entry.description}</span>
                </label>
              ))}
              {fields.some((entry) => entry.key === "context") && contexts && contexts.asked === (chosen.current.has("kubeconfig") ? kubeconfigDraft : undefined) && (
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
                        onClick={() => edit("context", name)}
                      >
                        {name}
                      </button>
                    ))}
                  </div>
                  {contexts.problems.map((problem) => <p key={problem} className="settings-hint">{problem}</p>)}
                </div>
              )}
              {fields.some((entry) => entry.key === "context") && contextsError && (
                <p className="settings-error" role="alert" data-testid="substrate-setup-contexts-error">{`The deck could not list the kubeconfig's contexts: ${contextsError}`}</p>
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
                      disabled={saving || placingNow}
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
                    <button type="button" className="button secondary" disabled={check.state === "running" || saving || placingNow} onClick={() => VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused: setRefusal })}>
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
              {closingNow && <p className="add-deck-status" role="status" data-testid="substrate-setup-closing">Saving your last choice before the guide closes…</p>}
            </>
          )}
        </div>
        <div className="add-daemon-actions">
          <button type="button" className="button secondary" onClick={leave}>Leave</button>
          {loaded.state === "ready" && step && index > 0 && <button type="button" className="button secondary" disabled={saving} onClick={back}>Back</button>}
          {loaded.state === "ready" && step && !last && <button type="button" className="button primary" disabled={saving || ((placingNow || unreadNow) && fields.length > 0)} onClick={() => void next()}>{saving ? "Saving…" : "Next"}</button>}
          {last && <button type="button" className="button secondary" onClick={() => onClose("saved")}>Save without testing</button>}
          {last && <button type="button" className="button primary" disabled={!passed} onClick={() => onClose("finished")}>Finish</button>}
        </div>
      </section>
    </div>,
    document.body,
  );
}

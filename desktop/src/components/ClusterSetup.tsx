/**
 * PRD #2662 M9d — **Set it up by hand**: Add a deck's settings screen for a
 * deck in a Kubernetes cluster, then its install, the command it shows when
 * `helm` cannot run here, and the Added screen with the deck's readiness.
 *
 * It is the TUI's screen (`src/ui_add_deck.rs`) in the app's controls, with
 * the same fields, steps and words, all the shared library's
 * (`lib/clusterSetup.ts`):
 *
 * - the fields, with the Cluster chosen from the kubeconfig's contexts, and
 *   Advanced folding the storage class and the credentials;
 * - whether `kubectl` and `helm` are here, with their versions, and what to
 *   do when one is missing or too old; without `kubectl` Check and Install
 *   cannot run;
 * - **Check** (key `c`), its lines shown in place;
 * - **Install** (key `i`), which reads **Install anyway** when the check's
 *   only objection is an unreadable Substrate version and **Prepare and show
 *   the command** (or **… anyway**) when `helm` 3.14 or later is not here,
 *   with one line per step; the command route first lists what it writes in
 *   the cluster and on this computer, and writes nothing until **Write them
 *   and show the command**;
 * - **Decks already in this cluster**, each with **Add**;
 * - once a deck is added, its readiness, asked again every 15 seconds until
 *   it is ready, and **Open it now** (key `o`), which shows the new deck.
 *
 * A value that looks like a credential is refused and not shown in its
 * field: the deck says which fields hold one (`review`), and such a field
 * shows the shared "not shown" words in place of its value until something
 * else is typed into it. Until the review has answered for what a field holds
 * now (while it is asked, or when asking failed) the field is masked as a
 * password field is, and Check and Install wait: the webview has no
 * detector of its own.
 */
import { ArrowLeft, Check as CheckIcon, Download, ExternalLink, Plus, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import {
  ADDED_READINESS_POLL_MS,
  CLUSTER_SETUP_WORDS as WORDS,
  DECK_READINESS_POLL_MS,
  emptySetupForm,
  fieldWords,
  fillWords,
  stepLabel,
  type AddedDeck,
  type CheckLine,
  type ClusterSetupApi,
  type Contexts,
  type FoundList,
  showsCommand,
  type InstallButtonView,
  type InstallProgress,
  type Readiness,
  type Refusal,
  type Review,
  type SetupField,
  type SetupForm,
  type ShownCommand,
  type Tools,
} from "../lib/clusterSetup";

const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** What the screen shows. */
type Screen =
  | { kind: "settings" }
  /** `form` is the snapshot the list was made from, and what Write them installs. */
  | { kind: "confirm"; writes: string[]; button: InstallButtonView["button"]; form: SetupForm }
  | { kind: "installing"; running: boolean; failed?: string }
  | { kind: "shown"; shown: ShownCommand }
  | { kind: "added"; deck: AddedDeck };

/** The fields above Advanced, in the screen's order. */
const MAIN_FIELDS: SetupField[] = ["kubeconfig", "cluster", "namespace", "name", "cpu", "memory"];

/** The form's text for a field (the Cluster is its context). */
function valueOf(form: SetupForm, field: SetupField): string {
  switch (field) {
    case "kubeconfig": return form.kubeconfig;
    case "cluster": return form.context;
    case "namespace": return form.namespace;
    case "name": return form.name;
    case "cpu": return form.cpu;
    case "memory": return form.memory;
    case "storage_class": return form.storage_class;
    case "credentials": return "";
  }
}

function withValue(form: SetupForm, field: SetupField, value: string): SetupForm {
  switch (field) {
    case "kubeconfig": return { ...form, kubeconfig: value };
    case "cluster": return { ...form, context: value };
    case "namespace": return { ...form, namespace: value };
    case "name": return { ...form, name: value };
    case "cpu": return { ...form, cpu: value };
    case "memory": return { ...form, memory: value };
    case "storage_class": return { ...form, storage_class: value };
    case "credentials": return form;
  }
}

/** Whether a key press went to a control that takes text, where a letter is typing. */
function typing(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName));
}

function LineList({ lines, testId }: { lines: readonly CheckLine[]; testId: string }) {
  return (
    <ul className="cluster-setup-lines" data-testid={testId}>
      {lines.map((line, index) => (
        <li key={`${line.title}-${index}`} className={`is-${line.state}`}>
          <code className="substrate-mark">{`[${line.mark}]`}</code> <strong>{`${line.title}:`}</strong> {line.message}
          {line.remedy && <span className="substrate-remedy">{`→ ${line.remedy}`}</span>}
        </li>
      ))}
    </ul>
  );
}

/** A deck's readiness: its headline, the lines that do not pass and, when that is what is missing, the owner's step. */
export function ReadinessLines({ readiness, pollSeconds, testId = "cluster-readiness" }: { readiness: Readiness; pollSeconds?: number; testId?: string }) {
  return (
    <div className={`cluster-readiness${readiness.ready ? " is-ready" : ""}`} data-testid={testId} role="status">
      <p className="cluster-readiness-headline"><strong>{readiness.headline}</strong></p>
      {readiness.lines.length > 0 && <LineList lines={readiness.lines} testId={`${testId}-lines`} />}
      {readiness.owner && <p className="cluster-readiness-owner">{readiness.owner}</p>}
      {!readiness.ready && pollSeconds !== undefined && <p className="settings-hint">{fillWords(WORDS.checkedAgain, "seconds", String(pollSeconds))}</p>}
    </div>
  );
}

/**
 * A cluster deck's readiness on its section of the Dashboard: nothing while
 * it is ready, or while its check could not be asked (as the TUI's bottom
 * line), and otherwise the lines that do not pass, asked again every minute
 * until the deck is ready. Settings → Substrate → Test connection runs the
 * whole check.
 */
export function ClusterDeckReadiness({ api, deckId, pollMs = DECK_READINESS_POLL_MS }: { api: ClusterSetupApi; deckId: string; pollMs?: number }) {
  const [readiness, setReadiness] = useState<Readiness | undefined>(undefined);
  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;
    setReadiness(undefined);
    const ask = () => {
      api.deckReadiness(deckId).then(
        (answer) => {
          if (cancelled) return;
          setReadiness(answer);
          if (!answer.ready) timer = window.setTimeout(ask, pollMs);
        },
        () => { if (!cancelled) timer = window.setTimeout(ask, pollMs); },
      );
    };
    ask();
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [api, deckId, pollMs]);
  if (!readiness || readiness.ready || !readiness.checked) return null;
  return (
    <div className="cluster-deck-readiness" data-testid="cluster-deck-readiness">
      <ReadinessLines readiness={readiness} pollSeconds={Math.round(pollMs / 1000)} testId="cluster-deck-readiness-lines" />
      <p className="settings-hint">Settings → Substrate → Test connection runs the whole check.</p>
    </div>
  );
}

/** The two forms are the same values. */
function sameForm(a: SetupForm, b: SetupForm): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

export function ClusterSetup({
  api,
  onBack,
  onClose,
  onOpenDeck,
  onBusyChange,
  pollMs = ADDED_READINESS_POLL_MS,
  initialForm,
}: {
  api: ClusterSetupApi;
  /** Back to Add a deck's first step. */
  onBack: () => void;
  onClose: () => void;
  /** Told when an install starts and when it ends, so the dialog around it stays open meanwhile. */
  onBusyChange?: (busy: boolean) => void;
  /** Show the added deck in the app: answers why it could not, or nothing. */
  onOpenDeck?: (deck: AddedDeck) => string | undefined;
  pollMs?: number;
  initialForm?: Partial<SetupForm>;
}) {
  const [form, setForm] = useState<SetupForm>(() => ({ ...emptySetupForm(), ...initialForm }));
  const [advanced, setAdvanced] = useState(false);
  const [tools, setTools] = useState<Tools | undefined>(undefined);
  const [toolsFailed, setToolsFailed] = useState<string | undefined>(undefined);
  const [contexts, setContexts] = useState<{ ok: Contexts } | { failed: string } | undefined>(undefined);
  /** The deck's latest answer, and the form it answered for. */
  const [reviewed, setReviewed] = useState<{ form: SetupForm; answer: Review } | undefined>(undefined);
  const [reviewFailed, setReviewFailed] = useState<string | undefined>(undefined);
  /** The refusals shown: set by a press of Check or Install, as the TUI does. */
  const [refusals, setRefusals] = useState<Refusal[]>([]);
  const [checking, setChecking] = useState(false);
  const [checkLines, setCheckLines] = useState<CheckLine[] | undefined>(undefined);
  const [checkButton, setCheckButton] = useState<InstallButtonView | undefined>(undefined);
  const [checkFailed, setCheckFailed] = useState<string | undefined>(undefined);
  const [found, setFound] = useState<{ ok: FoundList } | { failed: string } | "searching" | undefined>(undefined);
  const [message, setMessage] = useState<string | undefined>(undefined);
  const [progress, setProgress] = useState<InstallProgress[]>([]);
  const [screen, setScreen] = useState<Screen>({ kind: "settings" });
  const [readiness, setReadiness] = useState<Readiness | undefined>(undefined);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  /* Whether kubectl and helm are here, once, as the screen opens. */
  useEffect(() => {
    api.tools().then((answer) => { if (mounted.current) setTools(answer); }, (error: unknown) => { if (mounted.current) setToolsFailed(messageOf(error)); });
  }, [api]);

  /* The kubeconfig's contexts, read again when the Kubeconfig field is left changed. */
  const [kubeconfigRead, setKubeconfigRead] = useState(form.kubeconfig);
  const contextsRound = useRef(0);
  useEffect(() => {
    const round = ++contextsRound.current;
    setContexts(undefined);
    api.contexts(kubeconfigRead).then(
      (answer) => {
        if (!mounted.current || round !== contextsRound.current) return;
        setContexts({ ok: answer });
        setForm((current) => (current.context && answer.names.includes(current.context) ? current : { ...current, context: answer.current ?? answer.names[0] ?? "" }));
      },
      (error: unknown) => { if (mounted.current && round === contextsRound.current) setContexts({ failed: messageOf(error) }); },
    );
  }, [api, kubeconfigRead]);

  /* The deck's review of what is typed: what stops Check and Install, and which fields to stop showing. */
  const reviewRound = useRef(0);
  useEffect(() => {
    const round = ++reviewRound.current;
    api.review(form).then(
      (answer) => { if (mounted.current && round === reviewRound.current) { setReviewed({ form, answer }); setReviewFailed(undefined); } },
      (error: unknown) => { if (mounted.current && round === reviewRound.current) setReviewFailed(messageOf(error)); },
    );
  }, [api, form]);
  /* Check or Install pressed before the review answered, run once it does. */
  const [waiting, setWaiting] = useState<"check" | "install" | undefined>(undefined);
  /* Whether the review answered for the form as it stands. */
  const reviewCurrent = reviewed !== undefined && sameForm(reviewed.form, form);
  const review = reviewed?.answer;

  /* The decks already in the chosen cluster. */
  const kubectlUsable = tools?.kubectl.usable === true;
  const foundRound = useRef(0);
  const search = useCallback(() => {
    if (!form.context) return;
    const round = ++foundRound.current;
    setFound("searching");
    api.found(kubeconfigRead, form.context).then(
      (answer) => { if (mounted.current && round === foundRound.current) setFound({ ok: answer }); },
      (error: unknown) => { if (mounted.current && round === foundRound.current) setFound({ failed: messageOf(error) }); },
    );
  }, [api, kubeconfigRead, form.context]);
  useEffect(() => {
    if (kubectlUsable) search();
  }, [kubectlUsable, search]);

  /* A changed value makes the last check's lines, and an answer still on its
     way, about another deck: the check's round fences an answer that arrives
     after the change, as the TUI's does. */
  const checkRound = useRef(0);
  /* The same for the list of what the command route writes: an answer for
     values that have since changed opens no confirmation. */
  const writesRound = useRef(0);
  const forgetCheck = useCallback(() => {
    checkRound.current += 1;
    writesRound.current += 1;
    setChecking(false);
    setCheckLines(undefined);
    setCheckButton(undefined);
    setCheckFailed(undefined);
  }, []);
  /* The context can also change on its own, when the kubeconfig's contexts are read. */
  useEffect(() => { forgetCheck(); }, [form.kubeconfig, form.context, forgetCheck]);

  const change = (next: SetupForm) => {
    setForm(next);
    setMessage(undefined);
    forgetCheck();
  };

  /* Check and Install wait until the review answered for what is typed:
     pressed meanwhile, they run when it answers; when it failed, they do not. */
  const failedWords = (why: string) => `The values could not be checked: ${why}. Check and Install wait until they are; change a field to try again.`;
  const reviewWaits = (action: "check" | "install"): boolean => {
    if (reviewCurrent) return false;
    if (reviewFailed) {
      setWaiting(undefined);
      setMessage(failedWords(reviewFailed));
    } else {
      setWaiting(action);
      setMessage("The values are still being checked; it goes on once they are.");
    }
    return true;
  };

  /* How a field shows `value`: as text once the review answered for it and
     found no credential, blank when it found one, and masked until then. */
  const display = (value: string, reviewedValue: string | undefined, hiddenByReview: boolean): "text" | "hidden" | "masked" => {
    if (value === "") return "text";
    if (reviewedValue !== value) return "masked";
    return hiddenByReview ? "hidden" : "text";
  };
  const fieldDisplay = (field: SetupField) => display(valueOf(form, field), reviewed ? valueOf(reviewed.form, field) : undefined, review?.hidden.fields.includes(field) === true);
  const refusalOf = (field: SetupField, row?: number) => refusals.find((r) => r.field === field && (row === undefined ? r.row === undefined : r.row === row));

  const check = () => {
    if (!kubectlUsable || checking) return;
    if (reviewWaits("check")) return;
    setMessage(undefined);
    forgetCheck();
    setChecking(true);
    const round = checkRound.current;
    const current = () => mounted.current && round === checkRound.current;
    api.check(form).then(
      (answer) => {
        if (!current()) return;
        setChecking(false);
        if (answer.state === "refused") setRefusals(answer.refusals);
        else if (answer.state === "failed") { setRefusals([]); setCheckFailed(answer.why); }
        else { setRefusals([]); setCheckLines(answer.lines); setCheckButton(answer.install); }
      },
      (error: unknown) => { if (current()) { setChecking(false); setCheckFailed(messageOf(error)); } },
    );
  };

  const button: InstallButtonView = checkButton ?? tools?.install ?? { button: "install", label: WORDS.buttons[0].label };

  const install = () => {
    if (!kubectlUsable || screen.kind !== "settings") return;
    if (reviewWaits("install")) return;
    const stopping = review?.install ?? [];
    if (stopping.length) {
      setRefusals(stopping);
      return;
    }
    setRefusals([]);
    setMessage(undefined);
    if (showsCommand(button.button)) {
      /* The command route writes in the cluster and on this computer: say what, and where, first. */
      const chosen = button.button;
      const snapshot = form;
      const round = ++writesRound.current;
      const current = () => mounted.current && round === writesRound.current;
      api.showCommandWrites(snapshot).then(
        /* Only from the settings: never over an install that is running. */
        (writes) => { if (current()) setScreen((now) => (now.kind === "settings" ? { kind: "confirm", writes, button: chosen, form: snapshot } : now)); },
        (error: unknown) => { if (current()) setMessage(messageOf(error)); },
      );
      return;
    }
    runInstall(button.button, form);
  };

  /* A value that changes while the confirmation is up makes it about another
     deck: back to the settings, to ask again. */
  useEffect(() => {
    if (screen.kind === "confirm" && !sameForm(screen.form, form)) {
      setScreen({ kind: "settings" });
      setMessage("The values changed, so press it again to see what it writes for them.");
    }
  }, [form, screen]);

  const runInstall = (chosen: InstallButtonView["button"], target: SetupForm) => {
    writesRound.current += 1;
    setProgress([]);
    setScreen({ kind: "installing", running: true });
    api.install(target, chosen, (line) => { if (mounted.current) setProgress((lines) => [...lines, line]); }).then(
      (outcome) => {
        if (!mounted.current) return;
        if (outcome.outcome === "added") { setReadiness(undefined); setScreen({ kind: "added", deck: outcome.deck }); }
        else setScreen({ kind: "shown", shown: outcome.shown });
      },
      (error: unknown) => { if (mounted.current) setScreen({ kind: "installing", running: false, failed: messageOf(error) }); },
    );
  };

  /* The press that waited for the review: run it once the review answers for the form, or drop it when the review fails. */
  useEffect(() => {
    if (!waiting) return;
    if (reviewFailed && !reviewCurrent) {
      setWaiting(undefined);
      setMessage(failedWords(reviewFailed));
      return;
    }
    if (!reviewCurrent) return;
    const action = waiting;
    setWaiting(undefined);
    setMessage(undefined);
    if (action === "check") check();
    else install();
    // Runs when the review answers; `check` and `install` are this render's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [waiting, reviewCurrent, reviewFailed]);

  const add = (id: string) => {
    if (found === undefined || found === "searching" || !("ok" in found)) return;
    const row = found.ok.decks.find((deck) => deck.id === id);
    if (!row) return;
    if (row.here) { setMessage(fillWords(WORDS.alreadyHere, "name", row.here)); return; }
    if (!row.addable) { setMessage(WORDS.notADeck); return; }
    setMessage(`Adding ${row.name}…`);
    api.addFound(kubeconfigRead, form.context, id).then(
      (deck) => { if (mounted.current) { setMessage(undefined); setReadiness(undefined); setScreen({ kind: "added", deck }); } },
      (error: unknown) => { if (mounted.current) setMessage(messageOf(error)); },
    );
  };

  /* The added deck's readiness, asked again every `pollMs` until it is ready. */
  const addedSelection = screen.kind === "added" ? screen.deck.selection : undefined;
  useEffect(() => {
    if (addedSelection === undefined) return undefined;
    let cancelled = false;
    let timer: number | undefined;
    const ask = () => {
      api.readiness(addedSelection).then(
        (answer) => {
          if (cancelled) return;
          setReadiness(answer);
          if (!answer.ready) timer = window.setTimeout(ask, pollMs);
        },
        (error: unknown) => {
          if (cancelled) return;
          setReadiness({ ready: false, checked: false, headline: `Not checked: ${messageOf(error)}`, lines: [] });
          timer = window.setTimeout(ask, pollMs);
        },
      );
    };
    ask();
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [api, addedSelection, pollMs]);

  const openNow = () => {
    if (screen.kind !== "added" || !onOpenDeck) return;
    const problem = onOpenDeck(screen.deck);
    if (problem) setMessage(problem);
  };

  const onKeyDown = (event: ReactKeyboardEvent) => {
    /* Escape goes back a screen, as in the TUI, and never leaves an install while it runs. */
    if (event.key === "Escape") {
      event.stopPropagation();
      event.preventDefault();
      if (screen.kind === "settings") onBack();
      else if (screen.kind === "added") onClose();
      else if (screen.kind === "confirm") setScreen({ kind: "settings" });
      else if (!(screen.kind === "installing" && screen.running)) setScreen({ kind: "settings" });
      return;
    }
    if (event.altKey || event.ctrlKey || event.metaKey || typing(event.target)) return;
    /* `a` adds the found deck the keyboard is on, as `a` adds the TUI's selected one. */
    const foundId = event.target instanceof HTMLElement ? event.target.closest<HTMLElement>("[data-found-id]")?.dataset.foundId : undefined;
    const press: Record<string, (() => void) | undefined> = screen.kind === "settings" ? { c: check, i: install, a: foundId ? () => add(foundId) : undefined } : screen.kind === "added" ? { o: onOpenDeck ? openNow : undefined } : {};
    const run = press[event.key];
    if (!run) return;
    event.preventDefault();
    run();
  };

  const field = (name: SetupField, control?: ReactNode) => {
    const words = fieldWords(name);
    const id = `cluster-setup-${name}`;
    const refusal = refusalOf(name);
    const value = valueOf(form, name);
    const shown = fieldDisplay(name);
    return (
      <div className="settings-row cluster-setup-field" key={name} data-testid={`cluster-setup-row-${name}`}>
        <label htmlFor={id}>{words.label}</label>
        <div className="cluster-setup-control">
          {control ?? (
            <input
              id={id}
              className="settings-input"
              data-testid={id}
              type={shown === "masked" ? "password" : "text"}
              value={shown === "hidden" ? "" : value}
              placeholder={shown === "hidden" ? WORDS.notShownCredential : words.placeholder}
              aria-invalid={refusal ? true : undefined}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => change(withValue(form, name, event.target.value))}
              onBlur={() => { if (name === "kubeconfig" && form.kubeconfig !== kubeconfigRead) setKubeconfigRead(form.kubeconfig); }}
            />
          )}
          {refusal && <p className="settings-error" role="alert" data-testid={`cluster-setup-refusal-${name}`}>{refusal.message}</p>}
        </div>
      </div>
    );
  };

  const clusterControl = (() => {
    const id = "cluster-setup-cluster";
    if (contexts === undefined) return <p className="settings-hint" id={id}>Reading the kubeconfig's contexts…</p>;
    if ("failed" in contexts) return <p className="settings-error" id={id} role="alert">{`The kubeconfig's contexts could not be read: ${contexts.failed}`}</p>;
    if (contexts.ok.names.length === 0) return <p className="settings-hint" id={id}>{fieldWords("cluster").placeholder}</p>;
    return (
      <select id={id} data-testid={id} value={form.context} onChange={(event) => change({ ...form, context: event.target.value })}>
        {contexts.ok.names.map((name) => <option key={name} value={name}>{name}</option>)}
      </select>
    );
  })();

  const toolLine = (name: "kubectl" | "helm") => {
    const tool = tools?.[name];
    if (!tool) return null;
    if (tool.found) return <li key={name} className="is-pass" data-testid={`cluster-setup-tool-${name}`}><CheckIcon size={13} aria-hidden="true" /> {tool.found}</li>;
    if (tool.problem) return <li key={name} className={name === "kubectl" ? "is-fail" : "is-warn"} data-testid={`cluster-setup-tool-${name}`}><X size={13} aria-hidden="true" /> {tool.problem}</li>;
    return null;
  };

  const settings = (
    <>
      <div className="cluster-setup-fields" data-testid="cluster-setup-fields">
        {MAIN_FIELDS.map((name) => field(name, name === "cluster" ? clusterControl : undefined))}
        <button type="button" className="cluster-setup-advanced" aria-expanded={advanced} data-testid="cluster-setup-advanced" onClick={() => setAdvanced(!advanced)}>
          {advanced ? "▾" : "▸"} {WORDS.advanced}
        </button>
        {advanced && (
          <>
            {field("storage_class")}
            <div className="cluster-setup-credentials" role="group" aria-label={fieldWords("credentials").label} data-testid="cluster-setup-credentials">
              <span className="settings-row-label">{fieldWords("credentials").label}</span>
              {form.credentials.length === 0 && <p className="settings-hint">{fieldWords("credentials").placeholder}</p>}
              {form.credentials.map((row, index) => {
                const before = reviewed?.form.credentials[index];
                const purposeShown = display(row.purpose, before?.purpose, review?.hidden.purposes.includes(index) === true);
                const secretShown = display(row.secret, before?.secret, review?.hidden.secrets.includes(index) === true);
                const refusal = refusalOf("credentials", index);
                const update = (next: Partial<typeof row>) => change({ ...form, credentials: form.credentials.map((current, i) => (i === index ? { ...current, ...next } : current)) });
                return (
                  <div className="cluster-setup-credential" key={index} data-testid={`cluster-setup-credential-${index}`}>
                    <input
                      className="settings-input"
                      aria-label={`What credential ${index + 1} is for`}
                      list="cluster-setup-purposes"
                      type={purposeShown === "masked" ? "password" : "text"}
                      value={purposeShown === "hidden" ? "" : row.purpose}
                      placeholder={purposeShown === "hidden" ? WORDS.notShownCredential : WORDS.credentialPurposes.join(", ")}
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => update({ purpose: event.target.value })}
                    />
                    <input
                      className="settings-input"
                      aria-label={`Secret of credential ${index + 1}`}
                      type={secretShown === "masked" ? "password" : "text"}
                      value={secretShown === "hidden" ? "" : row.secret}
                      placeholder={secretShown === "hidden" ? WORDS.notShownCredential : "namespace/name/key"}
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => update({ secret: event.target.value })}
                    />
                    <button type="button" className="icon-button" aria-label={`Remove credential ${index + 1}`} onClick={() => change({ ...form, credentials: form.credentials.filter((_, i) => i !== index) })}>
                      <Trash2 size={13} />
                    </button>
                    {refusal && <p className="settings-error" role="alert">{refusal.message}</p>}
                  </div>
                );
              })}
              {refusalOf("credentials") && <p className="settings-error" role="alert">{refusalOf("credentials")!.message}</p>}
              <datalist id="cluster-setup-purposes">{WORDS.credentialPurposes.map((purpose) => <option key={purpose} value={purpose} />)}</datalist>
              <button type="button" className="button secondary compact" data-testid="cluster-setup-add-credential" onClick={() => change({ ...form, credentials: [...form.credentials, { purpose: WORDS.credentialPurposes[0], secret: "" }] })}>
                <Plus size={13} /> Add a credential
              </button>
            </div>
          </>
        )}
      </div>

      <ul className="cluster-setup-tools" data-testid="cluster-setup-tools">
        {tools === undefined && !toolsFailed && <li className="settings-hint">Looking for kubectl and helm…</li>}
        {toolsFailed && <li className="is-fail">{toolsFailed}</li>}
        {toolLine("kubectl")}
        {toolLine("helm")}
      </ul>

      {checking && <p className="settings-hint" role="status">Checking the cluster…</p>}
      {checkFailed && <p className="settings-error" role="alert">{`The check did not finish: ${checkFailed}`}</p>}
      {checkLines && <LineList lines={checkLines} testId="cluster-setup-check" />}

      <section className="cluster-setup-found" aria-labelledby="cluster-setup-found-title" data-testid="cluster-setup-found">
        <h3 id="cluster-setup-found-title">{`${WORDS.foundTitle}:`}</h3>
        {found === undefined && <p className="settings-hint">{WORDS.foundChoose}</p>}
        {found === "searching" && <p className="settings-hint">{WORDS.foundSearching}</p>}
        {found !== undefined && found !== "searching" && "failed" in found && <p className="settings-error" role="alert">{found.failed}</p>}
        {found !== undefined && found !== "searching" && "ok" in found && (
          found.ok.decks.length === 0 ? <p className="settings-hint">{WORDS.foundNone}</p> : (
            <ul>
              {found.ok.decks.map((deck) => (
                <li key={deck.id} data-testid={`cluster-setup-found-${deck.id}`} data-found-id={deck.id}>
                  <span>{`${deck.name} · namespace ${deck.namespace}, ${deck.running ? "running" : "not running"}`}</span>
                  {deck.here ? <span className="settings-hint">{` · on this computer as ${deck.here}`}</span> : deck.addable ? (
                    <button type="button" className="button secondary compact" data-testid={`cluster-setup-add-${deck.id}`} onClick={() => add(deck.id)}>{WORDS.add}</button>
                  ) : <span className="settings-hint"> · cannot be added</span>}
                </li>
              ))}
            </ul>
          )
        )}
        {found !== undefined && found !== "searching" && "ok" in found && found.ok.unread && <p className="settings-hint">{found.ok.unread}</p>}
      </section>
    </>
  );

  const installing = screen.kind === "installing" && (
    <div className="cluster-setup-progress" data-testid="cluster-setup-progress">
      <ul>
        {progress.map((line, index) => {
          const label = stepLabel(line.step);
          const [mark, text, state] = line.update.update === "running" ? ["…", label, "running"]
            : line.update.update === "note" ? ["·", line.update.text, "note"]
            : line.update.update === "done" ? ["✓", `${label}: ${line.update.text}`, "pass"]
            : ["✗", `${label}: ${line.update.text}`, "fail"];
          return <li key={index} className={`is-${state}`}><span className="cluster-setup-step-mark" aria-hidden="true">{mark}</span> {text}</li>;
        })}
      </ul>
      {screen.running && <p className="settings-hint" role="status">{WORDS.installing}</p>}
      {screen.failed && !progress.some((line) => line.update.update === "failed") && <p className="settings-error" role="alert">{screen.failed}</p>}
      {screen.failed && <p className="settings-hint">Nothing after the failed step ran. Back goes to the settings to change them and try again.</p>}
    </div>
  );

  const confirmView = screen.kind === "confirm" && (
    <div className="cluster-setup-confirm" data-testid="cluster-setup-confirm-writes">
      <p><strong>{WORDS.showCommandLead}</strong></p>
      <ul>
        {screen.writes.map((write) => <li key={write}>{write}</li>)}
      </ul>
      <p className="settings-hint">{WORDS.showCommandTail}</p>
    </div>
  );

  const shown = screen.kind === "shown" && (
    <div className="cluster-setup-shown" data-testid="cluster-setup-shown">
      <p>{WORDS.shownLead}</p>
      <pre className="cluster-setup-command">{screen.shown.helm}</pre>
      <p>{fillWords(WORDS.shownValuesFile, "path", screen.shown.valuesFile)}</p>
      <pre className="cluster-setup-values">{screen.shown.values}</pre>
      <p>{WORDS.shownAdd}</p>
      <pre className="cluster-setup-command">{screen.shown.add}</pre>
      <p>{WORDS.shownOwner}</p>
      <pre className="cluster-setup-command">{screen.shown.owner}</pre>
    </div>
  );

  const addedView = screen.kind === "added" && (
    <div className="cluster-setup-added" data-testid="cluster-setup-added">
      <p className="cluster-setup-added-lead">{fillWords(WORDS.added, "name", screen.deck.name)}</p>
      {readiness ? <ReadinessLines readiness={readiness} pollSeconds={Math.round(pollMs / 1000)} /> : <p className="settings-hint" role="status">{WORDS.checkingReadiness}</p>}
    </div>
  );

  const busy = screen.kind === "installing" && screen.running;
  useEffect(() => {
    onBusyChange?.(busy);
  }, [busy, onBusyChange]);
  return (
    <div className="cluster-setup" data-testid="cluster-setup" onKeyDown={onKeyDown}>
      {screen.kind === "settings" && settings}
      {confirmView}
      {installing}
      {shown}
      {addedView}
      {message && <p className="settings-error" role="alert" data-testid="cluster-setup-message">{message}</p>}
      <div className="add-daemon-actions">
        {screen.kind === "settings" && (
          <>
            <button type="button" className="button secondary" data-testid="cluster-setup-back" onClick={onBack}><ArrowLeft size={14} /> Back</button>
            <button type="button" className="button secondary" data-testid="cluster-setup-cancel" onClick={onClose}><X size={14} /> Cancel</button>
            <button type="button" className="button secondary" data-testid="cluster-setup-check-button" aria-keyshortcuts="c" disabled={!kubectlUsable || checking} onClick={check}>{WORDS.check}</button>
            <button type="button" className="button primary" data-testid="cluster-setup-install" aria-keyshortcuts="i" disabled={!kubectlUsable} onClick={install}><Download size={14} /> {button.label}</button>
          </>
        )}
        {screen.kind === "confirm" && (
          <>
            <button type="button" className="button secondary" data-testid="cluster-setup-back" onClick={() => setScreen({ kind: "settings" })}><ArrowLeft size={14} /> Back</button>
            <button type="button" className="button primary" data-testid="cluster-setup-confirm" onClick={() => runInstall(screen.button, screen.form)}><Download size={14} /> {WORDS.confirmWrite}</button>
          </>
        )}
        {screen.kind === "installing" && (
          <button type="button" className="button secondary" data-testid="cluster-setup-back" disabled={busy} onClick={() => setScreen({ kind: "settings" })}><ArrowLeft size={14} /> Back</button>
        )}
        {screen.kind === "shown" && (
          <>
            <button type="button" className="button secondary" data-testid="cluster-setup-back" onClick={() => setScreen({ kind: "settings" })}><ArrowLeft size={14} /> Back</button>
            <button type="button" className="button secondary" onClick={onClose}><X size={14} /> Close</button>
          </>
        )}
        {screen.kind === "added" && (
          <>
            <button type="button" className="button secondary" data-testid="cluster-setup-close" onClick={onClose}><X size={14} /> Close</button>
            {onOpenDeck && <button type="button" className="button primary" data-testid="cluster-setup-open" aria-keyshortcuts="o" onClick={openNow}><ExternalLink size={14} /> {WORDS.openNow}</button>}
          </>
        )}
      </div>
    </div>
  );
}

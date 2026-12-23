/**
 * Add a deck (issue #2663, PRD #2662 M9d) — the Dashboard's way to add a
 * deck: on another machine over SSH, or in a Kubernetes cluster with Agent
 * Substrate. It opens on the TUI's first step, **Where should the new deck
 * run?**, with the agent that installs it and, for a cluster, **Set it up by
 * hand** (key `m`), which opens the settings screen (`ClusterSetup`) instead.
 *
 * The agent runs on THIS machine's daemon, in its home directory, where the
 * user's ssh keys, kubeconfig and network are, briefed by the deck for the
 * choice: `add-deck` for SSH, `add-cluster-deck` for a cluster, which is
 * offered only when the daemon lists it. Which agent: the local daemon's
 * `default_command` when it has one, pre-selected; otherwise the one
 * supported agent installed here, or the one chosen last; with several, one
 * button per agent, plus **Other…** for a typed command such as a launcher;
 * with none, an explanation, the installation docs and the manual routes.
 * Nothing starts until **Start the agent** is pressed. A start of the cluster
 * agent with an option that would let it run commands without asking, or
 * with a program that is no agent the deck knows, is greyed out before it is
 * asked for, with the deck's reason, and the
 * daemon's own refusal is shown if one comes.
 *
 * Once the daemon accepts a start, the dialog stays on it until the agent has
 * stayed up (`ADD_DECK_SETTLE_MS`) and then hands over to the agent's pane
 * (`onStarted`). A start the daemon refuses, or an agent that stops in that
 * window, returns the dialog to the first step with the reason, for another
 * agent or Other… (the maintainer's decision of 2026-12-07).
 *
 * The Dashboard's **Add a deck** button and the Daemon selector's **Add a
 * deck…** entry open this, and so does **Ask an agent** on Change install
 * settings, on the cluster choice. Editing a deck that is already added
 * stays in Settings → Daemons.
 */
import { Play, Server, Wrench, X } from "lucide-react";
import { createContext, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { CLUSTER_SETUP_WORDS as WORDS, type AddedDeck } from "../lib/clusterSetup";
import { fleetLists, NEW_AGENT_APPEAR_TIMEOUT_MS } from "../lib/newAgent";
import type { DeckRuntimeState, NewAgentOption } from "../types";
import { ClusterSetup } from "./ClusterSetup";

/** Where the new deck runs: the first step's choice, the shared `Where`. */
export type AddDeckWhere = "ssh" | "cluster";

/**
 * What a control that opens Add a deck may ask of it: the choice to open on,
 * and a sentence to lead with (Change install settings' Ask an agent).
 */
export type AddDeckOpening = { where?: AddDeckWhere; intro?: string };

/**
 * How a control opens Add a deck: the shell's opener, or `undefined` where no
 * shell is mounted (a component rendered on its own), where the controls that
 * open it are not offered.
 */
export const AddDeckOpener = createContext<((opening?: AddDeckOpening) => void) | undefined>(undefined);

/**
 * How long a started agent must stay listed before its pane opens (reported
 * 2026-12-07). An agent whose command fails as it launches (a launcher that
 * works only inside a project, a command the daemon's PATH lacks) can outlive
 * the daemon's acceptance of the start by a moment, and its row then simply
 * vanishes: the window learns of an exit only on its next re-read of the
 * deck's agents (`RECONCILE_INTERVAL` in `desktop/src-tauri/src/agent_view.rs`,
 * five seconds), so the dialog stays until one such re-read has had time to
 * happen after the launch. An agent that exits later is the user's to see in
 * its own pane.
 */
const ADD_DECK_SETTLE_MS = 7_000;

/** How often the dialog looks for the agent it started. */
const WATCH_TICK_MS = 100;

/** Where the started agent is, as the shell opens its pane. */
export type AddDeckStarted = { deckId: string; agentId: string; incarnation?: string };

/** The authoring kind the deck briefs the SSH agent with. */
export const ADD_DECK_KIND = "add-deck";
/** The authoring kind the deck briefs the cluster agent with (PRD #2662 M9d). */
export const ADD_CLUSTER_DECK_KIND = "add-cluster-deck";

/** The kind each choice starts, the shared `Where::kind`. */
const KIND_OF: Record<AddDeckWhere, string> = { ssh: ADD_DECK_KIND, cluster: ADD_CLUSTER_DECK_KIND };

/**
 * The name the started agent's card carries, as New agent's `add a deck` chip
 * (while the Name is untouched) and `remote setup` name it.
 * The Rust side's copy is `remote_setup::DISPLAY_NAME`, which `remote setup` uses;
 * `desktop/add-deck/008` fails if the two differ.
 */
export const ADD_DECK_AGENT_NAME = "add a deck";

/** Where the installation docs are published. */
const INSTALL_DOCS_URL = "https://deck.devopstoolkit.ai/docs/installation/";

/** The `localStorage` key for the agent last chosen in the picker. */
const ADD_DECK_AGENT_STORAGE_KEY = "dot-agent-deck.add-deck.agent";

function rememberedAgent(): string | undefined {
  try {
    return window.localStorage.getItem(ADD_DECK_AGENT_STORAGE_KEY) ?? undefined;
  } catch {
    return undefined;
  }
}

function rememberAgent(id: string) {
  try {
    window.localStorage.setItem(ADD_DECK_AGENT_STORAGE_KEY, id);
  } catch {
    /* A browser that keeps nothing just pre-selects nothing next time. */
  }
}

/**
 * The dialog's words when this machine's daemon could not be read for longer
 * than the watch waits, after it accepted the start: it stopped answering, or
 * it answered as a build this app refuses (`daemonDetected` on an `error`
 * connection), whose own sentence (`reason`) says why and the Dashboard
 * offers the remedy.
 */
function unreachableMessage(command: string, home: string, incompatible: boolean, reason: string | undefined): string {
  if (incompatible) {
    return `This machine's daemon changed to a build this app cannot use after it started \`${command}\` in ${home}, so whether the agent is running is not known.${reason ? ` ${reason}` : ""} Fix that from the Dashboard; once it shows this machine connected again, look for an "add a deck" agent there before you start another.`;
  }
  return `The daemon on this machine stopped answering after it started \`${command}\` in ${home}, so whether the agent is running is not known. Once the Dashboard shows this machine connected again, look for an "add a deck" agent there before you start another.`;
}

/** What the dialog says when the agent it started is gone as soon as it launched. */
function stoppedMessage(command: string, home: string): string {
  return `The agent stopped as soon as it started: \`${command}\` did not keep running in ${home}. Run it there in a terminal to see why, or choose another agent.`;
}

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** What the dialog shows. */
type Phase =
  | { kind: "loading" }
  | { kind: "blocked"; message: string }
  /* The first step: where, and the agent. `kinds` are the authoring kinds
     the daemon lists. */
  | { kind: "pick"; deckId: string; home: string; agents: NewAgentOption[]; installed: NewAgentOption[]; configured?: string; kinds: readonly string[] }
  | { kind: "starting" }
  /* The daemon accepted the start: the dialog watches the deck's listing
     until the agent has stayed up for `settleMs`, then opens its pane. */
  | { kind: "waiting"; deckId: string; home: string; agentId: string; incarnation?: string; command: string; remember?: string; fallback: Phase };

/** `default` is the daemon's configured command, `other` the typed one; anything else is an installed agent's id. */
type Choice = string | undefined;

/**
 * The local daemon's id: the fleet's deck on this machine. Absent when the
 * Daemon selector shows one remote daemon only, since the app then observes
 * no local one.
 */
function localDeckId(runtime: Pick<DeckRuntimeState, "fleet">): string | undefined {
  return runtime.fleet.find((deck) => (deck.connection.deckKind ?? "local") === "local")?.connection.deckId;
}

/** The label of the daemon's configured command: the agent it starts, or the command itself. */
function configuredLabel(command: string, agents: readonly NewAgentOption[]): string {
  const first = command.trim().split(/\s+/)[0] ?? command;
  const base = first.split(/[\\/]/).at(-1) ?? first;
  return agents.find((agent) => agent.defaultCommand?.trim() === command.trim() || agent.id === base)?.displayName ?? command;
}

/** Whether a key press went to a control that takes text. */
function typing(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName));
}

export function AddDeckDialog({
  runtime,
  onClose,
  onStarted,
  onOpenDeck,
  opening,
  settleMs = ADD_DECK_SETTLE_MS,
  appearTimeoutMs = NEW_AGENT_APPEAR_TIMEOUT_MS,
}: {
  runtime: DeckRuntimeState;
  onClose: () => void;
  /** Opens the started agent's pane, and closes the dialog. Absent, the dialog only closes. */
  onStarted?: (target: AddDeckStarted) => void;
  /** Shows a deck Set it up by hand added (Open it now): answers why it could not, or nothing. */
  onOpenDeck?: (deck: AddedDeck) => string | undefined;
  /** The choice to open on, and a sentence to lead with. */
  opening?: AddDeckOpening;
  settleMs?: number;
  appearTimeoutMs?: number;
}) {
  const [phase, setPhaseState] = useState<Phase>({ kind: "loading" });
  /* The phase as the last update left it, for what reads it between renders. */
  const phaseRef = useRef<Phase>(phase);
  const setPhase = (next: Phase) => {
    phaseRef.current = next;
    setPhaseState(next);
  };
  /* Set synchronously by a start, so a second press of Start
     cannot slip in before the "starting" render. */
  const starting = useRef(false);
  /* The shared first step's default is the cluster, as in the TUI. */
  const [where, setWhere] = useState<AddDeckWhere>(opening?.where ?? "cluster");
  const [byHand, setByHand] = useState(false);
  const [choice, setChoice] = useState<Choice>(undefined);
  const [otherCommand, setOtherCommand] = useState("");
  const [error, setError] = useState<string | undefined>(undefined);
  /* Why the cluster agent would refuse the chosen command, asked before any start. */
  const [blanket, setBlanket] = useState<{ command: string; refusal?: string } | undefined>(undefined);
  const mounted = useRef(true);
  /* Set in setup as well as cleared in cleanup: StrictMode's setup, cleanup,
     setup replay would otherwise leave it false for the dialog's whole life. */
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const deckId = localDeckId(runtime);
  const setupApi = runtime.clusterSetup;

  const start = async (target: { deckId: string; home: string }, command: string, kind: string, remember?: string) => {
    if (starting.current) return;
    starting.current = true;
    setError(undefined);
    const previous = phaseRef.current;
    const refused = (message: string): Phase => (previous.kind === "pick" ? previous : { kind: "blocked", message });
    setPhase({ kind: "starting" });
    try {
      const result = await runtime.runAction({
        type: "start_agent",
        deckId: target.deckId,
        command,
        cwd: target.home,
        displayName: ADD_DECK_AGENT_NAME,
        authoringKind: kind as "add-deck" | "add-cluster-deck",
      });
      if (result.ok === false) throw new Error(result.message ?? "The daemon did not start the agent.");
      if (!mounted.current) return;
      if (result.agentId === undefined) {
        /* A deck that names no agent for its start: there is nothing to
           watch or open. */
        if (remember) rememberAgent(remember);
        onClose();
        return;
      }
      setPhase({
        kind: "waiting",
        deckId: target.deckId,
        home: target.home,
        agentId: result.agentId,
        incarnation: result.agentIncarnation,
        command,
        remember,
        fallback: refused(stoppedMessage(command, target.home)),
      });
    } catch (cause) {
      starting.current = false;
      if (!mounted.current) return;
      setError(messageOf(cause));
      setPhase(refused(messageOf(cause)));
    }
  };

  /* The started agent, watched until it has stayed listed for `settleMs`:
     then its pane opens. Gone from the listing, or never listed, it stopped
     as it launched, and the dialog says so over the picker (or the reason
     alone, where nothing can be picked). Polled, so the watch reads the
     fleet as it is when each check runs. Time is the larger of the watch's
     own ticks and the monotonic clock: ticks keep it moving under a clock a
     screenshot holds still, and the clock keeps it honest when the webview
     throttles its timers, while a wall-clock adjustment moves neither. While
     the deck is not connected the watch decides nothing about the agent,
     since a deck it cannot read lists no agents whether or not they run; a
     disconnect that outlasts the appearance bound ends the wait saying the
     agent's state is not known. The outage is timed from the render that
     first shows the deck not connected, as well as from the first check that
     sees it, so a late timer does not restart the wait. */
  const fleetRef = useRef(runtime.fleet);
  fleetRef.current = runtime.fleet;
  const offlineSince = useRef<number | undefined>(undefined);
  const watchedDeck = phase.kind === "waiting" ? runtime.fleet.find((candidate) => candidate.connection.deckId === phase.deckId) : undefined;
  if (phase.kind !== "waiting" || watchedDeck?.connection.status === "connected") offlineSince.current = undefined;
  else offlineSince.current ??= performance.now();
  const callbacks = useRef({ onClose, onStarted });
  callbacks.current = { onClose, onStarted };
  useEffect(() => {
    if (phase.kind !== "waiting") return undefined;
    const watched = phase;
    const began = performance.now();
    let ticks = 0;
    let elapsed = 0;
    let listedAt: number | undefined;
    let offlineAt: number | undefined;
    const settle = (next: () => void) => {
      window.clearInterval(timer);
      if (phaseRef.current !== watched || !mounted.current) return;
      next();
    };
    const check = () => {
      const deck = fleetRef.current.find((candidate) => candidate.connection.deckId === watched.deckId);
      if (deck?.connection.status !== "connected") {
        offlineAt ??= elapsed;
        const since = offlineSince.current;
        const outage = Math.max(elapsed - offlineAt, since === undefined ? 0 : performance.now() - since);
        if (outage < appearTimeoutMs) return;
        const incompatible = deck?.connection.status === "error" && deck.connection.daemonDetected === true;
        settle(() => {
          starting.current = false;
          setError(undefined);
          setPhase({ kind: "blocked", message: unreachableMessage(watched.command, watched.home, incompatible, deck?.connection.message) });
        });
        return;
      }
      offlineAt = undefined;
      if (fleetLists(fleetRef.current, watched.deckId, watched.agentId, watched.incarnation)) {
        listedAt ??= elapsed;
        if (elapsed - listedAt < settleMs) return;
        settle(() => {
          if (watched.remember) rememberAgent(watched.remember);
          const { onStarted: open, onClose: close } = callbacks.current;
          if (open) open({ deckId: watched.deckId, agentId: watched.agentId, ...(watched.incarnation === undefined ? {} : { incarnation: watched.incarnation }) });
          else close();
        });
        return;
      }
      if (listedAt === undefined && elapsed < appearTimeoutMs) return;
      settle(() => {
        starting.current = false;
        setError(stoppedMessage(watched.command, watched.home));
        setPhase(watched.fallback);
      });
    };
    const timer = window.setInterval(() => {
      ticks += WATCH_TICK_MS;
      elapsed = Math.max(ticks, performance.now() - began);
      check();
    }, WATCH_TICK_MS);
    check();
    return () => window.clearInterval(timer);
  }, [phase, settleMs, appearTimeoutMs]);

  /* Ask the local daemon once, as the dialog opens. Nothing starts until
     Start the agent is pressed: the first step asks where the deck runs. */
  useEffect(() => {
    let cancelled = false;
    const run = async () => {
      if (!deckId) {
        setPhase({ kind: "blocked", message: "Add a deck starts an agent on this machine's daemon, and the Dashboard is showing another daemon only. Choose This machine or All daemons in the Daemon selector, then press Add a deck again." });
        return;
      }
      const { newAgentOptions, listDirectories } = runtime;
      if (!newAgentOptions || !listDirectories) {
        setPhase({ kind: "blocked", message: "This window cannot ask the daemon which agents are installed. Run `dot-agent-deck remote setup` in a terminal instead." });
        return;
      }
      try {
        const options = await newAgentOptions(deckId);
        if (cancelled) return;
        if (options.kind !== "deck" || !options.authoringKinds.includes(ADD_DECK_KIND)) {
          setPhase({ kind: "blocked", message: "This machine's daemon is too old to start the agent that adds a deck. Upgrade the daemon (Upgrade on the Local daemon section of the Dashboard, or `dot-agent-deck daemon restart` in a terminal), then press Add a deck again." });
          return;
        }
        const listing = await listDirectories(deckId);
        if (cancelled) return;
        if (listing.kind !== "listing") {
          setPhase({ kind: "blocked", message: "This machine's daemon cannot say where its home directory is, so the agent cannot be started from here. Run `dot-agent-deck remote setup` in a terminal instead." });
          return;
        }
        const installed = (options.installedAgents ?? [])
          .map((id) => options.agents.find((agent) => agent.id === id))
          .filter((agent): agent is NewAgentOption => agent !== undefined && Boolean(agent.defaultCommand?.trim()));
        const configured = options.defaultCommand?.trim() || undefined;
        /* Pre-selected, in the TUI's order: the configured command, then
           the agent chosen last, then the one installed agent (auditor
           review R18). */
        const remembered = rememberedAgent();
        if (configured) setChoice("default");
        else if (remembered && installed.some((agent) => agent.id === remembered)) setChoice(remembered);
        else if (installed.length === 1) setChoice(installed[0].id);
        setPhase({ kind: "pick", deckId, home: listing.path, agents: options.agents, installed, ...(configured ? { configured } : {}), kinds: options.authoringKinds });
      } catch (cause) {
        if (!cancelled) setPhase({ kind: "blocked", message: messageOf(cause) });
      }
    };
    void run();
    return () => { cancelled = true; };
    // Asked once, for the deck the dialog opened on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /* Set it up by hand says while an install runs: a click outside must not
     drop its progress while the install goes on. */
  const [setupBusy, setSetupBusy] = useState(false);
  useEffect(() => { if (!byHand) setSetupBusy(false); }, [byHand]);
  const busy = phase.kind === "starting" || setupBusy;
  /* Closing waits while an agent is starting or an install runs. */
  const dismiss = () => {
    if (!busy) onClose();
  };
  /* On the overlay stack, so the rest of the window is fenced (issue #1709). */
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog);

  /* The link opens the user's browser through the app, which a link in the
     app's window cannot do itself. */
  const openDocs = (event: { preventDefault: () => void }) => {
    const open = runtime.openInstallDocs;
    if (!open) return;
    event.preventDefault();
    void open().then((problem) => { if (problem && mounted.current) setError(problem); }, (cause: unknown) => { if (mounted.current) setError(messageOf(cause)); });
  };

  const picked = phase.kind === "pick" ? phase : undefined;
  const chosenAgent = picked?.installed.find((agent) => agent.id === choice);
  const command = choice === "other" ? otherCommand.trim() : choice === "default" ? picked?.configured ?? "" : chosenAgent?.defaultCommand?.trim() ?? "";
  const kind = KIND_OF[where];
  /* The daemon lists the kinds it can brief; a daemon from before the cluster agent has no such kind. */
  const kindListed = picked === undefined || picked.kinds.includes(kind);

  /* Ask the deck whether the cluster agent would refuse the chosen command,
     so Start is greyed out before the daemon is asked. */
  useEffect(() => {
    if (where !== "cluster" || !command || !setupApi) {
      setBlanket(undefined);
      return undefined;
    }
    let cancelled = false;
    setBlanket({ command });
    setupApi.blanketApproval(command).then(
      (refusal) => { if (!cancelled) setBlanket({ command, ...(refusal ? { refusal } : {}) }); },
      () => { if (!cancelled) setBlanket(undefined); },
    );
    return () => { cancelled = true; };
  }, [where, command, setupApi]);
  const blanketRefusal = where === "cluster" && blanket?.command === command ? blanket.refusal : undefined;
  const blanketPending = where === "cluster" && setupApi !== undefined && command.length > 0 && blanket?.command !== command;

  const canStart = picked !== undefined && command.length > 0 && !busy && kindListed && blanketRefusal === undefined && !blanketPending;
  const startChosen = () => {
    if (!picked || !canStart) return;
    void start(picked, command, kind, choice === "other" || choice === "default" ? undefined : choice);
  };
  const canByHand = where === "cluster" && setupApi !== undefined && !busy && phase.kind !== "waiting";
  const openByHand = () => {
    if (!canByHand) return;
    setError(undefined);
    setByHand(true);
  };

  const onKeyDown = (event: ReactKeyboardEvent) => {
    /* Set it up by hand answers its own keys, Escape included. */
    if (byHand) return;
    if (event.key === "Escape") {
      event.stopPropagation();
      dismiss();
      return;
    }
    if ( event.altKey || event.ctrlKey || event.metaKey || typing(event.target)) return;
    if (event.key === "m" && canByHand) {
      event.preventDefault();
      openByHand();
    }
  };

  const configuredOption = picked?.configured ? { id: "default", displayName: configuredLabel(picked.configured, picked.agents) } : undefined;
  const choices = [...(configuredOption ? [configuredOption] : []), ...(picked?.installed ?? [])];

  return (
    <div className="dialog-backdrop" role="presentation" data-testid="add-deck-backdrop" onMouseDown={dismiss}>
      <section
        ref={ref}
        tabIndex={-1}
        className={`add-daemon-dialog add-deck-dialog${byHand ? " is-by-hand" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby="add-deck-title"
        data-testid="add-deck-dialog"
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={onKeyDown}
      >
        <header>
          <Server size={16} aria-hidden="true" />
          <h2 id="add-deck-title">{byHand ? WORDS.settingsTitle : "Add a deck"}</h2>
        </header>
        {byHand && setupApi ? (
          <ClusterSetup api={setupApi} onBack={() => setByHand(false)} onClose={onClose} onBusyChange={setSetupBusy} {...(onOpenDeck ? { onOpenDeck: (deck: AddedDeck) => { const problem = onOpenDeck(deck); if (!problem) onClose(); return problem; } } : {})} />
        ) : (
          <>
            {opening?.intro && <p className="add-daemon-lead" data-testid="add-deck-intro">{opening.intro}</p>}
            {phase.kind !== "starting" && phase.kind !== "waiting" && (
              <fieldset className="add-deck-where" data-testid="add-deck-where">
                <legend>{WORDS.whereTitle}</legend>
                {(["ssh", "cluster"] as const).map((option) => (
                  <label key={option} className="add-deck-where-choice">
                    <input type="radio" name="add-deck-where" value={option} checked={where === option} data-testid={`add-deck-where-${option}`} onChange={() => { setWhere(option); setError(undefined); }} />
                    <span>{option === "ssh" ? WORDS.whereSsh : WORDS.whereCluster}</span>
                  </label>
                ))}
              </fieldset>
            )}
            {phase.kind === "loading" && <p className="add-deck-status" role="status">Asking this machine's daemon which agents are installed…</p>}
            {phase.kind === "starting" && <p className="add-deck-status" role="status">Starting the agent…</p>}
            {phase.kind === "waiting" && <p className="add-deck-status" role="status" data-testid="add-deck-waiting">Starting the agent… <code>{phase.command}</code> in {phase.home}; its pane opens once it is running. Close leaves the agent running on the Dashboard.</p>}
            {phase.kind === "blocked" && <p className="settings-error" role="alert" data-testid="add-deck-blocked">{phase.message}</p>}
            {picked && picked.installed.length === 0 && !picked.configured && (
              <div className="add-deck-none" data-testid="add-deck-none">
                <p>No supported agent is installed on this machine.</p>
                <p>
                  <a href={INSTALL_DOCS_URL} target="_blank" rel="noreferrer" onClick={openDocs}>Install an agent</a> (see the installation docs), choose <strong>Other…</strong> to type the command that starts yours, {where === "cluster" ? <>or choose <strong>{WORDS.byHand}</strong>.</> : <>or add the deck by hand in a terminal with <code>dot-agent-deck remote add &lt;name&gt; &lt;user@host&gt;</code>.</>}
                </p>
              </div>
            )}
            {picked && (
              <div className="add-deck-picker" role="group" aria-label="Agent" data-testid="add-deck-picker">
                {choices.length > 0 && <p>Install with</p>}
                <div className="add-deck-choices">
                  {choices.map((agent) => (
                    <button
                      key={agent.id}
                      type="button"
                      className={`button secondary${choice === agent.id ? " selected" : ""}`}
                      aria-pressed={choice === agent.id}
                      data-testid={`add-deck-agent-${agent.id}`}
                      onClick={() => setChoice(agent.id)}
                    >
                      {agent.displayName}
                    </button>
                  ))}
                  <button
                    type="button"
                    className={`button secondary${choice === "other" ? " selected" : ""}`}
                    aria-pressed={choice === "other"}
                    data-testid="add-deck-other"
                    onClick={() => setChoice("other")}
                  >
                    Other…
                  </button>
                </div>
                {choice === "other" && (
                  <label className="add-deck-command">
                    <span>Command</span>
                    <input
                      type="text"
                      value={otherCommand}
                      placeholder="devbox run claude"
                      autoFocus
                      data-testid="add-deck-command"
                      onChange={(event) => setOtherCommand(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") startChosen();
                      }}
                    />
                  </label>
                )}
              </div>
            )}
            {phase.kind !== "starting" && phase.kind !== "waiting" && (
              <p className="add-daemon-lead" data-testid="add-deck-explains">
                {where === "cluster" ? WORDS.clusterAgentExplains : <>{WORDS.sshAgentExplains} It stops for anything only you can do: a password or <code>sudo</code> prompt is a command it gives you to run in your own terminal.</>}
              </p>
            )}
            {picked && !kindListed && <p className="settings-error" role="alert" data-testid="add-deck-kind-missing">{where === "cluster" ? `This machine's daemon is too old to start the agent that adds a deck in a cluster. Upgrade the daemon (Upgrade on the Local daemon section of the Dashboard), or choose ${WORDS.byHand}.` : "This machine's daemon is too old to start the agent that adds a deck."}</p>}
            {blanketRefusal && <p className="settings-error" role="alert" data-testid="add-deck-blanket">{`${blanketRefusal.charAt(0).toUpperCase()}${blanketRefusal.slice(1)}.`}</p>}
            {error && phase.kind === "pick" && <p className="settings-error" role="alert" data-testid="add-deck-error">{error}</p>}
            <div className="add-daemon-actions">
              <button className="button secondary" data-testid="add-deck-cancel" disabled={busy} onClick={dismiss}>
                {/* Once the daemon has accepted the start there is nothing left to
                    cancel: the agent runs whether or not the dialog stays. */}
                <X size={14} /> {phase.kind === "waiting" ? "Close" : "Cancel"}
              </button>
              {where === "cluster" && setupApi && phase.kind !== "waiting" && phase.kind !== "starting" && (
                <button className="button secondary" data-testid="add-deck-by-hand" aria-keyshortcuts="m" disabled={!canByHand} onClick={openByHand}>
                  <Wrench size={14} /> {WORDS.byHand}
                </button>
              )}
              {picked && (
                <button className="button primary" data-testid="add-deck-start" disabled={!canStart} onClick={startChosen}>
                  <Play size={14} /> Start the agent
                </button>
              )}
            </div>
          </>
        )}
      </section>
    </div>
  );
}

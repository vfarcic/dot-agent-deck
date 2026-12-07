/**
 * Add a deck (issue #2663) — the Dashboard's way to add a deck on another
 * machine: it starts an agent, briefed by the deck, that installs the deck
 * there and registers it here, asking the user for what it needs as it goes.
 *
 * The agent runs on THIS machine's daemon, in its home directory, where the
 * user's ssh keys, ssh config and network are. Which agent: the local daemon's
 * `default_command` when it has one; otherwise the one supported agent
 * installed here; with several, a short picker (one button per agent, plus
 * **Other…** for a typed command such as a launcher), which remembers the
 * choice and pre-selects it next time; with none, an explanation, the
 * installation docs and `dot-agent-deck remote add` as the manual route.
 *
 * Once the daemon accepts a start, the dialog stays on it until the agent has
 * stayed up (`ADD_DECK_SETTLE_MS`) and then hands over to the agent's pane
 * (`onStarted`). A start the daemon refuses, or an agent that stops in that
 * window, returns the dialog to the picker with the reason, for another agent
 * or Other… (the maintainer's decision of 2026-12-07).
 *
 * The Dashboard's **Add a deck** button, the Daemon selector's **Add a deck…**
 * entry and voice's `add_daemon` all open this, through
 * `VOICE_ACTIONS.addDaemon`. Voice's `add_deck_with_agent` ("add a deck
 * using codex", `VOICE_ACTIONS.addDeckWithAgent`) opens it with the agent the
 * user named, which it starts at once when that agent is installed, and
 * otherwise shows the picker saying why. Said while the dialog is already
 * open, it reaches that dialog through `voiceRequests`: it names the agent
 * for the question the dialog is asking, or picks and starts it from the open
 * picker; it is refused while an agent is starting, and when the dialog
 * cannot start one it says why (see `takeVoiceRequest`). Editing a deck
 * that is already added stays in Settings → Daemons.
 */
import { Play, Server, X } from "lucide-react";
import { createContext, useEffect, useRef, useState, type MutableRefObject } from "react";
import { OVERLAY_LAYER, useInertBackground } from "../hooks/useInertBackground";
import { fleetLists, NEW_AGENT_APPEAR_TIMEOUT_MS } from "../lib/newAgent";
import type { DeckRuntimeState, NewAgentOption } from "../types";

/**
 * How a control opens Add a deck: the shell's opener, or `undefined` where no
 * shell is mounted (a component rendered on its own), where the controls that
 * open it are not offered. Controls call it through `VOICE_ACTIONS.addDaemon`.
 */
export const AddDeckOpener = createContext<(() => void) | undefined>(undefined);

/**
 * Where an open dialog takes voice's `add_deck_with_agent`: the shell calls
 * `current` with the spoken name, and it returns a sentence when it refuses.
 * The dialog sets it while it is mounted, and clears it when it unmounts.
 */
export type AddDeckVoiceRequests = MutableRefObject<((agent: string) => string | undefined) | undefined>;

/** What an open dialog says to a named request while its agent is starting. */
export const ADD_DECK_STARTING = "The agent is starting; its pane opens once it is running.";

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
export const ADD_DECK_SETTLE_MS = 7_000;

/** How often the dialog looks for the agent it started. */
const WATCH_TICK_MS = 100;

/** Where the started agent is, as the shell opens its pane. */
export type AddDeckStarted = { deckId: string; agentId: string; incarnation?: string };

/** The authoring kind the deck briefs the agent with. */
export const ADD_DECK_KIND = "add-deck";

/**
 * The name the started agent's card carries, as New agent's `add a deck` chip
 * (while the Name is untouched) and `remote setup` name it.
 * The Rust side's copy is `remote_setup::DISPLAY_NAME`, which `remote setup` uses;
 * `desktop/add-deck/008` fails if the two differ.
 */
export const ADD_DECK_AGENT_NAME = "add a deck";

/** Where the installation docs are published. */
export const INSTALL_DOCS_URL = "https://deck.devopstoolkit.ai/docs/installation/";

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
  | { kind: "pick"; deckId: string; home: string; agents: NewAgentOption[]; installed: NewAgentOption[] }
  | { kind: "starting" }
  /* The daemon accepted the start: the dialog watches the deck's listing
     until the agent has stayed up for `settleMs`, then opens its pane. */
  | { kind: "waiting"; deckId: string; home: string; agentId: string; incarnation?: string; command: string; remember?: string; fallback: Phase };

/** `other` is the typed command; anything else is an installed agent's id. */
type Choice = string | undefined;

/**
 * The local daemon's id: the fleet's deck on this machine. Absent when the
 * Daemon selector shows one remote daemon only, since the app then observes
 * no local one.
 */
export function localDeckId(runtime: Pick<DeckRuntimeState, "fleet">): string | undefined {
  return runtime.fleet.find((deck) => (deck.connection.deckKind ?? "local") === "local")?.connection.deckId;
}

/** Lower-cased, with punctuation and spacing dropped: "Claude Code." and "claudecode" read alike. */
function agentKey(text: string): string {
  return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
}

/**
 * What a spoken agent name `requested` refers to among the deck's registry
 * `agents` (by id or display name), and whether that agent is one of the
 * `installed` ones. `undefined` when it names no registry agent.
 */
export function namedAgent(requested: string, agents: NewAgentOption[], installed: NewAgentOption[]): { agent: NewAgentOption; installed: boolean } | undefined {
  const key = agentKey(requested);
  if (!key) return undefined;
  const matches = (agent: NewAgentOption) => agentKey(agent.id) === key || agentKey(agent.displayName) === key;
  const ready = installed.find(matches);
  if (ready) return { agent: ready, installed: true };
  const known = agents.find(matches);
  return known ? { agent: known, installed: false } : undefined;
}

/** The picker's sentence for a spoken name it did not start. */
function notStartedNotice(requested: string, named: { agent: NewAgentOption; installed: boolean } | undefined): string {
  const spoken = requested.trim().replace(/[.!?]+$/, "");
  return named
    ? `${named.agent.displayName} is not installed on this machine. Choose an installed agent, or Other… to type the command that starts yours.`
    : spoken
      ? `“${spoken}” is not an agent the deck knows. Choose one below, or Other… to type the command that starts yours.`
      : "No agent was named. Choose one below.";
}

/**
 * `requestedAgent` is the agent voice's `add_deck_with_agent` named, in the
 * user's words: the dialog starts that installed agent's registered command
 * at once, ahead of `default_command`, and otherwise opens the picker saying
 * why it did not. `voiceRequests` is where later named requests reach the
 * open dialog (see {@link AddDeckVoiceRequests}).
 */
export function AddDeckDialog({
  runtime,
  requestedAgent,
  voiceRequests,
  onClose,
  onStarted,
  settleMs = ADD_DECK_SETTLE_MS,
  appearTimeoutMs = NEW_AGENT_APPEAR_TIMEOUT_MS,
}: {
  runtime: DeckRuntimeState;
  requestedAgent?: string;
  voiceRequests?: AddDeckVoiceRequests;
  onClose: () => void;
  /** Opens the started agent's pane, and closes the dialog. Absent, the dialog only closes. */
  onStarted?: (target: AddDeckStarted) => void;
  settleMs?: number;
  appearTimeoutMs?: number;
}) {
  const [phase, setPhaseState] = useState<Phase>({ kind: "loading" });
  /* The phase as the last update left it, for a voice request that arrives
     between renders. */
  const phaseRef = useRef<Phase>(phase);
  const setPhase = (next: Phase) => {
    phaseRef.current = next;
    setPhaseState(next);
  };
  /* The agent voice named, read by the opening question when it answers: a
     name spoken while the dialog is still asking replaces the one it opened
     with. */
  const requested = useRef<string | undefined>(requestedAgent);
  /* Set synchronously by a start, so a second start, by voice or Start,
     cannot slip in before the "starting" render. */
  const starting = useRef(false);
  const [notice, setNotice] = useState<string | undefined>(undefined);
  const [choice, setChoice] = useState<Choice>(undefined);
  const [otherCommand, setOtherCommand] = useState("");
  const [error, setError] = useState<string | undefined>(undefined);
  const mounted = useRef(true);
  /* Set in setup as well as cleared in cleanup: StrictMode's setup, cleanup,
     setup replay would otherwise leave it false for the dialog's whole life. */
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const deckId = localDeckId(runtime);

  const start = async (target: { deckId: string; home: string }, command: string, remember?: string, fallback?: Phase) => {
    if (starting.current) return;
    starting.current = true;
    setError(undefined);
    const previous = phaseRef.current;
    const refused = (message: string): Phase => fallback ?? (previous.kind === "pick" ? previous : { kind: "blocked", message });
    setPhase({ kind: "starting" });
    try {
      const result = await runtime.runAction({
        type: "start_agent",
        deckId: target.deckId,
        command,
        cwd: target.home,
        displayName: ADD_DECK_AGENT_NAME,
        authoringKind: ADD_DECK_KIND,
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

  /* Ask the local daemon once, as the dialog opens, and start at once when
     nothing needs choosing. */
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
        const target = { deckId, home: listing.path };
        const installed = (options.installedAgents ?? [])
          .map((id) => options.agents.find((agent) => agent.id === id))
          .filter((agent): agent is NewAgentOption => agent !== undefined && Boolean(agent.defaultCommand?.trim()));
        /* Where every start made without asking lands when the daemon
           refuses it: the picker, with the refusal, so the user can choose
           another agent or Other… rather than retry the same command
           (Greptile, PR #2676). */
        const pick: Phase = { kind: "pick", ...target, agents: options.agents, installed };
        /* Pre-selected before any start is tried, so the picker shows the
           remembered installed agent however it opens: asked for, or as the
           fallback of a refused start (auditor review R18). The choice is
           rendered only by the picker, so a start that succeeds never shows
           it. */
        const remembered = rememberedAgent();
        if (remembered && installed.some((agent) => agent.id === remembered)) setChoice(remembered);
        const spokenAgent = requested.current;
        if (spokenAgent !== undefined) {
          /* Voice named the agent: start THAT installed agent's registered
             command, or say why not over the picker. The spoken words are
             only ever a name to look up. */
          const named = namedAgent(spokenAgent, options.agents, installed);
          if (named?.installed) {
            void start(target, named.agent.defaultCommand!.trim(), named.agent.id, pick);
            return;
          }
          setNotice(notStartedNotice(spokenAgent, named));
          setPhase(pick);
          return;
        }
        const configured = options.defaultCommand?.trim();
        if (configured) {
          void start(target, configured, undefined, pick);
          return;
        }
        if (installed.length === 1) {
          void start(target, installed[0].defaultCommand!.trim(), undefined, pick);
          return;
        }
        setPhase(pick);
      } catch (cause) {
        if (!cancelled) setPhase({ kind: "blocked", message: messageOf(cause) });
      }
    };
    void run();
    return () => { cancelled = true; };
    // Asked once, for the deck the dialog opened on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /* Voice's `add_deck_with_agent` said while this dialog is open. Loading:
     the name is kept for the question being asked. Picker: the named
     installed agent is chosen and started through the same guarded start as
     Start, resolved against this dialog's own registry; another name says
     why over the picker. Refused while an agent is starting, and with the
     dialog's own reason when it is blocked. */
  const takeVoiceRequest = (agent: string): string | undefined => {
    const current = phaseRef.current;
    if (starting.current || current.kind === "starting" || current.kind === "waiting") return ADD_DECK_STARTING;
    if (current.kind === "loading") {
      requested.current = agent;
      return undefined;
    }
    if (current.kind === "blocked") return current.message;
    const named = namedAgent(agent, current.agents, current.installed);
    if (named?.installed) {
      setNotice(undefined);
      setChoice(named.agent.id);
      void start(current, named.agent.defaultCommand!.trim(), named.agent.id, current);
      return undefined;
    }
    setNotice(notStartedNotice(agent, named));
    return undefined;
  };
  const takeVoiceRequestRef = useRef(takeVoiceRequest);
  takeVoiceRequestRef.current = takeVoiceRequest;
  useEffect(() => {
    if (!voiceRequests) return undefined;
    const take = (agent: string) => takeVoiceRequestRef.current(agent);
    voiceRequests.current = take;
    return () => {
      if (voiceRequests.current === take) voiceRequests.current = undefined;
    };
  }, [voiceRequests]);

  const busy = phase.kind === "starting";
  const dismiss = (): string | undefined => {
    if (busy) return ADD_DECK_STARTING;
    onClose();
    return undefined;
  };
  /* On the overlay stack, so the rest of the window is fenced and voice's
     "close" is Cancel (issue #1709). */
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, dismiss);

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
  const command = choice === "other" ? otherCommand.trim() : chosenAgent?.defaultCommand?.trim() ?? "";
  const canStart = picked !== undefined && command.length > 0 && !busy;
  const startChosen = () => {
    if (!picked || !canStart) return;
    void start(picked, command, choice === "other" ? undefined : choice);
  };

  return (
    <div className="dialog-backdrop" role="presentation" data-testid="add-deck-backdrop" onMouseDown={() => void dismiss()}>
      <section
        ref={ref}
        tabIndex={-1}
        className="add-daemon-dialog add-deck-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="add-deck-title"
        data-testid="add-deck-dialog"
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key !== "Escape") return;
          event.stopPropagation();
          dismiss();
        }}
      >
        <header>
          <Server size={16} aria-hidden="true" />
          <h2 id="add-deck-title">Add a deck</h2>
        </header>
        <p className="add-daemon-lead">
          An agent on this machine installs the deck on another machine and adds it to this Dashboard. It asks you for the machine's address, the user to log in as and a name, and stops for anything only you can do: a password or <code>sudo</code> prompt is a command it gives you to run in your own terminal.
        </p>
        {phase.kind === "loading" && <p className="add-deck-status" role="status">Asking this machine's daemon which agents are installed…</p>}
        {phase.kind === "starting" && <p className="add-deck-status" role="status">Starting the agent…</p>}
        {phase.kind === "waiting" && <p className="add-deck-status" role="status" data-testid="add-deck-waiting">Starting the agent… <code>{phase.command}</code> in {phase.home}; its pane opens once it is running. Close leaves the agent running on the Dashboard.</p>}
        {phase.kind === "blocked" && <p className="settings-error" role="alert" data-testid="add-deck-blocked">{phase.message}</p>}
        {notice && picked && <p className="add-deck-status" role="status" data-testid="add-deck-notice">{notice}</p>}
        {picked && picked.installed.length === 0 && (
          <div className="add-deck-none" data-testid="add-deck-none">
            <p>No supported agent is installed on this machine.</p>
            <p>
              <a href={INSTALL_DOCS_URL} target="_blank" rel="noreferrer" onClick={openDocs}>Install an agent</a> (see the installation docs), choose <strong>Other…</strong> to type the command that starts yours, or add the deck by hand in a terminal with <code>dot-agent-deck remote add &lt;name&gt; &lt;user@host&gt;</code>.
            </p>
          </div>
        )}
        {picked && (
          <div className="add-deck-picker" role="group" aria-label="Agent" data-testid="add-deck-picker">
            {picked.installed.length > 0 && <p>Which agent should do it?</p>}
            <div className="add-deck-choices">
              {picked.installed.map((agent) => (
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
        {error && phase.kind === "pick" && <p className="settings-error" role="alert" data-testid="add-deck-error">{error}</p>}
        <div className="add-daemon-actions">
          <button className="button secondary" data-testid="add-deck-cancel" disabled={busy} onClick={() => void dismiss()}>
            {/* Once the daemon has accepted the start there is nothing left to
                cancel: the agent runs whether or not the dialog stays. */}
            <X size={14} /> {phase.kind === "waiting" ? "Close" : "Cancel"}
          </button>
          {picked && (
            <button className="button primary" data-testid="add-deck-start" disabled={!canStart} onClick={startChosen}>
              <Play size={14} /> Start
            </button>
          )}
        </div>
      </section>
    </div>
  );
}

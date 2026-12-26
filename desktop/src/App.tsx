import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  AlertTriangle,
  CircleArrowUp as FlaskConical,
  ShieldCheck,
  Sparkles,
  Megaphone,
  Star as StarIcon,
  X,
  } from "lucide-react";
import { AgentOverview, CONFIRMATION_ALREADY_OPEN, GENERATE_CONFIG_NO_PANE, GENERATE_CONFIRMATION_ALREADY_OPEN, GENERATE_TARGET_GONE, GENERATE_TARGET_RESTARTED, generateConfigConfirmation, orchestrationOf, STOP_TARGET_GONE, STOP_TARGET_RESTARTED, stopAgentConfirmation, toOverviewAgent } from "./components/AgentOverview";
import { type WorktreeKeptEntry } from "./lib/worktreeClose";
import { KeptWorktreeText } from "./components/KeptWorktreeText";
import { NavigationRail, type RailContext } from "./components/NavigationRail";
import { AgentTile, type AgentTileProps } from "./components/AgentTile";
import { AgentCardPanel } from "./components/AgentCardPanel";
import { EndedCardPane } from "./components/EndedCardPane";
import { createPaneCardsChannel, usePaneCards, type PaneCardsChannel } from "./lib/paneCards";
import { ConfirmDialog, type ConfirmAction, type ConfirmChoice, type ConfirmState } from "./components/ConfirmDialog";
import { UpgradeDialog, type UpgradeTarget } from "./components/UpgradeDialog";
import { ClusterManageDialog, ClusterManageOpener, type ClusterManageOpening } from "./components/ClusterManageDialog";
import { AddDeckDialog, AddDeckOpener, type AddDeckOpening, type AddDeckStarted } from "./components/AddDeck";
import { chooseDeckSelection } from "./components/DeckSelector";
import { CLUSTER_SETUP_WORDS, type AddedDeck } from "./lib/clusterSetup";
import { SettingsSheet } from "./components/SettingsSheet";
import { PullRequestBrowser, type PullRequestBrowserSession } from "./components/PullRequestBrowser";
import { OpenCardReference, OpenFleetReference, OpenPullRequest, PrBrowserHostContext, type CardReferenceTarget, type FleetReferenceTarget } from "./lib/prBrowser";
import { cardListing } from "./lib/agentCards";
import { isCommitUrl, isIssueUrl, openableReference } from "./lib/agentCardsTree";
import { isPullRequestUrl } from "./lib/pullRequest";
import { LocalUpgradeFlow } from "./components/LocalUpgradeFlow";
import { SelfUpgradeBanner, SelfUpgradeRailButton, noticeOf } from "./components/SelfUpgradeNotice";
import { tauriSelfUpgradeApi } from "./lib/selfUpgrade";
import { SETTINGS_SECTIONS } from "./lib/settingsRegistry";
import { substrateDeckChoices } from "./lib/substrate";
import { fixtureSelfUpgradeApi } from "./data/fixture";
import { useSelfUpgradeCheck } from "./hooks/useSelfUpgradeCheck";
import { SettingsBridgeProvider } from "./lib/settingsBridge";
import { DISPLAY_LIMITS, deckName, displayActivity, displayText, sanitizeText } from "./lib/displayText";
import { localUpgradeAtStart, upgradeKindOf } from "./lib/upgrade";
import { useDeckRuntime } from "./hooks/useDeckRuntime";
import { useDesktopSettings, type DesktopSettingsState } from "./hooks/useDesktopSettings";
import { useQuestionNotifications } from "./hooks/useQuestionNotifications";
import { NOTICE_PEER_PROPS, OVERLAY_LAYER, overlayAbove, useInertBackground, useNoOverlayAbove } from "./hooks/useInertBackground";
import { useShownTerminals } from "./hooks/useShownTerminals";
import { useHeldAgentRecord, type HeldAgentRecord } from "./hooks/useHeldAgentRecord";
import { useZoom } from "./hooks/useZoom";
import { useLocalUpgradeAtStart } from "./hooks/useLocalUpgradeAtStart";
import { useShellOverlays, type RailScreen } from "./hooks/useShellOverlays";
import { boundAgentKey, sameIncarnation } from "./lib/agentKey";
import { reportRefusal, openAgentView, type AgentViewTarget, type AppControls, type PullRequestContext } from "./lib/appControls";
import { unreachableDeckTerminalState } from "./lib/terminalInput";
import { useRestartNotice, type RestartOf } from "./hooks/useRestartNotice";
import { autoRestoreNotice } from "./lib/agentIdentity";
import { INTERRUPTED_UNREAD, interruptedFooter, listedCount, mayHaveInterrupted } from "./lib/interruptedWork";
import { bindViewIncarnation, viewAgent, viewAgentReplaced, viewBound } from "./lib/viewIdentity";
import { applyAppearance } from "./lib/appearance";
import { CleanupWarning } from "./components/CleanupWarning";
import { StarPromptGate } from "./components/StarPromptDialog";
import { AntigravityNoticeGate } from "./components/AntigravityNoticeDialog";
import { WhatsNewGate } from "./components/WhatsNewDialog";
import { StartupNoticeGate } from "./components/StartupNoticeDialog";
import { NewAgentDialog, type NewAgentRuntime, type NewAgentVariant } from "./components/NewAgentDialog";
import { TrustRequestGate } from "./components/TrustRequestGate";
import { type TrustRequestNotice } from "./lib/trustRequests";
import { useStarPrompt } from "./lib/starPrompt";
import { AgentPermissionGate } from "./components/AgentPermissionDialog";
import { useAntigravityNotice } from "./lib/antigravityNotice";
import { useStartupNotice } from "./lib/startupNotice";
import { useWhatsNew, WHATS_NEW_AGENT_NAME, WHATS_NEW_ASK_TITLE, WhatsNewContext, type WhatsNewAsk, type WhatsNewRelease } from "./lib/whatsNew";
import type { AgentSession, CleanupWarningEntry, DeckRuntimeState, DeckSnapshot, DeckView, PanelTab } from "./types";

/** Issue #2454: how many times one open of an agent is reported before giving up. */
export const AGENT_OPENED_ATTEMPTS = 3;
/** Issue #2454: the wait before a failed report of an open is sent again. */
export const AGENT_OPENED_RETRY_MS = 2000;

/** PRD #1401 — what opening a pull request answers when its agent is no longer listed. */
const PULL_REQUEST_AGENT_GONE = "That agent is no longer on its daemon.";
/** Issue #2418 — what opening a card's checked reference answers when its daemon no longer lists that card. */
const CARD_REFERENCE_GONE = "That card is no longer on its daemon, so its page was not opened.";
/** Issue #2418 — …when the card's daemon is not answering. */
const CARD_REFERENCE_DECK_SILENT = "That card's daemon is not answering, so its page was not opened.";
/** Issue #2418 — …when the card no longer carries that reference as the deck checked it. */
const cardReferenceChanged = (name: string, what: string) => `${name}'s card no longer shows that ${what} as the deck checked it, so it was not opened.`;
/** Issue #2616 — what opening a Fleet view's checked reference answers when its daemon is not answering, its dispatcher is gone, or its check changed. */
const FLEET_REFERENCE_DECK_SILENT = "That dispatcher's daemon is not answering, so the page was not opened.";
const FLEET_REFERENCE_GONE = "That dispatcher is no longer on the Fleet view, so the page was not opened.";
const FLEET_REFERENCE_CHANGED = "The deck's check of that no longer names this page, so it was not opened.";

/**
 * Issue #2616 (PR #2622 review) — whether `url` is a page the deck's check of
 * an issue reference may open: the issue's own page, or the pull request page
 * GitHub answers an issue number with when that number is a pull request.
 * The latter only when its repository (GitHub names, so in any case) and its
 * number are the checked reference's own; any other pull request is refused.
 */
function issueReferencePage(url: string, repo: unknown, number: unknown): boolean {
  if (isIssueUrl(url)) return true;
  if (!isPullRequestUrl(url) || typeof repo !== "string" || repo === "" || typeof number !== "number") return false;
  const [owner, name, , page, ...rest] = new URL(url).pathname.split("/").slice(1);
  return rest.length === 0 && `${owner}/${name}`.toLowerCase() === repo.toLowerCase() && page === String(number);
}
/** PRD #1401 — "open it in the browser" with no pull request open. */
const PULL_REQUEST_NONE_OPEN = "No pull request is open.";
/**
 * PRD #1401 — a pull request in the in-app browser: the view it opened over,
 * and which frame it is in. Issue #2418 — `card` when a card's checked
 * reference opened it: the card it came from, which it lasts as long as its
 * daemon lists, whether or not that card's agent is still running.
 */
type OpenPrBrowser = PullRequestBrowserSession & { over: DeckView; opened: number; card?: { instanceId: string; key: string } };

/**
 * An accepted open, from the pull request badge or a card's reference, given
 * the page on screen (`open`) and any switch still waiting (`pending`). With
 * no page open it opens one, numbered from `opened`. With the page on
 * another address, or a switch waiting, it is a switch, which the page makes
 * and only then the toolbar shows (`switchPrBrowser`). With the page already
 * on that address and nothing waiting, the page is not reloaded, but the
 * session takes the new request's subject (its name, deck, agent, and whether
 * a card owns it), so the browser closes with what asked for it last rather
 * than with whatever first opened the address (issue #2418 review).
 */
function admitPrBrowser(open: OpenPrBrowser | undefined, pending: OpenPrBrowser | undefined, wanted: Omit<OpenPrBrowser, "opened">, opened: { current: number }): { show: OpenPrBrowser; switchTo?: undefined } | { show?: undefined; switchTo: OpenPrBrowser } {
  if (!open) {
    opened.current += 1;
    return { show: { ...wanted, opened: opened.current } };
  }
  if (pending || open.url !== wanted.url) return { switchTo: { ...wanted, opened: open.opened } };
  return { show: { ...wanted, opened: open.opened } };
}

/**
 * Issue #2418 — the card a checked reference names, as its deck's daemon lists
 * it now: by deck, the daemon process that listed it, and its key. Only from a
 * daemon that builds the card tree, whose checked references are its own.
 */
function listedCard(cards: DeckRuntimeState["agentCards"], target: Pick<CardReferenceTarget, "deckId" | "instanceId" | "cardKey">) {
  const snapshot = cards?.[target.deckId];
  if (!snapshot?.tree) return undefined;
  return snapshot.entries.find((entry) => entry.instance_id === target.instanceId && entry.key === target.cardKey);
}

export default function App() {
  return <DeckShell runtime={useDeckRuntime()} />;
}

/**
 * Owns which top-level surface is mounted: the overview, or an agent's pane over
 * it. `DeckView` is a discriminated union so further views arrive as added
 * variants.
 *
 * The overview is the default (issue #1196): it is the landing screen PRD
 * #745 built, and the rail lists it first. Nothing persists the last view, so
 * every launch opens there; a caller that wants an agent's pane passes
 * `initialView`, as the tests do. The `"agent"` variant keeps the overview
 * mounted underneath and renders the pane over it.
 */
/** One daemon process's automatic restore notice, as the restart notice shows it. */
interface AutoNotice {
  deckId: string;
  process: string;
  text: string;
  /** Audit B6: the earlier daemon processes whose stopped agents this notice accounts for, as its daemon said (`decided_runs`); `undefined` when it did not say. */
  covers?: readonly string[];
}

/**
 * Issue #2862 — a daemon process whose listing answers its restart notice with
 * nothing to show: the person closed it (`dismissed`), in this app or another
 * client, or every agent it named was since dealt with by hand.
 */
interface EndedAutoNotice extends Omit<AutoNotice, "text"> {
  dismissed: boolean;
}

/**
 * PR #2646 review (Greptile P2) — `kept` with `live` laid over it, one notice
 * per daemon process: a process still listed shows its live words, in the
 * place it was first shown; a process no longer listed keeps its last words;
 * a new one is added after the rest.
 */
function mergeAutoNotices(kept: readonly AutoNotice[], live: readonly AutoNotice[]): AutoNotice[] {
  const byProcess = new Map(live.map((notice) => [notice.process, notice]));
  // What a notice covers is decided once: a listing that does not say keeps what an earlier one said.
  const merged = kept.map((notice) => {
    const now = byProcess.get(notice.process);
    return now === undefined ? notice : { ...now, covers: now.covers ?? notice.covers };
  });
  const known = new Set(kept.map((notice) => notice.process));
  return [...merged, ...live.filter((notice) => !known.has(notice.process))];
}

/** PR #2646 review G2, audit B6 — whether `notice` speaks for stopped agent `stopped`: its daemon says it accounts for the process the agent ran under. */
const supersededBy = (notice: Pick<AutoNotice, "deckId" | "process" | "covers">) => (stopped: RestartOf) =>
  stopped.deckId === notice.deckId && stopped.from !== undefined && stopped.from !== notice.process && (notice.covers?.includes(stopped.from) ?? false);

/** What the What's new form says when the runtime cannot be asked for the folder at all. */
const WHATS_NEW_NO_FOLDER_HERE = "Ask your agent has no folder to start its agent in here, so it cannot start one.";

/**
 * PRD #2905 — the New agent form What's new's Ask your agent opens: only
 * Command is shown, prefilled with the crate's choice for this machine's deck
 * (`askCommand`), under the crate's intro. The rest is fixed and hidden: this
 * machine's deck, the folder `ask` names (or, when there is none, the crate's
 * words for that, and the form starts nothing), the Name
 * `whats-new` and a plain agent, never a dispatcher, orchestration or
 * schedule. The start carries `releases`, which the crate checks against the
 * build's own entries and turns into the agent's seed.
 */
function whatsNewAskVariant(releases: readonly WhatsNewRelease[], ask: WhatsNewAsk): NewAgentVariant {
  return {
    id: "whats-new",
    title: WHATS_NEW_ASK_TITLE,
    ...(ask.intro ? { intro: ask.intro } : {}),
    hidden: new Set(["deck", "directory", "name", "mode"]),
    deck: "local",
    noDeck: "Ask your agent starts its agent on the daemon on this machine, which cannot take a new agent now.",
    directory: ask.directory,
    ...(ask.problem === null ? {} : { noDirectory: ask.problem }),
    name: WHATS_NEW_AGENT_NAME,
    agentCommand: true,
    start: { whatsNew: releases },
    closeLabel: "Close Ask your agent",
  };
}

/** Whether the listing of `notice`'s daemon process ended it. */
const ended = (notice: AutoNotice, over: readonly EndedAutoNotice[]) => over.some((one) => one.process === notice.process);

export function DeckShell({ runtime, initialView = { kind: "overview" } }: { runtime: DeckRuntimeState; initialView?: DeckView }) {
  /* PRD #1666 part 2 (G-fix6): the latest fleet, for binding a view to the
     incarnation of the record it opens at the moment it is asked for. */
  const fleetNow = useRef(runtime.fleet);
  fleetNow.current = runtime.fleet;
  const [view, setRequestedView] = useState<DeckView>(() => bindViewIncarnation(initialView, runtime.fleet));
  /* Every navigation goes through here, so no agent view is ever held without
     the incarnation of the record it was opened on (`bindViewIncarnation`). */
  const setView = useCallback((next: DeckView | ((current: DeckView) => DeckView)) => {
    setRequestedView((current) => bindViewIncarnation(typeof next === "function" ? next(current) : next, fleetNow.current));
  }, []);
  /**
   * Issue #1635 — a newer release of this app (or of the CLI beside it): asked
   * at start and every `UPDATE_RECHECK_INTERVAL`, shown in the rail on every
   * screen and as a dismissible banner on the dashboard, both opening one
   * dialog. Here because the notice is the app's, not one screen's.
   *
   * The fixture's stand-in (`?selfupgrade=1`) is reachable only outside a Tauri
   * build: the Tauri CLI sets `TAURI_ENV_PLATFORM` for the builds it runs, so
   * there the condition is a constant and the call is folded away.
   */
  const selfUpgradeApi = useMemo(
    () => tauriSelfUpgradeApi() ?? (!import.meta.env.TAURI_ENV_PLATFORM && runtime.mode === "fixture" ? fixtureSelfUpgradeApi() : undefined),
    [runtime.mode],
  );
  const { check: selfUpgrade, recheck: recheckSelfUpgrade } = useSelfUpgradeCheck(selfUpgradeApi);
  const [selfUpgradeDaemon, setSelfUpgradeDaemon] = useState<{ daemon?: UpgradeTarget }>();
  const selfUpgradeOpen = selfUpgradeDaemon !== undefined;
  const [dismissedSelfUpgrade, setDismissedSelfUpgrade] = useState<string>();
  /*
    Issue #2062 — the notice runs the Local daemon section's flow: the app,
    then this machine's CLI when it is behind, then the local daemon's restart
    when it runs an older release than this app. The daemon is read when the
    dialog opens, as the Local daemon section reads it when Upgrade is pressed.
  */
  const fleet = runtime.fleet;
  const upgradeDaemon = runtime.upgradeDaemon;
  const openSelfUpgrade = useCallback(() => {
    const local = upgradeDaemon ? localUpgradeAtStart(fleet)?.connection : undefined;
    setSelfUpgradeDaemon({ daemon: local && { deckId: local.deckId, deckName: deckName(local), kind: upgradeKindOf(local), offer: local.upgradeOffer } });
  }, [fleet, upgradeDaemon]);
  /**
   * The settings document and the zoom keys live HERE because both are the app's and not one screen's — and `DeckShell` is the
   * only component mounted for every view.
   *
   * A second view added later gets zoom for free. One that renders its own
   * settings state instead of taking this one would re-create the bug.
   */
  const settings = useDesktopSettings(runtime);
  useAppliedAppearance(settings);
  /* Issue #2075 — one OS notification per question left unanswered for the
     `[questions] notify` minutes, for every deck in the fleet, on every
     screen: which is why it is mounted here beside the settings it reads. */
  useQuestionNotifications(runtime.fleet, settings.settings, settings.loaded);
  /* PRD #1401 reads the level: a zoom change moves the pull request browser's
     frame, which it then reports again. */
  const zoom = useZoom(runtime, settings);
  const agentView = view.kind === "agent" ? view : undefined;
  /**
   * PR #2491 decision 2026-11-25 — the dashboard's cards, which the overview
   * publishes for the agent pane drawn beside it: the pane's Card tab reads
   * them from here.
   */
  const [paneCards] = useState<PaneCardsChannel>(createPaneCardsChannel);
  const [agentStopConfirm, setAgentStopConfirm] = useState<ConfirmState & { ownerView: NonNullable<typeof agentView> }>();
  useEffect(() => {
    setAgentStopConfirm((current) => current?.ownerView === agentView ? current : undefined);
  }, [agentView]);
  /** PRD #2119 — Generate config's outcome for one agent, shown in that agent's pane while it is open — and only for the process (incarnation) it was asked of. */
  const [paneConfigNotice, setPaneConfigNotice] = useState<{ deckId: string; agentId: string; incarnation?: string; message: string }>();
  useEffect(() => {
    setPaneConfigNotice((current) => current && agentView && current.deckId === agentView.deckId && current.agentId === agentView.agentId ? current : undefined);
  }, [agentView]);
  // A stopped agent can disappear from the listing before its action replies.
  // In either order, an agent close returns to the Dashboard.
  const stoppingAttempt = useRef<{ view: NonNullable<typeof agentView> } | undefined>(undefined);
  useEffect(() => {
    if (!agentStopConfirm) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !overlayAbove(document.querySelector(".confirm-dialog"))) { event.stopImmediatePropagation(); setAgentStopConfirm(undefined); }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [agentStopConfirm]);
  /**
   * Back, and the whole of it. The destination is read off the view rather
   * than popped from a stack, so an agent view that was never navigated TO —
   * the app's `initialView`, a future deep link — closes to a real screen
   * instead of to nothing.
   */
  const closeAgent = useCallback(() => setView((current) => (current.kind === "agent" ? { kind: current.from } : current)), []);
  /**
   * `Escape`, bound at `window` because the pane has no single focusable owner
   * — focus is usually inside xterm's helper textarea, which swallows keys
   * before React sees them.
   */
  /* PRD #1401 — not while the pull request browser is open over the pane: the
     browser takes `Escape` first, and while one of the app's dialogs covers the
     browser the key is that dialog's, never the pane's under both. */
  const prBrowserOpen = useRef(false);
  useEffect(() => {
    if (!agentView) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (prBrowserOpen.current || overlayAbove(document.querySelector(".agent-pane-overlay"))) return;
      if (event.key === "Escape") {
        closeAgent();
        return;
      }
      /* PR #2491 decision 2026-11-25 — `[`, `]` and `n` move the overview's
         pane to the previous, next or next needing-you agent, as its header's
         buttons do, but only while the keyboard is not in the terminal or a
         field: there they are the user's typing, and reach the agent. */
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const step = event.key === "[" ? "previous" : event.key === "]" ? "next" : event.key === "n" ? "needs-you" : undefined;
      if (!step) return;
      const focused = document.activeElement;
      if (focused instanceof Element && focused.closest(".agent-terminal-stack, .xterm, input, textarea, select, [contenteditable='true']")) return;
      const cards = paneCards.get();
      if (!cards?.shownFor(agentView.deckId)) return;
      event.preventDefault();
      reportRefusal(cards.controls.stepAgentCard(step), cards.controls.reportRefused);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [agentView, closeAgent, paneCards]);
  /**
   * Issue #1197 — the one rail, and the overlays it shows as open. Held here
   * because this is the only component mounted for every view.
   */
  const screen: RailScreen = "overview";
  const { open: overlaysOpen, setOverlay } = useShellOverlays();
  const railContext = useMemo<RailContext>(() => ({
    navigate: setView,
    openOverlay: (overlay) => setOverlay(overlay, true),
  }), [setOverlay]);
  /**
   * Issue #2663 — Add a deck opens over whichever screen is up, as Settings
   * does, so finishing or cancelling it returns to that screen. The
   * Dashboard's Add a deck button and the Daemon selector's entry both open it.
   */
  /* PRD #2662 M9d: what the control that opened it asked for (Change install
     settings' Ask an agent opens it on the cluster choice). */
  const [addDeckOpening, setAddDeckOpening] = useState<AddDeckOpening | undefined>(undefined);
  const openAddDaemon = useCallback((opening?: AddDeckOpening) => {
    setAddDeckOpening(opening);
    setOverlay("addDaemon", true);
  }, [setOverlay]);
  /** PRD #2662 M9e — the change to a deck in a cluster being asked about or running. */
  const [clusterManage, setClusterManage] = useState<ClusterManageOpening | undefined>(undefined);
  const closeAddDaemon = useCallback(() => setOverlay("addDaemon", false), [setOverlay]);
  /* Reported 2026-12-07 — once the agent Add a deck started is running, its
     pane opens over the screen the dialog was on, with the keyboard in its
     terminal, as New agent leaves the agent it started (issue #2685). */
  const openAddDeckAgent = useCallback((target: AddDeckStarted) => {
    setOverlay("addDaemon", false);
    openAgentView(railContext, { ...target, from: "overview" });
  }, [railContext, setOverlay]);
  /**
   * `Escape` closes Settings over the overview — but only while Settings is
   * the topmost layer. An agent's pane, the pull request browser or a dialog
   * opened over Settings takes that Escape itself, and one press closes one
   * layer (issue #2894).
   *
   * Whether something is above Settings is read in the capture phase, before
   * any handler has seen the key: in the browser, a dialog that closes on
   * `Escape` in its own handler is already off the overlay stack by the time
   * a `window` listener runs in the bubble phase, so asking then finds
   * nothing above Settings. Settings still closes in the bubble phase, so a
   * control inside it that stops its own `Escape` keeps it.
   */
  const overviewSettingsOpen = Boolean(overlaysOpen.settings);
  useEffect(() => {
    if (!overviewSettingsOpen) return;
    const covered = new WeakSet<Event>();
    const onKeyDownFirst = (event: KeyboardEvent) => {
      if (event.key === "Escape" && overlayAbove(document.querySelector(".settings-sheet"))) covered.add(event);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !covered.has(event)) setOverlay("settings", false);
    };
    window.addEventListener("keydown", onKeyDownFirst, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDownFirst, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [overviewSettingsOpen, setOverlay]);
  /** The fleet entry the open pane's agent lives on, if the app is observing it. */
  const paneDeck = agentView ? runtime.fleet.find((entry) => entry.connection.deckId === agentView.deckId) : undefined;
  /**
   * PRD #1105 — whether the open pane's agent can have a terminal at all, which
   * is the one condition two different things read.
   *
   * It decides whether an attach may be declared for that agent, and it decides
   * whether the pane shows a terminal or says why it has none. Those must agree
   * — a pane showing a terminal nothing attached to is the black rectangle this
   * feature exists to replace, and a pane explaining itself while an attach is
   * live would be explaining a state it is not in. One expression is how they
   * are kept in agreement; two comparisons of the same values is how they would
   * drift.
   *
   * # It used to ask whether the deck was SELECTED, and that is what changed
   *
   * The desktop app's reason to exist over the TUI is that it is a control
   * plane for every deck at once (PRD #802, #742) — so an agent the overview
   * lists and cannot open as a working pane is the feature failing on its own
   * terms. The condition was `agentView.deckId === selectedDeckId` because
   * `terminal::attach` resolved its daemon through the process-global
   * `trusted_daemon()`: declaring an attach while another deck was in force
   * attached *that* deck's agent of the same per-daemon monotonic id, on
   * another machine, under the right name.
   *
   * The attach now names its deck and the crate resolves that deck's own link
   * through `DaemonLinks`, so being selected has stopped being a precondition
   * for having a terminal. What remains a precondition is being REACHABLE: a
   * deck that is disconnected, still waiting to report, or configured with no
   * address has no link to attach over, and a pane there must say so rather
   * than mount a viewport that will receive nothing.
   *
   * An agent on a deck this app is not observing at all falls here too, through
   * `paneDeck` being `undefined` — a pane cannot promise an attach against a
   * deck it cannot name.
   */
  const paneDeckAttachable = paneDeck?.connection.status === "connected";
  /**
   * The agent the open pane is FOR, resolved by the composite identity against
   * the fleet entry named by the view — never by bare id against the selected
   * deck's snapshot, which is where a bare-id lookup would find a *different*
   * agent wearing the same per-daemon monotonic id (PRD #1105 M6).
   *
   * Resolved HERE rather than inside {@link OverviewAgentPane}, and for the same
   * reason `paneDeckAttachable` is one expression: three things read it — the
   * shown declaration below, the retirement close further down, and the pane
   * itself, which takes it as a prop. Two copies of this `find` is how those
   * would drift, and the drift the PR review found was exactly that shape: the
   * pane resolved the agent and rendered nothing when it failed, while the
   * declaration never asked and went on naming it.
   */
  const paneAgent = agentView && paneDeck ? viewAgent(paneDeck.agents, agentView) : undefined;
  /**
   * PRD #1666 part 2 (G-fix6) — the open view's deck now lists its agent id
   * under ANOTHER incarnation: the deck restarted and reused the id for an
   * unrelated agent. The view's agent is gone. `paneAgent` above does not
   * resolve to the newcomer, so nothing below renders it, declares its
   * terminal or routes input to it, and the pane is not drawn at all, not even
   * from a held record, for the commit before `paneAgentRetired` closes it
   * (G-fix7c: the user's decision is that a pane of an agent a restart stopped
   * closes, and the restart notice says which agents went). Only a fresh
   * selection of the newcomer's own row opens it.
   */
  const paneAgentReplaced = agentView !== undefined && paneDeck !== undefined && paneDeck.connection.status === "connected" && viewAgentReplaced(paneDeck.agents, agentView);
  /* A view nothing bound yet — its agent was not listed when it was asked
     for — is bound by the first record that lists it. */
  useEffect(() => {
    if (agentView && !viewBound(agentView) && paneAgent) setView(() => ({ ...agentView, incarnation: paneAgent.incarnation }));
  }, [agentView, paneAgent, setView]);
  /**
   * Issue #2454 — opening an agent (its full-window pane from the dashboard)
   * tells its daemon, once per open, which clears the
   * "Needs you" the agent's card report raised. Sent when the view's agent
   * resolves to a listed record, bound to the process that listed it; leaving
   * the view forgets it, so opening the same agent again tells the daemon again.
   * A send that fails is tried again while the same view stays open, at most
   * {@link AGENT_OPENED_ATTEMPTS} times in all (Qodo on PR #2460).
   *
   * Each open is its own object, and a retry checks that object by identity,
   * not the agent's key: reopening the same agent makes a new open, so a retry
   * still pending from the open the user left sends nothing, and leaving an
   * open cancels its pending retry (PR #2430 review: a stale retry otherwise
   * cleared a Needs you raised after the reopen).
   */
  const agentOpened = runtime.agentOpened;
  const openedSent = useRef<{ key: string; retry?: number } | undefined>(undefined);
  const forgetOpen = useCallback(() => {
    if (openedSent.current?.retry !== undefined) window.clearTimeout(openedSent.current.retry);
    openedSent.current = undefined;
  }, []);
  useEffect(() => forgetOpen, [forgetOpen]);
  useEffect(() => {
    if (!agentView || !paneAgent) {
      if (!agentView) forgetOpen();
      return;
    }
    const key = `${agentView.deckId}\u0000${paneAgent.id}\u0000${paneAgent.incarnation ?? ""}`;
    const paneId = paneAgent.paneId;
    if (openedSent.current?.key === key || !agentOpened || !paneId) return;
    forgetOpen();
    const open: { key: string; retry?: number } = { key };
    openedSent.current = open;
    const { deckId } = agentView;
    const { id, incarnation } = paneAgent;
    const send = (attempt: number) => {
      agentOpened(deckId, id, paneId, incarnation).catch(() => {
        if (attempt >= AGENT_OPENED_ATTEMPTS || openedSent.current !== open) return;
        open.retry = window.setTimeout(() => {
          open.retry = undefined;
          if (openedSent.current === open) send(attempt + 1);
        }, AGENT_OPENED_RETRY_MS);
      });
    };
    send(1);
  }, [agentOpened, agentView, paneAgent, forgetOpen]);
  /**
   * Issue #1143 — the last record this pane's deck gave, so the pane can still
   * be a pane while that deck is not answering.
   *
   * **This is what makes PRD #1105's no-terminal state REACHABLE.** The PRD
   * decided that such a deck *"replaces its terminal with a sentence rather than
   * closing the pane"*, and only the second half was true in production:
   * `paneAgentRetired` below kept the view, but everything the pane draws is a
   * property of the agent RECORD, and a deck with no live link reports no
   * agents at all — so `paneAgent` was `undefined`, the render condition failed,
   * and the state built for exactly this case never rendered.
   *
   * It is read ONLY where the live lookup found nothing, so a deck that is
   * answering is never served an older record than the one it just sent. Which
   * is also why the two conditions under it are left reading `paneAgent`
   * directly rather than this: `paneAgentRetired` must close on a CONNECTED
   * deck that has stopped listing the agent, and a held record would make that
   * absence invisible; the shown declaration must name an agent that exists
   * now, and a held record is by definition one nothing can be attached to.
   *
   * **The un-observed deck stays as it was, deliberately.** `paneDeck` being
   * `undefined` — a deck that has left the observed set entirely — still
   * renders no pane, because the state needs the deck's own account of why it
   * is not answering and a deck the app is no longer watching gives none.
   * Synthesising one would be this app inventing a failure it did not observe,
   * which is the distinction `pruneFleet` already *"refuses to cross on its
   * own"* (`lib/bridge.ts`). That case keeps today's behaviour: the view
   * survives and the pane returns if the deck does.
   */
  const heldPaneAgent = useHeldAgentRecord(agentView, paneAgent);
  /**
   * PRD #1666 part 2 (G-fix7c) — the one notice naming the agents a deck
   * restart stopped, on whichever screen is up. Their rows are gone with the
   * restarted deck's listing, and an open pane of one closes
   * (`paneAgentRetired`); this says why. It asks no deck to stop or close
   * anything (G-fix7d); a closed pane's terminal is withdrawn from the shown
   * set, which detaches that terminal's own connection only.
   */
  const restart = useRestartNotice(runtime.fleet);
  /*
    PRD #1790 stage 2 — the restart notice's hint line, as the TUI's restart
    notice adds one: while it is up and a daemon lists interrupted work, the
    footer's words and a Show that opens the dashboard and, when one daemon
    lists it, that daemon's "Interrupted work" dialog. Without such items the
    notice is unchanged.
  */
  const interruptedWork = runtime.interruptedWork;
  /*
    PRD #1790 (§3.3) — when a deck's daemon brought agents back on its own
    after its restart, the restart notice says what came back, started over or
    stayed behind, from the daemon's own outcomes (the TUI's notice, word for
    word), rather than calling those agents stopped. Raised once per daemon
    process, even with no stopped card to report, and dismissed with the rest.
  */
  const liveAutoNotices: AutoNotice[] = [];
  const endedAutoNotices: EndedAutoNotice[] = [];
  for (const [deckId, deck] of Object.entries(interruptedWork?.decks ?? {})) {
    const auto = deck.list?.auto_restore;
    if (auto === undefined || auto.process !== deck.instance) continue;
    const of = { deckId, process: deck.instance, covers: auto.decided_runs };
    const text = auto.dismissed ? undefined : autoRestoreNotice(auto);
    if (text === undefined) endedAutoNotices.push({ ...of, dismissed: auto.dismissed === true });
    else liveAutoNotices.push({ ...of, text });
  }
  /*
    PR #2646 review (Greptile P2) — each daemon process's notice stays until
    the person dismisses it: the last words its listing gave are kept when
    that listing goes away (the deck disconnects or is removed, its list
    empties or cannot be read, or interrupted work is not supported), and
    when a replacement daemon raises its own. While the listing is there,
    the notice follows it, so a running restore's progress updates, and goes
    when the listing has nothing left to show (issue #2862). The TUI keeps
    one notice per daemon process the same way.
  */
  const liveAutoKey = JSON.stringify([liveAutoNotices, endedAutoNotices]);
  const [keptAuto, setKeptAuto] = useState<readonly AutoNotice[]>([]);
  const autoNotices = mergeAutoNotices(keptAuto, liveAutoNotices).filter((notice) => !ended(notice, endedAutoNotices));
  const keptAutoNow = useRef(keptAuto);
  keptAutoNow.current = keptAuto;
  const dismissStopped = restart.dismiss;
  useEffect(() => {
    const [live, over]: [AutoNotice[], EndedAutoNotice[]] = JSON.parse(liveAutoKey);
    /* A notice that ends takes the stopped agents it stood in for with it, as dismissing it does. */
    for (const one of over) {
      const shown = keptAutoNow.current.find((notice) => notice.process === one.process);
      if (one.dismissed || shown) dismissStopped(supersededBy({ ...one, covers: one.covers ?? shown?.covers }));
    }
    if (live.length > 0 || over.length > 0) setKeptAuto((kept) => mergeAutoNotices(kept, live).filter((notice) => !ended(notice, over)));
  }, [dismissStopped, liveAutoKey]);
  const [dismissedAuto, setDismissedAuto] = useState<ReadonlySet<string>>(new Set());
  const shownAuto = autoNotices.filter((notice) => !dismissedAuto.has(notice.process));
  /*
    Issue #2862 — the daemon process keeps the dismissal, so the notice stays
    closed when the app starts again and goes from the TUI too. Sent for each
    process whose listing still shows a notice closed here, so one closed
    while its deck was away is told once the deck is back.
  */
  const tellDismissed = interruptedWork?.dismissRestartNotice;
  useEffect(() => {
    const [live]: [AutoNotice[]] = JSON.parse(liveAutoKey);
    for (const { deckId, process } of live) if (dismissedAuto.has(process)) tellDismissed?.({ deckId, instance: process });
  }, [dismissedAuto, liveAutoKey, tellDismissed]);
  /*
    PR #2646 review G2, audit B6 — a daemon process that says what it brought
    back has its own notice, in place of naming stopped the agents it says it
    accounts for: those that ran under a process its daemon lists in
    `decided_runs`. Every other stopped agent keeps its name beside it
    (another deck's, one a later restart stopped, one stopped by a restart
    this app never saw, or any when the daemon does not say what it covers),
    and each is dismissed on its own. Dismissing an automatic notice also
    drops the stopped agents it accounted for, and only those.
  */
  const superseded = (stopped: RestartOf) => shownAuto.some((notice) => supersededBy(notice)(stopped));
  const stoppedText = restart.notice(superseded);
  const restartNotices: RestartNoticeEntry[] = [
    ...shownAuto.map((notice) => ({
      key: `auto:${notice.process}`,
      text: notice.text,
      dismiss: () => {
        restart.dismiss(supersededBy(notice));
        setDismissedAuto((held) => new Set([...held, notice.process]));
      },
    })),
    ...(stoppedText === undefined ? [] : [{ key: "stopped", text: stoppedText, dismiss: () => restart.dismiss((stopped) => !superseded(stopped)) }]),
  ];
  /* PR #2431 review — every daemon the dashboard draws a banner for, an empty list it could not read whole included. */
  const interruptedListing = interruptedWork ? Object.entries(interruptedWork.decks).filter(([, deck]) => mayHaveInterrupted(deck.list)) : [];
  const interruptedTotal = interruptedListing.reduce((sum, [, deck]) => sum + listedCount(deck.list), 0);
  const restartInterrupted: RestartInterrupted | undefined = restartNotices.length > 0 && interruptedWork && interruptedListing.length > 0
    ? {
      text: interruptedTotal > 0 ? interruptedFooter(interruptedTotal) : INTERRUPTED_UNREAD,
      context: {
        showInterruptedWork: (deckId?: string) => {
          railContext.navigate({ kind: "overview" });
          const target = deckId ?? (interruptedListing.length === 1 ? interruptedListing[0][0] : undefined);
          if (target !== undefined) interruptedWork.openDialog(target);
          return undefined;
        },
      },
    }
    : undefined;
  /**
   * PRD #2174 — the star reminder, shown at startup about once every ten
   * launches of either client. The shell's, not a screen's, because it comes
   * up over whichever screen the app opens on. Star's sentence (thanks, or
   * where to go to star) is shown in the toast of the screen that is up.
   */
  const [starNotice, setStarNotice] = useState<string>();
  /**
   * PRD #2905 — What's new: the list of what changed since the version last
   * seen, at startup after an upgrade, and from Settings → What's new. Its
   * launch is asked before the star reminder's, which waits for it (a star
   * launch counted first makes a first install read as an upgrade). The
   * launch's problem, why a dismissal failed, and an agent Ask your agent
   * started that the daemon has not listed go in a toast slot of their own.
   */
  const [whatsNewToast, setWhatsNewToast] = useState<string>();
  const whatsNew = useWhatsNew(runtime, setWhatsNewToast);
  const dismissWhatsNewToast = useCallback(() => setWhatsNewToast(undefined), []);
  /**
   * PRD #2905 — Ask your agent: the list closes (dismissed, as Dismiss does)
   * and the New agent form opens over the app showing only Command, to start
   * an agent seeded with the whole list ({@link whatsNewAskVariant}). The
   * form's own start opens the agent, as a New agent start does. Offered only
   * where the New agent flow is (a runtime with its two queries).
   */
  const [whatsNewForm, setWhatsNewForm] = useState<NewAgentVariant>();
  /* From the click until the form is set: the list is gone and the form is not
     up yet, so the startup prompts waiting behind them keep waiting. */
  const [whatsNewAsking, setWhatsNewAsking] = useState(false);
  const whatsNewFormRuntime = useMemo<NewAgentRuntime | undefined>(() => (
    runtime.listDirectories && runtime.newAgentOptions
      ? { fleet: runtime.fleet, runAction: runtime.runAction, clearError: runtime.clearError, listDirectories: runtime.listDirectories, newAgentOptions: runtime.newAgentOptions }
      : undefined
  ), [runtime.clearError, runtime.fleet, runtime.listDirectories, runtime.newAgentOptions, runtime.runAction]);
  const askWhatsNewList = whatsNew.ask;
  const readWhatsNewAsk = runtime.whatsNewAsk;
  /* The form's words and folder are asked for once per Ask; a later Ask's answer wins. */
  const whatsNewAskSeq = useRef(0);
  const askAboutWhatsNew = useCallback(() => {
    const asked = askWhatsNewList();
    if (!asked) return;
    const seq = ++whatsNewAskSeq.current;
    const releases = asked.releases.filter((release) => release.entries.length > 0);
    const open = (ask: WhatsNewAsk) => {
      if (seq !== whatsNewAskSeq.current) return;
      setWhatsNewForm(whatsNewAskVariant(releases, ask));
      setWhatsNewAsking(false);
    };
    if (!readWhatsNewAsk) {
      open({ intro: "", directory: null, problem: WHATS_NEW_NO_FOLDER_HERE });
      return;
    }
    setWhatsNewAsking(true);
    void readWhatsNewAsk().then(open, (cause: unknown) => open({ intro: "", directory: null, problem: cause instanceof Error ? cause.message : String(cause) }));
  }, [askWhatsNewList, readWhatsNewAsk]);
  const closeWhatsNewForm = useCallback(() => setWhatsNewForm(undefined), []);
  const star = useStarPrompt(runtime, setStarNotice, !whatsNew.launched);
  /**
   * PRD #2974 — the startup notice, before every other startup prompt: they
   * wait until the crate has said whether one is due. What went wrong with it
   * goes in a toast slot of its own.
   */
  const [startupNoticeToast, setStartupNoticeToast] = useState<string>();
  const startupNotice = useStartupNotice(runtime, setStartupNoticeToast);
  const dismissStartupNoticeToast = useCallback(() => setStartupNoticeToast(undefined), []);
  const dismissStarNotice = useCallback(() => setStarNotice(undefined), []);
  /**
   * PRD #211 — the Antigravity experimental notice, shown after a New agent
   * start of Antigravity, on the first and then every hundredth such start
   * of either client. Open issues' sentence, or why the notice's state file
   * could not be read or saved (said once), goes in a toast slot of its own,
   * whose close button names the notice rather than the star reminder.
   */
  const [antigravityToast, setAntigravityToast] = useState<string>();
  const antigravityNotice = useAntigravityNotice(runtime, setAntigravityToast);
  const dismissAntigravityToast = useCallback(() => setAntigravityToast(undefined), []);
  /**
   * Issue #2330 — what the review a deck asked for left behind: approved (and
   * who will start it), declined, or answered elsewhere. The shell's, because
   * that review comes up over whichever screen is up.
   */
  const [trustNotice, setTrustNotice] = useState<TrustRequestNotice>();
  const dismissTrustNotice = useCallback(() => setTrustNotice(undefined), []);
  const [newAgentOpen, setNewAgentOpen] = useState(false);
  /** The record the pane RENDERS: the deck's current answer, else its last one. */
  const paneAgentShown = paneAgent ?? heldPaneAgent?.agent;
  /**
   * PRD #1105 M4 — the shown set for the OVERVIEW tree, declared here because
   * this is the only component that can see the overview and the pane over it
   * in one commit; see {@link useShownTerminals}.
   *
   * The declaration names the pane's OWN deck, never the selected one, so a
   * selection move neither retargets it nor tears it down: the joined key is
   * unchanged, so no call is made at all.
   *
   * **It names an agent that still RESOLVES, which is the PR review's P1.** The
   * declaration used to gate on the deck alone, so an agent the daemon ended
   * under an open pane stayed declared — and the standing declaration is not
   * inert. `useShownTerminals` keys its effect on the joined `(deckId,
   * agentId)` string, which an agent leaving the fleet does not change, so
   * nothing re-fired to withdraw it; meanwhile the bridge re-runs
   * `attachAgents` over the whole shown set on **every** `desktop://snapshot`
   * (`bridge.ts`'s `subscribe`), and the daemon's `end` event for that agent has
   * already removed it from `attached` — so it cleared `attachAgents`' filter
   * afresh on each snapshot, took the process-wide attach gate and opened a
   * socket for an agent that no longer exists, serialising against the attaches
   * of panes that do.
   */
  const overviewShown = agentView && paneAgent && paneDeckAttachable ? [{ deckId: agentView.deckId, agentId: agentView.agentId, incarnation: paneAgent.incarnation }] : [];
  useShownTerminals(runtime.setShownTerminals, overviewShown);
  /**
   * PRD #1105 open question 3, answered — **the view does not outlive its
   * subject.** The daemon can end an agent while it is overlaid, and before this
   * the app simply stayed in `view.kind === "agent"`: the pane's own lookup
   * failed, it returned `null`, and what was left was a view with nothing
   * rendering it, no Close control, and (on the overview path) a shown
   * declaration still naming the agent.
   *
   * Closing is chosen over an explicit ended state for three reasons, the first
   * of which is decisive. **Everything the pane renders is a property of the
   * agent RECORD** — heading, role, status, prompt, tool, the five panel tabs —
   * and that record is what has gone; an ended state would have to be built
   * from the view, which carries two ids and a `from`. Second, it is the answer
   * already given one condition above for the same shape of problem:
   * `deckPaneRetargeted` closes rather than suspends because *"a suspended pane
   * still has to say whose agent it is showing, and the honest answer is
   * 'nobody's'"*. Third, `closeAgent` lands on `view.from` — for an
   * overview-origin pane, the screen that lists what does exist, which is where
   * the absence explains itself. The PRD records the *visual* treatment as
   * undecided, and closing is the option that decides nothing on the owner's
   * behalf: it adds no surface, and an ended state can still replace it later.
   *
   * # `paneDeckAttachable` is load-bearing, and closing without it is worse than
   * the defect
   *
   * A deck that is not answering reports **no agents at all** — both empty
   * agent lists in the crate are on that path, `disconnected_snapshot` and
   * `snapshot_with`'s non-connected early return — and `mapDesktopSnapshot`
   * carries none over from the previous snapshot. So "the agent does not
   * resolve" is ALSO what a remote deck blinking, a failed reconnect, or a deck
   * that has not yet reported looks like, and closing on that alone would throw
   * a healthy pane away on each of them. It would also contradict this PRD's own
   * decision that such a deck *"replaces its terminal with a sentence rather
   * than closing the pane"*.
   *
   * A CONNECTED deck's list is an answer rather than a silence:
   * `connected_snapshot` is the only producer of a connected snapshot and it
   * maps a `ListAgents` reply every time — fresh, or the agent view's cached
   * records — and a `ListAgents` that fails becomes a `disconnected_snapshot`
   * instead. So an absence there is a real absence, and that is the whole of
   * why this reads `paneDeckAttachable`, the expression that already means
   * "this deck has a live link", rather than testing `paneAgent` alone.
   *
   * # Both origins, one condition
   *
   * The condition is written for `agentView`, the stale view itself.
   */
  /**
   * PR #2491 review J1 — a card the deck keeps while its agent is gone (an
   * orchestration role that exited) opens a read-only pane backed by the card
   * alone: {@link EndedCardPane}. So a pane opened on the overview whose agent
   * no deck lists is not retired while its daemon still lists its card, and
   * is kept, saying the card is not available, while that daemon is not
   * answering. A pane whose agent the user just closed is not this: it goes
   * back to the dashboard as before. Read from the cards channel as a
   * boolean, so the shell re-renders only when it flips.
   */
  const retainedCard = useSyncExternalStore(paneCards.subscribe, () => (
    agentView !== undefined && paneCards.get()?.cardFor(agentView.deckId, agentView.agentId, agentView.incarnation) !== undefined
  ));
  /*
   * PR #2491 review L1 and L2 — once a view has been shown card-backed, it
   * stays so until the card is really gone or the agent really back:
   *
   * - while its deck is not answering, it stays the ended pane, even when a
   *   live record of the same agent was held from before it ended (L2): what
   *   the user last saw is that it ended;
   * - on a deck answering again, it is retired only when a current listing of
   *   that deck's cards, from the daemon process it is connected to now,
   *   leaves the card out ({@link cardListing}). The decision reads the
   *   runtime's listing in this render, never the cards channel, which the
   *   dashboard publishes a render later (L1): a reconnect answers its agents
   *   before its cards, and that gap is not an absence;
   * - a fresh live record of the agent makes it the live pane again, and
   *   forgets that it was card-backed.
   */
  const [endedPaneView, setEndedPaneView] = useState<DeckView>();
  const wasCardBacked = agentView !== undefined && endedPaneView === agentView;
  const keptCardListing = wasCardBacked && paneDeckAttachable && paneDeck
    ? cardListing(runtime.agentCards?.[agentView.deckId], paneDeck.connection, agentView.agentId, agentView.incarnation)
    : undefined;
  const cardBackedPane = agentView !== undefined && paneAgent === undefined && !paneAgentReplaced
    && stoppingAttempt.current?.view !== agentView
    && (paneDeckAttachable ? retainedCard || (wasCardBacked && keptCardListing !== "omitted") : wasCardBacked);
  if (cardBackedPane && endedPaneView !== agentView) setEndedPaneView(agentView);
  // The agent is listed again: its view is the live pane's, no longer card-backed.
  if (paneAgent !== undefined && endedPaneView !== undefined) setEndedPaneView(undefined);
  const paneAgentRetired = agentView !== undefined && paneDeckAttachable && paneAgent === undefined && !cardBackedPane;
  /**
   * PR #2491 decision 2026-11-26 — the tab the overview's agent pane shows,
   * for this opening only (`ofView` is the view it was chosen in). Every way
   * into an agent opens on Terminal, apart from the two that ask for the card
   * itself (`cardTab` on the view: a card's `+N`) and the ended pane, which has no terminal and opens on Card. A
   * choice is never carried to the next opening, nor stored: the next opening
   * of any agent, the same one included, starts again. Switching tabs never
   * resizes the terminal, which stays mounted under the Card tab.
   */
  const [paneTabChoice, setPaneTabChoice] = useState<{ ofView: DeckView; tab: PanelTab }>();
  const overviewPaneTab: PanelTab = agentView === undefined ? "terminal"
    : paneTabChoice?.ofView === view ? paneTabChoice.tab
    : agentView.cardTab === true || cardBackedPane ? "card" : "terminal";
  const changePaneTab = useCallback((tab: PanelTab) => setPaneTabChoice({ ofView: view, tab }), [view]);
  useEffect(() => {
    if (!paneAgentRetired) return;
    if (stoppingAttempt.current?.view === agentView) setView({ kind: "overview" });
    else closeAgent();
  }, [paneAgentRetired, agentView, closeAgent]);
  /**
   * PRD #1401 — the in-app pull request browser: whose pull request is open,
   * and the view it was opened over.
   *
   * Held HERE because it opens over the overview and its pane alike, and this
   * is the one component mounted for both. It does not outlive what
   * it was opened over: leaving that view, or the agent leaving a deck that is
   * answering, closes it (the effect below), the way the agent's pane closes
   * when its own subject goes.
   */
  const prBrowserHost = useContext(PrBrowserHostContext);
  /* `prBrowser` is the pull request the page SHOWS: a switch to another one
     is held in `prBrowserRequest` until the host has put the page on it, so a
     switch that failed leaves the toolbar naming the page still on screen.
     `opened` numbers the frame — one per first open, kept across switches —
     so a host call that settles late never ends a frame opened after it. */
  const [prBrowser, setPrBrowser] = useState<OpenPrBrowser | undefined>(undefined);
  const [prBrowserRequest, setPrBrowserRequest] = useState<OpenPrBrowser | undefined>(undefined);
  const prBrowserOpened = useRef(0);
  const prBrowserNow = useRef(prBrowser);
  prBrowserNow.current = prBrowser;
  prBrowserOpen.current = prBrowser !== undefined;
  /* What the open page last failed to do, held against the frame it failed
     in (`opened`) so a new frame never inherits an old failure. Only the LAST
     call asked of the page (`prBrowserCalls`, numbered as they are asked) may
     say why it failed: the next one cleared the problem, so an earlier one
     failing after it is not what the page is doing now (PR #1680 review,
     finding 13). Not keyed to the toolbar's session object: a queued switch
     that lands first replaces it, and the failure of what was asked after it
     is about the page still on screen. The caller still gets its own
     failure's sentence. */
  const [prBrowserProblem, setPrBrowserProblem] = useState<{ opened: number; text: string }>();
  const prBrowserCalls = useRef(0);
  /** Run one thing on the frame numbered `opened`, and show why if it did not happen. Settles to that sentence, or `undefined`. */
  const onPrBrowserPage = useCallback((opened: number, work: Promise<void>): Promise<string | undefined> => {
    prBrowserCalls.current += 1;
    const call = prBrowserCalls.current;
    setPrBrowserProblem(undefined);
    return work.then(() => undefined, (cause: unknown) => {
      const text = cause instanceof Error ? cause.message : String(cause);
      if (call === prBrowserCalls.current) setPrBrowserProblem({ opened, text });
      return text;
    });
  }, []);
  /** The frame numbered `opened` is gone: forget it, and any switch it was waiting on. */
  const forgetPrBrowser = useCallback((opened: number) => {
    setPrBrowser((open) => (open?.opened === opened ? undefined : open));
    setPrBrowserRequest((pending) => (pending?.opened === opened ? undefined : pending));
  }, []);
  /**
   * The toolbar's Close, `Escape`, and the browser's subject
   * going away. The frame goes only once the host has closed the page: a close
   * the platform refused leaves the page on screen, so the frame stays with
   * its Close and the reason under the toolbar, and the next close tries
   * again. Settles to that reason, or `undefined`.
   */
  const closePrBrowser = useCallback((): Promise<string | undefined> => {
    const open = prBrowserNow.current;
    if (!open) return Promise.resolve(undefined);
    return onPrBrowserPage(open.opened, prBrowserHost.close()).then((failed) => {
      if (failed === undefined) forgetPrBrowser(open.opened);
      return failed;
    });
  }, [forgetPrBrowser, onPrBrowserPage, prBrowserHost]);
  const pullRequestContext = useMemo<PullRequestContext>(() => ({
    openPullRequest: (target) => {
      const deck = runtime.fleet.find((entry) => entry.connection.deckId === target.deckId);
      const agent = deck?.agents.find((candidate) => candidate.id === target.agentId);
      if (!agent) return PULL_REQUEST_AGENT_GONE;
      const name = displayText(agent.displayName, DISPLAY_LIMITS.name);
      const pullRequest = agent.pullRequest;
      if (!pullRequest) return `${name} has no pull request.`;
      if (!pullRequest.url) return `${name}'s pull request #${pullRequest.number} has no github.com address the app can open.`;
      const admitted = admitPrBrowser(prBrowser, prBrowserRequest, { deckId: target.deckId, agentId: target.agentId, agentLabel: agent.displayName, number: pullRequest.number, url: pullRequest.url, over: view }, prBrowserOpened);
      if (admitted.switchTo) setPrBrowserRequest(admitted.switchTo);
      else setPrBrowser(admitted.show);
      return undefined;
    },
    /* Issue #2418 — a pull request or issue a card's agent reported, at the
       address the deck checked. Allowed and named from the CARD as its
       daemon lists it now, not from the deck's running agents: the deck
       keeps the card of an agent that stopped and was not closed, and that
       card's references open too (review F2). The pull request badge's own path above is
       unchanged. */
    openCheckedReference: (target) => {
      const deck = runtime.fleet.find((entry) => entry.connection.deckId === target.deckId);
      if (deck?.connection.status !== "connected") return CARD_REFERENCE_DECK_SILENT;
      const card = listedCard(runtime.agentCards, target);
      if (!card) return CARD_REFERENCE_GONE;
      const reference = (card.checked_refs ?? []).find((candidate) => candidate.kind === target.kind && openableReference(candidate) && candidate.number === target.number && candidate.url === target.url);
      if (!reference) return cardReferenceChanged(displayText(card.name, DISPLAY_LIMITS.name), target.kind === "issue" ? "issue" : "pull request");
      const admitted = admitPrBrowser(prBrowser, prBrowserRequest, { deckId: target.deckId, agentId: card.agent_id, agentLabel: card.name, number: target.number, url: target.url, kind: target.kind, card: { instanceId: card.instance_id, key: card.key }, over: view }, prBrowserOpened);
      if (admitted.switchTo) setPrBrowserRequest(admitted.switchTo);
      else setPrBrowser(admitted.show);
      return undefined;
    },
    /* Issue #2616 — an issue, pull request or default branch CI a Fleet view
       names, at the address the deck checked. Opened only while the
       dispatcher's listing still holds that very fact: the address the view
       itself gives is never read, and one the deck did not build is refused
       here as well as by the host. */
    openCheckedFleetReference: (target) => {
      const deck = runtime.fleet.find((entry) => entry.connection.deckId === target.deckId);
      if (deck?.connection.status !== "connected") return FLEET_REFERENCE_DECK_SILENT;
      const row = runtime.fleetViews?.[target.deckId]?.dispatchers.find((candidate) => candidate.dispatcherPaneId === target.dispatcherPaneId && candidate.agentId === target.agentId);
      if (!row) return FLEET_REFERENCE_GONE;
      const fact = Object.prototype.hasOwnProperty.call(row.checkedRefs, target.componentId) ? row.checkedRefs[target.componentId] as Record<string, unknown> | undefined : undefined;
      const result = (typeof fact?.result === "object" && fact.result !== null ? fact.result : {}) as Record<string, unknown>;
      const checked = result.status === "checked";
      const holds = target.kind === "main_ci"
        ? checked && result.url === target.url && isCommitUrl(target.url)
        : checked && fact?.url === target.url && fact?.number === target.number && fact?.kind === target.kind && (target.kind === "issue" ? issueReferencePage(target.url, fact?.repo, fact?.number) : isPullRequestUrl(target.url));
      if (!holds) return FLEET_REFERENCE_CHANGED;
      const branch = target.kind === "main_ci" && typeof result.branch === "string" && result.branch !== "" ? result.branch : undefined;
      const admitted = admitPrBrowser(prBrowser, prBrowserRequest, { deckId: target.deckId, agentId: row.agentId, agentLabel: row.name, number: target.number ?? 0, url: target.url, kind: target.kind, ...(branch === undefined ? {} : { branch }), over: view }, prBrowserOpened);
      if (admitted.switchTo) setPrBrowserRequest(admitted.switchTo);
      else setPrBrowser(admitted.show);
      return undefined;
    },
    /* Closed only once the system browser has the page: a hand-off that
       failed leaves it here, with the reason under the toolbar, so the user
       still has it and can try again. */
    openPullRequestInBrowser: () => {
      if (!prBrowser) return PULL_REQUEST_NONE_OPEN;
      const session = prBrowser;
      return onPrBrowserPage(session.opened, prBrowserHost.openExternal()).then((failed) => {
        if (failed === undefined) forgetPrBrowser(session.opened);
        return failed;
      });
    },
    closePullRequest: closePrBrowser,
    pullRequestBack: () => { if (prBrowser) void onPrBrowserPage(prBrowser.opened, prBrowserHost.back()); },
  }), [closePrBrowser, forgetPrBrowser, onPrBrowserPage, prBrowser, prBrowserHost, prBrowserRequest, runtime.agentCards, runtime.fleet, runtime.fleetViews, view]);
  /* The page has moved to `request`, or failed to: the toolbar names it only
     once the host has it there, and a failure is said under the toolbar of
     the pull request still on screen. The host runs its calls in order, so a
     switch that settles has put the page where it says, whatever else was
     asked meanwhile; one about a frame that has since closed is ignored. */
  const switchPrBrowser = useCallback((request: OpenPrBrowser, work: Promise<void>) => {
    const failure = prBrowserNow.current?.opened === request.opened ? onPrBrowserPage(request.opened, work) : work.then(() => undefined, () => undefined);
    void failure.then((failed) => {
      setPrBrowserRequest((pending) => (pending === request ? undefined : pending));
      if (failed === undefined) setPrBrowser((open) => (open?.opened === request.opened ? request : open));
    });
  }, [onPrBrowserPage]);
  const openPullRequest = useCallback((target: { deckId: string; agentId: string }) => { pullRequestContext.openPullRequest({ deckId: target.deckId, agentId: target.agentId }); }, [pullRequestContext]);
  const prBrowserDeck = prBrowser ? runtime.fleet.find((entry) => entry.connection.deckId === prBrowser.deckId) : undefined;
  /* Gone from a deck that is ANSWERING — a deck that is not reports no agents
     at all, which is not evidence the agent ended (see `paneAgentRetired`).
     A page a card's reference opened goes with the CARD, once a list from
     its daemon no longer holds it: its agent stopping is not that, since
     the deck keeps a stopped agent's card until it is closed (issue #2418
     review, F2). */
  const prBrowserCards = prBrowser?.card ? runtime.agentCards?.[prBrowser.deckId] : undefined;
  const prBrowserAgentGone = prBrowser !== undefined && prBrowserDeck?.connection.status === "connected" && (prBrowser.card
    ? prBrowserCards !== undefined && listedCard(runtime.agentCards, { deckId: prBrowser.deckId, instanceId: prBrowser.card.instanceId, cardKey: prBrowser.card.key }) === undefined
    : !prBrowserDeck.agents.some((agent) => agent.id === prBrowser.agentId));
  const prBrowserViewLeft = prBrowser !== undefined && JSON.stringify(prBrowser.over) !== JSON.stringify(view);
  useEffect(() => {
    /* The browser's subject went away (its agent ended, or the view it was
       opened over was left): closed like any close, so a page the platform
       will not close keeps its frame. */
    if (prBrowserAgentGone || prBrowserViewLeft) void closePrBrowser();
  }, [closePrBrowser, prBrowserAgentGone, prBrowserViewLeft]);
  /** Whether the mounted screen has a stop or generate confirmation open; the overview reports its own here, and reports `false` as it unmounts. */
  const [screenConfirmationOpen, setConfirmationOpen] = useState(false);
  /**
   * Issue #1636 — the Upgrade dialog the app opens on its own when the local
   * daemon runs an older release than this app. The shell's, not a screen's:
   * it belongs to whichever screen is up, and counts as a confirmation
   * because it can ask whether to stop agents.
   */
  const localUpgrade = useLocalUpgradeAtStart(runtime);
  const confirmationOpen = screenConfirmationOpen || localUpgrade.target !== undefined || agentStopConfirm !== undefined;
  const confirmPaneStop = useCallback((target: AgentViewTarget): string | undefined => {
    if (confirmationOpen) return CONFIRMATION_ALREADY_OPEN;
    if (overlayAbove(document.querySelector(".agent-pane-overlay"))) return "Close what is open over the agent first. Nothing was closed.";
    if (!agentView || !paneAgent || !paneDeckAttachable || !paneDeck || target.deckId !== agentView.deckId || target.agentId !== agentView.agentId) return STOP_TARGET_GONE;
    if ("incarnation" in target && !sameIncarnation(target.incarnation, paneAgent.incarnation)) return STOP_TARGET_RESTARTED;
    const stopped = () => setView((current) => current === agentView ? { kind: "overview" } : current);
    const overviewAgent = toOverviewAgent(paneAgent);
    // Issue #2436: a role of an orchestration is also offered closing the whole orchestration.
    const question = stopAgentConfirmation(overviewAgent, paneDeck.connection, runtime.runAction, stopped, runtime.previewWorktreeClose, orchestrationOf(overviewAgent, paneDeck.agents.map(toOverviewAgent)));
    const tracked = (stop: ConfirmAction) => async (choice: ConfirmChoice) => {
      const attempt = { view: agentView };
      stoppingAttempt.current = attempt;
      try { await stop(choice); } finally { if (stoppingAttempt.current === attempt) stoppingAttempt.current = undefined; }
    };
    // Issue #2436: closing the whole orchestration is a stop of this agent too, tracked the same way.
    setAgentStopConfirm({ ...question, ownerView: agentView, action: tracked(question.action), ...(question.alternative ? { alternative: { ...question.alternative, action: tracked(question.alternative.action) } } : {}) });
    return undefined;
  }, [agentView, confirmationOpen, paneAgent, paneDeck, paneDeckAttachable, runtime.runAction]);
  const agentStopContext = agentView && paneDeckAttachable && paneAgent ? { confirmStopAgent: confirmPaneStop } : undefined;
  /*
    PRD #2119 — Generate config for the agent in the open pane: the pane's own
    control opens the neutral Yes/No question in the pane's confirmation slot. Its outcome is shown IN the pane, the one surface on screen that is
    not fenced behind it, and stays while that agent's pane is open.
  */
  const generateConfig = runtime.generateConfig;
  const confirmPaneGenerate = useCallback((target: AgentViewTarget): string | undefined => {
    if (confirmationOpen) return GENERATE_CONFIRMATION_ALREADY_OPEN;
    if (overlayAbove(document.querySelector(".agent-pane-overlay"))) return "Close what is open over the agent first. Nothing was sent.";
    if (!agentView || !paneAgent || !paneDeckAttachable || !generateConfig || target.deckId !== agentView.deckId || target.agentId !== agentView.agentId) return GENERATE_TARGET_GONE;
    if ("incarnation" in target && !sameIncarnation(target.incarnation, paneAgent.incarnation)) return GENERATE_TARGET_RESTARTED;
    if (!paneAgent.paneId) return GENERATE_CONFIG_NO_PANE;
    const subject = { deckId: agentView.deckId, agentId: agentView.agentId, ...(paneAgent.incarnation ? { incarnation: paneAgent.incarnation } : {}) };
    setPaneConfigNotice(undefined);
    const question = generateConfigConfirmation(toOverviewAgent(paneAgent), paneAgent.paneId, generateConfig, (result) => setPaneConfigNotice({ ...subject, message: result.message }));
    setAgentStopConfirm({ ...question, ownerView: agentView });
    return undefined;
  }, [agentView, confirmationOpen, generateConfig, paneAgent, paneDeckAttachable]);
  const agentGenerateContext = agentView && paneDeckAttachable && paneAgent && generateConfig ? { confirmGenerateConfig: confirmPaneGenerate } : undefined;
  const paneGenerateConfig = agentView ? {
    ...(agentGenerateContext ? { context: agentGenerateContext } : {}),
    ...(paneConfigNotice && paneAgent && paneConfigNotice.deckId === agentView.deckId && paneConfigNotice.agentId === agentView.agentId && sameIncarnation(paneConfigNotice.incarnation, paneAgent.incarnation) ? { notice: paneConfigNotice.message } : {}),
  } : undefined;

  /* The COMPOSITE identity, never the bare id. */
  const openAgent = agentView ? { deckId: agentView.deckId, agentId: agentView.agentId, ...(viewBound(agentView) ? { incarnation: agentView.incarnation } : {}) } : undefined;
  const screenNode = (
      <>
        <AgentOverview runtime={runtime} settings={settings} onNavigate={setView} agentPaneOpen={agentView !== undefined} agentPane={openAgent} paneCards={paneCards} onConfirmationChange={setConfirmationOpen} onNewAgentChange={setNewAgentOpen} notice={noticeOf(selfUpgrade) !== dismissedSelfUpgrade ? <SelfUpgradeBanner check={selfUpgrade} onOpen={openSelfUpgrade} onDismiss={() => setDismissedSelfUpgrade(noticeOf(selfUpgrade))} /> : undefined} selfUpgrade={{ check: selfUpgrade, api: selfUpgradeApi, onClosed: recheckSelfUpgrade }} />
        {/*
          The overview mounts no terminal of its own (PRD #745's commitment), so
          there is no tile here to promote and the pane is a sibling of the
          screen rather than a promotion inside it. That still leaves exactly
          one live `TerminalViewport` for the agent, which is the property M3
          actually requires.
        */}
        {agentView && cardBackedPane && <EndedCardPane view={agentView} paneCards={paneCards} tab={overviewPaneTab} onTabChange={changePaneTab} onClose={closeAgent} />}
        {agentView && paneDeck && paneAgentShown && !paneAgentReplaced && !cardBackedPane && <OverviewAgentPane runtime={runtime} view={agentView} deck={paneDeck} agent={paneAgentShown} held={heldPaneAgent} attached={paneDeckAttachable} onClose={closeAgent} stopContext={agentStopContext} generateConfig={paneGenerateConfig} paneCards={paneCards} tab={overviewPaneTab} onTabChange={changePaneTab} />}
        {/*
          PRD #1223 audit W2 — the runtime's last failure, on THIS screen too.

          The New agent flow lives here, and its dialog deliberately leaves the
          runtime's error alone once it is unmounted (`NewAgentDialog`'s
          `mounted` ref) because by then it is the only copy of the failure.
          The only surface rendering that copy was the deck's toast, which is
          unmounted whenever this screen is up — so a launch that failed with
          roles still possibly running was reported nowhere, and this screen's
          Refresh calls `reconnect()`, which clears it unseen.

          `runtime.error` alone: the notice beside it on the deck is that
          screen's own state, and this screen has none. The two are never
          mounted together, so there is at most one toast. The cleanup
          warnings ride with it but outlive it (issue #1234).
        */}
        <Toast message={runtime.error} onDismiss={runtime.clearError} warnings={runtime.cleanupWarnings} onDismissWarning={runtime.dismissCleanupWarning} restart={restartNotices} restartInterrupted={restartInterrupted} worktrees={runtime.worktreeKept} onDismissWorktree={runtime.dismissWorktreeKept} star={starNotice} onDismissStar={dismissStarNotice} antigravity={antigravityToast} onDismissAntigravity={dismissAntigravityToast} whatsNew={whatsNewToast} onDismissWhatsNew={dismissWhatsNewToast} startupNotice={startupNoticeToast} onDismissStartupNotice={dismissStartupNoticeToast} trust={trustNotice} onDismissTrust={dismissTrustNotice} />
      </>
  );
  /*
    The rail (issue #1197) and the Settings sheet sit beside the screen
    switch: they are the app's, not one screen's, so neither is torn down or
    re-created by a navigation.
  */
  /* PRD #2174 — the star reminder waits while something more important is
     open over the app at startup (a confirmation such as the upgrade the app
     offers when it starts, or is waiting to offer, the newer-release dialog,
     the New agent dialog, Settings, the pull request browser), and comes up
     once it closes. */
  /* Qodo, PR #2321: and while ANY overlay is open — an agent's pane, a
     project-trust review — read from the overlay stack rather than listed
     one by one (`StarPromptGate`); and while the connection banner is up,
     which its backdrop would cover. */
  const connectionBanner = runtime.snapshot.connection.status !== "connected" || Boolean(runtime.snapshot.connection.buildStampMismatchOnly) || Boolean(runtime.snapshot.connection.selectionFallback);
  /* PRD #2905: Settings → What's new closes Settings and opens the list over the app. */
  const reopenWhatsNew = whatsNew.reopen;
  const whatsNewContext = useMemo(() => ({ show: () => { setOverlay("settings", false); reopenWhatsNew(); } }), [reopenWhatsNew, setOverlay]);
  /* PRD #2905 review — what every startup dialog waits behind, a list reopened from Settings (on its way or open) included; the star reminder also waits for the connection banner, What's new does not (`WhatsNewGate`). That only one of them opens at a time is each gate's `useStartupTurn`, not a condition here. */
  const startupDialogsClear = startupNotice.launched && !confirmationOpen && !localUpgrade.pending && !selfUpgradeOpen && !newAgentOpen && !whatsNewAsking && !whatsNewForm && !whatsNew.reopened && !overlaysOpen.settings && !prBrowser;
  const starReady = !connectionBanner && startupDialogsClear;
  return (
    <WhatsNewContext.Provider value={whatsNewContext}>
    <OpenPullRequest.Provider value={openPullRequest}>
    <OpenCardReference.Provider value={pullRequestContext.openCheckedReference}>
    <OpenFleetReference.Provider value={pullRequestContext.openCheckedFleetReference}>
      <AddDeckOpener.Provider value={openAddDaemon}>
      <ClusterManageOpener.Provider value={runtime.clusterSetup ? setClusterManage : undefined}>
        <NavigationRail screen={screen} overlays={overlaysOpen} context={railContext} connection={runtime.snapshot.connection} update={<SelfUpgradeRailButton check={selfUpgrade} onOpen={openSelfUpgrade} />} />
        {screenNode}
        {agentStopConfirm && <ConfirmDialog state={agentStopConfirm} onClose={() => setAgentStopConfirm(undefined)} />}
        {selfUpgradeDaemon && selfUpgrade && selfUpgradeApi && <LocalUpgradeFlow entry="notice" copies={{ check: selfUpgrade, api: selfUpgradeApi }} daemon={selfUpgradeDaemon.daemon} runtime={runtime} onClose={() => { setSelfUpgradeDaemon(undefined); recheckSelfUpgrade(); }} />}
        <ShellSettings runtime={runtime} settings={settings} open={overlaysOpen.settings ?? false} onClose={() => setOverlay("settings", false)} addDaemonOpen={overlaysOpen.addDaemon ?? false} addDeckOpening={addDeckOpening} onCloseAddDaemon={closeAddDaemon} onAddDeckStarted={openAddDeckAgent} />
        {clusterManage && runtime.clusterSetup && <ClusterManageDialog api={runtime.clusterSetup} opening={clusterManage} onClose={() => setClusterManage(undefined)} />}
        {localUpgrade.target && <UpgradeDialog target={localUpgrade.target} runtime={runtime} onClose={localUpgrade.close} autoStart />}
        <StartupNoticeGate blocks={startupNotice.blocks} ready={startupDialogsClear} onClose={startupNotice.close} onOpenLink={startupNotice.openLink} />
        {/* PRD #2905: the dialogs that open by themselves — the startup notice, the Antigravity notice, What's new, the trust review and the star reminder, in that order — open one at a time: `useStartupTurn`, which each gate below asks. */}
        {/* One gate, so one dialog: the startup list, or the list Settings → What's new asked for, which is shown at once and replaces the startup list (PR #2919 review). */}
        <WhatsNewGate notes={whatsNew.notes} asked={whatsNew.asked} ready={startupDialogsClear} onDismiss={whatsNew.dismiss} onAsk={whatsNewFormRuntime ? askAboutWhatsNew : undefined} />
        {whatsNewForm && whatsNewFormRuntime && (
          <NewAgentDialog
            runtime={whatsNewFormRuntime}
            variant={whatsNewForm}
            onClose={closeWhatsNewForm}
            onAppeared={(target) => {
              setWhatsNewForm(undefined);
              openAgentView(railContext, { ...target, from: "overview" });
            }}
            onNotAppeared={({ deckName: onDeck, agentName }) => {
              setWhatsNewForm(undefined);
              setWhatsNewToast(`Started ${agentName ? displayText(agentName, DISPLAY_LIMITS.name) : "an agent"} on ${onDeck}, but the daemon has not listed it yet.`);
            }}
          />
        )}
        <StarPromptGate due={star.due} ready={starReady} onChoose={star.choose} />
        <AntigravityNoticeGate due={antigravityNotice.due} ready={starReady} onChoose={antigravityNotice.choose} />
        {/* Issue #2330: a review a deck asked for waits behind what the star reminder waits behind. */}
        <TrustRequestGate runtime={runtime} fleet={runtime.fleet} ready={starReady} onNotice={setTrustNotice} />
        {/* PRD #1886 part B: an agent is waiting on the answer, so the question opens over whatever is open. */}
        <AgentPermissionGate runtime={runtime} fleet={runtime.fleet} onNotice={setTrustNotice} />
        {/* PRD #1401 — LAST, so opening it moves no sibling's position (see above). */}
        {prBrowser && (
          <PullRequestBrowser
            session={prBrowser}
            request={prBrowserRequest}
            onSwitch={switchPrBrowser}
            host={prBrowserHost}
            zoom={zoom.level}
            problem={prBrowserProblem?.opened === prBrowser.opened ? prBrowserProblem.text : undefined}
            onClose={() => pullRequestContext.closePullRequest()}
            onBack={() => pullRequestContext.pullRequestBack()}
            onOpenExternal={() => void pullRequestContext.openPullRequestInBrowser()}
            onClosedByPage={() => forgetPrBrowser(prBrowser.opened)}
          />
        )}
      </ClusterManageOpener.Provider>
      </AddDeckOpener.Provider>
    </OpenFleetReference.Provider>
    </OpenCardReference.Provider>
    </OpenPullRequest.Provider>
    </WhatsNewContext.Provider>
  );
}

/**
 * The pane over the OVERVIEW, with the tile state the deck would otherwise
 * have owned. Its terminal is live whichever deck the agent is on.
 *
 * Split out for the hook and nothing else: the panel tab is component state,
 * and a `tabs` map kept in {@link DeckShell} for a screen that has no tiles is
 * the alternative.
 *
 * # It takes its deck and its agent, and resolves neither
 *
 * Both are resolved by {@link DeckShell} — `paneDeck` and `paneAgent` — and
 * handed down, so this component has no lookup that can fail and no `null`
 * branch. That is the PR review's P1 fixed at the structure rather than at the
 * symptom: the early return this used to open with was a **silent** answer to
 * "the agent is gone", and the parent that owns the view and the shown
 * declaration never learnt of it. The parent now decides — closing the view
 * when the pane's deck is answering and does not list the agent, and holding it
 * when the deck is simply not answering — and this pane is rendered only where
 * there is something to render.
 *
 * The identity behind that lookup is the COMPOSITE one (PRD #1105 M6): this
 * screen merges every observed deck and every agent it lists is openable, so
 * the pane can be for an agent on a deck that is not the selected one — and the
 * selected deck's snapshot is exactly where a bare-id lookup would find a
 * *different* agent wearing the same per-daemon monotonic id. `Escape` closes
 * the view from here as from anywhere, because that listener is
 * {@link DeckShell}'s and not this component's.
 *
 * # `attached` is the pane's whole deck story, and it is a state rather than a
 * refusal
 *
 * The pane attaches on its OWN deck — {@link DeckShell}'s `paneDeckAttachable`
 * is the one condition that decides both the shown declaration and this, so the
 * two cannot disagree. It is false only where that deck has no live link at
 * all: disconnected, not yet reporting, or not observed. The pane opens either
 * way — everything that is a property of the AGENT works, header, status,
 * prompt, tool, all five panel tabs, `Esc` and the close control — and the
 * terminal tab then renders an explicit no-terminal state naming the deck and
 * what is wrong with it instead of a `TerminalViewport` that would receive no
 * bytes.
 *
 * **"Opens either way" needed a record to open WITH, and issue #1143 is where
 * that came from.** A deck with no live link reports **no agents** —
 * `disconnected_snapshot` and `snapshot_with`'s non-connected early return both
 * carry `agents: Vec::new()`, and `mapDesktopSnapshot` carries none over from
 * the previous snapshot — so until #1143 the pane this state was built for was
 * not rendered at all on a deck that stopped answering, and only the view was
 * guaranteed to survive (see `paneAgentRetired`). {@link DeckShell} now holds
 * the last record the pane's deck gave, for that pane's identity and nothing
 * else, and hands it down through `held`.
 *
 * **A held record is rendered as a past report rather than a present one**, and
 * that is the product call rather than a detail of it: showing a stale header
 * with nothing saying it is stale asserts a liveness this app has no evidence
 * for, which is worse than showing nothing. Three things say it — the status
 * reads `last seen: running` and loses its live colour, `data-agent-record` says
 * `held` for anything reading the DOM, and the no-terminal sentence names how
 * old the report is with the exact instant on its hover. There is no expiry:
 * see {@link useHeldAgentRecord} for why a timestamp was chosen over a timeout.
 *
 * **Nothing here moves the selection.** Switching the selected deck on open was
 * built and withdrawn under this PRD (decision 5) because it wrote
 * `desktop.toml` on a navigation and left state created under one deck
 * attributed to another. The pane reaching its own deck is what made that
 * unnecessary rather than merely unwise.
 */
function OverviewAgentPane({ runtime, view, deck, agent, held, attached, onClose, stopContext, generateConfig, paneCards, tab, onTabChange }: { runtime: DeckRuntimeState; view: Extract<DeckView, { kind: "agent" }>; deck: DeckSnapshot; agent: AgentSession; held?: HeldAgentRecord; attached: boolean; onClose: () => void; stopContext?: AgentTileProps["stopContext"]; generateConfig?: AgentTileProps["generateConfig"]; paneCards?: PaneCardsChannel; tab: PanelTab; onTabChange: (tab: PanelTab) => void }) {
  /* PR #2491 decision 2026-11-25 — the agent's card, in its Card tab (2026-11-26),
     while its daemon shows cards, and the header's moves between agents. */
  const cards = usePaneCards(paneCards);
  const withCards = cards !== undefined && cards.shownFor(view.deckId);
  const card = withCards ? cards.cardFor(view.deckId, agent.id, view.incarnation) : undefined;
  /* PR #2491 review J2 — while the Card tab is shown, it stays while the
     card is gone or its daemon is not answering, and says the card is not
     available there, rather than switching the pane to Terminal with nothing
     pressed. */
  const offersCard = cards !== undefined && (withCards || tab === "card");
  const cardHeader = offersCard ? { controls: cards.controls } : undefined;
  const cardTab = offersCard
    ? {
      needsYou: card?.entry.needs_you === true,
      panel: <AgentCardPanel card={card} name={agent.displayName} results={card ? cards.resultsFor(card) : {}} tree={withCards && cards.treeFor(view.deckId)} ended={card ? cards.endedFor(card) : undefined} placement={agent.placement} notice={withCards ? cards.notice : undefined} section={view.cardSection} controls={cards.controls} cardActions={withCards && (cards.cardActionsFor?.(view.deckId) ?? false)} />,
    }
    : undefined;
  return (
    <AgentPaneFrame
      cardHeader={cardHeader}
      cardTab={cardTab}
      agent={agent}
      mode={runtime.mode}
      tab={tab}
      terminalFeed={runtime.terminalFeed}
      /* The deck named by the fleet entry this pane resolved through — so the
         sentence names the agent's OWN deck, not whichever one is selected, and
         it names it with `deckName`, which is what the overview's group header
         the user just came from calls it. Reached only where that deck has no
         live link: a merely NON-SELECTED deck attaches like any other. */
      /* Issue #1143 — the relative age is computed at RENDER and needs no clock
         of its own, unlike the overview's two relative columns: an unreachable
         deck's watcher takes `spawn_deck_watcher`'s no-link arm every
         iteration, emitting a snapshot before it sleeps `WATCH_RETRY_DELAY`
         (1s), `emit_snapshot` is a bare `app.emit` with no dedupe, and
         `adoptFleet` rebuilds the fleet on each one — so this re-renders an
         order of magnitude more often than `OVERVIEW_CLOCK_TICK_MS` would tick
         it. The `title` needs none of that argument: an absolute instant
         cannot decay. */
      noTerminal={attached ? undefined : unreachableDeckTerminalState(deckName(deck.connection), deck.connection.message, displayActivity(held?.confirmedAt))}
      /* Issue #1143 — `held` is set only where the live lookup found nothing,
         so its presence IS the claim that what the header shows is older than
         now. One prop, read by the two colour cues and the wording together. */
      recordFreshness={held ? "held" : "live"}
      /* By the COMPOSITE key, for the same reason the agent above is resolved
         that way: a verdict recorded against the previously selected deck's
         `planner` would otherwise disable this pane and print that deck's
         rejection notice under this agent's heading, and that deck's cached
         grid would be submitted to this agent's PTY — reflowing it, and every
         other viewer attached to it, from a viewport on another machine. */
      onTabChange={onTabChange}
      onTerminalInput={runtime.sendTerminalInput}
      onTerminalResize={runtime.resizeTerminal}
      appliedGeometry={runtime.appliedGeometry?.[boundAgentKey({ deckId: view.deckId, agentId: agent.id, incarnation: agent.incarnation })]}
      onClose={onClose}
      stopContext={stopContext}
      generateConfig={generateConfig}
    />
  );
}

/**
 * PRD #1105 M3 — the pane's WRAPPER. It positions {@link AgentTile} and
 * carries the dialog chrome AROUND it; it renders no part of the pane itself.
 */
function AgentPaneFrame(tile: AgentTileProps) {
  /*
    The `aria-modal` below is a claim about the whole interface: the screen the
    pane was opened from is still mounted underneath, so without a fence every
    control on it, the rail and the `DeckSelector` that can retarget the app to
    another deck included, would stay keyboard-reachable behind a full-window
    dialog. `useInertBackground` is what makes the attribute true, by marking
    every element that is not an ancestor of this one inert and moving focus
    inside. See that hook for why it walks siblings rather than marking one
    subtree.
  */
  const paneRef = useInertBackground<HTMLDivElement>(true, OVERLAY_LAYER.pane);
  return (
    <div
      ref={paneRef}
      className="agent-pane-overlay"
      data-testid="agent-pane-overlay"
      role="dialog"
      aria-modal="true"
      aria-label={`${tile.agent.role} agent`}
      /* Focusable only as a focus TARGET, never as a tab stop: the hook moves
         focus here when the pane opens over a control that had it, and Tab then
         proceeds into the pane's own controls. */
      tabIndex={-1}
    >
      <AgentTile {...tile} />
    </div>
  );
}

/**
 * PRD #743: the Appearance choice, put on the document root on LOAD as well as
 * on change. One effect keyed on the stored value means the panel only has to
 * save — the change is optimistic in `useDesktopSettings`, so this runs on the
 * click rather than after the disk write, and there is no restart and no second
 * path that could disagree with this one.
 *
 * Called by the shell that owns the settings instance (`DeckShell`), not by a
 * screen, so a choice made in Settings applies at once on every screen.
 */
function useAppliedAppearance(settings: DesktopSettingsState): void {
  useEffect(() => {
    // Issue #845: NOT before the mode is one somebody chose. Until then
    // `settings` holds the unread placeholder — mode "system" — and applying
    // System is `removeAttribute`, which would erase the attribute the Rust
    // side put on the root before this bundle ran (`pre_paint_script` in
    // `src-tauri/src/appearance.rs`) and flash the OS palette on the way to a
    // value it already had. `chosen` rather than `loaded`, because a choice
    // made before the read resolves must still apply on the click.
    if (!settings.chosen) return;
    applyAppearance(settings.settings.appearance.mode);
  }, [settings.chosen, settings.settings.appearance.mode]);
}

/**
 * The one message surface either screen shows: a failed action's sentence, the
 * roles a rollback could not confirm are stopped above it, and a dismiss each.
 *
 * One component rather than markup per screen (PRD #1223 audit W2). The deck
 * had the only copy, and the overview mounts INSTEAD of the deck — so a launch
 * that failed after the New agent dialog was gone, which is the case the
 * runtime holds these roles for at all, was reported on a screen the user was
 * no longer on. The overview's Refresh then cleared it unseen.
 *
 * The message goes through `displayText` like every other daemon-influenced
 * string here, because a role name reaches it inside the failure sentence.
 *
 * # The warnings are not the message (issue #1234)
 *
 * Each cleanup warning is its own box with its own dismiss, rendered whether or
 * not there is a sentence at all: the sentence is one replaceable slot — a
 * later failure, a new action, `reconnect()` or a deck notice takes its place —
 * while a warning that roles may still be running ends only when the user
 * dismisses THAT warning.
 */
/** PR #2646 review G2 — one restart notice: one deck's automatic restore, or the stopped agents of the decks with none. */
interface RestartNoticeEntry { key: string; text: string; dismiss: () => void }
/** PRD #1790 stage 2 — the restart notices' interrupted work line: its words, and what its Show opens. */
interface RestartInterrupted { text: string; context: Pick<AppControls, "showInterruptedWork"> }

function Toast({ message, detail, onDismiss, warnings, onDismissWarning, restart, restartInterrupted, worktrees, onDismissWorktree, star, onDismissStar, antigravity, onDismissAntigravity, whatsNew, onDismissWhatsNew, startupNotice, onDismissStartupNotice, trust, onDismissTrust }: { message?: string; detail?: string; onDismiss: () => void; warnings?: readonly CleanupWarningEntry[]; onDismissWarning?: (id: number) => void; restart?: readonly RestartNoticeEntry[]; restartInterrupted?: RestartInterrupted; worktrees?: readonly WorktreeKeptEntry[]; onDismissWorktree?: (id: number) => void; star?: string; onDismissStar?: () => void; antigravity?: string; onDismissAntigravity?: () => void; whatsNew?: string; onDismissWhatsNew?: () => void; startupNotice?: string; onDismissStartupNotice?: () => void; trust?: TrustRequestNotice; onDismissTrust?: () => void }) {
  /* The newest entries are at the bottom, so an overflowing stack is kept
     scrolled there whenever something is added or the message changes. */
  const stack = useRef<HTMLDivElement>(null);
  const newestWarning = warnings?.at(-1)?.id;
  const newestWorktree = worktrees?.at(-1)?.id;
  const restartText = restart?.map((notice) => notice.text).join("\n");
  useEffect(() => {
    if (stack.current) stack.current.scrollTop = stack.current.scrollHeight;
  }, [newestWarning, newestWorktree, message, restartText, star, antigravity, whatsNew, startupNotice, trust]);
  /* Issue #2555: the stack is a modal peer, reachable over the agent's pane.
     Show navigates to the dashboard and opens a dialog there, which is the way
     out of a pane but not of a dialog drawn above one, so it waits for those. */
  const showReachable = useNoOverlayAbove(OVERLAY_LAYER.pane);
  if (!message && !warnings?.length && !restart?.length && !worktrees?.length && !star && !antigravity && !whatsNew && !startupNotice && !trust) return null;
  return (
    <div className="toast-stack" ref={stack} {...NOTICE_PEER_PROPS}>
      {worktrees?.map((kept) => (
        <div key={`worktree-${kept.id}`} className="toast toast-restart" data-testid="worktree-kept-toast" role="status">
          <AlertTriangle size={15} />
          <div className="toast-body"><span>{displayText(kept.deck, DISPLAY_LIMITS.name)}: <KeptWorktreeText kept={kept} /></span></div>
          <button aria-label="Dismiss kept worktree notice" onClick={() => onDismissWorktree?.(kept.id)}><X size={14} /></button>
        </div>
      ))}
      {warnings?.map((warning) => (
        <div key={warning.id} className="toast" data-testid="cleanup-toast">
          <AlertTriangle size={15} />
          <CleanupWarning stops={warning.stops} deck={warning.deck} testId="toast-cleanup-warning" className="toast-body" />
          <button aria-label="Dismiss cleanup warning" onClick={() => onDismissWarning?.(warning.id)}><X size={14} /></button>
        </div>
      ))}
      {/* PRD #1666 part 2 (G-fix7c): the agents a deck restart stopped, in a
          slot of its own so an action's sentence never replaces it unseen. */}
      {restart?.map((notice, index) => (
        <div key={notice.key} className="toast toast-restart" data-testid="restart-toast" role="status">
          <AlertTriangle size={15} />
          <div className="toast-body">
            {/* G-fix7d: every agent the notice names, unclamped — the last
                ones are as much the point as the first — in a body that
                scrolls when the list is long. `useRestartNotice` clamps each
                name it takes. */}
            <span>{sanitizeText(notice.text)}</span>
            {/* PRD #1790 stage 2: the TUI's hint line, when a daemon lists interrupted work, once. */}
            {restartInterrupted && index === restart.length - 1 && (
              <span className="toast-hint" data-testid="restart-toast-interrupted">
                {restartInterrupted.text}{" "}
                <button type="button" className="button secondary compact" data-testid="restart-toast-interrupted-show" disabled={!showReachable} onClick={() => restartInterrupted.context.showInterruptedWork(undefined)}>Show</button>
              </span>
            )}
          </div>
          <button aria-label="Dismiss restart notice" onClick={notice.dismiss}><X size={14} /></button>
        </div>
      ))}
      {/* PRD #2174: Star's sentence, in a slot of its own so it never replaces an action's. */}
      {star && (
        <div className="toast" data-testid="star-toast" role="status">
          <StarIcon size={15} />
          <div className="toast-body"><span>{star}</span></div>
          <button aria-label="Dismiss star message" onClick={onDismissStar}><X size={14} /></button>
        </div>
      )}
      {/* PRD #211: the Antigravity notice's sentence, in a slot of its own so its close button names that notice. */}
      {antigravity && (
        <div className="toast" data-testid="antigravity-toast" role="status">
          <FlaskConical size={15} />
          <div className="toast-body"><span>{antigravity}</span></div>
          <button aria-label="Dismiss Antigravity message" onClick={onDismissAntigravity}><X size={14} /></button>
        </div>
      )}
      {/* PRD #2905: What's new's problems, in a slot of their own so an action's sentence never replaces them. */}
      {whatsNew && (
        <div className="toast" data-testid="whats-new-toast" role="status">
          <Sparkles size={15} />
          <div className="toast-body"><span>{displayText(whatsNew, DISPLAY_LIMITS.message)}</span></div>
          <button aria-label="Dismiss What's new message" onClick={onDismissWhatsNew}><X size={14} /></button>
        </div>
      )}
      {/* PRD #2974: the startup notice's problems, a link that did not open among them. */}
      {startupNotice && (
        <div className="toast" data-testid="startup-notice-toast" role="status">
          <Megaphone size={15} />
          <div className="toast-body"><span>{displayText(startupNotice, DISPLAY_LIMITS.message)}</span></div>
          <button aria-label="Dismiss startup notice message" onClick={onDismissStartupNotice}><X size={14} /></button>
        </div>
      )}
      {/* Issue #2330: what an in-deck approval request's review did, in a slot of its own so an action's sentence never replaces it unseen. */}
      {trust && (
        <div className="toast" data-testid="trust-request-toast" role="status">
          <ShieldCheck size={15} />
          <div className="toast-body">
            <span>{displayText(trust.message, DISPLAY_LIMITS.message)}{trust.detail ? ` (${displayText(trust.detail, DISPLAY_LIMITS.detail)})` : null}</span>
          </div>
          <button aria-label="Dismiss approval request message" onClick={onDismissTrust}><X size={14} /></button>
        </div>
      )}
      {message && (
        <div className="toast" data-testid="toast" role="status">
          <AlertTriangle size={15} />
          <div className="toast-body">
            <span>{displayText(message, DISPLAY_LIMITS.message)}{detail ? ` (${displayText(detail, DISPLAY_LIMITS.detail)})` : null}</span>
          </div>
          <button aria-label="Dismiss message" onClick={onDismiss}><X size={14} /></button>
        </div>
      )}
    </div>
  );
}

/**
 * The Settings sheet, mounted by the shell rather than by a screen (issue
 * #1197), because the one rail offers Settings on the overview as well as on
 * the deck.
 *
 * PRD #741 M10. The provider is mounted HERE rather than inside the sheet,
 * because `SettingsSheet` is a #803-owned rendering component and the contract
 * it keeps is that a feature adding a section never opens it. The shell already
 * holds the runtime, so this is where the bridge is; see
 * `lib/settingsBridge.tsx` for why it is a context and not a fifth panel prop.
 */
function ShellSettings({ runtime, settings, open, onClose, addDaemonOpen = false, addDeckOpening, onCloseAddDaemon, onAddDeckStarted }: { runtime: DeckRuntimeState; settings: DesktopSettingsState; open: boolean; onClose: () => void; addDaemonOpen?: boolean; addDeckOpening?: AddDeckOpening; onCloseAddDaemon?: () => void; onAddDeckStarted?: (target: AddDeckStarted) => void }) {
  // Memoised so the context value is stable across renders; `runtime.testEndpoint`
  // is itself stable for the lifetime of the bridge.
  //
  // Issue #1426: the rename is applied HERE, through `settings.apply`, because a
  // rename is not a save — the panel never hands it to `onSave` — and the
  // document it answers with is what every surface reading settings must see.
  //
  // The panel names the deck by id; the rename carries the row as this window
  // shows it, so the crate can refuse when the deck on disk is no longer that
  // one (a CLI row's id is derived from its name, and can pass to another deck).
  // Read through a ref so the function keeps its identity across renders.
  const { renameDeck: runtimeRename, defaultDeckName, checkDeckName } = runtime;
  const apply = settings.apply;
  const shownDocument = useRef(settings.settings);
  shownDocument.current = settings.settings;
  const renameDeck = useMemo(() => {
    if (!runtimeRename) return undefined;
    return (id: string, name: string) => {
      const deck = shownDocument.current.endpoints?.remote.find((row) => row.id === id);
      if (!deck) return Promise.reject(new Error("That daemon is no longer listed."));
      return apply ? apply(() => runtimeRename(deck, name)) : runtimeRename(deck, name);
    };
  }, [runtimeRename, apply]);
  // PRD #2662: the decks the Substrate panel offers — the ones in a cluster
  // that the app shows, the selected deck first, which the panel opens on. With
  // none, Settings has no Substrate section.
  const substrateSelected = runtime.snapshot.connection.deckId;
  const substrateDeckKey = runtime.fleet.map((deck) => `${deck.connection.deckId ?? ""}\u0000${deck.connection.clusterDeck === true}\u0000${deckName(deck.connection)}`).join("\u0001");
  const substrateDecks = useMemo(
    () =>
      substrateDeckChoices(
        substrateDeckKey
          .split("\u0001")
          .map((row) => row.split("\u0000"))
          .map(([id, inCluster, label]) => ({ id: id || undefined, clusterDeck: inCluster === "true", label })),
        substrateSelected,
      ),
    [substrateDeckKey, substrateSelected],
  );
  const clusterDeckShown = substrateDecks.length > 0;
  const settingsSections = useMemo(
    () => (clusterDeckShown ? SETTINGS_SECTIONS : SETTINGS_SECTIONS.filter((section) => section.id !== "substrate")),
    [clusterDeckShown],
  );
  const settingsBridge = useMemo(
    () => ({
      testEndpoint: runtime.testEndpoint,
      substrate: runtime.substrate,
      substrateDecks,
      renameDeck,
      defaultDeckName,
      checkDeckName,
    }),
    [runtime.testEndpoint, runtime.substrate, substrateDecks, renameDeck, defaultDeckName, checkDeckName],
  );
  /* PRD #2662 M9d: Open it now, once Set it up by hand added a deck — the
     Daemon selector moves to it, as choosing it there does. The app lists a
     newly registered deck within a few seconds of its registration. */
  const openAddedDeck = (deck: AddedDeck): string | undefined => {
    if (!deck.selection || !settings.clusterDecks?.some((listed) => listed.id === deck.selection)) {
      return `${deck.name} is not in the Daemon selector yet: the app lists a new deck within a few seconds of adding it, so press ${CLUSTER_SETUP_WORDS.openNow} again in a moment.`;
    }
    return chooseDeckSelection(settings, deck.selection);
  };
  return (
    <SettingsBridgeProvider value={settingsBridge}>
      <SettingsSheet
        open={open}
        onClose={onClose}
        settings={settings.settings}
        onSave={settings.save}
        saveError={settings.saveError}
        path={settings.path}
        problem={settings.problem}
        loaded={settings.loaded}
        mode={runtime.mode}
        sections={settingsSections}
      />
      {/* Issue #2663 — Add a deck, which starts the agent that installs the
          deck on another machine; Settings → Daemons keeps the form. */}
      {addDaemonOpen && onCloseAddDaemon && <AddDeckDialog runtime={runtime} onClose={onCloseAddDaemon} onStarted={onAddDeckStarted} onOpenDeck={openAddedDeck} {...(addDeckOpening ? { opening: addDeckOpening } : {})} />}
    </SettingsBridgeProvider>
  );
}

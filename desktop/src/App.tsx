import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import {
  AlertTriangle,
  CircleArrowUp as FlaskConical,
  ShieldCheck,
  Star as StarIcon,
  X,
  } from "lucide-react";
import { AgentOverview, CONFIRMATION_ALREADY_OPEN, DASHBOARD_COVERED, GENERATE_CONFIG_NO_PANE, GENERATE_CONFIRMATION_ALREADY_OPEN, GENERATE_FOR_THIS_AGENT, GENERATE_TARGET_GONE, GENERATE_TARGET_RESTARTED, generateConfigConfirmation, modalOpen, orchestrationOf, cardPlacement, STOP_TARGET_GONE, STOP_TARGET_RESTARTED, stopAgentConfirmation, toOverviewAgent } from "./components/AgentOverview";
import { type WorktreeKeptEntry } from "./lib/worktreeClose";
import { KeptWorktreeText } from "./components/KeptWorktreeText";
import { NavigationRail, type RailContext } from "./components/NavigationRail";
import { AgentTile, shownPanelTab, type AgentTileProps } from "./components/AgentTile";
import { AgentCardPanel } from "./components/AgentCardPanel";
import { EndedCardPane } from "./components/EndedCardPane";
import { createPaneCardsChannel, usePaneCards, type PaneCardsChannel } from "./lib/paneCards";
import { ConfirmDialog, type ConfirmAction, type ConfirmChoice, type ConfirmState } from "./components/ConfirmDialog";
import { UpgradeDialog, type UpgradeTarget } from "./components/UpgradeDialog";
import { chooseDeckSelection } from "./components/DeckSelector";
import { AddDeckDialog, AddDeckOpener, type AddDeckStarted, type AddDeckVoiceRequests } from "./components/AddDeck";
import { SettingsSheet } from "./components/SettingsSheet";
import { VoiceControlPanel, type AgentIncarnation, type VoicePane } from "./components/VoiceControlPanel";
import { PullRequestBrowser, pullRequestBrowserCovered, type PullRequestBrowserSession } from "./components/PullRequestBrowser";
import { OpenCardReference, OpenFleetReference, OpenPullRequest, PrBrowserHostContext, type CardReferenceTarget, type FleetReferenceTarget } from "./lib/prBrowser";
import { cardListing } from "./lib/agentCards";
import { isCommitUrl, isIssueUrl, openableReference } from "./lib/agentCardsTree";
import { isPullRequestUrl } from "./lib/pullRequest";
import { LocalUpgradeFlow } from "./components/LocalUpgradeFlow";
import { SelfUpgradeBanner, SelfUpgradeRailButton, noticeOf } from "./components/SelfUpgradeNotice";
import { tauriSelfUpgradeApi } from "./lib/selfUpgrade";
import { fixtureSelfUpgradeApi } from "./data/fixture";
import { useSelfUpgradeCheck } from "./hooks/useSelfUpgradeCheck";
import { SettingsBridgeProvider } from "./lib/settingsBridge";
import { substrateDeckChoices } from "./lib/substrate";
import { DISPLAY_LIMITS, deckName, displayActivity, displayText, sanitizeText } from "./lib/displayText";
import { voicePaneAgent } from "./lib/promptKeys";
import { localUpgradeAtStart, upgradeKindOf } from "./lib/upgrade";
import { useDeckRuntime } from "./hooks/useDeckRuntime";
import { useDesktopSettings, type DesktopSettingsState } from "./hooks/useDesktopSettings";
import { useQuestionNotifications } from "./hooks/useQuestionNotifications";
import { NOTICE_PEER_PROPS, OVERLAY_LAYER, overlayAbove, topmostOverlayClose, useInertBackground, useNoOverlayAbove } from "./hooks/useInertBackground";
import { useShownTerminals } from "./hooks/useShownTerminals";
import { useHeldAgentRecord, type HeldAgentRecord } from "./hooks/useHeldAgentRecord";
import { useZoom } from "./hooks/useZoom";
import { CARD_ACTIONS_NOT_AVAILABLE } from "./hooks/useCardActionsEditor";
import { useLocalUpgradeAtStart } from "./hooks/useLocalUpgradeAtStart";
import { useShellOverlays, type RailScreen } from "./hooks/useShellOverlays";
import { VoiceOn } from "./hooks/useVoiceOn";
import { DialogNumbered, VoiceChoiceOpen, VoiceNumberingContext, type NumberedLayer, type VoiceNumbering } from "./hooks/useVoiceNumbers";
import { VoicePagingContext, type VoicePaging } from "./hooks/useVoicePages";
import { NO_NUMBERED_LIST, sameNumberedSections, type VoiceNumberedListDto, type VoiceNumberedSectionDto } from "./lib/voiceNumbers";
import { offPageSentence, offPageTarget, pageTurnRefusal, type VoicePager } from "./lib/voicePages";
import { agentKey, boundAgentKey, sameIncarnation } from "./lib/agentKey";
import { dashboardFilterFromParams } from "./lib/dashboardFilter";
import { VOICE_ACTIONS, dispatchVoiceAction, saysCommand, type DashboardScroll, type NewAgentVoice, type VoiceDispatchContext, type VoiceDispatchTarget, type VoiceOverviewContext, type VoiceOverviewPublished, type VoicePanelContext, type PullRequestContext, type VoiceActionContext } from "./lib/voiceActions";
import { terminalInputState, unreachableDeckTerminalState } from "./lib/terminalInput";
import { useRestartNotice, type RestartOf } from "./hooks/useRestartNotice";
import { autoRestoreNotice } from "./lib/agentIdentity";
import { INTERRUPTED_UNREAD, interruptedFooter, listedCount, mayHaveInterrupted } from "./lib/interruptedWork";
import { bindViewIncarnation, viewAgent, viewAgentReplaced, viewBound } from "./lib/viewIdentity";
import { applyAppearance } from "./lib/appearance";
import { CleanupWarning } from "./components/CleanupWarning";
import { StarPromptGate } from "./components/StarPromptDialog";
import { AntigravityNoticeGate } from "./components/AntigravityNoticeDialog";
import { TrustRequestGate } from "./components/TrustRequestGate";
import { showHeldTrustRequest, type TrustRequestNotice } from "./lib/trustRequests";
import { chooseShownStarPrompt, useStarPrompt } from "./lib/starPrompt";
import { answerShownAgentPermission } from "./lib/agentPermissions";
import { AgentPermissionGate } from "./components/AgentPermissionDialog";
import { chooseShownAntigravityNotice, useAntigravityNotice } from "./lib/antigravityNotice";
import { approveShownReview } from "./lib/projectTrust";
import type { VoiceDirectoriesDto, VoiceNewAgentDto, VoiceOutcomeDto } from "./lib/bridge";
import type { AgentSession, AgentTarget, CleanupWarningEntry, DeckRuntimeState, DeckSnapshot, DeckView, PanelTab } from "./types";
import { DEFAULT_VOICE_SETTINGS } from "./lib/bridge";
import { READING_LABEL_MAX_CHARS, type ReadingAgent } from "./lib/reading";
import { agentSpokenName } from "./lib/agentNames";
import { questionAgentName } from "./lib/voiceQuestion";
import { PAGE_UP, PANE_AGENT_GONE, PANE_COVERED, PANE_SCROLLING_DOWN, PANE_SCROLLING_UP, PANE_TERMINAL_HIDDEN, paneScrollFailed, scrollAgentPane } from "./lib/paneScroll";
import { getTerminal } from "./lib/terminalRegistry";
import { chooseGuidePlacement, guideSignInChooser, openSubstrateSetupFromShell, SIGN_IN_KEY, substrateGuideOpen, type ClaudeSignIn, type Placement } from "./lib/substrateSetup";
import { SubstrateSetupGuide } from "./components/SubstrateSetupGuide";

/** PRD #2662 M5c — a Substrate request with no deck selected. */
const NO_DECK_FOR_SUBSTRATE = "No deck is selected, so there is no deck to set up Substrate on. Choose one in the Daemon selector first.";
/** PRD #2662 M5c — a window that cannot reach a deck's Substrate settings. */
const SUBSTRATE_UNREACHABLE = "This window cannot reach a deck's Substrate settings.";

/** The name the guide's title gives the deck it is open on. */
function substrateSetupDeckName(runtime: DeckRuntimeState, deckId: string): string | undefined {
  const entry = runtime.fleet.find((deck) => deck.connection.deckId === deckId);
  return entry ? deckName(entry.connection) : undefined;
}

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
/** PRD #1401 — a spoken scroll while one of the app's dialogs is over the pull request. */
export const PULL_REQUEST_COVERED = "Close what is in front of the pull request first.";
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

/**
 * The registry entry voice's `switch_deck` row invokes (PRD #1195 M3), whose
 * `deck_ref` value is the Deck selector's token rather than a fleet key — see
 * `VoiceDispatchTarget.deckSelection`.
 */
const SWITCH_DECK_INVOKE: keyof typeof VOICE_ACTIONS = "switchDeck";
/** Issue #1496 — the one entry whose params are the dashboard filter's facets. */
const FILTER_DASHBOARD_INVOKE: keyof typeof VOICE_ACTIONS = "filterDashboard";
const RUN_CARD_ACTION_INVOKE: keyof typeof VOICE_ACTIONS = "runCardAction";
const RUN_CARD_ACTION_BATCH_INVOKE: keyof typeof VOICE_ACTIONS = "runCardActionBatch";
const RUN_SELECTION_BATCH_INVOKE: keyof typeof VOICE_ACTIONS = "runSelectionBatch";
/** PRD #2557 — the Fleet view's button press, which takes its `card_action` param as the button's text. */
const PRESS_FLEET_CONTROL_INVOKE: keyof typeof VOICE_ACTIONS = "pressFleetControl";
/** PRD #2557 — a Fleet button's Send again, which takes its `card_action` param as the button's text. */
const SEND_FLEET_CONTROL_AGAIN_INVOKE: keyof typeof VOICE_ACTIONS = "sendFleetControlAgain";
/** Issue #2620 (PR #2639 review) — Press again on a press last seen waiting before a restart, by its words. */
const PRESS_FLEET_CONTROL_AGAIN_INVOKE: keyof typeof VOICE_ACTIONS = "pressFleetControlAgain";
/** PRD #2557 — clearing a Fleet button's unconfirmed press ("I checked …"), which takes its `card_action` param as the press's text. */
const DISMISS_FLEET_UNCERTAIN_INVOKE: keyof typeof VOICE_ACTIONS = "dismissFleetUncertain";
/** PRD #2557 — a Fleet ChoicePicker's pick, which takes its `card_action` param as the option's words. */
const PICK_FLEET_CHOICE_INVOKE: keyof typeof VOICE_ACTIONS = "pickFleetChoice";
/** PRD #2557 — a Fleet ChoicePicker's unpick, which takes its `card_action` param as the option's words. */
const UNPICK_FLEET_CHOICE_INVOKE: keyof typeof VOICE_ACTIONS = "unpickFleetChoice";
/** PRD #2557 — a Fleet ChoicePicker's clear, which takes its `card_action` param as the choice's label (or "picks"). */
const CLEAR_FLEET_CHOICE_INVOKE: keyof typeof VOICE_ACTIONS = "clearFleetChoice";
/** Issue #2616 — a Fleet view's checked reference opened, and an Item's details shown or hidden, each by the `card_action` words that name it. */
const OPEN_FLEET_REFERENCE_INVOKE: keyof typeof VOICE_ACTIONS = "openFleetReference";
const TOGGLE_FLEET_ITEM_INVOKE: keyof typeof VOICE_ACTIONS = "toggleFleetItem";
/** Issue #2616 — a message to a Fleet dispatcher, which takes the user's own words (`reply_text`, the transcript's slice) as its text. */
const MESSAGE_FLEET_DISPATCHER_INVOKE: keyof typeof VOICE_ACTIONS = "messageFleetDispatcher";
const RESTORE_FLEET_MESSAGE_INVOKE: keyof typeof VOICE_ACTIONS = "restoreFleetMessage";
const DISMISS_FLEET_MESSAGE_WARNING_INVOKE: keyof typeof VOICE_ACTIONS = "dismissFleetMessageWarning";
/** Issue #2620 — a waiting Fleet press cancelled by its `card_action` words, and a message field's Check again by the dispatcher named. */
const CANCEL_FLEET_PRESS_INVOKE: keyof typeof VOICE_ACTIONS = "cancelFleetPress";
const CHECK_FLEET_MESSAGE_AGAIN_INVOKE: keyof typeof VOICE_ACTIONS = "checkFleetMessageAgain";
/** Issue #2620 (PR #2639 review) — a message field's Send again, by the dispatcher named. */
const SEND_FLEET_MESSAGE_AGAIN_INVOKE: keyof typeof VOICE_ACTIONS = "sendFleetMessageAgain";
/* PRD #2374 decision 2026-11-24 — the card actions editor's rows that name an action by its label. */
const CARD_ACTION_EDITOR_INVOKES: readonly (keyof typeof VOICE_ACTIONS)[] = ["editCardAction", "removeCardAction"];
/*
 * PR #2491 review T1 — every entry a Card actions editor row invokes. The rows
 * run on the dashboard and over an agent's pane, but the editor is the
 * dashboard's: with no daemon on screen showing cards, the dashboard publishes
 * none of its members, and voice says why in words rather than "not wired".
 */
const CARD_ACTIONS_EDITOR_ROW_INVOKES: readonly (keyof typeof VOICE_ACTIONS)[] = [
  "openCardActionsEditor", "addCardAction", "editCardAction", "removeCardAction", "refreshCardActions", "chooseCardActionIcon",
  "askBeforeSendingCardAction", "sendCardActionWithoutAsking", "offerCardActionOnEveryCard", "offerCardActionWhenAgentsChoose",
  "showCardActionOnCard", "showCardActionOnlyInCardTab",
];
/*
 * PR #2491 review (Qodo 6) — the dashboard's card rows that run over an
 * agent's pane too: where no dashboard publishes their members, voice says so
 * in words, as for the editor's rows above, never "not wired".
 */
const DASHBOARD_CARD_ROWS: readonly (keyof typeof VOICE_ACTIONS)[] = ["nextAgentCard", "previousAgentCard", "nextNeedsYouCard", "showAgentCard", "runCardAction", "cancelCardPress"];
/** The same rows said where the dashboard is on screen but no daemon on it shows cards. */
const DASHBOARD_CARDS_NOT_SHOWN = "No daemon on the agent dashboard shows cards.";
/** The Settings sheet as `SettingsSheet` renders it, for asking the fence's stack whether anything is drawn over it. */
const SETTINGS_PANEL = "[data-testid='settings-panel']";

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
/**
 * PRD #1541 — told about every write the user makes into an agent's terminal
 * by hand, so the voice panel knows when a prompt holds words it did not type
 * ("scratch that" and a clear's Undo refuse then). Absent outside the shell,
 * where no voice panel listens.
 */
const KeyboardInput = createContext<((target: AgentTarget, data: string, sent: Promise<void>) => void) | undefined>(undefined);

/**
 * A terminal's `onTerminalInput`: the write, then — in the same tick, before
 * any of its bytes can reach the daemon — telling {@link KeyboardInput} about
 * it, with the promise that settles when it has been written.
 */
function useKeyboardInput(send: DeckRuntimeState["sendTerminalInput"]): DeckRuntimeState["sendTerminalInput"] {
  const note = useContext(KeyboardInput);
  return useCallback((target, data) => {
    const sent = send(target, data);
    note?.(target, data, sent);
    return sent;
  }, [note, send]);
}

/** One daemon process's automatic restore notice, as the restart notice shows it. */
interface AutoNotice {
  deckId: string;
  process: string;
  text: string;
  /** Audit B6: the earlier daemon processes whose stopped agents this notice accounts for, as its daemon said (`decided_runs`); `undefined` when it did not say. */
  covers?: readonly string[];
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

export function DeckShell({ runtime, initialView = { kind: "overview" } }: { runtime: DeckRuntimeState; initialView?: DeckView }) {
  /* PRD #1666 part 2 (G-fix6): the latest fleet, for binding a view to the
     incarnation of the record it opens at the moment it is asked for. */
  const fleetNow = useRef(runtime.fleet);
  fleetNow.current = runtime.fleet;
  // voice-registry-exempt: the store behind `setView`, the registry-owned setter every navigation writes through; nothing else writes it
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
  const [selfUpgradeDaemon, setSelfUpgradeDaemon] = useState<{ daemon?: UpgradeTarget }>(); // voice-registry-exempt: the newer-release dialog (issue #1635) — opened only by the rail button and the dashboard banner, and it asks before upgrading anything
  const selfUpgradeOpen = selfUpgradeDaemon !== undefined;
  const [dismissedSelfUpgrade, setDismissedSelfUpgrade] = useState<string>(); // voice-registry-exempt: which newer-release banner was dismissed — it hides a notice and opens nothing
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
  /**
   * PRD #1195 — the settings as of the LATEST render, for a voice dispatch
   * that writes them. `VoiceControlPanel` captures `dispatchVoice` when an
   * utterance BEGINS and calls it when the answer lands, so a `settings` closed
   * over by that callback is the document from before the round trip: a
   * `switch_deck` judged against it accepts an address Settings has since
   * changed, and writing from it undoes every edit made meanwhile. Read here
   * instead, as `useZoom` reads its own copy.
   *
   * No separate wait on an in-flight save is needed: `useDesktopSettings.save`
   * applies each document to its state at once and queues the disk writes in
   * order, dropping a superseded response, so the latest render already holds
   * the document the queue will end on, and a write from here queues behind it.
   */
  const latestSettings = useRef(settings);
  latestSettings.current = settings;
  /**
   * PRD #802 — the VOICE SURFACE's own half of the dispatch context.
   *
   * The voice surface is mounted
   * on **every** screen — it is this component's second child, beside the screen
   * switch — so what it publishes here is servable everywhere, which is exactly
   * what `voice_off` needs and what this shell cannot offer.
   */
  const panelVoiceContext = useRef<VoicePanelContext | undefined>(undefined);
  /** PRD #1541 — where the voice panel listens for keyboard writes ({@link KeyboardInput}). */
  const panelKeyboard = useRef<((target: AgentTarget, data: string, sent: Promise<void>) => void) | undefined>(undefined);
  const noteKeyboard = useCallback((target: AgentTarget, data: string, sent: Promise<void>) => panelKeyboard.current?.(target, data, sent), []);
  /**
   * PRD #1223 U5 — the OVERVIEW's half, published while it is mounted:
   * `closeNewAgent` while the New agent dialog is open, so `close` can close
   * that dialog rather than report "nothing to close"; `openNewAgent` while it
   * is closed; and the directory browser's three moves.
   */
  const overviewVoiceContext = useRef<VoiceOverviewPublished | undefined>(undefined);
  /* PR #2491 (2026-11-25) — the dashboard's view and Needs you only, as the overview publishes them, declared with each utterance on it. */
  const readDashboard = useCallback(() => overviewVoiceContext.current?.dashboardState?.(), []);
  /**
   * PRD #1223 — the New agent dialog's own slot: what its directory browser
   * shows, and its three moves. Created here rather than in the overview
   * because the voice surface, which declares the browser with each
   * utterance, is this shell's child and not the overview's; the overview
   * hands the slot to the dialog and serves the moves by reading it.
   */
  const newAgentVoice = useRef<NewAgentVoice | undefined>(undefined);
  const agentView = view.kind === "agent" ? view : undefined;
  /**
   * PR #2491 decision 2026-11-25 — the dashboard's cards, which the overview
   * publishes for the agent pane drawn beside it: the pane's Card tab reads
   * them from here.
   */
  // voice-registry-exempt: the channel object itself, created once and never replaced; what flows through it is the overview's cards, not a choice of the user's
  const [paneCards] = useState<PaneCardsChannel>(createPaneCardsChannel);
  const [agentStopConfirm, setAgentStopConfirm] = useState<ConfirmState & { ownerView: NonNullable<typeof agentView> }>(); // voice-registry-exempt: the confirmation confirmStopAgent (or confirmGenerateConfig) opens, not an independently opened capability
  /**
   * PRD #2662 M5b (Qodo, PR #2732) — the confirmation whose close of the
   * whole orchestration was sent. It no longer belongs to its pane: that
   * close can stop the pane's own role, and the listing then retires the
   * pane, while another role's refusal is still on its way to ask Stop
   * anyway. So it stays on the shell when its pane goes. A close of this
   * agent alone still goes with its pane, since the agent leaving is that
   * stop done. One the person cancelled, or that a newer question replaced,
   * is not this one, and the stop's answer does not bring it back.
   */
  const sentStopConfirm = useRef<ConfirmState | undefined>(undefined);
  useEffect(() => {
    setAgentStopConfirm((current) => current?.ownerView === agentView || (current !== undefined && current === sentStopConfirm.current) ? current : undefined);
  }, [agentView]);
  /** PRD #2119 — Generate config's outcome for one agent, shown in that agent's pane while it is open — and only for the process (incarnation) it was asked of. */
  const [paneConfigNotice, setPaneConfigNotice] = useState<{ deckId: string; agentId: string; incarnation?: string; message: string }>(); // voice-registry-exempt: the sentence reporting what a Generate config request did, shown in the pane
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
  // voice-registry-exempt: the view's own back, which opens nothing — the effects below call it when a pane's subject goes away, and the dispatch context's `closeAgentView` reaches it
  const closeAgent = useCallback(() => setView((current) => (current.kind === "agent" ? { kind: current.from } : current)), []);
  /**
   * PRD #802 M2 — the same close, dispatched through the action registry.
   *
   * `closeAgent` itself stays, and the split is deliberate: the two effects
   * below close the view because its SUBJECT has gone (the selected deck moved,
   * the daemon ended the agent), which is an invariant the app maintains rather
   * than an action anybody asked for. The registry is the dispatch seam for
   * things a user — or voice — does, and closing a view nobody asked to close
   * is not one of them.
   */
  const closeAgentView = useCallback(() => VOICE_ACTIONS.closeAgentView.run({ closeAgentView: closeAgent }), [closeAgent]);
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
        closeAgentView();
        return;
      }
      /* PR #2491 decision 2026-11-25 — `[`, `]` and `n` move the overview's
         pane to the previous, next or next needing-you agent, as its header's
         buttons do, but only while the keyboard is not in the terminal or a
         field: there they are the user's typing, and reach the agent. */
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const step = event.key === "[" ? "previousAgentCard" : event.key === "]" ? "nextAgentCard" : event.key === "n" ? "nextNeedsYouCard" : undefined;
      if (!step) return;
      const focused = document.activeElement;
      if (focused instanceof Element && focused.closest(".agent-terminal-stack, .xterm, input, textarea, select, [contenteditable='true']")) return;
      const cards = paneCards.get();
      if (!cards?.shownFor(agentView.deckId)) return;
      event.preventDefault();
      VOICE_ACTIONS[step].run(cards.controls);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [agentView, closeAgentView, paneCards]);
  /**
   * Issue #1197 — the one rail, and the overlays it shows as open. Held here
   * because this is the only component mounted for every view.
   */
  const screen: RailScreen = "overview";
  const { open: overlaysOpen, setOverlay, closeOverlays } = useShellOverlays();
  const railContext = useMemo<RailContext>(() => ({
    navigate: setView,
    openOverlay: (overlay) => setOverlay(overlay, true),
    closeOverlays: () => closeOverlays(),
  }), [closeOverlays, setOverlay]);
  /**
   * Issue #2663 — Add a deck opens over whichever screen is up, as Settings
   * does, so finishing or cancelling it returns to that screen. The
   * Dashboard's Add a deck button, the Daemon selector's entry and voice's
   * `add_daemon` all reach it through `VOICE_ACTIONS.addDaemon`.
   */
  // voice-registry-exempt: the agent voice's `add_deck_with_agent` named for Add a deck, written only by the two openers below, which the registry's `addDaemon` and `addDeckWithAgent` reach
  const [addDeckAgent, setAddDeckAgent] = useState<string | undefined>(undefined);
  const openAddDaemon = useCallback(() => {
    setAddDeckAgent(undefined);
    // voice-registry-exempt: this IS the dispatch context's `openAddDaemon`, which every control reaches through `VOICE_ACTIONS.addDaemon`
    setOverlay("addDaemon", true);
  }, [setOverlay]);
  const closeAddDaemon = useCallback(() => setOverlay("addDaemon", false), [setOverlay]);
  /* Reported 2026-12-07 — once the agent Add a deck started is running, its
     pane opens over the screen the dialog was on, with the keyboard in its
     terminal, as New agent leaves the agent it started (issue #2685). */
  const openAddDeckAgent = useCallback((target: AddDeckStarted) => {
    setOverlay("addDaemon", false);
    VOICE_ACTIONS.openAgent.run(railContext, { ...target, from: "overview" });
  }, [railContext, setOverlay]);
  /* Issue #2663 — voice's `add_deck_with_agent`: Add a deck, told which agent
     the user named. An open dialog takes the name itself, through the
     handler it registers here: it starts that agent from its picker, and
     refuses only while an agent is starting. */
  const addDeckOpen = overlaysOpen.addDaemon ?? false;
  const addDeckVoiceRequests: AddDeckVoiceRequests = useRef(undefined);
  const openAddDeckWithAgent = useCallback((agent: string): string | undefined => {
    const openDialog = addDeckVoiceRequests.current;
    if (openDialog) return openDialog(agent);
    if (addDeckOpen) return "Add a deck is still opening; say it again in a moment.";
    setAddDeckAgent(agent);
    // voice-registry-exempt: this IS the dispatch context's `openAddDeckWithAgent`, which voice reaches through `VOICE_ACTIONS.addDeckWithAgent`
    setOverlay("addDaemon", true);
    return undefined;
  }, [addDeckOpen, setOverlay]);
  /**
   * `Escape` closes Settings over the overview. With a dialog open over
   * Settings (the Set up Substrate guide it opened), it closes that dialog
   * instead and leaves Settings open: the dialog takes its own `Escape` while
   * it has focus, and this reaches it when focus is on the page.
   */
  const overviewSettingsOpen = Boolean(overlaysOpen.settings);
  useEffect(() => {
    if (!overviewSettingsOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (overlayAbove(document.querySelector(SETTINGS_PANEL))) topmostOverlayClose()?.();
      else setOverlay("settings", false);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [overviewSettingsOpen, setOverlay]);
  const selectedDeckId = runtime.snapshot.connection.deckId;
  /*
    PRD #2662 M5c — the Set up Substrate… guide on the selected deck, for
    voice's `open_substrate_setup` (New agent and the Substrate section open
    it on the deck each shows, themselves), and `set_default_placement`,
    which saves that deck's `default_runs_in`, or chooses in an open guide.
  */
  // voice-registry-exempt: the deck the shell's Set up Substrate guide is open on, written only by `openSubstrateSetup` below, which the registry's `openSubstrateSetup` reaches, and by the guide's own close
  const [substrateSetupDeck, setSubstrateSetupDeck] = useState<string | undefined>(undefined);
  const substrateApi = runtime.substrate;
  /* An open New agent or Settings → Substrate opens its own guide, on the
     deck it shows (review R1-1); with neither open, the shell's guide opens on
     the selected deck. */
  const openSubstrateSetup = useCallback((): string | undefined => openSubstrateSetupFromShell(() => {
    if (!substrateApi) return SUBSTRATE_UNREACHABLE;
    if (!selectedDeckId) return NO_DECK_FOR_SUBSTRATE;
    setSubstrateSetupDeck(selectedDeckId);
    return undefined;
  }), [selectedDeckId, substrateApi]);
  const setDefaultPlacement = useCallback((place: Placement): string | undefined => {
    if (substrateGuideOpen()) return chooseGuidePlacement(place);
    if (!substrateApi) return SUBSTRATE_UNREACHABLE;
    if (!selectedDeckId) return NO_DECK_FOR_SUBSTRATE;
    void substrateApi.set(selectedDeckId, "default_runs_in", place).then(
      (reply) => {
        if (reply.state !== "answered") panelVoiceContext.current?.reportRefused?.(reply.message);
      },
      (cause: unknown) => panelVoiceContext.current?.reportRefused?.(cause instanceof Error ? cause.message : String(cause)),
    );
    return undefined;
  }, [selectedDeckId, substrateApi]);
  /* PRD #2662 MD1 — `set_claude_sign_in`: how Claude Code agents in Substrate
     sign in, chosen in an open guide, else saved as the selected deck's
     `claude_sign_in`. */
  const setClaudeSignIn = useCallback((method: ClaudeSignIn): string | undefined => {
    const inGuide = guideSignInChooser();
    if (inGuide) return inGuide(method);
    if (!substrateApi) return SUBSTRATE_UNREACHABLE;
    if (!selectedDeckId) return NO_DECK_FOR_SUBSTRATE;
    void substrateApi.set(selectedDeckId, SIGN_IN_KEY, method).then(
      (reply) => {
        if (reply.state !== "answered") panelVoiceContext.current?.reportRefused?.(reply.message);
      },
      (cause: unknown) => panelVoiceContext.current?.reportRefused?.(cause instanceof Error ? cause.message : String(cause)),
    );
    return undefined;
  }, [selectedDeckId, substrateApi]);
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
    // voice-registry-exempt: an invariant, not a control — it binds the view already open to the incarnation of the record it shows, and opens nothing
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
  const liveAutoNotices = interruptedWork
    ? Object.entries(interruptedWork.decks).flatMap(([deckId, deck]) => {
      const auto = deck.list?.auto_restore;
      if (auto === undefined || auto.process !== deck.instance) return [];
      const text = autoRestoreNotice(auto);
      return text === undefined ? [] : [{ deckId, process: deck.instance, text, covers: auto.decided_runs }];
    })
    : [];
  /*
    PR #2646 review (Greptile P2) — each daemon process's notice stays until
    the person dismisses it: the last words its listing gave are kept when
    that listing goes away (the deck disconnects or is removed, its list
    empties or cannot be read, or interrupted work is not supported), and
    when a replacement daemon raises its own. While the listing is there,
    the notice follows it, so a running restore's progress updates. The
    TUI keeps one notice per daemon process the same way.
  */
  const liveAutoKey = JSON.stringify(liveAutoNotices);
  const [keptAuto, setKeptAuto] = useState<readonly AutoNotice[]>([]); // voice-registry-exempt: the automatic restore notices already shown, kept until dismissed when their listing goes away
  useEffect(() => {
    const live: AutoNotice[] = JSON.parse(liveAutoKey);
    if (live.length > 0) setKeptAuto((kept) => mergeAutoNotices(kept, live));
  }, [liveAutoKey]);
  const autoNotices = mergeAutoNotices(keptAuto, liveAutoNotices);
  const [dismissedAuto, setDismissedAuto] = useState<ReadonlySet<string>>(new Set()); // voice-registry-exempt: which daemon processes' automatic restore notice the person dismissed
  const shownAuto = autoNotices.filter((notice) => !dismissedAuto.has(notice.process));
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
  const supersededBy = (notice: AutoNotice) => (stopped: RestartOf) =>
    stopped.deckId === notice.deckId && stopped.from !== undefined && stopped.from !== notice.process && (notice.covers?.includes(stopped.from) ?? false);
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
  const [starNotice, setStarNotice] = useState<string>(); // voice-registry-exempt: Star's sentence in the toast, reporting what the reminder's choice did
  const star = useStarPrompt(runtime, setStarNotice);
  const dismissStarNotice = useCallback(() => setStarNotice(undefined), []);
  /**
   * PRD #211 — the Antigravity experimental notice, shown after a New agent
   * start of Antigravity, on the first and then every hundredth such start
   * of either client. Open issues' sentence, or why the notice's state file
   * could not be read or saved (said once), goes in a toast slot of its own,
   * whose close button names the notice rather than the star reminder.
   */
  const [antigravityToast, setAntigravityToast] = useState<string>(); // voice-registry-exempt: the Antigravity notice's sentence in the toast, reporting what its choice did
  const antigravityNotice = useAntigravityNotice(runtime, setAntigravityToast);
  const dismissAntigravityToast = useCallback(() => setAntigravityToast(undefined), []);
  /**
   * Issue #2330 — what the review a deck asked for left behind: approved (and
   * who will start it), declined, or answered elsewhere. The shell's, because
   * that review comes up over whichever screen is up.
   */
  const [trustNotice, setTrustNotice] = useState<TrustRequestNotice>(); // voice-registry-exempt: the sentence an in-deck approval request's review leaves in the toast, reporting what its answer did
  const dismissTrustNotice = useCallback(() => setTrustNotice(undefined), []);
  const [newAgentOpen, setNewAgentOpen] = useState(false); // voice-registry-exempt: whether the overview's New agent dialog is open, reported by the overview so the star reminder waits behind it; it opens nothing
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
  // voice-registry-exempt: which open view was last shown as a card-backed pane, so it is kept while its daemon is not answering; an invariant, not a control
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
   * PR #1451 (Qodo) — the tab the open pane is showing, reported by whichever
   * screen draws it, the way `confirmationOpen` is. A pane that is not showing
   * its terminal is one whose prompt the user cannot see, so the voice panel
   * types and sends nothing into it: typing mode ends, and does not start.
   */
  // voice-registry-exempt: a mirror of the open pane's own tab, written only by the screen's report so the voice panel can see it; it switches nothing
  const [paneTab, setPaneTab] = useState<PanelTab>("terminal");
  /**
   * PR #2491 decision 2026-11-26 — the tab the overview's agent pane shows,
   * for this opening only (`ofView` is the view it was chosen in). Every way
   * into an agent opens on Terminal, apart from the two that ask for the card
   * itself (`cardTab` on the view: a card's `+N`, voice's "show the coder's
   * card") and the ended pane, which has no terminal and opens on Card. A
   * choice is never carried to the next opening, nor stored: the next opening
   * of any agent, the same one included, starts again. Switching tabs never
   * resizes the terminal, which stays mounted under the Card tab.
   */
  // voice-registry-exempt: the open pane's tab, written by its tab strip and by `choosePaneTab` (the registry's showCardTab / showTerminalTab), forgotten on every navigation
  const [paneTabChoice, setPaneTabChoice] = useState<{ ofView: DeckView; tab: PanelTab }>();
  const overviewPaneTab: PanelTab = agentView === undefined ? "terminal"
    : paneTabChoice?.ofView === view ? paneTabChoice.tab
    : agentView.cardTab === true || cardBackedPane ? "card" : "terminal";
  const changePaneTab = useCallback((tab: PanelTab) => setPaneTabChoice({ ofView: view, tab }), [view]);
  /**
   * Voice's switch between the open pane's Card and Terminal tabs. Defined
   * after `cardBackedPane`, because the ended pane has the Card tab too.
   * `paneTab` is the tab the open pane reports it shows, so "close the card"
   * with no card showing — another tab shown, or a pane with no Card tab —
   * says so and changes nothing (PR #2491 review, Qodo 12).
   */
  const choosePaneTab = useCallback((tab: "card" | "terminal"): string | undefined => {
    if (!agentView) return "No agent's pane is open.";
    if (tab === "terminal") {
      if (paneTab !== "card") return "No card is showing.";
    } else if (!cardBackedPane && !(paneCards.get()?.shownFor(agentView.deckId))) {
      return "This agent's daemon shows no cards.";
    }
    setPaneTabChoice({ ofView: view, tab });
    return undefined;
  }, [agentView, cardBackedPane, paneCards, paneTab, view]);
  useEffect(() => {
    if (!paneAgentRetired) return;
    // voice-registry-exempt: the stopped subject disappeared; retiring its view is an invariant, not another control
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
     failure's sentence, so voice reports what it asked. */
  // voice-registry-exempt: a report of what the page did not do, written by the entries that asked it, and not something anybody opens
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
    // voice-registry-exempt: the host has already closed the page (Close, Escape, voice's "close", the hand-off, or the page's own Escape), and this only forgets it
    setPrBrowser((open) => (open?.opened === opened ? undefined : open));
    // voice-registry-exempt: a switch the closed frame was waiting on, forgotten with it
    setPrBrowserRequest((pending) => (pending?.opened === opened ? undefined : pending));
  }, []);
  /**
   * The toolbar's Close, `Escape`, voice's "close", and the browser's subject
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
      // voice-registry-exempt: the switch `openPullRequest` asked for has settled, and is no longer waiting
      setPrBrowserRequest((pending) => (pending === request ? undefined : pending));
      // voice-registry-exempt: the toolbar follows the page the host now shows; the switch itself was asked through `openPullRequest`
      if (failed === undefined) setPrBrowser((open) => (open?.opened === request.opened ? request : open));
    });
  }, [onPrBrowserPage]);
  const openPullRequest = useCallback((target: { deckId: string; agentId: string }) => VOICE_ACTIONS.openPullRequest.run(pullRequestContext, target), [pullRequestContext]);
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
  /**
   * PRD #1260 — the pane on screen as the voice panel's dictation mode sees
   * it: whose it is, what the deck calls it, and why it cannot take input if
   * it cannot. `undefined` whenever no pane is RENDERED, which is the same
   * condition each screen draws it on — so a pane that went away for any
   * reason ends the mode, and the mode never follows the user to another.
   *
   * `spawnedAtMs` tells a same-id replacement apart, which the ids cannot.
   *
   * Writability is what this app already holds about the pane's agent
   * (`terminalInputState`: its lease, its status, the last delivery verdict),
   * plus the deck having a live link at all; nothing is sent to find out.
   */
  const paneShownAgent = paneDeck && !paneAgentReplaced ? paneAgentShown : undefined;
  const paneInput = agentView && paneShownAgent ? terminalInputState(paneShownAgent) : undefined;
  const voicePane = useMemo<VoicePane | undefined>(() => (agentView && paneShownAgent && paneInput
    ? {
      deckId: agentView.deckId,
      agentId: agentView.agentId,
      label: paneShownAgent.displayName,
      /* The agent's incarnation: a daemon can replace an agent under the same
         deck and agent id, and the mode must not survive that (#1260 review). */
      spawnedAtMs: paneShownAgent.spawnedAtMs,
      inputBlocked: paneInput.readOnly
        ? (paneInput.notice ?? "its terminal cannot take input.")
        : (!paneDeckAttachable || heldPaneAgent ? "its daemon is not answering." : undefined),
      /* The pull request browser is drawn over the pane, so its prompt is
         not on screen either (PRD #1401). */
      terminalHidden: paneTab !== "terminal" || prBrowser !== undefined || undefined,
      /* PRD #1541 — the agent's type, turn and the deck's prompt keys, for
         the interrupt / clear / scratch commands. */
      ...voicePaneAgent(paneShownAgent),
      /* PRD #1631 — the question the agent is waiting on, which voice answers
         from this pane, and only from this pane (decision 9). */
      question: paneShownAgent.pendingQuestion,
      /* PRD #1666 part 3 (Q35) — why the deck holds what was typed into the
         pane, beside a queued answer, and what became of held answers. */
      ...(paneShownAgent.inputHeld ? { inputHeld: paneShownAgent.inputHeld } : {}),
      ...(paneShownAgent.answerSettlements ? { answerSettlements: paneShownAgent.answerSettlements } : {}),
      /* Issue #1668 — sentences about that question name the agent as
         Reading does: an orchestration agent by its run's title too. */
      questionLabel: questionAgentName(paneShownAgent),
      /* PRD #1666 part 2 — the daemon process that listed the agent, so an
         answer reaches that process or nothing. */
      ...(paneShownAgent.incarnation ? { incarnation: paneShownAgent.incarnation } : {}),
    }
    : undefined), [agentView, heldPaneAgent, paneDeckAttachable, paneInput, paneShownAgent, paneTab, prBrowser]);
  /**
   * PRD #1260 — a D5 confirmation open on whichever screen is mounted, which
   * outranks dictation. The overview reports its own here, and reports `false`
   * as it unmounts.
   */
  // voice-registry-exempt: a mirror of the mounted screen's own confirmation state, written only by its report so the voice panel can see it; it opens nothing
  const [screenConfirmationOpen, setConfirmationOpen] = useState(false);
  /**
   * Issue #1636 — the Upgrade dialog the app opens on its own when the local
   * daemon runs an older release than this app. The shell's, not a screen's:
   * it belongs to whichever screen is up, and counts as a confirmation for the
   * voice gate because it can ask whether to stop agents.
   */
  const localUpgrade = useLocalUpgradeAtStart(runtime);
  const confirmationOpen = screenConfirmationOpen || localUpgrade.target !== undefined || agentStopConfirm !== undefined;
  const confirmPaneStop = useCallback((target: VoiceDispatchTarget): string | undefined => {
    if (confirmationOpen) return CONFIRMATION_ALREADY_OPEN;
    if (overlayAbove(document.querySelector(".agent-pane-overlay"))) return "Close what is open over the agent first. Nothing was closed.";
    if (!agentView || !paneAgent || !paneDeckAttachable || !paneDeck || target.deckId !== agentView.deckId || target.agentId !== agentView.agentId) return STOP_TARGET_GONE;
    if ("incarnation" in target && !sameIncarnation(target.incarnation, paneAgent.incarnation)) return STOP_TARGET_RESTARTED;
    // voice-registry-exempt: a confirmed stop succeeded; retire that subject's view without dismissing a newer pane
    const stopped = () => setView((current) => current === agentView ? { kind: "overview" } : current);
    const overviewAgent = toOverviewAgent(paneAgent);
    // Issue #2436: a role of an orchestration is also offered closing the whole orchestration.
    const question = stopAgentConfirmation(overviewAgent, paneDeck.connection, runtime.runAction, stopped, runtime.previewWorktreeClose, orchestrationOf(overviewAgent, paneDeck.agents.map(toOverviewAgent)));
    // PRD #2662 M5b (review RQ2-1): the dialog reads the action's outcome, so
    // a close refused for work it would lose asks Stop anyway here as on the
    // dashboard; that next close is tracked the same way.
    const opened: { confirm?: ConfirmState } = {};
    const tracked = (stop: ConfirmAction, team = false): ConfirmAction => async (choice: ConfirmChoice) => {
      const attempt = { view: agentView };
      stoppingAttempt.current = attempt;
      if (team) sentStopConfirm.current = opened.confirm;
      try {
        const outcome = await stop(choice);
        return outcome && "again" in outcome ? { again: { ...outcome.again, action: tracked(outcome.again.action, team) } } : outcome;
      } finally { if (stoppingAttempt.current === attempt) stoppingAttempt.current = undefined; }
    };
    // Issue #2436: closing the whole orchestration is a stop of this agent too, tracked the same way.
    const confirm = { ...question, ownerView: agentView, action: tracked(question.action), ...(question.alternative ? { alternative: { ...question.alternative, action: tracked(question.alternative.action, true) } } : {}) };
    opened.confirm = confirm;
    setAgentStopConfirm(confirm);
    return undefined;
  }, [agentView, confirmationOpen, paneAgent, paneDeck, paneDeckAttachable, runtime.runAction]);
  const agentStopContext = agentView && paneDeckAttachable && paneAgent ? {
    confirmStopAgent: confirmPaneStop,
    reportRefused: (sentence: string) => panelVoiceContext.current?.reportRefused?.(sentence),
  } : undefined;
  /*
    PRD #2119 — Generate config for the agent in the open pane: the pane's own
    control and `generate_config` said on the agent screen open the same
    neutral Yes/No question the dashboard row opens, in the pane's confirmation
    slot. Its outcome is shown IN the pane, the one surface on screen that is
    not fenced behind it, and stays while that agent's pane is open.
  */
  const generateConfig = runtime.generateConfig;
  const confirmPaneGenerate = useCallback((target: VoiceDispatchTarget): string | undefined => {
    if (confirmationOpen) return GENERATE_CONFIRMATION_ALREADY_OPEN;
    if (overlayAbove(document.querySelector(".agent-pane-overlay"))) return "Close what is open over the agent first. Nothing was sent.";
    if (!agentView || !paneAgent || !paneDeckAttachable || !generateConfig) return GENERATE_TARGET_GONE;
    if (target.deckId !== agentView.deckId || target.agentId !== agentView.agentId) {
      /* Another agent named in a pane: like a named stop there, it gets the
         pane's own phrase rather than a confirmation for someone not on
         screen. Only an agent truly gone keeps the gone refusal. */
      const present = fleetNow.current.some((deck) => deck.connection.deckId === target.deckId && deck.agents.some((agent) => agent.id === target.agentId));
      return present ? GENERATE_FOR_THIS_AGENT : GENERATE_TARGET_GONE;
    }
    if ("incarnation" in target && !sameIncarnation(target.incarnation, paneAgent.incarnation)) return GENERATE_TARGET_RESTARTED;
    if (!paneAgent.paneId) return GENERATE_CONFIG_NO_PANE;
    const subject = { deckId: agentView.deckId, agentId: agentView.agentId, ...(paneAgent.incarnation ? { incarnation: paneAgent.incarnation } : {}) };
    setPaneConfigNotice(undefined);
    const question = generateConfigConfirmation(toOverviewAgent(paneAgent), paneAgent.paneId, generateConfig, (result) => setPaneConfigNotice({ ...subject, message: result.message }));
    setAgentStopConfirm({ ...question, ownerView: agentView });
    return undefined;
  }, [agentView, confirmationOpen, generateConfig, paneAgent, paneDeckAttachable]);
  const agentGenerateContext = agentView && paneDeckAttachable && paneAgent && generateConfig ? {
    confirmGenerateConfig: confirmPaneGenerate,
    reportRefused: (sentence: string) => panelVoiceContext.current?.reportRefused?.(sentence),
  } : undefined;
  const paneGenerateConfig = agentView ? {
    ...(agentGenerateContext ? { context: agentGenerateContext } : {}),
    ...(paneConfigNotice && paneAgent && paneConfigNotice.deckId === agentView.deckId && paneConfigNotice.agentId === agentView.agentId && sameIncarnation(paneConfigNotice.incarnation, paneAgent.incarnation) ? { notice: paneConfigNotice.message } : {}),
  } : undefined;
  /* The overview's row sent the request and opened this agent's pane: say so in the pane, for the process it was sent to. */
  const configRequestSent = useCallback((target: { deckId: string; agentId: string; incarnation?: string }, message: string) => setPaneConfigNotice({ ...target, message }), []);

  /**
   * PRD #1497 decisions 1–3 of 2026-10-09 — reading: the Settings switch, and
   * while it is on, every agent on the deck being viewed (every observed deck
   * under All Decks). The voice panel reads them, on any screen, and narrows
   * what is spoken to one agent while that agent's pane is open (issue
   * #1667). Each is labelled as a sentence about it names it: an
   * orchestration agent by the run's title and its name. Handed over
   * only once the settings are loaded, so the document being read is not
   * taken for the switch being turned.
   */
  const voiceSettings = settings.settings.voice ?? DEFAULT_VOICE_SETTINGS;
  const readingSwitch = useMemo(() => ({
    on: voiceSettings.reading === "on",
    noticeShown: voiceSettings.reading_notice === "shown",
    endpoint: voiceSettings.intent.endpoint,
  }), [voiceSettings.intent.endpoint, voiceSettings.reading, voiceSettings.reading_notice]);
  const allDecksSelected = runtime.snapshot.allDecks === true;
  const readingAgents = useMemo<ReadingAgent[]>(() => runtime.fleet
    .filter((deck) => allDecksSelected || deck.connection.deckId === selectedDeckId)
    .flatMap((deck) => {
      const deckId = deck.connection.deckId;
      if (deckId === undefined) return [];
      return deck.agents.map((agent) => ({ deckId, agentId: agent.id, label: agentSpokenName(agent, READING_LABEL_MAX_CHARS), incarnation: agent.spawnedAtMs, ...(agent.incarnation ? { deckProcess: agent.incarnation } : {}) }));
    }), [allDecksSelected, runtime.fleet, selectedDeckId]);
  /* Audit A7 — the decks being viewed, so what was still to be said about a
     deck the user moved away from is dropped. Joined into one string so the
     list keeps its identity while the fleet's other fields change. */
  const readingDeckKey = (allDecksSelected
    ? runtime.fleet.flatMap((deck) => (deck.connection.deckId === undefined ? [] : [deck.connection.deckId]))
    : selectedDeckId === undefined ? [] : [selectedDeckId]
  ).join("\u0000");
  const readingDecks = useMemo(() => (readingDeckKey === "" ? [] : readingDeckKey.split("\u0000")), [readingDeckKey]);
  /* Decision 2 — "reading on" / "reading off" flip the switch through the
     same save as Settings' own row, so turning it off revokes what is in
     flight in exactly the same way. */
  const saveSettings = settings.save;
  const shownSettings = settings.settings;
  const shownSettingsRef = useRef(shownSettings);
  shownSettingsRef.current = shownSettings;
  const switchReading = useCallback((on: boolean) => {
    const current = shownSettingsRef.current;
    const voice = current.voice ?? DEFAULT_VOICE_SETTINGS;
    void saveSettings({ ...current, voice: { ...voice, reading: on ? "on" : "off" } });
  }, [saveSettings]);
  const readingNoticeShown = useCallback(() => {
    const current = shownSettingsRef.current;
    const voice = current.voice ?? DEFAULT_VOICE_SETTINGS;
    if (voice.reading_notice === "shown") return;
    void saveSettings({ ...current, voice: { ...voice, reading_notice: "shown" } });
  }, [saveSettings]);
  /** PR #1451, round 3 — whether voice is on, shared with the lists that render differently while it is. */
  // voice-registry-exempt: a mirror of the voice panel's own toggle, written only by its report so lists can render for it; voice itself is turned on by the panel's button
  const [voiceOn, setVoiceOn] = useState(false);
  /* PR #1451 round 3 — whether the numbered choice is open, so lists hide their numbers under it. */
  // voice-registry-exempt: a mirror of the voice panel's numbered choice, written only by its report so lists can hide their numbers under it; the choice itself is the panel's
  const [choiceOpen, setChoiceOpen] = useState(false);
  /**
   * PRD #802 M6 — run one resolved voice command, and answer with how to undo it.
   *
   * # It dispatches through the registry, and that is the design's central rule
   *
   * `dispatchVoiceAction` looks the outcome's `invoke` up in `VOICE_ACTIONS` and
   * calls the same `run` the rail button and the palette item call, so the
   * pipeline's step 5 — *hand the resolved action to the existing handler* — is
   * literally true. Voice gets no execution path of its own, and there is no
   * `switch` over action ids here: a switch would be a second list of the ids and
   * would be *implementation* a new command has to edit — which is what PRD
   * #802's criterion forbids. Adding a command costs a row in `commands.toml` and
   * the classification flip in `voiceActions.ts`; the rest of what M8 measured is
   * test assertions pinning the shipped row set by value.
   *
   * # The context is the shell's two plus what the mounted surfaces publish,
   * and a dispatch the host cannot serve is REFUSED rather than attempted
   *
   * `navigate` and `closeAgentView` are the two the SHELL owns, and they are
   * always there. With nothing else published the context is the two alone.
   * That is not a silent narrowing: `dispatchVoiceAction` checks each entry's
   * declared `needs` first and answers `false`, which becomes `undefined` here
   * and `NOTHING_DISPATCHED` in the report. The alternative was what M6 shipped —
   * `TypeError: context.openOverlay is not a function`, rendered at the user.
   *
   * # The undo is a view, captured before the command runs — and OFFERED only
   * where one moved
   *
   * *Undo* here means "put the screen back". The destination is read off `view`
   * at dispatch time rather than popped from a stack, which is the same choice
   * `closeAgent` makes one screen up, and for the same reason: there is no
   * history to be wrong about.
   *
   * **Not every command is a navigation any more.** `open_settings` puts an
   * overlay over the screen and leaves the view exactly where it was, so a
   * `setView(previous)` for it restores a screen nothing left and the button
   * would sit there doing visibly nothing — an affordance lying about what it
   * reverses. So the navigation is OBSERVED rather than declared: the two
   * view-moving members are wrapped here, and the Undo is offered only if one of
   * them was actually called. That needs no new list beside the registry, and it
   * uses a distinction `VoiceControlPanel.onDispatch` already draws — an object
   * with no `undo` means *it ran and there is nothing to reverse*, which is not
   * the same answer as `undefined`.
   *
   * What an overlay's real undo would be — closing that overlay — is a reverse
   * for each entry rather than one for the shell, and nothing in this slice
   * needs it.
   *
   * **The `aimed` flag that used to sit beside `moved` is gone with the
   * dictation MODE it was about.** Aiming the microphone at an agent moved the
   * screen as well, so an Undo beside it would have restored the previous
   * screen while voice stayed pointed at the agent — an affordance lying about
   * what it reverses. Dictation no longer moves anything or leaves anything
   * aimed: it types one utterance into the pane that is already open, so there
   * is no navigation to observe and nothing for the flag to suppress.
   */
  /**
   * PR #1451 round 3, change 4 — the lists on screen split into pages, by
   * layer (`useVoicePages`). "next page" turns the dialog layer's while the
   * dialog layer declares anything — the New agent dialog, the open Daemon
   * selector — and the screen's otherwise, so a page hidden behind a dialog
   * is never turned.
   */
  const pagerLayers = useRef<Partial<Record<NumberedLayer, VoicePager>>>({});
  const paging = useMemo<VoicePaging>(() => ({
    publish: (layer, pager) => { pagerLayers.current[layer] = pager; },
  }), []);
  /* Whether a dialog over the screen declares a numbered or paged list. */
  const dialogLayerUp = useCallback(() => numberedLayers.current.dialog !== undefined || pagerLayers.current.dialog !== undefined, []);
  const readPager = useCallback((): VoicePager | undefined => (
    dialogLayerUp() ? pagerLayers.current.dialog : pagerLayers.current.screen
  ), [dialogLayerUp]);
  const dispatchVoice = useCallback((outcome: Extract<VoiceOutcomeDto, { kind: "dispatch" }>, declaredDirectories?: VoiceDirectoriesDto, declaredNewAgent?: VoiceNewAgentDto, declaredTrustReview?: string, declaredAgentPermission?: string) => {
    const previous = view;
    /*
      One target for every entry, built from the outcome's own resolved params —
      an entry reads the members it declared and ignores the rest. The agent id
      is the `value` Rust resolved against live state, never the `spoken` word.

      `deckId` falls back to the empty string only where the selected deck has no
      identity, which is a state no dispatch can reach: an unidentified deck is a
      deck that answered no `ListAgents`, so it reported no agents, so an
      `agent_ref` param resolved to nothing and the outcome was `param_unresolved`
      rather than this.
    */
    const agent = outcome.params.find((param) => param.kind === "agent_ref");
    /* PRD #802 D6, rebuilt — the words to TYPE, resolved Rust-side from the
       transcript. `value` rather than `spoken`: `spoken` is the boundary the
       model marked, and `value` is what this app resolved that boundary to in
       its own transcript. The model's string never reaches a terminal. */
    const dictated = outcome.params.find((param) => param.kind === "spoken_prefix");
    /* PRD #1223 — the deck a `deck_ref` resolved to, against the observed
       fleet, Rust-side. Its own member rather than `deckId`, which falls back
       to the selected deck below and so cannot say "the user named none". */
    const namedDeck = outcome.params.find((param) => param.kind === "deck_ref");
    /* PRD #1223 — the child a `dir_ref` resolved to, against the browser's
       children on screen: its `value` is the deck's own path for it. */
    const namedDirectory = outcome.params.find((param) => param.kind === "dir_ref");
    /* PR #1451 round 3, change 5 — the Filter box's text, which Rust accepted
       only because the user said it. */
    const filterText = outcome.params.find((param) => param.kind === "filter_text");
    /* PR #1451 round 4, D8 — the Command field's text: the transcript's words,
       which Rust accepted only because the model's command is among them. */
    const commandText = outcome.params.find((param) => param.kind === "command_text");
    /* PRD #1223 — the Mode chip and the agent entry a `mode_ref` and an
       `agent_type_ref` resolved to, against the form AS DECLARED: `value` is
       the id the dialog selects by. */
    const namedMode = outcome.params.find((param) => param.kind === "mode_ref");
    const namedAgentType = outcome.params.find((param) => param.kind === "agent_type_ref");
    const declaredForm = declaredNewAgent?.form;
    /* PRD #1223 — the orchestration card an `orchestration_ref` resolved to,
       named by one member's agent id on the selected deck, whose agents Rust
       resolved it against. */
    const namedOrchestration = outcome.params.find((param) => param.kind === "orchestration_ref");
    /* PRD #2374 — the cards' two closed sets, resolved Rust-side: the view
       (`table` or `cards`) and the Needs you filter (`on` or `off`). */
    const namedOverviewMode = outcome.params.find((param) => param.kind === "overview_mode");
    const namedSleepDelay = outcome.params.find((param) => param.kind === "sleep_delay");
    const namedNeedsYouFilter = outcome.params.find((param) => param.kind === "needs_you_filter");
    /* PRD #2374 — a card action's label and a reply's words. The crate sends
       them as their own kinds (`card_action`, held to the transcript like the
       Filter box's text, and `reply_text`, the transcript's own slice like the
       Command field's), not as `filter_text` / `command_text`. */
    const namedCardAction = outcome.params.find((param) => param.kind === "card_action");
    /* Issue #2616 — a message's words, the transcript's own slice. */
    const messageText = outcome.params.find((param) => param.kind === "reply_text");
    const target: VoiceDispatchTarget = {
      /* The dictation pair targets the pane on SCREEN — its row declares no
         agent param and is `screens = ["agent"]`, so `agentView` is defined
         whenever one of them dispatches. The `agent_ref` value still wins where
         a row resolved one, which is every row that takes an agent. */
      /* A numbered dashboard row names its own deck (PR #1451 round 3): the
         rows span every deck, where a resolved agent is the selected deck's. */
      deckId: agent ? (agent.deckId ?? selectedDeckId ?? "") : (agentView?.deckId ?? selectedDeckId ?? ""),
      agentId: agent?.value ?? agentView?.agentId ?? "",
      /* PRD #1666 part 2 (G-fix6): the open pane's own target keeps the
         incarnation the view was opened on. G-fix7: a resolved `agent_ref`
         carries the process the voice panel bound it to when the utterance
         was declared (`bindAgentParams`), so the view it opens, the stop it
         confirms and the pane it types into refuse a restarted deck's agent
         under the same id. */
      ...(agent ? ("incarnation" in agent ? { incarnation: agent.incarnation } : {}) : agentView && viewBound(agentView) ? { incarnation: agentView.incarnation } : {}),
      from: "overview",
      /* What the DECK calls it, which is what Rust resolved the spoken words
         against — never the spoken words themselves. A surface that named the
         agent the way the user said it would confirm the mishearing rather
         than expose it. */
      /* With no `agent_ref` to resolve, the pane's OWN agent supplies it — the
         countdown line has to name the agent the way the screen does, and an
         id where a display name belongs is exactly where a user would fail to
         notice they were typing into the wrong one. */
      agentLabel: agent?.label ?? paneAgent?.displayName,
      text: dictated?.value,
      ...(outcome.thenSubmit ? { thenSubmit: true } : {}),
      agentViewOpen: agentView !== undefined,
      ...(namedDeck
        ? (outcome.invoke === SWITCH_DECK_INVOKE
          ? { deckSelection: namedDeck.value, ...(namedDeck.deckIdentity ? { deckIdentity: namedDeck.deckIdentity } : {}) }
          : { preselectDeckId: namedDeck.value })
        : {}),
      ...(namedDirectory ? { directoryPath: namedDirectory.value } : {}),
      ...(filterText ? { filterText: filterText.value } : {}),
      ...(commandText ? { commandText: commandText.value } : {}),
      ...(saysCommand(outcome.transcript) ? { saysCommand: true } : {}),
      /* What the utterance was judged against, so a directory move can refuse
         a browser that has moved on since (see the member's own comment). */
      ...(declaredDirectories ? { declaredDirectories: { deckId: declaredDirectories.deckId, path: declaredDirectories.path } } : {}),
      ...(namedMode ? { modeId: namedMode.value } : {}),
      ...(namedAgentType ? { agentTypeId: namedAgentType.value } : {}),
      ...(declaredForm ? { declaredForm: { deckId: declaredForm.deckId, path: declaredForm.path } } : {}),
      ...(namedOrchestration ? { orchestrationAgentId: namedOrchestration.value, ...("incarnation" in namedOrchestration ? { orchestrationIncarnation: namedOrchestration.incarnation } : {}) } : {}),
      ...(outcome.invoke === FILTER_DASHBOARD_INVOKE ? { dashboardFilter: dashboardFilterFromParams(outcome.params) } : {}),
      ...(namedOverviewMode && (namedOverviewMode.value === "table" || namedOverviewMode.value === "cards" || namedOverviewMode.value === "fleet") ? { overviewMode: namedOverviewMode.value } : {}),
      ...(namedNeedsYouFilter && (namedNeedsYouFilter.value === "on" || namedNeedsYouFilter.value === "off") ? { needsYouOnly: namedNeedsYouFilter.value === "on" } : {}),
      ...(namedSleepDelay ? { sleepAfter: namedSleepDelay.value } : {}),
      /* The action's label as the user said it (a `card_action`, held to the
         transcript), and a reply's words (a `reply_text`: the transcript's
         own slice), each for its own row only. */
      /* PRD #2557 — a Fleet button's text as the user said it, held to the transcript like a card action's label. */
      ...((outcome.invoke === PRESS_FLEET_CONTROL_INVOKE || outcome.invoke === SEND_FLEET_CONTROL_AGAIN_INVOKE || outcome.invoke === PRESS_FLEET_CONTROL_AGAIN_INVOKE || outcome.invoke === DISMISS_FLEET_UNCERTAIN_INVOKE || outcome.invoke === CANCEL_FLEET_PRESS_INVOKE) && namedCardAction ? { text: namedCardAction.value } : {}),
      /* PRD #2557 — the words of a Fleet picker's option(s), held to the transcript the same way. */
      ...((outcome.invoke === PICK_FLEET_CHOICE_INVOKE || outcome.invoke === UNPICK_FLEET_CHOICE_INVOKE || outcome.invoke === CLEAR_FLEET_CHOICE_INVOKE) && namedCardAction ? { text: namedCardAction.value } : {}),
      /* Issue #2616 — the words naming a Fleet view's reference or Item, held to the transcript the same way. */
      ...((outcome.invoke === OPEN_FLEET_REFERENCE_INVOKE || outcome.invoke === TOGGLE_FLEET_ITEM_INVOKE) && namedCardAction ? { text: namedCardAction.value } : {}),
      /* Issue #2616 — a dictated message: the user's own words, exactly. */
      ...(outcome.invoke === MESSAGE_FLEET_DISPATCHER_INVOKE && (messageText ?? commandText) ? { text: (messageText ?? commandText)!.value } : {}),
      /* Issue #2616 (R3) — the dispatcher the message (or its restoration, or its warning's dismissal) names, when the user named one: its agent as Rust resolved it, bound to the deck the resolution named or else the one the utterance was resolved against (audit round 2, N2: never any deck), with what the user said (N3) and the daemon process it was bound to at the declaration (audit round 3, N6), which the Fleet row must still be listed by. */
      ...((outcome.invoke === MESSAGE_FLEET_DISPATCHER_INVOKE || outcome.invoke === RESTORE_FLEET_MESSAGE_INVOKE || outcome.invoke === DISMISS_FLEET_MESSAGE_WARNING_INVOKE || outcome.invoke === CHECK_FLEET_MESSAGE_AGAIN_INVOKE || outcome.invoke === SEND_FLEET_MESSAGE_AGAIN_INVOKE) && agent ? { fleetDispatcher: { agentId: agent.value, deckId: agent.deckId ?? selectedDeckId, transcript: outcome.transcript, ...(agent.incarnation !== undefined ? { incarnation: agent.incarnation } : {}) } } : {}),
      ...((outcome.invoke === RUN_CARD_ACTION_INVOKE || outcome.invoke === RUN_CARD_ACTION_BATCH_INVOKE || outcome.invoke === RUN_SELECTION_BATCH_INVOKE || CARD_ACTION_EDITOR_INVOKES.includes(outcome.invoke as keyof typeof VOICE_ACTIONS)) && namedCardAction ? { cardActionLabel: namedCardAction.value } : {}),
    };
    let moved = false;
    const context: VoiceDispatchContext = {
      /* The overview's (PRD #1223 U5). */
      ...overviewVoiceContext.current,
      ...(agentView ? { confirmStopAgent: confirmPaneStop, confirmGenerateConfig: confirmPaneGenerate } : {}),
      /* After the deck's, and the two sets are disjoint by construction — see
         `VoicePanelContext`, which is a narrow `Pick` precisely so a screen and
         the voice surface can never offer the same member. */
      ...panelVoiceContext.current,
      /* The shell's, so Settings opens from the overview as from the deck (#1197). */
      openOverlay: railContext.openOverlay,
      closeOverlays: railContext.closeOverlays,
      /* PR #2491 decision 2026-11-26 — the open pane's Card and Terminal tabs. */
      choosePaneTab,
      /* PRD #1885 — the review dialog's Approve and start, wherever it is open:
         over the New agent dialog. With none open it
         answers that there is nothing to approve. Bound to the review that
         was on screen when the words were DECLARED (its token): one cancelled
         and replaced, or re-shown with new text, while the words were being
         worked out is not approved (PRD #1885 review, auditor 3). */
      approveProjectCommands: () => approveShownReview(declaredTrustReview),
      /* Issue #2511 — the "approval waiting" marker, while it shows; with no
         approval waiting it answers that none is. */
      showApprovalRequest: () => showHeldTrustRequest(),
      /* PRD #2174 — the star reminder's three buttons, while it is showing;
         with none showing each answers that it is not. */
      starRepo: () => chooseShownStarPrompt("star"),
      remindStarLater: () => chooseShownStarPrompt("later"),
      dismissStarPrompt: () => chooseShownStarPrompt("dismiss"),
      /* PRD #1886 part B — the stop-deck question's answers, while it is
         showing; with none showing each answers that it is not. Bound to the
         question that was on screen while the words were SPOKEN (its deck
         and id, as the voice panel declares it): one another client answered
         meanwhile, replaced by the next deck's, is not answered (PRD #1886
         review, Qodo 1 / Greptile P1; PR #2733 review). */
      keepDeckStopToMe: () => answerShownAgentPermission(false, declaredAgentPermission),
      letAgentsStopDeck: () => answerShownAgentPermission(true, declaredAgentPermission),
      /* PRD #211 — the Antigravity notice's buttons, while it is showing;
         with none showing each answers that it is not. */
      openAntigravityIssues: () => chooseShownAntigravityNotice("open"),
      remindAntigravityLater: () => chooseShownAntigravityNotice("later"),
      dismissAntigravityNotice: () => chooseShownAntigravityNotice("dismiss"),
      /* Only while Settings is open and nothing is drawn over it, so `close`
         reads its presence as "Settings is on top" (#1197, PR #1680 review). */
      ...(overlaysOpen.settings && !overlayAbove(document.querySelector(SETTINGS_PANEL)) ? { closeSettings: () => setOverlay("settings", false) } : {}),
      /* The topmost overlay when it is one with no member of its own — the
         deck's command menu, its shortcut sheet, a configuration sheet — read
         from the fence's stack, which orders them as they are drawn. */
      ...(topmostOverlayClose() ? { closeOverlay: () => topmostOverlayClose()?.() } : {}),
      /* PR #1672 — the overview publishes the Host popover's close while one
         is open; a stop or upgrade confirmation is modal over the dashboard,
         so while one is open `close` does not reach behind it to the popover. */
      ...(confirmationOpen ? { closeHostMetrics: undefined, closeDashboardCounters: undefined } : {}),
      /* Issue #1492 — the dashboard's scroll, refused while anything is in
         front of it: a dialog layer (the open Daemon selector's menu), the
         Settings sheet, a stop confirmation, or any other modal. Voice acts on what is in front,
         and a dashboard moved behind an overlay is somewhere unexpected when
         the overlay closes.

         PRD #1401 — while the pull request browser is open it is what is in
         front, so the four scrolls move its PAGE instead, from outside it (a
         fixed script per direction, and nothing read back), unless one of the
         app's own dialogs is over the browser.

         Issue #1673 — with an agent's pane open and no pull request over it,
         the pane is what is in front, so the four scrolls move the pane
         (`scrollAgentPane`: the PageUp / PageDown the agent scrolls itself by,
         or the terminal's own history), never the dashboard behind it. */
      ...(prBrowser
        ? { scrollDashboard: (move: DashboardScroll) => {
          if (pullRequestBrowserCovered()) return PULL_REQUEST_COVERED;
          void onPrBrowserPage(prBrowser.opened, prBrowserHost.scroll(move));
          return undefined;
        } }
        : agentView
          ? { scrollDashboard: (move: DashboardScroll) => {
            /* The pane is itself an `aria-modal` overlay, so `modalOpen()` is
               always true here; what matters is whether anything is drawn
               OVER it — a raised sheet, a dialog, a confirmation, the Daemon
               menu. Settings beneath the pane leaves the pane in front. */
            if (dialogLayerUp() || confirmationOpen || overlayAbove(document.querySelector(".agent-pane-overlay"))) return PANE_COVERED;
            if (!voicePane) return PANE_AGENT_GONE;
            if (voicePane.terminalHidden) return PANE_TERMINAL_HIDDEN;
            const target = { deckId: voicePane.deckId, agentId: voicePane.agentId, incarnation: voicePane.incarnation };
            /* Straight to the agent, not through the terminal's `onData`:
               voice's own scroll is not a hand edit of the prompt (Qodo on
               PR #2476). `dispatchLost` already held this to the pane the
               utterance was said over. */
            /* The write settles after the dispatch returns, so its sentence
               goes through `reportPending`, called here inside the row's
               `run`: the resolver's "Scrolling up." is not shown, and the
               row then says the scroll happened or why it did not, unless a
               newer utterance has reported since (Qodo on PR #2476). */
            const sendKey = (key: string) => {
              const work = runtime.sendTerminalInput(target, key).then(() => undefined, (cause: unknown) => paneScrollFailed(cause));
              const sentence = key === PAGE_UP ? PANE_SCROLLING_UP : PANE_SCROLLING_DOWN;
              const reportPending = panelVoiceContext.current?.reportPending;
              if (reportPending) reportPending(sentence, work, sentence);
              else void work;
            };
            return scrollAgentPane(getTerminal(voicePane.deckId, voicePane.agentId, voicePane.incarnation), move, sendKey, voicePane.inputBlocked);
          } }
        : overviewVoiceContext.current?.scrollDashboard
          ? { scrollDashboard: (move: DashboardScroll) => (dialogLayerUp() || confirmationOpen || overlaysOpen.settings || modalOpen() ? DASHBOARD_COVERED : overviewVoiceContext.current?.scrollDashboard?.(move)) }
          : {}),
      /* PRD #1401 — the browser's members; `closePullRequest` only while the
         browser is open and nothing is drawn over it, so `close` reads its
         presence as "the browser is on top". */
      openPullRequest: pullRequestContext.openPullRequest,
      openPullRequestInBrowser: pullRequestContext.openPullRequestInBrowser,
      pullRequestBack: pullRequestContext.pullRequestBack,
      ...(prBrowser && !pullRequestBrowserCovered() ? { closePullRequest: pullRequestContext.closePullRequest } : {}),
      /* The Deck selector's own write, which its menu calls too (PRD #1195). */
      switchDeck: (selection, identity) => chooseDeckSelection(latestSettings.current, selection, identity),
      /* Add a deck, which the Dashboard's button and the selector's entry open too (issue #2663). */
      openAddDaemon,
      /* Add a deck with the agent the user named (issue #2663). */
      openAddDeckWithAgent,
      /* PRD #2662 M5c — the Set up Substrate guide on the selected deck, its
         placement choice, and the deck's default placement. */
      openSubstrateSetup,
      setDefaultPlacement,
      chooseDefaultPlacement: chooseGuidePlacement,
      setClaudeSignIn,
      /* The page of whichever list on screen pages (PR #1451 round 3, change 4).
         The agent dashboard scrolls instead of paging (issue #1492), so with
         nothing over it, a page turn there scrolls it by about a screen. */
      turnPage: (delta) => {
        const pager = readPager();
        const scrollDashboard = context.scrollDashboard;
        if (!pager && !dialogLayerUp() && scrollDashboard) return scrollDashboard(delta > 0 ? "down" : "up");
        const refused = pageTurnRefusal(pager, delta);
        if (refused === undefined) pager?.turn(delta);
        return refused;
      },
      navigate: (next) => { moved = true; setView(next); },
      closeAgentView: () => { moved = true; closeAgent(); },
    };
    /* PR #1451 round 3, change 4 — voice acts only on what is on screen. An
       answer naming an item a paged list shows on another page (resolved by
       Rust against the whole list) is refused with that page, and nothing
       runs. */
    const pager = readPager();
    const offPage = pager && offPageTarget(outcome.params, pager.elsewhere, selectedDeckId);
    if (pager && offPage) {
      panelVoiceContext.current?.reportRefused?.(offPageSentence(offPage.label, offPage.page, pager.page));
      return {};
    }
    if (CARD_ACTIONS_EDITOR_ROW_INVOKES.includes(outcome.invoke as keyof typeof VOICE_ACTIONS) && typeof context.openCardActionsEditor !== "function") {
      panelVoiceContext.current?.reportRefused?.(CARD_ACTIONS_NOT_AVAILABLE);
      return {};
    }
    if (DASHBOARD_CARD_ROWS.includes(outcome.invoke as keyof typeof VOICE_ACTIONS) && VOICE_ACTIONS[outcome.invoke as keyof typeof VOICE_ACTIONS].needs.some((member) => typeof context[member] !== "function")) {
      panelVoiceContext.current?.reportRefused?.(DASHBOARD_CARDS_NOT_SHOWN);
      return {};
    }
    if (!dispatchVoiceAction(outcome.invoke, context, target)) return undefined;
    // voice-registry-exempt: the Undo beside a voice report, restoring exactly the view that dispatch replaced
    return moved ? { undo: () => setView(previous) } : {};
  }, [agentView, closeAgent, confirmationOpen, confirmPaneStop, dialogLayerUp, onPrBrowserPage, openAddDeckWithAgent, openSubstrateSetup, setDefaultPlacement, setClaudeSignIn, overlaysOpen.settings, paneAgent, prBrowser, prBrowserHost, pullRequestContext, railContext, readPager, selectedDeckId, choosePaneTab, setOverlay, view, voicePane, runtime.sendTerminalInput]);
  /** PRD #1223 — what the directory browser shows, read at declaration time. */
  const readDirectories = useCallback(() => newAgentVoice.current?.directories, []);
  /** PRD #1223 — what the New agent dialog shows besides its browser, while it is open. */
  const readNewAgent = useCallback(() => newAgentVoice.current?.newAgent, []);
  /* Which mount of the dialog that declaration came from — never sent to Rust,
     read only to refuse an answer whose dialog has been replaced (PRD #1223). */
  const readNewAgentInstance = useCallback(() => newAgentVoice.current?.instance, []);
  /* PRD #1195 — the Deck selector's section as it renders, not as it is on
     disk: `save` applies an edit at once and writes it behind. */
  const readEndpoints = useCallback(() => latestSettings.current.settings.endpoints, []);
  /* PRD #1261 review, round 4 — every agent's incarnation, read when an
     utterance is declared and again when a chosen entry runs, so an entry
     whose agent was replaced under its id is refused. PRD #1666 part 2
     (G-fix7): across the fleet, by the composite key, with the daemon process
     that listed it beside the spawn time — so a deck restart that reuses the
     id is refused even where no spawn time is reported, and the voice panel
     binds every agent a dispatch names to that process. */
  const latestFleet = useRef(runtime.fleet);
  latestFleet.current = runtime.fleet;
  const readAgentIncarnations = useCallback(() => Object.fromEntries(latestFleet.current.flatMap((deck) => deck.agents.map((agent): [string, AgentIncarnation] => [agentKey(agent.daemonId, agent.id), { spawnedAtMs: agent.spawnedAtMs, process: agent.incarnation }]))), []);
  /**
   * PR #1451 round 3, change 3 — the numbered list on screen: the New agent
   * dialog's while it declares one, the screen's otherwise (see
   * `useVoiceNumbers`). The generation moves whenever the list on screen
   * changes, so the panel can tell a list that changed between the moment the
   * user began to speak and the answer.
   *
   * PR #1451 round 3 review — counted at every PUBLISH that changes what is
   * on screen, not only when a read sees a difference: a list that went A → B
   * → A between two reads is a different list to the user, who watched the
   * numbers move, and an answer about the first A must be refused.
   */
  const numberedLayers = useRef<Partial<Record<NumberedLayer, readonly VoiceNumberedSectionDto[]>>>({});
  const numberedChanges = useRef(0);
  const numberedRead = useRef<VoiceNumberedListDto>(NO_NUMBERED_LIST);
  const numberedReadAt = useRef(0);
  /* Whether the dialog layer numbers anything — the New agent dialog, or the
     open Daemon selector — so the screen under it shows no numbers then: a
     number names one item on screen (change 4). */
  // voice-registry-exempt: a mirror of which layer is numbered, written only by the lists' own declarations so the screen can hide its numbers under a dialog's
  const [dialogNumbered, setDialogNumbered] = useState(false);
  const numbering = useMemo<VoiceNumbering>(() => ({
    publish: (layer, sections) => {
      const layers = numberedLayers.current;
      const before = layers.dialog ?? layers.screen ?? [];
      layers[layer] = sections;
      if (!sameNumberedSections(before, layers.dialog ?? layers.screen ?? [])) numberedChanges.current += 1;
      if (layer === "dialog") setDialogNumbered(sections !== undefined);
    },
  }), []);
  const readNumbered = useCallback((): VoiceNumberedListDto => {
    const layers = numberedLayers.current;
    const sections = layers.dialog ?? layers.screen ?? [];
    if (numberedReadAt.current !== numberedChanges.current || !sameNumberedSections(sections, numberedRead.current.sections)) {
      numberedRead.current = { generation: numberedRead.current.generation + 1, sections: sections.map((section) => ({ kind: section.kind, entries: [...section.entries] })) };
      numberedReadAt.current = numberedChanges.current;
    }
    return numberedRead.current;
  }, []);
  /* The COMPOSITE identity, never the bare id. */
  const openAgent = agentView ? { deckId: agentView.deckId, agentId: agentView.agentId, ...(viewBound(agentView) ? { incarnation: agentView.incarnation } : {}) } : undefined;
  const screenNode = (
      <>
        {/* voice-registry-exempt: the overview's navigator, which it names as `navigate` in its own registry context and dispatches through `VOICE_ACTIONS` */}
        <AgentOverview runtime={runtime} settings={settings} onNavigate={setView} agentPaneOpen={agentView !== undefined} agentPane={openAgent} paneCards={paneCards} voiceChannel={overviewVoiceContext} newAgentVoice={newAgentVoice} onConfirmationChange={setConfirmationOpen} onNewAgentChange={setNewAgentOpen} onConfigRequestSent={configRequestSent} notice={noticeOf(selfUpgrade) !== dismissedSelfUpgrade ? <SelfUpgradeBanner check={selfUpgrade} onOpen={openSelfUpgrade} onDismiss={() => setDismissedSelfUpgrade(noticeOf(selfUpgrade))} /> : undefined} selfUpgrade={{ check: selfUpgrade, api: selfUpgradeApi, onClosed: recheckSelfUpgrade }} />
        {/*
          The overview mounts no terminal of its own (PRD #745's commitment), so
          there is no tile here to promote and the pane is a sibling of the
          screen rather than a promotion inside it. That still leaves exactly
          one live `TerminalViewport` for the agent, which is the property M3
          actually requires.
        */}
        {/*
          PRD #2662 M3: this pane mounts only for a card whose agent the deck no
          longer lists, so `placementOf`, which reads placement from the listed
          agents (`cardPlacement`), finds none for it. The pane then takes the
          placement the daemon kept with the ended role (`endedFor(card)`), so
          an ended Substrate role's header and Card tab keep its mark, as its
          card and the TUI's do.
        */}
        {agentView && cardBackedPane && <EndedCardPane view={agentView} paneCards={paneCards} tab={overviewPaneTab} onTabChange={changePaneTab} onTabShown={setPaneTab} onClose={closeAgentView} placementOf={(card) => (paneDeck ? cardPlacement(paneDeck.agents, card.entry) : undefined)} />}
        {agentView && paneDeck && paneAgentShown && !paneAgentReplaced && !cardBackedPane && <OverviewAgentPane runtime={runtime} view={agentView} deck={paneDeck} agent={paneAgentShown} held={heldPaneAgent} attached={paneDeckAttachable} onClose={closeAgentView} stopContext={agentStopContext} generateConfig={paneGenerateConfig} onTabShown={setPaneTab} paneCards={paneCards} tab={overviewPaneTab} onTabChange={changePaneTab} />}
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
        <Toast message={runtime.error} onDismiss={runtime.clearError} warnings={runtime.cleanupWarnings} onDismissWarning={runtime.dismissCleanupWarning} restart={restartNotices} restartInterrupted={restartInterrupted} worktrees={runtime.worktreeKept} onDismissWorktree={runtime.dismissWorktreeKept} star={starNotice} onDismissStar={dismissStarNotice} antigravity={antigravityToast} onDismissAntigravity={dismissAntigravityToast} trust={trustNotice} onDismissTrust={dismissTrustNotice} />
      </>
  );
  /*
    PRD #802 M6 — the voice surface is a SIBLING of the screen switch, and this
    shape is the whole of that decision.

    The two screens replace one another: the deck is unmounted while the overview
    is up, which is how the zoom keys came to be dead on the overview (see
    `settings` above). A voice report describes a navigation that has just
    happened and the Undo beside it reverses one, so a panel mounted inside
    either screen would be torn down by the very command it was reporting — the
    sentence and the Undo would go with it, and `open_overview` would be the one
    command whose report nobody ever sees.

    The children are POSITIONAL, which is what makes the panel survive: React
    reconciles by position, so the screen at index 1 may change type freely while
    the panel at index 2 keeps the same fiber and therefore the same panel state.

    The rail (issue #1197) and the Settings sheet sit beside the screen for the
    same reason: they are the app's, not one screen's, so neither is torn down
    or re-created by a navigation.
  */
  /* PRD #2174 — the star reminder waits while something more important is
     open over the app at startup (a confirmation such as the upgrade the app
     offers when it starts, or is waiting to offer, the newer-release dialog, the New agent dialog,
     Settings, voice's numbered choice dialog, the pull request browser), and
     comes up once it closes — behind the choice dialog, `Escape` would
     answer the reminder rather than cancel the choice (Qodo, PR #2321). Under
     the New agent dialog it would leave voice's `close` closing the form
     behind it (Greptile, PR #2321). */
  /* Qodo, PR #2321: and while ANY overlay is open — an agent's pane, the
     a project-trust review — read from
     the overlay stack rather than listed one by one (`StarPromptGate`); and
     while the connection banner is up, which its backdrop would cover. */
  const connectionBanner = runtime.snapshot.connection.status !== "connected" || Boolean(runtime.snapshot.connection.buildStampMismatchOnly) || Boolean(runtime.snapshot.connection.selectionFallback);
  const starReady = !connectionBanner && !confirmationOpen && !localUpgrade.pending && !selfUpgradeOpen && !newAgentOpen && !choiceOpen && !overlaysOpen.settings && !prBrowser;
  return (
    <OpenPullRequest.Provider value={openPullRequest}>
    <OpenCardReference.Provider value={pullRequestContext.openCheckedReference}>
    <OpenFleetReference.Provider value={pullRequestContext.openCheckedFleetReference}>
    <VoiceOn.Provider value={voiceOn}>
      <AddDeckOpener.Provider value={openAddDaemon}>
      <VoiceNumberingContext.Provider value={numbering}>
      <VoicePagingContext.Provider value={paging}>
      <DialogNumbered.Provider value={dialogNumbered}>
      <VoiceChoiceOpen.Provider value={choiceOpen}>
      <KeyboardInput.Provider value={noteKeyboard}>
        <NavigationRail screen={screen} overlays={overlaysOpen} context={railContext} connection={runtime.snapshot.connection} update={<SelfUpgradeRailButton check={selfUpgrade} onOpen={openSelfUpgrade} />} />
        {screenNode}
        {agentStopConfirm && <ConfirmDialog state={agentStopConfirm} onClose={() => setAgentStopConfirm(undefined)} />}
        {selfUpgradeDaemon && selfUpgrade && selfUpgradeApi && <LocalUpgradeFlow entry="notice" copies={{ check: selfUpgrade, api: selfUpgradeApi }} daemon={selfUpgradeDaemon.daemon} runtime={runtime} onClose={() => { setSelfUpgradeDaemon(undefined); recheckSelfUpgrade(); }} />}
        {/* The newer-release dialog asks before upgrading anything, so it counts as a confirmation for voice too (issue #1635). */}
        {/* PRD #1401: with the pull request browser open, voice is on the browser's screen. */}
        <VoiceControlPanel runtime={runtime} screen={prBrowser ? "pull_request" : view.kind} onDispatch={dispatchVoice} channel={panelVoiceContext} directories={readDirectories} newAgent={readNewAgent} newAgentInstance={readNewAgentInstance} endpoints={readEndpoints} pane={voicePane} fleet={runtime.fleet} selectedDeckId={selectedDeckId} confirmationOpen={confirmationOpen || selfUpgradeOpen} reading={settings.loaded ? readingSwitch : undefined} readingAgents={readingAgents} readingDecks={readingDecks} onReadingSwitch={switchReading} onReadingNoticeShown={readingNoticeShown} onVoiceChange={setVoiceOn} agentIncarnations={readAgentIncarnations} numbered={readNumbered} pages={readPager} dashboard={readDashboard} onChoiceChange={setChoiceOpen} keyboard={panelKeyboard} />
        <ShellSettings runtime={runtime} settings={settings} open={overlaysOpen.settings ?? false} onClose={() => setOverlay("settings", false)} addDaemonOpen={overlaysOpen.addDaemon ?? false} addDeckAgent={addDeckAgent} addDeckVoiceRequests={addDeckVoiceRequests} onCloseAddDaemon={closeAddDaemon} onAddDeckStarted={openAddDeckAgent} />
        {localUpgrade.target && <UpgradeDialog target={localUpgrade.target} runtime={runtime} onClose={localUpgrade.close} autoStart />}
        {substrateSetupDeck && substrateApi && <SubstrateSetupGuide api={substrateApi} deckId={substrateSetupDeck} deckName={runtime.fleet.length > 1 ? substrateSetupDeckName(runtime, substrateSetupDeck) : undefined} onClose={() => setSubstrateSetupDeck(undefined)} />}
        {/* PRD #211: one reminder at a time — the star reminder waits while the Antigravity notice is due, and the notice waits behind the star reminder on screen (it is drawn above the pane). */}
        <StarPromptGate due={star.due} ready={starReady && !antigravityNotice.due} onChoose={star.choose} />
        <AntigravityNoticeGate due={antigravityNotice.due} ready={starReady} onChoose={antigravityNotice.choose} />
        {/* Issue #2330: a review a deck asked for waits behind what the star reminder waits behind. */}
        <TrustRequestGate runtime={runtime} fleet={runtime.fleet} ready={starReady} summonable={!choiceOpen} onNotice={setTrustNotice} />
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
            onClose={() => VOICE_ACTIONS.closePullRequest.run(pullRequestContext)}
            onBack={() => VOICE_ACTIONS.pullRequestBack.run(pullRequestContext)}
            onOpenExternal={() => VOICE_ACTIONS.openPullRequestInBrowser.run(pullRequestContext)}
            onClosedByPage={() => forgetPrBrowser(prBrowser.opened)}
          />
        )}
      </KeyboardInput.Provider>
      </VoiceChoiceOpen.Provider>
      </DialogNumbered.Provider>
      </VoicePagingContext.Provider>
      </VoiceNumberingContext.Provider>
      </AddDeckOpener.Provider>
    </VoiceOn.Provider>
    </OpenFleetReference.Provider>
    </OpenCardReference.Provider>
    </OpenPullRequest.Provider>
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
function OverviewAgentPane({ runtime, view, deck, agent, held, attached, onClose, stopContext, generateConfig, onTabShown, paneCards, tab, onTabChange }: { runtime: DeckRuntimeState; view: Extract<DeckView, { kind: "agent" }>; deck: DeckSnapshot; agent: AgentSession; held?: HeldAgentRecord; attached: boolean; onClose: () => void; stopContext?: AgentTileProps["stopContext"]; generateConfig?: AgentTileProps["generateConfig"]; onTabShown?: (tab: PanelTab) => void; paneCards?: PaneCardsChannel; tab: PanelTab; onTabChange: (tab: PanelTab) => void }) {
  const keyboardInput = useKeyboardInput(runtime.sendTerminalInput);
  /* PR #1451 — the voice panel's view of which tab is shown (see `paneTab`). */
  const tabShown = useRef(onTabShown);
  tabShown.current = onTabShown;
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
  /* What the pane shows — `shownPanelTab`, as `AgentTile` renders it. */
  const shownTab = shownPanelTab(tab, offersCard);
  useEffect(() => { tabShown.current?.(shownTab); }, [shownTab]);
  useEffect(() => () => { tabShown.current?.("terminal"); }, []);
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
      onTerminalInput={keyboardInput}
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
interface RestartInterrupted { text: string; context: Pick<VoiceActionContext, "showInterruptedWork"> }

function Toast({ message, detail, onDismiss, warnings, onDismissWarning, restart, restartInterrupted, worktrees, onDismissWorktree, star, onDismissStar, antigravity, onDismissAntigravity, trust, onDismissTrust }: { message?: string; detail?: string; onDismiss: () => void; warnings?: readonly CleanupWarningEntry[]; onDismissWarning?: (id: number) => void; restart?: readonly RestartNoticeEntry[]; restartInterrupted?: RestartInterrupted; worktrees?: readonly WorktreeKeptEntry[]; onDismissWorktree?: (id: number) => void; star?: string; onDismissStar?: () => void; antigravity?: string; onDismissAntigravity?: () => void; trust?: TrustRequestNotice; onDismissTrust?: () => void }) {
  /* The newest entries are at the bottom, so an overflowing stack is kept
     scrolled there whenever something is added or the message changes. */
  const stack = useRef<HTMLDivElement>(null);
  const newestWarning = warnings?.at(-1)?.id;
  const newestWorktree = worktrees?.at(-1)?.id;
  const restartText = restart?.map((notice) => notice.text).join("\n");
  useEffect(() => {
    if (stack.current) stack.current.scrollTop = stack.current.scrollHeight;
  }, [newestWarning, newestWorktree, message, restartText, star, antigravity, trust]);
  /* Issue #2555: the stack is a modal peer, reachable over the agent's pane.
     Show navigates to the dashboard and opens a dialog there, which is the way
     out of a pane but not of a dialog drawn above one, so it waits for those. */
  const showReachable = useNoOverlayAbove(OVERLAY_LAYER.pane);
  if (!message && !warnings?.length && !restart?.length && !worktrees?.length && !star && !antigravity && !trust) return null;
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
                <button type="button" className="button secondary compact" data-testid="restart-toast-interrupted-show" disabled={!showReachable} onClick={() => VOICE_ACTIONS.showInterruptedWork.run(restartInterrupted.context, {})}>Show</button>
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
function ShellSettings({ runtime, settings, open, onClose, addDaemonOpen = false, addDeckAgent, addDeckVoiceRequests, onCloseAddDaemon, onAddDeckStarted }: { runtime: DeckRuntimeState; settings: DesktopSettingsState; open: boolean; onClose: () => void; addDaemonOpen?: boolean; addDeckAgent?: string; addDeckVoiceRequests?: AddDeckVoiceRequests; onCloseAddDaemon?: () => void; onAddDeckStarted?: (target: AddDeckStarted) => void }) {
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
  // PRD #2662: the decks the Substrate panel offers — the ones the app shows,
  // the selected deck first, which the panel opens on.
  const substrateSelected = runtime.snapshot.connection.deckId;
  const substrateDeckKey = runtime.fleet.map((deck) => `${deck.connection.deckId ?? ""}\u0000${deckName(deck.connection)}`).join("\u0001");
  const substrateDecks = useMemo(
    () =>
      substrateDeckChoices(
        substrateDeckKey
          .split("\u0001")
          .map((row) => row.split("\u0000"))
          .map(([id, label]) => ({ id: id || undefined, label })),
        substrateSelected,
      ),
    [substrateDeckKey, substrateSelected],
  );
  const settingsBridge = useMemo(
    () => ({
      testEndpoint: runtime.testEndpoint,
      substrate: runtime.substrate,
      substrateDecks,
      secretStatus: runtime.secretStatus,
      storeSecret: runtime.storeSecret,
      forgetSecret: runtime.forgetSecret,
      renameDeck,
      defaultDeckName,
      checkDeckName,
    }),
    [runtime.testEndpoint, runtime.substrate, substrateDecks, runtime.secretStatus, runtime.storeSecret, runtime.forgetSecret, renameDeck, defaultDeckName, checkDeckName],
  );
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
      />
      {/* Issue #2663 — Add a deck, which starts the agent that installs the
          deck on another machine; Settings → Daemons keeps the form. */}
      {addDaemonOpen && onCloseAddDaemon && <AddDeckDialog runtime={runtime} requestedAgent={addDeckAgent} voiceRequests={addDeckVoiceRequests} onClose={onCloseAddDaemon} onStarted={onAddDeckStarted} />}
    </SettingsBridgeProvider>
  );
}

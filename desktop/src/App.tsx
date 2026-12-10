import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Blocks,
  Bot,
  Check,
  CheckCircle2,
  ChevronRight,
  CircleArrowUp as ArrowUpCircleIcon,
  CircleStop,
  Command,
  FlaskConical,
  FolderGit2,
  Gauge,
  GitBranch,
  HelpCircle,
  History,
  LayoutList,
  Network,
  PanelRight,
  Pause,
  Play,
  RefreshCw,
  Search,
  Send,
  Settings2,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  SquareTerminal,
  Star as StarIcon,
  X,
  Zap,
} from "lucide-react";
import { AgentOverview, CONFIRMATION_ALREADY_OPEN, DASHBOARD_COVERED, GENERATE_CONFIG_NO_PANE, GENERATE_CONFIRMATION_ALREADY_OPEN, GENERATE_FOR_THIS_AGENT, GENERATE_TARGET_GONE, GENERATE_TARGET_RESTARTED, generateConfigConfirmation, modalOpen, orchestrationCloseOf, orchestrationOf, cardPlacement, STOP_TARGET_GONE, STOP_TARGET_RESTARTED, stopAgentConfirmation, toOverviewAgent } from "./components/AgentOverview";
import { worktreePreview, type WorktreeKeptEntry } from "./lib/worktreeClose";
import { KeptWorktreeText } from "./components/KeptWorktreeText";
import { NavigationRail, type RailContext } from "./components/NavigationRail";
import { AgentTile, shownPanelTab, type AgentTileProps } from "./components/AgentTile";
import { AgentCardPanel } from "./components/AgentCardPanel";
import { EndedCardPane } from "./components/EndedCardPane";
import { createPaneCardsChannel, usePaneCards, type PaneCardsChannel } from "./lib/paneCards";
import { ConfirmDialog, type ConfirmAction, type ConfirmChoice, type ConfirmState } from "./components/ConfirmDialog";
import { UpgradeDialog, type UpgradeTarget } from "./components/UpgradeDialog";
import { DeckSelector, chooseDeckSelection } from "./components/DeckSelector";
import { AddDeckDialog, AddDeckOpener, type AddDeckStarted, type AddDeckVoiceRequests } from "./components/AddDeck";
import { HandoffRail } from "./components/HandoffRail";
import { DeckAttention } from "./components/DeckAttention";
import { SelectDeckNote } from "./components/SelectDeckNote";
import { ProjectsPanel, OrchestrationPanel } from "./components/ConfigurationPanels";
import { RoleCommandsPanel } from "./components/RoleCommandsPanel";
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
import { CONNECT_ANYWAY_BODY, disconnectedDetails, disconnectedRemedy, incompatibleRemedy, startDaemonConfirmCopy } from "./lib/connectionRemedy";
import { localUpgradeAtStart, upgradeKindOf, upgradeOffered } from "./lib/upgrade";
import { ConnectionDetail } from "./components/ConnectionDetail";
import { HookBinaryNotices } from "./components/HookBinaryNotice";
import { ORCHESTRATION_TITLE_TAKEN, liveOrchestrationDirectories, liveOrchestrationTitles } from "./lib/newAgent";
import { useDeckRuntime } from "./hooks/useDeckRuntime";
import { stopDaemonConfirmCopy, stopDaemonOffer, stopRefusalFrom } from "./lib/stopDaemon";
import { useDaemonProjects } from "./hooks/useDaemonProjects";
import { useDesktopSettings, type DesktopSettingsState } from "./hooks/useDesktopSettings";
import { useQuestionNotifications } from "./hooks/useQuestionNotifications";
import { NOTICE_PEER_PROPS, OVERLAY_LAYER, overlayAbove, topmostOverlayClose, useInertBackground, useNoOverlayAbove } from "./hooks/useInertBackground";
import { useShownTerminals } from "./hooks/useShownTerminals";
import { useHeldAgentRecord, type HeldAgentRecord } from "./hooks/useHeldAgentRecord";
import { useZoom } from "./hooks/useZoom";
import { CARD_ACTIONS_NOT_AVAILABLE } from "./hooks/useCardActionsEditor";
import { useLocalUpgradeAtStart } from "./hooks/useLocalUpgradeAtStart";
import { useShellOverlays, type RailScreen, type ScreenOverlays } from "./hooks/useShellOverlays";
import { useVoiceOn, VoiceOn } from "./hooks/useVoiceOn";
import { DialogNumbered, useNumberedList, useNumbersShown, VoiceChoiceOpen, VoiceNumberingContext, type NumberedLayer, type VoiceNumbering } from "./hooks/useVoiceNumbers";
import { usePager, VoicePagingContext, type VoicePaging } from "./hooks/useVoicePages";
import { NO_NUMBERED_LIST, sameNumberedSections, type VoiceNumberedEntryDto, type VoiceNumberedListDto, type VoiceNumberedSectionDto } from "./lib/voiceNumbers";
import { offPageSentence, offPageTarget, pageMarker, pageSlice, pageTurnRefusal, type VoiceOffPageItem, type VoicePager } from "./lib/voicePages";
import { agentKey, boundAgentKey, sameIncarnation } from "./lib/agentKey";
import { confirmInboxActionFor, type InboxScreenNow } from "./lib/inboxVoice";
import { dashboardFilterFromParams } from "./lib/dashboardFilter";
import { VOICE_ACTIONS, dispatchVoiceAction, saysCommand, type DashboardScroll, type DeckOverlay, type NewAgentVoice, type VoiceContextChannel, type VoiceDispatchContext, type VoiceDispatchTarget, type VoiceOverviewContext, type VoiceOverviewPublished, type VoicePanelContext, type VoiceScreenContext, type PullRequestContext, type VoiceActionContext } from "./lib/voiceActions";
import { terminalInputState, unreachableDeckTerminalState } from "./lib/terminalInput";
import { useRestartNotice, type RestartOf } from "./hooks/useRestartNotice";
import { autoRestoreNotice } from "./lib/agentIdentity";
import { INTERRUPTED_UNREAD, interruptedFooter, listedCount, mayHaveInterrupted } from "./lib/interruptedWork";
import { bindViewIncarnation, viewAgent, viewAgentReplaced, viewBound } from "./lib/viewIdentity";
import { applyAppearance } from "./lib/appearance";
import { selectsAllDecks } from "./lib/endpoints";
import { deckScreenSnapshot } from "./lib/deckScreen";
import { LaunchCleanupError, StartDaemonError } from "./lib/actionError";
import { CleanupWarning } from "./components/CleanupWarning";
import { ProjectTrustDialog } from "./components/ProjectTrustDialog";
import { StarPromptGate } from "./components/StarPromptDialog";
import { AntigravityNoticeGate } from "./components/AntigravityNoticeDialog";
import { TrustRequestGate } from "./components/TrustRequestGate";
import { showHeldTrustRequest, type TrustRequestNotice } from "./lib/trustRequests";
import { chooseShownStarPrompt, useStarPrompt } from "./lib/starPrompt";
import { answerShownAgentPermission } from "./lib/agentPermissions";
import { AgentPermissionGate } from "./components/AgentPermissionDialog";
import { chooseShownAntigravityNotice, useAntigravityNotice } from "./lib/antigravityNotice";
import { approveShownReview, isNotApproved, reviewDeckChangedNotice, useProjectTrustReview, type ProjectTrustView } from "./lib/projectTrust";
import type { RoleCommandsTarget } from "./lib/roleCommands";
import type { VoiceDirectoriesDto, VoiceNewAgentDto, VoiceOutcomeDto } from "./lib/bridge";
import { desktopFeaturesOf } from "./types";
import type { AgentSession, AgentTarget, CleanupWarningEntry, DeckAction, DeckRuntimeState, DeckSnapshot, DeckView, EvidenceItem, PanelTab, OrchestrationLaunchConfig } from "./types";
import { DEFAULT_VOICE_SETTINGS, isWorkUnderWay, modeScopedKey } from "./lib/bridge";
import { READING_LABEL_MAX_CHARS, type ReadingAgent } from "./lib/reading";
import { agentSpokenName } from "./lib/agentNames";
import { questionAgentName } from "./lib/voiceQuestion";
import { PAGE_UP, PANE_AGENT_GONE, PANE_COVERED, PANE_SCROLLING_DOWN, PANE_SCROLLING_UP, PANE_TERMINAL_HIDDEN, paneScrollFailed, scrollAgentPane } from "./lib/paneScroll";
import { getTerminal } from "./lib/terminalRegistry";

/** Issue #2454: how many times one open of an agent is reported before giving up. */
export const AGENT_OPENED_ATTEMPTS = 3;
/** Issue #2454: the wait before a failed report of an open is sent again. */
export const AGENT_OPENED_RETRY_MS = 2000;

/**
 * Issue #824 — where earlier versions kept the Orchestrations sheet's role
 * order (and, before issue #1045 renamed "workflow" to "orchestration", the
 * legacy key). The order never changed what an activation ran — the crate put
 * every launch into the config's order — so it is not migrated: both keys are
 * removed once at startup ({@link removeRetiredStorageKeys}) and nothing reads
 * or writes them.
 */
const ORCHESTRATION_STORAGE_KEY = modeScopedKey("dot-agent-deck.desktop.orchestration-preview.v1");
const LEGACY_WORKFLOW_STORAGE_KEY = modeScopedKey("dot-agent-deck.desktop.workflow-preview.v1");

/** Issue #824 — remove the retired role-order keys. Storage that cannot be written keeps them, which costs nothing: nothing reads them. */
export function removeRetiredStorageKeys(): void {
  try {
    window.localStorage.removeItem(ORCHESTRATION_STORAGE_KEY);
    window.localStorage.removeItem(LEGACY_WORKFLOW_STORAGE_KEY);
  } catch {
    // Nothing reads them, so a failed removal changes nothing.
  }
}

/**
 * The daemon's stable refusal codes this screen recognises, matched as CODES
 * rather than as prose. Each is the first token of `AttachResponse.error`,
 * followed by `": "` — and the sentence after it is deliberately uninformative
 * for a path the daemon does not already know, so this screen must not depend
 * on how much it said.
 *
 * `unresolved` (`daemon_protocol::PROJECT_ERR_UNRESOLVED`): the path did not
 * resolve. `stale-revision` (`PROJECT_ERR_STALE_REVISION`): it did, but against
 * different config bytes than the picker read — the TOCTOU gate M4 added, whose
 * remedy is to resolve again.
 *
 * The last three are token-time refusals, all of which mean "nothing was
 * started" and two of which arrive from the PRD #819 audit fix:
 *
 * - `stale-token` (`PROJECT_ERR_STALE_TOKEN`): the preparation is unknown to
 *   this daemon or has aged out of its TTL.
 * - `stale-preparation` (`PROJECT_ERR_STALE_PREPARATION`): the preparation was
 *   ours and live, but the project, its config or the published context moved
 *   under it — most ordinarily because a second launch in the same project
 *   replaced the context at its fixed path. The remedy is a real one the user
 *   can take: prepare again, which is what re-resolving and re-launching does.
 * - `unsupported-platform` (`PROJECT_ERR_UNSUPPORTED_PLATFORM`): the daemon
 *   will not publish a coordinator context on its platform, because the
 *   owner-only guarantee the publish documents is Unix-only. No amount of
 *   retrying helps, so this one says so instead of inviting one.
 *
 * `preparation-mismatch` (`PROJECT_ERR_PREPARATION_MISMATCH`, PRD #819 Greptile
 * P1(a)) is deliberately NOT in that list and falls through to the generic
 * notice carrying the daemon's own sentence. It means this app submitted a
 * project, orchestration or role other than the one the daemon prepared, which is a
 * defect in this client rather than a state the user can be walked out of —
 * re-preparing and sending the same thing again earns the same refusal, so
 * offering that as a remedy would be a lie. Nothing was started either way.
 */
const PROJECT_UNRESOLVED_CODE = "unresolved: ";
const PROJECT_STALE_REVISION_CODE = "stale-revision: ";
const PROJECT_STALE_TOKEN_CODE = "stale-token: ";
const PROJECT_STALE_PREPARATION_CODE = "stale-preparation: ";
const PROJECT_UNSUPPORTED_PLATFORM_CODE = "unsupported-platform: ";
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
const DESKTOP_EVIDENCE_QUERY = "(min-width: 1260px)";

function evidenceOpenOnFirstLoad(): boolean {
  if (typeof window === "undefined") return true;
  if (typeof window.matchMedia === "function") return window.matchMedia(DESKTOP_EVIDENCE_QUERY).matches;
  return window.innerWidth >= 1260;
}

/**
 * Every {@link DeckOverlay}, for the deck's blanket close. Written as a
 * record's keys so that adding an overlay to the union is a type error here
 * rather than an overlay the Deck button and `Escape` silently leave open —
 * the property the `Record<DeckOverlay, …>` of setters this replaced carried.
 */
const DECK_OVERLAYS = Object.keys({ projects: true, profiles: true, orchestration: true, settings: true } satisfies Record<DeckOverlay, true>) as DeckOverlay[];

/**
 * The registry entry voice's `open_deck` row invokes — typed against the
 * registry, so renaming the entry breaks this rather than the gate below.
 */
const OPEN_DECK_INVOKE: keyof typeof VOICE_ACTIONS = "openDeck";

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
 * dashboard's: over a pane opened from the Daemons screen, or with no daemon
 * on screen showing cards, the dashboard publishes none of its members, and
 * voice says why in words rather than "not wired".
 */
const CARD_ACTIONS_EDITOR_ROW_INVOKES: readonly (keyof typeof VOICE_ACTIONS)[] = [
  "openCardActionsEditor", "addCardAction", "editCardAction", "removeCardAction", "refreshCardActions", "chooseCardActionIcon",
  "askBeforeSendingCardAction", "sendCardActionWithoutAsking", "offerCardActionOnEveryCard", "offerCardActionWhenAgentsChoose",
  "showCardActionOnCard", "showCardActionOnlyInCardTab",
];
/** PR #2491 review T1 — a Card actions editor row said over a pane the Daemons screen opened. */
const CARD_ACTIONS_NOT_ON_DECK_PANE = "The Card actions editor opens over an agent's pane opened from the agent dashboard, not from the Daemons screen.";
/*
 * PR #2491 review (Qodo 6) — the dashboard's card rows that run over an
 * agent's pane too, and what each says over a pane the Daemons screen opened,
 * where no dashboard publishes their members: in words, as the editor's rows
 * above, never "not wired".
 */
const STEP_NOT_ON_DECK_PANE = "Moving between agents works over an agent's pane opened from the agent dashboard, not from the Daemons screen.";
const DASHBOARD_CARD_ROW_REFUSALS: Partial<Record<keyof typeof VOICE_ACTIONS, string>> = {
  nextAgentCard: STEP_NOT_ON_DECK_PANE,
  previousAgentCard: STEP_NOT_ON_DECK_PANE,
  nextNeedsYouCard: STEP_NOT_ON_DECK_PANE,
  showAgentCard: "An agent's card opens over a pane opened from the agent dashboard, not from the Daemons screen.",
  runCardAction: "A card's actions are pressed over a pane opened from the agent dashboard, not from the Daemons screen.",
  cancelCardPress: "A card's waiting press is cancelled over a pane opened from the agent dashboard, not from the Daemons screen.",
};
/** The same rows said where the dashboard is on screen but no daemon on it shows cards. */
const DASHBOARD_CARDS_NOT_SHOWN = "No daemon on the agent dashboard shows cards.";
/** The Settings sheet as `SettingsSheet` renders it, for asking the fence's stack whether anything is drawn over it. */
const SETTINGS_PANEL = "[data-testid='settings-panel']";

/**
 * Issue #1198 — what a view that names the deck is shown as while the deck is
 * hidden: the overview, and a pane opened over the deck opens over the
 * overview instead. Views that do not name the deck come back unchanged.
 */
function overviewInsteadOfDeck(view: DeckView): DeckView {
  if (view.kind === "deck") return { kind: "overview" };
  if (view.kind === "agent" && view.from === "deck") return { ...view, from: "overview" };
  return view;
}

export default function App() {
  return <DeckShell runtime={useDeckRuntime()} />;
}

/**
 * Owns which top-level surface is mounted. The overview renders *instead of*
 * the deck, so the state belongs above `ControlDeck` rather than as one more
 * boolean inside it — none of the deck's own `useState` booleans is a view, and
 * five of the rail's seven buttons are overlay toggles over an always-mounted
 * deck. `DeckView` is a discriminated union from the start so PRD #745
 * iteration 3's group and single-agent views arrive as added variants.
 *
 * The overview is the default (issue #1196): it is the landing screen PRD
 * #745 built, and the rail lists it first. Nothing persists the last view, so
 * every launch opens there; a caller that wants the deck passes
 * `initialView`, as the tests do.
 *
 * PRD #1105 M2 narrowed the first sentence rather than repealing it. The two
 * SCREEN variants still replace one another; the `"agent"` variant does not —
 * it names the screen to keep mounted underneath and renders the pane over it,
 * which is why the switch below reads `base` rather than `view.kind`.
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
  const [requestedView, setRequestedView] = useState<DeckView>(() => bindViewIncarnation(initialView, runtime.fleet));
  /* Every navigation goes through here, so no agent view is ever held without
     the incarnation of the record it was opened on (`bindViewIncarnation`). */
  const setView = useCallback((next: DeckView | ((current: DeckView) => DeckView)) => {
    setRequestedView((current) => bindViewIncarnation(typeof next === "function" ? next(current) : next, fleetNow.current));
  }, []);
  /**
   * Issue #1198 — the app's experimental surfaces, read once at startup. The
   * deck is one of them, so while it is hidden a view that names it — an
   * `initialView`, a deep link, a pane opened over it — is SHOWN as the
   * overview instead. Derived rather than written back, so nothing about the
   * request is lost and no effect races the first render; every navigation
   * control that could ask for the deck is itself withheld below (the rail,
   * the overview's Open deck buttons, voice's `open_deck`).
   */
  const features = desktopFeaturesOf(runtime);
  const view = useMemo(() => (features.showDeck ? requestedView : overviewInsteadOfDeck(requestedView)), [features.showDeck, requestedView]);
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
   * The settings document and the zoom keys live HERE, not in the deck,
   * because both are the app's and not one screen's — and `DeckShell` is the
   * only component mounted for every view. The deck is unmounted while the
   * overview is up, which is exactly how the zoom keys came to be dead on the
   * overview: they were bound in `ControlDeck`, so they went away with it.
   * `zooms on the overview, not only on the deck` in
   * `components/AgentOverview.test.tsx` is the guard, with the deck case
   * beside it as its control.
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
   * PRD #802 M7 — where the mounted deck publishes the context it can serve.
   *
   * A `useRef` and not state: nothing renders from it, and the only reader is
   * `dispatchVoice` below, at the moment a command runs. Making it state would
   * re-render the whole shell on every commit of the deck beneath it, to serve
   * a value nothing displays.
   */
  const deckVoiceContext = useRef<VoiceScreenContext | undefined>(undefined);
  /**
   * PRD #802 — the VOICE SURFACE's own half of the dispatch context.
   *
   * The deck publishes upward through `deckVoiceContext` while it is mounted,
   * which is what makes a deck-only row servable. The voice surface is mounted
   * on **every** screen — it is this component's second child, beside the screen
   * switch — so what it publishes here is servable everywhere, which is exactly
   * what `voice_off` needs and what neither the deck nor this shell can offer.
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
  useEffect(() => {
    setAgentStopConfirm((current) => current?.ownerView === agentView ? current : undefined);
  }, [agentView]);
  /** PRD #2119 — Generate config's outcome for one agent, shown in that agent's pane while it is open — and only for the process (incarnation) it was asked of. */
  const [paneConfigNotice, setPaneConfigNotice] = useState<{ deckId: string; agentId: string; incarnation?: string; message: string }>(); // voice-registry-exempt: the sentence reporting what a Generate config request did, shown in the pane
  useEffect(() => {
    setPaneConfigNotice((current) => current && agentView && current.deckId === agentView.deckId && current.agentId === agentView.agentId ? current : undefined);
  }, [agentView]);
  // A stopped agent can disappear from the listing before its action replies.
  // In either order, an agent close returns to the Dashboard, even from Daemons.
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
   *
   * The deck's own Close button is NOT routed here: {@link DeckSurface} builds
   * its own context and dispatches there, so routing it here as well would put
   * two dispatches on one click.
   */
  const closeAgentView = useCallback(() => VOICE_ACTIONS.closeAgentView.run({ closeAgentView: closeAgent }), [closeAgent]);
  /**
   * `Escape`, bound at `window` because the pane has no single focusable owner
   * — focus is usually inside xterm's helper textarea, which swallows keys
   * before React sees them.
   *
   * Exactly ONE `window` `keydown` listener exists for the pane, and that is a
   * property of the pane's contents rather than of this line: `OutputReader`
   * binds one too, `stopPropagation` does nothing between two listeners on the
   * same target, and the order is registration order.
   *
   * It takes TWO gates in `AgentTile` to make that true, and the PR review
   * found the second missing. `presentation="overlay"` renders no Reader, which
   * covers the tile being promoted; the other tiles the pane is drawn OVER stay
   * at `"tile"` and kept any Reader they already had, so opening the Reader on
   * one tile and the pane on another left two listeners answering one
   * `Escape` — closing the pane and that Reader together. `panePresent` is the
   * screen-wide gate that closes it, and it dismisses rather than hides: a
   * Reader restored on close would answer the next `Escape` instead of the
   * deck.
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
      if (event.metaKey || event.ctrlKey || event.altKey || agentView.from !== "overview") return;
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
  const base = agentView?.from ?? view.kind;
  /**
   * Issue #1197 — the one rail, and the overlays it shows as open. Held here
   * because this is the only component mounted for every screen; the deck's
   * panels read their half through `DeckSurface`'s `overlays` prop.
   */
  const screen: RailScreen = base === "overview" ? "overview" : "deck";
  const { open: overlaysOpen, setOverlay, closeOverlays, deck: deckOverlays } = useShellOverlays(screen);
  const railContext = useMemo<RailContext>(() => ({
    navigate: setView,
    // Settings opens over whichever screen is up; the deck's own panels exist
    // only on the deck, so asking for one elsewhere goes there first.
    openOverlay: (overlay) => {
      if (overlay === "settings") return setOverlay(screen, overlay, true);
      if (screen !== "deck") setView({ kind: "deck" });
      setOverlay("deck", overlay, true);
    },
    closeOverlays: () => closeOverlays(screen),
  }), [closeOverlays, screen, setOverlay]);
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
    setOverlay(screen, "addDaemon", true);
  }, [screen, setOverlay]);
  const closeAddDaemon = useCallback(() => setOverlay(screen, "addDaemon", false), [screen, setOverlay]);
  /* Reported 2026-12-07 — once the agent Add a deck started is running, its
     pane opens over the screen the dialog was on, with the keyboard in its
     terminal, as New agent leaves the agent it started (issue #2685). */
  const openAddDeckAgent = useCallback((target: AddDeckStarted) => {
    setOverlay(screen, "addDaemon", false);
    VOICE_ACTIONS.openAgent.run(railContext, { ...target, from: screen === "overview" ? "overview" : "deck" });
  }, [railContext, screen, setOverlay]);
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
    setOverlay(screen, "addDaemon", true);
    return undefined;
  }, [addDeckOpen, screen, setOverlay]);
  /**
   * `Escape` closes Settings over the overview. The deck's own blanket
   * dismissal covers it there, and the overview has no such handler.
   */
  const overviewSettingsOpen = screen === "overview" && Boolean(overlaysOpen.settings);
  useEffect(() => {
    if (!overviewSettingsOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOverlay("overview", "settings", false);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [overviewSettingsOpen, setOverlay]);
  const selectedDeckId = runtime.snapshot.connection.deckId;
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
   * Issue #2454 — opening an agent (its full-window pane from the dashboard, or
   * its overlay on the deck) tells its daemon, once per open, which clears the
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
   *
   * **The DECK-origin pane is not held either, and that is measured rather than
   * assumed.** A promoted pane marks everything off its own ancestor path
   * `inert` ({@link useInertBackground}, whose doc names a connection banner as
   * exactly the background content it re-marks), so a held deck-origin pane
   * would explain that the deck is not answering while putting the `Reconnect`
   * control that fixes it behind an inert barrier — verified on the fixture:
   * banner `inert`, button inheriting it. The deck screen already says the
   * thing, in its own banner, with the remedy attached, and shows no tiles a
   * reader could misread as live; the overview has no such sentence anywhere,
   * which is what makes the pane the only surface that can speak there. Both
   * halves are pinned by `leaves a deck-origin pane's screen to explain itself,
   * with its remedy reachable`.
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
   * in one commit. `undefined` on the deck path hands ownership to
   * {@link DeckSurface} without declaring anything; see {@link useShownTerminals}.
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
  const overviewShown = base === "overview"
    ? (agentView && paneAgent && paneDeckAttachable ? [{ deckId: agentView.deckId, agentId: agentView.agentId, incarnation: paneAgent.incarnation }] : [])
    : undefined;
  useShownTerminals(runtime.setShownTerminals, overviewShown);
  /**
   * PRD #1105's security audit — the deck-origin pane is FENCED on identity,
   * and closes rather than retargets.
   *
   * A deck-origin pane means "this agent, on the deck you are looking at": the
   * deck surface renders the selected deck and no other, so the pane's claim
   * and the view's `deckId` are the same claim. When the selected deck moves
   * out from under it — by the deck selector under an open pane, by a
   * `selectionFallback` the crate reports, or by another window writing the
   * settings document — that claim is no longer true of anything on screen.
   * Holding the pane open would promote the NEW deck's agent of the same
   * per-daemon monotonic id under the old one's name, with matching role text
   * and no deck identity in the dialog, and would route the user's keystrokes
   * to it.
   *
   * Closing is chosen over suspending because it is the only option that
   * leaves nothing to be wrong about: a suspended pane still has to say whose
   * agent it is showing, and the honest answer is "nobody's". The user lands on
   * the deck they just selected, which is what they asked for.
   *
   * The render below does not wait for this effect. `DeckSurface` promotes a
   * tile only on the full `(deckId, agentId)` match, so the mismatch commit
   * shows no pane at all and this closes the view behind it — the pane's
   * lookup, its shown declaration and its input authority never degrade to a
   * bare id, not even for one frame.
   *
   * An UNKNOWN selected deck is not a mismatch, which is why this is its own
   * comparison rather than `!paneDeckSelected` above. `reconnect`'s failure
   * path rebuilds `connection` without a `deckId`, and a transiently
   * unidentified deck is not evidence that the pane's deck changed — where for
   * the attach declaration it is exactly grounds to declare nothing. The two
   * conditions genuinely differ on that one input, and collapsing them would
   * close a deck-origin pane every time a reconnect failed.
   */
  const deckPaneRetargeted = agentView?.from === "deck" && selectedDeckId !== undefined && agentView.deckId !== selectedDeckId;
  useEffect(() => {
    if (deckPaneRetargeted) closeAgent();
  }, [deckPaneRetargeted, closeAgent]);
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
   * The deck path's shown declaration was never at risk — {@link DeckSurface}
   * derives it from `snapshot.agents`, so a retired agent shrinks the set and
   * the joined key changes on its own — and its render self-heals, because
   * `paneAgentId` resolves to `undefined` and promotes no tile. What it shared
   * with the overview was precisely this stale view, so the condition is written
   * for `agentView` rather than for `base === "overview"`.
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
    agentView?.from === "overview" && paneCards.get()?.cardFor(agentView.deckId, agentView.agentId, agentView.incarnation) !== undefined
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
  const cardBackedPane = agentView !== undefined && agentView.from === "overview" && paneAgent === undefined && !paneAgentReplaced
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
    : paneTabChoice?.ofView === requestedView ? paneTabChoice.tab
    : agentView.cardTab === true || cardBackedPane ? "card" : "terminal";
  const changePaneTab = useCallback((tab: PanelTab) => setPaneTabChoice({ ofView: requestedView, tab }), [requestedView]);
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
    } else if (!cardBackedPane && !(agentView.from === "overview" && paneCards.get()?.shownFor(agentView.deckId))) {
      return "This agent's daemon shows no cards.";
    }
    setPaneTabChoice({ ofView: requestedView, tab });
    return undefined;
  }, [agentView, cardBackedPane, paneCards, paneTab, requestedView]);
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
   * Held HERE because it opens over the deck's pane and the overview's alike,
   * and this is the one component mounted for both. It does not outlive what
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
  const paneShownAgent = base === "overview" ? (paneDeck && !paneAgentReplaced ? paneAgentShown : undefined) : paneAgent;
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
   * outranks dictation. Both the overview and the deck report theirs here
   * (review round 5: the deck's stop confirmation used to be invisible to the
   * voice gate); only one of them is mounted at a time, and each reports
   * `false` as it unmounts.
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
    const tracked = (stop: ConfirmAction) => async (choice: ConfirmChoice) => {
      const attempt = { view: agentView };
      stoppingAttempt.current = attempt;
      try { await stop(choice); } finally { if (stoppingAttempt.current === attempt) stoppingAttempt.current = undefined; }
    };
    // Issue #2436: closing the whole orchestration is a stop of this agent too, tracked the same way.
    setAgentStopConfirm({ ...question, ownerView: agentView, action: tracked(question.action), ...(question.alternative ? { alternative: { ...question.alternative, action: tracked(question.alternative.action) } } : {}) });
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
   * # The context is the deck's members plus the shell's two, and a dispatch the
   * host cannot serve is REFUSED rather than attempted
   *
   * `navigate` and `closeAgentView` are the two the SHELL owns, and they are
   * always there. The overlay togglers, the tile selection and the fixture
   * stepper belong to `DeckSurface`, which publishes them up through
   * `deckVoiceContext` while it is mounted (PRD #802 M7) — so a row naming one of
   * them is servable on the deck and the overlay rows stopped being a plumbing
   * project.
   *
   * **The shell's two are spread LAST on purpose.** The deck's own `navigate`
   * and `closeAgentView` forward to the props this component passed it, so they
   * are the same navigations by a longer route; taking the shell's directly
   * keeps behaviour identical whether or not a deck happens to be mounted, which
   * is what stops the overview and the deck disagreeing about what a command
   * does.
   *
   * On the overview the slot reads `undefined` and the context is the two alone.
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
   * overlay over the deck and leaves the view exactly where it was, so a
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
      from: base === "overview" ? "overview" : "deck",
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
      ...deckVoiceContext.current,
      /* The overview's, which is never mounted beside the deck, so the two
         cannot both publish (PRD #1223 U5). */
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
         over the New agent dialog or over the Runs screen. With none open it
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
      ...(overlaysOpen.settings && !overlayAbove(document.querySelector(SETTINGS_PANEL)) ? { closeSettings: () => setOverlay(screen, "settings", false) } : {}),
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
    /* Issue #1198 — the deck is hidden, so voice does not go there even when a
       resolver names it. The crate already withholds `open_deck` from what the
       model is offered (`voice::schema::annotate_for`); this is the same gate at
       the dispatch seam, for an answer that arrives anyway. Refused like any
       dispatch the host cannot serve, so the report says nothing ran. */
    if (outcome.invoke === OPEN_DECK_INVOKE && !features.showDeck) return undefined;
    /* PR #1451 round 3, change 4 — voice acts only on what is on screen. An
       answer naming an item a paged list shows on another page (an agent
       tile on the Daemons screen's page 2, resolved by Rust against the whole
       deck) is
       refused with that page, and nothing runs. */
    const pager = readPager();
    const offPage = pager && offPageTarget(outcome.params, pager.elsewhere, selectedDeckId);
    if (pager && offPage) {
      panelVoiceContext.current?.reportRefused?.(offPageSentence(offPage.label, offPage.page, pager.page));
      return {};
    }
    if (CARD_ACTIONS_EDITOR_ROW_INVOKES.includes(outcome.invoke as keyof typeof VOICE_ACTIONS) && typeof context.openCardActionsEditor !== "function") {
      panelVoiceContext.current?.reportRefused?.(agentView && base !== "overview" ? CARD_ACTIONS_NOT_ON_DECK_PANE : CARD_ACTIONS_NOT_AVAILABLE);
      return {};
    }
    const cardRowRefusal = DASHBOARD_CARD_ROW_REFUSALS[outcome.invoke as keyof typeof VOICE_ACTIONS];
    if (cardRowRefusal !== undefined && VOICE_ACTIONS[outcome.invoke as keyof typeof VOICE_ACTIONS].needs.some((member) => typeof context[member] !== "function")) {
      panelVoiceContext.current?.reportRefused?.(agentView && base !== "overview" ? cardRowRefusal : DASHBOARD_CARDS_NOT_SHOWN);
      return {};
    }
    if (!dispatchVoiceAction(outcome.invoke, context, target)) return undefined;
    // voice-registry-exempt: the Undo beside a voice report, restoring exactly the view that dispatch replaced
    return moved ? { undo: () => setView(previous) } : {};
  }, [agentView, base, closeAgent, confirmationOpen, confirmPaneStop, dialogLayerUp, features.showDeck, onPrBrowserPage, openAddDeckWithAgent, overlaysOpen.settings, paneAgent, prBrowser, prBrowserHost, pullRequestContext, railContext, readPager, screen, selectedDeckId, choosePaneTab, setOverlay, view, voicePane, runtime.sendTerminalInput]);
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
  /* The COMPOSITE identity, never the bare id. See `deckPaneRetargeted` above
     and `DeckSurface`'s own promotion condition. */
  const openAgent = agentView ? { deckId: agentView.deckId, agentId: agentView.agentId, ...(viewBound(agentView) ? { incarnation: agentView.incarnation } : {}) } : undefined;
  const screenNode = base === "overview"
    ? (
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
    )
    // voice-registry-exempt: the deck's navigator, which it names as `navigate` in its own registry context and dispatches through `VOICE_ACTIONS`
    : <DeckSurface runtime={runtime} settings={settings} onNavigate={setView} openAgent={openAgent} onCloseAgent={closeAgent} stopContext={agentStopContext} generateConfig={paneGenerateConfig} voiceChannel={deckVoiceContext} overlays={deckOverlays} onConfirmationChange={setConfirmationOpen} onPaneTabChange={setPaneTab} restartNotice={restartNotices} restartInterrupted={restartInterrupted} starNotice={starNotice} onDismissStarNotice={dismissStarNotice} antigravityNotice={antigravityToast} onDismissAntigravityNotice={dismissAntigravityToast} trustNotice={trustNotice} onDismissTrustNotice={dismissTrustNotice} />;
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
    This deliberately returns one fragment on both paths rather than the screen
    alone on one of them, because a fragment on one path and a `DeckSurface` on
    the other is a different root type and would remount everything under it.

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
     command palette, the shortcut guide, a project-commands review — read from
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
        {/* voice-registry-exempt: the rail's shortcut-sheet button — the sheet is a `ShellOverlay`, not a `DeckOverlay`, and no registry entry opens it */}
        <NavigationRail screen={screen} overlays={overlaysOpen} context={railContext} connection={runtime.snapshot.connection} features={features} onShowShortcuts={screen === "deck" ? () => setOverlay("deck", "shortcuts", true) : undefined} update={<SelfUpgradeRailButton check={selfUpgrade} onOpen={openSelfUpgrade} />} />
        {screenNode}
        {agentStopConfirm && <ConfirmDialog state={agentStopConfirm} onClose={() => setAgentStopConfirm(undefined)} />}
        {selfUpgradeDaemon && selfUpgrade && selfUpgradeApi && <LocalUpgradeFlow entry="notice" copies={{ check: selfUpgrade, api: selfUpgradeApi }} daemon={selfUpgradeDaemon.daemon} runtime={runtime} onClose={() => { setSelfUpgradeDaemon(undefined); recheckSelfUpgrade(); }} />}
        {/* The newer-release dialog asks before upgrading anything, so it counts as a confirmation for voice too (issue #1635). */}
        {/* PRD #1401: with the pull request browser open, voice is on the browser's screen. */}
        <VoiceControlPanel runtime={runtime} screen={prBrowser ? "pull_request" : view.kind} onDispatch={dispatchVoice} channel={panelVoiceContext} directories={readDirectories} newAgent={readNewAgent} newAgentInstance={readNewAgentInstance} endpoints={readEndpoints} pane={voicePane} fleet={runtime.fleet} selectedDeckId={selectedDeckId} confirmationOpen={confirmationOpen || selfUpgradeOpen} reading={settings.loaded ? readingSwitch : undefined} readingAgents={readingAgents} readingDecks={readingDecks} onReadingSwitch={switchReading} onReadingNoticeShown={readingNoticeShown} onVoiceChange={setVoiceOn} agentIncarnations={readAgentIncarnations} numbered={readNumbered} pages={readPager} dashboard={readDashboard} onChoiceChange={setChoiceOpen} keyboard={panelKeyboard} />
        <ShellSettings runtime={runtime} settings={settings} open={overlaysOpen.settings ?? false} onClose={() => setOverlay(screen, "settings", false)} addDaemonOpen={overlaysOpen.addDaemon ?? false} addDeckAgent={addDeckAgent} addDeckVoiceRequests={addDeckVoiceRequests} onCloseAddDaemon={closeAddDaemon} onAddDeckStarted={openAddDeckAgent} />
        {localUpgrade.target && <UpgradeDialog target={localUpgrade.target} runtime={runtime} onClose={localUpgrade.close} autoStart />}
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
  /* What the pane shows — `shownPanelTab`, as `AgentTile` renders it (issue #1400). */
  const shownTab = shownPanelTab(tab, desktopFeaturesOf(runtime).showAgentDetails, offersCard);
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
      open
      cardHeader={cardHeader}
      cardTab={cardTab}
      agent={agent}
      showDetails={desktopFeaturesOf(runtime).showAgentDetails}
      mode={runtime.mode}
      selected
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
      /* This deck's, for the same reason the agent above is: the bridge records
         hook events for the selected deck alone, so a non-selected deck's entry
         carries none rather than somebody else's. The terminal crosses decks;
         the evidence ring does not, and PRD #742 DECISION 1 keeps it that
         way. */
      evidence={deck.evidence}
      /* By the COMPOSITE key, for the same reason the agent above is resolved
         that way: a verdict recorded against the previously selected deck's
         `planner` would otherwise disable this pane and print that deck's
         rejection notice under this agent's heading, and that deck's cached
         grid would be submitted to this agent's PTY — reflowing it, and every
         other viewer attached to it, from a viewport on another machine. */
      onSelect={() => undefined}
      onTabChange={onTabChange}
      onTerminalInput={keyboardInput}
      onTerminalResize={runtime.resizeTerminal}
      appliedGeometry={runtime.appliedGeometry?.[boundAgentKey({ deckId: view.deckId, agentId: agent.id, incarnation: agent.incarnation })]}
      /* The evidence drawer is the deck's, and no screen is mounted here that
         could open it — so the handoffs tab lists evidence and selecting one
         does nothing, rather than pretending at a drawer that is not there.
         `onRename` is absent for the sharper version of the same reason: a
         rename reports its outcome through the deck's toast, and a rename that
         fails silently is worse than a header without the pencil. Both are
         capabilities this screen genuinely lacks rather than presentation
         differences, which is why neither is expressed through
         `presentation`. */
      onEvidenceSelect={() => undefined}
      onClose={onClose}
      stopContext={stopContext}
      generateConfig={generateConfig}
    />
  );
}

/**
 * PR #1451 round 3, change 4 — how many tiles the Daemons screen shows per
 * page while voice pages them: the 2 × 2 grid the 1–4 focus keys reach, so the
 * numbers on a page and the keys agree.
 */
const TILE_PAGE = 4;

/**
 * Issue #1668 — what voice calls a tile, in its numbered list, its off-page
 * sentence and the palette's Focus entry. An orchestration agent is named by
 * {@link agentSpokenName}, its run's title and its name, as the overview's
 * heading and Reading name it: every run of one orchestration names its roles
 * alike, so "Coder" alone could be any run's. A standalone agent keeps the role
 * its tile is headed with.
 */
function tileVoiceName(agent: AgentSession): string {
  return agent.tab.kind === "orchestration" ? agentSpokenName(agent) : agent.role;
}

/**
 * PRD #1105 M3 — the pane's WRAPPER, and the reason it is rendered whether or
 * not the pane is open.
 *
 * It positions {@link AgentTile} and carries the dialog chrome AROUND it; it
 * renders no part of the pane itself. That line is what keeps the PRD's "no
 * `AgentTileLarge`" criterion checkable — everything inside the box is one
 * component at two presentations, and everything outside it is position and
 * role.
 *
 * **Always rendered, because promote-in-place is a property of the React
 * tree.** React reconciles children by position, key and TYPE, so this element
 * has to exist at the tile's position in both states: flipping `open` then
 * changes this `div`'s attributes and the tile's `presentation`, and React
 * keeps the same `AgentTile` fiber, the same `TerminalViewport` beneath it and
 * therefore the same xterm instance with its scrollback, selection and cursor.
 * Rendering the wrapper only when open would swap a `div` in where an
 * `AgentTile` was, which is an unmount — a rebuilt xterm and a client-side
 * transcript re-write on every open and every close.
 *
 * Closed, the wrapper is `display: contents`, so `.agent-tile` remains the
 * grid item it has always been and the deck's layout is untouched.
 */
function AgentPaneFrame({ open, offPage, onOpen, onClose, stopContext, generateConfig, ...tile }: Omit<AgentTileProps, "presentation"> & { open: boolean; offPage?: boolean }) {
  /*
    The `aria-modal` below is a claim about the whole interface, and until the
    PRD's security audit it was false: the base screen is deliberately still
    mounted underneath, so every control on it — the rail, the other tiles, and
    the `DeckSelector` that can retarget the app to another deck — stayed
    keyboard-reachable behind a full-window dialog. `useInertBackground` is what
    makes the attribute true, by marking every element that is not an ancestor
    of this one inert and moving focus inside. See that hook for why it walks
    siblings rather than marking one subtree.
  */
  const paneRef = useInertBackground<HTMLDivElement>(open, OVERLAY_LAYER.pane);
  return (
    <div
      ref={paneRef}
      className={open ? "agent-pane-overlay" : "agent-pane-slot"}
      data-testid={open ? "agent-pane-overlay" : undefined}
      /* On another page of tiles while voice pages them (change 4): mounted, not shown. */
      style={offPage && !open ? { display: "none" } : undefined}
      role={open ? "dialog" : undefined}
      aria-modal={open ? "true" : undefined}
      aria-label={open ? `${tile.agent.role} agent` : undefined}
      /* Focusable only as a focus TARGET, never as a tab stop: the hook moves
         focus here when the pane opens over a control that had it, and Tab then
         proceeds into the pane's own controls. */
      tabIndex={open ? -1 : undefined}
    >
      <AgentTile
        {...tile}
        presentation={open ? "overlay" : "tile"}
        /* The open pane offers Back to dashboard; the tiles behind it offer Open.
           Its agent-ending control is separate from that view-only navigation. */
        onOpen={open ? undefined : onOpen}
        onClose={open ? onClose : undefined}
        stopContext={open ? stopContext : undefined}
        generateConfig={open ? generateConfig : undefined}
      />
    </div>
  );
}

/**
 * The deck with a settings state of its own.
 *
 * A three-line wrapper so the deck can still be rendered standalone — which is
 * what the tests do, and what every caller did before the settings state moved
 * up to {@link DeckShell}. The alternative was an optional `settings` prop on
 * {@link DeckSurface} falling back to its own hook, and that carries a trap
 * this does not: two live settings instances, one of them rendered by nothing,
 * so a later `save` against the wrong one would write state no screen reads.
 * Here there is exactly one instance per tree.
 */
export function ControlDeck(props: { runtime: DeckRuntimeState; onNavigate?: (view: DeckView) => void }) {
  const settings = useDesktopSettings(props.runtime);
  useAppliedAppearance(settings);
  // Issue #1197: the rail and the Settings sheet are the shell's, so a deck
  // rendered on its own carries the same pair {@link DeckShell} does.
  const { open, setOverlay, closeOverlays, deck } = useShellOverlays("deck");
  const context: RailContext = {
    navigate: (view) => props.onNavigate?.(view),
    openOverlay: (overlay) => setOverlay("deck", overlay, true),
    closeOverlays: () => closeOverlays("deck"),
  };
  // voice-registry-exempt: the standalone deck's opener for `AddDeckOpener`, which its selector reaches through `VOICE_ACTIONS.addDaemon`
  const openAddDaemon = useCallback(() => setOverlay("deck", "addDaemon", true), [setOverlay]);
  const closeAddDaemon = useCallback(() => setOverlay("deck", "addDaemon", false), [setOverlay]);
  const { onNavigate } = props;
  const openAddDeckAgent = useCallback((target: AddDeckStarted) => {
    setOverlay("deck", "addDaemon", false);
    if (onNavigate) VOICE_ACTIONS.openAgent.run({ navigate: onNavigate }, { ...target, from: "deck" });
  }, [onNavigate, setOverlay]);
  return (
    <AddDeckOpener.Provider value={openAddDaemon}>
      {/* voice-registry-exempt: the rail's shortcut-sheet button — the sheet is a `ShellOverlay`, not a `DeckOverlay`, and no registry entry opens it */}
      <NavigationRail screen="deck" overlays={open} context={context} connection={props.runtime.snapshot.connection} features={desktopFeaturesOf(props.runtime)} onShowShortcuts={() => setOverlay("deck", "shortcuts", true)} />
      <DeckSurface {...props} settings={settings} overlays={deck} />
      <ShellSettings runtime={props.runtime} settings={settings} open={open.settings ?? false} onClose={() => setOverlay("deck", "settings", false)} addDaemonOpen={open.addDaemon ?? false} onCloseAddDaemon={closeAddDaemon} onAddDeckStarted={openAddDeckAgent} />
    </AddDeckOpener.Provider>
  );
}

/** A deck tile's identity: its deck, agent id and the daemon process that listed it. */
/**
 * PRD #743: the Appearance choice, put on the document root on LOAD as well as
 * on change. One effect keyed on the stored value means the panel only has to
 * save — the change is optimistic in `useDesktopSettings`, so this runs on the
 * click rather than after the disk write, and there is no restart and no second
 * path that could disagree with this one.
 *
 * Called by the shell that owns the settings instance (`DeckShell`, and
 * `ControlDeck` for a deck rendered on its own), not by a screen: it lived in
 * `DeckSurface` until PR #2491, so on the Dashboard — the screen the app opens
 * on since #1307, with the deck behind the experimental flag — a choice made in
 * Settings applied only at the next launch.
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

function tileKey(agent: { daemonId: string; id: string; incarnation?: string }): string {
  return `${agent.daemonId}\u0000${agent.id}\u0000${agent.incarnation ?? ""}`;
}

export function DeckSurface({ runtime, settings, onNavigate, openAgent, onCloseAgent, stopContext, generateConfig, voiceChannel, overlays: shellOverlays, onConfirmationChange, onPaneTabChange, restartNotice, restartInterrupted, starNotice, onDismissStarNotice, antigravityNotice, onDismissAntigravityNotice, trustNotice, onDismissTrustNotice }: { runtime: DeckRuntimeState; settings: DesktopSettingsState; onNavigate?: (view: DeckView) => void; openAgent?: { deckId: string; agentId: string; incarnation?: string }; onCloseAgent?: () => void; stopContext?: AgentTileProps["stopContext"]; generateConfig?: AgentTileProps["generateConfig"]; voiceChannel?: VoiceContextChannel; overlays?: ScreenOverlays; onConfirmationChange?: (open: boolean) => void; onPaneTabChange?: (tab: PanelTab) => void; restartNotice?: readonly RestartNoticeEntry[]; restartInterrupted?: RestartInterrupted; starNotice?: string; onDismissStarNotice?: () => void; antigravityNotice?: string; onDismissAntigravityNotice?: () => void; trustNotice?: TrustRequestNotice; onDismissTrustNotice?: () => void }) {
  const { mode, setShownTerminals } = runtime;
  const keyboardInput = useKeyboardInput(runtime.sendTerminalInput);
  // #1083: this screen cannot merge across decks, so under All Decks it shows
  // "Select a deck" and renders nothing of the local deck the selection
  // resolves to underneath — see `deckScreenSnapshot`. Two sources, either of
  // which is enough: the stored token, which moves the moment the selector is
  // used, and the crate's own `allDecks` on the snapshot, which travels WITH
  // the local deck's content — so a start with All Decks stored cannot flash
  // local tiles while the settings read is still in flight.
  const allDecks = selectsAllDecks(settings.settings.endpoints) || runtime.snapshot.allDecks === true;
  const snapshot = useMemo(() => deckScreenSnapshot(runtime.snapshot, allDecks), [runtime.snapshot, allDecks]);
  const features = desktopFeaturesOf(runtime);
  /**
   * Issue #1197 — the overlay booleans are held by the shell that renders the
   * one rail, because the rail shows them as active and Settings opens over the
   * overview as well. A deck rendered bare, as some tests do, keeps a state of
   * its own so it still renders the same.
   */
  const ownOverlays = useShellOverlays("deck").deck;
  const overlays = shellOverlays ?? ownOverlays;
  const setOverlay = overlays.set;
  /**
   * Which tile is promoted, decided on the FULL `(deckId, agentId)` identity.
   *
   * PRD #1105's security audit. This prop was a bare `openAgentId`, and agent
   * ids are per-daemon monotonic — so when the selected deck moved under an
   * open pane, the arriving deck's namesake matched and was promoted into it.
   * Same role, same display text, no deck identity in the dialog, and
   * `sendTerminalInput(agentId, …)` resolving the bare-id session that now
   * belonged to the other machine. `DeckShell` closes the view when that
   * happens; this is the render-synchronous half, so no such commit exists even
   * before the effect runs.
   *
   * Every agent here carries the selected deck's `daemonId`, so this is exactly
   * the comparison `DeckShell` makes — expressed per tile, at the seam that
   * decides what the user sees, rather than trusted from the caller.
   */
  const paneAgentId = openAgent && snapshot.agents.some((agent) => agent.daemonId === openAgent.deckId && viewAgent([agent], { kind: "agent", from: "deck", ...openAgent }) !== undefined)
    ? openAgent.agentId
    : undefined;
  /*
    PR #1451 round 3, change 3 — the tiles, numbered in grid order while voice
    is on: the same order the 1–4 keys focus, so a tile's number and its key
    agree. Declared whenever the grid is on screen and no pane covers it.
  */
  const tilesShown = !allDecks && snapshot.agents.length > 0;
  /*
    PR #1451 round 3, change 4 — while voice is on and no pane is open, more
    tiles than one page are shown a page at a time: the 2 × 2 grid the 1–4
    keys reach ({@link TILE_PAGE}), so a tile's number, its key and what voice
    can act on are the same four. The tiles on other pages stay mounted and
    hidden, so their terminals keep their state.
  */
  const voiceOn = useVoiceOn();
  const tilesPageable = tilesShown && paneAgentId === undefined;
  // voice-registry-exempt: which page of tiles is showing — turned by `nextPage` / `previousPage` through the shell's pager registry
  const [tilePage, setTilePage] = useState(1);
  const tileSlice = pageSlice(snapshot.agents.length, TILE_PAGE, tilePage);
  const tilesPaged = voiceOn && tilesPageable && tileSlice.pages > 1;
  const shownTiles = useMemo(() => (tilesPaged ? snapshot.agents.slice(tileSlice.start, tileSlice.end) : snapshot.agents), [snapshot.agents, tileSlice.end, tileSlice.start, tilesPaged]);
  const tilePager = useMemo<VoicePager | undefined>(() => (tilesPaged
    ? {
      page: tileSlice.page,
      pages: tileSlice.pages,
      turn: (delta) => setTilePage(tileSlice.page + delta),
      elsewhere: snapshot.agents.flatMap((agent, index): VoiceOffPageItem[] => (index >= tileSlice.start && index < tileSlice.end
        ? []
        : [{ kind: "agent", value: agent.id, deckId: agent.daemonId, label: tileVoiceName(agent), page: Math.floor(index / TILE_PAGE) + 1 }])),
    }
    : undefined), [snapshot.agents, tileSlice, tilesPaged]);
  usePager("screen", tilePager);
  const numberedTiles = useMemo(() => (
    tilesPageable
      ? shownTiles.map((agent): VoiceNumberedEntryDto => {
        const label = tileVoiceName(agent);
        return {
          kind: "agent",
          value: agent.id,
          deckId: agent.daemonId,
          label,
          names: [...new Set([agent.role, agent.displayName, agent.cli])].filter((name): name is string => Boolean(name) && name !== label),
        };
      })
      : undefined
  ), [shownTiles, tilesPageable]);
  const numberedTileSections = useMemo<VoiceNumberedSectionDto[] | undefined>(() => numberedTiles && [{ kind: "agent", entries: numberedTiles }], [numberedTiles]);
  useNumberedList("screen", numberedTileSections);
  const tileNumbers = useNumbersShown("screen") && numberedTiles !== undefined;
  const [selectedAgentId, setSelectedAgentId] = useState("");
  /* Each tile's panel tab, keyed like its frame: by agent id AND daemon
     process (Qodo on PR #1817, finding 21), so an unrelated agent a restarted
     deck lists under the same id opens on its terminal, not on the tab chosen
     for its predecessor. */
  const [tabs, setTabs] = useState<Record<string, PanelTab>>({});
  const tabOf = (agent: { daemonId: string; id: string; incarnation?: string } | undefined) => (agent ? tabs[tileKey(agent)] : undefined) ?? "terminal";
  // A connected listing names the current process even when it lists nobody.
  // Forget that deck's retired choices; a disconnect or an unnamed listing
  // does not establish a successor, so keep its choices until one is known.
  useEffect(() => {
    const processes = new Map(runtime.fleet.flatMap((deck) => deck.connection.status === "connected" && deck.connection.deckId !== undefined && deck.connection.incarnation !== undefined
      ? [[deck.connection.deckId, deck.connection.incarnation] as const]
      : []));
    // voice-registry-exempt: a lifecycle invariant that forgets retired processes, not a tab-selection control
    setTabs((current) => {
      const entries = Object.entries(current);
      const kept = entries.filter(([key]) => {
        const [deckId, , incarnation] = key.split("\u0000");
        const process = processes.get(deckId);
        return process === undefined || process === incarnation;
      });
      return kept.length === entries.length ? current : Object.fromEntries(kept);
    });
  }, [runtime.fleet]);
  const [selectedEvidenceId, setSelectedEvidenceId] = useState(""); // voice-registry-exempt: which evidence item the drawer shows — a selection within the drawer, which the drawer's rows and J/K set
  const [evidenceOpen, setEvidenceOpen] = useState(evidenceOpenOnFirstLoad);
  const projectsOpen = overlays.open.projects ?? false;
  const profilesOpen = overlays.open.profiles ?? false;
  const [terminalFocus, setTerminalFocus] = useState<{ agentId: string; token: number }>();
  const orchestrationOpen = overlays.open.orchestration ?? false;
  const [paletteOpen, setPaletteOpen] = useState(false); // voice-registry-exempt: the command palette is the registry's own surface: it lists entries and runs them, and opening it runs none
  const helpOpen = overlays.open.shortcuts ?? false;
  // voice-registry-exempt: the shortcut sheet is a `ShellOverlay` and not a `DeckOverlay` — no registry entry opens it; `?` and the rail's bottom button do
  const setHelpOpen = (open: boolean) => setOverlay("shortcuts", open);
  /* Issue #1234: a sentence, with a failure's technical detail beside it, and
     nothing else. The roles a failed launch could not confirm
     are stopped are the runtime's `cleanupWarnings`, which outlive any notice. */
  const [noticeState, setNoticeState] = useState<{ message: string; detail?: string }>(); // voice-registry-exempt: the toast's sentence, reporting what an action did
  /* PR #1623 review: a failure's technical detail rides beside its sentence
     rather than inside it, so the sentence stays equal to the one `runAction`
     recorded as `runtime.error` and `dismissToast` can match the two. */
  const notice = noticeState?.message;
  const setNotice = (message: string | undefined, detail?: string) => setNoticeState(message === undefined ? undefined : { message, ...(detail === undefined ? {} : { detail }) });
  const [confirm, setConfirm] = useState<ConfirmState>(); // voice-registry-exempt: the confirmation an action that starts or stops agents asks first — opened by the action it guards, never on its own
  /* PRD #1885 — the Runs screen's review of a project's commands before Activate. */
  const trustReview = useProjectTrustReview(runtime);
  const approveTrustReview = trustReview.approve;
  const approveReviewed = useCallback((token: string) => { void approveTrustReview(token); }, [approveTrustReview]);
  const [upgrade, setUpgrade] = useState<UpgradeTarget>(); // voice-registry-exempt: the Upgrade / Replace daemon dialog (PRD #1487) — opened only by those two buttons, and it asks before stopping anything
  /* PRD #1260 review, round 5 — told whenever this screen's confirmation opens
     or closes, exactly as the overview reports its own: the voice panel's gate
     refuses a pane write while one is open, and an opening one ends the
     dictation mode. The Upgrade / Replace daemon dialog counts as one: it
     asks whether to stop agents (PRD #1487 review). */
  const confirmationOpen = confirm !== undefined || upgrade !== undefined;
  const confirmationChanged = useRef(onConfirmationChange);
  confirmationChanged.current = onConfirmationChange;
  useEffect(() => { confirmationChanged.current?.(confirmationOpen); }, [confirmationOpen]);
  /* A deck unmounted with a confirmation up takes the confirmation with it. */
  useEffect(() => () => { confirmationChanged.current?.(false); }, []);
  /* PR #1451 — the open pane's tab, reported for the voice panel the same way
     (see `paneTab` in `DeckShell`). */
  const paneTabChanged = useRef(onPaneTabChange);
  paneTabChanged.current = onPaneTabChange;
  /* The tab the pane SHOWS, not the stored one: since issue #1400 a stored
     tab naming a hidden panel falls back to Terminal through `shownPanelTab`,
     and the voice gate must read what is on screen. */
  const shownPaneTab = paneAgentId === undefined ? "terminal" : shownPanelTab(tabOf(snapshot.agents.find((agent) => agent.id === paneAgentId)), features.showAgentDetails);
  useEffect(() => { paneTabChanged.current?.(shownPaneTab); }, [shownPaneTab]);
  useEffect(() => () => { paneTabChanged.current?.("terminal"); }, []);
  /*
   * PRD #819 M6: the projects come from the daemon and nothing is remembered.
   * `useProjects` used to seed a `localStorage` list from the desktop's own
   * guess at a working directory and treat it as the source of truth for the
   * launch cwd — which, against a remote daemon, named a directory on the wrong
   * machine and did not error.
   *
   * The listing is re-fetched when the connection changes and when the agent
   * set moves, because enumeration is derived from LIVE state: a project stops
   * being known the moment its last agent exits.
   *
   * PRD #819 Greptile P2(c): the key used to be `status:agentCount`, and a count
   * does not determine the answer. The daemon derives its project list from its
   * startup cwd, every live agent's `cwd`, every orchestration role's
   * `orchestration_cwd` and every registered schedule's working directory — so
   * replacing an agent with one in another project keeps the count identical and
   * changes the list. The key below carries the seeds this client can actually
   * observe, deduplicated and sorted so it is a set rather than an ordering, and
   * keeps the agent count as well: the key is then a strict superset of the old
   * one, and cannot re-list less often than it did.
   *
   * Issue #887 closed the third seed: registered schedule directories. They
   * still reach no desktop surface and none should — the app shows no schedule
   * — so what travels is `scheduleRevision`, one monotonic integer the daemon
   * bumps whenever its registered task set changes. Registering a schedule in a
   * directory the daemon has nothing else running in adds a project, and the
   * key can now move in response instead of leaving the picker a manual
   * **Refresh** away from the truth. Absent from a daemon that does not report
   * one, which reverts exactly to the previous behaviour rather than to a
   * spurious re-list.
   *
   * The last seed stays deliberately absent and is not a gap: the daemon's own
   * startup cwd is fixed for that daemon's life, so a change in it implies a
   * different daemon, which `socketPath` below now carries.
   *
   * **`socketPath` leads, because the rest of the key is only meaningful
   * WITHIN one deck** (issue #887, Greptile P1). Every other component is a
   * fact about a particular daemon's world — and `scheduleRevision` most
   * sharply so, since it counts from 0 on each daemon start and so is
   * comparable only against earlier values from the same connection. Switching
   * between two connected decks that happen to agree on status, agent count,
   * working directories and revision left the key identical, so `useProjects`
   * never re-listed and the picker kept offering the deck the user had just
   * switched AWAY from. `connection.socketPath` is the per-daemon identity the
   * bridge already uses as `daemonId`, and putting it first makes every
   * comparison below it a within-deck one.
   */
  const projectsRevision = useMemo(() => {
    const seeds = snapshot.agents.flatMap((agent) => [agent.cwd, agent.tab.kind === "orchestration" ? agent.tab.cwd : undefined]);
    const distinct = [...new Set(seeds.filter((cwd): cwd is string => Boolean(cwd)))].sort();
    // NUL as the separator: `is_valid_cwd` refuses it, so no directory can spell
    // one and no two different seed sets can collapse onto the same key. The
    // schedule revision is an integer and joins on the same separator; `""` for
    // an unreporting daemon is a value no revision can spell, so it cannot be
    // confused with revision 0.
    return [
      snapshot.connection.socketPath ?? "",
      snapshot.connection.status,
      String(snapshot.agents.length),
      snapshot.scheduleRevision === undefined ? "" : String(snapshot.scheduleRevision),
      ...distinct,
    ].join("\u0000");
  }, [snapshot.agents, snapshot.connection.socketPath, snapshot.connection.status, snapshot.scheduleRevision]);
  const projectState = useDaemonProjects({
    listProjects: runtime.listProjects,
    resolveProject: runtime.resolveProject,
    revision: projectsRevision,
    enabled: mode === "live" && snapshot.connection.status === "connected" && !allDecks,
    // Issue #824 (Qodo): the selection belongs to the deck that resolved it, so
    // neither the role-commands editor nor the Runs launch is handed a path
    // another deck resolved.
    deckId: snapshot.connection.deckId,
  });
  const activeProject = allDecks ? undefined : projectState.selected;
  // Issue #1044 — the selected deck's live orchestrations, which the Runs
  // launch's Run name is suggested against and checked for collisions in, the
  // way the New agent dialog reads the deck it targets.
  const orchestrationDeckId = snapshot.connection.deckId;
  const orchestrationLiveTitles = useMemo(() => (orchestrationDeckId ? liveOrchestrationTitles(runtime.fleet, orchestrationDeckId) : []), [runtime.fleet, orchestrationDeckId]);
  const orchestrationLiveDirectories = useMemo(() => (orchestrationDeckId ? liveOrchestrationDirectories(runtime.fleet, orchestrationDeckId) : []), [runtime.fleet, orchestrationDeckId]);
  // Read at CONFIRM time, not when the dialog was built: the confirmation can
  // sit open while another run takes the title (PR #1333 review).
  const orchestrationLiveTitlesRef = useRef(orchestrationLiveTitles);
  orchestrationLiveTitlesRef.current = orchestrationLiveTitles;

  useEffect(() => {
    if (!selectedAgentId || !snapshot.agents.some((agent) => agent.id === selectedAgentId)) {
      // voice-registry-exempt: an invariant, not a control — keeps the selection on a live agent when the snapshot moves under it
      setSelectedAgentId(snapshot.agents[0]?.id ?? "");
    }
  }, [selectedAgentId, snapshot.agents]);

  useEffect(() => {
    if (!selectedEvidenceId || !snapshot.evidence.some((item) => item.id === selectedEvidenceId)) {
      setSelectedEvidenceId(snapshot.evidence[0]?.id ?? "");
    }
  }, [selectedEvidenceId, snapshot.evidence]);

  /* Issue #824: the role order earlier versions kept is retired, once, here. */
  useEffect(() => { removeRetiredStorageKeys(); }, []);

  /**
   * Every tile currently rendering a terminal (PRD #745 M7). `AgentTile` mounts
   * a terminal whenever its tab is `"terminal"`, which is also the default, so
   * the derivation has to repeat that `?? "terminal"` fallback exactly — and,
   * since issue #1400, the tile's own `shownPanelTab` fallback with it.
   */
  const shownTerminals = snapshot.agents
    .filter((agent) => shownPanelTab(tabOf(agent), features.showAgentDetails) === "terminal")
    /* The agent's OWN deck, which on this screen is always the selected one —
       written as the agent's rather than read off the connection so the
       declaration cannot drift from what the tile actually mounted. */
    /* PRD #1666 part 2 (G-fix5): with the daemon process that listed the row,
       so the terminal opened for it is bound to that process. */
    .map((agent) => ({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation }));

  /**
   * ONE call per render commit carrying ALL the shown ids, never one call per
   * tile: `setShownTerminals` is declarative, so nine tiles declaring
   * themselves one at a time would leave eight of the nine in the warm set and
   * evict five of them. Deleting this line does not fail a bridge test — it
   * silently leaves the deck with no attached terminals at all.
   *
   * PRD #1105 M4 moved the mechanism into {@link useShownTerminals} without
   * changing what the deck declares, so the deck path's most useful property
   * survives by construction: opening the agent pane over the grid changes
   * neither `snapshot.agents` nor `tabs`, so the set is unchanged, so **no call
   * is made at all** on open or on close.
   *
   * This is the deck tree's owner. The overview tree's is `DeckShell`, and the
   * two screens are mutually exclusive, so exactly one is ever mounted.
   */
  useShownTerminals(setShownTerminals, shownTerminals);

  const orderedStages = snapshot.stages;
  const selectedAgent = snapshot.agents.find((agent) => agent.id === selectedAgentId);
  const selectedEvidence = snapshot.evidence.find((item) => item.id === selectedEvidenceId);
  /**
   * PRD #741 M7. Stop and Replace act on a process on **this** machine, so they
   * are unavailable for a remote deck — and this gate is rendering a refusal
   * that already exists rather than inventing one: `Endpoint::require_local`
   * makes the operation unreachable by type, and `connection.localOnlyReason`
   * is its own sentence.
   *
   * Over a forwarded socket the consequence of not gating is not a no-op:
   * `run_daemon_stop` resolves its target from the socket's peer credentials,
   * which name the local `ssh` client, so Stop would tear the tunnel down and
   * report that a daemon had stopped gracefully.
   */
  const remoteDeck = snapshot.connection.deckKind === "remote";
  /* Issue #1073: Stop daemon reaches a remote deck too, over the wire stop, unless its daemon is too old for it. */
  const stopOffer = stopDaemonOffer(snapshot.connection);
  const canControlDaemon = stopOffer.offered && stopOffer.reason === undefined;
  /*
   * The connection banner's buttons, decided once so the buttons it renders and
   * the sentence that explains them (`incompatibleRemedy`) cannot disagree. An
   * incompatible daemon is `error` WITH `daemonDetected` — a daemon answered and
   * was refused; `error` without it is the app's own bridge failing.
   */
  const incompatibleDaemon = snapshot.connection.status === "error" && snapshot.connection.daemonDetected === true;
  /*
   * PRD #1487 D10: Replace daemon runs the shared upgrade procedure, so it is
   * no longer withheld while agents run — the daemon names every agent and
   * role a restart would stop and the dialog asks first. The rest of its
   * gating is unchanged: live mode, the local deck, an incompatible daemon.
   */
  const offersReplace = mode === "live" && !remoteDeck && incompatibleDaemon && Boolean(runtime.upgradeDaemon);
  /*
   * PRD #1487 D8/D9: Upgrade, on a remote deck the crate says runs an older
   * release. In the banner beside Connect anyway when the daemon was refused
   * or connected anyway; on the top bar otherwise.
   */
  const offersUpgrade = upgradeOffered(snapshot.connection) && Boolean(runtime.upgradeDaemon);
  const upgradeInBanner = offersUpgrade && (incompatibleDaemon || snapshot.connection.buildStampMismatchOnly === true);
  const offersConnectAnyway = mode === "live" && snapshot.connection.status === "error" && snapshot.connection.buildStampMismatchOnly === true;
  /*
    Issue #1490: a disconnected deck offers ONE remedy, the one its reason
    names. A deck without a reason (fixture data, an older snapshot) keeps the
    old pair: Start daemon on a local deck, beside Reconnect.
  */
  const disconnectedReason = snapshot.connection.status === "disconnected" ? snapshot.connection.disconnectedReason : undefined;
  const offersStart = mode === "live" && snapshot.connection.status === "disconnected" && disconnectedRemedy(snapshot.connection, remoteDeck ? "reconnect" : "start-daemon") === "start-daemon";
  const offersReconnect = !(offersStart && disconnectedReason !== undefined);
  const bannerRemedy = incompatibleDaemon
    ? incompatibleRemedy(snapshot.connection, { upgrade: upgradeInBanner, replaceDaemon: offersReplace, connectAnyway: offersConnectAnyway, reconnect: true })
    : undefined;

  const coordinator = snapshot.agents.find((agent) => agent.isStartRole);

  const perform = async (action: DeckAction, success?: string) => {
    try {
      await runtime.runAction(action);
      if (success) setNotice(success);
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const renameAgent = async (agentId: string, displayName: string, incarnation?: string) => {
    await perform({ type: "rename_agent", agentId, displayName, incarnation }, displayName === "" ? "Agent name cleared." : `Agent renamed to ${displayName}.`);
  };

  /**
   * Every deck overlay closed, the deck itself left alone. Only the deck's own
   * panels: the shortcut sheet is not a {@link DeckOverlay} and has its own
   * close. Each write is `setOverlay(…, false)`, a dismissal, which is why it
   * may live outside the context below (PRD #1195's capability-state rule).
   */
  const closeOverlays = () => DECK_OVERLAYS.forEach((overlay) => setOverlay(overlay, false));
  /**
   * Issue #2148 — a spoken Retry or Cancel on an agent's deck messages: the
   * confirmation listing them, which this screen draws as it draws its other
   * confirmations, and whose button sends each one; the outcome is the toast's.
   * The tile's own Retry and Cancel act on their one message directly.
   *
   * Defined here rather than inside the context below on purpose: `confirm`
   * and the toast are not capabilities this member owns (every action that
   * asks first opens `confirm`, and every outcome reports through the toast),
   * so their setters must not become registry-owned by being named there.
   */
  const inboxScreenNow = useRef<InboxScreenNow>({ agents: snapshot.agents, allDecks, confirm });
  inboxScreenNow.current = { agents: snapshot.agents, allDecks, confirm };
  const confirmInboxAction: VoiceScreenContext["confirmInboxAction"] = (verb, target) => {
    const question = confirmInboxActionFor(verb, target, { agents: snapshot.agents, allDecks, confirmationOpen, inboxAction: runtime.inboxAction }, (sentence) => setNotice(sentence), () => inboxScreenNow.current);
    if (typeof question === "string") return question;
    setConfirm(question);
    return undefined;
  };

  /**
   * PRD #802 M2 — the deck's half of the action registry's context, and the one
   * place the rail buttons, the palette entries, the tile's open/close pair and
   * (since PRD #1195 M1) the in-panel controls reach their state from.
   *
   * **The setters are named INSIDE this literal, and that is load-bearing**
   * (PRD #1195 M2): `xtask/linkage-check`'s capability-state rule derives the
   * registry-owned setters from what this literal names, and fails the build
   * on a write to one of them anywhere else that is not a dismissal or does
   * not carry a written exemption. A helper defined above and referenced here
   * would hide its setters from that derivation, which is why
   * `focusTerminal`'s body is written in place rather than beside it.
   *
   * Each setter is React's own or `useShellOverlays`' stable one, which is what
   * makes it safe for the `window` keydown effect below to close over the
   * first render's copy.
   *
   * **`onNavigate` and `onCloseAgent` stay optional here rather than in the
   * registry.** Both have been optional props since PRD #1105, so a deck
   * mounted without them renders and its Overview button does nothing — the
   * behaviour this move must not change. Deciding what an absent prop means is
   * the host's job; the registry's job is to be the dispatch seam.
   */
  const voiceContext: VoiceScreenContext = {
    navigate: (view) => onNavigate?.(view),
    closeAgentView: () => onCloseAgent?.(),
    openOverlay: (overlay) => setOverlay(overlay, true),
    closeOverlays,
    toggleEvidence: (open) => setEvidenceOpen((current) => open ?? !current),
    selectAgent: setSelectedAgentId,
    /*
     * Issue #1042: the terminal IS the input path now, so the palette's
     * "Message coordinator…" entry puts the caret where the agent's own CLI
     * grammar lives instead of in a composer that no longer exists. It still
     * sends nothing — it selects the agent, shows its terminal, and asks that
     * terminal to take focus.
     */
    focusTerminal: (agentId) => {
      setSelectedAgentId(agentId);
      const agent = snapshot.agents.find((candidate) => candidate.id === agentId);
      if (agent) setTabs((current) => ({ ...current, [tileKey(agent)]: "terminal" }));
      setTerminalFocus((current) => ({ agentId, token: (current?.token ?? 0) + 1 }));
    },
    advanceFixture: () => { void perform({ type: "advance_fixture" }); },
    confirmInboxAction,
  };

  /**
   * PRD #802 M7 — publish that context UP to {@link DeckShell}.
   *
   * The shell is the only component mounted for every screen, so it is where a
   * voice dispatch has to be built; but five of the registry's entries reach
   * state that lives here, in this component's `useState` booleans, and the
   * shell cannot see it. Before this, a row naming one of them type-checked,
   * passed linkage-check rule 14, and threw at the call — with `context.openOverlay is not a
   * function` rendered at the user above the report sentence.
   *
   * **No dependency array, on purpose**, for `useInertBackground`'s reason:
   * `voiceContext` is rebuilt on every render because it closes over this
   * render's props and setters, so re-publishing on every commit is what keeps
   * the shell dispatching through live closures rather than the first ones.
   * Nothing dispatches between a commit and its effects, so the momentary
   * `undefined` a cleanup leaves is unobservable.
   *
   * The cleanup is the load-bearing half: unmounted — which is the whole time
   * the overview is up — the slot reads `undefined`, the shell offers its own
   * two members alone, and `dispatchVoiceAction` refuses an entry needing more
   * instead of calling into a deck that is not there.
   */
  useEffect(() => {
    if (!voiceChannel) return;
    voiceChannel.current = voiceContext;
    return () => { voiceChannel.current = undefined; };
  });

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      if (event.key === "Escape") {
        // Not a registry dispatch, and the distinction is worth keeping: this
        // is a blanket DISMISSAL — palette, shortcut sheet, confirm dialog and
        // every overlay at once — rather than the Deck control, which shows the
        // deck. It shares `closeOverlays` so the deck overlays are listed once.
        setPaletteOpen(false); setHelpOpen(false); closeOverlays(); setConfirm(undefined);
        return;
      }
      // Asked here rather than at the top, because the two branches above do not
      // need it: `event.target` is an `EventTarget`, which the DOM does not
      // guarantee is an element — a keydown dispatched on `window` has no
      // `matches` at all. Narrowed with `instanceof` rather than asserted into
      // an `HTMLElement`, so the type system checks this call and whatever is
      // added beside it (#826).
      const target = event.target;
      if (target instanceof Element && target.matches("input, textarea, select, [contenteditable='true'], .xterm-helper-textarea")) return;
      if (event.key === "?") { event.preventDefault(); setHelpOpen(true); return; }
      if (/^[1-4]$/.test(event.key)) {
        /* The tiles showing: the page, while they page (change 4). */
        const agent = shownTiles[Number(event.key) - 1];
        // Through the registry, because this is the SAME capability the
        // palette's `Focus <role>` entries dispatch and a second path to one
        // capability is what PRD #802's first risk is about. Safe from the
        // listener's stale `voiceContext` because `selectAgent` is React's own
        // setter — every member this handler reaches has to stay that way.
        if (agent) VOICE_ACTIONS.focusAgent.run(voiceContext, { agentId: agent.id });
      }
      if ((event.key === "j" || event.key === "k") && snapshot.evidence.length) {
        const current = Math.max(0, snapshot.evidence.findIndex((item) => item.id === selectedEvidenceId));
        const delta = event.key === "j" ? 1 : -1;
        const next = (current + delta + snapshot.evidence.length) % snapshot.evidence.length;
        setSelectedEvidenceId(snapshot.evidence[next].id);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selectedEvidenceId, shownTiles, snapshot.evidence]);

  const requestStop = () => {
    if (!selectedAgent) {
      const deckId = snapshot.connection.deckId;
      if (!canControlDaemon || deckId === undefined) return;
      setConfirm({
        ...stopDaemonConfirmCopy(snapshot.connection),
        label: "Stop daemon",
        busyLabel: "Stopping…",
        action: async () => {
          // The crate's own sentence: "stopped" only for a daemon it saw go, and
          // "still shutting down" for one that accepted and had not gone yet.
          try {
            const result = await runtime.runAction({ type: "stop_daemon", deckId });
            setNotice(result.message ?? "Daemon stopped.");
          } catch (cause) {
            // PRD #1790 review R10: a refusal stays in the dialog, as the TUI's Stop shows it.
            const refusal = stopRefusalFrom(cause);
            if (refusal) return refusal;
            setNotice(cause instanceof Error ? cause.message : String(cause));
          }
        },
      });
      return;
    }
    const deckId = snapshot.connection.deckId ?? "";
    const overviewAgent = toOverviewAgent(selectedAgent);
    const orchestration = orchestrationOf(overviewAgent, snapshot.agents.map(toOverviewAgent));
    if (orchestration) {
      // Issue #2436: a role of an orchestration gets the dashboard's and the pane's choices and words, with this screen's notice.
      const requested = (action: DeckAction) => action.type === "stop_orchestration" ? `${orchestrationCloseOf(orchestration, snapshot.connection).title} close requested.` : `${selectedAgent.role} close requested.`;
      const announced: DeckRuntimeState["runAction"] = async (action) => {
        try {
          const result = await runtime.runAction(action);
          setNotice(requested(action));
          return result;
        } catch (cause) {
          setNotice(cause instanceof Error ? cause.message : String(cause));
          throw cause;
        }
      };
      setConfirm(stopAgentConfirmation(overviewAgent, snapshot.connection, announced, undefined, runtime.previewWorktreeClose, orchestration));
      return;
    }
    setConfirm({
      title: `Close ${selectedAgent.role}?`,
      body: `This sends a stop request to ${selectedAgent.displayName}. Unsaved terminal work may be interrupted.`,
      label: "Close agent",
      busyLabel: "Stopping…",
      worktreePreview: worktreePreview(runtime, deckId, [selectedAgent]),
      action: async ({ keepWorktree }) => { await perform({ type: "stop_agent", deckId, agentId: selectedAgent.id, incarnation: selectedAgent.incarnation, ...(keepWorktree ? { keepWorktree: true } : {}) }, `${selectedAgent.role} close requested.`); },
      // Issue #1958: the box is shown only when the preview names a worktree the deck can keep.
      keepWorktree: true,
    });
  };

  /**
   * PRD #1487 D10: Replace daemon is the shared upgrade procedure on the local
   * deck — the daemon decides what a restart would stop, and the dialog asks
   * before stopping any of it.
   */
  const requestRestartDaemon = () => {
    const deckId = snapshot.connection.deckId;
    if (!offersReplace || deckId === undefined) return;
    setUpgrade({ deckId, deckName: deckName(snapshot.connection), kind: "replace" });
  };

  /**
   * PRD #1487 D9: Upgrade on a deck whose daemon is older than this app — an
   * install on a remote deck, a restart onto this app's build on the local
   * one (issue #1636).
   */
  const requestUpgrade = () => {
    const deckId = snapshot.connection.deckId;
    if (!offersUpgrade || deckId === undefined) return;
    setUpgrade({ deckId, deckName: deckName(snapshot.connection), kind: upgradeKindOf(snapshot.connection), offer: snapshot.connection.upgradeOffer });
  };

  /**
   * Issue #801. Offered ONLY when the desktop crate says the mismatch is
   * stamp-only — the wire protocol agreed on both sides and the git-describe
   * stamps did not. A genuine protocol mismatch never sets that flag, so this
   * button never appears for one, and the crate would refuse it anyway: the
   * protocol check runs first and the allowance cannot reach it.
   *
   * Unlike Replace daemon this is offered whatever the live-agent count, which
   * is the entire point — replacement is correctly refused while agents are
   * live, and that left an upgraded app with nine running agents no way in at
   * all.
   */
  const requestConnectAnyway = () => {
    if (!snapshot.connection.buildStampMismatchOnly) return;
    setConfirm({
      title: "Connect to a daemon from a different version?",
      body: CONNECT_ANYWAY_BODY,
      label: "Connect anyway",
      busyLabel: "Connecting…",
      action: async () => {
        const deckId = snapshot.connection.deckId;
        try {
          // The crate handshakes this deck again, emits its snapshot and
          // rejects with the reason if it still did not connect (issue #1472),
          // so the notice below is only reached once it has.
          await runtime.runAction({ type: "allow_build_mismatch", ...(deckId === undefined ? {} : { deckId }) });
          setNotice("Connected anyway. The warning stays at the top of this screen until you quit the app.");
        } catch (cause) {
          setNotice(cause instanceof Error ? cause.message : String(cause));
        }
      },
    });
  };

  /** Issue #1490: the deck shown here, local or remote, on the host its reason names. */
  const requestStartDaemon = () => {
    const deckId = snapshot.connection.deckId;
    const host = snapshot.connection.disconnectedReason?.host ?? "this machine";
    setConfirm({
      ...startDaemonConfirmCopy(host),
      label: "Start daemon",
      busyLabel: "Starting…",
      action: async () => {
        try {
          await runtime.runAction({ type: "start_daemon", ...(deckId === undefined ? {} : { deckId }) });
          setNotice(remoteDeck ? `Daemon started on ${host} and connected.` : "Local daemon started and control channel reconnected.");
        } catch (cause) {
          // PR #1623 review: a failed start's technical detail — the spawn
          // error, what ssh printed — is said with its sentence, not dropped.
          // It travels as the notice's detail rather than appended to its
          // sentence, so the sentence still equals the one `runAction` recorded
          // and `dismissToast` takes both. `runtime.error` is shared, so nothing
          // here clears it: a newer failure recorded there before this catch
          // ran says something else and must survive (PR #1623 review).
          const message = cause instanceof Error ? cause.message : String(cause);
          setNotice(message, cause instanceof StartDaemonError ? cause.detail : undefined);
        }
      },
    });
  };

  /*
   * PRD #1885 review (auditor 4, reviewer 5) — a Runs review is bound to the
   * deck it was asked of. Its query, its approval and the activation all name
   * that deck (below), and when the selected deck changes while it is open
   * the review closes: the user is no longer looking at the deck they would be
   * approving on. Identical project paths and config text on two decks do not
   * carry consent from one deck's approvals to the other's.
   */
  const shownTrustReview = trustReview.shown;
  const cancelTrustReview = trustReview.cancel;
  useEffect(() => {
    if (shownTrustReview === undefined || shownTrustReview.target.deckId === orchestrationDeckId) return;
    cancelTrustReview();
    /* Pressed Approve and start already? Then the approval may be recorded on
       the deck it went to, and the notice says so and how to undo it. */
    const said = reviewDeckChangedNotice(shownTrustReview);
    setNotice(said.message, said.detail);
  }, [shownTrustReview, orchestrationDeckId, cancelTrustReview]);

  /*
   * Issue #824 — after the role-commands editor saved, the review of the new
   * text, through the same review the Runs launch uses. Approving records the
   * approval and starts nothing.
   */
  const reapproveRoleCommands = (target: RoleCommandsTarget) => {
    void trustReview.check(target, () => {
      setNotice(`The new commands of ${displayText(target.orchestration, DISPLAY_LIMITS.name)} are approved.`);
      refreshSavedProject(target);
    }, { deckName: deckName(snapshot.connection), approveOnly: true }).then((checked) => {
      if (checked.kind === "approved") setNotice("These commands are already approved.");
      else if (checked.kind === "refused") setNotice(checked.reason);
    });
  };

  /*
   * Issue #824 review — a save moved the project's config revision, so the
   * selected project is resolved again: the Runs launch sends the revision
   * the project was resolved at, and the one from before the save is refused
   * as stale. Only when the save was of the project still selected, on the
   * deck still selected.
   */
  const refreshSavedProject = (target: RoleCommandsTarget) => {
    if (activeProject?.path !== target.path || orchestrationDeckId !== target.deckId) return;
    void projectState.select(target.path);
  };

  const requestLaunch = (config: OrchestrationLaunchConfig) => {
    /* The deck this launch is for: the one selected when Activate is pressed. */
    const deckId = orchestrationDeckId;
    const launchDeckName = deckName(snapshot.connection);
    setConfirm({
      title: `Activate ${config.displayName}?`,
      // The orchestrator is briefed — the daemon's context names its role and
      // team — and then waits for the user to type the task into its pane.
      body: `This starts ${config.roleCount} live CLI agents in ${config.displayPath} and briefs the orchestrator, which then waits for you to type the task into its pane.${config.displayTitle ? ` The run is named ${displayText(config.displayTitle, DISPLAY_LIMITS.name)}.` : ""} Each role runs the command the project's .dot-agent-deck.toml gives it, once you have approved those commands.`,
      label: "Activate orchestration",
      busyLabel: "Activating…",
      action: async () => {
        /*
         * PRD #1885 — ask the deck first. An approved, unchanged orchestration
         * activates exactly as before; otherwise the review dialog shows what
         * it would run, and nothing starts until the user approves that text.
         * The review, its approval and the activation name the deck selected
         * when Activate was pressed, and the dialog says which deck that is.
         */
        const trustTarget = { ...(deckId === undefined ? {} : { deckId }), path: config.cwd, orchestration: config.name };
        const checked = await trustReview.check(trustTarget, (approved) => activateLaunch(approvedConfig(config, approved), true, deckId), { deckName: launchDeckName });
        /* Issue #824 re-review R1: the revision the deck found approved, not
           the one the project was resolved at, which a role-command save may
           have moved while its refresh is still on its way. */
        if (checked.kind === "approved") await activateLaunch(approvedConfig(config, checked.view), false, deckId);
        else if (checked.kind === "refused") setNotice(checked.reason);
      },
    });
  };

  /**
   * PRD #1885 review — after the user approved the text the review showed,
   * activate with the config revision of THAT text (the deck's read when it
   * answered the approval), not the one the project was resolved at: after a
   * `trust-text-changed` refresh the two differ and the old one is refused as
   * stale. Issue #824 re-review R1: an orchestration the deck answered
   * `approved` for activates with the revision of that answer too, so a save
   * from the role-commands editor whose project refresh has not landed yet
   * does not send the revision from before the save. A config that moves
   * again afterwards is still refused.
   */
  const approvedConfig = (config: OrchestrationLaunchConfig, approved: ProjectTrustView): OrchestrationLaunchConfig => (
    approved.configRevision === undefined ? config : { ...config, configRevision: approved.configRevision }
  );

  /**
   * The Runs screen's activation itself, once the deck has said the
   * orchestration is approved. `afterReview` is true when it runs from the
   * review dialog's Approve and start: a `not-approved` refusal then (the
   * config changed again in between) is said rather than reviewed a second
   * time, so the two can never loop.
   */
  const activateLaunch = async (config: OrchestrationLaunchConfig, afterReview: boolean, deckId: string | undefined) => {
    // `displayTitle` is NOT a display twin: it rides along as the run's
    // title (issue #1044), absent when the Name was left empty. The
    // sheet's collision check ran when Activate was pressed; it runs again
    // here, against the titles live now — after a review too, which can take
    // a while — with the same refusal.
    if (orchestrationLiveTitlesRef.current.includes(config.displayTitle ?? config.name)) {
      setNotice(`Nothing was started: ${ORCHESTRATION_TITLE_TAKEN}`);
      return;
    }
    try {
      // The display twins come off with the role count: they exist for the
      // dialog and the notice, and the daemon gets the identities alone
      // (PRD #819 audit fix).
      const { roleCount: _roleCount, displayName: _displayName, displayPath: _displayPath, ...launch } = config;
      await runtime.runAction({ type: "activate_orchestration", ...launch, ...(deckId === undefined ? {} : { deckId }) });
      setOverlay("orchestration", false);
      await runtime.reconnect();
      setNotice(`${config.displayName} activated with ${config.roleCount} configured roles.`);
    } catch (cause) {
      /*
       * PRD #1223 audit V2 — FIRST, ahead of every refusal-code translation
       * below. Each of those says "Nothing was started", and a launch whose
       * rollback could not confirm a role stopped can carry one of their
       * codes too: a `stale-preparation` refusal of a later role after an
       * earlier one had started is exactly that composite. The roles arrive
       * as data (`LaunchCleanupError`) and the runtime has already queued
       * them as a warning of their own (issue #1234), so this only has to
       * keep the untranslated sentence — the sentence itself stays the
       * runtime's error, which takes the toast's place once this is
       * dismissed.
       */
      if (cause instanceof LaunchCleanupError) {
        setNotice(cause.message);
        return;
      }
      const message = cause instanceof Error ? cause.message : String(cause);
      /*
       * PRD #819 M6, state 2. The daemon re-resolves on launch, and
       * enumeration is derived from live state — so a project can stop
       * being known between the moment it was drawn and the moment Launch
       * is pressed, when its last agent exits. That is an ORDINARY outcome,
       * so it is presented the way the empty state is: the picker reopens
       * saying the project is no longer known, rather than a red failure
       * naming a refusal code.
       */
      if (message.includes(PROJECT_UNRESOLVED_CODE)) {
        projectState.clearSelection();
        void projectState.refresh();
        setOverlay("orchestration", false);
        VOICE_ACTIONS.openProjects.run(voiceContext);
        setNotice("That project is no longer one this daemon knows — nothing is running there any more. Choose another, or paste its path again.");
        return;
      }
      /*
       * The other ordinary refusal: the project is fine and its config
       * changed under the picker. The remedy the daemon's own sentence
       * names is "resolve again", so do exactly that rather than leaving
       * the user a dead end, and say what happened.
       */
      if (message.includes(PROJECT_STALE_REVISION_CODE) && activeProject) {
        void projectState.select(activeProject.path);
        setNotice("This project's .dot-agent-deck.toml changed since the orchestrations were listed, so nothing was started. It has been re-read — check the orchestration and activate it again.");
        return;
      }
      /*
       * The two token-time refusals. Both mean the daemon started nothing,
       * and both have the same remedy — prepare again — so both re-resolve
       * the project to pick up its current revision and say what happened
       * in the words that are true of each. `stale-preparation` is the one
       * an ordinary second launch in the same project produces, because the
       * coordinator context lives at a path fixed per project and the later
       * preparation is the one that survives.
       */
      if ((message.includes(PROJECT_STALE_PREPARATION_CODE) || message.includes(PROJECT_STALE_TOKEN_CODE)) && activeProject) {
        void projectState.select(activeProject.path);
        setNotice(message.includes(PROJECT_STALE_PREPARATION_CODE)
          ? "This launch's prepared orchestrator context no longer matches what the daemon approved — another launch in this project replaced it, or the project moved. Nothing was started. The project has been re-read; activate again to prepare a fresh one."
          : "The daemon no longer holds this launch's preparation — it expired, or the daemon was replaced. Nothing was started. The project has been re-read; activate again to prepare a fresh one.");
        return;
      }
      /*
       * Not retryable, and the only one of these that is not: the daemon's
       * platform cannot give the published context an owner-only guarantee,
       * so it withholds the verb rather than publishing without one. Its own
       * sentence already names what to do instead, so pass it through.
       */
      if (message.includes(PROJECT_UNSUPPORTED_PLATFORM_CODE)) {
        setOverlay("orchestration", false);
        setNotice(message);
        return;
      }
      /*
       * PRD #1885 — the deck refused it as not approved: its config changed
       * after the check above. Review the text it now has; nothing started.
       */
      if (!afterReview && isNotApproved(message)) {
        const checked = await trustReview.check({ ...(deckId === undefined ? {} : { deckId }), path: config.cwd, orchestration: config.name }, (approved) => activateLaunch(approvedConfig(config, approved), true, deckId), { deckName: deckName(snapshot.connection) });
        if (checked.kind === "review") {
          runtime.clearError();
          return;
        }
        if (checked.kind === "refused") {
          setNotice(checked.reason);
          return;
        }
      }
      setNotice(message);
    }
  };

  /*
   * Issue #1046. The toast shows `notice ?? runtime.error`, so a click can only
   * honestly dismiss what is on screen — and until this issue it could not even
   * do that, since `runtime.error` had no clear and the X was inoperative for
   * every error-sourced message.
   *
   * The error goes with the notice when it IS the notice: a handler that reports
   * a failed action sets its notice from the same cause `runAction` recorded, so
   * clearing only one would leave an identical toast behind and the click would
   * look as dead as the bug this closes. An error saying something DIFFERENT is
   * not what the user just dismissed — it survives and takes the toast's place,
   * which is what happened before this change and is the half worth keeping.
   * It reaches that state when a handler translates the failure it caught into
   * friendlier words, and when an error arrives while an older notice is still
   * up — nothing expires a notice.
   */
  const dismissToast = () => {
    if (notice === undefined || notice === runtime.error) runtime.clearError();
    setNotice(undefined);
  };

  /**
   * PRD #802 M2: every entry dispatches through `VOICE_ACTIONS` rather than
   * calling a setter of its own. The two generated groups register the KIND and
   * not the instance — one `focusAgent` entry taking the agent as a parameter,
   * however many agents the snapshot holds — because a guard cannot enumerate a
   * registry key per live agent.
   */
  const commandItems = [
    ...(coordinator ? [{ label: "Message orchestrator…", hint: `Focus ${coordinator.displayName}'s terminal`, icon: Send, run: () => VOICE_ACTIONS.messageCoordinator.run(voiceContext, { agentId: coordinator.id }) }] : []),
    /* Issue #1198 — each experimental panel's entry follows its own field, as
       its rail entry does. The palette itself is the deck's (it is bound here,
       and the deck is unmounted while `showDeck` is off), so it needs no gate
       of its own. NOT gated, and named so the residual is known: the panels'
       in-deck doors — the run graph's Edit loop, the empty deck's Configure
       agents, and the Projects ↔ Orchestrations cross-links inside those panels.
       Each sits inside a surface that is itself hidden with the flag off, and
       all five fields follow the one flag today; if they ever diverge, those
       doors need gates of their own. */
    ...(features.showProjects ? [{ label: "Manage projects", hint: "Choose projects & orchestrations", icon: FolderGit2, run: () => VOICE_ACTIONS.openProjects.run(voiceContext) }] : []),
    ...(features.showAgentProfiles ? [{ label: "Open agent profiles", hint: "Edit the command each role runs", icon: Bot, run: () => VOICE_ACTIONS.openAgentProfiles.run(voiceContext) }] : []),
    ...(features.showOrchestrations ? [{ label: "Activate an orchestration", hint: "Start a project's orchestration with its configured roles", icon: Network, run: () => VOICE_ACTIONS.openOrchestrationOrder.run(voiceContext) }] : []),
    { label: "Open settings", hint: "Appearance and other app preferences", icon: Settings2, run: () => VOICE_ACTIONS.openSettings.run(voiceContext) },
    { label: "Open Substrate settings", hint: "Connect this deck to Agent Substrate", icon: Settings2, run: () => VOICE_ACTIONS.openSubstrateSettings.run(voiceContext) },
    { label: evidenceOpen ? "Hide events drawer" : "Show events drawer", hint: "Toggle transition events", icon: PanelRight, run: () => VOICE_ACTIONS.toggleEvidenceDrawer.run(voiceContext) },
    ...snapshot.agents.map((agent, index) => ({ label: `Focus ${tileVoiceName(agent)}`, hint: `Shortcut ${index + 1}`, icon: SquareTerminal, run: () => VOICE_ACTIONS.focusAgent.run(voiceContext, { agentId: agent.id }) })),
    ...(mode === "fixture" ? [{ label: "Advance fixture", hint: "Move the deterministic loop one node", icon: Zap, run: () => VOICE_ACTIONS.advanceFixture.run(voiceContext) }] : []),
  ];

  return (
    <>
    <div className={`control-deck ${evidenceOpen && !allDecks ? "with-evidence" : ""}`}>
      <main className="deck-main">
        <header className="topbar">
          <div className="repo-context">
            <div className="repo-line"><FolderGit2 size={15} /><strong>{activeProject?.displayName || snapshot.repo}</strong><ChevronRight size={13} /><span>{snapshot.runId}</span></div>
            {/*
              PRD #745 M8: the branch chip appears only when there IS a branch.
              Nothing daemon-side tracks one, so live mode reports none and the
              line carries the working directory alone rather than printing the
              literal "Unavailable" where a branch name belongs.
            */}
            {/*
              `activeProject.displayPath` is the escaped twin of the DAEMON's
              canonical spelling of the project chosen for the next launch;
              `snapshot.worktree` is the daemon-reported cwd of a running agent.
              Both come from the daemon — the third tier this line used to fall
              back to was the desktop's own guess, and it is gone (PRD #819 M6).

              The DISPLAY half, not `path`. This line is a text node and a
              `title` attribute, so it gets the escaped copy; `path` is reserved
              for what goes back to the daemon (PRD #819 audit fix).
            */}
            <div className="branch-line">{snapshot.branch && <><GitBranch size={12} /><span>{snapshot.branch}</span><i /> </>}<span title={activeProject?.displayPath || snapshot.worktree}>{activeProject?.displayPath || snapshot.worktree}</span></div>
            {/*
              PRD #741 M9: the Deck selector, here rather than in a corner
              because this block is what the instruments beside it are about —
              and in the same place on the overview, so it reads as one control
              across both screens.
            */}
            <DeckSelector settings={settings} connection={snapshot.connection} />
          </div>
          {!allDecks && <div className="run-instruments deck-instruments">
            <Instrument label="HEALTH" testId="run-health"><span className={`health-value health-${snapshot.health}`}><i />{snapshot.health}</span></Instrument>
            <Instrument label="NODE"><strong>{String(snapshot.currentNode).padStart(2, "0")}<em>/{String(snapshot.totalNodes).padStart(2, "0")}</em></strong></Instrument>
            <Instrument label="ELAPSED"><strong>{snapshot.elapsed}</strong></Instrument>
            <Instrument label="SPEND"><strong>{mode === "fixture" ? `$${snapshot.spend.toFixed(2)}` : "—"}</strong></Instrument>
          </div>}
          <div className="top-actions">
            {/* Issue #2387: who the deck holds the doorbell for, inline. */}
            {/* A daemon that is not answering has no current hold to report, as on the overview. */}
            <DeckAttention agents={snapshot.connection.status === "connected" ? snapshot.agents : []} from="deck" context={onNavigate ? voiceContext : undefined} />
            <button className="command-trigger" onClick={() => setPaletteOpen(true)}><Search size={14} /><span>Command</span><kbd>⌘ K</kbd></button>
            <button
              className="button secondary compact"
              data-testid="pause-run"
              disabled={mode === "live" || snapshot.connection.status !== "connected"}
              title={mode === "live" ? "Whole-run pause is not yet exposed by the daemon" : snapshot.paused ? "Resume fixture run" : "Pause fixture run"}
              onClick={() => void perform({ type: snapshot.paused ? "resume_run" : "pause_run" }, snapshot.paused ? "Fixture resumed." : "Fixture paused.")}
            >{snapshot.paused ? <Play size={14} /> : <Pause size={14} />}<span>{snapshot.paused ? "Resume" : "Pause"}</span></button>
            {offersUpgrade && !upgradeInBanner && <button className="button primary compact" data-testid="upgrade-daemon" title={`Upgrade the daemon on ${remoteDeck ? deckName(snapshot.connection) : "this machine"} to this app's version`} onClick={requestUpgrade}><ArrowUpCircleIcon size={14} /><span>Upgrade</span></button>}
            <button
              className="button danger compact"
              data-testid="stop-run"
              aria-label={selectedAgent ? `Close ${selectedAgent.role}` : "Stop daemon"}
              title={selectedAgent ? `Close ${selectedAgent.role}` : canControlDaemon ? (remoteDeck ? `Stop the daemon on ${deckName(snapshot.connection)}` : "Stop the daemon on this machine") : stopOffer.offered ? stopOffer.reason : "Daemon is not connected"}
              disabled={!selectedAgent && !canControlDaemon}
              onClick={requestStop}
            ><CircleStop size={14} /><span>{selectedAgent ? "Close" : "Stop"}</span></button>
          </div>
        </header>

        {mode === "fixture" && (
          <div className="fixture-bar">
            <span><Sparkles size={13} /> DEMO DATA</span>
            <p>Deterministic run fixture · no external agents or files are being changed.</p>
            <button data-testid="fixture-advance" onClick={() => void perform({ type: "advance_fixture" })}>Advance fixture <ArrowRight size={13} /></button>
          </div>
        )}

        {/*
          The banner also stays up while CONNECTED with a build-stamp caveat
          (issue #801). Accepting the mismatch is not the same as it going away:
          the desktop crate deliberately keeps it in the connection message on
          the bypass path, and a banner keyed on `status` alone threw that away
          at the exact moment it started to matter — the session where the two
          builds actually differ.
        */}
        {(snapshot.connection.status !== "connected" || snapshot.connection.buildStampMismatchOnly || snapshot.connection.selectionFallback) && (
          <div className={`connection-banner connection-${snapshot.connection.status}`} role="alert">
            {snapshot.connection.status === "loading" ? <RefreshCw className="spin" size={16} /> : <ShieldAlert size={16} />}
            <div><strong>{snapshot.connection.status === "loading" ? "Establishing control channel" : snapshot.connection.status === "connected" ? (snapshot.connection.selectionFallback ? "Using the daemon on this machine" : "Connected to a daemon from a different version") : incompatibleDaemon ? "Incompatible daemon" : snapshot.connection.status === "error" ? "Desktop bridge error" : "Daemon disconnected"}</strong><span data-testid="connection-banner-message">{disconnectedReason ? displayText(disconnectedReason.message, DISPLAY_LIMITS.message) : snapshot.connection.message && displayText(snapshot.connection.message, DISPLAY_LIMITS.message)}</span>{bannerRemedy && <span data-testid="connection-banner-remedy">{bannerRemedy}</span>}<ConnectionDetail detail={disconnectedReason ? disconnectedDetails(snapshot.connection, { message: true }) : snapshot.connection.detail} />{/*
              PRD #741 M7. The stored selection could not be honoured, so the
              app is on the local deck — and it says which of the two reasons it
              was. This is why the banner's condition now includes it: a
              `NoRemoteSocket` fallback leaves the app CONNECTED, so without this
              the substitution would be silent, and acting on the wrong machine's
              agents is the outcome that makes it worth a row.
            */}{snapshot.connection.selectionFallback && <span data-testid="selection-fallback">{displayText(snapshot.connection.selectionFallback, DISPLAY_LIMITS.message)}</span>}{/* PRD #741 M7: why Replace is absent on a remote deck, said once. */}{remoteDeck && snapshot.connection.localOnlyReason && <span data-testid="remote-deck-notice">{displayText(snapshot.connection.localOnlyReason, DISPLAY_LIMITS.message)}</span>}</div>
            {snapshot.connection.status !== "loading" && <div className="connection-actions">{offersStart && <button className="button primary compact" data-testid="start-daemon" onClick={requestStartDaemon}><Play size={13} /> Start daemon</button>}{upgradeInBanner && <button className="button primary compact" data-testid="upgrade-daemon-banner" onClick={requestUpgrade}><ArrowUpCircleIcon size={13} /> Upgrade</button>}{offersReplace && <button className="button primary compact" data-testid="replace-daemon" onClick={requestRestartDaemon}><RefreshCw size={13} /> Replace daemon</button>}{offersConnectAnyway && <button className="button primary compact" data-testid="connect-anyway" onClick={requestConnectAnyway}><ShieldAlert size={13} /> Connect anyway</button>}{offersReconnect && <button className="button secondary compact" onClick={() => void runtime.reconnect(snapshot.connection.deckId)}><RefreshCw size={13} /> Reconnect</button>}</div>}
          </div>
        )}

        {/* Issue #1637: this deck's agents' hooks run an older dot-agent-deck. Not the banner above — the connection is fine. */}
        {!allDecks && <HookBinaryNotices notices={snapshot.connection.hookBinaryNotices} />}

        {allDecks && (
          <section className="workspace-section" aria-label="Select a daemon">
            <SelectDeckNote testId="deck-select-deck" title="Select a daemon to see its runs">
              <p>All daemons is every daemon at once, and this screen works on one: each tile here is a live terminal into that daemon&apos;s agents.</p>
              <p className="overview-note-hint">Choose a daemon in the Daemon selector above. The dashboard shows every daemon together.</p>
              <div><button className="button secondary" data-testid="deck-select-deck-overview" onClick={() => VOICE_ACTIONS.openOverview.run(voiceContext)}><LayoutList size={14} /> Open dashboard</button></div>
            </SelectDeckNote>
          </section>
        )}

        {!allDecks && <section className="workflow-strip" aria-labelledby="workflow-title">
          <header><div><span className="section-kicker">RUN GRAPH</span><h1 id="workflow-title">Visible deterministic loop</h1></div><button onClick={() => VOICE_ACTIONS.openOrchestrationOrder.run(voiceContext)}><SlidersHorizontal size={13} /> Edit loop</button></header>
          <div className="workflow-track">
            {orderedStages.length ? orderedStages.map((stage, index) => (
              <div className={`workflow-node node-${stage.status} ${stage.enabled ? "" : "is-disabled"}`} key={stage.id} data-testid={`workflow-node-${stage.id}`}>
                <div className="node-glyph">{stage.status === "passed" ? <Check size={14} /> : stage.status === "failed" ? <X size={14} /> : <span>{String(index + 1).padStart(2, "0")}</span>}</div>
                <div><strong>{stage.label}</strong><small>{stage.enabled ? (stage.attempt === undefined ? stage.status : `${stage.status} · att ${stage.attempt}`) : "skipped"}</small></div>
                {index < orderedStages.length - 1 && <i className="workflow-link" aria-hidden="true" />}
              </div>
            )) : <div className="workflow-empty">No workflow nodes reported. Open <button onClick={() => VOICE_ACTIONS.openOrchestrationOrder.run(voiceContext)}>Edit loop</button> to inspect configuration.</div>}
          </div>
        </section>}

        {!allDecks && <HandoffRail handoffs={snapshot.handoffs} />}

        {!allDecks && <section className="workspace-section" aria-label="Agent terminals">
          <header className="workspace-header">
            <div><span className="section-kicker">DOT DECK</span><h2>Live work surfaces</h2></div>
            <div className="workspace-tools">{tilesPaged && <span className="workspace-page" data-testid="deck-tiles-page">{pageMarker(tileSlice)}</span>}<span>{snapshot.agents.length} agents</span><span>{snapshot.agents.filter((agent) => isWorkUnderWay(agent.status)).length} active</span><button className={evidenceOpen ? "is-active" : ""} onClick={() => VOICE_ACTIONS.toggleEvidenceDrawer.run(voiceContext)}><PanelRight size={14} /> Events</button></div>
          </header>
          {snapshot.connection.status === "loading" && !snapshot.agents.length ? <LoadingDeck /> : snapshot.agents.length ? (
            <div className="agent-grid">
              {/*
                PRD #1105 M3. Every tile goes through {@link AgentPaneFrame},
                including every one that is NOT open, so opening a pane is a
                change of attributes on an element that is already there rather
                than a different element in its place. That is what keeps the
                xterm instance — and with it the one-viewport-per-agent rule,
                which the module-level `terminalRegistry` needs rather than
                merely prefers: it is keyed by bare agent id, so a second live
                viewport would overwrite the first's registration and the
                first's unmount would then clean up nothing.
              */}
              {snapshot.agents.map((agent, index) => (
                <AgentPaneFrame
                  /* With the daemon process (PRD #1666 part 2, G-fix7): a
                     restarted deck's agent under the same id is a different
                     agent, so it gets a fresh frame and terminal rather than
                     inheriting the previous process's. */
                  key={tileKey(agent)}
                  open={agent.id === paneAgentId}
                  panePresent={paneAgentId !== undefined}
                  agent={agent}
                  showDetails={features.showAgentDetails}
                  mode={mode}
                  selected={agent.id === selectedAgentId}
                  tab={tabOf(agent)}
                  terminalFeed={runtime.terminalFeed}
                  evidence={snapshot.evidence}
                  terminalFocusToken={terminalFocus?.agentId === agent.id ? terminalFocus.token : 0}
                  voiceNumber={tileNumbers && index >= (tilesPaged ? tileSlice.start : 0) && index < (tilesPaged ? tileSlice.end : snapshot.agents.length) ? index - (tilesPaged ? tileSlice.start : 0) + 1 : undefined}
                  offPage={tilesPaged && (index < tileSlice.start || index >= tileSlice.end)}
                  onSelect={() => VOICE_ACTIONS.focusAgent.run(voiceContext, { agentId: agent.id })}
                  // voice-registry-exempt: a tile's own tab strip, a control inside one tile; `focusTerminal` writes the same map only to show the terminal it focuses
                  onTabChange={(tab) => setTabs((current) => ({ ...current, [tileKey(agent)]: tab }))}
                  onTerminalInput={keyboardInput}
                  onTerminalResize={runtime.resizeTerminal}
                  appliedGeometry={runtime.appliedGeometry?.[boundAgentKey({ deckId: agent.daemonId, agentId: agent.id, incarnation: agent.incarnation })]}
                  onEvidenceSelect={(id) => { setSelectedEvidenceId(id); VOICE_ACTIONS.toggleEvidenceDrawer.run(voiceContext, { open: true }); }}
                  onRename={mode === "live" ? renameAgent : undefined}
                  onInboxAction={runtime.inboxAction}
                  /*
                    Opening SELECTS as well, which is the difference between the
                    overlay's `selected` being harmlessly degenerate and being
                    true: one pane is on screen, so it is the selected one. It
                    also settles `@media (max-width: 680px)`'s
                    `.agent-tile:not(.is-selected) { display: none }` for the
                    promoted tile without relying on a specificity race.
                  */
                  onOpen={onNavigate && (() => VOICE_ACTIONS.openAgent.run(voiceContext, { deckId: agent.daemonId, agentId: agent.id, from: "deck", incarnation: agent.incarnation }))}
                  onClose={onCloseAgent && (() => VOICE_ACTIONS.closeAgentView.run(voiceContext))}
                  stopContext={stopContext}
                  generateConfig={generateConfig}
                />
              ))}
            </div>
          ) : <EmptyDeck onReconnect={() => void runtime.reconnect(snapshot.connection.deckId)} onProfiles={() => VOICE_ACTIONS.openAgentProfiles.run(voiceContext)} />}
        </section>}
      </main>

      {evidenceOpen && !allDecks && <EvidenceDrawer evidence={snapshot.evidence} selected={selectedEvidence} onSelect={setSelectedEvidenceId} onClose={() => setEvidenceOpen(false)} />}

      <ProjectsPanel
        open={projectsOpen}
        state={projectState}
        onClose={() => setOverlay("projects", false)}
        onConfigureOrchestration={() => { setOverlay("projects", false); VOICE_ACTIONS.openOrchestrationOrder.run(voiceContext); }}
        allDecks={allDecks}
      />
      <RoleCommandsPanel open={profilesOpen} onClose={() => setOverlay("profiles", false)} runtime={runtime} deckId={orchestrationDeckId} allDecks={allDecks} project={activeProject} onChooseProject={() => { setOverlay("profiles", false); VOICE_ACTIONS.openProjects.run(voiceContext); }} liveDirectories={orchestrationLiveDirectories} onReapprove={reapproveRoleCommands} onSaved={refreshSavedProject} />
      <OrchestrationPanel key={activeProject?.path ?? "runtime-orchestration"} open={orchestrationOpen} mode={mode} project={activeProject} onChooseProject={() => { setOverlay("orchestration", false); VOICE_ACTIONS.openProjects.run(voiceContext); }} onClose={() => setOverlay("orchestration", false)} onLaunch={requestLaunch} capabilityIssue={snapshot.connection.projectActionsReason} allDecks={allDecks} liveTitles={orchestrationLiveTitles} liveDirectories={orchestrationLiveDirectories} deckId={orchestrationDeckId} />
      {paletteOpen && <CommandPalette commands={commandItems} onClose={() => setPaletteOpen(false)} />}
      {helpOpen && <ShortcutHelp onClose={() => setHelpOpen(false)} />}
      {confirm && <ConfirmDialog state={confirm} onClose={() => setConfirm(undefined)} />}
      {trustReview.shown && <ProjectTrustDialog review={trustReview.shown} onApprove={approveReviewed} onCancel={trustReview.cancel} />}
      {upgrade && <UpgradeDialog target={upgrade} runtime={runtime} onClose={() => setUpgrade(undefined)} />}
    </div>
      {/* PRD #1223 audit V7: the roles a rollback could not confirm are shown
          above the sentence — since issue #1234 from the runtime's own queue,
          whether the sentence is a notice or the runtime's error. The overview
          mounts its own copy of this over `runtime.error` alone (audit W2) —
          it has no notice of its own, and it is not mounted at the same time
          as this one. */}
      {/* Issue #2555: a sibling of the deck rather than inside it, as the
          overview's is, so the notices are a modal peer of every overlay: one
          mounted by the shell (the pull request browser, Settings) inerts the
          whole deck, which would take the notices with it if they were in it. */}
      <Toast message={notice || runtime.error} detail={notice ? noticeState?.detail : undefined} onDismiss={dismissToast} warnings={runtime.cleanupWarnings} onDismissWarning={runtime.dismissCleanupWarning} restart={restartNotice} restartInterrupted={restartInterrupted} worktrees={runtime.worktreeKept} onDismissWorktree={runtime.dismissWorktreeKept} star={starNotice} onDismissStar={onDismissStarNotice} antigravity={antigravityNotice} onDismissAntigravity={onDismissAntigravityNotice} trust={trustNotice} onDismissTrust={onDismissTrustNotice} />
    </>
  );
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

function Instrument({ label, children, testId }: { label: string; children: ReactNode; testId?: string }) {
  return <div className="instrument" data-testid={testId}><span>{label}</span>{children}</div>;
}

function EvidenceDrawer({ evidence, selected, onSelect, onClose }: { evidence: EvidenceItem[]; selected?: EvidenceItem; onSelect: (id: string) => void; onClose: () => void }) {
  return (
    <aside className="evidence-drawer" data-testid="evidence-drawer" aria-label="Transition events">
      <header><div><span className="section-kicker">EVENTS</span><h2>Transition events</h2></div><button aria-label="Close events drawer" onClick={onClose}><X size={16} /></button></header>
      <div className="evidence-filter"><button className="is-active">All <span>{evidence.length}</span></button><button>Failures <span>{evidence.filter((item) => item.verdict === "FIX" || item.verdict === "ERROR").length}</span></button></div>
      <div className="evidence-list" role="listbox" aria-label="Events">
        {evidence.length ? evidence.map((item) => (
          <button key={item.id} role="option" aria-selected={item.id === selected?.id} className={item.id === selected?.id ? "is-active" : ""} onClick={() => onSelect(item.id)}>
            <span className={`verdict verdict-${item.verdict.toLowerCase()}`}>{item.verdict}</span>
            <div><strong>{item.title}</strong><small>{item.to ? <>{item.from} <ArrowRight size={10} /> {item.to}</> : item.from}</small></div>
            <time>{item.at}</time>
          </button>
        )) : <div className="evidence-empty"><History size={20} /><strong>No events yet</strong><span>Live hook and delegation events appear here as agents work — delegations, deliveries, failures, and work-done reports included.</span></div>}
      </div>
      {selected && (
        <div className="evidence-detail">
          <div className="evidence-detail-head"><span className={`verdict verdict-${selected.verdict.toLowerCase()}`}>{selected.verdict}</span><span>{selected.acknowledged ? <><CheckCircle2 size={13} /> acknowledged</> : "unread"}</span></div>
          <h3>{selected.title}</h3>
          <p>{selected.summary}</p>
          <dl><div><dt>SENDER</dt><dd>{selected.from}</dd></div><div><dt>RECEIVER</dt><dd>{selected.to || "—"}</dd></div>{selected.command && <div className="wide"><dt>COMMAND</dt><dd><code>{selected.command}</code></dd></div>}{selected.exitCode !== undefined && <div><dt>EXIT</dt><dd>{selected.exitCode}</dd></div>}</dl>
          <div className="why-edge"><Gauge size={14} /><div><strong>{selected.to ? "Why this edge opened" : "Where this came from"}</strong><p>{selected.reason}</p></div></div>
        </div>
      )}
      <footer><span><i className="status-running" /> append-only run ledger</span><kbd>J</kbd><kbd>K</kbd></footer>
    </aside>
  );
}

function LoadingDeck() {
  return <div className="loading-grid" aria-label="Loading agents">{[0, 1, 2, 3].map((item) => <div key={item}><span /><i /><i /><b /></div>)}</div>;
}

function EmptyDeck({ onReconnect, onProfiles }: { onReconnect: () => void; onProfiles: () => void }) {
  return <div className="empty-deck"><Blocks size={28} /><h3>No active agent surfaces</h3><p>Connect to a running daemon, or check the commands your orchestration's roles run, before activating it.</p><div><button className="button secondary" onClick={onProfiles}><Bot size={14} /> Configure agents</button><button className="button primary" onClick={onReconnect}><RefreshCw size={14} /> Reconnect</button></div></div>;
}

function CommandPalette({ commands, onClose }: { commands: { label: string; hint: string; icon: typeof Bot; run: () => void }[]; onClose: () => void }) {
  const [query, setQuery] = useState(""); // voice-registry-exempt: the palette's search text
  const filtered = commands.filter((item) => `${item.label} ${item.hint}`.toLowerCase().includes(query.toLowerCase()));
  /* It can open over the pull request browser, which fences the deck it is
     mounted in, so it fences too: the topmost fence is the one that holds. */
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, onClose);
  return <div className="dialog-backdrop" role="presentation" onMouseDown={onClose}><section ref={ref} tabIndex={-1} className="command-palette" role="dialog" aria-modal="true" aria-label="Command menu" onMouseDown={(event) => event.stopPropagation()}><label><Search size={17} /><input autoFocus placeholder="Search controls, agents, and views…" value={query} onChange={(event) => setQuery(event.target.value)} /><kbd>ESC</kbd></label><div>{filtered.map(({ label, hint, icon: Icon, run }) => <button key={label} onClick={() => { run(); onClose(); }}><Icon size={16} /><span><strong>{label}</strong><small>{hint}</small></span><ChevronRight size={14} /></button>)}{!filtered.length && <p>No matching controls.</p>}</div><footer><span><Command size={12} /> local control surface</span><span><kbd>↵</kbd> select</span></footer></section></div>;
}

function ShortcutHelp({ onClose }: { onClose: () => void }) {
  const shortcuts = [["⌘ K", "Command menu"], ["⌘/Ctrl + / − / 0", "Zoom in, out, reset"], ["1 — 4", "Focus agent"], ["J / K", "Move through events"], ["?", "Shortcut guide"], ["Ctrl D", "Leave or return to the agent's terminal"], ["ESC", "Close overlay"]];
  /* Fenced for the command palette's reason (above). */
  const ref = useInertBackground<HTMLElement>(true, OVERLAY_LAYER.dialog, onClose);
  return <div className="dialog-backdrop" role="presentation" onMouseDown={onClose}><section ref={ref} tabIndex={-1} className="shortcut-dialog" role="dialog" aria-modal="true" aria-labelledby="shortcut-title" onMouseDown={(event) => event.stopPropagation()}><header><div><HelpCircle size={18} /><h2 id="shortcut-title">Control keys</h2></div><button aria-label="Close shortcut guide" onClick={onClose}><X size={16} /></button></header>{shortcuts.map(([keys, label]) => <div key={keys}><span>{label}</span><kbd>{keys}</kbd></div>)}</section></div>;
}

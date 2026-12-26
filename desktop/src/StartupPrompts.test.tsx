import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { announceNewAgentStart, type NoticeStart } from "./lib/antigravityNotice";
import { type ProjectTrust } from "./lib/projectTrust";
import type { WhatsNewLaunch } from "./lib/whatsNew";
import type { StartupNoticeLaunch } from "./lib/startupNotice";
import { clickArmed } from "./test/clickArmed";
import type { DeckDirectoryListing, DeckRuntimeState } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

/**
 * PRD #2905 — the prompts that open by themselves over the app: the startup
 * notice (PRD #2974, `StartupNotice.test.tsx`), What's new,
 * the star reminder, the Antigravity notice and the trust review a deck asks
 * for. At most one is up at a time, whichever of them become due in the same
 * instant (`hooks/useStartupTurn.ts`), and one that waits comes up once the
 * one on screen is answered.
 */

/** A runtime call that answers only when the test says so. */
function heldCall<T>(): { call: ReturnType<typeof vi.fn<() => Promise<T>>>; answer: (value: T) => void } {
  let answer!: (value: T) => void;
  const call = vi.fn(() => new Promise<T>((resolve) => { answer = resolve; }));
  return { call, answer: (value: T) => answer(value) };
}

type PromptName = "antigravity" | "whatsNew" | "trust" | "star";

/** One prompt whose "you are due" answer the test holds. */
type HeldPrompt = {
  /** What the runtime needs for it. */
  runtime: Partial<DeckRuntimeState> & Record<string, unknown>;
  /** Wait until the app has asked about it. */
  asked: () => Promise<void>;
  /** The answer that makes it due. */
  due: () => void;
};

const TEST_IDS: Record<PromptName, string> = {
  antigravity: "antigravity-notice-dialog",
  whatsNew: "whats-new-dialog",
  trust: "project-trust-dialog",
  star: "star-prompt-dialog",
};

const PROMPTS: Record<PromptName, () => HeldPrompt> = {
  antigravity: () => {
    const start = heldCall<NoticeStart>();
    return {
      runtime: { antigravityNoticeStart: start.call, antigravityNoticeChoose: vi.fn(async () => undefined) },
      asked: async () => { act(() => announceNewAgentStart("agy")); await waitFor(() => expect(start.call).toHaveBeenCalledOnce()); },
      due: () => start.answer({ show: true }),
    };
  },
  whatsNew: () => {
    const launch = heldCall<WhatsNewLaunch>();
    return {
      runtime: { whatsNewLaunch: launch.call, whatsNewDismiss: vi.fn(async () => undefined) },
      asked: async () => { await waitFor(() => expect(launch.call).toHaveBeenCalledOnce()); },
      due: () => launch.answer({ due: { running: "0.53.0", since: "0.52.0", releases: [{ version: "0.53.0", entries: [{ kind: "new", text: "Schedules run on any deck.", page: "scheduling", instead: null }] }] }, problem: null }),
    };
  },
  trust: () => {
    const review = heldCall<ProjectTrust>();
    const deck = createFixtureSnapshot("connected");
    const asking = { ...deck, connection: { ...deck.connection, incarnation: "process-a", trustRequests: [{ id: 3, project: "/srv/demo", configDir: "/srv/demo", orchestration: "team", digest: "ab12", askedBy: "dispatch" }] } };
    return {
      runtime: { snapshot: asking, fleet: [asking], projectTrustState: review.call, approveProjectTrust: vi.fn(async () => { throw new Error("nothing is approved here"); }), denyTrustRequest: vi.fn(async () => undefined) },
      asked: async () => { await waitFor(() => expect(review.call).toHaveBeenCalledOnce()); },
      due: () => review.answer({ kind: "review", project: "/srv/demo", orchestration: "team", state: "never_approved", roles: [{ name: "coder", command: "claude", start: true, clear: false }], removedRoles: [], digest: "ab12" }),
    };
  },
  star: () => {
    const launch = heldCall<boolean>();
    return {
      runtime: { starPromptLaunch: launch.call, starPromptChoose: vi.fn(async () => undefined) },
      asked: async () => { await waitFor(() => expect(launch.call).toHaveBeenCalledOnce()); },
      due: () => launch.answer(true),
    };
  },
};

function runtimeOf(...extra: HeldPrompt["runtime"][]): DeckRuntimeState {
  const deck = createFixtureSnapshot("connected");
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return Object.assign({
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    getSettings: vi.fn(async () => ({ settings: structuredClone(settings), path: "/tmp/desktop.toml" })),
    saveSettings: vi.fn(async (next: DesktopSettingsDto) => structuredClone(next)),
    snapshot: deck,
    fleet: [deck],
  }, ...extra) as unknown as DeckRuntimeState;
}

/** The prompts on screen now. */
const onScreen = (): PromptName[] => (Object.keys(TEST_IDS) as PromptName[]).filter((name) => screen.queryByTestId(TEST_IDS[name]) !== null);

/** Answer `name`, once it takes one, by the button that makes nothing happen but its closing. */
async function answer(name: PromptName): Promise<void> {
  const label = { antigravity: "Later", whatsNew: "Dismiss", trust: "Deny", star: "Later" }[name];
  await clickArmed(within(screen.getByTestId(TEST_IDS[name])).getByRole("button", { name: new RegExp(`(^|\\s)${label}$`) }));
}

/** Every pair, the one that is to open first named first. */
const PAIRS: [PromptName, PromptName][] = [
  ["antigravity", "whatsNew"],
  ["antigravity", "trust"],
  ["antigravity", "star"],
  ["whatsNew", "trust"],
  ["whatsNew", "star"],
  ["trust", "star"],
];

describe("the prompts that open by themselves", () => {
  beforeEach(() => window.localStorage.clear());

  /** Scenario: the app starts with What's new due, and the answer about the startup notice comes late. Nothing opens until it does; then the notice opens alone, and What's new follows once it is dismissed. */
  it("waits for the startup notice and opens it first", async () => {
    const list = PROMPTS.whatsNew();
    const notice = heldCall<StartupNoticeLaunch>();
    const runtime = { startupNoticeLaunch: notice.call, startupNoticeClose: vi.fn(async () => undefined) };
    render(<DeckShell runtime={runtimeOf(list.runtime, runtime)} initialView={{ kind: "overview" }} />);
    await list.asked();
    await act(async () => { list.due(); });
    expect(onScreen()).toEqual([]);
    await act(async () => { notice.answer({ blocks: [{ type: "paragraph", content: [{ type: "text", text: "Hello.", strong: false, emphasis: false, strike: false, code: false }] }], problem: null }); });
    const dialog = screen.getByTestId("startup-notice-dialog");
    expect(onScreen()).toEqual([]);
    await clickArmed(within(dialog).getByRole("button", { name: /Dismiss$/ }));
    await waitFor(() => expect(onScreen()).toEqual(["whatsNew"]));
    expect(screen.queryByTestId("startup-notice-dialog")).toBeNull();
  });

  /** Scenario: the app starts with two of its prompts pending, and both become due in the same instant. Only the first of the two opens; a trust review that waits says so in its marker. Once the user answers the one on screen, the other opens, alone. Every pair that can arrive that way is tried, with their answers arriving in either order. */
  it.each(PAIRS.filter(([first, second]) => first !== "whatsNew" || second !== "star").flatMap(([first, second]) => [[first, second, first], [first, second, second]] as const))("opens %s alone when %s is due in the same instant (%s's answer first)", async (first, second, earlier) => {
    const held = { [first]: PROMPTS[first](), [second]: PROMPTS[second]() } as Record<PromptName, HeldPrompt>;
    render(<DeckShell runtime={runtimeOf(held[first].runtime, held[second].runtime)} initialView={{ kind: "overview" }} />);
    await held[first].asked();
    await held[second].asked();
    await act(async () => { for (const name of earlier === first ? [first, second] : [second, first]) held[name].due(); });
    expect(onScreen()).toEqual([first]);
    if (second === "trust") expect(screen.getByTestId("trust-waiting-marker")).toBeVisible();
    await answer(first);
    await waitFor(() => expect(onScreen()).toEqual([second]));
  });

  /** Scenario: What's new and the star reminder both become due while the New agent dialog is open (the app asks about the star reminder only after What's new has answered, so this is how the two are ready in the same instant). The user closes the dialog: What's new opens alone, and the star reminder follows once it is dismissed. */
  it("opens whatsNew alone when star waited behind the same dialog", async () => {
    const list = PROMPTS.whatsNew();
    const star = PROMPTS.star();
    const listing: DeckDirectoryListing = { kind: "listing", path: "/home/dev", displayPath: "/home/dev", parent: "/home", entries: [], truncated: false };
    render(<DeckShell runtime={runtimeOf(list.runtime, star.runtime, { listDirectories: vi.fn(async () => listing), newAgentOptions: vi.fn(async () => ({ kind: "deck" as const, agents: [], authoringKinds: [] })) })} initialView={{ kind: "overview" }} />);
    fireEvent.click(await screen.findByTestId("overview-new-agent"));
    const dialog = await screen.findByTestId("new-agent-dialog");
    await list.asked();
    await act(async () => { list.due(); });
    await star.asked();
    await act(async () => { star.due(); });
    expect(onScreen()).toEqual([]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close new agent" }));
    await waitFor(() => expect(onScreen()).toEqual(["whatsNew"]));
    await answer("whatsNew");
    await waitFor(() => expect(onScreen()).toEqual(["star"]));
  });

  /** Scenario: all four prompts are pending and become due in the same instant. They open one at a time, in order: the Antigravity notice, What's new, the trust review and the star reminder. */
  it("opens all four one after another", async () => {
    const order: PromptName[] = ["antigravity", "whatsNew", "trust", "star"];
    const held = Object.fromEntries(order.map((name) => [name, PROMPTS[name]()])) as Record<PromptName, HeldPrompt>;
    (held.star.runtime.starPromptLaunch as ReturnType<typeof vi.fn>).mockImplementation(async () => true);
    render(<DeckShell runtime={runtimeOf(...order.map((name) => held[name].runtime))} initialView={{ kind: "overview" }} />);
    for (const name of order.slice(0, 3)) await held[name].asked();
    await act(async () => { for (const name of order.slice(0, 3)) held[name].due(); });
    for (const name of order) {
      await waitFor(() => expect(onScreen()).toEqual([name]));
      await answer(name);
    }
    await waitFor(() => expect(onScreen()).toEqual([]));
  });

  /** Scenario: What's new is on screen while a trust review waits behind it. The user clicks the marker that says so, and the review opens over the list; once it is denied, the list is still there. */
  it("opens a waiting trust review from its marker", async () => {
    const list = PROMPTS.whatsNew();
    const review = PROMPTS.trust();
    render(<DeckShell runtime={runtimeOf(list.runtime, review.runtime)} initialView={{ kind: "overview" }} />);
    await list.asked();
    await review.asked();
    await act(async () => { list.due(); review.due(); });
    fireEvent.click(within(screen.getByTestId("trust-waiting-marker")).getByRole("button"));
    expect(await screen.findByTestId("project-trust-dialog")).toBeVisible();
    await answer("trust");
    await waitFor(() => expect(onScreen()).toEqual(["whatsNew"]));
  });

  /**
   * The second click of a double click, landing on `button` of the prompt that
   * has just been drawn: as an engine that goes on counting reports it
   * (`detail` 2), and as one that counts afresh on a new element does.
   */
  const carriedOver = (button: HTMLElement) => {
    fireEvent.click(button, { detail: 2 });
    fireEvent.click(button, { detail: 1 });
  };

  /** Scenario: a trust review that has already been read waits behind What's new, or behind the star reminder. The user double-clicks Dismiss or Later: the first click closes that prompt and the review is drawn, and the second lands on its Approve, then on its Deny. Neither answers it, and both buttons say they are unavailable; once the review has been on screen a moment, a click on Approve approves it. */
  it.each(["whatsNew", "star"] as const)("lets no double click that closes %s answer the trust review behind it", async (first) => {
    const before = PROMPTS[first]();
    const review = PROMPTS.trust();
    render(<DeckShell runtime={runtimeOf(before.runtime, review.runtime)} initialView={{ kind: "overview" }} />);
    await before.asked();
    await review.asked();
    await act(async () => { before.due(); });
    expect(onScreen()).toEqual([first]);
    await act(async () => { review.due(); });
    expect(onScreen()).toEqual([first]);
    await answer(first);
    expect(onScreen()).toEqual(["trust"]);
    const dialog = screen.getByTestId("project-trust-dialog");
    const approve = within(dialog).getByRole("button", { name: "Approve" });
    const deny = within(dialog).getByRole("button", { name: "Deny" });
    for (const button of [approve, deny]) {
      carriedOver(button);
      expect(button).toHaveAttribute("aria-disabled", "true");
    }
    expect(review.runtime.approveProjectTrust).not.toHaveBeenCalled();
    expect(review.runtime.denyTrustRequest).not.toHaveBeenCalled();
    expect(onScreen()).toEqual(["trust"]);
    await clickArmed(approve);
    expect(deny).not.toHaveAttribute("aria-disabled");
    await waitFor(() => expect(review.runtime.approveProjectTrust).toHaveBeenCalledOnce());
  });

  /** Scenario: What's new waits behind the Antigravity notice, and the user double-clicks Later. The second click lands on Ask your agent, then on Dismiss: no New agent form opens and the list stays up. */
  it("lets no double click that closes the Antigravity notice answer What's new", async () => {
    const notice = PROMPTS.antigravity();
    const list = PROMPTS.whatsNew();
    /* What the list's Ask your agent needs to be offered, and what it calls. */
    const whatsNewAsk = vi.fn(async () => { throw new Error("nothing is asked here"); });
    const form = { whatsNewAsk, listDirectories: vi.fn(async () => ({ kind: "unsupported" as const })), newAgentOptions: vi.fn(async () => ({ kind: "deck" as const, agents: [], authoringKinds: [] })) };
    render(<DeckShell runtime={runtimeOf(notice.runtime, list.runtime, form)} initialView={{ kind: "overview" }} />);
    await notice.asked();
    await list.asked();
    await act(async () => { notice.due(); list.due(); });
    await answer("antigravity");
    const dialog = screen.getByTestId("whats-new-dialog");
    for (const name of ["Ask your agent", "Dismiss"]) carriedOver(within(dialog).getByRole("button", { name }));
    expect(onScreen()).toEqual(["whatsNew"]);
    expect(whatsNewAsk).not.toHaveBeenCalled();
    expect(screen.queryByTestId("new-agent-dialog")).toBeNull();
    expect(list.runtime.whatsNewDismiss).not.toHaveBeenCalled();
  });

  /** Scenario: the star reminder waits behind the Antigravity notice, and the user double-clicks Later. The second click lands on each of the reminder's buttons: no browser opens and the reminder is neither stopped nor put off. */
  it("lets no double click that closes the Antigravity notice answer the star reminder", async () => {
    const notice = PROMPTS.antigravity();
    const star = PROMPTS.star();
    render(<DeckShell runtime={runtimeOf(notice.runtime, star.runtime)} initialView={{ kind: "overview" }} />);
    await notice.asked();
    await star.asked();
    await act(async () => { notice.due(); star.due(); });
    await answer("antigravity");
    for (const button of within(screen.getByTestId("star-prompt-dialog")).getAllByRole("button")) carriedOver(button);
    expect(star.runtime.starPromptChoose).not.toHaveBeenCalled();
    expect(onScreen()).toEqual(["star"]);
  });
});

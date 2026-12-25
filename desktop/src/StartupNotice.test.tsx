import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "./data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, LOCAL_ENDPOINT_SELECTION, type DesktopSettingsDto } from "./lib/bridge";
import { startupNoticeFrom, STARTUP_NOTICE_TITLE, type NoticeBlock, type NoticeInline, type NoticeRun, type StartupNoticeLaunch } from "./lib/startupNotice";
import { clickArmed } from "./test/clickArmed";
import type { DeckRuntimeState } from "./types";

vi.mock("./components/TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

import { DeckShell } from "./App";

/**
 * PRD #2974 — the desktop's startup notice: the text a release carries, shown
 * at startup. Its order among the startup prompts is in
 * `StartupPrompts.test.tsx`; the parsing and the record are the crate's.
 */

const run = (text: string, style: Partial<NoticeRun> = {}): NoticeRun => ({ text, strong: false, emphasis: false, strike: false, code: false, ...style });
const text = (words: string, style?: Partial<NoticeRun>): NoticeInline => ({ type: "text", ...run(words, style) });
const paragraph = (...content: NoticeInline[]): NoticeBlock => ({ type: "paragraph", content });

const HREF = "https://example.com/windows";
const BLOCKS: NoticeBlock[] = [
  { type: "heading", level: 1, content: [text("A preview")] },
  paragraph(text("Some things are "), text("not ready", { strong: true, emphasis: true }), text("; run "), text("--version", { code: true }), { type: "break" }, text("first", { strike: true })),
  { type: "list", start: 3, items: [[paragraph(text("three")), { type: "list", start: null, items: [[paragraph(text("nested"))]] }]] },
  { type: "quote", blocks: [paragraph(text("See "), { type: "link", href: HREF, content: [run("the page")] })] },
  { type: "code", text: "a\n  b" },
  { type: "rule" },
];

function runtimeOf(launch: StartupNoticeLaunch | Error, extra: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const deck = createFixtureSnapshot("connected");
  const settings: DesktopSettingsDto = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } };
  return {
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
    startupNoticeLaunch: vi.fn(async () => { if (launch instanceof Error) throw launch; return launch; }),
    startupNoticeClose: vi.fn(async () => undefined),
    openWebPage: vi.fn(async () => undefined),
    ...extra,
  } as unknown as DeckRuntimeState;
}

const due: StartupNoticeLaunch = { blocks: BLOCKS, problem: null };

async function opened(runtime: DeckRuntimeState): Promise<HTMLElement> {
  render(<DeckShell runtime={runtime} initialView={{ kind: "overview" }} />);
  return screen.findByRole("dialog", { name: STARTUP_NOTICE_TITLE });
}

describe("the startup notice", () => {
  beforeEach(() => window.localStorage.clear());

  /** Scenario: a notice with every kind of text is due. The dialog draws each as its own element, its headings under the dialog's title. */
  it("draws the notice's Markdown", async () => {
    const dialog = await opened(runtimeOf(due));
    expect(within(dialog).getByRole("heading", { name: "A preview", level: 3 })).toBeVisible();
    expect(within(dialog).getByText("not ready").closest("strong")?.querySelector("em")).toHaveTextContent("not ready");
    expect(within(dialog).getByText("--version").tagName).toBe("CODE");
    expect(within(dialog).getByText("first").tagName).toBe("S");
    expect(within(dialog).getByText("three").closest("ol")).toHaveAttribute("start", "3");
    expect(within(dialog).getByText("nested").closest("ul")?.closest("ol")).not.toBeNull();
    expect(within(dialog).getByText("the page").closest("blockquote")).not.toBeNull();
    expect(dialog.querySelector("pre")?.textContent).toBe("a\n  b");
    expect(within(dialog).getByRole("separator")).toBeInTheDocument();
  });

  /** Scenario: the notice is answered by each button and by each key, once it takes answers. Dismiss (Escape) and Don't show again (`d`) both close it, and the crate is told which it was. */
  it.each([
    ["the Dismiss button", { button: /Dismiss$/ }, false],
    ["the Don't show again button", { button: /Don't show again$/ }, true],
    ["Escape", { key: "Escape" }, false],
    ["d", { key: "d" }, true],
  ] as const)("closes by %s", async (_name, by, hide) => {
    const runtime = runtimeOf(due);
    const dialog = await opened(runtime);
    if ("button" in by) await clickArmed(within(dialog).getByRole("button", { name: by.button }));
    else {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: by.key });
      expect(dialog).toBeInTheDocument();
      await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: 3_000 });
      fireEvent.keyDown(document.activeElement ?? document.body, { key: by.key });
    }
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    expect(runtime.startupNoticeClose).toHaveBeenCalledExactlyOnceWith(hide);
  });

  /** Scenario: the user clicks a link. It opens in the browser and the notice stays; when the browser does not open, a message says why and gives the address. */
  it("opens a link and stays", async () => {
    const openWebPage = vi.fn(async (): Promise<string | undefined> => undefined);
    const dialog = await opened(runtimeOf(due, { openWebPage }));
    const link = within(dialog).getByRole("link", { name: "the page" });
    await waitFor(() => expect(dialog).toHaveAttribute("data-keys-ready", "true"), { timeout: 3_000 });
    fireEvent.click(link, { detail: 1 });
    await waitFor(() => expect(openWebPage).toHaveBeenCalledExactlyOnceWith(HREF));
    expect(screen.queryByTestId("startup-notice-toast")).toBeNull();
    openWebPage.mockResolvedValue("No browser opened.");
    fireEvent.click(link, { detail: 1 });
    expect(await screen.findByTestId("startup-notice-toast")).toHaveTextContent(`No browser opened. Visit ${HREF}`);
    expect(dialog).toBeInTheDocument();
  });

  /** Scenario: Don't show again cannot be saved. The notice closes and a message the user can dismiss says why. */
  it("says why it could not be hidden", async () => {
    const dialog = await opened(runtimeOf(due, { startupNoticeClose: vi.fn(async () => { throw new Error("the disk is full"); }) }));
    await clickArmed(within(dialog).getByRole("button", { name: /Don't show again$/ }));
    const toast = await screen.findByTestId("startup-notice-toast");
    expect(toast).toHaveTextContent("the disk is full");
    expect(dialog).not.toBeInTheDocument();
    fireEvent.click(within(toast).getByRole("button", { name: "Dismiss startup notice message" }));
    await waitFor(() => expect(toast).not.toBeInTheDocument());
  });

  /** Scenario: no notice is due, or asking about one fails. Nothing opens, and What's new, which waited for the answer, does. A failure is said in a message. */
  it.each([["none is due", { blocks: null, problem: null }], ["asking fails", new Error("no such command")]] as const)("lets the other prompts through when %s", async (_name, launch) => {
    const whatsNewLaunch = vi.fn(async () => ({ due: { running: "0.53.0", since: "0.52.0", releases: [{ version: "0.53.0", entries: [{ kind: "new" as const, text: "Schedules run on any deck.", page: "scheduling", instead: null }] }] }, problem: null }));
    render(<DeckShell runtime={runtimeOf(launch, { whatsNewLaunch, whatsNewDismiss: vi.fn(async () => undefined) })} initialView={{ kind: "overview" }} />);
    expect(await screen.findByTestId("whats-new-dialog")).toBeVisible();
    expect(screen.queryByTestId("startup-notice-dialog")).toBeNull();
    if (launch instanceof Error) expect(screen.getByTestId("startup-notice-toast")).toHaveTextContent("The startup notice could not be checked: no such command");
    else expect(screen.queryByTestId("startup-notice-toast")).toBeNull();
  });

  it("reads an answer of another shape as no notice", () => {
    for (const value of [undefined, null, 3, [], {}, { blocks: "x", problem: 4 }, { blocks: [] }]) expect(startupNoticeFrom(value)).toEqual({ blocks: null, problem: null });
    expect(startupNoticeFrom({ blocks: BLOCKS, problem: "why" })).toEqual({ blocks: BLOCKS, problem: "why" });
  });
});

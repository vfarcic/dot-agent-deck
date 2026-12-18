/**
 * The Deck selector (PRD #741 M9).
 *
 * Driven through `DeckShell` wherever the assertion is about a *choice* rather
 * than a rendering, because the whole of "switching re-renders the fleet" is
 * that the choice is written to the settings document and nothing else: the
 * re-render is `apply_selection`'s, Rust-side, and a test that stubbed a
 * `switchDeck` bridge call would be asserting a path that does not exist.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import "../styles.css";
import { describe, expect, it, vi } from "vitest";
import { createFixtureSnapshot } from "../data/fixture";
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto, type EndpointSettingsDto } from "../lib/bridge";
import type { DeckRuntimeState, DeckSnapshot } from "../types";
import { DeckShell } from "../App";
import { deckStateNote } from "./DeckSelector";

vi.mock("./TerminalViewport", () => ({
  TerminalViewport: ({ agentId }: { agentId: string }) => <pre data-testid={`terminal-${agentId}`}>terminal</pre>,
}));

const BUILD_BOX = "a1b2c3d4e5f60718";
const RELAY = "0f1e2d3c4b5a6978";

/** Two configured decks, so "lists the configured decks" has something to list. */
function twoDaemons(selection: string): EndpointSettingsDto {
  return {
    remote: [
      { host: "build-box.example.com", id: BUILD_BOX, port: 22, user: "vf", socket: "/run/deck.sock" },
      { host: "relay.example.com", id: RELAY, port: 2222 },
    ],
    selection,
  };
}

function settingsWith(endpoints?: EndpointSettingsDto): DesktopSettingsDto {
  return endpoints ? { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints } : structuredClone(DEFAULT_DESKTOP_SETTINGS);
}

function runtime(overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  const base = createFixtureSnapshot("crowded");
  return {
    mode: "live",
    desktopFeatures: fixtureDesktopFeatures("?experimental=1"),
    snapshot: base,
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true }) as import("../types").DeckActionResult),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    setZoom: vi.fn(async (level: number) => level),
    testEndpoint: vi.fn(async (_settings, selection: string) => ({
      endpointId: selection,
      deck: selection,
      state: "ssh_unavailable" as const,
      ok: false,
      message: "No daemon is reachable from this test runtime.",
      disclosureKnown: false,
      forwards: [],
      knownHosts: [],
      clientProtocolVersion: 0,
      clientBuildVersion: "test",
    })),
    // PRD #802 M4: no OS keychain is reachable from a test runtime, and the
    // state that says so is the same one the browser preview reports.
    getSettings: vi.fn(async () => ({ settings: settingsWith() })),
    saveSettings: vi.fn(async (settings: DesktopSettingsDto) => structuredClone(settings)),
    ...overrides,
    /*
      PRD #742 M4: the fleet, derived from whatever `snapshot` this test asked
      for unless the test states one of its own. Derived rather than required
      so a single-deck case stays one line — and derived from `overrides` so
      `fleet[0]` and `snapshot` cannot silently describe two different decks,
      which is the invariant `DeckRuntimeState` documents.
    */
    fleet: overrides.fleet ?? [overrides.snapshot ?? base],
  };
}

/** A snapshot whose connection is exactly the one a case is about. */
function withConnection(overrides: Partial<DeckSnapshot["connection"]>): DeckSnapshot {
  const snapshot = createFixtureSnapshot("crowded");
  return { ...snapshot, connection: { ...snapshot.connection, ...overrides } };
}

/** Mount the whole shell and wait for the settings read to land. */
async function mountShell(overrides: Partial<DeckRuntimeState> = {}, initialView: import("../types").DeckView = { kind: "overview" }) {
  const deck = runtime(overrides);
  const rendered = render(<DeckShell runtime={deck} initialView={initialView} />);
  await act(async () => { await Promise.resolve(); });
  return { deck, rendered };
}

async function openMenu() {
  fireEvent.click(screen.getByTestId("deck-selector-toggle"));
  return await screen.findByTestId("deck-selector-menu");
}

describe("DeckSelector", () => {
  it("defaults to the local deck when nothing is configured", async () => {
    await mountShell();
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("This machine");
    const menu = await openMenu();
    // The two entries neither of which needs configuration to exist: All daemons
    // (PRD #742 M1) and the local deck, which `Endpoint::local()` resolves from
    // the platform paths.
    expect(within(menu).getAllByRole("radio")).toHaveLength(2);
    expect(within(menu).getByTestId("deck-selector-option-local")).toHaveAttribute("aria-checked", "true");
    expect(within(menu).getByTestId("deck-selector-option-all")).toHaveAttribute("aria-checked", "false");
  });

  /** Scenario: Lists every configured deck, the fleet and local first, named by its address. */
  it("lists every configured deck, the fleet and local first, named by its address", async () => {
    await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons("local")) })) });
    const menu = await openMenu();

    const options = within(menu).getAllByRole("radio").map((option) => option.textContent);
    // **All daemons**, not "All Daemons": rendered text says Deck. The testid
    // keeps the stored token, which is what every other option does too.
    expect(options).toEqual(["All daemons", "This machine", "vf@build-box.example.com", "relay.example.com:2222"]);
    // No display name is stored, so every label is derived from the address the
    // same way `RemoteEndpoint::describe()` derives it — including the port,
    // which is shown only when it is not 22.
    expect(within(menu).getByTestId(`deck-selector-option-${BUILD_BOX}`)).toBeInTheDocument();
  });

  /// Scenario: The app is open on This machine when a deck is registered from a terminal (or by the Add a deck agent); the deck-list event arrives and the new deck is listed in the Daemon selector, with no restart and without changing the selection.
  it("desktop/add-deck/005: lists a deck registered outside the app as soon as the deck-list event arrives", async () => {
    const listeners: ((settings: DesktopSettingsDto) => void)[] = [];
    await mountShell({
      subscribeDeckList: vi.fn(async (listener: (settings: DesktopSettingsDto) => void) => {
        listeners.push(listener);
        return () => undefined;
      }),
    });
    await waitFor(() => expect(listeners).toHaveLength(1));
    let menu = await openMenu();
    expect(within(menu).getAllByRole("radio")).toHaveLength(2);
    fireEvent.click(screen.getByTestId("deck-selector-toggle"));

    await act(async () => { for (const listener of listeners) listener(settingsWith(twoDaemons("local"))); });
    menu = await openMenu();
    expect(within(menu).getByTestId(`deck-selector-option-${BUILD_BOX}`)).toHaveTextContent("vf@build-box.example.com");
    expect(within(menu).getByTestId("deck-selector-option-local")).toHaveAttribute("aria-checked", "true");
  });

  /// Scenario: The selector shows the CLI name for a named remote deck, its address for a legacy deck, and keeps the local label.
  it("shows remote deck names with address fallback without changing This machine", async () => {
    const endpoints = twoDaemons(BUILD_BOX);
    endpoints.remote = endpoints.remote.map((row, index) => ({ ...row, name: index === 0 ? "build" : null }));
    await mountShell({
      desktopFeatures: fixtureDesktopFeatures(""),
      getSettings: vi.fn(async () => ({ settings: settingsWith(endpoints) })),
    });

    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent(/^build$/);
    const menu = await openMenu();
    expect(within(menu).getAllByRole("radio").map((option) => option.textContent))
      .toEqual(["All daemons", "This machine", "build", "relay.example.com:2222"]);
  });

  it("names the stored selection on the trigger, not merely inside the menu", async () => {
    await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons(BUILD_BOX)) })) });
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("vf@build-box.example.com");
  });

  it("switching writes the new selection through the settings document", async () => {
    const { deck } = await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons("local")) })) });
    const menu = await openMenu();

    fireEvent.click(within(menu).getByTestId(`deck-selector-option-${BUILD_BOX}`));

    // The one route a selection change takes. `desktop_set_settings` →
    // `apply_selection` is what drops the links, releases the other tunnels,
    // restarts the watcher's subscription and emits the new deck's snapshot —
    // so a second route from this control would be a second half of that.
    await waitFor(() => expect(deck.saveSettings).toHaveBeenCalled());
    const written = vi.mocked(deck.saveSettings).mock.calls[0][0];
    expect(written.endpoints?.selection).toBe(BUILD_BOX);
    // The rows travel unchanged: this control chooses, it does not edit.
    expect(written.endpoints?.remote).toHaveLength(2);
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("vf@build-box.example.com");
  });

  /** Scenario: Choosing All daemons stores the reserved fleet token. */
  it("choosing All daemons stores the reserved fleet token", async () => {
    const { deck } = await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons("local")) })) });
    const menu = await openMenu();

    fireEvent.click(within(menu).getByTestId("deck-selector-option-all"));

    // PRD #742 M1 ships the stored VALUE and the option; the merged view is M4.
    // What has to hold now is that the choice reaches the document as `all` —
    // the word `EndpointId::parse` reserves — rather than as a daemon id, and that
    // it is the trigger's name afterwards.
    await waitFor(() => expect(deck.saveSettings).toHaveBeenCalled());
    const written = vi.mocked(deck.saveSettings).mock.calls[0][0];
    expect(written.endpoints?.selection).toBe("all");
    // The rows travel unchanged: this control chooses, it does not edit.
    expect(written.endpoints?.remote).toHaveLength(2);
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("All daemons");
  });

  /** Scenario: Names a stored fleet selection on the trigger. */
  it("names a stored fleet selection on the trigger", async () => {
    await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons("all")) })) });

    // The round trip a user sees: `all` came back out of the document and found
    // its own choice, rather than falling through to `UNKNOWN_DECK_LABEL` the
    // way it did in every build before #742.
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("All daemons");
    const menu = await openMenu();
    expect(within(menu).getByTestId("deck-selector-option-all")).toHaveAttribute("aria-checked", "true");
    expect(within(menu).getByTestId("deck-selector-option-local")).toHaveAttribute("aria-checked", "false");
  });

  it("choosing the daemon already selected writes nothing", async () => {
    const { deck } = await mountShell({ getSettings: vi.fn(async () => ({ settings: settingsWith() })) });
    const menu = await openMenu();

    fireEvent.click(within(menu).getByTestId("deck-selector-option-local"));

    await act(async () => { await Promise.resolve(); });
    // Not merely tidy. With no `[endpoints]` section stored, a save here would
    // write `{ remote: [], selection: "local" }` over the file — the exact
    // fabrication `normalizeEndpointSettings` preserves absence to avoid, and
    // the one that deletes a user's decks on a click that changed nothing.
    expect(deck.saveSettings).not.toHaveBeenCalled();
  });

  it("closes on a second press rather than reopening", async () => {
    await mountShell();
    const toggle = screen.getByTestId("deck-selector-toggle");

    fireEvent.click(toggle);
    expect(screen.getByTestId("deck-selector-menu")).toBeInTheDocument();
    // The dismiss listener ignores anything inside the picker's root, and the
    // TRIGGER is inside it — otherwise its pointer-down would close the menu and
    // its click would toggle it straight back open.
    fireEvent.pointerDown(toggle);
    fireEvent.click(toggle);
    expect(screen.queryByTestId("deck-selector-menu")).not.toBeInTheDocument();
  });

  it("an unreachable deck shows its state and the screen keeps its content", async () => {
    await mountShell({
      getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons(BUILD_BOX)) })),
      snapshot: withConnection({ status: "disconnected", message: "ssh could not reach build-box.example.com." }),
    });

    expect(screen.getByTestId("deck-selector-state")).toHaveTextContent("ssh could not reach build-box.example.com.");
    // Blanking is the failure this is about: the daemon is still named, the
    // selector still works, and the rest of the shell is still on screen.
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("vf@build-box.example.com");
    const menu = await openMenu();
    expect(within(menu).getAllByRole("radio")).toHaveLength(4);
  });

  it("a substitution that leaves the app CONNECTED is still reported", async () => {
    await mountShell({
      getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons(RELAY)) })),
      snapshot: withConnection({
        status: "connected",
        message: "Connected.",
        selectionFallback: "The deck you selected has no socket path yet, so this is the daemon on this machine.",
      }),
    });

    // The M7 gap, pinned. `SelectionFallback::NoRemoteSocket` leaves `status`
    // at "connected", so anything keyed on the status alone finds nothing wrong
    // — and the user acts on the wrong machine's agents without being told.
    expect(screen.getByTestId("deck-selector-state")).toHaveTextContent("has no socket path yet");
  });

  /** Scenario: Groups its options with a span, never a legend (issue 1032). */
  it("groups its options with a span, never a legend (issue 1032)", async () => {
    await mountShell();
    const menu = await openMenu();

    const group = within(menu).getByRole("radiogroup");
    expect(group).toHaveAccessibleName("Daemon");
    // WebKit forces a rendered legend's `float` to `none`, so the fieldset form
    // collapses on the engine the app actually ships on. This is new surface, so
    // it is written in the form that holds in both from the start.
    expect(menu.querySelector("legend")).toBeNull();
    expect(menu.querySelector("fieldset")).toBeNull();
  });
});

describe("deckStateNote", () => {
  const base = { status: "connected" as const, message: "Connected." };

  it("prefers the substitution over every other reason", () => {
    // The ORDER is the behaviour. A fallback can arrive on a connection that is
    // otherwise perfectly healthy, so it has to be read first.
    expect(deckStateNote({ ...base, selectionFallback: "gone", buildStampMismatchOnly: true })).toBe("gone");
  });

  it("says nothing about a healthy connection", () => {
    expect(deckStateNote(base)).toBeUndefined();
  });

  it("keeps a build-stamp caveat on screen while connected", () => {
    // PRD #741 M8: for a remote deck the stamp never refuses, so "connected with
    // something still to say" is the ordinary case rather than the exotic one.
    expect(deckStateNote({ ...base, buildStampMismatchOnly: true, message: "build mismatch: …" })).toBe("build mismatch: …");
  });

  /** Scenario: Reports a failure's own message. */
  it("reports a failure's own message", () => {
    expect(deckStateNote({ status: "error", message: "handshake refused" })).toBe("handshake refused");
    expect(deckStateNote({ status: "loading" })).toBe("Connecting to this daemon…");
  });
});

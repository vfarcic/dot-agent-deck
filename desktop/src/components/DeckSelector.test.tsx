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
import { DEFAULT_DESKTOP_SETTINGS, fixtureDesktopFeatures, type DesktopSettingsDto, type EndpointSettingsDto, type VoiceDeckIdentityDto } from "../lib/bridge";
import type { DeckRuntimeState, DeckSnapshot } from "../types";
import { DeckShell } from "../App";
import { chooseDeckSelection, deckStateNote } from "./DeckSelector";
import type { DesktopSettingsState } from "../hooks/useDesktopSettings";
import { VOICE_ACTIONS } from "../lib/voiceActions";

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
    listProjects: vi.fn(async () => ({ projects: [] })),
    resolveProject: vi.fn(async () => { throw new Error("unresolved: no project here"); }),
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
    secretStatus: vi.fn(async () => ({ stored: false, problem: "No credential store is reachable from this test runtime." })),
    storeSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
    forgetSecret: vi.fn(async () => { throw new Error("No credential store is reachable from this test runtime."); }),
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
async function mountShell(overrides: Partial<DeckRuntimeState> = {}, initialView: import("../types").DeckView = { kind: "deck" }) {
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

  it("is the same control on the overview", async () => {
    await mountShell(
      { getSettings: vi.fn(async () => ({ settings: settingsWith(twoDaemons(BUILD_BOX)) })) },
      { kind: "overview" },
    );

    expect(screen.getByTestId("open-deck")).toBeInTheDocument();
    expect(screen.getByTestId("deck-selector-current")).toHaveTextContent("vf@build-box.example.com");
    const menu = await openMenu();
    expect(within(menu).getAllByRole("radio")).toHaveLength(4);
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

/*
 * PRD #1195 M3 — `switchDeck`, as voice dispatches it: a token the app put on
 * the `switch_deck` row's `deck_ref`, reaching the selector's own write.
 */
describe("switchDeck", () => {
  function state(endpoints: EndpointSettingsDto) {
    const save = vi.fn();
    const settings = { settings: settingsWith(endpoints), loaded: true, save } as unknown as DesktopSettingsState;
    return { settings, save };
  }
  function dispatch(settings: DesktopSettingsState, deckSelection: string) {
    const reportRefused = vi.fn();
    VOICE_ACTIONS.switchDeck.run({ switchDeck: (token) => chooseDeckSelection(settings, token), reportRefused }, { deckSelection });
    return reportRefused;
  }

  /**
   * Scenario: voice resolves "switch deck to the build box" to that row's
   * token while the local deck is shown. The selection is written exactly as
   * the menu writes it, rows untouched, and nothing is reported as refused.
   */
  it("stores a listed deck's token through the selector's write", () => {
    const { settings, save } = state(twoDaemons("local"));
    const refused = dispatch(settings, BUILD_BOX);
    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0][0].endpoints).toEqual({ ...twoDaemons("local"), selection: BUILD_BOX });
    expect(refused).not.toHaveBeenCalled();
  });

  /**
   * Scenario: voice asks for the deck already shown. Nothing is written and
   * nothing is refused — the report, "Showing <deck>.", is still true.
   */
  it("treats the deck already shown as a no-op, not an error", () => {
    const { settings, save } = state(twoDaemons(BUILD_BOX));
    const refused = dispatch(settings, BUILD_BOX);
    expect(save).not.toHaveBeenCalled();
    expect(refused).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the deck voice resolved was removed in Settings during the round
   * trip, or the app had no token for it (an empty value). Nothing is written,
   * and the refusal says the deck is not in the selector any more.
   */
  it("refuses a token the selector does not list", () => {
    for (const token of ["removed0000000001", ""]) {
      const { settings, save } = state(twoDaemons("local"));
      const refused = dispatch(settings, token);
      expect(save).not.toHaveBeenCalled();
      expect(refused).toHaveBeenCalledWith("That daemon is not in the Daemon selector any more.");
    }
  });

  /**
   * Scenario: voice resolves a configured remote before Settings changes that
   * row's host, SSH user, port, or socket under the same id. The old switch is
   * refused with a retry message and leaves the selected deck untouched.
   */
  it("refuses a deck whose endpoint identity changed under the same row id", () => {
    const original = twoDaemons("local");
    const deckIdentity = { host: original.remote![0].host, user: original.remote![0].user,
      port: original.remote![0].port, socket: original.remote![0].socket };
    const chooseWithIdentity = chooseDeckSelection as (
      state: DesktopSettingsState, token: string, identity?: typeof deckIdentity,
    ) => string | undefined;
    const unchanged = state(twoDaemons("local"));
    const unchangedRefusal = vi.fn();
    const unchangedTarget = { deckSelection: BUILD_BOX, deckIdentity };
    VOICE_ACTIONS.switchDeck.run({
      switchDeck: (token, identity?: typeof deckIdentity) => chooseWithIdentity(unchanged.settings, token, identity),
      reportRefused: unchangedRefusal,
    }, unchangedTarget);
    expect(unchanged.save).toHaveBeenCalledTimes(1);
    expect(unchangedRefusal).not.toHaveBeenCalled();
    for (const changed of [
      { host: "another-box.example.com" },
      { user: "other-user" },
      { port: 2222 },
      { socket: "/run/other.sock" },
    ]) {
      const endpoints = twoDaemons("local");
      endpoints.remote![0] = { ...endpoints.remote![0], ...changed };
      const { settings, save } = state(endpoints);
      const reportRefused = vi.fn();
      const target = { deckSelection: BUILD_BOX, deckIdentity };
      VOICE_ACTIONS.switchDeck.run({
        switchDeck: (token, identity?: typeof deckIdentity) => chooseWithIdentity(settings, token, identity),
        reportRefused,
      }, target);
      expect(save, JSON.stringify(changed)).not.toHaveBeenCalled();
      expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/daemon changed.*try again/i));
    }
  });

  /**
   * Scenario: voice resolved "switch deck to the build box" against a row that
   * reaches it with an SSH key through a jump host, and Settings then changed
   * only that key, or only that jump host, under the same row id. Either is a
   * different route to the deck, so the switch is refused rather than written;
   * with both unchanged it is written.
   */
  it("refuses a deck whose SSH key or jump host changed under the same row id", () => {
    const routed = (): EndpointSettingsDto => {
      const endpoints = twoDaemons("local");
      endpoints.remote![0] = { ...endpoints.remote![0], identity: "~/.ssh/id_ed25519", jump: "bastion" };
      return endpoints;
    };
    const row = routed().remote![0];
    const deckIdentity: VoiceDeckIdentityDto = {
      host: row.host, user: row.user, port: row.port, socket: row.socket, identity: row.identity, jump: row.jump,
    };
    const unchanged = state(routed());
    expect(chooseDeckSelection(unchanged.settings, BUILD_BOX, deckIdentity)).toBeUndefined();
    expect(unchanged.save).toHaveBeenCalledTimes(1);
    for (const changed of [
      { identity: "~/.ssh/other_key" },
      { identity: undefined },
      { jump: "other-bastion" },
      { jump: undefined },
    ]) {
      const endpoints = routed();
      endpoints.remote![0] = { ...endpoints.remote![0], ...changed };
      const { settings, save } = state(endpoints);
      expect(chooseDeckSelection(settings, BUILD_BOX, deckIdentity), JSON.stringify(changed)).toMatch(/daemon changed.*try again/i);
      expect(save, JSON.stringify(changed)).not.toHaveBeenCalled();
    }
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

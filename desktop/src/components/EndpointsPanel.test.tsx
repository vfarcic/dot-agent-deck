import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { EndpointsPanel } from "./EndpointsPanel";

/**
 * The shared write gate, spied but NOT replaced (PRD 742 M8's F3).
 *
 * The panel's data-safety property is "every write goes through
 * `endpointSectionToSave`", and that property is not observable in the panel's
 * output: the gate returns the section unchanged in every case that reaches it
 * from here today, so a write that bypasses it and a write that goes through it
 * produce the same `onSave`. That is precisely why the bypass survived — three
 * comments asserted the coverage and nothing checked it.
 *
 * So the assertion is on the call, and the implementation stays real: the mock
 * delegates to the original, every other test in this file is unaffected, and
 * the behavioural tests above and below still do the behavioural work.
 */
const writeGate = vi.hoisted(() => vi.fn());
vi.mock("../lib/endpoints", async () => {
  const actual = await vi.importActual<typeof import("../lib/endpoints")>("../lib/endpoints");
  writeGate.mockImplementation(actual.endpointSectionToSave);
  // Lazy getters rather than a spread. `endpoints.ts` and `bridge.ts` import
  // each other, so several of this module's exports are re-exports of the
  // other, and reading them eagerly inside a mock factory takes them before the
  // cycle has settled — measured: a spread here left
  // `ALL_ENDPOINT_SELECTION` `undefined` for the panel while the module's own
  // internal reference to it was fine. A getter defers the read to the moment
  // the panel actually uses the value, which is after both modules exist.
  return Object.defineProperties(
    {},
    Object.fromEntries(
      Object.keys(actual).map((name) => [
        name,
        {
          enumerable: true,
          get: () =>
            name === "endpointSectionToSave"
              ? writeGate
              : (actual as unknown as Record<string, unknown>)[name],
        },
      ]),
    ),
  );
});
import {
  DEFAULT_DESKTOP_SETTINGS,
  type DesktopSettingsDto,
  type EndpointTestReportDto,
  type RemoteEndpointDto,
} from "../lib/bridge";
import { SettingsBridgeProvider } from "../lib/settingsBridge";
import type { SettingsPanelProps } from "../lib/settingsContract";
import type { RuntimeMode } from "../types";

function deck(overrides: Partial<RemoteEndpointDto> = {}): RemoteEndpointDto {
  return { host: "build-box", id: "deck0000000000aa", port: 22, ...overrides };
}

function report(overrides: Partial<EndpointTestReportDto> = {}): EndpointTestReportDto {
  return {
    endpointId: "deck0000000000aa",
    deck: "build-box",
    state: "reachable",
    ok: true,
    message: "build-box answered and is compatible with this app.",
    disclosureKnown: true,
    forwards: [],
    knownHosts: [],
    clientProtocolVersion: 9,
    clientBuildVersion: "0.39.0-gabc1234",
    ...overrides,
  };
}

function renderPanel(
  overrides: Partial<DesktopSettingsDto> = {},
  options: {
    mode?: RuntimeMode;
    saveError?: string;
    testEndpoint?: (settings: DesktopSettingsDto, selection: string) => Promise<EndpointTestReportDto>;
    defaultDeckName?: (host: string, user?: string) => Promise<string>;
    checkDeckName?: (name: string, id?: string) => Promise<string | null>;
    renameDeck?: (id: string, name: string) => Promise<DesktopSettingsDto>;
    onSave?: SettingsPanelProps["onSave"];
  } = {},
) {
  const onSave = vi.fn(options.onSave ?? (() => undefined));
  const settings = { ...DEFAULT_DESKTOP_SETTINGS, ...overrides };
  const panel = (
    <EndpointsPanel
      settings={settings}
      onSave={onSave}
      saveError={options.saveError}
      mode={options.mode ?? "live"}
    />
  );
  const bridge = {
    testEndpoint: options.testEndpoint ?? vi.fn(async () => report()),
    defaultDeckName: options.defaultDeckName ?? vi.fn(async () => "build-box"),
    checkDeckName: options.checkDeckName ?? vi.fn(async () => null),
    renameDeck: options.renameDeck ?? vi.fn(async () => settings),
  };
  const wrap = (element: React.ReactElement) =>
    (options.testEndpoint || options.defaultDeckName || options.checkDeckName || options.renameDeck)
      ? (
        <SettingsBridgeProvider value={bridge}>
          {element}
        </SettingsBridgeProvider>
      )
      : element;
  const { rerender } = render(wrap(panel));
  /**
   * Hand the panel a NEWER document, the way the app does after a save — the
   * harness holds `settings` fixed otherwise, so nothing else here can model an
   * edit that lands while an async probe is in flight.
   */
  const update = (next: DesktopSettingsDto, saveError = options.saveError) =>
    rerender(
      wrap(
        <EndpointsPanel
          settings={next}
          onSave={onSave}
          saveError={saveError}
          mode={options.mode ?? "live"}
        />,
      ),
    );
  return { onSave, settings, update };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

describe("EndpointsPanel", () => {
  // Braced, not an expression body: `mockClear()` returns the mock for
  // chaining, and a value returned from `beforeEach` is taken by vitest as a
  // cleanup function and CALLED after the test — with no arguments.
  beforeEach(() => {
    writeGate.mockClear();
  });

  /**
   * Scenario: open the Daemons section on a fresh install — a document with no
   * `[endpoints]` section at all. The local deck is listed and chosen, and
   * nothing had to be configured for that to be true.
   */
  it("shows the local deck as present and chosen without any configuration", () => {
    renderPanel();
    const local = screen.getByTestId("deck-choice-local");
    expect(local).toHaveTextContent("This machine");
    expect(local.querySelector("input")).toBeChecked();
    // Not removable: it is not a stored row, it is what `Endpoint::local()`
    // resolves, so there is nothing to delete.
    expect(screen.queryByTestId("remove-deck-local")).toBeNull();
  });

  /**
   * Scenario: press "Add a daemon". A row appears, focused, with its fields ready
   * to fill in — and **nothing is saved yet**, because a daemon with no host is
   * not a document Rust will accept (PRD #741, Greptile P2 on #1035). Writing
   * it immediately meant the row lived only in this component's optimistic
   * state and that every unrelated settings save failed while it sat there.
   */
  it("adds a daemon as a local draft, saving nothing until it is valid", () => {
    const { onSave } = renderPanel({}, { testEndpoint: async () => report() });
    fireEvent.click(screen.getByTestId("add-deck"));

    expect(onSave).not.toHaveBeenCalled();
    // Present, focused, and named for what it is until it has a host.
    expect(screen.getByTestId("deck-detail")).toBeInTheDocument();
    expect(screen.getByLabelText("Host")).toHaveValue("");
    expect(screen.getByText("New daemon")).toBeInTheDocument();
    // And it cannot be probed while it is unusable.
    expect(screen.getByTestId("test-connection")).toBeDisabled();
  });

  /**
   * Scenario: fill the draft's Host in and accept the derived deck name. The
   * user confirms the row before it is stored and selected.
   */
  /// Scenario: The suggested deck name is visible before saving a valid new remote deck.
  it("stores a draft with its default name and selects it after confirmation", async () => {
    const defaultDeckName = vi.fn(async () => "build");
    const { onSave } = renderPanel({}, { defaultDeckName });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });

    await waitFor(() => expect(defaultDeckName).toHaveBeenCalledWith("build-box", undefined));
    expect(screen.getByLabelText("Daemon name")).toHaveValue("build");
    expect(onSave).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("save-new-deck"));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote).toHaveLength(1);
    const added = saved.endpoints!.remote[0];
    expect(added.id).toMatch(/^[0-9a-f]{16}$/);
    expect(added.host).toBe("build-box");
    expect(added).toHaveProperty("name", "build");
    expect(added.port).toBe(22);
    expect(saved.endpoints?.selection).toBe(added.id);
    // The whole document travels, not just this section.
    expect(saved.appearance).toEqual(DEFAULT_DESKTOP_SETTINGS.appearance);
    expect(saved.zoom).toEqual(DEFAULT_DESKTOP_SETTINGS.zoom);
  });

  /// Scenario (PRD #2829): A user adds a daemon without pressing Test connection. Once it is stored it is tested by itself, what the test found (its socket) is saved, so the app can connect to it, and the test's answer is shown. One whose socket was typed in is not tested.
  it("tests a daemon that was added untested, and saves its socket", async () => {
    const testEndpoint = vi.fn(async () => report({ ok: true, discoveredSocket: "/run/user/1000/deck.sock" }));
    let stored: DesktopSettingsDto = DEFAULT_DESKTOP_SETTINGS;
    const view = renderPanel({}, { testEndpoint, onSave: (next) => { stored = next; return undefined; } });
    const add = async (socket?: string) => {
      fireEvent.click(screen.getByTestId("add-deck"));
      fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
      if (socket) fireEvent.change(screen.getByLabelText("Daemon socket"), { target: { value: socket } });
      await waitFor(() => expect(screen.getByLabelText("Daemon name")).toHaveValue("build-box"));
      await act(async () => { fireEvent.click(screen.getByTestId("save-new-deck")); });
      await act(async () => { view.update(stored); });
      return stored.endpoints!.selection;
    };

    const id = await add();
    await waitFor(() => expect(stored.endpoints?.remote[0].socket).toBe("/run/user/1000/deck.sock"));
    expect(testEndpoint).toHaveBeenCalledTimes(1);
    expect(testEndpoint).toHaveBeenCalledWith(expect.objectContaining({ endpoints: expect.objectContaining({ selection: id }) }), id);

    await act(async () => { view.update(stored); });
    await add("/run/typed.sock");
    expect(testEndpoint).toHaveBeenCalledTimes(1);
  });

  /// Scenario: A user replaces the suggested name before saving a new deck; the chosen name reaches the saved row.
  it("saves a user-chosen name for a new deck", async () => {
    const defaultDeckName = vi.fn(async () => "deploy-build-box");
    const { onSave } = renderPanel({}, {
      defaultDeckName,
      checkDeckName: vi.fn(async () => null),
    });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("User"), { target: { value: "deploy" } });
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    await waitFor(() => expect(defaultDeckName).toHaveBeenCalledWith("build-box", "deploy"));
    await waitFor(() => expect(screen.getByLabelText("Daemon name")).toHaveValue("deploy-build-box"));
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "production" } });
    fireEvent.click(screen.getByTestId("save-new-deck"));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    expect(onSave.mock.calls[0][0].endpoints?.remote[0].name).toBe("production");
  });

  /// Scenario: A delayed suggested name arrives after the user has typed a name, so the typed name stays in the add form.
  it("keeps a typed draft name when the suggested name arrives late", async () => {
    const suggestion = deferred<string>();
    const defaultDeckName = vi.fn(() => suggestion.promise);
    renderPanel({}, { defaultDeckName, checkDeckName: vi.fn(async () => null) });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    await waitFor(() => expect(defaultDeckName).toHaveBeenCalledWith("build-box", undefined));
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "mine" } });

    await act(async () => { suggestion.resolve("build-box"); });
    expect(screen.getByLabelText("Daemon name")).toHaveValue("mine");
    expect(screen.getByTestId("save-new-deck")).toBeEnabled();
  });

  /// Scenario: An old name check finishes after a newer one, so only the newer name's verdict controls the form.
  it("ignores a stale draft name verdict", async () => {
    const oldCheck = deferred<string | null>();
    const newCheck = deferred<string | null>();
    const checkDeckName = vi.fn((name: string) => name === "old" ? oldCheck.promise : newCheck.promise);
    renderPanel({}, { defaultDeckName: vi.fn(async () => ""), checkDeckName });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "old" } });
    await waitFor(() => expect(checkDeckName).toHaveBeenCalledWith("old", undefined));
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "new" } });
    await waitFor(() => expect(checkDeckName).toHaveBeenCalledWith("new", undefined));

    await act(async () => { newCheck.resolve("A daemon named 'new' already exists."); });
    expect(screen.getByRole("alert")).toHaveTextContent("A daemon named 'new' already exists.");
    expect(screen.getByTestId("save-new-deck")).toBeDisabled();
    await act(async () => { oldCheck.resolve(null); });
    expect(screen.getByRole("alert")).toHaveTextContent("A daemon named 'new' already exists.");
    expect(screen.getByTestId("save-new-deck")).toBeDisabled();
  });

  /// Scenario: While Add this daemon re-checks the name, the Daemon name field is locked, so the name saved is the one checked and on screen.
  it("locks the draft name while confirming, so the checked name is the one saved", async () => {
    const confirmCheck = deferred<string | null>();
    let checks = 0;
    const checkDeckName = vi.fn(async (name: string) => {
      checks += 1;
      return name === "mine" && checks > 1 ? confirmCheck.promise : null;
    });
    const { onSave } = renderPanel({}, { defaultDeckName: vi.fn(async () => ""), checkDeckName });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "mine" } });
    await waitFor(() => expect(checkDeckName).toHaveBeenCalledWith("mine", undefined));
    await waitFor(() => expect(screen.getByTestId("save-new-deck")).toBeEnabled());
    fireEvent.click(screen.getByTestId("save-new-deck"));
    await waitFor(() => expect(checkDeckName).toHaveBeenCalledTimes(2));

    // The check is in flight: the name it is checking cannot be edited under it.
    expect(screen.getByLabelText("Daemon name")).toBeDisabled();
    expect(screen.getByTestId("save-new-deck")).toBeDisabled();

    await act(async () => { confirmCheck.resolve(null); });
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect((onSave.mock.calls[0][0] as DesktopSettingsDto).endpoints?.remote[0].name).toBe("mine");
  });

  /// Scenario: A name taken during the save leaves the complete draft on screen, explains the refusal, and shows the save error.
  it("restores a refused add when the name is taken during save", async () => {
    const disk = { ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [], selection: "local" } };
    const save = deferred<{ saved: false; disk: DesktopSettingsDto }>();
    let checks = 0;
    const checkDeckName = vi.fn(async (name: string) => {
      if (name !== "mine") return null;
      checks += 1;
      return checks >= 3 ? "A daemon named 'mine' already exists." : null;
    });
    const { onSave, update } = renderPanel({}, {
      defaultDeckName: vi.fn(async () => "build-box"), checkDeckName,
      onSave: () => save.promise,
    });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    fireEvent.change(screen.getByLabelText("User"), { target: { value: "deploy" } });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "mine" } });
    await waitFor(() => expect(checkDeckName).toHaveBeenCalledWith("mine", undefined));
    fireEvent.click(screen.getByTestId("save-new-deck"));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));

    await act(async () => {
      update(disk, "The deck list changed while saving.");
      save.resolve({ saved: false, disk });
    });
    await waitFor(() => expect(document.querySelector("p.settings-hint[role=alert]")).toHaveTextContent("A daemon named 'mine' already exists."));
    expect(screen.getByLabelText("Host")).toHaveValue("build-box");
    expect(screen.getByLabelText("User")).toHaveValue("deploy");
    expect(screen.getByLabelText("Daemon name")).toHaveValue("mine");
    expect(screen.getByTestId("save-new-deck")).toBeDisabled();
    expect(document.querySelector("p.settings-error[role=alert]")).toHaveTextContent("The deck list changed while saving.");
  });

  /// Scenario: A caller that gives no save outcome retains the established behavior and closes the add draft.
  it("clears the added draft when save returns no outcome", async () => {
    renderPanel({}, { defaultDeckName: vi.fn(async () => "build-box"), checkDeckName: vi.fn(async () => null) });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    await waitFor(() => expect(screen.getByLabelText("Daemon name")).toHaveValue("build-box"));
    fireEvent.click(screen.getByTestId("save-new-deck"));
    await waitFor(() => expect(screen.queryByTestId("save-new-deck")).toBeNull());
  });

  /// Scenario: Clearing the suggested name still lets a user add the deck, leaving its name for the library to derive.
  it("saves no name when the suggested name is cleared", async () => {
    const { onSave } = renderPanel({}, { defaultDeckName: vi.fn(async () => "build") });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    await waitFor(() => expect(screen.getByLabelText("Daemon name")).toHaveValue("build"));

    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "" } });
    expect(screen.getByTestId("save-new-deck")).toBeEnabled();
    fireEvent.click(screen.getByTestId("save-new-deck"));

    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote[0]).not.toHaveProperty("name");
    expect(saved.endpoints?.selection).toBe(saved.endpoints?.remote[0].id);
  });

  /// Scenario: Invalid and already-taken names show the library's refusal and cannot be saved.
  it("blocks a new deck name when the shared name check refuses it", async () => {
    const checkDeckName = vi.fn(async (name: string) => name === "taken"
      ? "A daemon named 'taken' already exists."
      : "Invalid daemon name: a name must start with an ASCII letter or digit.");
    const { onSave } = renderPanel({}, { defaultDeckName: vi.fn(async () => "build-box"), checkDeckName });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "build-box" } });
    await waitFor(() => expect(screen.getByLabelText("Daemon name")).toHaveValue("build-box"));

    for (const [name, refusal] of [
      ["-bad", "Invalid daemon name: a name must start with an ASCII letter or digit."],
      ["taken", "A daemon named 'taken' already exists."],
    ]) {
      fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: name } });
      await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(refusal));
      expect(screen.getByTestId("save-new-deck")).toBeDisabled();
      expect(onSave).not.toHaveBeenCalled();
    }
    expect(checkDeckName).toHaveBeenCalledWith("taken", undefined);
  });

  /**
   * Scenario: press "Add a daemon" and then remove the row again without typing
   * anything. Nothing was ever written, so nothing has to be unwritten.
   */
  it("drops an abandoned draft without touching the document", () => {
    const { onSave } = renderPanel();
    fireEvent.click(screen.getByTestId("add-deck"));
    const remove = screen.getByLabelText("Remove New daemon");
    fireEvent.click(remove);

    expect(onSave).not.toHaveBeenCalled();
    expect(screen.queryByTestId("deck-detail")).toBeNull();
  });

  /*
    -------------------------------------------------------------------------
    PRD 742 M6 — the client-side counterpart of Rust's
    `a_client_that_cannot_render_endpoints_cannot_delete_them`.

    That test pins the protection a client which CANNOT render decks gets from
    `DesktopSettings::endpoints` being an `Option`. These pin the other half:
    this panel CAN render decks, it reads an absent section through a
    `{ remote: [], selection: "local" }` stand-in, and `remote: []` is the
    assertion "this user has no decks" — which `merged_document` writes over
    whatever `[[endpoints.remote]]` rows are on disk. The webview is handed an
    absent-looking section not only when there genuinely is none, but also when
    `desktop.toml` failed to parse and `load_from` fell back to defaults with
    every row still in the file. Nobody reproduces that by hand.
    -------------------------------------------------------------------------
  */

  /**
   * Scenario: a document with no `[endpoints]` section. Press "Add a daemon",
   * then abandon the draft by clicking back onto **This machine** — the daemon
   * that was already in force. Nothing about the document changed, so nothing
   * may be written: the section this panel would write is a stand-in it
   * invented, and it would delete rows it was never shown.
   */
  it("a client that CAN render endpoints does not delete them by re-choosing the daemon already in force", () => {
    const { onSave } = renderPanel();
    fireEvent.click(screen.getByTestId("add-deck"));
    expect(screen.getByTestId("deck-detail")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("deck-choice-local").querySelector("input")!);

    // The draft is abandoned, which is what the click was for...
    expect(screen.queryByTestId("deck-detail")).toBeNull();
    // ...and the document is untouched, which is the property.
    expect(onSave).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the same click against a document that DOES declare a section,
   * with a daemon stored and selected. Re-choosing it is still a no-op, so the
   * rows are never rewritten — the guard is about the change being empty, not
   * about the section being absent.
   */
  it("does not rewrite a declared section for a selection that has not moved", () => {
    const row = deck();
    const { onSave } = renderPanel({ endpoints: { remote: [row], selection: row.id } });
    fireEvent.click(screen.getByTestId("add-deck"));

    fireEvent.click(screen.getByTestId(`deck-choice-${row.id}`).querySelector("input")!);

    // The draft is gone and the stored deck's own fields are back on screen.
    expect(screen.getByLabelText("Host")).toHaveValue(row.host);
    expect(onSave).not.toHaveBeenCalled();
  });

  /*
    -------------------------------------------------------------------------
    PRD 742 M6 — a stored fleet selection.

    M1 added **All daemons** to `deckChoices`, which the top bar's Deck selector
    is built from. This panel had a chooser of its own, so with `all` stored its
    `shown` matched no row: no radio checked, no detail form, and a **Test
    connection** button still enabled for a token no probe can answer.
    -------------------------------------------------------------------------
  */

  /**
   * Scenario: the document stores the fleet selection. The chooser shows **All
   * Daemons** checked and says why there are no fields under it, rather than
   * rendering a chooser with nothing chosen.
   */
  it("shows a stored fleet selection as chosen, with a reason there are no fields", () => {
    renderPanel({ endpoints: { remote: [deck()], selection: "all" } });

    expect(screen.getByTestId("deck-choice-all").querySelector("input")).toBeChecked();
    expect(screen.getByTestId("deck-choice-local").querySelector("input")).not.toBeChecked();
    expect(screen.getByTestId("deck-choice-deck0000000000aa").querySelector("input")).not.toBeChecked();
    // No fields, and a sentence saying that is correct rather than missing.
    expect(screen.queryByTestId("deck-detail")).toBeNull();
    expect(screen.getByTestId("deck-fleet-note")).toHaveTextContent("All daemons is every daemon at once");
    // The fleet is not a row, so there is nothing to remove.
    expect(screen.queryByTestId("remove-deck-all")).toBeNull();
  });

  /**
   * Scenario: press **Test connection** while the fleet is selected. You
   * cannot: a probe tests one deck, and the fleet token names a set. Before
   * this the button was live and reached `endpoint_test::unsealed`, which
   * answered "That deck is no longer in this settings document" — safe, and the
   * wrong sentence for a selection that is in force.
   */
  it("cannot probe under a fleet selection", () => {
    const testEndpoint = vi.fn(async () => report());
    renderPanel({ endpoints: { remote: [deck()], selection: "all" } }, { testEndpoint });

    expect(screen.getByTestId("test-connection")).toBeDisabled();
    fireEvent.click(screen.getByTestId("test-connection"));
    expect(testEndpoint).not.toHaveBeenCalled();
  });

  /**
   * Scenario: choose **All daemons** from this panel on a document that already
   * declares a section. It is a real change, so it is written — and the stored
   * rows travel with it rather than being replaced by the chooser's own idea of
   * the list.
   */
  it("stores the fleet selection without disturbing the rows", () => {
    const row = deck();
    const { onSave } = renderPanel({ endpoints: { remote: [row], selection: row.id } });

    fireEvent.click(screen.getByTestId("deck-choice-all").querySelector("input")!);

    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.selection).toBe("all");
    expect(saved.endpoints?.remote).toEqual([row]);
  });

  /**
   * Scenario: two decks are configured and the second is selected; click the
   * first. The selection moves and both rows survive.
   */
  it("selects a stored deck without disturbing the others", () => {
    const first = deck({ id: "deck0000000000aa", host: "build-box" });
    const second = deck({ id: "deck0000000000bb", host: "ci-box" });
    const { onSave } = renderPanel({
      endpoints: { remote: [first, second], selection: second.id },
    });

    expect(screen.getByTestId("deck-choice-deck0000000000bb").querySelector("input")).toBeChecked();
    fireEvent.click(screen.getByTestId("deck-choice-deck0000000000aa").querySelector("input")!);

    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.selection).toBe(first.id);
    expect(saved.endpoints?.remote.map((row) => row.id)).toEqual([first.id, second.id]);
  });

  /**
   * Scenario: remove the daemon currently in use. The row goes and the selection
   * falls back to the local deck — the app always has a daemon, and picking a
   * different remote one on the user's behalf is a decision they did not make.
   */
  it("removes a daemon and falls back to local when it was the one in use", () => {
    const row = deck();
    const { onSave } = renderPanel({ endpoints: { remote: [row], selection: row.id } });

    fireEvent.click(screen.getByTestId(`remove-deck-${row.id}`));

    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote).toEqual([]);
    expect(saved.endpoints?.selection).toBe("local");
  });

  /// Scenario: A named deck is listed under its CLI name with the address beside it, while a legacy name falls back to the address.
  it("shows a deck name and its address together in settings", () => {
    const named = { ...deck({ user: "deploy", port: 2222 }), name: "production" };
    const legacy = { ...deck({ id: "deck0000000000bb", host: "ci-box" }), name: null };
    renderPanel({
      endpoints: {
        remote: [named, legacy],
        selection: "local",
      },
    });
    const namedChoice = screen.getByTestId("deck-choice-deck0000000000aa");
    expect(namedChoice).toHaveTextContent("production");
    expect(namedChoice).toHaveTextContent("deploy@build-box:2222");
    expect(screen.getByTestId("deck-choice-deck0000000000bb")).toHaveTextContent("ci-box");
  });

  /// Scenario: Renaming a selected deck updates its visible name without moving the selection or rewriting its address.
  it("renames a stored deck by id and keeps it selected", async () => {
    const row = { ...deck(), name: "build" };
    const changed = { ...row, name: "production" };
    const next = { ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [changed], selection: row.id } };
    const renameDeck = vi.fn(async () => next);
    const { onSave, update } = renderPanel({ endpoints: { remote: [row], selection: row.id } }, { renameDeck });

    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "production" } });
    fireEvent.click(screen.getByTestId("rename-deck"));
    await waitFor(() => expect(renameDeck).toHaveBeenCalledWith(row.id, "production"));
    update(next);

    expect(screen.getByTestId(`deck-choice-${row.id}`)).toHaveTextContent("production");
    expect(screen.getByTestId(`deck-choice-${row.id}`).querySelector("input")).toBeChecked();
    expect(onSave).not.toHaveBeenCalled();
  });

  /// Scenario: A name refused for a selected deck shows the shared validation message before Rename can be pressed.
  it("pre-validates a rename with the selected deck id", async () => {
    const row = { ...deck(), name: "build" };
    const refusal = "A daemon named 'taken' already exists.";
    const checkDeckName = vi.fn(async () => refusal);
    const renameDeck = vi.fn(async () => DEFAULT_DESKTOP_SETTINGS);
    renderPanel({ endpoints: { remote: [row], selection: row.id } }, { checkDeckName, renameDeck });

    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "taken" } });

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(refusal));
    expect(checkDeckName).toHaveBeenCalledWith("taken", row.id);
    expect(screen.getByTestId("rename-deck")).toBeDisabled();
    expect(renameDeck).not.toHaveBeenCalled();
  });

  /// Scenario: A refused rename shows the bridge's exact sentence and leaves the stored deck selected.
  it("shows a rename refusal without changing the selected deck", async () => {
    const row = { ...deck(), name: "build" };
    const renameDeck = vi.fn(async (): Promise<DesktopSettingsDto> => { throw "A daemon named 'taken' already exists."; });
    const { onSave } = renderPanel({ endpoints: { remote: [row], selection: row.id } }, { renameDeck });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "taken" } });
    fireEvent.click(screen.getByTestId("rename-deck"));

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("A daemon named 'taken' already exists."));
    expect(screen.getByTestId(`deck-choice-${row.id}`).querySelector("input")).toBeChecked();
    expect(onSave).not.toHaveBeenCalled();
  });

  /// Scenario: A rename refuses a stale row, explains the refusal, and the panel shows the deck list returned from disk.
  it("shows a stale rename refusal beside the disk deck list", async () => {
    const row = deck({ name: "build" });
    const replacement = deck({ host: "other-host", name: "other" });
    const disk = { ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [replacement], selection: row.id } };
    const renameDeck = vi.fn(async (): Promise<DesktopSettingsDto> => {
      throw new Error("That daemon changed since this window loaded it.");
    });
    const { update } = renderPanel({ endpoints: { remote: [row], selection: row.id } }, { renameDeck });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "production" } });
    fireEvent.click(screen.getByTestId("rename-deck"));
    await waitFor(() => expect(document.querySelector("p.settings-hint[role=alert]")).toHaveTextContent("That daemon changed since this window loaded it."));
    update(disk);

    expect(screen.getByLabelText("Host")).toHaveValue("other-host");
    expect(screen.getByLabelText("Daemon name")).toHaveValue("other");
    expect(screen.getByTestId(`deck-choice-${row.id}`)).toHaveTextContent("other");
  });

  /// Scenario: A deck removed in a terminal is renamed from the window; the removed row leaves the list and the panel says the deck no longer exists.
  it("says a renamed deck no longer exists once the disk list drops it", async () => {
    const row = deck({ name: "build" });
    const other = deck({ id: "deck0000000000bb", host: "ci-box", name: "ci" });
    const disk = { ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [other], selection: "local" } };
    const renameDeck = vi.fn(async (): Promise<DesktopSettingsDto> => {
      throw new Error("That daemon is no longer listed.");
    });
    const { update } = renderPanel({ endpoints: { remote: [row, other], selection: row.id } }, { renameDeck });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "production" } });
    fireEvent.click(screen.getByTestId("rename-deck"));
    await waitFor(() => expect(renameDeck).toHaveBeenCalled());
    update(disk);

    expect(screen.queryByTestId(`deck-choice-${row.id}`)).toBeNull();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("That daemon is no longer listed."));
    // Choosing another deck retires the sentence: it was about the row that went.
    fireEvent.click(screen.getByTestId(`deck-choice-${other.id}`).querySelector("input")!);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  /// Scenario: The user selects deck A, but that save fails, and renames A while the failed selection is still on screen. A deck list from disk then puts the selection back on This machine, so A's name field leaves the screen, and the rename is refused too. The panel says why the rename failed above the form, even though A is still listed, until the user chooses a deck (auditor review R25, PR #2676).
  it("desktop/add-deck/009: a refused rename stays visible when a deck list from disk deselects its deck", async () => {
    const row = deck({ name: "build" });
    const refusal = "A daemon named 'taken' already exists.";
    const answer = deferred<void>();
    const renameDeck = vi.fn(async (): Promise<DesktopSettingsDto> => {
      await answer.promise;
      throw new Error(refusal);
    });
    const { update } = renderPanel({ endpoints: { remote: [row], selection: "local" } }, { renameDeck });

    // The selection, shown before its save settles.
    fireEvent.click(screen.getByTestId(`deck-choice-${row.id}`).querySelector("input")!);
    update({ ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [row], selection: row.id } });
    fireEvent.change(screen.getByLabelText("Daemon name"), { target: { value: "taken" } });
    fireEvent.click(screen.getByTestId("rename-deck"));
    await waitFor(() => expect(renameDeck).toHaveBeenCalledWith(row.id, "taken"));

    // The selection save failed, and the deck list from disk selects This machine.
    update({ ...DEFAULT_DESKTOP_SETTINGS, endpoints: { remote: [row], selection: "local" } });
    await act(async () => { answer.resolve(); });

    expect(screen.queryByLabelText("Daemon name")).toBeNull();
    expect(screen.getByTestId(`deck-choice-${row.id}`)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(refusal));
    // Choosing a deck is the deliberate action that retires it.
    fireEvent.click(screen.getByTestId(`deck-choice-${row.id}`).querySelector("input")!);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  /**
   * Scenario: a settings document supplies a host carrying a right-to-left
   * override. The label renders without it, so the character cannot reorder the
   * text around the daemon's name.
   */
  it("strips a bidi override from a daemon label", () => {
    renderPanel({
      endpoints: { remote: [deck({ host: "build‮box" })], selection: "local" },
    });
    const label = screen.getByTestId("deck-choice-deck0000000000aa").textContent ?? "";
    expect(label).toContain("buildbox");
    expect(label).not.toContain("‮");
  });

  /**
   * Scenario: edit the chosen deck's host. Only that row changes, and the rest
   * of the section — the other row, the selection — is carried through.
   */
  it("edits only the chosen deck", () => {
    const first = deck({ id: "deck0000000000aa" });
    const second = deck({ id: "deck0000000000bb", host: "ci-box" });
    const { onSave } = renderPanel({
      endpoints: { remote: [first, second], selection: first.id },
    });

    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "new-box" } });

    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote[0].host).toBe("new-box");
    expect(saved.endpoints?.remote[1]).toEqual(second);
    expect(saved.endpoints?.selection).toBe(first.id);
  });

  /**
   * Scenario: type a host ssh could not be handed safely. The panel says so
   * where the user is typing rather than letting the save come back with a
   * serde message it cannot explain, and Test connection is unavailable while
   * the row is unusable.
   */
  it("names what is wrong with a field and refuses to test an unusable row", () => {
    const testEndpoint = vi.fn(async () => report());
    renderPanel(
      { endpoints: { remote: [deck({ host: "build box" })], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    expect(screen.getByLabelText("Host")).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByTestId("test-connection")).toBeDisabled();
  });

  /**
   * Scenario: press Test connection against a daemon nothing answers on. The
   * panel reports the state and the reason **in place** — the section it is
   * in is still there, the daemon list is still there, and the fields are still
   * editable. A screen that blanked would be the one thing a user cannot
   * recover from without restarting the app.
   */
  it("shows an unreachable deck's state without blanking the panel", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        state: "host_key_unverified",
        ok: false,
        message: "This machine has not verified build-box's host key.",
        remedy: "ssh -J bastion -p 2222 deploy@build-box",
        detail: "Host key verification failed.",
      }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result")).toHaveAttribute("data-state", "host_key_unverified");
    expect(screen.getByTestId("deck-result-message")).toHaveTextContent("has not verified");
    expect(screen.getByTestId("deck-result-remedy")).toHaveTextContent("ssh -J bastion -p 2222 deploy@build-box");
    // Still a panel, not a replacement screen.
    expect(screen.getByTestId("deck-choices")).toBeInTheDocument();
    expect(screen.getByLabelText("Host")).toHaveValue("build-box");
  });

  /**
   * Scenario: a probe discovers the remote deck's socket path. The panel writes
   * it into the row, so the next connection needs no probe — the write-back M6
   * left to M10, made on this side because `useDesktopSettings` already
   * serialises the document's read-modify-write and a second writer in Rust
   * would be a race created on purpose.
   */
  it("writes a discovered socket path back into the row", async () => {
    const testEndpoint = vi.fn(async () =>
      report({ discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }),
    );
    const { onSave } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote[0].socket).toBe("/run/user/1000/dot-agent-deck-attach.sock");
  });

  /**
   * Scenario (PRD #2829): the daemon was added by hand with a Unix socket, and
   * Test connection finds out that its host is Windows. The panel records the
   * platform and the binary found there, and drops the socket that cannot be
   * right, so the app connects the way a Windows host needs.
   */
  it("records what a probe learned about a Windows host", async () => {
    const windowsBinary = "C:\\Tools\\dot-agent-deck.exe";
    const testEndpoint = vi.fn(async () => report({ platform: "windows-amd64", windowsBinary }));
    const { onSave } = renderPanel(
      { endpoints: { remote: [deck({ socket: "/run/deck.sock" })], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const [row] = (onSave.mock.calls[0][0] as DesktopSettingsDto).endpoints?.remote ?? [];
    expect(row).toMatchObject({ platform: "windows-amd64", windows_binary: windowsBinary });
    expect(row.socket).toBeUndefined();
  });

  /**
   * Scenario (issue #2663): Test connection discovers a socket and a daemon
   * answers there with a version this app will not connect to. The report
   * carries the socket, since a daemon answered whatever its verdict, and the
   * panel saves it even though the deck is not usable yet.
   */
  it("saves a discovered socket a daemon answered at, whatever the verdict", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        state: "contract_differs",
        ok: false,
        message: "build-box answered, but it is a different version from this app.",
        discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock",
      }),
    );
    const { onSave } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote[0].socket).toBe("/run/user/1000/dot-agent-deck-attach.sock");
  });

  /**
   * Scenario (issue #2663): Test connection discovers a socket path but no
   * daemon answers there — discovery can print a computed path nothing
   * listens on. The report hands no socket back, and the panel saves
   * nothing, so the row stays unconfigured for the next test.
   */
  it("saves no socket when no daemon answered at the discovered path", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        state: "deck_not_answering",
        ok: false,
        message: "No daemon answered at build-box.",
      }),
    );
    const { onSave } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result")).toHaveAttribute("data-state", "deck_not_answering"));
    expect(onSave).not.toHaveBeenCalled();
  });

  /**
   * Scenario: a probe is running — ssh takes seconds — and the deck is renamed
   * while it runs. When the probe's socket
   * write-back lands it must build on the document as it is NOW, not on the one
   * the click closed over (PRD #741, Greptile P1 on #1035): spreading the
   * captured copy silently reverted every edit made during the probe.
   */
  it("writes a discovered socket back onto the document as it is when the probe lands", async () => {
    let settle: (value: EndpointTestReportDto) => void = () => {};
    const testEndpoint = vi.fn(
      () => new Promise<EndpointTestReportDto>((resolve) => { settle = resolve; }),
    );
    const { onSave, settings, update } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));
    await waitFor(() => expect(testEndpoint).toHaveBeenCalled());
    // The rename lands while ssh is still out there.
    const edited: DesktopSettingsDto = {
      ...settings,
      endpoints: { remote: [deck({ name: "renamed" })], selection: "deck0000000000aa" },
    };
    update(edited);
    settle(report({ discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }));

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const saved = onSave.mock.calls[0][0] as DesktopSettingsDto;
    expect(saved.endpoints?.remote[0].socket).toBe("/run/user/1000/dot-agent-deck-attach.sock");
    expect(saved.endpoints?.remote[0].name).toBe("renamed");
    expect(await screen.findByTestId("deck-result")).toBeVisible();
  });

  /**
   * Scenario: the user points the deck at another machine, route or socket while
   * its probe is running. What the probe learned about the old one is not written
   * into the row, and its result is not shown as the row's.
   */
  it.each([
    ["host", { host: "other-box" }],
    ["port", { port: 2222 }],
    ["jump host", { jump: "bastion" }],
    ["socket", { socket: "/run/other.sock" }],
  ])("drops a result whose row has another %s by the time it lands", async (_, change) => {
    let settle: (value: EndpointTestReportDto) => void = () => {};
    const testEndpoint = vi.fn(
      () => new Promise<EndpointTestReportDto>((resolve) => { settle = resolve; }),
    );
    const { onSave, settings, update } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));
    await waitFor(() => expect(testEndpoint).toHaveBeenCalled());
    update({ ...settings, endpoints: { remote: [deck(change)], selection: "deck0000000000aa" } });
    settle(report({ platform: "windows-amd64", windowsBinary: "C:\\deck\\dot-agent-deck.exe", discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }));

    await waitFor(() => expect(screen.getByTestId("test-connection")).toHaveTextContent("Test connection"));
    expect(onSave).not.toHaveBeenCalled();
    expect(screen.queryByTestId("deck-result")).toBeNull();
  });

  /**
   * Scenario (PRD #2829): a daemon is typed in and tested before it is added.
   * The test is given the daemon as typed, its whole result is shown, a refusal
   * longer than a line included, and what it learned is in the daemon that is
   * then added. Another host typed afterwards takes the result away.
   */
  it("tests a daemon that is still being added, and shows all of the answer", async () => {
    const remedy = "Use this deck from Linux or macOS, or reach it without a jump host.";
    const detail = `${"this ssh route goes through a jump host. ".repeat(8)}${remedy}`;
    const testEndpoint = vi.fn(async () => report({ ok: false, state: "transport_failed", detail, platform: "windows-amd64", windowsBinary: "C:\\deck\\dot-agent-deck.exe" }));
    const { onSave } = renderPanel({ endpoints: { remote: [deck()], selection: "local" } }, { testEndpoint });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "new-box" } });
    fireEvent.click(screen.getByTestId("test-connection"));

    expect(await screen.findByTestId("deck-result-detail")).toHaveTextContent(remedy);
    const [asked, id] = testEndpoint.mock.calls[0] as unknown as [DesktopSettingsDto, string];
    expect(asked.endpoints?.remote.map((row) => row.host)).toEqual([deck().host, "new-box"]);
    expect(asked.endpoints?.remote[1].id).toBe(id);
    expect(onSave).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "other-box" } });
    expect(screen.queryByTestId("deck-result")).toBeNull();
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "new-box" } });
    await waitFor(() => expect(screen.getByTestId("save-new-deck")).toBeEnabled());
    fireEvent.click(screen.getByTestId("save-new-deck"));
    await waitFor(() => expect(onSave).toHaveBeenCalled());
    const saved = (onSave.mock.calls[0][0] as DesktopSettingsDto).endpoints?.remote.at(-1);
    expect(saved).toMatchObject({ host: "new-box", windows_binary: "C:\\deck\\dot-agent-deck.exe" });
  });

  /**
   * Scenario (PRD #2829): the user edits a stored daemon so that it is another
   * machine or login, or is reached through another jump host. What was learned
   * about the old one goes, so nothing of it is run or assumed on the new one. A
   * socket the user typed stays, and so does everything when only the key file
   * changes.
   */
  it("forgets what it knew of the host when the daemon is pointed elsewhere", () => {
    const socket = "\\\\.\\pipe\\mine";
    const learned = { platform: "windows-amd64", windows_binary: "C:\\deck.exe", binary: "/opt/homebrew/bin/dot-agent-deck" };
    const edit = (label: string, value: string) => {
      const { onSave } = renderPanel({ endpoints: { remote: [deck({ ...learned, socket })], selection: "deck0000000000aa" } });
      fireEvent.change(screen.getByLabelText(label), { target: { value } });
      cleanup();
      return (onSave.mock.calls[0][0] as DesktopSettingsDto).endpoints!.remote[0];
    };
    const forgotten = { platform: undefined, windows_binary: undefined, socket };
    expect(edit("Host", "new-box")).toMatchObject({ ...forgotten, host: "new-box", binary: undefined });
    expect(edit("User", "me")).toMatchObject({ ...forgotten, user: "me", binary: undefined });
    expect(edit("Port", "2222")).toMatchObject({ ...forgotten, port: 2222, binary: undefined });
    // The same machine by the deck list's rule, which keeps a Homebrew path.
    expect(edit("Jump host", "bastion")).toMatchObject({ ...forgotten, jump: "bastion", binary: learned.binary });
    expect(edit("Key file", "/k/id")).toMatchObject({ ...learned, socket });
  });

  /**
   * Scenario (PRD #2829): Test connection finds the socket of a daemon that is
   * still being added, and the user then types another host. The socket found on
   * the first host goes with it.
   */
  it("forgets a socket the test found when the host is edited afterwards", async () => {
    const socket = "/run/user/1000/deck.sock";
    renderPanel({}, { testEndpoint: vi.fn(async () => report({ discoveredSocket: socket })) });
    fireEvent.click(screen.getByTestId("add-deck"));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "new-box" } });
    fireEvent.click(screen.getByTestId("test-connection"));
    await waitFor(() => expect(screen.getByLabelText("Daemon socket")).toHaveValue(socket));
    fireEvent.change(screen.getByLabelText("Host"), { target: { value: "other-box" } });
    expect(screen.getByLabelText("Daemon socket")).toHaveValue("");
  });

  /**
   * Scenario: a result is on screen and the user then edits the deck's port. The
   * result goes, because nothing was tested there. A rename leaves it.
   */
  it("shows a result only while the row is the one that was tested", async () => {
    const { settings, update } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint: vi.fn(async () => report({})) },
    );
    fireEvent.click(screen.getByTestId("test-connection"));
    await screen.findByTestId("deck-result");
    const withRow = (row: ReturnType<typeof deck>) =>
      update({ ...settings, endpoints: { remote: [row], selection: "deck0000000000aa" } });
    withRow(deck({ name: "renamed" }));
    expect(screen.getByTestId("deck-result")).toBeVisible();
    withRow(deck({ name: "renamed", port: 2222 }));
    expect(screen.queryByTestId("deck-result")).toBeNull();
  });

  /**
   * Scenario: the user removes the daemon while its probe is still running. The
   * write-back must not resurrect it — a daemon that is no longer in the document
   * has no socket to learn (PRD #741, Greptile P1 on #1035).
   */
  it("does not resurrect a daemon removed while its probe was running", async () => {
    let settle: (value: EndpointTestReportDto) => void = () => {};
    const testEndpoint = vi.fn(
      () => new Promise<EndpointTestReportDto>((resolve) => { settle = resolve; }),
    );
    const { onSave, settings, update } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));
    await waitFor(() => expect(testEndpoint).toHaveBeenCalled());
    update({ ...settings, endpoints: { remote: [], selection: "local" } });
    settle(report({ discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }));

    await waitFor(() => expect(testEndpoint).toHaveBeenCalled());
    expect(onSave).not.toHaveBeenCalled();
  });

  /**
   * **PRD 742 M8's F3.** Scenario: a probe discovers a socket and the panel
   * writes it back. That write must go through the shared gate, like every
   * other write this panel makes.
   *
   * It did not. `runTest`'s write-back called `onSave` directly — because it
   * writes against `latest.current` (the document as of the newest render)
   * rather than the one its handler closed over, and `saveSection` closed over
   * `settings` — while three separate comments said every write in this panel
   * goes through `endpointSectionToSave`: the doc on `saveSection`, the doc on
   * the gate itself (which *named* this write-back among the sites it covers),
   * and the developer page, now `docs/develop/desktop-gui-remote-decks.md`.
   *
   * **What this proves:** that the claim is now true, at the one site that
   * falsified it.
   *
   * **What it does NOT prove, and this is why the test is shaped like this:**
   * that the gate changes the outcome here. It does not, and cannot — the gate
   * returns the section unchanged in every case that reaches it from this site,
   * because the `row && !row.socket` find-guard above the write only fires when
   * the row genuinely gains a socket it did not have. There is therefore **no
   * input that distinguishes the two implementations**, which is exactly how
   * three comments came to assert a coverage nothing checked. So the assertion
   * is on the call rather than on the output, and the implementation stays real
   * — the tests around this one do the behavioural work and are unaffected.
   *
   * What the routing buys is future-tense and structural: on an unreadable
   * `desktop.toml` the webview is handed a fabricated `{ remote: [] }`, and it
   * is now the gate rather than this one find-guard that refuses to merge that
   * over the rows still on disk. A probe write-back that filled in a port, a
   * user or a jump host — or one that upserted a row instead of patching one —
   * is covered without anyone having to notice that it needs to be.
   */
  it("routes the discovered-socket write-back through the shared write gate", async () => {
    const testEndpoint = vi.fn(async () =>
      report({ discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }),
    );
    const { onSave } = renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));
    await waitFor(() => expect(onSave).toHaveBeenCalled());

    expect(writeGate).toHaveBeenCalledTimes(1);
    const [received, next] = writeGate.mock.calls[0];
    // The document as of the newest render, not the one the click closed over —
    // both halves of the property in one call.
    expect(received).toEqual({ remote: [deck()], selection: "deck0000000000aa" });
    expect(next?.remote[0].socket).toBe("/run/user/1000/dot-agent-deck-attach.sock");
    // And the gate let it through, because it is a genuine change.
    expect(writeGate.mock.results[0].value).toBe(next);
  });

  /**
   * Scenario: the same probe against a row whose socket path the user typed.
   * Discovery does not overwrite it — a probe answers a question the user has
   * already answered, and silently replacing their value is the one thing a
   * write-back must not do.
   */
  it("never overwrites a socket path the user typed", async () => {
    const testEndpoint = vi.fn(async () =>
      report({ discoveredSocket: "/run/user/1000/dot-agent-deck-attach.sock" }),
    );
    const { onSave } = renderPanel(
      {
        endpoints: {
          remote: [deck({ socket: "/tmp/mine.sock" })],
          selection: "deck0000000000aa",
        },
      },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(testEndpoint).toHaveBeenCalled());
    expect(onSave).not.toHaveBeenCalled();
  });

  /**
   * Scenario: the probe resolved the user's ssh config and found forwards this
   * deck's tunnel will inherit. The panel lists them — the one place a user can
   * find out what their own ssh config is doing on their behalf, since the
   * tunnel carries them for its whole life and nothing else in the app says so.
   */
  it("discloses the forwards the tunnel will inherit", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        disclosureKnown: true,
        forwards: ["SOCKS proxy on this machine at 1080", "remote 9999 forwarded to localhost:22"],
      }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result-forwards")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result-forwards")).toHaveTextContent("SOCKS proxy on this machine at 1080");
    expect(screen.getByTestId("deck-result-forwards")).toHaveTextContent("remote 9999 forwarded to localhost:22");
  });

  /**
   * Scenario: the probe could not read the resolved configuration. The panel
   * SAYS it could not look, rather than rendering nothing — "I could not look"
   * and "there are none" are different claims, and a blank screen is how the
   * second one gets made by accident (PRD #741 final audit F1).
   */
  it("says it could not read the ssh config rather than showing nothing", async () => {
    const testEndpoint = vi.fn(async () =>
      report({ disclosureKnown: false, forwards: [], knownHosts: [] }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result-forwards-unknown")).toHaveTextContent(
      "could not read your resolved ssh config",
    );
    expect(screen.queryByTestId("deck-result-no-forwards")).toBeNull();
    expect(screen.queryByTestId("deck-result-forward-list")).toBeNull();
  });

  /**
   * Scenario: the probe read the config and it genuinely holds no forwards. The
   * panel says so in words, so that the silence a truncated or unreadable
   * resolution produces can never be mistaken for this answer.
   */
  it("says none inherited when it read the config and found none", async () => {
    const testEndpoint = vi.fn(async () =>
      report({ disclosureKnown: true, forwards: [], knownHosts: [] }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result-no-forwards")).toHaveTextContent("no forwards");
    expect(screen.queryByTestId("deck-result-forwards-unknown")).toBeNull();
  });

  /**
   * Scenario: a forward whose value `ssh -G` printed unquoted — a macOS home
   * directory with a space is enough — reaches the panel as an unreadable line
   * rather than being dropped in the parser. This is F1's whole point: the
   * tunnel carries that forward either way, so the screen must show it.
   */
  it("lists a forward whose endpoints could not be split", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        disclosureKnown: true,
        forwards: [
          "a local forward, which this build could not split into endpoints — ssh printed `/Users/First Last/db.sock /var/run/pg.sock`",
        ],
      }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result-forward-list")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result-forward-list")).toHaveTextContent("a local forward");
    expect(screen.getByTestId("deck-result-forward-list")).toHaveTextContent("/Users/First Last/db.sock");
    expect(screen.queryByTestId("deck-result-no-forwards")).toBeNull();
  });

  /**
   * Scenario: the resolved config redirects where host keys are checked. The
   * tunnel forces the host-key CHECK and inherits the TRUST ANCHOR, so a
   * `KnownHostsCommand` that answers with whatever key the server presents
   * satisfies the forced `yes` against any host — and this row is the only
   * place a user can see that their config chose one (PRD #741 final audit F2).
   */
  it("discloses where host keys are checked", async () => {
    const testEndpoint = vi.fn(async () =>
      report({
        disclosureKnown: true,
        forwards: [],
        knownHosts: [
          "host keys come from the command `/bin/inventory-keys %H`, not from a file",
          "your known-hosts file: /dev/null",
        ],
      }),
    );
    renderPanel(
      { endpoints: { remote: [deck()], selection: "deck0000000000aa" } },
      { testEndpoint },
    );

    fireEvent.click(screen.getByTestId("test-connection"));

    await waitFor(() => expect(screen.getByTestId("deck-result-known-hosts")).toBeInTheDocument());
    expect(screen.getByTestId("deck-result-known-hosts")).toHaveTextContent("/bin/inventory-keys %H");
    expect(screen.getByTestId("deck-result-known-hosts")).toHaveTextContent("/dev/null");
  });

  /**
   * Scenario: the panel is rendered where no bridge is mounted. There is no
   * Test connection button — a button that cannot do anything is worse than no
   * button, and the panel still adds, selects and removes.
   */
  it("hides Test connection where no bridge is mounted", () => {
    renderPanel({ endpoints: { remote: [deck()], selection: "deck0000000000aa" } });
    expect(screen.queryByTestId("test-connection")).toBeNull();
    expect(screen.getByTestId("deck-choices")).toBeInTheDocument();
  });

  /**
   * Scenario: a save failed. The change is still applied for this session, and
   * the panel says what that means rather than silently reverting.
   *
   * The lead-in moved into `useDesktopSettings` at issue #1072, because the same
   * prop now also carries "your settings file cannot be read" — so the panel
   * renders whatever it is handed and this passes the composed sentence.
   */
  it("says a failed save will not survive a restart", () => {
    renderPanel({}, { saveError: "This change is applied, but saving it failed, so it will not survive a restart. Permission denied" });
    expect(screen.getByRole("alert")).toHaveTextContent("will not survive a restart");
    expect(screen.getByRole("alert")).toHaveTextContent("Permission denied");
  });

  /**
   * Scenario (issue #1072): the document on disk cannot be read. The deck list
   * shown is this build's defaults, every save is refused so the user's decks
   * survive, and the panel says exactly that with no invented preamble.
   */
  it("renders an unreadable-document message verbatim", () => {
    renderPanel({}, { saveError: "The desktop settings file cannot be read: line 4, column 8 is not valid settings. This session is using default settings, and nothing will be saved over the file until it is fixed or removed." });
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("nothing will be saved over the file");
    expect(alert).not.toHaveTextContent("saving it failed");
  });
});

import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS } from "../lib/bridge";
import { SettingsBridgeProvider, type SettingsBridge } from "../lib/settingsBridge";
import { requestSubstrateTest } from "../lib/settingsRequests";
import { fixtureSubstrateApi, type SubstrateApi, type SubstrateDeckChoice } from "../lib/substrate";
import { SubstratePanel } from "./SubstratePanel";

const LOCAL: SubstrateDeckChoice = { id: "deck-local", label: "Local daemon" };
const BUILD: SubstrateDeckChoice = { id: "deck-build", label: "build-box" };

function bridge(api: SubstrateApi | undefined, decks: SubstrateDeckChoice[] = [LOCAL]): SettingsBridge {
  return {
    testEndpoint: vi.fn(),
    secretStatus: vi.fn(),
    storeSecret: vi.fn(),
    forgetSecret: vi.fn(),
    substrate: api,
    substrateDecks: decks,
  };
}

async function renderPanel(value: SettingsBridge) {
  await act(async () => {
    render(
      <SettingsBridgeProvider value={value}>
        <SubstratePanel settings={DEFAULT_DESKTOP_SETTINGS} onSave={vi.fn()} mode="live" />
      </SettingsBridgeProvider>,
    );
  });
}

const row = (key: string) => screen.getByTestId(`substrate-row-${key}`);

/** `name` pinned by digest, as the image setting requires. */
const pinned = (name: string) => `${name}@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455`;
const IMAGE = pinned("registry.example.test/agent");

describe("Settings → Substrate (PRD #2662)", () => {
  /** Scenario: the section reads the deck's settings and shows each row with its value and the TUI's source words, required ones marked. */
  it("shows each setting with its value and where it comes from", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));

    expect(screen.getByText("/home/dev/.config/dot-agent-deck/substrate.toml")).toBeVisible();
    for (const key of ["control_api", "router", "image"]) expect(row(key)).toHaveTextContent("unset, required");
    expect(row("size.memory")).toHaveTextContent("4Gi");
    expect(row("size.memory")).toHaveTextContent("default");
    expect(row("kubeconfig")).toHaveTextContent("decided when connecting");
  });

  /** Scenario: the user edits image, saves it, and the row says set; then an invalid memory size is refused with the deck's reason and nothing changes. */
  it("saves a value and shows the deck's refusal for a bad one", async () => {
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    await renderPanel(bridge(api));

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: IMAGE } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });

    expect(set).toHaveBeenCalledWith("deck-local", "image", IMAGE);
    expect(row("image")).toHaveTextContent(IMAGE);
    expect(within(row("image")).getByText("set", { exact: true })).toBeVisible();
    expect(screen.getByText("Saved image.")).toBeVisible();

    fireEvent.click(within(row("size.memory")).getByRole("button", { name: "Edit size.memory" }));
    fireEvent.change(screen.getByLabelText("New value for size.memory"), { target: { value: "lots" } });
    await act(async () => { fireEvent.click(within(row("size.memory")).getByRole("button", { name: "Save" })); });

    expect(within(row("size.memory")).getByRole("alert")).toHaveTextContent('size.memory was not saved: "lots" is not a size: give it as 4Gi, 512Mi, 20Gi or similar');
    // The refused edit stays open; Cancel leaves the stored value as it was.
    fireEvent.click(within(row("size.memory")).getByRole("button", { name: "Cancel" }));
    expect(row("size.memory")).toHaveTextContent("4Gi");
    expect(row("size.memory")).toHaveTextContent("default");
  });

  /** Scenario: the user presses Test connection and reads each piece in the CLI's marks, the remedy, and the verdict. */
  it("runs the connection check and shows its pieces", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });

    const report = screen.getByTestId("substrate-report");
    expect(within(report).getByTestId("substrate-piece-settings")).toHaveTextContent("[FAIL] Settings: Not set: control_api, router, image.");
    expect(within(report).getByTestId("substrate-piece-settings")).toHaveTextContent("→ Set each one with");
    expect(within(report).getByTestId("substrate-piece-cluster")).toHaveTextContent("[skip] Cluster:");
    expect(within(report).getByTestId("substrate-piece-router_scope")).toHaveTextContent("[note] Router identity's reach:");
    expect(report).toHaveTextContent("The deck cannot use Substrate yet: fix what failed above, then test again.");
  });

  /** Scenario: "test the Substrate connection" is said before the section shows; the check runs once the deck's settings are in. */
  it("runs a check asked for before it was on screen", async () => {
    const api = fixtureSubstrateApi();
    const test = vi.spyOn(api, "test");
    requestSubstrateTest();
    await renderPanel(bridge(api));
    await act(async () => {});

    expect(test).toHaveBeenCalledWith("deck-local");
    expect(screen.getByTestId("substrate-report")).toBeVisible();
  });

  /** Scenario: the deck's daemon predates the settings; the section says so instead of showing an empty form. */
  it("explains a daemon that is too old for Substrate", async () => {
    await renderPanel(bridge(fixtureSubstrateApi({ older: true })));

    expect(screen.getByTestId("substrate-older-daemon")).toHaveTextContent("daemon is too old for Substrate");
    expect(screen.queryByTestId("substrate-settings")).not.toBeInTheDocument();
  });

  /** Scenario: with two decks shown, choosing the other deck reads that deck's own settings. */
  it("reads the settings of the deck chosen", async () => {
    const api = fixtureSubstrateApi();
    const settings = vi.spyOn(api, "settings");
    await renderPanel(bridge(api, [LOCAL, BUILD]));
    await act(async () => { await api.set("deck-build", "image", pinned("img-build")); });

    await act(async () => { fireEvent.change(screen.getByLabelText("Deck"), { target: { value: "deck-build" } }); });

    expect(settings).toHaveBeenLastCalledWith("deck-build");
    expect(row("image")).toHaveTextContent(pinned("img-build"));
  });

  /** Scenario: the app lists the selected deck first; the panel opens on it, and a check asked for by voice runs on that deck, not on another one the app also shows. */
  it("opens on the first deck it is given and checks that one", async () => {
    const api = fixtureSubstrateApi();
    const settings = vi.spyOn(api, "settings");
    const test = vi.spyOn(api, "test");
    requestSubstrateTest();
    await renderPanel(bridge(api, [BUILD, LOCAL]));
    await act(async () => {});

    expect(settings).toHaveBeenCalledWith("deck-build");
    expect(settings).not.toHaveBeenCalledWith("deck-local");
    expect(screen.getByLabelText("Deck")).toHaveValue("deck-build");
    expect(test).toHaveBeenCalledWith("deck-build");
  });

  /** Scenario: the deck writes the new image but its answer misses the deadline; the panel says the save was not confirmed rather than refused, closes the edit and shows the value the deck has stored. */
  it("reports a save with no answer as unconfirmed and shows the stored value", async () => {
    // The deck: what it stores. The panel's api writes to it, but answers
    // the write as unconfirmed, as when the deck's answer is lost.
    const deck = fixtureSubstrateApi();
    const message = "image was not confirmed: the deck did not answer within 15s. It may or may not have been saved; the settings shown are read again from the deck.";
    const api: SubstrateApi = {
      settings: (deckId) => deck.settings(deckId),
      set: async (deckId, key, value) => {
        await deck.set(deckId, key, value);
        return { state: "unconfirmed", message };
      },
      test: (deckId) => deck.test(deckId),
    };
    const settings = vi.spyOn(api, "settings");
    await renderPanel(bridge(api));

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: IMAGE } });
    const reads = settings.mock.calls.length;
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });

    expect(screen.getByTestId("substrate-unconfirmed")).toHaveTextContent(message);
    expect(screen.queryByText(/was not saved/)).not.toBeInTheDocument();
    expect(screen.queryByLabelText("New value for image")).not.toBeInTheDocument();
    expect(settings.mock.calls.length).toBe(reads + 1);
    expect(row("image")).toHaveTextContent(IMAGE);
    expect(within(row("image")).getByText("set", { exact: true })).toBeVisible();
  });

  /** Scenario: Save is pressed and the daemon has not answered yet; Cancel and Escape do nothing, the edit stays open saving, and the daemon's answer closes it as saved. */
  it("cannot cancel an edit whose save was sent", async () => {
    const api = fixtureSubstrateApi();
    const real = api.set.bind(api);
    let release: () => void = () => {};
    vi.spyOn(api, "set").mockImplementationOnce(
      (deck, key, value) => new Promise((resolve) => { release = () => resolve(real(deck, key, value)); }),
    );
    await renderPanel(bridge(api));
    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: pinned("img-pending") } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });

    const cancel = within(row("image")).getByRole("button", { name: "Cancel" });
    expect(cancel).toBeDisabled();
    fireEvent.click(cancel);
    fireEvent.keyDown(screen.getByLabelText("New value for image"), { key: "Escape" });
    expect(screen.getByLabelText("New value for image")).toHaveValue(pinned("img-pending"));
    expect(within(row("image")).getByRole("button", { name: "Saving…" })).toBeDisabled();

    await act(async () => { release(); });
    await act(async () => {});

    expect(screen.queryByLabelText("New value for image")).not.toBeInTheDocument();
    expect(row("image")).toHaveTextContent(pinned("img-pending"));
    expect(screen.getByText("Saved image.")).toBeVisible();
  });

  /** Scenario: "test the Substrate connection" is said while the shown deck's daemon is too old; choosing another deck afterwards does not run that check on it. */
  it("drops a check asked for on a deck that cannot be checked", async () => {
    const api = fixtureSubstrateApi({ older: new Set(["deck-local"]) });
    const test = vi.spyOn(api, "test");
    requestSubstrateTest();
    await renderPanel(bridge(api, [LOCAL, BUILD]));
    await act(async () => {});
    expect(screen.getByTestId("substrate-older-daemon")).toBeVisible();

    await act(async () => { fireEvent.change(screen.getByLabelText("Deck"), { target: { value: "deck-build" } }); });

    expect(row("image")).toBeVisible();
    expect(test).not.toHaveBeenCalled();
    expect(screen.queryByTestId("substrate-report")).not.toBeInTheDocument();
  });

  /** Scenario: a check is asked for by voice while a setting's edit is open; cancelling the edit does not start it. */
  it("drops a check asked for while an edit is open", async () => {
    const api = fixtureSubstrateApi();
    const test = vi.spyOn(api, "test");
    await renderPanel(bridge(api));
    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));

    await act(async () => { requestSubstrateTest(); });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Cancel" })); });

    expect(test).not.toHaveBeenCalled();
  });

  /** Scenario: a check is asked for by voice while one is already running; only the running check happens, and no second one starts when it answers. */
  it("drops a check asked for while one is running", async () => {
    const api = fixtureSubstrateApi();
    const real = api.test.bind(api);
    let release: () => void = () => {};
    const test = vi.spyOn(api, "test").mockImplementationOnce(
      (deck) => new Promise((resolve) => { release = () => resolve(real(deck)); }),
    );
    await renderPanel(bridge(api));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });
    expect(test).toHaveBeenCalledTimes(1);

    await act(async () => { requestSubstrateTest(); });
    await act(async () => { release(); });
    await act(async () => {});

    expect(screen.getByTestId("substrate-report")).toBeVisible();
    expect(test).toHaveBeenCalledTimes(1);
  });

  /** Scenario: editing a setting shows its description under the field, as the TUI shows the selected setting's, without hovering. */
  it("shows the description of the setting being edited", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));
    expect(screen.queryByTestId("substrate-description")).not.toBeInTheDocument();

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));

    expect(within(row("image")).getByTestId("substrate-description")).toHaveTextContent("The container image an agent runs in by default, pinned by digest (name@sha256:…), as Substrate requires.");
    expect(screen.getByLabelText("New value for image")).toHaveAccessibleDescription("The container image an agent runs in by default, pinned by digest (name@sha256:…), as Substrate requires.");
  });

  /** Scenario: a window with no deck bridge says it cannot reach a deck rather than rendering controls that do nothing. */
  it("says so when no deck can be reached", async () => {
    await renderPanel(bridge(undefined));
    expect(screen.getByText("Substrate settings are read from a deck's daemon, which this window cannot reach.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Test connection" })).not.toBeInTheDocument();
  });
});

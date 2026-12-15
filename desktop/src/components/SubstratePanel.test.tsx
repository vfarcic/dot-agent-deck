import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS } from "../lib/bridge";
import { SettingsBridgeProvider, type SettingsBridge } from "../lib/settingsBridge";
import { requestSubstrateSleep, requestSubstrateTest } from "../lib/settingsRequests";
import { fixtureSubstrateApi, WITHHELD_VALUE, type SubstrateApi, type SubstrateDeckChoice } from "../lib/substrate";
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

    expect(within(row("size.memory")).getByRole("alert")).toHaveTextContent("size.memory was not saved: it is not a size: give it as 4Gi, 512Mi, 20Gi or similar");
    // MD1 fix round 3: the reason never repeats the value; the field still shows what was typed.
    expect(within(row("size.memory")).getByRole("alert")).not.toHaveTextContent("lots");
    expect(screen.getByLabelText("New value for size.memory")).toHaveValue("lots");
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

  /** Scenario: a daemon newer than the app sends two connection-check pieces the app reads as `unknown` (PRD #2662 M5a, review R13-3); both rows show, in order, and React reports no duplicate key. */
  it("shows two pieces it does not know without a key clash", async () => {
    const api = fixtureSubstrateApi();
    const unknown = (message: string) => ({ id: "unknown", label: "Other", mark: "note", state: "info" as const, message });
    vi.spyOn(api, "test").mockResolvedValue({
      state: "answered",
      answer: { ok: true, atespace: "dad-deck", pieces: [unknown("First later piece."), unknown("Second later piece.")], verdict: "The deck can reach Substrate." },
    });
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    await renderPanel(bridge(api));

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });

    const rows = within(screen.getByTestId("substrate-report")).getAllByTestId("substrate-piece-unknown");
    expect(rows.map((row) => row.textContent)).toEqual(["[note] Other: First later piece.", "[note] Other: Second later piece."]);
    expect(errors.mock.calls.flat().join(" ")).not.toMatch(/same key/);
    errors.mockRestore();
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

  /** Scenario: "let agents sleep after ten minutes" is said before the section shows (PRD #2662 M4, substrate/sleep/012); once the deck's settings are in, sleep_after is saved as 10m and the row says set. "Keep agents awake" saves off, and a value the deck refuses shows its reason on the row. */
  it("saves a sleep delay asked for by voice", async () => {
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    requestSubstrateSleep("10m");
    await renderPanel(bridge(api));
    await act(async () => {});

    expect(set).toHaveBeenCalledWith("deck-local", "sleep_after", "10m");
    expect(row("sleep_after")).toHaveTextContent("10m");
    expect(within(row("sleep_after")).getByText("set", { exact: true })).toBeVisible();
    expect(screen.getByText("Saved sleep_after.")).toBeVisible();

    await act(async () => { requestSubstrateSleep("off"); });
    expect(set).toHaveBeenLastCalledWith("deck-local", "sleep_after", "off");
    expect(row("sleep_after")).toHaveTextContent("off");

    await act(async () => { requestSubstrateSleep("10s"); });
    expect(within(row("sleep_after")).getByRole("alert")).toHaveTextContent("sleep_after was not saved: it is shorter than a minute");
  });

  /** Scenario: the deck withholds the saved image because it is not valid; the row shows the placeholder, and editing it starts from an empty field rather than the placeholder (MD1 fix round 3, R3-L5). */
  it("starts an edit of a withheld value empty", async () => {
    const api = fixtureSubstrateApi();
    const settings = api.settings.bind(api);
    api.settings = async (deckId: string) => {
      const reply = await settings(deckId);
      if (reply.state !== "answered") return reply;
      const entries = reply.answer.entries.map((e) => (e.key === "image" ? { ...e, value: WITHHELD_VALUE, source: "set" as const } : e));
      return { state: "answered", answer: { ...reply.answer, entries } };
    };
    await renderPanel(bridge(api));
    expect(row("image")).toHaveTextContent(WITHHELD_VALUE);
    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    expect(screen.getByLabelText("New value for image")).toHaveValue("");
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

  /** Scenario: a save's answer is lost, so the panel reads the settings again; before that reading answers, the user saves a newer image, which is confirmed. The late reading, older than the newer save, does not replace the value shown (PR #2732 review). */
  it("drops a reading after an unconfirmed save once a later save is shown", async () => {
    const deck = fixtureSubstrateApi();
    const NEWER = pinned("registry.example.test/newer");
    const message = "image was not confirmed: the deck did not answer within 15s. It may or may not have been saved; the settings shown are read again from the deck.";
    let releaseRead: () => void = () => {};
    let held = false;
    const api: SubstrateApi = {
      settings: async (deckId) => {
        // The reading after the lost answer: taken now, answered later.
        const snapshot = await deck.settings(deckId);
        if (!held) return snapshot;
        return new Promise((resolve) => { releaseRead = () => resolve(snapshot); });
      },
      set: async (deckId, key, value) => {
        const answer = await deck.set(deckId, key, value);
        if (value === IMAGE) {
          held = true;
          return { state: "unconfirmed", message };
        }
        return answer;
      },
      test: (deckId) => deck.test(deckId),
    };
    await renderPanel(bridge(api));

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: IMAGE } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });
    expect(screen.getByTestId("substrate-unconfirmed")).toHaveTextContent(message);

    held = false;
    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: NEWER } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });
    expect(row("image")).toHaveTextContent(NEWER);
    expect(screen.getByText("Saved image.")).toBeVisible();

    await act(async () => { releaseRead(); });
    await act(async () => {});

    expect(row("image")).toHaveTextContent(NEWER);
    expect(row("image")).not.toHaveTextContent(IMAGE);
    expect(screen.getByText("Saved image.")).toBeVisible();
  });

  /** Scenario: a save's answer is lost and the reading of the settings after it fails too; the panel says both, that the save may have been written and that the settings could not be read (PR #2732 review). */
  it("keeps an unconfirmed save in view when the reading after it fails", async () => {
    const deck = fixtureSubstrateApi();
    const message = "image was not confirmed: the connection broke. It may or may not have been saved; the settings shown are read again from the deck.";
    let lost = false;
    const api: SubstrateApi = {
      settings: async (deckId) => {
        if (lost) throw new Error("the deck did not answer GetSubstrateSettings within 15s");
        return deck.settings(deckId);
      },
      set: async (deckId, key, value) => {
        await deck.set(deckId, key, value);
        lost = true;
        return { state: "unconfirmed", message };
      },
      test: (deckId) => deck.test(deckId),
    };
    await renderPanel(bridge(api));

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: IMAGE } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });
    await act(async () => {});

    expect(screen.getByTestId("substrate-unconfirmed")).toHaveTextContent(message);
    expect(screen.getByText("The settings could not be read: the deck did not answer GetSubstrateSettings within 15s")).toBeVisible();
    expect(screen.queryByTestId("substrate-settings")).not.toBeInTheDocument();
  });

  /** Scenario: the save never leaves the app (the deck could not be reached); the panel says it was not sent and keeps the edit open with the typed value, to save again (PR #2732 review). */
  it("keeps the edit open when a save was not sent", async () => {
    const deck = fixtureSubstrateApi();
    const api: SubstrateApi = {
      settings: (deckId) => deck.settings(deckId),
      set: async () => {
        throw new Error("it was not sent to the deck (the deck did not answer within 15s). The edit is still open: save it again.");
      },
      test: (deckId) => deck.test(deckId),
    };
    await renderPanel(bridge(api));

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));
    fireEvent.change(screen.getByLabelText("New value for image"), { target: { value: IMAGE } });
    await act(async () => { fireEvent.click(within(row("image")).getByRole("button", { name: "Save" })); });

    expect(within(row("image")).getByRole("alert")).toHaveTextContent("image was not saved: it was not sent to the deck (the deck did not answer within 15s). The edit is still open: save it again.");
    expect(screen.getByLabelText("New value for image")).toHaveValue(IMAGE);
    expect(within(row("image")).getByRole("button", { name: "Save" })).toBeEnabled();
    expect(screen.queryByTestId("substrate-unconfirmed")).not.toBeInTheDocument();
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

describe("Settings → Substrate → Set up Substrate… (PRD #2662 M5c)", () => {
  /** Scenario: with two decks listed and build-box chosen, press Set up Substrate…. The guide opens on build-box at its first step; on Leave the section reads build-box's settings again and shows what the guide saved. */
  it("substrate/setup/002: opens the guide on the deck the section shows", async () => {
    const api = fixtureSubstrateApi();
    await renderPanel(bridge(api, [LOCAL, BUILD]));
    await act(async () => {
      fireEvent.change(screen.getByRole("combobox", { name: /Deck/ }), { target: { value: BUILD.id } });
    });
    fireEvent.click(await screen.findByRole("button", { name: "Set up Substrate…" }));
    const guide = await screen.findByRole("dialog", { name: "Set up Substrate on build-box" });
    expect(await within(guide).findByText("Cluster", { exact: true })).toBeVisible();
    await act(async () => {
      await api.set(BUILD.id, "atespace", "guided-atespace");
    });
    fireEvent.click(within(guide).getByRole("button", { name: "Leave" }));
    expect(await screen.findByText("guided-atespace")).toBeVisible();
    expect(screen.queryByRole("dialog", { name: /Set up Substrate/ })).toBeNull();
  });
});

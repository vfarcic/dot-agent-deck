import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { DEFAULT_DESKTOP_SETTINGS } from "../lib/bridge";
import { SettingsBridgeProvider, type SettingsBridge } from "../lib/settingsBridge";
import { fixtureSubstrateApi, normalizeSettingsView, ONLY_IN_A_CLUSTER, WITHHELD_VALUE, type SubstrateApi, type SubstrateDeckChoice } from "../lib/substrate";
import { CLUSTER_SETUP_WORDS } from "../lib/clusterSetup";
import { AddDeckOpener } from "./AddDeck";
import { ClusterManageOpener, type ClusterManageOpening } from "./ClusterManageDialog";
import { SubstratePanel } from "./SubstratePanel";

const LOCAL: SubstrateDeckChoice = { id: "deck-local", label: "Local daemon" };
const BUILD: SubstrateDeckChoice = { id: "deck-build", label: "build-box" };

function bridge(api: SubstrateApi | undefined, decks: SubstrateDeckChoice[] = [LOCAL]): SettingsBridge {
  return {
    testEndpoint: vi.fn(),
    substrate: api,
    substrateDecks: decks,
  };
}

/** `api`, with the decks in `outside` answering as one that is not in a cluster. */
function outsideACluster(api: SubstrateApi, outside: string[]): SubstrateApi {
  const settings = api.settings.bind(api);
  return { ...api, settings: async (deckId) => (outside.includes(deckId) ? { state: "unsupported", message: ONLY_IN_A_CLUSTER } : settings(deckId)) };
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
  /** Scenario: the section reads the deck's settings and shows each row with its value and the TUI's source words: the image unset, the size the installation's default; the ones the installation fixed, its agent image among them, have no Edit button, only Change install settings (PRD #2662 M9d). */
  it("shows each setting with its value and where it comes from", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));

    expect(screen.getByText("/home/dev/.config/dot-agent-deck/substrate.toml")).toBeVisible();
    expect(row("image")).toHaveTextContent("unset");
    expect(row("image")).not.toHaveTextContent("required");
    expect(row("size.memory")).toHaveTextContent("4Gi");
    expect(row("size.memory")).toHaveTextContent("default");
    for (const key of ["control_api", "router", "atespace", "agent_image"]) {
      expect(row(key)).toHaveTextContent("set at install");
      expect(within(row(key)).queryByRole("button", { name: /^Edit / })).not.toBeInTheDocument();
      expect(within(row(key)).getByRole("button", { name: `Change install settings: ${key}` })).toBeEnabled();
    }
  });

  /** Scenario: the deck was installed with an Anthropic key and a git token; the section lists each with its Secret and what it is sent to, marked set at install, with no Edit button but Change install settings, and a deck installed with none says so. */
  it("lists the credentials the deck was installed with, read-only", async () => {
    const api = fixtureSubstrateApi();
    await renderPanel(bridge(api));
    for (const [key, secret, sentTo] of [
      ["credentials.anthropic", "agent-secrets/anthropic/api-key", "sent only to api.anthropic.com"],
      ["credentials.git:github.com", "agent-secrets/github", "its key basic is sent only to github.com"],
      ["credentials.custom:openrouter.ai", "agent-secrets/openrouter/api-key,env=OPENROUTER_API_KEY", "sent only to openrouter.ai in the header authorization"],
    ] as const) {
      expect(row(key)).toHaveTextContent(secret);
      expect(row(key)).toHaveTextContent("set at install");
      expect(row(key)).toHaveTextContent(sentTo);
      expect(within(row(key)).queryByRole("button", { name: /^Edit / })).not.toBeInTheDocument();
      expect(within(row(key)).getByRole("button", { name: `Change install settings: ${key}` })).toBeEnabled();
    }
    for (const key of ["credentials", "credentials.anthropic", "credentials.git:github.com", "credentials.custom:openrouter.ai"]) {
      await expect(api.set("deck-local", key, "other/anthropic/api-key")).rejects.toThrow(key);
    }
  });

  /** Scenario: an agent ended while the deck could not record it, so its sandbox was kept: the section shows the deck's problem line naming the agent, the sandbox, why, and to close the agent, as the TUI's Substrate connection form does. */
  it("PRD #2662 M9a: shows a kept sandbox's problem line", async () => {
    const api = fixtureSubstrateApi();
    const settings = api.settings.bind(api);
    const kept = "agent 3 ended, but the sandbox deck-1-p-3 was kept: the deck could not record that it is closing (Permission denied (os error 13)). Close the agent to delete it.";
    const withProblem: SubstrateApi = {
      ...api,
      settings: async (deckId) => {
        const read = await settings(deckId);
        return read.state === "answered" ? { ...read, answer: { ...read.answer, problems: [kept] } } : read;
      },
    };
    await renderPanel(bridge(withProblem));

    expect(screen.getByText(`Problem: ${kept}`)).toBeVisible();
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

  /** Scenario: the user presses Test connection on a deck whose router answers 502 and reads each piece in the CLI's marks, the failed piece's remedy, and the verdict. */
  it("runs the connection check and shows its pieces", async () => {
    await renderPanel(bridge(fixtureSubstrateApi({ checkReport: "router-fail" })));

    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });

    const report = screen.getByTestId("substrate-report");
    expect(within(report).getByTestId("substrate-piece-settings")).toHaveTextContent("[ok ] Settings: Every setting is valid.");
    expect(within(report).getByTestId("substrate-piece-control_api")).toHaveTextContent("[ok ] Control API:");
    expect(within(report).getByTestId("substrate-piece-router")).toHaveTextContent("[FAIL] Router:");
    expect(within(report).getByTestId("substrate-piece-router")).toHaveTextContent("→ Check that the address the deck was installed with");
    expect(within(report).getByTestId("substrate-piece-router_scope")).toHaveTextContent("[note] Router identity's reach:");
    expect(report).toHaveTextContent("The deck cannot use Substrate yet: fix what failed above, then test again.");
  });

  /** Scenario: a check whose report carries a `[warn]` piece, such as the cluster's certificate, draws its mark in amber, the colour the app's other warnings use, and not in the red of a piece that failed (PRD #2662 M9b), as the TUI draws it in its warning yellow. */
  it("draws a warning's mark in the app's warning colour", () => {
    const css = readFileSync(resolve("src/styles.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const rules = css.split("}").filter((rule) => rule.includes(".substrate-report") && rule.includes(".is-warn"));
    expect(rules).toHaveLength(1);
    expect(rules[0]).toMatch(/\.substrate-mark\s*\{\s*color:\s*var\(--amber-ink\)/);
    expect(css).toMatch(/\.host-button-warn\s*\{[^}]*color:\s*var\(--amber-ink\)/);
  });

  /** Scenario: the user presses Test connection on the fixture deck, where every piece passes, and reads that the deck can reach Substrate. */
  it("says the deck can reach Substrate when every piece passes", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });
    const report = screen.getByTestId("substrate-report");
    expect(within(report).getByTestId("substrate-piece-settings")).toHaveTextContent("[ok ] Settings: Every setting is valid.");
    expect(report).toHaveTextContent("The deck can reach Substrate.");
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

  /** Scenario: the deck answers that it is not one in a cluster; the section says so instead of showing an empty form. */
  it("says so when the deck is not in a cluster", async () => {
    await renderPanel(bridge(outsideACluster(fixtureSubstrateApi(), ["deck-local"])));

    expect(screen.getByTestId("substrate-unsupported")).toHaveTextContent(ONLY_IN_A_CLUSTER);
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

  /** Scenario: the app lists the selected deck first; the panel opens on it, and Test connection runs the check on that deck, not on another one the app also shows. */
  it("opens on the first deck it is given and checks that one", async () => {
    const api = fixtureSubstrateApi();
    const settings = vi.spyOn(api, "settings");
    const test = vi.spyOn(api, "test");
    await renderPanel(bridge(api, [BUILD, LOCAL]));
    await act(async () => {});
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Test connection" })); });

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

  /** Scenario: editing a setting shows its description under the field, as the TUI shows the selected setting's, without hovering. */
  it("shows the description of the setting being edited", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));
    expect(screen.queryByTestId("substrate-description")).not.toBeInTheDocument();

    fireEvent.click(within(row("image")).getByRole("button", { name: "Edit image" }));

    expect(within(row("image")).getByTestId("substrate-description")).toHaveTextContent("A project's own container image for this deck's agents, in place of agent_image, pinned by digest (name@sha256:…), as Substrate requires.");
    expect(screen.getByLabelText("New value for image")).toHaveAccessibleDescription("A project's own container image for this deck's agents, in place of agent_image, pinned by digest (name@sha256:…), as Substrate requires.");
  });

  /** Scenario: press Change install settings on agent_image, a setting the installation fixed: the view lists what the install fixed, read-only, then Agent size with the agents' CPU and memory; a memory typed there is saved to the deck at once and shown; Back returns to the whole list. */
  it("desktop/cluster-setup/004: Change install settings shows the fixed values read-only and saves the size at once", async () => {
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    await renderPanel(bridge(api));
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: agent_image" }));
    const view = screen.getByTestId("substrate-install-settings");
    expect(view).toHaveTextContent(CLUSTER_SETUP_WORDS.installSettingsLead);
    const fixed = within(view).getByTestId("substrate-install-fixed");
    for (const key of ["control_api", "router", "atespace", "agent_image"]) {
      expect(within(fixed).getByTestId(`substrate-install-row-${key}`)).toHaveTextContent("set at install");
    }
    expect(within(fixed).queryAllByRole("button")).toHaveLength(0);
    expect(within(view).getByRole("heading", { name: "Agent size" })).toBeVisible();
    fireEvent.click(within(view).getByRole("button", { name: "Edit size.memory" }));
    fireEvent.change(screen.getByLabelText("New value for size.memory"), { target: { value: "16Gi" } });
    await act(async () => { fireEvent.click(within(view).getByRole("button", { name: "Save" })); });
    await act(async () => {});
    expect(set).toHaveBeenCalledWith("deck-local", "size.memory", "16Gi");
    expect(row("size.memory")).toHaveTextContent("16Gi");
    fireEvent.click(screen.getByTestId("substrate-install-back"));
    expect(screen.queryByTestId("substrate-install-settings")).not.toBeInTheDocument();
    expect(row("image")).toBeVisible();
  });

  /** Scenario: in Change install settings, Ask an agent opens Add a deck on the cluster choice with the sentence that says what to tell the agent; in a window with no Add a deck around it, it shows the command to run on this computer instead, as the TUI does. */
  it("desktop/cluster-setup/004: Ask an agent opens Add a deck on the cluster, or shows the command", async () => {
    const opener = vi.fn();
    await act(async () => {
      render(
        <AddDeckOpener.Provider value={opener}>
          <SettingsBridgeProvider value={bridge(fixtureSubstrateApi())}>
            <SubstratePanel settings={DEFAULT_DESKTOP_SETTINGS} onSave={vi.fn()} mode="live" />
          </SettingsBridgeProvider>
        </AddDeckOpener.Provider>,
      );
    });
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: router" }));
    fireEvent.click(screen.getByRole("button", { name: "Ask an agent" }));
    expect(opener).toHaveBeenCalledWith({ where: "cluster", intro: CLUSTER_SETUP_WORDS.askAgentHere });
  });

  /** Scenario: in Change install settings, press a, as a in the TUI's Change install settings: Add a deck opens on the cluster choice with what to tell the agent; a typed into the size field is only typing. */
  it("desktop/cluster-setup/010: a asks an agent from Change install settings, as in the TUI", async () => {
    const opener = vi.fn();
    await act(async () => {
      render(
        <AddDeckOpener.Provider value={opener}>
          <SettingsBridgeProvider value={bridge(fixtureSubstrateApi())}>
            <SubstratePanel settings={DEFAULT_DESKTOP_SETTINGS} onSave={vi.fn()} mode="live" />
          </SettingsBridgeProvider>
        </AddDeckOpener.Provider>,
      );
    });
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: router" }));
    const view = screen.getByTestId("substrate-install-settings");
    const field = view.querySelector("input");
    if (field) {
      fireEvent.keyDown(field, { key: "a" });
      expect(opener).not.toHaveBeenCalled();
    }
    fireEvent.keyDown(screen.getByTestId("substrate-install-back"), { key: "a" });
    expect(opener).toHaveBeenCalledWith({ where: "cluster", intro: CLUSTER_SETUP_WORDS.askAgentHere });
  });

  /** Scenario: in Change install settings, press Change credentials, then c: each opens the credentials list with the deck's own rows; after it is applied, the settings are read again. */
  it("desktop/cluster-setup/015: Change credentials opens the deck's list from Change install settings", async () => {
    const opener = vi.fn<(opening: ClusterManageOpening) => void>();
    const api = fixtureSubstrateApi();
    const settings = vi.spyOn(api, "settings");
    await act(async () => {
      render(
        <ClusterManageOpener.Provider value={opener}>
          <SettingsBridgeProvider value={bridge(api)}>
            <SubstratePanel settings={DEFAULT_DESKTOP_SETTINGS} onSave={vi.fn()} mode="live" />
          </SettingsBridgeProvider>
        </ClusterManageOpener.Provider>,
      );
    });
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: router" }));
    fireEvent.click(screen.getByRole("button", { name: CLUSTER_SETUP_WORDS.changeCredentials }));
    const rows = [{ purpose: "anthropic", secret: "agent-secrets/anthropic/api-key" }, { purpose: "git:github.com", secret: "agent-secrets/github" }, { purpose: "custom:openrouter.ai", secret: "agent-secrets/openrouter/api-key,env=OPENROUTER_API_KEY" }];
    expect(opener.mock.calls[0][0].request).toEqual({ kind: "credentials", selection: "deck-local", rows });
    fireEvent.keyDown(screen.getByTestId("substrate-install-back"), { key: "c" });
    expect(opener).toHaveBeenCalledTimes(2);
    expect(settings).toHaveBeenCalledTimes(1);
    await act(async () => opener.mock.calls[0][0].onDone?.({ ok: true, forgotten: false, lines: [] }));
    expect(settings).toHaveBeenCalledTimes(2);
  });

  /** Scenario: the deck's daemon says it is being removed. The panel says Being removed and what that means, as the TUI's settings do, above the settings and in Change install settings alike. */
  it("desktop/cluster-setup/016: a deck that is being removed says so above its settings", async () => {
    await renderPanel(bridge(fixtureSubstrateApi({ beingRemoved: true })));
    const words = `${CLUSTER_SETUP_WORDS.beingRemovedState}: ${CLUSTER_SETUP_WORDS.beingRemoved}`;
    expect(screen.getByTestId("substrate-being-removed")).toHaveTextContent(words);
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: router" }));
    expect(screen.getByTestId("substrate-being-removed")).toHaveTextContent(words);
    expect(normalizeSettingsView({ file: "f", entries: [], problems: [], being_removed: true }).beingRemoved).toBe(true);
    expect(normalizeSettingsView({ file: "f", entries: [], problems: [] }).beingRemoved).toBeUndefined();
  });

  /** Scenario: with no Add a deck around the panel, Ask an agent shows the command to run on this computer and what to tell the agent. */
  it("desktop/cluster-setup/004: without Add a deck, Ask an agent shows the command", async () => {
    await renderPanel(bridge(fixtureSubstrateApi()));
    fireEvent.click(screen.getByRole("button", { name: "Change install settings: router" }));
    fireEvent.click(screen.getByRole("button", { name: "Ask an agent" }));
    const shown = screen.getByTestId("substrate-ask-agent");
    expect(shown).toHaveTextContent(CLUSTER_SETUP_WORDS.askAgentElsewhere);
    expect(shown).toHaveTextContent("dot-agent-deck remote setup --cluster");
  });

  /** Scenario: a window with no deck bridge says it cannot reach a deck rather than rendering controls that do nothing. */
  it("says so when no deck can be reached", async () => {
    await renderPanel(bridge(undefined));
    expect(screen.getByText("Substrate settings are read from a deck's daemon, which this window cannot reach.")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Test connection" })).not.toBeInTheDocument();
  });
});

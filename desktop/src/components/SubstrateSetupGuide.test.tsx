import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fixtureSubstrateApi, fixtureUnconfirmed, WITHHELD_VALUE, type SubstrateApi } from "../lib/substrate";
import { chooseGuidePlacement, GUIDE_NOT_OPEN, guideSignInChooser, PLACEMENT_NOT_HEARD, placementOf, SIGN_IN_NOT_HEARD, SIGN_IN_OPENCODE_NOTE, signInOf, substrateGuideOpen, type ClaudeSignIn } from "../lib/substrateSetup";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import { CHOICE_UNREAD, SubstrateSetupGuide } from "./SubstrateSetupGuide";

const DECK = "deck-000000000000aaaa";

afterEach(cleanup);

const saved = async (api: ReturnType<typeof fixtureSubstrateApi>, key: string) => {
  const shown = await api.settings(DECK);
  return shown.state === "answered" ? shown.answer.entries.find((entry) => entry.key === key) : undefined;
};

/** The title of the step on screen. */
const stepTitle = () => screen.getByTestId("substrate-setup-step").textContent?.split(" · ")[1];

/** Press Next until the step titled `title` shows. */
const nextUntil = async (title: string) => {
  for (let at = 0; at < 7 && stepTitle() !== title; at += 1) {
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Saving…" })).toBeNull());
  }
  await waitFor(() => expect(stepTitle()).toBe(title));
};

describe("the Set up Substrate guide (PRD #2662 M5c)", () => {
  /// Scenario: Open the guide on a deck with no Substrate settings. It shows "Step 1 of 7 · Cluster" with the daemon's introduction, lists the kubeconfig's contexts and fills context with the current one; pressing Next saves that proposal, and Back returns to Cluster without saving anything more.
  it("substrate/setup/002: shows one step at a time and saves the proposed context", async () => {
    const api = fixtureSubstrateApi();
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    expect(await screen.findByTestId("substrate-setup-step")).toHaveTextContent("Step 1 of 7 · Cluster");
    expect(screen.getByText("Which kubeconfig and context on the deck's machine reach the cluster that runs Substrate.")).toBeVisible();
    expect(await screen.findByRole("group", { name: "Contexts" })).toHaveTextContent("kind-dev");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("substrate"));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByText("Addresses", { exact: true })).toBeVisible();
    expect((await saved(api, "context"))?.value).toBe("substrate");
    // Unchanged defaults are not saved as values.
    expect(set.mock.calls.map(([, key]) => key)).toEqual(["context"]);
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(await screen.findByText("Cluster", { exact: true })).toBeVisible();
    expect(set).toHaveBeenCalledTimes(1);
  });

  /// Scenario: Reach the Addresses step. The deck's discovered control API and router fill the two fields and its note is shown; Next saves both proposals.
  it("substrate/setup/002: proposes the addresses the cluster exposes", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Addresses");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "control_api" })).toHaveValue("substrate.example.test:443"));
    expect(screen.getByRole("textbox", { name: "router" })).toHaveValue("router.example.test:443");
    expect(screen.getByTestId("substrate-setup-notes")).toHaveTextContent("LoadBalancer");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByText("Atespace", { exact: true })).toBeVisible();
    expect((await saved(api, "control_api"))?.value).toBe("substrate.example.test:443");
    expect((await saved(api, "router"))?.value).toBe("router.example.test:443");
  });

  /// Scenario: A value the deck refuses (an image not pinned by digest) is shown with the deck's reason, and the guide stays on that step.
  it("substrate/setup/002: stays on a step whose value the deck refuses", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Image");
    fireEvent.change(screen.getByRole("textbox", { name: "image" }), { target: { value: "registry.example.test/agent:latest" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByTestId("substrate-setup-refusal")).toHaveTextContent(/^image: /);
    expect(screen.getByText("Image", { exact: true })).toBeVisible();
  });

  /// Scenario: On Where agents run, press Substrate while the deck is slow to save it, then dismiss the guide by Escape, by Leave or by its backdrop. The guide says it is saving and does not close until the save lands, so whatever opened it reads the settings after the new default; with no save outstanding, Escape closes at once.
  it.each([
    ["Escape", () => fireEvent.keyDown(screen.getByTestId("substrate-setup"), { key: "Escape" })],
    ["Leave", () => fireEvent.click(screen.getByRole("button", { name: "Leave" }))],
    ["the backdrop", () => fireEvent.mouseDown(screen.getByTestId("substrate-setup").parentElement!)],
  ])("waits for an outstanding placement save before it closes (%s)", async (_how, dismiss) => {
    const fixture = fixtureSubstrateApi();
    let land: (() => void) | undefined;
    const api: SubstrateApi = {
      ...fixture,
      set: (deckId, key, value) => (key === "default_runs_in" ? new Promise((resolve) => { land = () => resolve(fixture.set(deckId, key, value)); }) : fixture.set(deckId, key, value)),
    };
    const onClose = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={onClose} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Where agents run");
    fireEvent.click(screen.getByRole("button", { name: "Substrate" }));
    await waitFor(() => expect(land).toBeDefined());

    dismiss();
    expect(await screen.findByTestId("substrate-setup-closing")).toBeVisible();
    expect(onClose).not.toHaveBeenCalled();

    await act(async () => { land?.(); });
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    expect(onClose).toHaveBeenCalledWith("left");
    expect((await saved(fixture, "default_runs_in"))?.value).toBe("substrate");
  });

  /// Scenario: With no save outstanding, Escape closes the guide at once.
  it("closes at once on Escape when nothing is being saved", async () => {
    const onClose = vi.fn();
    render(<SubstrateSetupGuide api={fixtureSubstrateApi()} deckId={DECK} onClose={onClose} />);
    await screen.findByText("Cluster", { exact: true });
    fireEvent.keyDown(screen.getByTestId("substrate-setup"), { key: "Escape" });
    await waitFor(() => expect(onClose).toHaveBeenCalledWith("left"));
    expect(screen.queryByTestId("substrate-setup-closing")).toBeNull();
  });

  /// Scenario: On the Where agents run step press This machine, then Substrate. Each saves the deck's default_runs_in at once and shows as pressed; the step has no text field for it.
  it("substrate/setup/002: saves the placement as each button is pressed", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Where agents run");
    expect(screen.queryByRole("textbox", { name: "default_runs_in" })).toBeNull();
    expect(screen.getByRole("button", { name: "This machine" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(screen.getByRole("button", { name: "Substrate" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Substrate" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "default_runs_in"))?.value).toBe("substrate");
    fireEvent.click(screen.getByRole("button", { name: "This machine" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "This machine" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "default_runs_in"))?.value).toBe("local");
  });

  /// Scenario: Reach the last step with the required settings unset. It warns "Still unset: …" naming them, Finish stays disabled after a failing check, and Save without testing closes the guide as saved.
  it("substrate/setup/002: warns what is unset and finishes only after a passing check", async () => {
    // A deck that proposes no addresses, so they stay unset whatever the timing.
    const api = { ...fixtureSubstrateApi(), discover: undefined };
    const onClose = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={onClose} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Test connection");
    expect(screen.getByTestId("substrate-setup-unset")).toHaveTextContent("Still unset: control_api, router, image");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await screen.findByTestId("substrate-setup-report");
    expect(screen.getByRole("button", { name: "Finish" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Save without testing" }));
    expect(onClose).toHaveBeenCalledWith("saved");
  });

  /// Scenario: With the guide open, voice's choose_default_placement (and set_default_placement, which defers to an open guide) choose in the guide; with no guide open the choice is refused with a sentence.
  it("substrate/setup/002: voice chooses the placement in the open guide", async () => {
    expect(substrateGuideOpen()).toBe(false);
    expect(chooseGuidePlacement("substrate")).toBe(GUIDE_NOT_OPEN);
    const api = fixtureSubstrateApi();
    const { unmount } = render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    expect(substrateGuideOpen()).toBe(true);
    const reportRefused = vi.fn();
    VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "in the cluster" });
    await waitFor(async () => expect((await saved(api, "default_runs_in"))?.value).toBe("substrate"));
    VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "somewhere" });
    expect(reportRefused).toHaveBeenCalledWith(PLACEMENT_NOT_HEARD);
    unmount();
    expect(substrateGuideOpen()).toBe(false);
  });
});

describe("the Set up Substrate guide's saves and its check (PRD #2662 M5c review)", () => {
  /// Scenario: A deck already has a kubeconfig saved. Open the guide, empty the kubeconfig field on Cluster and press Next. The guide saves the empty value, which clears the setting, rather than keeping the old path.
  it("substrate/setup/002: emptying a saved value clears it", async () => {
    const api = fixtureSubstrateApi();
    await api.set(DECK, "kubeconfig", "/home/dev/.kube/custom");
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await waitFor(() => expect(screen.getByRole("textbox", { name: "kubeconfig" })).toHaveValue("/home/dev/.kube/custom"));
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByText("Addresses", { exact: true })).toBeVisible();
    expect(set).toHaveBeenCalledWith(DECK, "kubeconfig", "");
    expect((await saved(api, "kubeconfig"))?.source).not.toBe("set");
  });

  /// Scenario: Pass the check on the last step so Finish is enabled, go Back to Atespace, change it and press Next back to Test connection. The old report is gone and Finish is disabled until the check is run again.
  it("substrate/setup/002: a save after a passing check disables Finish until it is run again", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Test connection");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Finish" })).toBeEnabled());
    for (let at = 0; at < 4; at += 1) fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Atespace"));
    fireEvent.change(screen.getByRole("textbox", { name: "atespace" }), { target: { value: "edited-atespace" } });
    await nextUntil("Test connection");
    expect((await saved(api, "atespace"))?.value).toBe("edited-atespace");
    expect(screen.queryByTestId("substrate-setup-report")).toBeNull();
    expect(screen.getByRole("button", { name: "Finish" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Finish" })).toBeEnabled());
  });

  /// Scenario: Start the check, and while it is still running go Back to Atespace, change it and return to Test connection. When the earlier check then answers that it passed, its report is not shown and Finish stays disabled, because it tested the settings as they were before the change.
  it("substrate/setup/002: a check that answers after a later save is ignored", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const answer = await api.test(DECK);
    let resolve: (value: typeof answer) => void = () => {};
    vi.spyOn(api, "test").mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Test connection");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));
    expect(screen.getByRole("button", { name: "Testing…" })).toBeDisabled();
    for (let at = 0; at < 4; at += 1) fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Atespace"));
    fireEvent.change(screen.getByRole("textbox", { name: "atespace" }), { target: { value: "edited-atespace" } });
    await nextUntil("Test connection");
    await act(async () => { resolve(answer); await Promise.resolve(); });
    expect(screen.queryByTestId("substrate-setup-report")).toBeNull();
    expect(screen.getByRole("button", { name: "Finish" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Test connection" })).toBeEnabled();
  });
});

describe("the Set up Substrate guide by voice off its step (PRD #2662 M5c review R1-5)", () => {
  /// Scenario: With the guide on its first step, Cluster, say "test the Substrate connection". The guide moves to its Test connection step and runs the check there, so its report is on screen rather than run out of sight.
  it("substrate/setup/002: voice's check moves the guide to Test connection and runs there", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const test = vi.spyOn(api, "test");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({}); });
    await waitFor(() => expect(stepTitle()).toBe("Test connection"));
    expect(await screen.findByTestId("substrate-setup-report")).toBeVisible();
    expect(test).toHaveBeenCalledTimes(1);
  });

  /// Scenario: With the guide on Cluster, say "choose Substrate". The guide moves to its Where agents run step, where Substrate shows pressed and the deck's default_runs_in is saved, so the choice is seen as it is made.
  it("substrate/setup/002: voice's placement choice moves the guide to Where agents run", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement }, { commandText: "Substrate" }); });
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Substrate" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "default_runs_in"))?.value).toBe("substrate");
  });
});

describe("the Set up Substrate guide while it saves or reads (PRD #2662 M5c fix round 2)", () => {
  /** `api` with its next save held until the returned `release` is called. */
  const holdNextSave = (api: ReturnType<typeof fixtureSubstrateApi>) => {
    const send = api.set.bind(api);
    let release = () => {};
    const gate = new Promise<void>((done) => { release = done; });
    const set = vi.spyOn(api, "set").mockImplementationOnce(async (...args) => {
      await gate;
      return send(...args);
    });
    return { set, release: () => release() };
  };

  /// Scenario: With the cluster's kubeconfig saved as an old one, type a new kubeconfig on Cluster and press Next, and while that save is still outstanding say "test the Substrate connection". Voice says the guide is still saving and the check does not run against the old kubeconfig; once the save lands, Finish stays disabled because nothing has tested the new one.
  it("substrate/setup/002: voice's check is refused while Next is saving, so no old report enables Finish", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    api.kubeContexts = undefined;
    api.discover = undefined;
    await api.set(DECK, "kubeconfig", "/cluster-OLD/config");
    await api.set(DECK, "context", "fixture-context");
    const held = holdNextSave(api);
    const test = vi.spyOn(api, "test");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/cluster-NEW/config" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(held.set).toHaveBeenCalledWith(DECK, "kubeconfig", "/cluster-NEW/config"));
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/still saving/));
    expect(test).not.toHaveBeenCalled();
    expect(stepTitle()).toBe("Cluster");
    await act(async () => { held.release(); await Promise.resolve(); });
    await waitFor(() => expect(stepTitle()).toBe("Addresses"));
    expect((await saved(api, "kubeconfig"))?.value).toBe("/cluster-NEW/config");
    await nextUntil("Test connection");
    expect(screen.queryByTestId("substrate-setup-report")).toBeNull();
    expect(screen.getByRole("button", { name: "Finish" })).toBeDisabled();
  });

  /// Scenario: Say "test the Substrate connection" while the guide is still reading the deck's settings, and again on a deck whose daemon describes no guide steps. Each time voice says why nothing ran, and no check is sent.
  it("substrate/setup/002: voice's check says why it did not run while loading or with no steps", async () => {
    const reading = fixtureSubstrateApi({ checkReport: "router-pass" });
    let answer: (value: Awaited<ReturnType<typeof reading.settings>>) => void = () => {};
    const shown = await reading.settings(DECK);
    vi.spyOn(reading, "settings").mockImplementationOnce(() => new Promise((done) => { answer = done; }));
    const test = vi.spyOn(reading, "test");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={reading} deckId={DECK} onClose={vi.fn()} />);
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/still reading/));
    await act(async () => { answer(shown); await Promise.resolve(); });
    cleanup();

    const stepless = fixtureSubstrateApi({ checkReport: "router-pass" });
    const plain = await stepless.settings(DECK);
    if (plain.state === "answered") delete plain.answer.steps;
    vi.spyOn(stepless, "settings").mockResolvedValue(plain);
    const testStepless = vi.spyOn(stepless, "test");
    render(<SubstrateSetupGuide api={stepless} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("alert");
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/no Test connection step/));
    expect(test).not.toHaveBeenCalled();
    expect(testStepless).not.toHaveBeenCalled();
  });

  /// Scenario: On a deck whose daemon describes no guide steps, say "choose Substrate". Voice says the guide has no Where agents run step to show it on, not that it is still reading, and nothing is saved.
  it("substrate/setup/002: a spoken placement on a deck with no steps says there is no step for it", async () => {
    const stepless = fixtureSubstrateApi();
    const plain = await stepless.settings(DECK);
    if (plain.state === "answered") delete plain.answer.steps;
    vi.spyOn(stepless, "settings").mockResolvedValue(plain);
    const set = vi.spyOn(stepless, "set");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={stepless} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("alert");
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "Substrate" }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/no Where agents run step/));
    expect(set).not.toHaveBeenCalled();
  });

  /// Scenario: Choose Substrate while the deck is slow to save it, then try This machine by click and by voice, and press Next to Test connection. Until the first choice is saved, the choice buttons and Test connection are disabled, voice says the guide is still saving the last choice, and only one choice reaches the deck.
  it("substrate/setup/002: one placement is saved at a time, and Test connection waits for it", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass", heldSaves: new Set(["default_runs_in"]) });
    const set = vi.spyOn(api, "set");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement }, { commandText: "Substrate" }); });
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    expect(screen.getByRole("button", { name: "This machine" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Substrate" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "This machine" }));
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "this machine" }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/still saving your last choice/));
    expect(set.mock.calls.filter(([, key]) => key === "default_runs_in")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Test connection"));
    expect(screen.getByRole("button", { name: "Test connection" })).toBeDisabled();
  });

  /// Scenario: Start the check by voice, and say "test the Substrate connection" again while it is still running. The second request is not sent to the deck; voice says the check is already running.
  it("substrate/setup/002: a second spoken check while one runs is not sent", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const answer = await api.test(DECK);
    let resolve: (value: typeof answer) => void = () => {};
    const test = vi.spyOn(api, "test").mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    await waitFor(() => expect(screen.getByRole("button", { name: "Testing…" })).toBeDisabled());
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/already running/));
    expect(test).toHaveBeenCalledTimes(1);
    await act(async () => { resolve(answer); await Promise.resolve(); });
    await waitFor(() => expect(screen.getByRole("button", { name: "Finish" })).toBeEnabled());
  });

  /// Scenario: With a kubeconfig already saved, type a different one on Cluster without pressing Next, then say "choose Substrate". The guide moves to Where agents run and saves Substrate there; going Back to Cluster still shows the typed kubeconfig, not the saved one.
  it("substrate/setup/002: a spoken placement keeps typing on another step", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = undefined;
    await api.set(DECK, "kubeconfig", "/saved/config");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await waitFor(() => expect(screen.getByRole("textbox", { name: "kubeconfig" })).toHaveValue("/saved/config"));
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/typed/config" } });
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement }, { commandText: "Substrate" }); });
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Substrate" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "default_runs_in"))?.value).toBe("substrate");
    for (let at = 0; at < 5; at += 1) fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Cluster"));
    expect(screen.getByRole("textbox", { name: "kubeconfig" })).toHaveValue("/typed/config");
    expect((await saved(api, "kubeconfig"))?.value).toBe("/saved/config");
  });

  /// Scenario: Say "choose Substrate" and, while the deck is still saving that choice, say "test the Substrate connection". Voice says the guide is still saving and no check is sent.
  it("substrate/setup/002: voice's check waits for a placement still being saved", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass", heldSaves: new Set(["default_runs_in"]) });
    const test = vi.spyOn(api, "test");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement }, { commandText: "Substrate" }); });
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/still saving/));
    expect(test).not.toHaveBeenCalled();
    expect(stepTitle()).toBe("Where agents run");
  });

  /// Scenario: Press Next on Cluster and, while its save is still outstanding, say "choose Substrate". Voice says the guide is still saving and nothing is chosen; once the save lands the guide moves on to Addresses as Next asked.
  it("substrate/setup/002: a spoken placement is refused while Next is saving", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = undefined;
    api.discover = undefined;
    const held = holdNextSave(api);
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/new/config" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(held.set).toHaveBeenCalledWith(DECK, "kubeconfig", "/new/config"));
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "Substrate" }); });
    expect(reportRefused).toHaveBeenCalledWith(expect.stringMatching(/still saving/));
    await act(async () => { held.release(); await Promise.resolve(); });
    await waitFor(() => expect(stepTitle()).toBe("Addresses"));
    expect((await saved(api, "default_runs_in"))?.source).not.toBe("set");
  });
});

describe("the Set up Substrate guide's Cluster step (PRD #2662 M5c review R1-9)", () => {
  /// Scenario: The deck fails to list the kubeconfig's contexts. The Cluster step shows the deck's reason in an alert instead of silently offering no contexts.
  it("substrate/setup/002: shows why the kubeconfig's contexts could not be listed", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(async () => { throw new Error("kubeconfig /nowhere/config could not be read"); });
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    expect(await screen.findByTestId("substrate-setup-contexts-error")).toHaveTextContent("kubeconfig /nowhere/config could not be read");
  });

  /// Scenario: On Cluster, type a different kubeconfig path. The guide asks the deck for that file's contexts, lists them and proposes its current context in place of the one it proposed before.
  it("substrate/setup/002: lists the contexts of the kubeconfig typed on Cluster", async () => {
    const api = fixtureSubstrateApi();
    const listed = vi.fn(async (_deckId: string, kubeconfig?: string) => ({
      state: "answered" as const,
      answer: kubeconfig === "/home/dev/.kube/other"
        ? { files: [kubeconfig], contexts: ["other-a", "other-b"], current: "other-a", problems: [] }
        : { files: ["/home/dev/.kube/config"], contexts: ["substrate", "kind-dev"], current: "substrate", problems: [] },
    }));
    api.kubeContexts = listed;
    // Under StrictMode, as the app runs: the effect's mount, unmount and remount still lists them.
    render(<StrictMode><SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} /></StrictMode>);
    await screen.findByText("Cluster", { exact: true });
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("substrate"));
    expect(screen.getByRole("group", { name: "Contexts" })).toHaveTextContent("kind-dev");
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/home/dev/.kube/other" } });
    await waitFor(() => expect(listed).toHaveBeenCalledWith(DECK, "/home/dev/.kube/other"));
    expect(await screen.findByRole("group", { name: "Contexts" })).toHaveTextContent("other-b");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("other-a"));
  });

  /// Scenario: The deck's own kubeconfig proposes prod. Type another kubeconfig whose current context is not offered (the deck says one context is not shown) and which has a prod of its own, then press Next. The guide takes back the prod it proposed for the first kubeconfig, so Next saves the kubeconfig with the context cleared, as one choice, and never that prod (PRD #2662 M5c fix rounds 4 and 6, R4-1 and A4-3).
  it("substrate/setup/002: a kubeconfig that offers no current context takes back the last one's proposal", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(async (_deckId: string, kubeconfig?: string) => ({
      state: "answered" as const,
      answer: kubeconfig === "/synthetic/B"
        ? { files: ["/synthetic/B"], contexts: ["prod"], problems: ["1 context in the kubeconfig cannot be used and is not shown: its name holds control or direction characters, has spaces at either end, or looks like a credential. Rename it in the kubeconfig to use it."] }
        : { files: ["/synthetic/A"], contexts: ["prod"], current: "prod", problems: [] },
    }));
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("prod"));
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/synthetic/B" } });
    await screen.findByText(/1 context in the kubeconfig cannot be used/);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue(""));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    // Fix round 6: the kubeconfig is saved with the context cleared, as one choice, never with A's prod.
    expect(setCluster.mock.calls).toEqual([[DECK, "/synthetic/B", ""]]);
  });

  /// Scenario: At Addresses the cluster proposes a control API address. Go back to Cluster and return: this time the cluster offers none. The guide takes back the address it proposed before, so Next saves no control_api (PRD #2662 M5c fix round 4: proposals are derived from the latest reply).
  it("substrate/setup/002: an address the cluster no longer offers is taken back", async () => {
    const api = fixtureSubstrateApi();
    const discover = vi.fn()
      .mockResolvedValueOnce({ state: "answered" as const, answer: { controlApi: "api.a.test:443", router: "router.a.test:443", notes: [] } })
      .mockResolvedValue({ state: "answered" as const, answer: { notes: ["The control_api address the cluster gave, api.\\u{202e}b:443, is not offered."] } });
    api.discover = discover;
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Addresses");
    await waitFor(() => expect(screen.getByRole("textbox", { name: "control_api" })).toHaveValue("api.a.test:443"));
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Cluster"));
    await nextUntil("Addresses");
    await screen.findByText(/api\.\\u\{202e\}b:443/);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "control_api" })).toHaveValue(""));
    expect(screen.getByRole("textbox", { name: "router" })).toHaveValue("");
    set.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Atespace"));
    expect(set.mock.calls.filter(([, key]) => key === "control_api" || key === "router")).toHaveLength(0);
  });

  /// Scenario: The person typed a context of their own, then types a kubeconfig that proposes none. Their context stays in the field, and Next sends it with that kubeconfig as one choice; the deck refuses it because the kubeconfig does not offer it, the guide shows why and stays on Cluster (PRD #2662 M5c fix rounds 4 and 6, R4-1).
  it("substrate/setup/002: a typed context stays when a kubeconfig proposes none", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(async (_deckId: string, kubeconfig?: string) => ({
      state: "answered" as const,
      answer: kubeconfig === "/synthetic/B" ? { files: ["/synthetic/B"], contexts: [], problems: [] } : { files: ["/synthetic/A"], contexts: ["prod"], current: "prod", problems: [] },
    }));
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("prod"));
    fireEvent.change(screen.getByRole("textbox", { name: "context" }), { target: { value: "mine" } });
    fireEvent.change(screen.getByRole("textbox", { name: "kubeconfig" }), { target: { value: "/synthetic/B" } });
    await waitFor(() => expect(api.kubeContexts).toHaveBeenCalledWith(DECK, "/synthetic/B"));
    expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("mine");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    // Fix round 6: sent with the kubeconfig, as one choice, and refused: /synthetic/B offers no mine.
    expect(await screen.findByText(/kubeconfig and context: the context is not one \/synthetic\/B offers/)).toBeVisible();
    // MD1 fix round 4 (R4-1): the refusal never repeats the refused context.
    expect(screen.getByTestId("substrate-setup-refusal").textContent).not.toContain("mine");
    expect(setCluster).toHaveBeenCalledWith(DECK, "/synthetic/B", "mine");
    expect(set).not.toHaveBeenCalled();
    expect(stepTitle()).toBe("Cluster");
    expect(screen.getByRole("textbox", { name: "context" })).toHaveValue("mine");
  });

  /// Scenario: The deck holds a context whose name has a direction character; the app shows it escaped, with the deck's sentence saying it is not used. Pick the kubeconfig's prod and press Next: the guide saves prod, so the check that follows uses the context the person chose (PRD #2662 M5c fix round 4, A4-2).
  it("substrate/setup/002: a saved context shown escaped is replaced by the one picked", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass" });
    const shownEscaped = "pr\\u{202e}od";
    const sentence = "The saved context, pr\\u{202e}od, is not used: it holds control or direction characters. Choose or type another value.";
    const read = api.settings.bind(api);
    const asBridged = <T extends Awaited<ReturnType<SubstrateApi["settings"]>>>(reply: T): T => {
      if (reply.state !== "answered") return reply;
      const contextSet = reply.answer.entries.some((entry) => entry.key === "context" && entry.source === "set");
      if (contextSet) return reply;
      return { ...reply, answer: { ...reply.answer, problems: [sentence], entries: reply.answer.entries.map((entry) => (entry.key === "context" ? { ...entry, value: shownEscaped, source: "set" as const } : entry)) } };
    };
    vi.spyOn(api, "settings").mockImplementation(async (deck) => asBridged(await read(deck)));
    api.kubeContexts = vi.fn(async () => ({ state: "answered" as const, answer: { files: ["/synthetic/A"], contexts: ["prod"], problems: [] } }));
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    expect(screen.getByRole("textbox", { name: "context" })).toHaveValue(shownEscaped);
    expect(screen.getByText(sentence)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "prod" }));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    // Fix round 6: with the saved kubeconfig, as one choice.
    expect(setCluster).toHaveBeenCalledWith(DECK, undefined, "prod");
  });
});

describe("Set up Substrate guide: what Next saves (PRD #2662 M5c fix round 5)", () => {
  afterEach(cleanup);
  const field = (name: string) => screen.getByRole("textbox", { name });
  /** The guide's saves of the Cluster step's pair (fix round 6). */
  const clusterSaves = (api: SubstrateApi) => vi.spyOn(api as Required<SubstrateApi>, "setCluster");
  const answered = (answer: { files: string[]; contexts: string[]; current?: string; problems: string[] }) => Promise.resolve({ state: "answered" as const, answer });

  /** `api` showing `key` saved as `shown` (the bridge's escaped text), with the deck's `problems`, until the guide saves `key`. */
  function shownAsSaved(api: SubstrateApi, key: string, shown: string, problems: string[] = []) {
    const read = api.settings.bind(api);
    vi.spyOn(api, "settings").mockImplementation(async (deck) => {
      const reply = await read(deck);
      if (reply.state !== "answered" || reply.answer.entries.some((entry) => entry.key === key && entry.source === "set")) return reply;
      return { ...reply, answer: { ...reply.answer, problems, entries: reply.answer.entries.map((entry) => (entry.key === key ? { ...entry, value: shown, source: "set" as const } : entry)) } };
    });
  }

  /// Scenario: The deck's kubeconfig proposes prod. Type another kubeconfig and press Next before its contexts are listed. The prod field empties as soon as the kubeconfig changes, and Next saves the kubeconfig with the context cleared, as one choice, never prod (R5-1, A5-1; fix round 6).
  it("substrate/setup/002: Next while the next kubeconfig's contexts are read saves none of the last one's", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn((_deckId: string, kubeconfig?: string) =>
      kubeconfig === "/synthetic/B" ? new Promise<never>(() => {}) : answered({ files: ["/synthetic/A"], contexts: ["prod"], current: "prod", problems: [] }));
    const setCluster = clusterSaves(api);
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("prod"));
    fireEvent.change(field("kubeconfig"), { target: { value: "/synthetic/B" } });
    expect(field("context")).toHaveValue("");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    // Fix round 6: the kubeconfig with its context cleared, never with A's prod.
    expect(setCluster.mock.calls).toEqual([[DECK, "/synthetic/B", ""]]);
  });

  /// Scenario: The deck's kubeconfig proposes prod. Type another kubeconfig whose contexts cannot be listed: the guide says why, the context stays empty, and Next saves the kubeconfig with the context cleared, never prod (R5-1, A5-1; fix round 6).
  it("substrate/setup/002: a kubeconfig whose contexts cannot be listed keeps none of the last one's", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn((_deckId: string, kubeconfig?: string) =>
      kubeconfig === "/synthetic/B" ? Promise.reject(new Error("the kubeconfig could not be read")) : answered({ files: ["/synthetic/A"], contexts: ["prod"], current: "prod", problems: [] }));
    const setCluster = clusterSaves(api);
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("prod"));
    fireEvent.change(field("kubeconfig"), { target: { value: "/synthetic/B" } });
    await screen.findByTestId("substrate-setup-contexts-error");
    expect(field("context")).toHaveValue("");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    // Fix round 6: the kubeconfig with its context cleared, never with A's prod.
    expect(setCluster.mock.calls).toEqual([[DECK, "/synthetic/B", ""]]);
  });

  /// Scenario: At Addresses the cluster proposes both addresses. Go back to Cluster and return: this time the lookup fails. The guide says so, both fields are empty, and Next saves no address (R5-1, A5-1).
  it("substrate/setup/002: an address lookup that fails keeps none of the last one's addresses", async () => {
    const api = fixtureSubstrateApi();
    api.discover = vi.fn()
      .mockResolvedValueOnce({ state: "answered" as const, answer: { controlApi: "api.a.test:443", router: "router.a.test:443", notes: [] } })
      .mockRejectedValue(new Error("the cluster did not answer"));
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Addresses");
    await waitFor(() => expect(field("control_api")).toHaveValue("api.a.test:443"));
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Cluster"));
    await nextUntil("Addresses");
    await screen.findByText(/the cluster did not answer/);
    expect(field("control_api")).toHaveValue("");
    expect(field("router")).toHaveValue("");
    set.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Atespace"));
    expect(set.mock.calls.filter(([, key]) => key === "control_api" || key === "router")).toHaveLength(0);
  });

  /// Scenario: The deck holds the context " prod ", with spaces at either end, which it does not use. Pick the kubeconfig's prod and press Next: the guide saves prod (R5-2).
  it("substrate/setup/002: picking prod over a saved context with spaces at either end saves it", async () => {
    const api = fixtureSubstrateApi();
    shownAsSaved(api, "context", " prod ", ["The saved context,  prod , is not used: it holds control or direction characters, or spaces at either end. Choose or type another value."]);
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: ["prod"], problems: [] }));
    const setCluster = clusterSaves(api);
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    expect(field("context")).toHaveValue(" prod ");
    fireEvent.click(screen.getByRole("button", { name: "prod" }));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster).toHaveBeenCalledWith(DECK, undefined, "prod");
  });

  /// Scenario: The deck holds a context with a direction character, shown escaped. The kubeconfig has another context whose name is that escaped text, written out, and a third, current one. Pick the written-out one and press Next: the guide saves it, though it reads the same as the saved value (A5-4).
  it("substrate/setup/002: a picked context is saved even when it reads like the saved value", async () => {
    const api = fixtureSubstrateApi();
    const written = "a\\u{202e}b";
    shownAsSaved(api, "context", written);
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: [written, "other"], current: "other", problems: [] }));
    const setCluster = clusterSaves(api);
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: written });
    expect(field("context")).toHaveValue(written);
    fireEvent.click(screen.getByRole("button", { name: written }));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster).toHaveBeenCalledWith(DECK, undefined, written);
  });

  /// Scenario: Type a context with spaces at either end and press Next. The guide sends it as typed, for the deck to judge, rather than saving the name without the spaces (A5-3).
  it("substrate/setup/002: a typed context is sent as typed", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: ["prod"], problems: [] }));
    const setCluster = clusterSaves(api);
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    fireEvent.change(field("context"), { target: { value: " prod " } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(setCluster).toHaveBeenCalledTimes(1));
    expect(setCluster).toHaveBeenCalledWith(DECK, undefined, " prod ");
    // The deck refuses it, with its reason, and the step stays.
    expect(await screen.findByText(/context: it has spaces at either end/)).toBeVisible();
    expect(stepTitle()).toBe("Cluster");
  });

  /// Scenario: The deck holds a kubeconfig path with a direction character, shown escaped, which it does not use. Opening the guide lists the contexts of the kubeconfig the deck resolves itself, not of the escaped text as a path (R5-3).
  it("substrate/setup/002: an untouched kubeconfig field lets the deck pick the kubeconfig", async () => {
    const api = fixtureSubstrateApi();
    shownAsSaved(api, "kubeconfig", "/k/con\\u{202e}fig");
    api.kubeContexts = vi.fn(() => answered({ files: ["/home/dev/.kube/config"], contexts: ["prod"], problems: [] }));
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    expect(field("kubeconfig")).toHaveValue("/k/con\\u{202e}fig");
    expect(api.kubeContexts).toHaveBeenCalledWith(DECK, undefined);
    expect(api.kubeContexts).not.toHaveBeenCalledWith(DECK, "/k/con\\u{202e}fig");
  });
});

describe("Set up Substrate guide: the kubeconfig and its context are one choice (PRD #2662 M5c fix round 6)", () => {
  afterEach(cleanup);
  const field = (name: string) => screen.getByRole("textbox", { name });
  const answered = (answer: { files: string[]; contexts: string[]; current?: string; problems: string[] }) => Promise.resolve({ state: "answered" as const, answer });

  /// Scenario: Kubeconfig A lists dev-a and prod. Type kubeconfig B, whose lookup has not answered: A's context buttons are gone at once, before the guide asks about B, so none of A's contexts can be picked for B (A6-1).
  it("substrate/setup/002: the listed contexts go as soon as the kubeconfig changes", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn((_deckId: string, kubeconfig?: string) =>
      kubeconfig === undefined ? answered({ files: ["/synthetic/A"], contexts: ["dev-a", "prod"], current: "dev-a", problems: [] }) : new Promise<never>(() => {}));
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    fireEvent.change(field("kubeconfig"), { target: { value: "/synthetic/B" } });
    expect(screen.queryByRole("button", { name: "prod" })).toBeNull();
    expect(screen.queryByRole("group", { name: "Contexts" })).toBeNull();
    expect(api.kubeContexts).not.toHaveBeenCalledWith(DECK, "/synthetic/B");
  });

  /// Scenario: The deck holds kubeconfig A, whose current context is prod; without it the deck would read its own kubeconfig, whose current context is dev-b. Empty the kubeconfig field: the guide lists the contexts of the deck's own kubeconfig, proposes dev-b, and Next saves the kubeconfig cleared with dev-b, never A's prod (R6-2, A6-2).
  it("substrate/setup/002: emptying a saved kubeconfig proposes a context of the kubeconfig that will be used", async () => {
    const api = fixtureSubstrateApi();
    await api.set(DECK, "kubeconfig", "/saved/A");
    api.kubeContexts = vi.fn((_deckId: string, kubeconfig?: string) =>
      kubeconfig === undefined
        ? answered({ files: ["/saved/A"], contexts: ["prod"], current: "prod", problems: [] })
        : answered({ files: ["/home/dev/.kube/config"], contexts: ["dev-b", "prod"], current: "dev-b", problems: [] }));
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("prod"));
    fireEvent.change(field("kubeconfig"), { target: { value: "" } });
    await waitFor(() => expect(api.kubeContexts).toHaveBeenCalledWith(DECK, ""));
    await waitFor(() => expect(field("context")).toHaveValue("dev-b"));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster.mock.calls).toEqual([[DECK, "", "dev-b"]]);
  });

  /// Scenario: Paste a context name holding a line break into the context field. The guide does not put it in the field, where the line break would become a space and name another context, and says why without repeating the paste (A6-3; MD1 fix round 3).
  it("substrate/setup/002: a pasted context with a line break is refused, not rewritten", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: ["prod", "prod x"], problems: [] }));
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    const pasted = fireEvent.paste(field("context"), { clipboardData: { getData: () => "prod\nx" } });
    expect(pasted).toBe(false);
    expect(await screen.findByText(/The pasted context is not used/)).toBeVisible();
    expect(screen.queryByText(/prod\\nx/)).toBeNull();
    expect(field("context")).toHaveValue("");
  });

  /// Scenario: The deck withholds the saved token_file because it is not valid. The Cluster step's token_file field starts empty, not with the placeholder the deck shows for it (MD1 fix round 3, R3-L5).
  it("substrate/setup/002: a withheld value is not put in its field", async () => {
    const api = fixtureSubstrateApi();
    const settings = api.settings.bind(api);
    api.settings = async (deckId: string) => {
      const reply = await settings(deckId);
      if (reply.state !== "answered") return reply;
      const entries = reply.answer.entries.map((e) => (e.key === "token_file" ? { ...e, value: WITHHELD_VALUE, source: "set" as const } : e));
      return { state: "answered", answer: { ...reply.answer, entries } };
    };
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("token_file")).toBeVisible());
    expect(field("token_file")).toHaveValue("");
  });

  /// Scenario: The deck withholds the saved default_runs_in because it is not valid. On the Where agents run step This machine shows as pressed, the default the deck uses, as the terminal's guide shows it (MD1 fix round 4, R4-L1).
  it("substrate/setup/002: a withheld placement shows the default pressed", async () => {
    const api = fixtureSubstrateApi();
    const settings = api.settings.bind(api);
    api.settings = async (deckId: string) => {
      const reply = await settings(deckId);
      if (reply.state !== "answered") return reply;
      const entries = reply.answer.entries.map((e) => (e.key === "default_runs_in" ? { ...e, value: WITHHELD_VALUE, source: "set" as const } : e));
      return { state: "answered", answer: { ...reply.answer, entries } };
    };
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Where agents run");
    expect(screen.getByRole("button", { name: "This machine" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Substrate" })).toHaveAttribute("aria-pressed", "false");
  });

  /// Scenario: Type a tab into the empty token_file field and press Next. A tab is not blank: the guide sends it, and the deck refuses it, as it would a tab typed at the command line, rather than the guide dropping it (R6-4).
  it("substrate/setup/002: a tab in an unset field is sent for the deck to refuse", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: [], problems: [] }));
    const set = vi.spyOn(api, "set");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    fireEvent.change(field("token_file"), { target: { value: "\t" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByText(/token_file: it contains a control character/)).toBeVisible();
    expect(set).toHaveBeenCalledWith(DECK, "token_file", "\t");
    expect(stepTitle()).toBe("Cluster");
  });

  /// Scenario: Type a tab into the kubeconfig field. The guide asks the deck about the field as typed, so the deck refuses it, rather than reading the saved kubeconfig as if the field were empty (R6-4).
  it("substrate/setup/002: a tab in the kubeconfig field is asked about as typed", async () => {
    const api = fixtureSubstrateApi();
    api.kubeContexts = vi.fn(() => answered({ files: ["/synthetic/A"], contexts: ["prod"], problems: [] }));
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("button", { name: "prod" });
    fireEvent.change(field("kubeconfig"), { target: { value: "\t" } });
    await waitFor(() => expect(api.kubeContexts).toHaveBeenCalledWith(DECK, "\t"));
  });
});

describe("Set up Substrate guide: whether the saved context goes with a kubeconfig (PRD #2662 M5c fix round 7)", () => {
  afterEach(cleanup);
  const field = (name: string) => screen.getByRole("textbox", { name });
  const answered = (answer: { files: string[]; contexts: string[]; current?: string; problems: string[] }) => Promise.resolve({ state: "answered" as const, answer });
  const unread = () => answered({ files: ["/unread"], contexts: [], problems: ["/unread could not be read"] });

  /// Scenario: The deck holds kubeconfig /saved/A with context a1. Type another kubeconfig, then /saved/A again: the context field empties, then shows a1 again. Next sends /saved/A with no context, so the deck, which holds the kubeconfig as stored rather than as the guide shows it, decides that a1 goes with it, and a1 stays saved (A7-1).
  it("substrate/setup/002: the deck decides whether the saved context goes with a typed kubeconfig", async () => {
    const api = fixtureSubstrateApi();
    await api.set(DECK, "kubeconfig", "/saved/A");
    await api.set(DECK, "context", "a1");
    api.kubeContexts = vi.fn(unread);
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("a1"));
    fireEvent.change(field("kubeconfig"), { target: { value: "/saved/B" } });
    expect(field("context")).toHaveValue("");
    fireEvent.change(field("kubeconfig"), { target: { value: "/saved/A" } });
    expect(field("context")).toHaveValue("a1");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster.mock.calls).toEqual([[DECK, "/saved/A", undefined]]);
    expect((await saved(api, "context"))?.value).toBe("a1");
  });

  /// Scenario: The deck holds no kubeconfig and context prod. Type only spaces into the kubeconfig field, which leaves the deck's own kubeconfig in effect as before: the context field keeps prod, and Next leaves prod saved, as the TUI does (R7-1).
  it("substrate/setup/002: spaces in an unset kubeconfig keep the saved context", async () => {
    const api = fixtureSubstrateApi();
    await api.set(DECK, "context", "prod");
    api.kubeContexts = vi.fn(unread);
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("prod"));
    fireEvent.change(field("kubeconfig"), { target: { value: "  " } });
    expect(field("context")).toHaveValue("prod");
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster.mock.calls).toEqual([[DECK, "  ", undefined]]);
    expect((await saved(api, "context"))?.value).toBe("prod");
  });

  /// Scenario: The deck holds kubeconfig /saved/A with context a1. Type /k/B, whose current context b1 the guide proposes; say "choose Substrate", which leaves Cluster unsaved, and press Back to Cluster. The guide takes b1 back to ask again, which leaves the field empty rather than A's a1, so B's b1 is proposed again and Next sends /k/B with b1 (R7-L1).
  it("substrate/setup/002: a proposal taken back leaves no context of another kubeconfig", async () => {
    const api = fixtureSubstrateApi();
    await api.set(DECK, "kubeconfig", "/saved/A");
    await api.set(DECK, "context", "a1");
    api.kubeContexts = vi.fn((_deckId: string, kubeconfig?: string) =>
      kubeconfig === "/k/B" ? answered({ files: ["/k/B"], contexts: ["b1"], current: "b1", problems: [] }) : unread());
    const setCluster = vi.spyOn(api as Required<SubstrateApi>, "setCluster");
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await waitFor(() => expect(field("context")).toHaveValue("a1"));
    fireEvent.change(field("kubeconfig"), { target: { value: "/k/B" } });
    await waitFor(() => expect(field("context")).toHaveValue("b1"));
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement }, { commandText: "Substrate" }); });
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    for (let at = 0; at < 7 && stepTitle() !== "Cluster"; at += 1) fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(stepTitle()).toBe("Cluster"));
    expect(field("context")).not.toHaveValue("a1");
    await waitFor(() => expect(field("context")).toHaveValue("b1"));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await screen.findByText("Addresses", { exact: true });
    expect(setCluster.mock.calls).toEqual([[DECK, "/k/B", "b1"]]);
  });
});

describe("placementOf (PRD #2662 M5c)", () => {
  /** Scenario: the words a person says for where agents run are read as this machine or Substrate, and words naming neither or both are not read as either. */
  it("reads this machine or Substrate from the user's words", () => {
    for (const words of ["Substrate", "in substrate", "the cluster", "Kubernetes"]) expect(placementOf(words), words).toBe("substrate");
    for (const words of ["this machine", "locally", "local", "here", "This computer."]) expect(placementOf(words), words).toBe("local");
    for (const words of [undefined, "", "somewhere", "substrate or locally"]) expect(placementOf(words), String(words)).toBeUndefined();
  });
});

describe("the Set up Substrate guide's Claude Code sign-in (PRD #2662 MD1)", () => {
  /** The guide's own chooser, as App's `setClaudeSignIn` reaches it while the guide is open. */
  const inGuide = (method: ClaudeSignIn) => {
    const choose = guideSignInChooser();
    return choose ? choose(method) : "no guide";
  };

  /// Scenario: Reach the Credentials step. It opens with "Claude Code signs in with:" and API key pressed, with no field for claude_sign_in and none for claude_token_secret. Press Subscription: the deck saves claude_sign_in as subscription, the claude_token_secret field appears with the note that anthropic_key_secret serves OpenCode only. Press API key: the field and the note go and api_key is saved.
  it("substrate/setup/002: the sign-in buttons save claude_sign_in and swap the token field", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    expect(screen.getByText("Claude Code signs in with:")).toBeVisible();
    expect(screen.getByRole("group", { name: "Claude Code signs in with" })).toBeVisible();
    expect(screen.getByRole("button", { name: "API key" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("textbox", { name: "claude_sign_in" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "claude_token_secret" })).toBeNull();
    expect(screen.getByRole("textbox", { name: "anthropic_key_secret" })).toBeVisible();
    expect(screen.queryByText(SIGN_IN_OPENCODE_NOTE)).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Subscription" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "claude_sign_in"))?.value).toBe("subscription");
    expect(screen.getByRole("textbox", { name: "claude_token_secret" })).toBeVisible();
    expect(screen.getByRole("textbox", { name: "anthropic_key_secret" })).toBeVisible();
    expect(screen.getByTestId("substrate-setup-sign-in-note")).toHaveTextContent(SIGN_IN_OPENCODE_NOTE);

    fireEvent.click(screen.getByRole("button", { name: "API key" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "API key" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "claude_sign_in"))?.value).toBe("api_key");
    expect(screen.queryByRole("textbox", { name: "claude_token_secret" })).toBeNull();
    expect(screen.queryByTestId("substrate-setup-sign-in-note")).toBeNull();
  });

  /** Scenario: Press Subscription on a deck that saves it but whose answer is lost. The guide says the save is unconfirmed, reads the settings back and shows what the deck stored: Subscription pressed and the claude_token_secret field shown (review finding r4927408266). */
  it("reads the settings back after an unconfirmed sign-in save", async () => {
    const api = fixtureSubstrateApi({ unansweredSaves: new Set(["claude_sign_in"]) });
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    expect(screen.queryByRole("textbox", { name: "claude_token_secret" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));

    expect(await screen.findByText((text) => text.includes(fixtureUnconfirmed("claude_sign_in")))).toBeVisible();
    await waitFor(() => expect(screen.getByRole("button", { name: "Subscription" })).toHaveAttribute("aria-pressed", "true"));
    expect(screen.getByRole("textbox", { name: "claude_token_secret" })).toBeVisible();
    expect((await saved(api, "claude_sign_in"))?.value).toBe("subscription");
  });

  /// Scenario: On Credentials, choose Subscription; the deck does not confirm the save and the settings cannot be read back, first by a failed read and then by an unsupported one. Next stays disabled and the refusal says to choose again; choosing Subscription again, now answered, shows its token field and Next moves on.
  it.each([
    ["a failed read", () => Promise.reject(new Error("connection reset"))],
    ["an unsupported read", () => Promise.resolve({ state: "unsupported" as const, message: "this deck cannot read its settings" })],
  ])("keeps Credentials unresolved when the settings cannot be read back after an unconfirmed sign-in save (%s)", async (_name, failRead) => {
    const fixture = fixtureSubstrateApi({ unansweredSaves: new Set(["claude_sign_in"]) });
    let readBackFails = false;
    let unanswered = true;
    const api: SubstrateApi = {
      ...fixture,
      settings: (deckId) => (readBackFails ? failRead() : fixture.settings(deckId)),
      set: async (deckId, key, value) => {
        if (key === "claude_sign_in" && !unanswered) {
          // Answered the second time: what the deck holds comes back with it.
          await fixture.set(deckId, key, value);
          const stored = await fixture.settings(deckId);
          if (stored.state !== "answered") throw new Error("fixture settings unreadable");
          return { state: "answered", answer: stored.answer };
        }
        return fixture.set(deckId, key, value);
      },
    };
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    readBackFails = true;

    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));

    expect(await screen.findByTestId("substrate-setup-refusal")).toHaveTextContent(CHOICE_UNREAD);
    expect(screen.queryByRole("textbox", { name: "claude_token_secret" })).toBeNull();
    expect(screen.getByRole("button", { name: "Next" })).toBeDisabled();
    expect(stepTitle()).toBe("Credentials");

    unanswered = false;
    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));
    expect(await screen.findByRole("textbox", { name: "claude_token_secret" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Next" })).toBeEnabled();
    fireEvent.change(screen.getByRole("textbox", { name: "claude_token_secret" }), { target: { value: "agent-secrets/claude/token" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
  });

  /// Scenario: With Subscription chosen on Credentials, type a token itself (a fabricated sk-ant-oat01-… value) into claude_token_secret and press Next: the deck refuses it and the guide stays. Type the Secret's name instead and press Next: it is saved and the guide moves on.
  it("substrate/setup/002: Next saves the token Secret's name and refuses a token", async () => {
    const api = fixtureSubstrateApi();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));
    const field = await screen.findByRole("textbox", { name: "claude_token_secret" });
    fireEvent.change(field, { target: { value: `sk-ant-oat01-${"fabricated-not-a-token-".repeat(4)}` } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByTestId("substrate-setup-refusal")).toHaveTextContent(/^claude_token_secret: give the Secret that holds the key/);
    expect(stepTitle()).toBe("Credentials");
    fireEvent.change(screen.getByRole("textbox", { name: "claude_token_secret" }), { target: { value: "agent-secrets/claude/token" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    expect((await saved(api, "claude_token_secret"))?.value).toBe("agent-secrets/claude/token");
    expect((await saved(api, "claude_sign_in"))?.value).toBe("subscription");
  });

  /// Scenario: The deck's daemon is older than the sign-in choice: its settings list neither claude_sign_in nor claude_token_secret. The Credentials step shows its Secret fields as before and no choice, and a spoken sign-in says the deck offers none and saves nothing.
  it("substrate/setup/002: a deck that lists no claude_sign_in shows no choice", async () => {
    const fixture = fixtureSubstrateApi();
    const set = vi.spyOn(fixture, "set");
    // The settings as an older daemon answers them, on a reading and after a save alike.
    const withoutSignIn = <T extends Awaited<ReturnType<SubstrateApi["settings"]>>>(reply: T): T =>
      reply.state === "answered" ? { ...reply, answer: { ...reply.answer, entries: reply.answer.entries.filter((entry) => entry.key !== "claude_sign_in" && entry.key !== "claude_token_secret") } } : reply;
    const older: SubstrateApi = {
      ...fixture,
      settings: async (deckId) => withoutSignIn(await fixture.settings(deckId)),
      set: async (deckId, key, value) => {
        const reply = await fixture.set(deckId, key, value);
        return reply.state === "answered" ? withoutSignIn(reply) : reply;
      },
    };
    render(<SubstrateSetupGuide api={older} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    expect(screen.queryByTestId("substrate-setup-sign-in")).toBeNull();
    expect(screen.queryByRole("button", { name: "Subscription" })).toBeNull();
    expect(screen.getByRole("textbox", { name: "anthropic_key_secret" })).toBeVisible();
    set.mockClear();
    const reportRefused = vi.fn();
    VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: inGuide, reportRefused }, { commandText: "subscription" });
    expect(reportRefused).toHaveBeenCalledWith(expect.stringContaining("no Claude Code sign-in to choose"));
    expect(set).not.toHaveBeenCalled();
  });

  /// Scenario: With the guide on Cluster, say "use my Claude subscription". The guide moves to Credentials, where Subscription shows pressed and claude_sign_in is saved; words naming neither method change nothing and say so. Once the guide closes it no longer takes the choice.
  it("substrate/setup/002: voice's sign-in moves the guide to Credentials", async () => {
    const api = fixtureSubstrateApi();
    const { unmount } = render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    const reportRefused = vi.fn();
    VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: inGuide, reportRefused }, { commandText: "use my Claude subscription" });
    await waitFor(() => expect(stepTitle()).toBe("Credentials"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Subscription" })).toHaveAttribute("aria-pressed", "true"));
    expect((await saved(api, "claude_sign_in"))?.value).toBe("subscription");
    VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: inGuide, reportRefused }, { commandText: "somehow" });
    expect(reportRefused).toHaveBeenCalledWith(SIGN_IN_NOT_HEARD);
    expect(reportRefused.mock.calls).toEqual([[SIGN_IN_NOT_HEARD]]);
    unmount();
    expect(guideSignInChooser()).toBeUndefined();
  });

  /// Scenario: On a deck whose daemon describes no guide steps, say "use my Claude subscription". Voice says the deck offers no Claude Code sign-in to choose, not that the guide is still reading, and nothing is saved.
  it("substrate/setup/002: a spoken sign-in on a deck with no steps says there is no choice for it", async () => {
    const stepless = fixtureSubstrateApi();
    const plain = await stepless.settings(DECK);
    if (plain.state === "answered") delete plain.answer.steps;
    vi.spyOn(stepless, "settings").mockResolvedValue(plain);
    const set = vi.spyOn(stepless, "set");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={stepless} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByRole("alert");
    act(() => { VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: inGuide, reportRefused }, { commandText: "use my Claude subscription" }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/no Claude Code sign-in to choose/));
    expect(set).not.toHaveBeenCalled();
  });

  /// Scenario: Press Subscription while the deck is slow to save it, then try API key by click and by voice, say "choose Substrate", press Next and say "test the Substrate connection". Until the first choice is saved, both sign-in buttons and Next are disabled, voice says the guide is still saving for the sign-in, the placement and the check alike, only one choice reaches the deck, and the guide stays on Credentials.
  it("substrate/setup/002: one sign-in is saved at a time, and other choices and Test connection wait for it", async () => {
    const api = fixtureSubstrateApi({ checkReport: "router-pass", heldSaves: new Set(["claude_sign_in"]) });
    const set = vi.spyOn(api, "set");
    const reportRefused = vi.fn();
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "API key" })).toBeDisabled());
    expect(screen.getByRole("button", { name: "Subscription" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "API key" }));
    act(() => { VOICE_ACTIONS.setClaudeSignIn.run({ setClaudeSignIn: inGuide, reportRefused }, { commandText: "API key" }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/still saving your last choice/));
    act(() => { VOICE_ACTIONS.chooseDefaultPlacement.run({ chooseDefaultPlacement: chooseGuidePlacement, reportRefused }, { commandText: "Substrate" }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/still saving your last choice/));
    expect(set.mock.calls.filter(([, key]) => key === "claude_sign_in")).toHaveLength(1);
    expect(set.mock.calls.filter(([, key]) => key === "default_runs_in")).toHaveLength(0);
    expect(stepTitle()).toBe("Credentials");
    // MD1 fix round 1 (R1-1): the fields Next would save depend on the choice still being saved.
    expect(screen.getByRole("button", { name: "Next" })).toBeDisabled();
    const sentBefore = set.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    const test = vi.spyOn(api, "test");
    act(() => { VOICE_ACTIONS.testSubstrateConnection.run({ reportRefused }); });
    expect(reportRefused).toHaveBeenLastCalledWith(expect.stringMatching(/still saving/));
    expect(test).not.toHaveBeenCalled();
    expect(stepTitle()).toBe("Credentials");
    expect(set.mock.calls).toHaveLength(sentBefore);
  });

  /// Scenario: With Subscription saved, type something that is not a Secret's name into claude_token_secret, then press API key while the deck is slow to save it and press Next. Next stays disabled and the guide stays on Credentials until API key is saved; Next then moves on without sending the abandoned claude_token_secret (MD1 fix round 1, R1-1).
  it("substrate/setup/002: Next waits for a sign-in being saved and drops the token field it hid", async () => {
    const api = fixtureSubstrateApi();
    const fixtureSet = api.set.bind(api);
    let release: () => void = () => {};
    const set = vi.spyOn(api, "set").mockImplementation(async (deck, key, value) => {
      if (key === "claude_sign_in" && value === "api_key") await new Promise<void>((done) => { release = done; });
      return fixtureSet(deck, key, value);
    });
    render(<SubstrateSetupGuide api={api} deckId={DECK} onClose={vi.fn()} />);
    await screen.findByText("Cluster", { exact: true });
    await nextUntil("Credentials");
    fireEvent.click(screen.getByRole("button", { name: "Subscription" }));
    const field = await screen.findByRole("textbox", { name: "claude_token_secret" });
    fireEvent.change(field, { target: { value: `sk-ant-oat01-${"fabricated-not-a-token-".repeat(4)}` } });
    fireEvent.click(screen.getByRole("button", { name: "API key" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Next" })).toBeDisabled());
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(stepTitle()).toBe("Credentials");
    await act(async () => { release(); await Promise.resolve(); });
    await waitFor(() => expect(screen.getByRole("button", { name: "API key" })).toHaveAttribute("aria-pressed", "true"));
    expect(screen.queryByRole("textbox", { name: "claude_token_secret" })).toBeNull();
    await waitFor(() => expect(screen.getByRole("button", { name: "Next" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    await waitFor(() => expect(stepTitle()).toBe("Where agents run"));
    expect(set.mock.calls.filter(([, key]) => key === "claude_token_secret")).toHaveLength(0);
    expect(screen.queryByTestId("substrate-setup-refusal")).toBeNull();
  });
});

describe("signInOf (PRD #2662 MD1)", () => {
  /** Scenario: the words a person says for how Claude Code signs in are read as an API key or a subscription, the daemon's own words included, and words naming neither or both are not read as either. */
  it("reads an API key or a subscription from the user's words", () => {
    for (const words of ["subscription", "my Claude subscription", "Subscription.", "my Max plan", "the setup token", "setup-token"]) expect(signInOf(words), words).toBe("subscription");
    for (const words of ["API key", "the api key", "key", "api_key", "an API"]) expect(signInOf(words), words).toBe("api_key");
    for (const words of [undefined, "", "somehow", "subscription instead of the API key"]) expect(signInOf(words), String(words)).toBeUndefined();
  });
});

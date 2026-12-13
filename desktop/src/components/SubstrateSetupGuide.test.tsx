import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fixtureSubstrateApi } from "../lib/substrate";
import { chooseGuidePlacement, GUIDE_NOT_OPEN, PLACEMENT_NOT_HEARD, placementOf, substrateGuideOpen } from "../lib/substrateSetup";
import { VOICE_ACTIONS } from "../lib/voiceActions";
import { SubstrateSetupGuide } from "./SubstrateSetupGuide";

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
});

describe("placementOf (PRD #2662 M5c)", () => {
  /** Scenario: the words a person says for where agents run are read as this machine or Substrate, and words naming neither or both are not read as either. */
  it("reads this machine or Substrate from the user's words", () => {
    for (const words of ["Substrate", "in substrate", "the cluster", "Kubernetes"]) expect(placementOf(words), words).toBe("substrate");
    for (const words of ["this machine", "locally", "local", "here", "This computer."]) expect(placementOf(words), words).toBe("local");
    for (const words of [undefined, "", "somewhere", "substrate or locally"]) expect(placementOf(words), String(words)).toBeUndefined();
  });
});

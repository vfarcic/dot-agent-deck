import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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

describe("placementOf (PRD #2662 M5c)", () => {
  /** Scenario: the words a person says for where agents run are read as this machine or Substrate, and words naming neither or both are not read as either. */
  it("reads this machine or Substrate from the user's words", () => {
    for (const words of ["Substrate", "in substrate", "the cluster", "Kubernetes"]) expect(placementOf(words), words).toBe("substrate");
    for (const words of ["this machine", "locally", "local", "here", "This computer."]) expect(placementOf(words), words).toBe("local");
    for (const words of [undefined, "", "somewhere", "substrate or locally"]) expect(placementOf(words), String(words)).toBeUndefined();
  });
});

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CLUSTER_SETUP_WORDS as WORDS, fixtureClusterSetupApi, type ClusterSetupApi } from "../lib/clusterSetup";
import { ClusterDeckReadiness, ClusterSetup } from "./ClusterSetup";

/* A made-up key of a shape the deck refuses; never a real one. */
const TOKEN = "ghp_0123456789abcdefghijABCDEFGHIJ0123456789";

function open(api: ClusterSetupApi = fixtureClusterSetupApi(), props: Partial<Parameters<typeof ClusterSetup>[0]> = {}) {
  const onBack = vi.fn();
  const onClose = vi.fn();
  render(<ClusterSetup api={api} onBack={onBack} onClose={onClose} {...props} />);
  return { onBack, onClose };
}

const input = (label: string) => screen.getByLabelText(label) as HTMLInputElement;

async function ready() {
  await screen.findByTestId("cluster-setup-tool-kubectl");
  await screen.findByTestId("cluster-setup-found-r3v13wdk");
}

function fill(values: Record<string, string>) {
  for (const [label, value] of Object.entries(values)) fireEvent.change(input(label), { target: { value } });
}

describe("Set it up by hand (PRD #2662 M9d)", () => {
  /// Scenario: Open Set it up by hand. The screen shows each field with the TUI's label and placeholder, the Cluster chosen from the kubeconfig's contexts with the current one selected, kubectl and helm found with their versions, and the deck the cluster already holds with Add.
  it("desktop/cluster-setup/002: shows the fields, the cluster's contexts, the tools and the decks found", async () => {
    open();
    await ready();
    for (const field of WORDS.fields.filter((entry) => !entry.advanced && entry.field !== "cluster")) {
      expect(input(field.label)).toHaveAttribute("placeholder", field.placeholder);
    }
    const cluster = screen.getByLabelText("Cluster") as HTMLSelectElement;
    expect(cluster.value).toBe("kind-dot");
    expect([...cluster.options].map((option) => option.value)).toEqual(["kind-dot", "prod-eu"]);
    expect(input("Namespace").value).toBe("dot-agent-deck");
    expect(screen.getByTestId("cluster-setup-tool-kubectl")).toHaveTextContent("kubectl v1.36.0 found");
    expect(screen.getByTestId("cluster-setup-tool-helm")).toHaveTextContent("helm v3.16.2+g13654a5 found");
    expect(within(screen.getByTestId("cluster-setup-found-r3v13wdk")).getByRole("button", { name: "Add" })).toBeVisible();
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent("Install");
    fireEvent.click(screen.getByTestId("cluster-setup-advanced"));
    expect(input("Storage class")).toHaveAttribute("placeholder", "the cluster's default");
    expect(screen.getByRole("group", { name: "Credentials" })).toHaveTextContent("none");
  });

  /// Scenario: helm is not on this computer. The screen says so and what to do, and Install reads Show the command.
  it("desktop/cluster-setup/002: without helm, Install reads Show the command and says how to get helm", async () => {
    open(fixtureClusterSetupApi({ helm: "missing" }));
    expect(await screen.findByTestId("cluster-setup-tool-helm")).toHaveTextContent(/helm was not found.*install helm 3\.14 or later/);
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent("Show the command");
  });

  /// Scenario: Paste a made-up key into the Deck name field and into a credential's secret, then press c. The fields stop showing it and say it is not shown, Check refuses the name, and the key is nowhere on the screen or in any field.
  it("desktop/cluster-setup/002: a key typed into a field is refused and never shown", async () => {
    open();
    await ready();
    fill({ "Deck name": TOKEN });
    fireEvent.click(screen.getByTestId("cluster-setup-advanced"));
    fireEvent.click(screen.getByTestId("cluster-setup-add-credential"));
    fireEvent.change(screen.getByLabelText("Secret of credential 1"), { target: { value: TOKEN } });
    await waitFor(() => expect(input("Deck name")).toHaveAttribute("placeholder", WORDS.notShownCredential));
    await waitFor(() => expect(screen.getByLabelText("Secret of credential 1")).toHaveAttribute("placeholder", WORDS.notShownCredential));
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "c" });
    expect(await screen.findByTestId("cluster-setup-refusal-name")).toHaveTextContent("looks like a credential");
    expect(document.body.textContent).not.toContain(TOKEN);
    for (const field of document.querySelectorAll("input")) expect(field.value).not.toContain(TOKEN);
    // Typing over it replaces it.
    fill({ "Deck name": "team-deck" });
    await waitFor(() => expect(input("Deck name").value).toBe("team-deck"));
  });

  /// Scenario: Type a deck name and press c. The check's lines appear in place, in the CLI's marks and words.
  it("desktop/cluster-setup/002: Check shows its lines in place", async () => {
    open();
    await ready();
    fill({ "Deck name": "team-deck" });
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "c" });
    const lines = await screen.findByTestId("cluster-setup-check");
    expect(lines).toHaveTextContent(/\[ok\s*\] Cluster: kind-dot answered/);
    expect(lines).toHaveTextContent("Name: no deck named team-deck in namespace dot-agent-deck");
  });

  /// Scenario: Press i with no agent size: Agent CPU and Agent memory are refused and nothing installs. Give a size and press i: each step is shown done in turn, then the Added screen says the deck is on this computer, waits for the Substrate owner's step with the command to give them, asks again on its own, and Open it now shows the new deck.
  it("desktop/cluster-setup/002: Install shows each step, then the Added screen with readiness and Open it now", async () => {
    const api = fixtureClusterSetupApi();
    const readiness = vi.spyOn(api, "readiness");
    const install = vi.spyOn(api, "install");
    const onOpenDeck = vi.fn<(deck: { name: string; selection?: string }) => string | undefined>(() => undefined);
    open(api, { onOpenDeck, pollMs: 50 });
    await ready();
    fill({ "Deck name": "team-deck" });
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "i" });
    expect(await screen.findByTestId("cluster-setup-refusal-cpu")).toHaveTextContent("give the CPU");
    expect(screen.getByTestId("cluster-setup-refusal-memory")).toBeVisible();
    expect(install).not.toHaveBeenCalled();
    fill({ "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    const added = await screen.findByTestId("cluster-setup-added");
    expect(added).toHaveTextContent("team-deck is on this computer: dot-agent-deck connect team-deck opens it.");
    expect(install).toHaveBeenCalledWith(expect.objectContaining({ name: "team-deck", cpu: "2", memory: "8Gi", context: "kind-dot" }), "install", expect.any(Function));
    const status = await within(added).findByTestId("cluster-readiness");
    expect(status).toHaveTextContent(WORDS.waitingForOwner);
    expect(status).toHaveTextContent("dot-agent-deck cluster-deck owner-commands --context kind-dot --namespace dot-agent-deck --name team-deck");
    await waitFor(() => expect(readiness.mock.calls.length).toBeGreaterThan(1));
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "o" });
    expect(onOpenDeck).toHaveBeenCalledWith({ name: "team-deck", selection: "cluster-k7m2q4xa" });
    onOpenDeck.mockReturnValueOnce("team-deck is not in the Daemon selector yet");
    fireEvent.click(screen.getByRole("button", { name: /Open it now/ }));
    expect(await screen.findByTestId("cluster-setup-message")).toHaveTextContent("not in the Daemon selector yet");
  });

  /// Scenario: The install runs, and its steps are listed as they come, with Back off and Escape doing nothing until it ends.
  it("desktop/cluster-setup/002: the steps are listed while it installs and Escape does not leave", async () => {
    const api = fixtureClusterSetupApi();
    let finish: (() => void) | undefined;
    const install = api.install.bind(api);
    api.install = (form, button, onProgress) => new Promise((resolve, reject) => { finish = () => { install(form, button, onProgress).then(resolve, reject); }; onProgress({ step: "check", update: { update: "running" } }); });
    const { onBack } = open(api);
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    const progress = await screen.findByTestId("cluster-setup-progress");
    expect(progress).toHaveTextContent("Check the cluster");
    expect(progress).toHaveTextContent(WORDS.installing);
    expect(screen.getByTestId("cluster-setup-back")).toBeDisabled();
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(onBack).not.toHaveBeenCalled();
    expect(screen.getByTestId("cluster-setup-progress")).toBeVisible();
    await act(async () => { finish?.(); await Promise.resolve(); });
    expect(await screen.findByTestId("cluster-setup-added")).toBeVisible();
  });

  /// Scenario: Without helm, press Show the command: the screen lists the helm command, the values file and its contents, the command that adds the deck here and the one for the Substrate owner.
  it("desktop/cluster-setup/002: Show the command lists what to run", async () => {
    open(fixtureClusterSetupApi({ helm: "missing" }));
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    const shown = await screen.findByTestId("cluster-setup-shown");
    expect(shown).toHaveTextContent(WORDS.shownLead);
    expect(shown).toHaveTextContent("helm upgrade --install team-deck");
    expect(shown).toHaveTextContent("Values file: /home/dev/.config/dot-agent-deck/cluster-values/dot-agent-deck.team-deck.kind-dot.yaml");
    expect(shown).toHaveTextContent("dot-agent-deck remote add team-deck --kubernetes --context kind-dot --namespace dot-agent-deck");
    expect(shown).toHaveTextContent("dot-agent-deck cluster-deck owner-commands");
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(await screen.findByTestId("cluster-setup-fields")).toBeVisible();
    expect(input("Deck name").value).toBe("team-deck");
  });

  /// Scenario: Press Add on the deck the cluster already holds: it is added here and the Added screen shows it.
  it("desktop/cluster-setup/002: Add on a deck found adds it here", async () => {
    const api = fixtureClusterSetupApi();
    const addFound = vi.spyOn(api, "addFound");
    open(api);
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByTestId("cluster-setup-added")).toHaveTextContent("review is on this computer");
    expect(addFound).toHaveBeenCalledWith("", "kind-dot", "r3v13wdk");
  });

  /// Scenario: On the settings screen, Escape goes back to Add a deck's first step; on the Added screen it closes the dialog.
  it("desktop/cluster-setup/002: Escape goes back from the settings and closes from Added", async () => {
    const { onBack, onClose } = open();
    await ready();
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(onBack).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await screen.findByTestId("cluster-setup-added");
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("A cluster deck's readiness on its section (PRD #2662 M9d)", () => {
  /// Scenario: A cluster deck that is ready shows nothing on its section; one waiting for the Substrate owner shows why and the owner's command, and is asked again on its own until it is ready.
  it("desktop/cluster-setup/003: shows why a deck is not ready, asked again until it is", async () => {
    const quiet = fixtureClusterSetupApi();
    const { unmount } = render(<ClusterDeckReadiness api={quiet} deckId="cluster-k7m2q4xa" pollMs={50} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-deck-readiness")).toBeNull();
    unmount();

    const waiting = fixtureClusterSetupApi({ deckReady: false });
    const ask = vi.spyOn(waiting, "deckReadiness");
    render(<ClusterDeckReadiness api={waiting} deckId="cluster-k7m2q4xa" pollMs={50} />);
    const section = await screen.findByTestId("cluster-deck-readiness");
    expect(section).toHaveTextContent(WORDS.waitingForOwner);
    expect(section).toHaveTextContent("atespace deck-k7m2q4xa does not exist yet");
    await waitFor(() => expect(ask.mock.calls.length).toBeGreaterThan(2));
    ask.mockResolvedValue({ ready: true, checked: true, headline: "Ready", lines: [] });
    await waitFor(() => expect(screen.queryByTestId("cluster-deck-readiness")).toBeNull());
    const settled = ask.mock.calls.length;
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(ask.mock.calls.length).toBe(settled);
  });

  /// Scenario: A deck waiting for the Substrate owner says it is checked again every 60 seconds.
  it("desktop/cluster-setup/003: the section is checked again every minute", async () => {
    render(<ClusterDeckReadiness api={fixtureClusterSetupApi({ deckReady: false })} deckId="cluster-k7m2q4xa" />);
    expect(await screen.findByTestId("cluster-deck-readiness")).toHaveTextContent("Checked again every 60 seconds.");
  });

  /// Scenario: A deck whose readiness could not be asked shows nothing, as the TUI's bottom line does.
  it("desktop/cluster-setup/003: an unchecked deck shows nothing", async () => {
    const api = fixtureClusterSetupApi();
    api.deckReadiness = async () => ({ ready: false, checked: false, headline: "Not checked", lines: [] });
    render(<ClusterDeckReadiness api={api} deckId="cluster-k7m2q4xa" />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-deck-readiness")).toBeNull();
  });
});

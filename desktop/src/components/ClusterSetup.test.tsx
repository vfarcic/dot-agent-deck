import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CLUSTER_SETUP_WORDS as WORDS, fixtureClusterSetupApi, withProgress, type ClusterSetupApi, type InstallProgress } from "../lib/clusterSetup";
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

  /// Scenario: helm is not on this computer. The screen says so and what to do, and the button reads Prepare and show the command.
  it("desktop/cluster-setup/002: without helm, the button reads Prepare and show the command and says how to get helm", async () => {
    open(fixtureClusterSetupApi({ helm: "missing" }));
    expect(await screen.findByTestId("cluster-setup-tool-helm")).toHaveTextContent(/helm was not found.*install helm 3\.14 or later/);
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent("Prepare and show the command");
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

  /// Scenario: A step of the install runs, notes something and fails: its line saying that it runs is gone, and the note and the failure are shown.
  it("desktop/cluster-setup/002: a step that ended no longer shows as running", () => {
    const lines = [
      { step: "check", update: { update: "running" } },
      { step: "check", update: { update: "note", text: "reading the cluster" } },
      { step: "check", update: { update: "failed", text: "no Substrate" } },
    ] as const;
    expect(lines.reduce<InstallProgress[]>(withProgress, []).map((line) => line.update.update)).toEqual(["note", "failed"]);
  });

  /// Scenario: Press i with no agent size: Agent CPU and Agent memory are refused and nothing installs. Give a size and a custom credential that ends in its prefix's space, and press i: the install is given both as typed, each step is shown done in turn, then the Added screen says the deck is on this computer, waits for the Substrate owner's step with the command to give them, asks again on its own, and Open it now shows the new deck.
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
    const custom = { purpose: "custom:models.example.com", secret: "a/b/c,env=MODELS_KEY,prefix=Key " };
    fireEvent.click(screen.getByTestId("cluster-setup-advanced"));
    fireEvent.click(screen.getByTestId("cluster-setup-add-credential"));
    fill({ "What credential 1 is for": custom.purpose, "Secret of credential 1": custom.secret });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    const added = await screen.findByTestId("cluster-setup-added");
    expect(added).toHaveTextContent("team-deck is on this computer: dot-agent-deck connect team-deck opens it.");
    expect(install).toHaveBeenCalledWith(expect.objectContaining({ name: "team-deck", cpu: "2", memory: "8Gi", context: "kind-dot", credentials: [custom] }), "install", expect.any(Function));
    const status = await within(added).findByTestId("cluster-readiness");
    expect(status).toHaveTextContent(WORDS.waitingForOwner);
    expect(status).toHaveTextContent("dot-agent-deck cluster-deck owner-commands --context kind-dot --namespace dot-agent-deck --name team-deck");
    await waitFor(() => expect(readiness.mock.calls.length).toBeGreaterThan(1));
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "o" });
    expect(onOpenDeck).toHaveBeenCalledWith({ name: "team-deck", selection: "cluster:k7m2q4xa" });
    onOpenDeck.mockReturnValueOnce("team-deck is not in the Daemon selector yet");
    fireEvent.click(screen.getByRole("button", { name: /Open it now/ }));
    expect(await screen.findByTestId("cluster-setup-message")).toHaveTextContent("not in the Daemon selector yet");
  });

  /// Scenario: Add a deck whose name looks like a credential, which the app sends hidden. The Added screen shows the hidden words, and the deck's readiness is asked by what names it, never by those words.
  it("desktop/cluster-setup/002: an added deck's hidden name is shown hidden and never used to find it", async () => {
    const api = fixtureClusterSetupApi();
    api.addFound = async () => ({ name: WORDS.notShownCredential, selection: "cluster:r3v13wdk" });
    api.readiness = vi.fn(async () => ({ ready: true, checked: true, headline: "Ready", lines: [] }));
    open(api);
    await ready();
    fireEvent.click(screen.getByTestId("cluster-setup-add-r3v13wdk"));
    expect(await screen.findByTestId("cluster-setup-added")).toHaveTextContent(`${WORDS.notShownCredential} is on this computer`);
    await waitFor(() => expect(api.readiness).toHaveBeenCalledWith("cluster:r3v13wdk"));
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

  /// Scenario: Without helm, press Prepare and show the command, then Write them and show the command: the screen lists the helm command, the values file and its contents, the command that adds the deck here and the one for the Substrate owner.
  it("desktop/cluster-setup/002: Prepare and show the command lists what to run", async () => {
    open(fixtureClusterSetupApi({ helm: "missing" }));
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    fireEvent.click(await screen.findByTestId("cluster-setup-confirm"));
    const shown = await screen.findByTestId("cluster-setup-shown");
    expect(shown).toHaveTextContent(WORDS.shownLead);
    expect(shown).toHaveTextContent("helm install team-deck");
    expect(shown).toHaveTextContent("Values file: /home/dev/.config/dot-agent-deck/cluster-values/dot-agent-deck.team-deck.3f9c2a7d41e08b56.yaml");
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

describe("Set it up by hand, the review's and the audit's fixes (PRD #2662 M9d)", () => {
  /// Scenario: Without helm, fill the form and press Prepare and show the command. Nothing is written yet: the screen says what it writes in which cluster and namespace and on this computer; Back returns to the settings without installing, and Write them and show the command runs it.
  it("desktop/cluster-setup/005: Prepare and show the command says what it writes before it writes", async () => {
    const api = fixtureClusterSetupApi({ helm: "missing" });
    const install = vi.spyOn(api, "install");
    open(api);
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "i" });
    const confirm = await screen.findByTestId("cluster-setup-confirm-writes");
    expect(confirm).toHaveTextContent(WORDS.showCommandLead);
    expect(confirm).toHaveTextContent("In the cluster of context kind-dot: the namespace dot-agent-deck");
    expect(confirm).toHaveTextContent("link Secrets");
    expect(confirm).toHaveTextContent("On this computer: the values file /home/dev/.config/dot-agent-deck/cluster-values/");
    expect(confirm).toHaveTextContent(WORDS.showCommandTail);
    expect(screen.getByTestId("cluster-setup-confirm")).toHaveTextContent(WORDS.confirmWrite);
    expect(install).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("cluster-setup-back"));
    expect(await screen.findByTestId("cluster-setup-fields")).toBeVisible();
    expect(install).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    await screen.findByTestId("cluster-setup-confirm-writes");
    fireEvent.keyDown(screen.getByTestId("cluster-setup"), { key: "Escape" });
    expect(await screen.findByTestId("cluster-setup-fields")).toBeVisible();
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    fireEvent.click(await screen.findByTestId("cluster-setup-confirm"));
    await screen.findByTestId("cluster-setup-shown");
    expect(install).toHaveBeenCalledWith(expect.objectContaining({ name: "team-deck" }), "show_command", expect.any(Function));
  });

  /// Scenario: Without helm, press Prepare and show the command, then change the deck's name before the list of what it writes arrives. The late list for the old name opens no confirmation; pressing again lists the new name, and Write them and show the command installs exactly the values that list was made from.
  it("desktop/cluster-setup/005: a confirmation is for the values it lists, and a late list for older values is dropped", async () => {
    const base = fixtureClusterSetupApi({ helm: "missing" });
    let hold = true;
    let release: (() => void) | undefined;
    const api: ClusterSetupApi = {
      ...base,
      showCommandWrites: (form) => (hold ? new Promise((resolve, reject) => { release = () => void base.showCommandWrites(form).then(resolve, reject); }) : base.showCommandWrites(form)),
    };
    const install = vi.spyOn(api, "install");
    open(api);
    await ready();
    fill({ "Deck name": "old-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    fill({ "Deck name": "new-deck" });
    await act(async () => { release?.(); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-setup-confirm-writes")).toBeNull();
    expect(screen.getByTestId("cluster-setup-fields")).toBeVisible();
    hold = false;
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    const confirm = await screen.findByTestId("cluster-setup-confirm-writes");
    expect(confirm).toHaveTextContent("dot-agent-deck.new-deck.");
    expect(confirm).not.toHaveTextContent("old-deck");
    fireEvent.click(screen.getByTestId("cluster-setup-confirm"));
    await screen.findByTestId("cluster-setup-shown");
    expect(install).toHaveBeenCalledTimes(1);
    expect(install).toHaveBeenCalledWith(expect.objectContaining({ name: "new-deck" }), "show_command", expect.any(Function));
  });

  /// Scenario: Tab to a found deck's Add button and press a, as a in the TUI adds the selected found deck. The deck is added and its readiness shown; a typed into a field is only typing.
  it("desktop/cluster-setup/010: a adds the found deck the keyboard is on, as in the TUI", async () => {
    const api = fixtureClusterSetupApi();
    const addFound = vi.spyOn(api, "addFound");
    open(api);
    await ready();
    fireEvent.keyDown(input("Deck name"), { key: "a" });
    expect(addFound).not.toHaveBeenCalled();
    const add = within(screen.getByTestId("cluster-setup-found-r3v13wdk")).getByRole("button", { name: "Add" });
    add.focus();
    fireEvent.keyDown(add, { key: "a" });
    await screen.findByTestId("cluster-setup-added");
    expect(addFound).toHaveBeenCalledWith(expect.any(String), "kind-dot", "r3v13wdk");
  });

  /// Scenario: Without helm, press Prepare and show the command twice, let the second list open the confirmation and confirm it, then let the first list arrive while the install runs. The install's progress stays on screen and the dialog stays busy.
  it("desktop/cluster-setup/009: a list that arrives during an install leaves the install's screen and busy state alone", async () => {
    const base = fixtureClusterSetupApi({ helm: "missing" });
    const releases: Array<() => void> = [];
    const api: ClusterSetupApi = {
      ...base,
      showCommandWrites: (form) => new Promise((resolve, reject) => { releases.push(() => void base.showCommandWrites(form).then(resolve, reject)); }),
      install: () => new Promise(() => {}),
    };
    const onBusyChange = vi.fn();
    open(api, { onBusyChange });
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    await act(async () => { await Promise.resolve(); });
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    expect(releases).toHaveLength(2);
    await act(async () => { releases[1](); await Promise.resolve(); await Promise.resolve(); });
    fireEvent.click(await screen.findByTestId("cluster-setup-confirm"));
    expect(screen.getByTestId("cluster-setup-progress")).toBeVisible();
    expect(onBusyChange).toHaveBeenLastCalledWith(true);
    await act(async () => { releases[0](); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-setup-confirm-writes")).toBeNull();
    expect(screen.getByTestId("cluster-setup-progress")).toBeVisible();
    expect(onBusyChange).toHaveBeenLastCalledWith(true);
  });

  /// Scenario: Without helm, on a cluster whose Substrate version cannot be read, press c. The button reads Prepare and show the command anyway, and what it runs accepts the version.
  it("desktop/cluster-setup/005: without helm, an unread Substrate version is accepted through the command route", async () => {
    const api = fixtureClusterSetupApi({ helm: "missing", substrate: "unread" });
    const install = vi.spyOn(api, "install");
    open(api);
    await ready();
    fill({ "Deck name": "team-deck", "Agent CPU": "2", "Agent memory": "8Gi" });
    fireEvent.click(screen.getByTestId("cluster-setup-check-button"));
    expect(await screen.findByTestId("cluster-setup-check")).toHaveTextContent("its version could not be read");
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent("Prepare and show the command anyway");
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    fireEvent.click(await screen.findByTestId("cluster-setup-confirm"));
    await screen.findByTestId("cluster-setup-shown");
    expect(install).toHaveBeenCalledWith(expect.anything(), "show_command_anyway", expect.any(Function));
  });

  /// Scenario: Paste a made-up key into Deck name while the deck's review has not answered, then while it fails. The field never shows it as text, and Check and Install are refused until the review answers for what is typed.
  it("desktop/cluster-setup/006: a field is not shown as text, and Check and Install wait, until the review answers", async () => {
    const base = fixtureClusterSetupApi();
    let pending: { resolve: () => void; reject: (error: Error) => void } | undefined;
    let held = false;
    const api: ClusterSetupApi = {
      ...base,
      review: (form) => (held ? new Promise((resolve, reject) => { pending = { resolve: () => void base.review(form).then(resolve), reject }; }) : base.review(form)),
    };
    const install = vi.spyOn(api, "install");
    const check = vi.spyOn(api, "check");
    open(api);
    await ready();
    held = true;
    fill({ "Deck name": TOKEN });
    expect(input("Deck name")).toHaveAttribute("type", "password");
    fireEvent.click(screen.getByTestId("cluster-setup-check-button"));
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    expect(check).not.toHaveBeenCalled();
    expect(install).not.toHaveBeenCalled();
    expect(screen.getByTestId("cluster-setup-message")).toHaveTextContent("still being checked");
    // The review fails: still not shown, still refused.
    await act(async () => { pending?.reject(new Error("the window lost the app.")); await Promise.resolve(); });
    expect(input("Deck name")).toHaveAttribute("type", "password");
    fireEvent.click(screen.getByTestId("cluster-setup-install"));
    expect(install).not.toHaveBeenCalled();
    expect(screen.getByTestId("cluster-setup-message")).toHaveTextContent("could not be checked: the window lost the app. Check and Install wait");
    // A review that answers hides it.
    fill({ "Deck name": `${TOKEN}x` });
    await act(async () => { pending?.resolve(); await Promise.resolve(); await Promise.resolve(); });
    await waitFor(() => expect(input("Deck name")).toHaveAttribute("placeholder", WORDS.notShownCredential));
    expect(input("Deck name").value).toBe("");
    // A plain value is text once it is reviewed.
    held = false;
    fill({ "Deck name": "team-deck" });
    await waitFor(() => expect(input("Deck name")).toHaveAttribute("type", "text"));
    expect(input("Deck name").value).toBe("team-deck");
  });

  /// Scenario: Press c on kind-dot, then choose prod-eu before the check answers. kind-dot's lines and its Install anyway never appear beside prod-eu; a finished check is cleared by changing the deck's name too.
  it("desktop/cluster-setup/007: a check for another cluster or other values is not shown", async () => {
    const base = fixtureClusterSetupApi({ substrate: "unread" });
    let finish: (() => void) | undefined;
    const api: ClusterSetupApi = {
      ...base,
      check: (form) => new Promise((resolve) => { finish = () => void base.check(form).then(resolve); }),
    };
    open(api);
    await ready();
    fill({ "Deck name": "team-deck" });
    fireEvent.click(screen.getByTestId("cluster-setup-check-button"));
    fireEvent.change(screen.getByLabelText("Cluster"), { target: { value: "prod-eu" } });
    await act(async () => { finish?.(); await Promise.resolve(); await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-setup-check")).toBeNull();
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent(/^\s*Install\s*$/);
    // A check that finishes, then a change to another field, clears it.
    fireEvent.click(screen.getByTestId("cluster-setup-check-button"));
    await act(async () => { finish?.(); await Promise.resolve(); await Promise.resolve(); });
    expect(await screen.findByTestId("cluster-setup-check")).toBeVisible();
    expect(screen.getByTestId("cluster-setup-install")).toHaveTextContent("Install anyway");
    fill({ "Deck name": "other-deck" });
    expect(screen.queryByTestId("cluster-setup-check")).toBeNull();
    expect(screen.getByTestId("cluster-setup-install")).not.toHaveTextContent("anyway");
  });
});

describe("A cluster deck's readiness on its section (PRD #2662 M9d)", () => {
  /// Scenario: A cluster deck that is ready shows nothing on its section; one waiting for the Substrate owner shows why and the owner's command, and is asked again on its own until it is ready.
  it("desktop/cluster-setup/003: shows why a deck is not ready, asked again until it is", async () => {
    const quiet = fixtureClusterSetupApi();
    const { unmount } = render(<ClusterDeckReadiness api={quiet} deckId="cluster:k7m2q4xa" pollMs={50} />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-deck-readiness")).toBeNull();
    unmount();

    const waiting = fixtureClusterSetupApi({ deckReady: false });
    const ask = vi.spyOn(waiting, "deckReadiness");
    render(<ClusterDeckReadiness api={waiting} deckId="cluster:k7m2q4xa" pollMs={50} />);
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
    render(<ClusterDeckReadiness api={fixtureClusterSetupApi({ deckReady: false })} deckId="cluster:k7m2q4xa" />);
    expect(await screen.findByTestId("cluster-deck-readiness")).toHaveTextContent("Checked again every 60 seconds.");
  });

  /// Scenario: A deck whose readiness could not be asked shows nothing, as the TUI's bottom line does.
  it("desktop/cluster-setup/003: an unchecked deck shows nothing", async () => {
    const api = fixtureClusterSetupApi();
    api.deckReadiness = async () => ({ ready: false, checked: false, headline: "Not checked", lines: [] });
    render(<ClusterDeckReadiness api={api} deckId="cluster:k7m2q4xa" />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.queryByTestId("cluster-deck-readiness")).toBeNull();
  });
});

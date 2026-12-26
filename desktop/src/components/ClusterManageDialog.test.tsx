import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CLUSTER_SETUP_WORDS as WORDS, FIXTURE_CLIENT_VERSION, fixtureClusterSetupApi, type ClusterSetupApi, type Managed } from "../lib/clusterSetup";
import { ClusterManageDialog, type ClusterManageOpening } from "./ClusterManageDialog";

/* A made-up key of a shape the deck refuses; never a real one. */
const TOKEN = "ghp_0123456789abcdefghijABCDEFGHIJ0123456789";
const DECK = "deck-9f2c7a41b0d35e68";
const REMOVE: ClusterManageOpening = { request: { kind: "remove", selection: DECK } };

function open(opening: ClusterManageOpening, api: ClusterSetupApi = fixtureClusterSetupApi()) {
  const onClose = vi.fn();
  render(<ClusterManageDialog api={api} opening={opening} onClose={onClose} />);
  return { onClose, api };
}

const dialog = () => screen.getByTestId("cluster-manage-dialog");
const confirm = () => screen.findByTestId("cluster-manage-confirm");

/** Lay the dialog out `content` tall in a window that shows `shown` of it; jsdom lays nothing out. */
function laidOut(content: number, shown: () => number) {
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(() => content);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(shown);
}

afterEach(() => vi.restoreAllMocks());

describe("Remove deck, Upgrade and Change credentials (PRD #2662 M9e)", () => {
  /// Scenario: Open Remove deck on a deck in a cluster. The dialog names the deck, its agents once the deck has said how many, and what is not deleted; Remove deck runs it, each step shows as it ends, and Close leaves.
  it("desktop/cluster-setup/012: Remove deck asks in the TUI's words, runs and shows each step", async () => {
    const { api, onClose } = open(REMOVE);
    const run = vi.spyOn(api, "manage");
    const button = await confirm();
    expect(button).toHaveTextContent(WORDS.removeDeck);
    expect(dialog()).toHaveAccessibleName("Remove deck team-deck");
    await waitFor(() => expect(screen.getByTestId("cluster-manage-warning")).toHaveTextContent("This deletes team-deck and its 2 agents."));
    expect(screen.getByTestId("cluster-manage-detail")).toHaveTextContent(WORDS.notDeleted);
    expect(run).not.toHaveBeenCalled();
    fireEvent.click(button);
    expect(run).toHaveBeenCalledWith(REMOVE.request, expect.any(Function));
    const result = await screen.findByTestId("cluster-manage-result");
    expect(result).toHaveClass("is-ok");
    expect(screen.getByTestId("cluster-manage-log")).toHaveTextContent("✓ Uninstall the deck");
    fireEvent.click(screen.getByTestId("cluster-manage-close"));
    expect(onClose).toHaveBeenCalledOnce();
  });

  /// Scenario: A removal ends incomplete, and another cannot be asked about. The first shows the deck's lines with the command to run by hand as a failure; the second shows why and offers only Close.
  it("desktop/cluster-setup/012: a removal that did not finish shows what is left", async () => {
    open(REMOVE, fixtureClusterSetupApi({ removal: "incomplete" }));
    fireEvent.click(await confirm());
    const result = await screen.findByTestId("cluster-manage-result");
    expect(result).toHaveClass("is-failed");
    expect(result).toHaveTextContent("Removal is incomplete");
    expect(within(result).getByText("kubectl ate --context prod delete actor a-1 -a dot-agent-deck-k7m2q4xa")).toBeVisible();
  });

  it("desktop/cluster-setup/012: a deck that is not on this computer is not asked about", async () => {
    const api = fixtureClusterSetupApi();
    api.manageQuestion = () => Promise.reject(new Error("That deck is not on this computer."));
    open(REMOVE, api);
    expect(await screen.findByTestId("cluster-manage-result")).toHaveTextContent("That deck is not on this computer.");
    expect(screen.queryByTestId("cluster-manage-confirm")).not.toBeInTheDocument();
    expect(screen.getByTestId("cluster-manage-close")).toBeVisible();
  });

  /// Scenario: Confirm a removal that is still running, then press Escape and click outside. The dialog stays open until the removal ends, and Escape then closes it.
  it("desktop/cluster-setup/012: the dialog stays open while a change runs", async () => {
    let end: (done: Managed) => void = () => undefined;
    const api = fixtureClusterSetupApi();
    api.manage = (_request, onLine) => new Promise((resolve) => { onLine("✓ Check your access: installed by Helm"); end = resolve; });
    const { onClose } = open(REMOVE, api);
    fireEvent.click(await confirm());
    expect(dialog()).toHaveTextContent(WORDS.running);
    expect(dialog()).toHaveTextContent("✓ Check your access");
    fireEvent.keyDown(dialog(), { key: "Escape" });
    fireEvent.mouseDown(dialog().parentElement!);
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => end({ lines: ["done"], ok: true, forgotten: true }));
    fireEvent.keyDown(dialog(), { key: "Escape" });
    expect(onClose).toHaveBeenCalledOnce();
  });

  /// Scenario: Open Upgrade for every deck in a cluster. The dialog shows the GitOps warning once and names the decks; Upgrade runs exactly the decks the question named, and each deck's result shows.
  it("desktop/cluster-setup/013: Upgrade warns about GitOps, names the decks and upgrades those", async () => {
    const { api } = open({ request: { kind: "upgrade", selections: [] } });
    const run = vi.spyOn(api, "manage");
    const button = await confirm();
    expect(dialog()).toHaveAccessibleName(WORDS.upgradeAll);
    expect(screen.getByTestId("cluster-manage-warning")).toHaveTextContent(WORDS.upgradeWarning);
    expect(screen.getByTestId("cluster-manage-detail")).toHaveTextContent("team-deck, review");
    fireEvent.click(button);
    expect(run).toHaveBeenCalledWith({ kind: "upgrade", selections: ["deck-k7m2q4xa", "deck-r3v13wdk"] }, expect.any(Function));
    expect(await screen.findByTestId("cluster-manage-result")).toHaveTextContent(`review runs ${FIXTURE_CLIENT_VERSION}.`);
  });

  /// Scenario: The window is too short for the whole of the warning, so Upgrade is off and the dialog says to make the window bigger; made bigger, Upgrade works.
  it("desktop/cluster-setup/014: a warning that is not shown whole cannot be confirmed", async () => {
    let shown = 120;
    laidOut(300, () => shown);
    const { api } = open({ request: { kind: "upgrade", selections: [DECK] } });
    const run = vi.spyOn(api, "manage");
    const button = await confirm();
    expect(button).toBeDisabled();
    expect(screen.getByTestId("cluster-manage-too-small")).toHaveTextContent(WORDS.warningTooSmall);
    fireEvent.click(button);
    expect(run).not.toHaveBeenCalled();
    shown = 300;
    fireEvent(window, new Event("resize"));
    expect(button).toBeEnabled();
    expect(screen.queryByTestId("cluster-manage-too-small")).not.toBeInTheDocument();
  });

  /// Scenario: Open Change credentials with the deck's list, change a Secret, type a custom credential that ends in its prefix's space, and press Apply. The confirmation shows the GitOps warning and the new list, Back returns to the list as edited, and Apply again and confirm sends it, the prefix's space with it.
  it("desktop/cluster-setup/015: Change credentials edits the list, confirms it and applies it", async () => {
    const CUSTOM = { purpose: "custom:models.example.com", secret: "agent-secrets/own/key,header=x-key,env=MODELS_KEY,prefix=Key " };
    const onDone = vi.fn();
    const { api } = open({ request: { kind: "credentials", selection: DECK, rows: [{ purpose: "anthropic", secret: "agent-secrets/anthropic/api-key" }, { ...CUSTOM, secret: "" }] }, onDone });
    const run = vi.spyOn(api, "manage");
    expect(dialog()).toHaveTextContent(WORDS.credentialsLead);
    await act(async () => { fireEvent.change(screen.getByLabelText("Secret of credential 1"), { target: { value: "other/anthropic/api-key" } }); });
    await act(async () => { fireEvent.change(screen.getByLabelText("Secret of credential 2"), { target: { value: CUSTOM.secret } }); });
    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    await confirm();
    expect(screen.getByTestId("cluster-manage-warning")).toHaveTextContent(WORDS.changeWarning);
    expect(screen.getByTestId("cluster-manage-detail")).toHaveTextContent(`anthropic from other/anthropic/api-key; ${CUSTOM.purpose} from ${CUSTOM.secret.trim()}`);
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect((screen.getByLabelText("Secret of credential 1") as HTMLInputElement).value).toBe("other/anthropic/api-key");
    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    fireEvent.click(await confirm());
    expect(run).toHaveBeenCalledWith({ kind: "credentials", selection: DECK, rows: [{ purpose: "anthropic", secret: "other/anthropic/api-key" }, CUSTOM] }, expect.any(Function));
    await screen.findByTestId("cluster-manage-result");
    expect(onDone).toHaveBeenCalledWith(expect.objectContaining({ ok: true }));
  });

  /// Scenario: Press Apply for one list, press Back before its question is answered, change the Secret and press Apply again. The first answer, arriving late, opens nothing; the second one's list is what is shown, and exactly that list is sent.
  it("desktop/cluster-setup/015: the list that is confirmed is the list that is sent", async () => {
    const api = fixtureClusterSetupApi();
    const answer = api.manageQuestion;
    const held: (() => void)[] = [];
    api.manageQuestion = (request, count) => new Promise((resolve, reject) => { held.push(() => { answer(request, count).then(resolve, reject); }); });
    const run = vi.spyOn(api, "manage");
    open({ request: { kind: "credentials", selection: "cluster:k7m2q4xa", rows: [{ purpose: "anthropic", secret: "first/anthropic/api-key" }] } }, api);
    const edit = (value: string) => act(async () => { fireEvent.change(screen.getByLabelText("Secret of credential 1"), { target: { value } }); });

    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await edit("second/anthropic/api-key");
    await act(async () => held[0]());
    expect(dialog()).toHaveAttribute("data-stage", "choose");

    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await edit("third/anthropic/api-key");
    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    await act(async () => held[2]());
    await act(async () => held[1]());
    expect(screen.getByTestId("cluster-manage-detail")).toHaveTextContent("anthropic from third/anthropic/api-key");
    fireEvent.click(screen.getByTestId("cluster-manage-confirm"));
    expect(run).toHaveBeenCalledExactlyOnceWith({ kind: "credentials", selection: "deck-k7m2q4xa", rows: [{ purpose: "anthropic", secret: "third/anthropic/api-key" }] }, expect.any(Function));
  });

  /// Scenario: Open Remove deck and press Enter without moving to a button: it is confirmed, and once it is done Enter closes the dialog. In a window too short for the warning Enter does nothing, nor does Enter held down, nor Enter on Cancel, which cancels.
  it("desktop/cluster-setup/017: Enter confirms a warning shown whole, and closes the result", async () => {
    let shown = 120;
    laidOut(300, () => shown);
    const { api, onClose } = open(REMOVE);
    const run = vi.spyOn(api, "manage");
    await confirm();
    expect(dialog()).toHaveFocus();
    fireEvent.keyDown(dialog(), { key: "Enter" });
    shown = 300;
    fireEvent(window, new Event("resize"));
    fireEvent.keyDown(dialog(), { key: "Enter", repeat: true });
    fireEvent.keyDown(screen.getByTestId("cluster-manage-cancel"), { key: "Enter" });
    expect(run).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog(), { key: "Enter" });
    fireEvent.keyDown(dialog(), { key: "Enter" });
    expect(run).toHaveBeenCalledOnce();
    await screen.findByTestId("cluster-manage-result");
    fireEvent.keyDown(dialog(), { key: "Enter" });
    expect(onClose).toHaveBeenCalledOnce();
  });

  /// Scenario: In Change credentials press `a` in a Secret's field, which only types, then `a` outside the fields. The second opens the confirmation, and Enter there applies the list.
  it("desktop/cluster-setup/017: a applies the credentials list outside a field", async () => {
    const { api } = open({ request: { kind: "credentials", selection: DECK, rows: [{ purpose: "anthropic", secret: "agent-secrets/anthropic/api-key" }] } });
    const run = vi.spyOn(api, "manage");
    fireEvent.keyDown(screen.getByLabelText("Secret of credential 1"), { key: "a" });
    fireEvent.keyDown(dialog(), { key: "a", ctrlKey: true });
    expect(dialog()).toHaveAttribute("data-stage", "choose");
    fireEvent.keyDown(dialog(), { key: "a" });
    await confirm();
    expect(run).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog(), { key: "Enter" });
    expect(run).toHaveBeenCalledOnce();
    await screen.findByTestId("cluster-manage-result");
  });

  /// Scenario: Paste a made-up key as a credential's Secret and press Apply. The field stops showing it, the list is refused, nothing runs, and the key is nowhere on the screen or in a field.
  it("desktop/cluster-setup/015: a key in the credentials list is refused and never shown", async () => {
    const { api } = open({ request: { kind: "credentials", selection: DECK, rows: [{ purpose: "anthropic", secret: "" }] } });
    const run = vi.spyOn(api, "manage");
    await act(async () => { fireEvent.change(screen.getByLabelText("Secret of credential 1"), { target: { value: TOKEN } }); });
    fireEvent.click(screen.getByTestId("cluster-manage-apply"));
    expect(await screen.findByRole("alert")).toHaveTextContent("it looks like a credential");
    expect(document.body.innerHTML).not.toContain(TOKEN);
    expect([...document.querySelectorAll("input")].some((field) => field.value.includes(TOKEN))).toBe(false);
    expect(run).not.toHaveBeenCalled();
  });
});

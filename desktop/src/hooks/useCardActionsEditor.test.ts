import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { CardCatalogEdit, EditableCardAction, EditableCardCatalog } from "../types";
import { openCardActionsEditorFor, useCardActionsEditor, type CardActionsDaemon } from "./useCardActionsEditor";

/* PR #2491 decision 2026-11-25 — the Card actions editor is bound to one daemon, the one whose ⋯ menu opened it. */

const LOCAL: CardActionsDaemon = { deckId: "deck-local", name: "Local daemon", editable: true };
const BUILD: CardActionsDaemon = { deckId: "deck-build-box", name: "deploy@build-box", editable: true };

function editorOver(daemons: CardActionsDaemon[]) {
  const runtime = {
    readCardCatalog: vi.fn(async () => ({ actions: [], errors: [], user_config: null })),
    editCardCatalog: vi.fn(),
  };
  const hook = renderHook(({ list }) => useCardActionsEditor({ runtime, daemons: list }), { initialProps: { list: daemons } });
  return { runtime, hook };
}

describe("opening the Card actions editor from a daemon's menu (PR #2491 decision 2026-11-25)", () => {
  /// Scenario: With two daemons showing cards, choose Card actions on the second daemon's ⋯ menu: its editor opens and reads its list. Choosing it for a daemon the dashboard does not show opens nothing and says why, and the editor stays where it was.
  it("Card actions opens the editor of the daemon whose menu was used", async () => {
    const said: string[] = [];
    const report = { reportRefused: (sentence: string) => { said.push(sentence); } };
    const two = editorOver([LOCAL, BUILD]);
    await act(async () => { openCardActionsEditorFor({ ...two.hook.result.current.controls, ...report }, BUILD.deckId); });
    expect(said).toEqual([]);
    expect(two.hook.result.current.view?.daemon.deckId).toBe(BUILD.deckId);
    expect(two.runtime.readCardCatalog).toHaveBeenCalledExactlyOnceWith(BUILD.deckId, undefined);

    await act(async () => { openCardActionsEditorFor({ ...two.hook.result.current.controls, ...report }, "deck-moon"); });
    expect(said).toEqual(["That daemon is not on the dashboard, or shows no cards, so its card actions cannot be shown."]);
    expect(two.hook.result.current.view?.daemon.deckId, "the editor stays where it was").toBe(BUILD.deckId);

    expect(two.hook.result.current.offeredFor(BUILD.deckId)).toBe(true);
    expect(two.hook.result.current.offeredFor("deck-moon")).toBe(false);
  });
});

describe("a daemon restarted under the same deck (PR #2491 review, Qodo 2)", () => {
  /// Scenario: The editor is open on a daemon whose read of the card actions is still under way when the daemon restarts as another process under the same deck. The editor reads the list again from the new process, and the old process's late answer never fills it. With the new list on screen and a form open, a save is under way when the daemon restarts once more: the form closes, the list is read again, and the save's late answer changes nothing.
  it("reads again on a new daemon process, dropping the old process's reads and writes", async () => {
    type Catalog = { actions: { name: string }[]; errors: string[]; user_config: string | null };
    const catalog = (name: string): Catalog => ({ actions: [{ name, label: name, description: "", prompt: "p", icon: null, placement: "card", confirm: false, always: false, source: "user", default: false, overrides_default: false, hidden: false } as never], errors: [], user_config: null });
    const reads: ((answer: Catalog) => void)[] = [];
    const writes: ((answer: Catalog) => void)[] = [];
    const runtime = {
      readCardCatalog: vi.fn(() => new Promise<Catalog>((resolve) => { reads.push(resolve); })),
      editCardCatalog: vi.fn(() => new Promise<Catalog>((resolve) => { writes.push(resolve); })),
    };
    const at = (instanceId: string): CardActionsDaemon[] => [{ ...LOCAL, instanceId }];
    const hook = renderHook(({ list }) => useCardActionsEditor({ runtime: runtime as never, daemons: list }), { initialProps: { list: at("process-a") } });
    act(() => { hook.result.current.controls.openCardActionsEditor(LOCAL.deckId); });
    expect(runtime.readCardCatalog).toHaveBeenCalledTimes(1);

    hook.rerender({ list: at("process-b") });
    expect(runtime.readCardCatalog, "the new process's list is read").toHaveBeenCalledTimes(2);
    await act(async () => { reads[0](catalog("from-a")); });
    expect(hook.result.current.view?.catalog, "the old process's answer is dropped").toBeUndefined();
    await act(async () => { reads[1](catalog("from-b")); });
    expect(hook.result.current.view?.catalog?.actions.map((action) => action.name)).toEqual(["from-b"]);

    act(() => { hook.result.current.controls.addCardAction(); });
    act(() => { hook.result.current.setField("name", "ship"); });
    act(() => { hook.result.current.controls.saveCardAction(); });
    expect(runtime.editCardCatalog).toHaveBeenCalledTimes(1);
    hook.rerender({ list: at("process-c") });
    expect(hook.result.current.view?.form, "the form made from the old list closes").toBeUndefined();
    expect(runtime.readCardCatalog).toHaveBeenCalledTimes(3);
    await act(async () => { writes[0](catalog("saved-on-b")); });
    expect(hook.result.current.view?.catalog, "the old process's save answer is dropped").toBeUndefined();
    await act(async () => { reads[2](catalog("from-c")); });
    expect(hook.result.current.view?.catalog?.actions.map((action) => action.name)).toEqual(["from-c"]);

    hook.rerender({ list: at("process-c") });
    expect(runtime.readCardCatalog, "the same process is not read again").toHaveBeenCalledTimes(3);
  });
});

describe("a late answer batched with a daemon restart (PR #2491 audit, A2)", () => {
  const action = (label: string): EditableCardAction => ({ name: "ship", label, description: "", prompt: "Ship it.", icon: null, placement: "card", confirm: false, always: false, source: "user", default: false, overridden: false, hidden: false });
  const catalogOf = (label: string): EditableCardCatalog => ({ actions: [action(label)], errors: [], user_config: null });
  const at = (instanceId: string): CardActionsDaemon[] => [{ ...LOCAL, instanceId }];

  /// Scenario: A Save and a confirmed removal made from one daemon process's list are each sent bound to that process. Then an edit form is open when the daemon restarts as another process, and Save is pressed; once the new process's list is read, a removal confirmation is open when the daemon restarts once more, and Confirm Remove is pressed. Neither press sends anything, so no edit made from an old list reaches the new process.
  it("desktop/agent-cards/131: a save or a removal is bound to the process whose list the user saw", async () => {
    const reads: ((answer: EditableCardCatalog) => void)[] = [];
    const runtime = {
      readCardCatalog: vi.fn((_deckId: string, _instanceId?: string) => new Promise<EditableCardCatalog>((resolve) => { reads.push(resolve); })),
      editCardCatalog: vi.fn(async (_deckId: string, _edit: CardCatalogEdit, _instanceId?: string) => catalogOf("Ship staging")),
    };
    const hook = renderHook(({ list }) => useCardActionsEditor({ runtime, daemons: list }), { initialProps: { list: at("process-a") } });
    act(() => { hook.result.current.controls.openCardActionsEditor(LOCAL.deckId); });
    await act(async () => { reads[0](catalogOf("Ship staging")); });
    expect(runtime.readCardCatalog).toHaveBeenLastCalledWith(LOCAL.deckId, "process-a");
    act(() => { hook.result.current.controls.editCardAction("ship"); });
    await act(async () => { hook.result.current.controls.saveCardAction(); });
    expect(runtime.editCardCatalog).toHaveBeenLastCalledWith(LOCAL.deckId, expect.objectContaining({ kind: "update", base: action("Ship staging") }), "process-a");
    act(() => { hook.result.current.controls.removeCardAction("ship"); });
    await act(async () => { hook.result.current.controls.confirmRemoveCardAction(); });
    expect(runtime.editCardCatalog).toHaveBeenLastCalledWith(LOCAL.deckId, { kind: "remove", name: "ship", base: action("Ship staging") }, "process-a");

    /* A form from `process-a`'s list is open when the daemon restarts: Save is pressed and sends nothing. */
    act(() => { hook.result.current.controls.editCardAction("ship"); });
    expect(hook.result.current.view?.form?.values.label).toBe("Ship staging");
    hook.rerender({ list: at("process-b") });
    expect(hook.result.current.view?.form).toBeUndefined();
    expect(hook.result.current.view?.catalog).toBeUndefined();
    let saved: string | undefined;
    await act(async () => { saved = hook.result.current.controls.saveCardAction(); });
    expect(saved, "Save answers in words that no form is open").toBe("No card action form is open.");
    expect(runtime.editCardCatalog, "Save sent nothing after the restart").toHaveBeenCalledTimes(2);

    /* A removal confirmation from `process-b`'s list is open when the daemon restarts again: Confirm Remove sends nothing. */
    await act(async () => { reads[1](catalogOf("Deploy production")); });
    expect(runtime.readCardCatalog).toHaveBeenLastCalledWith(LOCAL.deckId, "process-b");
    act(() => { hook.result.current.controls.removeCardAction("ship"); });
    expect(hook.result.current.view?.removing?.label).toBe("Deploy production");
    hook.rerender({ list: at("process-c") });
    expect(hook.result.current.view?.removing).toBeUndefined();
    let confirmed: string | undefined;
    await act(async () => { confirmed = hook.result.current.controls.confirmRemoveCardAction(); });
    expect(confirmed, "Confirm Remove answers in words that nothing is being removed").toBe("The editor is not asking to remove anything.");
    expect(runtime.editCardCatalog, "Confirm Remove sent nothing after the restart").toHaveBeenCalledTimes(2);
    expect(runtime.editCardCatalog.mock.calls.map(([, , instanceId]) => instanceId)).toEqual(["process-a", "process-a"]);
  });
});

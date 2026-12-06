import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS, LOCAL_ENDPOINT_SELECTION, type AppearanceMode, type DesktopSettingsDto } from "../lib/bridge";
import { PartialSettingsSaveError } from "../lib/settingsError";
import type { DeckRuntimeState } from "../types";
import { useDesktopSettings } from "./useDesktopSettings";

/**
 * Save ordering (PRD #803).
 *
 * The hook launched every save immediately, so two rapid choices raced twice
 * over: the two writes could reach the disk in either order, and whichever
 * *response* came back last replaced React state. Today that costs a stale
 * appearance choice; it costs a wrong daemon endpoint once #741 lands.
 *
 * These drive the hook directly rather than through the sheet, because the
 * property is about the order of two promises and nothing about what a panel
 * renders. Every `saveSettings` here is deferred by hand — resolved by the test
 * rather than by a timer — so "the second request had not gone out yet" is
 * observable instead of inferred from timing.
 */
function withMode(mode: AppearanceMode): DesktopSettingsDto {
  return { ...DEFAULT_DESKTOP_SETTINGS, appearance: { mode } };
}

/** A `saveSettings` whose every call the test settles by hand. */
function deferredSaves() {
  const sent: DesktopSettingsDto[] = [];
  const bases: (DesktopSettingsDto | undefined)[] = [];
  const pending: { resolve: (written: DesktopSettingsDto) => void; reject: (cause: unknown) => void }[] = [];
  const saveSettings = vi.fn((settings: DesktopSettingsDto, base?: DesktopSettingsDto) => {
    sent.push(settings);
    bases.push(base);
    return new Promise<DesktopSettingsDto>((resolve, reject) => { pending.push({ resolve, reject }); });
  });
  return { sent, bases, pending, saveSettings };
}

/**
 * The hook reads exactly two members of the runtime, so the rest is not built.
 * The cast is what keeps that honest: a third member would fail to compile here
 * rather than being quietly stubbed.
 */
function runtime(saveSettings: DeckRuntimeState["saveSettings"], problem?: string): DeckRuntimeState {
  return {
    getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/tmp/desktop.toml", problem })),
    saveSettings,
  } as unknown as DeckRuntimeState;
}

async function loadedHook(saveSettings: DeckRuntimeState["saveSettings"], problem?: string) {
  // Built ONCE, outside the render callback. `useDesktopSettings` keys its load
  // effect on `getSettings`, and the real runtime memoises that with
  // `useCallback` — building a fresh runtime per render instead would re-run the
  // read on every state change and quietly re-seed whatever the read reports,
  // which is a property of this helper and not of the hook.
  const value = runtime(saveSettings, problem);
  const hook = renderHook(() => useDesktopSettings(value));
  await waitFor(() => expect(hook.result.current.loaded).toBe(true));
  return hook;
}

/** The sentence the Rust side sends when the document on disk cannot be read. */
const UNREADABLE = "The desktop settings file cannot be read: line 3, column 9 is not valid settings. This session is using default settings, and nothing will be saved over the file until it is fixed or removed.";

describe("useDesktopSettings save ordering", () => {
  it("sends one save at a time and drops a superseded response", async () => {
    const { sent, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    // Awaited, because the queue hands each write to a microtask — the first
    // save is enqueued behind an already-resolved promise, not fired inline.
    await act(async () => { result.current.save(withMode("dark")); });
    expect(saveSettings).toHaveBeenCalledTimes(1);
    expect(sent[0].appearance.mode).toBe("dark");

    // The second write waits for the first even after the microtasks drain:
    // two concurrent writes are what let them land in the wrong order.
    act(() => { result.current.save(withMode("light")); });
    await act(async () => { await Promise.resolve(); });
    expect(saveSettings).toHaveBeenCalledTimes(1);
    // The UI, though, already shows the newest choice — the save is optimistic.
    expect(result.current.settings.appearance.mode).toBe("light");

    // The first response echoes `dark`. It is now stale, and applying it would
    // visibly revert a choice the user has already made.
    await act(async () => { pending[0].resolve(withMode("dark")); });
    expect(result.current.settings.appearance.mode).toBe("light");

    // Only now does the second write go out, and its response is the current
    // one, so it is applied.
    expect(saveSettings).toHaveBeenCalledTimes(2);
    expect(sent[1].appearance.mode).toBe("light");
    await act(async () => { pending[1].resolve(withMode("light")); });
    expect(result.current.settings.appearance.mode).toBe("light");
    expect(result.current.saveError).toBeUndefined();
  });

  it("reports the newest save's failure and not a superseded one's", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    await act(async () => { result.current.save(withMode("dark")); });
    act(() => { result.current.save(withMode("light")); });

    // The superseded save fails. Its message would be about a choice that is no
    // longer on screen, so it is not shown — and the chain must carry on.
    await act(async () => { pending[0].reject(new Error("stale disk error")); });
    expect(result.current.saveError).toBeUndefined();
    expect(saveSettings).toHaveBeenCalledTimes(2);

    // The newest one's failure is the one the user needs, and the choice stays
    // applied: what failed is persisting it, not making it.
    await act(async () => { pending[1].reject(new Error("permission denied")); });
    expect(result.current.saveError).toContain("permission denied");
    // The lead-in the panels used to compose themselves now lives here, because
    // the same slot also carries an unreadable-document message (issue #1072).
    expect(result.current.saveError).toContain("will not survive a restart");
    expect(result.current.settings.appearance.mode).toBe("light");
  });
});

/**
 * Two writers (issue #828).
 *
 * The Rust side writes only what differs between a save's `base` and its
 * document, so the base must be exactly what the edit was made against: the
 * document on screen at the click. Diffing against anything newer would read
 * this window's stale copy of another window's field as an edit and write it
 * back over the newer value — the lost edit #828 is about.
 */
describe("useDesktopSettings base", () => {
  it("sends the document each edit was made against, and shows the file as written", async () => {
    const { sent, bases, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    await act(async () => { result.current.save(withMode("dark")); });
    expect(bases[0]).toEqual(DEFAULT_DESKTOP_SETTINGS);
    expect(sent[0].appearance.mode).toBe("dark");

    // The reply is the file as written, and another window had changed the
    // zoom meanwhile. The window must show that, not its own stale zoom.
    const written = { ...withMode("dark"), zoom: { level: 1.5 } };
    await act(async () => { pending[0].resolve(written); });
    expect(result.current.settings.zoom.level).toBe(1.5);

    // The next edit is made against what is now on screen.
    await act(async () => { result.current.save({ ...result.current.settings, appearance: { mode: "light" } }); });
    expect(bases[1]).toEqual(written);
    expect(sent[1]).toEqual({ ...written, appearance: { mode: "light" } });
  });

  it("captures the base at the click, not when a queued save goes out", async () => {
    const { bases, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    await act(async () => { result.current.save(withMode("dark")); });
    // A second choice while the first is still in flight: it was made against
    // the dark document on screen, whatever the first reply later says.
    act(() => { result.current.save(withMode("light")); });

    // The first reply carries another window's zoom. Had the queued save taken
    // its base from here, its own zoom — still the default — would read as an
    // edit and be written back over the other window's.
    await act(async () => { pending[0].resolve({ ...withMode("dark"), zoom: { level: 1.5 } }); });
    expect(saveSettings).toHaveBeenCalledTimes(2);
    expect(bases[1]).toEqual(withMode("dark"));
  });

  it("measures a write-back against the snapshot it names, not the newer screen", async () => {
    const { sent, bases, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    // A probe kept this snapshot across its `await`...
    const snapshot = result.current.settings;
    // ...and meanwhile a save's reply brought in another window's zoom.
    await act(async () => { result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve({ ...withMode("dark"), zoom: { level: 1.5 } }); });
    expect(result.current.settings.zoom.level).toBe(1.5);

    // The write-back builds on its snapshot and says so. Measured against the
    // screen instead, its old zoom would read as an edit and overwrite 1.5.
    const next = { ...snapshot, appearance: { mode: "light" as const } };
    await act(async () => { result.current.save(next, snapshot); });
    expect(bases[1]).toEqual(snapshot);
    expect(sent[1]).toEqual(next);
  });

  it("carries a failed save's edit into the next save instead of rolling it back", async () => {
    const { sent, bases, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    // The theme, then the zoom while the theme save is still in flight.
    await act(async () => { result.current.save(withMode("dark")); });
    act(() => { result.current.save({ ...withMode("dark"), zoom: { level: 1.5 } }); });

    // The theme save fails. The zoom save was made against a document that
    // already shows dark, so diffing against that would leave the file's old
    // theme in place — and applying its reply would then flip the screen back.
    await act(async () => { pending[0].reject(new Error("disk full")); });
    expect(saveSettings).toHaveBeenCalledTimes(2);
    expect(bases[1]).toEqual(DEFAULT_DESKTOP_SETTINGS);
    expect(sent[1]).toEqual({ ...withMode("dark"), zoom: { level: 1.5 } });

    // And once one save lands, the carry is spent: the next edit is measured
    // from what is on screen again.
    await act(async () => { pending[1].resolve({ ...withMode("dark"), zoom: { level: 1.5 } }); });
    await act(async () => { result.current.save({ ...withMode("light"), zoom: { level: 1.5 } }); });
    expect(bases[2]).toEqual({ ...withMode("dark"), zoom: { level: 1.5 } });
  });
});

/**
 * An unreadable `desktop.toml` (issue #1072).
 *
 * The Rust side comes up on defaults and refuses every save, so the app looks
 * exactly like a fresh install. Nothing but this message explains why — and
 * before #1072 there was no message: the reason went to stderr and the next save
 * overwrote the user's file with the defaults on screen.
 */
describe("useDesktopSettings unreadable document", () => {
  it("surfaces the reason as soon as the load resolves, before any save", async () => {
    const { saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings, UNREADABLE);

    expect(result.current.saveError).toBe(UNREADABLE);
    expect(saveSettings).not.toHaveBeenCalled();
    // The document shown is this build's defaults, which is what the Rust side
    // sent — the hook does not invent one.
    expect(result.current.settings).toEqual(DEFAULT_DESKTOP_SETTINGS);
  });

  it("keeps the reason visible across the optimistic clear a save begins with", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings, UNREADABLE);

    // The click clears the last SAVE failure, and must not clear this: the
    // message would otherwise blink out at the one moment the user is reading
    // it, and come back when the refusal lands a round trip later.
    await act(async () => { result.current.save(withMode("dark")); });
    expect(result.current.saveError).toBe(UNREADABLE);

    // The refusal arrives and wins, because it is the newer and more specific
    // answer — and it still says the change is applied but unsaved.
    await act(async () => { pending[0].reject(new Error("refusing to overwrite the desktop settings file: line 3, column 9 is not valid settings")); });
    expect(result.current.saveError).toContain("refusing to overwrite");
    expect(result.current.settings.appearance.mode).toBe("dark");
  });

  it("stops reporting it once a save gets through", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings, UNREADABLE);

    // A save that comes back at all means `save_to` got past its guard, so the
    // document on disk is readable again — the user fixed or removed the file.
    await act(async () => { result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve(withMode("dark")); });

    expect(result.current.saveError).toBeUndefined();
    expect(result.current.problem).toBeUndefined();
  });

  it("exposes the load problem on its own, unchanged by a save that fails", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings, UNREADABLE);
    expect(result.current.problem).toBe(UNREADABLE);

    // A failed save replaces `saveError`, but the footer's `problem` is about
    // the file and must still say what is wrong with it (issue #829).
    await act(async () => { result.current.save(withMode("dark")); });
    await act(async () => { pending[0].reject(new Error("Permission denied")); });
    expect(result.current.saveError).toContain("Permission denied");
    expect(result.current.problem).toBe(UNREADABLE);
  });

  it("does not let a load that resolves after an accepted save restore its stale problem", async () => {
    // The read is still in flight when the user saves, and the backend accepts
    // the save — the file was fixed in between. The read's problem describes the
    // file as it was before that write, so it must not reach the footer.
    const { pending, saveSettings } = deferredSaves();
    let finishLoad: (snapshot: { settings: DesktopSettingsDto; path: string; problem?: string }) => void = () => undefined;
    const value = {
      getSettings: vi.fn(() => new Promise((resolve) => { finishLoad = resolve; })),
      saveSettings,
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(value));

    await act(async () => { result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve(withMode("dark")); });
    await act(async () => { finishLoad({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/tmp/desktop.toml", problem: UNREADABLE }); });

    expect(result.current.loaded).toBe(true);
    expect(result.current.path).toBe("/tmp/desktop.toml");
    expect(result.current.problem).toBeUndefined();
    expect(result.current.saveError).toBeUndefined();
  });

  it("still reports the problem a load that starts after an accepted save finds", async () => {
    // Only a read already in flight when the save landed is stale. A later read
    // — `getSettings` changes identity when the bridge does — describes the file
    // as it is now, and a document broken again since must reach the footer.
    const { pending, saveSettings } = deferredSaves();
    const first = runtime(saveSettings);
    const { result, rerender } = renderHook(({ value }) => useDesktopSettings(value), { initialProps: { value: first } });
    await waitFor(() => expect(result.current.loaded).toBe(true));

    await act(async () => { result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve(withMode("dark")); });
    expect(result.current.problem).toBeUndefined();

    rerender({ value: runtime(saveSettings, UNREADABLE) });
    await waitFor(() => expect(result.current.problem).toBe(UNREADABLE));
  });
});

/**
 * A save that half-happened (issue #1350's review).
 *
 * The deck edits went to the shared deck list and the rest of the document did
 * not, so neither the edit nor the old document is what is on disk. The Rust
 * side sends the re-read settings with the error; the window must show those,
 * say which half was saved, and take them as the base of the next save.
 */
describe("useDesktopSettings partial save", () => {
  it("shows the settings as they are on disk and diffs the next save against them", async () => {
    const { bases, pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    await act(async () => { result.current.save({ ...withMode("dark"), zoom: { level: 1.5 } }); });
    // On disk: the deck half (standing in here as the zoom another writer's
    // field would show) landed, the theme did not.
    const onDisk = { ...withMode("light"), zoom: { level: 1.5 } };
    const message = "The deck list changes were saved, but the other settings were not, so they are shown as they are on disk: disk full";
    await act(async () => { pending[0].reject(new PartialSettingsSaveError(message, onDisk)); });

    expect(result.current.settings).toEqual(onDisk);
    expect(result.current.saveError).toBe(message);

    // Not carried: the screen is the disk now, so it is the next base.
    await act(async () => { result.current.save({ ...result.current.settings, appearance: { mode: "dark" } }); });
    expect(bases[1]).toEqual(onDisk);
  });
});

describe("useDesktopSettings save outcomes and rename refusal", () => {
  /// Scenario: A save reports whether it reached disk, including the disk document on a partial failure, without rejecting its caller.
  it("resolves a save outcome for success and partial failure", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    let success!: ReturnType<typeof result.current.save>;
    await act(async () => { success = result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve(withMode("dark")); });
    expect(await success).toEqual({ saved: true });

    let failure!: ReturnType<typeof result.current.save>;
    await act(async () => { failure = result.current.save(withMode("light")); });
    const onDisk = { ...withMode("dark"), zoom: { level: 1.5 } };
    await act(async () => { pending[1].reject(new PartialSettingsSaveError("Deck list changed", onDisk)); });
    expect(await failure).toEqual({ saved: false, disk: onDisk });
    expect(result.current.settings).toEqual(onDisk);

    let ordinaryFailure!: ReturnType<typeof result.current.save>;
    await act(async () => { ordinaryFailure = result.current.save(withMode("light")); });
    await act(async () => { pending[2].reject(new Error("disk full")); });
    expect(await ordinaryFailure).toEqual({ saved: false });
  });

  /// Scenario: two saves are queued and the first is refused because the deck list changed on disk. Its caller is told what is on disk, so a daemon it added is not counted stored, and the screen is left to the newer save (Qodo, PR #2319).
  it("tells a superseded partial failure's caller what is on disk", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { result } = await loadedHook(saveSettings);

    let first!: ReturnType<typeof result.current.save>;
    await act(async () => { first = result.current.save(withMode("dark")); });
    await act(async () => { result.current.save(withMode("light")); });
    const onDisk = { ...withMode("system"), zoom: { level: 1.5 } };
    await act(async () => { pending[0].reject(new PartialSettingsSaveError("Deck list changed", onDisk)); });

    expect(await first).toEqual({ saved: false, disk: onDisk });
    expect(result.current.settings).toEqual(withMode("light"));
    expect(result.current.saveError).toBeUndefined();
    await waitFor(() => expect(pending).toHaveLength(2));
    await act(async () => { pending[1].resolve(withMode("light")); });
  });

  /// Scenario: A stale rename fails while another window changes the deck list, so this window shows the disk list and the caller receives the refusal.
  it("adopts a partial rename refusal's disk document and rethrows it", async () => {
    const { result } = await loadedHook(vi.fn(async (settings: DesktopSettingsDto) => settings));
    const disk = {
      ...DEFAULT_DESKTOP_SETTINGS,
      endpoints: { remote: [{ id: "deck0000000000aa", host: "other-host", port: 22, name: "other" }], selection: "local" },
    };
    const refusal = new PartialSettingsSaveError("That daemon changed since this window loaded it.", disk);
    let pending!: Promise<DesktopSettingsDto>;
    act(() => { pending = result.current.apply!(() => Promise.reject(refusal)); });

    await expect(pending).rejects.toBe(refusal);
    await waitFor(() => expect(result.current.settings).toEqual(disk));
  });
});

/**
 * Issue #2663: a deck list changed outside the app (a deck `remote add` or the
 * Add a deck agent registered, a socket `remote test` recorded) reaches the
 * window as `desktop://deck-list-changed`, carrying the whole document the
 * backend just put into force.
 */
describe("useDesktopSettings deck-list event", () => {
  const NEW_DECK = { id: "deck00000000new1", host: "new-host.example", port: 22, name: "new", socket: "/run/user/1000/dot-agent-deck-attach.sock" };
  const withNewDeck = (from: DesktopSettingsDto = DEFAULT_DESKTOP_SETTINGS): DesktopSettingsDto => ({
    ...from,
    endpoints: { remote: [NEW_DECK], selection: "local" },
  });

  /** A runtime whose deck-list subscription the test fires by hand. */
  function withDeckList(saveSettings: DeckRuntimeState["saveSettings"], getSettings?: DeckRuntimeState["getSettings"]) {
    const listeners: ((settings: DesktopSettingsDto) => void)[] = [];
    const unsubscribe = vi.fn();
    const value = {
      ...runtime(saveSettings),
      ...(getSettings ? { getSettings } : {}),
      subscribeDeckList: vi.fn(async (listener: (settings: DesktopSettingsDto) => void) => {
        listeners.push(listener);
        return unsubscribe;
      }),
    } as unknown as DeckRuntimeState;
    const fire = (settings: DesktopSettingsDto) => { for (const listener of listeners) listener(settings); };
    return { value, fire, listeners, unsubscribe };
  }

  /// Scenario: The window starts while the deck-list listener is still being registered and its first settings read answers at once. Registering never finishes, yet the settings still load: the window shows the file's deck list and path rather than waiting on live updates (auditor review R18, PR #2676).
  it("desktop/add-deck/006: settings load while the deck-list listener never finishes registering", async () => {
    const onDisk = { ...withNewDeck(), revision: 1 };
    const getSettings = vi.fn(async () => ({ settings: structuredClone(onDisk), path: "/tmp/desktop.toml" }));
    const value = {
      ...runtime(vi.fn(async (settings: DesktopSettingsDto) => settings)),
      getSettings,
      // Never settles, as a Tauri `listen` that never answers.
      subscribeDeckList: vi.fn(() => new Promise<() => void>(() => undefined)),
    } as unknown as DeckRuntimeState;
    const hook = renderHook(() => useDesktopSettings(value));

    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    expect(hook.result.current.path).toBe("/tmp/desktop.toml");
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(getSettings).toHaveBeenCalledTimes(1);
  });

  /// Scenario: A deck is registered from a terminal while the window is still starting, and the backend announces the new deck list before the window's listener is registered, so that announcement reaches no one. The window's first read, taken at once, predates the deck; once the listener is in place the window reads its settings again, so the new deck is shown without a restart (Greptile and Qodo, PR #2676).
  it("desktop/add-deck/006: a deck-list change announced before the listener registered is still shown", async () => {
    const before = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 };
    const after = { ...withNewDeck(), revision: 3 };
    // What the backend's settings read returns: the file as it stands.
    let onDisk: DesktopSettingsDto = before;
    const getSettings = vi.fn(async () => ({ settings: structuredClone(onDisk), path: "/tmp/desktop.toml" }));
    const listeners: ((settings: DesktopSettingsDto) => void)[] = [];
    let register!: () => void;
    const value = {
      ...runtime(vi.fn(async (settings: DesktopSettingsDto) => settings)),
      getSettings,
      subscribeDeckList: vi.fn((listener: (settings: DesktopSettingsDto) => void) => new Promise<() => void>((resolve) => {
        register = () => { listeners.push(listener); resolve(() => undefined); };
      })),
    } as unknown as DeckRuntimeState;
    const hook = renderHook(() => useDesktopSettings(value));
    // The first read does not wait for the listener.
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    expect(hook.result.current.settings.endpoints).toBeUndefined();

    // The poll publishes while the listener is not registered yet: the event
    // goes to no listener and is never sent again.
    onDisk = after;
    await act(async () => { register(); });
    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(listeners).toHaveLength(1);
    expect(getSettings).toHaveBeenCalledTimes(2);
  });

  /// Scenario: The listener registers and the window sends its second settings read; meanwhile a deck-list event carrying a newer deck list arrives. That second read answers late with an older document, and the window keeps the newer deck list rather than going back.
  it("desktop/add-deck/006: a late older reconciliation read cannot hide a newer deck-list event", async () => {
    const reads: ((snapshot: { settings: DesktopSettingsDto; path: string }) => void)[] = [];
    const getSettings = vi.fn(() => new Promise<{ settings: DesktopSettingsDto; path: string }>((resolve) => { reads.push(resolve); }));
    const { value, fire, listeners } = withDeckList(vi.fn(async (settings: DesktopSettingsDto) => settings), getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(reads).toHaveLength(2));

    await act(async () => { reads[0]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.loaded).toBe(true);
    await act(async () => { fire({ ...withNewDeck(), revision: 3 }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);

    await act(async () => { reads[1]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 2 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(hook.result.current.settings.revision).toBe(3);
  });

  /** The two settings reads (the first, sent at once, and the one sent once the listener registered), each settled by hand. */
  async function twoReads() {
    type Snapshot = { settings: DesktopSettingsDto; path: string; problem?: string };
    const reads: ((snapshot: Snapshot) => void)[] = [];
    const getSettings = vi.fn(() => new Promise<Snapshot>((resolve) => { reads.push(resolve); }));
    const { value, fire, listeners } = withDeckList(vi.fn(async (settings: DesktopSettingsDto) => settings), getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(reads).toHaveLength(2));
    return { hook, reads, fire };
  }

  /// Scenario: The window sends its first settings read and, once the listener registers, a second one. The backend runs them out of order: the second answers first with an older Light document, then the first answers with a newer Dark document saved in between. The window shows Dark, the newer document, rather than keeping the one that merely answered first (auditor review R20, PR #2676).
  it("desktop/add-deck/006: an earlier-sent read with a newer revision is shown even when it answers last", async () => {
    const { hook, reads } = await twoReads();

    await act(async () => { reads[1]({ settings: { ...withMode("light"), revision: 10 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.appearance.mode).toBe("light");

    await act(async () => { reads[0]({ settings: { ...withMode("dark"), revision: 12 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.settings.revision).toBe(12);
  });

  /// Scenario: As above, but the first-sent read really is the older one: the second read answers first with Dark at a newer revision, then the first answers with Light at an older one. The window keeps Dark.
  it("desktop/add-deck/006: an earlier-sent read that is also older is not shown when it answers last", async () => {
    const { hook, reads } = await twoReads();

    await act(async () => { reads[1]({ settings: { ...withMode("dark"), revision: 12 }, path: "/tmp/desktop.toml" }); });
    await act(async () => { reads[0]({ settings: { ...withMode("light"), revision: 10 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.settings.revision).toBe(12);
  });

  /// Scenario: The first read answers with a repaired, healthy Dark document at a newer revision. The second read, run earlier by the backend, answers afterwards with the file as it was while it could not be read. The window keeps Dark and shows no warning that the settings file cannot be read (auditor review R20, PR #2676).
  it("desktop/add-deck/006: an older read's unreadable-file warning does not return next to a newer healthy document", async () => {
    const { hook, reads } = await twoReads();

    await act(async () => { reads[0]({ settings: { ...withMode("dark"), revision: 12 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.problem).toBeUndefined();

    await act(async () => { reads[1]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 10 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.problem).toBeUndefined();
    expect(hook.result.current.saveError).toBeUndefined();
  });

  /// Scenario: The second read answers first with the file while it could not be read, and the window warns about it. The first read, run later by the backend, answers afterwards with the repaired Dark document; the window shows Dark and the warning goes away.
  it("desktop/add-deck/006: a newer healthy read that answers last clears an older read's warning", async () => {
    const { hook, reads } = await twoReads();

    await act(async () => { reads[1]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 10 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });
    expect(hook.result.current.problem).toBe(UNREADABLE);

    await act(async () => { reads[0]({ settings: { ...withMode("dark"), revision: 12 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.problem).toBeUndefined();
  });

  /// Scenario: The app is open when a deck is registered from a terminal; the event arrives and the new deck is in the settings document the window shows, with no restart.
  it("shows the deck a terminal registered", async () => {
    const { value, fire, listeners } = withDeckList(vi.fn(async (settings: DesktopSettingsDto) => settings));
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { fire(withNewDeck()); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
  });

  /// Scenario: A save is in flight when the event arrives; the event is applied after the save's reply, so the reply does not hide the new deck and the event does not undo the save.
  it("desktop/add-deck/006: lands after a save in flight and keeps that save", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    // Read by the backend after the save's write, so it carries the save too.
    await act(async () => { fire(withNewDeck(withMode("dark"))); });
    // Not applied ahead of the save's reply.
    expect(hook.result.current.settings.endpoints).toBeUndefined();

    await act(async () => { pending[0].resolve(withMode("dark")); });
    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
  });

  /// Scenario: The backend reads a deck-list document, then the user saves Dark before that event is delivered. Delivering the older document must not undo the saved appearance choice.
  it("desktop/add-deck/006: a delayed older deck-list event cannot undo a completed save", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    // Capture the backend's document BEFORE the save. Delivery is deferred
    // independently, as when applying its deck work awaits a connection.
    // Issue #2663's contract: the core stamps each snapshot with the revision
    // it was read or published at, so the event read first carries the lower.
    const olderEvent = { ...withNewDeck(withMode("system")), revision: 1 };
    const saved = { ...withNewDeck(withMode("dark")), revision: 2 };
    await act(async () => { hook.result.current.save(withMode("dark")); });
    await act(async () => { pending[0].resolve(saved); });
    expect(hook.result.current.settings).toEqual(saved);

    await act(async () => { fire(olderEvent); });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
  });

  /// Scenario: The user saves right after the event arrives; that save's reply is the newer file, so the event's document is dropped rather than shown over the user's choice.
  it("is dropped when a save is made after it arrived", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    await act(async () => { fire(withNewDeck()); });
    await act(async () => { hook.result.current.save(withMode("light")); });
    await act(async () => { pending[0].resolve(withMode("dark")); });
    expect(hook.result.current.settings.appearance.mode).toBe("light");
    await waitFor(() => expect(pending).toHaveLength(2));
    await act(async () => { pending[1].resolve(withNewDeck(withMode("light"))); });
    expect(hook.result.current.settings).toEqual(withNewDeck(withMode("light")));
  });

  /// Scenario: The user picks Dark and that save is in flight when a deck-list event brings a new deck. The save then fails with no disk document; the window shows the event's deck list, so the new deck appears, and Dark, which is not a deck change, stays on screen, still marked unsaved (Qodo, PR #2676).
  it("desktop/add-deck/006: a failed save in flight neither hides a new deck nor loses the user's edit", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    // Read by the backend while the save had not written: no Dark in it.
    await act(async () => { fire(withNewDeck()); });
    await act(async () => { pending[0].reject(new Error("disk full")); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.saveError).toContain("disk full");
  });

  /// Scenario: A save of Dark is in flight when a deck-list event brings a new deck, and the user then picks Light. Both saves fail with no disk document. The event was held for the later save rather than dropped, so its deck list is shown with the new deck, and Light stays on screen; the next save sends the appearance edit, diffed against that deck list.
  it("desktop/add-deck/006: a deck-list event held for a later save survives that save failing", async () => {
    const { pending, bases, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    await act(async () => { fire(withNewDeck()); });
    await act(async () => { hook.result.current.save(withMode("light")); });
    await act(async () => { pending[0].reject(new Error("disk full")); });
    await waitFor(() => expect(pending).toHaveLength(2));
    await act(async () => { pending[1].reject(new Error("disk full")); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("light");
    expect(hook.result.current.saveError).toContain("disk full");

    // The edit is still carried: the next save diffs against the base the
    // failed saves started from, so Light reaches the file.
    await act(async () => { hook.result.current.save({ ...hook.result.current.settings }); });
    await waitFor(() => expect(pending).toHaveLength(3));
    expect(bases[2]?.appearance.mode).toBe("system");
    // The deck registered outside the app is in that base, so the save does
    // not send it as a deck this window added.
    expect(bases[2]?.endpoints?.remote).toEqual([NEW_DECK]);
  });

  /// Scenario: A save of Dark is in flight when a deck-list event brings a new deck, and the user then renames a deck. The save succeeds with a reply read before the event; the rename fails without a disk document. The event was held for the rename, so its deck list is shown and the new deck still appears.
  it("desktop/add-deck/006: a deck-list event held for a rename survives the rename failing", async () => {
    const { pending, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    await act(async () => { fire({ ...withNewDeck(withMode("dark")), revision: 2 }); });
    let renamed: Promise<DesktopSettingsDto> | undefined;
    await act(async () => {
      renamed = hook.result.current.apply!(async () => { throw new Error("registry unreadable"); });
    });
    await act(async () => { pending[0].resolve({ ...withMode("dark"), revision: 1 }); });
    await act(async () => { await renamed!.catch(() => undefined); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
  });

  /// Scenario: The window shows System, and the user picks Dark; while that save is in flight a deck-list event brings a new deck read with System, and the user then renames a deck. The Dark save succeeds with a newer reply holding Dark and the new deck, and the rename is refused. The window shows Dark and the new deck, as the file holds them, rather than the older event's System (auditor review R25, PR #2676).
  it("desktop/add-deck/006: a successful save newer than a held deck-list event is what a failed rename falls back to", async () => {
    const { hook, fire, pending } = await startedWith({ ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 });

    await act(async () => { hook.result.current.save(withMode("dark")); });
    // Read by the backend before the save wrote: System and the new deck.
    await act(async () => { fire({ ...withNewDeck(withMode("system")), revision: 2 }); });
    let renamed: Promise<DesktopSettingsDto> | undefined;
    await act(async () => {
      renamed = hook.result.current.apply!(async () => { throw new Error("a deck with that name already exists"); });
    });
    // The save wrote after that read and merged the new deck in.
    await act(async () => { pending[0].resolve({ ...withNewDeck(withMode("dark")), revision: 3 }); });
    await act(async () => { await renamed!.catch(() => undefined); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.settings.revision).toBe(3);
  });

  /** A runtime whose settings reads answer with `start` and whose deck-list subscription the test fires by hand. */
  async function startedWith(start: DesktopSettingsDto) {
    const getSettings = vi.fn(async () => ({ settings: structuredClone(start), path: "/tmp/desktop.toml" }));
    const saves = deferredSaves();
    const { value, fire, listeners } = withDeckList(saves.saveSettings, getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(hook.result.current.settings.endpoints).toEqual(start.endpoints));
    return { hook, fire, ...saves };
  }

  const OLD_A = { id: "deck0000000000a1", host: "old-host.example", port: 22, name: "a", socket: "/run/user/1000/dot-agent-deck-attach.sock" };

  /// Scenario: The window shows deck A at its old host and the user removes it, but that save fails without a disk document. A terminal then re-adds a deck named A at a new host, so with A's id, beside a new deck. The window shows the disk list — A at its new host and the new deck — with the save error still visible, and the next save is diffed against that list, so it does not remove the replacement A (auditor review R23, PR #2676).
  it("desktop/add-deck/006: a failed deck removal does not remove a same-named replacement on the next save", async () => {
    const NEW_A = { ...OLD_A, host: "new-host.example" };
    const { hook, fire, pending, sent, bases } = await startedWith({ ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [OLD_A], selection: LOCAL_ENDPOINT_SELECTION }, revision: 1 });

    await act(async () => { hook.result.current.save({ ...hook.result.current.settings, endpoints: { remote: [], selection: LOCAL_ENDPOINT_SELECTION } }); });
    await act(async () => { pending[0].reject(new Error("disk full")); });
    const disk = { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [NEW_A, NEW_DECK], selection: LOCAL_ENDPOINT_SELECTION }, revision: 2 };
    await act(async () => { fire(disk); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_A, NEW_DECK]));
    expect(hook.result.current.saveError).toContain("disk full");

    await act(async () => { hook.result.current.save({ ...hook.result.current.settings, appearance: { mode: "dark" } }); });
    await waitFor(() => expect(pending).toHaveLength(2));
    // A at its new host is in the base only because it is on disk, and the
    // save keeps it: no delta removes it.
    expect(bases[1]?.endpoints).toEqual(disk.endpoints);
    expect(sent[1]?.endpoints).toEqual(disk.endpoints);
  });

  /// Scenario: The window shows one remote deck A and the user selects it, but that save fails without a disk document. A terminal then removes A, and the deck-list event's document has no deck section at all. The window shows no remote decks, and the selection falls back to the local deck rather than naming A (auditor review R23, PR #2676).
  it("desktop/add-deck/006: a disk document without a deck section clears a failed selection's removed deck", async () => {
    const { hook, fire, pending } = await startedWith({ ...structuredClone(DEFAULT_DESKTOP_SETTINGS), endpoints: { remote: [OLD_A], selection: LOCAL_ENDPOINT_SELECTION }, revision: 1 });

    await act(async () => { hook.result.current.save({ ...hook.result.current.settings, endpoints: { remote: [OLD_A], selection: OLD_A.id } }); });
    await act(async () => { pending[0].reject(new Error("disk full")); });
    await act(async () => { fire({ ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 2 }); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote ?? []).toEqual([]));
    expect(hook.result.current.settings.endpoints?.selection ?? LOCAL_ENDPOINT_SELECTION).toBe(LOCAL_ENDPOINT_SELECTION);
    expect(hook.result.current.saveError).toContain("disk full");
  });

  /// Scenario: The user picks Dark and adds a deck in one save, and a deck-list event bringing another new deck arrives while that save is in flight. The save fails without a disk document. The window shows the disk deck list, without the deck the user added, keeps Dark on screen as unsaved, and the next save carries Dark but not the dropped deck (auditor review R23, PR #2676).
  it("desktop/add-deck/006: a failed save's deck change gives way to a held deck list while its other edits stay", async () => {
    const ADDED = { id: "deck0000000added", host: "added-host.example", port: 22, name: "added", socket: "/run/user/1000/dot-agent-deck-attach.sock" };
    const { pending, sent, bases, saveSettings } = deferredSaves();
    const { value, fire, listeners } = withDeckList(saveSettings);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(hook.result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));

    await act(async () => { hook.result.current.save({ ...withMode("dark"), endpoints: { remote: [ADDED], selection: LOCAL_ENDPOINT_SELECTION } }); });
    await act(async () => { fire(withNewDeck()); });
    await act(async () => { pending[0].reject(new Error("disk full")); });

    await waitFor(() => expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]));
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
    expect(hook.result.current.saveError).toContain("disk full");

    await act(async () => { hook.result.current.save({ ...hook.result.current.settings }); });
    await waitFor(() => expect(pending).toHaveLength(2));
    expect(bases[1]?.appearance.mode).toBe("system");
    expect(bases[1]?.endpoints).toEqual(withNewDeck().endpoints);
    expect(sent[1]?.appearance.mode).toBe("dark");
    expect(sent[1]?.endpoints).toEqual(withNewDeck().endpoints);
  });

  /// Scenario: Both settings reads capture the file while it cannot be read, and both answer late. Meanwhile the file is repaired and a deck-list event brings the healthy document with a new deck, which the window shows. The old reads' unreadable-file warnings then arrive, and the window does not show them (auditor review R23, PR #2676).
  it("desktop/add-deck/006: a read's unreadable-file warning older than a shown deck-list event is not shown", async () => {
    const { hook, reads, fire } = await twoReads();

    await act(async () => { fire({ ...withNewDeck(), revision: 3 }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    await act(async () => { reads[0]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });
    await act(async () => { reads[1]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 2 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });

    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(hook.result.current.problem).toBeUndefined();
    expect(hook.result.current.saveError).toBeUndefined();
  });

  /// Scenario: One settings read answers with the file while it cannot be read, and the window warns about it. A deck-list event then brings the repaired, healthy document; the warning goes away, and the other read, older still, answering afterwards with the same warning does not bring it back (auditor review R23, PR #2676).
  it("desktop/add-deck/006: a shown deck-list event clears an older read's unreadable-file warning", async () => {
    const { hook, reads, fire } = await twoReads();

    await act(async () => { reads[1]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 2 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });
    expect(hook.result.current.problem).toBe(UNREADABLE);

    await act(async () => { fire({ ...withNewDeck(), revision: 3 }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(hook.result.current.problem).toBeUndefined();

    await act(async () => { reads[0]({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 }, path: "/tmp/desktop.toml", problem: UNREADABLE }); });
    expect(hook.result.current.problem).toBeUndefined();
    expect(hook.result.current.saveError).toBeUndefined();
  });

  /// Scenario: The initial settings read captured a document without the new deck. A newer deck-list event arrives before that read resolves; the late initial reply must not hide the new deck, and loading still completes with the file path.
  it("desktop/add-deck/006: a stale initial reply cannot hide a newer deck-list event", async () => {
    // Two reads: the first, sent at once, and the one sent once the listener
    // registered. Each settles with the same snapshot.
    const loads: ((snapshot: { settings: DesktopSettingsDto; path: string }) => void)[] = [];
    const getSettings = vi.fn(() => new Promise<{ settings: DesktopSettingsDto; path: string }>((resolve) => { loads.push(resolve); }));
    const resolveLoad = (snapshot: { settings: DesktopSettingsDto; path: string }) => { for (const resolve of loads) resolve(snapshot); };
    const { value, fire, listeners } = withDeckList(vi.fn(async (settings: DesktopSettingsDto) => settings), getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(loads).toHaveLength(2));

    // Issue #2663's contract: the initial read was stamped before the event's.
    await act(async () => { fire({ ...withNewDeck(), revision: 2 }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    await act(async () => { resolveLoad({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.loaded).toBe(true);
    expect(hook.result.current.path).toBe("/tmp/desktop.toml");
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
  });

  /// Scenario: The user picks Dark before the first settings read answers. The backend saves it, merging a deck and a zoom choice already on disk, but that reply is slow; the first read, taken after the write, answers first and is not shown because the user already edited. The save's reply must still be shown, so the merged deck and zoom appear and Dark stays.
  it("desktop/add-deck/006: an undisplayed newer initial load does not hide the save's merged reply", async () => {
    // Two reads: the first, sent at once, and the one sent once the listener
    // registered. Each settles with the same snapshot.
    const loads: ((snapshot: { settings: DesktopSettingsDto; path: string }) => void)[] = [];
    const getSettings = vi.fn(() => new Promise<{ settings: DesktopSettingsDto; path: string }>((resolve) => { loads.push(resolve); }));
    const resolveLoad = (snapshot: { settings: DesktopSettingsDto; path: string }) => { for (const resolve of loads) resolve(snapshot); };
    const { pending, saveSettings } = deferredSaves();
    const { value, listeners } = withDeckList(saveSettings, getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(loads).toHaveLength(2));

    // Edited before the first read answers: the screen holds the optimistic
    // document, built from the seeded defaults.
    await act(async () => { hook.result.current.save(withMode("dark")); });
    await waitFor(() => expect(pending).toHaveLength(1));
    expect(hook.result.current.settings).toEqual(withMode("dark"));

    // The backend merged the deck and another window's zoom already on disk,
    // and stamped the write revision 1. The first read was stamped after it.
    const merged = { ...withNewDeck(withMode("dark")), zoom: { level: 1.25 } };
    await act(async () => { resolveLoad({ settings: { ...merged, revision: 2 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.loaded).toBe(true);
    // Not shown over the edit, as before.
    expect(hook.result.current.settings.endpoints).toBeUndefined();

    await act(async () => { pending[0].resolve({ ...merged, revision: 1 }); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(hook.result.current.settings.zoom).toEqual({ level: 1.25 });
    expect(hook.result.current.settings.appearance.mode).toBe("dark");
  });

  /// Scenario: As above, but the save is refused as partial because the deck list changed outside the app; the refusal's disk document, stamped before the undisplayed first read, is still shown along with the refusal.
  it("desktop/add-deck/006: an undisplayed newer initial load does not hide a partial save's disk document", async () => {
    // Two reads: the first, sent at once, and the one sent once the listener
    // registered. Each settles with the same snapshot.
    const loads: ((snapshot: { settings: DesktopSettingsDto; path: string }) => void)[] = [];
    const getSettings = vi.fn(() => new Promise<{ settings: DesktopSettingsDto; path: string }>((resolve) => { loads.push(resolve); }));
    const resolveLoad = (snapshot: { settings: DesktopSettingsDto; path: string }) => { for (const resolve of loads) resolve(snapshot); };
    const { pending, saveSettings } = deferredSaves();
    const { value, listeners } = withDeckList(saveSettings, getSettings as unknown as DeckRuntimeState["getSettings"]);
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    await waitFor(() => expect(loads).toHaveLength(2));

    await act(async () => { hook.result.current.save(withMode("dark")); });
    await waitFor(() => expect(pending).toHaveLength(1));
    const disk = withNewDeck(withMode("dark"));
    await act(async () => { resolveLoad({ settings: { ...disk, revision: 2 }, path: "/tmp/desktop.toml" }); });
    expect(hook.result.current.settings.endpoints).toBeUndefined();

    await act(async () => { pending[0].reject(new PartialSettingsSaveError("The deck list changed outside this window.", { ...disk, revision: 1 })); });
    expect(hook.result.current.settings.endpoints?.remote).toEqual([NEW_DECK]);
    expect(hook.result.current.saveError).toBe("The deck list changed outside this window.");
  });

  /// Scenario: The window unmounts; the deck-list subscription is ended.
  it("unsubscribes on unmount", async () => {
    const { value, listeners, unsubscribe } = withDeckList(vi.fn(async (settings: DesktopSettingsDto) => settings));
    const hook = renderHook(() => useDesktopSettings(value));
    await waitFor(() => expect(listeners).toHaveLength(1));
    hook.unmount();
    expect(unsubscribe).toHaveBeenCalled();
  });
});

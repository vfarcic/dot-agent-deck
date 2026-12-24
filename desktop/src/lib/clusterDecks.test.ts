import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useDesktopSettings } from "../hooks/useDesktopSettings";
import type { ConnectionView, DeckRuntimeState } from "../types";
import { DEFAULT_DESKTOP_SETTINGS, TauriDeckBridge, clusterDecksUpdate, type ClusterDeckDto, type ClusterDecksUpdate, type DesktopSettingsDto } from "./bridge";
import words from "../../../tests/fixtures/cluster-deck-words.json";
import { FIXTURE_CLUSTER_PROBLEMS } from "../data/fixture";
import { deckChoices } from "./endpoints";
import { stopDaemonOffer } from "./stopDaemon";
import { tauriSubstrateApi } from "./substrate";

/**
 * PRD #2662 M9b — a deck in a Kubernetes cluster, reached through this
 * computer's `kubectl port-forward`, in the desktop app.
 */
describe("a deck in a cluster in the desktop app", () => {
  /** Scenario: the CLI registered a deck in a cluster; the Daemon selector lists it after the ssh rows by the name it was registered under, says it is reached through kubectl in its context and namespace, and choosing it stores its `cluster-<id>` selection. */
  it("is listed in the Daemon selector after the ssh rows", () => {
    const choices = deckChoices(
      { remote: [], selection: "local" },
      [{ id: "cluster:abcdefgh", name: "team", context: "kind-deck", namespace: "decks" }],
    );
    const cluster = choices.at(-1)!;
    expect(cluster.token).toBe("cluster:abcdefgh");
    expect(cluster.selection).toEqual({ kind: "one", id: "cluster:abcdefgh" });
    expect(cluster.label).toBe("team");
    expect(cluster.address).toBe("kubectl: kind-deck, namespace decks");
  });

  /** Scenario: the docs screenshots' preview says why a deck in a cluster is not connected in the sentences of tests/fixtures/cluster-deck-words.json, which the Rust link's own test holds to what it says. */
  it("says in the docs scenes what the link says", () => {
    const { _comment, ...said } = words;
    expect(_comment).toContain("docs screenshots");
    expect(FIXTURE_CLUSTER_PROBLEMS).toEqual(said);
  });

  /** Scenario: a connected deck in a cluster is not offered Stop daemon, since its cluster keeps it running and it refuses a stop; a connected remote deck still is. */
  it("is not offered Stop daemon", () => {
    const connected = { status: "connected", deckId: "deck-0000000000000001", deckKind: "remote" } as ConnectionView;
    expect(stopDaemonOffer({ ...connected, clusterDeck: true })).toEqual({ offered: false });
    expect(stopDaemonOffer(connected)).toEqual({ offered: true, reason: undefined });
  });

  /** Scenario: the deck's connection check answers a warning for its certificate requests; the desktop keeps the piece as the deck labels and marks it, Certificate requests and `warn`, with the deck's own sentence, rather than dropping a state it did not know. */
  it("shows a certificate-requests warning from the connection check", async () => {
    const message = "this deck's account may request certificates cluster-wide (CertificateSigningRequests), which lets it pass as any part of Substrate. Ask your cluster's administrator to remove that permission.";
    const invoke = async () => (async () => ({
      state: "answered",
      answer: { ok: true, atespace: "deck-abcdefgh", pieces: [{ id: "certificate_requests", label: "Certificate requests", mark: "warn", state: "warn", message }] },
    })) as never;
    const reply = await tauriSubstrateApi(invoke).test("deck-0000000000000001");
    expect(reply.state).toBe("answered");
    if (reply.state !== "answered") return;
    expect(reply.answer.pieces).toEqual([expect.objectContaining({ id: "certificate_requests", label: "Certificate requests", state: "warn", mark: "warn", message })]);
  });

  /** Scenario: cluster/registry/004 — the app is open when a deck in a cluster is registered from a terminal; the backend's change event carries the new list, and the Daemon selector's list of cluster decks takes it without a restart or a settings save; a malformed row in the event is dropped. */
  it("lists a cluster deck registered while the app is open", async () => {
    const listeners: ((update: ClusterDecksUpdate) => void)[] = [];
    const runtime = {
      getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/tmp/desktop.toml", clusterDecks: [] })),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeClusterDecks: vi.fn(async (listener: (update: ClusterDecksUpdate) => void) => {
        listeners.push(listener);
        return () => undefined;
      }),
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));
    const payload = [{ id: "cluster:abcdefgh", name: "team", context: "kind-deck", namespace: "decks" }, { id: 7 }];
    act(() => listeners[0](clusterDecksUpdate({ revision: 1, decks: payload })));
    expect(result.current.clusterDecks).toEqual([payload[0]]);
  });

  /** Scenario: cluster/registry/007 — both of the window's first settings reads are still out when a deck-list event and a cluster-deck event announce the deck `team`; the old reads then answer with no cluster decks. The Daemon selector keeps `team`, because the event is newer than every read sent before it. */
  it("cluster/registry/007: keeps a cluster-deck event newer than the settings reads sent before it", async () => {
    const decks: ClusterDeckDto[] = [{ id: "cluster:abcdefgh", name: "team", context: "kind-fixture", namespace: "decks" }];
    let answer!: (snapshot: unknown) => void;
    const read = new Promise((resolve) => { answer = resolve; });
    let cluster!: (update: ClusterDecksUpdate) => void;
    let changed!: (settings: DesktopSettingsDto) => void;
    const runtime = {
      getSettings: vi.fn(() => read),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(async (listener: (settings: DesktopSettingsDto) => void) => { changed = listener; return () => undefined; }),
      subscribeClusterDecks: vi.fn(async (listener: (update: ClusterDecksUpdate) => void) => { cluster = listener; return () => undefined; }),
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(vi.mocked(runtime.getSettings).mock.calls.length).toBeGreaterThanOrEqual(2));
    // Every read the window sends on its own is out before the events come.
    await act(async () => undefined);
    await act(async () => {
      changed({ ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 3 });
      cluster({ revision: 2, decks });
    });
    expect(result.current.clusterDecks).toEqual(decks);
    await act(async () => answer({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 1 }, path: "/fixture/desktop.toml", clusterDecks: [], clusterDecksRevision: 1 }));
    expect(result.current.clusterDecks).toEqual(decks);
  });

  /** Scenario: cluster/registry/007 — the window has read its settings, with no cluster decks, when a deck is registered from a terminal before the window's cluster-deck listener is in place. Once the listener is installed the window reads the list again, and the Daemon selector shows the deck. */
  it("cluster/registry/007: reads the cluster decks again once a late listener is installed", async () => {
    const decks: ClusterDeckDto[] = [{ id: "cluster:abcdefgh", name: "team", context: "kind-fixture", namespace: "decks" }];
    let installed!: (unsubscribe: () => void) => void;
    const registration = new Promise<() => void>((resolve) => { installed = resolve; });
    let current: ClusterDeckDto[] = [];
    const runtime = {
      getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/fixture/desktop.toml", clusterDecks: current, clusterDecksRevision: current.length + 1 })),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(async () => () => undefined),
      subscribeClusterDecks: vi.fn(() => registration),
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    await waitFor(() => expect(runtime.getSettings).toHaveBeenCalledTimes(2));
    expect(result.current.clusterDecks).toEqual([]);
    current = decks;
    await act(async () => installed(() => undefined));
    await waitFor(() => expect(result.current.clusterDecks).toEqual(decks));
  });

  /** Scenario: cluster/registry/007 — three of the window's settings reads are out; the first one sent is answered last, by a backend that had put the deck `team` into force by then, while the later-sent reads answer older lists. The Daemon selector keeps `team`: it orders the lists by the revision the backend put them into force at, not by when the window asked. */
  it("cluster/registry/007: orders cluster-deck lists by the backend's revision, not by when they were asked for", async () => {
    const team: ClusterDeckDto[] = [{ id: "cluster:abcdefgh", name: "team", context: "ctx-new", namespace: "decks" }];
    const replies: ((snapshot: unknown) => void)[] = [];
    const runtime = {
      getSettings: vi.fn(() => new Promise((resolve) => { replies.push(resolve); })),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(async () => () => undefined),
      subscribeClusterDecks: vi.fn(async () => () => undefined),
    } as unknown as DeckRuntimeState;
    const snapshot = (revision: number, clusterDecks: ClusterDeckDto[]) => ({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision }, path: "/fixture/desktop.toml", clusterDecks, clusterDecksRevision: revision });
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(runtime.getSettings).toHaveBeenCalledTimes(3));
    await act(async () => replies[0](snapshot(3, team)));
    expect(result.current.clusterDecks).toEqual(team);
    await act(async () => { replies[1](snapshot(1, [])); replies[2](snapshot(2, [])); });
    expect(result.current.settings.revision).toBe(3);
    expect(result.current.clusterDecks).toEqual(team);
  });

  /** Scenario: cluster/registry/007 — the window shows a list read at revision 3, naming the deck's context `ctx-new`, when a cluster-deck event the backend sent earlier, at revision 2 with `ctx-old`, arrives late. The Daemon selector keeps `ctx-new`. */
  it("cluster/registry/007: does not replace a newer list with an older event that arrived late", async () => {
    const team: ClusterDeckDto[] = [{ id: "cluster:abcdefgh", name: "team", context: "ctx-new", namespace: "decks" }];
    let emit!: (update: ClusterDecksUpdate) => void;
    const runtime = {
      getSettings: vi.fn(async () => ({ settings: { ...structuredClone(DEFAULT_DESKTOP_SETTINGS), revision: 3 }, path: "/fixture/desktop.toml", clusterDecks: team, clusterDecksRevision: 3 })),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(async () => () => undefined),
      subscribeClusterDecks: vi.fn(async (listener: (update: ClusterDecksUpdate) => void) => { emit = listener; return () => undefined; }),
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(result.current.clusterDecks).toEqual(team));
    act(() => emit({ revision: 2, decks: team.map((deck) => ({ ...deck, context: "ctx-old" })) }));
    expect(result.current.clusterDecks).toEqual(team);
  });

  /** Scenario: cluster/registry/007 — the window keeps one listener of each kind over ordinary re-renders, removes both when it closes, and removes a listener whose registration finishes after it closed without reading its settings again. */
  it("cluster/registry/007: keeps one listener of each kind and removes both", async () => {
    const remoteStop = vi.fn();
    const clusterStop = vi.fn();
    const snapshot = { settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/fixture/desktop.toml", clusterDecks: [], clusterDecksRevision: 1 };
    const runtime = {
      getSettings: vi.fn(async () => snapshot),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(async () => remoteStop),
      subscribeClusterDecks: vi.fn(async () => clusterStop),
    } as unknown as DeckRuntimeState;
    const { result, rerender, unmount } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    rerender();
    await act(async () => undefined);
    expect(runtime.subscribeDeckList).toHaveBeenCalledTimes(1);
    expect(runtime.subscribeClusterDecks).toHaveBeenCalledTimes(1);
    unmount();
    expect(remoteStop).toHaveBeenCalledTimes(1);
    expect(clusterStop).toHaveBeenCalledTimes(1);

    let remote!: (stop: () => void) => void;
    let cluster!: (stop: () => void) => void;
    const late = {
      getSettings: vi.fn(async () => snapshot),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeDeckList: vi.fn(() => new Promise<() => void>((resolve) => { remote = resolve; })),
      subscribeClusterDecks: vi.fn(() => new Promise<() => void>((resolve) => { cluster = resolve; })),
    } as unknown as DeckRuntimeState;
    const lateHook = renderHook(() => useDesktopSettings(late));
    await waitFor(() => expect(lateHook.result.current.loaded).toBe(true));
    lateHook.unmount();
    const [a, b] = [vi.fn(), vi.fn()];
    await act(async () => { remote(a); cluster(b); });
    expect(a).toHaveBeenCalledTimes(1);
    expect(b).toHaveBeenCalledTimes(1);
    expect(late.getSettings).toHaveBeenCalledTimes(1);
  });

  /** Scenario: cluster/registry/007 — the app's settings read answers the decks in clusters and the revision they were put into force at, and a change event carries the same; the bridge hands both to the window, an empty list included, rather than dropping them. */
  it("cluster/registry/007: passes the cluster decks and their revision through the bridge", async () => {
    const team = { id: "cluster:abcdefgh", name: "team", context: "kind-deck", namespace: "decks" };
    const invoke = vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/fixture/desktop.toml", clusterDecks: [team], clusterDecksRevision: 4 }));
    const bridge = new TauriDeckBridge();
    (bridge as unknown as { getInvoke: () => Promise<typeof invoke> }).getInvoke = async () => invoke;
    const read = await bridge.getSettings();
    expect(read.clusterDecks).toEqual([team]);
    expect(read.clusterDecksRevision).toBe(4);
    invoke.mockImplementation(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/fixture/desktop.toml", clusterDecksRevision: 5 }) as never);
    const emptied = await bridge.getSettings();
    expect(emptied.clusterDecks).toEqual([]);
    expect(emptied.clusterDecksRevision).toBe(5);
    expect(clusterDecksUpdate({ revision: 6, decks: [team, { id: 1 }] })).toEqual({ revision: 6, decks: [team] });
    expect(clusterDecksUpdate([team])).toEqual({ decks: [] });
  });
});

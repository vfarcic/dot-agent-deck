import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useDesktopSettings } from "../hooks/useDesktopSettings";
import type { ConnectionView, DeckRuntimeState } from "../types";
import { DEFAULT_DESKTOP_SETTINGS, clusterDeckList, type ClusterDeckDto } from "./bridge";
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
      [{ id: "cluster-abcdefgh", name: "team", context: "kind-deck", namespace: "decks" }],
    );
    const cluster = choices.at(-1)!;
    expect(cluster.token).toBe("cluster-abcdefgh");
    expect(cluster.selection).toEqual({ kind: "one", id: "cluster-abcdefgh" });
    expect(cluster.label).toBe("team");
    expect(cluster.address).toBe("kubectl: kind-deck, namespace decks");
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
    const listeners: ((decks: ClusterDeckDto[]) => void)[] = [];
    const runtime = {
      getSettings: vi.fn(async () => ({ settings: structuredClone(DEFAULT_DESKTOP_SETTINGS), path: "/tmp/desktop.toml", clusterDecks: [] })),
      saveSettings: vi.fn(async (settings) => settings),
      subscribeClusterDecks: vi.fn(async (listener: (decks: ClusterDeckDto[]) => void) => {
        listeners.push(listener);
        return () => undefined;
      }),
    } as unknown as DeckRuntimeState;
    const { result } = renderHook(() => useDesktopSettings(runtime));
    await waitFor(() => expect(result.current.loaded).toBe(true));
    await waitFor(() => expect(listeners).toHaveLength(1));
    const payload = [{ id: "cluster-abcdefgh", name: "team", context: "kind-deck", namespace: "decks" }, { id: 7 }];
    act(() => listeners[0](clusterDeckList(payload)));
    expect(result.current.clusterDecks).toEqual([payload[0]]);
  });
});

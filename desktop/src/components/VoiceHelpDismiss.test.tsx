/**
 * The list of spoken commands is closed by "close this" even when that
 * utterance is dispatched before React has committed the render that opened
 * the list. The browser tier met this as a flake on a loaded WebKit runner
 * (`e2e/voice-commands.spec.ts`, "dismisses the list of commands"): the second
 * utterance's dispatch read the panel's published context while it still said
 * no list was open, so `closeTopmost` answered "Nothing to close" over an open
 * list.
 */
import { act, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { fixtureDesktopFeatures } from "../lib/bridge";
import type { VoicePanelChannel } from "../lib/voiceActions";
import type { DeckRuntimeState } from "../types";
import { VoiceControlPanel } from "./VoiceControlPanel";

function runtime() {
  return {
    desktopFeatures: fixtureDesktopFeatures(),
    declareVoiceScreen: vi.fn(),
    resolveVoice: vi.fn(),
    voiceCommands: vi.fn(async () => []),
  } as unknown as DeckRuntimeState;
}

describe("dismissing the list of spoken commands", () => {
  /**
   * Scenario: the list is asked for and, in the same task — before React has
   * rendered it — the panel's published context is read the way a dispatch
   * reads it. That context already offers the list's dismissal, the dismissal
   * withdraws it again at once, and once React renders, no list is on screen.
   */
  it("offers the dismissal to a dispatch that runs before the list has rendered", async () => {
    const channel: VoicePanelChannel = { current: undefined };
    render(<VoiceControlPanel runtime={runtime()} screen="overview" onDispatch={vi.fn()} channel={channel} />);
    expect(channel.current?.showVoiceCommands).toBeTypeOf("function");
    expect(channel.current?.dismissVoiceOverlay).toBeUndefined();

    let offeredWhileOpening: unknown;
    let offeredAfterDismissal: unknown;
    await act(async () => {
      channel.current?.showVoiceCommands?.();
      // Read as `App`'s dispatch reads it: spread at dispatch time.
      offeredWhileOpening = { ...channel.current }.dismissVoiceOverlay;
      channel.current?.dismissVoiceOverlay?.();
      offeredAfterDismissal = { ...channel.current }.dismissVoiceOverlay;
    });

    expect(offeredWhileOpening).toBeTypeOf("function");
    expect(offeredAfterDismissal).toBeUndefined();
    expect(screen.queryByTestId("voice-help")).toBeNull();
    expect(channel.current?.dismissVoiceOverlay).toBeUndefined();
  });
});

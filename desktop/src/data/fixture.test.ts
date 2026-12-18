/// <reference types="node" />
import { describe, expect, it, vi } from "vitest";
import { fixtureSelfUpgradeApi } from "./fixture";

describe("fixtureSelfUpgradeApi", () => {
  it("is offered only when the page asks for it", () => {
    expect(fixtureSelfUpgradeApi("?fixture=1&state=docs")).toBeUndefined();
    expect(fixtureSelfUpgradeApi("?fixture=1&state=docs&selfupgrade=1")).toBeDefined();
  });

  it("plays a .dmg app and a Homebrew CLI one release behind, the app's headline as the notice", async () => {
    const check = await fixtureSelfUpgradeApi("?selfupgrade=1")!.check();
    expect(check.updateAvailable).toBe(true);
    expect(check.installed).toBeNull();
    expect(check.checkId).toBeGreaterThan(0);
    expect(check.notice).toBe("DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0)");
    expect(check.app).toMatchObject({ action: "swap-app", actionable: true, confirmQuestion: "Upgrade DOT Deck (desktop app) to v0.47.0?" });
    expect(check.cli).toMatchObject({ action: "brew-upgrade", actionable: true, confirmQuestion: "Upgrade dot-agent-deck CLI to v0.47.0?" });
    expect(check.app.lines[0].text).toBe(check.app.headline);
  });

  // Issue #1753 — the Local daemon section's preview: the app current, the CLI behind.
  it("plays a current app beside a Homebrew CLI one release behind, with no app-wide notice", async () => {
    const check = await fixtureSelfUpgradeApi("?selfupgrade=cli")!.check();
    expect(check.updateAvailable).toBe(false);
    expect(check.notice).toBeNull();
    expect(check.app).toMatchObject({ action: "up-to-date", actionable: false, headline: "DOT Deck (desktop app) is up to date (v0.47.0)." });
    expect(check.cli).toMatchObject({ action: "brew-upgrade", actionable: true, headline: "dot-agent-deck CLI: update available: v0.47.0 (current: v0.46.0)" });
  });

  // Issue #2465 — the Local daemon section's preview of a collector behind a current CLI.
  it("plays a current app and CLI beside a resource collector one release behind", async () => {
    const api = fixtureSelfUpgradeApi("?selfupgrade=collector")!;
    const check = await api.check();
    expect(check.updateAvailable).toBe(false);
    expect(check.notice).toBeNull();
    expect(check.app).toMatchObject({ action: "up-to-date", actionable: false });
    expect(check.cli).toMatchObject({
      action: "upgrade-collector",
      actionable: true,
      current: "0.46.0",
      headline: "Resource collector (dot-agent-deck-collector): update available: v0.47.0 (current: v0.46.0)",
      confirmQuestion: "Upgrade the resource collector (dot-agent-deck-collector) to v0.47.0?",
    });
    vi.useFakeTimers();
    const ran = api.run("cli", check.checkId);
    await vi.runAllTimersAsync();
    vi.useRealTimers();
    expect(await ran).toMatchObject({ ok: true, installed: false });
  });
});

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { OVERLAY_LAYER } from "./useInertBackground";

/**
 * PR #1680 review — `OVERLAY_LAYER` is the order the fence reads the app's
 * overlays in, and it is only true while it matches the order the stylesheet paints them in. jsdom
 * loads no stylesheet, so this reads the numbers back from `styles.css` itself.
 */
describe("the overlay layers", () => {
  const css = readFileSync(resolve("src/styles.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

  /** The `z-index` the last rule whose selector list is exactly `selector` sets. */
  function zIndex(selector: string): number | undefined {
    let found: number | undefined;
    for (const match of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const selectors = match[1].split(",").map((part) => part.trim());
      const z = /(?:^|;)\s*z-index:\s*(\d+)/.exec(match[2]);
      if (z && selectors.includes(selector)) found = Number(z[1]);
    }
    return found;
  }

  /** Scenario: each layer the stack orders overlays by is the z-index its backdrop is painted at. */
  it.each([
    [".sheet-backdrop", OVERLAY_LAYER.sheet],
    [".agent-pane-overlay", OVERLAY_LAYER.pane],
    [".dialog-backdrop", OVERLAY_LAYER.dialog],
  ])("paints %s at its layer", (selector, layer) => {
    expect(zIndex(selector)).toBe(layer);
  });

  /** Scenario: Settings is drawn beneath the pane, and the pane beneath every dialog. */
  it("orders the sheet, the pane and the dialogs", () => {
    expect(OVERLAY_LAYER.pane).toBeGreaterThan(OVERLAY_LAYER.sheet);
    expect(OVERLAY_LAYER.dialog).toBeGreaterThan(OVERLAY_LAYER.pane);
  });

  /// Scenario: the app stylesheet draws dialogs, the waiting-for-approval marker and notices over an agent pane. Keep an explicit inventory of those layers so a newly added surface above the pane needs a decision about hiding or shrinking a native page.
  it("inventories the app surfaces painted above a native page's pane", () => {
    const above = new Map<string, number>();
    for (const match of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const declaration = /(?:^|;)\s*z-index:\s*([^;]+)/.exec(match[2]);
      if (!declaration) continue;
      const layer = Number(declaration[1].trim());
      expect(Number.isFinite(layer), "a non-numeric z-index needs an explicit overlay inventory entry").toBe(true);
      for (const selector of match[1].split(",").map((part) => part.trim())) {
        if (layer > OVERLAY_LAYER.pane) above.set(selector, layer);
        else above.delete(selector);
      }
    }
    expect(Object.fromEntries(above), "dialogs hide the native page; approval and notice peers reserve the height they cover").toEqual({
      ".dialog-backdrop": OVERLAY_LAYER.dialog,
      ".toast-stack": 120,
      ".trust-waiting-marker": 110,
    });
    for (const component of ["AgentPermissionDialog", "SelfUpgradeDialog", "NewAgentDialog", "InterruptedWork", "UpgradeAllDialog", "UpgradeDialog", "ProjectTrustDialog", "AddDeck", "StarPromptDialog", "StartupNoticeDialog", "ConfirmDialog", "AntigravityNoticeDialog", "WhatsNewDialog"]) {
      const source = readFileSync(resolve(`src/components/${component}.tsx`), "utf8");
      expect(source, `${component} must register above the pane so native pages hide`).toMatch(/useInertBackground<[^>]+>\(true, OVERLAY_LAYER\.dialog\)/);
    }
  });
});

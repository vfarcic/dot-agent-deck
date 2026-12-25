import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_DESKTOP_SETTINGS } from "../lib/bridge";
import type { SettingsPanelProps, SettingsSection } from "../lib/settingsContract";
import { SETTINGS_SECTIONS } from "../lib/settingsRegistry";
import { SettingsSheet } from "./SettingsSheet";

/**
 * The section column's two states (PRD #803 M3).
 *
 * These render the sheet directly rather than through `DeckShell`, because
 * the property under test is about the registry's *length* and the real
 * registry has exactly one row. Passing stub sections is what makes the
 * two-section layout reachable today: without it, "the column comes back when a
 * second section lands" is a claim no test can check until #741 or #802 lands,
 * and whoever writes that section has to trust a comment.
 *
 * The stubs are deliberately not the real Appearance panel — a section is an
 * `id`, a `label`, an icon and a component, and nothing about the column knows
 * or cares what a panel renders.
 */
function stubSection(id: string, label: string): SettingsSection {
  return {
    id,
    label,
    icon: () => <svg data-testid={`icon-${id}`} />,
    component: ({ settings }: SettingsPanelProps) => (
      <div data-testid={`stub-body-${id}`}>{label} panel, mode {settings.appearance.mode}</div>
    ),
  };
}

function renderSheet(sections?: SettingsSection[], location: { path?: string; problem?: string } = { path: "/home/dev/.config/dot-agent-deck/desktop.toml" }) {
  const onClose = vi.fn();
  const onSave = vi.fn();
  render(
    <SettingsSheet
      open
      onClose={onClose}
      settings={DEFAULT_DESKTOP_SETTINGS}
      onSave={onSave}
      loaded
      mode="live"
      path={location.path}
      problem={location.problem}
      sections={sections}
    />,
  );
  return { onClose, onSave };
}

describe("SettingsSheet section column", () => {
  it("renders a column of sections, and switches panels, once there are two", () => {
    renderSheet([stubSection("alpha", "Alpha"), stubSection("beta", "Beta")]);

    const nav = screen.getByRole("navigation", { name: "Settings sections" });
    const entries = within(nav).getAllByRole("button");
    expect(entries).toHaveLength(2);
    expect(entries[0]).toHaveTextContent("Alpha");
    expect(entries[1]).toHaveTextContent("Beta");
    expect(screen.getByTestId("settings-layout")).not.toHaveClass("is-single");

    // The first section is active, and its panel is the one rendered.
    expect(screen.getByTestId("settings-section-alpha")).toHaveAttribute("aria-current", "page");
    expect(screen.getByTestId("settings-panel-alpha")).toBeVisible();
    expect(screen.getByTestId("stub-body-alpha")).toBeVisible();
    expect(screen.queryByTestId("stub-body-beta")).not.toBeInTheDocument();

    // Choosing the second one moves both the selection and the panel.
    fireEvent.click(screen.getByTestId("settings-section-beta"));
    expect(screen.getByTestId("settings-section-beta")).toHaveAttribute("aria-current", "page");
    expect(screen.getByTestId("settings-section-alpha")).not.toHaveAttribute("aria-current");
    expect(screen.getByTestId("settings-panel-beta")).toBeVisible();
    expect(screen.queryByTestId("stub-body-alpha")).not.toBeInTheDocument();
  });

  it("drops the column entirely with one section and renders the panel full width", () => {
    renderSheet([stubSection("alpha", "Alpha")]);

    // No column, and no nav entry to click — a one-row list beside a panel
    // reads as unfinished work, so the panel takes the whole sheet instead.
    expect(screen.queryByRole("navigation", { name: "Settings sections" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-section-alpha")).not.toBeInTheDocument();
    expect(screen.getByTestId("settings-layout")).toHaveClass("is-single");

    // The panel itself is unaffected: same registry row, same component.
    expect(screen.getByTestId("settings-panel-alpha")).toBeVisible();
    expect(screen.getByTestId("stub-body-alpha")).toBeVisible();
  });

  it("shows the column for the real registry, which now has six sections", () => {
    // The bridge between the two stub-driven tests above and what a user
    // actually sees. This was the collapsed case until PRD #744's Zoom row
    // landed; it flipped on its own, with no change to the sheet, which is
    // exactly the claim the collapse was built to make good. Inverted rather
    // than deleted, so the live registry's real layout stays pinned. PRD #741's
    // Daemons row took it to three, again with no change to the sheet — the count
    // is pinned so adding a section is a deliberate edit here rather than a
    // silent one. PRD #1401's GitHub row (Sign out of GitHub) and issue
    // #2075's Notifications row each added one, PRD #2875 removed one, and
    // PRD #2662's Substrate row and PRD #2905's What's new row each added
    // one, which makes seven; this line is that deliberate edit.
    expect(SETTINGS_SECTIONS).toHaveLength(7);
    renderSheet();
    expect(screen.getByTestId("settings-layout")).not.toHaveClass("is-single");
    expect(screen.getByRole("navigation", { name: "Settings sections" })).toBeVisible();
    // The first row is the one that renders; the rest are reachable buttons.
    expect(screen.getByTestId(`settings-panel-${SETTINGS_SECTIONS[0].id}`)).toBeVisible();
    // A `radiogroup`, not a `group`: the row's label is a `<span>` named
    // through `aria-labelledby` rather than a `<legend>` (issue #1032). The
    // accessible name is what this asserts, and it survived the change.
    expect(screen.getByRole("radiogroup", { name: "Appearance" })).toBeVisible();
    for (const section of SETTINGS_SECTIONS) {
      expect(screen.getByTestId(`settings-section-${section.id}`)).toBeVisible();
    }
  });

  it("switches to the Zoom section and renders its row", () => {
    renderSheet();
    fireEvent.click(screen.getByTestId("settings-section-zoom"));
    expect(screen.getByTestId("settings-panel-zoom")).toBeVisible();
    expect(screen.getByLabelText("Zoom")).toBeVisible();
    // And the Appearance panel is gone rather than both being mounted.
    expect(screen.queryByRole("radiogroup", { name: "Appearance" })).not.toBeInTheDocument();
  });

  it("says there is nothing to show if the registry is ever emptied", () => {
    renderSheet([]);
    expect(screen.queryByRole("navigation", { name: "Settings sections" })).not.toBeInTheDocument();
    expect(screen.getByText("No settings sections are registered.")).toBeVisible();
  });
});

describe("SettingsSheet footer", () => {
  it("names the file it stores the settings in when nothing is wrong with it", () => {
    renderSheet([stubSection("alpha", "Alpha")]);
    const location = screen.getByTestId("settings-location");
    expect(location).toHaveTextContent("Stored in /home/dev/.config/dot-agent-deck/desktop.toml");
    expect(location).not.toHaveClass("is-problem");
  });

  /**
   * Scenario (issue #829): `DOT_AGENT_DECK_DESKTOP_CONFIG` names a relative
   * path, so the backend resolves it, refuses to read or write it, and reports
   * why. Open Settings and the footer must say what is wrong rather than claim
   * the settings are stored at a path the app will not use.
   */
  it("says why the settings location is unusable instead of naming the path", () => {
    const problem = "The desktop settings path is unusable: it is not an absolute path. This session is using default settings, and nothing will be saved over the file until it is fixed or removed.";
    renderSheet([stubSection("alpha", "Alpha")], { path: "relative/desktop.toml", problem });

    const location = screen.getByTestId("settings-location");
    expect(location).toHaveTextContent(problem);
    expect(location).toHaveClass("is-problem");
    expect(location).not.toHaveTextContent("Stored in");
    expect(location).not.toHaveTextContent("relative/desktop.toml");
  });
});

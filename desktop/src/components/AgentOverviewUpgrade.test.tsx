import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { createFixtureFleet, FIXTURE_DAEMON_ID, FIXTURE_REMOTE_DAEMON_ID, FIXTURE_UNREACHABLE_DAEMON_ID } from "../data/fixture";
import type { UpgradeOutcome } from "../lib/upgrade";
import { VoiceOn } from "../hooks/useVoiceOn";
import type { DeckRuntimeState, DeckSnapshot } from "../types";
import { AgentOverview } from "./AgentOverview";
import { SelfUpgradeDialog } from "./SelfUpgradeDialog";
import type { SelfUpgradeCheck, SelfUpgradePlan, SelfUpgradeResult } from "../lib/selfUpgrade";
import { CLI_LEAVES_DAEMON, COLLECTOR_LEAVES_DAEMON } from "./LocalUpgradeFlow";

/**
 * PRD #1487 M5 — Upgrade on a deck's card on the agent dashboard (D9). The
 * `upgrade` fixture fleet is: this machine's deck at the app's own release,
 * a connected remote deck on an older release with agents running, and a
 * refused remote deck on an older release.
 */
function runtime(fleet: DeckSnapshot[], overrides: Partial<DeckRuntimeState> = {}): DeckRuntimeState {
  return {
    mode: "fixture",
    snapshot: fleet[0],
    fleet,
    terminalData: {},
    clearError: vi.fn(),
    runAction: vi.fn(async () => ({ ok: true })),
    upgradeDaemon: vi.fn(async () => ({ outcome: "restarted", fromVersion: "0.44.0", toVersion: "0.45.0", stopped: { agents: [], roles: [] } }) as UpgradeOutcome),
    decideUpgrade: vi.fn(async () => undefined),
    sendTerminalInput: vi.fn(async () => undefined),
    resizeTerminal: vi.fn(async () => undefined),
    setShownTerminals: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    listProjects: vi.fn(async () => ({ projects: [] })),
    resolveProject: vi.fn(async () => { throw new Error("unresolved"); }),
    setZoom: vi.fn(async (level: number) => level),
    testEndpoint: vi.fn(),
    secretStatus: vi.fn(),
    storeSecret: vi.fn(),
    forgetSecret: vi.fn(),
    getSettings: vi.fn(),
    saveSettings: vi.fn(),
    ...overrides,
  } as unknown as DeckRuntimeState;
}

/** A deck's card, by the name its header shows: "Local daemon" for this machine's, the address for a remote one. */
const group = (deckId: string) => {
  const name = deckId === FIXTURE_DAEMON_ID ? "Local daemon" : deckId;
  const found = screen.getAllByTestId("daemon-group").find((section) => within(section).getByTestId("daemon-identity").textContent === name);
  if (!found) throw new Error(`no card for ${name}`);
  return found;
};

describe("the dashboard's Upgrade action", () => {
  /** Scenario: Shows Upgrade on an older remote deck's card header and nowhere for a deck at the app's release. */
  it("offers Upgrade on the card of an older remote deck only", () => {
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={vi.fn()} />);

    expect(within(group(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-upgrade")).toBeVisible();
    expect(within(group(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-upgrade")).toHaveAccessibleName(`Upgrade the daemon on ${FIXTURE_REMOTE_DAEMON_ID}`);
    expect(within(group(FIXTURE_DAEMON_ID)).queryByTestId("daemon-upgrade")).not.toBeInTheDocument();
    // The refused deck carries it in its note instead, with the sentence that explains it — never twice.
    const refused = group(FIXTURE_UNREACHABLE_DAEMON_ID);
    expect(within(refused).queryByTestId("daemon-upgrade")).not.toBeInTheDocument();
    expect(within(refused).getByTestId("overview-upgrade")).toBeVisible();
    expect(within(refused).getByTestId("overview-incompatible")).toHaveTextContent("Upgrade installs this app's version on that machine");
  });

  /** Scenario: A plain fleet with no older daemon shows no Upgrade anywhere. */
  it("offers nothing when no daemon is older", () => {
    render(<AgentOverview runtime={runtime(createFixtureFleet("fleet"))} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("daemon-upgrade")).not.toBeInTheDocument();
    expect(screen.queryByTestId("overview-upgrade")).not.toBeInTheDocument();
  });

  /** Scenario: Upgrade on a card opens the dialog for THAT deck and runs it there. */
  it("upgrades the deck whose card it was pressed on", async () => {
    const deck = runtime(createFixtureFleet("upgrade"));
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} />);

    fireEvent.click(within(group(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent(`Upgrade the daemon on ${FIXTURE_REMOTE_DAEMON_ID}?`);
    expect(screen.getByTestId("upgrade-confirm-body")).toHaveTextContent("This installs 0.45.0");
    fireEvent.click(screen.getByTestId("upgrade-start"));
    await waitFor(() => expect(deck.upgradeDaemon).toHaveBeenCalledWith(FIXTURE_REMOTE_DAEMON_ID, expect.any(Function)));
    expect(await screen.findByTestId("upgrade-outcome")).toHaveTextContent("now runs 0.45.0");
    fireEvent.click(screen.getByTestId("upgrade-close"));
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
  });

  /** Scenario: With voice on, a row's number opens its agent; with the Upgrade dialog up, the same digit opens nothing behind it. */
  it("keeps the dashboard's number keys off while the Upgrade dialog is open", () => {
    const onNavigate = vi.fn();
    render(<VoiceOn.Provider value={true}><AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={onNavigate} /></VoiceOn.Provider>);

    fireEvent.click(within(group(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "1" });
    expect(onNavigate).not.toHaveBeenCalled();
    expect(screen.getByTestId("upgrade-dialog")).toBeInTheDocument();

    // The control: the same digit with the dialog closed opens the first row.
    fireEvent.click(screen.getByTestId("upgrade-cancel"));
    expect(screen.queryByTestId("upgrade-dialog")).not.toBeInTheDocument();
    fireEvent.keyDown(document.body, { key: "1" });
    expect(onNavigate).toHaveBeenCalled();
  });

  /** Scenario: With voice on, a modal this screen did not open (the shell's own Upgrade dialog) also keeps a digit from opening a row behind it. */
  it("keeps the dashboard's number keys off under a modal it does not own", () => {
    const onNavigate = vi.fn();
    const view = render(<VoiceOn.Provider value={true}><AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={onNavigate} /><div role="alertdialog" aria-modal="true" data-testid="shell-modal" /></VoiceOn.Provider>);
    fireEvent.keyDown(document.body, { key: "1" });
    expect(onNavigate).not.toHaveBeenCalled();

    // The control: the same digit once that modal is gone opens the first row.
    view.rerender(<VoiceOn.Provider value={true}><AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={onNavigate} /></VoiceOn.Provider>);
    fireEvent.keyDown(document.body, { key: "1" });
    expect(onNavigate).toHaveBeenCalled();
  });

  /** Scenario: A runtime that cannot upgrade offers no button rather than one that does nothing. */
  it("offers no button when the runtime cannot upgrade", () => {
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"), { upgradeDaemon: undefined })} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("daemon-upgrade")).not.toBeInTheDocument();
    expect(screen.queryByTestId("overview-upgrade")).not.toBeInTheDocument();
  });
});

describe("the newer-release dialog over the dashboard", () => {
  const headline = "DOT Deck (desktop app): update available: v0.47.0 (current: v0.46.0)";
  const check: SelfUpgradeCheck = {
    checkId: 1,
    latest: "0.47.0",
    updateAvailable: true,
    notice: headline,
    installed: null,
    app: { copy: "app", label: "DOT Deck (desktop app)", headline, current: "0.46.0", latest: "0.47.0", action: "swap-app", actionable: true, confirmQuestion: "Upgrade DOT Deck (desktop app) to v0.47.0?", provenance: { checked: true, reason: null }, lines: [{ text: headline, command: null }] },
    cli: null,
    recheckAfterSecs: 21600,
  };
  const api = { check: vi.fn(), run: vi.fn(), relaunch: vi.fn() };

  /** Scenario: With voice on, the dashboard's rows are numbered. While the app's newer-release dialog is open over it — with Cancel or Upgrade focused — pressing a row's number opens nothing behind the dialog; once it is closed, the same digit opens the row. */
  it("self_upgrade_modal_001 keeps the dashboard's number keys off while the dialog is open", () => {
    const onNavigate = vi.fn();
    const { rerender } = render(
      <VoiceOn.Provider value={true}>
        <AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={onNavigate} />
        <SelfUpgradeDialog check={check} api={api} copies={["app"]} onClose={vi.fn()} />
      </VoiceOn.Provider>,
    );
    expect(screen.getByTestId("self-upgrade-cancel")).toHaveFocus();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "1" });
    screen.getByTestId("self-upgrade-start").focus();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "2" });
    expect(onNavigate).not.toHaveBeenCalled();
    expect(api.run).not.toHaveBeenCalled();

    // The control: the same digit with the dialog closed opens the first row.
    rerender(
      <VoiceOn.Provider value={true}>
        <AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={onNavigate} />
      </VoiceOn.Provider>,
    );
    fireEvent.keyDown(document.body, { key: "1" });
    expect(onNavigate).toHaveBeenCalled();
  });
});

describe("Upgrade on the Local daemon section (issue #1753)", () => {
  const cliHeadline = "dot-agent-deck CLI: update available: v0.45.0 (current: v0.44.0)";
  const cliPlan: SelfUpgradePlan = {
    copy: "cli",
    label: "dot-agent-deck CLI",
    headline: cliHeadline,
    current: "0.44.0",
    latest: "0.45.0",
    action: "brew-upgrade",
    actionable: true,
    confirmQuestion: "Upgrade dot-agent-deck CLI to v0.45.0?",
    provenance: { checked: true, reason: null },
    lines: [
      { text: cliHeadline, command: null },
      { text: "Installed with Homebrew (/opt/homebrew/Cellar/dot-agent-deck/0.44.0/bin/dot-agent-deck). Upgrading runs `brew upgrade dot-agent-deck`, which installs the formula's latest release.", command: null },
    ],
  };
  const appHeadline = "DOT Deck (desktop app) is up to date (v0.45.0).";
  /* The app is current, so the app-wide notice is empty; only the CLI is behind. */
  const check = (cli: SelfUpgradePlan | null = cliPlan): SelfUpgradeCheck => ({
    checkId: 9,
    latest: "0.45.0",
    updateAvailable: false,
    notice: null,
    installed: null,
    app: { copy: "app", label: "DOT Deck (desktop app)", headline: appHeadline, current: "0.45.0", latest: "0.45.0", action: "up-to-date", actionable: false, confirmQuestion: null, provenance: { checked: true, reason: null }, lines: [{ text: appHeadline, command: null }] },
    cli,
    recheckAfterSecs: 21600,
  });
  const brewed: SelfUpgradeResult = { copy: "cli", ok: true, installed: true, relaunch: false, lines: [{ text: "`brew upgrade dot-agent-deck` finished; it now reports v0.45.0.", command: null }] };
  const selfApi = () => ({ check: vi.fn(), run: vi.fn(async () => brewed), relaunch: vi.fn() });
  const behindAppHeadline = "DOT Deck (desktop app): update available: v0.45.0 (current: v0.44.0)";
  const behindCheck = (cli: SelfUpgradePlan | null): SelfUpgradeCheck => {
    const current = check(cli);
    return {
      ...current,
      updateAvailable: true,
      notice: behindAppHeadline,
      app: {
        ...current.app,
        headline: behindAppHeadline,
        current: "0.44.0",
        action: "swap-app",
        actionable: true,
        confirmQuestion: "Upgrade DOT Deck (desktop app) to v0.45.0?",
        lines: [{ text: behindAppHeadline, command: null }],
      },
    };
  };
  /* The `upgrade` fleet with this machine's daemon on an older release than the app. */
  const olderLocal = (from = "0.44.0", to = "0.45.0") => createFixtureFleet("upgrade").map((deck) => (
    deck.connection.deckKind === "local" ? { ...deck, connection: { ...deck.connection, upgradeOffer: { kind: "offered" as const, from, to } } } : deck
  ));

  /** Scenario: The app is current and the CLI is behind: the Local daemon section offers Upgrade, named for the CLI, with the CLI's notice on hover; pressing it shows the CLI's plan, saying the daemon is not restarted, and Upgrade upgrades the CLI alone — the daemon is never asked to restart. */
  it("local_upgrade_001 offers the CLI on the Local daemon section and leaves the daemon alone", async () => {
    const deck = runtime(createFixtureFleet("upgrade"));
    const api = selfApi();
    const onClosed = vi.fn();
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(), api, onClosed }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade the CLI on this machine");
    expect(button).toHaveAttribute("title", cliHeadline);
    // A remote deck's Upgrade is still about its own daemon.
    expect(within(group(FIXTURE_REMOTE_DAEMON_ID)).getByTestId("daemon-upgrade")).toHaveAccessibleName(`Upgrade the daemon on ${FIXTURE_REMOTE_DAEMON_ID}`);

    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-plan-cli")).toHaveTextContent(cliHeadline);
    expect(screen.queryByTestId("self-upgrade-plan-app")).not.toBeInTheDocument();
    expect(screen.getByTestId("self-upgrade-then")).toHaveTextContent(CLI_LEAVES_DAEMON);
    expect(screen.getByTestId("self-upgrade-cancel")).toHaveFocus();
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    expect(api.run).toHaveBeenCalledWith("cli", 9);
    expect(await screen.findByTestId("self-upgrade-result-cli")).toHaveTextContent("it now reports v0.45.0");
    fireEvent.click(screen.getByTestId("self-upgrade-close"));

    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
    expect(onClosed).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Both the CLI and the local daemon are behind: one Upgrade covers both. The CLI's dialog says the daemon restart follows; once the CLI is upgraded and the dialog closed, the daemon's restart onto the app's build starts on its own, through the daemon's usual question. */
  it("local_upgrade_002 upgrades the CLI, then restarts the older local daemon", async () => {
    const deck = runtime(olderLocal());
    const api = selfApi();
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(), api }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade the CLI and the daemon on this machine");
    expect(button).toHaveAttribute("title", `${cliHeadline} Its daemon runs 0.44.0; this app is 0.45.0.`);
    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-then")).toHaveTextContent("After the CLI, DOT Deck restarts the daemon on this machine, which runs 0.44.0, onto 0.45.0, the version that came with this app.");
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    await screen.findByTestId("self-upgrade-result-cli");
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("self-upgrade-close"));

    await waitFor(() => expect(deck.upgradeDaemon).toHaveBeenCalledWith(FIXTURE_DAEMON_ID, expect.any(Function)));
    expect(await screen.findByTestId("upgrade-outcome")).toHaveTextContent("The daemon on this machine now runs 0.45.0");
  });

  /** Scenario: Both are behind and the user cancels the CLI's question: the whole Upgrade ends having changed nothing — no CLI upgrade and no daemon restart. */
  it("local_upgrade_003 Cancel on the CLI ends the whole upgrade", () => {
    const deck = runtime(olderLocal());
    const api = selfApi();
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(), api }} />);
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.click(screen.getByTestId("self-upgrade-cancel"));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(api.run).not.toHaveBeenCalled();
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: The CLI is behind but cannot be upgraded from the app (Nix), and the daemon is older: the CLI's plan says what to do and offers only Close, after which the daemon's Upgrade asks first rather than starting on its own. */
  it("local_upgrade_004 asks before the daemon restart when the CLI was not upgraded", () => {
    const deck = runtime(olderLocal());
    const nix: SelfUpgradePlan = { ...cliPlan, action: "notify-only", actionable: false, confirmQuestion: null, lines: [cliPlan.lines[0], { text: "Installed with Nix (/nix/store/abc/bin/dot-agent-deck), so it is not changed from here.", command: null }] };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(nix), api: selfApi() }} />);
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    expect(screen.queryByTestId("self-upgrade-start")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Upgrade the daemon on this machine?");
    expect(screen.getByTestId("upgrade-dialog")).toHaveAttribute("data-phase", "confirm");
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: Both are behind and the CLI cannot be upgraded from the app (Nix), so its dialog offers only Close: Escape, or a click outside, ends the whole Upgrade rather than going on to the daemon's question. */
  it("local_upgrade_007 Escape on a CLI plan with only Close ends the whole upgrade", () => {
    const deck = runtime(olderLocal());
    const nix: SelfUpgradePlan = { ...cliPlan, action: "notify-only", actionable: false, confirmQuestion: null, lines: [cliPlan.lines[0], { text: "Installed with Nix (/nix/store/abc/bin/dot-agent-deck), so it is not changed from here.", command: null }] };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(nix), api: selfApi() }} />);
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.keyDown(screen.getByTestId("self-upgrade-dialog"), { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.mouseDown(document.querySelector(".dialog-backdrop")!);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: Both are behind and the CLI's folder is not writable, so Upgrade only downloads and checks it, showing the command to install it: closing that result leads to the daemon's Upgrade asking first, never restarting the daemon on its own while the CLI is still the old one. */
  it("local_upgrade_006 asks before the daemon restart after a CLI that was only downloaded", async () => {
    const deck = runtime(olderLocal());
    const command = "sudo install -m 0755 /stage/dot-agent-deck /usr/local/bin/dot-agent-deck";
    const staged: SelfUpgradeResult = { copy: "cli", ok: true, installed: false, relaunch: false, lines: [{ text: "Downloaded and checked. Install it with:", command: null }, { text: command, command }] };
    const api = { check: vi.fn(), run: vi.fn(async () => staged), relaunch: vi.fn() };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(), api }} />);
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    expect(await screen.findByTestId("self-upgrade-result-cli")).toHaveTextContent(command);
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(screen.getByTestId("upgrade-dialog")).toHaveAttribute("data-phase", "confirm");
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /* PRD #1666 part 3 (R-3): what the core says about the agents' hooks follows the CLI's result. */
  const hooksUpdated = "Claude Code and Codex hooks now run this copy (v0.45.0). Restart agents that were already running so they use them.";
  const runWith = (result: SelfUpgradeResult) => ({ check: vi.fn(), run: vi.fn(async () => result), relaunch: vi.fn() });
  const upgradeCli = async (result: SelfUpgradeResult) => {
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={vi.fn()} selfUpgrade={{ check: check(), api: runWith(result) }} />);
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade"));
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    return screen.findByTestId("self-upgrade-result-cli");
  };

  /** Scenario: The CLI is upgraded and its hook refresh put every agent's hooks on it: the CLI's result says so after the upgrade line, with the restart running agents need and nothing to copy. */
  it("local_upgrade_008 a CLI upgrade that refreshed the hooks says so", async () => {
    const result = await upgradeCli({ ...brewed, lines: [...brewed.lines, { text: hooksUpdated, command: null }] });
    expect(result).toHaveTextContent("it now reports v0.45.0");
    expect(result).toHaveTextContent(hooksUpdated);
    expect(within(result).queryByTestId("self-upgrade-copy")).not.toBeInTheDocument();
  });

  /** Scenario: The CLI is upgraded but its hooks still run another copy (or could not be checked): the result names the copy and the exact `hooks install` command, which has its Copy button, and says to restart the affected agents. */
  it("local_upgrade_009 a CLI upgrade whose hooks need attention shows the command to run", async () => {
    const command = "/opt/homebrew/bin/dot-agent-deck hooks install --agent claude-code";
    const result = await upgradeCli({ ...brewed, lines: [...brewed.lines,
      { text: "Claude Code's hooks still run another copy, /home/u/.local/bin/dot-agent-deck.", command: null },
      { text: "To have them run this copy, run:", command: null },
      { text: command, command },
      { text: "Then restart the affected agents.", command: null }] });
    expect(result).toHaveTextContent("still run another copy");
    expect(within(result).getByTestId("self-upgrade-command")).toHaveTextContent(command);
    expect(within(result).getByTestId("self-upgrade-copy")).toBeVisible();
    expect(result).toHaveTextContent("Then restart the affected agents.");
  });

  /** Scenario: The CLI is only downloaded, not installed: the result gives the install command, then says the agents' hooks were not updated and gives the `hooks refresh` command to run once it is installed — never a claim that the hooks are ready. */
  it("local_upgrade_010 a CLI that was only downloaded says its hooks were not updated", async () => {
    const install = "sudo install -m 0755 /stage/dot-agent-deck /usr/local/bin/dot-agent-deck";
    const refresh = "/usr/local/bin/dot-agent-deck hooks refresh";
    const result = await upgradeCli({ copy: "cli", ok: true, installed: false, relaunch: false, lines: [
      { text: "Downloaded and checked. Install it with:", command: null },
      { text: install, command: install },
      { text: "Agent hooks were not updated. Once it is installed, update them with:", command: null },
      { text: refresh, command: refresh }] });
    const commands = within(result).getAllByTestId("self-upgrade-command").map((line) => line.textContent);
    expect(commands).toEqual([install, refresh]);
    expect(result).toHaveTextContent("Agent hooks were not updated.");
    expect(result).not.toHaveTextContent("now run this copy");
  });

  /** Scenario: The CLI is current and the local daemon is at the app's release: the Local daemon section offers no Upgrade. */
  it("local_upgrade_005 offers nothing on the Local daemon section while both are current", () => {
    const current: SelfUpgradePlan = { ...cliPlan, action: "up-to-date", actionable: false, confirmQuestion: null, headline: "dot-agent-deck CLI is up to date (v0.45.0)." };
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={vi.fn()} selfUpgrade={{ check: check(current), api: selfApi() }} />);
    expect(within(group(FIXTURE_DAEMON_ID)).queryByTestId("daemon-upgrade")).not.toBeInTheDocument();
  });

  /** Scenario: The app and the local daemon are behind, while the CLI is current or absent. The Local daemon section's Upgrade names the app and the daemon, opens the app's upgrade instead of restarting the daemon onto the old app's build, and leaves the daemon to the relaunched app. */
  it.each([
    ["current", { ...cliPlan, action: "up-to-date" as const, actionable: false, confirmQuestion: null, headline: "dot-agent-deck CLI is up to date (v0.45.0)." }],
    ["not installed", null],
  ])("local_upgrade_016 leads with the app when only the daemon is behind and the CLI is %s", async (_state, cli) => {
    const deck = runtime(olderLocal("0.43.0", "0.44.0"));
    const swapped: SelfUpgradeResult = { copy: "app", ok: true, installed: true, relaunch: true, lines: [{ text: "Replaced DOT Deck with v0.45.0. Quit and reopen DOT Deck to run it.", command: null }] };
    const api = { check: vi.fn(), run: vi.fn(async () => swapped), relaunch: vi.fn() };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: behindCheck(cli), api }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade DOT Deck and the daemon on this machine");
    expect(button).toHaveAttribute("title", `${behindAppHeadline} Its daemon runs 0.43.0; this app is 0.44.0.`);
    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-plan-app")).toHaveTextContent(behindAppHeadline);
    expect(screen.queryByTestId("self-upgrade-plan-cli")).not.toBeInTheDocument();
    expect(screen.getByTestId("self-upgrade-confirm")).toHaveAttribute("data-copy", "app");
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    expect(api.run).toHaveBeenCalledWith("app", 9);
    await screen.findByTestId("self-upgrade-result-app");
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: The app was already upgraded and waits for a relaunch, no CLI is installed, and the local daemon is older. The Local daemon section's Upgrade names the app and opens its installed result with Relaunch rather than restarting the daemon onto the build this app still runs. */
  it("local_upgrade_017 leads with an app waiting for a relaunch when no CLI is installed", () => {
    const deck = runtime(olderLocal("0.43.0", "0.44.0"));
    const installed: SelfUpgradeResult = { copy: "app", ok: true, installed: true, relaunch: true, lines: [{ text: "Replaced DOT Deck with v0.45.0. Quit and reopen DOT Deck to run it.", command: null }] };
    const notice = "DOT Deck v0.45.0 is installed. Relaunch to run it.";
    const waiting: SelfUpgradeCheck = { ...behindCheck(null), updateAvailable: false, notice, installed };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: waiting, api: selfApi() }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade DOT Deck and the daemon on this machine");
    expect(button).toHaveAttribute("title", `${notice} Its daemon runs 0.43.0; this app is 0.44.0.`);
    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-result-app")).toHaveTextContent("Quit and reopen DOT Deck");
    expect(screen.getByTestId("self-upgrade-relaunch")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: The app, the CLI and the local daemon are all behind. The existing Local daemon section Upgrade names all three and its hover names both updates as well as the daemon's versions. */
  it("local_upgrade_018 names the app, the CLI and the daemon", () => {
    render(<AgentOverview runtime={runtime(olderLocal("0.43.0", "0.44.0"))} onNavigate={vi.fn()} selfUpgrade={{ check: behindCheck(cliPlan), api: selfApi() }} />);
    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade DOT Deck, the CLI and the daemon on this machine");
    expect(button).toHaveAttribute("title", `${behindAppHeadline} ${cliHeadline} Its daemon runs 0.43.0; this app is 0.44.0.`);
  });

  /* Issue #2465: the CLI is current, and the release resource collector beside it is behind. */
  const collectorHeadline = "Resource collector (dot-agent-deck-collector): update available: v0.45.0 (current: v0.44.0)";
  const collectorPlan: SelfUpgradePlan = {
    ...cliPlan,
    headline: collectorHeadline,
    current: "0.44.0",
    action: "upgrade-collector",
    confirmQuestion: "Upgrade the resource collector (dot-agent-deck-collector) to v0.45.0?",
    lines: [
      { text: collectorHeadline, command: null },
      { text: "dot-agent-deck CLI at /home/u/.local/bin/dot-agent-deck is up to date (v0.45.0), but the resource collector beside it, /home/u/.local/bin/dot-agent-deck-collector, runs v0.44.0. Upgrading it leaves the CLI as it is.", command: null },
    ],
  };
  const collectorUpgraded: SelfUpgradeResult = { copy: "cli", ok: true, installed: false, relaunch: false, lines: [{ text: "Upgraded the resource collector at /home/u/.local/bin/dot-agent-deck-collector from v0.44.0 to v0.45.0.", command: null }] };

  /** Scenario: The app and the CLI are current, but the resource collector beside the CLI is behind: the Local daemon section offers Upgrade, named for the collector, with the collector's notice on hover; the dialog says neither the CLI nor the daemon changes, and Upgrade runs the CLI's plan, which upgrades the collector alone; the daemon is never asked to restart. */
  it("local_upgrade_019 offers a collector behind a current CLI on the Local daemon section", async () => {
    const deck = runtime(createFixtureFleet("upgrade"));
    const api = { ...selfApi(), run: vi.fn(async () => collectorUpgraded) };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(collectorPlan), api }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade the resource collector on this machine");
    expect(button).toHaveAttribute("title", collectorHeadline);
    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-plan-cli")).toHaveTextContent(collectorHeadline);
    expect(screen.getByTestId("self-upgrade-question")).toHaveTextContent("Upgrade the resource collector (dot-agent-deck-collector) to v0.45.0?");
    expect(screen.getByTestId("self-upgrade-then")).toHaveTextContent(COLLECTOR_LEAVES_DAEMON);
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    expect(api.run).toHaveBeenCalledWith("cli", 9);
    expect(await screen.findByTestId("self-upgrade-result-cli")).toHaveTextContent("Upgraded the resource collector");
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });

  /** Scenario: The resource collector beside a current CLI is behind and the local daemon is older than the app: one Upgrade names both; the dialog says the collector changes neither the CLI nor the daemon and that the daemon's restart is offered after it, which then asks rather than starting on its own. */
  it("local_upgrade_020 offers the daemon's restart after a collector, asking first", async () => {
    const deck = runtime(olderLocal());
    const api = { ...selfApi(), run: vi.fn(async () => collectorUpgraded) };
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} selfUpgrade={{ check: check(collectorPlan), api }} />);

    const button = within(group(FIXTURE_DAEMON_ID)).getByTestId("daemon-upgrade");
    expect(button).toHaveAccessibleName("Upgrade the resource collector and the daemon on this machine");
    fireEvent.click(button);
    expect(screen.getByTestId("self-upgrade-then")).toHaveTextContent("After it, DOT Deck offers to restart the daemon on this machine, which runs 0.44.0, onto 0.45.0");
    fireEvent.click(screen.getByTestId("self-upgrade-start"));
    expect(await screen.findByTestId("self-upgrade-result-cli")).toHaveTextContent("Upgraded the resource collector");
    fireEvent.click(screen.getByTestId("self-upgrade-close"));
    expect(deck.upgradeDaemon).not.toHaveBeenCalled();
  });
});

describe("the dashboard's Replace daemon (issue #1073)", () => {
  /** A fleet whose local daemon answered and was refused, beside a connected remote deck that is the SELECTED one. */
  function refusedLocalFleet(): DeckSnapshot[] {
    const [local, remote] = createFixtureFleet("fleet");
    const refused: DeckSnapshot = {
      ...local,
      agents: [],
      connection: { ...local.connection, status: "error", daemonDetected: true, runningAgentCount: 2, message: "This daemon was built from a version this app cannot read safely." },
    };
    return [remote, refused];
  }

  /** Scenario: With a remote daemon selected, the refused local daemon's card offers Replace daemon, and it runs the replace on the LOCAL daemon. */
  it("replaces the local daemon from its card when another daemon is selected", async () => {
    const deck = runtime(refusedLocalFleet(), { mode: "live" });
    expect(deck.snapshot.connection.deckId).toBe(FIXTURE_REMOTE_DAEMON_ID);
    render(<AgentOverview runtime={deck} onNavigate={vi.fn()} />);

    const note = within(group(FIXTURE_DAEMON_ID)).getByTestId("overview-incompatible");
    expect(note).toHaveTextContent("Replace daemon stops this daemon and starts the one that came with this app");
    fireEvent.click(within(group(FIXTURE_DAEMON_ID)).getByTestId("overview-replace"));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("Replace");
    fireEvent.click(screen.getByTestId("upgrade-start"));
    await waitFor(() => expect(deck.upgradeDaemon).toHaveBeenCalledWith(FIXTURE_DAEMON_ID, expect.any(Function)));
  });

  /** Scenario: A refused REMOTE daemon offers no Replace (it has Upgrade instead), and the fixture preview offers none either. */
  it("offers Replace only on the local daemon, in live mode", () => {
    const view = render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"), { mode: "live" })} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("overview-replace")).not.toBeInTheDocument();
    view.unmount();
    render(<AgentOverview runtime={runtime(refusedLocalFleet())} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("overview-replace")).not.toBeInTheDocument();
  });
});

describe("the dashboard's Upgrade all action", () => {
  const upgradeAll = () => ({
    check: vi.fn(async () => ({ batchId: "batch-1", headline: "Checked 2 remote decks: 2 to upgrade.", toUpgrade: 2, decks: [] })),
    run: vi.fn(),
    stop: vi.fn(),
  });

  /** Scenario: Issue #1600 — the top bar shows Upgrade all while a remote deck runs an older daemon, and pressing it opens the dialog, which checks every deck. */
  it("offers Upgrade all while a remote deck is older and opens the dialog", async () => {
    const batch = upgradeAll();
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"), { upgradeAll: batch })} onNavigate={vi.fn()} />);
    const button = screen.getByTestId("overview-upgrade-all");
    expect(button).toHaveAccessibleName("Upgrade all daemons");
    fireEvent.click(button);
    expect(screen.getByTestId("upgrade-all-dialog")).toBeVisible();
    await waitFor(() => expect(screen.getByTestId("upgrade-all-headline")).toHaveTextContent("Checked 2 remote decks: 2 to upgrade."));
    expect(batch.check).toHaveBeenCalledTimes(1);
  });

  /** Scenario: Issue #1600 — no Upgrade all when no remote deck is older, or when the bridge has no batch. */
  it("offers no Upgrade all when nothing is older or the bridge has no batch", () => {
    const { unmount } = render(<AgentOverview runtime={runtime(createFixtureFleet("fleet"), { upgradeAll: upgradeAll() })} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("overview-upgrade-all")).not.toBeInTheDocument();
    unmount();
    render(<AgentOverview runtime={runtime(createFixtureFleet("upgrade"))} onNavigate={vi.fn()} />);
    expect(screen.queryByTestId("overview-upgrade-all")).not.toBeInTheDocument();
  });
});

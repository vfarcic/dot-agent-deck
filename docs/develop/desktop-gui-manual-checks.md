# The desktop app: checks by hand

No automated tier reaches macOS's WebKit, a real agent in the packaged app, a second machine, or what another client on the same agent sees. These walks do. Run the ones your change touches, against disposable projects and with the app you would ship (`pnpm tauri dev`, or a bundle), and say in the pull request which you ran, on which platform and against which daemon versions. `task run-all` gives you a TUI and the app on one sandbox daemon ([local-run.md](local-run.md)). Read CLAUDE.md rule 16 before you run it from a worktree that agents edit.

| Your change touches | Run |
|---|---|
| Connecting, the Dashboard, or attaching terminals | [A real agent, end to end](#a-real-agent-end-to-end) |
| The pane, or the size of a PTY | [The agent pane, and the PTY resize nobody else checks](#the-agent-pane-and-the-pty-resize-nobody-else-checks) |
| Zoom, or type sizes | [Zoom, at both ends of the ladder](#zoom-at-both-ends-of-the-ladder) |
| Colours, or the settings store | [Both appearances, and the settings surface](#both-appearances-and-the-settings-surface) |
| Starting or quitting the app | [Starting the app while it runs](#starting-the-app-while-it-runs) |
| New agent, or anything for a remote daemon | [The New agent flow, on a local deck and a remote one](#the-new-agent-flow-on-a-local-deck-and-a-remote-one) |

## A real agent, end to end

1. Start the app, press **Start daemon** if it is offered, and launch an orchestration from **New agent** in a disposable project. Each role appears under one orchestration, in role order, with its orchestrator marked. Type to a real agent in its pane.
2. **Closing the pane leaves no terminal attached.** On the Dashboard, the app's connections to the attach socket that stream a terminal end shortly after the pane closes (`lsof -p <desktop pid>`). Opening the pane again replays its output, which is by design.
3. **Read the columns.** Tick them all in **Columns**. **CLI** names a command you could type. **Last activity** differs between an agent you drive and one you left alone. It is blank when the daemon reports no live session, and **Uptime** is then still filled in. A delegation with `clear = true` resets that worker's uptime and no other. On macOS, press **Escape** with the menu open: Safari does not focus a button on click, so whether Escape closes the menu in WKWebView is unverified ([#957](https://github.com/vfarcic/dot-agent-deck/issues/957)).
4. **Quit the app and start it again.** The column choice is still there.
5. **Stop the daemon under the running app.** Its section says it is disconnected and lists no agents, and the counters read `—` and not `0`. Start it again and the section comes back.

## The agent pane, and the PTY resize nobody else checks

The unit and browser tiers see the size the app **proposes**. [The driver tier](desktop-gui-driver-tier.md) sees a PTY change once for a focus claim, once for a smaller window and once for a zoom step, on Linux with a shell. The rest is checked here only, and it needs a **real agent**, because a pane without a live process reflows nothing.

1. **Open the pane from an agent's row**, with the control and by clicking the row. A drag across the row's text selects it and opens nothing. The agent's own TUI lays itself out again at the pane's width. Output of the right size and the wrong shape means the daemon was not told the new size, which looks like the agent misbehaving.
2. **Resize the window and step the zoom while the pane is open.** The agent's grid follows within a moment.
3. **Close the pane** with its control, and with `Esc` while the keyboard is not in the terminal. The Dashboard is as you left it: scroll position, columns, filter.
4. **Attach a TUI to the same agent in a narrower terminal**, with the same daemon.
   - Click into the app and open the pane. The agent takes the pane's size, and the TUI's pane reflows and clips at its right edge, with nothing on its screen that explains why. That is the feature working.
   - Click into the terminal or press a key there. The agent takes the TUI's size, and the app's pane draws that grid and leaves the rest of its box unused. That is by design too: the app proposes and the daemon decides. Click back into the app and the agent returns to the pane's size. Each switch is one reflow.
   - Switch to a third application. Nothing reflows, because the rule is the client focused **last**.
   - tmux without `set -g focus-events on` reports no focus change, so there the TUI takes over at the first key or click. Check that it still does.
   - Repeat the switch at 300% zoom.
5. **Open an agent on a daemon that is not the selected one.** Its row has the same control, and its pane is live. Type into it and confirm that the keys reach that agent and not one with the same id on another daemon. The Daemon selector does not change, and `desktop.toml` is byte for byte the same before and after. Take that daemon away: the pane replaces the terminal with a sentence that names it and gives its failure.
6. **The pane is modal.** Tab does not leave it, and nothing behind it can be clicked.

## Starting the app while it runs

[The driver tier](desktop-gui-driver-tier.md) starts the app twice on Linux, with no window manager. macOS, Windows and a minimized window are checked here only, with an **installed** app, because a development build takes no part in the check.

1. **Start it again with its window behind another one**: from the desktop shortcut on Windows, and with `open -n "/Applications/Agent Deck.app"` on macOS, where Finder and the Dock bring the app forward without starting it. The window comes to the front, and there is one app.
2. **Do the same with the window minimized.** It is restored.
3. **Run `pnpm tauri dev` beside it.** The development build opens its own window.
4. **Quit it and start it at once.** It opens again.

## Zoom, at both ends of the ladder

Run it with a real agent in a pane.

- **Step to 300% and back, then to 75%.** Nothing is clipped at the right edge or overlaps, the layout behaves like that of a narrower window, and the smallest type is still readable.
- **The agent lays itself out again at each step**, instead of only being scaled.
- **Nothing is typed into the agent.** Press each zoom key several times with the terminal focused. Do this on Linux or Windows, because on macOS the terminal ignores these keys anyway.
- **Set 150%, quit and start again.** The first frame is already at 150%. A frame at 100% first means the Rust side did not apply it.
- **The keys and the Zoom row agree**, in both directions.

## Both appearances, and the settings surface

This is the check of the app's colours in the WebKit builds that ship. Do it once with the operating system set to Light and once to Dark.

- **Visit each surface**: the Dashboard and the rail, a pane, New agent, Settings, a confirmation, and the failure and empty states (`?state=disconnected`, `error` and `empty` in the fixture preview, which are the ones least often opened). Nothing is light on dark or dark on light, and each surface still separates from its parent.
- **Override in both directions**, Light on a dark machine and Dark on a light one, because they use different CSS. Then choose **System** and change the operating system's setting with the app open: the window follows without a restart.
- **The terminals stay dark** in both appearances, by decision.
- **The first frame has the chosen palette.** Set an override that disagrees with the operating system, quit, and start the app several times. A flash of the other palette is a race, so one clean start proves little ([#845](https://github.com/vfarcic/dot-agent-deck/issues/845)).
- **The choice survives a restart**, and the footer of Settings names a file that exists. The fixture preview says there is no file.
- **A broken file does not stop the app.** Delete `desktop.toml`, then corrupt it, then make it unreadable, and start the app each time.

## The New agent flow, on a local deck and a remote one

[The driver tier](desktop-gui-driver-tier.md) starts one shell on a local daemon through this dialog. A remote daemon, modes, orchestrations and a real agent are checked here only. Select **All daemons**, and do it once for a local daemon and once for a remote one ([configuring one by hand](desktop-gui-remote-decks.md#configuring-a-remote-deck-by-hand)).

1. **Open it** with `Ctrl+N` (`Cmd+N` on macOS), from the top bar, and from a daemon's own section, which chooses that daemon for you. A daemon that cannot take a start is not offered in the field.
2. **Browse on the daemon's machine.** The listing opens at that machine's default directory or home, and not at yours. Hidden directories appear with **Show hidden**, a link shows its tag, and a project shows **project**. In a directory with more than 1000 subdirectories, a filter finds one past the thousandth.
3. **Start a plain agent.** The pane opens on it, and the Dashboard lists it under the daemon you chose. Open the dialog again for the same daemon: Command holds what you last started there, unless that daemon's config sets `default_command`.
4. **Start a `schedule` and a `dispatcher` agent.** Each receives its seed, which names the directory you chose.
5. **Launch an orchestration.** The roles appear under one title, each running the command its config gives it, and the start role gets its prompt with no `## Your task` section. The same Name is refused while it runs.
6. **Stop the plain agent and close the orchestration** from the Dashboard. The confirmation names the roles, and they are gone from the daemon, which you can check with the TUI there.
7. **Take the daemon away while the form is open**, then press Start. The refusal is shown in the dialog, and nothing starts on another daemon.
8. **Point a remote row at an older daemon.** One from before PRD #1223 offers no **New agent** and is not in the field. One from before issue #1240 browses without **Show hidden** and link rows.

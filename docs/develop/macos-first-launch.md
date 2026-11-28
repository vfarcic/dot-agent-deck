# Running the tests on macOS: the first-launch scan

On some Macs the first launch of a freshly written executable stalls while macOS assesses it, and the test suites write and launch many such files. This page says how to tell whether your Mac does it, how to exempt the terminal you test from, and what the exemption gives up. Linux, and GitHub's macOS runner, do not show it.

## What it looks like

Fast-tier tests that launch a stub script, a probe target or a freshly built binary fail **alone, at low load**, with messages such as `it did not exit within 2000ms`, `did not answer --version: it did not exit within 10s`, or `daemon never bound its attach socket … within 15s` with the harness's load verdict reading QUIET. While the suite runs, `ps -Ao pcpu,comm -r` shows `syspolicyd` and `XprotectService` near the top.

Measured on a developer Mac (Darwin 25):

| when | first launch of a new two-line `#!/bin/sh` script | second launch of the same file |
| --- | --- | --- |
| a quiet machine (issue #2260's comment on #2183) | 2.44 s | 0.00 s |
| the scanner behind on a backlog (PR #2177) | 8.4–10.1 s | 4–10 ms |
| after the scanner caught up (PR #2177) | 0.13–0.17 s | — |

The cost is per file: launching the same file again is fast, while writing a new one pays it again. GitHub's `build-macos` runner measured first launches at p50 35 ms and at most 116 ms (run [42756177226](https://github.com/vfarcic/dot-agent-deck/actions/runs/42756177226)), so a green `build-macos` says nothing about this.

## Check your Mac

```sh
f="$(mktemp -d)/probe"; printf '#!/bin/sh\nexit 0\n' > "$f"; chmod +x "$f"
time "$f"; time "$f"
```

If the first `real` is well over the second (hundreds of milliseconds or more), your Mac pays the cost from this terminal.

## The exemption

macOS skips the assessment for processes started from an app listed and switched on under **System Settings → Privacy & Security → Developer Tools**.

1. Run `sudo spctl developer-mode enable-terminal` once. It adds Terminal to the Developer Tools list in that pane.
2. In that pane, switch on the app you run the tests from. For any app other than Terminal (Ghostty, iTerm2, an editor's terminal, or Agent Deck when you test from a deck pane), add it with **+** and switch it on.
3. **Quit and reopen that app.** The exemption applies to processes it starts after it reopens: in PR #2177's measurement, a Ghostty window opened after the change launched fresh scripts in 0.00 s, while an Agent Deck pane started before it still took 8–58 s.
4. Run the probe above again from the reopened app.

What it gives up: programs started from that app are no longer assessed on first launch, including ones you download and run from it. Whether to accept that on your machine is your decision; nothing in the repository requires it.

## What the tests do about it without the exemption

Some tests were changed to leave the launch cost out of what they time, or to pay it once: PR #2177 for its four tests, and issue #2585 for `daemon_restart::tests::the_version_reader_is_stopped_when_a_child_keeps_stdout_open` (one script per case, reused by every retry) and `opencode_manage::tests::opencode_plugin_ancestry_lookup_never_delays_the_idle_report_and_is_bounded` (the plugin's `execFileSync` time is left out of its 1000 ms bound). Each still asserts its bound.

Others cannot be made to survive a slow first launch from the test side, because the time limit that runs out is the production code's: the OpenCode plugin's `inbox fetch` and `hook` sends are bounded at 3 s and 5 s, and a recorder that takes longer than that to start is killed before it writes. Widening those limits for a test would stop the test exercising the code it covers. On a Mac that shows the cost, those tests need the exemption, or a rerun once the scanner has caught up; issue #2183's comments list the ones met so far.

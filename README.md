<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/lockup-dark.svg">
    <img alt="DOT Deck logo: three stacked terminal windows beside the words DOT Deck" src="assets/brand/lockup-light.svg" width="440">
  </picture>
</p>

# DOT Deck (`dot-agent-deck`)

**Run several AI coding agents at once — Claude Code, Codex, OpenCode and others — and see what every one of them is doing, in a desktop app or in your terminal.**

[![CI](https://github.com/vfarcic/dot-agent-deck/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/vfarcic/dot-agent-deck/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/vfarcic/dot-agent-deck)](https://github.com/vfarcic/dot-agent-deck/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

<p align="center">
  <img src="site/static/img/orchestration-desktop-home.png" width="47%" alt="The DOT Deck desktop app's dashboard across several daemons: standalone agents, and two orchestrations grouped under their orchestrators with the workers they started (coder-1, coder-2, reviewer-1, …)">
  <img src="site/static/img/orchestration-tui-home.png" width="51%" alt="The DOT Deck terminal UI on an orchestration's tab: the cards of the orchestrator and the four workers it started, run by Claude Code, Codex and OpenCode, beside the orchestrator's pane">
</p>
<p align="center"><em>The same orchestration in the desktop app (left) and the terminal UI (right). <a href="https://www.youtube.com/watch?v=aTB4Iou5YfU">Watch it run: 45 agents across 3 machines (video)</a>.</em></p>

## Install

**The desktop app** (macOS on Apple Silicon and Linux amd64): download the `.dmg` or the `.deb` from the [latest release](https://github.com/vfarcic/dot-agent-deck/releases/latest); [Installation → Desktop app](https://deck.devopstoolkit.ai/docs/installation.md) says how to install it.

**The terminal UI and the CLI** (macOS and Linux; Windows through WSL):

```bash
brew tap vfarcic/tap && brew install dot-agent-deck
```

No Homebrew? [Installation](https://deck.devopstoolkit.ai/docs/installation.md) has the desktop app's details, the binary download and Nix.

## Your first agent

**In the desktop app:** open it, and press **Start daemon** if its Dashboard offers it. Press **New agent**, choose the daemon, browse to your project and press **Use this directory**, then check **Command** (for example `claude`) and press **Create agent**.

**In the terminal UI:**

```bash
cd ~/code/your-project   # 1. go to the repository the agent should work in
dot-agent-deck           # 2. open DOT Deck; it sets up status tracking for the agents it finds
```

3. Press `Ctrl+n`. The directory picker opens in the directory you are in, or in the `default_dir` you configured; move to your project if it is not there (`h` up, `l` into a folder) and press `Space` to choose it. In the form, press `Enter` twice to reach **Command**. It may already hold your last command: keep it, or delete it with `Backspace`, type `claude` (or `codex`, `opencode`, …), and press `Enter`.

A row (desktop app) or a card (terminal UI) appears for the agent with its live status — Idle, Thinking, Working, or waiting for you. Start a second one the same way, and a third. In the terminal UI, `Ctrl+c` then **Detach** leaves the agents running; run `dot-agent-deck` again and they are where you left them. [Getting started](https://deck.devopstoolkit.ai/docs/getting-started.md) walks through it with a check at every step.

## When you need more

- **The desktop app** (macOS on Apple Silicon and Linux amd64). A client of the same background daemon as the terminal UI: an agent you start in one client shows up in the other. It also puts several daemons on one dashboard. [Desktop app](https://deck.devopstoolkit.ai/docs/desktop/index.md)
- **Orchestration.** Define roles in `.dot-agent-deck.toml` — orchestrator, coder, reviewer, release — and start them together. One agent hands each piece of work to the right worker, and you watch the hand-offs land. [Orchestration](https://deck.devopstoolkit.ai/docs/orchestration.md)
- **Dispatch.** Ask a dispatcher agent for something and it makes a separate copy of your repository (a git worktree), puts one agent or a whole orchestration to work in it, and reports back when it is done. Your own working tree is not touched. [Dispatcher mode](https://deck.devopstoolkit.ai/docs/dispatcher-mode.md)
- **Your agent client, as it is.** Claude Code, Codex, OpenCode, Pi and Antigravity CLI run with your own configs, skills and choice of LLM; any other command runs in a pane without status tracking. [Session management](https://deck.devopstoolkit.ai/docs/session-management.md)
- **Schedules.** Run a prompt on a cron schedule; the daemon fires it even with both clients closed. [Schedules](https://deck.devopstoolkit.ai/docs/scheduled-tasks.md)
- **Remote environments.** Run the daemon and the agents on another machine over ssh, and disconnect without stopping them. [Remote environments](https://deck.devopstoolkit.ai/docs/remote-environments.md)
- **Kubernetes.** Run a deck in a Kubernetes cluster with Agent Substrate, where each agent works in a sandbox of its own. [Run a deck in a cluster](https://deck.devopstoolkit.ai/docs/remote-kubernetes.md)
- **Telemetry.** Send a metadata-only record of every agent run — which agent, which role, how long, how it ended, tokens and cost where the agent reports them — to the OpenTelemetry backend of your choice. Off until you configure it. [Telemetry](https://deck.devopstoolkit.ai/docs/telemetry.md)

## Documentation

Everything is at **[deck.devopstoolkit.ai](https://deck.devopstoolkit.ai)**.

The docs are written so your AI agent can set DOT Deck up for you. Point it at [llms.txt](https://deck.devopstoolkit.ai/llms.txt), the index of every page, or, once DOT Deck is installed, have it run `dot-agent-deck docs`, which prints the docs for the version you have.

## License

[MIT](LICENSE)

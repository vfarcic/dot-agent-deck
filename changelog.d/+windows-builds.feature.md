## Native Windows builds, as a preview

DOT Deck's terminal UI, daemon and CLI now run natively on Windows, on x86_64 and ARM64, as a **preview**: the builds are tested automatically and the main parts were tried on a Windows machine, but nobody has used them for daily work yet. WSL stays the fully supported way to run the deck on Windows, and there is no desktop app for Windows.

Install with Scoop, which failed until now because the manifest named a Windows download no release had:

```powershell
scoop bucket add vfarcic https://github.com/vfarcic/scoop-bucket
scoop install dot-agent-deck
```

Or download `dot-agent-deck-windows-amd64.exe` or `dot-agent-deck-windows-arm64.exe` from the release. The `.exe` is not signed, so Windows may warn before it runs it.

You can run Claude Code, Codex, OpenCode and Pi with their status on the cards, start teams of agents, and get agents back with their conversations after the deck restarts. `dot-agent-deck daemon install` runs the daemon as a Windows logon task, `dot-agent-deck upgrade` upgrades the deck (with Scoop, it shows the commands to run), and `dot-agent-deck connect` works from Windows to a Linux or macOS machine and to a Windows machine you installed the deck on.

The main gaps: Devin shows no status on its card, Devin and Antigravity have not been tried on Windows yet, background commands are not counted, and the ARM64 build is checked only for starting and reporting its version.

See [Windows](https://deck.devopstoolkit.ai/docs/windows.md) for what works, what does not yet, and what behaves differently.

## Commands the deck shows on Windows can be pasted into `cmd.exe`

On Windows, the commands DOT Deck shows for you to run, such as `dot-agent-deck trust approve <folder>`, put a folder or a program in single quotes, which only PowerShell understands. They now work in both `cmd.exe` and PowerShell, folders with spaces included. Two kinds still work in PowerShell only: a command with a `$` or a backtick in a name, and one that updates the hooks of several agents at once when the deck's own folder has a space in its name.

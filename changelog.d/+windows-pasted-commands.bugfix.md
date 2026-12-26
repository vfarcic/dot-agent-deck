## Commands the deck shows on Windows can be pasted into `cmd.exe`

On Windows, the commands DOT Deck shows for you to run, such as `dot-agent-deck trust approve <folder>`, put a folder or a program in single quotes, which only PowerShell understands. They now work in both `cmd.exe` and PowerShell, folders with spaces included.

A project can give its folder or its orchestration a name that a Windows terminal would run as something else, for example one with `%`, `$` or `"` in it. Such a name is no longer in the command that approves the project. The command then shows every orchestration of the project before it asks, or the deck tells you to open a terminal in the project's folder and run `dot-agent-deck trust approve` there.

A command that starts the deck by its own path still works in PowerShell only when that path has a `$` or a backtick in it, or when the command updates the hooks of several agents at once and the path has a space or another character that needs quotes.

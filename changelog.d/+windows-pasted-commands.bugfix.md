## Commands the deck shows on Windows can be pasted into `cmd.exe`

On Windows, the commands DOT Deck shows for you to run, such as `dot-agent-deck trust approve <folder>`, put a folder or a program in single quotes, which only PowerShell understands. They now work in both `cmd.exe` and PowerShell, folders with spaces included.

A project can give its folder or its orchestration a name that a Windows terminal would run as something else, for example one with `%`, `$` or `"` in it. Such a name is no longer in the command that approves the project. When it is the orchestration's name, the message says that the command covers every orchestration of the project, and the command shows them all before it asks. When it is the folder's name, the deck shows no command: it names the characters and tells you to rename the folder first, or, when it is the name of a server or a share, to open the project by another path.

A command that starts the deck by its own path still works in PowerShell only when that path has a `$` or a backtick in it, or when the command updates the hooks of several agents at once and the path has a space or another character that needs quotes.

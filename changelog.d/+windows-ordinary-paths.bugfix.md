## Folders on Windows are shown the way you know them

On Windows, the replies of `dot-agent-deck dispatch --dir` and `dot-agent-deck close`, `dot-agent-deck daemon status`, Interrupted work and the desktop app could show a folder as `\\?\C:\work\proj` or `\\?\UNC\server\share\proj`. They now show `C:\work\proj` and `\\server\share\proj`. `daemon status --json` still prints the folder as the deck recorded it.

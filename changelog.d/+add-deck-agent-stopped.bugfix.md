## Add a deck opens its agent's pane, and goes back to the picker when the agent stops

In the desktop app, **Add a deck** could flash its dialog and leave nothing behind: when the agent it started stopped right away, for example a `default_command` such as `devbox run agent` that only works inside a project and not in your home directory, the dialog had already closed and the agent's row disappeared. The dialog now stays on **Starting the agent…** until the agent is running, then opens the agent's pane with the keyboard in its terminal. If the daemon refuses the start or the agent stops as soon as it starts, the dialog goes back to the agent picker, says why and names the command, so you can choose another agent or type one under **Other…**. `dot-agent-deck remote setup` now says so too, instead of saying the agent started.

See [Daemons](https://deck.devopstoolkit.ai/docs/desktop/daemons.md).

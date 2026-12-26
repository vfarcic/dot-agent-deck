## Start over works for the lead of a dispatched team

After a restart, **Start over in this worktree** was refused for the lead of a team you had dispatched, with `Refused: the unit's saved task is not there`, although the task was there. Now the lead starts over with its role, its team and the task it was dispatched with, and its report reaches the agent that dispatched it.

If the team is no longer in the project's `.dot-agent-deck.toml`, or its configuration is not approved, nothing is started and the refusal says why. For a team that is not approved, it shows the command that approves it.

## The deck's own git commands ignore hooks defined in configuration

The git commands the deck runs for itself, such as creating a dispatched agent's worktree or checking whether one has uncommitted changes, already skipped the scripts in a repository's hooks folder. With Git 2.55 or later they now also skip hooks defined in git configuration (`hook.<name>.command`). Git commands that you or your agents run in a pane still run all of your hooks. If you rely on a configured `post-checkout` hook to prepare a new worktree, run that step in the worktree yourself.

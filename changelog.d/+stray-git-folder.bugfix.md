## A stray `.git` folder above a project is no longer treated as a repository

When a project folder that is not a git repository sat below an empty or incomplete `.git` folder, such as one left behind in `/tmp`, DOT Deck took that folder for the project's repository. It wrote its exclude rule for `.dot-agent-deck/` into it, and saving a dispatched task there failed with a confusing git error. DOT Deck now recognises a repository the way git does: it leaves such a `.git` folder untouched, and saving a dispatched task in that project says the project is not a git checkout.

# The docs eval

`cargo xtask docs-eval` (issue #2664) checks that a fixed, sampled set of user questions stays answerable from the published docs, and compares what answering them costs. It builds this checkout's docs site, gives a cheap model (Claude Haiku by default) each question with only that site in front of it, and grades each answer mechanically. The output is a number you can compare between runs: the score, and how much text the model had to read and how many tokens it spent to get there. It covers the questions in the set and nothing else, so a page or fact no question asks about can regress without the score moving. A change that trims or splits pages runs it before and after to show those questions are still answered.

## It is local-only, and why

The eval reaches a real model on your own credential, so it follows lane 2 (CLAUDE.md rule 5): no workflow runs it and no credential for it is registered on the repository. Running it less often in CI would not change that a credential on a public repository's runner is a vulnerability. Run it yourself:

- before and after a change that trims, splits or moves published pages, and compare the two;
- before a release: `tag-release` runs the full set with `--require-score 100`, so a drop from the current baseline stops the release (issue #2664).

## What it needs

- The `claude` CLI on `PATH`.
- A credential: your Claude Code login (`~/.claude/.credentials.json` on Linux, the login Keychain on macOS) or `ANTHROPIC_API_KEY`. `--auth auto`, the default, uses the login and falls back to the key. The login's access token must stay valid for 30 more minutes; if it does not, run `claude` once so it refreshes, or pass `--auth api-key`.
- A disk-backed work dir. The default, `/var/tmp/dad-docs-eval-<user>`, is one on most Linux machines; on Linux the eval reads `/proc/self/mountinfo` and refuses a `--work-dir` on a `tmpfs` or `ramfs` (CLAUDE.md rule 14). Other platforms are not checked.
- A private work dir. A missing base is created mode 0700 (and so are missing directories above it). On Unix, before any credential is copied, the base must be a real directory rather than a symlink, owned by you, and not group- or other-writable. The eval resolves the base's path once, symlinks in it included, and checks the directories above that resolved path: each must be owned by root or by you and, when group- or other-writable, carry the sticky bit (as `/var/tmp` does). The run is then created and cleaned up through that resolved path, so a symlink in the `--work-dir` you passed is not followed again. Otherwise another local user, or another member of a shared group, could rename the base or the run's directory and put their own tree or a symlink in its place, so that the cleanup deletes somewhere else, or keep the credential copy. A base left by an older eval with mode 0775 is refused with the command that fixes it, `chmod 700 /var/tmp/dad-docs-eval-$USER`; a base under a non-sticky group-writable directory (a home directory created mode 0775, a shared project directory) is refused too, so pass a `--work-dir` under a directory only you or root can change. These checks are made once, before the credential is copied: they do not stop root, or you, from changing the tree while the eval runs.
- A few minutes. On 2026-12-06 the 99-question set took about 4 minutes at `--concurrency 2` on Haiku, and the CLI reported $0.40 to $0.44 per run; `results.json` records the cost of each run. On a machine short of memory, keep `--concurrency` low: each question is its own `claude` process.

## Running it

```sh
cargo xtask docs-eval                          # every question
cargo xtask docs-eval --filter orchestration   # one page's questions (prefix of a page slug or a question id)
cargo xtask docs-eval --filter desktop/ --filter closing-agents-02
cargo xtask docs-eval --list                   # print the selected questions; needs no credential
cargo xtask docs-eval --require-score 95       # exit non-zero below 95%
cargo xtask docs-eval --source ../old-checkout # grade another checkout's docs/ with this eval
```

| flag | default | |
| --- | --- | --- |
| `--filter <f>` | all | a question is selected when its id or its page starts with `<f>`; repeatable |
| `--concurrency <n>` | 4 | questions in flight at once |
| `--timeout <secs>` | 300 | per question, covering the whole run: the agent's exit and the collection of its output. Past it the agent's process group is killed (a descendant holding its output goes too) and the run is graded wrong. At most 86400 (a day); a larger value is refused before anything is copied |
| `--model <m>` | `haiku` | passed to `claude --model` |
| `--out <dir>` | `target/docs-eval/<timestamp>` | where the results go |
| `--work-dir <dir>` | `/var/tmp/dad-docs-eval-<user>` | the base under which each run creates its own fresh directory, `run-<time>-<pid>-<n>` (mode 0700), holding the built site and the isolated HOME. Refused inside the checkout (or inside `--source`), on a tmpfs, when `<dir>/home` or `<dir>/site` is a symlink, and when the base itself fails the ownership and mode checks under "What it needs". Cleanup targets the run's own directory, through the resolved path the checks ran on: other files in the base, an `--out` inside it, and other runs sharing it are left alone |
| `--keep-work` | off | keep the run's directory, with its built site, afterwards. The credential HOME inside it is removed either way: see "Cancelling a run, and what cleanup covers" |
| `--auth` | `auto` | `auto`, `oauth` or `api-key` |
| `--questions <file>` | `xtask/docs-eval/questions.toml` | another question set |
| `--source <checkout>` | this checkout | build the site from another checkout's `docs/` (the eval code, the question set and `--out` stay this checkout's). This is how a baseline is recorded on docs from before a change with the eval as it is now: point it at a disk-backed worktree of the older commit. The run records that checkout's commit. Reading it runs `git` in that checkout with `core.fsmonitor` off and the system and global git config ignored, but its own `.git/config` is still read (a clean filter there can run a program), so point `--source` only at a checkout whose `.git` you trust |
| `--require-score <pct>` | none | exit non-zero when fewer than `<pct>` percent of the selected questions pass; `0` to `100` |

**Exit status.** The eval exits non-zero when any question's run errored, timed out or was cancelled, or its transcript or stderr could not be written (even if its answer was graded right), when the run was cancelled, when the score is below `--require-score`, or when it could not run at all (a missing `claude`, no credential, a refused work dir or `--timeout`). When the questions ran (all of them, or some before a cancellation), `results.json` and `summary.md` are written before the exit status is decided, so a run that fails its gate leaves its report; a failure to write them is reported in the error, cancelled or not. A run that fails before the first question (setup: a refused work dir, no credential, a site that does not build), a failure while removing the credential HOME, and a panic in the eval leave no report. Wrong answers alone, without `--require-score`, exit zero: the score is the result.

## Cancelling a run, and what cleanup covers

Ctrl+C (SIGINT) or SIGTERM cancels a run: each worker stops taking questions once it sees the flag, each running agent's process group is sent SIGKILL and the agent reaped, the answers recorded so far are written to `results.json` and `summary.md` (or the error says why they could not be), the credential HOME is removed, and the eval exits non-zero saying it was cancelled. The signal handler only sets a flag, which the workers poll about every 10 ms; an agent started just as the signal arrived is killed at its first poll. The handler is installed once, so a **second** Ctrl+C ends the eval at once, without cleanup. On platforms other than Unix there is no handler, and Ctrl+C ends the eval without cleanup.

The credential HOME (and, without `--keep-work`, the whole run directory) is removed on success, on a handled error, when the eval's own code panics (a drop guard runs during unwinding), and on SIGINT/SIGTERM cancellation, with or without `--keep-work`. An agent already running when its reader threads cannot start, or when a panic unwinds past it, is sent SIGKILL with its process group and reaped before that cleanup. A removal that fails is reported in the eval's error. What cleanup cannot cover is the process being killed outright, by SIGKILL, an out-of-memory kill or power loss: then the private run directory, with its credential copy, stays in the base, and the agents that were running can keep running with no deadline. To find and remove what such a run left (the `<pid>` in a run directory's name is the eval that made it; check it is no longer running first):

```sh
ls -ld /var/tmp/dad-docs-eval-$USER/run-*          # leftover run directories, named run-<time>-<pid>-<n>
ps -p <pid>                                        # nothing listed: that eval is gone
ls -l /proc/*/cwd 2>/dev/null | grep dad-docs-eval # Linux: agents still working in a run directory
rm -rf /var/tmp/dad-docs-eval-$USER/run-<time>-<pid>-<n>
```

## What the model gets

- **This checkout's docs, not production.** The site is built in-process by the same code as `cargo xtask site`, from `docs/published.toml` (this checkout's, or `--source`'s), into the run's directory. So an uncommitted docs edit is what gets graded, and the run records whether `docs/` was dirty.
- **Only the agent-facing half of the site.** The model's directory holds the `llms` files (`llms.txt`, `llms-full.txt` and the `llms-<area>.txt` bundles) and the Markdown pages under `docs/`, which is what an agent fetches. The HTML pages, the search index, the stylesheets, the images and the landing page are left out: they are for people, and with both forms present every `Grep` would find each answer twice. Each question is one `claude -p` run with that directory as its working directory, `--restricted` (file tools refuse paths outside the working directory; measured on 2026-12-05 with Claude Code 2.1.337, a `Read` of a file one level above was refused), `--tools Read,Glob,Grep`, and `--safe-mode` (below). The prompt tells it to start from `llms.txt` and that a link on the site's origin (`https://deck.devopstoolkit.ai/<path>`, the build's base URL) is the local file `./<path>`. Which pages it reads after that is its own choice, which is the thing being measured. The prompt also sets the answer contract below: end the reply with a line starting `ANSWER:`, at most 400 characters with a target of 300, answering every part the question asks, holding the exact command, setting or name and at most one short sentence.
- **None of your Claude Code setup.** The run's HOME is an empty directory holding only an access-only copy of your login (no refresh token, so the run cannot rotate your login; written fresh with mode 0600, never through a file or symlink already there), and the environment is cleared apart from `PATH`, the locale (`LANG`, `LC_ALL`), the certificate overrides `SSL_CERT_FILE` and `SSL_CERT_DIR` when set, and, with `--auth api-key`, the key. Your hooks (the deck's own among them), plugins, MCP servers, memory and `CLAUDE.md` are not in it. The run also passes `--safe-mode`, which turns off customizations the HOME does not cover, such as a `CLAUDE.md`, skill, hook or MCP server in a directory above the work dir (another user's `/var/tmp/CLAUDE.md`, say), while keeping the login, the model choice and the built-in tools working; policy your administrator manages still applies. `--bare` would also skip them, but it skips the OAuth login too. A 4-question run with `--safe-mode` on OAuth passed on 2026-12-06 with Claude Code 2.1.337. The eval finds `claude` on `PATH` before it copies the credential, so a missing CLI fails with nothing copied. The work dir has to be outside the checkout because Claude Code reads `CLAUDE.md` files from the directories above its working directory, and this repository's would hand the model project knowledge the docs are supposed to supply.

## The question set

`xtask/docs-eval/questions.toml` holds one `[[question]]` per question: an `id`, the `page` (slug) the answer lives on, the `question` in a user's words, and what a correct answer must contain.

**Only the final answer is graded.** The grader takes the text after the last line of the reply that begins with `ANSWER:` (leading whitespace and Markdown emphasis or heading marks around the marker are allowed), trimmed. The reply is wrong when it has no such line, or when that final block is longer than 400 Unicode characters; whatever comes before the marker, reasoning included, does not affect the grade. The bound is what stops an answer that pastes the docs from passing: concatenating every published page scores zero, with or without an `ANSWER:` in front, and `dumping_the_published_corpus_scores_zero` keeps it that way. The final answer then has backticks removed and whitespace collapsed, and is lowercased unless the question sets `case_sensitive = true`; each expectation is normalized the same way, and:

- `all`: every string must appear;
- `any`: when non-empty, at least one must appear;
- `none`: none may appear (a distinctive wrong answer);
- `regex`: every pattern must match;
- `forbidden_regex`: no pattern may match (a wrong or contradictory value written next to the right one, such as `restore_after_restart = true` for "how do I turn it off");
- `case_sensitive`: compare without lowercasing, for an answer that turns on case (`git branch -D`, not `-d`).

The parser refuses a `regex` or `forbidden_regex` pattern that does not compile, so a typo fails before a credential is spent. No model grades an answer.

**The set is frozen.** It was fitted to the docs when the first baseline was recorded (2026-12-05), and its expectations were tightened once, on 2026-12-06, when a review showed wrong answers passing; the stricter set scored 99/99 twice on the untrimmed docs, and that run is the baseline now. After that, a question that starts failing is a docs regression and is fixed in the docs. The exception is `page`, which is reporting metadata: when a page is split or renamed, update `page` (and nothing else) so the per-page table stays right. The id keeps the page it was written for and is never checked against `page`, so a question can move to any page (`closing-agents-01` on page `closing-reference`) and runs before and after compare by id. The parser checks the id on its own: unique, and lowercase words of `a-z` and `0-9` joined by `-` ending in a number, because it becomes a transcript file name. A new published page needs new questions: the coverage test below fails until it has one.

Two fast-tier tests in `xtask/docs-eval/src/lib.rs` read the checkout and guard the set without a credential: `the_committed_questions_parse_and_cover_every_published_page` (every page in `docs/published.toml` has a question and every question names a published page), and `every_expected_answer_is_still_in_the_published_docs` (each `all`, `any` and `regex` expectation still occurs somewhere in the published pages, so a trim that deletes an answer goes red in `cargo test-fast` before anyone runs the eval).

## Reading the results

The run prints one line per question as it finishes (`PASS`/`FAIL`, files read, tokens, bytes) and a score line at the end. In `--out`:

- `summary.md`: the score, token and byte totals, a score per page, every wrong answer with why it was graded wrong and what it read, every correct answer whose run still reported an error (a transcript that could not be written, say), and the size of every published page (bytes, and tokens approximated as bytes / 4) with every `llms` file.
- `results.json`: the same, plus per question the full reply, the grade (with the final answer it graded and why it failed: no `ANSWER:` line, over 400 characters, a missing or forbidden pattern), every tool call, the files read, the bytes the tools returned, the token usage (`input`, `cache_creation_input`, `cache_read_input`, `output`), whether that usage is incomplete, and the cost the CLI reported.
- `transcripts/<id>.jsonl`: the raw `stream-json` transcript of each run, and `<id>.stderr` when there was any. Both writes are attempted; one that fails keeps the answer's grade but is recorded in that question's `error`, counted in `errors`, and fails the run's exit status, so a release-gate run cannot pass without its evidence.

**Provenance.** `commit` and `docs_dirty` in `results.json` (and "Docs built from" in `summary.md`) are the checkout's HEAD and whether `docs/` was dirty, observed just before the site is built. The eval observes both again when the run ends, and `source_changed` is `true` (with a warning on stderr and a line in `summary.md`) when either differs by then. These are observations of HEAD and a dirty bit, not a check of the content: an edit to an already-dirty `docs/` that leaves HEAD alone is not seen, and an edit made while the site is being built can end up in the built site without changing what was observed. For before/after evidence, run on a clean checkout and leave it alone until the run ends.

"Files read" are the files a tool actually returned text from: each `Read` that came back without an error, and each file a successful `Grep` listed as a match. A refused or failed `Read`, a request the run never got an answer to, and the directory a `Grep` searched are not files read (they stay in the tool calls). "Bytes read" is the size of everything the model's tools returned to it, so it counts a page read twice twice and a `Grep` hit as only its matching lines. A run that finishes reports the CLI's final usage total. A run that timed out has no final total, so its tokens are the sum of the assistant messages its transcript got through, and it is marked incomplete (`usage_incomplete` in `results.json`, a note in `summary.md`): the run may have been billed for more. "Tokens" adds all four usage kinds, so cache reads, which are most of it, count the same as fresh input; compare runs on the same model.

When comparing two runs, expect a few questions to flip between runs on the same docs: the model is not deterministic. Run the set twice when a difference is small, and read the wrong answers in `summary.md` before concluding the docs regressed: an answer graded wrong because it read the right page and still hedged is a different finding from one that never found the page.

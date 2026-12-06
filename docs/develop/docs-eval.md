# The docs eval

`cargo xtask docs-eval` (issue #2664) measures whether the published docs answer what users ask. It builds this checkout's docs site, gives a cheap model (Claude Haiku by default) a fixed set of user questions with only that site in front of it, and grades each answer mechanically. The point is a number you can compare: the score, and how much text the model had to read and how many tokens it spent to get there. It replaces the human review the docs no longer get, and it is how a change that trims or splits pages proves it lost nothing an agent needs.

## It is local-only, and why

The eval reaches a real model on your own credential, so it follows lane 2 (CLAUDE.md rule 5): no workflow runs it and no credential for it is registered on the repository. Running it less often in CI would not change that a credential on a public repository's runner is a vulnerability. Run it yourself:

- before and after a change that trims, splits or moves published pages, and compare the two;
- before a release: issue #2664 decided that `tag-release` will run it, and until that skill step exists, run it by hand.

## What it needs

- The `claude` CLI on `PATH`.
- A credential: your Claude Code login (`~/.claude/.credentials.json` on Linux, the login Keychain on macOS) or `ANTHROPIC_API_KEY`. `--auth auto`, the default, uses the login and falls back to the key. The login's access token must stay valid for 30 more minutes; if it does not, run `claude` once so it refreshes, or pass `--auth api-key`.
- A few minutes. On 2026-12-05 the 99-question set took about 4 minutes at `--concurrency 2` on Haiku, and the CLI reported $0.41 for it; `results.json` records the cost of each run. On a machine short of memory, keep `--concurrency` low: each question is its own `claude` process.

## Running it

```sh
cargo xtask docs-eval                          # every question
cargo xtask docs-eval --filter orchestration   # one page's questions (prefix of a page slug or a question id)
cargo xtask docs-eval --filter desktop/ --filter closing-agents-02
cargo xtask docs-eval --list                   # print the selected questions; needs no credential
```

| flag | default | |
| --- | --- | --- |
| `--filter <f>` | all | a question is selected when its id or its page starts with `<f>`; repeatable |
| `--concurrency <n>` | 4 | questions in flight at once |
| `--timeout <secs>` | 300 | per question; a run past it is killed and graded wrong |
| `--model <m>` | `haiku` | passed to `claude --model` |
| `--out <dir>` | `target/docs-eval/<timestamp>` | where the results go |
| `--work-dir <dir>` | `/var/tmp/dad-docs-eval-<user>/<timestamp>` | the built site and the isolated HOME; refused inside the checkout |
| `--keep-work` | off | keep the work dir afterwards |
| `--auth` | `auto` | `auto`, `oauth` or `api-key` |
| `--questions <file>` | `xtask/docs-eval/questions.toml` | another question set |

## What the model gets

- **This checkout's docs, not production.** The site is built in-process by the same code as `cargo xtask site`, from `docs/published.toml`, into the work dir. So an uncommitted docs edit is what gets graded, and the run records whether `docs/` was dirty.
- **Only the agent-facing half of the site.** The model's directory holds the `llms` files (`llms.txt`, `llms-full.txt` and the `llms-<area>.txt` bundles) and the Markdown pages under `docs/`, which is what an agent fetches. The HTML pages, the search index, the stylesheets, the images and the landing page are left out: they are for people, and with both forms present every `Grep` would find each answer twice. Each question is one `claude -p` run with that directory as its working directory, `--restricted` (file tools refuse paths outside the working directory; measured on 2026-12-05 with Claude Code 2.1.337, a `Read` of a file one level above was refused), and `--tools Read,Glob,Grep`. The prompt tells it to start from `llms.txt` and that a link on the site's origin (`https://deck.devopstoolkit.ai/<path>`, the build's base URL) is the local file `./<path>`. Which pages it reads after that is its own choice, which is the thing being measured.
- **None of your Claude Code setup.** The run's HOME is an empty directory holding only an access-only copy of your login (no refresh token, so the run cannot rotate your login), and the environment is cleared apart from `PATH`, the locale and, with `--auth api-key`, the key. Your hooks (the deck's own among them), plugins, MCP servers, memory and `CLAUDE.md` are not in it. The work dir has to be outside the checkout because Claude Code reads `CLAUDE.md` files from the directories above its working directory, and this repository's would hand the model project knowledge the docs are supposed to supply.

## The question set

`xtask/docs-eval/questions.toml` holds one `[[question]]` per question: an `id`, the `page` (slug) the answer lives on, the `question` in a user's words, and what a correct answer must contain. Grading removes backticks from the answer, collapses whitespace and lowercases it, then:

- `all`: every string must appear;
- `any`: when non-empty, at least one must appear;
- `none`: none may appear (a distinctive wrong answer);
- `regex`: every pattern must match.

No model grades an answer.

**The set is frozen.** It was fitted to the docs once, when the baseline was recorded, so that each question was fair; after that, a question that starts failing is a docs regression and is fixed in the docs. The exception is `page`, which is reporting metadata: when a page is split or renamed, update `page` (and nothing else) so the per-page table stays right. The id keeps the page it was written for: the parser accepts an id that starts with its page's prefix or with the prefix of the page that page was split from (`troubleshooting-02` on page `troubleshooting-agents`), so a split never renames a question and runs before and after it compare by id. A new published page needs new questions: the coverage test below fails until it has one.

Two fast-tier tests in `xtask/docs-eval/src/lib.rs` read the checkout and guard the set without a credential: `the_committed_questions_parse_and_cover_every_published_page` (every page in `docs/published.toml` has a question and every question names a published page), and `every_expected_answer_is_still_in_the_published_docs` (each `all`, `any` and `regex` expectation still occurs somewhere in the published pages, so a trim that deletes an answer goes red in `cargo test-fast` before anyone runs the eval).

## Reading the results

The run prints one line per question as it finishes (`PASS`/`FAIL`, files read, tokens, bytes) and a score line at the end. In `--out`:

- `summary.md`: the score, token and byte totals, a score per page, every wrong answer with why it was graded wrong and what it read, and the size of every published page (bytes, and tokens approximated as bytes / 4) with every `llms` file.
- `results.json`: the same, plus per question the answer, the grade, every tool call, the files read, the bytes the tools returned, the token usage (`input`, `cache_creation_input`, `cache_read_input`, `output`) and the cost the CLI reported.
- `transcripts/<id>.jsonl`: the raw `stream-json` transcript of each run, and `<id>.stderr` when there was any.

"Bytes read" is the size of everything the model's tools returned to it, so it counts a page read twice twice and a `Grep` hit as only its matching lines. "Tokens" adds all four usage kinds, so cache reads, which are most of it, count the same as fresh input; compare runs on the same model.

When comparing two runs, expect a few questions to flip between runs on the same docs: the model is not deterministic. Run the set twice when a difference is small, and read the wrong answers in `summary.md` before concluding the docs regressed: an answer graded wrong because it read the right page and still hedged is a different finding from one that never found the page.

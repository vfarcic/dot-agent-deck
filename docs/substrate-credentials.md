# Credentials and Network for Agents in Substrate

DOT Deck (`dot-agent-deck`) gives an AI coding agent running in Agent Substrate its model and git credentials without the agent ever holding them, and limits which sites it can reach. List the Kubernetes Secrets when you install the deck, with `--credential` on `dot-agent-deck cluster-deck prepare`; when an agent is blocked from a site it needs, allow it from the agent's card or with `dot-agent-deck substrate allow`. Connecting a deck to Substrate is covered in [Run Agents in Agent Substrate](substrate.md).

## Which credential each agent gets

A deck has one list of credentials, fixed when it is installed. Each row says what a credential is for and which Kubernetes Secret holds it. List any number of rows, or none, each once:

| `FOR` | The Secret, as `REF` | Sent to | Used by |
| --- | --- | --- | --- |
| `anthropic` | `namespace/secret/key`, holding an Anthropic API key | `api.anthropic.com` | Claude Code, unless `claude-subscription` is listed too, and OpenCode and Pi with Anthropic models |
| `claude-subscription` | `namespace/secret/key`, holding a token from `claude setup-token` | `api.anthropic.com` | Claude Code |
| `openai` | `namespace/secret/key`, holding an OpenAI API key | `api.openai.com` | Codex, and OpenCode and Pi with OpenAI models |
| `git:<host>`, such as `git:github.com` | `namespace/secret`, with the key `basic`, and `token` for `github.com` | `basic` to that host, for `git` over HTTPS; for `git:github.com`, `token` to `api.github.com`, for `gh` | every agent |
| `custom:<host>`, any other key sent in a header | `namespace/secret/key`, then the variable the agent reads: see [A key for any other provider](#a-key-for-any-other-provider) | that host | every agent |

Each value is sent only to the hosts in its row. Allowing a site for agents adds no credential to it.

The key is never in the sandbox: the agent starts with a placeholder where it would be, such as `ANTHROPIC_API_KEY`, `CODEX_API_KEY` or `GH_TOKEN`, and Substrate swaps it for the Secret's value on requests to that host. An agent whose credential is not listed starts without it. A pane restarted as another agent, such as Codex in place of Claude Code, gets the new agent's credential.

An agent in Substrate does not get your environment variables. To give it one that is not a secret, write it into the **Command** you start it with, as in `RUST_LOG=debug claude`.

The deck's agent image holds Claude Code, Codex, OpenCode and Pi. To run Antigravity, add it to an image of your own.

Antigravity takes its Gemini key as [a `custom` key](#a-key-for-any-other-provider).

Both clients show the list, read-only and marked **set at install**: one line per credential, such as `credentials.anthropic`, with its Secret's name, in **Settings → Substrate** in the desktop app and under `,` in the TUI. `dot-agent-deck substrate show` prints the same. The list holds names, never a key.

## Put a key in the cluster

1. Create the Secret in a namespace of your choice, piping the key so it stays off the command line and out of your shell history:

   ```bash
   printf '%s' "$ANTHROPIC_API_KEY" | kubectl -n agent-secrets create secret generic anthropic --from-file=api-key=/dev/stdin
   printf '%s' "$OPENAI_API_KEY" | kubectl -n agent-secrets create secret generic openai --from-file=api-key=/dev/stdin
   ```

   For git, `basic` is the Base64 of `<user>:<token>` (for GitHub, any user name works with a personal access token, e.g. `x-access-token`), and `token` is the token itself:

   ```bash
   kubectl -n agent-secrets create secret generic github \
     --from-file=basic=<(printf 'x-access-token:%s' "$GITHUB_TOKEN" | base64 | tr -d '\n') \
     --from-file=token=<(printf '%s' "$GITHUB_TOKEN")
   ```

2. List the Secrets when you prepare the deck, one `--credential FOR=REF` for each:

   ```bash
   dot-agent-deck cluster-deck prepare --context prod --namespace agent-decks --name team-deck \
     --cpu 2 --memory 8Gi --values-file deck.yaml \
     --credential anthropic=agent-secrets/anthropic/api-key \
     --credential openai=agent-secrets/openai/api-key \
     --credential git:github.com=agent-secrets/github
   ```

   Pass the same `--credential` options to `dot-agent-deck cluster-deck check` first to see that each Secret is there with the keys it needs. The rows go into the values file, under `credentials`, and from there into the deck when you run the `helm` command `prepare` prints. If you keep the values file in a repository of your own, edit the list there.

3. Once the deck is installed, let it use the Secrets: run `dot-agent-deck cluster-deck owner-commands` with the same `--context`, `--namespace` and `--name`. It prints the commands for a Substrate owner, with the namespaces of the listed Secrets filled in. Afterwards, `dot-agent-deck cluster-deck verify` with the same options says, for each credential, whether its Secret and keys are there and whether the deck may use it. One of them opens the `k8s-credential-provider-namespace-policy` ConfigMap in `ate-system`, where this goes under `namespace-policy.yaml`:

   ```yaml
   policies:
   - atespace: <the deck's atespace>
     allowedNamespaces: [agent-secrets]
   ```

`prepare` and the chart refuse a key or token of a known kind (`sk-ant-…`, `ghp_…`) given in place of a Secret's name, without repeating it.

**To change the list**, run `prepare` again with every credential the deck should have, then the `helm` command it prints. The deck restarts and keeps its agents. Changing or removing a credential does not reach an agent that is already running: it keeps the credentials it started with until you restart it in its pane or close it. If a Secret is in a namespace the deck did not use before, run `owner-commands` again too. Or use **Change credentials**, in **Change install settings** in either client.

## A key for any other provider

Use `custom:<host>` for a provider or gateway that takes its key in a header. Its settings follow the Secret, separated by commas:

| Setting | Default | What it is |
| --- | --- | --- |
| `<host>` | required | The one host the key is sent to. |
| `env` | required | The variable your agent reads the key from. |
| `header` | `authorization` | The header your agent sends the key in. |
| `prefix` | `Bearer ` | What comes before the key there; `prefix=` for nothing. |

In the values file these are fields beside `for` and `secret`. Two credentials cannot set the same header for one host, or the same variable.

**Amazon Bedrock, with a Bedrock API key.** Name your region's host:

```bash
--credential custom:bedrock-runtime.us-east-1.amazonaws.com=agent-secrets/bedrock/api-key,env=AWS_BEARER_TOKEN_BEDROCK
```

Start Claude Code with the **Command** `CLAUDE_CODE_USE_BEDROCK=1 AWS_REGION=us-east-1 claude`. This has not been tested with a real key.

**Antigravity, with a Gemini API key.** Antigravity signs in with it by itself. This has not been tested with a real key:

```bash
--credential custom:generativelanguage.googleapis.com=agent-secrets/gemini/api-key,env=GEMINI_API_KEY,header=x-goog-api-key,prefix=
```

**Azure OpenAI**, which takes the key alone, in the header `api-key`:

```bash
--credential custom:my-resource.openai.azure.com=agent-secrets/azure/api-key,env=AZURE_OPENAI_API_KEY,header=api-key,prefix=
```

**Not covered: providers that sign each request**, such as AWS with access keys and Google Cloud with a service account. They send no fixed key ([follow the request](https://github.com/vfarcic/dot-agent-deck/issues/3004)).

## Subscriptions and cloud identities

- **A Claude subscription: Claude Code only.** Run `claude setup-token` on your machine, put the token in a Secret and list it as `claude-subscription` ([Put a key in the cluster](#put-a-key-in-the-cluster)). With `anthropic` listed too, Claude Code uses the subscription and OpenCode the API key. A token sent this way has not been tested with Anthropic: if Claude Code shows `Please run /login`, it was refused, so check the Secret, or list only `anthropic`.
- **Codex and OpenCode logins: not offered.** They use API keys.
- **Cloud identities: not available.** With Substrate 1.0.1, a sandbox cannot use the cluster's workload identity to reach Amazon Bedrock or Google Vertex AI ([substrate#1661](https://github.com/agent-substrate/substrate/issues/1661)). Bedrock also takes [an API key](#a-key-for-any-other-provider).

## What an agent can reach

An agent in Substrate reaches these hosts, and is blocked from every other:

- the hosts its credentials go to, the host of each `git:<host>` and `custom:<host>` row included;
- common package registries: `registry.npmjs.org`, `pypi.org`, `files.pythonhosted.org`, `crates.io`, `index.crates.io`, `static.crates.io`, `proxy.golang.org`, `sum.golang.org`, `github.com`, `codeload.github.com`, `objects.githubusercontent.com`, `raw.githubusercontent.com`, `ghcr.io` and `deb.debian.org`;
- the hosts in the deck's `network.allow` setting;
- the hosts allowed for that agent alone.

`dot-agent-deck substrate show` prints the deck's part of the list as `every agent may reach: …`.

| Setting | Default | What it is |
| --- | --- | --- |
| `network.allow` | — | Hosts every agent on this deck may reach, comma-separated: `docs.example.com,*.example.org`. A `*.` covers one level of subdomain. No scheme, port or path. |
| `network.defaults` | on | `off` drops the package registries from the list, `github.com` among them. |

**GitHub with `network.defaults` off.** An agent then reaches `github.com` with a credential for that host, such as `git:github.com`, or when `github.com` is in `network.allow` or allowed for that agent. A public repository needs no credential, only the site.

Changing either setting reaches the agents already running too. A change that adds a site is refused when a running agent has no room for it.

An agent's list holds at most 256 entries. An agent whose list would be longer does not start, and the deck says how long the list is.

## When an agent is blocked

When an agent looks up a site it may not reach, its card or row says so: `Blocked: pypi.org`, or `Blocked: pypi.org (+1 more)` for several, and its badge reads `Substrate · blocked`. `dot-agent-deck daemon status` names the site in its `BLOCKED` column. The deck notices most blocked sites, not all: a program that connects to an address directly, or looks names up its own way, is blocked without the card saying so.

Some agents also look up a site by themselves, only for updates or usage reports, such as `downloads.claude.ai` for Claude Code. Those are blocked too, but only the **Blocked hosts** list names them; the card, the row and the `BLOCKED` column do not.

Allow a site in either client or from the CLI:

- **TUI:** select the agent's card and press `b` (the `blocked_hosts` key in [Keyboard Shortcuts](keyboard-shortcuts.md)). **Blocked hosts** lists each site, how many times it was blocked and when last. `Up` / `Down` (or `k` / `j`) choose a site, `a` is **Allow for this agent**, `d` is **Allow on this deck**, and `Escape` closes the list.
- **Desktop app:** the agent's row on the dashboard shows the same line; click it to open the same list, or click the `Substrate` badge when only the agent's own sites were blocked. Choose a site, and press **Allow for this agent** or **Allow on this deck**. The agent's open pane shows the line too.
- **CLI:** `dot-agent-deck substrate allow pypi.org --pane <pane id>` allows it for one agent, and `dot-agent-deck substrate allow pypi.org --all-agents` for every agent on the deck. From your own computer, add `--deck <name>` to say which deck in a cluster.

**Allow for this agent** is for that agent alone; agents started later do not get the site. **Allow on this deck** adds it to `network.allow`, for every agent on this deck, the ones running now included.

When a site cannot be allowed for an agent, the list and the CLI say why. **Allow on this deck** saves nothing when a running agent's list is full.

A running agent the cluster refuses after **Allow on this deck** keeps its list: its card or row says `Network not updated`, and its **Blocked hosts** list says why. The deck tries again on its own; to let it reach one site before then, use **Allow for this agent**.

While a saved network setting is not valid, for example after `substrate.toml` was edited by hand, the deck does not allow a site or restart an agent, and names the setting. Correct it with `dot-agent-deck substrate set`.

Sites allowed for an agent stay allowed when the agent is restarted in its pane. When a site allowed on the deck no longer fits in its list, it restarts without it and its card or row says `Network not updated`.

## What a sleeping agent's snapshot holds, and who can read it

When an agent in Substrate goes to sleep, Substrate saves its whole sandbox, memory included, as a snapshot, and restores it on wake. A snapshot holds the agent's conversation, files and terminal, but no credential set up on this page.

Snapshots are kept in the object storage Substrate is installed with, under the deck's atespace, and a copy sits on the worker node until Substrate removes it. These can read a snapshot:

- whoever can read that storage bucket;
- root on the worker node;
- Substrate's control plane;
- anyone with the editor role on the deck's atespace, who can start a new sandbox from a sleeping agent's snapshot, memory included.

Substrate 1.0.1 does not encrypt snapshots per sandbox. To keep an agent from ever being snapshotted, set `sleep_after` to `off` ([Sleeping agents](substrate.md#sleeping-agents)).
